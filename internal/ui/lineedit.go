package ui

import (
	"unicode"

	"github.com/gdamore/tcell/v2"
	"github.com/rivo/uniseg"
)

// lineEdit is a one-line text input. Ctrl-b is left alone because it is herdr's prefix key.
type lineEdit struct {
	r   []rune
	pos int
}

func newEdit(s string) lineEdit { r := []rune(s); return lineEdit{r, len(r)} }

func (e *lineEdit) String() string { return string(e.r) }
func (e *lineEdit) set(s string)   { *e = newEdit(s) }

func (e *lineEdit) insert(s string) {
	r := []rune(s)
	e.r = append(e.r[:e.pos:e.pos], append(r, e.r[e.pos:]...)...)
	e.pos += len(r)
}

func (e *lineEdit) cut(from, to int) {
	e.r = append(e.r[:from:from], e.r[to:]...)
	e.pos = from
}

// key handles an event and reports whether the text changed and whether the key was used.
func (e *lineEdit) key(ev *tcell.EventKey) (changed, used bool) {
	switch ev.Key() {
	case tcell.KeyRune:
		if ev.Modifiers()&tcell.ModAlt != 0 || unicode.IsControl(ev.Rune()) {
			return false, false
		}
		e.insert(string(ev.Rune()))
		return true, true
	case tcell.KeyBackspace, tcell.KeyBackspace2:
		if e.pos > 0 {
			e.cut(e.prev(), e.pos)
		}
		return true, true
	case tcell.KeyDelete, tcell.KeyCtrlD:
		if e.pos < len(e.r) {
			e.cut(e.pos, e.next())
		}
		return true, true
	case tcell.KeyCtrlU:
		e.cut(0, e.pos)
		return true, true
	case tcell.KeyCtrlK:
		e.cut(e.pos, len(e.r))
		return true, true
	case tcell.KeyCtrlW:
		i := e.pos
		for i > 0 && e.r[i-1] == ' ' {
			i--
		}
		for i > 0 && e.r[i-1] != ' ' {
			i--
		}
		e.cut(i, e.pos)
		return true, true
	case tcell.KeyLeft:
		e.pos = e.prev()
	case tcell.KeyRight, tcell.KeyCtrlF:
		e.pos = e.next()
	case tcell.KeyHome, tcell.KeyCtrlA:
		e.pos = 0
	case tcell.KeyEnd, tcell.KeyCtrlE:
		e.pos = len(e.r)
	default:
		return false, false
	}
	return false, true
}

func (e *lineEdit) prev() int {
	last := 0
	n := 0
	for g := uniseg.NewGraphemes(string(e.r[:e.pos])); g.Next(); {
		last = n
		n += len(g.Runes())
	}
	return last
}

func (e *lineEdit) next() int {
	g := uniseg.NewGraphemes(string(e.r[e.pos:]))
	if g.Next() {
		return e.pos + len(g.Runes())
	}
	return e.pos
}

// drawEdit draws the input at (x, y) in w cells and places the cursor.
func (a *App) drawEdit(e *lineEdit, x, y, w int, st tcell.Style, focus bool) {
	from := 0
	for width(string(e.r[from:e.pos])) >= w && from < e.pos {
		from++
	}
	s := head(clean(string(e.r[from:])), w)
	a.put(x, y, w, st, s)
	if focus {
		a.scr.ShowCursor(x+width(clean(string(e.r[from:e.pos]))), y)
	}
}
