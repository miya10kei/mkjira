mod adf;
mod auth;
mod config;
mod demo;
mod jira;
mod time;
mod ui;

use std::{
    collections::BTreeMap,
    io::{self, Write},
    path::PathBuf,
};

use anyhow::{Result, bail};
use clap::{CommandFactory, Parser, Subcommand};
use clap_complete::Shell;

use config::{Config, Store};
use demo::Demo;
use jira::{BoardConfig, Client};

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
    /// 接続先とAPIトークンを設定する
    #[command(subcommand)]
    Auth(auth::Command),
    /// 設定ファイルのひな形を作る
    Init,
    /// 接続と権限を確認する（読み取りのみ）
    Check,
    /// シェルの補完スクリプトを出力する（例: source <(mkjira completion zsh)）
    Completion { shell: Shell },
}

fn main() -> Result<()> {
    let args = Args::parse();
    let path = args.config.unwrap_or_else(config::path);
    if let Some(Command::Init) = args.command {
        config::init(&path)?;
        println!("作成しました: {}", path.display());
        println!("`mkjira auth login` で、接続先とAPIトークンを設定できます");
        return Ok(());
    }
    if let Some(Command::Completion { shell }) = args.command {
        let mut script = Vec::new();
        clap_complete::generate(shell, &mut Args::command(), "mkjira", &mut script);
        return Ok(io::stdout().write_all(&script)?);
    }
    if let Some(Command::Auth(command)) = args.command {
        return auth::run(command, &path);
    }
    let (client, config, store) = if args.demo {
        (Client::new(Demo::new()), Config::demo(), Store::default())
    } else {
        let config = Config::load(&path)?;
        let store = Store::new(&config.site, config.cache);
        (config.client(), config, store)
    };
    match args.command {
        Some(Command::Check) => check(&client, &config),
        _ => ui::run(client, config, store, args.demo),
    }
}

/// 完了していないエピックの状態と、ボードで出す列
fn check_epics(client: &Client, board: &BoardConfig, project: &str) -> jira::Result<String> {
    let (epics, _) = client.search(&ui::epic_jql(board, project, &[]), ui::LIMIT)?;
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for epic in &epics {
        let status = &epic.fields.status;
        let columns = &board.column_config.columns;
        let has_own = columns.iter().any(|column| column.has(status));
        let own = if has_own {
            ""
        } else {
            "、列の割り当てなし"
        };
        let place = match board.epic_column(status) {
            Some(column) => format!("「{}」に表示", columns[column].name),
            None => "子の見出しとしてだけ表示".into(),
        };
        let text = format!("{} ({}{own}): {place}", status.name, status.category.key);
        *counts.entry(text).or_default() += 1;
    }
    let counts = counts
        .iter()
        .map(|(text, count)| format!("\n  {text}  {count}件"));
    Ok(format!("{}件{}", epics.len(), counts.collect::<String>()))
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
        let info = client.board(id).unwrap_or_default();
        let project = if config.project.is_empty() {
            info.location.project_key
        } else {
            config.project.clone()
        };
        let board = client.board_config(id, &project);
        let config_of_board = board.as_ref().ok().cloned();
        let filter = board.as_ref().ok().map(|board| board.filter.id.clone());
        report(
            "ボード設定",
            board.map(|board| {
                format!(
                    "{} (id {id}、{}、{}列)",
                    board.name,
                    info.kind,
                    board.column_config.columns.len()
                )
            }),
        );
        if let Some(board) = config_of_board {
            report("エピック", check_epics(client, &board, &project));
        }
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
                    client.detail(&issue.key).map(|detail| {
                        let mut shown: Vec<_> = detail.names.values().collect();
                        shown.retain(|name| config.has_preview_field(name));
                        shown.sort();
                        shown.dedup();
                        if shown.is_empty() {
                            format!("{} には、一覧の下に出すフィールドがない", issue.key)
                        } else {
                            format!("{} の一覧の下に出すフィールド {shown:?}", issue.key)
                        }
                    }),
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
