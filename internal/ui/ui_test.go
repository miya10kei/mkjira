package ui

import (
	"net/http"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/gdamore/tcell/v2"

	"github.com/miya10kei/mkjira/internal/config"
	"github.com/miya10kei/mkjira/internal/demo"
	"github.com/miya10kei/mkjira/internal/jira"
)

type harness struct {
	t   *testing.T
	a   *App
	s   *demo.Server
	scr tcell.SimulationScreen
}

func start(t *testing.T, w, h int) *harness {
	t.Helper()
	return startWith(t, w, h, demo.New(), &config.Store{})
}

func startWith(t *testing.T, w, h int, s *demo.Server, store *config.Store) *harness {
	t.Helper()
	scr := tcell.NewSimulationScreen("UTF-8")
	if err := scr.Init(); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(scr.Fini)
	scr.SetSize(w, h)
	cfg := &config.Config{Site: "demo.atlassian.net", Board: 1}
	if err := cfg.Defaults(); err != nil {
		t.Fatal(err)
	}
	a := New(scr, &jira.Client{Base: "https://demo.invalid", HTTP: &http.Client{Transport: s}}, cfg, store)
	a.Demo = true
	x := &harness{t, a, s, scr}
	a.Start()
	x.settle()
	return x
}

// settle runs background results until nothing is pending.
func (x *harness) settle() {
	x.t.Helper()
	for x.a.busy > 0 {
		select {
		case f := <-x.a.msgs:
			f()
		case <-time.After(5 * time.Second):
			x.t.Fatal("background work did not finish")
		}
	}
	x.a.Draw()
}

var named = map[string]tcell.Key{"enter": tcell.KeyEnter, "esc": tcell.KeyEscape, "tab": tcell.KeyTab, "down": tcell.KeyDown,
	"^u": tcell.KeyCtrlU, "^s": tcell.KeyCtrlS, "^n": tcell.KeyCtrlN, "^p": tcell.KeyCtrlP}

// keys sends named keys; anything else is typed as text.
func (x *harness) keys(ks ...string) {
	x.t.Helper()
	for _, k := range ks {
		if n, ok := named[k]; ok {
			x.a.Handle(tcell.NewEventKey(n, 0, tcell.ModNone))
		} else {
			for _, r := range k {
				x.a.Handle(tcell.NewEventKey(tcell.KeyRune, r, tcell.ModNone))
			}
		}
		x.settle()
	}
}

func (x *harness) screen() string {
	cells, w, h := x.scr.GetContents()
	var b strings.Builder
	for y := range h {
		for i := 0; i < w; i++ {
			r := string(cells[y*w+i].Runes)
			b.WriteString(r)
			if width(r) == 2 {
				i++
			}
		}
		b.WriteString("\n")
	}
	return b.String()
}

func (x *harness) want(ss ...string) {
	x.t.Helper()
	got := x.screen()
	for _, s := range ss {
		if !strings.Contains(got, s) {
			x.t.Fatalf("%q is not on screen:\n%s", s, got)
		}
	}
}

func (x *harness) wantNot(ss ...string) {
	x.t.Helper()
	got := x.screen()
	for _, s := range ss {
		if strings.Contains(got, s) {
			x.t.Fatalf("%q should not be on screen:\n%s", s, got)
		}
	}
}

func (x *harness) go2(key string) {
	x.t.Helper()
	tb := x.a.tabs[x.a.cur].(*issueTab)
	i := slices.IndexFunc(tb.rows, func(r row) bool { return r.id == key })
	if i < 0 {
		x.t.Fatalf("%s is not listed:\n%s", key, x.screen())
	}
	tb.cur = i
	x.a.showPreview(tb)
	x.settle()
}

func (x *harness) writes() (out []string) {
	for _, l := range x.s.Log {
		if !strings.HasPrefix(l, "GET") && !strings.HasSuffix(l, "/search/jql") {
			out = append(out, l)
		}
	}
	return out
}

func TestBoard(t *testing.T) {
	x := start(t, 60, 46)
	x.want("未着手  7", "進行中  3/4", "レビュー中  2/2 上限", "+ 完了  5", "APPカンバン")
	x.wantNot("APP-300 ") // epics are not cards
	x.go2("APP-412")
	x.want("メールが2通届く。", "コメント 3件中の最新")
	x.keys("m")
	x.wantNot("OPS-88")
	x.keys("esc", "/", "webhook", "enter")
	x.want("APP-391")
	x.wantNot("APP-405")
	if len(x.writes()) != 0 {
		t.Errorf("reading wrote to Jira: %v", x.writes())
	}
}

func TestNarrowAndSmallScreens(t *testing.T) {
	x := start(t, 40, 40)
	x.want("+2", "APP-412 !!")
	x.wantNot("佐藤   ")
	for _, size := range [][2]int{{20, 8}, {10, 3}, {33, 12}, {61, 23}, {200, 60}} {
		x.scr.SetSize(size[0], size[1])
		for _, k := range []string{"1", "2", "3", "4", "?", "q", "1", "enter", "q", ":", "esc", "t", "esc", "3", "R", "esc", "n", "esc"} {
			x.keys(k)
		}
	}
}

func TestTransitionWithRequiredField(t *testing.T) {
	x := start(t, 60, 46)
	x.go2("APP-405")
	x.keys("t")
	x.want("APP-405 を移動  進行中 から", "2/2  移すと上限を超えます", "解決状況の入力が必要")
	x.keys("完了", "enter")
	x.want("解決状況", "対応しない")
	x.keys("down", "enter")
	x.want("APP-405 を「完了」に移しました", "+ 完了  6")
}

func TestShiftColumnWarnsAboutLimit(t *testing.T) {
	x := start(t, 60, 46)
	x.go2("APP-391")
	x.keys("L")
	x.want("進行中  4/4 上限")
	x.go2("APP-391")
	x.keys("L")
	x.want("レビュー中                     2/2  移すと上限を超えます")
	x.keys("esc")
	x.go2("APP-377")
	x.keys("L")
	x.want("上限を超えて移しますか")
	x.keys("down", "enter")
	if n := len(x.writes()); n != 1 {
		t.Errorf("%d writes after cancelling, want 1", n)
	}
}

func TestAssign(t *testing.T) {
	x := start(t, 60, 46)
	x.go2("APP-352")
	x.keys("a")
	x.want("佐藤 健", "(未割当)", "鈴木 葵")
	x.keys("鈴木", "enter")
	x.want("担当を 鈴木 葵 にしました")
}

func TestTree(t *testing.T) {
	x := start(t, 60, 46)
	x.keys("2")
	x.want("- APP-300 決済基盤の刷新", "1/4 完了", "   - APP-412", "       APP-413 重複判定の追加", "親なし")
	x.keys("x")
	x.wantNot("APP-413")
	x.want("1/4 完了") // the count still covers hidden issues
	x.keys("x")
	x.go2("APP-413")
	x.keys("P")
	if is := x.a.tabs[1].(*issueTab).selected(); is.Key != "APP-412" {
		t.Errorf("parent of APP-413 is %s", is.Key)
	}
	x.keys("h")
	x.want(">  + APP-412")
	x.keys("z")
	x.want("+ APP-300")
	x.wantNot("APP-391")
}

func TestDetailAndFields(t *testing.T) {
	x := start(t, 60, 60)
	x.go2("APP-412")
	x.keys("enter")
	x.want("バグのフィールド 5", "顧客影響", "本番", "高橋 凛", "原因分類", "未入力", "[x] APP-413", "OPS-88 ブロック中", "コメント 3")
	x.keys("f")
	x.want("共通", "バグのフィールド", "表示のみ")
	l := x.a.layers[len(x.a.layers)-1].(*fieldsLayer)
	pick := func(id string) {
		l.cur = slices.IndexFunc(l.rows, func(r fieldView) bool { return r.id == id })
		x.keys("enter")
	}
	pick("customfield_4")
	x.keys("環境", "enter")
	x.want("「原因分類」を保存しました", "環境差異")
	pick("customfield_2")
	x.keys("tab", "down", "tab", "enter")
	x.want("ステージング")
	x.wantNot("本番")
	pick("duedate")
	x.keys("^u", "2027/1/1", "enter")
	x.want("の形で入力してください")
	x.keys("^u", "2027-01-15", "enter")
	x.want("2027-01-15")
	pick("labels")
	x.keys("^u", "a, b", "enter")
	x.want("a, b")
	pick("customfield_5")
	x.want("ここでは編集できません", "ブラウザ")
	x.keys("q")
	x.want("環境差異", "2027-01-15") // the page underneath was refreshed too
	x.keys("q", "f")
	x.want("フィールドを編集")
}

func TestTaskFields(t *testing.T) {
	x := start(t, 60, 60)
	x.go2("APP-405")
	x.keys("enter")
	x.want("タスクのフィールド 5", "見積り(日)", "注文一覧", "完了条件", "- 出力の途中で中断できる")
}

func TestReleaseMovesOpenIssues(t *testing.T) {
	x := start(t, 60, 46)
	x.keys("3")
	x.want("未リリース  3", "2日超過", "最新 2.7.3")
	x.keys("j", "R")
	x.want("2.8.0 をリリース", "3件が未完了", "2.9.0 へ移す")
	x.keys("tab", "2.8", "enter")
	x.want("確定するにはバージョン名を入力してください")
	if len(x.writes()) != 0 {
		t.Fatalf("wrote before confirmation: %v", x.writes())
	}
	x.keys(".0", "enter")
	x.want("2.8.0 をリリースしました (3件を 2.9.0 へ移動)", "未リリース  2", "0/6", "リリース済み  2", ">2.7.4")
	w := x.writes()
	if len(w) != 4 || w[3] != "PUT /rest/api/3/version/280" {
		t.Errorf("writes = %v", w)
	}
}

func TestReleaseKeepingIssues(t *testing.T) {
	x := start(t, 60, 46)
	x.keys("3", "j", "R", "j", "j", "enter", "2.8.0", "enter")
	x.want("2.8.0 をリリースしました")
	if w := x.writes(); len(w) != 1 {
		t.Errorf("writes = %v", w)
	}
}

func TestReleaseReadOnly(t *testing.T) {
	s := demo.New()
	s.ReadOnly = true
	x := startWith(t, 60, 46, s, &config.Store{})
	for _, k := range []string{"R", "n", "e"} {
		x.keys("3", k)
		x.want("閲覧のみです")
	}
}

func TestCreateAndEditVersion(t *testing.T) {
	x := start(t, 60, 46)
	x.keys("3", "n", "3.0.0", "tab", "tab", "2027-03-01", "enter")
	x.want("3.0.0 を保存しました", "未リリース  4")
	x.keys("e")
	x.keys("tab", "tab", "tab", "^u", "緊急", "enter")
	x.want("2.7.4  緊急")
}

func TestJQL(t *testing.T) {
	store := func() *config.Store { return config.NewStore("demo", true) }
	t.Setenv("XDG_STATE_HOME", t.TempDir())
	t.Setenv("XDG_CACHE_HOME", t.TempDir())
	x := startWith(t, 60, 46, demo.New(), store())
	x.keys(":", "prio")
	x.want("> priority", "優先度")
	x.keys("tab", "= High")
	x.want("> Highest")
	x.keys("tab", "AND nosuch = 1", "enter")
	x.want("'nosuch' は存在しない")
	x.keys("^u", "priority = Highest", "enter")
	x.want("JQLの結果", "3件", "APP-377", "APP-412")
	x.keys(":", "^s", "最優先", "enter")
	x.want("6 最優先", "タブ「最優先」を追加しました")
	y := startWith(t, 60, 46, demo.New(), store())
	y.keys("6")
	y.want("APP-401")
	y.keys("X", "enter")
	y.wantNot("最優先")
}

func TestOfflineShowsCache(t *testing.T) {
	t.Setenv("XDG_STATE_HOME", t.TempDir())
	t.Setenv("XDG_CACHE_HOME", t.TempDir())
	startWith(t, 60, 46, demo.New(), config.NewStore("demo", true))
	s := demo.New()
	s.Down = true
	x := startWith(t, 60, 46, s, config.NewStore("demo", true))
	x.want("APP-412", "オフライン")
	x.go2("APP-405")
	x.keys("a", "esc", "t")
	x.want("Jiraに接続できません")
}

func TestControlCharactersAreDropped(t *testing.T) {
	if got := fit("a\x1b]52;c;x\x07b\u009bc", 40); got != "a]52;c;xbc" {
		t.Errorf("got %q", got)
	}
}

func TestWrap(t *testing.T) {
	for _, l := range wrap("送信前に注文IDで重複を判定する方針で進めてください。https://example.com/a/very/long/path/without/spaces", 20) {
		if width(l) > 20 || strings.HasPrefix(l, "。") {
			t.Errorf("bad line %q", l)
		}
	}
}

func TestBoardJQL(t *testing.T) {
	var b jira.BoardConfig
	b.Filter.ID = "7"
	b.SubQuery.Query = "fixVersion is EMPTY OR fixVersion in unreleasedVersions()"
	want := "filter = 7 AND (fixVersion is EMPTY OR fixVersion in unreleasedVersions()) AND (statusCategory != Done OR statusCategoryChangedDate >= -14d) ORDER BY Rank ASC"
	if got := boardJQL(&b, "APP", 14, true); got != want {
		t.Errorf("got %s", got)
	}
}
