package ui

import (
	"context"
	"regexp"
	"slices"
	"strings"
	"time"

	"github.com/gdamore/tcell/v2"

	"github.com/miya10kei/mkjira/internal/config"
	"github.com/miya10kei/mkjira/internal/jira"
)

const historyKeep = 50

// jqlLayer is the search prompt with completion and history.
type jqlLayer struct {
	a       *App
	in      lineEdit
	hist    int // position in the history, -1 when editing
	values  []jira.Suggestion
	seq     int
	pick    int
	bad     string
	running bool
}

func (a *App) openJQL(initial string) {
	l := &jqlLayer{a: a, in: newEdit(initial), hist: -1}
	a.push(l)
	if a.jqlFields == nil {
		type words struct{ fields, funcs []jira.Suggestion }
		call(a, func(ctx context.Context) (w words, err error) {
			w.fields, w.funcs, err = a.c.JQLWords(ctx)
			return w, err
		}, func(w words, err error) {
			if err == nil { // searching works without completion
				a.jqlFields, a.jqlFuncs = w.fields, w.funcs
			}
		})
	}
}

var (
	jqlWord  = regexp.MustCompile(`("[^"]*|[^\s(),=<>!~"]*)$`)
	jqlValue = regexp.MustCompile(`(?i)("[^"]+"|[\w\[\]]+)\s*(=|!=|~|!~|<=|>=|<|>|\bnot\s+in\b|\bin\b|\bis\s+not\b|\bis\b|\bwas\b)\s*(\([^)]*)?$`)
)

// context returns the word being typed and, when a value is expected, the field it belongs to.
func jqlContext(before string) (word, field string) {
	word = jqlWord.FindString(before)
	if m := jqlValue.FindStringSubmatch(strings.TrimSuffix(before, word)); m != nil {
		field = strings.Trim(m[1], `"`)
	}
	return word, field
}

var jqlKeywords = []jira.Suggestion{{Value: "AND"}, {Value: "OR"}, {Value: "NOT"}, {Value: "ORDER BY"}, {Value: "IN"}, {Value: "IS EMPTY"}, {Value: "IS NOT EMPTY"}}

func (l *jqlLayer) suggestions() (string, []jira.Suggestion) {
	word, field := jqlContext(string(l.in.r[:l.in.pos]))
	q := strings.ToLower(strings.TrimPrefix(word, `"`))
	var pool []jira.Suggestion
	if field != "" {
		pool = append(slices.Clone(l.values), l.a.jqlFuncs...)
	} else {
		if q == "" {
			return word, nil
		}
		pool = append(slices.Clone(l.a.jqlFields), jqlKeywords...)
	}
	var starts, contains []jira.Suggestion
	for _, s := range pool {
		v, d := strings.ToLower(s.Value), strings.ToLower(s.DisplayName)
		switch {
		case strings.HasPrefix(strings.TrimPrefix(v, `"`), q) || strings.HasPrefix(d, q):
			starts = append(starts, s)
		case strings.Contains(v, q) || strings.Contains(d, q):
			contains = append(contains, s)
		}
	}
	return word, append(starts, contains...)
}

func (l *jqlLayer) fetchValues() {
	word, field := jqlContext(string(l.in.r[:l.in.pos]))
	l.seq++
	seq := l.seq
	l.pick = 0
	if field == "" {
		l.values = nil
		return
	}
	call(l.a, func(ctx context.Context) (struct{}, error) {
		time.Sleep(200 * time.Millisecond)
		return struct{}{}, nil
	}, func(struct{}, error) {
		if seq != l.seq {
			return
		}
		call(l.a, func(ctx context.Context) ([]jira.Suggestion, error) {
			return l.a.c.JQLValues(ctx, field, strings.TrimPrefix(word, `"`))
		}, func(s []jira.Suggestion, err error) {
			if seq == l.seq && err == nil {
				for i := range s {
					s[i].DisplayName = htmlTag.ReplaceAllString(s[i].DisplayName, "")
				}
				l.values = s
			}
		})
	})
}

var (
	htmlTag  = regexp.MustCompile(`</?b>`)
	plainJQL = regexp.MustCompile(`^("[^"]*"|[\w.-]+(\(\))?|[A-Z ]+|[\w.]+\[[^\]]+\])$`)
)

func (l *jqlLayer) complete() {
	word, s := l.suggestions()
	if len(s) == 0 {
		return
	}
	v := s[min(l.pick, len(s)-1)].Value
	if !plainJQL.MatchString(v) && !strings.HasSuffix(v, ")") {
		v = `"` + strings.ReplaceAll(v, `"`, `\"`) + `"`
	}
	l.in.cut(l.in.pos-len([]rune(word)), l.in.pos)
	l.in.insert(v + " ")
	l.fetchValues()
}

func (l *jqlLayer) full() bool { return false }

func (l *jqlLayer) key(ev *tcell.EventKey) {
	if l.running {
		if ev.Key() == tcell.KeyEscape {
			l.a.pop(l)
		}
		return
	}
	hist := l.a.st.History
	switch ev.Key() {
	case tcell.KeyEscape:
		l.a.pop(l)
	case tcell.KeyTab:
		l.complete()
	case tcell.KeyDown:
		l.pick++
	case tcell.KeyUp:
		l.pick = max(0, l.pick-1)
	case tcell.KeyCtrlP:
		if l.hist+1 < len(hist) {
			l.hist++
			l.in.set(hist[l.hist])
		}
	case tcell.KeyCtrlN:
		if l.hist > 0 {
			l.hist--
			l.in.set(hist[l.hist])
		} else {
			l.hist = -1
			l.in.set("")
		}
	case tcell.KeyCtrlS:
		q := strings.TrimSpace(l.in.String())
		if q == "" {
			l.bad = "JQLを入力してください"
			return
		}
		l.a.push(&form{a: l.a, title: "タブの名前", labels: []string{""}, in: make([]lineEdit, 1),
			check: func(s []string) string {
				if s[0] == "" {
					return "名前を入力してください"
				}
				return ""
			},
			ok: func(s []string) { l.run(q, s[0]) }})
	case tcell.KeyEnter:
		if q := strings.TrimSpace(l.in.String()); q != "" {
			l.run(q, "")
		}
	default:
		l.bad = ""
		if changed, _ := l.in.key(ev); changed {
			l.fetchValues()
		}
	}
}

// run checks the query by running it, then opens the results or saves them as a tab.
func (l *jqlLayer) run(q, tabName string) {
	a := l.a
	l.running, l.bad = true, ""
	call(a, func(ctx context.Context) (snapshot, error) {
		s := snapshot{At: time.Now(), JQL: q}
		var err error
		s.Issues, s.More, err = a.c.Search(ctx, q, jira.ListFields, issueLimit)
		return s, err
	}, func(s snapshot, err error) {
		l.running = false
		if !slices.Contains(a.layers, layer(l)) {
			return // cancelled
		}
		if err != nil {
			l.bad = reason(err)
			return
		}
		a.st.History = slices.DeleteFunc(a.st.History, func(h string) bool { return h == q })
		a.st.History = slices.Insert(a.st.History, 0, q)
		a.st.History = a.st.History[:min(len(a.st.History), historyKeep)]
		t := newIssueTab(a, kindList, tabName, q, "")
		t.issues, t.more, t.at = s.Issues, s.More, s.At
		a.pop(l)
		// A new search replaces the previous results instead of piling up.
		a.layers = slices.DeleteFunc(a.layers, func(x layer) bool { r, ok := x.(*listLayer); return ok && r.jql })
		if tabName == "" {
			a.push(&listLayer{a: a, t: t, title: "JQLの結果", jql: true})
		} else {
			a.st.Tabs = append(a.st.Tabs, config.SavedTab{Name: tabName, JQL: q})
			a.tabs = append(a.tabs, t)
			a.layers = nil
			a.cur = len(a.tabs) - 1
			a.say("タブ「" + tabName + "」を追加しました")
		}
		a.saveState()
		t.build()
	})
}

func (l *jqlLayer) draw() {
	a := l.a
	w, h := a.scr.Size()
	bar := on(cBar)
	dim := bar.Foreground(cDim)
	head := text(bar.Bold(true), "JQL")
	if l.running {
		head.right = []seg{{dim, "検索中"}}
	}
	ls := []line{head}
	if l.bad != "" {
		for _, s := range wrap(l.bad, w-2) {
			ls = append(ls, text(bar.Foreground(cOrange), s))
		}
	}
	// The query wraps, because JQL rarely fits in a narrow pane.
	iw := w - 4
	var rows []string
	cy, cx := 0, 0
	cur, cw := "", 0
	for i, r := range l.in.r {
		s := clean(string(r))
		if cw+width(s) > iw {
			rows = append(rows, cur)
			cur, cw = "", 0
		}
		if i == l.in.pos {
			cy, cx = len(rows), cw
		}
		cur += s
		cw += width(s)
	}
	if l.in.pos == len(l.in.r) {
		if cw >= iw {
			rows = append(rows, cur)
			cur, cw = "", 0
		}
		cy, cx = len(rows), cw
	}
	rows = append(rows, cur)
	at := len(ls)
	for i, r := range rows {
		m := "  "
		if i == 0 {
			m = ": "
		}
		ls = append(ls, line{bg: cBar, left: []seg{{bar.Foreground(cBlue).Bold(true), m}, {bar, r}}})
	}
	_, sug := l.suggestions()
	l.pick = min(l.pick, max(0, min(len(sug), 6)-1))
	for i, s := range sug[:min(len(sug), 6)] {
		bg, m := cBar, "  "
		if i == l.pick {
			bg, m = cSelect, "> "
		}
		note := s.DisplayName
		if note == s.Value {
			note = ""
		}
		ls = append(ls, line{bg: bg, left: []seg{{on(bg).Foreground(cBlue), m}, {on(bg), s.Value}}, right: []seg{{on(bg).Foreground(cDim), fit(note, w/2)}}})
	}
	if len(sug) == 0 && len(a.st.History) > 0 {
		ls = append(ls, text(dim, "履歴"))
		for i, q := range a.st.History[:min(len(a.st.History), 4)] {
			st := bar
			if i == l.hist {
				st = bar.Foreground(cBlue)
			}
			ls = append(ls, text(st, "  "+q))
		}
	}
	foot := 1
	if w < 64 && h >= 24 {
		foot = 2
	}
	top := max(0, h-foot-len(ls))
	a.drawLines(top, h-foot, ls, cBar)
	a.drawHints(h-foot, foot, []string{"Tab 補完", "Enter 実行", "Ctrl-p 履歴", "Ctrl-s タブに保存", "Esc 取消"})
	a.scr.ShowCursor(3+cx, top+at+cy)
}
