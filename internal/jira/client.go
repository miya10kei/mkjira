// Package jira is a small client for the parts of the Jira Cloud REST API that mkjira uses.
package jira

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"slices"
	"sort"
	"strconv"
	"strings"
	"sync"
	"time"
)

// ListFields are the only fields fetched for lists. Bodies and comments are fetched per issue.
var ListFields = []string{"summary", "status", "assignee", "priority", "issuetype", "project", "parent", "updated", "duedate"}

type Client struct {
	Base  string // API root, without a trailing slash
	Email string
	Token string
	HTTP  *http.Client

	mu      sync.Mutex
	touched []int // recently edited issue IDs, reconciled in searches
}

// Error is a non-2xx answer from Jira.
type Error struct {
	Status   int
	Messages []string
}

func (e *Error) Error() string {
	msg := strings.Join(e.Messages, " / ")
	switch {
	case e.Status == 401:
		return "認証に失敗しました。メールアドレスとAPIトークンを確認してください (401)"
	case msg != "":
		return fmt.Sprintf("%s (%d)", msg, e.Status)
	case e.Status == 403:
		return "この操作をする権限がありません (403)"
	case e.Status == 404:
		return "見つからないか、閲覧する権限がありません (404)"
	case e.Status == 429:
		return "Jiraの呼び出し回数の上限に達しました。少し待ってください (429)"
	}
	return fmt.Sprintf("Jiraがエラーを返しました (%d)", e.Status)
}

// Offline reports whether err means Jira could not be reached at all.
func Offline(err error) bool {
	var ue *url.Error
	return errors.As(err, &ue)
}

func (c *Client) do(ctx context.Context, method, path string, q url.Values, in, out any) error {
	var body []byte
	if in != nil {
		var err error
		if body, err = json.Marshal(in); err != nil {
			return err
		}
	}
	u := c.Base + path
	if len(q) > 0 {
		u += "?" + q.Encode()
	}
	for attempt := 0; ; attempt++ {
		req, err := http.NewRequestWithContext(ctx, method, u, bytes.NewReader(body))
		if err != nil {
			return err
		}
		req.SetBasicAuth(c.Email, c.Token)
		req.Header.Set("Accept", "application/json")
		if in != nil {
			req.Header.Set("Content-Type", "application/json")
		}
		res, err := c.HTTP.Do(req)
		if err != nil {
			return err
		}
		// A 429 means the request was not processed, so repeating it is safe for writes too.
		if res.StatusCode == 429 && attempt < 2 {
			res.Body.Close()
			wait := time.Duration(attempt+1) * 2 * time.Second
			if s, err := strconv.Atoi(res.Header.Get("Retry-After")); err == nil {
				wait = time.Duration(s) * time.Second
			}
			if wait <= 15*time.Second {
				select {
				case <-time.After(wait):
					continue
				case <-ctx.Done():
					return ctx.Err()
				}
			}
			return &Error{Status: 429}
		}
		defer res.Body.Close()
		if res.StatusCode >= 300 {
			return readError(res)
		}
		if out == nil || res.StatusCode == 204 {
			io.Copy(io.Discard, res.Body)
			return nil
		}
		if err := json.NewDecoder(res.Body).Decode(out); err != nil {
			return fmt.Errorf("Jiraの応答を読めませんでした: %w", err)
		}
		return nil
	}
}

func readError(res *http.Response) error {
	e := &Error{Status: res.StatusCode}
	var b struct {
		ErrorMessages []string          `json:"errorMessages"`
		Errors        map[string]string `json:"errors"`
	}
	if json.NewDecoder(io.LimitReader(res.Body, 1<<20)).Decode(&b) == nil {
		e.Messages = b.ErrorMessages
		for k, v := range b.Errors {
			e.Messages = append(e.Messages, k+": "+v)
		}
		sort.Strings(e.Messages[len(b.ErrorMessages):]) // map order is random
	}
	return e
}

func esc(s string) string { return url.PathEscape(s) }

func (c *Client) Myself(ctx context.Context) (u User, err error) {
	err = c.do(ctx, "GET", "/rest/api/3/myself", nil, nil, &u)
	return u, err
}

// Search runs a JQL query and follows pages up to limit issues. more is true when issues were left out.
func (c *Client) Search(ctx context.Context, jql string, fields []string, limit int) (out []*Issue, more bool, err error) {
	c.mu.Lock()
	touched := slices.Clone(c.touched)
	c.mu.Unlock()
	token := ""
	for {
		in := map[string]any{"jql": jql, "fields": fields, "maxResults": min(100, limit-len(out))}
		if token != "" {
			in["nextPageToken"] = token
		}
		if len(touched) > 0 {
			in["reconcileIssues"] = touched
		}
		var page struct {
			Issues []*Issue `json:"issues"`
			Next   string   `json:"nextPageToken"`
		}
		if err := c.do(ctx, "POST", "/rest/api/3/search/jql", nil, in, &page); err != nil {
			return nil, false, err
		}
		out = append(out, page.Issues...)
		if page.Next == "" || page.Next == token {
			return out, false, nil
		}
		if len(out) >= limit {
			return out, true, nil
		}
		token = page.Next
	}
}

// Touch records an edited issue so that later searches see the edit despite index lag.
func (c *Client) Touch(id string) {
	n, err := strconv.Atoi(id)
	if err != nil {
		return
	}
	c.mu.Lock()
	defer c.mu.Unlock()
	c.touched = slices.DeleteFunc(c.touched, func(v int) bool { return v == n })
	c.touched = append(c.touched, n)
	if len(c.touched) > 50 {
		c.touched = c.touched[1:]
	}
}

func (c *Client) Issue(ctx context.Context, key string, fields []string) (*Issue, error) {
	var is Issue
	q := url.Values{"fields": {strings.Join(fields, ",")}}
	err := c.do(ctx, "GET", "/rest/api/3/issue/"+esc(key), q, nil, &is)
	return &is, err
}

func (c *Client) Detail(ctx context.Context, key string) (*Detail, error) {
	var d Detail
	q := url.Values{"fields": {"*all,-comment,-worklog,-attachment"}, "expand": {"names,schema,editmeta"}}
	err := c.do(ctx, "GET", "/rest/api/3/issue/"+esc(key), q, nil, &d)
	return &d, err
}

// TypeFields returns the fields configured for one issue type of a project.
func (c *Client) TypeFields(ctx context.Context, project, typeID string) ([]FieldMeta, error) {
	var all []FieldMeta
	for {
		var p struct {
			Fields  []FieldMeta `json:"fields"`
			Results []FieldMeta `json:"results"`
			Total   int         `json:"total"`
		}
		q := url.Values{"startAt": {strconv.Itoa(len(all))}, "maxResults": {"200"}}
		path := "/rest/api/3/issue/createmeta/" + esc(project) + "/issuetypes/" + esc(typeID)
		if err := c.do(ctx, "GET", path, q, nil, &p); err != nil {
			return nil, err
		}
		page := append(p.Fields, p.Results...)
		for i := range page {
			page[i].Allowed = nil // choices come from the issue itself when editing
		}
		all = append(all, page...)
		if len(page) == 0 || len(all) >= p.Total {
			return all, nil
		}
	}
}

func (c *Client) EditIssue(ctx context.Context, key string, fields map[string]any) error {
	return c.do(ctx, "PUT", "/rest/api/3/issue/"+esc(key), nil, map[string]any{"fields": fields}, nil)
}

// MoveFixVersion replaces one fix version and leaves the issue's other fix versions alone.
func (c *Client) MoveFixVersion(ctx context.Context, key, from, to string) error {
	ops := []any{
		map[string]any{"remove": map[string]string{"id": from}},
		map[string]any{"add": map[string]string{"id": to}},
	}
	in := map[string]any{"update": map[string]any{"fixVersions": ops}}
	return c.do(ctx, "PUT", "/rest/api/3/issue/"+esc(key), nil, in, nil)
}

func (c *Client) Assign(ctx context.Context, key, accountID string) error {
	var id any
	if accountID != "" {
		id = accountID
	}
	return c.do(ctx, "PUT", "/rest/api/3/issue/"+esc(key)+"/assignee", nil, map[string]any{"accountId": id}, nil)
}

func (c *Client) Transitions(ctx context.Context, key string) ([]Transition, error) {
	var r struct {
		Transitions []Transition `json:"transitions"`
	}
	q := url.Values{"expand": {"transitions.fields"}}
	err := c.do(ctx, "GET", "/rest/api/3/issue/"+esc(key)+"/transitions", q, nil, &r)
	for _, t := range r.Transitions {
		for id, m := range t.Fields {
			m.ID = id
			t.Fields[id] = m
		}
	}
	return r.Transitions, err
}

func (c *Client) Transition(ctx context.Context, key, id string, fields map[string]any) error {
	in := map[string]any{"transition": map[string]string{"id": id}}
	if len(fields) > 0 {
		in["fields"] = fields
	}
	return c.do(ctx, "POST", "/rest/api/3/issue/"+esc(key)+"/transitions", nil, in, nil)
}

// Comments returns the newest comments first.
func (c *Client) Comments(ctx context.Context, key string, n int) (*Comments, error) {
	var r Comments
	q := url.Values{"orderBy": {"-created"}, "maxResults": {strconv.Itoa(n)}}
	err := c.do(ctx, "GET", "/rest/api/3/issue/"+esc(key)+"/comment", q, nil, &r)
	return &r, err
}

func (c *Client) AddComment(ctx context.Context, key string, body json.RawMessage) error {
	return c.do(ctx, "POST", "/rest/api/3/issue/"+esc(key)+"/comment", nil, map[string]any{"body": body}, nil)
}

func (c *Client) AssignableUsers(ctx context.Context, key, query string) (u []User, err error) {
	q := url.Values{"issueKey": {key}, "query": {query}, "maxResults": {"20"}}
	err = c.do(ctx, "GET", "/rest/api/3/user/assignable/search", q, nil, &u)
	return u, err
}

func (c *Client) Users(ctx context.Context, query string) (u []User, err error) {
	q := url.Values{"query": {query}, "maxResults": {"20"}}
	err = c.do(ctx, "GET", "/rest/api/3/user/search", q, nil, &u)
	return u, err
}

func (c *Client) Boards(ctx context.Context) ([]Board, error) {
	var all []Board
	for {
		var p struct {
			IsLast bool    `json:"isLast"`
			Values []Board `json:"values"`
		}
		q := url.Values{"startAt": {strconv.Itoa(len(all))}, "maxResults": {"50"}}
		if err := c.do(ctx, "GET", "/rest/agile/1.0/board", q, nil, &p); err != nil {
			return nil, err
		}
		all = append(all, p.Values...)
		if p.IsLast || len(p.Values) == 0 || len(all) >= 1000 {
			return all, nil
		}
	}
}

func (c *Client) Board(ctx context.Context, id int) (b Board, err error) {
	err = c.do(ctx, "GET", fmt.Sprintf("/rest/agile/1.0/board/%d", id), nil, nil, &b)
	return b, err
}

func (c *Client) BoardConfig(ctx context.Context, id int) (*BoardConfig, error) {
	var b BoardConfig
	err := c.do(ctx, "GET", fmt.Sprintf("/rest/agile/1.0/board/%d/configuration", id), nil, nil, &b)
	return &b, err
}

// Versions lists versions by status ("released" or "unreleased") with their issue counts.
func (c *Client) Versions(ctx context.Context, project, status, order string, n int) (*VersionPage, error) {
	var p VersionPage
	q := url.Values{"status": {status}, "orderBy": {order}, "maxResults": {strconv.Itoa(n)}, "expand": {"issuesstatus"}}
	err := c.do(ctx, "GET", "/rest/api/3/project/"+esc(project)+"/version", q, nil, &p)
	return &p, err
}

func (c *Client) Project(ctx context.Context, key string) (p Project, err error) {
	err = c.do(ctx, "GET", "/rest/api/3/project/"+esc(key), nil, nil, &p)
	return p, err
}

func (c *Client) CreateVersion(ctx context.Context, projectID string, fields map[string]any) error {
	id, err := strconv.Atoi(projectID)
	if err != nil {
		return fmt.Errorf("プロジェクトIDが不正です: %q", projectID)
	}
	fields["projectId"] = id
	return c.do(ctx, "POST", "/rest/api/3/version", nil, fields, nil)
}

func (c *Client) UpdateVersion(ctx context.Context, id string, fields map[string]any) error {
	return c.do(ctx, "PUT", "/rest/api/3/version/"+esc(id), nil, fields, nil)
}

func (c *Client) CanAdminProject(ctx context.Context, project string) (bool, error) {
	var r struct {
		Permissions map[string]struct {
			Have bool `json:"havePermission"`
		} `json:"permissions"`
	}
	q := url.Values{"projectKey": {project}, "permissions": {"ADMINISTER_PROJECTS"}}
	err := c.do(ctx, "GET", "/rest/api/3/mypermissions", q, nil, &r)
	return r.Permissions["ADMINISTER_PROJECTS"].Have, err
}

type Suggestion struct {
	Value       string `json:"value"`
	DisplayName string `json:"displayName"`
}

// JQLWords returns field names and functions that can be used in JQL.
func (c *Client) JQLWords(ctx context.Context) (fields, funcs []Suggestion, err error) {
	var r struct {
		Fields []Suggestion `json:"visibleFieldNames"`
		Funcs  []Suggestion `json:"visibleFunctionNames"`
	}
	err = c.do(ctx, "GET", "/rest/api/3/jql/autocompletedata", nil, nil, &r)
	return r.Fields, r.Funcs, err
}

func (c *Client) JQLValues(ctx context.Context, field, prefix string) ([]Suggestion, error) {
	var r struct {
		Results []Suggestion `json:"results"`
	}
	q := url.Values{"fieldName": {field}, "fieldValue": {prefix}}
	err := c.do(ctx, "GET", "/rest/api/3/jql/autocompletedata/suggestions", q, nil, &r)
	return r.Results, err
}
