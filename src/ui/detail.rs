//! 課題の詳細。

use std::sync::Arc;

use jiff::Timestamp;

use super::{
    Cx, Key, Layer, actions,
    draw::{
        BAR, BASE, BLUE, Canvas, DIM, GREEN, Line, Seg, accent, bold, clean, doc_lines, on, pad,
        paragraph, priority_seg, seg, status_color, width, wrap,
    },
    draw_footer,
    fields::{self, FieldsPage, value_text},
    picker::{Help, Item, Picker},
    sync_seg,
};
use crate::{
    adf,
    jira::{Comments, Detail, Error, Issue, Result, User},
    time,
};

const HINTS: [&str; 10] = [
    "q 戻る",
    "t 状態",
    "a 担当",
    "f フィールド",
    "v 修正版",
    "c コメント",
    "e 本文編集",
    "Enter 関連",
    "o ブラウザ",
    "? 他",
];

#[derive(Default)]
pub struct DetailPage {
    pub key: String,
    content: Option<(Arc<Detail>, Comments)>,
    error: Option<Error>,
    at: Option<Timestamp>,
    is_loading: bool,
    top: usize,
    /// 1画面の行数
    page: usize,
    total: usize,
}

pub fn open(cx: &mut Cx, key: String) {
    let page = DetailPage {
        key,
        ..DetailPage::default()
    };
    let id = cx.push(Layer::Detail(Box::new(page)));
    cx.defer(move |app| {
        let layer = app.layers.iter_mut().find(|layer| layer.0 == id);
        if let Some((_, Layer::Detail(page))) = layer {
            page.load(&mut app.cx, id);
        }
    });
}

impl DetailPage {
    pub fn load(&mut self, cx: &mut Cx, id: u64) {
        self.is_loading = true;
        let key = self.key.clone();
        cx.call(
            move |client| Ok((client.detail(&key)?, client.comments(&key, 50)?)),
            move |app, result: Result<_>| {
                let cx = &mut app.cx;
                let layer = app.layers.iter_mut().find(|layer| layer.0 == id);
                let Some((_, Layer::Detail(page))) = layer else {
                    return;
                };
                page.is_loading = false;
                page.error = result.as_ref().err().cloned();
                match result {
                    Ok((detail, comments)) => {
                        fields::load_type_fields(cx, &detail);
                        page.content = Some((Arc::new(detail), comments));
                        page.at = Some(Timestamp::now());
                    }
                    Err(error) => cx.fail(&error),
                }
            },
        );
    }

    pub fn key(&mut self, cx: &mut Cx, id: u64, key: &Key) -> bool {
        let half = (self.page / 2).max(1);
        match key {
            Key::Esc | Key::Char('q' | 'h') => return false,
            Key::Down | Key::Ctrl('n') | Key::Char('j') => self.top += 1,
            Key::Up | Key::Ctrl('p') | Key::Char('k') => self.top = self.top.saturating_sub(1),
            Key::Ctrl('d') => self.top += half,
            Key::Ctrl('u') => self.top = self.top.saturating_sub(half),
            Key::Char('g') => self.top = 0,
            Key::Char('G') => self.top = self.total,
            Key::Char('r') => self.load(cx, id),
            Key::Char('?') => {
                cx.push(Layer::Help(Help::default()));
            }
            _ => {
                let Some((detail, _)) = &self.content else {
                    return true;
                };
                match key {
                    Key::Enter => choose_related(cx, &detail.issue),
                    // 読み込んだばかりの内容を使い、通信を1回減らす
                    Key::Char('f') => FieldsPage::open(cx, detail.clone()),
                    Key::Char('v') => {
                        let detail = detail.clone();
                        cx.defer(move |app| app.edit_field(&detail, "fixVersions"));
                    }
                    Key::Char(character) => {
                        actions::key(cx, &self.key, *character);
                    }
                    _ => {}
                }
            }
        }
        true
    }

    pub fn draw(&mut self, cx: &Cx, canvas: &mut Canvas) {
        let status = String::from("c と e は $EDITOR で開く");
        let sync = sync_seg(self.at, self.is_loading, false);
        let bottom = draw_footer(cx, canvas, (status, sync), &HINTS);
        let edge = canvas.frame_rows();
        self.page = bottom - 1 - edge;
        let w = canvas.width() - edge; // 枠の左右にも、上下と同じだけ使う
        let mut title = Line::new(BAR, vec![seg(accent(BAR), &self.key)]);
        let dim = on(BAR).fg(DIM);
        let lines = match &self.content {
            Some((detail, comments)) => {
                title
                    .left
                    .push(seg(dim, format!("  {}", detail.issue.fields.kind.name)));
                lines(cx, detail, comments, w)
            }
            None => {
                let error = self.error.as_ref().map(ToString::to_string);
                let message = error.unwrap_or_else(|| "読み込み中".into());
                paragraph(on(BASE).fg(DIM), &message, w - 2)
            }
        };
        self.total = lines.len();
        self.top = self.top.min(self.total.saturating_sub(self.page));
        if self.total > self.page {
            let percent = (self.top + self.page) * 100 / self.total;
            title.right = vec![seg(dim, format!("{}%", percent.min(100)))];
        }
        canvas.line(0, &title);
        canvas.frame((1, bottom), BASE, |canvas, top, bottom| {
            canvas.lines(top, bottom, &lines[self.top..], BASE);
        });
    }
}

/// 親、サブタスク、リンク先へ移る
fn choose_related(cx: &mut Cx, issue: &Issue) {
    let item = |issue: &Issue, relation: &str| {
        Item::new(
            format!("{} {}", issue.key, issue.fields.summary),
            &issue.key,
        )
        .note(relation)
    };
    let fields = &issue.fields;
    let mut items = Vec::new();
    items.extend(fields.parent.iter().map(|parent| item(parent, "親")));
    items.extend(
        fields
            .subtasks
            .iter()
            .map(|subtask| item(subtask, "サブタスク")),
    );
    let links = fields.links.iter().filter_map(|link| link.target());
    items.extend(links.map(|(issue, relation)| item(issue, relation)));
    if items.is_empty() {
        return cx.say("関連する課題はありません");
    }
    let picker = Picker::new("関連する課題を開く", items, |app, key| {
        open(&mut app.cx, key)
    });
    cx.push(Layer::Picker(picker));
}

struct Cell {
    label: String,
    value: Vec<Seg>,
}

fn cell(label: impl Into<String>, value: &str) -> Cell {
    Cell {
        label: label.into(),
        value: vec![seg(on(BASE), value)],
    }
}

/// 項目名と値を2列に並べる。値が空の項目は出さない。長い値は、折り返して1行全体を使う
fn grid(cells: Vec<Cell>, w: usize) -> Vec<Line> {
    let mut cells = cells;
    cells.retain(|cell| cell.value.iter().any(|part| !part.text.is_empty()));
    let mut out = Vec::new();
    let half = (w - 2) / 2;
    let labels = cells.iter().map(|cell| width(&cell.label).min(12)).max();
    let label_width = labels.unwrap_or(0).max(6);
    let label = |cell: &Cell| {
        let text = pad(&cell.label, label_width.max(width(&cell.label)));
        seg(on(BASE).fg(DIM), text + " ")
    };
    let size = |cell: &Cell| {
        let value: usize = cell
            .value
            .iter()
            .map(|part| width(&clean(&part.text)))
            .sum();
        label_width.max(width(&cell.label)) + 1 + value
    };
    let mut cells = cells.into_iter().peekable();
    while let Some(cell) = cells.next() {
        let used = size(&cell);
        let is_short = w >= 48 && used < half;
        let mut line = Line::new(BASE, vec![label(&cell)]);
        if is_short && let Some(next) = cells.next_if(|next| size(next) < half) {
            line.left.extend(cell.value);
            line.left.push(seg(on(BASE), " ".repeat(half - used)));
            line.left.push(label(&next));
            line.left.extend(next.value);
        } else if used > w - 2 && cell.value.len() == 1 {
            let indent = width(&line.left[0].text);
            let part = &cell.value[0];
            for text in wrap(&part.text, (w - 2).saturating_sub(indent).max(8)) {
                line.left.push(seg(part.style, text));
                let next = Line::new(BASE, vec![seg(on(BASE), " ".repeat(indent))]);
                out.push(std::mem::replace(&mut line, next));
            }
            continue;
        } else {
            line.left.extend(cell.value);
        }
        out.push(line);
    }
    out
}

fn section(out: &mut Vec<Line>, title: String, right: String) {
    let mut line = Line::section(accent(BASE), title);
    if !right.is_empty() {
        line.right = vec![seg(on(BASE).fg(DIM), right)];
    }
    out.push(line);
}

fn lines(cx: &Cx, detail: &Detail, comments: &Comments, w: usize) -> Vec<Line> {
    let fields = &detail.issue.fields;
    let (text, dim) = (on(BASE), on(BASE).fg(DIM));
    let name = |user: &Option<User>| user.as_ref().map_or("", |u| &u.display_name).to_owned();

    let mut out = paragraph(bold(text), &fields.summary, w - 2);
    section(&mut out, "基本情報".into(), String::new());
    let mut status = cell("状態", &fields.status.name);
    status.value[0].style = text.fg(status_color(&fields.status));
    let mut priority = cell("優先度", fields.priority.as_ref().map_or("", |p| &p.name));
    let mut mark = priority_seg(fields.priority.as_ref(), BASE);
    if !mark.text.is_empty() {
        mark.text.push(' ');
        priority.value.insert(0, mark);
    }
    out.extend(grid(
        vec![
            status,
            priority,
            cell("担当", &name(&fields.assignee)),
            cell("報告", &name(&fields.reporter)),
            cell("期限", &fields.duedate),
            cell("ラベル", &value_text(detail.value("labels"))),
        ],
        w,
    ));
    let mut related = Vec::new();
    if let Some(parent) = &fields.parent {
        related.push(cell(
            "親",
            &format!("{} {}", parent.key, parent.fields.summary),
        ));
    }
    for (issue, relation) in fields.links.iter().filter_map(|link| link.target()) {
        related.push(cell("リンク", &format!("{} {relation}", issue.key)));
    }
    for version in &fields.fix_versions {
        let note = match &*version.release_date {
            _ if version.released => " (リリース済み)".into(),
            "" => String::new(),
            date => format!(" ({date} 予定)"),
        };
        related.push(cell("修正版", &format!("{}{note}", version.name)));
    }
    if !related.is_empty() {
        section(&mut out, "関連".into(), String::new());
        out.extend(grid(related, w));
    }

    // 空の項目と読めない形式の項目は、フィールドの編集画面にだけ出す
    let mut extra = fields::extra(cx, detail);
    extra.retain(|field| fields::is_readable(detail.value(&field.id)));
    let kind = format!("{}のフィールド", fields.kind.name);
    let (long, short): (Vec<_>, Vec<_>) = extra
        .iter()
        .partition(|field| adf::is_doc(detail.value(&field.id)));
    if !extra.is_empty() {
        section(&mut out, format!("{kind} {}", extra.len()), String::new());
        let cells = short
            .iter()
            .map(|f| cell(&f.name, &value_text(detail.value(&f.id))));
        out.extend(grid(cells.collect(), w));
    }
    for field in long {
        section(&mut out, field.name.clone(), kind.clone());
        out.extend(doc_lines(detail.value(&field.id), w - 2, BASE));
    }
    let body = doc_lines(&fields.description, w - 2, BASE);
    if !body.is_empty() {
        section(&mut out, "説明".into(), String::new());
        out.extend(body);
    }

    if !fields.subtasks.is_empty() {
        let is_done = |issue: &&Issue| issue.fields.status.is_done();
        let done = fields.subtasks.iter().filter(is_done).count();
        section(
            &mut out,
            format!("サブタスク {done}/{}", fields.subtasks.len()),
            String::new(),
        );
        for subtask in &fields.subtasks {
            let mark = if is_done(&subtask) {
                seg(text.fg(GREEN), "[x] ")
            } else {
                seg(text, "[ ] ")
            };
            let key = seg(dim, format!("{} ", subtask.key));
            out.push(Line::new(
                BASE,
                vec![mark, key, seg(text, &subtask.fields.summary)],
            ));
        }
    }

    let count = comments.comments.len();
    let note = if comments.total > count {
        format!("新しい{count}件を表示")
    } else {
        String::new()
    };
    if comments.total > 0 {
        section(&mut out, format!("コメント {}", comments.total), note);
    }
    for comment in comments.comments.iter().rev() {
        let author = seg(text.fg(BLUE), format!("{}  ", comment.author.display_name));
        let when = comment.created.0.map(time::clock).unwrap_or_default();
        out.push(Line::new(BASE, vec![author, seg(dim, when)]));
        out.extend(doc_lines(&comment.body, w - 2, BASE));
        out.push(Line::blank(BASE));
    }
    out
}
