package ui

import (
	"strings"
	"time"
	"unicode"

	"github.com/gdamore/tcell/v2"
	"github.com/rivo/uniseg"

	"github.com/miya10kei/mkjira/internal/jira"
)

var (
	cBase   = tcell.NewHexColor(0x1b1e2b)
	cPanel  = tcell.NewHexColor(0x232738)
	cBar    = tcell.NewHexColor(0x2b3045)
	cSelect = tcell.NewHexColor(0x364064)
	cText   = tcell.NewHexColor(0xdde1ee)
	cSoft   = tcell.NewHexColor(0xc3c8d8)
	cDim    = tcell.NewHexColor(0x9aa1ba)
	cBlue   = tcell.NewHexColor(0x8fb8ff)
	cGreen  = tcell.NewHexColor(0x7fd1a8)
	cOrange = tcell.NewHexColor(0xffb366)

	base = tcell.StyleDefault.Background(cBase).Foreground(cText)
)

func on(bg tcell.Color) tcell.Style { return tcell.StyleDefault.Background(bg).Foreground(cText) }

func width(s string) int { return uniseg.StringWidth(s) }

// clean drops control characters, so that text from Jira cannot send terminal commands.
func clean(s string) string {
	return strings.Map(func(r rune) rune {
		switch {
		case r == '\t' || r == '\n':
			return ' '
		case unicode.IsControl(r):
			return -1
		}
		return r
	}, s)
}

// fit cuts s to w cells, ending with "~" when something was cut.
func fit(s string, w int) string {
	s = clean(s)
	if w <= 0 {
		return ""
	}
	if width(s) <= w {
		return s
	}
	return head(s, w-1) + "~"
}

func head(s string, w int) string {
	n, used := 0, 0
	for g := uniseg.NewGraphemes(s); g.Next(); {
		if used += g.Width(); used > w {
			break
		}
		_, n = g.Positions()
	}
	return s[:n]
}

func pad(s string, w int) string {
	s = fit(s, w)
	return s + strings.Repeat(" ", max(0, w-width(s)))
}

func padLeft(s string, w int) string {
	s = fit(s, w)
	return strings.Repeat(" ", max(0, w-width(s))) + s
}

// wrap breaks s into lines of at most w cells, following the Unicode line breaking rules
// (which keep Japanese punctuation off the start of a line).
func wrap(s string, w int) []string {
	s = clean(s)
	if w < 2 || width(s) <= w {
		return []string{s}
	}
	var out []string
	cur := ""
	state := -1
	for s != "" {
		var seg string
		seg, s, _, state = uniseg.FirstLineSegmentInString(s, state)
		if width(cur)+width(strings.TrimRight(seg, " ")) > w && cur != "" {
			out = append(out, strings.TrimRight(cur, " "))
			cur = ""
		}
		cur += seg
		for width(strings.TrimRight(cur, " ")) > w { // a single long word, such as a URL
			h := head(cur, w)
			if h == "" {
				break
			}
			out, cur = append(out, h), cur[len(h):]
		}
	}
	return append(out, strings.TrimRight(cur, " "))
}

type seg struct {
	st tcell.Style
	s  string
}

// line is one row of styled text; right is aligned to the right edge.
type line struct {
	bg    tcell.Color
	left  []seg
	right []seg
}

func text(st tcell.Style, s string) line {
	_, bg, _ := st.Decompose()
	return line{bg: bg, left: []seg{{st, s}}}
}

func (l line) with(right ...seg) line { l.right = right; return l }

func (a *App) put(x, y, maxW int, st tcell.Style, s string) int {
	s = fit(s, maxW)
	start := x
	for s != "" {
		var n int
		if s, n = a.scr.Put(x, y, s, st); n == 0 {
			break
		}
		x += n
	}
	return x - start
}

func (a *App) drawLine(y int, l line) {
	w, h := a.scr.Size()
	if y < 0 || y >= h {
		return
	}
	for x := 0; x < w; x++ {
		a.scr.SetContent(x, y, ' ', nil, on(l.bg))
	}
	rw := 0
	for _, s := range l.right {
		rw += width(clean(s.s))
	}
	edge := w - 1
	if rw > 0 && rw < w-2 {
		x := w - 1 - rw
		edge = x - 1
		for _, s := range l.right {
			x += a.put(x, y, w-x, s.st, s.s)
		}
	}
	x := 1
	for _, s := range l.left {
		if x >= edge {
			break
		}
		x += a.put(x, y, edge-x, s.st, s.s)
	}
}

// drawLines fills rows [top, bottom) and leaves unused rows in the given background.
func (a *App) drawLines(top, bottom int, ls []line, bg tcell.Color) {
	for y := top; y < bottom; y++ {
		if i := y - top; i < len(ls) {
			a.drawLine(y, ls[i])
		} else {
			a.drawLine(y, line{bg: bg})
		}
	}
}

func docLines(raw []byte, w int, bg tcell.Color) []line {
	var out []line
	for _, l := range jira.Render(raw) {
		st := on(bg)
		switch l.Kind {
		case jira.LineHeading:
			st = st.Bold(true)
		case jira.LineCode:
			st = st.Foreground(cSoft).Background(cBar)
		case jira.LineQuote:
			st = st.Foreground(cDim)
		}
		prefix := l.Prefix
		for _, t := range wrap(l.Text, max(4, w-width(prefix))) {
			out = append(out, line{bg: bg, left: []seg{{on(bg).Foreground(cDim), prefix}, {st, t}}})
			prefix = strings.Repeat(" ", width(prefix))
		}
	}
	return out
}

func statusColor(s jira.Status) tcell.Color {
	switch s.Category.Key {
	case "done":
		return cGreen
	case "indeterminate":
		return cBlue
	}
	return cSoft
}

func prioMark(p *jira.Named) string {
	if p == nil {
		return ""
	}
	switch p.Name {
	case "Highest", "最高", "Critical", "Blocker":
		return "!!"
	case "High", "高":
		return "!"
	case "Low", "Lowest", "低", "最低":
		return "-"
	}
	return ""
}

func prioSeg(p *jira.Named, bg tcell.Color) seg {
	m := prioMark(p)
	st := on(bg).Foreground(cOrange).Bold(true)
	if m == "-" {
		st = on(bg).Foreground(cDim).Bold(true)
	}
	return seg{st, m}
}

// shortName keeps the first part of a name: "佐藤 健" -> "佐藤".
func shortName(u *jira.User) string {
	if u == nil {
		return "--"
	}
	if n, _, ok := strings.Cut(strings.ReplaceAll(u.DisplayName, "　", " "), " "); ok && n != "" {
		return n
	}
	return u.DisplayName
}

func days(from, to time.Time) int {
	d := func(t time.Time) time.Time {
		t = t.Local()
		return time.Date(t.Year(), t.Month(), t.Day(), 0, 0, 0, 0, time.UTC)
	}
	return int(d(to).Sub(d(from)).Hours() / 24)
}

func age(t time.Time) string {
	if t.IsZero() {
		return ""
	}
	now := time.Now()
	switch d := now.Sub(t); {
	case d < time.Minute:
		return "今"
	case d < time.Hour:
		return itoa(int(d.Minutes())) + "分"
	case days(t, now) == 0:
		return itoa(int(d.Hours())) + "時間"
	}
	switch n := days(t, now); {
	case n == 1:
		return "昨日"
	case n < 7:
		return itoa(n) + "日"
	case n < 35:
		return itoa(n/7) + "週"
	case n < 365:
		return itoa(n/30) + "月"
	default:
		return itoa(n/365) + "年"
	}
}

func clock(t time.Time) string {
	t = t.Local()
	switch days(t, time.Now()) {
	case 0:
		return "今日 " + t.Format("15:04")
	case 1:
		return "昨日 " + t.Format("15:04")
	}
	return t.Format("2006-01-02 15:04")
}

// scroll returns the first visible row so that cur stays in view.
func scroll(top, cur, n, h int) int {
	if h <= 0 {
		return 0
	}
	if cur < top {
		top = cur
	}
	if cur >= top+h {
		top = cur - h + 1
	}
	return max(0, min(top, n-h))
}
