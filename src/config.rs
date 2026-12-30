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

use crate::jira::{Client, Http};

/// 一覧と詳細を囲む線
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Border {
    #[default]
    Line,
    /// 罫線を2桁の幅で描く端末のために、ASCIIだけで描く
    Ascii,
    None,
}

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
    border: Border,
    preview_fields: Option<Vec<String>>,
}

#[derive(Debug)]
pub struct Config {
    pub site: String,
    pub email: String,
    pub token: String,
    /// トークンの取得元。画面に出す
    pub token_source: &'static str,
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
    pub border: Border,
    /// ボード下の詳細に出すフィールドの名前
    pub preview_fields: Vec<String>,
}

fn default_preview_fields() -> Vec<String> {
    // 標準の「環境」の名前は、Jiraの言語によって変わる
    ["Flagged", "環境", "Environment"].map(String::from).into()
}

pub const TEMPLATE: &str = r#"# mkjira の設定
site  = "example.atlassian.net"
email = "you@example.com"

# APIトークンは `mkjira auth login` で保存する。
# パスワードマネージャーから読む場合は、代わりにトークンを出力するコマンドを書く。
# token_command = "pass show jira/token"

# スコープ付きのAPIトークンを使う場合だけ指定する
# cloud_id = ""

# 省略すると起動時に選ぶ
# board = 1

# リリースタブの対象。省略するとボードのプロジェクト
# project = "APP"

# epics     = false  # 進行中以外のエピックも、ボードの課題として並べる
# done_days = 14     # 完了した課題をボードに残す日数
# refresh   = "5m"   # 表示中のタブの自動更新。"0" で止める
# cache     = true   # 課題を手元に保存し、起動直後とオフライン時に表示する
# border    = "line" # 一覧と詳細の枠。罫線がずれる端末では "ascii"、枠なしは "none"

# ボード下の詳細に、値があるときだけ出すフィールド。Jiraでの名前で指定する
# preview_fields = ["Flagged", "環境", "Environment"]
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

fn site_dir(variable: &str, default: &str, site: &str) -> PathBuf {
    dir(variable, default).join(site.replace(['/', ':'], "_"))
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
            token_source: "",
            cloud_id: String::new(),
            board: 1,
            project: String::new(),
            epics: false,
            done_days: 14,
            refresh: Some(Duration::from_secs(300)),
            cache: false,
            border: Border::default(),
            preview_fields: default_preview_fields(),
        }
    }

    pub fn load(path: &Path) -> Result<Self> {
        let text = match fs::read_to_string(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => bail!(
                "設定ファイルがありません: {}\n`mkjira auth login` で接続先とAPIトークンを設定できます",
                path.display()
            ),
            text => text.context("設定ファイルを読めません")?,
        };
        let (mut config, token_command) = Self::parse(&text)?;
        (config.token, config.token_source) = find_token(
            &env::var("MKJIRA_TOKEN").unwrap_or_default(),
            &token_path(&config.site),
            &token_command,
        )?;
        Ok(config)
    }

    /// トークン以外の設定と、`token_command`
    fn parse(text: &str) -> Result<(Self, String)> {
        let file: File = toml::from_str(text).context("設定ファイルを読めません")?;
        if file.site.is_empty() || file.email.is_empty() {
            bail!("設定ファイルに site と email が必要です");
        }
        let site = file.site.trim();
        let site = site.strip_prefix("https://").unwrap_or(site);
        let site = site.trim_end_matches('/').to_owned();
        if !is_host(&site) {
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
        let config = Self {
            site,
            email: file.email,
            token: String::new(),
            token_source: "",
            cloud_id: file.cloud_id,
            board: file.board,
            project: file.project,
            epics: file.epics,
            done_days: file.done_days.filter(|days| *days > 0).unwrap_or(14),
            refresh,
            cache: file.cache.unwrap_or(true),
            border: file.border,
            preview_fields: file.preview_fields.unwrap_or_else(default_preview_fields),
        };
        Ok((config, file.token_command))
    }

    pub fn has_preview_field(&self, name: &str) -> bool {
        let mut names = self.preview_fields.iter();
        names.any(|wanted| wanted.to_lowercase() == name.to_lowercase())
    }

    pub fn client(&self) -> Client {
        let account = Account {
            site: self.site.clone(),
            email: self.email.clone(),
            cloud_id: self.cloud_id.clone(),
        };
        account.client(&self.token)
    }
}

/// 認証情報を別の場所へ送らないよう、ホスト名（とポート）だけを認める
pub fn is_host(site: &str) -> bool {
    let is_allowed = |c: char| c.is_ascii_alphanumeric() || ".-:".contains(c);
    !site.is_empty() && site.chars().all(is_allowed)
}

fn token_path(site: &str) -> PathBuf {
    site_dir("XDG_STATE_HOME", ".local/state", site).join("token")
}

/// `mkjira auth login`で得たトークンを、本人だけが読めるファイルに保存する
pub fn save_token(site: &str, token: &str) -> Result<PathBuf> {
    let path = token_path(site);
    replace_file(&path, token)
        .with_context(|| format!("トークンを保存できません: {}", path.display()))?;
    Ok(path)
}

/// 保存したトークンを消す。なければ`false`
pub fn delete_token(site: &str) -> Result<bool> {
    match fs::remove_file(token_path(site)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        result => result.map(|()| true).context("トークンを消せません"),
    }
}

/// 環境変数、保存したトークン、`token_command`の順に探す
fn find_token(env_token: &str, saved: &Path, command: &str) -> Result<(String, &'static str)> {
    if !env_token.trim().is_empty() {
        return Ok((env_token.trim().into(), "環境変数 MKJIRA_TOKEN"));
    }
    match fs::read_to_string(saved) {
        Ok(token) if !token.trim().is_empty() => {
            return Ok((token.trim().into(), "mkjira auth login で保存したトークン"));
        }
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            return Err(error)
                .with_context(|| format!("トークンを読めません: {}", saved.display()));
        }
        _ => {}
    }
    Ok((run_token_command(command)?, "token_command"))
}

/// 設定ファイルにある接続先。まだなければ空
#[derive(Debug, Default, PartialEq)]
pub struct Account {
    pub site: String,
    pub email: String,
    /// スコープ付きトークンの場合だけ
    pub cloud_id: String,
}

impl Account {
    pub fn load(path: &Path) -> Result<Self> {
        let text = match fs::read_to_string(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            text => text.context("設定ファイルを読めません")?,
        };
        let file: File = toml::from_str(&text).context("設定ファイルを読めません")?;
        // ひな形のままの値は、まだ設定していないとみなす
        let own = |value: String| match &*value {
            "example.atlassian.net" | "you@example.com" => String::new(),
            _ => value,
        };
        Ok(Self {
            site: own(file.site),
            email: own(file.email),
            cloud_id: file.cloud_id,
        })
    }

    pub fn client(&self, token: &str) -> Client {
        let base = if self.cloud_id.is_empty() {
            format!("https://{}", self.site)
        } else {
            format!("https://api.atlassian.com/ex/jira/{}", self.cloud_id)
        };
        Client::new(Http::new(base, &self.email, token))
    }

    /// 設定ファイルの接続先だけを書き換える。ほかの設定とコメントは残す
    pub fn save(&self, path: &Path) -> Result<()> {
        let text = match fs::read_to_string(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => TEMPLATE.into(),
            text => text.context("設定ファイルを読めません")?,
        };
        let text = self.apply(&text)?;
        // 設定ファイルがdotfilesなどへのリンクなら、リンク先を書き換える
        let path = fs::canonicalize(path).unwrap_or_else(|_| path.into());
        replace_file(&path, &text)
            .with_context(|| format!("設定ファイルを書けません: {}", path.display()))
    }

    fn apply(&self, text: &str) -> Result<String> {
        let mut lines: Vec<String> = text.lines().map(Into::into).collect();
        let mut added = Vec::new();
        for (name, value) in [
            ("site", &self.site),
            ("email", &self.email),
            ("cloud_id", &self.cloud_id),
        ] {
            let is_setting = |line: &String| {
                let rest = line.trim_start().strip_prefix(name);
                rest.is_some_and(|rest| rest.trim_start().starts_with('='))
            };
            // JSONの文字列は、TOMLの文字列としても正しい
            let line = format!("{name:<5} = {}", serde_json::Value::from(value.as_str()));
            match lines.iter().position(is_setting) {
                Some(at) if value.is_empty() => _ = lines.remove(at),
                Some(at) => lines[at] = line,
                None if value.is_empty() => {}
                None => added.push(line),
            }
        }
        lines.splice(0..0, added);
        let text = lines.join("\n") + "\n";
        // 1行ずつの書き換えでは直せない書き方なら、壊す前に止める
        let file = toml::from_str::<File>(&text).ok();
        if file.is_none_or(|file| {
            (&file.site, &file.email, &file.cloud_id) != (&self.site, &self.email, &self.cloud_id)
        }) {
            bail!("設定ファイルを書き換えられません。site と email を手で直してください");
        }
        Ok(text)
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
        bail!("APIトークンがありません。`mkjira auth login` で設定できます");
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
        Self {
            state: Some(site_dir("XDG_STATE_HOME", ".local/state", site)),
            cache: cache.then(|| site_dir("XDG_CACHE_HOME", ".cache", site)),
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

fn write(dir: Option<&Path>, name: &str, value: &impl Serialize) -> io::Result<()> {
    let Some(dir) = dir else { return Ok(()) };
    let text = serde_json::to_string(value)?;
    replace_file(&dir.join(format!("{name}.json")), &text)
}

/// 本人だけが読めるファイルにする。同時に動く別のmkjiraが書きかけを読まないよう、
/// 一時ファイルから置き換える
fn replace_file(path: &Path, text: &str) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        create_dir(dir)?;
    }
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(format!("-{}.tmp", std::process::id()));
    let temporary = PathBuf::from(temporary);
    let _ = fs::remove_file(&temporary);
    create_private(&temporary, text)?;
    fs::rename(&temporary, path)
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
    fn finds_the_token_in_order() {
        let saved = temp_dir("token").join("token");
        let command = "printf \"secret\\nnote\"";
        let find = |env| find_token(env, &saved, command).unwrap().0;
        assert_eq!(find(""), "secret");
        replace_file(&saved, "saved").unwrap();
        assert_eq!(find(""), "saved");
        assert_eq!(find(" env\n"), "env");
        fs::remove_file(&saved).unwrap();
        for bad in ["", "exit 1", "true"] {
            assert!(find_token("", &saved, bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn login_changes_only_the_account() {
        let mut account = Account {
            site: "x.atlassian.net".into(),
            email: "a\"@b".into(),
            cloud_id: "id".into(),
        };
        let path = temp_dir("account").join("a/config.toml");
        account.save(&path).unwrap();
        assert_eq!(Account::load(&path).unwrap(), account);
        account.cloud_id.clear();
        account.save(&path).unwrap();
        assert_eq!(Account::load(&path).unwrap(), account);

        let text = "# メモ\nboard = 3\n  site='old'\nemail='old' # 旧\n";
        let text = account.apply(text).unwrap();
        assert!(text.starts_with("# メモ\nboard = 3\nsite "), "{text}");
        assert!(account.apply("email = \"\"\"\nx\"\"\"\n").is_err());

        let link = path.with_file_name("link.toml");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        account.email = "new".into();
        account.save(&link).unwrap();
        assert!(link.is_symlink());
        assert_eq!(Account::load(&path).unwrap().email, "new");
    }

    #[test]
    fn template_has_no_account() {
        let path = temp_dir("template").join("config.toml");
        init(&path).unwrap();
        assert_eq!(Account::load(&path).unwrap(), Account::default());
    }

    #[test]
    fn rejects_bad_settings() {
        let good = "site='https://x.atlassian.net/'\nemail='a@b'\n";
        let (config, _) = Config::parse(good).unwrap();
        assert_eq!((&*config.site, config.done_days), ("x.atlassian.net", 14));
        for bad in [
            "email='a@b'",
            "site='x.atlassian.net'\nemail='a@b'\ntypo=1",
            "site='x.atlassian.net@evil.example'\nemail='a@b'",
            "site='http://x.atlassian.net'\nemail='a@b'",
            "site='x.atlassian.net'\nemail='a@b'\nrefresh='1s'",
        ] {
            assert!(Config::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn template_is_valid_and_never_overwrites() {
        Config::parse(TEMPLATE).unwrap();
        let path = temp_dir("init").join("a/config.toml");
        init(&path).unwrap();
        assert!(init(&path).is_err());
    }
}
