package ui

import (
	"context"
	"slices"
	"time"

	"github.com/miya10kei/mkjira/internal/jira"
)

const (
	previewDelay = 150 * time.Millisecond
	previewKeep  = 40
)

type preview struct {
	updated  time.Time // the list's timestamp when this was requested
	is       *jira.Issue
	comments *jira.Comments
	err      error
}

// showPreview fetches the selected issue once the cursor has rested on it.
func (a *App) showPreview(t *issueTab) {
	is := t.selected()
	_, h := a.scr.Size()
	if is == nil || t.noPreview || h < 24 {
		return
	}
	// Tabs that are not on screen load their preview when they are opened.
	if len(a.layers) > 0 {
		if l, ok := a.layers[len(a.layers)-1].(*listLayer); !ok || l.t != t {
			return
		}
	} else if a.cur >= len(a.tabs) || a.tabs[a.cur] != tab(t) {
		return
	}
	key, updated := is.Key, is.Fields.Updated.Time
	if p := a.previews[key]; p != nil && p.err == nil && p.updated.Equal(updated) {
		return
	}
	call(a, func(context.Context) (struct{}, error) {
		time.Sleep(previewDelay)
		return struct{}{}, nil
	}, func(struct{}, error) {
		if s := t.selected(); s == nil || s.Key != key {
			return
		}
		if p := a.previews[key]; p != nil && p.err == nil && p.updated.Equal(updated) {
			return
		}
		p := &preview{updated: updated}
		if old := a.previews[key]; old != nil {
			p.is, p.comments = old.is, old.comments
		}
		a.keepPreview(key, p)
		call(a, func(ctx context.Context) (preview, error) {
			var n preview
			var err error
			if n.is, err = a.c.Issue(ctx, key, append([]string{"description"}, jira.ListFields...)); err != nil {
				return n, err
			}
			n.comments, err = a.c.Comments(ctx, key, 1)
			return n, err
		}, func(n preview, err error) {
			p.err = err
			if err == nil {
				p.is, p.comments = n.is, n.comments
			}
		})
	})
}

func (a *App) keepPreview(key string, p *preview) {
	a.previews[key] = p
	a.recent = slices.DeleteFunc(a.recent, func(k string) bool { return k == key })
	a.recent = append(a.recent, key)
	if len(a.recent) > previewKeep {
		delete(a.previews, a.recent[0])
		a.recent = a.recent[1:]
	}
}

func (a *App) drawPreview(is *jira.Issue, top, bottom int) {
	w, _ := a.scr.Size()
	st, dim := on(cPanel), on(cPanel).Foreground(cDim)
	if is == nil {
		a.drawLines(top, bottom, nil, cPanel)
		return
	}
	f := is.Fields
	ls := []line{{bg: cPanel, left: []seg{{st.Foreground(cBlue).Bold(true), is.Key + "  "}, {st.Bold(true), f.Summary}}}}
	info := line{bg: cPanel, left: []seg{{st, shortName(f.Assignee) + "  "}}}
	if m := prioSeg(f.Priority, cPanel); m.s != "" {
		info.left = append(info.left, seg{m.st, m.s + " "})
	}
	if f.Priority != nil {
		info.left = append(info.left, seg{st, f.Priority.Name + "  "})
	}
	if f.Parent != nil {
		info.left = append(info.left, seg{dim, "親 "}, seg{st, f.Parent.Key + " " + f.Parent.Fields.Summary})
	}
	ls = append(ls, info, line{bg: cPanel})

	p := a.previews[is.Key]
	room := bottom - top - len(ls)
	switch {
	case p == nil || (p.is == nil && p.err == nil):
		ls = append(ls, text(dim, "読み込み中"))
	case p.is == nil:
		ls = append(ls, text(dim, reason(p.err)))
	default:
		var talk []line
		if p.comments != nil && len(p.comments.Comments) > 0 {
			c := p.comments.Comments[0]
			talk = append(talk, line{bg: cPanel}, line{bg: cPanel, left: []seg{{st.Foreground(cBlue), shortName(&c.Author) + "  "},
				{dim, clock(c.Created.Time) + "  コメント " + itoa(p.comments.Total) + "件中の最新"}}})
			body := docLines(c.Body, w-2, cPanel)
			talk = append(talk, body[:min(len(body), 3)]...)
		}
		body := docLines(p.is.Fields.Description, w-2, cPanel)
		if len(body) == 0 {
			body = []line{text(dim, "説明なし")}
		}
		if n := max(1, room-len(talk)); len(body) > n {
			body = body[:n]
		}
		ls = append(append(ls, body...), talk...)
	}
	a.drawLines(top, bottom, ls, cPanel)
}
