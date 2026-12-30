//! 選んでいる課題の、本文と最新のコメント。

use std::time::Duration;

use serde_json::Value;

use super::{
    Cx,
    draw::{
        BLUE, Canvas, DIM, Line, ORANGE, PANEL, TEXT, accent, bold, clean, doc_lines, kind_seg, on,
        paragraph, priority_seg, seg, short_name, status_color, width,
    },
    fields::{is_readable, value_text},
    issues::IssueTab,
};
use crate::{
    jira::{Comment, Error, Issue, Result, Time},
    time,
};

/// カーソルが止まってから取得するまでの時間。続けて動かす間は通信しない
pub const DELAY: Duration = Duration::from_millis(150);
const KEEP: usize = 40;

#[derive(Default)]
pub struct Preview {
    /// 取得を始めたときの、一覧での更新日時
    updated: Time,
    content: Option<Content>,
    error: Option<Error>,
}

struct Content {
    description: Value,
    /// 設定で選んだフィールドの、名前と値
    fields: Vec<(String, Value)>,
    comment: Option<Comment>,
    total: usize,
}

/// 表示中の一覧で選んでいる課題を、まだ持っていなければ取得する
pub fn sync(cx: &mut Cx, list: Option<&IssueTab>) {
    let list = list.filter(|list| list.has_preview && cx.size.1 >= 24);
    let Some(issue) = list.and_then(IssueTab::selected) else {
        cx.preview_target = None;
        return;
    };
    let updated = issue.fields.updated;
    let target = Some((issue.key.clone(), updated.0));
    // 失敗した課題も、選び直すまでは取得し直さない
    if cx.preview_target == target {
        return;
    }
    cx.preview_target.clone_from(&target);
    let key = issue.key.clone();
    if find(cx, &key).is_some_and(|p| p.error.is_none() && p.updated == updated) {
        return;
    }
    cx.after(DELAY, move |app| {
        if app.cx.preview_target == target {
            fetch(&mut app.cx, key, updated);
        }
    });
}

fn find<'a>(cx: &'a Cx, key: &str) -> Option<&'a Preview> {
    cx.previews.iter().find(|(k, _)| k == key).map(|(_, p)| p)
}

fn fetch(cx: &mut Cx, key: String, updated: Time) {
    let old = cx.previews.iter().position(|(other, _)| *other == key);
    // 取り直している間は、前の内容を出しておく
    let content = old.and_then(|index| cx.previews.remove(index).1.content);
    if cx.previews.len() >= KEEP {
        cx.previews.remove(0);
    }
    let preview = Preview {
        updated,
        content,
        error: None,
    };
    cx.previews.push((key.clone(), preview));
    let target = key.clone();
    let names = cx.config.preview_fields.clone();
    cx.call(
        move |client| {
            let (description, fields) = client.preview(&target, &names)?;
            let comments = client.comments(&target, 1)?;
            Ok(Content {
                description,
                fields,
                comment: comments.comments.into_iter().next(),
                total: comments.total,
            })
        },
        move |app, result: Result<Content>| {
            let found = app.cx.previews.iter_mut().find(|(other, _)| *other == key);
            if let Some((_, preview)) = found {
                match result {
                    Ok(content) => preview.content = Some(content),
                    Err(error) => preview.error = Some(error),
                }
            }
        },
    );
}

pub fn draw(cx: &Cx, canvas: &mut Canvas, issue: Option<&Issue>, top: usize, bottom: usize) {
    canvas.frame((top, bottom), PANEL, |canvas, top, bottom| {
        draw_inside(cx, canvas, issue, top, bottom);
    });
}

/// 短い値は、1行に並べる
fn field_lines(fields: &[(String, Value)], max: usize) -> Vec<Line> {
    let mut lines: Vec<Line> = Vec::new();
    let mut used = 0;
    for (name, value) in fields.iter().filter(|field| is_readable(&field.1)) {
        let value = value_text(value);
        let size = width(&clean(name)) + 1 + width(&clean(&value));
        if lines.is_empty() || used + 2 + size > max {
            lines.push(Line::blank(PANEL));
            used = 0;
        }
        let line = lines.last_mut().unwrap();
        if used > 0 {
            line.left.push(seg(on(PANEL), "  "));
            used += 2;
        }
        // フラグは、止まっている課題の印
        let color = if name == "Flagged" { ORANGE } else { TEXT };
        line.left.push(seg(on(PANEL).fg(DIM), format!("{name} ")));
        line.left.push(seg(on(PANEL).fg(color), value));
        used += size;
    }
    lines
}

fn draw_inside(cx: &Cx, canvas: &mut Canvas, issue: Option<&Issue>, top: usize, bottom: usize) {
    let w = canvas.width();
    let (text, dim) = (on(PANEL), on(PANEL).fg(DIM));
    let Some(issue) = issue else {
        return canvas.lines(top, bottom, &[], PANEL);
    };
    let fields = &issue.fields;
    let kind = kind_seg(&fields.kind, PANEL).style;
    let assignee = short_name(fields.assignee.as_ref());
    let status = text.fg(status_color(&fields.status));
    let mut info = vec![
        seg(kind, format!("{}  ", fields.kind.name)),
        seg(status, format!("{}  ", fields.status.name)),
        seg(dim, "担当 "),
        seg(text, format!("{assignee}  ")),
    ];
    if let Some(priority) = &fields.priority {
        let mark = priority_seg(Some(priority), PANEL);
        if !mark.text.is_empty() {
            info.push(seg(mark.style, format!("{} ", mark.text)));
        }
        info.push(seg(text, &priority.name));
    }
    let title = vec![
        seg(accent(PANEL), format!("{}  ", issue.key)),
        seg(bold(text), &fields.summary),
    ];
    let mut lines = vec![Line::new(PANEL, title), Line::new(PANEL, info)];
    if let Some(parent) = &fields.parent {
        let name = format!("{} {}", parent.key, parent.fields.summary);
        lines.push(Line::new(PANEL, vec![seg(dim, "親 "), seg(text, name)]));
    }
    let preview = find(cx, &issue.key);
    if let Some(content) = preview.and_then(|p| p.content.as_ref()) {
        lines.extend(field_lines(&content.fields, w - 2));
    }
    lines.push(Line::section(accent(PANEL), "説明"));

    match preview.map(|p| (&p.content, &p.error)) {
        Some((Some(content), _)) => {
            let mut talk = Vec::new();
            if let Some(comment) = &content.comment {
                let when = comment.created.0.map(time::clock).unwrap_or_default();
                let author = format!("{}  ", short_name(Some(&comment.author)));
                let heading = format!("最新のコメント  全{}件", content.total);
                talk.push(Line::section(accent(PANEL), heading));
                talk.push(Line::new(
                    PANEL,
                    vec![seg(text.fg(BLUE), author), seg(dim, when)],
                ));
                talk.extend(doc_lines(&comment.body, w - 2, PANEL).into_iter().take(3));
            }
            // 見出しと書いた人だけになるなら、コメントは出さず、説明に使う
            talk.truncate((bottom - top).saturating_sub(lines.len() + 1));
            if talk.len() < 3 {
                talk.clear();
            }
            let mut body = doc_lines(&content.description, w - 2, PANEL);
            if body.is_empty() {
                body.push(Line::text(dim, "説明なし"));
            }
            let room = (bottom - top).saturating_sub(lines.len() + talk.len());
            body.truncate(room.max(1));
            lines.extend(body);
            lines.extend(talk);
        }
        Some((None, Some(error))) => lines.extend(paragraph(dim, &error.to_string(), w - 2)),
        _ => lines.push(Line::text(dim, "読み込み中")),
    }
    canvas.lines(top, bottom, &lines, PANEL);
}
