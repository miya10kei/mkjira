// Package config reads the user's settings and keeps small state files.
package config

import (
	"errors"
	"fmt"
	"io/fs"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"time"

	"github.com/BurntSushi/toml"
)

type Config struct {
	Site         string `toml:"site"` // example.atlassian.net
	Email        string `toml:"email"`
	TokenCommand string `toml:"token_command"` // prints the API token
	CloudID      string `toml:"cloud_id"`      // only for API tokens with scopes
	Board        int    `toml:"board"`
	Project      string `toml:"project"`   // project of the release tab; default: the board's
	DoneDays     int    `toml:"done_days"` // how long finished issues stay on the board
	Refresh      string `toml:"refresh"`   // "5m"; "0" turns it off
	Cache        *bool  `toml:"cache"`
	Epics        bool   `toml:"epics"` // show epics as cards on the board

	Token        string        `toml:"-"`
	RefreshEvery time.Duration `toml:"-"`
}

const Template = `# mkjira の設定
site  = "example.atlassian.net"
email = "you@example.com"

# APIトークンを出力するコマンド。環境変数 MKJIRA_TOKEN があればそちらを使う。
# 発行: https://id.atlassian.com/manage-profile/security/api-tokens
token_command = "pass show jira/token"

# スコープ付きのAPIトークンを使う場合だけ指定する
# cloud_id = ""

# 省略すると起動時に選ぶ
# board = 1

# リリースタブの対象。省略するとボードのプロジェクト
# project = "APP"

# epics     = false  # エピックもボードに並べる（ツリーには常に出る）
# done_days = 14     # 完了した課題をボードに残す日数
# refresh   = "5m"   # 表示中のタブの自動更新。"0" で止める
# cache     = true   # 課題を手元に保存し、起動直後とオフライン時に表示する
`

func Path() string { return filepath.Join(dir("XDG_CONFIG_HOME", ".config"), "config.toml") }

func dir(env, def string) string {
	base := os.Getenv(env)
	if base == "" {
		home, _ := os.UserHomeDir()
		base = filepath.Join(home, def)
	}
	return filepath.Join(base, "mkjira")
}

// Init writes the settings template and refuses to replace an existing file.
func Init(path string) error {
	if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
		return err
	}
	f, err := os.OpenFile(path, os.O_WRONLY|os.O_CREATE|os.O_EXCL, 0o600)
	if err != nil {
		return err
	}
	defer f.Close()
	_, err = f.WriteString(Template)
	return err
}

func Load(path string) (*Config, error) {
	var c Config
	md, err := toml.DecodeFile(path, &c)
	if errors.Is(err, fs.ErrNotExist) {
		return nil, fmt.Errorf("設定ファイルがありません: %s\n`mkjira init` でひな形を作れます", path)
	}
	if err != nil {
		return nil, fmt.Errorf("設定ファイルを読めません: %w", err)
	}
	if u := md.Undecoded(); len(u) > 0 {
		return nil, fmt.Errorf("設定ファイルに不明な項目があります: %v", u)
	}
	c.Site = strings.TrimRight(strings.TrimPrefix(strings.TrimSpace(c.Site), "https://"), "/")
	if c.Site == "" || c.Email == "" {
		return nil, errors.New("設定ファイルに site と email が必要です")
	}
	if strings.ContainsAny(c.Site, "/ @?#") || strings.HasPrefix(c.Site, "http:") {
		return nil, fmt.Errorf("site はホスト名だけを書いてください: %q", c.Site)
	}
	if err := c.Defaults(); err != nil {
		return nil, err
	}
	c.Token, err = token(c.TokenCommand)
	return &c, err
}

func (c *Config) Defaults() error {
	if c.DoneDays <= 0 {
		c.DoneDays = 14
	}
	switch c.Refresh {
	case "":
		c.RefreshEvery = 5 * time.Minute
	case "0":
	default:
		d, err := time.ParseDuration(c.Refresh)
		if err != nil || d < 30*time.Second {
			return fmt.Errorf("refresh は 30s 以上の時間か \"0\" にしてください: %q", c.Refresh)
		}
		c.RefreshEvery = d
	}
	return nil
}

func (c *Config) APIBase() string {
	if c.CloudID != "" {
		return "https://api.atlassian.com/ex/jira/" + c.CloudID
	}
	return "https://" + c.Site
}

func token(command string) (string, error) {
	if t := strings.TrimSpace(os.Getenv("MKJIRA_TOKEN")); t != "" {
		return t, nil
	}
	if command == "" {
		return "", errors.New("APIトークンがありません。MKJIRA_TOKEN か token_command を設定してください")
	}
	cmd := exec.Command("sh", "-c", command)
	cmd.Stdin, cmd.Stderr = os.Stdin, os.Stderr
	out, err := cmd.Output()
	if err != nil {
		return "", fmt.Errorf("token_command が失敗しました: %w", err)
	}
	// Password managers often print notes after the first line.
	t, _, _ := strings.Cut(strings.TrimSpace(string(out)), "\n")
	if t == "" {
		return "", errors.New("token_command が何も出力しませんでした")
	}
	return strings.TrimSpace(t), nil
}
