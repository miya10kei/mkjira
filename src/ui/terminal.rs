//! 端末の準備と後始末、入力待ち、外部エディタ。

use std::{
    env, fs,
    io::{self, IsTerminal, Read, stdin, stdout},
    os::{
        fd::{AsFd, AsRawFd},
        unix::net::UnixStream,
    },
    path::PathBuf,
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use crossterm::{
    clipboard::CopyToClipboard,
    event::{
        self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEvent, KeyEventKind,
        KeyModifiers,
    },
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use rustix::event::{FdSetElement, FdSetIter, Timespec, fd_set_insert, fd_set_num_elements};
use signal_hook::consts::{SIGHUP, SIGTERM, SIGWINCH};

use super::{App, Key, draw};
use crate::{
    config::{self, Config, Store},
    jira::Client,
};

pub fn run(client: Client, config: Config, store: Store, is_demo: bool) -> Result<()> {
    if !stdin().is_terminal() || !stdout().is_terminal() {
        bail!("端末の中で起動してください");
    }
    let (receiver, waker) = UnixStream::pair()?;
    receiver.set_nonblocking(true)?;
    waker.set_nonblocking(true)?;
    // 端末が消えると、crosstermは入力を読むループから戻らない。後始末もできないので、すぐに終わる
    signal_hook::flag::register_conditional_shutdown(SIGHUP, 1, Arc::new(AtomicBool::new(true)))?;
    let is_stopped = Arc::new(AtomicBool::new(false));
    signal_hook::flag::register(SIGTERM, is_stopped.clone())?;
    for signal in [SIGTERM, SIGWINCH] {
        signal_hook::low_level::pipe::register(signal, waker.try_clone()?)?;
    }

    let mut app = App::new(client, config, store, is_demo);
    app.cx.waker = Some(Arc::new(waker));
    let mut terminal = ratatui::init();
    let result = execute!(stdout(), EnableBracketedPaste)
        .map_err(Into::into)
        .and_then(|()| main_loop(&mut app, &mut terminal, receiver, &is_stopped));
    let _ = execute!(stdout(), DisableBracketedPaste);
    ratatui::restore();
    result
}

fn main_loop(
    app: &mut App,
    terminal: &mut ratatui::DefaultTerminal,
    mut waker: UnixStream,
    is_stopped: &AtomicBool,
) -> Result<()> {
    let is_true_color = has_true_color();
    let refresh = app.cx.config.refresh;
    let mut refresh_at = refresh.map(|every| Instant::now() + every);
    let size = terminal.size()?;
    app.cx.size = (size.width.into(), size.height.into());
    app.start();
    loop {
        app.sync();
        if std::mem::take(&mut app.cx.needs_clear) {
            terminal.clear()?;
        }
        terminal.draw(|frame| {
            let mut canvas = draw::Canvas {
                buffer: frame.buffer_mut(),
                cursor: None,
            };
            app.draw(&mut canvas);
            if !is_true_color {
                draw::reduce_colors(canvas.buffer);
            }
            if let Some(cursor) = canvas.cursor {
                frame.set_cursor_position(cursor);
            }
        })?;
        if let Some(text) = app.cx.clipboard.take() {
            execute!(stdout(), CopyToClipboard::to_clipboard_from(text))?;
        }

        let next = app
            .cx
            .timers
            .iter()
            .map(|(at, _)| *at)
            .chain(refresh_at)
            .min();
        let has_input = wait(&waker, next)?;
        while matches!(waker.read(&mut [0; 64]), Ok(1..)) {}
        if is_stopped.load(Ordering::Relaxed) {
            return Ok(());
        }

        // SIGHUPが届かない場合でも、読めるものがないのに入力ありなら、端末は消えている
        if has_input && !matches!(rustix::io::ioctl_fionread(stdin()), Ok(1..)) {
            bail!("端末から切り離されました");
        }
        while event::poll(Duration::ZERO)? {
            match event::read()? {
                Event::Key(key) if key.kind != KeyEventKind::Release => {
                    if let Some(key) = convert(key) {
                        app.handle(&key);
                    }
                }
                Event::Paste(text) => app.handle(&Key::Paste(text)),
                _ => {}
            }
            if app.cx.is_quitting {
                return Ok(());
            }
        }
        while let Ok(job) = app.receiver.try_recv() {
            app.run_job(job);
        }
        let now = Instant::now();
        while let Some(index) = app.cx.timers.iter().position(|(at, _)| *at <= now) {
            let (_, job) = app.cx.timers.remove(index);
            app.run_job(job);
        }
        if refresh_at.is_some_and(|at| at <= now) {
            refresh_at = refresh.map(|every| now + every);
            if app.layers.is_empty() {
                app.load_tab(true);
            }
        }
    }
}

/// 入力、結果、シグナル、`until`のどれかまで眠る。入力があれば`true`
fn wait(waker: &UnixStream, until: Option<Instant>) -> Result<bool> {
    let stdin = stdin();
    let (input, waker) = (stdin.as_fd().as_raw_fd(), waker.as_fd().as_raw_fd());
    let count = input.max(waker) + 1;
    let mut fds = vec![FdSetElement::default(); fd_set_num_elements(2, count)];
    fd_set_insert(&mut fds, input);
    fd_set_insert(&mut fds, waker);
    let timeout = until.map(|at| {
        // 切り捨てると、時刻の直前で何度も起きてしまう
        let left = at.saturating_duration_since(Instant::now()) + Duration::from_millis(1);
        Timespec {
            tv_sec: left.as_secs() as _,
            tv_nsec: left.subsec_nanos() as _,
        }
    });
    // macOSのpollは端末を扱えないことがあるため、selectを使う
    // SAFETY: 渡すファイル記述子は、この関数が終わるまで開いている
    let ready =
        unsafe { rustix::event::select(count, Some(&mut fds), None, None, timeout.as_ref()) };
    match ready {
        Ok(0) | Err(rustix::io::Errno::INTR) => Ok(false),
        Ok(_) => Ok(FdSetIter::new(&fds).any(|fd| fd == input)),
        Err(error) => Err(error).context("入力を待てません"),
    }
}

fn has_true_color() -> bool {
    let value = |name| env::var(name).unwrap_or_default();
    matches!(&*value("COLORTERM"), "truecolor" | "24bit") || value("TERM").ends_with("-direct")
}

fn convert(key: KeyEvent) -> Option<Key> {
    let has = |modifier| key.modifiers.contains(modifier);
    Some(match key.code {
        KeyCode::Char('h') if has(KeyModifiers::CONTROL) => Key::Backspace,
        KeyCode::Char(c) if has(KeyModifiers::CONTROL) => Key::Ctrl(c.to_ascii_lowercase()),
        KeyCode::Char(_) if has(KeyModifiers::ALT) => return None,
        KeyCode::Char(c) => Key::Char(c),
        KeyCode::Enter => Key::Enter,
        KeyCode::Esc => Key::Esc,
        KeyCode::Tab => Key::Tab,
        KeyCode::BackTab => Key::BackTab,
        KeyCode::Up => Key::Up,
        KeyCode::Down => Key::Down,
        KeyCode::Left => Key::Left,
        KeyCode::Right => Key::Right,
        KeyCode::Home => Key::Home,
        KeyCode::End => Key::End,
        KeyCode::Backspace => Key::Backspace,
        KeyCode::Delete => Key::Delete,
        _ => return None,
    })
}

/// 本人だけが読める一時ファイル
fn temporary(name: &str, text: &str) -> io::Result<PathBuf> {
    let nanos = jiff::Timestamp::now().as_nanosecond();
    let path = env::temp_dir().join(format!("mkjira-{name}-{}-{nanos}.md", std::process::id()));
    config::create_private(&path, text)?;
    Ok(path)
}

/// `$EDITOR`で編集した文章を返す。変更がなければ`None`
pub fn edit(initial: &str) -> std::result::Result<Option<String>, String> {
    let path = temporary("edit", initial).map_err(|error| error.to_string())?;
    let editor = ["VISUAL", "EDITOR"]
        .iter()
        .filter_map(|name| env::var(name).ok())
        .find(|editor| !editor.is_empty())
        .unwrap_or_else(|| "vi".into());
    let _ = execute!(stdout(), DisableBracketedPaste, LeaveAlternateScreen);
    let _ = disable_raw_mode();
    // EDITORには引数が付いていることがある
    let status = Command::new("sh")
        .arg("-c")
        .arg(format!("{editor} \"$1\""))
        .arg("mkjira")
        .arg(&path)
        .status();
    let _ = enable_raw_mode();
    let _ = execute!(stdout(), EnterAlternateScreen, EnableBracketedPaste);
    let text = fs::read_to_string(&path);
    let _ = fs::remove_file(&path);
    if !status.is_ok_and(|status| status.success()) {
        return Err(format!(
            "エディタが異常終了したため、変更を破棄しました: {editor}"
        ));
    }
    let text = text.map_err(|error| error.to_string())?;
    Ok((text != initial).then_some(text))
}

/// 送れなかった文章を、失わないように保存する
pub fn save_draft(text: &str) -> io::Result<PathBuf> {
    temporary("draft", text)
}
