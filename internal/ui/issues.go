package ui

import (
	"context"
	"errors"
	"fmt"
	"slices"
	"strings"
	"time"

	"github.com/gdamore/tcell/v2"

	"github.com/miya10kei/mkjira/internal/jira"
)

type kind int

const (
	kindBoard kind = iota
	kindTree
	kindList
)

const (
	issueLimit = 500
	orphans    = "\x00none" // id of the group for issues without a parent
)

type row struct {
	id    string
	is    *jira.Issue // nil for a heading
	title string
	info  string // text after the title
	warn  bool   // info is a warning
	right string
	depth int
	mark  string // "-" open, "+" closed
	sel   bool
}

// issueTab shows issues as a board, a tree or a plain list.
type issueTab struct {
	a     *App
	kind  kind
	title string
	jql   string
	cache string

	issues  []*jira.Issue
	more    bool // Jira has more issues than were fetched
	at      time.Time
	seq     int
	loading bool
	offline bool
	err     error

	rows      []row
	cur, top  int
	closed    map[string]bool
	filter    lineEdit
	filtering bool
	mine      bool
	hideDone  bool
	noPreview bool
}

type snapshot struct {
	At     time.Time     `json:"at"`
	More   bool          `json:"more"`
	JQL    string        `json:"jql"`
	Issues []*jira.Issue `json:"issues"`
}

func newIssueTab(a *App, k kind, title, jql, cache string) *issueTab {
	return &issueTab{a: a, kind: k, title: title, jql: jql, cache: cache, closed: map[string]bool{}}
}

func (t *issueTab) name() string { return t.title }

func boardJQL(b *jira.BoardConfig, project string, doneDays int, sub bool) string {
	q := "filter = " + b.Filter.ID
	if b.Filter.ID == "" {
		q = "project = \"" + project + "\""
	}
	if sub && b.SubQuery.Query != "" {
		q += " AND (" + b.SubQuery.Query + ")"
	}
	return q + fmt.Sprintf(" AND (statusCategory != Done OR statusCategoryChangedDate >= -%dd) ORDER BY Rank ASC", doneDays)
}

func (t *issueTab) load(force bool) {
	if t.loading || (!force && !t.at.IsZero() && !t.offline && time.Since(t.at) < 5*time.Minute) {
		return
	}
	a := t.a
	jql := t.jql
	if t.kind != kindList {
		jql = boardJQL(a.board, a.project, a.cfg.DoneDays, t.kind == kindBoard)
	}
	if t.at.IsZero() && t.cache != "" {
		var s snapshot
		if a.store.LoadCache(t.cache, &s) && s.JQL == jql {
			t.issues, t.more, t.at = s.Issues, s.More, s.At
			t.build()
		}
	}
	t.seq++
	seq := t.seq
	t.loading = true
	call(a, func(ctx context.Context) (snapshot, error) {
		s := snapshot{At: time.Now(), JQL: jql}
		var err error
		s.Issues, s.More, err = a.c.Search(ctx, jql, jira.ListFields, issueLimit)
		if err == nil && t.kind == kindTree {
			s.Issues, err = withFamily(ctx, a.c, s.Issues)
		}
		return s, err
	}, func(s snapshot, err error) {
		if seq != t.seq {
			return
		}
		t.loading = false
		t.err, t.offline = err, err != nil && jira.Offline(err)
		if err != nil {
			if !t.offline {
				a.fail(err)
			}
			t.build()
			return
		}
		t.issues, t.more, t.at = s.Issues, s.More, s.At
		if t.cache != "" {
			if err := a.store.SaveCache(t.cache, s); err != nil {
				a.warn("キャッシュを保存できません: " + err.Error())
			}
		}
		t.build()
	})
}

// withFamily adds the parents of issues, and all children of those parents, so that the tree
// has no gaps and its progress counts are complete.
func withFamily(ctx context.Context, c *jira.Client, issues []*jira.Issue) ([]*jira.Issue, error) {
	have := map[string]bool{}
	for _, is := range issues {
		have[is.Key] = true
	}
	add := func(found []*jira.Issue) {
		for _, is := range found {
			if !have[is.Key] {
				have[is.Key] = true
				issues = append(issues, is)
			}
		}
	}
	search := func(field string, keys []string) error {
		for part := range slices.Chunk(keys, 100) {
			found, _, err := c.Search(ctx, field+" in ("+strings.Join(part, ",")+") ORDER BY Rank ASC", jira.ListFields, issueLimit)
			var je *jira.Error
			if errors.As(err, &je) && je.Status == 400 {
				continue // JQL rejects keys the user may not see; the parent stub is shown instead
			}
			if err != nil {
				return err
			}
			add(found)
		}
		return nil
	}
	for range 3 {
		stubs := map[string]*jira.Issue{}
		var keys []string
		for _, is := range issues {
			if p := is.Fields.Parent; p != nil && !have[p.Key] && stubs[p.Key] == nil {
				stubs[p.Key] = p
				keys = append(keys, p.Key)
			}
		}
		if len(keys) == 0 {
			break
		}
		if err := search("key", keys); err != nil {
			return nil, err
		}
		for _, k := range keys {
			add([]*jira.Issue{stubs[k]})
		}
	}
	var parents []string
	seen := map[string]bool{}
	for _, is := range issues {
		if is.Fields.Type.HierarchyLevel > 0 && !seen[is.Key] {
			seen[is.Key] = true
			parents = append(parents, is.Key)
		}
		if p := is.Fields.Parent; p != nil && !seen[p.Key] {
			seen[p.Key] = true
			parents = append(parents, p.Key)
		}
	}
	if len(parents) > 0 {
		if err := search("parent", parents); err != nil {
			return nil, err
		}
	}
	return issues, nil
}

// onBoard reports whether an issue is a card on the board. Epics have the tree view.
func (a *App) onBoard(is *jira.Issue) bool {
	return a.cfg.Epics || is.Fields.Type.HierarchyLevel <= 0
}

// counts reports whether an issue counts towards column limits.
func (a *App) counts(is *jira.Issue) bool {
	return a.onBoard(is) && !(a.board.ColumnConfig.Constraint == "issueCountExclSubs" && is.Fields.Type.Subtask)
}

func (a *App) limited() bool { return a.board.ColumnConfig.Constraint != "none" }

func (t *issueTab) match(is *jira.Issue) bool {
	f := is.Fields
	if t.mine && (f.Assignee == nil || f.Assignee.AccountID != t.a.me.AccountID) {
		return false
	}
	hay := strings.ToLower(is.Key + " " + f.Summary + " " + f.Status.Name + " " + f.Type.Name)
	if f.Assignee != nil {
		hay += " " + strings.ToLower(f.Assignee.DisplayName)
	}
	for _, w := range strings.Fields(strings.ToLower(t.filter.String())) {
		if !strings.Contains(hay, w) {
			return false
		}
	}
	return true
}

func (t *issueTab) narrowed() bool { return t.mine || strings.TrimSpace(t.filter.String()) != "" }

// build turns the issues into rows and keeps the selection on the same issue.
func (t *issueTab) build() {
	id := ""
	if t.cur < len(t.rows) {
		id = t.rows[t.cur].id
	}
	t.rows = t.rows[:0]
	switch t.kind {
	case kindBoard:
		t.buildBoard()
	case kindTree:
		t.buildTree()
	default:
		for _, is := range t.issues {
			if t.match(is) {
				t.rows = append(t.rows, row{id: is.Key, is: is, sel: true})
			}
		}
	}
	if i := slices.IndexFunc(t.rows, func(r row) bool { return r.sel && r.id == id }); i >= 0 && id != "" {
		t.cur = i
	} else {
		t.cur = max(0, min(t.cur, len(t.rows)-1))
		t.settle(1)
	}
	if id == "" {
		// Start on an issue rather than on a closed heading.
		if i := slices.IndexFunc(t.rows, func(r row) bool { return r.is != nil }); i >= 0 {
			t.cur = i
		}
	}
	t.a.showPreview(t)
}

func (t *issueTab) buildBoard() {
	cols := t.a.board.ColumnConfig.Columns
	for i, c := range cols {
		id := "col:" + itoa(i)
		if _, set := t.closed[id]; !set && i == len(cols)-1 && i > 0 {
			t.closed[id] = true // finished work starts folded
		}
		n := 0
		var in []row
		for _, is := range t.issues {
			if !c.Has(is.Fields.Status.ID) || !t.a.onBoard(is) {
				continue
			}
			if t.a.counts(is) {
				n++
			}
			if t.match(is) {
				in = append(in, row{id: is.Key, is: is, sel: true})
			}
		}
		h := row{id: id, title: c.Name, info: itoa(n), mark: "-"}
		if c.Max > 0 && t.a.limited() {
			h.info = itoa(n) + "/" + itoa(c.Max)
			if n == c.Max {
				h.info, h.warn = h.info+" 上限", true
			} else if n > c.Max {
				h.info, h.warn = h.info+" 超過", true
			}
		}
		if t.narrowed() {
			h.info = itoa(len(in)) + " / " + itoa(n)
		}
		if i == len(cols)-1 && i > 0 {
			h.right = "直近" + itoa(t.a.cfg.DoneDays) + "日"
		}
		closed := t.closed[id] && !t.narrowed()
		if closed {
			h.mark = "+"
		}
		h.sel = closed && len(in) > 0
		t.rows = append(t.rows, h)
		if !closed {
			t.rows = append(t.rows, in...)
		}
	}
}

func (t *issueTab) buildTree() {
	byKey := map[string]*jira.Issue{}
	kids := map[string][]*jira.Issue{}
	for _, is := range t.issues {
		byKey[is.Key] = is
	}
	var roots, singles []*jira.Issue
	for _, is := range t.issues {
		if p := is.Fields.Parent; p != nil && byKey[p.Key] != nil && p.Key != is.Key {
			kids[p.Key] = append(kids[p.Key], is)
		}
	}
	for _, is := range t.issues {
		if p := is.Fields.Parent; p != nil && byKey[p.Key] != nil {
			continue
		}
		if is.Fields.Type.HierarchyLevel > 0 {
			roots = append(roots, is)
		} else {
			singles = append(singles, is)
		}
	}
	// keep decides whether an issue or anything below it is wanted.
	var keep func(is *jira.Issue, depth int) bool
	keep = func(is *jira.Issue, depth int) bool {
		if t.match(is) && !(t.hideDone && is.Fields.Status.Done()) {
			return true
		}
		return depth < 8 && slices.ContainsFunc(kids[is.Key], func(k *jira.Issue) bool { return keep(k, depth+1) })
	}
	var add func(is *jira.Issue, depth int)
	add = func(is *jira.Issue, depth int) {
		if !keep(is, depth) {
			return
		}
		r := row{id: is.Key, is: is, depth: depth, sel: true}
		ks := kids[is.Key]
		if is.Fields.Type.HierarchyLevel > 0 {
			done := 0
			for _, k := range ks {
				if k.Fields.Status.Done() {
					done++
				}
			}
			r.right = fmt.Sprintf("%d/%d 完了", done, len(ks))
		}
		closed := t.closed[is.Key] && !t.narrowed()
		if len(ks) > 0 {
			r.mark = "-"
			if closed {
				r.mark = "+"
			}
		}
		t.rows = append(t.rows, r)
		if !closed && depth < 8 {
			for _, k := range ks {
				add(k, depth+1)
			}
		}
	}
	for _, is := range roots {
		add(is, 0)
	}
	at := len(t.rows)
	for _, is := range singles {
		add(is, 1)
	}
	if n := len(t.rows) - at; n > 0 {
		h := row{id: orphans, title: "親なし", right: itoa(len(singles)) + "件", mark: "-", sel: true}
		if t.closed[orphans] && !t.narrowed() {
			h.mark = "+"
			t.rows = t.rows[:at]
		}
		t.rows = slices.Insert(t.rows, at, h)
	}
}

func (t *issueTab) selected() *jira.Issue {
	if t.cur < len(t.rows) {
		return t.rows[t.cur].is
	}
	return nil
}

// settle moves the cursor to a selectable row, looking in direction d first.
func (t *issueTab) settle(d int) {
	for _, dir := range []int{d, -d} {
		for i := t.cur; i >= 0 && i < len(t.rows); i += dir {
			if t.rows[i].sel {
				t.cur = i
				return
			}
		}
	}
}

func (t *issueTab) move(n int) {
	d := 1
	if n < 0 {
		d = -1
	}
	for ; n != 0; n -= d {
		i := t.cur + d
		for i >= 0 && i < len(t.rows) && !t.rows[i].sel {
			i += d
		}
		if i < 0 || i >= len(t.rows) {
			if d < 0 {
				t.top = 0 // bring the first heading back into view
			}
			break
		}
		t.cur = i
	}
	t.a.showPreview(t)
}

// fold opens or closes the group the cursor is in.
func (t *issueTab) fold(closed bool) {
	if t.cur >= len(t.rows) || t.narrowed() {
		return
	}
	r := t.rows[t.cur]
	switch t.kind {
	case kindBoard:
		i := t.cur
		for i > 0 && t.rows[i].is != nil {
			i--
		}
		id := t.rows[i].id
		t.closed[id] = closed
		t.cur = i
		t.rows[i].sel = true
		t.build()
		if !closed {
			if i := slices.IndexFunc(t.rows, func(r row) bool { return r.id == id }); i+1 < len(t.rows) && t.rows[i+1].is != nil {
				t.cur = i + 1
			}
		}
	case kindTree:
		if closed && (r.mark == "" || r.mark == "+") {
			t.toParent()
			return
		}
		if r.mark != "" {
			t.closed[r.id] = closed
		}
		t.build()
	}
	t.a.showPreview(t)
}

func (t *issueTab) toParent() {
	d := t.rows[t.cur].depth
	for i := t.cur - 1; i >= 0; i-- {
		if t.rows[i].depth < d {
			t.cur = i
			break
		}
	}
	t.a.showPreview(t)
}

func (t *issueTab) foldAll() {
	anyOpen := slices.ContainsFunc(t.rows, func(r row) bool { return r.mark == "-" })
	for _, r := range t.rows {
		if r.mark == "-" {
			t.closed[r.id] = true
		}
	}
	if !anyOpen {
		clear(t.closed)
	}
	// Closing hides children, so move up to a row that stays visible.
	for anyOpen && t.cur < len(t.rows) && t.rows[t.cur].depth > 0 {
		before := t.cur
		t.toParent()
		if t.cur == before {
			break
		}
	}
	t.build()
}

func (t *issueTab) key(ev *tcell.EventKey) bool {
	if t.filtering {
		t.filterKey(ev)
		return true
	}
	_, h := t.a.scr.Size()
	switch ev.Key() {
	case tcell.KeyDown, tcell.KeyCtrlN:
		t.move(1)
		return true
	case tcell.KeyUp, tcell.KeyCtrlP:
		t.move(-1)
		return true
	case tcell.KeyCtrlD:
		t.move(h / 3)
		return true
	case tcell.KeyCtrlU:
		t.move(-h / 3)
		return true
	case tcell.KeyEscape:
		if t.narrowed() {
			t.filter.set("")
			t.mine = false
			t.build()
			return true
		}
		return false
	case tcell.KeyEnter:
		if is := t.selected(); is != nil {
			t.a.openDetail(is.Key)
		} else if t.cur < len(t.rows) {
			t.fold(t.rows[t.cur].mark == "-")
		}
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
	case 'g':
		t.move(-len(t.rows))
	case 'G':
		t.move(len(t.rows))
	case '/':
		t.filtering = true
	case 'p':
		t.noPreview = !t.noPreview
		t.a.showPreview(t)
	case 'm':
		if t.a.me.AccountID == "" {
			t.a.warn("自分のアカウントを取得できていません")
			return true
		}
		t.mine = !t.mine
		t.build()
	case 'h', 'l':
		if t.kind == kindList {
			return true
		}
		t.fold(ev.Rune() == 'h')
	default:
		if t.kind == kindTree {
			switch ev.Rune() {
			case 'P':
				if t.cur < len(t.rows) {
					t.toParent()
				}
				return true
			case 'z':
				t.foldAll()
				return true
			case 'x':
				t.hideDone = !t.hideDone
				t.build()
				return true
			}
		}
		is := t.selected()
		if is == nil {
			return false
		}
		if t.kind == kindBoard && (ev.Rune() == 'H' || ev.Rune() == 'L') {
			d := 1
			if ev.Rune() == 'H' {
				d = -1
			}
			t.a.shiftColumn(is, d)
			return true
		}
		return t.a.issueKey(is.Key, ev.Rune())
	}
	return true
}

func (t *issueTab) filterKey(ev *tcell.EventKey) {
	switch ev.Key() {
	case tcell.KeyEnter:
		t.filtering = false
	case tcell.KeyEscape:
		t.filtering = false
		t.filter.set("")
		t.build()
	case tcell.KeyCtrlN, tcell.KeyDown:
		t.move(1)
	case tcell.KeyCtrlP, tcell.KeyUp:
		t.move(-1)
	default:
		if changed, _ := t.filter.key(ev); changed {
			t.build()
		}
	}
}

func (t *issueTab) hints() []string {
	if t.filtering {
		return []string{"Enter 確定", "Ctrl-n/p 選択", "Esc 解除"}
	}
	switch t.kind {
	case kindBoard:
		return []string{"j/k 移動", "H/L 列を移す", "t 状態", "a 担当", "c コメント", "Enter 詳細", "p プレビュー", "m 自分のみ", "/ 絞込", "? 他"}
	case kindTree:
		return []string{"j/k 移動", "h/l 閉じる/開く", "P 親へ", "z すべて開閉", "Enter 詳細", "t 状態", "x 完了を隠す", "/ 絞込", "? 他"}
	}
	return []string{"j/k 移動", "Enter 詳細", "t 状態", "a 担当", "c コメント", "f フィールド", "/ 絞込", ": JQL", "? 他"}
}

func (t *issueTab) status() (string, seg) {
	n := itoa(len(t.issues))
	if t.more {
		n += "+"
	}
	s := n + "件"
	switch t.kind {
	case kindBoard:
		open := 0
		for _, is := range t.issues {
			if t.a.onBoard(is) && !is.Fields.Status.Done() {
				open++
			}
		}
		n = itoa(open)
		if t.more {
			n += "+"
		}
		s = t.a.board.Name + "  " + n + "件"
	case kindTree:
		var c [3]int
		for _, is := range t.issues {
			switch {
			case is.Fields.Type.HierarchyLevel > 0:
				c[0]++
			case is.Fields.Type.Subtask:
				c[2]++
			default:
				c[1]++
			}
		}
		s = fmt.Sprintf("親 %d  タスク %d  サブタスク %d", c[0], c[1], c[2])
	}
	var tags []string
	if q := strings.TrimSpace(t.filter.String()); q != "" {
		tags = append(tags, "/"+q)
	}
	if t.mine {
		tags = append(tags, "自分のみ")
	}
	if t.hideDone {
		tags = append(tags, "完了を隠す")
	}
	if len(tags) > 0 {
		s += "  " + strings.Join(tags, " ")
	}
	return s, syncSeg(t.at, t.loading, t.offline)
}

func (t *issueTab) draw(top, bottom int) {
	a := t.a
	w, _ := a.scr.Size()
	if t.filtering {
		// The filter input sits right above the status line.
		bottom--
		n, all := 0, 0
		for _, is := range t.issues {
			if t.kind == kindBoard && !a.onBoard(is) {
				continue
			}
			all++
			if t.match(is) {
				n++
			}
		}
		bar := on(cSelect)
		a.drawLine(bottom, line{bg: cSelect, left: []seg{{bar.Foreground(cBlue).Bold(true), "/ "}},
			right: []seg{{bar.Foreground(cDim), fmt.Sprintf("%d/%d件", n, all)}}})
		a.drawEdit(&t.filter, 3, bottom, w-14, bar, true)
	}
	h := bottom - top
	ph := 0
	if !t.noPreview && !t.filtering && h >= 20 {
		ph = min(h*2/5, 18)
		if n := len(t.rows); n < h-ph {
			ph = min(h-max(n, h/3)-1, h*3/5)
		}
	}
	lh := h - ph
	if len(t.rows) == 0 || (len(t.issues) == 0 && t.kind == kindBoard && t.at.IsZero()) {
		msg := "課題がありません"
		switch {
		case t.err != nil:
			msg = reason(t.err)
		case t.loading:
			msg = "読み込み中"
		case t.narrowed():
			msg = "条件に合う課題がありません"
		}
		var ls []line
		for _, s := range wrap(msg, w-2) {
			ls = append(ls, text(base.Foreground(cDim), s))
		}
		a.drawLines(top, bottom, ls, cBase)
		return
	}
	t.top = scroll(t.top, t.cur, len(t.rows), lh)
	// Keep a heading visible when its first issue is selected.
	if t.cur == t.top && t.top > 0 && t.rows[t.top-1].is == nil {
		t.top--
	}
	kw := 0
	for _, r := range t.rows {
		if r.is != nil {
			kw = max(kw, width(r.is.Key))
		}
	}
	sw := 0
	if t.kind == kindTree {
		for _, is := range t.issues {
			sw = max(sw, width(is.Fields.Status.Name))
		}
		sw = min(sw, 10)
	}
	for y := range lh {
		i := t.top + y
		if i >= len(t.rows) {
			a.drawLine(top+y, line{bg: cBase})
			continue
		}
		t.drawRow(top+y, w, kw, sw, t.rows[i], i == t.cur && t.rows[i].sel)
	}
	if ph > 0 {
		a.drawPreview(t.selected(), top+lh, bottom)
	}
}

func (t *issueTab) drawRow(y, w, kw, sw int, r row, cur bool) {
	bg := cBase
	if r.is == nil || (t.kind == kindTree && r.depth == 0) {
		bg = cPanel
	}
	if cur {
		bg = cSelect
	}
	st, dim := on(bg), on(bg).Foreground(cDim)
	l := line{bg: bg}
	defer func() {
		t.a.drawLine(y, l)
		if cur {
			t.a.put(0, y, 1, st.Foreground(cBlue).Bold(true), ">")
		}
	}()
	if r.is == nil {
		ic := dim
		if r.warn {
			ic = on(bg).Foreground(cOrange).Bold(true)
		}
		l.left = []seg{{dim, r.mark + " "}, {st.Bold(true), r.title + "  "}, {ic, r.info}}
		l.right = []seg{{dim, r.right}}
		return
	}
	f := r.is.Fields
	wide := w >= 50
	if t.kind == kindTree {
		l.left = []seg{{dim, strings.Repeat("  ", r.depth) + pad(r.mark, 2) + r.is.Key + " "}, {st, f.Summary}}
		switch {
		case r.depth == 0:
			l.left[1].st = st.Bold(true)
			l.right = []seg{{dim, r.right}}
		case wide:
			l.right = []seg{{st.Foreground(statusColor(f.Status)), pad(f.Status.Name, sw) + " "}, {st, pad(shortName(f.Assignee), 6)}}
		default:
			l.right = []seg{{st.Foreground(statusColor(f.Status)), fit(f.Status.Name, sw)}}
		}
		return
	}
	p := prioSeg(f.Priority, bg)
	p.s = pad(p.s, 2) + " "
	l.left = []seg{{dim, pad(r.is.Key, kw) + " "}, p, {st, f.Summary}}
	if wide {
		l.right = []seg{{st, pad(shortName(f.Assignee), 6)}, {dim, padLeft(age(f.Updated.Time), 6)}}
	}
}

// listLayer shows a list of issues over the tabs: search results or the issues of a version.
type listLayer struct {
	a     *App
	t     *issueTab
	title string
	jql   bool // opened from the JQL prompt
}

func (l *listLayer) full() bool { return true }

func (l *listLayer) key(ev *tcell.EventKey) {
	if l.t.key(ev) {
		return
	}
	switch {
	case ev.Key() == tcell.KeyEscape || ev.Rune() == 'q':
		l.a.pop(l)
	case ev.Rune() == 'r':
		l.t.load(true)
	case ev.Rune() == ':':
		q := ""
		if l.jql {
			q = l.t.jql
		}
		l.a.openJQL(q)
	case ev.Rune() == '?':
		l.a.push(&helpLayer{a: l.a})
	}
}

func (l *listLayer) draw() {
	n := itoa(len(l.t.issues))
	if l.t.more {
		n += "+"
	}
	bar := on(cBar)
	l.a.drawLine(0, text(bar.Bold(true), l.title).with(seg{bar.Foreground(cDim), n + "件"}))
	bottom := l.a.drawFooter(l.t.status, l.t.hints())
	l.t.draw(1, bottom)
}
