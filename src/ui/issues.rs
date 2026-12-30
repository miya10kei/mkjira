//! 課題の一覧。ボード、ツリー、自分、単純な一覧の4種類がある。

use std::{
    collections::{HashMap, HashSet},
    mem,
};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use super::{
    Cx, FRESH, Key, Layer, actions, detail,
    draw::{
        BAR, BASE, Canvas, DIM, Line, ORANGE, PANEL, SELECT, Seg, accent, bold, fit, on, pad,
        pad_left, paragraph, priority_seg, scroll, seg, short_name, status_color, width,
    },
    draw_footer,
    edit::Edit,
    jql,
    picker::Help,
    preview, sync_seg,
};
use crate::{
    jira::{BoardConfig, Client, Column, Error, Issue, Result, Time},
    time,
};

/// 1つの一覧で取得する最大件数
pub const LIMIT: usize = 500;
/// ツリーで、親のない課題をまとめる見出しのID
const ORPHANS: &str = "\0none";
/// ツリーの深さの上限。親子関係が循環していても止まる
const MAX_DEPTH: usize = 8;

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Board,
    Tree,
    /// 検索の結果を、親の下にインデントして並べる
    Mine,
    List,
}

#[derive(Default)]
struct Row {
    /// 課題のキーか、見出しのID
    id: String,
    /// 課題の番号。見出しでは`None`
    issue: Option<usize>,
    title: String,
    info: String,
    is_warning: bool,
    right: String,
    depth: usize,
    /// `-`は開いている、`+`は閉じている
    mark: &'static str,
    is_selectable: bool,
    /// その場所の課題ではなく、階層を示すために出している親
    is_context: bool,
}

pub struct IssueTab {
    pub id: u64,
    kind: Kind,
    pub title: String,
    pub jql: String,
    /// キャッシュの名前。空なら保存しない
    cache: String,
    /// 一覧の課題と、階層を示すための親
    pub issues: Vec<Issue>,
    /// `issues`のうち、先頭からの一覧の課題の数
    card_count: usize,
    /// 取得した件数より多くの課題がある
    pub has_more: bool,
    pub at: Option<Timestamp>,
    is_loading: bool,
    error: Option<Error>,

    rows: Vec<Row>,
    current: usize,
    top: usize,
    closed: HashSet<String>,
    /// 最初から閉じておく列を、すでに閉じたか
    is_folded: bool,
    filter: Edit,
    is_filtering: bool,
    is_mine: bool,
    hides_done: bool,
    pub has_preview: bool,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Snapshot {
    at: Time,
    more: bool,
    jql: String,
    issues: Vec<Issue>,
    /// 一覧にない親
    parents: Vec<Issue>,
}

impl Snapshot {
    pub fn search(client: &Client, jql: String) -> Result<Self> {
        let (issues, more) = client.search(&jql, LIMIT)?;
        Ok(Self {
            at: Time(Some(Timestamp::now())),
            more,
            jql,
            issues,
            parents: Vec::new(),
        })
    }
}

fn board_jql(board: &BoardConfig, project: &str, done_days: u32, uses_sub_query: bool) -> String {
    let mut jql = if board.filter.id.is_empty() {
        format!("project = \"{project}\"")
    } else {
        format!("filter = {}", board.filter.id)
    };
    if uses_sub_query && !board.sub_query.query.is_empty() {
        jql += &format!(" AND ({})", board.sub_query.query);
    }
    jql + &format!(
        " AND (statusCategory != Done OR statusCategoryChangedDate >= -{done_days}d) ORDER BY Rank ASC"
    )
}

fn add_new(issues: &mut Vec<Issue>, found: Vec<Issue>) {
    let mut have: HashSet<String> = issues.iter().map(|issue| issue.key.clone()).collect();
    let new = found
        .into_iter()
        .filter(|issue| have.insert(issue.key.clone()));
    issues.extend(new);
}

fn search_keys(client: &Client, field: &str, keys: &[String]) -> Result<Vec<Issue>> {
    let mut all = Vec::new();
    for part in keys.chunks(100) {
        let jql = format!("{field} in ({}) ORDER BY Rank ASC", part.join(","));
        match client.search(&jql, LIMIT) {
            Ok((found, _)) => all.extend(found),
            // 閲覧できないキーがあるとJQLが失敗する。代わりに、子が持つ親の概要を使う
            Err(Error::Api { status: 400, .. }) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(all)
}

/// 一覧にない親を、最上位まで足す
fn add_ancestors(client: &Client, issues: &mut Vec<Issue>) -> Result<()> {
    for _ in 0..3 {
        let have: HashSet<&str> = issues.iter().map(|issue| &*issue.key).collect();
        let mut stubs: Vec<Issue> = Vec::new();
        for parent in issues
            .iter()
            .filter_map(|issue| issue.fields.parent.as_deref())
        {
            if !have.contains(&*parent.key) && stubs.iter().all(|stub| stub.key != parent.key) {
                stubs.push(parent.clone());
            }
        }
        if stubs.is_empty() {
            break;
        }
        let keys: Vec<_> = stubs.iter().map(|stub| stub.key.clone()).collect();
        add_new(issues, search_keys(client, "key", &keys)?);
        add_new(issues, stubs);
    }
    Ok(())
}

/// 親と、その親のすべての子を足す。ツリーに抜けがなくなり、進み具合も正しく数えられる
fn add_family(client: &Client, issues: &mut Vec<Issue>) -> Result<()> {
    add_ancestors(client, issues)?;
    let mut parents: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    for issue in issues.iter() {
        let own = (issue.fields.kind.hierarchy_level > 0).then_some(&issue.key);
        let parent = issue.fields.parent.as_ref().map(|parent| &parent.key);
        for key in own.into_iter().chain(parent) {
            if seen.insert(key) {
                parents.push(key.clone());
            }
        }
    }
    let children = search_keys(client, "parent", &parents)?;
    add_new(issues, children);
    Ok(())
}

impl Cx {
    pub fn columns(&self) -> &[Column] {
        &self.board.column_config.columns
    }

    /// エピックはボードの課題として数えず、子の見出しとしてだけ出す
    fn is_card(&self, issue: &Issue) -> bool {
        self.config.epics || issue.fields.kind.hierarchy_level <= 0
    }

    /// 列の上限に数える課題か
    pub fn is_counted(&self, issue: &Issue) -> bool {
        let skips_subtasks = self.board.column_config.constraint_type == "issueCountExclSubs";
        self.is_card(issue) && !(skips_subtasks && issue.fields.kind.subtask)
    }

    pub fn has_limits(&self) -> bool {
        self.board.column_config.constraint_type != "none"
    }
}

impl IssueTab {
    pub fn new(cx: &mut Cx, kind: Kind, title: &str, jql: &str, cache: String) -> Self {
        Self {
            id: cx.next_id(),
            kind,
            title: title.into(),
            jql: jql.into(),
            cache,
            issues: Vec::new(),
            card_count: 0,
            has_more: false,
            at: None,
            is_loading: false,
            error: None,
            rows: Vec::new(),
            current: 0,
            top: 0,
            closed: HashSet::new(),
            is_folded: false,
            filter: Edit::default(),
            is_filtering: false,
            is_mine: false,
            hides_done: false,
            has_preview: true,
        }
    }

    fn is_offline(&self) -> bool {
        self.error == Some(Error::Offline)
    }

    /// 一覧の課題。階層を示すための親は含まない
    pub fn cards(&self) -> &[Issue] {
        &self.issues[..self.card_count]
    }

    pub fn show(&mut self, cx: &Cx, snapshot: Snapshot) {
        self.issues = snapshot.issues;
        self.card_count = self.issues.len();
        self.issues.extend(snapshot.parents);
        self.has_more = snapshot.more;
        self.at = snapshot.at.0;
        self.build(cx);
    }

    pub fn load(&mut self, cx: &mut Cx, is_forced: bool) {
        let elapsed = self
            .at
            .map(|at| Timestamp::now().duration_since(at).unsigned_abs());
        let is_fresh = !self.is_offline() && elapsed.is_some_and(|time| time < FRESH);
        if self.is_loading || (is_fresh && !is_forced) {
            return;
        }
        let kind = self.kind;
        let jql = match kind {
            Kind::Mine | Kind::List => self.jql.clone(),
            _ => board_jql(
                &cx.board,
                &cx.project,
                cx.config.done_days,
                kind == Kind::Board,
            ),
        };
        if self.at.is_none() && !self.cache.is_empty() {
            let cached: Option<Snapshot> = cx.store.load_cache(&self.cache);
            if let Some(cached) = cached.filter(|cached| cached.jql == jql) {
                self.show(cx, cached);
            }
        }
        self.is_loading = true;
        let (id, store, cache) = (self.id, cx.store.clone(), self.cache.clone());
        let work = move |client: &Client| {
            let mut snapshot = Snapshot::search(client, jql)?;
            match kind {
                Kind::Tree => add_family(client, &mut snapshot.issues)?,
                Kind::Board | Kind::Mine => {
                    let count = snapshot.issues.len();
                    add_ancestors(client, &mut snapshot.issues)?;
                    snapshot.parents = snapshot.issues.split_off(count);
                }
                Kind::List => {}
            }
            let saved = if cache.is_empty() {
                Ok(())
            } else {
                store.save_cache(&cache, &snapshot)
            };
            Ok((snapshot, saved))
        };
        cx.call(work, move |app, result: Result<_>| {
            let Some((list, cx)) = app.list(id) else {
                return;
            };
            list.is_loading = false;
            list.error = result.as_ref().err().cloned();
            match result {
                Ok((snapshot, saved)) => {
                    list.show(cx, snapshot);
                    if let Err(error) = saved {
                        cx.warn(format!("キャッシュを保存できません: {error}"));
                    }
                }
                Err(error) if error.is_offline() => {}
                Err(error) => cx.fail(&error),
            }
        });
    }

    fn matches(&self, cx: &Cx, issue: &Issue) -> bool {
        let fields = &issue.fields;
        let assignee = fields.assignee.as_ref();
        if self.is_mine && assignee.is_none_or(|user| user.account_id != cx.me.account_id) {
            return false;
        }
        if self.filter.value().is_empty() {
            return true;
        }
        let text = [
            issue.key.as_str(),
            &fields.summary,
            &fields.status.name,
            &fields.kind.name,
            assignee.map_or("", |user| &user.display_name),
        ]
        .join(" ")
        .to_lowercase();
        let filter = self.filter.text().to_lowercase();
        filter.split_whitespace().all(|word| text.contains(word))
    }

    fn is_narrowed(&self) -> bool {
        self.is_mine || !self.filter.value().is_empty()
    }

    /// 課題から行を作る。選んでいる課題は変えない
    pub fn build(&mut self, cx: &Cx) {
        let id = self.rows.get(self.current).map(|row| row.id.clone());
        self.rows = match self.kind {
            Kind::Board => self.board_rows(cx),
            Kind::Tree => self.tree_rows(cx),
            Kind::Mine => self.outline(&self.matching(cx), ""),
            Kind::List => {
                let shown = self.matching(cx).into_iter();
                shown
                    .map(|index| issue_row(index, &self.issues[index], 0))
                    .collect()
            }
        };
        let same = self
            .rows
            .iter()
            .position(|row| row.is_selectable && Some(&row.id) == id.as_ref());
        // 初めて表示するときは、見出しや親ではなく一覧の課題を選ぶ
        let first = self
            .rows
            .iter()
            .position(|row| id.is_none() && row.is_card());
        if let Some(index) = same.or(first) {
            self.current = index;
        } else {
            self.current = self.current.min(self.rows.len().saturating_sub(1));
            self.settle();
        }
    }

    fn matching(&self, cx: &Cx) -> Vec<usize> {
        let issues = self.cards().iter().enumerate();
        let shown = issues.filter(|(_, issue)| self.matches(cx, issue));
        shown.map(|(index, _)| index).collect()
    }

    /// 課題を、親の下にインデントして並べる。順番は、枝の中で最初に出る課題に合わせる。
    /// `cards`にない親も出す。同じ親を複数の列に出せるよう、行のIDの前に`scope`を付ける
    fn outline(&self, cards: &[usize], scope: &str) -> Vec<Row> {
        let index: HashMap<&str, usize> = self
            .issues
            .iter()
            .enumerate()
            .map(|(i, issue)| (&*issue.key, i))
            .collect();
        let mut children: HashMap<usize, Vec<usize>> = HashMap::new();
        let mut roots = Vec::new();
        let mut seen = HashSet::new();
        for card in cards {
            // 課題から最上位の親まで。親子関係が循環していても止まる
            let mut path = vec![*card];
            while let Some(parent) = path
                .last()
                .and_then(|i| self.issues[*i].fields.parent.as_ref())
                .and_then(|parent| index.get(&*parent.key))
                .filter(|parent| path.len() < MAX_DEPTH && !path.contains(parent))
            {
                path.push(*parent);
            }
            path.reverse();
            for (depth, i) in path.iter().enumerate() {
                if !seen.insert(*i) {
                    continue;
                }
                match depth.checked_sub(1) {
                    Some(above) => children.entry(path[above]).or_default().push(*i),
                    None => roots.push(*i),
                }
            }
        }
        let is_card: HashSet<usize> = cards.iter().copied().collect();
        let mut rows = Vec::new();
        let mut rest: Vec<_> = roots.into_iter().rev().map(|i| (i, 0)).collect();
        while let Some((i, depth)) = rest.pop() {
            let mut row = issue_row(i, &self.issues[i], depth);
            if !is_card.contains(&i) {
                row.is_context = true;
                row.id = format!("{scope}{}", row.id);
            }
            if let Some(children) = children.get(&i) {
                let is_closed = self.closed.contains(&row.id) && !self.is_narrowed();
                row.mark = if is_closed { "+" } else { "-" };
                if !is_closed {
                    rest.extend(children.iter().rev().map(|child| (*child, depth + 1)));
                }
            }
            rows.push(row);
        }
        rows
    }

    fn board_rows(&mut self, cx: &Cx) -> Vec<Row> {
        let columns = cx.columns();
        let last = columns.len().saturating_sub(1);
        if !mem::replace(&mut self.is_folded, true) && last > 0 {
            self.closed.insert(format!("col:{last}")); // 完了の列は閉じておく
        }
        let mut rows = Vec::new();
        for (i, column) in columns.iter().enumerate() {
            let mut count = 0;
            let mut cards = Vec::new();
            for (index, issue) in self.cards().iter().enumerate() {
                if !column.has(&issue.fields.status) || !cx.is_card(issue) {
                    continue;
                }
                count += usize::from(cx.is_counted(issue));
                if self.matches(cx, issue) {
                    cards.push(index);
                }
            }
            let has_limit = column.max > 0 && cx.has_limits();
            let info = if self.is_narrowed() {
                format!("{} / {count}", cards.len())
            } else if has_limit {
                let state = match count.cmp(&column.max) {
                    std::cmp::Ordering::Less => "",
                    std::cmp::Ordering::Equal => " 上限",
                    std::cmp::Ordering::Greater => " 超過",
                };
                format!("{count}/{}{state}", column.max)
            } else {
                count.to_string()
            };
            let id = format!("col:{i}");
            let is_closed = self.closed.contains(&id) && !self.is_narrowed();
            rows.push(Row {
                id,
                title: column.name.clone(),
                info,
                is_warning: has_limit && count >= column.max,
                right: if i == last && i > 0 {
                    format!("直近{}日", cx.config.done_days)
                } else {
                    String::new()
                },
                mark: if is_closed { "+" } else { "-" },
                is_selectable: is_closed && !cards.is_empty(),
                ..Row::default()
            });
            if !is_closed {
                rows.extend(self.outline(&cards, &format!("{i}/")));
            }
        }
        rows
    }

    fn tree_rows(&self, cx: &Cx) -> Vec<Row> {
        let issues = &self.issues;
        let index: HashMap<&str, usize> = issues
            .iter()
            .enumerate()
            .map(|(i, issue)| (&*issue.key, i))
            .collect();
        let mut tree = Tree {
            list: self,
            cx,
            children: vec![Vec::new(); issues.len()],
            rows: Vec::new(),
        };
        let mut roots = Vec::new();
        let mut orphans = Vec::new();
        for (i, issue) in issues.iter().enumerate() {
            let parent = issue
                .fields
                .parent
                .as_ref()
                .and_then(|p| index.get(&*p.key));
            match parent {
                Some(parent) if *parent != i => tree.children[*parent].push(i),
                _ if issue.fields.kind.hierarchy_level > 0 => roots.push(i),
                _ => orphans.push(i),
            }
        }
        for root in roots {
            tree.add(root, 0);
        }
        let at = tree.rows.len();
        for orphan in &orphans {
            tree.add(*orphan, 1);
        }
        let mut rows = tree.rows;
        if rows.len() > at {
            let is_closed = self.closed.contains(ORPHANS) && !self.is_narrowed();
            if is_closed {
                rows.truncate(at);
            }
            let heading = Row {
                id: ORPHANS.into(),
                title: "親なし".into(),
                right: format!("{}件", orphans.len()),
                mark: if is_closed { "+" } else { "-" },
                is_selectable: true,
                ..Row::default()
            };
            rows.insert(at, heading);
        }
        rows
    }

    pub fn selected(&self) -> Option<&Issue> {
        self.issues.get(self.rows.get(self.current)?.issue?)
    }

    /// 選べる一番近い行へ移る。下の行を先に探す
    fn settle(&mut self) {
        let is_selectable = |i: &usize| self.rows[*i].is_selectable;
        let below = (self.current..self.rows.len()).find(is_selectable);
        let above = || (0..self.current).rev().find(is_selectable);
        if let Some(index) = below.or_else(above) {
            self.current = index;
        }
    }

    fn go_down(&mut self, count: usize) {
        let rows = self.rows.iter().enumerate().skip(self.current + 1);
        let next = rows.filter(|(_, row)| row.is_selectable).take(count).last();
        self.current = next.map_or(self.current, |(index, _)| index);
    }

    fn go_up(&mut self, count: usize) {
        let rows = self.rows.iter().enumerate().take(self.current).rev();
        let next: Vec<_> = rows
            .filter(|(_, row)| row.is_selectable)
            .take(count)
            .collect();
        let index = next.last().map_or(self.current, |(index, _)| *index);
        if next.len() < count {
            self.top = 0; // 最初の見出しまで見えるようにする
        }
        self.current = index;
    }

    /// カーソルのある列や枝を、閉じるか開く
    fn fold(&mut self, cx: &Cx, closes: bool) {
        if self.is_narrowed() {
            return;
        }
        let Some(row) = self.rows.get(self.current) else {
            return;
        };
        if self.kind == Kind::Board {
            let heading = (0..=self.current)
                .rev()
                .find(|i| self.rows[*i].issue.is_none());
            self.current = heading.unwrap_or(0);
            self.rows[self.current].is_selectable = true;
        } else if closes && row.mark != "-" {
            return self.go_to_parent();
        } else if row.mark.is_empty() {
            return;
        }
        let id = self.rows[self.current].id.clone();
        if closes {
            self.closed.insert(id);
        } else {
            self.closed.remove(&id);
            if self.kind == Kind::Board {
                self.rows[self.current].id.clear();
                self.build(cx);
                let heading = self.rows.iter().position(|row| row.id == id).unwrap_or(0);
                let mut inside = self.rows.iter().skip(heading + 1);
                let count = inside
                    .by_ref()
                    .take_while(|row| row.issue.is_some())
                    .position(Row::is_card);
                if let Some(count) = count {
                    self.current = heading + 1 + count;
                }
                return;
            }
        }
        self.build(cx);
    }

    fn go_to_parent(&mut self) {
        let Some(row) = self.rows.get(self.current) else {
            return;
        };
        let mut above = self.rows[..self.current].iter();
        self.current = above
            .rposition(|other| other.depth < row.depth)
            .unwrap_or(self.current);
    }

    fn fold_all(&mut self, cx: &Cx) {
        let open: Vec<_> = self.rows.iter().filter(|row| row.mark == "-").collect();
        if open.is_empty() {
            self.closed.clear();
        } else {
            self.closed
                .extend(open.into_iter().map(|row| row.id.clone()));
            // 子は隠れるので、閉じても見える行へ移る
            while self.rows.get(self.current).is_some_and(|row| row.depth > 0) {
                let before = self.current;
                self.go_to_parent();
                if self.current == before {
                    break;
                }
            }
        }
        self.build(cx);
    }

    pub fn key(&mut self, cx: &mut Cx, key: &Key) -> bool {
        if self.is_filtering {
            self.filter_key(cx, key);
            return true;
        }
        let page = cx.size.1 / 3;
        match key {
            Key::Down | Key::Ctrl('n') | Key::Char('j') => self.go_down(1),
            Key::Up | Key::Ctrl('p') | Key::Char('k') => self.go_up(1),
            Key::Ctrl('d') => self.go_down(page),
            Key::Ctrl('u') => self.go_up(page),
            Key::Char('g') => self.go_up(self.rows.len() + 1),
            Key::Char('G') => self.go_down(self.rows.len()),
            Key::Esc if self.is_narrowed() => {
                self.filter = Edit::default();
                self.is_mine = false;
                self.build(cx);
            }
            Key::Enter => {
                if let Some(issue) = self.selected() {
                    detail::open(cx, issue.key.clone());
                } else if let Some(row) = self.rows.get(self.current) {
                    self.fold(cx, row.mark == "-");
                }
            }
            Key::Char('/') => self.is_filtering = true,
            Key::Char('p') => self.has_preview = !self.has_preview,
            Key::Char('m') if cx.me.account_id.is_empty() => {
                cx.warn("自分のアカウントを取得できていません");
            }
            Key::Char('m') => {
                self.is_mine = !self.is_mine;
                self.build(cx);
            }
            Key::Char(side @ ('h' | 'l')) => {
                if self.kind != Kind::List {
                    self.fold(cx, *side == 'h');
                }
            }
            Key::Char('P') if self.kind != Kind::List => self.go_to_parent(),
            Key::Char('z') if matches!(self.kind, Kind::Tree | Kind::Mine) => self.fold_all(cx),
            Key::Char('x') if self.kind == Kind::Tree => {
                self.hides_done = !self.hides_done;
                self.build(cx);
            }
            Key::Char(character) => {
                let Some(issue) = self.selected() else {
                    return false;
                };
                if self.kind == Kind::Board && matches!(character, 'H' | 'L') {
                    if self.rows[self.current].is_context {
                        cx.warn("この列の課題ではありません。親の状態は t で変えられます");
                        return true;
                    }
                    actions::shift_column(cx, issue, *character == 'L');
                    return true;
                }
                return actions::key(cx, &issue.key, *character);
            }
            _ => return false,
        }
        true
    }

    fn filter_key(&mut self, cx: &Cx, key: &Key) {
        match key {
            Key::Enter => self.is_filtering = false,
            Key::Esc => {
                self.is_filtering = false;
                self.filter = Edit::default();
                self.build(cx);
            }
            Key::Ctrl('n') | Key::Down => self.go_down(1),
            Key::Ctrl('p') | Key::Up => self.go_up(1),
            _ => {
                if self.filter.key(key) {
                    self.build(cx);
                }
            }
        }
    }

    pub fn hints(&self) -> &'static [&'static str] {
        if self.is_filtering {
            return &["Enter 確定", "Ctrl-n/p 選択", "Esc 解除"];
        }
        match self.kind {
            Kind::Board => &[
                "j/k 移動",
                "H/L 列を移す",
                "t 状態",
                "a 担当",
                "c コメント",
                "Enter 詳細",
                "p プレビュー",
                "m 自分のみ",
                "/ 絞込",
                "? 他",
            ],
            Kind::Tree => &[
                "j/k 移動",
                "h/l 閉じる/開く",
                "P 親へ",
                "z すべて開閉",
                "Enter 詳細",
                "t 状態",
                "x 完了を隠す",
                "/ 絞込",
                "? 他",
            ],
            Kind::Mine => &[
                "j/k 移動",
                "h/l 閉じる/開く",
                "P 親へ",
                "z すべて開閉",
                "Enter 詳細",
                "t 状態",
                "c コメント",
                "/ 絞込",
                "? 他",
            ],
            Kind::List => &[
                "j/k 移動",
                "Enter 詳細",
                "t 状態",
                "a 担当",
                "c コメント",
                "f フィールド",
                "/ 絞込",
                ": JQL",
                "? 他",
            ],
        }
    }

    pub fn status(&self, cx: &Cx) -> (String, Seg) {
        let more = if self.has_more { "+" } else { "" };
        let count = |matches: &dyn Fn(&Issue) -> bool| {
            self.cards().iter().filter(|issue| matches(issue)).count()
        };
        let mut text = match self.kind {
            Kind::Board => {
                let open = count(&|issue| cx.is_card(issue) && !issue.fields.status.is_done());
                format!("{}  {open}{more}件", cx.board.name)
            }
            Kind::Tree => {
                let parents = count(&|issue| issue.fields.kind.hierarchy_level > 0);
                let subtasks = count(&|issue| issue.fields.kind.subtask);
                let tasks = self.issues.len() - parents - subtasks;
                format!("親 {parents}  タスク {tasks}  サブタスク {subtasks}")
            }
            Kind::Mine | Kind::List => format!("{}{more}件", self.card_count),
        };
        if !self.filter.value().is_empty() {
            text += &format!("  /{}", self.filter.value());
        }
        if self.is_mine {
            text += "  自分のみ";
        }
        if self.hides_done {
            text += "  完了を隠す";
        }
        (text, sync_seg(self.at, self.is_loading, self.is_offline()))
    }

    pub fn draw(&mut self, cx: &Cx, canvas: &mut Canvas, top: usize, mut bottom: usize) {
        let w = canvas.width();
        if self.is_filtering {
            // 入力欄は状態行のすぐ上に出す
            bottom -= 1;
            let cards = self
                .cards()
                .iter()
                .filter(|i| self.kind != Kind::Board || cx.is_card(i));
            let (mut found, mut all) = (0, 0);
            for issue in cards {
                all += 1;
                found += usize::from(self.matches(cx, issue));
            }
            let count = seg(on(SELECT).fg(DIM), format!("{found}/{all}件"));
            let line = Line::new(SELECT, vec![seg(accent(SELECT), "/ ")]).right(vec![count]);
            canvas.line(bottom, &line);
            self.filter
                .draw(canvas, (3, bottom), w - 14, on(SELECT), true);
        }
        let is_unloaded = self.kind == Kind::Board && self.issues.is_empty() && self.at.is_none();
        if self.rows.is_empty() || is_unloaded {
            let message = match &self.error {
                Some(error) => error.to_string(),
                None if self.is_loading => "読み込み中".into(),
                None if self.is_narrowed() => "条件に合う課題がありません".into(),
                None => "課題がありません".into(),
            };
            return canvas.lines(
                top,
                bottom,
                &paragraph(on(BASE).fg(DIM), &message, w - 2),
                BASE,
            );
        }
        let h = bottom - top;
        let count = self.rows.len();
        let mut preview_height = 0;
        if self.has_preview && !self.is_filtering && h >= 20 {
            preview_height = (h * 2 / 5).min(18);
            if count < h - preview_height {
                preview_height = (h - count.max(h / 3) - 1).min(h * 3 / 5);
            }
        }
        let list_height = h - preview_height;
        self.top = scroll(self.top, self.current, count, list_height);
        // 列や枝の最初の課題を選んだときに、見出しと親が隠れないようにする
        if self.current == self.top {
            while self.top > 0
                && self.current - self.top + 1 < list_height
                && !self.rows[self.top - 1].is_card()
            {
                self.top -= 1;
            }
        }
        let rows = self.rows.iter().filter_map(|row| row.issue);
        let keys = rows.map(|index| width(&self.issues[index].key));
        let key_width = keys.max().unwrap_or(0);
        let statuses = self
            .issues
            .iter()
            .map(|issue| width(&issue.fields.status.name));
        let status_width = statuses.max().unwrap_or(0).min(10);
        for y in 0..list_height {
            let index = self.top + y;
            let Some(row) = self.rows.get(index) else {
                canvas.line(top + y, &Line::blank(BASE));
                continue;
            };
            let is_current = index == self.current && row.is_selectable;
            let bg = if is_current {
                SELECT
            } else if row.issue.is_none() || (self.kind == Kind::Tree && row.depth == 0) {
                PANEL
            } else {
                BASE
            };
            let line = match row.issue.map(|index| &self.issues[index]) {
                None => heading_line(row, bg),
                Some(issue) if self.kind == Kind::Tree => {
                    tree_line(row, issue, bg, w >= 50, status_width)
                }
                Some(issue) => {
                    let has_marks = self.kind == Kind::Mine;
                    issue_line(row, issue, bg, w >= 50, key_width, has_marks)
                }
            };
            canvas.line(top + y, &line);
            if is_current {
                canvas.put(0, top + y, 1, accent(bg), ">");
            }
        }
        if preview_height > 0 {
            preview::draw(cx, canvas, self.selected(), top + list_height, bottom);
        }
    }
}

impl Row {
    /// 見出しでも、階層を示すための親でもない
    fn is_card(&self) -> bool {
        self.issue.is_some() && !self.is_context
    }
}

fn issue_row(index: usize, issue: &Issue, depth: usize) -> Row {
    Row {
        id: issue.key.clone(),
        issue: Some(index),
        depth,
        is_selectable: true,
        ..Row::default()
    }
}

struct Tree<'a> {
    list: &'a IssueTab,
    cx: &'a Cx,
    children: Vec<Vec<usize>>,
    rows: Vec<Row>,
}

impl Tree<'_> {
    /// この課題か、その下のどれかを表示するか
    fn is_wanted(&self, index: usize, depth: usize) -> bool {
        let issue = &self.list.issues[index];
        let is_hidden = self.list.hides_done && issue.fields.status.is_done();
        if !is_hidden && self.list.matches(self.cx, issue) {
            return true;
        }
        depth < MAX_DEPTH
            && self.children[index]
                .iter()
                .any(|child| self.is_wanted(*child, depth + 1))
    }

    fn add(&mut self, index: usize, depth: usize) {
        if !self.is_wanted(index, depth) {
            return;
        }
        let issue = &self.list.issues[index];
        let children = self.children[index].clone();
        let mut row = issue_row(index, issue, depth);
        if issue.fields.kind.hierarchy_level > 0 {
            let done = children
                .iter()
                .filter(|i| self.list.issues[**i].fields.status.is_done());
            row.right = format!("{}/{} 完了", done.count(), children.len());
        }
        let is_closed = self.list.closed.contains(&issue.key) && !self.list.is_narrowed();
        if !children.is_empty() {
            row.mark = if is_closed { "+" } else { "-" };
        }
        self.rows.push(row);
        if !is_closed && depth < MAX_DEPTH {
            for child in children {
                self.add(child, depth + 1);
            }
        }
    }
}

fn heading_line(row: &Row, bg: ratatui::style::Color) -> Line {
    let (text, dim) = (on(bg), on(bg).fg(DIM));
    let info = if row.is_warning {
        bold(text.fg(ORANGE))
    } else {
        dim
    };
    Line::new(
        bg,
        vec![
            seg(dim, format!("{} ", row.mark)),
            seg(bold(text), format!("{}  ", row.title)),
            seg(info, &row.info),
        ],
    )
    .right(vec![seg(dim, &row.right)])
}

fn tree_line(
    row: &Row,
    issue: &Issue,
    bg: ratatui::style::Color,
    is_wide: bool,
    status_width: usize,
) -> Line {
    let (text, dim) = (on(bg), on(bg).fg(DIM));
    let fields = &issue.fields;
    let key = format!(
        "{}{}{} ",
        "  ".repeat(row.depth),
        pad(row.mark, 2),
        issue.key
    );
    let style = if row.depth == 0 { bold(text) } else { text };
    let line = Line::new(bg, vec![seg(dim, key), seg(style, &fields.summary)]);
    if row.depth == 0 {
        return line.right(vec![seg(dim, &row.right)]);
    }
    let status = text.fg(status_color(&fields.status));
    line.right(if is_wide {
        vec![
            seg(status, pad(&fields.status.name, status_width) + " "),
            seg(text, pad(short_name(fields.assignee.as_ref()), 6)),
        ]
    } else {
        vec![seg(status, fit(&fields.status.name, status_width))]
    })
}

fn issue_line(
    row: &Row,
    issue: &Issue,
    bg: ratatui::style::Color,
    is_wide: bool,
    key_width: usize,
    has_marks: bool,
) -> Line {
    let (text, dim) = (on(bg), on(bg).fg(DIM));
    let fields = &issue.fields;
    let mark = if has_marks {
        pad(row.mark, 2)
    } else {
        String::new()
    };
    let indent = "  ".repeat(row.depth) + &mark;
    if row.is_context {
        let title = format!("{indent}{} {}", issue.key, fields.summary);
        let line = Line::new(bg, vec![seg(dim, title)]);
        // エピックより下の親は別の列や別の担当にあるので、状態を添える
        return if fields.kind.hierarchy_level > 0 {
            line
        } else {
            line.right(vec![seg(dim, fit(&fields.status.name, 10))])
        };
    }
    let mut priority = priority_seg(fields.priority.as_ref(), bg);
    priority.text = pad(&priority.text, 2) + " ";
    let key = seg(dim, indent + &pad(&issue.key, key_width) + " ");
    let line = Line::new(bg, vec![key, priority, seg(text, &fields.summary)]);
    if !is_wide {
        return line;
    }
    let age = fields.updated.0.map(time::age).unwrap_or_default();
    line.right(vec![
        seg(text, pad(short_name(fields.assignee.as_ref()), 6)),
        seg(dim, pad_left(&age, 6)),
    ])
}

/// タブに重ねて開く課題の一覧。検索の結果か、バージョンの課題
pub struct ListPage {
    pub list: IssueTab,
    /// JQL検索から開いた
    pub is_search: bool,
}

impl ListPage {
    pub fn key(&mut self, cx: &mut Cx, key: &Key) -> bool {
        if self.list.key(cx, key) {
            return true;
        }
        match key {
            Key::Esc | Key::Char('q') => return false,
            Key::Char('r') => self.list.load(cx, true),
            Key::Char(':') => jql::open(cx, if self.is_search { &self.list.jql } else { "" }),
            Key::Char('?') => {
                cx.push(Layer::Help(Help::default()));
            }
            _ => {}
        }
        true
    }

    pub fn draw(&mut self, cx: &Cx, canvas: &mut Canvas) {
        let more = if self.list.has_more { "+" } else { "" };
        let count = format!("{}{more}件", self.list.cards().len());
        let title = Line::text(bold(on(BAR)), &self.list.title);
        canvas.line(0, &title.right(vec![seg(on(BAR).fg(DIM), count)]));
        let bottom = draw_footer(cx, canvas, self.list.status(cx), self.list.hints());
        self.list.draw(cx, canvas, 1, bottom);
    }
}

#[cfg(test)]
impl IssueTab {
    pub fn select(&mut self, id: &str) -> bool {
        let found = self.rows.iter().position(|row| row.id == id);
        self.current = found.unwrap_or(self.current);
        found.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn board_uses_its_filter_and_sub_query() {
        let mut board = BoardConfig::default();
        assert!(board_jql(&board, "APP", 14, true).starts_with("project = \"APP\" AND"));
        board.filter.id = "7".into();
        board.sub_query.query = "fixVersion is EMPTY OR fixVersion in unreleasedVersions()".into();
        assert_eq!(
            board_jql(&board, "APP", 14, true),
            "filter = 7 AND (fixVersion is EMPTY OR fixVersion in unreleasedVersions()) AND (statusCategory != Done OR statusCategoryChangedDate >= -14d) ORDER BY Rank ASC"
        );
        assert!(!board_jql(&board, "APP", 14, false).contains("fixVersion"));
    }
}
