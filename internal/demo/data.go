package demo

import (
	"time"

	"github.com/miya10kei/mkjira/internal/jira"
)

const (
	me    = "u-sato"
	stamp = "2006-01-02T15:04:05.000-0700"
)

type status struct{ name, cat string }

var statuses = map[string]status{
	"1": {"未着手", "new"},
	"2": {"進行中", "indeterminate"},
	"3": {"レビュー中", "indeterminate"},
	"4": {"リリース待ち", "indeterminate"},
	"5": {"完了", "done"},
}

type itype struct {
	name    string
	subtask bool
	level   int
}

var types = map[string]itype{
	"10": {"エピック", false, 1},
	"11": {"タスク", false, 0},
	"12": {"バグ", false, 0},
	"13": {"サブタスク", true, -1},
}

type opt struct{ id, name string }

var (
	users      = []opt{{me, "佐藤 健"}, {"u-suzuki", "鈴木 葵"}, {"u-tanaka", "田中 蓮"}, {"u-takahashi", "高橋 凛"}}
	priorities = []opt{{"1", "Highest"}, {"2", "High"}, {"3", "Medium"}, {"4", "Low"}}
)

type comment struct {
	id, author string
	at         time.Time
	body       []byte
}

type issue struct {
	id, key, typ, summary, status, assignee, reporter, priority, parent, due string

	labels, fix []string
	updated     time.Time
	desc        []byte
	custom      map[string]any
	links       map[string]string // key -> relation
	comments    []comment
	rank        int
	viewed      int
}

type field struct {
	id, name, typ, items, custom string
	opts                         []opt
	types                        string // issue type ids that have it
}

var customFields = []field{
	{"customfield_1", "顧客影響", "option", "", "select", []opt{{"11", "大"}, {"12", "中"}, {"13", "小"}}, "12"},
	{"customfield_2", "発生環境", "array", "option", "multiselect", []opt{{"21", "本番"}, {"22", "ステージング"}, {"23", "開発"}}, "12"},
	{"customfield_3", "QA担当", "user", "", "userpicker", nil, "12"},
	{"customfield_4", "原因分類", "option", "", "select", []opt{{"41", "実装漏れ"}, {"42", "仕様の誤り"}, {"43", "外部サービス"}, {"44", "環境差異"}, {"45", "調査中"}}, "12"},
	{"customfield_5", "外部アプリの項目", "any", "", "app-panel", nil, "12"},
	{"customfield_6", "見積り(日)", "number", "", "float", nil, "11"},
	{"customfield_7", "作業区分", "option", "", "select", []opt{{"71", "新規"}, {"72", "改善"}, {"73", "調査"}}, "11"},
	{"customfield_8", "確認担当", "user", "", "userpicker", nil, "11"},
	{"customfield_9", "対象画面", "string", "", "textfield", nil, "11"},
	{"customfield_10", "完了条件", "string", "", "textarea", nil, "11"},
}

func name(os []opt, id string) string {
	for _, o := range os {
		if o.id == id {
			return o.name
		}
	}
	return ""
}

func (s *Server) seed() {
	day := 24 * time.Hour
	date := func(d int) string { return time.Now().AddDate(0, 0, d).Format("2006-01-02") }
	s.versions = []*jira.Version{
		{ID: "270", Name: "2.7.3", ReleaseDate: date(-10), Released: true, Description: "軽微な修正"},
		{ID: "274", Name: "2.7.4", ReleaseDate: date(-2), Description: "iOS 緊急修正"},
		{ID: "280", Name: "2.8.0", ReleaseDate: date(11), Description: "決済完了メールの重複と返金停止を解消する。"},
		{ID: "290", Name: "2.9.0", ReleaseDate: date(32), Description: "管理画面"},
	}
	add := func(key, typ, summary, st, who, prio, parent string, ago time.Duration, fix ...string) *issue {
		s.lastID++
		i := &issue{id: itoa(s.lastID), key: key, typ: typ, summary: summary, status: st, assignee: who, reporter: "u-suzuki",
			priority: prio, parent: parent, fix: fix, updated: time.Now().Add(-ago), rank: len(s.issues), custom: map[string]any{}}
		s.issues = append(s.issues, i)
		return i
	}
	const sato, suzuki, tanaka, takahashi = me, "u-suzuki", "u-tanaka", "u-takahashi"
	add("APP-300", "10", "決済基盤の刷新", "2", suzuki, "2", "", 5*day)
	add("APP-310", "10", "管理画面の改善", "1", tanaka, "3", "", 6*day)
	add("OPS-70", "10", "運用基盤の更新", "2", takahashi, "3", "", 6*day)
	add("APP-377", "12", "iOS 19でログイン後に白画面になる", "1", sato, "1", "", 26*time.Hour, "274")
	add("APP-391", "11", "Webhook再送の上限回数を設定可能に", "1", suzuki, "2", "APP-300", 2*day+time.Hour, "280")
	add("APP-420", "11", "請求書PDFの宛名に部署名を追加", "1", sato, "3", "APP-310", 30*time.Hour, "290")
	add("APP-366", "11", "通知設定画面の文言を見直す", "1", tanaka, "3", "APP-310", 4*day, "290")
	add("OPS-81", "11", "アラートの閾値を直近の実績に合わせて見直す", "1", takahashi, "3", "OPS-70", 5*day)
	add("APP-352", "11", "利用されていない機能フラグを削除", "1", "", "4", "", 8*day)
	bug := add("APP-412", "12", "決済完了メールが二重に送信される", "2", sato, "1", "APP-300", 12*time.Minute, "280")
	task := add("APP-405", "11", "管理画面のCSV出力をストリーム化する", "2", sato, "3", "APP-310", 3*time.Hour, "290")
	add("OPS-88", "11", "ステージング環境のDBを15系に更新", "2", takahashi, "3", "OPS-70", 2*day)
	add("APP-398", "11", "検索APIのタイムアウトを3秒に短縮", "3", sato, "2", "", time.Hour)
	add("APP-401", "12", "返金処理が途中で止まることがある", "3", tanaka, "1", "APP-300", 3*day, "280")
	add("APP-413", "13", "重複判定の追加", "5", sato, "3", "APP-412", 20*time.Hour)
	add("APP-414", "13", "再送ケースのテスト", "1", sato, "3", "APP-412", 21*time.Hour)
	add("APP-380", "11", "決済ログの形式を統一", "5", suzuki, "3", "APP-300", 4*day, "280")
	add("APP-371", "11", "カード会社ごとの待ち時間を設定", "5", tanaka, "3", "", 5*day, "280")
	add("APP-369", "11", "領収書メールの件名を変更", "5", sato, "3", "", 6*day, "280")
	add("APP-355", "11", "決済エラーの表示文を整理", "5", takahashi, "3", "", 9*day, "280", "274")

	bug.due, bug.labels = date(2), []string{"payment", "mail"}
	bug.links = map[string]string{"OPS-88": "ブロック中", "APP-398": "関連"}
	bug.custom = map[string]any{"customfield_1": pick("customfield_1", "11"), "customfield_2": []any{pick("customfield_2", "21")},
		"customfield_3": user(takahashi), "customfield_5": map[string]any{"app": "x"}}
	bug.desc = jira.FromMarkdown("Webhookの再送と画面遷移が重なると、同じ注文に対して完了メールが2通届く。\n\n## 再現手順\n\n" +
		"1. 決済画面で通信を低速にする\n2. 完了直後にブラウザを再読み込みする\n3. 受信箱に同じ件名のメールが2通並ぶ\n\n" +
		"## 期待する動作\n\n1つの注文につき完了メールは1通だけ送信される。")
	say := func(i *issue, who string, ago time.Duration, text string) {
		s.lastID++
		i.comments = append(i.comments, comment{itoa(s.lastID), who, time.Now().Add(-ago), jira.FromMarkdown(text)})
	}
	say(bug, sato, 21*time.Hour, "ログを確認。再送は1.2秒後に届いており、画面側の処理とほぼ同時でした。")
	say(bug, suzuki, 4*time.Hour, "影響は先週リリース分からです。問い合わせは4件来ています。")
	say(bug, tanaka, 12*time.Minute, "送信前に注文IDで重複を判定する方針で進めてください。\nテストは再送ありのケースも追加でお願いします。")
	task.due, task.labels, task.reporter = date(23), []string{"admin"}, tanaka
	task.custom = map[string]any{"customfield_6": 3, "customfield_7": pick("customfield_7", "72"), "customfield_8": user(tanaka),
		"customfield_9":  "注文一覧",
		"customfield_10": raw(jira.FromMarkdown("- 10万行の出力でメモリ使用量が増え続けない\n- 出力の途中で中断できる\n- 列の並びは現在と同じ"))}
	task.desc = jira.FromMarkdown("全件をメモリに載せてから出力しているため、件数が多いと時間切れになる。1000行ずつ読み出して書き込む方式に変える。")
	say(task, tanaka, 3*time.Hour, "文字コードの選択は別の課題に分けます。")
}
