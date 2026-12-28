mod adf;
mod config;
mod demo;
mod jira;
mod time;
mod ui;

use std::path::PathBuf;

use anyhow::{Result, bail};
use clap::{Parser, Subcommand};

use config::{Config, Store};
use demo::Demo;
use jira::{Client, Http};

/// Jira Cloudの軽量TUI
#[derive(Parser)]
#[command(version)]
struct Args {
    /// 接続せずに架空の課題で試す
    #[arg(long, global = true)]
    demo: bool,
    /// 設定ファイル（既定は~/.config/mkjira/config.toml）
    #[arg(long, global = true, value_name = "PATH")]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// 設定ファイルのひな形を作る
    Init,
    /// 接続と権限を確認する（読み取りのみ）
    Check,
}

fn main() -> Result<()> {
    let args = Args::parse();
    let path = args.config.unwrap_or_else(config::path);
    if let Some(Command::Init) = args.command {
        config::init(&path)?;
        println!("作成しました: {}", path.display());
        return Ok(());
    }
    let (config, client, store) = if args.demo {
        (Config::demo(), Client::new(Demo::new()), Store::default())
    } else {
        let config = Config::load(&path)?;
        let http = Http::new(config.api_base(), &config.email, &config.token);
        let store = Store::new(&config.site, config.cache);
        (config, Client::new(http), store)
    };
    match args.command {
        Some(Command::Check) => check(&client, &config),
        _ => ui::run(client, config, store, args.demo),
    }
}

/// mkjiraが使うAPIを、1回ずつ読み取る
fn check(client: &Client, config: &Config) -> Result<()> {
    let mut has_failed = false;
    let mut report = |what: &str, result: jira::Result<String>| match result {
        Ok(text) => println!("{what}: OK  {text}"),
        Err(error) => {
            has_failed = true;
            println!("{what}: NG  {error}");
        }
    };
    let me = client.myself().map(|user| user.display_name);
    let is_connected = me.is_ok();
    report("認証", me);
    if !is_connected {
        bail!("接続を確認できませんでした");
    }
    let boards = client.boards();
    let first = boards.as_ref().ok().and_then(|boards| boards.first());
    let id = if config.board == 0 {
        first.map_or(0, |board| board.id)
    } else {
        config.board
    };
    report("ボード", boards.map(|boards| format!("{}件", boards.len())));
    if id != 0 {
        let board = client.board_config(id);
        let filter = board.as_ref().ok().map(|board| board.filter.id.clone());
        report(
            "ボード設定",
            board.map(|board| {
                format!(
                    "{} (id {id}、{}列)",
                    board.name,
                    board.column_config.columns.len()
                )
            }),
        );
        if let Some(filter) = filter {
            let issues = client.search(&format!("filter = {filter} ORDER BY Rank ASC"), 1);
            let issue = issues
                .as_ref()
                .ok()
                .and_then(|(issues, _)| issues.first())
                .cloned();
            report("課題の検索", issues.map(|_| String::new()));
            if let Some(issue) = issue {
                let project = &issue.fields.project.key;
                report(
                    "課題の詳細",
                    client.detail(&issue.key).map(|_| String::new()),
                );
                report(
                    "状態の遷移",
                    client.transitions(&issue.key).map(|_| String::new()),
                );
                let versions = client.versions(project, "unreleased", "sequence", 1);
                report("バージョン", versions.map(|_| String::new()));
                let admin = client.can_admin_project(project);
                let admin = admin.map(|is_admin| {
                    if is_admin {
                        "あり"
                    } else {
                        "なし (閲覧のみ)"
                    }
                });
                report("リリースの権限", admin.map(String::from));
            }
        }
    }
    if has_failed {
        bail!("一部の確認に失敗しました");
    }
    Ok(())
}
