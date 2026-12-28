//! JQLの入力欄。補完と履歴を持つ。

use std::time::Duration;

use super::{
    App, Cx, Key, Layer, Tab,
    draw::{
        BAR, BLUE, Canvas, DIM, Line, ORANGE, SELECT, accent, bold, clean, fit, on, paragraph, seg,
        width,
    },
    edit::Edit,
    issues::{IssueTab, Kind, ListPage, Snapshot},
    picker::Form,
};
use crate::{
    config::SavedTab,
    jira::{Client, Error, Suggestion},
};

const HISTORY: usize = 50;
const SHOWN: usize = 6;

pub struct JqlPrompt {
    input: Edit,
    /// 履歴の中の位置。入力中は`None`
    history: Option<usize>,
    values: Vec<Suggestion>,
    sequence: usize,
    current: usize,
    error: Option<Error>,
    is_running: bool,
}

pub fn open(cx: &mut Cx, initial: &str) {
    let prompt = JqlPrompt {
        input: Edit::new(initial),
        history: None,
        values: Vec::new(),
        sequence: 0,
        current: 0,
        error: None,
        is_running: false,
    };
    cx.push(Layer::Jql(prompt));
    if cx.jql_words.fields.is_empty() {
        cx.call(Client::jql_words, |app, words| {
            // 失敗しても、補完が出ないだけで検索はできる
            if let Ok(words) = words {
                app.cx.jql_words = words;
            }
        });
    }
}

/// 入力中の単語と、値を入力するところなら、そのフィールド
fn context(before: &str) -> (&str, Option<&str>) {
    let is_quoted = before.matches('"').count() % 2 == 1;
    let start = if is_quoted {
        before.rfind('"').unwrap_or(0)
    } else {
        let is_end = |c: char| c.is_whitespace() || "(),=<>!~\"".contains(c);
        before.rfind(is_end).map_or(0, |at| {
            at + before[at..].chars().next().map_or(0, char::len_utf8)
        })
    };
    let (rest, word) = before.split_at(start);
    // `status in (A, B`のような、閉じていないかっこの中
    let list = rest.rfind('(').filter(|at| !rest[*at..].contains(')'));
    let rest = &rest[..list.unwrap_or(rest.len())];
    (word, strip_operator(rest.trim_end()).and_then(last_field))
}

fn strip_operator(text: &str) -> Option<&str> {
    for symbol in ["!=", "!~", "<=", ">=", "=", "~", "<", ">"] {
        if let Some(rest) = text.strip_suffix(symbol) {
            return Some(rest.trim_end());
        }
    }
    let strip = |text: &str, word: &str| -> Option<usize> {
        let at = text.len().checked_sub(word.len())?;
        let is_word = text.get(at..)?.eq_ignore_ascii_case(word)
            && text[..at].ends_with(|c: char| c.is_whitespace() || c == '"');
        is_word.then(|| text[..at].trim_end().len())
    };
    // `not`は、`not in`と`is not`でだけ演算子になる
    let at = if let Some(at) = strip(text, "in") {
        strip(&text[..at], "not").unwrap_or(at)
    } else if let Some(at) = strip(text, "not") {
        strip(&text[..at], "is")?
    } else {
        strip(text, "is").or_else(|| strip(text, "was"))?
    };
    Some(&text[..at])
}

fn last_field(text: &str) -> Option<&str> {
    if let Some(inner) = text.strip_suffix('"') {
        return Some(&inner[inner.rfind('"')? + 1..]);
    }
    let is_end = |c: char| !(c.is_alphanumeric() || "_[]".contains(c));
    let at = text.char_indices().rev().find(|(_, c)| is_end(*c));
    let name = &text[at.map_or(0, |(at, c)| at + c.len_utf8())..];
    (!name.is_empty()).then_some(name)
}

/// 引用符がなくても書ける値か
fn is_plain(value: &str) -> bool {
    let all = |is_allowed: fn(char) -> bool| value.chars().all(is_allowed);
    let inner = value
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'));
    inner.is_some_and(|inner| !inner.contains('"'))
        || all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c))
        || all(|c| c.is_ascii_uppercase() || c == ' ')
        || value.ends_with([')', ']'])
}

impl JqlPrompt {
    /// 候補。前方一致を先に並べる
    fn suggestions<'a>(&'a self, cx: &'a Cx) -> Vec<(&'a str, &'a str)> {
        const KEYWORDS: [&str; 7] = [
            "AND",
            "OR",
            "NOT",
            "ORDER BY",
            "IN",
            "IS EMPTY",
            "IS NOT EMPTY",
        ];
        let pair = |s: &'a Suggestion| (&*s.value, &*s.display_name);
        let (word, field) = context(self.input.before());
        let query = word.trim_start_matches('"').to_lowercase();
        let pool: Vec<_> = if field.is_some() {
            self.values
                .iter()
                .chain(&cx.jql_words.functions)
                .map(pair)
                .collect()
        } else if query.is_empty() {
            return Vec::new();
        } else {
            let fields = cx.jql_words.fields.iter().map(pair);
            fields.chain(KEYWORDS.map(|word| (word, ""))).collect()
        };
        let lower = |text: &str| text.trim_start_matches('"').to_lowercase();
        let matches = |found: fn(&str, &str) -> bool| {
            let query = &query;
            pool.iter().copied().filter(move |(value, name)| {
                found(&lower(value), query) || found(&lower(name), query)
            })
        };
        let mut out: Vec<_> = matches(|text, query| text.starts_with(query)).collect();
        let contains: Vec<_> = matches(|text, query| text.contains(query))
            .filter(|s| !out.contains(s))
            .collect();
        out.extend(contains);
        out
    }

    fn fetch_values(&mut self, cx: &mut Cx, id: u64) {
        self.sequence += 1;
        self.current = 0;
        let (word, field) = context(self.input.before());
        let Some(field) = field.map(str::to_owned) else {
            self.values.clear();
            return;
        };
        let (word, sequence) = (word.trim_start_matches('"').to_owned(), self.sequence);
        cx.after(Duration::from_millis(200), move |app| {
            if app
                .prompt(id)
                .is_none_or(|prompt| prompt.sequence != sequence)
            {
                return;
            }
            let work = move |client: &Client| client.jql_values(&field, &word);
            app.cx.call(work, move |app, values| {
                let prompt = app.prompt(id).filter(|prompt| prompt.sequence == sequence);
                if let (Some(prompt), Ok(mut values)) = (prompt, values) {
                    for value in &mut values {
                        // 一致した部分が太字のタグで囲まれている
                        value.display_name =
                            value.display_name.replace("<b>", "").replace("</b>", "");
                    }
                    prompt.values = values;
                }
            });
        });
    }

    fn complete(&mut self, cx: &mut Cx, id: u64) {
        let suggestions = self.suggestions(cx);
        let Some((value, _)) = suggestions.get(self.current.min(suggestions.len().max(1) - 1))
        else {
            return;
        };
        let value = if is_plain(value) {
            format!("{value} ")
        } else {
            format!("\"{}\" ", value.replace('\\', "\\\\").replace('"', "\\\""))
        };
        let length = context(self.input.before()).0.len();
        self.input.erase(length);
        self.input.insert(&value);
        self.fetch_values(cx, id);
    }

    pub fn key(&mut self, cx: &mut Cx, id: u64, key: &Key) -> bool {
        if self.is_running {
            return *key != Key::Esc;
        }
        let history = &cx.state.history;
        match key {
            Key::Esc => return false,
            Key::Tab => self.complete(cx, id),
            Key::Down => self.current += 1,
            Key::Up => self.current = self.current.saturating_sub(1),
            Key::Ctrl('p') => {
                let next = self.history.map_or(0, |at| at + 1);
                if let Some(jql) = history.get(next) {
                    self.history = Some(next);
                    self.input = Edit::new(jql);
                }
            }
            Key::Ctrl('n') => {
                self.history = self.history.and_then(|at| at.checked_sub(1));
                let jql = self.history.and_then(|at| history.get(at));
                self.input = Edit::new(jql.map_or("", |jql| jql));
            }
            Key::Ctrl('s') => {
                let jql = self.input.value().to_owned();
                if jql.is_empty() {
                    self.error = Some(Error::Other("JQLを入力してください".into()));
                    return true;
                }
                let check = |values: &[String]| {
                    values[0]
                        .is_empty()
                        .then(|| "名前を入力してください".into())
                };
                let done = move |app: &mut App, mut names: Vec<String>| {
                    app.run_jql(id, jql, names.pop());
                };
                let form = Form::new("タブの名前", "", vec![("", Edit::default())], check, done);
                cx.push(Layer::Form(form));
            }
            Key::Enter => {
                let jql = self.input.value().to_owned();
                if !jql.is_empty() {
                    cx.defer(move |app| app.run_jql(id, jql, None));
                }
            }
            _ => {
                self.error = None;
                if self.input.key(key) {
                    self.fetch_values(cx, id);
                }
            }
        }
        true
    }

    pub fn draw(&mut self, cx: &Cx, canvas: &mut Canvas) {
        let (w, h) = (canvas.width(), canvas.height());
        let (bar, dim) = (on(BAR), on(BAR).fg(DIM));
        let state = if self.is_running { "検索中" } else { "" };
        let mut lines = vec![Line::text(bold(bar), "JQL").right(vec![seg(dim, state)])];
        if let Some(error) = &self.error {
            lines.extend(paragraph(bar.fg(ORANGE), &error.to_string(), w - 2));
        }
        // 狭いペインでは1行に収まらないので、折り返す
        let first = lines.len();
        let mut rows = vec![String::new()];
        let mut used = 0;
        let mut cursor = (0, 0);
        let mut position = 0;
        let end = std::iter::once(' '); // 末尾のカーソルの場所
        for character in self.input.text().chars().chain(end) {
            let text = clean(&character.to_string());
            if used + width(&text) > w - 4 {
                rows.push(String::new());
                used = 0;
            }
            if position == self.input.before().len() {
                cursor = (used, rows.len() - 1);
            }
            position += character.len_utf8();
            used += width(&text);
            rows.last_mut().unwrap().push_str(&text);
        }
        for (i, row) in rows.into_iter().enumerate() {
            let mark = if i == 0 { ": " } else { "  " };
            lines.push(Line::new(BAR, vec![seg(accent(BAR), mark), seg(bar, row)]));
        }
        let mut suggestions = self.suggestions(cx);
        suggestions.truncate(SHOWN);
        let current = self.current.min(suggestions.len().saturating_sub(1));
        for (i, (value, name)) in suggestions.iter().enumerate() {
            let (bg, mark) = if i == current {
                (SELECT, "> ")
            } else {
                (BAR, "  ")
            };
            let name = if name == value { "" } else { name };
            let line = Line::new(bg, vec![seg(on(bg).fg(BLUE), mark), seg(on(bg), *value)]);
            lines.push(line.right(vec![seg(on(bg).fg(DIM), fit(name, w / 2))]));
        }
        if suggestions.is_empty() && !cx.state.history.is_empty() {
            lines.push(Line::text(dim, "履歴"));
            for (i, jql) in cx.state.history.iter().take(4).enumerate() {
                let style = if self.history == Some(i) {
                    bar.fg(BLUE)
                } else {
                    bar
                };
                lines.push(Line::text(style, format!("  {jql}")));
            }
        }
        self.current = current;
        let foot = if w < 64 && h >= 24 { 2 } else { 1 };
        let top = (h - foot).saturating_sub(lines.len());
        canvas.lines(top, h - foot, &lines, BAR);
        let hints = [
            "Tab 補完",
            "Enter 実行",
            "Ctrl-p 履歴",
            "Ctrl-s タブに保存",
            "Esc 取消",
        ];
        canvas.hints(h - foot, foot, &hints);
        canvas.place_cursor(3 + cursor.0, (top + first + cursor.1).min(h - 1));
    }
}

impl App {
    fn prompt(&mut self, id: u64) -> Option<&mut JqlPrompt> {
        match self.layer(id) {
            Some(Layer::Jql(prompt)) => Some(prompt),
            _ => None,
        }
    }

    /// 実行できたJQLだけを、結果として開くかタブに保存する
    fn run_jql(&mut self, id: u64, jql: String, name: Option<String>) {
        let Some(prompt) = self.prompt(id) else {
            return;
        };
        prompt.is_running = true;
        prompt.error = None;
        let query = jql.clone();
        self.cx.call(
            move |client| Snapshot::search(client, query),
            move |app, result| {
                // 待っている間に閉じられたら、何もしない
                let Some(prompt) = app.prompt(id) else {
                    return;
                };
                prompt.is_running = false;
                let snapshot = match result {
                    Ok(snapshot) => snapshot,
                    Err(error) => {
                        prompt.error = Some(error);
                        return;
                    }
                };
                app.close(id);
                // 新しい検索は、前の結果に重ねずに置き換える
                app.layers
                    .retain(|(_, l)| !matches!(l, Layer::List(page) if page.is_search));
                let history = &mut app.cx.state.history;
                history.retain(|other| *other != jql);
                history.insert(0, jql.clone());
                history.truncate(HISTORY);
                let title = name.as_deref().unwrap_or("JQLの結果");
                let mut list = IssueTab::new(&mut app.cx, Kind::List, title, &jql, String::new());
                list.show(&app.cx, snapshot);
                if let Some(name) = name {
                    app.layers.clear();
                    app.tabs.push(Tab::Issues(Box::new(list)));
                    app.current = app.tabs.len() - 1;
                    app.cx.say(format!("タブ「{name}」を追加しました"));
                    app.cx.state.tabs.push(SavedTab { name, jql });
                } else {
                    let page = ListPage {
                        list,
                        is_search: true,
                    };
                    app.cx.push(Layer::List(Box::new(page)));
                }
                app.cx.save_state();
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_word_and_its_field() {
        for (before, word, field) in [
            ("prio", "prio", None),
            ("priority = Hi", "Hi", Some("priority")),
            (
                "a = 1 AND status in (Done, \"In P",
                "\"In P",
                Some("status"),
            ),
            ("status not in (", "", Some("status")),
            ("\"Story Points\" >= ", "", Some("Story Points")),
            ("cf[100] ~ x", "x", Some("cf[100]")),
            ("assignee is ", "", Some("assignee")),
            ("assignee IS NOT E", "E", Some("assignee")),
            ("status = \"In Progress\" AND pr", "pr", None),
            ("status in (Done) AND su", "su", None),
            ("within x", "x", None),
            ("not ", "", None),
            ("in ", "", None),
        ] {
            assert_eq!(context(before), (word, field), "{before}");
        }
    }

    #[test]
    fn quotes_only_when_needed() {
        for (value, plain) in [
            ("Highest", true),
            ("ORDER BY", true),
            ("currentUser()", true),
            ("\"In Progress\"", true),
            ("cf[100]", true),
            ("In Progress", false),
            ("進行中", false),
        ] {
            assert_eq!(is_plain(value), plain, "{value}");
        }
    }
}
