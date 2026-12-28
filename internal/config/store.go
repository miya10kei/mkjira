package config

import (
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
)

// Store keeps JSON files for one Jira site. An empty Store keeps nothing.
type Store struct{ state, cache string }

func NewStore(site string, cache bool) *Store {
	name := strings.Map(func(r rune) rune {
		if r == '/' || r == ':' {
			return '_'
		}
		return r
	}, site)
	s := &Store{state: filepath.Join(dir("XDG_STATE_HOME", ".local/state"), name)}
	if cache {
		s.cache = filepath.Join(dir("XDG_CACHE_HOME", ".cache"), name)
	}
	return s
}

// SavedTab is a JQL query the user keeps as a tab.
type SavedTab struct {
	Name string `json:"name"`
	JQL  string `json:"jql"`
}

type State struct {
	Board   int        `json:"board,omitempty"`
	Tabs    []SavedTab `json:"tabs,omitempty"`
	History []string   `json:"history,omitempty"`
}

func (s *Store) LoadState() (st State) {
	read(s.state, "state", &st)
	return st
}

func (s *Store) SaveState(st State) error          { return write(s.state, "state", st) }
func (s *Store) LoadCache(name string, v any) bool { return read(s.cache, name, v) }
func (s *Store) SaveCache(name string, v any) error {
	return write(s.cache, name, v)
}

func read(dir, name string, v any) bool {
	if dir == "" {
		return false
	}
	b, err := os.ReadFile(filepath.Join(dir, name+".json"))
	return err == nil && json.Unmarshal(b, v) == nil
}

func write(dir, name string, v any) error {
	if dir == "" {
		return nil
	}
	if err := os.MkdirAll(dir, 0o700); err != nil {
		return err
	}
	b, err := json.Marshal(v)
	if err != nil {
		return err
	}
	// Written to a temporary file first so that two running copies cannot leave half a file.
	f, err := os.CreateTemp(dir, name+"-*.tmp") // created with mode 0600
	if err != nil {
		return err
	}
	defer os.Remove(f.Name())
	if _, err = f.Write(b); err != nil {
		f.Close()
		return err
	}
	if err = f.Close(); err != nil {
		return err
	}
	return os.Rename(f.Name(), filepath.Join(dir, name+".json"))
}
