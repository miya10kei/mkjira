//! フィールドの表示、入力、編集画面。

use std::sync::Arc;

use serde_json::{Map, Value, json};

use super::{
    App, Cx, Key, Layer,
    draw::{
        BAR, BASE, Canvas, DIM, Line, PANEL, SELECT, accent, bold, on, pad, scroll, seg, width,
    },
    draw_footer,
    edit::Edit,
    picker::{BAD_DATE, Form, Item, Picker, Search, is_date_or_empty},
};
use crate::{
    adf,
    jira::{Client, Detail, FieldMeta, Schema, is_empty},
    time,
};

/// フィールドの入力方法。知らない種類は、表示だけにする
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Input {
    ReadOnly,
    Pick,
    Multiple,
    User,
    Labels,
    Text,
    Number,
    Date,
    Doc,
}

impl Input {
    pub fn of(field: &FieldMeta) -> Self {
        let schema = &field.schema;
        let has_choices = field.choices.is_some();
        if matches!(&*schema.system, "description" | "environment")
            || schema.custom_type() == "textarea"
        {
            return Self::Doc;
        }
        match (&*schema.kind, &*schema.items) {
            ("array", "string") if !has_choices => Self::Labels,
            ("array", "option" | "version" | "component") if has_choices => Self::Multiple,
            ("user", _) => Self::User,
            ("string", _) if !has_choices => Self::Text,
            ("number", _) => Self::Number,
            ("date", _) => Self::Date,
            ("option" | "priority" | "resolution" | "version" | "securitylevel", _)
                if has_choices =>
            {
                Self::Pick
            }
            _ => Self::ReadOnly,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::ReadOnly => "表示のみ",
            Self::Pick => "選択",
            Self::Multiple => "複数選択",
            Self::User => "ユーザー",
            Self::Labels => "複数",
            Self::Text => "文字",
            Self::Number => "数値",
            Self::Date => "日付",
            Self::Doc => "$EDITOR",
        }
    }
}

const UNREADABLE: &str = "(表示できない形式)";

/// 値があり、文字にできる
pub fn is_readable(value: &Value) -> bool {
    match value {
        Value::Array(items) => items.iter().any(is_readable),
        _ => !matches!(&*value_text(value), "" | UNREADABLE),
    }
}

/// どの種類の値も、1行の文字にする
pub fn value_text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => match time::parse(text) {
            Some(at) => time::format(at, "%Y-%m-%d %H:%M"),
            None => text.clone(),
        },
        // 3.0は「3」と表示する
        Value::Number(number) => number.as_f64().unwrap_or_default().to_string(),
        Value::Bool(is_true) => String::from(if *is_true { "はい" } else { "いいえ" }),
        Value::Array(items) => {
            let texts = items.iter().map(value_text).filter(|text| !text.is_empty());
            texts.collect::<Vec<_>>().join(", ")
        }
        Value::Object(_) if adf::is_doc(value) => {
            let lines = adf::render(value)
                .into_iter()
                .map(|line| line.prefix + &line.text);
            lines.collect::<Vec<_>>().join(" ")
        }
        Value::Object(map) => {
            let names = ["displayName", "value", "name", "title", "key"];
            let name = names
                .iter()
                .find_map(|name| map.get(*name)?.as_str().filter(|s| !s.is_empty()));
            match (name, map.get("child")) {
                (Some(name), Some(child @ Value::Object(_))) => {
                    format!("{name} / {}", value_text(child))
                }
                (Some(name), _) => name.into(),
                (None, _) => UNREADABLE.into(),
            }
        }
    }
}

/// 選択肢の値のID
fn ids(value: &Value) -> Vec<&str> {
    let one = std::slice::from_ref(value);
    let items = value.as_array().map_or(one, Vec::as_slice);
    items
        .iter()
        .filter_map(|item| item["id"].as_str())
        .collect()
}

/// 種類に合った方法で値を聞く。`done`には、Jiraへ送る形で渡す。空にするときは`null`
pub fn ask(
    cx: &mut Cx,
    key: &str,
    field: &FieldMeta,
    value: &Value,
    is_required: bool,
    done: impl FnOnce(&mut App, Value) + Send + 'static,
) {
    let is_required = is_required || field.required;
    let name = field.name.clone();
    let id_or_null = |id: String, attribute: &str| match &*id {
        "" => Value::Null,
        _ => json!({ attribute: id }),
    };
    let current = ids(value);
    let choices = field.choices.iter().flatten();
    match Input::of(field) {
        Input::Pick => {
            let mut selected = 0;
            let mut items = Vec::new();
            for choice in choices.filter(|choice| !choice.archived) {
                let mut item = Item::new(choice.label(), &choice.id);
                if current.contains(&&*choice.id) {
                    item.note = "現在の値".into();
                    selected = items.len();
                }
                items.push(item);
            }
            if !is_required {
                items.push(Item::new("(空にする)", ""));
            }
            let mut picker =
                Picker::new(name, items, move |app, id| done(app, id_or_null(id, "id")));
            picker.current = selected;
            cx.push(Layer::Picker(picker));
        }
        Input::Multiple => {
            let mut items = Vec::new();
            let mut released = Vec::new();
            for choice in choices {
                let mut item = Item::new(choice.label(), &choice.id);
                item.is_checked = current.contains(&&*choice.id);
                if choice.archived && !item.is_checked {
                    continue;
                }
                if choice.released {
                    released.push(item.note("リリース済み"));
                } else {
                    items.push(item);
                }
            }
            // リリース済みは後ろに、新しい順で並べる
            items.extend(released.into_iter().rev());
            let picker = Picker::multiple(name.clone(), items, move |app, items| {
                if items.is_empty() && is_required {
                    return app.cx.warn(format!("「{name}」は必須です"));
                }
                done(
                    app,
                    items
                        .iter()
                        .map(|item| json!({ "id": item.value }))
                        .collect(),
                );
            });
            cx.push(Layer::Picker(picker));
        }
        Input::User => {
            let search = if field.schema.system == "assignee" {
                Search::Assignable(key.into())
            } else {
                Search::Everyone
            };
            let items = if is_required {
                vec![]
            } else {
                vec![Item::new("(空にする)", "")]
            };
            Picker::new(name, items, move |app, id| {
                done(app, id_or_null(id, "accountId"))
            })
            .open_search(cx, search);
        }
        Input::Labels => {
            let labels = value
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str);
            let labels = labels.collect::<Vec<_>>().join(" ");
            ask_text(
                cx,
                name,
                &labels,
                "空白で区切る",
                is_required,
                done,
                |text| {
                    let labels = text
                        .split([' ', ',', '　'])
                        .filter(|label| !label.is_empty());
                    Ok(labels.collect())
                },
            );
        }
        Input::Number => {
            ask_text(
                cx,
                name,
                &value_text(value),
                "数値",
                is_required,
                done,
                |text| match text.parse::<f64>() {
                    Ok(number) if number.is_finite() => Ok(json!(number)),
                    _ => Err("数値を入力してください"),
                },
            );
        }
        Input::Date => {
            let date = value.as_str().unwrap_or_default();
            ask_text(cx, name, date, "YYYY-MM-DD", is_required, done, |text| {
                if is_date_or_empty(text) {
                    Ok(json!(text))
                } else {
                    Err(BAD_DATE)
                }
            });
        }
        Input::Text => {
            let text = value.as_str().unwrap_or_default();
            ask_text(cx, name, text, "", is_required, done, |text| {
                Ok(json!(text))
            });
        }
        Input::Doc => cx.defer(move |app| {
            if let Some(text) = app.edit_text("", "入力を取り消しました")
                && !text.trim().is_empty()
            {
                done(app, adf::from_markdown(&text));
            }
        }),
        Input::ReadOnly => cx.warn(cannot_edit(&name)),
    }
}

fn cannot_edit(name: &str) -> String {
    format!("「{name}」はここでは編集できません。o でブラウザを開いてください")
}

fn ask_text(
    cx: &mut Cx,
    name: String,
    initial: &str,
    note: &'static str,
    is_required: bool,
    done: impl FnOnce(&mut App, Value) + Send + 'static,
    convert: fn(&str) -> Result<Value, &'static str>,
) {
    let label = name.clone();
    let check = move |values: &[String]| match &*values[0] {
        "" => is_required.then(|| format!("「{label}」は必須です")),
        text => convert(text).err().map(Into::into),
    };
    let submit = move |app: &mut App, values: Vec<String>| {
        let value = match &*values[0] {
            "" => Value::Null,
            text => convert(text).unwrap_or_default(),
        };
        done(app, value);
    };
    let form = Form::new(name, note, vec![("", Edit::new(initial))], check, submit);
    cx.push(Layer::Form(form));
}

fn is_editable(detail: &Detail, id: &str) -> bool {
    detail.edit.get(id).is_some_and(|field| {
        field.operations.iter().any(|name| name == "set") && Input::of(field) != Input::ReadOnly
    })
}

impl App {
    /// 1つのフィールドを編集して保存する
    pub fn edit_field(&mut self, detail: &Detail, id: &str) {
        let Some(field) = detail.edit.get(id).filter(|_| is_editable(detail, id)) else {
            let name = detail.names.get(id).map_or(id, |name| name);
            return self.cx.warn(cannot_edit(name));
        };
        let input = Input::of(field);
        if input == Input::Doc {
            return self.edit_doc(detail, field);
        }
        let (key, id, name) = (detail.issue.key.clone(), id.to_owned(), field.name.clone());
        let target = key.clone();
        ask(
            &mut self.cx,
            &target,
            field,
            detail.value(&id),
            false,
            move |app, mut value| {
                if value.is_null() && matches!(input, Input::Labels | Input::Multiple) {
                    value = json!([]);
                }
                app.cx.say("保存中");
                let target = key.clone();
                app.cx.write(
                    move |client| client.edit_issue(&target, &Map::from_iter([(id, value)])),
                    move |app| {
                        app.changed(key.clone(), format!("「{name}」を保存しました"));
                        app.reload_fields(&key);
                    },
                );
            },
        );
    }

    fn reload_fields(&mut self, key: &str) {
        for (id, layer) in &self.layers {
            let id = *id;
            if !matches!(layer, Layer::Fields(page) if page.detail.issue.key == key) {
                continue;
            }
            let key = key.to_owned();
            self.cx.call(
                move |client| client.detail(&key),
                move |app, detail| {
                    let cx = &app.cx;
                    let layer = app.layers.iter_mut().find(|layer| layer.0 == id);
                    if let (Some((_, Layer::Fields(page))), Ok(detail)) = (layer, detail) {
                        page.detail = Arc::new(detail);
                        page.build(cx);
                    }
                },
            );
        }
    }
}

/// 決まった場所に出すか、mkjiraでは扱わない項目
const HIDDEN: [&str; 19] = [
    "summary",
    "status",
    "assignee",
    "reporter",
    "priority",
    "duedate",
    "labels",
    "parent",
    "issuelinks",
    "fixVersions",
    "description",
    "issuetype",
    "project",
    "subtasks",
    "comment",
    "attachment",
    "worklog",
    "timetracking",
    "issuerestriction",
];

const HIDDEN_CUSTOM: [&str; 7] = [
    "gh-lexo-rank",
    "gh-sprint",
    "gh-epic-link",
    "gh-epic-label",
    "gh-epic-color",
    "gh-epic-status",
    "devsummarycf",
];

/// フィールドのIDと名前
#[derive(Debug, PartialEq)]
pub struct Field {
    pub id: String,
    pub name: String,
}

fn type_key(detail: &Detail) -> String {
    let fields = &detail.issue.fields;
    format!("{}/{}", fields.project.key, fields.kind.id)
}

/// 作業タイプごとに異なるフィールド。Jiraでの設定順に並べる
pub fn extra(cx: &Cx, detail: &Detail) -> Vec<Field> {
    let mut out: Vec<Field> = Vec::new();
    let mut add = |id: &str, name: &str, schema: Option<&Schema>| {
        let is_hidden = HIDDEN.contains(&id)
            || schema.is_some_and(|schema| HIDDEN_CUSTOM.contains(&schema.custom_type()));
        if !name.is_empty() && !is_hidden && out.iter().all(|field| field.id != id) {
            out.push(Field {
                id: id.into(),
                name: name.into(),
            });
        }
        out.len()
    };
    let mut configured = 0;
    for field in cx.type_fields.get(&type_key(detail)).into_iter().flatten() {
        configured = add(&field.id, &field.name, Some(&field.schema));
    }
    for (id, field) in &detail.edit {
        add(id, &field.name, Some(&field.schema));
    }
    for (id, value) in &detail.raw {
        // どの画面にもない項目でも、値があれば出す
        if id.starts_with("customfield_") && !is_empty(value) {
            let name = detail.names.get(id).map_or("", |name| name);
            add(id, name, detail.schema.get(id));
        }
    }
    out[configured..].sort_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
    out
}

/// 作業タイプのフィールドの一覧を、起動ごとに1度だけ取得する
pub fn load_type_fields(cx: &mut Cx, detail: &Detail) {
    let name = type_key(detail);
    if cx.type_fields.contains_key(&name) {
        return;
    }
    let fields = &detail.issue.fields;
    let (project, kind) = (fields.project.key.clone(), fields.kind.id.clone());
    let work = move |client: &Client| client.type_fields(&project, &kind);
    cx.call(work, move |app, fields| {
        // 課題の作成権限がないと失敗する。課題が持つ項目だけでも足りる
        let Ok(fields) = fields else { return };
        app.cx.type_fields.insert(name, fields);
        for (_, layer) in &mut app.layers {
            if let Layer::Fields(page) = layer {
                page.build(&app.cx);
            }
        }
    });
}

/// 「f」で開くページ
pub struct FieldsPage {
    detail: Arc<Detail>,
    /// IDが空の行は見出し
    rows: Vec<Field>,
    current: usize,
    top: usize,
}

impl FieldsPage {
    pub fn open(cx: &mut Cx, detail: impl Into<Arc<Detail>>) {
        let mut page = Self {
            detail: detail.into(),
            rows: Vec::new(),
            current: 1,
            top: 0,
        };
        page.build(cx);
        load_type_fields(cx, &page.detail);
        cx.push(Layer::Fields(Box::new(page)));
    }

    fn build(&mut self, cx: &Cx) {
        let heading = |name: String| Field {
            id: String::new(),
            name,
        };
        let detail = &self.detail;
        self.rows = vec![heading("共通".into())];
        for id in [
            "summary",
            "priority",
            "assignee",
            "duedate",
            "labels",
            "fixVersions",
        ] {
            if let Some(field) = detail.edit.get(id) {
                self.rows.push(Field {
                    id: id.into(),
                    name: field.name.clone(),
                });
            }
        }
        let extra = extra(cx, detail);
        if !extra.is_empty() {
            self.rows.push(heading(format!(
                "{}のフィールド",
                detail.issue.fields.kind.name
            )));
            self.rows.extend(extra);
        }
    }

    pub fn key(&mut self, cx: &mut Cx, key: &Key) -> bool {
        let is_field = |i: &usize| !self.rows[*i].id.is_empty();
        match key {
            Key::Esc | Key::Char('q') => return false,
            Key::Char('j') | Key::Down | Key::Ctrl('n') => {
                let next = (self.current + 1..self.rows.len()).find(is_field);
                self.current = next.unwrap_or(self.current);
            }
            Key::Char('k') | Key::Up | Key::Ctrl('p') => {
                let next = (0..self.current).rev().find(is_field);
                self.current = next.unwrap_or(self.current);
            }
            Key::Enter => {
                if let Some(row) = self.rows.get(self.current).filter(|row| !row.id.is_empty()) {
                    let (detail, id) = (self.detail.clone(), row.id.clone());
                    cx.defer(move |app| app.edit_field(&detail, &id));
                }
            }
            Key::Char('o') => cx.open_browser(&cx.issue_url(&self.detail.issue.key)),
            _ => {}
        }
        true
    }

    pub fn draw(&mut self, cx: &Cx, canvas: &mut Canvas) {
        let detail = &self.detail;
        let fields = self.rows.iter().filter(|row| !row.id.is_empty());
        let count = fields.clone().count();
        let names = fields.map(|row| width(&row.name)).max().unwrap_or(0);
        let name_width = names.min(canvas.width() / 3);
        let title = vec![
            seg(accent(BAR), format!("{}  ", detail.issue.key)),
            seg(bold(on(BAR)), "フィールドを編集"),
        ];
        let count = seg(on(BAR).fg(DIM), format!("{count}項目"));
        canvas.line(0, &Line::new(BAR, title).right(vec![count]));
        let status = (detail.issue.fields.summary.clone(), seg(on(BAR), ""));
        let hints = ["j/k 移動", "Enter 編集", "o ブラウザ", "q 戻る"];
        let bottom = draw_footer(cx, canvas, status, &hints);
        self.top = scroll(self.top, self.current, self.rows.len(), bottom - 1);
        if self.current == self.top && self.top > 0 {
            self.top -= 1;
        }
        for y in 1..bottom {
            let index = self.top + y - 1;
            let Some(row) = self.rows.get(index) else {
                canvas.line(y, &Line::blank(BASE));
                continue;
            };
            if row.id.is_empty() {
                canvas.line(y, &Line::text(bold(on(PANEL)), &row.name));
                continue;
            }
            let (bg, mark) = if index == self.current {
                (SELECT, "> ")
            } else {
                (BASE, "  ")
            };
            let dim = on(bg).fg(DIM);
            let text = value_text(detail.value(&row.id));
            let value = if text.is_empty() {
                seg(dim, "未入力")
            } else {
                seg(on(bg), text)
            };
            let field = detail
                .edit
                .get(&row.id)
                .filter(|_| is_editable(detail, &row.id));
            let hint = match field {
                Some(field) if field.required => format!("必須  {}", Input::of(field).name()),
                Some(field) => Input::of(field).name().into(),
                None => Input::ReadOnly.name().into(),
            };
            let name = seg(dim, pad(&row.name, name_width) + "  ");
            let line = Line::new(bg, vec![seg(accent(bg), mark), name, value]);
            canvas.line(y, &line.right(vec![seg(dim, hint)]));
        }
    }
}

#[cfg(test)]
impl FieldsPage {
    pub fn select(&mut self, id: &str) {
        self.current = self.rows.iter().position(|row| row.id == id).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_every_kind_of_value() {
        for (value, text) in [
            (json!(null), ""),
            (json!(3.0), "3"),
            (json!(0.5), "0.5"),
            (json!(true), "はい"),
            (json!([{ "value": "a" }, { "name": "b" }]), "a, b"),
            (
                json!({ "value": "親", "child": { "value": "子" } }),
                "親 / 子",
            ),
            (json!({ "x": 1 }), "(表示できない形式)"),
            (adf::from_markdown("- a\n- b"), "- a - b"),
        ] {
            assert_eq!(value_text(&value), text);
        }
    }
}
