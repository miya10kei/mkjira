package ui

import (
	"context"
	"strings"
	"time"

	"github.com/gdamore/tcell/v2"
)

type item struct {
	label string
	note  string
	warn  bool
	val   any
	sel   bool
}

// picker is the one selection panel used for every choice.
type picker struct {
	a     *App
	title string
	right string
	items []item
	multi bool
	ok    func([]item)

	// search asks Jira instead of filtering items; fixed items stay on top.
	search func(context.Context, string) ([]item, error)
	fixed  []item

	in      lineEdit
	cur     int
	top     int
	seq     int
	loading bool
}

func (p *picker) full() bool { return false }

func (p *picker) shown() []*item {
	q := strings.ToLower(p.in.String())
	var out []*item
	if p.search != nil {
		for i := range p.fixed {
			if strings.Contains(strings.ToLower(p.fixed[i].label), q) {
				out = append(out, &p.fixed[i])
			}
		}
		q = ""
	}
	for i := range p.items {
		if strings.Contains(strings.ToLower(p.items[i].label), q) {
			out = append(out, &p.items[i])
		}
	}
	return out
}

// query searches after a short pause, so that typing a name sends one request.
func (p *picker) query(wait time.Duration) {
	p.seq++
	seq, q := p.seq, p.in.String()
	p.loading = true
	call(p.a, func(ctx context.Context) ([]item, error) {
		time.Sleep(wait)
		return nil, nil
	}, func([]item, error) {
		if seq != p.seq {
			return
		}
		call(p.a, func(ctx context.Context) ([]item, error) { return p.search(ctx, q) }, func(it []item, err error) {
			if seq != p.seq {
				return
			}
			p.loading = false
			if err != nil {
				p.a.fail(err)
				return
			}
			p.items = it
			p.cur = min(p.cur, max(0, len(p.shown())-1))
		})
	})
}

func (p *picker) key(ev *tcell.EventKey) {
	list := p.shown()
	switch ev.Key() {
	case tcell.KeyEscape:
		p.a.pop(p)
		return
	case tcell.KeyCtrlN, tcell.KeyDown:
		p.cur = min(p.cur+1, max(0, len(list)-1))
		return
	case tcell.KeyCtrlP, tcell.KeyUp:
		p.cur = max(0, p.cur-1)
		return
	case tcell.KeyTab:
		if p.multi && p.cur < len(list) {
			list[p.cur].sel = !list[p.cur].sel
		}
		return
	case tcell.KeyEnter:
		if p.multi {
			var out []item
			for _, it := range p.items {
				if it.sel {
					out = append(out, it)
				}
			}
			p.a.pop(p)
			p.ok(out)
		} else if p.cur < len(list) {
			it := *list[p.cur]
			p.a.pop(p)
			p.ok([]item{it})
		}
		return
	}
	if changed, _ := p.in.key(ev); changed {
		p.cur = 0
		if p.search != nil {
			p.query(250 * time.Millisecond)
		}
	}
}

func (p *picker) draw() {
	w, h := p.a.scr.Size()
	list := p.shown()
	rows := max(1, min(len(list), max(3, h/2-4)))
	if p.multi {
		rows = max(1, min(len(list), max(3, h/2-4)))
	}
	top := h - rows - 3
	right := p.right
	if right == "" {
		right = itoa(len(list)) + "件"
	}
	if p.loading {
		right = "検索中"
	}
	if p.a.note != "" {
		right = ""
	}
	bar := on(cBar)
	p.a.drawLine(top, text(bar.Bold(true), p.title).with(seg{bar.Foreground(cDim), right}))
	if p.a.note != "" {
		p.a.drawLine(top, text(bar.Foreground(cOrange), p.a.note))
	}
	p.a.drawLine(top+1, line{bg: cBar, left: []seg{{bar.Foreground(cBlue).Bold(true), "> "}}})
	if len(p.in.r) == 0 {
		p.a.put(4, top+1, w-5, bar.Foreground(cDim), "入力で絞り込み")
	}
	p.a.drawEdit(&p.in, 3, top+1, w-4, bar, true)
	p.top = scroll(p.top, p.cur, len(list), rows)
	for r := range rows {
		i := p.top + r
		if i >= len(list) {
			p.a.drawLine(top+2+r, text(bar.Foreground(cDim), "  該当なし"))
			continue
		}
		it := list[i]
		bg := cBar
		mark := "  "
		if i == p.cur {
			bg, mark = cSelect, "> "
		}
		if p.multi {
			if it.sel {
				mark += "[x] "
			} else {
				mark += "[ ] "
			}
		}
		nc := cDim
		if it.warn {
			nc = cOrange
		}
		note := fit(it.note, w/2)
		p.a.drawLine(top+2+r, line{bg: bg, left: []seg{{on(bg).Foreground(cBlue).Bold(true), mark}, {on(bg), it.label}},
			right: []seg{{on(bg).Foreground(nc), note}}})
	}
	hints := []string{"Ctrl-n/p 選択", "Enter 確定", "Esc 取消"}
	if p.multi {
		hints = []string{"Ctrl-n/p 選択", "Tab 印", "Enter 確定", "Esc 取消"}
	}
	p.a.drawHints(h-1, 1, hints)
}

func (a *App) confirm(question, yes string, ok func()) {
	a.push(&picker{a: a, title: question, right: " ", items: []item{{label: yes, val: true}, {label: "やめる", val: false}},
		ok: func(it []item) {
			if it[0].val.(bool) {
				ok()
			}
		}})
}

// form is a panel with one or more text inputs.
type form struct {
	a      *App
	title  string
	right  string
	labels []string
	in     []lineEdit
	focus  int
	check  func([]string) string // returns a message when the values cannot be used
	ok     func([]string)
	bad    string
}

func (f *form) full() bool { return false }

func (f *form) key(ev *tcell.EventKey) {
	n := len(f.in)
	switch ev.Key() {
	case tcell.KeyEscape:
		f.a.pop(f)
	case tcell.KeyTab, tcell.KeyDown, tcell.KeyCtrlN:
		f.focus = (f.focus + 1) % n
	case tcell.KeyBacktab, tcell.KeyUp, tcell.KeyCtrlP:
		f.focus = (f.focus + n - 1) % n
	case tcell.KeyEnter:
		vals := make([]string, n)
		for i := range f.in {
			vals[i] = strings.TrimSpace(f.in[i].String())
		}
		if f.check != nil {
			if f.bad = f.check(vals); f.bad != "" {
				return
			}
		}
		f.a.pop(f)
		f.ok(vals)
	default:
		f.in[f.focus].key(ev)
		f.bad = ""
	}
}

func (f *form) draw() {
	w, h := f.a.scr.Size()
	top := h - len(f.in) - 2
	bar := on(cBar)
	f.a.drawLine(top, text(bar.Bold(true), f.title).with(seg{bar.Foreground(cDim), f.right}))
	if f.bad != "" {
		f.a.drawLine(top, text(bar.Foreground(cOrange), f.bad))
	}
	lw := 0
	for _, l := range f.labels {
		lw = max(lw, width(l))
	}
	for i := range f.in {
		mark := "  "
		if i == f.focus {
			mark = "> "
		}
		x := 3
		f.a.drawLine(top+1+i, line{bg: cBar, left: []seg{{bar.Foreground(cBlue).Bold(true), mark}, {bar.Foreground(cDim), f.labels[i]}}})
		if lw > 0 {
			x += lw + 2
		}
		if i != f.focus {
			f.a.drawEdit(&f.in[i], x, top+1+i, w-x-1, bar, false)
		}
	}
	x := 3
	if lw > 0 {
		x += lw + 2
	}
	f.a.drawEdit(&f.in[f.focus], x, top+1+f.focus, w-x-1, bar, true)
	hints := []string{"Enter 確定", "Esc 取消"}
	if len(f.in) > 1 {
		hints = []string{"Tab 項目移動", "Enter 確定", "Esc 取消"}
	}
	f.a.drawHints(h-1, 1, hints)
}

func validDate(s string) bool {
	_, err := time.Parse("2006-01-02", s)
	return s == "" || err == nil
}

type helpLayer struct {
	a   *App
	top int
}

var helpText = [][2]string{
	{"全体", ""},
	{"1-9 / Tab", "タブを切り替える"},
	{"j/k  g/G  Ctrl-d/u", "移動"},
	{"r", "更新"},
	{"/", "取得済みの課題を絞り込む"},
	{":", "JQLで検索する"},
	{"B", "ボードを選び直す"},
	{"X", "追加したタブを閉じる"},
	{"q", "戻る / 終了"},
	{"課題", ""},
	{"Enter", "詳細を開く"},
	{"t", "状態を変える"},
	{"a", "担当を変える"},
	{"f", "フィールドを編集する"},
	{"v", "修正バージョンを選ぶ"},
	{"c", "コメントを書く ($EDITOR)"},
	{"e", "本文を編集する ($EDITOR)"},
	{"o / y", "ブラウザで開く / URLをコピー"},
	{"ボード", ""},
	{"H/L", "隣の列へ移す"},
	{"h/l", "列を閉じる / 開く"},
	{"m", "自分の課題だけ表示"},
	{"p", "プレビューの表示を切り替える"},
	{"ツリー", ""},
	{"h/l", "閉じる / 開く"},
	{"P", "親へ移動"},
	{"z", "すべて開閉"},
	{"x", "完了した課題を隠す"},
	{"リリース", ""},
	{"Enter", "課題一覧を開く"},
	{"R", "リリースする"},
	{"n / e", "新規作成 / 編集"},
	{"y", "リリースノートをコピー"},
	{"詳細", ""},
	{"Enter", "親、サブタスク、リンク先を開く"},
}

func (l *helpLayer) full() bool { return true }

func (l *helpLayer) key(ev *tcell.EventKey) {
	switch {
	case ev.Rune() == 'j' || ev.Key() == tcell.KeyDown:
		l.top++
	case ev.Rune() == 'k' || ev.Key() == tcell.KeyUp:
		l.top = max(0, l.top-1)
	case ev.Key() == tcell.KeyCtrlD:
		l.top += 10
	case ev.Key() == tcell.KeyCtrlU:
		l.top = max(0, l.top-10)
	default:
		l.a.pop(l)
	}
}

func (l *helpLayer) draw() {
	_, h := l.a.scr.Size()
	l.a.drawLine(0, text(on(cBar).Bold(true), "キー操作"))
	var ls []line
	for _, t := range helpText {
		if t[1] == "" {
			ls = append(ls, text(on(cPanel).Bold(true), t[0]))
			continue
		}
		ls = append(ls, line{bg: cBase, left: []seg{{base.Foreground(cBlue), pad(t[0], 20)}, {base, t[1]}}})
	}
	l.top = max(0, min(l.top, len(ls)-(h-2)))
	l.a.drawLines(1, h-1, ls[l.top:], cBase)
	l.a.drawHints(h-1, 1, []string{"j/k スクロール", "q 戻る"})
}
