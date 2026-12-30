//! リリースタブと、リリースの実行。

use std::collections::HashMap;

use jiff::Timestamp;
use serde_json::{Map, json};

use super::{
    App, Cx, FRESH, Key, Layer,
    draw::{
        BAR, BASE, BLUE, Canvas, DIM, GREEN, Line, ORANGE, PANEL, SELECT, Seg, accent, bold, on,
        pad, pad_left, paragraph, scroll, seg, short_name, status_color, width,
    },
    edit::Edit,
    issues::{IssueTab, Kind, ListPage},
    picker::{BAD_DATE, Form, Item, Picker, is_date_or_empty},
    preview, sync_seg,
};
use crate::{
    jira::{Client, Error, Issue, Result, Version, VersionPage},
    time,
};

pub const HINTS: [&str; 7] = [
    "j/k 移動",
    "Enter 課題一覧へ",
    "R リリースする",
    "n 新規作成",
    "e 編集",
    "y リリースノートをコピー",
    "? 他",
];

/// 1回のリリースで動かす、未完了の課題の上限
const MOVE_LIMIT: usize = 1000;

type Issues = (Vec<Issue>, bool);

#[derive(Default)]
pub struct ReleaseTab {
    open: Vec<Version>,
    released: VersionPage,
    is_unfolded: bool,
    current: usize,
    top: usize,
    at: Option<Timestamp>,
    is_loading: bool,
    error: Option<Error>,
    is_admin: bool,
    /// バージョンの課題。取得中は`None`
    issues: HashMap<String, Option<Result<Issues>>>,
    /// 課題を取得しようとしているバージョン
    target: Option<String>,
}

#[derive(Clone, Copy)]
enum Row<'a> {
    OpenHeading,
    ReleasedHeading,
    Version(&'a Version),
}

fn version_jql(id: &str) -> String {
    format!("fixVersion = {id} ORDER BY Rank ASC")
}

impl ReleaseTab {
    /// 次に表示するときに、取得し直す
    pub fn expire(&mut self) {
        self.at = None;
        self.error = None;
        self.issues.clear();
        self.target = None;
    }

    pub fn load(&mut self, cx: &mut Cx, is_forced: bool) {
        let elapsed = self
            .at
            .map(|at| Timestamp::now().duration_since(at).unsigned_abs());
        let is_fresh = elapsed.is_some_and(|time| time < FRESH);
        if self.is_loading || (is_fresh && !is_forced) {
            return;
        }
        if cx.project.is_empty() {
            let message = "ボードにプロジェクトがありません。設定の project に指定してください";
            self.error = Some(Error::Other(message.into()));
            return;
        }
        let count = if self.is_unfolded { 50 } else { 1 };
        let project = cx.project.clone();
        let work = move |client: &Client| {
            Ok((
                client
                    .versions(&project, "unreleased", "sequence", 100)?
                    .values,
                client.versions(&project, "released", "-releaseDate", count)?,
                client.can_admin_project(&project)?,
            ))
        };
        self.is_loading = true;
        cx.call(work, |app, result: Result<_>| {
            let Some((tab, cx)) = app.release_tab() else {
                return;
            };
            tab.is_loading = false;
            tab.error = result.as_ref().err().cloned();
            let (open, released, is_admin) = match result {
                Ok(result) => result,
                Err(error) => return cx.fail(&error),
            };
            let id = tab.selected().map(|version| version.id.clone());
            tab.expire();
            tab.at = Some(Timestamp::now());
            (tab.open, tab.released, tab.is_admin) = (open, released, is_admin);
            let is_same = |row: &Row| {
                matches!(row, Row::Version(v) if id.as_ref().is_none_or(|id| v.id == *id))
            };
            // リリースなどで消えたら、最初のバージョンを選ぶ。0行目は見出し
            tab.current = tab.rows().iter().position(is_same).unwrap_or(1);
        });
    }

    fn rows(&self) -> Vec<Row<'_>> {
        let mut rows = vec![Row::OpenHeading];
        rows.extend(self.open.iter().map(Row::Version));
        rows.push(Row::ReleasedHeading);
        if self.is_unfolded {
            rows.extend(self.released.values.iter().map(Row::Version));
        }
        rows
    }

    fn selected(&self) -> Option<&Version> {
        match self.rows().get(self.current) {
            Some(Row::Version(version)) => Some(version),
            _ => None,
        }
    }

    /// 選んでいるバージョンの課題を、まだ持っていなければ取得する
    pub fn sync(&mut self, cx: &mut Cx) {
        if self.at.is_none() && self.error.is_none() {
            self.load(cx, false);
        }
        let id = self.selected().map(|version| version.id.clone());
        if self.target == id || self.at.is_none() {
            return;
        }
        self.target.clone_from(&id);
        let Some(id) = id.filter(|id| !self.issues.contains_key(id)) else {
            return;
        };
        cx.after(preview::DELAY, move |app| {
            let Some((tab, cx)) = app.release_tab() else {
                return;
            };
            if tab.target.as_ref() != Some(&id) {
                return;
            }
            tab.issues.insert(id.clone(), None);
            let jql = version_jql(&id);
            cx.call(
                move |client| client.search(&jql, 200),
                move |app, issues| {
                    if let Some((tab, _)) = app.release_tab()
                        && let Some(slot) = tab.issues.get_mut(&id)
                    {
                        *slot = Some(issues);
                    }
                },
            );
        });
    }

    pub fn key(&mut self, cx: &mut Cx, key: &Key) -> bool {
        let selected = self.selected().cloned();
        match (key, selected) {
            (Key::Down | Key::Ctrl('n') | Key::Char('j'), _) => {
                self.current = (self.current + 1).min(self.rows().len() - 1);
            }
            // 最初の見出しは開閉できないので、選ばない
            (Key::Up | Key::Ctrl('p') | Key::Char('k'), _) => {
                self.current = self.current.saturating_sub(1).max(1);
            }
            (Key::Enter, None) => self.toggle(cx),
            (Key::Enter, Some(version)) => {
                let title = format!("{} の課題", version.name);
                let jql = version_jql(&version.id);
                let mut list = IssueTab::new(cx, Kind::List, &title, &jql, String::new());
                list.load(cx, true);
                let page = ListPage {
                    list,
                    is_search: false,
                };
                cx.push(Layer::List(Box::new(page)));
            }
            (Key::Char(side @ ('h' | 'l')), _) => {
                if self.is_unfolded == (*side == 'h') {
                    self.toggle(cx);
                }
            }
            (Key::Char('n'), _) if self.is_allowed(cx) => edit(cx, None),
            (Key::Char('e'), Some(version)) if self.is_allowed(cx) => edit(cx, Some(version)),
            (Key::Char('R'), Some(version)) if self.is_allowed(cx) => self.release(cx, version),
            (Key::Char('y'), Some(version)) => copy_notes(cx, version),
            (Key::Char('n' | 'e' | 'R' | 'y'), _) => {}
            _ => return false,
        }
        true
    }

    fn is_allowed(&self, cx: &mut Cx) -> bool {
        if self.at.is_none() {
            cx.warn("リリース情報を取得できていません");
        } else if !self.is_admin {
            let project = &cx.project;
            cx.warn(format!(
                "{project} のプロジェクト管理権限がないため、閲覧のみです"
            ));
        }
        self.at.is_some() && self.is_admin
    }

    fn toggle(&mut self, cx: &mut Cx) {
        self.is_unfolded = !self.is_unfolded;
        let heading = self.open.len() + 1;
        self.current = if self.is_unfolded {
            heading
        } else {
            self.current.min(heading)
        };
        if self.is_unfolded && self.released.values.len() < self.released.total {
            self.is_loading = false;
            self.load(cx, true);
        }
    }

    fn release(&self, cx: &mut Cx, version: Version) {
        if version.released {
            return cx.warn(format!("{} はリリース済みです", version.name));
        }
        // 予定日が同じか後の、最初のバージョンを勧める
        let others: Vec<_> = self
            .open
            .iter()
            .filter(|v| v.id != version.id)
            .cloned()
            .collect();
        let later = others
            .iter()
            .find(|v| v.release_date >= version.release_date);
        let mut run = ReleaseRun {
            next: later.or(others.first()).cloned(),
            others,
            version,
            open: Vec::new(),
            other: None,
            date: Edit::new(time::today().to_string()),
            confirm: Edit::default(),
            choice: Choice::Next,
            focus: Focus::Confirm,
            is_running: false,
            error: None,
        };
        if run.next.is_none() {
            run.choice = Choice::Keep;
        }
        let id = run.version.id.clone();
        cx.say("未完了の課題を確認中");
        let work = move |client: &Client| {
            let jql = format!("fixVersion = {id} AND statusCategory != Done ORDER BY Rank ASC");
            match client.search(&jql, MOVE_LIMIT)? {
                (_, true) => Err(Error::Other(format!(
                    "未完了の課題が{MOVE_LIMIT}件を超えるため、ブラウザでリリースしてください"
                ))),
                (issues, false) => Ok(issues),
            }
        };
        cx.call(work, |app, issues| match issues {
            Ok(issues) => {
                app.cx.note.clear();
                if app.layers.is_empty() {
                    run.open = issues.into_iter().map(|issue| issue.key).collect();
                    if !run.open.is_empty() {
                        run.focus = Focus::Choice;
                    }
                    app.cx.push(Layer::Run(Box::new(run)));
                }
            }
            Err(error) => app.cx.fail(&error),
        });
    }

    pub fn status(&self, cx: &Cx) -> (String, Seg) {
        let mut text = format!("{}  未リリース {}", cx.project, self.open.len());
        if self.at.is_some() && !self.is_admin {
            text += "  閲覧のみ";
        }
        let is_offline = self.error == Some(Error::Offline);
        (text, sync_seg(self.at, self.is_loading, is_offline))
    }

    pub fn draw(&mut self, _cx: &Cx, canvas: &mut Canvas, top: usize, bottom: usize) {
        if self.at.is_none() && self.open.is_empty() {
            let error = self.error.as_ref().map(ToString::to_string);
            let message = error.unwrap_or_else(|| "読み込み中".into());
            return canvas.frame((top, bottom), BASE, |canvas, top, bottom| {
                let lines = paragraph(on(BASE).fg(DIM), &message, canvas.width() - 2);
                canvas.lines(top, bottom, &lines, BASE);
            });
        }
        let h = bottom - top;
        let list_height = if h < 14 {
            h
        } else {
            (self.rows().len() + 1 + canvas.frame_rows()).min(h / 2)
        };
        let list_bottom = top + list_height;
        canvas.frame((top, list_bottom), BASE, |canvas, top, bottom| {
            self.draw_rows(canvas, top, bottom);
        });
        if list_bottom < bottom {
            canvas.frame((list_bottom, bottom), PANEL, |canvas, top, bottom| {
                let lines = self.detail(canvas.width(), bottom - top);
                canvas.lines(top, bottom, &lines, PANEL);
            });
        }
    }

    fn draw_rows(&mut self, canvas: &mut Canvas, top: usize, bottom: usize) {
        let (w, list_height) = (canvas.width(), bottom - top);
        let rows = self.rows();
        let first = match self.current {
            1 => 0, // 最初の見出しも見えるようにする
            current => scroll(self.top, current, rows.len(), list_height),
        };
        let names = rows.iter().filter_map(|row| match row {
            Row::Version(version) => Some(width(&version.name)),
            _ => None,
        });
        let name_width = names.max().unwrap_or(0).min(w / 3);
        for y in 0..list_height {
            let index = first + y;
            let Some(row) = rows.get(index) else {
                canvas.line(top + y, &Line::blank(BASE));
                continue;
            };
            let is_current = index == self.current;
            let bg = match row {
                _ if is_current => SELECT,
                Row::Version(_) => BASE,
                _ => PANEL,
            };
            canvas.line(top + y, &self.row_line(*row, bg, w >= 48, name_width));
            if is_current {
                canvas.put(0, top + y, 1, accent(bg), ">");
            }
        }
        self.top = first;
    }

    fn row_line(&self, row: Row, bg: ratatui::style::Color, is_wide: bool, names: usize) -> Line {
        let (text, dim) = (on(bg), on(bg).fg(DIM));
        match row {
            Row::OpenHeading => {
                let right = if is_wide {
                    "完了    予定日      残り"
                } else {
                    ""
                };
                let left = vec![
                    seg(dim, "- "),
                    seg(bold(text), "未リリース  "),
                    seg(dim, self.open.len().to_string()),
                ];
                Line::new(bg, left).right(vec![seg(dim, right)])
            }
            Row::ReleasedHeading => {
                let latest = self.released.values.first();
                let latest =
                    latest.map(|v| format!("最新 {}  {}", v.name, short_date(&v.release_date)));
                let left = vec![
                    seg(dim, if self.is_unfolded { "- " } else { "+ " }),
                    seg(bold(text.fg(GREEN)), "リリース済み  "),
                    seg(dim, self.released.total.to_string()),
                ];
                Line::new(bg, left).right(vec![seg(dim, latest.unwrap_or_default())])
            }
            Row::Version(version) => {
                let count = version
                    .count
                    .map(|count| format!("{}/{}", count.done, count.total()));
                let count = count.unwrap_or_default();
                let (left, is_late) = match version.released {
                    true => (String::new(), false),
                    false => remaining(&version.release_date),
                };
                let left_style = if is_late { text.fg(ORANGE) } else { dim };
                let name = seg(text, pad(&version.name, names) + "  ");
                if !is_wide {
                    return Line::new(bg, vec![name]).right(vec![
                        seg(text, count + " "),
                        seg(left_style, pad_left(&left, 9)),
                    ]);
                }
                Line::new(bg, vec![name, seg(text, &version.description)]).right(vec![
                    seg(text, pad_left(&count, 7)),
                    seg(dim, pad_left(&short_date(&version.release_date), 10)),
                    seg(left_style, pad_left(&left, 10)),
                ])
            }
        }
    }

    fn detail(&self, w: usize, h: usize) -> Vec<Line> {
        let Some(version) = self.selected() else {
            return Vec::new();
        };
        let (text, dim) = (on(PANEL), on(PANEL).fg(DIM));
        let when = match (&*version.release_date, version.released) {
            ("", _) => "日付なし".into(),
            (date, true) => format!("{date} リリース"),
            (date, false) => format!("{date} 予定"),
        };
        let mut out = vec![Line::text(accent(PANEL), &version.name).right(vec![seg(dim, when)])];
        if let Some(count) = version.count {
            let rest = count.to_do + count.unmapped;
            let label = format!(
                "完了 {}  進行 {}  未着手 {rest}",
                count.done, count.in_progress
            );
            let bar = w.saturating_sub(32);
            if bar >= 8 && count.total() > 0 {
                let done = bar * count.done / count.total();
                let progress = bar * count.in_progress / count.total();
                let block = |color, n| seg(on(color), " ".repeat(n));
                let blocks = vec![
                    block(GREEN, done),
                    block(BLUE, progress),
                    block(DIM, bar - done - progress),
                ];
                out.push(Line::new(PANEL, blocks).right(vec![seg(dim, label)]));
            } else {
                out.push(Line::text(dim, label));
            }
        }
        let mut description = Vec::new();
        if !version.description.is_empty() {
            let lines = version
                .description
                .lines()
                .flat_map(|line| paragraph(text, line, w - 2));
            description = vec![Line::section(accent(PANEL), "説明")];
            description.extend(lines.take(3));
        }
        match self.issues.get(&version.id) {
            Some(Some(Ok((issues, has_more)))) => {
                let room = h.saturating_sub(out.len() + description.len());
                out.extend(issue_summary(issues, *has_more, w, room));
            }
            Some(Some(Err(error))) => out.extend(paragraph(dim, &error.to_string(), w - 2)),
            _ => out.push(Line::text(dim, "読み込み中")),
        }
        out.extend(description);
        out
    }
}

/// 未完了と完了に分けた課題。`room`行に収める
fn issue_summary(issues: &[Issue], has_more: bool, w: usize, room: usize) -> Vec<Line> {
    let (text, dim) = (on(PANEL), on(PANEL).fg(DIM));
    if issues.is_empty() {
        return vec![Line::text(dim, "課題はありません")];
    }
    let (done, open): (Vec<_>, Vec<_>) = issues.iter().partition(|i| i.fields.status.is_done());
    let statuses = issues.iter().map(|issue| width(&issue.fields.status.name));
    let status_width = statuses.max().unwrap_or(0).min(10);
    let mut out = Vec::new();
    let mut list = |title: &str, color, issues: &[&Issue], room: usize| {
        if room < 2 || issues.is_empty() {
            return 0;
        }
        let more = if has_more { "+" } else { "" };
        out.push(Line::section(
            text.fg(color),
            format!("{title} {}{more}", issues.len()),
        ));
        for (i, issue) in issues.iter().enumerate() {
            if i + 2 == room && issues.len() + 1 > room {
                out.push(Line::text(dim, format!("他 {}件", issues.len() - i)));
                break;
            }
            let fields = &issue.fields;
            let key = seg(dim, format!("{} ", issue.key));
            let mut line = Line::new(PANEL, vec![key, seg(text, &fields.summary)]);
            if w >= 48 {
                let status = pad(&fields.status.name, status_width) + " ";
                line.right = vec![
                    seg(text.fg(status_color(&fields.status)), status),
                    seg(text, pad(short_name(fields.assignee.as_ref()), 6)),
                ];
            }
            out.push(line);
        }
        out.len()
    };
    let for_open = if done.is_empty() {
        room
    } else {
        room.saturating_sub(done.len() + 1).max(room / 2)
    };
    let used = list("未完了", ORANGE, &open, for_open);
    list("完了", GREEN, &done, room.saturating_sub(used));
    out
}

/// `あと11日`、`2日超過`。過ぎていれば`true`
fn remaining(date: &str) -> (String, bool) {
    let Some(date) = time::parse_date(date) else {
        return (String::new(), false);
    };
    match time::days(time::today(), date) {
        0 => ("今日".into(), false),
        n @ 1.. => (format!("あと{n}日"), false),
        n => (format!("{}日超過", -n), true),
    }
}

/// 半年以上離れた、別の年の日付にだけ年を付ける
fn short_date(date: &str) -> String {
    let Some(date) = time::parse_date(date) else {
        return String::new();
    };
    let today = time::today();
    let is_far = time::days(today, date).abs() > 180 && today.year() != date.year();
    date.strftime(if is_far { "%y-%m-%d" } else { "%m-%d" })
        .to_string()
}

fn edit(cx: &mut Cx, version: Option<Version>) {
    let title = match &version {
        Some(version) => format!("{} を編集", version.name),
        None => "新しいバージョン".into(),
    };
    let old = version.clone().unwrap_or_default();
    let inputs = vec![
        ("名前", Edit::new(old.name)),
        ("開始日", Edit::new(&*old.start_date)),
        ("リリース日", Edit::new(&*old.release_date)),
        ("説明", Edit::new(old.description)),
    ];
    let check = |values: &[String]| {
        let [name, start, release, _] = values else {
            return None;
        };
        if name.is_empty() {
            Some("名前を入力してください".into())
        } else if !is_date_or_empty(start) || !is_date_or_empty(release) {
            Some(BAD_DATE.into())
        } else if !start.is_empty() && !release.is_empty() && start > release {
            Some("開始日がリリース日より後になっています".into())
        } else {
            None
        }
    };
    let submit = move |app: &mut App, values: Vec<String>| {
        let mut fields = Map::new();
        fields.insert("name".into(), json!(values[0]));
        fields.insert("description".into(), json!(values[3]));
        for (name, value, old) in [
            ("startDate", &values[1], &old.start_date),
            ("releaseDate", &values[2], &old.release_date),
        ] {
            // 空の文字列を送ると、設定済みの日付が消える
            if !value.is_empty() || !old.is_empty() {
                fields.insert(name.into(), json!(value));
            }
        }
        let project = app.cx.project.clone();
        app.cx.write(
            move |client| match version {
                Some(version) => client.update_version(&version.id, fields),
                None => client.create_version(&project, fields),
            },
            move |app| {
                app.cx.say(format!("{} を保存しました", values[0]));
                if let Some((tab, cx)) = app.release_tab() {
                    tab.load(cx, true);
                }
            },
        );
    };
    cx.push(Layer::Form(Form::new(
        title,
        "日付は YYYY-MM-DD",
        inputs,
        check,
        submit,
    )));
}

fn copy_notes(cx: &mut Cx, version: Version) {
    let jql = version_jql(&version.id);
    cx.call(
        move |client| client.search(&jql, 1000),
        move |app, result| match result {
            Ok((issues, _)) => {
                let notes = release_notes(&version, &issues, |key| app.cx.issue_url(key));
                app.cx
                    .copy(notes, &format!("リリースノート ({}件) ", issues.len()));
            }
            Err(error) => app.cx.fail(&error),
        },
    );
}

/// 作業タイプごとにまとめたMarkdown
fn release_notes(version: &Version, issues: &[Issue], url: impl Fn(&str) -> String) -> String {
    let mut out = format!("## {}", version.name);
    if !version.release_date.is_empty() {
        out += &format!(" ({})", version.release_date);
    }
    out.push('\n');
    if !version.description.is_empty() {
        out += &format!("\n{}\n", version.description);
    }
    let mut kinds: Vec<&str> = Vec::new();
    for issue in issues {
        if !kinds.contains(&&*issue.fields.kind.name) {
            kinds.push(&issue.fields.kind.name);
        }
    }
    for kind in kinds {
        out += &format!("\n### {kind}\n\n");
        for issue in issues.iter().filter(|issue| issue.fields.kind.name == kind) {
            out += &format!(
                "- [{}]({}) {}\n",
                issue.key,
                url(&issue.key),
                issue.fields.summary
            );
        }
    }
    out
}

#[derive(Clone, Copy, PartialEq)]
enum Choice {
    /// 勧めたバージョンへ移す
    Next,
    /// 選んだバージョンへ移す
    Other,
    /// 移さない
    Keep,
}

#[derive(Clone, Copy, PartialEq)]
enum Focus {
    Date,
    Choice,
    Confirm,
}

/// バージョンをリリースするパネル
pub struct ReleaseRun {
    version: Version,
    /// 未完了の課題のキー
    open: Vec<String>,
    /// ほかの未リリースのバージョン
    others: Vec<Version>,
    next: Option<Version>,
    other: Option<Version>,
    date: Edit,
    confirm: Edit,
    choice: Choice,
    focus: Focus,
    is_running: bool,
    error: Option<&'static str>,
}

impl ReleaseRun {
    fn target(&self) -> Option<&Version> {
        match self.choice {
            _ if self.open.is_empty() => None,
            Choice::Next => self.next.as_ref(),
            Choice::Other => self.other.as_ref(),
            Choice::Keep => None,
        }
    }

    pub fn key(&mut self, cx: &mut Cx, id: u64, key: &Key) -> bool {
        if self.is_running {
            return true;
        }
        self.error = None;
        let has_choice = !self.open.is_empty();
        match (key, self.focus) {
            (Key::Esc, _) => return false,
            (Key::Enter, Focus::Choice) if self.choice == Choice::Other => self.pick_other(cx, id),
            (Key::Enter, Focus::Date | Focus::Confirm) => self.run(cx, id),
            (Key::Tab, Focus::Date) | (Key::BackTab, Focus::Confirm) if has_choice => {
                self.focus = Focus::Choice;
            }
            (Key::Tab, Focus::Confirm) | (Key::BackTab, Focus::Choice) => self.focus = Focus::Date,
            (Key::BackTab, Focus::Confirm) => self.focus = Focus::Date,
            (Key::Tab | Key::BackTab, _) | (Key::Enter, Focus::Choice) => {
                self.focus = Focus::Confirm;
            }
            (Key::Char('j') | Key::Down | Key::Ctrl('n'), Focus::Choice) => {
                self.choice = match self.choice {
                    Choice::Next => Choice::Other,
                    _ => Choice::Keep,
                };
            }
            (Key::Char('k') | Key::Up | Key::Ctrl('p'), Focus::Choice) => {
                self.choice = match self.choice {
                    _ if self.next.is_none() => Choice::Keep,
                    Choice::Keep => Choice::Other,
                    _ => Choice::Next,
                };
            }
            (_, Focus::Choice) => {}
            (_, Focus::Date) => _ = self.date.key(key),
            (_, Focus::Confirm) => _ = self.confirm.key(key),
        }
        true
    }

    fn pick_other(&self, cx: &mut Cx, id: u64) {
        let items = self.others.iter().map(|version| {
            let date = short_date(&version.release_date);
            let note = if date.is_empty() {
                date
            } else {
                date + " 予定"
            };
            Item::new(&version.name, &version.id).note(note)
        });
        let picker = Picker::new(
            "移す先のバージョン",
            items.collect(),
            move |app, chosen| {
                if let Some(Layer::Run(run)) = app.layer(id) {
                    run.other = run
                        .others
                        .iter()
                        .find(|version| version.id == chosen)
                        .cloned();
                    run.focus = Focus::Confirm;
                }
            },
        );
        cx.push(Layer::Picker(picker));
    }

    fn run(&mut self, cx: &mut Cx, id: u64) {
        let date = self.date.value().to_owned();
        let target = self.target().cloned();
        if date.is_empty() || !is_date_or_empty(&date) {
            self.error = Some("リリース日を YYYY-MM-DD で入力してください");
        } else if !self.open.is_empty() && self.choice != Choice::Keep && target.is_none() {
            self.error = Some("移す先のバージョンを選んでください");
        } else if self.confirm.value() != self.version.name {
            self.error = Some("確定するにはバージョン名を入力してください");
        }
        if self.error.is_some() {
            return;
        }
        self.is_running = true;
        let from = self.version.id.clone();
        let keys = if target.is_some() {
            self.open.clone()
        } else {
            Vec::new()
        };
        let to = target
            .as_ref()
            .map(|version| version.id.clone())
            .unwrap_or_default();
        let work = move |client: &Client| {
            for (moved, key) in keys.iter().enumerate() {
                if let Err(error) = client.move_fix_version(key, &from, &to) {
                    return (moved, Err(format!("{key} を移せませんでした: {error}")));
                }
            }
            let fields = Map::from_iter([
                ("released".into(), json!(true)),
                ("releaseDate".into(), json!(date)),
            ]);
            let result = client.update_version(&from, fields);
            (keys.len(), result.map_err(|error| error.to_string()))
        };
        let name = self.version.name.clone();
        let to = target.map(|version| version.name).unwrap_or_default();
        cx.call(work, move |app, (moved, result)| {
            // 失敗したときも閉じる。開き直すと、残っている課題から続けられる
            app.close(id);
            match result {
                Ok(()) => {
                    let mut note = format!("{name} をリリースしました");
                    if moved > 0 {
                        note += &format!(" ({moved}件を {to} へ移動)");
                    }
                    app.cx.say(note);
                }
                Err(error) => {
                    let mut note = format!("{error}。リリースは完了していません");
                    if moved > 0 {
                        note += &format!("。{moved}件は {to} へ移動済みです");
                    }
                    app.cx.warn(note);
                }
            }
            for list in app.lists().0 {
                list.at = None;
            }
            if let Some((tab, cx)) = app.release_tab() {
                tab.load(cx, true);
            }
        });
    }

    pub fn draw(&self, canvas: &mut Canvas) {
        let (w, h) = (canvas.width(), canvas.height());
        let (bar, dim) = (on(BAR), on(BAR).fg(DIM));
        let name = &self.version.name;
        let mark = |focus| seg(accent(BAR), if self.focus == focus { "> " } else { "  " });
        let count = self.open.len();
        let title = if self.is_running {
            let text = format!("{name} をリリース中。そのままお待ちください");
            Line::text(bold(bar), text)
        } else if let Some(error) = self.error {
            Line::text(bar.fg(ORANGE), error)
        } else {
            let state = if count > 0 {
                seg(bar.fg(ORANGE), format!("{count}件が未完了"))
            } else {
                seg(bar.fg(GREEN), "すべて完了")
            };
            Line::text(bold(bar), format!("{name} をリリース")).right(vec![state])
        };
        let planned = time::parse_date(&self.version.release_date);
        let gap = planned.zip(time::parse_date(self.date.value()));
        let gap = match gap.map(|(planned, date)| time::days(date, planned)) {
            Some(0) | None => String::new(),
            Some(n @ 1..) => format!("予定より{n}日早い"),
            Some(n) => format!("予定より{}日遅い", -n),
        };
        let date = Line::new(BAR, vec![mark(Focus::Date), seg(dim, "リリース日")]);
        let mut lines = vec![title, date.right(vec![seg(dim, gap)])];
        if count > 0 {
            lines.push(Line::text(
                dim,
                format!("  未完了の{count}件をどうしますか"),
            ));
            let planned = |version: &Version| match short_date(&version.release_date) {
                date if date.is_empty() => date,
                date => format!("{date} 予定"),
            };
            let other = self.other.as_ref();
            for (choice, text, note) in [
                match &self.next {
                    Some(next) => (Choice::Next, format!("{} へ移す", next.name), planned(next)),
                    None => (
                        Choice::Next,
                        "移せる未リリースのバージョンがありません".into(),
                        String::new(),
                    ),
                },
                (
                    Choice::Other,
                    other.map_or("別のバージョンへ移す".into(), |v| {
                        format!("{} へ移す", v.name)
                    }),
                    String::new(),
                ),
                (
                    Choice::Keep,
                    format!("{name} に残したままリリースする"),
                    String::new(),
                ),
            ] {
                let is_chosen = choice == self.choice;
                let bg = if is_chosen && self.focus == Focus::Choice {
                    SELECT
                } else {
                    BAR
                };
                let mark = seg(accent(bg), if is_chosen { "> " } else { "  " });
                let line = Line::new(bg, vec![mark, seg(on(bg), text)]);
                lines.push(line.right(vec![seg(on(bg).fg(DIM), note)]));
            }
            if let Some(target) = self.target() {
                let keys = self.open.join(", ");
                lines.push(Line::text(
                    dim,
                    format!("  修正版を {} に変更: {keys}", target.name),
                ));
            }
        }
        lines.push(Line::text(dim, "  確定するにはバージョン名を入力"));
        lines.push(Line::new(BAR, vec![mark(Focus::Confirm)]));
        let top = (h - 1).saturating_sub(lines.len());
        canvas.lines(top, h - 1, &lines, BAR);
        let is_date = self.focus == Focus::Date;
        self.date
            .draw(canvas, (15, top + 1), 14.min(w - 16), bar, is_date);
        if self.confirm.text().is_empty() {
            canvas.put(4, h - 2, w - 5, dim, name);
        }
        if !self.confirm.text().is_empty() || self.focus == Focus::Confirm {
            let is_focused = self.focus == Focus::Confirm;
            self.confirm
                .draw(canvas, (3, h - 2), w - 4, bar, is_focused);
        }
        canvas.hints(
            h - 1,
            1,
            &["Tab 項目移動", "j/k 選択", "Enter リリース", "Esc 取消"],
        );
    }
}
