package config

import (
	"os"
	"path/filepath"
	"testing"
)

func TestLoad(t *testing.T) {
	t.Setenv("MKJIRA_TOKEN", "")
	p := filepath.Join(t.TempDir(), "config.toml")
	load := func(s string) (*Config, error) {
		if err := os.WriteFile(p, []byte(s), 0o600); err != nil {
			t.Fatal(err)
		}
		return Load(p)
	}
	c, err := load("site='https://x.atlassian.net/'\nemail='a@b'\ntoken_command='printf \"secret\\nnote\"'\n")
	if err != nil || c.Site != "x.atlassian.net" || c.Token != "secret" || c.DoneDays != 14 {
		t.Fatalf("%+v %v", c, err)
	}
	for _, bad := range []string{
		"email='a@b'\n",
		"site='x.atlassian.net'\nemail='a@b'\n",
		"site='x.atlassian.net'\nemail='a@b'\ntypo=1\ntoken_command='echo x'\n",
		"site='x.atlassian.net@evil.example'\nemail='a@b'\ntoken_command='echo x'\n",
		"site='x.atlassian.net'\nemail='a@b'\ntoken_command='echo x'\nrefresh='1s'\n",
	} {
		if _, err := load(bad); err == nil {
			t.Errorf("accepted %q", bad)
		}
	}
}

func TestInitKeepsExisting(t *testing.T) {
	p := filepath.Join(t.TempDir(), "a", "config.toml")
	if err := Init(p); err != nil {
		t.Fatal(err)
	}
	if err := Init(p); err == nil {
		t.Error("replaced an existing file")
	}
}
