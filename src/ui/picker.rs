//! 選択、入力、ヘルプの画面。

use std::time::Duration;

use super::{
    App, Cx, Key, Layer,
    draw::{
        BAR, BASE, BLUE, Canvas, DIM, Line, ORANGE, PANEL, SELECT, accent, bold, fit, on, pad,
        scroll, seg, width,
    },
    edit::Edit,
};
use crate::{
    jira::{Client, Result, User},
    time,
};

#[derive(Clone, Debug, Default)]
pub struct Item {
    pub label: String,
    /// 選んだときに渡す値。画面には出ない
    pub value: String,
    pub note: String,
    pub is_warning: bool,
    pub is_checked: bool,
}

impl Item {
    pub fn new(label: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            value: value.into(),
            ..Self::default()
        }
    }

    pub fn note(mut self, note: impl Into<String>) -> Self {
        self.note = note.into();
        self
    }
}

/// 入力に合わせてJiraで探すユーザーの範囲
#[derive(Clone)]
pub enum Search {
    Everyone,
    /// この課題を担当できる人
    Assignable(String),
}

impl Search {
    fn run(&self, client: &Client, query: &str) -> Result<Vec<User>> {
        match self {
            Self::Everyone => client.users(query),
            Self::Assignable(key) => client.assignable_users(key, query),
        }
    }
}

type Chosen = Box<dyn FnOnce(&mut App, Vec<Item>) + Send>;

/// すべての選択に使うパネル
pub struct Picker {
    title: String,
    pub items: Vec<Item>,
    pub current: usize,
    search: Option<Search>,
    /// 検索しても残る先頭の項目の数
    fixed: usize,
    is_multiple: bool,
    /// はい・いいえの確認。件数を出さない
    is_question: bool,
    done: Option<Chosen>,
    input: Edit,
    top: usize,
    sequence: usize,
    is_loading: bool,
}

impl Picker {
    pub fn new(
        title: impl Into<String>,
        items: Vec<Item>,
        done: impl FnOnce(&mut App, String) + Send + 'static,
    ) -> Self {
        Self::with_item(title, items, |app, item| done(app, item.value))
    }

    pub fn with_item(
        title: impl Into<String>,
        items: Vec<Item>,
        done: impl FnOnce(&mut App, Item) + Send + 'static,
    ) -> Self {
        let mut picker = Self::multiple(title, items, |app, mut items| done(app, items.remove(0)));
        picker.is_multiple = false;
        picker
    }

    pub fn multiple(
        title: impl Into<String>,
        items: Vec<Item>,
        done: impl FnOnce(&mut App, Vec<Item>) + Send + 'static,
    ) -> Self {
        Self {
            title: title.into(),
            items,
            current: 0,
            search: None,
            fixed: 0,
            is_multiple: true,
            is_question: false,
            done: Some(Box::new(done)),
            input: Edit::default(),
            top: 0,
            sequence: 0,
            is_loading: false,
        }
    }

    /// ユーザーを探す選択として開く。いまある項目は、いつも先頭に出す
    pub fn open_search(mut self, cx: &mut Cx, search: Search) {
        self.fixed = self.items.len();
        self.search = Some(search);
        let id = cx.push(Layer::Picker(self));
        cx.defer(move |app| {
            let cx = &mut app.cx;
            if let Some((_, Layer::Picker(picker))) = app.layers.iter_mut().find(|l| l.0 == id) {
                picker.query(cx, id, Duration::ZERO);
            }
        });
    }

    /// 入力が止まってから検索する
    fn query(&mut self, cx: &mut Cx, id: u64, wait: Duration) {
        let Some(search) = self.search.clone() else {
            return;
        };
        self.sequence += 1;
        self.is_loading = true;
        let (sequence, query) = (self.sequence, self.input.text().to_owned());
        let is_latest = move |app: &mut App| matches!(app.layer(id), Some(Layer::Picker(p)) if p.sequence == sequence);
        cx.after(wait, move |app| {
            if !is_latest(app) {
                return;
            }
            let work = move |client: &Client| search.run(client, &query);
            app.cx.call(work, move |app, users| {
                if !is_latest(app) {
                    return;
                }
                if let Err(error) = &users {
                    app.cx.fail(error);
                }
                let Some(Layer::Picker(picker)) = app.layer(id) else {
                    return;
                };
                picker.is_loading = false;
                if let Ok(users) = users {
                    picker.items.truncate(picker.fixed);
                    let users = users.into_iter();
                    picker
                        .items
                        .extend(users.map(|u| Item::new(u.display_name, u.account_id)));
                    let last = picker.shown().len().saturating_sub(1);
                    picker.current = picker.current.min(last);
                }
            });
        });
    }

    /// 絞り込みに合う項目の番号
    fn shown(&self) -> Vec<usize> {
        let query = self.input.text().to_lowercase();
        let is_shown = |(i, item): &(usize, &Item)| {
            let is_result = self.search.is_some() && *i >= self.fixed;
            is_result || item.label.to_lowercase().contains(&query)
        };
        let items = self.items.iter().enumerate();
        items.filter(is_shown).map(|(i, _)| i).collect()
    }

    pub fn key(&mut self, cx: &mut Cx, id: u64, key: &Key) -> bool {
        let shown = self.shown();
        let selected = shown.get(self.current).copied();
        match key {
            Key::Esc => return false,
            Key::Down | Key::Ctrl('n') => {
                self.current = (self.current + 1).min(shown.len().saturating_sub(1));
            }
            Key::Up | Key::Ctrl('p') => self.current = self.current.saturating_sub(1),
            Key::Tab => {
                if let Some(item) = selected.filter(|_| self.is_multiple) {
                    self.items[item].is_checked ^= true;
                }
            }
            Key::Enter => {
                let chosen = if self.is_multiple {
                    let items = self.items.iter().filter(|item| item.is_checked);
                    items.cloned().collect()
                } else if let Some(item) = selected {
                    vec![self.items[item].clone()]
                } else {
                    return true;
                };
                if let Some(done) = self.done.take() {
                    cx.defer(|app| done(app, chosen));
                }
                return false;
            }
            _ => {
                if self.input.key(key) {
                    self.current = 0;
                    self.query(cx, id, Duration::from_millis(250));
                }
            }
        }
        true
    }

    pub fn draw(&mut self, cx: &Cx, canvas: &mut Canvas) {
        let (w, h) = (canvas.width(), canvas.height());
        let shown = self.shown();
        let most = (h / 2).saturating_sub(4).max(3);
        let rows = shown.len().clamp(1, most.min(h - 3));
        let top = h - rows - 3;
        let (bar, dim) = (on(BAR), on(BAR).fg(DIM));
        let title = if cx.note.is_empty() {
            let count = if self.is_question {
                String::new()
            } else if self.is_loading {
                "検索中".into()
            } else {
                format!("{}件", shown.len())
            };
            Line::text(bold(bar), &self.title).right(vec![seg(dim, count)])
        } else {
            Line::text(bar.fg(ORANGE), &cx.note)
        };
        canvas.line(top, &title);
        canvas.line(top + 1, &Line::new(BAR, vec![seg(accent(BAR), "> ")]));
        if self.input.text().is_empty() {
            canvas.put(4, top + 1, w - 5, dim, "入力で絞り込み");
        }
        self.top = scroll(self.top, self.current, shown.len(), rows);
        for row in 0..rows {
            let Some(index) = shown.get(self.top + row) else {
                canvas.line(top + 2 + row, &Line::text(dim, "  該当なし"));
                continue;
            };
            let item = &self.items[*index];
            let is_current = self.top + row == self.current;
            let bg = if is_current { SELECT } else { BAR };
            let mut mark = String::from(if is_current { "> " } else { "  " });
            if self.is_multiple {
                mark += if item.is_checked { "[x] " } else { "[ ] " };
            }
            let color = if item.is_warning { ORANGE } else { DIM };
            let line = Line::new(bg, vec![seg(accent(bg), mark), seg(on(bg), &item.label)])
                .right(vec![seg(on(bg).fg(color), fit(&item.note, w / 2))]);
            canvas.line(top + 2 + row, &line);
        }
        // カーソルを置くので、最後に描く
        if self.input.text().is_empty() {
            canvas.place_cursor(3, top + 1);
        } else {
            self.input.draw(canvas, (3, top + 1), w - 4, bar, true);
        }
        let hints: &[&str] = if self.is_multiple {
            &["Ctrl-n/p 選択", "Tab 印", "Enter 確定", "Esc 取消"]
        } else {
            &["Ctrl-n/p 選択", "Enter 確定", "Esc 取消"]
        };
        canvas.hints(h - 1, 1, hints);
    }
}

pub fn confirm(
    cx: &mut Cx,
    question: String,
    yes: &str,
    done: impl FnOnce(&mut App) + Send + 'static,
) {
    let items = vec![Item::new(yes, "yes"), Item::new("やめる", "")];
    let mut picker = Picker::new(question, items, |app, value| {
        if !value.is_empty() {
            done(app);
        }
    });
    picker.is_question = true;
    cx.push(Layer::Picker(picker));
}

type Check = Box<dyn Fn(&[String]) -> Option<String> + Send>;
type Submit = Box<dyn FnOnce(&mut App, Vec<String>) + Send>;

/// 1つ以上の入力欄を持つパネル
pub struct Form {
    title: String,
    note: &'static str,
    inputs: Vec<(&'static str, Edit)>,
    focus: usize,
    check: Check,
    done: Option<Submit>,
    error: Option<String>,
}

impl Form {
    /// `check`は、使えない値のときに理由を返す
    pub fn new(
        title: impl Into<String>,
        note: &'static str,
        inputs: Vec<(&'static str, Edit)>,
        check: impl Fn(&[String]) -> Option<String> + Send + 'static,
        done: impl FnOnce(&mut App, Vec<String>) + Send + 'static,
    ) -> Self {
        Self {
            title: title.into(),
            note,
            inputs,
            focus: 0,
            check: Box::new(check),
            done: Some(Box::new(done)),
            error: None,
        }
    }

    pub fn key(&mut self, cx: &mut Cx, key: &Key) -> bool {
        let count = self.inputs.len();
        match key {
            Key::Esc => return false,
            Key::Tab | Key::Down | Key::Ctrl('n') => self.focus = (self.focus + 1) % count,
            Key::BackTab | Key::Up | Key::Ctrl('p') => {
                self.focus = (self.focus + count - 1) % count;
            }
            Key::Enter => {
                let values: Vec<_> = self.inputs.iter().map(|i| i.1.value().to_owned()).collect();
                self.error = (self.check)(&values);
                if self.error.is_some() {
                    return true;
                }
                if let Some(done) = self.done.take() {
                    cx.defer(|app| done(app, values));
                }
                return false;
            }
            _ => {
                self.inputs[self.focus].1.key(key);
                self.error = None;
            }
        }
        true
    }

    pub fn draw(&self, canvas: &mut Canvas) {
        let (w, h) = (canvas.width(), canvas.height());
        let top = h - self.inputs.len() - 2;
        let (bar, dim) = (on(BAR), on(BAR).fg(DIM));
        let title = match &self.error {
            Some(error) => Line::text(bar.fg(ORANGE), error),
            None => Line::text(bold(bar), &self.title).right(vec![seg(dim, self.note)]),
        };
        canvas.line(top, &title);
        let labels = self.inputs.iter().map(|(label, _)| width(label)).max();
        let x = match labels.unwrap_or(0) {
            0 => 3,
            n => n + 5,
        };
        for (i, (label, input)) in self.inputs.iter().enumerate() {
            let is_focused = i == self.focus;
            let mark = if is_focused { "> " } else { "  " };
            let y = top + 1 + i;
            canvas.line(
                y,
                &Line::new(BAR, vec![seg(accent(BAR), mark), seg(dim, *label)]),
            );
            input.draw(canvas, (x, y), w.saturating_sub(x + 1), bar, is_focused);
        }
        let hints: &[&str] = if self.inputs.len() > 1 {
            &["Tab 項目移動", "Enter 確定", "Esc 取消"]
        } else {
            &["Enter 確定", "Esc 取消"]
        };
        canvas.hints(h - 1, 1, hints);
    }
}

/// 空か、正しい日付
pub fn is_date_or_empty(text: &str) -> bool {
    text.is_empty() || time::parse_date(text).is_some()
}

pub const BAD_DATE: &str = "日付は 2026-12-31 の形で入力してください";

const HELP: [(&str, &str); 38] = [
    ("全体", ""),
    ("1-9 / Tab", "タブを切り替える"),
    ("j/k  g/G  Ctrl-d/u", "移動"),
    ("r", "更新"),
    ("/", "取得済みの課題を絞り込む"),
    (":", "JQLで検索する"),
    ("B", "ボードを選び直す"),
    ("X", "追加したタブを閉じる"),
    ("q", "戻る / 終了"),
    ("課題", ""),
    ("Enter", "詳細を開く"),
    ("t", "状態を変える"),
    ("a", "担当を変える"),
    ("f", "フィールドを編集する"),
    ("v", "修正バージョンを選ぶ"),
    ("c", "コメントを書く ($EDITOR)"),
    ("e", "本文を編集する ($EDITOR)"),
    ("o / y", "ブラウザで開く / URLをコピー"),
    ("ボード", ""),
    ("H/L", "隣の列へ移す"),
    ("h/l", "列を閉じる / 開く"),
    ("m", "自分の課題だけ表示"),
    ("p", "プレビューの表示を切り替える"),
    ("ツリー、自分", ""),
    ("h/l", "閉じる / 開く"),
    ("P", "親へ移動（ボードでも可）"),
    ("z", "すべて開閉"),
    ("x", "完了した課題を隠す（ツリーのみ）"),
    ("リリース", ""),
    ("Enter", "課題一覧を開く"),
    ("R", "リリースする"),
    ("n / e", "新規作成 / 編集"),
    ("y", "リリースノートをコピー"),
    ("h/l", "リリース済みを閉じる / 開く"),
    ("詳細", ""),
    ("Enter", "親、サブタスク、リンク先を開く"),
    ("入力欄", ""),
    ("Ctrl-a/e  Ctrl-u/w", "先頭/末尾へ  行/単語を消す"),
];

#[derive(Default)]
pub struct Help {
    top: usize,
}

impl Help {
    pub fn key(&mut self, key: &Key) -> bool {
        match key {
            Key::Char('j') | Key::Down => self.top += 1,
            Key::Char('k') | Key::Up => self.top = self.top.saturating_sub(1),
            Key::Ctrl('d') => self.top += 10,
            Key::Ctrl('u') => self.top = self.top.saturating_sub(10),
            _ => return false,
        }
        true
    }

    pub fn draw(&mut self, canvas: &mut Canvas) {
        let h = canvas.height();
        canvas.line(0, &Line::text(bold(on(BAR)), "キー操作"));
        let lines = HELP.map(|(key, action)| {
            if action.is_empty() {
                return Line::text(bold(on(PANEL)), key);
            }
            let key = seg(on(BASE).fg(BLUE), pad(key, 20));
            Line::new(BASE, vec![key, seg(on(BASE), action)])
        });
        self.top = self.top.min(lines.len().saturating_sub(h - 2));
        canvas.lines(1, h - 1, &lines[self.top..], BASE);
        canvas.hints(h - 1, 1, &["j/k スクロール", "q 戻る"]);
    }
}
