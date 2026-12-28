// mkjira is a small terminal client for Jira Cloud.
package main

import (
	"context"
	"flag"
	"fmt"
	"net/http"
	"os"
	"runtime/debug"
	"time"

	"github.com/gdamore/tcell/v2"

	"github.com/miya10kei/mkjira/internal/config"
	"github.com/miya10kei/mkjira/internal/demo"
	"github.com/miya10kei/mkjira/internal/jira"
	"github.com/miya10kei/mkjira/internal/ui"
)

var version = "dev"

const usage = `mkjira - Jira Cloud の軽量TUI

  mkjira           起動
  mkjira --demo    接続せずに架空の課題で試す
  mkjira init      設定ファイルのひな形を作る
  mkjira check     接続と権限を確認する（読み取りのみ）

オプション:
`

func main() {
	if err := run(); err != nil {
		fmt.Fprintln(os.Stderr, "mkjira:", err)
		os.Exit(1)
	}
}

func run() error {
	isDemo := flag.Bool("demo", false, "架空の課題で試す")
	path := flag.String("config", config.Path(), "設定ファイル")
	showVersion := flag.Bool("version", false, "バージョンを表示する")
	flag.Usage = func() {
		fmt.Fprint(flag.CommandLine.Output(), usage)
		flag.PrintDefaults()
	}
	flag.Parse()
	if *showVersion {
		fmt.Println(version)
		return nil
	}
	switch flag.Arg(0) {
	case "", "check":
	case "init":
		if err := config.Init(*path); err != nil {
			return err
		}
		fmt.Println("作成しました:", *path)
		return nil
	default:
		flag.Usage()
		return fmt.Errorf("不明なコマンドです: %s", flag.Arg(0))
	}

	var cfg *config.Config
	var client *jira.Client
	store := &config.Store{}
	if *isDemo {
		cfg = &config.Config{Site: "demo.atlassian.net", Board: 1}
		if err := cfg.Defaults(); err != nil {
			return err
		}
		client = &jira.Client{Base: "https://demo.invalid", HTTP: &http.Client{Transport: demo.New()}}
	} else {
		var err error
		if cfg, err = config.Load(*path); err != nil {
			return err
		}
		store = config.NewStore(cfg.Site, cfg.Cache == nil || *cfg.Cache)
		client = &jira.Client{Base: cfg.APIBase(), Email: cfg.Email, Token: cfg.Token, HTTP: httpClient()}
	}
	if flag.Arg(0) == "check" {
		return check(client, cfg)
	}

	// Collect garbage sooner: the heap is small, so this costs little CPU and keeps memory low.
	debug.SetGCPercent(50)
	scr, err := tcell.NewScreen()
	if err != nil {
		return err
	}
	if err := scr.Init(); err != nil {
		return err
	}
	defer scr.Fini()
	app := ui.New(scr, client, cfg, store)
	app.Demo = *isDemo
	app.Run()
	return nil
}

func httpClient() *http.Client {
	tr := http.DefaultTransport.(*http.Transport).Clone()
	tr.MaxIdleConnsPerHost = 2
	return &http.Client{Transport: tr, Timeout: 60 * time.Second}
}

// check makes one read of each API that mkjira depends on.
func check(c *jira.Client, cfg *config.Config) error {
	ctx, cancel := context.WithTimeout(context.Background(), time.Minute)
	defer cancel()
	failed := false
	report := func(what string, err error, ok string) {
		if err != nil {
			failed = true
			ok = "NG  " + err.Error()
		} else {
			ok = "OK  " + ok
		}
		fmt.Printf("%s: %s\n", what, ok)
	}
	me, err := c.Myself(ctx)
	report("認証", err, me.DisplayName)
	if err != nil {
		return fmt.Errorf("接続を確認できませんでした")
	}
	boards, err := c.Boards(ctx)
	report("ボード", err, fmt.Sprintf("%d件", len(boards)))
	id := cfg.Board
	if id == 0 && len(boards) > 0 {
		id = boards[0].ID
	}
	if id > 0 {
		b, err := c.BoardConfig(ctx, id)
		report("ボード設定", err, fmt.Sprintf("%s (id %d、%d列)", b.Name, id, len(b.ColumnConfig.Columns)))
		if err == nil {
			l, _, err := c.Search(ctx, "filter = "+b.Filter.ID+" ORDER BY Rank ASC", jira.ListFields, 1)
			report("課題の検索", err, "")
			if len(l) > 0 {
				_, err = c.Detail(ctx, l[0].Key)
				report("課題の詳細", err, "")
				_, err = c.Transitions(ctx, l[0].Key)
				report("状態の遷移", err, "")
				p := l[0].Fields.Project.Key
				_, err = c.Versions(ctx, p, "unreleased", "sequence", 1)
				report("バージョン", err, "")
				admin, err := c.CanAdminProject(ctx, p)
				report("リリースの権限", err, map[bool]string{true: "あり", false: "なし (閲覧のみ)"}[admin])
			}
		}
	}
	if failed {
		return fmt.Errorf("一部の確認に失敗しました")
	}
	return nil
}
