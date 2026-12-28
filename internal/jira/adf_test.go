package jira

import (
	"encoding/json"
	"strings"
	"testing"
)

func TestMarkdownRoundTrip(t *testing.T) {
	for _, md := range []string{
		"段落1\n改行あり\n\n段落2\n",
		"# 見出し\n\n- a\n- b\n  - c\n\n1. x\n2. y\n",
		"**太字** と *斜体* と `code*x` と [題名](https://example.com/a_b)\n",
		"```go\nfunc main() {}\n\n// x\n```\n\n> 引用\n\n---\n",
		"\\- 記号で始まる行\n\nsnake_case と 2 \\* 3\n",
	} {
		got, ok := ToMarkdown(FromMarkdown(md))
		if !ok || got != md {
			t.Errorf("ok=%v\nwant %q\ngot  %q", ok, md, got)
		}
	}
}

func TestMarkdownRefusesLossyDocs(t *testing.T) {
	for _, doc := range []string{
		`{"type":"doc","version":1,"content":[{"type":"paragraph","content":[{"type":"mention","attrs":{"id":"1","text":"@a"}}]}]}`,
		`{"type":"doc","version":1,"content":[{"type":"table","content":[]}]}`,
		`{"type":"doc","version":1,"content":[{"type":"paragraph","content":[{"type":"text","text":"x","marks":[{"type":"textColor","attrs":{"color":"#ff0000"}}]}]}]}`,
		`{"type":"doc","version":1,"content":[{"type":"heading","attrs":{"level":2},"marks":[{"type":"alignment","attrs":{"align":"center"}}],"content":[{"type":"text","text":"x"}]}]}`,
	} {
		if md, ok := ToMarkdown(json.RawMessage(doc)); ok {
			t.Errorf("accepted a lossy document: %s -> %q", doc, md)
		}
	}
}

func TestRender(t *testing.T) {
	doc := `{"type":"doc","version":1,"content":[{"type":"orderedList","content":[{"type":"listItem","content":[{"type":"paragraph","content":[{"type":"text","text":"a"}]},{"type":"bulletList","content":[{"type":"listItem","content":[{"type":"paragraph","content":[{"type":"text","text":"b"}]}]}]}]}]}]}`
	var s []string
	for _, l := range Render(json.RawMessage(doc)) {
		s = append(s, l.Prefix+l.Text)
	}
	if got := strings.Join(s, "|"); got != "1. a|   - b" {
		t.Errorf("got %q", got)
	}
}
