package ui

import (
	"context"
	"encoding/json"
	"slices"
	"strings"

	"github.com/miya10kei/mkjira/internal/jira"
)

// issueKey runs a key that acts on one issue. It works the same in every view.
func (a *App) issueKey(key string, r rune) bool {
	switch r {
	case 't':
		a.chooseTransition(key)
	case 'a':
		a.chooseAssignee(key)
	case 'c':
		a.addComment(key)
	case 'f':
		a.withDetail(key, func(d *jira.Detail) { a.push(newFieldsLayer(a, d)) })
	case 'v':
		a.withDetail(key, func(d *jira.Detail) { a.editField(d, "fixVersions") })
	case 'e':
		a.withDetail(key, func(d *jira.Detail) { a.editField(d, "description") })
	case 'o':
		a.openBrowser(a.issueURL(key))
	case 'y':
		a.copy(a.issueURL(key), "URL")
	default:
		return false
	}
	return true
}

func (a *App) withDetail(key string, f func(*jira.Detail)) {
	a.say("読み込み中")
	depth := len(a.layers)
	call(a, func(ctx context.Context) (*jira.Detail, error) { return a.c.Detail(ctx, key) }, func(d *jira.Detail, err error) {
		if err != nil {
			a.fail(err)
			return
		}
		a.note = ""
		if len(a.layers) == depth { // the user has not moved on to something else
			f(d)
		}
	})
}

// changed reloads one issue after an edit and shows it everywhere it is listed.
func (a *App) changed(key, msg string) {
	a.say(msg)
	delete(a.previews, key)
	for _, l := range a.layers {
		if d, ok := l.(*detailLayer); ok && d.key0 == key {
			d.load()
		}
	}
	call(a, func(ctx context.Context) (*jira.Issue, error) { return a.c.Issue(ctx, key, jira.ListFields) }, func(is *jira.Issue, err error) {
		if err != nil {
			return // the edit itself worked; the next refresh shows it
		}
		a.c.Touch(is.ID)
		for _, t := range a.issueTabs() {
			if i := slices.IndexFunc(t.issues, func(o *jira.Issue) bool { return o.Key == key }); i >= 0 {
				t.issues[i] = is
				t.build()
			}
		}
	})
	for _, t := range a.tabs {
		if r, ok := t.(*releaseTab); ok {
			r.stale()
		}
	}
}

func (a *App) lookup(key string) *jira.Issue {
	for _, t := range a.issueTabs() {
		for _, is := range t.issues {
			if is.Key == key {
				return is
			}
		}
	}
	return nil
}

// column returns the board column of a status, or nil when the board does not show it.
func (a *App) column(statusID string) *jira.Column {
	if a.board != nil {
		for i := range a.board.ColumnConfig.Columns {
			if c := &a.board.ColumnConfig.Columns[i]; c.Has(statusID) {
				return c
			}
		}
	}
	return nil
}

// overLimit reports whether moving one more issue into c breaks its limit.
func (a *App) overLimit(c *jira.Column, from *jira.Column) (string, bool) {
	if c == nil || c.Max == 0 || !a.limited() || c == from || len(a.tabs) == 0 {
		return "", false
	}
	n := 0
	for _, is := range a.tabs[0].(*issueTab).issues {
		if c.Has(is.Fields.Status.ID) && a.counts(is) {
			n++
		}
	}
	count := itoa(n) + "/" + itoa(c.Max)
	return count, n+1 > c.Max
}

func (a *App) chooseTransition(key string) {
	a.say("移動先を取得中")
	depth := len(a.layers)
	call(a, func(ctx context.Context) ([]jira.Transition, error) { return a.c.Transitions(ctx, key) }, func(ts []jira.Transition, err error) {
		if err != nil {
			a.fail(err)
			return
		}
		a.note = ""
		if len(a.layers) == depth {
			a.pickTransition(key, ts)
		}
	})
}

func (a *App) pickTransition(key string, ts []jira.Transition) {
	if len(ts) == 0 {
		a.warn(key + " から移せる状態がありません")
		return
	}
	title := key + " を移動"
	var from *jira.Column
	if is := a.lookup(key); is != nil {
		title += "  " + is.Fields.Status.Name + " から"
		from = a.column(is.Fields.Status.ID)
	}
	p := &picker{a: a, title: title, ok: func(it []item) { a.transition(key, it[0].val.(jira.Transition)) }}
	same := map[string]int{}
	for _, t := range ts {
		same[t.To.Name]++
	}
	for _, t := range ts {
		it := item{label: t.To.Name, val: t}
		if same[t.To.Name] > 1 {
			it.label += " (" + t.Name + ")"
		}
		c := a.column(t.To.ID)
		count, over := a.overLimit(c, from)
		var need []string
		for _, m := range t.Fields {
			if m.Required && !m.HasDefault {
				need = append(need, m.Name)
			}
		}
		slices.Sort(need)
		switch {
		case over:
			it.note, it.warn = count+"  移すと上限を超えます", true
		case len(need) > 0:
			it.note = strings.Join(need, "、") + "の入力が必要"
		case c != nil && c.Name != t.To.Name:
			it.note = c.Name + "の列"
		case c == nil:
			it.note = "ボードに表示されない状態"
		default:
			it.note = count
		}
		p.items = append(p.items, it)
	}
	a.push(p)
}

// shiftColumn moves an issue to the neighbouring column.
func (a *App) shiftColumn(is *jira.Issue, d int) {
	cols := a.board.ColumnConfig.Columns
	i := slices.IndexFunc(cols, func(c jira.Column) bool { return c.Has(is.Fields.Status.ID) }) + d
	if i < 0 || i >= len(cols) {
		return
	}
	to := cols[i]
	a.say("移動先を取得中")
	call(a, func(ctx context.Context) ([]jira.Transition, error) { return a.c.Transitions(ctx, is.Key) }, func(ts []jira.Transition, err error) {
		if err != nil {
			a.fail(err)
			return
		}
		if len(a.layers) > 0 {
			return
		}
		a.note = ""
		ts = slices.DeleteFunc(ts, func(t jira.Transition) bool { return !to.Has(t.To.ID) })
		count, over := a.overLimit(&cols[i], nil)
		switch {
		case len(ts) == 0:
			a.warn("「" + to.Name + "」の列へ直接移せる遷移がありません")
		case len(ts) > 1:
			a.pickTransition(is.Key, ts)
		case over:
			a.confirm("「"+to.Name+"」は "+count+"。上限を超えて移しますか", "移す", func() { a.transition(is.Key, ts[0]) })
		default:
			a.transition(is.Key, ts[0])
		}
	})
}

// transition asks for the fields the transition requires and then performs it.
func (a *App) transition(key string, t jira.Transition) {
	var need []jira.FieldMeta
	for _, m := range t.Fields {
		if m.Required && !m.HasDefault {
			need = append(need, m)
		}
	}
	slices.SortFunc(need, func(x, y jira.FieldMeta) int { return strings.Compare(x.Name, y.Name) })
	run := func(vals map[string]any) {
		a.say("移動中")
		a.do(func(ctx context.Context) error { return a.c.Transition(ctx, key, t.ID, vals) }, func() {
			a.changed(key, key+" を「"+t.To.Name+"」に移しました")
		})
	}
	if len(need) == 0 {
		run(nil)
		return
	}
	a.withDetail(key, func(d *jira.Detail) {
		// Fields that already have a value do not need to be asked for again.
		need = slices.DeleteFunc(need, func(m jira.FieldMeta) bool { return !jira.IsNull(d.Raw[m.ID]) })
		vals := map[string]any{}
		var ask func(i int)
		ask = func(i int) {
			if i == len(need) {
				run(vals)
				return
			}
			m := need[i]
			if fieldKind(m) == inReadonly {
				a.warn("「" + m.Name + "」の入力が必要ですが、ここでは入力できません。o でブラウザを開いてください")
				return
			}
			a.input(key, m, nil, true, func(v any) {
				vals[m.ID] = v
				ask(i + 1)
			})
		}
		ask(0)
	})
}

func userItems(us []jira.User) (out []item) {
	for _, u := range us {
		out = append(out, item{label: u.DisplayName, val: u.AccountID})
	}
	return out
}

func (a *App) chooseAssignee(key string) {
	p := &picker{a: a, title: key + " の担当", fixed: []item{{label: "(未割当)", val: ""}},
		search: func(ctx context.Context, q string) ([]item, error) {
			us, err := a.c.AssignableUsers(ctx, key, q)
			return userItems(us), err
		},
		ok: func(it []item) {
			id, name := it[0].val.(string), it[0].label
			a.do(func(ctx context.Context) error { return a.c.Assign(ctx, key, id) }, func() {
				a.changed(key, key+" の担当を "+name+" にしました")
			})
		}}
	if a.me.AccountID != "" {
		p.fixed = slices.Insert(p.fixed, 0, item{label: a.me.DisplayName, note: "自分", val: a.me.AccountID})
	}
	a.push(p)
	p.query(0)
}

const commentHint = "\n<!-- " + "この行より上にコメントを書いて保存すると投稿します。空のままなら投稿しません -->\n"

func (a *App) addComment(key string) {
	out, ok := a.editor(commentHint)
	if !ok {
		if !a.noteBad {
			a.say("コメントを取り消しました")
		}
		return
	}
	body, _, _ := strings.Cut(out, strings.TrimSpace(commentHint))
	body = strings.TrimSpace(body)
	if body == "" {
		a.say("コメントを取り消しました")
		return
	}
	a.say("投稿中")
	doc := jira.FromMarkdown(body)
	call(a, func(ctx context.Context) (struct{}, error) { return struct{}{}, a.c.AddComment(ctx, key, doc) }, func(_ struct{}, err error) {
		if err != nil {
			a.keepDraft(body, err)
			return
		}
		a.changed(key, key+" にコメントしました")
	})
}

// editDoc edits a rich text field in $EDITOR.
func (a *App) editDoc(d *jira.Detail, m jira.FieldMeta) {
	md, ok := jira.ToMarkdown(d.Raw[m.ID])
	if !ok {
		a.warn("「" + m.Name + "」には表や画像など、ここで編集すると失われる書式があります。o でブラウザを開いてください")
		return
	}
	out, ok := a.editor(md)
	if !ok {
		if !a.noteBad {
			a.say("変更はありません")
		}
		return
	}
	var val any
	if strings.TrimSpace(out) != "" {
		val = jira.FromMarkdown(out)
	}
	key, before := d.Key, append(json.RawMessage(nil), d.Raw[m.ID]...)
	a.say("保存中")
	call(a, func(ctx context.Context) (string, error) {
		// Someone may have edited the text while the editor was open.
		now, err := a.c.Detail(ctx, key)
		if err != nil {
			return "", err
		}
		if !sameJSON(now.Raw[m.ID], before) {
			return "編集中に、ほかの人が「" + m.Name + "」を変更しました。上書きしていません", nil
		}
		return "", a.c.EditIssue(ctx, key, map[string]any{m.ID: val})
	}, func(conflict string, err error) {
		switch {
		case err != nil:
			a.keepDraft(out, err)
		case conflict != "":
			a.keepDraft(out, &jiraConflict{conflict})
		default:
			a.changed(key, "「"+m.Name+"」を保存しました")
		}
	})
}

type jiraConflict struct{ msg string }

func (e *jiraConflict) Error() string { return e.msg }

func sameJSON(x, y json.RawMessage) bool {
	norm := func(r json.RawMessage) string {
		var v any
		if json.Unmarshal(r, &v) != nil {
			return ""
		}
		b, _ := json.Marshal(v)
		return string(b)
	}
	return norm(x) == norm(y)
}
