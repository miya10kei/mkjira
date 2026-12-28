package ui

import (
	"context"
	"encoding/json"
	"fmt"
	"slices"
	"strconv"
	"strings"

	"github.com/gdamore/tcell/v2"

	"github.com/miya10kei/mkjira/internal/jira"
)

type inputKind int

const (
	inReadonly inputKind = iota
	inPick
	inMulti
	inUser
	inLabels
	inText
	inNumber
	inDate
	inDoc
)

var inputNames = map[inputKind]string{inReadonly: "o で開く", inPick: "選択", inMulti: "複数選択", inUser: "ユーザー",
	inLabels: "複数", inText: "文字", inNumber: "数値", inDate: "日付", inDoc: "$EDITOR"}

// fieldKind decides how a field is edited. Anything unknown is only displayed.
func fieldKind(m jira.FieldMeta) inputKind {
	s := m.Schema
	switch {
	case s.System == "description" || s.System == "environment" || s.CustomType() == "textarea":
		return inDoc
	case s.Type == "array" && s.Items == "string" && !m.HasAllowed:
		return inLabels
	case s.Type == "array" && m.HasAllowed && (s.Items == "option" || s.Items == "version" || s.Items == "component"):
		return inMulti
	case s.Type == "user":
		return inUser
	case s.Type == "string" && !m.HasAllowed:
		return inText
	case s.Type == "number":
		return inNumber
	case s.Type == "date":
		return inDate
	case m.HasAllowed && slices.Contains([]string{"option", "priority", "resolution", "version", "securitylevel"}, s.Type):
		return inPick
	}
	return inReadonly
}

// fieldText formats any field value for display.
func fieldText(raw json.RawMessage) string {
	if jira.IsNull(raw) {
		return ""
	}
	if jira.IsADF(raw) {
		var out []string
		for _, l := range jira.Render(raw) {
			out = append(out, l.Prefix+l.Text)
		}
		return strings.Join(out, " ")
	}
	var v any
	if json.Unmarshal(raw, &v) != nil {
		return ""
	}
	return valueText(v)
}

func valueText(v any) string {
	switch v := v.(type) {
	case string:
		if t, err := jira.ParseTime(v); err == nil {
			return t.Local().Format("2006-01-02 15:04")
		}
		return v
	case float64:
		return strconv.FormatFloat(v, 'f', -1, 64)
	case bool:
		if v {
			return "はい"
		}
		return "いいえ"
	case []any:
		var out []string
		for _, e := range v {
			if t := valueText(e); t != "" {
				out = append(out, t)
			}
		}
		return strings.Join(out, ", ")
	case map[string]any:
		for _, k := range []string{"displayName", "value", "name", "title", "key"} {
			if s, ok := v[k].(string); ok && s != "" {
				if c, ok := v["child"].(map[string]any); ok {
					s += " / " + valueText(c)
				}
				return s
			}
		}
		return "(表示できない形式)"
	}
	return ""
}

func rawIDs(raw json.RawMessage) (ids []string) {
	type ref struct {
		ID string `json:"id"`
	}
	var many []ref
	if json.Unmarshal(raw, &many) == nil {
		for _, r := range many {
			ids = append(ids, r.ID)
		}
		return ids
	}
	var one ref
	if json.Unmarshal(raw, &one) == nil && one.ID != "" {
		ids = append(ids, one.ID)
	}
	return ids
}

// input asks for a value of the right kind. ok receives it in the form the Jira API expects.
func (a *App) input(key string, m jira.FieldMeta, raw json.RawMessage, required bool, ok func(any)) {
	kind := fieldKind(m)
	required = required || m.Required
	ask := func(initial, hint string, conv func(string) (any, string)) {
		f := &form{a: a, title: m.Name, right: hint, labels: []string{""}, in: []lineEdit{newEdit(initial)}}
		f.check = func(v []string) string {
			if v[0] == "" {
				if required {
					return "「" + m.Name + "」は必須です"
				}
				return ""
			}
			_, bad := conv(v[0])
			return bad
		}
		f.ok = func(v []string) {
			if v[0] == "" {
				ok(nil)
				return
			}
			val, _ := conv(v[0])
			ok(val)
		}
		a.push(f)
	}
	switch kind {
	case inPick:
		p := &picker{a: a, title: m.Name, ok: func(it []item) {
			if it[0].val == nil {
				ok(nil)
				return
			}
			ok(map[string]any{"id": it[0].val})
		}}
		cur := rawIDs(raw)
		for _, o := range m.Allowed {
			if o.Archived {
				continue
			}
			it := item{label: o.Label(), val: o.ID}
			if slices.Contains(cur, o.ID) {
				it.note = "現在の値"
				p.cur = len(p.items)
			}
			p.items = append(p.items, it)
		}
		if !required {
			p.items = append(p.items, item{label: "(空にする)"})
		}
		a.push(p)
	case inMulti:
		p := &picker{a: a, title: m.Name, multi: true, ok: func(it []item) {
			if len(it) == 0 && required {
				a.warn("「" + m.Name + "」は必須です")
				return
			}
			vals := []any{}
			for _, i := range it {
				vals = append(vals, map[string]any{"id": i.val})
			}
			ok(vals)
		}}
		cur := rawIDs(raw)
		var rest []item
		for _, o := range m.Allowed {
			it := item{label: o.Label(), val: o.ID, sel: slices.Contains(cur, o.ID)}
			switch {
			case o.Archived && !it.sel:
				continue
			case o.Released:
				it.note = "リリース済み"
				rest = append([]item{it}, rest...) // newest first, after the open versions
			default:
				p.items = append(p.items, it)
			}
		}
		p.items = append(p.items, rest...)
		a.push(p)
	case inUser:
		p := &picker{a: a, title: m.Name, search: func(ctx context.Context, q string) ([]item, error) {
			var us []jira.User
			var err error
			if m.Schema.System == "assignee" {
				us, err = a.c.AssignableUsers(ctx, key, q)
			} else {
				us, err = a.c.Users(ctx, q)
			}
			return userItems(us), err
		}, ok: func(it []item) {
			if it[0].val == "" {
				ok(nil)
				return
			}
			ok(map[string]any{"accountId": it[0].val})
		}}
		if !required {
			p.fixed = []item{{label: "(空にする)", val: ""}}
		}
		a.push(p)
		p.query(0)
	case inLabels:
		var cur []string
		json.Unmarshal(raw, &cur)
		ask(strings.Join(cur, " "), "空白で区切る", func(s string) (any, string) { return strings.Fields(strings.ReplaceAll(s, ",", " ")), "" })
	case inNumber:
		ask(fieldText(raw), "数値", func(s string) (any, string) {
			n, err := strconv.ParseFloat(s, 64)
			if err != nil {
				return nil, "数値を入力してください"
			}
			return n, ""
		})
	case inDate:
		ask(fieldText(raw), "YYYY-MM-DD", func(s string) (any, string) {
			if !validDate(s) {
				return nil, "日付は 2026-12-31 の形で入力してください"
			}
			return s, ""
		})
	case inText:
		var cur string
		json.Unmarshal(raw, &cur)
		ask(cur, "", func(s string) (any, string) { return s, "" })
	case inDoc:
		out, changed := a.editor("")
		if changed && strings.TrimSpace(out) != "" {
			ok(jira.FromMarkdown(out))
		}
	default:
		a.warn("「" + m.Name + "」はここでは編集できません。o でブラウザを開いてください")
	}
}

func editable(d *jira.Detail, id string) bool {
	m, ok := d.Edit[id]
	return ok && slices.Contains(m.Operations, "set") && fieldKind(m) != inReadonly
}

// editField edits one field of an issue and saves it.
func (a *App) editField(d *jira.Detail, id string) {
	m, ok := d.Edit[id]
	if !ok || !editable(d, id) {
		name := d.Names[id]
		if name == "" {
			name = id
		}
		a.warn("「" + name + "」はここでは編集できません。o でブラウザを開いてください")
		return
	}
	if fieldKind(m) == inDoc {
		a.editDoc(d, m)
		return
	}
	a.input(d.Key, m, d.Raw[id], false, func(v any) {
		if v == nil && (fieldKind(m) == inLabels || fieldKind(m) == inMulti) {
			v = []any{}
		}
		a.say("保存中")
		a.do(func(ctx context.Context) error { return a.c.EditIssue(ctx, d.Key, map[string]any{id: v}) }, func() {
			a.changed(d.Key, "「"+m.Name+"」を保存しました")
			for _, l := range a.layers {
				if f, ok := l.(*fieldsLayer); ok && f.d.Key == d.Key {
					f.reload()
				}
			}
		})
	})
}

type fieldView struct {
	id   string
	name string
	raw  json.RawMessage
}

// Fields shown in fixed places, or that belong to features mkjira leaves out.
var hiddenFields = []string{"summary", "status", "assignee", "reporter", "priority", "duedate", "labels", "parent", "issuelinks",
	"fixVersions", "description", "issuetype", "project", "subtasks", "comment", "attachment", "worklog", "timetracking"}

var hiddenCustom = []string{"gh-lexo-rank", "gh-sprint", "gh-epic-link", "gh-epic-label", "gh-epic-color", "gh-epic-status", "devsummarycf"}

// extraFields lists the fields that depend on the issue type, in the order Jira gives them.
func extraFields(d *jira.Detail, configured []jira.FieldMeta) []fieldView {
	var out []fieldView
	seen := map[string]bool{}
	add := func(id, name string, s jira.Schema) {
		if seen[id] || name == "" || slices.Contains(hiddenFields, id) || slices.Contains(hiddenCustom, s.CustomType()) {
			return
		}
		seen[id] = true
		out = append(out, fieldView{id, name, d.Raw[id]})
	}
	for _, m := range configured {
		id := m.ID
		if id == "" {
			id = m.Key
		}
		add(id, m.Name, m.Schema)
	}
	n := len(out)
	for id, m := range d.Edit {
		add(id, m.Name, m.Schema)
	}
	for id, raw := range d.Raw {
		// Custom fields that hold a value but are on no screen are still worth showing.
		if strings.HasPrefix(id, "customfield_") && !jira.IsNull(raw) {
			add(id, d.Names[id], d.Schema[id])
		}
	}
	slices.SortFunc(out[n:], func(x, y fieldView) int { return strings.Compare(x.name, y.name) })
	return out
}

// fieldsLayer is the page opened with "f".
type fieldsLayer struct {
	a        *App
	d        *jira.Detail
	rows     []fieldView // an empty id is a heading
	cur, top int
}

func newFieldsLayer(a *App, d *jira.Detail) *fieldsLayer {
	l := &fieldsLayer{a: a, d: d}
	l.build()
	a.loadTypeFields(d, l.build)
	l.cur = 1
	return l
}

func (a *App) typeKey(d *jira.Detail) string { return d.Fields.Project.Key + "/" + d.Fields.Type.ID }

// loadTypeFields fetches the field list of the issue type once per run.
func (a *App) loadTypeFields(d *jira.Detail, done func()) {
	k := a.typeKey(d)
	if _, ok := a.typeFields[k]; ok {
		return
	}
	call(a, func(ctx context.Context) ([]jira.FieldMeta, error) {
		return a.c.TypeFields(ctx, d.Fields.Project.Key, d.Fields.Type.ID)
	}, func(fs []jira.FieldMeta, err error) {
		if err != nil {
			return // needs the permission to create issues; the issue's own fields are enough
		}
		a.typeFields[k] = fs
		done()
	})
}

func (l *fieldsLayer) build() {
	d := l.d
	l.rows = []fieldView{{name: "共通"}}
	for _, id := range []string{"summary", "priority", "assignee", "duedate", "labels", "fixVersions"} {
		if m, ok := d.Edit[id]; ok {
			l.rows = append(l.rows, fieldView{id, m.Name, d.Raw[id]})
		}
	}
	if ex := extraFields(d, l.a.typeFields[l.a.typeKey(d)]); len(ex) > 0 {
		l.rows = append(append(l.rows, fieldView{name: d.Fields.Type.Name + "のフィールド"}), ex...)
	}
}

func (l *fieldsLayer) reload() {
	call(l.a, func(ctx context.Context) (*jira.Detail, error) { return l.a.c.Detail(ctx, l.d.Key) }, func(d *jira.Detail, err error) {
		if err == nil {
			l.d = d
			l.build()
		}
	})
}

func (l *fieldsLayer) full() bool { return true }

func (l *fieldsLayer) move(d int) {
	for i := l.cur + d; i >= 0 && i < len(l.rows); i += d {
		if l.rows[i].id != "" {
			l.cur = i
			return
		}
	}
}

func (l *fieldsLayer) key(ev *tcell.EventKey) {
	switch {
	case ev.Key() == tcell.KeyEscape || ev.Rune() == 'q':
		l.a.pop(l)
	case ev.Rune() == 'j' || ev.Key() == tcell.KeyDown || ev.Key() == tcell.KeyCtrlN:
		l.move(1)
	case ev.Rune() == 'k' || ev.Key() == tcell.KeyUp || ev.Key() == tcell.KeyCtrlP:
		l.move(-1)
	case ev.Key() == tcell.KeyEnter:
		if l.cur < len(l.rows) && l.rows[l.cur].id != "" {
			l.a.editField(l.d, l.rows[l.cur].id)
		}
	case ev.Rune() == 'o':
		l.a.openBrowser(l.a.issueURL(l.d.Key))
	}
}

func (l *fieldsLayer) draw() {
	a := l.a
	n, lw := 0, 0
	for _, r := range l.rows {
		if r.id != "" {
			n++
			lw = max(lw, width(r.name))
		}
	}
	w, _ := a.scr.Size()
	lw = min(lw, w/3)
	bar := on(cBar)
	a.drawLine(0, line{bg: cBar, left: []seg{{bar.Foreground(cBlue).Bold(true), l.d.Key + "  "}, {bar.Bold(true), "フィールドを編集"}},
		right: []seg{{bar.Foreground(cDim), itoa(n) + "項目"}}})
	bottom := a.drawFooter(func() (string, seg) { return l.d.Fields.Summary, seg{bar, ""} },
		[]string{"j/k 移動", "Enter 編集", "o ブラウザ", "q 戻る"})
	l.top = scroll(l.top, l.cur, len(l.rows), bottom-1)
	if l.cur == l.top && l.top > 0 {
		l.top--
	}
	for y := 1; y < bottom; y++ {
		i := l.top + y - 1
		if i >= len(l.rows) {
			a.drawLine(y, line{bg: cBase})
			continue
		}
		r := l.rows[i]
		if r.id == "" {
			a.drawLine(y, text(on(cPanel).Bold(true), r.name))
			continue
		}
		bg, mark := cBase, "  "
		if i == l.cur {
			bg, mark = cSelect, "> "
		}
		st, dim := on(bg), on(bg).Foreground(cDim)
		v, vs := fieldText(r.raw), st
		if v == "" {
			v, vs = "未入力", dim
		}
		hint := "表示のみ"
		if editable(l.d, r.id) {
			hint = inputNames[fieldKind(l.d.Edit[r.id])]
			if l.d.Edit[r.id].Required {
				hint = "必須  " + hint
			}
		}
		a.drawLine(y, line{bg: bg, left: []seg{{st.Foreground(cBlue).Bold(true), mark}, {dim, pad(r.name, lw) + "  "}, {vs, v}},
			right: []seg{{dim, hint}}})
	}
}

func countLabel(n int, s string) string { return fmt.Sprintf("%s %d", s, n) }
