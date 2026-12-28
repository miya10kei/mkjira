package ui

import (
	"context"
	"time"

	"github.com/gdamore/tcell/v2"

	"github.com/miya10kei/mkjira/internal/jira"
)

type detailLayer struct {
	a        *App
	key0     string
	d        *jira.Detail
	comments *jira.Comments
	err      error
	at       time.Time
	loading  bool
	top      int
	page     int // visible rows
	total    int
}

func (a *App) openDetail(key string) {
	l := &detailLayer{a: a, key0: key}
	a.push(l)
	l.load()
}

func (l *detailLayer) load() {
	type result struct {
		d *jira.Detail
		c *jira.Comments
	}
	l.loading = true
	call(l.a, func(ctx context.Context) (r result, err error) {
		if r.d, err = l.a.c.Detail(ctx, l.key0); err == nil {
			r.c, err = l.a.c.Comments(ctx, l.key0, 50)
		}
		return r, err
	}, func(r result, err error) {
		l.loading = false
		l.err = err
		if err != nil {
			l.a.fail(err)
			return
		}
		l.d, l.comments, l.at = r.d, r.c, time.Now()
		l.a.loadTypeFields(l.d, func() {})
	})
}

func (l *detailLayer) full() bool { return true }

func (l *detailLayer) key(ev *tcell.EventKey) {
	half := max(1, l.page/2)
	switch ev.Key() {
	case tcell.KeyEscape:
		l.a.pop(l)
		return
	case tcell.KeyDown, tcell.KeyCtrlN:
		l.top++
		return
	case tcell.KeyUp, tcell.KeyCtrlP:
		l.top--
		return
	case tcell.KeyCtrlD:
		l.top += half
		return
	case tcell.KeyCtrlU:
		l.top -= half
		return
	case tcell.KeyEnter:
		l.related()
		return
	}
	switch r := ev.Rune(); r {
	case 'q', 'h':
		l.a.pop(l)
	case 'j':
		l.top++
	case 'k':
		l.top--
	case 'g':
		l.top = 0
	case 'G':
		l.top = l.total
	case 'r':
		l.load()
	case '?':
		l.a.push(&helpLayer{a: l.a})
	default:
		if l.d == nil {
			return
		}
		// The loaded issue is recent enough to pick a field, and saves a request.
		switch r {
		case 'f':
			l.a.push(newFieldsLayer(l.a, l.d))
		case 'v':
			l.a.editField(l.d, "fixVersions")
		default:
			l.a.issueKey(l.key0, r)
		}
	}
}

// related lets the user jump to the parent, a subtask or a linked issue.
func (l *detailLayer) related() {
	if l.d == nil {
		return
	}
	p := &picker{a: l.a, title: "関連する課題を開く", ok: func(it []item) { l.a.openDetail(it[0].val.(string)) }}
	add := func(is *jira.Issue, note string) {
		p.items = append(p.items, item{label: is.Key + " " + is.Fields.Summary, note: note, val: is.Key})
	}
	f := l.d.Fields
	if f.Parent != nil {
		add(f.Parent, "親")
	}
	for _, s := range f.Subtasks {
		add(s, "サブタスク")
	}
	for _, k := range f.Links {
		if k.Inward != nil {
			add(k.Inward, k.Type.Inward)
		} else if k.Outward != nil {
			add(k.Outward, k.Type.Outward)
		}
	}
	if len(p.items) == 0 {
		l.a.say("関連する課題はありません")
		return
	}
	l.a.push(p)
}

type cell struct {
	label string
	value []seg
}

// grid lays out label and value pairs in two columns, giving long values a full row.
func grid(cells []cell, w int) []line {
	var out []line
	half := (w - 2) / 2
	lw := 6
	for _, c := range cells {
		lw = max(lw, min(width(c.label), 12))
	}
	size := func(c cell) (n int) {
		for _, s := range c.value {
			n += width(clean(s.s))
		}
		return max(lw, width(c.label)) + 2 + n
	}
	label := func(c cell) seg { return seg{base.Foreground(cDim), pad(c.label, max(lw, width(c.label))) + " "} }
	for i := 0; i < len(cells); i++ {
		c := cells[i]
		l := line{bg: cBase, left: append([]seg{label(c)}, c.value...)}
		if w >= 50 && size(c) <= half && i+1 < len(cells) && size(cells[i+1]) <= half {
			n := size(c) - 1
			l.left = append(l.left, seg{base, pad("", half-n)}, label(cells[i+1]))
			l.left = append(l.left, cells[i+1].value...)
			i++
		} else if size(c) > w-2 && len(c.value) == 1 {
			lab := max(lw, width(c.label)) + 1
			parts := wrap(c.value[0].s, max(8, w-2-lab))
			l.left = []seg{label(c), {c.value[0].st, parts[0]}}
			out = append(out, l)
			for _, p := range parts[1:] {
				out = append(out, line{bg: cBase, left: []seg{{base, pad("", lab)}, {c.value[0].st, p}}})
			}
			continue
		}
		out = append(out, l)
	}
	return out
}

func (l *detailLayer) lines(w int) []line {
	d, f := l.d, l.d.Fields
	dim := base.Foreground(cDim)
	one := func(s string) []seg {
		if s == "" {
			return []seg{{dim, "未入力"}}
		}
		return []seg{{base, s}}
	}
	who := func(u *jira.User) string {
		if u == nil {
			return ""
		}
		return u.DisplayName
	}
	var out []line
	for _, s := range wrap(f.Summary, w-2) {
		out = append(out, text(base.Bold(true), s))
	}
	out = append(out, line{bg: cBase})
	prio := one("")
	if f.Priority != nil {
		m := prioSeg(f.Priority, cBase)
		if m.s != "" {
			m.s += " "
		}
		prio = []seg{m, {base, f.Priority.Name}}
	}
	out = append(out, grid([]cell{
		{"状態", []seg{{base.Foreground(statusColor(f.Status)), f.Status.Name}}}, {"優先度", prio},
		{"担当", one(who(f.Assignee))}, {"報告", one(who(f.Reporter))},
		{"期限", one(f.DueDate)}, {"ラベル", one(fieldText(d.Raw["labels"]))},
	}, w)...)
	var more []cell
	if f.Parent != nil {
		more = append(more, cell{"親", one(f.Parent.Key + " " + f.Parent.Fields.Summary)})
	}
	for _, k := range f.Links {
		is, rel := k.Inward, k.Type.Inward
		if is == nil {
			is, rel = k.Outward, k.Type.Outward
		}
		if is != nil {
			more = append(more, cell{"リンク", one(is.Key + " " + rel)})
		}
	}
	for _, v := range f.FixVersions {
		s := v.Name
		if v.Released {
			s += " (リリース済み)"
		} else if v.ReleaseDate != "" {
			s += " (" + v.ReleaseDate + " 予定)"
		}
		more = append(more, cell{"修正版", one(s)})
	}
	out = append(out, grid(more, w)...)

	section := func(title, right string) {
		out = append(out, line{bg: cBase}, text(on(cPanel).Bold(true), title).with(seg{on(cPanel).Foreground(cDim), right}))
	}
	var short []cell
	var long []fieldView
	extra := extraFields(d, l.a.typeFields[l.a.typeKey(d)])
	for _, x := range extra {
		if jira.IsADF(x.raw) {
			long = append(long, x)
			continue
		}
		short = append(short, cell{x.name, one(fieldText(x.raw))})
	}
	if len(extra) > 0 {
		section(countLabel(len(extra), f.Type.Name+"のフィールド"), "")
		out = append(out, grid(short, w)...)
	}
	for _, x := range long {
		section(x.name, f.Type.Name+"のフィールド")
		out = append(out, docLines(x.raw, w-2, cBase)...)
	}
	section("説明", "")
	if body := docLines(f.Description, w-2, cBase); len(body) > 0 {
		out = append(out, body...)
	} else {
		out = append(out, text(dim, "未入力"))
	}
	if n := len(f.Subtasks); n > 0 {
		done := 0
		var ls []line
		for _, s := range f.Subtasks {
			mark, st := "[ ] ", base
			if s.Fields.Status.Done() {
				done++
				mark, st = "[x] ", base.Foreground(cGreen)
			}
			ls = append(ls, line{bg: cBase, left: []seg{{st, mark}, {dim, s.Key + " "}, {base, s.Fields.Summary}}})
		}
		section("サブタスク "+itoa(done)+"/"+itoa(n), "")
		out = append(out, ls...)
	}
	if c := l.comments; c != nil {
		right := ""
		if c.Total > len(c.Comments) {
			right = "新しい" + itoa(len(c.Comments)) + "件を表示"
		}
		section(countLabel(c.Total, "コメント"), right)
		for i := len(c.Comments) - 1; i >= 0; i-- {
			m := c.Comments[i]
			out = append(out, line{bg: cBase, left: []seg{{base.Foreground(cBlue), m.Author.DisplayName + "  "}, {dim, clock(m.Created.Time)}}})
			out = append(out, docLines(m.Body, w-2, cBase)...)
			out = append(out, line{bg: cBase})
		}
	}
	return out
}

func (l *detailLayer) draw() {
	a := l.a
	w, _ := a.scr.Size()
	bar := on(cBar)
	h := line{bg: cBar, left: []seg{{bar.Foreground(cBlue).Bold(true), l.key0}}}
	if l.d != nil {
		h.left = append(h.left, seg{bar.Foreground(cDim), "  " + l.d.Fields.Type.Name})
	}
	bottom := a.drawFooter(func() (string, seg) { return "c と e は $EDITOR で開く", syncSeg(l.at, l.loading, false) },
		[]string{"q 戻る", "t 状態", "a 担当", "f フィールド", "v 修正版", "c コメント", "e 本文編集", "Enter 関連", "o ブラウザ", "? 他"})
	l.page = bottom - 1
	if l.d == nil {
		msg := "読み込み中"
		if l.err != nil {
			msg = reason(l.err)
		}
		a.drawLine(0, h)
		a.drawLines(1, bottom, []line{text(base.Foreground(cDim), msg)}, cBase)
		return
	}
	ls := l.lines(w)
	l.total = len(ls)
	l.top = max(0, min(l.top, len(ls)-l.page))
	if len(ls) > l.page {
		h.right = []seg{{bar.Foreground(cDim), itoa(min(100, (l.top+l.page)*100/len(ls))) + "%"}}
	}
	a.drawLine(0, h)
	a.drawLines(1, bottom, ls[l.top:], cBase)
}
