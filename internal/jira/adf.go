package jira

import (
	"encoding/json"
	"fmt"
	"reflect"
	"regexp"
	"strconv"
	"strings"
	"time"
)

// Node is one node of the Atlassian Document Format.
type Node struct {
	Type    string         `json:"type"`
	Version int            `json:"version,omitempty"`
	Text    string         `json:"text,omitempty"`
	Attrs   map[string]any `json:"attrs,omitempty"`
	Marks   []Mark         `json:"marks,omitempty"`
	Content []*Node        `json:"content,omitempty"`
}

type Mark struct {
	Type  string         `json:"type"`
	Attrs map[string]any `json:"attrs,omitempty"`
}

type LineKind int

const (
	LineText LineKind = iota
	LineHeading
	LineCode
	LineQuote
)

// Line is one unwrapped line for display. Prefix is repeated as blanks when the line wraps.
type Line struct {
	Prefix string
	Text   string
	Kind   LineKind
}

// IsADF reports whether a raw field value is a document.
func IsADF(raw json.RawMessage) bool {
	var n struct {
		Type    string `json:"type"`
		Version int    `json:"version"`
	}
	return json.Unmarshal(raw, &n) == nil && n.Type == "doc" && n.Version > 0
}

// Render turns a document into display lines.
func Render(raw json.RawMessage) []Line {
	if IsNull(raw) {
		return nil
	}
	var s string
	if json.Unmarshal(raw, &s) == nil {
		var out []Line
		for _, l := range strings.Split(strings.ReplaceAll(s, "\r", ""), "\n") {
			out = append(out, Line{Text: l})
		}
		return out
	}
	var n Node
	if json.Unmarshal(raw, &n) != nil {
		return nil
	}
	var out []Line
	renderBlocks(n.Content, "", LineText, &out)
	return out
}

func renderBlocks(nodes []*Node, pad string, kind LineKind, out *[]Line) {
	for i, n := range nodes {
		renderBlock(n, pad, kind, out, i)
	}
}

func renderBlock(n *Node, pad string, kind LineKind, out *[]Line, index int) {
	add := func(prefix, text string, k LineKind) {
		for _, l := range strings.Split(text, "\n") {
			*out = append(*out, Line{Prefix: prefix, Text: l, Kind: k})
		}
	}
	item := func(it *Node, mark string) {
		start := len(*out)
		blank := pad + strings.Repeat(" ", len(mark))
		renderBlocks(it.Content, blank, kind, out)
		if len(*out) == start {
			add(blank, "", kind)
		}
		(*out)[start].Prefix = pad + mark
	}
	switch n.Type {
	case "heading":
		add(pad, inline(n.Content), LineHeading)
	case "codeBlock":
		add(pad, inline(n.Content), LineCode)
	case "blockquote":
		renderBlocks(n.Content, pad+"  ", LineQuote, out)
	case "rule":
		add(pad, "----", LineQuote)
	case "bulletList":
		for _, it := range n.Content {
			item(it, "- ")
		}
	case "orderedList":
		start := attrInt(n, "order", 1)
		for i, it := range n.Content {
			item(it, strconv.Itoa(start+i)+". ")
		}
	case "taskList":
		for _, it := range n.Content {
			if it.Type != "taskItem" {
				renderBlock(it, pad+"  ", kind, out, 0)
				continue
			}
			mark := "[ ] "
			if attr(it, "state") == "DONE" {
				mark = "[x] "
			}
			add(pad+mark, inline(it.Content), kind)
		}
	case "table":
		for _, r := range n.Content {
			var cells []string
			for _, c := range r.Content {
				var ls []Line
				renderBlocks(c.Content, "", kind, &ls)
				var t []string
				for _, l := range ls {
					t = append(t, l.Prefix+l.Text)
				}
				cells = append(cells, strings.Join(t, " "))
			}
			add(pad, strings.Join(cells, " | "), kind)
		}
	case "mediaSingle", "mediaGroup", "media":
		add(pad, "[添付ファイル]", LineQuote)
	case "expand", "nestedExpand":
		if t := attr(n, "title"); t != "" {
			add(pad, t, LineHeading)
		}
		renderBlocks(n.Content, pad, kind, out)
	case "paragraph", "decisionItem":
		add(pad, inline(n.Content), kind)
	default:
		if n.Text != "" || isInline(n.Type) {
			add(pad, inline([]*Node{n}), kind)
			return
		}
		renderBlocks(n.Content, pad, kind, out)
	}
}

func isInline(t string) bool {
	switch t {
	case "mention", "emoji", "inlineCard", "blockCard", "embedCard", "status", "date", "hardBreak":
		return true
	}
	return false
}

func attr(n *Node, k string) string {
	switch v := n.Attrs[k].(type) {
	case string:
		return v
	case float64:
		return strconv.FormatFloat(v, 'f', -1, 64)
	}
	return ""
}

func attrInt(n *Node, k string, def int) int {
	if v, ok := n.Attrs[k].(float64); ok {
		return int(v)
	}
	return def
}

func inline(nodes []*Node) string {
	var b strings.Builder
	for _, n := range nodes {
		switch n.Type {
		case "text":
			b.WriteString(n.Text)
			for _, m := range n.Marks {
				if href, _ := m.Attrs["href"].(string); m.Type == "link" && href != "" && href != n.Text {
					b.WriteString(" (" + href + ")")
				}
			}
		case "hardBreak":
			b.WriteString("\n")
		case "mention":
			b.WriteString("@" + strings.TrimPrefix(attr(n, "text"), "@"))
		case "emoji":
			if t := attr(n, "text"); t != "" {
				b.WriteString(t)
			} else {
				b.WriteString(attr(n, "shortName"))
			}
		case "inlineCard", "blockCard", "embedCard":
			b.WriteString(attr(n, "url"))
		case "status":
			b.WriteString("[" + attr(n, "text") + "]")
		case "date":
			if ms, err := strconv.ParseInt(attr(n, "timestamp"), 10, 64); err == nil {
				b.WriteString(time.UnixMilli(ms).UTC().Format("2006-01-02"))
			}
		case "mediaInline":
			b.WriteString("[添付ファイル]")
		default:
			b.WriteString(inline(n.Content))
		}
	}
	return b.String()
}

// ToMarkdown converts a document for editing. ok is false when the document holds anything that
// would be lost by converting it back, such as tables, images or mentions.
func ToMarkdown(raw json.RawMessage) (md string, ok bool) {
	if IsNull(raw) {
		return "", true
	}
	var n Node
	if json.Unmarshal(raw, &n) != nil || n.Type != "doc" {
		return "", false
	}
	var lines []string
	for i, b := range n.Content {
		if i > 0 {
			lines = append(lines, "")
		}
		ls, ok := mdBlock(b)
		if !ok {
			return "", false
		}
		lines = append(lines, ls...)
	}
	md = strings.Join(lines, "\n") + "\n"
	return md, sameDoc(raw, FromMarkdown(md))
}

func sameDoc(a, b json.RawMessage) bool {
	var x, y Node
	if json.Unmarshal(a, &x) != nil || json.Unmarshal(b, &y) != nil {
		return false
	}
	normalize(&x)
	normalize(&y)
	return reflect.DeepEqual(x, y)
}

// normalize removes differences that carry no meaning.
func normalize(n *Node) {
	delete(n.Attrs, "localId")
	if n.Type == "orderedList" && attrInt(n, "order", 1) == 1 {
		delete(n.Attrs, "order")
	}
	if n.Type == "codeBlock" && attr(n, "language") == "" {
		delete(n.Attrs, "language")
	}
	if len(n.Attrs) == 0 {
		n.Attrs = nil
	}
	if len(n.Marks) == 0 {
		n.Marks = nil
	}
	var kids []*Node
	for _, c := range n.Content {
		normalize(c)
		if n.Type == "doc" && c.Type == "paragraph" && len(c.Content) == 0 {
			continue
		}
		if len(kids) > 0 && c.Type == "text" {
			if p := kids[len(kids)-1]; p.Type == "text" && reflect.DeepEqual(p.Marks, c.Marks) {
				p.Text += c.Text
				continue
			}
		}
		kids = append(kids, c)
	}
	n.Content = kids
}

func mdBlock(n *Node) ([]string, bool) {
	switch n.Type {
	case "paragraph":
		s, ok := mdInline(n.Content)
		ls := strings.Split(s, "\n")
		for i := range ls {
			if blockStart.MatchString(ls[i]) {
				ls[i] = `\` + ls[i]
			}
		}
		return ls, ok
	case "heading":
		s, ok := mdInline(n.Content)
		return []string{strings.Repeat("#", attrInt(n, "level", 1)) + " " + s}, ok && !strings.Contains(s, "\n")
	case "rule":
		return []string{"---"}, true
	case "codeBlock":
		ls := []string{"```" + attr(n, "language")}
		ls = append(ls, strings.Split(inline(n.Content), "\n")...)
		return append(ls, "```"), true
	case "blockquote":
		var out []string
		for i, c := range n.Content {
			ls, ok := mdBlock(c)
			if !ok {
				return nil, false
			}
			if i > 0 {
				out = append(out, ">")
			}
			for _, l := range ls {
				out = append(out, "> "+l)
			}
		}
		return out, true
	case "bulletList", "orderedList":
		var out []string
		for i, it := range n.Content {
			mark := "- "
			if n.Type == "orderedList" {
				mark = strconv.Itoa(attrInt(n, "order", 1)+i) + ". "
			}
			first := true
			for _, c := range it.Content {
				ls, ok := mdBlock(c)
				if !ok {
					return nil, false
				}
				for _, l := range ls {
					if first {
						out = append(out, mark+l)
						first = false
					} else {
						out = append(out, strings.Repeat(" ", len(mark))+l)
					}
				}
			}
		}
		return out, true
	}
	return nil, false
}

var mdEscaper = strings.NewReplacer(`\`, `\\`, "*", `\*`, "`", "\\`", "[", `\[`, "~~", `\~~`)

func mdInline(nodes []*Node) (string, bool) {
	var b strings.Builder
	for _, n := range nodes {
		switch n.Type {
		case "hardBreak":
			b.WriteString("\n")
		case "text":
			t := mdEscaper.Replace(n.Text)
			for _, m := range n.Marks {
				if m.Type == "code" {
					t = "`" + n.Text + "`"
				}
			}
			for i := len(n.Marks) - 1; i >= 0; i-- {
				switch m := n.Marks[i]; m.Type {
				case "code":
				case "strong":
					t = "**" + t + "**"
				case "em":
					t = "*" + t + "*"
				case "strike":
					t = "~~" + t + "~~"
				case "link":
					href, _ := m.Attrs["href"].(string)
					t = "[" + t + "](" + href + ")"
				default:
					return "", false
				}
			}
			b.WriteString(t)
		default:
			return "", false
		}
	}
	return b.String(), true
}

var (
	blockStart = regexp.MustCompile("^(#{1,6} |[-*] |\\d+\\. |> |>$|```|---$)")
	headingRe  = regexp.MustCompile(`^(#{1,6}) (.*)$`)
	itemRe     = regexp.MustCompile(`^([-*]|(\d+)\.) (.*)$`)
)

// FromMarkdown converts the Markdown subset that ToMarkdown produces into a document.
func FromMarkdown(md string) json.RawMessage {
	doc := Node{Type: "doc", Version: 1, Content: parseBlocks(strings.Split(strings.ReplaceAll(md, "\r", ""), "\n"))}
	if doc.Content == nil {
		doc.Content = []*Node{{Type: "paragraph"}}
	}
	b, err := json.Marshal(doc)
	if err != nil {
		panic(fmt.Sprintf("adf: %v", err)) // only strings and numbers in here
	}
	return b
}

func parseBlocks(ls []string) []*Node {
	var out []*Node
	for i := 0; i < len(ls); {
		l := ls[i]
		switch m := headingRe.FindStringSubmatch(l); {
		case strings.TrimSpace(l) == "":
			i++
		case m != nil:
			out = append(out, &Node{Type: "heading", Attrs: map[string]any{"level": len(m[1])}, Content: parseInline(m[2])})
			i++
		case strings.HasPrefix(l, "```"):
			n := &Node{Type: "codeBlock"}
			if lang := strings.TrimSpace(l[3:]); lang != "" {
				n.Attrs = map[string]any{"language": lang}
			}
			j := i + 1
			for j < len(ls) && ls[j] != "```" {
				j++
			}
			if t := strings.Join(ls[i+1:j], "\n"); t != "" {
				n.Content = []*Node{{Type: "text", Text: t}}
			}
			out = append(out, n)
			i = j + 1
		case l == "---":
			out = append(out, &Node{Type: "rule"})
			i++
		case l == ">" || strings.HasPrefix(l, "> "):
			var in []string
			for ; i < len(ls) && strings.HasPrefix(ls[i], ">"); i++ {
				in = append(in, strings.TrimPrefix(ls[i][1:], " "))
			}
			c := parseBlocks(in)
			if c == nil {
				c = []*Node{{Type: "paragraph"}}
			}
			out = append(out, &Node{Type: "blockquote", Content: c})
		case itemRe.MatchString(l):
			var n *Node
			n, i = parseList(ls, i)
			out = append(out, n)
		default:
			var in []string
			for ; i < len(ls) && strings.TrimSpace(ls[i]) != "" && (len(in) == 0 || !blockStart.MatchString(ls[i])); i++ {
				t := ls[i]
				if strings.HasPrefix(t, `\`) && blockStart.MatchString(t[1:]) {
					t = t[1:]
				}
				in = append(in, t)
			}
			out = append(out, &Node{Type: "paragraph", Content: parseInline(strings.Join(in, "\n"))})
		}
	}
	return out
}

func parseList(ls []string, i int) (*Node, int) {
	first := itemRe.FindStringSubmatch(ls[i])
	n := &Node{Type: "bulletList"}
	if first[2] != "" {
		n.Type = "orderedList"
		if o, _ := strconv.Atoi(first[2]); o != 1 {
			n.Attrs = map[string]any{"order": o}
		}
	}
	for i < len(ls) {
		m := itemRe.FindStringSubmatch(ls[i])
		if m == nil || (m[2] != "") != (first[2] != "") {
			break
		}
		body := []string{m[3]}
		i++
		for i < len(ls) {
			ind := len(ls[i]) - len(strings.TrimLeft(ls[i], " "))
			if ind < 2 || ind == len(ls[i]) {
				break
			}
			body = append(body, ls[i][min(ind, len(m[1])+1):])
			i++
		}
		c := parseBlocks(body)
		if c == nil {
			c = []*Node{{Type: "paragraph"}}
		}
		n.Content = append(n.Content, &Node{Type: "listItem", Content: c})
	}
	return n, i
}

func parseInline(s string) []*Node { return inlineMarks(s, nil) }

func inlineMarks(s string, marks []Mark) []*Node {
	var out []*Node
	var buf strings.Builder
	flush := func() {
		if buf.Len() > 0 {
			out = append(out, &Node{Type: "text", Text: buf.String(), Marks: marks})
			buf.Reset()
		}
	}
	with := func(m Mark) []Mark { return append(append([]Mark(nil), marks...), m) }
	for i := 0; i < len(s); {
		rest := s[i:]
		matched := false
		for _, d := range []struct{ tok, typ string }{{"**", "strong"}, {"~~", "strike"}, {"*", "em"}} {
			if !strings.HasPrefix(rest, d.tok) {
				continue
			}
			if end := closing(rest[len(d.tok):], d.tok); end > 0 {
				flush()
				inner := rest[len(d.tok) : len(d.tok)+end]
				out = append(out, inlineMarks(inner, with(Mark{Type: d.typ}))...)
				i += end + 2*len(d.tok)
				matched = true
			}
			break
		}
		if matched {
			continue
		}
		switch {
		case rest[0] == '\\' && len(rest) > 1 && strings.ContainsRune("\\*`[~", rune(rest[1])):
			n := 2
			if strings.HasPrefix(rest, `\~~`) {
				n = 3
			}
			buf.WriteString(rest[1:n])
			i += n
			continue
		case rest[0] == '\n':
			flush()
			out = append(out, &Node{Type: "hardBreak"})
			i++
			continue
		case rest[0] == '`':
			if end := strings.IndexByte(rest[1:], '`'); end > 0 {
				flush()
				out = append(out, &Node{Type: "text", Text: rest[1 : 1+end], Marks: with(Mark{Type: "code"})})
				i += end + 2
				continue
			}
		case rest[0] == '[':
			if end := closing(rest[1:], "]("); end > 0 {
				if stop := strings.IndexByte(rest[end+3:], ')'); stop > 0 {
					flush()
					href := rest[end+3 : end+3+stop]
					out = append(out, inlineMarks(rest[1:1+end], with(Mark{Type: "link", Attrs: map[string]any{"href": href}}))...)
					i += end + 3 + stop + 1
					continue
				}
			}
		}
		buf.WriteByte(rest[0])
		i++
	}
	flush()
	return out
}

// closing finds an unescaped closing token.
func closing(s, tok string) int {
	for i := 0; i < len(s); i++ {
		if s[i] == '\\' {
			i++
			continue
		}
		if s[i] == '\n' {
			return -1
		}
		if strings.HasPrefix(s[i:], tok) {
			return i
		}
	}
	return -1
}
