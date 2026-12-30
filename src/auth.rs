//! `mkjira auth`: 接続先とAPIトークンの設定。

use std::{
    env,
    io::{self, BufRead, IsTerminal, Write},
    path::Path,
};

use anyhow::{Result, bail};
use clap::Subcommand;
use crossterm::{
    event::{self, Event, KeyCode, KeyEventKind, KeyModifiers},
    terminal::{disable_raw_mode, enable_raw_mode},
};

use crate::{
    config::{self, Account, Config},
    jira::{self, Error, User},
};

const TOKEN_PAGE: &str = "https://id.atlassian.com/manage-profile/security/api-tokens";

#[derive(Subcommand)]
pub enum Command {
    /// サイト、メール、APIトークンを入力し、接続を確かめて保存する
    Login {
        /// Jiraのサイト（例: example.atlassian.net）
        #[arg(long)]
        site: Option<String>,
        /// Atlassianアカウントのメールアドレス
        #[arg(long)]
        email: Option<String>,
    },
    /// 接続先と、接続できるかを表示する
    Status,
    /// 保存したAPIトークンを消す
    Logout,
}

pub fn run(command: Command, path: &Path) -> Result<()> {
    match command {
        Command::Login { site, email } => login(site, email, path),
        Command::Status => status(path),
        Command::Logout => logout(path),
    }
}

fn login(site: Option<String>, email: Option<String>, path: &Path) -> Result<()> {
    let is_interactive = io::stdin().is_terminal();
    let old = Account::load(path)?;
    let choose = |given: Option<String>, label, option, old: &str| match given {
        Some(value) => Ok(value),
        None if is_interactive => ask(label, old),
        None if !old.is_empty() => Ok(old.to_owned()),
        None => bail!("{option} を指定してください"),
    };
    let site = choose(
        site,
        "サイト（例: example.atlassian.net）",
        "--site",
        &old.site,
    )?;
    let Some(site) = normalize_site(&site) else {
        bail!("サイトは example.atlassian.net の形で入力してください: {site:?}");
    };
    let email = choose(email, "メールアドレス", "--email", &old.email)?;
    let email = email.trim().to_owned();
    if email.is_empty() {
        bail!("メールアドレスを入力してください");
    }
    let mut account = Account {
        site,
        email,
        cloud_id: String::new(),
    };
    if is_interactive {
        println!("APIトークンの発行: {TOKEN_PAGE}");
    }
    let (token, user) = loop {
        let token = if is_interactive {
            ask_secret("APIトークン（表示されません）: ")?
        } else {
            let mut line = String::new();
            io::stdin().lock().read_line(&mut line)?;
            line.trim().to_owned()
        };
        if token.is_empty() {
            bail!("APIトークンが空です。何も保存していません");
        }
        println!("{} に接続しています", account.site);
        match connect(&mut account, &token) {
            Ok(user) => break (token, user),
            Err(Error::Api { status: 401, .. }) if is_interactive => {
                println!("認証に失敗しました。入力し直してください（Ctrl-c で中止）");
            }
            Err(Error::Api { status: 401, .. }) => {
                bail!("認証に失敗しました。メールアドレスとAPIトークンを確認してください")
            }
            Err(error) => bail!("{error}。何も保存していません"),
        }
    };
    let saved = config::save_token(&account.site, &token)?;
    account.save(path)?;
    println!("{} としてログインしました", user.display_name);
    println!("設定: {}", path.display());
    println!("トークン: {}（本人だけが読める平文）", saved.display());
    if env::var("MKJIRA_TOKEN").is_ok_and(|token| !token.trim().is_empty()) {
        println!("注意: 環境変数 MKJIRA_TOKEN があるため、保存したトークンより優先されます");
    }
    Ok(())
}

/// 接続を確かめる。スコープ付きのトークンなら、`cloud_id`を埋める
fn connect(account: &mut Account, token: &str) -> jira::Result<User> {
    let client = account.client(token);
    let error = match client.myself() {
        Err(
            error @ Error::Api {
                status: 401 | 403, ..
            },
        ) => error,
        result => return result,
    };
    // スコープ付きのトークンは、サイトのURLでは使えない
    let Ok(cloud_id) = client.cloud_id() else {
        return Err(error);
    };
    account.cloud_id = cloud_id;
    match account.client(token).myself() {
        Ok(user) => Ok(user),
        Err(scoped) => {
            account.cloud_id.clear();
            Err(if matches!(scoped, Error::Api { .. }) {
                scoped
            } else {
                error
            })
        }
    }
}

fn status(path: &Path) -> Result<()> {
    let config = Config::load(path)?;
    println!("サイト: {}", config.site);
    println!("メール: {}", config.email);
    println!("トークン: {}", config.token_source);
    match config.client().myself() {
        Ok(user) => println!("接続: OK  {}", user.display_name),
        Err(error) => bail!("{error}"),
    }
    Ok(())
}

fn logout(path: &Path) -> Result<()> {
    let Some(site) = normalize_site(&Account::load(path)?.site) else {
        bail!("ログインしていません");
    };
    if !config::delete_token(&site)? {
        bail!("{site} の保存したトークンはありません");
    }
    println!("{site} のトークンを消しました。Atlassian側での無効化: {TOKEN_PAGE}");
    Ok(())
}

/// ブラウザのURLや、`example`だけの入力も受け付ける
fn normalize_site(text: &str) -> Option<String> {
    let text = text.trim();
    let text = text.strip_prefix("https://").unwrap_or(text);
    let host = text
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default()
        .to_lowercase();
    if text.contains("://") || !config::is_host(&host) {
        return None;
    }
    let is_name = !host.contains(['.', ':']);
    Some(if is_name {
        host + ".atlassian.net"
    } else {
        host
    })
}

fn ask(label: &str, old: &str) -> Result<String> {
    if old.is_empty() {
        print!("{label}: ");
    } else {
        print!("{label} [{old}]: ");
    }
    io::stdout().flush()?;
    let mut line = String::new();
    if io::stdin().lock().read_line(&mut line)? == 0 {
        bail!("中止しました");
    }
    let line = line.trim();
    Ok(if line.is_empty() { old } else { line }.into())
}

/// 入力した文字を画面に出さずに読む
fn ask_secret(label: &str) -> Result<String> {
    print!("{label}");
    io::stdout().flush()?;
    enable_raw_mode()?;
    let text = read_secret();
    disable_raw_mode()?;
    println!();
    match text? {
        Some(text) => Ok(text.trim().into()),
        None => bail!("中止しました。何も保存していません"),
    }
}

fn read_secret() -> io::Result<Option<String>> {
    let mut text = String::new();
    loop {
        let Event::Key(key) = event::read()? else {
            continue;
        };
        if key.kind == KeyEventKind::Release {
            continue;
        }
        let has_control = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Enter => return Ok(Some(text)),
            KeyCode::Char('j') if has_control => return Ok(Some(text)),
            KeyCode::Char('c' | 'd') if has_control => return Ok(None),
            KeyCode::Char('u') if has_control => text.clear(),
            KeyCode::Char(_) if has_control => {}
            KeyCode::Char(character) => text.push(character),
            KeyCode::Backspace => _ = text.pop(),
            KeyCode::Esc => return Ok(None),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_names_hosts_and_urls() {
        for text in [
            "Example",
            "example.atlassian.net",
            " https://example.atlassian.net/jira/software/projects/APP/boards/1?x=1\n",
        ] {
            assert_eq!(
                normalize_site(text).as_deref(),
                Some("example.atlassian.net")
            );
        }
        for bad in ["", "http://example.atlassian.net", "a@evil.example", "日本"] {
            assert_eq!(normalize_site(bad), None, "{bad}");
        }
    }
}
