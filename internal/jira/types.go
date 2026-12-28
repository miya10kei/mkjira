package jira

import (
	"bytes"
	"encoding/json"
	"strings"
	"time"
)

type User struct {
	AccountID   string `json:"accountId"`
	DisplayName string `json:"displayName"`
}

type Category struct {
	Key string `json:"key"` // new, indeterminate, done
}

type Status struct {
	ID       string   `json:"id"`
	Name     string   `json:"name"`
	Category Category `json:"statusCategory"`
}

func (s Status) Done() bool { return s.Category.Key == "done" }

type Named struct {
	ID   string `json:"id"`
	Name string `json:"name"`
}

type IssueType struct {
	ID             string `json:"id"`
	Name           string `json:"name"`
	Subtask        bool   `json:"subtask"`
	HierarchyLevel int    `json:"hierarchyLevel"`
}

type Project struct {
	ID   string `json:"id"`
	Key  string `json:"key"`
	Name string `json:"name"`
}

type Fields struct {
	Summary     string          `json:"summary"`
	Status      Status          `json:"status"`
	Assignee    *User           `json:"assignee,omitempty"`
	Reporter    *User           `json:"reporter,omitempty"`
	Priority    *Named          `json:"priority,omitempty"`
	Type        IssueType       `json:"issuetype"`
	Project     Project         `json:"project"`
	Parent      *Issue          `json:"parent,omitempty"`
	Updated     Time            `json:"updated"`
	DueDate     string          `json:"duedate,omitempty"`
	Labels      []string        `json:"labels,omitempty"`
	FixVersions []Version       `json:"fixVersions,omitempty"`
	Description json.RawMessage `json:"description,omitempty"`
	Subtasks    []*Issue        `json:"subtasks,omitempty"`
	Links       []Link          `json:"issuelinks,omitempty"`
}

type Issue struct {
	ID     string `json:"id"`
	Key    string `json:"key"`
	Fields Fields `json:"fields"`
}

type Link struct {
	Type struct {
		Inward  string `json:"inward"`
		Outward string `json:"outward"`
	} `json:"type"`
	Inward  *Issue `json:"inwardIssue,omitempty"`
	Outward *Issue `json:"outwardIssue,omitempty"`
}

// Time parses the timestamp format Jira uses ("2006-01-02T15:04:05.000+0900").
type Time struct{ time.Time }

func ParseTime(s string) (time.Time, error) {
	t, err := time.Parse("2006-01-02T15:04:05.999-0700", s)
	if err != nil {
		t, err = time.Parse(time.RFC3339, s)
	}
	return t, err
}

func (t *Time) UnmarshalJSON(b []byte) error {
	var s string
	if json.Unmarshal(b, &s) != nil || s == "" {
		return nil
	}
	if v, err := ParseTime(s); err == nil {
		t.Time = v
	}
	return nil
}

func (t Time) MarshalJSON() ([]byte, error) {
	if t.IsZero() {
		return []byte("null"), nil
	}
	return json.Marshal(t.Format("2006-01-02T15:04:05.000-0700"))
}

type Schema struct {
	Type   string `json:"type"`
	Items  string `json:"items"`
	System string `json:"system"`
	Custom string `json:"custom"`
}

// CustomType is the last part of the custom field type key ("textarea", "select" ...).
func (s Schema) CustomType() string { return s.Custom[strings.LastIndex(s.Custom, ":")+1:] }

type Option struct {
	ID       string `json:"id"`
	Name     string `json:"name"`
	Value    string `json:"value"`
	Released bool   `json:"released"`
	Archived bool   `json:"archived"`
}

func (o Option) Label() string {
	if o.Name != "" {
		return o.Name
	}
	return o.Value
}

type FieldMeta struct {
	ID         string   `json:"fieldId"`
	Key        string   `json:"key"`
	Name       string   `json:"name"`
	Required   bool     `json:"required"`
	HasDefault bool     `json:"hasDefaultValue"`
	Operations []string `json:"operations"`
	Schema     Schema   `json:"schema"`
	Allowed    []Option `json:"-"`
	HasAllowed bool     `json:"-"`
}

func (f *FieldMeta) UnmarshalJSON(b []byte) error {
	type plain FieldMeta
	aux := struct {
		*plain
		Allowed []json.RawMessage `json:"allowedValues"`
	}{plain: (*plain)(f)}
	if err := json.Unmarshal(b, &aux); err != nil {
		return err
	}
	f.HasAllowed = aux.Allowed != nil
	for _, r := range aux.Allowed {
		// Some field types return bare strings or other shapes; those are skipped.
		var o Option
		if json.Unmarshal(r, &o) == nil && o.ID != "" {
			f.Allowed = append(f.Allowed, o)
		}
	}
	return nil
}

// Detail is a single issue with every field, plus what can be edited on it.
type Detail struct {
	Issue
	Raw    map[string]json.RawMessage
	Names  map[string]string
	Schema map[string]Schema
	Edit   map[string]FieldMeta
}

func (d *Detail) UnmarshalJSON(b []byte) error {
	if err := json.Unmarshal(b, &d.Issue); err != nil {
		return err
	}
	var aux struct {
		Fields   map[string]json.RawMessage `json:"fields"`
		Names    map[string]string          `json:"names"`
		Schema   map[string]Schema          `json:"schema"`
		EditMeta struct {
			Fields map[string]FieldMeta `json:"fields"`
		} `json:"editmeta"`
	}
	if err := json.Unmarshal(b, &aux); err != nil {
		return err
	}
	d.Raw, d.Names, d.Schema, d.Edit = aux.Fields, aux.Names, aux.Schema, aux.EditMeta.Fields
	for id, m := range d.Edit {
		m.ID = id
		d.Edit[id] = m
	}
	return nil
}

type Transition struct {
	ID     string               `json:"id"`
	Name   string               `json:"name"`
	To     Status               `json:"to"`
	Fields map[string]FieldMeta `json:"fields"`
}

type Comment struct {
	ID      string          `json:"id"`
	Author  User            `json:"author"`
	Created Time            `json:"created"`
	Body    json.RawMessage `json:"body"`
}

type Comments struct {
	Total    int       `json:"total"`
	Comments []Comment `json:"comments"`
}

type Board struct {
	ID       int    `json:"id"`
	Name     string `json:"name"`
	Type     string `json:"type"`
	Location struct {
		ProjectKey string `json:"projectKey"`
		Name       string `json:"displayName"`
	} `json:"location"`
}

type Column struct {
	Name     string `json:"name"`
	Min      int    `json:"min,omitempty"`
	Max      int    `json:"max,omitempty"`
	Statuses []struct {
		ID string `json:"id"`
	} `json:"statuses"`
}

func (c Column) Has(statusID string) bool {
	for _, s := range c.Statuses {
		if s.ID == statusID {
			return true
		}
	}
	return false
}

type BoardConfig struct {
	ID     int    `json:"id"`
	Name   string `json:"name"`
	Filter struct {
		ID string `json:"id"`
	} `json:"filter"`
	SubQuery struct {
		Query string `json:"query"`
	} `json:"subQuery"`
	ColumnConfig struct {
		Columns    []Column `json:"columns"`
		Constraint string   `json:"constraintType"` // none, issueCount, issueCountExclSubs
	} `json:"columnConfig"`
}

type Version struct {
	ID          string `json:"id"`
	Name        string `json:"name"`
	Description string `json:"description,omitempty"`
	StartDate   string `json:"startDate,omitempty"`
	ReleaseDate string `json:"releaseDate,omitempty"`
	Released    bool   `json:"released"`
	Archived    bool   `json:"archived"`
	Count       *struct {
		Unmapped int `json:"unmapped"`
		ToDo     int `json:"toDo"`
		Progress int `json:"inProgress"`
		Done     int `json:"done"`
	} `json:"issuesStatusForFixVersion,omitempty"`
}

type VersionPage struct {
	Total  int       `json:"total"`
	IsLast bool      `json:"isLast"`
	Values []Version `json:"values"`
}

// IsNull reports whether a raw field value is absent or empty.
func IsNull(r json.RawMessage) bool {
	r = bytes.TrimSpace(r)
	return len(r) == 0 || bytes.Equal(r, []byte("null")) || bytes.Equal(r, []byte("[]")) || bytes.Equal(r, []byte(`""`))
}
