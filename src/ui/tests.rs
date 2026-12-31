//! 模擬Jiraを使い、キー入力から画面までを通して確かめる。

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use ratatui::{buffer::Buffer, layout::Rect};

use super::*;
use crate::{
    config::{Border, tests::temp_dir},
    demo::{self, Demo},
};

struct Screen {
    app: App,
    jira: Arc<Mutex<demo::State>>,
    size: (u16, u16),
}

/// 全員の課題を表示した状態で始める
fn start(w: u16, h: u16) -> Screen {
    let mut screen = start_with(w, h, Demo::new(), Store::default());
    screen.keys(&["m"]);
    // 未着手の列も開いて、課題を操作できるようにする
    screen.keys(&["G", "k", "l", "g"]);
    screen
}

fn start_with(w: u16, h: u16, demo: Demo, store: Store) -> Screen {
    let jira = demo.0.clone();
    let mut app = App::new(Client::new(demo), Config::demo(), store, true);
    app.cx.size = (w.into(), h.into());
    app.start();
    let mut screen = Screen {
        app,
        jira,
        size: (w, h),
    };
    screen.settle();
    screen
}

impl Screen {
    /// 通信と待ち時間のある処理を、すべて終わらせる
    fn settle(&mut self) {
        loop {
            self.app.sync();
            if self.app.cx.busy > 0 {
                let job = self.app.receiver.recv_timeout(Duration::from_secs(5));
                self.app.run_job(job.expect("処理が終わらない"));
            } else if !self.app.cx.timers.is_empty() {
                let (_, job) = self.app.cx.timers.remove(0);
                self.app.run_job(job);
            } else {
                break;
            }
        }
    }

    /// 名前のあるキー以外は、1文字ずつ入力する
    fn keys(&mut self, keys: &[&str]) {
        for key in keys {
            let named = match *key {
                "enter" => Some(Key::Enter),
                "esc" => Some(Key::Esc),
                "tab" => Some(Key::Tab),
                "down" => Some(Key::Down),
                "^u" => Some(Key::Ctrl('u')),
                "^s" => Some(Key::Ctrl('s')),
                "^p" => Some(Key::Ctrl('p')),
                _ => None,
            };
            let keys = named.map_or_else(|| key.chars().map(Key::Char).collect(), |key| vec![key]);
            for key in keys {
                self.app.handle(&key);
                self.settle();
                self.text();
            }
        }
    }

    /// 枠の左右の線を除いた画面
    fn text(&mut self) -> String {
        let screen = self.raw();
        let lines = screen.lines().map(|line| {
            let inside = line.strip_prefix('│').and_then(|l| l.strip_suffix('│'));
            inside.unwrap_or(line).to_owned() + "\n"
        });
        lines.collect()
    }

    fn raw(&mut self) -> String {
        let (w, h) = self.size;
        let mut buffer = Buffer::empty(Rect::new(0, 0, w, h));
        self.app.draw(&mut Canvas::new(&mut buffer));
        let mut out = String::new();
        for y in 0..h {
            let mut x = 0;
            while x < w {
                let symbol = buffer[(x, y)].symbol();
                out += symbol;
                x += width(symbol).max(1) as u16;
            }
            out.push('\n');
        }
        out
    }

    #[track_caller]
    fn want(&mut self, texts: &[&str]) {
        let screen = self.text();
        for text in texts {
            assert!(screen.contains(text), "{text:?} が画面にない:\n{screen}");
        }
    }

    #[track_caller]
    fn want_not(&mut self, texts: &[&str]) {
        let screen = self.text();
        for text in texts {
            assert!(!screen.contains(text), "{text:?} が画面にある:\n{screen}");
        }
    }

    fn list(&mut self) -> &mut IssueTab {
        match &mut self.app.tabs[self.app.current] {
            Tab::Issues(tab) => tab,
            Tab::Release(_) => panic!("課題の一覧ではない"),
        }
    }

    #[track_caller]
    fn select(&mut self, key: &str) {
        assert!(
            self.list().select(key),
            "{key} が一覧にない:\n{}",
            self.text()
        );
        self.settle();
    }

    fn edit(&mut self, id: &str) {
        match self.app.layers.last_mut() {
            Some((_, Layer::Fields(page))) => page.select(id),
            _ => panic!("フィールドの画面ではない"),
        }
        self.keys(&["enter"]);
    }

    fn writes(&self) -> Vec<String> {
        let state = self.jira.lock().unwrap();
        let writes = state
            .log
            .iter()
            .filter(|line| !line.starts_with("GET") && !line.ends_with("/search/jql"));
        writes.cloned().collect()
    }

    fn count(&self, request: &str) -> usize {
        let state = self.jira.lock().unwrap();
        state.log.iter().filter(|line| *line == request).count()
    }
}

#[test]
fn board_shows_columns_limits_and_preview() {
    let mut s = start(60, 90);
    s.want(&[
        "未着手  7",
        "進行中  3/4",
        "レビュー中  2/2 上限",
        "+ 完了  5",
        "APPカンバン",
    ]);
    s.select("APP-412");
    s.want(&["メールが2通届く。", "最新のコメント  全3件"]);
    s.keys(&["/", "webhook", "enter"]);
    s.want(&["APP-391"]);
    s.want_not(&["APP-405"]);
    assert_eq!(s.writes(), [""; 0]);
}

#[test]
fn board_nests_cards_under_parents_in_each_column() {
    let mut s = start(60, 90);
    s.want(&[
        ">APP-300 エピ !  決済基盤の刷新", // 進行中のエピック
        "\n   APP-391 タス !",
        "\n APP-300 エピ 決済基盤の刷新                       進行中",
        "\n   APP-412 バグ 決済完了メールが二重に送信される   進行中", // 別の列にある親
        "\n     APP-414 サブ ",
    ]);
    assert_eq!(s.text().matches(" APP-300 エピ").count(), 2);
    s.select("APP-414");
    s.keys(&["P", "L"]);
    s.want(&[">  APP-412 バグ 決済", "この列の課題ではありません"]);
    s.keys(&["P", "H"]);
    assert_eq!(s.list().selected().unwrap().key, "APP-300");
    assert_eq!(s.writes(), [""; 0]);
    s.keys(&["/", "再送ケース", "enter"]);
    s.want(&[
        "未着手  1件  全体 7",
        "進行中  0件  全体 3/4",
        "     APP-414",
        " APP-300 ",
        "   APP-412 ",
    ]);
    s.want_not(&["APP-310"]);
    s.keys(&["esc"]);
    s.select("APP-391");
    s.keys(&["L"]);
    s.want(&["進行中  4/4 上限"]); // 親の行は数えない
}

#[test]
fn nesting_survives_a_cycle() {
    let mut s = start(60, 46);
    let keys = ["APP-391", "APP-420"]; // 同じ列にある
    for (key, parent) in keys.iter().zip(["APP-420", "APP-391"]) {
        let mut issues = s.list().issues.iter_mut();
        let issue = issues.find(|issue| issue.key == *key).unwrap();
        issue.fields.parent.as_mut().unwrap().key = parent.into();
    }
    s.keys(&["p", "/", "APP", "enter"]);
    for key in &keys {
        assert_eq!(s.text().matches(&format!("{key} ")).count(), 1, "{key}");
    }
}

#[test]
fn board_puts_work_in_progress_first() {
    let mut s = start(60, 90);
    let screen = s.text();
    let columns = ["- 進行中", "- レビュー中", "- 未着手", "+ 完了"];
    let places = columns.map(|name| screen.find(name).unwrap());
    assert!(places.is_sorted(), "{screen}");
}

#[test]
fn board_shows_epics_in_progress_without_children_there() {
    let mut s = start(60, 90);
    let todo = s.list().issues.iter().find(|issue| issue.key == "OPS-81");
    let todo = todo.unwrap().fields.status.clone();
    for issue in &mut s.list().issues {
        match &*issue.key {
            "OPS-88" | "APP-412" => issue.fields.status = todo.clone(),
            "OPS-70" => issue.fields.status.id = "99".into(), // ボードの列にない状態
            _ => {}
        }
    }
    s.keys(&["m"]);
    let column = |s: &mut Screen| {
        let screen = s.text();
        let end = screen.find("- レビュー中").unwrap();
        screen[screen.find("- 進行中").unwrap()..end].to_owned()
    };
    // 自分の課題の親だけを出す
    let mine = column(&mut s);
    assert!(mine.starts_with("- 進行中  1件  全体 1/4"), "{mine}");
    assert!(mine.contains("APP-300 エピ !"), "{mine}");
    assert!(!mine.contains("OPS-70"), "{mine}");
    s.keys(&["m"]);
    let all = column(&mut s);
    assert!(all.starts_with("- 進行中  1/4"), "{all}");
    assert!(all.contains("OPS-70  エピ    運用"), "{all}");
    s.want(&["\n OPS-70  エピ 運用基盤の更新"]); // 未着手の子の見出し
}

#[test]
fn board_fetches_epics_its_filter_hides() {
    let demo = Demo::new();
    {
        let mut state = demo.0.lock().unwrap();
        state.hides_epics = true;
        for issue in &mut state.issues {
            match issue.key {
                "OPS-81" | "OPS-88" => issue.parent = "", // OPS-70に子をなくす
                "OPS-70" => issue.assignee = Some(demo::ME.into()),
                _ => {}
            }
        }
    }
    let mut s = start_with(60, 52, demo, Store::default());
    s.want(&["\n OPS-70  エピ    運用基盤の更新", "進行中  2件  全体 3/4"]);
}

#[test]
fn board_reports_statuses_without_a_column() {
    let mut s = start(60, 90);
    for issue in &mut s.list().issues {
        let status = &mut issue.fields.status;
        match &*issue.key {
            "APP-377" => (status.id, status.name) = ("98".into(), "保留".into()),
            // 列は未着手の次でも、カテゴリは未着手のままの状態
            "APP-310" => {
                status.id = "2".into();
                status.name = "対応中".into();
            }
            _ => {}
        }
    }
    s.keys(&["m", "m"]);
    s.want(&[
        "+ ボードの列にない状態  1\u{20}",
        "未着手  6",
        "\n APP-310 エピ    管理画面",
    ]);
    s.want_not(&["APP-377"]);
    s.keys(&["G", "k", "enter"]);
    s.want(&[
        "- ボードの列にない状態",
        ">APP-377 バグ !! iOS 19でログイン後に白画面になる    保留",
    ]);
    s.keys(&["L"]);
    s.want(&["t で変えられます"]);
}

#[test]
fn board_places_epics_by_status_name_on_team_managed_boards() {
    let mut s = start(60, 52);
    for issue in &mut s.list().issues {
        let status = &mut issue.fields.status;
        match &*issue.key {
            // エピックだけの状態は、IDもカテゴリも列と合わないことがある
            "APP-310" => (status.id, status.name) = ("97".into(), "レビュー中".into()),
            "OPS-70" => (status.id, status.name) = ("96".into(), "調整中".into()),
            _ => {}
        }
    }
    s.keys(&["m", "m"]);
    let screen = s.text();
    let review = &screen[screen.find("- レビュー中").unwrap()..screen.find("- 未着手").unwrap()];
    assert!(review.contains("APP-310 エピ"), "{screen}");
    let started = &screen[..screen.find("- レビュー中").unwrap()];
    assert!(
        started.contains("OPS-70  エピ    運用基盤の更新"),
        "{screen}"
    );
}

#[test]
fn board_starts_with_my_issues_and_only_work_in_progress_open() {
    let dir = temp_dir("mine");
    let mut s = start_with(60, 90, Demo::new(), Store::at(&dir));
    s.want(&[
        "- 進行中  2件  全体 3/4",
        "- レビュー中  1件  全体 2/2 上限",
        "\n                                                          \n + 未着手", // 列の境目
        "+ 完了  2件  全体 5",
        "APPカンバン  6件  自分のみ",
    ]);
    s.want_not(&["OPS-88", "APP-413"]);
    s.keys(&["esc"]);
    s.want_not(&["OPS-88"]);
    s.keys(&["G", "enter"]);
    s.want(&["- 完了  2件", ">  ", "APP-413", "APP-369"]);
    s.want_not(&["APP-371"]);
    s.keys(&["h", "k", "enter"]);
    s.want(&["- 未着手", "APP-377", "+ 完了"]);
    s.keys(&["m", "g"]);
    s.want(&["OPS-88", "進行中  3/4"]);

    // 次からは、つながらなくても自分の課題に絞り込める
    let demo = Demo::new();
    demo.0.lock().unwrap().is_down = true;
    let mut s = start_with(60, 46, demo, Store::at(&dir));
    s.want(&["APP-412", "オフライン", "自分のみ"]);
}

#[test]
fn folds_and_opens_columns() {
    let mut s = start(60, 46);
    s.keys(&["G", "enter"]);
    s.want(&["- 完了  5", "APP-413"]);
    assert_eq!(s.list().selected().unwrap().key, "APP-413");
    s.keys(&["h"]);
    s.want(&["+ 完了  5"]);
    s.keys(&["g", "h"]);
    s.want(&["+ 進行中  3/4"]);
    s.want_not(&["APP-405 "]);
}

#[test]
fn preview_is_fetched_once() {
    let mut s = start(60, 46);
    s.keys(&["j", "k", "j", "k"]);
    assert_eq!(s.count("GET /rest/api/3/issue/APP-412"), 1);
    s.jira.lock().unwrap().is_down = true;
    s.select("APP-391");
    s.want(&["Jiraに接続できません"]);
    s.jira.lock().unwrap().is_down = false;
    s.keys(&["k", "j"]);
    s.want(&["説明なし"]);
}

#[test]
fn frames_the_list_and_the_details() {
    let mut s = start(60, 52);
    s.keys(&["j"]);
    let line = "─".repeat(58);
    let screen = s.raw();
    assert_eq!(screen.matches(&format!("┌{line}┐")).count(), 2, "{screen}");
    assert_eq!(screen.matches(&format!("└{line}┘")).count(), 2, "{screen}");
    let section = |title: &str| format!("├─ {title} {}┤", "─".repeat(55 - width(title)));
    assert!(screen.contains(&section("説明")), "{screen}");
    assert!(screen.contains(&section("最新のコメント  全3件")));
    s.keys(&["enter"]);
    let screen = s.raw();
    for title in ["基本情報", "関連", "説明", "コメント 3"] {
        assert!(screen.contains(&section(title)), "{title}\n{screen}");
    }

    // 罫線を2桁の幅で描く端末でも、ずれないようにする
    s.app.cx.config.border = Border::Ascii;
    let screen = s.raw();
    assert!(!screen.contains(['─', '│', '├']), "{screen}");
    assert!(screen.contains("+- 説明 ---"));
    s.app.cx.config.border = Border::None;
    s.want(&["\n 説明  "]);
    s.want_not(&["---", "| "]);
    s.keys(&["q"]);
    s.want(&["\n - 進行中", "\n 説明  "]);
}

#[test]
fn preview_shows_chosen_fields() {
    let mut s = start(60, 52);
    s.keys(&["j"]);
    s.want(&["\n Flagged Impediment  環境 iOS 19  "]);
    s.want_not(&["顧客影響"]);
    s.app.cx.previews.clear();
    s.app.cx.config.preview_fields = vec!["flagged".into(), "原因分類".into(), "QA担当".into()];
    s.keys(&["k", "j"]);
    s.want(&["\n Flagged Impediment  QA担当 高橋 凛  "]);
    s.want_not(&["原因分類"]);
}

#[test]
fn draws_lines_between_families() {
    let mut s = start(60, 90);
    let line = format!("\n {} \n", "─".repeat(56));
    let screen = s.text();
    // 親子の間、見出しの直後、列の境目には入れない
    assert!(screen.contains("- 進行中  3/4"));
    let column = &screen[screen.find("- 進行中").unwrap()..screen.find("- レビュー中").unwrap()];
    assert_eq!(column.matches(&line).count(), 2, "{column}");
    for key in ["APP-310", "OPS-70"] {
        assert!(column.contains(&format!("{line} {key}")), "{column}");
    }

    // 線の分も数えて、選んだ課題が見えるように送る
    let mut s = start(60, 30);
    for _ in 0..12 {
        s.keys(&["j"]);
        let screen = s.text();
        assert!(screen.contains("\n>"), "{screen}");
    }
    s.keys(&["g"]);
    s.want(&["- 進行中"]);
}

#[test]
fn draws_at_any_size() {
    let mut s = start(40, 40);
    s.want(&["APP-412 バグ !!"]);
    s.want_not(&["佐藤   "]);
    s.size = (24, 40);
    s.want(&["1 ボード", " +"]); // 入りきらないタブの数
    for size in [(20, 8), (10, 3), (1, 1), (33, 12), (61, 23), (200, 60)] {
        s.size = size;
        s.keys(&[
            "1", "2", "3", "4", "?", "q", "1", "enter", "f", "enter", "esc", "q", "G", "q", ":",
            "p", "esc", "t", "esc", "a", "esc", "/", "a", "esc", "2", "R", "esc", "n", "esc", "l",
            "h", "1",
        ]);
        assert!(s.app.layers.is_empty());
    }
}

#[test]
fn transition_asks_for_required_fields() {
    let mut s = start(60, 90);
    s.select("APP-405");
    s.keys(&["t"]);
    s.want(&[
        "APP-405 を移動  進行中 から",
        "2/2  移すと上限を超えます",
        "解決状況の入力が必要",
    ]);
    s.keys(&["完了", "enter"]);
    s.want(&["解決状況", "対応しない"]);
    s.keys(&["down", "enter"]);
    s.want(&["APP-405 を「完了」に移しました", "+ 完了  6"]);
}

#[test]
fn shifting_columns_warns_about_limits() {
    let mut s = start(60, 46);
    s.select("APP-391");
    s.keys(&["L"]);
    s.want(&["進行中  4/4 上限"]);
    s.select("APP-391");
    s.keys(&["L"]);
    s.want(&["レビュー中                     2/2  移すと上限を超えます"]);
    s.keys(&["esc"]);
    s.select("APP-377");
    s.keys(&["L"]);
    s.want(&["上限を超えて移しますか"]);
    s.keys(&["down", "enter"]);
    assert_eq!(s.writes().len(), 1);
}

#[test]
fn assigns_a_searched_user() {
    let mut s = start(60, 46);
    s.select("APP-352");
    s.keys(&["a"]);
    s.want(&["佐藤 健", "(未割当)", "鈴木 葵"]);
    s.keys(&["鈴木", "enter"]);
    s.want(&["担当を 鈴木 葵 にしました"]);
    s.keys(&["a", "未割当", "enter"]);
    s.want(&["担当を (未割当) にしました"]);
}

#[test]
fn has_three_tabs_that_show_issue_types() {
    let mut s = start(60, 46);
    s.want(&[" 1 ボード  2 リリース  3 最近 "]);
    s.select("APP-412");
    s.want(&["\n バグ  進行中  担当 佐藤 "]); // プレビューには正式な名前
    s.keys(&["3"]);
    s.want(&["APP-412 バグ !!", "件"]);
}

#[test]
fn detail_shows_and_edits_every_field() {
    let mut s = start(60, 60);
    s.select("APP-412");
    s.keys(&["enter"]);
    s.want(&[
        "バグのフィールド 5",
        "顧客影響",
        "本番",
        "高橋 凛",
        "[x] APP-413",
        "OPS-88 ブロック中",
        "コメント 3",
    ]);
    s.want_not(&["原因分類", "未入力", "表示できない形式"]);
    s.keys(&["f"]);
    s.want(&["共通", "バグのフィールド", "表示のみ", "原因分類", "未入力"]);
    s.want_not(&["制限対象"]);
    s.edit("customfield_4");
    s.keys(&["環境", "enter"]);
    s.want(&["「原因分類」を保存しました", "環境差異"]);
    s.edit("customfield_2");
    s.keys(&["tab", "down", "tab", "enter"]);
    s.want(&["ステージング"]);
    s.want_not(&["本番"]);
    s.edit("customfield_3");
    s.keys(&["鈴木", "enter"]);
    s.want(&["鈴木 葵"]);
    s.edit("duedate");
    s.keys(&["^u", "2027/1/1", "enter"]);
    s.want(&["の形で入力してください"]);
    s.keys(&["^u", "2027-01-15", "enter"]);
    s.want(&["2027-01-15"]);
    s.edit("labels");
    s.keys(&["^u", "a, b", "enter"]);
    s.want(&["a, b"]);
    s.edit("customfield_5");
    s.want(&["ここでは編集できません", "ブラウザ"]);
    s.keys(&["q"]);
    s.want(&["環境差異", "2027-01-15"]); // 下の画面も新しくなる
    s.keys(&["q", "f"]);
    s.want(&["フィールドを編集"]);
}

#[test]
fn detail_shows_task_fields() {
    let mut s = start(60, 60);
    s.select("APP-405");
    s.keys(&["enter"]);
    s.want(&[
        "タスクのフィールド 5",
        "見積り(日)",
        "注文一覧",
        "完了条件",
        "- 出力の途中で中断できる",
    ]);
    s.keys(&["f"]);
    s.edit("customfield_6");
    s.keys(&["^u", "x", "enter"]);
    s.want(&["数値を入力してください"]);
    s.keys(&["^u", "2.5", "enter"]);
    s.want(&["2.5"]);
}

#[test]
fn writes_comments_and_descriptions_in_the_editor() {
    let mut s = start(60, 60);
    s.select("APP-412");
    s.keys(&["enter"]);
    s.app.cx.editor = |_| Ok(None);
    s.keys(&["c"]);
    s.want(&["コメントを取り消しました"]);
    s.app.cx.editor = |text| Ok(Some(format!("直しました\n{text}")));
    s.keys(&["c", "G"]);
    s.want(&["コメント 4", "直しました"]);
    s.want_not(&["この行より上に"]);
    s.app.cx.editor = |text| Ok(Some(text.replace("2通届く", "3通届く")));
    s.keys(&["e", "g"]);
    s.want(&["メールが3通届く"]);
}

#[test]
fn does_not_overwrite_a_concurrent_edit() {
    let mut s = start(60, 60);
    s.select("APP-405");
    s.keys(&["enter"]);
    let Some((_, Layer::Detail(page))) = s.app.layers.last() else {
        panic!("詳細ではない");
    };
    let key = page.key.clone();
    let old = s.app.cx.client.detail(&key).unwrap();
    let new = crate::adf::from_markdown("別の人の変更");
    let fields = serde_json::Map::from_iter([("description".into(), new)]);
    s.app.cx.client.edit_issue(&key, &fields).unwrap();
    s.app.cx.editor = |_| Ok(Some("自分の変更".into()));
    s.app.edit_field(&old, "description");
    s.settle();
    s.want(&["ほかの人が", "下書き: "]);
    assert_eq!(s.writes().len(), 1);
    let path = s.app.cx.note.split("下書き: ").nth(1).unwrap().to_owned();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "自分の変更");
    std::fs::remove_file(path).unwrap();
}

#[test]
fn release_moves_open_issues_after_confirmation() {
    let mut s = start(60, 46);
    s.keys(&["2"]);
    s.want(&["未リリース  3", "2日超過", "最新 2.7.3"]);
    s.keys(&["j", "R"]);
    s.want(&["2.8.0 をリリース", "3件が未完了", "2.9.0 へ移す"]);
    s.keys(&["tab", "2.8", "enter"]);
    s.want(&["確定するにはバージョン名を入力してください"]);
    assert_eq!(s.writes(), [""; 0]);
    s.keys(&[".0", "enter"]);
    s.want(&[
        "2.8.0 をリリースしました (3件を 2.9.0 へ移動)",
        "未リリース  2",
        "0/6",
        "リリース済み  2",
        ">2.7.4",
    ]);
    let writes = s.writes();
    assert_eq!(writes.len(), 4);
    assert_eq!(writes[3], "PUT /rest/api/3/version/280");
}

#[test]
fn release_can_leave_issues_or_pick_a_version() {
    let mut s = start(60, 46);
    s.keys(&[
        "2", "j", "R", "j", "enter", "2.7.4", "enter", "2.8.0", "enter",
    ]);
    s.want(&["(3件を 2.7.4 へ移動)"]);
    let mut s = start(60, 46);
    s.keys(&["2", "j", "R", "j", "j", "enter", "2.8.0", "enter"]);
    s.want(&["2.8.0 をリリースしました"]);
    assert_eq!(s.writes().len(), 1);
}

#[test]
fn releases_are_read_only_without_permission() {
    let demo = Demo::new();
    demo.0.lock().unwrap().is_read_only = true;
    let mut s = start_with(60, 46, demo, Store::default());
    for key in ["R", "n", "e"] {
        s.keys(&["2", key]);
        s.want(&["閲覧のみです"]);
    }
}

#[test]
fn creates_and_edits_versions() {
    let mut s = start(60, 46);
    s.keys(&["2", "n", "3.0.0", "tab", "tab", "2027-03-01", "enter"]);
    s.want(&["3.0.0 を保存しました", "未リリース  4"]);
    s.keys(&["e", "tab", "tab", "tab", "^u", "緊急", "enter"]);
    s.want(&["2.7.4  緊急"]);
}

#[test]
fn copies_release_notes() {
    let mut s = start(60, 46);
    s.keys(&["2", "y"]);
    s.want(&["リリースノート (2件)"]);
    let notes = s.app.cx.clipboard.take().unwrap();
    assert!(notes.starts_with("## 2.7.4 ("), "{notes}");
    assert!(
        notes.contains("\n### バグ\n\n- [APP-377](https://demo.atlassian.net/browse/APP-377) ")
    );
}

#[test]
fn jql_completes_reports_errors_and_saves_tabs() {
    let dir = temp_dir("jql");
    let mut s = start_with(60, 46, Demo::new(), Store::at(&dir));
    s.keys(&[":", "prio"]);
    s.want(&["> priority", "優先度"]);
    s.keys(&["tab", "= High"]);
    s.want(&["> High"]);
    s.keys(&["down"]);
    s.keys(&["tab", "AND nosuch = 1", "enter"]);
    s.want(&["'nosuch' は存在しない"]);
    s.keys(&["^u", "priority = Highest", "enter"]);
    s.want(&["JQLの結果", "3件", "APP-377", "APP-412"]);
    s.keys(&[":", "^s", "最優先", "enter"]);
    s.want(&["4 最優先", "タブ「最優先」を追加しました"]);

    let mut s = start_with(60, 46, Demo::new(), Store::at(&dir));
    s.keys(&["4"]);
    s.want(&["APP-401"]);
    s.keys(&[":", "^p"]);
    s.want(&[": priority = Highest"]);
    s.keys(&["esc", "X", "enter"]);
    s.want_not(&["最優先"]);
}

#[test]
fn offline_start_shows_the_cache() {
    let dir = temp_dir("offline");
    start_with(60, 46, Demo::new(), Store::at(&dir));
    let demo = Demo::new();
    demo.0.lock().unwrap().is_down = true;
    let mut s = start_with(60, 46, demo, Store::at(&dir));
    s.want(&["APP-412", "オフライン"]);
    s.select("APP-405");
    s.keys(&["a", "esc", "t"]);
    s.want(&["Jiraに接続できません"]);
}

#[test]
fn drops_control_characters() {
    assert_eq!(draw::fit("a\x1b]52;c;x\x07b\u{9b}c", 40), "a]52;c;xbc");
}

#[test]
fn wraps_at_line_breaks() {
    let text = "送信前に注文IDで重複を判定する方針で進めてください。https://example.com/a/very/long/path/without/spaces";
    let lines = draw::wrap(text, 20);
    assert_eq!(lines.concat(), text);
    for line in lines {
        assert!(width(&line) <= 20 && !line.starts_with('。'), "{line:?}");
    }
}
