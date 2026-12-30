//! 架空の課題を持つ、メモリ上のJira。`mkjira --demo`とテストで使う。

mod jql;

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use jiff::{SignedDuration, Timestamp, ToSpan};
use serde_json::{Map, Value, json};

use crate::{
    adf,
    jira::{Reply, Request, Transport},
    time,
};

pub const ME: &str = "u-sato";
type Pair = (&'static str, &'static str);

pub const STATUSES: [(&str, &str, &str); 5] = [
    ("1", "未着手", "new"),
    ("2", "進行中", "indeterminate"),
    ("3", "レビュー中", "indeterminate"),
    ("4", "リリース待ち", "indeterminate"),
    ("5", "完了", "done"),
];
/// ID、名前、階層
pub const TYPES: [(&str, &str, i64); 4] = [
    ("10", "エピック", 1),
    ("11", "タスク", 0),
    ("12", "バグ", 0),
    ("13", "サブタスク", -1),
];
const USERS: [Pair; 4] = [
    (ME, "佐藤 健"),
    ("u-suzuki", "鈴木 葵"),
    ("u-tanaka", "田中 蓮"),
    ("u-takahashi", "高橋 凛"),
];
pub const PRIORITIES: [Pair; 4] = [
    ("1", "Highest"),
    ("2", "High"),
    ("3", "Medium"),
    ("4", "Low"),
];

pub struct Custom {
    id: &'static str,
    name: &'static str,
    kind: &'static str,
    items: &'static str,
    custom: &'static str,
    options: &'static [Pair],
    /// 持っている作業タイプ
    issue_type: &'static str,
}

const fn custom(
    issue_type: &'static str,
    id: &'static str,
    name: &'static str,
    kind: &'static str,
    items: &'static str,
    custom: &'static str,
    options: &'static [Pair],
) -> Custom {
    Custom {
        id,
        name,
        kind,
        items,
        custom,
        options,
        issue_type,
    }
}

#[rustfmt::skip]
const CUSTOM_FIELDS: [Custom; 13] = [
    custom("12", "issuerestriction", "制限対象", "issuerestriction", "issuerestriction", "", &[]),
    custom("12", "customfield_12", "環境", "string", "", "textfield", &[]),
    custom("12", "customfield_11", "Flagged", "array", "option", "multicheckboxes", &[("111", "Impediment")]),
    custom("12", "customfield_1", "顧客影響", "option", "", "select", &[("11", "大"), ("12", "中"), ("13", "小")]),
    custom("12", "customfield_2", "発生環境", "array", "option", "multiselect", &[("21", "本番"), ("22", "ステージング"), ("23", "開発")]),
    custom("12", "customfield_3", "QA担当", "user", "", "userpicker", &[]),
    custom("12", "customfield_4", "原因分類", "option", "", "select", &[("41", "実装漏れ"), ("42", "仕様の誤り"), ("43", "外部サービス"), ("44", "環境差異"), ("45", "調査中")]),
    custom("12", "customfield_5", "外部アプリの項目", "any", "", "app-panel", &[]),
    custom("11", "customfield_6", "見積り(日)", "number", "", "float", &[]),
    custom("11", "customfield_7", "作業区分", "option", "", "select", &[("71", "新規"), ("72", "改善"), ("73", "調査")]),
    custom("11", "customfield_8", "確認担当", "user", "", "userpicker", &[]),
    custom("11", "customfield_9", "対象画面", "string", "", "textfield", &[]),
    custom("11", "customfield_10", "完了条件", "string", "", "textarea", &[]),
];

struct Comment {
    author: &'static str,
    at: Timestamp,
    body: Value,
}

#[derive(Default)]
pub struct Issue {
    id: String,
    pub key: &'static str,
    pub kind: &'static str,
    pub summary: String,
    pub status: String,
    pub assignee: Option<String>,
    reporter: &'static str,
    pub priority: String,
    pub parent: &'static str,
    due: Option<String>,
    pub labels: Vec<String>,
    pub fix: Vec<String>,
    pub updated: Timestamp,
    description: Value,
    custom: Map<String, Value>,
    links: Vec<Pair>,
    comments: Vec<Comment>,
    pub viewed: usize,
}

impl Issue {
    fn project(&self) -> &str {
        self.key.split('-').next().unwrap_or_default()
    }

    pub fn category(&self) -> &'static str {
        find(&STATUSES, |s| s.0 == self.status).2
    }
}

pub struct Version {
    pub id: String,
    pub name: String,
    description: String,
    start: String,
    release: String,
    released: bool,
}

#[derive(Default)]
pub struct State {
    pub issues: Vec<Issue>,
    pub versions: Vec<Version>,
    last_id: usize,
    views: usize,
    /// すべての接続を失敗させる
    pub is_down: bool,
    /// ボードのフィルターがエピックを除く
    pub hides_epics: bool,
    /// 利用者がプロジェクトの管理者ではない
    pub is_read_only: bool,
    /// 受けたリクエストの`METHOD パス`
    pub log: Vec<String>,
}

#[derive(Clone)]
pub struct Demo(pub Arc<Mutex<State>>);

fn find<T>(items: &[T], matches: impl Fn(&T) -> bool) -> &T {
    items.iter().find(|item| matches(item)).unwrap_or(&items[0])
}

pub fn name_of(pairs: &[Pair], id: &str) -> &'static str {
    pairs.iter().find(|p| p.0 == id).map_or("", |p| p.1)
}

fn user(id: &str) -> Value {
    json!({ "accountId": id, "displayName": name_of(&USERS, id) })
}

fn option(field: &str, id: &str) -> Value {
    let field = find(&CUSTOM_FIELDS, |f| f.id == field);
    json!({ "id": id, "value": name_of(field.options, id) })
}

fn options(pairs: &[Pair], label: &str) -> Value {
    pairs
        .iter()
        .map(|p| json!({ "id": p.0, label: p.1 }))
        .collect()
}

fn stamp(at: Timestamp) -> String {
    at.strftime("%Y-%m-%dT%H:%M:%S.000+0000").to_string()
}

fn error(status: u16, message: &str) -> (u16, Value) {
    (status, json!({ "errorMessages": [message], "errors": {} }))
}

fn status_json(id: &str) -> Value {
    let s = find(&STATUSES, |s| s.0 == id);
    json!({ "id": s.0, "name": s.1, "statusCategory": { "key": s.2 } })
}

fn type_json(id: &str) -> Value {
    let t = find(&TYPES, |t| t.0 == id);
    json!({ "id": t.0, "name": t.1, "subtask": t.2 < 0, "hierarchyLevel": t.2 })
}

fn board_json() -> Value {
    json!({ "id": 1, "name": "APPカンバン", "type": "kanban", "location": { "projectKey": "APP" } })
}

impl Demo {
    pub fn new() -> Self {
        let mut state = State {
            last_id: 10000,
            ..State::default()
        };
        state.seed();
        Self(Arc::new(Mutex::new(state)))
    }
}

impl Transport for Demo {
    fn send(&self, request: &Request) -> Option<Reply> {
        let mut state = self.0.lock().unwrap();
        if state.is_down {
            return None;
        }
        state
            .log
            .push(format!("{} {}", request.method, request.path));
        let (status, body) = state.route(request);
        Some(Reply {
            status,
            retry_after: None,
            body: body.to_string().into(),
        })
    }
}

impl State {
    fn next_id(&mut self) -> String {
        self.last_id += 1;
        self.last_id.to_string()
    }

    fn seed(&mut self) {
        let date = |days: i32| (time::today().saturating_add(days.days())).to_string();
        for (id, name, days, released, description) in [
            ("270", "2.7.3", -10, true, "軽微な修正"),
            ("274", "2.7.4", -2, false, "iOS 緊急修正"),
            (
                "280",
                "2.8.0",
                11,
                false,
                "決済完了メールの重複と返金停止を解消する。",
            ),
            ("290", "2.9.0", 32, false, "管理画面"),
        ] {
            self.versions.push(Version {
                id: id.into(),
                name: name.into(),
                description: description.into(),
                start: String::new(),
                release: date(days),
                released,
            });
        }
        const DAY: i64 = 24 * 60;
        let ago = |minutes| Timestamp::now() - SignedDuration::from_mins(minutes);
        // キー、作業タイプ、要約、状態、担当、優先度、親、何分前の更新か、修正バージョン
        #[allow(clippy::type_complexity)]
        #[rustfmt::skip]
        let rows: [(&str, &str, &str, &str, &str, &str, &str, i64, &[&str]); 20] = [
            ("APP-300", "10", "決済基盤の刷新", "2", "u-suzuki", "2", "", 5 * DAY, &[]),
            ("APP-310", "10", "管理画面の改善", "1", "u-tanaka", "3", "", 6 * DAY, &[]),
            ("OPS-70", "10", "運用基盤の更新", "2", "u-takahashi", "3", "", 6 * DAY, &[]),
            ("APP-377", "12", "iOS 19でログイン後に白画面になる", "1", ME, "1", "", 26 * 60, &["274"]),
            ("APP-391", "11", "Webhook再送の上限回数を設定可能に", "1", "u-suzuki", "2", "APP-300", 2 * DAY + 60, &["280"]),
            ("APP-420", "11", "請求書PDFの宛名に部署名を追加", "1", ME, "3", "APP-310", 30 * 60, &["290"]),
            ("APP-366", "11", "通知設定画面の文言を見直す", "1", "u-tanaka", "3", "APP-310", 4 * DAY, &["290"]),
            ("OPS-81", "11", "アラートの閾値を直近の実績に合わせて見直す", "1", "u-takahashi", "3", "OPS-70", 5 * DAY, &[]),
            ("APP-352", "11", "利用されていない機能フラグを削除", "1", "", "4", "", 8 * DAY, &[]),
            ("APP-412", "12", "決済完了メールが二重に送信される", "2", ME, "1", "APP-300", 12, &["280"]),
            ("APP-405", "11", "管理画面のCSV出力をストリーム化する", "2", ME, "3", "APP-310", 180, &["290"]),
            ("OPS-88", "11", "ステージング環境のDBを15系に更新", "2", "u-takahashi", "3", "OPS-70", 2 * DAY, &[]),
            ("APP-398", "11", "検索APIのタイムアウトを3秒に短縮", "3", ME, "2", "", 60, &[]),
            ("APP-401", "12", "返金処理が途中で止まることがある", "3", "u-tanaka", "1", "APP-300", 3 * DAY, &["280"]),
            ("APP-413", "13", "重複判定の追加", "5", ME, "3", "APP-412", 20 * 60, &[]),
            ("APP-414", "13", "再送ケースのテスト", "1", ME, "3", "APP-412", 21 * 60, &[]),
            ("APP-380", "11", "決済ログの形式を統一", "5", "u-suzuki", "3", "APP-300", 4 * DAY, &["280"]),
            ("APP-371", "11", "カード会社ごとの待ち時間を設定", "5", "u-tanaka", "3", "", 5 * DAY, &["280"]),
            ("APP-369", "11", "領収書メールの件名を変更", "5", ME, "3", "", 6 * DAY, &["280"]),
            ("APP-355", "11", "決済エラーの表示文を整理", "5", "u-takahashi", "3", "", 9 * DAY, &["280", "274"]),
        ];
        for (key, kind, summary, status, assignee, priority, parent, minutes, fix) in rows {
            let id = self.next_id();
            self.issues.push(Issue {
                id,
                key,
                kind,
                summary: summary.into(),
                status: status.into(),
                assignee: (!assignee.is_empty()).then(|| assignee.into()),
                reporter: "u-suzuki",
                priority: priority.into(),
                parent,
                updated: ago(minutes),
                fix: fix.iter().map(|id| id.to_string()).collect(),
                ..Issue::default()
            });
        }
        let comment = |author, minutes, text| Comment {
            author,
            at: ago(minutes),
            body: adf::from_markdown(text),
        };
        let bug = self.find("APP-412").unwrap();
        bug.due = Some(date(2));
        bug.labels = vec!["payment".into(), "mail".into()];
        bug.links = vec![("OPS-88", "ブロック中"), ("APP-398", "関連")];
        bug.custom.extend([
            ("customfield_1".into(), option("customfield_1", "11")),
            (
                "customfield_2".into(),
                json!([option("customfield_2", "21")]),
            ),
            ("customfield_3".into(), user("u-takahashi")),
            ("customfield_5".into(), json!({ "app": "x" })),
            (
                "issuerestriction".into(),
                json!({ "issuerestrictions": {}, "shouldDisplay": false }),
            ),
            ("customfield_12".into(), json!("iOS 19")),
            (
                "customfield_11".into(),
                json!([option("customfield_11", "111")]),
            ),
        ]);
        bug.description = adf::from_markdown(
            "Webhookの再送と画面遷移が重なると、同じ注文に対して完了メールが2通届く。\n\n## 再現手順\n\n\
             1. 決済画面で通信を低速にする\n2. 完了直後にブラウザを再読み込みする\n3. 受信箱に同じ件名のメールが2通並ぶ\n\n\
             ## 期待する動作\n\n1つの注文につき完了メールは1通だけ送信される。",
        );
        bug.comments = vec![
            comment(
                ME,
                21 * 60,
                "ログを確認。再送は1.2秒後に届いており、画面側の処理とほぼ同時でした。",
            ),
            comment(
                "u-suzuki",
                240,
                "影響は先週リリース分からです。問い合わせは4件来ています。",
            ),
            comment(
                "u-tanaka",
                12,
                "送信前に注文IDで重複を判定する方針で進めてください。\nテストは再送ありのケースも追加でお願いします。",
            ),
        ];
        let task = self.find("APP-405").unwrap();
        task.due = Some(date(23));
        task.labels = vec!["admin".into()];
        task.reporter = "u-tanaka";
        task.custom.extend([
            ("customfield_6".into(), json!(3)),
            ("customfield_7".into(), option("customfield_7", "72")),
            ("customfield_8".into(), user("u-tanaka")),
            ("customfield_9".into(), json!("注文一覧")),
            ("customfield_10".into(), adf::from_markdown("- 10万行の出力でメモリ使用量が増え続けない\n- 出力の途中で中断できる\n- 列の並びは現在と同じ")),
        ]);
        task.description = adf::from_markdown(
            "全件をメモリに載せてから出力しているため、件数が多いと時間切れになる。1000行ずつ読み出して書き込む方式に変える。",
        );
        task.comments = vec![comment(
            "u-tanaka",
            180,
            "文字コードの選択は別の課題に分けます。",
        )];
    }

    fn find(&mut self, key: &str) -> Option<&mut Issue> {
        self.issues.iter_mut().find(|issue| issue.key == key)
    }

    fn stub(&self, key: &str) -> Value {
        self.issues.iter().find(|i| i.key == key).map_or(Value::Null, |i| {
            json!({ "id": i.id, "key": i.key, "fields": {
                "summary": i.summary, "status": status_json(&i.status), "issuetype": type_json(i.kind) } })
        })
    }

    fn version_json(&self, version: &Version) -> Value {
        let count = |category: &str| {
            let of_version = self.issues.iter().filter(|i| i.fix.contains(&version.id));
            of_version.filter(|i| i.category() == category).count()
        };
        json!({ "id": version.id, "name": version.name, "description": version.description, "startDate": version.start,
            "releaseDate": version.release, "released": version.released, "archived": false,
            "issuesStatusForFixVersion": { "unmapped": 0, "toDo": count("new"), "inProgress": count("indeterminate"), "done": count("done") } })
    }

    fn issue_json(&self, issue: &Issue, wanted: &[&str]) -> Value {
        let project = issue.project();
        let project_id = if project == "OPS" { "101" } else { "100" };
        let versions = self.versions.iter().filter(|v| issue.fix.contains(&v.id));
        let subtasks = self
            .issues
            .iter()
            .filter(|i| i.parent == issue.key && i.kind == "13");
        let links = issue.links.iter().map(|(key, relation)| {
            json!({ "type": { "inward": relation, "outward": relation }, "outwardIssue": self.stub(key) })
        });
        let mut all = json!({
            "summary": issue.summary, "status": status_json(&issue.status), "issuetype": type_json(issue.kind),
            "assignee": issue.assignee.as_deref().map(user), "reporter": user(issue.reporter),
            "priority": { "id": issue.priority, "name": name_of(&PRIORITIES, &issue.priority) },
            "project": { "id": project_id, "key": project, "name": project },
            "updated": stamp(issue.updated), "labels": issue.labels, "description": issue.description, "duedate": issue.due,
            "fixVersions": versions.map(|v| self.version_json(v)).collect::<Value>(),
            "subtasks": subtasks.map(|i| self.stub(i.key)).collect::<Value>(),
            "issuelinks": links.collect::<Value>(),
        });
        if !issue.parent.is_empty() {
            all["parent"] = self.stub(issue.parent);
        }
        for field in &CUSTOM_FIELDS {
            all[field.id] = issue.custom.get(field.id).cloned().unwrap_or_default();
        }
        if !wanted.iter().any(|field| field.starts_with("*all"))
            && let Value::Object(all) = &mut all
        {
            all.retain(|name, _| wanted.contains(&name.as_str()));
        }
        json!({ "id": issue.id, "key": issue.key, "fields": all })
    }

    /// 作業タイプのフィールド
    fn meta(&self, kind: &str, project: &str) -> BTreeMap<&'static str, Value> {
        let system = |id: &str, name: &str, kind: &str, items: &str| {
            json!({ "name": name, "required": id == "summary", "operations": ["set"],
                "schema": { "type": kind, "items": items, "system": id } })
        };
        #[rustfmt::skip]
        let mut fields = BTreeMap::from([
            ("summary", system("summary", "要約", "string", "")),
            ("description", system("description", "説明", "string", "")),
            ("priority", system("priority", "優先度", "priority", "")),
            ("duedate", system("duedate", "期限", "date", "")),
            ("labels", system("labels", "ラベル", "array", "string")),
            ("assignee", system("assignee", "担当者", "user", "")),
            ("fixVersions", system("fixVersions", "修正バージョン", "array", "version")),
        ]);
        let versions = self.versions.iter().filter(|_| project == "APP");
        let versions = versions.map(|v| self.version_json(v)).collect();
        fields.get_mut("fixVersions").unwrap()["allowedValues"] = versions;
        fields.get_mut("priority").unwrap()["allowedValues"] = options(&PRIORITIES, "name");
        for field in CUSTOM_FIELDS.iter().filter(|f| f.issue_type == kind) {
            let operations = if field.kind == "any" {
                json!([])
            } else {
                json!(["set"])
            };
            let mut meta = json!({ "name": field.name, "required": false, "operations": operations, "schema": {
                "type": field.kind, "items": field.items,
                "custom": format!("com.atlassian.jira.plugin.system.customfieldtypes:{}", field.custom) } });
            if !field.options.is_empty() {
                meta["allowedValues"] = options(field.options, "value");
            }
            fields.insert(field.id, meta);
        }
        fields
    }

    fn set(&mut self, key: &str, fields: &Value) -> Result<(), String> {
        let text = |value: &Value| value.as_str().map(String::from);
        let ids = |value: &Value| -> Vec<String> {
            let items = value.as_array().into_iter().flatten();
            items.filter_map(|item| text(&item["id"])).collect()
        };
        let Some(fields) = fields.as_object() else {
            return Ok(());
        };
        let issue = self.find(key).unwrap();
        let (kind, project) = (issue.kind, issue.project().to_owned());
        let meta = self.meta(kind, &project);
        let issue = self.find(key).unwrap();
        for (id, value) in fields {
            if !meta.contains_key(id.as_str()) && id != "resolution" {
                return Err(format!("フィールド '{id}' は設定できません。"));
            }
            match id.as_str() {
                "summary" => issue.summary = text(value).ok_or("要約を入力してください。")?,
                "description" => issue.description = value.clone(),
                "duedate" => issue.due = text(value),
                "priority" => issue.priority = text(&value["id"]).unwrap_or_default(),
                "assignee" => issue.assignee = text(&value["accountId"]),
                "labels" => {
                    issue.labels = value
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(text)
                        .collect()
                }
                "fixVersions" => issue.fix = ids(value),
                "resolution" => {}
                _ => {
                    let field = find(&CUSTOM_FIELDS, |f| f.id == id);
                    let value = match (field.kind, field.items) {
                        _ if value.is_null() => Value::Null,
                        ("option", _) => option(id, value["id"].as_str().unwrap_or_default()),
                        (_, "option") => ids(value).iter().map(|v| option(id, v)).collect(),
                        ("user", _) => user(value["accountId"].as_str().unwrap_or_default()),
                        _ => value.clone(),
                    };
                    issue.custom.insert(id.clone(), value);
                }
            }
        }
        issue.updated = Timestamp::now();
        Ok(())
    }

    fn route(&mut self, request: &Request) -> (u16, Value) {
        let query = |name: &str| {
            let found = request.query.iter().find(|(key, _)| *key == name);
            found.map_or("", |(_, value)| value.as_str())
        };
        let body = request.body.as_ref().unwrap_or(&Value::Null);
        let path: Vec<&str> = request
            .path
            .trim_start_matches("/rest/")
            .split('/')
            .collect();
        match (request.method, path.as_slice()) {
            ("GET", ["api", "3", "myself"]) => (200, user(ME)),
            ("GET", ["agile", "1.0", "board"]) => {
                (200, json!({ "isLast": true, "values": [board_json()] }))
            }
            ("GET", ["agile", "1.0", "board", _]) => (200, board_json()),
            ("GET", ["api", "3", "project", _, "statuses"]) => {
                let statuses = STATUSES.iter().map(|status| status_json(status.0));
                let kind = json!({ "name": "タスク", "statuses": statuses.collect::<Value>() });
                (200, json!([kind]))
            }
            ("GET", ["agile", "1.0", "board", _, "configuration"]) => {
                let column = |name: &str, max: Option<u32>, ids: &[&str]| {
                    let ids: Value = ids.iter().map(|id| json!({ "id": id })).collect();
                    let mut column = json!({ "name": name, "statuses": ids });
                    if let Some(max) = max {
                        column["max"] = json!(max);
                    }
                    column
                };
                let columns = [
                    column("未着手", None, &["1"]),
                    column("進行中", Some(4), &["2"]),
                    column("レビュー中", Some(2), &["3", "4"]),
                    column("完了", None, &["5"]),
                ];
                (
                    200,
                    json!({ "id": 1, "name": "APPカンバン", "filter": { "id": "1" },
                    "columnConfig": { "constraintType": "issueCount", "columns": columns } }),
                )
            }
            ("POST", ["api", "3", "search", "jql"]) => {
                let found = match jql::search(self, body["jql"].as_str().unwrap_or_default()) {
                    Ok(found) => found,
                    Err(message) => return error(400, &message),
                };
                let fields: Vec<&str> = body["fields"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect();
                let start: usize = body["nextPageToken"]
                    .as_str()
                    .and_then(|t| t.parse().ok())
                    .unwrap_or(0);
                let count = body["maxResults"].as_u64().unwrap_or(50) as usize;
                let end = found.len().min(start + count);
                let issues: Value = found[start..end]
                    .iter()
                    .map(|i| self.issue_json(&self.issues[*i], &fields))
                    .collect();
                let mut page = json!({ "issues": issues, "isLast": end == found.len() });
                if end < found.len() {
                    page["nextPageToken"] = json!(end.to_string());
                }
                (200, page)
            }
            (
                "GET",
                [
                    "api",
                    "3",
                    "issue",
                    "createmeta",
                    project,
                    "issuetypes",
                    kind,
                ],
            ) => {
                let mut fields: Vec<_> = self.meta(kind, project).into_iter().collect();
                fields.sort_by_key(|(id, _)| CUSTOM_FIELDS.iter().position(|f| f.id == *id));
                let fields: Vec<Value> = fields
                    .into_iter()
                    .map(|(id, mut field)| {
                        field["fieldId"] = json!(id);
                        field
                    })
                    .collect();
                (200, json!({ "total": fields.len(), "fields": fields }))
            }
            (method, ["api", "3", "issue", key, rest @ ..]) => {
                if self.find(key).is_none() {
                    return error(404, "課題が存在しないか、閲覧する権限がありません。");
                }
                self.route_issue(method, key, rest, body, &query)
            }
            ("GET", ["api", "3", "user", ..]) => {
                let found = USERS.iter().filter(|user| user.1.contains(query("query")));
                (200, found.map(|(id, _)| user(id)).collect())
            }
            ("GET", ["api", "3", "project", _]) => (200, json!({ "id": "100", "key": "APP" })),
            ("GET", ["api", "3", "project", _, "version"]) => {
                let released = query("status") == "released";
                let mut found: Vec<_> = self
                    .versions
                    .iter()
                    .filter(|v| v.released == released)
                    .collect();
                if query("orderBy").starts_with('-') {
                    found.reverse();
                }
                let count = query("maxResults").parse().unwrap_or(50);
                let values: Value = found
                    .iter()
                    .take(count)
                    .map(|v| self.version_json(v))
                    .collect();
                (200, json!({ "total": found.len(), "values": values }))
            }
            ("POST" | "PUT", ["api", "3", "version", ..]) if self.is_read_only => {
                error(403, "このプロジェクトの管理者ではありません。")
            }
            ("POST", ["api", "3", "version"]) => {
                if self
                    .versions
                    .iter()
                    .any(|v| body["name"] == v.name.as_str())
                {
                    return error(400, "同じ名前のバージョンがあります。");
                }
                let id = self.next_id();
                let mut version = Version {
                    id,
                    name: String::new(),
                    description: String::new(),
                    start: String::new(),
                    release: String::new(),
                    released: false,
                };
                version.set(body);
                self.versions.push(version);
                (201, json!({}))
            }
            ("PUT", ["api", "3", "version", id]) => {
                match self.versions.iter_mut().find(|v| v.id == *id) {
                    Some(version) => version.set(body),
                    None => return error(404, "バージョンがありません。"),
                }
                (200, json!({}))
            }
            ("GET", ["api", "3", "mypermissions"]) => (
                200,
                json!({ "permissions": { "ADMINISTER_PROJECTS": { "havePermission": !self.is_read_only } } }),
            ),
            ("GET", ["api", "3", "jql", "autocompletedata"]) => {
                let words = |pairs: &[Pair]| -> Value {
                    pairs
                        .iter()
                        .map(|p| json!({ "value": p.0, "displayName": p.1 }))
                        .collect()
                };
                #[rustfmt::skip]
                let fields = words(&[("assignee", "担当者"), ("fixVersion", "修正バージョン"), ("issuetype", "作業タイプ"), ("key", "キー"),
                    ("labels", "ラベル"), ("parent", "親"), ("priority", "優先度"), ("project", "プロジェクト"), ("status", "状態"),
                    ("statusCategory", "状態カテゴリ"), ("statusCategoryChangedDate", "カテゴリ変更日"), ("summary", "要約"), ("updated", "更新日")]);
                let functions = words(&[
                    ("currentUser()", "currentUser()"),
                    ("issueHistory()", "issueHistory()"),
                ]);
                (
                    200,
                    json!({ "visibleFieldNames": fields, "visibleFunctionNames": functions }),
                )
            }
            ("GET", ["api", "3", "jql", "autocompletedata", "suggestions"]) => {
                let names: Vec<&str> = match query("fieldName").to_lowercase().as_str() {
                    "status" => STATUSES.iter().map(|s| s.1).collect(),
                    "priority" => PRIORITIES.iter().map(|p| p.1).collect(),
                    "project" => vec!["APP", "OPS"],
                    _ => Vec::new(),
                };
                let prefix = query("fieldValue").to_lowercase();
                let found = names
                    .iter()
                    .filter(|name| name.to_lowercase().starts_with(&prefix));
                let results: Value = found
                    .map(|name| json!({ "value": name, "displayName": format!("<b>{name}</b>") }))
                    .collect();
                (200, json!({ "results": results }))
            }
            _ => error(404, "模擬Jiraにない操作です。"),
        }
    }

    fn route_issue<'q>(
        &mut self,
        method: &str,
        key: &str,
        rest: &[&str],
        body: &Value,
        query: &dyn Fn(&str) -> &'q str,
    ) -> (u16, Value) {
        let index = self.issues.iter().position(|i| i.key == key).unwrap();
        match (method, rest) {
            ("GET", []) => {
                self.views += 1;
                self.issues[index].viewed = self.views;
                let issue = &self.issues[index];
                let fields: Vec<&str> = query("fields").split(',').collect();
                let mut value = self.issue_json(issue, &fields);
                if query("expand").contains("names") {
                    let meta = self.meta(issue.kind, issue.project());
                    let part = |name: &str| -> Value {
                        let parts = meta.iter().map(|(id, f)| (id.to_string(), f[name].clone()));
                        Value::Object(parts.collect())
                    };
                    value["names"] = part("name");
                    value["schema"] = part("schema");
                    value["editmeta"] = json!({ "fields": meta });
                }
                (200, value)
            }
            ("PUT", []) => {
                if let Err(message) = self.set(key, &body["fields"]) {
                    return error(400, &message);
                }
                let operations = body["update"]["fixVersions"].as_array();
                for operation in operations.into_iter().flatten() {
                    let fix = &mut self.issues[index].fix;
                    for (verb, version) in operation.as_object().into_iter().flatten() {
                        let id = version["id"].as_str().unwrap_or_default();
                        fix.retain(|other| other != id);
                        if verb == "add" {
                            fix.push(id.into());
                        }
                    }
                }
                (204, Value::Null)
            }
            ("PUT", ["assignee"]) => {
                self.issues[index].assignee = body["accountId"].as_str().map(String::from);
                self.issues[index].updated = Timestamp::now();
                (204, Value::Null)
            }
            ("GET", ["transitions"]) => {
                let issue = &self.issues[index];
                let targets = STATUSES.iter().filter(|s| s.0 != issue.status);
                let transitions: Value = targets
                    .map(|(id, name, _)| {
                        let fields = if *id == "5" && issue.kind != "13" {
                            let choices = [("1", "完了"), ("2", "対応しない"), ("3", "重複")];
                            json!({ "resolution": { "name": "解決状況", "required": true, "operations": ["set"],
                                "schema": { "type": "resolution", "system": "resolution" }, "allowedValues": options(&choices, "name") } })
                        } else {
                            json!({})
                        };
                        json!({ "id": format!("t{id}"), "name": format!("{name}へ"), "to": status_json(id), "fields": fields })
                    })
                    .collect();
                (200, json!({ "transitions": transitions }))
            }
            ("POST", ["transitions"]) => {
                let id = body["transition"]["id"].as_str().unwrap_or_default();
                let needs = id == "t5" && self.issues[index].kind != "13";
                if needs && body["fields"]["resolution"].is_null() {
                    return error(400, "解決状況を入力してください。");
                }
                if let Err(message) = self.set(key, &body["fields"]) {
                    return error(400, &message);
                }
                self.issues[index].status = id.trim_start_matches('t').into();
                self.issues[index].updated = Timestamp::now();
                (204, Value::Null)
            }
            ("GET", ["comment"]) => {
                let comments = &self.issues[index].comments;
                let count = query("maxResults").parse().unwrap_or(50);
                let found: Value = comments
                    .iter()
                    .rev()
                    .take(count)
                    .map(|c| json!({ "author": user(c.author), "created": stamp(c.at), "body": c.body }))
                    .collect();
                (200, json!({ "total": comments.len(), "comments": found }))
            }
            ("POST", ["comment"]) => {
                self.issues[index].comments.push(Comment {
                    author: ME,
                    at: Timestamp::now(),
                    body: body["body"].clone(),
                });
                self.issues[index].updated = Timestamp::now();
                (201, json!({}))
            }
            _ => error(404, "模擬Jiraにない操作です。"),
        }
    }
}

impl Version {
    fn set(&mut self, fields: &Value) {
        for (name, value) in [
            ("name", &mut self.name),
            ("description", &mut self.description),
            ("startDate", &mut self.start),
            ("releaseDate", &mut self.release),
        ] {
            if let Some(text) = fields[name].as_str() {
                *value = text.into();
            }
        }
        self.released = fields["released"].as_bool().unwrap_or(self.released);
    }
}
