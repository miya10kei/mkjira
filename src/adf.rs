//! Atlassian Document Format（本文やコメントの形式）の表示と、Markdownとの相互変換。

use jiff::Timestamp;
use serde_json::{Map, Value, json};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LineKind {
    Text,
    Heading,
    Code,
    Quote,
}

/// 折り返す前の1行。`prefix`は、折り返した行では空白になる
#[derive(Clone, Debug)]
pub struct DocLine {
    pub prefix: String,
    pub text: String,
    pub kind: LineKind,
}

pub fn is_doc(value: &Value) -> bool {
    value["type"] == "doc" && value["version"].is_number()
}

fn kind(node: &Value) -> &str {
    node["type"].as_str().unwrap_or_default()
}

fn content(node: &Value) -> &[Value] {
    node["content"].as_array().map_or(&[], Vec::as_slice)
}

fn attr(node: &Value, name: &str) -> String {
    match &node["attrs"][name] {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        _ => String::new(),
    }
}

fn attr_number(node: &Value, name: &str) -> Option<usize> {
    Some(node["attrs"][name].as_u64()? as usize)
}

pub fn render(value: &Value) -> Vec<DocLine> {
    let mut out = Vec::new();
    if let Value::String(text) = value {
        push(&mut out, "", &text.replace('\r', ""), LineKind::Text);
    } else {
        blocks(content(value), "", LineKind::Text, &mut out);
    }
    out
}

fn push(out: &mut Vec<DocLine>, prefix: &str, text: &str, kind: LineKind) {
    out.extend(text.split('\n').map(|text| DocLine {
        prefix: prefix.into(),
        text: text.into(),
        kind,
    }));
}

fn blocks(nodes: &[Value], pad: &str, line: LineKind, out: &mut Vec<DocLine>) {
    for node in nodes {
        block(node, pad, line, out);
    }
}

fn block(node: &Value, pad: &str, line: LineKind, out: &mut Vec<DocLine>) {
    let list_item = |item: &Value, mark: String, out: &mut Vec<DocLine>| {
        let start = out.len();
        let blank = format!("{pad}{}", " ".repeat(mark.len()));
        blocks(content(item), &blank, line, out);
        if out.len() == start {
            push(out, "", "", line);
        }
        out[start].prefix = format!("{pad}{mark}");
    };
    match kind(node) {
        "heading" => push(out, pad, &inline(content(node)), LineKind::Heading),
        "codeBlock" => push(out, pad, &inline(content(node)), LineKind::Code),
        "blockquote" => blocks(content(node), &format!("{pad}  "), LineKind::Quote, out),
        "rule" => push(out, pad, "----", LineKind::Quote),
        "bulletList" => {
            for item in content(node) {
                list_item(item, "- ".into(), out);
            }
        }
        "orderedList" => {
            let first = attr_number(node, "order").unwrap_or(1);
            for (i, item) in content(node).iter().enumerate() {
                list_item(item, format!("{}. ", first + i), out);
            }
        }
        "taskList" => {
            for item in content(node) {
                if kind(item) == "taskItem" {
                    let done = attr(item, "state") == "DONE";
                    let mark = if done { "[x] " } else { "[ ] " };
                    let text = inline(content(item));
                    push(out, &format!("{pad}{mark}"), &text, line);
                } else {
                    block(item, &format!("{pad}  "), line, out);
                }
            }
        }
        "table" => {
            for row in content(node) {
                let cells: Vec<_> = content(row).iter().map(cell_text).collect();
                push(out, pad, &cells.join(" | "), line);
            }
        }
        "mediaSingle" | "mediaGroup" | "media" => {
            push(out, pad, "[添付ファイル]", LineKind::Quote);
        }
        "expand" | "nestedExpand" => {
            let title = attr(node, "title");
            if !title.is_empty() {
                push(out, pad, &title, LineKind::Heading);
            }
            blocks(content(node), pad, line, out);
        }
        "paragraph" | "decisionItem" => push(out, pad, &inline(content(node)), line),
        "text" | "mention" | "emoji" | "inlineCard" | "blockCard" | "embedCard" | "status"
        | "date" => push(out, pad, &inline(std::slice::from_ref(node)), line),
        _ => blocks(content(node), pad, line, out),
    }
}

fn cell_text(cell: &Value) -> String {
    let mut lines = Vec::new();
    blocks(content(cell), "", LineKind::Text, &mut lines);
    let lines: Vec<_> = lines
        .iter()
        .map(|l| format!("{}{}", l.prefix, l.text))
        .collect();
    lines.join(" ")
}

fn inline(nodes: &[Value]) -> String {
    let mut out = String::new();
    for node in nodes {
        match kind(node) {
            "text" => {
                let text = node["text"].as_str().unwrap_or_default();
                out += text;
                for mark in node["marks"].as_array().into_iter().flatten() {
                    let href = attr(mark, "href");
                    if kind(mark) == "link" && !href.is_empty() && href != text {
                        out += &format!(" ({href})");
                    }
                }
            }
            "hardBreak" => out.push('\n'),
            "mention" => {
                out.push('@');
                out += attr(node, "text").trim_start_matches('@');
            }
            "emoji" => {
                let text = attr(node, "text");
                out += &if text.is_empty() {
                    attr(node, "shortName")
                } else {
                    text
                };
            }
            "inlineCard" | "blockCard" | "embedCard" => out += &attr(node, "url"),
            "status" => out += &format!("[{}]", attr(node, "text")),
            "date" => {
                let at = attr(node, "timestamp").parse();
                if let Some(at) = at.ok().and_then(|ms| Timestamp::from_millisecond(ms).ok()) {
                    out += &at.strftime("%Y-%m-%d").to_string();
                }
            }
            "mediaInline" => out += "[添付ファイル]",
            _ => out += &inline(content(node)),
        }
    }
    out
}

/// 編集用のMarkdownにする。表・画像・メンションなど、書き戻すと失われるものがあれば`None`
pub fn to_markdown(doc: &Value) -> Option<String> {
    if doc.is_null() {
        return Some(String::new());
    }
    if kind(doc) != "doc" {
        return None;
    }
    let mut lines = Vec::new();
    for (i, node) in content(doc).iter().enumerate() {
        if i > 0 {
            lines.push(String::new());
        }
        lines.extend(md_block(node)?);
    }
    let markdown = lines.join("\n") + "\n";
    let (mut before, mut after) = (doc.clone(), from_markdown(&markdown));
    normalize(&mut before);
    normalize(&mut after);
    (before == after).then_some(markdown)
}

/// 意味の変わらない書き方の違いをなくす
fn normalize(node: &mut Value) {
    let node_kind = kind(node).to_owned();
    let Value::Object(map) = node else { return };
    if let Some(Value::Object(attrs)) = map.get_mut("attrs") {
        attrs.remove("localId");
        if node_kind == "orderedList" && attrs.get("order") == Some(&json!(1)) {
            attrs.remove("order");
        }
        if node_kind == "codeBlock"
            && matches!(attrs.get("language"), Some(v) if v.is_null() || v == "")
        {
            attrs.remove("language");
        }
    }
    let is_blank = |value: &Value| match value {
        Value::Object(map) => map.is_empty(),
        Value::Array(items) => items.is_empty(),
        _ => value.is_null(),
    };
    for name in ["attrs", "marks", "content"] {
        if map.get(name).is_some_and(is_blank) {
            map.remove(name);
        }
    }
    let Some(Value::Array(children)) = map.get_mut("content") else {
        return;
    };
    let mut kept: Vec<Value> = Vec::new();
    for mut child in children.drain(..) {
        normalize(&mut child);
        if node_kind == "doc" && kind(&child) == "paragraph" && content(&child).is_empty() {
            continue;
        }
        if kind(&child) == "text"
            && let Some(last) = kept.last_mut()
            && kind(last) == "text"
            && last["marks"] == child["marks"]
        {
            let text = [&last["text"], &child["text"]].map(|t| t.as_str().unwrap_or_default());
            last["text"] = json!(text.concat());
            continue;
        }
        kept.push(child);
    }
    *children = kept;
    if children.is_empty() {
        map.remove("content");
    }
}

fn md_block(node: &Value) -> Option<Vec<String>> {
    Some(match kind(node) {
        "paragraph" => md_inline(content(node))?
            .split('\n')
            .map(|line| {
                if starts_block(line) {
                    format!("\\{line}")
                } else {
                    line.into()
                }
            })
            .collect(),
        "heading" => {
            let text = md_inline(content(node))?;
            let level = attr_number(node, "level").unwrap_or(1);
            vec![format!("{} {text}", "#".repeat(level))]
        }
        "rule" => vec!["---".into()],
        "codeBlock" => {
            let mut lines = vec![format!("```{}", attr(node, "language"))];
            lines.extend(inline(content(node)).split('\n').map(String::from));
            lines.push("```".into());
            lines
        }
        "blockquote" => {
            let mut lines = Vec::new();
            for (i, child) in content(node).iter().enumerate() {
                if i > 0 {
                    lines.push(">".into());
                }
                lines.extend(md_block(child)?.into_iter().map(|line| format!("> {line}")));
            }
            lines
        }
        list @ ("bulletList" | "orderedList") => {
            let first = attr_number(node, "order").unwrap_or(1);
            let mut lines = Vec::new();
            for (i, item) in content(node).iter().enumerate() {
                let mut mark = match list {
                    "orderedList" => format!("{}. ", first + i),
                    _ => "- ".into(),
                };
                for child in content(item) {
                    for line in md_block(child)? {
                        lines.push(format!("{mark}{line}"));
                        mark = " ".repeat(mark.len());
                    }
                }
            }
            lines
        }
        _ => return None,
    })
}

fn md_inline(nodes: &[Value]) -> Option<String> {
    let mut out = String::new();
    for node in nodes {
        match kind(node) {
            "hardBreak" => out.push('\n'),
            "text" => {
                let raw = node["text"].as_str()?;
                let marks = node["marks"].as_array().map_or(&[][..], Vec::as_slice);
                let mut text = if marks.iter().any(|mark| kind(mark) == "code") {
                    format!("`{raw}`")
                } else {
                    escape(raw)
                };
                for mark in marks.iter().rev() {
                    text = match kind(mark) {
                        "code" => text,
                        "strong" => format!("**{text}**"),
                        "em" => format!("*{text}*"),
                        "strike" => format!("~~{text}~~"),
                        "link" => format!("[{text}]({})", attr(mark, "href")),
                        _ => return None,
                    };
                }
                out += &text;
            }
            _ => return None,
        }
    }
    Some(out)
}

fn escape(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('*', "\\*")
        .replace('`', "\\`")
        .replace('[', "\\[")
        .replace("~~", "\\~~")
}

fn heading(line: &str) -> Option<(usize, &str)> {
    let level = line.bytes().take_while(|byte| *byte == b'#').count();
    let text = line[level..].strip_prefix(' ')?;
    (1..=6).contains(&level).then_some((level, text))
}

/// 箇条書きの行の、番号（なければ`None`）、記号の長さ、本文
fn list_item(line: &str) -> Option<(Option<usize>, usize, &str)> {
    if let Some(text) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
        return Some((None, 2, text));
    }
    let (number, text) = line.split_once(". ")?;
    if !number.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some((Some(number.parse().ok()?), number.len() + 2, text))
}

fn starts_block(line: &str) -> bool {
    heading(line).is_some()
        || list_item(line).is_some()
        || line == ">"
        || line.starts_with("> ")
        || line.starts_with("```")
        || line == "---"
}

/// `to_markdown`が出力する範囲のMarkdownを読む
pub fn from_markdown(markdown: &str) -> Value {
    let markdown = markdown.replace('\r', "");
    let lines: Vec<&str> = markdown.split('\n').collect();
    json!({ "type": "doc", "version": 1, "content": or_blank(parse_blocks(&lines)) })
}

fn or_blank(blocks: Vec<Value>) -> Vec<Value> {
    if blocks.is_empty() {
        vec![json!({ "type": "paragraph" })]
    } else {
        blocks
    }
}

fn parse_blocks(lines: &[&str]) -> Vec<Value> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        if line.trim().is_empty() {
            i += 1;
        } else if let Some((level, text)) = heading(line) {
            out.push(json!({ "type": "heading", "attrs": { "level": level }, "content": parse_inline(text, &[]) }));
            i += 1;
        } else if let Some(language) = line.strip_prefix("```") {
            let end = lines[i + 1..].iter().position(|line| *line == "```");
            let end = end.map_or(lines.len(), |n| i + 1 + n);
            let mut node = json!({ "type": "codeBlock" });
            if !language.trim().is_empty() {
                node["attrs"] = json!({ "language": language.trim() });
            }
            let text = lines[i + 1..end].join("\n");
            if !text.is_empty() {
                node["content"] = json!([{ "type": "text", "text": text }]);
            }
            out.push(node);
            i = end + 1;
        } else if line == "---" {
            out.push(json!({ "type": "rule" }));
            i += 1;
        } else if line == ">" || line.starts_with("> ") {
            let mut inner = Vec::new();
            while let Some(rest) = lines.get(i).and_then(|line| line.strip_prefix('>')) {
                inner.push(rest.strip_prefix(' ').unwrap_or(rest));
                i += 1;
            }
            out.push(json!({ "type": "blockquote", "content": or_blank(parse_blocks(&inner)) }));
        } else if list_item(line).is_some() {
            let (node, next) = parse_list(lines, i);
            out.push(node);
            i = next;
        } else {
            let mut inner = Vec::new();
            while let Some(line) = lines.get(i) {
                if line.trim().is_empty() || (!inner.is_empty() && starts_block(line)) {
                    break;
                }
                let unescaped = line.strip_prefix('\\').filter(|rest| starts_block(rest));
                inner.push(unescaped.unwrap_or(line));
                i += 1;
            }
            out.push(
                json!({ "type": "paragraph", "content": parse_inline(&inner.join("\n"), &[]) }),
            );
        }
    }
    out
}

fn parse_list(lines: &[&str], mut i: usize) -> (Value, usize) {
    let first = list_item(lines[i]).and_then(|(number, ..)| number);
    let mut items = Vec::new();
    while let Some((number, mark, text)) = lines.get(i).and_then(|line| list_item(line)) {
        if number.is_some() != first.is_some() {
            break;
        }
        let mut body = vec![text];
        i += 1;
        while let Some(line) = lines.get(i) {
            let indent = line.len() - line.trim_start_matches(' ').len();
            if indent < 2 || indent == line.len() {
                break;
            }
            body.push(&line[indent.min(mark)..]);
            i += 1;
        }
        items.push(json!({ "type": "listItem", "content": or_blank(parse_blocks(&body)) }));
    }
    let node = match first {
        None => json!({ "type": "bulletList", "content": items }),
        Some(1) => json!({ "type": "orderedList", "content": items }),
        Some(n) => json!({ "type": "orderedList", "attrs": { "order": n }, "content": items }),
    };
    (node, i)
}

fn parse_inline(text: &str, marks: &[Value]) -> Vec<Value> {
    fn flush(out: &mut Vec<Value>, buffer: &mut String, marks: &[Value]) {
        if !buffer.is_empty() {
            out.push(text_node(&std::mem::take(buffer), marks));
        }
    }
    let with = |mark: Value| [marks, &[mark]].concat();
    let mut out = Vec::new();
    let mut buffer = String::new();
    let mut rest = text;
    'next: while let Some(character) = rest.chars().next() {
        for (token, name) in [("**", "strong"), ("~~", "strike"), ("*", "em")] {
            let Some(inner) = rest.strip_prefix(token) else {
                continue;
            };
            if let Some(end) = closing(inner, token).filter(|end| *end > 0) {
                flush(&mut out, &mut buffer, marks);
                out.extend(parse_inline(&inner[..end], &with(json!({ "type": name }))));
                rest = &inner[end + token.len()..];
                continue 'next;
            }
            break;
        }
        match character {
            '\\' if rest[1..].starts_with(['\\', '*', '`', '[', '~']) => {
                let end = if rest[1..].starts_with("~~") { 3 } else { 2 };
                buffer += &rest[1..end];
                rest = &rest[end..];
                continue;
            }
            '\n' => {
                flush(&mut out, &mut buffer, marks);
                out.push(json!({ "type": "hardBreak" }));
                rest = &rest[1..];
                continue;
            }
            '`' => {
                if let Some(end) = rest[1..].find('`').filter(|end| *end > 0) {
                    flush(&mut out, &mut buffer, marks);
                    let marks = with(json!({ "type": "code" }));
                    out.push(text_node(&rest[1..=end], &marks));
                    rest = &rest[end + 2..];
                    continue;
                }
            }
            '[' => {
                if let Some(end) = closing(&rest[1..], "](").filter(|end| *end > 0) {
                    let target = &rest[end + 3..];
                    if let Some(stop) = target.find(')').filter(|stop| *stop > 0) {
                        flush(&mut out, &mut buffer, marks);
                        let mark = json!({ "type": "link", "attrs": { "href": &target[..stop] } });
                        out.extend(parse_inline(&rest[1..=end], &with(mark)));
                        rest = &target[stop + 1..];
                        continue;
                    }
                }
            }
            _ => {}
        }
        buffer.push(character);
        rest = &rest[character.len_utf8()..];
    }
    flush(&mut out, &mut buffer, marks);
    out
}

fn text_node(text: &str, marks: &[Value]) -> Value {
    let mut node = Map::new();
    node.insert("type".into(), json!("text"));
    node.insert("text".into(), json!(text));
    if !marks.is_empty() {
        node.insert("marks".into(), json!(marks));
    }
    node.into()
}

/// エスケープされていない閉じ記号の位置
fn closing(text: &str, token: &str) -> Option<usize> {
    let mut is_escaped = false;
    for (i, character) in text.char_indices() {
        if is_escaped {
            is_escaped = false;
        } else if character == '\\' {
            is_escaped = true;
        } else if character == '\n' {
            return None;
        } else if text[i..].starts_with(token) {
            return Some(i);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_round_trips() {
        for markdown in [
            "段落1\n改行あり\n\n段落2\n",
            "# 見出し\n\n- a\n- b\n  - c\n\n1. x\n2. y\n",
            "**太字** と *斜体* と `code*x` と [題名](https://example.com/a_b)\n",
            "```go\nfunc main() {}\n\n// x\n```\n\n> 引用\n\n---\n",
            "\\- 記号で始まる行\n\nsnake_case と 2 \\* 3\n",
            "3. 三\n4. 四\n",
        ] {
            let doc = from_markdown(markdown);
            assert_eq!(to_markdown(&doc).as_deref(), Some(markdown));
        }
    }

    #[test]
    fn unfinished_marks_are_plain_text() {
        for text in [
            "*",
            "a ** b",
            "`",
            "[x](",
            "\\",
            "~~あ",
            "[]()",
            "**あ\nい**",
        ] {
            let doc = from_markdown(text);
            assert_eq!(inline(content(&content(&doc)[0])), text);
        }
    }

    #[test]
    fn refuses_documents_it_would_damage() {
        let text = |marks: Value| json!([{ "type": "text", "text": "x", "marks": marks }]);
        for block in [
            json!({ "type": "paragraph", "content": [{ "type": "mention", "attrs": { "id": "1", "text": "@a" } }] }),
            json!({ "type": "table", "content": [] }),
            json!({ "type": "paragraph", "content": text(json!([{ "type": "textColor", "attrs": { "color": "#f00" } }])) }),
            json!({ "type": "heading", "attrs": { "level": 2 }, "marks": [{ "type": "alignment" }], "content": text(json!([])) }),
            json!({ "type": "codeBlock", "attrs": { "language": "go", "wrap": true }, "content": text(json!([])) }),
            json!({ "type": "paragraph", "content": text(json!([{ "type": "link", "attrs": { "href": "https://a/(b)" } }])) }),
        ] {
            let doc = json!({ "type": "doc", "version": 1, "content": [block] });
            assert_eq!(to_markdown(&doc), None, "{doc}");
        }
    }

    #[test]
    fn renders_nested_lists() {
        let doc = from_markdown("1. a\n   - b\n");
        let lines: Vec<_> = render(&doc)
            .iter()
            .map(|line| format!("{}{}", line.prefix, line.text))
            .collect();
        assert_eq!(lines, ["1. a", "   - b"]);
    }
}
