//! 設定ファイルの読み込みと、状態・キャッシュの保存。

use std::{
    env,
    fs::{self, DirBuilder, OpenOptions},
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct File {
    site: String,
    email: String,
    token_command: String,
    cloud_id: String,
    board: i64,
    project: String,
    epics: bool,
    done_days: Option<u32>,
    refresh: Option<String>,
    cache: Option<bool>,
}

#[derive(Debug)]
pub struct Config {
    pub site: String,
    pub email: String,
    pub token: String,
    pub cloud_id: String,
    pub board: i64,
    /// リリースタブの対象。空ならボードのプロジェクト
    pub project: String,
    /// エピックもボードに並べる
    pub epics: bool,
    /// 完了した課題をボードに残す日数
    pub done_days: u32,
    pub refresh: Option<Duration>,
    pub cache: bool,
}

pub const TEMPLATE: &str = r#"# mkjira の設定
site  = "example.atlassian.net"
email = "you@example.com"

# APIトークンを出力するコマンド。環境変数 MKJIRA_TOKEN があればそちらを使う。
# 発行: https://id.atlassian.com/manage-profile/security/api-tokens
token_command = "pass show jira/token"

# スコープ付きのAPIトークンを使う場合だけ指定する
# cloud_id = ""

# 省略すると起動時に選ぶ
# board = 1

# リリースタブの対象。省略するとボードのプロジェクト
# project = "APP"

# epics     = false  # エピックもボードに並べる（ツリーには常に出る）
# done_days = 14     # 完了した課題をボードに残す日数
# refresh   = "5m"   # 表示中のタブの自動更新。"0" で止める
# cache     = true   # 課題を手元に保存し、起動直後とオフライン時に表示する
"#;

pub fn path() -> PathBuf {
    dir("XDG_CONFIG_HOME", ".config").join("config.toml")
}

fn dir(variable: &str, default: &str) -> PathBuf {
    let base = env::var_os(variable)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env::var_os("HOME").unwrap_or_default()).join(default));
    base.join("mkjira")
}

fn create_dir(dir: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(dir)
}

/// 本人だけが読めるファイルを新しく作る。すでにあれば失敗する
pub fn create_private(path: &Path, text: &str) -> io::Result<()> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?
        .write_all(text.as_bytes())
}

/// ひな形を書く。既存の設定は上書きしない
pub fn init(path: &Path) -> Result<()> {
    if let Some(dir) = path.parent() {
        create_dir(dir)?;
    }
    create_private(path, TEMPLATE)
        .with_context(|| format!("設定ファイルを作れません: {}", path.display()))
}

impl Config {
    pub fn demo() -> Self {
        Self {
            site: "demo.atlassian.net".into(),
            email: String::new(),
            token: String::new(),
            cloud_id: String::new(),
            board: 1,
            project: String::new(),
            epics: false,
            done_days: 14,
            refresh: Some(Duration::from_secs(300)),
            cache: false,
        }
    }

    pub fn load(path: &Path) -> Result<Self> {
        let text = match fs::read_to_string(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => bail!(
                "設定ファイルがありません: {}\n`mkjira init` でひな形を作れます",
                path.display()
            ),
            text => text.context("設定ファイルを読めません")?,
        };
        let env_token = env::var("MKJIRA_TOKEN").unwrap_or_default();
        Self::parse(&text, env_token.trim())
    }

    fn parse(text: &str, env_token: &str) -> Result<Self> {
        let file: File = toml::from_str(text).context("設定ファイルを読めません")?;
        let site = file.site.trim();
        let site = site.strip_prefix("https://").unwrap_or(site);
        let site = site.trim_end_matches('/').to_owned();
        if site.is_empty() || file.email.is_empty() {
            bail!("設定ファイルに site と email が必要です");
        }
        // 認証情報を別のホストへ送らないよう、ホスト名以外は受け付けない
        if site.contains(['/', ' ', '@', '?', '#']) {
            bail!("site はホスト名だけを書いてください: {site:?}");
        }
        if file.cloud_id.contains(['/', ' ', '?', '#']) {
            bail!("cloud_id が正しくありません: {:?}", file.cloud_id);
        }
        let refresh = match file.refresh.as_deref() {
            None => Some(Duration::from_secs(300)),
            Some("0") => None,
            Some(text) => Some(
                duration(text)
                    .filter(|time| *time >= Duration::from_secs(30))
                    .with_context(|| {
                        format!("refresh は 30s 以上の時間か \"0\" にしてください: {text:?}")
                    })?,
            ),
        };
        let token = if env_token.is_empty() {
            run_token_command(&file.token_command)?
        } else {
            env_token.into()
        };
        Ok(Self {
            site,
            email: file.email,
            token,
            cloud_id: file.cloud_id,
            board: file.board,
            project: file.project,
            epics: file.epics,
            done_days: file.done_days.filter(|days| *days > 0).unwrap_or(14),
            refresh,
            cache: file.cache.unwrap_or(true),
        })
    }

    pub fn api_base(&self) -> String {
        if self.cloud_id.is_empty() {
            format!("https://{}", self.site)
        } else {
            format!("https://api.atlassian.com/ex/jira/{}", self.cloud_id)
        }
    }
}

/// `90s`、`5m`、`1h`の形
fn duration(text: &str) -> Option<Duration> {
    let (number, unit) = text.split_at_checked(text.len().checked_sub(1)?)?;
    let seconds = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        _ => return None,
    };
    Some(Duration::from_secs(
        number.parse::<u64>().ok()?.checked_mul(seconds)?,
    ))
}

fn run_token_command(command: &str) -> Result<String> {
    if command.is_empty() {
        bail!("APIトークンがありません。MKJIRA_TOKEN か token_command を設定してください");
    }
    let output = Command::new("sh")
        .args(["-c", command])
        .stdin(Stdio::inherit())
        .stderr(Stdio::inherit())
        .output()
        .context("token_command を実行できません")?;
    if !output.status.success() {
        bail!("token_command が失敗しました: {}", output.status);
    }
    // パスワードマネージャーは、2行目以降にメモを出すことが多い
    let text = String::from_utf8_lossy(&output.stdout);
    match text.trim().lines().next() {
        Some(token) => Ok(token.trim().into()),
        None => bail!("token_command が何も出力しませんでした"),
    }
}

/// JQLを保存したタブ
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SavedTab {
    pub name: String,
    pub jql: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub board: i64,
    pub tabs: Vec<SavedTab>,
    pub history: Vec<String>,
}

/// 1つのサイトの状態とキャッシュの置き場所。`None`なら保存しない
#[derive(Clone, Default)]
pub struct Store {
    state: Option<PathBuf>,
    cache: Option<PathBuf>,
}

impl Store {
    pub fn new(site: &str, cache: bool) -> Self {
        let name = site.replace(['/', ':'], "_");
        Self {
            state: Some(dir("XDG_STATE_HOME", ".local/state").join(&name)),
            cache: cache.then(|| dir("XDG_CACHE_HOME", ".cache").join(&name)),
        }
    }

    #[cfg(test)]
    pub fn at(dir: &Path) -> Self {
        Self {
            state: Some(dir.join("state")),
            cache: Some(dir.join("cache")),
        }
    }

    pub fn load_state(&self) -> State {
        read(self.state.as_deref(), "state").unwrap_or_default()
    }

    pub fn save_state(&self, state: &State) -> io::Result<()> {
        write(self.state.as_deref(), "state", state)
    }

    pub fn load_cache<T: DeserializeOwned>(&self, name: &str) -> Option<T> {
        read(self.cache.as_deref(), name)
    }

    pub fn save_cache(&self, name: &str, value: &impl Serialize) -> io::Result<()> {
        write(self.cache.as_deref(), name, value)
    }
}

fn read<T: DeserializeOwned>(dir: Option<&Path>, name: &str) -> Option<T> {
    let bytes = fs::read(dir?.join(format!("{name}.json"))).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// 同時に動く別のmkjiraが書きかけを読まないよう、一時ファイルから置き換える
fn write(dir: Option<&Path>, name: &str, value: &impl Serialize) -> io::Result<()> {
    let Some(dir) = dir else { return Ok(()) };
    create_dir(dir)?;
    let temporary = dir.join(format!("{name}-{}.tmp", std::process::id()));
    let _ = fs::remove_file(&temporary);
    create_private(&temporary, &serde_json::to_string(value)?)?;
    fs::rename(&temporary, dir.join(format!("{name}.json")))
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// テストごとの空のディレクトリ
    pub fn temp_dir(name: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!("mkjira-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn reads_the_token_from_a_command() {
        let text = "site='https://x.atlassian.net/'\nemail='a@b'\ntoken_command='printf \"secret\\nnote\"'\n";
        let config = Config::parse(text, "").unwrap();
        assert_eq!(config.site, "x.atlassian.net");
        assert_eq!(config.token, "secret");
        assert_eq!(config.done_days, 14);
        assert_eq!(Config::parse(text, "other").unwrap().token, "other");
    }

    #[test]
    fn rejects_bad_settings() {
        for bad in [
            "email='a@b'",
            "site='x.atlassian.net'\nemail='a@b'",
            "site='x.atlassian.net'\nemail='a@b'\ntypo=1\ntoken_command='echo x'",
            "site='x.atlassian.net@evil.example'\nemail='a@b'\ntoken_command='echo x'",
            "site='http://x.atlassian.net'\nemail='a@b'\ntoken_command='echo x'",
            "site='x.atlassian.net'\nemail='a@b'\ntoken_command='echo x'\nrefresh='1s'",
            "site='x.atlassian.net'\nemail='a@b'\ntoken_command='exit 1'",
            "site='x.atlassian.net'\nemail='a@b'\ntoken_command='true'",
        ] {
            assert!(Config::parse(bad, "").is_err(), "{bad}");
        }
    }

    #[test]
    fn template_is_valid_and_never_overwrites() {
        Config::parse(TEMPLATE, "token").unwrap();
        let path = temp_dir("init").join("a/config.toml");
        init(&path).unwrap();
        assert!(init(&path).is_err());
    }
}
