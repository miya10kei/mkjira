//! 課題の一覧。ボードと、単純な一覧の2種類がある。

use std::collections::{BTreeSet, HashMap, HashSet};

use jiff::Timestamp;
use ratatui::style::Color;
use serde::{Deserialize, Serialize};

use super::{
    Cx, FRESH, Key, Layer, actions, detail,
    draw::{
        BAR, BASE, BLUE, Canvas, DIM, GREEN, Line, ORANGE, SELECT, Seg, TEXT, accent, bold, fit,
        kind_seg, on, pad, pad_left, paragraph, priority_seg, scroll, seg, short_name, width,
    },
    draw_footer,
    edit::Edit,
    jql,
    picker::Help,
    preview, sync_seg,
};
use crate::{
    jira::{BoardConfig, Client, Column, DONE, Error, Issue, Result, Status, Time},
    time,
};

/// 1つの一覧で取得する最大件数
pub const LIMIT: usize = 500;
/// 階層の深さの上限。親子関係が循環していても止まる
const MAX_DEPTH: usize = 8;

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Board,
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
    /// 列の見出しの色
    color: Color,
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
    /// 最初の状態から、開閉を切り替えた列。最初は進行中の列だけを開いておく
    toggled: HashSet<String>,
    filter: Edit,
    is_filtering: bool,
    is_mine: bool,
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

fn board_jql(board: &BoardConfig, project: &str, done_days: u32) -> String {
    let mut jql = if board.filter.id.is_empty() {
        format!("project = \"{project}\"")
    } else {
        format!("filter = {}", board.filter.id)
    };
    if !board.sub_query.query.is_empty() {
        jql += &format!(" AND ({})", board.sub_query.query);
    }
    jql + &format!(
        " AND (statusCategory != Done OR statusCategoryChangedDate >= -{done_days}d) ORDER BY Rank ASC"
    )
}

/// 完了していないエピック。ボードのフィルターは、エピックを除いていることがある。
/// ボードの主なプロジェクトのすべてと、`others`のプロジェクトの自分の担当を探す
pub fn epic_jql(board: &BoardConfig, project: &str, others: &[&str]) -> String {
    let mut scope = if project.is_empty() {
        format!("filter = {}", board.filter.id)
    } else {
        format!("project = \"{project}\"")
    };
    if !others.is_empty() {
        let others = others.join("\", \"");
        scope += &format!(" OR project in (\"{others}\") AND assignee = currentUser()");
    }
    format!("({scope}) AND hierarchyLevel >= 1 AND statusCategory != Done ORDER BY Rank ASC")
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

impl Cx {
    pub fn columns(&self) -> &[Column] {
        &self.board.column_config.columns
    }

    fn is_mine(&self, issue: &Issue) -> bool {
        let assignee = issue.fields.assignee.as_ref();
        assignee.is_some_and(|user| user.account_id == self.me.account_id)
    }

    /// エピックはボードの課題として数えず、進行中のものと、子の見出しとしてだけ出す
    fn is_card(&self, issue: &Issue) -> bool {
        self.config.epics || issue.fields.kind.hierarchy_level <= 0
    }

    pub fn has_column(&self, status: &Status) -> bool {
        self.columns().iter().any(|column| column.has(status))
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
            toggled: HashSet::new(),
            filter: Edit::default(),
            is_filtering: false,
            is_mine: kind == Kind::Board,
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
            Kind::List => self.jql.clone(),
            Kind::Board => board_jql(&cx.board, &cx.project, cx.config.done_days),
        };
        if self.at.is_none() && !self.cache.is_empty() {
            let cached: Option<Snapshot> = cx.store.load_cache(&self.cache);
            if let Some(cached) = cached.filter(|cached| cached.jql == jql) {
                self.show(cx, cached);
            }
        }
        let (board, project) = (cx.board.clone(), cx.project.clone());
        self.is_loading = true;
        let (id, store, cache) = (self.id, cx.store.clone(), self.cache.clone());
        let work = move |client: &Client| {
            let mut snapshot = Snapshot::search(client, jql)?;
            if kind == Kind::Board {
                let count = snapshot.issues.len();
                let keys = snapshot.issues.iter().map(|i| &*i.fields.project.key);
                let others: BTreeSet<&str> = keys
                    .filter(|key| !key.is_empty() && *key != project)
                    .collect();
                let others: Vec<&str> = others.into_iter().collect();
                let epics = epic_jql(&board, &project, &others);
                match client.search(&epics, LIMIT) {
                    Ok((found, _)) => add_new(&mut snapshot.issues, found),
                    // 検索できなくても、課題の親として取得できるものは出せる
                    Err(Error::Api { .. }) => {}
                    Err(error) => return Err(error),
                }
                add_ancestors(client, &mut snapshot.issues)?;
                snapshot.parents = snapshot.issues.split_off(count);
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
        (!self.is_mine(cx) || cx.is_mine(issue)) && self.matches_text(issue)
    }

    fn matches_text(&self, issue: &Issue) -> bool {
        let fields = &issue.fields;
        let assignee = fields.assignee.as_ref();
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

    /// 自分の課題だけを出しているか。自分が誰か分かるまでは、全員の課題を出す
    fn is_mine(&self, cx: &Cx) -> bool {
        self.is_mine && !cx.me.account_id.is_empty()
    }

    fn is_filtered(&self) -> bool {
        !self.filter.value().is_empty()
    }

    /// 課題から行を作る。選んでいる課題は変えない
    pub fn build(&mut self, cx: &Cx) {
        // 課題が届く前は、選べない見出しだけが並んでいる
        let row = self.rows.get(self.current).filter(|row| row.is_selectable);
        let id = row.map(|row| row.id.clone());
        self.rows = match self.kind {
            Kind::Board => self.board_rows(cx),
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

    /// 着手したエピックと、それを出す列。自分の課題だけのときは、自分の課題の親も含める
    fn started_epics(&self, cx: &Cx) -> Vec<(usize, usize)> {
        let index: HashMap<&str, usize> = self
            .issues
            .iter()
            .enumerate()
            .map(|(i, issue)| (&*issue.key, i))
            .collect();
        let is_mine = self.is_mine(cx);
        let mut wanted = HashSet::new();
        for (i, issue) in self.issues.iter().enumerate() {
            if is_mine && !cx.is_mine(issue) {
                continue;
            }
            let mut next = Some(i);
            while let Some(i) = next.filter(|i| wanted.insert(*i)) {
                let parent = self.issues[i].fields.parent.as_ref();
                next = parent.and_then(|parent| index.get(&*parent.key)).copied();
            }
        }
        let issues = self.issues.iter().enumerate();
        let epics = issues.filter(|(i, issue)| {
            issue.fields.kind.hierarchy_level > 0 && wanted.contains(i) && self.matches_text(issue)
        });
        let placed =
            epics.filter_map(|(i, issue)| Some((i, cx.board.epic_column(&issue.fields.status)?)));
        placed.collect()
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
                rest.extend(children.iter().rev().map(|child| (*child, depth + 1)));
            }
            rows.push(row);
        }
        rows
    }

    fn board_rows(&mut self, cx: &Cx) -> Vec<Row> {
        let columns = cx.columns();
        let mut rows = Vec::new();
        let mut order: Vec<_> = columns.iter().enumerate().collect();
        order.sort_by_key(|(_, column)| column.rank); // 同じ順位ならJiraの列の順
        let epics = self.started_epics(cx);
        let mut has_rest = false;
        for (i, column) in order {
            if column.rank == DONE && !has_rest {
                has_rest = true;
                self.add_rest(cx, &mut rows);
            }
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
            let mut info = if has_limit {
                let state = match count.cmp(&column.max) {
                    std::cmp::Ordering::Less => "",
                    std::cmp::Ordering::Equal => " 上限",
                    std::cmp::Ordering::Greater => " 超過",
                };
                format!("{count}/{}{state}", column.max)
            } else {
                count.to_string()
            };
            if self.is_mine(cx) || self.is_filtered() {
                info = format!("{}件  全体 {info}", cards.len());
            }
            for (epic, _) in epics.iter().filter(|(_, column)| *column == i) {
                if !cards.contains(epic) {
                    cards.push(*epic);
                }
            }
            let id = format!("col:{i}");
            let starts_closed = column.rank != 0;
            let is_closed = starts_closed != self.toggled.contains(&id) && !self.is_filtered();
            // 課題が並んだ後は、1行空けて次の列と分ける
            if rows.last().is_some_and(|row: &Row| row.issue.is_some()) {
                rows.push(Row::default());
            }
            rows.push(Row {
                id,
                title: column.name.clone(),
                info,
                is_warning: has_limit && count >= column.max,
                right: if column.rank == DONE {
                    format!("直近{}日", cx.config.done_days)
                } else {
                    String::new()
                },
                mark: if is_closed { "+" } else { "-" },
                is_selectable: is_closed && !cards.is_empty(),
                color: match column.rank {
                    0 => BLUE,
                    DONE => GREEN,
                    _ => TEXT,
                },
                ..Row::default()
            });
            if !is_closed {
                rows.extend(self.outline(&cards, &format!("{i}/")));
            }
        }
        if !has_rest {
            self.add_rest(cx, &mut rows);
        }
        rows
    }

    /// Jiraのボードで、どの列にも割り当てられていない状態の課題
    fn add_rest(&self, cx: &Cx, rows: &mut Vec<Row>) {
        let issues = self.cards().iter().enumerate();
        let rest = issues.filter(|(_, issue)| {
            let status = &issue.fields.status;
            let is_epic = !cx.is_card(issue) || cx.board.epic_column(status).is_some();
            !cx.has_column(status)
                && !status.is_done()
                && !(issue.fields.kind.hierarchy_level > 0 && is_epic)
        });
        let rest: Vec<usize> = rest.map(|(index, _)| index).collect();
        // 列の設定を取得する前は、どの状態にも列がない
        if rest.is_empty() || cx.columns().is_empty() {
            return;
        }
        let shown = rest
            .iter()
            .filter(|i| self.matches(cx, &self.issues[**i]))
            .copied()
            .collect::<Vec<_>>();
        let info = if self.is_mine(cx) || self.is_filtered() {
            format!("{}件  全体 {}", shown.len(), rest.len())
        } else {
            rest.len().to_string()
        };
        let id = String::from("col:rest");
        let is_closed = !self.toggled.contains(&id) && !self.is_filtered();
        if rows.last().is_some_and(|row| row.issue.is_some()) {
            rows.push(Row::default());
        }
        rows.push(Row {
            id,
            title: "ボードの列にない状態".into(),
            info,
            mark: if is_closed { "+" } else { "-" },
            is_selectable: is_closed && !shown.is_empty(),
            color: TEXT,
            ..Row::default()
        });
        if !is_closed {
            rows.extend(self.outline(&shown, "rest/"));
        }
    }

    pub fn selected(&self) -> Option<&Issue> {
        self.issues.get(self.rows.get(self.current)?.issue?)
    }

    /// 一番近い課題へ移る。なければ、選べる見出しへ移る。下の行を先に探す
    fn settle(&mut self) {
        let find = |is_wanted: fn(&Row) -> bool| {
            let is_wanted = |i: &usize| is_wanted(&self.rows[*i]);
            let below = (self.current..self.rows.len()).find(is_wanted);
            below.or_else(|| (0..self.current).rev().find(is_wanted))
        };
        if let Some(index) = find(Row::is_card).or_else(|| find(|row| row.is_selectable)) {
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

    /// カーソルのある列を、閉じるか開く
    fn fold(&mut self, cx: &Cx, closes: bool) {
        if self.is_filtered() || self.rows.is_empty() {
            return;
        }
        let mut above = self.rows[..=self.current].iter();
        self.current = above.rposition(|row| row.issue.is_none()).unwrap_or(0);
        let row = &mut self.rows[self.current];
        if (row.mark == "+") == closes {
            return;
        }
        row.is_selectable = true;
        let id = row.id.clone();
        if !self.toggled.remove(&id) {
            self.toggled.insert(id.clone());
        }
        if closes {
            return self.build(cx);
        }
        self.rows[self.current].id.clear();
        self.build(cx);
        let heading = self.rows.iter().position(|row| row.id == id).unwrap_or(0);
        let inside = self.rows.iter().skip(heading + 1);
        let mut inside = inside.take_while(|row| row.issue.is_some());
        if let Some(count) = inside.position(Row::is_card) {
            self.current = heading + 1 + count;
        }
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
            Key::Esc if self.is_filtered() => {
                self.filter = Edit::default();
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
                "m 自分/全員",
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
                let open = count(&|issue| {
                    cx.is_card(issue) && !issue.fields.status.is_done() && self.matches(cx, issue)
                });
                format!("{}  {open}{more}件", cx.board.name)
            }
            Kind::List => format!("{}{more}件", self.card_count),
        };
        if !self.filter.value().is_empty() {
            text += &format!("  /{}", self.filter.value());
        }
        if self.is_mine(cx) {
            text += "  自分のみ";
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
                None if self.is_mine(cx) || self.is_filtered() => {
                    "条件に合う課題がありません".into()
                }
                None => "課題がありません".into(),
            };
            return canvas.frame((top, bottom), BASE, |canvas, top, bottom| {
                let lines = paragraph(on(BASE).fg(DIM), &message, canvas.width() - 2);
                canvas.lines(top, bottom, &lines, BASE);
            });
        }
        let h = bottom - top;
        // 一覧の枠も含めた行数
        let count = self.screen_lines().len() + canvas.frame_rows();
        let mut preview_height = 0;
        if self.has_preview && !self.is_filtering && h >= 20 {
            preview_height = (h * 2 / 5).min(18);
            if count < h - preview_height {
                preview_height = (h - count.max(h / 3) - 1).min(h * 3 / 5);
            }
        }
        let list_bottom = bottom - preview_height;
        canvas.frame((top, list_bottom), BASE, |canvas, top, bottom| {
            self.draw_rows(cx, canvas, top, bottom);
        });
        if preview_height > 0 {
            preview::draw(cx, canvas, self.selected(), list_bottom, bottom);
        }
    }

    /// 画面の各行に出す行の番号。`None`は、親子のまとまりの間の線
    fn screen_lines(&self) -> Vec<Option<usize>> {
        let mut lines = Vec::with_capacity(self.rows.len() * 2);
        for (i, row) in self.rows.iter().enumerate() {
            let is_first = i == 0 || self.rows[i - 1].issue.is_none();
            if row.issue.is_some() && row.depth == 0 && !is_first {
                lines.push(None);
            }
            lines.push(Some(i));
        }
        lines
    }

    fn draw_rows(&mut self, cx: &Cx, canvas: &mut Canvas, top: usize, bottom: usize) {
        let list_height = bottom - top;
        let lines = self.screen_lines();
        let current = lines.iter().position(|line| *line == Some(self.current));
        let current = current.unwrap_or(0);
        self.top = scroll(self.top, current, lines.len(), list_height);
        // 列や枝の最初の課題を選んだときに、見出しと親が隠れないようにする
        if current == self.top {
            while self.top > 0
                && current - self.top + 1 < list_height
                && !lines[self.top - 1].is_some_and(|i| self.rows[i].is_card())
            {
                self.top -= 1;
            }
        }
        let rows = self.rows.iter().filter_map(|row| row.issue);
        let keys = rows.map(|index| width(&self.issues[index].key));
        let key_width = keys.max().unwrap_or(0);
        let kinds = self.rows.iter().filter_map(|row| row.issue);
        let kinds = kinds.map(|i| width(&kind_seg(&self.issues[i].fields.kind, BASE).text));
        let kind_width = kinds.max().unwrap_or(0);
        for y in 0..list_height {
            let index = match lines.get(self.top + y) {
                Some(Some(index)) => *index,
                line => {
                    canvas.line(top + y, &Line::blank(BASE));
                    if line.is_some() {
                        canvas.rule(top + y);
                    }
                    continue;
                }
            };
            let row = &self.rows[index];
            let is_current = index == self.current && row.is_selectable;
            let bg = if is_current {
                SELECT
            } else if row.issue.is_none() {
                BAR
            } else {
                BASE
            };
            let line = match row.issue.map(|index| &self.issues[index]) {
                None => heading_line(row, bg),
                Some(issue) => {
                    let has_column = self.kind == Kind::List || cx.has_column(&issue.fields.status);
                    issue_line(
                        row,
                        issue,
                        bg,
                        canvas.width() >= 48,
                        key_width,
                        kind_width,
                        has_column,
                    )
                }
            };
            canvas.line(top + y, &line);
            if is_current {
                canvas.put(0, top + y, 1, accent(bg), ">");
            }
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

fn heading_line(row: &Row, bg: Color) -> Line {
    if row.mark.is_empty() {
        return Line::blank(BASE);
    }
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
            seg(bold(text.fg(row.color)), format!("{}  ", row.title)),
            seg(info, &row.info),
        ],
    )
    .right(vec![seg(dim, &row.right)])
}

fn issue_line(
    row: &Row,
    issue: &Issue,
    bg: Color,
    is_wide: bool,
    key_width: usize,
    kind_width: usize,
    has_column: bool,
) -> Line {
    let (text, dim) = (on(bg), on(bg).fg(DIM));
    let fields = &issue.fields;
    let mut kind = kind_seg(&fields.kind, bg);
    kind.text = pad(&kind.text, kind_width) + " ";
    let key = "  ".repeat(row.depth) + &pad(&issue.key, key_width) + " ";
    let key = seg(dim, key);
    if row.is_context {
        let line = Line::new(bg, vec![key, kind, seg(dim, &fields.summary)]);
        // 親は別の列にあることが多いので、状態を添える
        return line.right(vec![seg(dim, fit(&fields.status.name, 10))]);
    }
    let mut priority = priority_seg(fields.priority.as_ref(), bg);
    priority.text = pad(&priority.text, 2) + " ";
    let line = Line::new(bg, vec![key, kind, priority, seg(text, &fields.summary)]);
    if !has_column {
        // 見出しから状態が分からないので、代わりに添える
        return line.right(vec![seg(dim, fit(&fields.status.name, 10))]);
    }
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
        assert!(board_jql(&board, "APP", 14).starts_with("project = \"APP\" AND"));
        board.filter.id = "7".into();
        board.sub_query.query = "fixVersion is EMPTY OR fixVersion in unreleasedVersions()".into();
        assert_eq!(
            board_jql(&board, "APP", 14),
            "filter = 7 AND (fixVersion is EMPTY OR fixVersion in unreleasedVersions()) AND (statusCategory != Done OR statusCategoryChangedDate >= -14d) ORDER BY Rank ASC"
        );
    }
}
