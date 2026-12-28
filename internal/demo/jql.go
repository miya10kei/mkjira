package demo

import (
	"fmt"
	"regexp"
	"strconv"
	"strings"
	"time"
)

// A small JQL evaluator: enough for the queries mkjira builds and for trying out searches.

var tokenRe = regexp.MustCompile(`"[^"]*"|'[^']*'|[(),]|!=|>=|<=|!~|[=<>~]|[^\s(),=<>!~"']+`)

type parser struct {
	s    *Server
	toks []string
	pos  int
}

type pred func(*issue) bool

func (s *Server) compile(jql string) (pred, string, error) {
	where, order := jql, ""
	if i := regexp.MustCompile(`(?i)\border\s+by\b`).FindStringIndex(jql); i != nil {
		where, order = jql[:i[0]], strings.ToLower(strings.TrimSpace(jql[i[1]:]))
	}
	p := &parser{s: s, toks: tokenRe.FindAllString(where, -1)}
	if len(p.toks) == 0 {
		return nil, "", fmt.Errorf("検索条件のないJQLは実行できません。条件を追加してください。")
	}
	f, err := p.or()
	if err == nil && p.pos < len(p.toks) {
		err = fmt.Errorf("JQLの '%s' の付近に誤りがあります。", p.toks[p.pos])
	}
	return f, order, err
}

func (p *parser) peek() string {
	if p.pos < len(p.toks) {
		return p.toks[p.pos]
	}
	return ""
}

func (p *parser) next() string {
	t := p.peek()
	p.pos++
	return t
}

func (p *parser) word(w string) bool {
	if strings.EqualFold(p.peek(), w) {
		p.pos++
		return true
	}
	return false
}

func (p *parser) or() (pred, error) {
	l, err := p.and()
	for err == nil && p.word("or") {
		var r pred
		a := l
		if r, err = p.and(); err == nil {
			l = func(i *issue) bool { return a(i) || r(i) }
		}
	}
	return l, err
}

func (p *parser) and() (pred, error) {
	l, err := p.not()
	for err == nil && p.word("and") {
		var r pred
		a := l
		if r, err = p.not(); err == nil {
			l = func(i *issue) bool { return a(i) && r(i) }
		}
	}
	return l, err
}

func (p *parser) not() (pred, error) {
	if p.word("not") {
		f, err := p.not()
		return func(i *issue) bool { return !f(i) }, err
	}
	if p.word("(") {
		f, err := p.or()
		if err == nil && !p.word(")") {
			err = fmt.Errorf("JQLの ')' が足りません。")
		}
		return f, err
	}
	return p.clause()
}

func unquote(s string) string { return strings.Trim(s, `"'`) }

func (p *parser) value() string {
	v := unquote(p.next())
	if p.word("(") {
		for p.peek() != "" && !p.word(")") {
			p.pos++
		}
		v += "()"
	}
	return v
}

func (p *parser) clause() (pred, error) {
	field := strings.ToLower(unquote(p.next()))
	op := strings.ToLower(p.next())
	if op == "not" && p.word("in") {
		op = "not in"
	}
	if op == "is" && p.word("not") {
		op = "is not"
	}
	var vals []string
	if (op == "in" || op == "not in") && p.word("(") {
		for p.peek() != "" && !p.word(")") {
			vals = append(vals, p.value())
			p.word(",")
		}
	} else if p.peek() != "" {
		vals = append(vals, p.value())
	}
	if len(vals) == 0 {
		return nil, fmt.Errorf("JQLの '%s' の後に値が必要です。", strings.TrimSpace(field+" "+op))
	}
	if field == "filter" {
		return func(i *issue) bool { return true }, nil
	}
	get, ok := p.s.getter(field)
	if !ok {
		return nil, fmt.Errorf("フィールド '%s' は存在しないか、閲覧する権限がありません。", field)
	}
	match := func(i *issue) bool {
		have := get(i)
		for _, v := range vals {
			switch strings.ToLower(v) {
			case "empty", "null":
				if len(have) == 0 {
					return true
				}
				continue
			case "currentuser()":
				v = me
			case "issuehistory()":
				if i.viewed > 0 {
					return true
				}
				continue
			}
			for _, h := range have {
				if strings.EqualFold(h, v) {
					return true
				}
			}
		}
		return false
	}
	switch op {
	case "=", "in", "is":
		return match, nil
	case "!=", "not in", "is not":
		return func(i *issue) bool { return !match(i) }, nil
	case "~":
		return func(i *issue) bool {
			return strings.Contains(strings.ToLower(strings.Join(get(i), " ")), strings.ToLower(vals[0]))
		}, nil
	case ">=", ">", "<=", "<":
		at, err := when(vals[0])
		return func(i *issue) bool {
			have := get(i)
			if len(have) == 0 {
				return false
			}
			t, err := when(have[0])
			return err == nil && (op[0] == '>') == t.After(at)
		}, err
	}
	return nil, fmt.Errorf("演算子 '%s' は使えません。", op)
}

func when(s string) (time.Time, error) {
	if m := regexp.MustCompile(`^-(\d+)([mhdw])$`).FindStringSubmatch(s); m != nil {
		n, _ := strconv.Atoi(m[1])
		unit := map[string]time.Duration{"m": time.Minute, "h": time.Hour, "d": 24 * time.Hour, "w": 7 * 24 * time.Hour}[m[2]]
		return time.Now().Add(-time.Duration(n) * unit), nil
	}
	if t, err := time.Parse(stamp, s); err == nil {
		return t, nil
	}
	t, err := time.ParseInLocation("2006-01-02", s, time.Local)
	if err != nil {
		err = fmt.Errorf("日付 '%s' を読めません。", s)
	}
	return t, err
}

func (s *Server) getter(field string) (func(*issue) []string, bool) {
	one := func(f func(*issue) string) (func(*issue) []string, bool) {
		return func(i *issue) []string {
			if v := f(i); v != "" {
				return []string{v}
			}
			return nil
		}, true
	}
	switch field {
	case "project":
		return one(func(i *issue) string { return strings.Split(i.key, "-")[0] })
	case "key", "issuekey", "issue":
		return one(func(i *issue) string { return i.key })
	case "status":
		return one(func(i *issue) string { return statuses[i.status].name })
	case "statuscategory":
		return func(i *issue) []string {
			c := statuses[i.status].cat
			return []string{c, map[string]string{"new": "To Do", "indeterminate": "In Progress", "done": "Done"}[c]}
		}, true
	case "assignee":
		return one(func(i *issue) string { return i.assignee })
	case "priority":
		return one(func(i *issue) string { return name(priorities, i.priority) })
	case "issuetype", "type":
		return one(func(i *issue) string { return types[i.typ].name })
	case "parent":
		return one(func(i *issue) string { return i.parent })
	case "labels":
		return func(i *issue) []string { return i.labels }, true
	case "fixversion":
		return func(i *issue) []string {
			var out []string
			for _, id := range i.fix {
				out = append(out, id, s.versionByID(id).Name)
			}
			return out
		}, true
	case "summary", "text":
		return one(func(i *issue) string { return i.summary })
	case "updated", "statuscategorychangeddate", "created":
		return one(func(i *issue) string { return i.updated.Format(stamp) })
	}
	return nil, false
}
