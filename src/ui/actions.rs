//! 1件の課題に対する操作。どの画面でも同じように使う。

use std::collections::VecDeque;

use serde_json::{Map, Value};

use super::{
    App, Cx, Layer, Tab,
    fields::{self, FieldsPage, Input},
    picker::{Item, Picker, Search, confirm},
    terminal,
};
use crate::{
    adf,
    jira::{Client, Column, Detail, Error, FieldMeta, Issue, Result, Status, Transition, is_empty},
};

/// 課題への操作のキーなら、操作を始めて`true`を返す
pub fn key(cx: &mut Cx, key: &str, character: char) -> bool {
    let key = key.to_owned();
    match character {
        't' => cx.defer(move |app| app.choose_transition(key)),
        'a' => choose_assignee(cx, key),
        'c' => cx.defer(move |app| app.add_comment(key)),
        'f' => cx.defer(move |app| {
            app.with_detail(key, |app, detail| FieldsPage::open(&mut app.cx, detail));
        }),
        'v' => cx.defer(move |app| {
            app.with_detail(key, |app, detail| app.edit_field(&detail, "fixVersions"));
        }),
        'e' => cx.defer(move |app| {
            app.with_detail(key, |app, detail| app.edit_field(&detail, "description"));
        }),
        'o' => cx.open_browser(&cx.issue_url(&key)),
        'y' => cx.copy(cx.issue_url(&key), "URL"),
        _ => return false,
    }
    true
}

impl App {
    /// 取得が終わるまでに別の画面へ移っていたら、`done`を呼ばない
    fn load_for<T: Send + 'static>(
        &mut self,
        note: &str,
        work: impl FnOnce(&Client) -> Result<T> + Send + 'static,
        done: impl FnOnce(&mut App, T) + Send + 'static,
    ) {
        self.cx.say(note);
        let top = self.top();
        self.cx.call(work, move |app, result| match result {
            Ok(value) => {
                app.cx.note.clear();
                if app.top() == top {
                    done(app, value);
                }
            }
            Err(error) => app.cx.fail(&error),
        });
    }

    fn with_detail(&mut self, key: String, done: impl FnOnce(&mut App, Detail) + Send + 'static) {
        self.load_for("読み込み中", move |client| client.detail(&key), done);
    }

    /// 変更した課題を取り直し、表示しているすべての場所に反映する
    pub fn changed(&mut self, key: String, note: String) {
        self.cx.say(note);
        for (id, layer) in &mut self.layers {
            if let Layer::Detail(page) = layer
                && page.key == key
            {
                page.load(&mut self.cx, *id);
            }
        }
        if let Some((tab, _)) = self.release_tab() {
            tab.expire();
        }
        let target = key.clone();
        self.cx.call(
            move |client| {
                let issue = client.issue(&target, false)?;
                client.touch(&issue.id);
                Ok(issue)
            },
            move |app, issue: Result<Issue>| {
                // 変更そのものは終わっている。失敗しても、次の更新で反映される
                let Ok(issue) = issue else { return };
                app.cx.previews.retain(|(other, _)| *other != key);
                app.cx.preview_target = None;
                let (lists, cx) = app.lists();
                for list in lists {
                    if let Some(old) = list.issues.iter_mut().find(|other| other.key == key) {
                        *old = issue.clone();
                        list.build(cx);
                    }
                }
            },
        );
    }

    fn status_of(&mut self, key: &str) -> Option<Status> {
        let (lists, _) = self.lists();
        let mut issues = lists.iter().flat_map(|list| &list.issues);
        let issue = issues.find(|issue| issue.key == key)?;
        Some(issue.fields.status.clone())
    }

    fn column_of(&self, status: &Status) -> Option<&Column> {
        self.cx.columns().iter().find(|column| column.has(status))
    }

    /// 列に上限があれば、`件数/上限`と、もう1件移すと超えるか
    fn limit_of(&self, column: &Column) -> Option<(String, bool)> {
        let Some(Tab::Issues(board)) = self.tabs.first() else {
            return None;
        };
        if column.max == 0 || !self.cx.has_limits() {
            return None;
        }
        let is_inside = |i: &&Issue| column.has(&i.fields.status) && self.cx.is_counted(i);
        let count = board.cards().iter().filter(is_inside).count();
        Some((format!("{count}/{}", column.max), count + 1 > column.max))
    }

    fn choose_transition(&mut self, key: String) {
        let target = key.clone();
        self.load_for(
            "移動先を取得中",
            move |client| client.transitions(&target),
            move |app, transitions| app.pick_transition(key, transitions),
        );
    }

    fn pick_transition(&mut self, key: String, transitions: Vec<Transition>) {
        if transitions.is_empty() {
            return self.cx.warn(format!("{key} から移せる状態がありません"));
        }
        let mut title = format!("{key} を移動");
        let from = self.status_of(&key);
        if let Some(from) = &from {
            title += &format!("  {} から", from.name);
        }
        let from = from
            .and_then(|from| self.column_of(&from))
            .map(|column| &column.name);
        let items = transitions.iter().map(|transition| {
            let to = &transition.to;
            let mut item = Item::new(&to.name, &transition.id);
            if transitions
                .iter()
                .filter(|other| other.to.name == to.name)
                .count()
                > 1
            {
                item.label += &format!(" ({})", transition.name);
            }
            let Some(column) = self.column_of(to) else {
                return item.note("ボードに表示されない状態");
            };
            let limit = self.limit_of(column).filter(|_| Some(&column.name) != from);
            let (count, is_over) = limit.unwrap_or_default();
            let required: Vec<_> = transition.required().iter().map(|f| &*f.name).collect();
            if is_over {
                item.is_warning = true;
                item.note(format!("{count}  移すと上限を超えます"))
            } else if !required.is_empty() {
                item.note(format!("{}の入力が必要", required.join("、")))
            } else if column.name != to.name {
                item.note(format!("{}の列", column.name))
            } else {
                item.note(count)
            }
        });
        let items = items.collect();
        let picker = Picker::new(title, items, move |app, id| {
            if let Some(transition) = transitions.into_iter().find(|t| t.id == id) {
                app.transition(key, transition);
            }
        });
        self.cx.push(Layer::Picker(picker));
    }

    /// 必須の項目を聞いてから、状態を変える
    fn transition(&mut self, key: String, transition: Transition) {
        if transition.required().is_empty() {
            return self.send_transition(key, &transition, Map::new());
        }
        self.with_detail(key.clone(), move |app, detail| {
            // すでに値がある項目は、聞かなくてよい
            let missing = transition
                .required()
                .into_iter()
                .filter(|f| is_empty(detail.value(&f.id)));
            let missing = missing.cloned().collect();
            app.ask_fields(key, transition, missing, Map::new());
        });
    }

    fn ask_fields(
        &mut self,
        key: String,
        transition: Transition,
        mut missing: VecDeque<FieldMeta>,
        mut values: Map<String, Value>,
    ) {
        let Some(field) = missing.pop_front() else {
            return self.send_transition(key, &transition, values);
        };
        if Input::of(&field) == Input::ReadOnly {
            return self.cx.warn(format!(
                "「{}」の入力が必要ですが、ここでは入力できません。o でブラウザを開いてください",
                field.name
            ));
        }
        let target = key.clone();
        fields::ask(
            &mut self.cx,
            &target,
            &field.clone(),
            &Value::Null,
            true,
            move |app, value| {
                values.insert(field.id, value);
                app.ask_fields(key, transition, missing, values);
            },
        );
    }

    fn send_transition(
        &mut self,
        key: String,
        transition: &Transition,
        values: Map<String, Value>,
    ) {
        self.cx.say("移動中");
        let note = format!("{key} を「{}」に移しました", transition.to.name);
        let (id, target) = (transition.id.clone(), key.clone());
        self.cx.write(
            move |client| client.transition(&target, &id, &values),
            |app| app.changed(key, note),
        );
    }

    /// エディタで編集した文章。変更がないか失敗したら、`cancelled`かその理由を出す
    pub fn edit_text(&mut self, initial: &str, cancelled: &str) -> Option<String> {
        self.cx.needs_clear = true;
        let edited = (self.cx.editor)(initial);
        match &edited {
            Ok(None) => self.cx.say(cancelled),
            Err(error) => self.cx.warn(error),
            Ok(Some(_)) => {}
        }
        edited.ok().flatten()
    }

    fn add_comment(&mut self, key: String) {
        const HINT: &str =
            "<!-- この行より上にコメントを書いて保存すると投稿します。空のままなら投稿しません -->";
        const CANCELLED: &str = "コメントを取り消しました";
        let Some(text) = self.edit_text(&format!("\n{HINT}\n"), CANCELLED) else {
            return;
        };
        let body = text
            .split(HINT)
            .next()
            .unwrap_or_default()
            .trim()
            .to_owned();
        if body.is_empty() {
            return self.cx.say(CANCELLED);
        }
        self.cx.say("投稿中");
        let (target, doc) = (key.clone(), adf::from_markdown(&body));
        self.cx.call(
            move |client| client.add_comment(&target, &doc),
            move |app, result| match result {
                Ok(()) => {
                    let note = format!("{key} にコメントしました");
                    app.changed(key, note);
                }
                Err(error) => keep_draft(&mut app.cx, &body, &error),
            },
        );
    }

    /// 書式のある文章をエディタで編集する
    pub fn edit_doc(&mut self, detail: &Detail, field: &FieldMeta) {
        let before = detail.value(&field.id).clone();
        let name = field.name.clone();
        let Some(markdown) = adf::to_markdown(&before) else {
            return self.cx.warn(format!(
                "「{name}」には表や画像など、ここで編集すると失われる書式があります。o でブラウザを開いてください"
            ));
        };
        let Some(text) = self.edit_text(&markdown, "変更はありません") else {
            return;
        };
        let value = if text.trim().is_empty() {
            Value::Null
        } else {
            adf::from_markdown(&text)
        };
        self.cx.say("保存中");
        let (key, id) = (detail.issue.key.clone(), field.id.clone());
        let target = key.clone();
        let label = name.clone();
        self.cx.call(
            move |client| {
                // エディタを開いている間に、ほかの人が変更したかもしれない
                if *client.detail(&target)?.value(&id) != before {
                    return Err(Error::Other(format!(
                        "編集中に、ほかの人が「{label}」を変更しました。上書きしていません"
                    )));
                }
                client.edit_issue(&target, &Map::from_iter([(id, value)]))
            },
            move |app, result| match result {
                Ok(()) => app.changed(key, format!("「{name}」を保存しました")),
                Err(error) => keep_draft(&mut app.cx, &text, &error),
            },
        );
    }
}

fn keep_draft(cx: &mut Cx, text: &str, error: &Error) {
    match terminal::save_draft(text) {
        Ok(path) => cx.warn(format!("{error}。下書き: {}", path.display())),
        Err(_) => cx.fail(error),
    }
}

/// 隣の列へ移す
pub fn shift_column(cx: &mut Cx, issue: &Issue, is_right: bool) {
    let status = &issue.fields.status;
    let Some(from) = cx.columns().iter().position(|column| column.has(status)) else {
        cx.warn("ボードの列にない状態です。t で変えられます");
        return;
    };
    let to = if is_right {
        Some(from + 1)
    } else {
        from.checked_sub(1)
    };
    let Some(to) = to.and_then(|to| cx.columns().get(to)).cloned() else {
        return;
    };
    let key = issue.key.clone();
    cx.defer(move |app| {
        let target = key.clone();
        let work = move |client: &Client| client.transitions(&target);
        app.load_for(
            "移動先を取得中",
            work,
            move |app, mut transitions| {
                transitions.retain(|transition| to.has(&transition.to));
                if transitions.len() > 1 {
                    return app.pick_transition(key, transitions);
                }
                let Some(transition) = transitions.pop() else {
                    let name = &to.name;
                    return app
                        .cx
                        .warn(format!("「{name}」の列へ直接移せる遷移がありません"));
                };
                match app.limit_of(&to) {
                    Some((count, true)) => {
                        let question = format!("「{}」は {count}。上限を超えて移しますか", to.name);
                        confirm(&mut app.cx, question, "移す", |app| {
                            app.transition(key, transition)
                        });
                    }
                    _ => app.transition(key, transition),
                }
            },
        );
    });
}

fn choose_assignee(cx: &mut Cx, key: String) {
    let mut items = vec![Item::new("(未割当)", "")];
    if !cx.me.account_id.is_empty() {
        items.insert(
            0,
            Item::new(&cx.me.display_name, &cx.me.account_id).note("自分"),
        );
    }
    let target = key.clone();
    let picker = Picker::with_item(format!("{key} の担当"), items, move |app, item| {
        let note = format!("{key} の担当を {} にしました", item.label);
        let target = key.clone();
        app.cx.write(
            move |client| {
                let account = Some(&*item.value).filter(|id| !id.is_empty());
                client.assign(&target, account)
            },
            |app| app.changed(key, note),
        );
    });
    picker.open_search(cx, Search::Assignable(target));
}
