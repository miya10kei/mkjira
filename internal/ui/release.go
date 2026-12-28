package ui

import (
	"context"
	"fmt"
	"slices"
	"strings"
	"time"

	"github.com/gdamore/tcell/v2"

	"github.com/miya10kei/mkjira/internal/jira"
)

type releaseTab struct {
	a        *App
	open     []jira.Version
	released *jira.VersionPage
	unfold   bool
	cur, top int
	at       time.Time
	loading  bool
	offline  bool
	err      error
	admin    bool
	issues   map[string]*versionIssues
}

type versionIssues struct {
	list []*jira.Issue
	more bool
	err  error
	done bool
}

type versionRow struct {
	v    *jira.Version
	head bool
}

func (t *releaseTab) name() string { return "リリース" }

// stale makes the next visit fetch the versions again.
func (t *releaseTab) stale() {
	t.at = time.Time{}
	t.issues = nil
}

func (t *releaseTab) load(force bool) {
	if t.loading || (!force && !t.at.IsZero() && time.Since(t.at) < 5*time.Minute) {
		return
	}
	a := t.a
	if a.project == "" {
		t.err = &jiraConflict{"ボードにプロジェクトがありません。設定の project に指定してください"}
		return
	}
	type result struct {
		open, rel *jira.VersionPage
		admin     bool
	}
	n := 1
	if t.unfold {
		n = 50
	}
	t.loading = true
	call(a, func(ctx context.Context) (r result, err error) {
		if r.open, err = a.c.Versions(ctx, a.project, "unreleased", "sequence", 100); err != nil {
			return r, err
		}
		if r.rel, err = a.c.Versions(ctx, a.project, "released", "-releaseDate", n); err != nil {
			return r, err
		}
		r.admin, err = a.c.CanAdminProject(ctx, a.project)
		return r, err
	}, func(r result, err error) {
		t.loading = false
		t.err, t.offline = err, err != nil && jira.Offline(err)
		if err != nil {
			a.fail(err)
			return
		}
		id := ""
		if v := t.selected(); v != nil {
			id = v.ID
		}
		t.open, t.released, t.admin, t.at = r.open.Values, r.rel, r.admin, time.Now()
		t.issues = map[string]*versionIssues{}
		rows := t.rows()
		t.cur = slices.IndexFunc(rows, func(r versionRow) bool { return r.v != nil && (id == "" || r.v.ID == id) })
		if t.cur < 0 { // the version was released or removed; row 0 is a heading
			t.cur = 1
		}
		t.loadIssues()
	})
}

func (t *releaseTab) rows() []versionRow {
	out := []versionRow{{head: true}}
	for i := range t.open {
		out = append(out, versionRow{v: &t.open[i]})
	}
	out = append(out, versionRow{head: true})
	if t.unfold && t.released != nil {
		for i := range t.released.Values {
			out = append(out, versionRow{v: &t.released.Values[i]})
		}
	}
	return out
}

func (t *releaseTab) selected() *jira.Version {
	if rows := t.rows(); t.cur < len(rows) {
		return rows[t.cur].v
	}
	return nil
}

func versionJQL(id string) string { return "fixVersion = " + id + " ORDER BY Rank ASC" }

func (t *releaseTab) loadIssues() {
	v := t.selected()
	if v == nil || t.issues == nil || t.issues[v.ID] != nil {
		return
	}
	id := v.ID
	call(t.a, func(context.Context) (struct{}, error) {
		time.Sleep(previewDelay)
		return struct{}{}, nil
	}, func(struct{}, error) {
		if s := t.selected(); s == nil || s.ID != id || t.issues == nil || t.issues[id] != nil {
			return
		}
		vi := &versionIssues{}
		t.issues[id] = vi
		call(t.a, func(ctx context.Context) (versionIssues, error) {
			l, more, err := t.a.c.Search(ctx, versionJQL(id), jira.ListFields, 200)
			return versionIssues{list: l, more: more}, err
		}, func(r versionIssues, err error) {
			*vi = r
			vi.err, vi.done = err, true
		})
	})
}

func (t *releaseTab) move(d int) {
	rows := t.rows()
	for i := t.cur + d; i >= 0 && i < len(rows); i += d {
		if i > 0 { // the first heading cannot be opened or closed
			t.cur = i
			break
		}
	}
	t.loadIssues()
}

func (t *releaseTab) key(ev *tcell.EventKey) bool {
	v := t.selected()
	switch ev.Key() {
	case tcell.KeyDown, tcell.KeyCtrlN:
		t.move(1)
		return true
	case tcell.KeyUp, tcell.KeyCtrlP:
		t.move(-1)
		return true
	case tcell.KeyEnter:
		if v == nil {
			t.toggle()
			return true
		}
		l := &listLayer{a: t.a, title: v.Name + " の課題", t: newIssueTab(t.a, kindList, v.Name, versionJQL(v.ID), "")}
		t.a.push(l)
		l.t.load(true)
		return true
	case tcell.KeyRune:
	default:
		return false
	}
	switch ev.Rune() {
	case 'j':
		t.move(1)
	case 'k':
		t.move(-1)
	case 'h', 'l':
		if t.unfold == (ev.Rune() == 'h') {
			t.toggle()
		}
	case 'n':
		if t.allowed() {
			t.edit(nil)
		}
	case 'e':
		if v != nil && t.allowed() {
			t.edit(v)
		}
	case 'R':
		if v != nil && t.allowed() {
			t.release(v)
		}
	case 'y':
		if v != nil {
			t.notes(v)
		}
	default:
		return false
	}
	return true
}

func (t *releaseTab) allowed() bool {
	switch {
	case t.at.IsZero():
		t.a.warn("リリース情報を取得できていません")
	case !t.admin:
		t.a.warn(t.a.project + " のプロジェクト管理権限がないため、閲覧のみです")
	default:
		return true
	}
	return false
}

func (t *releaseTab) toggle() {
	t.unfold = !t.unfold
	head := len(t.open) + 1
	t.cur = min(t.cur, head)
	if t.unfold {
		t.cur = head
		if t.released != nil && len(t.released.Values) < t.released.Total {
			t.loading = false
			t.load(true)
		}
	}
}

func (t *releaseTab) edit(v *jira.Version) {
	f := &form{a: t.a, title: "新しいバージョン", labels: []string{"名前", "開始日", "リリース日", "説明"}, right: "日付は YYYY-MM-DD",
		in: make([]lineEdit, 4)}
	if v != nil {
		f.title = v.Name + " を編集"
		for i, s := range []string{v.Name, v.StartDate, v.ReleaseDate, v.Description} {
			f.in[i] = newEdit(s)
		}
	}
	f.check = func(s []string) string {
		switch {
		case s[0] == "":
			return "名前を入力してください"
		case !validDate(s[1]) || !validDate(s[2]):
			return "日付は 2026-12-31 の形で入力してください"
		case s[1] != "" && s[2] != "" && s[1] > s[2]:
			return "開始日がリリース日より後になっています"
		}
		return ""
	}
	f.ok = func(s []string) {
		vals := map[string]any{"name": s[0], "description": s[3]}
		for i, k := range []string{"startDate", "releaseDate"} {
			// An empty string clears a date that was set before.
			if s[i+1] != "" || (v != nil && []string{v.StartDate, v.ReleaseDate}[i] != "") {
				vals[k] = s[i+1]
			}
		}
		t.a.do(func(ctx context.Context) error {
			if v != nil {
				return t.a.c.UpdateVersion(ctx, v.ID, vals)
			}
			p, err := t.a.c.Project(ctx, t.a.project)
			if err != nil {
				return err
			}
			return t.a.c.CreateVersion(ctx, p.ID, vals)
		}, func() {
			t.a.say(s[0] + " を保存しました")
			t.load(true)
		})
	}
	t.a.push(f)
}

func (t *releaseTab) notes(v *jira.Version) {
	id, title := v.ID, v.Name
	if v.ReleaseDate != "" {
		title += " (" + v.ReleaseDate + ")"
	}
	desc := v.Description
	call(t.a, func(ctx context.Context) ([]*jira.Issue, error) {
		l, _, err := t.a.c.Search(ctx, versionJQL(id), jira.ListFields, 1000)
		return l, err
	}, func(l []*jira.Issue, err error) {
		if err != nil {
			t.a.fail(err)
			return
		}
		t.a.copy(releaseNotes(title, desc, l, t.a.issueURL), "リリースノート ("+itoa(len(l))+"件) ")
	})
}

func releaseNotes(title, desc string, l []*jira.Issue, url func(string) string) string {
	var b strings.Builder
	b.WriteString("## " + title + "\n")
	if desc != "" {
		b.WriteString("\n" + desc + "\n")
	}
	var order []string
	groups := map[string][]*jira.Issue{}
	for _, is := range l {
		n := is.Fields.Type.Name
		if groups[n] == nil {
			order = append(order, n)
		}
		groups[n] = append(groups[n], is)
	}
	for _, n := range order {
		b.WriteString("\n### " + n + "\n\n")
		for _, is := range groups[n] {
			fmt.Fprintf(&b, "- [%s](%s) %s\n", is.Key, url(is.Key), is.Fields.Summary)
		}
	}
	return b.String()
}

func (t *releaseTab) hints() []string {
	return []string{"j/k 移動", "Enter 課題一覧へ", "R リリースする", "n 新規作成", "e 編集", "y リリースノートをコピー", "? 他"}
}

func (t *releaseTab) status() (string, seg) {
	s := t.a.project + "  未リリース " + itoa(len(t.open))
	if !t.at.IsZero() && !t.admin {
		s += "  閲覧のみ"
	}
	return s, syncSeg(t.at, t.loading, t.offline)
}

// remaining describes the time until a date: "あと11日", "2日超過".
func remaining(date string) (string, bool) {
	d, err := time.ParseInLocation("2006-01-02", date, time.Local)
	if err != nil {
		return "", false
	}
	switch n := days(time.Now(), d); {
	case n > 0:
		return "あと" + itoa(n) + "日", false
	case n == 0:
		return "今日", false
	default:
		return itoa(-n) + "日超過", true
	}
}

func shortDate(d string) string {
	t, err := time.Parse("2006-01-02", d)
	if err != nil {
		return ""
	}
	if t.Year() != time.Now().Year() && time.Until(t).Abs() > 180*24*time.Hour {
		return t.Format("06-01-02")
	}
	return t.Format("01-02")
}

func (t *releaseTab) draw(top, bottom int) {
	a := t.a
	w, _ := a.scr.Size()
	if t.at.IsZero() && len(t.open) == 0 {
		msg := "読み込み中"
		if t.err != nil {
			msg = reason(t.err)
		}
		var ls []line
		for _, s := range wrap(msg, w-2) {
			ls = append(ls, text(base.Foreground(cDim), s))
		}
		a.drawLines(top, bottom, ls, cBase)
		return
	}
	rows := t.rows()
	h := bottom - top
	lh := min(len(rows)+1, h/2)
	if h < 14 {
		lh = h
	}
	t.top = scroll(t.top, t.cur, len(rows), lh)
	if t.cur == 1 {
		t.top = 0
	}
	nw := 0
	for _, r := range rows {
		if r.v != nil {
			nw = max(nw, width(r.v.Name))
		}
	}
	nw = min(nw, w/3)
	for y := range lh {
		i := t.top + y
		if i >= len(rows) {
			a.drawLine(top+y, line{bg: cBase})
			continue
		}
		t.drawRow(top+y, w, nw, i, rows[i])
	}
	if lh < h {
		a.drawLines(top+lh, bottom, t.detail(w, h-lh), cPanel)
	}
}

func (t *releaseTab) drawRow(y, w, nw, i int, r versionRow) {
	bg := cBase
	if r.head {
		bg = cPanel
	}
	if i == t.cur {
		bg = cSelect
	}
	st, dim := on(bg), on(bg).Foreground(cDim)
	l := line{bg: bg}
	switch {
	case r.head && i == 0:
		l.left = []seg{{dim, "- "}, {st.Bold(true), "未リリース  "}, {dim, itoa(len(t.open))}}
		if w >= 50 {
			l.right = []seg{{dim, "完了    予定日      残り"}}
		}
	case r.head:
		mark, n, latest := "+ ", 0, ""
		if t.unfold {
			mark = "- "
		}
		if t.released != nil {
			n = t.released.Total
			if len(t.released.Values) > 0 {
				latest = "最新 " + t.released.Values[0].Name + "  " + shortDate(t.released.Values[0].ReleaseDate)
			}
		}
		l.left = []seg{{dim, mark}, {st.Bold(true).Foreground(cGreen), "リリース済み  "}, {dim, itoa(n)}}
		l.right = []seg{{dim, latest}}
	default:
		v := r.v
		count := ""
		if c := v.Count; c != nil {
			count = itoa(c.Done) + "/" + itoa(c.Done+c.Progress+c.ToDo+c.Unmapped)
		}
		left, late := remaining(v.ReleaseDate)
		ls := dim
		if late {
			ls = st.Foreground(cOrange)
		}
		if v.Released {
			left, ls = "", dim
		}
		l.left = []seg{{st, pad(v.Name, nw) + "  "}, {st, v.Description}}
		if w >= 50 {
			l.right = []seg{{st, padLeft(count, 7)}, {dim, padLeft(shortDate(v.ReleaseDate), 10)}, {ls, padLeft(left, 10)}}
		} else {
			l.left = l.left[:1]
			l.right = []seg{{st, count + " "}, {ls, padLeft(left, 9)}}
		}
	}
	t.a.drawLine(y, l)
	if i == t.cur {
		t.a.put(0, y, 1, st.Foreground(cBlue).Bold(true), ">")
	}
}

func (t *releaseTab) detail(w, h int) []line {
	v := t.selected()
	if v == nil {
		return nil
	}
	st, dim := on(cPanel), on(cPanel).Foreground(cDim)
	when := "日付なし"
	if v.ReleaseDate != "" {
		when = v.ReleaseDate + " 予定"
		if v.Released {
			when = v.ReleaseDate + " リリース"
		}
	}
	out := []line{text(st.Foreground(cBlue).Bold(true), v.Name).with(seg{dim, when})}
	if c := v.Count; c != nil {
		all := c.Done + c.Progress + c.ToDo + c.Unmapped
		if bw := w - 2 - 30; bw >= 8 && all > 0 {
			d, p := bw*c.Done/all, bw*c.Progress/all
			out = append(out, line{bg: cPanel, left: []seg{{on(cGreen), pad("", d)}, {on(cBlue), pad("", p)}, {on(cDim), pad("", bw-d-p)}},
				right: []seg{{dim, fmt.Sprintf("完了 %d  進行 %d  未着手 %d", c.Done, c.Progress, c.ToDo+c.Unmapped)}}})
		} else {
			out = append(out, text(dim, fmt.Sprintf("完了 %d  進行 %d  未着手 %d", c.Done, c.Progress, c.ToDo+c.Unmapped)))
		}
	}
	out = append(out, line{bg: cPanel})
	var desc []line
	if v.Description != "" {
		for _, s := range strings.Split(v.Description, "\n") {
			for _, s := range wrap(s, w-2) {
				desc = append(desc, text(st, s))
			}
		}
		desc = append([]line{{bg: cPanel}, text(st.Bold(true), "説明")}, desc[:min(len(desc), 3)]...)
	}
	vi := t.issues[v.ID]
	switch {
	case vi == nil || !vi.done:
		out = append(out, text(dim, "読み込み中"))
	case vi.err != nil:
		out = append(out, text(dim, reason(vi.err)))
	default:
		var open, done []*jira.Issue
		sw := 0
		for _, is := range vi.list {
			sw = max(sw, width(is.Fields.Status.Name))
			if is.Fields.Status.Done() {
				done = append(done, is)
			} else {
				open = append(open, is)
			}
		}
		room := h - len(out) - len(desc)
		list := func(title string, c tcell.Color, l []*jira.Issue, room int) {
			if room < 2 || len(l) == 0 {
				return
			}
			n := itoa(len(l))
			if vi.more {
				n += "+"
			}
			out = append(out, text(st.Bold(true).Foreground(c), title+" "+n))
			for i, is := range l {
				if i == room-2 && len(l) > room-1 {
					out = append(out, text(dim, "他 "+itoa(len(l)-i)+"件"))
					break
				}
				r := line{bg: cPanel, left: []seg{{dim, is.Key + " "}, {st, is.Fields.Summary}}}
				if w >= 50 {
					r.right = []seg{{st.Foreground(statusColor(is.Fields.Status)), pad(is.Fields.Status.Name, min(sw, 10)) + " "}, {st, pad(shortName(is.Fields.Assignee), 6)}}
				}
				out = append(out, r)
			}
		}
		if len(vi.list) == 0 {
			out = append(out, text(dim, "課題はありません"))
		}
		used := len(out)
		first := room
		if len(done) > 0 {
			first = max(room-len(done)-1, room/2)
		}
		list("未完了", cOrange, open, first)
		list("完了", cGreen, done, room-(len(out)-used))
	}
	return append(out, desc...)
}

// releaseRun is the panel that releases a version.
type releaseRun struct {
	a       *App
	t       *releaseTab
	v       jira.Version
	open    []*jira.Issue
	next    *jira.Version // suggested version for unfinished issues
	other   *jira.Version // version picked by hand
	date    lineEdit
	confirm lineEdit
	choice  int // 0 next, 1 other, 2 keep
	focus   int // 0 date, 1 choice, 2 confirm
	running bool
	bad     string
}

func (t *releaseTab) release(v *jira.Version) {
	if v.Released {
		t.a.warn(v.Name + " はリリース済みです")
		return
	}
	r := &releaseRun{a: t.a, t: t, v: *v, date: newEdit(time.Now().Format("2006-01-02")), focus: 2}
	for i := range t.open {
		o := &t.open[i]
		if o.ID == v.ID {
			continue
		}
		if r.next == nil || (r.next.ReleaseDate < v.ReleaseDate && o.ReleaseDate >= v.ReleaseDate) {
			r.next = o
		}
	}
	if r.next == nil {
		r.choice = 2
	}
	t.a.say("未完了の課題を確認中")
	const limit = 1000
	call(t.a, func(ctx context.Context) ([]*jira.Issue, error) {
		l, more, err := t.a.c.Search(ctx, "fixVersion = "+v.ID+" AND statusCategory != Done ORDER BY Rank ASC", jira.ListFields, limit)
		if err == nil && more {
			err = &jiraConflict{"未完了の課題が" + itoa(limit) + "件を超えるため、ブラウザでリリースしてください"}
		}
		return l, err
	}, func(l []*jira.Issue, err error) {
		if err != nil {
			t.a.fail(err)
			return
		}
		if len(t.a.layers) > 0 {
			return
		}
		t.a.note = ""
		r.open = l
		if len(l) > 0 {
			r.focus = 1
		}
		t.a.push(r)
	})
}

func (r *releaseRun) full() bool { return false }

func (r *releaseRun) target() *jira.Version {
	switch {
	case len(r.open) == 0 || r.choice == 2:
		return nil
	case r.choice == 1:
		return r.other
	}
	return r.next
}

func (r *releaseRun) key(ev *tcell.EventKey) {
	if r.running {
		return
	}
	r.bad = ""
	step := func(d int) {
		r.focus = (r.focus + d + 3) % 3
		if r.focus == 1 && len(r.open) == 0 {
			r.focus = (r.focus + d + 3) % 3
		}
	}
	switch ev.Key() {
	case tcell.KeyEscape:
		r.a.pop(r)
		return
	case tcell.KeyTab:
		step(1)
		return
	case tcell.KeyBacktab:
		step(-1)
		return
	case tcell.KeyEnter:
		if r.focus == 1 {
			if r.choice == 1 {
				r.pickOther()
				return
			}
			step(1)
			return
		}
		r.run()
		return
	}
	switch r.focus {
	case 0:
		r.date.key(ev)
	case 1:
		switch {
		case ev.Rune() == 'j' || ev.Key() == tcell.KeyDown || ev.Key() == tcell.KeyCtrlN:
			r.choice = min(2, r.choice+1)
		case ev.Rune() == 'k' || ev.Key() == tcell.KeyUp || ev.Key() == tcell.KeyCtrlP:
			r.choice = max(0, r.choice-1)
			if r.next == nil {
				r.choice = 2
			}
		}
	case 2:
		r.confirm.key(ev)
	}
}

func (r *releaseRun) pickOther() {
	p := &picker{a: r.a, title: "移す先のバージョン", ok: func(it []item) {
		v := it[0].val.(jira.Version)
		r.other = &v
		r.focus = 2
	}}
	for _, o := range r.t.open {
		if o.ID != r.v.ID {
			note := ""
			if o.ReleaseDate != "" {
				note = shortDate(o.ReleaseDate) + " 予定"
			}
			p.items = append(p.items, item{label: o.Name, note: note, val: o})
		}
	}
	r.a.push(p)
}

func (r *releaseRun) run() {
	date := strings.TrimSpace(r.date.String())
	to := r.target()
	switch {
	case date == "" || !validDate(date):
		r.bad = "リリース日を YYYY-MM-DD で入力してください"
	case len(r.open) > 0 && r.choice != 2 && to == nil:
		r.bad = "移す先のバージョンを選んでください"
	case strings.TrimSpace(r.confirm.String()) != r.v.Name:
		r.bad = "確定するにはバージョン名を入力してください"
	}
	if r.bad != "" {
		return
	}
	r.running = true
	call(r.a, func(ctx context.Context) (int, error) {
		moved := 0
		if to != nil {
			for _, is := range r.open {
				if err := r.a.c.MoveFixVersion(ctx, is.Key, r.v.ID, to.ID); err != nil {
					return moved, fmt.Errorf("%s を移せませんでした: %s", is.Key, reason(err))
				}
				moved++
			}
		}
		return moved, r.a.c.UpdateVersion(ctx, r.v.ID, map[string]any{"released": true, "releaseDate": date})
	}, func(moved int, err error) {
		r.running = false
		r.t.load(true)
		if err != nil {
			// Closing the panel makes the next attempt start from the issues that are left.
			r.a.pop(r)
			msg := reason(err) + "。リリースは完了していません"
			if moved > 0 {
				msg += "。" + itoa(moved) + "件は " + to.Name + " へ移動済みです"
			}
			r.a.warn(msg)
			return
		}
		r.a.pop(r)
		msg := r.v.Name + " をリリースしました"
		if moved > 0 {
			msg += " (" + itoa(moved) + "件を " + to.Name + " へ移動)"
		}
		r.a.say(msg)
		for _, t := range r.a.issueTabs() {
			t.at = time.Time{}
		}
	})
}

func (r *releaseRun) draw() {
	a := r.a
	w, h := a.scr.Size()
	bar := on(cBar)
	dim := bar.Foreground(cDim)
	blue := bar.Foreground(cBlue).Bold(true)
	right := seg{bar.Foreground(cGreen), "すべて完了"}
	if n := len(r.open); n > 0 {
		right = seg{bar.Foreground(cOrange), itoa(n) + "件が未完了"}
	}
	title := text(bar.Bold(true), r.v.Name+" をリリース").with(right)
	if r.bad != "" {
		title = text(bar.Foreground(cOrange), r.bad)
	}
	if r.running {
		title = text(bar.Bold(true), r.v.Name+" をリリース中。そのままお待ちください")
	}
	gap := ""
	if d, err := time.Parse("2006-01-02", r.v.ReleaseDate); err == nil {
		if now, err := time.Parse("2006-01-02", strings.TrimSpace(r.date.String())); err == nil {
			switch n := int(d.Sub(now).Hours() / 24); {
			case n > 0:
				gap = "予定より" + itoa(n) + "日早い"
			case n < 0:
				gap = "予定より" + itoa(-n) + "日遅い"
			}
		}
	}
	mark := func(on bool) string {
		if on {
			return "> "
		}
		return "  "
	}
	ls := []line{title, line{bg: cBar, left: []seg{{blue, mark(r.focus == 0)}, {dim, "リリース日"}}, right: []seg{{dim, gap}}}}
	if n := len(r.open); n > 0 {
		ls = append(ls, text(dim, "  未完了の"+itoa(n)+"件をどうしますか"))
		first := line{bg: cBar, left: []seg{{dim, "  移せる未リリースのバージョンがありません"}}}
		if r.next != nil {
			first = text(bar, "  "+r.next.Name+" へ移す")
			if r.next.ReleaseDate != "" {
				first.right = []seg{{dim, shortDate(r.next.ReleaseDate) + " 予定"}}
			}
		}
		other := "  別のバージョンへ移す"
		if r.other != nil {
			other = "  " + r.other.Name + " へ移す"
		}
		opts := []line{first, text(bar, other), text(bar, "  "+r.v.Name+" に残したままリリースする")}
		for i := range opts {
			if i != r.choice {
				continue
			}
			c := cBar
			if r.focus == 1 {
				c = cSelect
			}
			s := opts[i].left[0].s
			opts[i].bg = c
			opts[i].left = []seg{{on(c).Foreground(cBlue).Bold(true), "> "}, {on(c), s[2:]}}
			for k := range opts[i].right {
				opts[i].right[k].st = on(c).Foreground(cDim)
			}
		}
		ls = append(ls, opts...)
		if to := r.target(); to != nil {
			var keys []string
			for _, is := range r.open {
				keys = append(keys, is.Key)
			}
			ls = append(ls, text(dim, "  修正版を "+to.Name+" に変更: "+strings.Join(keys, ", ")))
		}
	}
	ls = append(ls, text(dim, "  確定するにはバージョン名を入力"), text(blue, mark(r.focus == 2)))
	top := max(0, h-1-len(ls))
	a.drawLines(top, h-1, ls, cBar)
	a.drawEdit(&r.date, 15, top+1, min(14, w-16), bar, r.focus == 0)
	if len(r.confirm.r) == 0 {
		a.put(4, h-2, w-5, dim, r.v.Name)
	}
	a.drawEdit(&r.confirm, 3, h-2, w-4, bar, r.focus == 2)
	a.drawHints(h-1, 1, []string{"Tab 項目移動", "j/k 選択", "Enter リリース", "Esc 取消"})
}
