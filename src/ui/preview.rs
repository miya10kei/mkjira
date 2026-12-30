//! 選んでいる課題の、本文と最新のコメント。

use std::time::Duration;

use serde_json::Value;

use super::{
    Cx,
    draw::{
        BLUE, Canvas, DIM, Line, PANEL, accent, bold, doc_lines, kind_seg, on, paragraph,
        priority_seg, seg, short_name,
    },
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
    cx.call(
        move |client| {
            let issue = client.issue(&target, true)?;
            let comments = client.comments(&target, 1)?;
            Ok(Content {
                description: issue.fields.description,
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
    let w = canvas.width();
    let (text, dim) = (on(PANEL), on(PANEL).fg(DIM));
    let Some(issue) = issue else {
        return canvas.lines(top, bottom, &[], PANEL);
    };
    let fields = &issue.fields;
    let kind = kind_seg(&fields.kind, PANEL).style;
    let mut info = vec![seg(kind, format!("{}  ", fields.kind.name))];
    let assignee = short_name(fields.assignee.as_ref());
    info.push(seg(text, format!("{assignee}  ")));
    if let Some(priority) = &fields.priority {
        let mark = priority_seg(Some(priority), PANEL);
        if !mark.text.is_empty() {
            info.push(seg(mark.style, format!("{} ", mark.text)));
        }
        info.push(seg(text, format!("{}  ", priority.name)));
    }
    if let Some(parent) = &fields.parent {
        info.push(seg(dim, "親 "));
        info.push(seg(
            text,
            format!("{} {}", parent.key, parent.fields.summary),
        ));
    }
    let title = vec![
        seg(accent(PANEL), format!("{}  ", issue.key)),
        seg(bold(text), &fields.summary),
    ];
    let mut lines = vec![
        Line::new(PANEL, title),
        Line::new(PANEL, info),
        Line::blank(PANEL),
    ];

    let preview = find(cx, &issue.key);
    match preview.map(|p| (&p.content, &p.error)) {
        Some((Some(content), _)) => {
            let mut talk = Vec::new();
            if let Some(comment) = &content.comment {
                let when = comment.created.0.map(time::clock).unwrap_or_default();
                let author = format!("{}  ", short_name(Some(&comment.author)));
                let about = format!("{when}  コメント {}件中の最新", content.total);
                talk.push(Line::blank(PANEL));
                talk.push(Line::new(
                    PANEL,
                    vec![seg(text.fg(BLUE), author), seg(dim, about)],
                ));
                talk.extend(doc_lines(&comment.body, w - 2, PANEL).into_iter().take(3));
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
