//! mkjiraが使う範囲だけの、Jira Cloud REST APIのクライアント。

use std::{
    collections::HashMap,
    fmt,
    io::Read,
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

use jiff::Timestamp;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::DeserializeOwned};
use serde_json::{Map, Value, json};

/// 一覧で取得する項目。本文とコメントは、選んだ課題の分だけ別に取得する
pub const LIST_FIELDS: [&str; 9] = [
    "summary",
    "status",
    "assignee",
    "priority",
    "issuetype",
    "project",
    "parent",
    "updated",
    "duedate",
];

#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    Api {
        status: u16,
        messages: Vec<String>,
    },
    /// Jiraに届かなかった
    Offline,
    Other(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn is_offline(&self) -> bool {
        *self == Self::Offline
    }
}

impl std::error::Error for Error {}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (status, messages) = match self {
            Self::Offline => return f.write_str("Jiraに接続できません"),
            Self::Other(message) => return f.write_str(message),
            Self::Api { status, messages } => (*status, messages.join(" / ")),
        };
        match status {
            401 => f.write_str(
                "認証に失敗しました。メールアドレスとAPIトークンを確認してください。`mkjira auth login` で設定し直せます (401)",
            ),
            _ if !messages.is_empty() => write!(f, "{messages} ({status})"),
            403 => f.write_str("この操作をする権限がありません (403)"),
            404 => f.write_str("見つからないか、閲覧する権限がありません (404)"),
            429 => f.write_str("Jiraの呼び出し回数の上限に達しました。少し待ってください (429)"),
            _ => write!(f, "Jiraがエラーを返しました ({status})"),
        }
    }
}

/// `null`も「値なし」として読む
fn lax<'de, D: Deserializer<'de>, T: Default + Deserialize<'de>>(
    d: D,
) -> std::result::Result<T, D::Error> {
    Ok(Option::deserialize(d)?.unwrap_or_default())
}

/// 時刻。読めない値は「なし」にする
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Time(pub Option<Timestamp>);

impl<'de> Deserialize<'de> for Time {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let text = Option::<String>::deserialize(d)?;
        Ok(Self(text.and_then(|text| crate::time::parse(&text))))
    }
}

impl Serialize for Time {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        self.0.map(|at| at.to_string()).serialize(s)
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct User {
    pub account_id: String,
    #[serde(deserialize_with = "lax")]
    pub display_name: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Category {
    /// `new`、`indeterminate`、`done`
    pub key: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Status {
    pub id: String,
    pub name: String,
    #[serde(rename = "statusCategory", deserialize_with = "lax")]
    pub category: Category,
}

impl Status {
    pub fn is_done(&self) -> bool {
        self.category.key == "done"
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Priority {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct IssueType {
    pub id: String,
    pub name: String,
    pub subtask: bool,
    #[serde(deserialize_with = "lax")]
    pub hierarchy_level: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Project {
    pub id: String,
    pub key: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Fields {
    #[serde(deserialize_with = "lax")]
    pub summary: String,
    #[serde(deserialize_with = "lax")]
    pub status: Status,
    pub assignee: Option<User>,
    pub reporter: Option<User>,
    pub priority: Option<Priority>,
    #[serde(rename = "issuetype", deserialize_with = "lax")]
    pub kind: IssueType,
    #[serde(deserialize_with = "lax")]
    pub project: Project,
    pub parent: Option<Box<Issue>>,
    pub updated: Time,
    #[serde(deserialize_with = "lax")]
    pub duedate: String,
    #[serde(rename = "fixVersions", deserialize_with = "lax")]
    pub fix_versions: Vec<Version>,
    pub description: Value,
    #[serde(deserialize_with = "lax")]
    pub subtasks: Vec<Issue>,
    #[serde(rename = "issuelinks", deserialize_with = "lax")]
    pub links: Vec<Link>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Issue {
    pub id: String,
    pub key: String,
    #[serde(deserialize_with = "lax")]
    pub fields: Fields,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LinkType {
    pub inward: String,
    pub outward: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Link {
    #[serde(rename = "type")]
    kind: LinkType,
    #[serde(rename = "inwardIssue")]
    inward: Option<Issue>,
    #[serde(rename = "outwardIssue")]
    outward: Option<Issue>,
}

impl Link {
    /// リンク先と、この課題から見た関係
    pub fn target(&self) -> Option<(&Issue, &str)> {
        let inward = self.inward.as_ref().map(|i| (i, &*self.kind.inward));
        inward.or_else(|| self.outward.as_ref().map(|i| (i, &*self.kind.outward)))
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Schema {
    #[serde(rename = "type", deserialize_with = "lax")]
    pub kind: String,
    #[serde(deserialize_with = "lax")]
    pub items: String,
    #[serde(deserialize_with = "lax")]
    pub system: String,
    #[serde(deserialize_with = "lax")]
    pub custom: String,
}

impl Schema {
    /// カスタムフィールドの種類のキーの末尾（`textarea`、`select`など）
    pub fn custom_type(&self) -> &str {
        self.custom.rsplit(':').next().unwrap_or_default()
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Choice {
    pub id: String,
    #[serde(deserialize_with = "lax")]
    name: String,
    #[serde(deserialize_with = "lax")]
    value: String,
    pub released: bool,
    pub archived: bool,
}

impl Choice {
    pub fn label(&self) -> &str {
        if self.name.is_empty() {
            &self.value
        } else {
            &self.name
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct FieldMeta {
    #[serde(rename = "fieldId")]
    pub id: String,
    pub key: String,
    pub name: String,
    pub required: bool,
    pub has_default_value: bool,
    #[serde(deserialize_with = "lax")]
    pub operations: Vec<String>,
    #[serde(deserialize_with = "lax")]
    pub schema: Schema,
    #[serde(rename = "allowedValues", deserialize_with = "choices")]
    pub choices: Option<Vec<Choice>>,
}

/// 文字列だけの選択肢など、扱わない形のものは読み飛ばす
fn choices<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<Option<Vec<Choice>>, D::Error> {
    let values = Option::<Vec<Value>>::deserialize(d)?;
    Ok(values.map(|values| {
        values
            .into_iter()
            .filter_map(|value| serde_json::from_value::<Choice>(value).ok())
            .filter(|choice| !choice.id.is_empty())
            .collect()
    }))
}

/// 1件の課題のすべての項目と、編集できる項目
#[derive(Debug, Default)]
pub struct Detail {
    pub issue: Issue,
    pub raw: Map<String, Value>,
    pub names: HashMap<String, String>,
    pub schema: HashMap<String, Schema>,
    pub edit: HashMap<String, FieldMeta>,
}

impl Detail {
    pub fn value(&self, id: &str) -> &Value {
        self.raw.get(id).unwrap_or(&Value::Null)
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Transition {
    pub id: String,
    pub name: String,
    pub to: Status,
    #[serde(deserialize_with = "lax")]
    pub fields: HashMap<String, FieldMeta>,
}

impl Transition {
    /// 入力しないと移せない項目
    pub fn required(&self) -> Vec<&FieldMeta> {
        let mut fields: Vec<_> = self.fields.values().collect();
        fields.retain(|field| field.required && !field.has_default_value);
        fields.sort_by(|a, b| a.name.cmp(&b.name));
        fields
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Comment {
    #[serde(deserialize_with = "lax")]
    pub author: User,
    pub created: Time,
    pub body: Value,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Comments {
    pub total: usize,
    pub comments: Vec<Comment>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Location {
    #[serde(deserialize_with = "lax")]
    pub project_key: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Board {
    pub id: i64,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(deserialize_with = "lax")]
    pub location: Location,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct StatusRef {
    id: String,
}

/// 完了の列の`rank`
pub const DONE: u8 = 2;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Column {
    pub name: String,
    #[serde(deserialize_with = "lax")]
    pub max: usize,
    #[serde(deserialize_with = "lax")]
    statuses: Vec<StatusRef>,
    /// 画面での並び順。進行中が0、未着手が1、完了が`DONE`
    pub rank: u8,
}

impl Column {
    /// 状態のカテゴリから並び順を決める。カテゴリが分からなければ、列の位置で推測する
    fn set_rank(&mut self, statuses: &[Status], is_first: bool, is_last: bool) {
        let own = statuses.iter().filter(|status| self.has(status));
        let ranks = own.filter_map(|status| match &*status.category.key {
            "indeterminate" => Some(0),
            "new" => Some(1),
            "done" => Some(DONE),
            _ => None,
        });
        self.rank = ranks.min().unwrap_or(match (is_first, is_last) {
            (true, _) => 1,
            (_, true) => DONE,
            _ => 0,
        });
    }

    pub fn has(&self, status: &Status) -> bool {
        self.statuses.iter().any(|s| s.id == status.id)
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ColumnConfig {
    #[serde(deserialize_with = "lax")]
    pub columns: Vec<Column>,
    /// `none`、`issueCount`、`issueCountExclSubs`
    #[serde(deserialize_with = "lax")]
    pub constraint_type: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Filter {
    pub id: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SubQuery {
    #[serde(deserialize_with = "lax")]
    pub query: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BoardConfig {
    pub id: i64,
    pub name: String,
    #[serde(deserialize_with = "lax")]
    pub filter: Filter,
    #[serde(deserialize_with = "lax")]
    pub sub_query: SubQuery,
    #[serde(deserialize_with = "lax")]
    pub column_config: ColumnConfig,
}

impl BoardConfig {
    /// 着手したエピックを出す列。未着手か完了なら`None`
    pub fn epic_column(&self, status: &Status) -> Option<usize> {
        let columns = &self.column_config.columns;
        // 作業タイプごとに状態が違うと、エピックの状態は列にないことがある。同じ名前の列で補う
        let own = columns
            .iter()
            .position(|column| column.has(status))
            .or_else(|| columns.iter().position(|column| column.name == status.name));
        if status.is_done() || own.is_some_and(|i| columns[i].rank == DONE) {
            return None;
        }
        // 独自の状態は、カテゴリが未着手のままのことがある。最初の列を出ていれば、着手とみなす
        if let Some(i) = own.filter(|i| *i > 0 || columns[*i].rank == 0) {
            return Some(i);
        }
        let is_started = status.category.key == "indeterminate";
        let first = columns.iter().position(|column| column.rank == 0);
        first.filter(|_| is_started)
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct StatusCount {
    pub unmapped: usize,
    pub to_do: usize,
    pub in_progress: usize,
    pub done: usize,
}

impl StatusCount {
    pub fn total(&self) -> usize {
        self.unmapped + self.to_do + self.in_progress + self.done
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Version {
    pub id: String,
    pub name: String,
    #[serde(deserialize_with = "lax")]
    pub description: String,
    #[serde(deserialize_with = "lax")]
    pub start_date: String,
    #[serde(deserialize_with = "lax")]
    pub release_date: String,
    pub released: bool,
    pub archived: bool,
    #[serde(rename = "issuesStatusForFixVersion")]
    pub count: Option<StatusCount>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct VersionPage {
    pub total: usize,
    pub values: Vec<Version>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Suggestion {
    pub value: String,
    #[serde(deserialize_with = "lax")]
    pub display_name: String,
}

/// JQLで使えるフィールドと関数
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct JqlWords {
    #[serde(rename = "visibleFieldNames")]
    pub fields: Vec<Suggestion>,
    #[serde(rename = "visibleFunctionNames")]
    pub functions: Vec<Suggestion>,
}

/// 値がないか、空かどうか
/// 数が多くなる項目を除いた、すべてのフィールド
const ALL_FIELDS: &str = "*all,-comment,-worklog,-attachment";

pub fn is_empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(text) => text.is_empty(),
        Value::Array(items) => items.is_empty(),
        _ => false,
    }
}

pub struct Request {
    pub method: &'static str,
    /// エンコード済みのパス
    pub path: String,
    pub query: Vec<(&'static str, String)>,
    pub body: Option<Value>,
}

pub struct Reply {
    pub status: u16,
    pub retry_after: Option<u64>,
    pub body: Vec<u8>,
}

/// Jiraへの経路。デモとテストでは、メモリ上の模擬Jiraに差し替える
pub trait Transport: Send + Sync {
    /// 届かなければ`None`
    fn send(&self, request: &Request) -> Option<Reply>;
}

pub struct Http {
    agent: ureq::Agent,
    base: String,
    authorization: String,
}

impl Http {
    pub fn new(base: String, email: &str, token: &str) -> Self {
        let tls = ureq::tls::TlsConfig::builder()
            .root_certs(ureq::tls::RootCerts::PlatformVerifier)
            .build();
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(60)))
            .max_idle_connections_per_host(2)
            .user_agent(concat!("mkjira/", env!("CARGO_PKG_VERSION")))
            .tls_config(tls)
            .build()
            .into();
        Self {
            agent,
            base,
            authorization: format!("Basic {}", base64(format!("{email}:{token}").as_bytes())),
        }
    }
}

fn base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .chain([0; 2].iter())
            .take(3)
            .fold(0usize, |n, byte| n << 8 | usize::from(*byte));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(TABLE[n >> (18 - 6 * i) & 63].into());
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// URLのパスとクエリに使う文字以外をエンコードする
fn escape(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(byte.into());
        } else {
            out += &format!("%{byte:02X}");
        }
    }
    out
}

impl Transport for Http {
    fn send(&self, request: &Request) -> Option<Reply> {
        let mut url = format!("{}{}", self.base, request.path);
        for (i, (name, value)) in request.query.iter().enumerate() {
            url += if i == 0 { "?" } else { "&" };
            url += &format!("{name}={}", escape(value));
        }
        let builder = ureq::http::Request::builder()
            .method(request.method)
            .uri(url)
            .header("Authorization", &self.authorization)
            .header("Accept", "application/json");
        let response = match &request.body {
            Some(body) => self.agent.run(
                builder
                    .header("Content-Type", "application/json")
                    .body(body.to_string())
                    .ok()?,
            ),
            None => self.agent.run(builder.body(()).ok()?),
        };
        let mut response = response.ok()?;
        let mut body = Vec::new();
        response
            .body_mut()
            .as_reader()
            .read_to_end(&mut body)
            .ok()?;
        Some(Reply {
            status: response.status().as_u16(),
            retry_after: response
                .headers()
                .get("Retry-After")
                .and_then(|value| value.to_str().ok()?.parse().ok()),
            body,
        })
    }
}

pub struct Client {
    transport: Box<dyn Transport>,
    /// 最近変更した課題のID。検索結果に変更を反映させる
    touched: Mutex<Vec<i64>>,
}

type Query = Vec<(&'static str, String)>;

impl Client {
    pub fn new(transport: impl Transport + 'static) -> Self {
        Self {
            transport: Box::new(transport),
            touched: Mutex::default(),
        }
    }

    fn send(&self, request: Request) -> Result<Vec<u8>> {
        let started = Instant::now();
        let mut attempt = 0;
        loop {
            let reply = self.transport.send(&request).ok_or(Error::Offline)?;
            // 429は処理されていないので、書き込みでも送り直してよい
            if reply.status == 429 && attempt < 2 {
                attempt += 1;
                let wait = Duration::from_secs(reply.retry_after.unwrap_or(attempt * 2));
                if started.elapsed() + wait <= Duration::from_secs(20) {
                    thread::sleep(wait);
                    continue;
                }
            }
            if reply.status < 300 {
                return Ok(reply.body);
            }
            return Err(Error::Api {
                status: reply.status,
                messages: messages(&reply.body),
            });
        }
    }

    fn get<T: DeserializeOwned>(&self, path: String, query: Query) -> Result<T> {
        decode(&self.send(Request {
            method: "GET",
            path,
            query,
            body: None,
        })?)
    }

    fn write(&self, method: &'static str, path: String, body: Value) -> Result<()> {
        self.send(Request {
            method,
            path,
            query: Vec::new(),
            body: Some(body),
        })
        .map(drop)
    }

    /// サイトのクラウドID。認証は要らない
    pub fn cloud_id(&self) -> Result<String> {
        let value: Value = self.get("/_edge/tenant_info".into(), vec![])?;
        let id = value["cloudId"].as_str().unwrap_or_default();
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            return Err(Error::Other("サイトのクラウドIDを取得できません".into()));
        }
        Ok(id.into())
    }

    pub fn myself(&self) -> Result<User> {
        self.get("/rest/api/3/myself".into(), vec![])
    }

    /// JQLで検索し、最大`limit`件まで続きを読む。`true`なら、まだ続きがある
    pub fn search(&self, jql: &str, limit: usize) -> Result<(Vec<Issue>, bool)> {
        #[derive(Default, Deserialize)]
        #[serde(default, rename_all = "camelCase")]
        struct Page {
            issues: Vec<Issue>,
            next_page_token: Option<String>,
        }
        let touched = self.touched.lock().unwrap().clone();
        let mut issues = Vec::new();
        let mut token: Option<String> = None;
        loop {
            let mut body = json!({
                "jql": jql,
                "fields": LIST_FIELDS,
                "maxResults": (limit - issues.len()).min(100),
            });
            if let Some(token) = &token {
                body["nextPageToken"] = json!(token);
            }
            if !touched.is_empty() {
                body["reconcileIssues"] = json!(touched);
            }
            let page: Page = decode(&self.send(Request {
                method: "POST",
                path: "/rest/api/3/search/jql".into(),
                query: Vec::new(),
                body: Some(body),
            })?)?;
            issues.extend(page.issues);
            let next = page.next_page_token.filter(|next| !next.is_empty());
            if next.is_none() || next == token {
                return Ok((issues, false));
            }
            if issues.len() >= limit {
                return Ok((issues, true));
            }
            token = next;
        }
    }

    /// 変更した課題を覚え、検索の索引が遅れていても結果に反映されるようにする
    pub fn touch(&self, id: &str) {
        let Ok(id) = id.parse() else { return };
        let mut touched = self.touched.lock().unwrap();
        touched.retain(|other| *other != id);
        touched.push(id);
        if touched.len() > 50 {
            touched.remove(0);
        }
    }

    pub fn issue(&self, key: &str) -> Result<Issue> {
        self.get(issue_path(key, ""), vec![("fields", LIST_FIELDS.join(","))])
    }

    /// 本文と、`names`の名前のフィールドのうち値があるもの
    pub fn preview(&self, key: &str, names: &[String]) -> Result<(Value, Vec<(String, Value)>)> {
        let mut query = vec![("fields", "description".into())];
        if !names.is_empty() {
            // IDはサイトやプロジェクトごとに違うので、名前と一緒にすべて取得する
            query = vec![("fields", ALL_FIELDS.into()), ("expand", "names".into())];
        }
        let mut issue: Value = self.get(issue_path(key, ""), query)?;
        let ids: HashMap<String, String> = from_value(issue["names"].take())?;
        let mut found = Vec::new();
        for wanted in names {
            let ids = ids
                .iter()
                .filter(|(_, name)| name.to_lowercase() == wanted.to_lowercase());
            for (id, name) in ids {
                let value = issue["fields"][id].take();
                if !is_empty(&value) {
                    found.push((name.clone(), value));
                }
            }
        }
        Ok((issue["fields"]["description"].take(), found))
    }

    pub fn detail(&self, key: &str) -> Result<Detail> {
        #[derive(Default, Deserialize)]
        #[serde(default)]
        struct Meta {
            fields: HashMap<String, FieldMeta>,
        }
        let mut value: Value = self.get(
            issue_path(key, ""),
            vec![
                ("fields", ALL_FIELDS.into()),
                ("expand", "names,schema,editmeta".into()),
            ],
        )?;
        let mut meta: Meta = from_value(value["editmeta"].take())?;
        for (id, field) in &mut meta.fields {
            field.id.clone_from(id);
        }
        let names = from_value(value["names"].take())?;
        let schema = from_value(value["schema"].take())?;
        let raw = value["fields"].as_object().cloned().unwrap_or_default();
        Ok(Detail {
            issue: from_value(value)?,
            raw,
            names,
            schema,
            edit: meta.fields,
        })
    }

    /// 作業タイプに設定されたフィールド
    pub fn type_fields(&self, project: &str, kind: &str) -> Result<Vec<FieldMeta>> {
        #[derive(Default, Deserialize)]
        #[serde(default)]
        struct Page {
            fields: Vec<FieldMeta>,
            results: Vec<FieldMeta>,
            total: usize,
        }
        let mut all = Vec::new();
        loop {
            let page: Page = self.get(
                format!(
                    "/rest/api/3/issue/createmeta/{}/issuetypes/{}",
                    escape(project),
                    escape(kind)
                ),
                vec![
                    ("startAt", all.len().to_string()),
                    ("maxResults", "200".into()),
                ],
            )?;
            let before = all.len();
            for mut field in page.fields.into_iter().chain(page.results) {
                if field.id.is_empty() {
                    field.id = std::mem::take(&mut field.key);
                }
                field.choices = None; // 編集時の選択肢は、課題ごとの情報を使う
                all.push(field);
            }
            if all.len() == before || all.len() >= page.total {
                return Ok(all);
            }
        }
    }

    pub fn edit_issue(&self, key: &str, fields: &Map<String, Value>) -> Result<()> {
        self.write("PUT", issue_path(key, ""), json!({ "fields": fields }))
    }

    /// 修正バージョンを1つだけ入れ替え、ほかの修正バージョンは残す
    pub fn move_fix_version(&self, key: &str, from: &str, to: &str) -> Result<()> {
        let operations = json!([{ "remove": { "id": from } }, { "add": { "id": to } }]);
        self.write(
            "PUT",
            issue_path(key, ""),
            json!({ "update": { "fixVersions": operations } }),
        )
    }

    pub fn assign(&self, key: &str, account: Option<&str>) -> Result<()> {
        self.write(
            "PUT",
            issue_path(key, "/assignee"),
            json!({ "accountId": account }),
        )
    }

    pub fn transitions(&self, key: &str) -> Result<Vec<Transition>> {
        #[derive(Default, Deserialize)]
        #[serde(default)]
        struct Page {
            transitions: Vec<Transition>,
        }
        let mut page: Page = self.get(
            issue_path(key, "/transitions"),
            vec![("expand", "transitions.fields".into())],
        )?;
        for transition in &mut page.transitions {
            for (id, field) in &mut transition.fields {
                field.id.clone_from(id);
            }
        }
        Ok(page.transitions)
    }

    pub fn transition(&self, key: &str, id: &str, fields: &Map<String, Value>) -> Result<()> {
        let mut body = json!({ "transition": { "id": id } });
        if !fields.is_empty() {
            body["fields"] = json!(fields);
        }
        self.write("POST", issue_path(key, "/transitions"), body)
    }

    /// 新しい順のコメント
    pub fn comments(&self, key: &str, count: usize) -> Result<Comments> {
        self.get(
            issue_path(key, "/comment"),
            vec![
                ("orderBy", "-created".into()),
                ("maxResults", count.to_string()),
            ],
        )
    }

    pub fn add_comment(&self, key: &str, body: &Value) -> Result<()> {
        self.write("POST", issue_path(key, "/comment"), json!({ "body": body }))
    }

    pub fn assignable_users(&self, key: &str, query: &str) -> Result<Vec<User>> {
        self.get(
            "/rest/api/3/user/assignable/search".into(),
            vec![
                ("issueKey", key.into()),
                ("query", query.into()),
                ("maxResults", "20".into()),
            ],
        )
    }

    pub fn users(&self, query: &str) -> Result<Vec<User>> {
        self.get(
            "/rest/api/3/user/search".into(),
            vec![("query", query.into()), ("maxResults", "20".into())],
        )
    }

    pub fn boards(&self) -> Result<Vec<Board>> {
        #[derive(Default, Deserialize)]
        #[serde(default, rename_all = "camelCase")]
        struct Page {
            is_last: bool,
            values: Vec<Board>,
        }
        let mut all = Vec::new();
        loop {
            let page: Page = self.get(
                "/rest/agile/1.0/board".into(),
                vec![
                    ("startAt", all.len().to_string()),
                    ("maxResults", "50".into()),
                ],
            )?;
            let is_last = page.is_last || page.values.is_empty();
            all.extend(page.values);
            if is_last || all.len() >= 1000 {
                return Ok(all);
            }
        }
    }

    pub fn board(&self, id: i64) -> Result<Board> {
        self.get(format!("/rest/agile/1.0/board/{id}"), vec![])
    }

    /// ボードの設定。`project`は、列の並び順を決める状態のカテゴリを調べるのに使う
    pub fn board_config(&self, id: i64, project: &str) -> Result<BoardConfig> {
        let path = format!("/rest/agile/1.0/board/{id}/configuration");
        let mut config: BoardConfig = self.get(path, vec![])?;
        // 列の設定には状態のIDしかない。取得できなくても、列の並びが推測になるだけ
        let mut statuses = self.project_statuses(project).unwrap_or_default();
        let columns = &mut config.column_config.columns;
        let is_known = |id: &str| {
            let mut found = statuses.iter().filter(|status| status.id == id);
            found.any(|status| !status.category.key.is_empty())
        };
        // 全体の一覧には、チーム管理プロジェクトの状態が含まれないことがある
        if !columns
            .iter()
            .flat_map(|c| &c.statuses)
            .all(|s| is_known(&s.id))
        {
            let all: Result<Vec<Status>> = self.get("/rest/api/3/status".into(), vec![]);
            statuses.extend(all.unwrap_or_default());
        }
        let count = columns.len();
        for (i, column) in columns.iter_mut().enumerate() {
            column.set_rank(&statuses, i == 0, i + 1 == count);
        }
        Ok(config)
    }

    /// プロジェクトの、すべての作業タイプの状態
    fn project_statuses(&self, project: &str) -> Result<Vec<Status>> {
        #[derive(Default, Deserialize)]
        #[serde(default)]
        struct Kind {
            statuses: Vec<Status>,
        }
        if project.is_empty() {
            return Ok(Vec::new());
        }
        let path = format!("/rest/api/3/project/{}/statuses", escape(project));
        let kinds: Vec<Kind> = self.get(path, vec![])?;
        Ok(kinds.into_iter().flat_map(|kind| kind.statuses).collect())
    }

    /// `released`か`unreleased`のバージョンと、課題の件数
    pub fn versions(
        &self,
        project: &str,
        status: &str,
        order: &str,
        count: usize,
    ) -> Result<VersionPage> {
        self.get(
            format!("/rest/api/3/project/{}/version", escape(project)),
            vec![
                ("status", status.into()),
                ("orderBy", order.into()),
                ("maxResults", count.to_string()),
                ("expand", "issuesstatus".into()),
            ],
        )
    }

    pub fn create_version(&self, project: &str, mut fields: Map<String, Value>) -> Result<()> {
        let project: Project =
            self.get(format!("/rest/api/3/project/{}", escape(project)), vec![])?;
        let id: i64 = project.id.parse().map_err(|_| {
            Error::Other(format!(
                "プロジェクトIDが正しくありません: {:?}",
                project.id
            ))
        })?;
        fields.insert("projectId".into(), json!(id));
        self.write("POST", "/rest/api/3/version".into(), fields.into())
    }

    pub fn update_version(&self, id: &str, fields: Map<String, Value>) -> Result<()> {
        self.write(
            "PUT",
            format!("/rest/api/3/version/{}", escape(id)),
            fields.into(),
        )
    }

    pub fn can_admin_project(&self, project: &str) -> Result<bool> {
        let value: Value = self.get(
            "/rest/api/3/mypermissions".into(),
            vec![
                ("projectKey", project.into()),
                ("permissions", "ADMINISTER_PROJECTS".into()),
            ],
        )?;
        let have = &value["permissions"]["ADMINISTER_PROJECTS"]["havePermission"];
        Ok(have.as_bool().unwrap_or(false))
    }

    pub fn jql_words(&self) -> Result<JqlWords> {
        self.get("/rest/api/3/jql/autocompletedata".into(), vec![])
    }

    pub fn jql_values(&self, field: &str, prefix: &str) -> Result<Vec<Suggestion>> {
        #[derive(Default, Deserialize)]
        #[serde(default)]
        struct Page {
            results: Vec<Suggestion>,
        }
        let page: Page = self.get(
            "/rest/api/3/jql/autocompletedata/suggestions".into(),
            vec![("fieldName", field.into()), ("fieldValue", prefix.into())],
        )?;
        Ok(page.results)
    }
}

fn issue_path(key: &str, rest: &str) -> String {
    format!("/rest/api/3/issue/{}{rest}", escape(key))
}

fn broken(error: serde_json::Error) -> Error {
    Error::Other(format!("Jiraの応答を読めませんでした: {error}"))
}

fn decode<T: DeserializeOwned>(body: &[u8]) -> Result<T> {
    serde_json::from_slice(body).map_err(broken)
}

/// `null`は既定値にする
fn from_value<T: DeserializeOwned + Default>(value: Value) -> Result<T> {
    if value.is_null() {
        return Ok(T::default());
    }
    serde_json::from_value(value).map_err(broken)
}

fn messages(body: &[u8]) -> Vec<String> {
    #[derive(Default, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    struct Body {
        error_messages: Vec<String>,
        errors: std::collections::BTreeMap<String, Value>,
    }
    let body: Body = serde_json::from_slice(body).unwrap_or_default();
    let mut messages = body.error_messages;
    for (field, message) in body.errors {
        messages.push(match message {
            Value::String(message) => format!("{field}: {message}"),
            other => format!("{field}: {other}"),
        });
    }
    messages
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    type Handler = Box<dyn Fn(usize, &Request) -> (u16, Value) + Send + Sync>;

    struct Fake(Arc<Mutex<Vec<Option<Value>>>>, Handler);

    impl Transport for Fake {
        fn send(&self, request: &Request) -> Option<Reply> {
            let mut log = self.0.lock().unwrap();
            log.push(request.body.clone());
            let (status, body) = self.1(log.len(), request);
            Some(Reply {
                status,
                retry_after: Some(0),
                body: body.to_string().into(),
            })
        }
    }

    #[test]
    fn search_follows_pages_and_reconciles_edits() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let client = Client::new(Fake(
            log.clone(),
            Box::new(|n, request| {
                let last = request.body.as_ref().unwrap()["nextPageToken"] == "n2";
                let next = if last { Value::Null } else { json!("n2") };
                let issue = json!({"id": n.to_string(), "key": format!("A-{n}"), "fields": {"assignee": null, "duedate": null}});
                (200, json!({"issues": [issue], "nextPageToken": next}))
            }),
        ));
        client.touch("42");
        let (issues, more) = client.search("x", 10).unwrap();
        assert_eq!((issues.len(), more), (2, false));
        assert_eq!(issues[1].key, "A-2");
        assert_eq!(
            log.lock().unwrap()[1].as_ref().unwrap()["reconcileIssues"],
            json!([42])
        );
        assert!(client.search("x", 1).unwrap().1);
    }

    #[test]
    fn ranks_columns_by_category() {
        let board = |known: &'static str| {
            let client = Client::new(Fake(
                Arc::default(),
                Box::new(move |_, request| {
                    let status = |id: &str, key: &str| json!({"id": id, "name": id, "statusCategory": {"key": key}});
                    let column = |name: &str, ids: &[&str]| {
                        let ids: Vec<_> = ids.iter().map(|id| json!({ "id": id })).collect();
                        json!({"name": name, "statuses": ids})
                    };
                    match &*request.path {
                        "/rest/api/3/project/T/statuses" if known == "project" => (
                            200,
                            json!([{"name": "Task", "statuses": [
                                status("1", "new"), status("2", "new"), status("3", "indeterminate"),
                            ]}, {"name": "Epic", "statuses": [status("4", "done"), status("5", "done")]}]),
                        ),
                        "/rest/api/3/status" if known == "all" => (
                            200,
                            json!([
                                status("1", "new"),
                                status("2", "new"),
                                status("3", "indeterminate"),
                                status("4", "done"),
                                status("5", "done"),
                            ]),
                        ),
                        path if path.ends_with("status") || path.ends_with("statuses") => {
                            (403, json!({}))
                        }
                        _ => (
                            200,
                            json!({"columnConfig": {"columns": [
                                column("a", &["1"]), column("b", &["2"]), column("c", &["3", "4"]),
                                column("d", &["5"]),
                            ]}}),
                        ),
                    }
                }),
            ));
            let columns = client.board_config(1, "T").unwrap().column_config.columns;
            columns.iter().map(|column| column.rank).collect::<Vec<_>>()
        };
        assert_eq!(board("project"), [1, 1, 0, 2]);
        assert_eq!(board("all"), [1, 1, 0, 2]);
        assert_eq!(board("none"), [1, 0, 0, 2]);
    }

    #[test]
    fn retries_when_limited_and_reports_errors() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let client = Client::new(Fake(
            log.clone(),
            Box::new(|n, _| match n {
                1 => (429, Value::Null),
                _ => (
                    400,
                    json!({"errorMessages": ["だめ"], "errors": {"summary": "必須"}}),
                ),
            }),
        ));
        let error = client.edit_issue("A-1", &Map::new()).unwrap_err();
        assert_eq!(error.to_string(), "だめ / summary: 必須 (400)");
        assert!(!error.is_offline());
        assert_eq!(log.lock().unwrap().len(), 2);
    }

    #[test]
    fn unreachable_host_is_offline() {
        let client = Client::new(Http::new("http://127.0.0.1:1".into(), "a", "b"));
        assert_eq!(client.myself().unwrap_err(), Error::Offline);
    }

    #[test]
    fn encodes_credentials_and_urls() {
        assert_eq!(base64(b"a@b:tok"), "YUBiOnRvaw==");
        assert_eq!(base64(b"abc"), "YWJj");
        assert_eq!(base64(b"ab"), "YWI=");
        assert_eq!(escape("A-1/あ b"), "A-1%2F%E3%81%82%20b");
    }
}
