package jira

import (
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"testing"
)

func serve(t *testing.T, h http.HandlerFunc) *Client {
	s := httptest.NewServer(h)
	t.Cleanup(s.Close)
	return &Client{Base: s.URL, Email: "a@b", Token: "tok", HTTP: s.Client()}
}

func TestSearchFollowsPagesAndReconciles(t *testing.T) {
	var bodies []map[string]any
	c := serve(t, func(w http.ResponseWriter, r *http.Request) {
		if u, p, _ := r.BasicAuth(); u != "a@b" || p != "tok" {
			t.Error("missing credentials")
		}
		var in map[string]any
		json.NewDecoder(r.Body).Decode(&in)
		bodies = append(bodies, in)
		next := `,"nextPageToken":"n2"`
		if in["nextPageToken"] == "n2" {
			next = `,"nextPageToken":null,"isLast":true`
		}
		fmt.Fprintf(w, `{"issues":[{"id":"%d","key":"A-%d","fields":{}}]%s}`, len(bodies), len(bodies), next)
	})
	c.Touch("42")
	got, more, err := c.Search(context.Background(), "x", ListFields, 10)
	if err != nil || more || len(got) != 2 || got[1].Key != "A-2" {
		t.Fatalf("%v %v %v", got, more, err)
	}
	if fmt.Sprint(bodies[1]["reconcileIssues"]) != "[42]" {
		t.Errorf("body = %v", bodies[1])
	}
	if _, more, _ = c.Search(context.Background(), "x", ListFields, 1); !more {
		t.Error("a cut-off result must report more")
	}
}

func TestRateLimitAndErrors(t *testing.T) {
	n := 0
	c := serve(t, func(w http.ResponseWriter, r *http.Request) {
		if n++; n == 1 {
			w.Header().Set("Retry-After", "0")
			w.WriteHeader(429)
			return
		}
		w.WriteHeader(400)
		fmt.Fprint(w, `{"errorMessages":["だめ"],"errors":{"summary":"必須"}}`)
	})
	err := c.EditIssue(context.Background(), "A-1", nil)
	if err == nil || err.Error() != "だめ / summary: 必須 (400)" || n != 2 {
		t.Errorf("n=%d err=%v", n, err)
	}
	if Offline(err) {
		t.Error("an API error is not an offline error")
	}
	c.Base = "http://127.0.0.1:1"
	if _, err := c.Myself(context.Background()); !Offline(err) {
		t.Errorf("err=%v", err)
	}
}
