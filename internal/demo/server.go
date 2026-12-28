// Package demo is an in-memory Jira with made-up issues. It backs `mkjira --demo` and the tests.
package demo

import (
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"slices"
	"sort"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/miya10kei/mkjira/internal/jira"
)

type Server struct {
	mu       sync.Mutex
	mux      *http.ServeMux
	issues   []*issue
	versions []*jira.Version
	lastID   int
	views    int

	Down     bool     // answer every request with a connection error
	ReadOnly bool     // the user is not a project administrator
	Log      []string // "METHOD path" of each request
}

func New() *Server {
	s := &Server{mux: http.NewServeMux(), lastID: 10000}
	s.seed()
	s.routes()
	return s
}

// RoundTrip lets the server act as an http.Client transport, so the demo opens no port.
func (s *Server) RoundTrip(r *http.Request) (*http.Response, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.Down {
		return nil, io.ErrUnexpectedEOF
	}
	s.Log = append(s.Log, r.Method+" "+r.URL.Path)
	w := httptest.NewRecorder()
	s.mux.ServeHTTP(w, r)
	return w.Result(), nil
}

type obj = map[string]any

func itoa(n int) string { return strconv.Itoa(n) }
func raw(b []byte) any  { return json.RawMessage(b) }
func user(id string) any {
	if id == "" {
		return nil
	}
	return obj{"accountId": id, "displayName": name(users, id)}
}

func pick(fid, oid string) any {
	for _, f := range customFields {
		if f.id == fid {
			return obj{"id": oid, "value": name(f.opts, oid)}
		}
	}
	return nil
}

func reply(w http.ResponseWriter, code int, v any) {
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(code)
	if v != nil {
		json.NewEncoder(w).Encode(v)
	}
}

func fail(w http.ResponseWriter, code int, msg string) {
	reply(w, code, obj{"errorMessages": []string{msg}, "errors": obj{}})
}

func (s *Server) find(key string) *issue {
	for _, i := range s.issues {
		if i.key == key || i.id == key {
			return i
		}
	}
	return nil
}

func (s *Server) versionByID(id string) *jira.Version {
	for _, v := range s.versions {
		if v.ID == id {
			return v
		}
	}
	return &jira.Version{}
}

func statusJSON(id string) obj {
	return obj{"id": id, "name": statuses[id].name, "statusCategory": obj{"key": statuses[id].cat}}
}

func (s *Server) stub(key string) any {
	i := s.find(key)
	if i == nil {
		return nil
	}
	return obj{"id": i.id, "key": i.key, "fields": obj{"summary": i.summary, "status": statusJSON(i.status), "issuetype": typeJSON(i.typ)}}
}

func typeJSON(id string) obj {
	t := types[id]
	return obj{"id": id, "name": t.name, "subtask": t.subtask, "hierarchyLevel": t.level}
}

func (s *Server) json(i *issue, fields []string) obj {
	pk := strings.Split(i.key, "-")[0]
	pid := "100"
	if pk == "OPS" {
		pid = "101"
	}
	all := obj{
		"summary": i.summary, "status": statusJSON(i.status), "issuetype": typeJSON(i.typ),
		"assignee": user(i.assignee), "reporter": user(i.reporter),
		"priority": obj{"id": i.priority, "name": name(priorities, i.priority)},
		"project":  obj{"id": pid, "key": pk, "name": pk},
		"updated":  i.updated.Format(stamp), "labels": i.labels,
		"description": nil, "duedate": nil, "fixVersions": []any{}, "subtasks": []any{}, "issuelinks": []any{},
	}
	if i.desc != nil {
		all["description"] = raw(i.desc)
	}
	if i.due != "" {
		all["duedate"] = i.due
	}
	if i.parent != "" {
		all["parent"] = s.stub(i.parent)
	}
	var fix, subs, links []any
	for _, id := range i.fix {
		v := *s.versionByID(id)
		fix = append(fix, v)
	}
	for _, c := range s.issues {
		if c.parent == i.key && types[c.typ].subtask {
			subs = append(subs, s.stub(c.key))
		}
	}
	for k, rel := range i.links {
		links = append(links, obj{"type": obj{"inward": rel, "outward": rel}, "outwardIssue": s.stub(k)})
	}
	all["fixVersions"], all["subtasks"], all["issuelinks"] = fix, subs, links
	for _, f := range customFields {
		all[f.id] = i.custom[f.id]
	}
	out := obj{}
	for k, v := range all {
		if slices.Contains(fields, k) || slices.ContainsFunc(fields, func(f string) bool { return strings.HasPrefix(f, "*all") }) {
			out[k] = v
		}
	}
	return obj{"id": i.id, "key": i.key, "fields": out}
}

func options(os []opt, key string) []any {
	out := []any{}
	for _, o := range os {
		out = append(out, obj{"id": o.id, key: o.name})
	}
	return out
}

// meta lists the fields of an issue type, keyed by field id.
func (s *Server) meta(typ string, project string) map[string]obj {
	sys := func(name, typ, items, system string, required bool) obj {
		return obj{"name": name, "required": required, "operations": []string{"set"}, "schema": obj{"type": typ, "items": items, "system": system}}
	}
	m := map[string]obj{
		"summary":     sys("要約", "string", "", "summary", true),
		"description": sys("説明", "string", "", "description", false),
		"priority":    sys("優先度", "priority", "", "priority", false),
		"duedate":     sys("期限", "date", "", "duedate", false),
		"labels":      sys("ラベル", "array", "string", "labels", false),
		"assignee":    sys("担当者", "user", "", "assignee", false),
		"fixVersions": sys("修正バージョン", "array", "version", "fixVersions", false),
	}
	m["priority"]["allowedValues"] = options(priorities, "name")
	vs := []any{}
	if project == "APP" {
		for _, v := range s.versions {
			vs = append(vs, *v)
		}
	}
	m["fixVersions"]["allowedValues"] = vs
	for _, f := range customFields {
		if f.types != typ {
			continue
		}
		ops := []string{"set"}
		if f.typ == "any" {
			ops = []string{}
		}
		d := obj{"name": f.name, "required": false, "operations": ops,
			"schema": obj{"type": f.typ, "items": f.items, "custom": "com.atlassian.jira.plugin.system.customfieldtypes:" + f.custom}}
		if f.opts != nil {
			d["allowedValues"] = options(f.opts, "value")
		}
		m[f.id] = d
	}
	return m
}

func resolution() obj {
	return obj{"name": "解決状況", "required": true, "operations": []string{"set"}, "schema": obj{"type": "resolution", "system": "resolution"},
		"allowedValues": []any{obj{"id": "1", "name": "完了"}, obj{"id": "2", "name": "対応しない"}, obj{"id": "3", "name": "重複"}}}
}

func (s *Server) search(jql string) ([]*issue, error) {
	f, order, err := s.compile(jql)
	if err != nil {
		return nil, err
	}
	var out []*issue
	for _, i := range s.issues {
		if f(i) {
			out = append(out, i)
		}
	}
	sort.SliceStable(out, func(a, b int) bool {
		x, y := out[a], out[b]
		switch {
		case strings.HasPrefix(order, "updated"):
			return x.updated.After(y.updated)
		case strings.HasPrefix(order, "lastviewed"):
			return x.viewed > y.viewed
		}
		return x.rank < y.rank
	})
	return out, nil
}

func (s *Server) version(v *jira.Version) obj {
	n := map[string]int{}
	for _, i := range s.issues {
		if slices.Contains(i.fix, v.ID) {
			n[statuses[i.status].cat]++
		}
	}
	return obj{"id": v.ID, "name": v.Name, "description": v.Description, "releaseDate": v.ReleaseDate, "startDate": v.StartDate,
		"released": v.Released, "archived": v.Archived,
		"issuesStatusForFixVersion": obj{"unmapped": 0, "toDo": n["new"], "inProgress": n["indeterminate"], "done": n["done"]}}
}

func ids(v any, k string) (out []string) {
	l, _ := v.([]any)
	for _, e := range l {
		if m, ok := e.(obj); ok {
			id, _ := m[k].(string)
			out = append(out, id)
		}
	}
	return out
}

func (s *Server) set(i *issue, fields obj) string {
	str := func(v any) string { t, _ := v.(string); return t }
	sub := func(v any, k string) string { m, _ := v.(obj); return str(m[k]) }
	m := s.meta(i.typ, strings.Split(i.key, "-")[0])
	for k, v := range fields {
		if _, ok := m[k]; !ok && k != "resolution" {
			return "フィールド '" + k + "' は設定できません。"
		}
		switch k {
		case "summary":
			if str(v) == "" {
				return "要約を入力してください。"
			}
			i.summary = str(v)
		case "description":
			i.desc, _ = json.Marshal(v)
		case "duedate":
			i.due = str(v)
		case "priority":
			i.priority = sub(v, "id")
		case "assignee":
			i.assignee = sub(v, "accountId")
		case "labels":
			i.labels = nil
			for _, l := range v.([]any) {
				i.labels = append(i.labels, str(l))
			}
		case "fixVersions":
			i.fix = ids(v, "id")
		case "resolution":
		default:
			f := customFields[slices.IndexFunc(customFields, func(f field) bool { return f.id == k })]
			switch {
			case v == nil:
			case f.typ == "option":
				v = pick(k, sub(v, "id"))
			case f.items == "option":
				var l []any
				for _, id := range ids(v, "id") {
					l = append(l, pick(k, id))
				}
				v = l
			case f.typ == "user":
				v = user(sub(v, "accountId"))
			}
			i.custom[k] = v
		}
	}
	i.updated = time.Now()
	return ""
}

func (s *Server) routes() {
	h := func(p string, f func(w http.ResponseWriter, r *http.Request, in obj)) {
		s.mux.HandleFunc(p, func(w http.ResponseWriter, r *http.Request) {
			in := obj{}
			if r.Body != nil {
				json.NewDecoder(r.Body).Decode(&in)
			}
			f(w, r, in)
		})
	}
	on := func(p string, f func(w http.ResponseWriter, r *http.Request, in obj, i *issue)) {
		h(p, func(w http.ResponseWriter, r *http.Request, in obj) {
			i := s.find(r.PathValue("key"))
			if i == nil {
				fail(w, 404, "課題が存在しないか、閲覧する権限がありません。")
				return
			}
			f(w, r, in, i)
		})
	}
	h("GET /rest/api/3/myself", func(w http.ResponseWriter, r *http.Request, _ obj) { reply(w, 200, user(me)) })
	h("GET /rest/agile/1.0/board", func(w http.ResponseWriter, r *http.Request, _ obj) {
		reply(w, 200, obj{"isLast": true, "values": []any{boardJSON}})
	})
	h("GET /rest/agile/1.0/board/{id}", func(w http.ResponseWriter, r *http.Request, _ obj) { reply(w, 200, boardJSON) })
	h("GET /rest/agile/1.0/board/{id}/configuration", func(w http.ResponseWriter, r *http.Request, _ obj) {
		col := func(name string, max int, st ...string) obj {
			var ss []any
			for _, id := range st {
				ss = append(ss, obj{"id": id})
			}
			c := obj{"name": name, "statuses": ss}
			if max > 0 {
				c["max"] = max
			}
			return c
		}
		reply(w, 200, obj{"id": 1, "name": "APPカンバン", "filter": obj{"id": "1"}, "columnConfig": obj{"constraintType": "issueCount", "columns": []any{
			col("未着手", 0, "1"), col("進行中", 4, "2"), col("レビュー中", 2, "3", "4"), col("完了", 0, "5")}}})
	})
	h("POST /rest/api/3/search/jql", func(w http.ResponseWriter, r *http.Request, in obj) {
		jql, _ := in["jql"].(string)
		found, err := s.search(jql)
		if err != nil {
			fail(w, 400, err.Error())
			return
		}
		var fields []string
		l, _ := in["fields"].([]any)
		for _, f := range l {
			fields = append(fields, fmt.Sprint(f))
		}
		start := 0
		if t, ok := in["nextPageToken"].(string); ok {
			start, _ = strconv.Atoi(t)
		}
		n := 50
		if m, ok := in["maxResults"].(float64); ok {
			n = int(m)
		}
		end := min(len(found), start+n)
		res := []any{}
		for _, i := range found[start:end] {
			res = append(res, s.json(i, fields))
		}
		out := obj{"issues": res, "isLast": end == len(found)}
		if end < len(found) {
			out["nextPageToken"] = itoa(end)
		}
		reply(w, 200, out)
	})
	on("GET /rest/api/3/issue/{key}", func(w http.ResponseWriter, r *http.Request, _ obj, i *issue) {
		s.views++
		i.viewed = s.views
		out := s.json(i, strings.Split(r.FormValue("fields"), ","))
		if strings.Contains(r.FormValue("expand"), "editmeta") {
			m := s.meta(i.typ, strings.Split(i.key, "-")[0])
			names, schema := obj{}, obj{}
			for id, f := range m {
				names[id], schema[id] = f["name"], f["schema"]
			}
			out["editmeta"], out["names"], out["schema"] = obj{"fields": m}, names, schema
		}
		reply(w, 200, out)
	})
	on("PUT /rest/api/3/issue/{key}", func(w http.ResponseWriter, r *http.Request, in obj, i *issue) {
		if f, ok := in["fields"].(obj); ok {
			if msg := s.set(i, f); msg != "" {
				fail(w, 400, msg)
				return
			}
		}
		if u, ok := in["update"].(obj); ok {
			for _, op := range u["fixVersions"].([]any) {
				for verb, v := range op.(obj) {
					id := v.(obj)["id"].(string)
					i.fix = slices.DeleteFunc(i.fix, func(x string) bool { return x == id })
					if verb == "add" {
						i.fix = append(i.fix, id)
					}
				}
			}
		}
		reply(w, 204, nil)
	})
	on("PUT /rest/api/3/issue/{key}/assignee", func(w http.ResponseWriter, r *http.Request, in obj, i *issue) {
		i.assignee, _ = in["accountId"].(string)
		i.updated = time.Now()
		reply(w, 204, nil)
	})
	on("GET /rest/api/3/issue/{key}/transitions", func(w http.ResponseWriter, r *http.Request, _ obj, i *issue) {
		out := []any{}
		for _, id := range []string{"1", "2", "3", "4", "5"} {
			if id == i.status {
				continue
			}
			t := obj{"id": "t" + id, "name": statuses[id].name + "へ", "to": statusJSON(id), "fields": obj{}}
			if id == "5" && !types[i.typ].subtask {
				t["fields"] = obj{"resolution": resolution()}
			}
			out = append(out, t)
		}
		reply(w, 200, obj{"transitions": out})
	})
	on("POST /rest/api/3/issue/{key}/transitions", func(w http.ResponseWriter, r *http.Request, in obj, i *issue) {
		id, _ := in["transition"].(obj)["id"].(string)
		f, _ := in["fields"].(obj)
		if id == "t5" && !types[i.typ].subtask && f["resolution"] == nil {
			fail(w, 400, "解決状況を入力してください。")
			return
		}
		if msg := s.set(i, f); msg != "" {
			fail(w, 400, msg)
			return
		}
		i.status = strings.TrimPrefix(id, "t")
		reply(w, 204, nil)
	})
	on("GET /rest/api/3/issue/{key}/comment", func(w http.ResponseWriter, r *http.Request, _ obj, i *issue) {
		n, _ := strconv.Atoi(r.FormValue("maxResults"))
		out := []any{}
		for _, c := range slices.Backward(i.comments) {
			if len(out) < n {
				out = append(out, obj{"id": c.id, "author": user(c.author), "created": c.at.Format(stamp), "body": raw(c.body)})
			}
		}
		reply(w, 200, obj{"total": len(i.comments), "comments": out})
	})
	on("POST /rest/api/3/issue/{key}/comment", func(w http.ResponseWriter, r *http.Request, in obj, i *issue) {
		b, _ := json.Marshal(in["body"])
		s.lastID++
		i.comments = append(i.comments, comment{itoa(s.lastID), me, time.Now(), b})
		i.updated = time.Now()
		reply(w, 201, obj{})
	})
	h("GET /rest/api/3/issue/createmeta/{project}/issuetypes/{type}", func(w http.ResponseWriter, r *http.Request, _ obj) {
		out := []any{}
		for id, f := range s.meta(r.PathValue("type"), r.PathValue("project")) {
			f["fieldId"] = id
			out = append(out, f)
		}
		reply(w, 200, obj{"fields": out, "total": len(out)})
	})
	people := func(w http.ResponseWriter, r *http.Request, _ obj) {
		out := []any{}
		for _, u := range users {
			if strings.Contains(u.name, r.FormValue("query")) {
				out = append(out, user(u.id))
			}
		}
		reply(w, 200, out)
	}
	h("GET /rest/api/3/user/assignable/search", people)
	h("GET /rest/api/3/user/search", people)
	h("GET /rest/api/3/project/{key}", func(w http.ResponseWriter, r *http.Request, _ obj) {
		reply(w, 200, obj{"id": "100", "key": "APP", "name": "APP"})
	})
	h("GET /rest/api/3/project/{key}/version", func(w http.ResponseWriter, r *http.Request, _ obj) {
		n, _ := strconv.Atoi(r.FormValue("maxResults"))
		vals, total := []any{}, 0
		for _, v := range s.versions {
			if v.Released == (r.FormValue("status") == "released") {
				total++
				if len(vals) < n {
					vals = append(vals, s.version(v))
				}
			}
		}
		if strings.HasPrefix(r.FormValue("orderBy"), "-") {
			slices.Reverse(vals)
		}
		reply(w, 200, obj{"total": total, "isLast": len(vals) == total, "values": vals})
	})
	put := func(v *jira.Version, in obj) {
		for k, p := range map[string]*string{"name": &v.Name, "description": &v.Description, "releaseDate": &v.ReleaseDate, "startDate": &v.StartDate} {
			if x, ok := in[k]; ok {
				*p, _ = x.(string)
			}
		}
		if x, ok := in["released"].(bool); ok {
			v.Released = x
		}
	}
	admin := func(w http.ResponseWriter) bool {
		if s.ReadOnly {
			fail(w, 403, "このプロジェクトの管理者ではありません。")
		}
		return !s.ReadOnly
	}
	h("POST /rest/api/3/version", func(w http.ResponseWriter, r *http.Request, in obj) {
		if !admin(w) {
			return
		}
		s.lastID++
		v := &jira.Version{ID: itoa(s.lastID)}
		put(v, in)
		if slices.ContainsFunc(s.versions, func(o *jira.Version) bool { return o.Name == v.Name }) {
			fail(w, 400, "同じ名前のバージョンがあります。")
			return
		}
		s.versions = append(s.versions, v)
		reply(w, 201, s.version(v))
	})
	h("PUT /rest/api/3/version/{id}", func(w http.ResponseWriter, r *http.Request, in obj) {
		if admin(w) {
			v := s.versionByID(r.PathValue("id"))
			put(v, in)
			reply(w, 200, s.version(v))
		}
	})
	h("GET /rest/api/3/mypermissions", func(w http.ResponseWriter, r *http.Request, _ obj) {
		reply(w, 200, obj{"permissions": obj{"ADMINISTER_PROJECTS": obj{"havePermission": !s.ReadOnly}}})
	})
	h("GET /rest/api/3/jql/autocompletedata", func(w http.ResponseWriter, r *http.Request, _ obj) {
		word := func(vs ...string) (out []any) {
			for k := 0; k < len(vs); k += 2 {
				out = append(out, obj{"value": vs[k], "displayName": vs[k+1]})
			}
			return out
		}
		reply(w, 200, obj{
			"visibleFieldNames": word("assignee", "担当者", "fixVersion", "修正バージョン", "issuetype", "作業タイプ", "key", "キー", "labels", "ラベル",
				"parent", "親", "priority", "優先度", "project", "プロジェクト", "status", "状態", "statusCategory", "状態カテゴリ",
				"statusCategoryChangedDate", "カテゴリ変更日", "summary", "要約", "updated", "更新日"),
			"visibleFunctionNames": word("currentUser()", "currentUser()", "issueHistory()", "issueHistory()")})
	})
	h("GET /rest/api/3/jql/autocompletedata/suggestions", func(w http.ResponseWriter, r *http.Request, _ obj) {
		var names []string
		switch strings.ToLower(r.FormValue("fieldName")) {
		case "status":
			for _, id := range []string{"1", "2", "3", "4", "5"} {
				names = append(names, statuses[id].name)
			}
		case "priority":
			for _, p := range priorities {
				names = append(names, p.name)
			}
		case "project":
			names = []string{"APP", "OPS"}
		}
		out := []any{}
		for _, n := range names {
			if strings.HasPrefix(strings.ToLower(n), strings.ToLower(r.FormValue("fieldValue"))) {
				out = append(out, obj{"value": n, "displayName": n})
			}
		}
		reply(w, 200, obj{"results": out})
	})
}

var boardJSON = obj{"id": 1, "name": "APPカンバン", "type": "kanban", "location": obj{"projectKey": "APP", "displayName": "APP"}}
