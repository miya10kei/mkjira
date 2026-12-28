// Package ui is the terminal interface. One goroutine owns all state: background requests
// hand their results back as functions, and the screen is only redrawn after an event.
package ui

import (
	"context"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"slices"
	"strconv"
	"strings"
	"time"

	"github.com/gdamore/tcell/v2"

	"github.com/miya10kei/mkjira/internal/config"
	"github.com/miya10kei/mkjira/internal/jira"
)

func itoa(n int) string { return strconv.Itoa(n) }

// tab is one of the numbered views.
type tab interface {
	name() string
	load(force bool)
	draw(top, bottom int)
	key(ev *tcell.EventKey) bool
	hints() []string
	status() (left string, right seg)
}

// layer is drawn over the tabs. A full layer hides them; a panel only covers the bottom.
type layer interface {
	full() bool
	draw()
	key(ev *tcell.EventKey)
}

type App struct {
	scr   tcell.Screen
	c     *jira.Client
	cfg   *config.Config
	store *config.Store
	st    config.State
	Demo  bool

	msgs chan func()
	busy int
	quit bool

	tabs   []tab
	cur    int
	layers []layer

	board   *jira.BoardConfig
	project string // project of the release tab
	me      jira.User
	note    string
	noteBad bool

	previews   map[string]*preview
	recent     []string // preview keys, oldest first
	typeFields map[string][]jira.FieldMeta
	jqlFields  []jira.Suggestion
	jqlFuncs   []jira.Suggestion
}

func New(scr tcell.Screen, c *jira.Client, cfg *config.Config, store *config.Store) *App {
	return &App{scr: scr, c: c, cfg: cfg, store: store, st: store.LoadState(), msgs: make(chan func(), 64),
		previews: map[string]*preview{}, typeFields: map[string][]jira.FieldMeta{}}
}

// call runs f in the background and hands its result to done on the UI goroutine.
func call[T any](a *App, f func(context.Context) (T, error), done func(T, error)) {
	a.busy++
	go func() {
		ctx, cancel := context.WithTimeout(context.Background(), 90*time.Second)
		defer cancel()
		v, err := f(ctx)
		a.msgs <- func() {
			a.busy--
			done(v, err)
		}
	}()
}

// do runs a write and reports a failure in the status line.
func (a *App) do(f func(context.Context) error, ok func()) {
	call(a, func(ctx context.Context) (struct{}, error) { return struct{}{}, f(ctx) }, func(_ struct{}, err error) {
		if err != nil {
			a.fail(err)
			return
		}
		ok()
	})
}

func (a *App) say(s string)   { a.note, a.noteBad = s, false }
func (a *App) warn(s string)  { a.note, a.noteBad = s, true }
func (a *App) fail(err error) { a.warn(reason(err)) }

func reason(err error) string {
	if jira.Offline(err) {
		return "Jiraに接続できません"
	}
	return err.Error()
}

func (a *App) push(l layer) { a.layers = append(a.layers, l) }

func (a *App) pop(l layer) {
	if i := slices.Index(a.layers, l); i >= 0 {
		a.layers = slices.Delete(a.layers, i, i+1)
	}
}

// Start prepares the tabs and begins loading.
func (a *App) Start() {
	a.loadMe()
	id := a.cfg.Board
	if id == 0 {
		id = a.st.Board
	}
	if id == 0 {
		a.chooseBoard()
		return
	}
	a.openBoard(id)
}

func (a *App) loadMe() {
	call(a, a.c.Myself, func(u jira.User, err error) {
		if err != nil {
			if !jira.Offline(err) { // the tabs already show that Jira is out of reach
				a.fail(err)
			}
			return
		}
		a.me = u
		a.rebuildTabs()
	})
}

func (a *App) chooseBoard() {
	a.say("ボードを取得中")
	call(a, a.c.Boards, func(bs []jira.Board, err error) {
		if err != nil {
			a.fail(err)
			return
		}
		a.note = ""
		p := &picker{a: a, title: "表示するボード", ok: func(it []item) {
			a.st.Board = it[0].val.(int)
			a.saveState()
			a.openBoard(a.st.Board)
		}}
		// Kanban boards first; scrum boards stay available.
		slices.SortStableFunc(bs, func(x, y jira.Board) int {
			k := func(b jira.Board) int {
				if b.Type == "scrum" {
					return 1
				}
				return 0
			}
			return k(x) - k(y)
		})
		for _, b := range bs {
			p.items = append(p.items, item{label: b.Name, note: b.Location.ProjectKey, val: b.ID})
		}
		if len(p.items) == 0 {
			a.warn("閲覧できるボードがありません")
			return
		}
		a.push(p)
	})
}

type boardInfo struct {
	Config  *jira.BoardConfig `json:"config"`
	Project string            `json:"project"`
}

func (a *App) openBoard(id int) {
	cacheName := "board-" + itoa(id)
	var info boardInfo
	if a.store.LoadCache(cacheName, &info) && info.Config != nil {
		a.setBoard(info)
	}
	call(a, func(ctx context.Context) (boardInfo, error) {
		cfg, err := a.c.BoardConfig(ctx, id)
		if err != nil {
			return boardInfo{}, err
		}
		b, err := a.c.Board(ctx, id)
		return boardInfo{cfg, b.Location.ProjectKey}, err
	}, func(n boardInfo, err error) {
		if err != nil {
			if a.board == nil || !jira.Offline(err) {
				a.warn("ボードを開けません: " + reason(err))
			}
			return
		}
		a.store.SaveCache(cacheName, n)
		if a.board != nil && a.board.ID == n.Config.ID {
			a.board, a.project = n.Config, n.Project
			if a.cfg.Project != "" {
				a.project = a.cfg.Project
			}
			a.rebuildTabs()
			return
		}
		a.setBoard(n)
	})
}

func (a *App) setBoard(n boardInfo) {
	a.board, a.project = n.Config, n.Project
	if a.cfg.Project != "" {
		a.project = a.cfg.Project
	}
	a.tabs = []tab{
		newIssueTab(a, kindBoard, "ボード", "", "board-issues-"+itoa(a.board.ID)),
		newIssueTab(a, kindTree, "ツリー", "", "tree-issues-"+itoa(a.board.ID)),
		&releaseTab{a: a},
		newIssueTab(a, kindList, "自分", "assignee = currentUser() AND statusCategory != Done ORDER BY updated DESC", "mine"),
		newIssueTab(a, kindList, "最近", "issuekey in issueHistory() ORDER BY lastViewed DESC", "recent"),
	}
	for _, s := range a.st.Tabs {
		a.tabs = append(a.tabs, newIssueTab(a, kindList, s.Name, s.JQL, ""))
	}
	a.cur = 0
	a.tabs[0].load(false)
}

func (a *App) rebuildTabs() {
	for _, t := range a.issueTabs() {
		t.build()
	}
}

// issueTabs returns every issue list, including those opened as layers.
func (a *App) issueTabs() (out []*issueTab) {
	for _, t := range a.tabs {
		if it, ok := t.(*issueTab); ok {
			out = append(out, it)
		}
	}
	for _, l := range a.layers {
		if tl, ok := l.(*listLayer); ok {
			out = append(out, tl.t)
		}
	}
	return out
}

func (a *App) saveState() {
	if err := a.store.SaveState(a.st); err != nil {
		a.warn("状態を保存できません: " + err.Error())
	}
}

func (a *App) switchTab(i int) {
	if i >= 0 && i < len(a.tabs) {
		a.cur = i
		a.tabs[i].load(false)
	}
}

// Run is the main loop. It sleeps until a key, a result or the refresh timer arrives.
func (a *App) Run() {
	events := make(chan tcell.Event, 16)
	stop := make(chan struct{})
	defer close(stop)
	go a.scr.ChannelEvents(events, stop)
	var tick <-chan time.Time
	if a.cfg.RefreshEvery > 0 {
		t := time.NewTicker(a.cfg.RefreshEvery)
		defer t.Stop()
		tick = t.C
	}
	a.Start()
	for !a.quit {
		a.Draw()
		select {
		case ev, ok := <-events:
			if !ok {
				return
			}
			a.Handle(ev)
		case f := <-a.msgs:
			f()
		case <-tick:
			if len(a.layers) == 0 && len(a.tabs) > 0 {
				a.tabs[a.cur].load(true)
			}
		}
		// Take everything that is already waiting before drawing again.
		for more := true; more && !a.quit; {
			select {
			case ev, ok := <-events:
				if !ok {
					return
				}
				a.Handle(ev)
			case f := <-a.msgs:
				f()
			default:
				more = false
			}
		}
	}
}

func (a *App) Handle(ev tcell.Event) {
	switch ev := ev.(type) {
	case *tcell.EventResize:
		a.scr.Sync()
	case *tcell.EventKey:
		if ev.Key() == tcell.KeyCtrlC {
			a.quit = true
			return
		}
		a.note = ""
		if n := len(a.layers); n > 0 {
			a.layers[n-1].key(ev)
			return
		}
		if len(a.tabs) == 0 {
			if ev.Rune() == 'q' {
				a.quit = true
			} else if ev.Rune() == 'r' {
				a.Start()
			}
			return
		}
		if a.tabs[a.cur].key(ev) {
			return
		}
		a.globalKey(ev)
	}
}

func (a *App) globalKey(ev *tcell.EventKey) {
	switch ev.Key() {
	case tcell.KeyTab:
		a.switchTab((a.cur + 1) % len(a.tabs))
	case tcell.KeyBacktab:
		a.switchTab((a.cur + len(a.tabs) - 1) % len(a.tabs))
	case tcell.KeyRune:
		switch r := ev.Rune(); {
		case r >= '1' && r <= '9':
			a.switchTab(int(r - '1'))
		case r == 'q':
			a.quit = true
		case r == 'r':
			if a.me.AccountID == "" {
				a.loadMe()
			}
			a.tabs[a.cur].load(true)
		case r == ':':
			a.openJQL("")
		case r == '?':
			a.push(&helpLayer{a: a})
		case r == 'B':
			a.chooseBoard()
		case r == 'X':
			a.closeTab()
		}
	}
}

const fixedTabs = 5

func (a *App) closeTab() {
	i := a.cur - fixedTabs
	if i < 0 {
		a.warn("閉じられるのは自分で追加したタブだけです")
		return
	}
	a.confirm("タブ「"+a.st.Tabs[i].Name+"」を閉じますか", "閉じる", func() {
		a.st.Tabs = slices.Delete(a.st.Tabs, i, i+1)
		a.tabs = slices.Delete(a.tabs, i+fixedTabs, i+fixedTabs+1)
		a.cur = i + fixedTabs - 1
		a.saveState()
		a.switchTab(a.cur)
	})
}

func (a *App) Draw() {
	a.scr.HideCursor()
	w, h := a.scr.Size()
	if w < 20 || h < 8 {
		a.drawLines(0, h, []line{text(base, "画面が小さすぎます")}, cBase)
		a.scr.Show()
		return
	}
	from := 0
	for i, l := range a.layers {
		if l.full() {
			from = i + 1
		}
	}
	if from == 0 {
		a.drawTabs()
	} else {
		a.layers[from-1].draw()
	}
	for _, l := range a.layers[from:] {
		l.draw()
	}
	a.scr.Show()
}

func (a *App) drawTabs() {
	w, h := a.scr.Size()
	a.drawLine(0, line{bg: cBar})
	if len(a.tabs) == 0 {
		a.drawLines(1, h, nil, cBase)
		msg := a.note
		if msg == "" {
			msg = "読み込み中"
		}
		var ls []line
		for _, t := range wrap(msg, w-2) {
			ls = append(ls, text(base, t))
		}
		ls = append(ls, text(base.Foreground(cDim), ""), text(base.Foreground(cDim), "r 再試行  q 終了"))
		a.drawLines(2, h, ls, cBase)
		return
	}
	// Show as many tabs as fit, always including the current one.
	label := func(i int) string { return " " + itoa(i+1) + " " + clean(a.tabs[i].name()) + " " }
	first := 0
	total := func(from, to int) (n int) {
		for i := from; i <= to; i++ {
			n += width(label(i))
		}
		return n
	}
	for first < a.cur && total(first, a.cur) > w-4 {
		first++
	}
	x := 0
	for i := first; i < len(a.tabs); i++ {
		l := label(i)
		if x+width(l) > w || (i < len(a.tabs)-1 && x+width(l) > w-4) {
			a.put(x, 0, w-x, on(cBar).Foreground(cDim), " +"+itoa(len(a.tabs)-i))
			break
		}
		st := on(cBar).Foreground(cDim)
		if i == a.cur {
			st = on(cSelect).Bold(true)
		}
		x += a.put(x, 0, w-x, st, l)
	}
	top := 1
	if h >= 30 {
		a.drawLine(1, line{bg: cBase})
		top = 2
	}
	t := a.tabs[a.cur]
	bottom := a.drawFooter(t.status, t.hints())
	t.draw(top, bottom)
}

// drawFooter draws the status and key hints and returns the row where the footer starts.
func (a *App) drawFooter(status func() (string, seg), hints []string) int {
	w, h := a.scr.Size()
	rows := 2
	if h < 24 {
		rows = 1
	}
	a.drawHints(h-rows, rows, hints)
	left, right := status()
	l := text(on(cBar).Foreground(cDim), left).with(right)
	if a.note != "" {
		c := cText
		if a.noteBad {
			c = cOrange
		}
		msg := wrap(a.note, w-2)
		if len(msg) > 1 { // long errors take the room they need
			msg = msg[:min(len(msg), 4)]
			for i, m := range msg {
				a.drawLine(h-rows-len(msg)+i, text(on(cBar).Foreground(c), m))
			}
			return h - rows - len(msg)
		}
		l = text(on(cBar).Foreground(c), a.note)
	}
	a.drawLine(h-rows-1, l)
	return h - rows - 1
}

func (a *App) drawHints(y, rows int, hints []string) {
	w, _ := a.scr.Size()
	i := 0
	for r := range rows {
		l := line{bg: cBar}
		x := 1
		for ; i < len(hints); i++ {
			k, d, _ := strings.Cut(hints[i], " ")
			n := width(hints[i]) + 2
			// The last hint leads to the help, so keep room for it on the last row.
			last := width(hints[len(hints)-1])
			if x+n > w || (r == rows-1 && i < len(hints)-1 && x+n+last > w) {
				if r == rows-1 {
					i = len(hints) - 1
					k, d, _ = strings.Cut(hints[i], " ")
					l.left = append(l.left, seg{on(cBar).Foreground(cBlue).Bold(true), k}, seg{on(cBar), " " + d})
					i = len(hints)
				}
				break
			}
			l.left = append(l.left, seg{on(cBar).Foreground(cBlue).Bold(true), k}, seg{on(cBar), " " + d + "  "})
			x += n
		}
		a.drawLine(y+r, l)
	}
}

func syncSeg(at time.Time, loading, offline bool) seg {
	st := on(cBar).Foreground(cDim)
	when := at.Local().Format("15:04")
	if days(at, time.Now()) != 0 {
		when = at.Local().Format("01-02 15:04")
	}
	switch {
	case offline && !at.IsZero():
		return seg{st.Foreground(cOrange), "オフライン " + when + "時点"}
	case offline:
		return seg{st.Foreground(cOrange), "オフライン"}
	case loading:
		return seg{st, "更新中"}
	case at.IsZero():
		return seg{st, ""}
	}
	return seg{st, "同期 " + when}
}

func (a *App) issueURL(key string) string { return "https://" + a.cfg.Site + "/browse/" + key }

func (a *App) openBrowser(u string) {
	if a.Demo {
		a.say("デモのため開きません: " + u)
		return
	}
	name := os.Getenv("BROWSER")
	if name == "" {
		name = "xdg-open"
		if runtime.GOOS == "darwin" {
			name = "open"
		}
	}
	if path, err := exec.LookPath(name); err == nil {
		cmd := exec.Command(path, u)
		if cmd.Start() == nil {
			go cmd.Wait()
			a.say("ブラウザで開きました")
			return
		}
	}
	a.copy(u, "ブラウザがないためURL")
}

// copy uses the terminal's clipboard escape sequence, which also works over SSH and in containers.
func (a *App) copy(s, what string) {
	a.scr.SetClipboard([]byte(s))
	a.say(what + "をクリップボードへ送りました")
}

// editor opens $EDITOR and returns the edited text. ok is false when nothing was changed.
func (a *App) editor(initial string) (out string, ok bool) {
	dir, err := os.MkdirTemp("", "mkjira-")
	if err != nil {
		a.fail(err)
		return "", false
	}
	defer os.RemoveAll(dir)
	p := filepath.Join(dir, "edit.md")
	if err := os.WriteFile(p, []byte(initial), 0o600); err != nil {
		a.fail(err)
		return "", false
	}
	ed := os.Getenv("VISUAL")
	if ed == "" {
		ed = os.Getenv("EDITOR")
	}
	if ed == "" {
		ed = "vi"
	}
	if err := a.scr.Suspend(); err != nil {
		a.fail(err)
		return "", false
	}
	cmd := exec.Command("sh", "-c", ed+` "$1"`, "mkjira", p) // EDITOR may hold arguments
	cmd.Stdin, cmd.Stdout, cmd.Stderr = os.Stdin, os.Stdout, os.Stderr
	runErr := cmd.Run()
	if err := a.scr.Resume(); err != nil {
		a.quit = true
		return "", false
	}
	a.scr.Sync()
	if runErr != nil {
		a.warn("エディタが異常終了したため、変更を破棄しました: " + ed)
		return "", false
	}
	b, err := os.ReadFile(p)
	if err != nil {
		a.fail(err)
		return "", false
	}
	return string(b), string(b) != initial
}

// keepDraft saves text that could not be sent, so that the user does not lose it.
func (a *App) keepDraft(body string, err error) {
	f, ferr := os.CreateTemp("", "mkjira-draft-*.md")
	if ferr != nil {
		a.fail(err)
		return
	}
	f.WriteString(body)
	f.Close()
	a.warn(reason(err) + "。下書き: " + f.Name())
}
