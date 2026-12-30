//! 画面。状態は1つのスレッドだけが持つ。通信は別のスレッドで行い、結果を関数として受け取る。
//! 描画はキー入力か結果が届いたときだけ行う。

mod actions;
mod detail;
mod draw;
mod edit;
mod fields;
mod issues;
mod jql;
mod picker;
mod preview;
mod release;
mod terminal;
#[cfg(test)]
mod tests;

use std::{
    collections::HashMap,
    io::Write,
    os::unix::net::UnixStream,
    process::{Command, Stdio},
    sync::{
        Arc,
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::{Duration, Instant},
};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::{
    config::{Config, State, Store},
    jira::{BoardConfig, Client, Error, FieldMeta, JqlWords, Result, User},
    time,
};
use detail::DetailPage;
use draw::{
    BAR, BASE, Canvas, DIM, Line, ORANGE, SELECT, Seg, TEXT, bold, clean, on, paragraph, seg, width,
};
use fields::FieldsPage;
use issues::{IssueTab, Kind, ListPage};
pub use issues::{LIMIT, epic_jql};
use jql::JqlPrompt;
use picker::{Form, Help, Item, Picker};
use preview::Preview;
use release::{ReleaseRun, ReleaseTab};
pub use terminal::run;

#[derive(Clone, Debug, PartialEq)]
pub enum Key {
    Char(char),
    Ctrl(char),
    Enter,
    Esc,
    Tab,
    BackTab,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    Backspace,
    Delete,
    Paste(String),
}

type Job = Box<dyn FnOnce(&mut App) + Send>;

/// 表示を更新してからの、再取得しない時間
const FRESH: Duration = Duration::from_secs(300);

/// タブと重ねた画面以外の状態。どの画面からも使う
struct Cx {
    client: Arc<Client>,
    config: Config,
    store: Store,
    state: State,
    is_demo: bool,
    size: (usize, usize),

    /// まだ開いていなければ、IDは0
    board: BoardConfig,
    /// リリースタブのプロジェクト
    project: String,
    me: User,
    note: String,
    is_warning: bool,

    previews: Vec<(String, Preview)>,
    /// 表示したいプレビューの課題と、その更新日時
    preview_target: Option<(String, Option<Timestamp>)>,
    type_fields: HashMap<String, Vec<FieldMeta>>,
    jql_words: JqlWords,

    sender: Sender<Job>,
    waker: Option<Arc<UnixStream>>,
    busy: usize,
    timers: Vec<(Instant, Job)>,
    /// いまのキー操作が終わってから行う処理
    deferred: Vec<Job>,
    last_id: u64,

    /// 編集後の文章を返す。変更がなければ`None`
    editor: fn(&str) -> std::result::Result<Option<String>, String>,
    /// 次の描画でクリップボードへ送る文字列
    clipboard: Option<String>,
    needs_clear: bool,
    is_quitting: bool,
}

pub struct App {
    cx: Cx,
    tabs: Vec<Tab>,
    current: usize,
    layers: Vec<(u64, Layer)>,
    receiver: Receiver<Job>,
}

enum Tab {
    Issues(Box<IssueTab>),
    Release(Box<ReleaseTab>),
}

/// タブに重ねる画面
enum Layer {
    Picker(Picker),
    Form(Form),
    Jql(JqlPrompt),
    Run(Box<ReleaseRun>),
    // ここから下は全画面
    Help(Help),
    List(Box<ListPage>),
    Detail(Box<DetailPage>),
    Fields(Box<FieldsPage>),
}

impl Layer {
    fn is_full(&self) -> bool {
        matches!(
            self,
            Self::Help(_) | Self::List(_) | Self::Detail(_) | Self::Fields(_)
        )
    }

    /// 閉じるときに`false`を返す
    fn key(&mut self, cx: &mut Cx, id: u64, key: &Key) -> bool {
        match self {
            Self::Picker(layer) => layer.key(cx, id, key),
            Self::Form(layer) => layer.key(cx, key),
            Self::Jql(layer) => layer.key(cx, id, key),
            Self::Run(layer) => layer.key(cx, id, key),
            Self::Help(layer) => layer.key(key),
            Self::List(layer) => layer.key(cx, key),
            Self::Detail(layer) => layer.key(cx, id, key),
            Self::Fields(layer) => layer.key(cx, key),
        }
    }

    fn draw(&mut self, cx: &Cx, canvas: &mut Canvas) {
        match self {
            Self::Picker(layer) => layer.draw(cx, canvas),
            Self::Form(layer) => layer.draw(canvas),
            Self::Jql(layer) => layer.draw(cx, canvas),
            Self::Run(layer) => layer.draw(canvas),
            Self::Help(layer) => layer.draw(canvas),
            Self::List(layer) => layer.draw(cx, canvas),
            Self::Detail(layer) => layer.draw(cx, canvas),
            Self::Fields(layer) => layer.draw(cx, canvas),
        }
    }
}

impl Cx {
    fn next_id(&mut self) -> u64 {
        self.last_id += 1;
        self.last_id
    }

    /// `work`を別のスレッドで行い、結果を画面のスレッドで`done`に渡す
    fn call<T: Send + 'static>(
        &mut self,
        work: impl FnOnce(&Client) -> T + Send + 'static,
        done: impl FnOnce(&mut App, T) + Send + 'static,
    ) {
        self.busy += 1;
        let (client, sender, waker) =
            (self.client.clone(), self.sender.clone(), self.waker.clone());
        thread::spawn(move || {
            let result = work(&client);
            let job: Job = Box::new(move |app| {
                app.cx.busy -= 1;
                done(app, result);
            });
            // 終了中なら受け手がいないので、失敗してよい
            let _ = sender.send(job);
            if let Some(waker) = waker {
                let _ = (&*waker).write(&[0]);
            }
        });
    }

    /// 書き込む。失敗したら、理由を状態行に出す
    fn write(
        &mut self,
        work: impl FnOnce(&Client) -> Result<()> + Send + 'static,
        done: impl FnOnce(&mut App) + Send + 'static,
    ) {
        self.call(work, |app, result| match result {
            Ok(()) => done(app),
            Err(error) => app.cx.fail(&error),
        });
    }

    fn after(&mut self, delay: Duration, job: impl FnOnce(&mut App) + Send + 'static) {
        self.timers.push((Instant::now() + delay, Box::new(job)));
    }

    fn defer(&mut self, job: impl FnOnce(&mut App) + Send + 'static) {
        self.deferred.push(Box::new(job));
    }

    /// 画面を重ね、そのIDを返す
    fn push(&mut self, layer: Layer) -> u64 {
        let id = self.next_id();
        self.defer(move |app| app.layers.push((id, layer)));
        id
    }

    fn say(&mut self, note: impl Into<String>) {
        self.note = note.into();
        self.is_warning = false;
    }

    fn warn(&mut self, note: impl Into<String>) {
        self.note = note.into();
        self.is_warning = true;
    }

    fn fail(&mut self, error: &Error) {
        self.warn(error.to_string());
    }

    fn save_state(&mut self) {
        if let Err(error) = self.store.save_state(&self.state) {
            self.warn(format!("状態を保存できません: {error}"));
        }
    }

    fn issue_url(&self, key: &str) -> String {
        format!("https://{}/browse/{key}", self.config.site)
    }

    fn open_browser(&mut self, url: &str) {
        if self.is_demo {
            self.say(format!("デモのため開きません: {url}"));
            return;
        }
        let default = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        let program = std::env::var("BROWSER").unwrap_or_default();
        let program = if program.is_empty() {
            default
        } else {
            &program
        };
        let child = Command::new(program)
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        match child {
            Ok(mut child) => {
                thread::spawn(move || child.wait());
                self.say("ブラウザで開きました");
            }
            Err(_) => self.copy(url.into(), "ブラウザがないためURL"),
        }
    }

    /// 端末のエスケープシーケンスを使うので、SSH先やコンテナからでも手元に届く
    fn copy(&mut self, text: String, what: &str) {
        self.clipboard = Some(text);
        self.say(format!("{what}をクリップボードへ送りました"));
    }
}

#[derive(Default, Serialize, Deserialize)]
struct BoardInfo {
    config: BoardConfig,
    project: String,
}

impl App {
    fn new(client: Client, config: Config, store: Store, is_demo: bool) -> Self {
        let (sender, receiver) = mpsc::channel();
        let cx = Cx {
            client: Arc::new(client),
            config,
            state: store.load_state(),
            store,
            is_demo,
            size: (80, 24),
            board: BoardConfig::default(),
            project: String::new(),
            me: User::default(),
            note: String::new(),
            is_warning: false,
            previews: Vec::new(),
            preview_target: None,
            type_fields: HashMap::new(),
            jql_words: JqlWords::default(),
            sender,
            waker: None,
            busy: 0,
            timers: Vec::new(),
            deferred: Vec::new(),
            last_id: 0,
            editor: terminal::edit,
            clipboard: None,
            needs_clear: false,
            is_quitting: false,
        };
        Self {
            cx,
            tabs: Vec::new(),
            current: 0,
            layers: Vec::new(),
            receiver,
        }
    }

    fn start(&mut self) {
        self.load_me();
        match (self.cx.config.board, self.cx.state.board) {
            (0, 0) => self.choose_board(),
            (0, id) | (id, _) => self.open_board(id),
        }
        self.run_deferred();
    }

    fn run_job(&mut self, job: Job) {
        job(self);
        self.run_deferred();
    }

    fn run_deferred(&mut self) {
        while !self.cx.deferred.is_empty() {
            for job in std::mem::take(&mut self.cx.deferred) {
                job(self);
            }
        }
    }

    /// 一番上に重なっている画面のID
    fn top(&self) -> Option<u64> {
        self.layers.last().map(|(id, _)| *id)
    }

    fn close(&mut self, id: u64) {
        self.layers.retain(|layer| layer.0 != id);
    }

    fn layer(&mut self, id: u64) -> Option<&mut Layer> {
        let layer = self.layers.iter_mut().find(|layer| layer.0 == id);
        layer.map(|(_, layer)| layer)
    }

    /// 重ねた画面のものも含む、すべての課題一覧
    fn lists(&mut self) -> (Vec<&mut IssueTab>, &mut Cx) {
        let tabs = self.tabs.iter_mut().filter_map(|tab| match tab {
            Tab::Issues(tab) => Some(&mut **tab),
            Tab::Release(_) => None,
        });
        let layers = self.layers.iter_mut().filter_map(|(_, layer)| match layer {
            Layer::List(page) => Some(&mut page.list),
            _ => None,
        });
        (tabs.chain(layers).collect(), &mut self.cx)
    }

    fn list(&mut self, id: u64) -> Option<(&mut IssueTab, &mut Cx)> {
        let (lists, cx) = self.lists();
        let list = lists.into_iter().find(|list| list.id == id)?;
        Some((list, cx))
    }

    fn rebuild_lists(&mut self) {
        let (lists, cx) = self.lists();
        for list in lists {
            list.build(cx);
        }
    }

    fn release_tab(&mut self) -> Option<(&mut ReleaseTab, &mut Cx)> {
        let cx = &mut self.cx;
        self.tabs
            .iter_mut()
            .find_map(|tab| match tab {
                Tab::Release(tab) => Some(&mut **tab),
                Tab::Issues(_) => None,
            })
            .map(|tab| (tab, cx))
    }

    fn load_me(&mut self) {
        if let Some(me) = self.cx.store.load_cache("me") {
            self.cx.me = me; // 起動してすぐ、自分の課題に絞り込めるようにする
        }
        self.cx.call(Client::myself, |app, me| match me {
            Ok(me) => {
                let _ = app.cx.store.save_cache("me", &me); // なくても動く
                app.cx.me = me;
                app.rebuild_lists();
            }
            // つながらないことは、タブに出ている
            Err(error) if error.is_offline() => {}
            Err(error) => app.cx.fail(&error),
        });
    }

    fn choose_board(&mut self) {
        self.cx.say("ボードを取得中");
        self.cx.call(Client::boards, |app, boards| {
            let mut boards = match boards {
                Ok(boards) => boards,
                Err(error) => return app.cx.fail(&error),
            };
            if boards.is_empty() {
                return app.cx.warn("閲覧できるボードがありません");
            }
            app.cx.note.clear();
            boards.sort_by_key(|board| board.kind == "scrum");
            let items = boards.into_iter().map(|board| {
                Item::new(board.name, board.id.to_string()).note(board.location.project_key)
            });
            let picker = Picker::new("表示するボード", items.collect(), |app, id| {
                app.cx.state.board = id.parse().unwrap_or_default();
                app.cx.save_state();
                app.open_board(app.cx.state.board);
            });
            app.cx.push(Layer::Picker(picker));
        });
    }

    fn open_board(&mut self, id: i64) {
        let name = format!("board-{id}");
        let cached: Option<BoardInfo> = self.cx.store.load_cache(&name);
        if let Some(info) = cached.filter(|info| info.config.id != 0) {
            self.set_board(info);
        }
        let store = self.cx.store.clone();
        let work = move |client: &Client| {
            let project = client.board(id)?.location.project_key;
            let config = client.board_config(id, &project)?;
            let info = BoardInfo { config, project };
            let _ = store.save_cache(&name, &info); // なくても動く
            Ok(info)
        };
        self.cx
            .call(work, |app, info: Result<BoardInfo>| match info {
                Ok(info) if app.cx.board.id == info.config.id => {
                    app.apply_board(info);
                    app.rebuild_lists();
                }
                Ok(info) => app.set_board(info),
                Err(error) if error.is_offline() && app.cx.board.id != 0 => {}
                Err(error) => app.cx.warn(format!("ボードを開けません: {error}")),
            });
    }

    fn apply_board(&mut self, info: BoardInfo) {
        self.cx.board = info.config;
        self.cx.project = if self.cx.config.project.is_empty() {
            info.project
        } else {
            self.cx.config.project.clone()
        };
    }

    fn set_board(&mut self, info: BoardInfo) {
        self.apply_board(info);
        let cx = &mut self.cx;
        let id = cx.board.id;
        let mut add = |kind, title: &str, jql: &str, cache: String| {
            Tab::Issues(Box::new(IssueTab::new(cx, kind, title, jql, cache)))
        };
        self.tabs = vec![
            add(Kind::Board, "ボード", "", format!("board-issues-{id}")),
            Tab::Release(Box::default()),
            add(
                Kind::List,
                "最近",
                "issuekey in issueHistory() ORDER BY lastViewed DESC",
                "recent".into(),
            ),
        ];
        for saved in self.cx.state.tabs.clone() {
            let tab = IssueTab::new(
                &mut self.cx,
                Kind::List,
                &saved.name,
                &saved.jql,
                String::new(),
            );
            self.tabs.push(Tab::Issues(Box::new(tab)));
        }
        self.switch_tab(0);
    }

    fn switch_tab(&mut self, index: usize) {
        if index < self.tabs.len() {
            self.current = index;
            self.load_tab(false);
        }
    }

    fn load_tab(&mut self, is_forced: bool) {
        match self.tabs.get_mut(self.current) {
            Some(Tab::Issues(tab)) => tab.load(&mut self.cx, is_forced),
            Some(Tab::Release(tab)) => tab.load(&mut self.cx, is_forced),
            None => {}
        }
    }

    fn handle(&mut self, key: &Key) {
        if *key == Key::Ctrl('c') {
            self.cx.is_quitting = true;
            return;
        }
        self.cx.note.clear();
        let cx = &mut self.cx;
        if let Some((id, layer)) = self.layers.last_mut() {
            let id = *id;
            if !layer.key(cx, id, key) {
                self.close(id);
            }
        } else if let Some(tab) = self.tabs.get_mut(self.current) {
            let is_used = match tab {
                Tab::Issues(tab) => tab.key(cx, key),
                Tab::Release(tab) => tab.key(cx, key),
            };
            if !is_used {
                self.global_key(key);
            }
        } else if *key == Key::Char('q') {
            cx.is_quitting = true;
        } else if *key == Key::Char('r') {
            self.start();
        }
        self.run_deferred();
    }

    fn global_key(&mut self, key: &Key) {
        let count = self.tabs.len();
        match key {
            Key::Tab => self.switch_tab((self.current + 1) % count),
            Key::BackTab => self.switch_tab((self.current + count - 1) % count),
            Key::Char(digit @ '1'..='9') => self.switch_tab(*digit as usize - '1' as usize),
            Key::Char('q') => self.cx.is_quitting = true,
            Key::Char('r') => {
                if self.cx.me.account_id.is_empty() {
                    self.load_me();
                }
                self.load_tab(true);
            }
            Key::Char(':') => jql::open(&mut self.cx, ""),
            Key::Char('?') => {
                self.cx.push(Layer::Help(Help::default()));
            }
            Key::Char('B') => self.choose_board(),
            Key::Char('X') => self.close_tab(),
            _ => {}
        }
    }

    fn close_tab(&mut self) {
        let fixed = self.tabs.len() - self.cx.state.tabs.len();
        let Some(index) = self.current.checked_sub(fixed) else {
            return self.cx.warn("閉じられるのは自分で追加したタブだけです");
        };
        let question = format!("タブ「{}」を閉じますか", self.cx.state.tabs[index].name);
        picker::confirm(&mut self.cx, question, "閉じる", move |app| {
            app.cx.state.tabs.remove(index);
            app.tabs.remove(fixed + index);
            app.cx.save_state();
            app.switch_tab(fixed + index - 1);
        });
    }

    /// 表示しているものに足りないデータを取りにいく
    fn sync(&mut self) {
        let visible = match self.layers.last_mut() {
            Some((_, Layer::List(page))) => Some(&mut page.list),
            Some(_) => None,
            None => match self.tabs.get_mut(self.current) {
                Some(Tab::Issues(tab)) => Some(&mut **tab),
                Some(Tab::Release(tab)) => {
                    tab.sync(&mut self.cx);
                    None
                }
                None => None,
            },
        };
        preview::sync(&mut self.cx, visible.as_deref());
        self.run_deferred();
    }

    fn draw(&mut self, canvas: &mut Canvas) {
        let (w, h) = (canvas.width(), canvas.height());
        self.cx.size = (w, h);
        canvas.border = self.cx.config.border;
        if w < 20 || h < 8 {
            return canvas.lines(0, h, &[Line::text(on(BASE), "画面が小さすぎます")], BASE);
        }
        let full = self.layers.iter().rposition(|(_, layer)| layer.is_full());
        if full.is_none() {
            self.draw_tabs(canvas);
        }
        for (_, layer) in &mut self.layers[full.unwrap_or(0)..] {
            layer.draw(&self.cx, canvas);
        }
    }

    fn tab_label(&self, index: usize) -> String {
        let name = match &self.tabs[index] {
            Tab::Issues(tab) => clean(&tab.title),
            Tab::Release(_) => "リリース".into(),
        };
        format!(" {} {name} ", index + 1)
    }

    fn draw_tabs(&mut self, canvas: &mut Canvas) {
        let (w, h) = (canvas.width(), canvas.height());
        let dim = on(BAR).fg(DIM);
        canvas.line(0, &Line::blank(BAR));
        if self.tabs.is_empty() {
            let note = if self.cx.note.is_empty() {
                "読み込み中"
            } else {
                &self.cx.note
            };
            let mut lines = vec![Line::blank(BASE)];
            lines.extend(paragraph(on(BASE), note, w - 2));
            lines.push(Line::blank(BASE));
            lines.push(Line::text(on(BASE).fg(DIM), "r 再試行  q 終了"));
            return canvas.lines(1, h, &lines, BASE);
        }
        // 選んでいるタブが入るように、左のタブから隠す
        let labels: Vec<_> = (0..self.tabs.len()).map(|i| self.tab_label(i)).collect();
        let mut first = 0;
        while first < self.current
            && labels[first..=self.current]
                .iter()
                .map(|l| width(l))
                .sum::<usize>()
                > w - 4
        {
            first += 1;
        }
        let mut x = 0;
        for (i, label) in labels.iter().enumerate().skip(first) {
            let reserved = if i + 1 < labels.len() { 4 } else { 0 };
            if x + width(label) + reserved > w {
                canvas.put(x, 0, w - x, dim, &format!(" +{}", labels.len() - i));
                break;
            }
            let style = if i == self.current {
                bold(on(SELECT))
            } else {
                dim
            };
            x += canvas.put(x, 0, w - x, style, label);
        }
        let mut top = 1;
        if h >= 30 && canvas.frame_rows() == 0 {
            canvas.line(1, &Line::blank(BASE));
            top = 2;
        }
        let cx = &self.cx;
        match &mut self.tabs[self.current] {
            Tab::Issues(tab) => {
                let bottom = draw_footer(cx, canvas, tab.status(cx), tab.hints());
                tab.draw(cx, canvas, top, bottom);
            }
            Tab::Release(tab) => {
                let bottom = draw_footer(cx, canvas, tab.status(cx), &release::HINTS);
                tab.draw(cx, canvas, top, bottom);
            }
        }
    }
}

/// 状態行とキー操作の案内を描き、その上端の行を返す
fn draw_footer(cx: &Cx, canvas: &mut Canvas, status: (String, Seg), hints: &[&str]) -> usize {
    let (w, h) = (canvas.width(), canvas.height());
    let rows = if h < 24 { 1 } else { 2 };
    canvas.hints(h - rows, rows, hints);
    if cx.note.is_empty() {
        let line = Line::text(on(BAR).fg(DIM), status.0).right(vec![status.1]);
        canvas.line(h - rows - 1, &line);
        return h - rows - 1;
    }
    // 長いエラーは、最大4行まで折り返して出す
    let color = if cx.is_warning { ORANGE } else { TEXT };
    let mut lines = paragraph(on(BAR).fg(color), &cx.note, w - 2);
    lines.truncate(4);
    let top = h - rows - lines.len();
    canvas.lines(top, h - rows, &lines, BAR);
    top
}

/// 最後に取得した時刻
fn sync_seg(at: Option<Timestamp>, is_loading: bool, is_offline: bool) -> Seg {
    let dim = on(BAR).fg(DIM);
    let when = at.map(|at| {
        let format = if time::days_ago(at) == 0 {
            "%H:%M"
        } else {
            "%m-%d %H:%M"
        };
        time::format(at, format)
    });
    match when {
        Some(when) if is_offline => seg(dim.fg(ORANGE), format!("オフライン {when}時点")),
        None if is_offline => seg(dim.fg(ORANGE), "オフライン"),
        _ if is_loading => seg(dim, "更新中"),
        Some(when) => seg(dim, format!("同期 {when}")),
        None => seg(dim, ""),
    }
}
