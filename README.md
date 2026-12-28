# mkjira

縦長の狭いペインで使う、Jira Cloud の軽量TUI。

## インストール

[mise](https://mise.jdx.dev/)で入れる場合（最初のリリースを公開した後）:

```sh
mise use -g github:miya10kei/mkjira
```

対応環境はLinux（x86_64、arm64）とmacOS（arm64）です。ソースから入れるには、Rust 1.98以降とCコンパイラが必要です。

```sh
cargo install --locked --path .
```

## 使い方

```sh
mkjira --demo   # 接続せずに架空の課題で試す
mkjira init     # ~/.config/mkjira/config.toml を作る
mkjira check    # 接続と権限を確認する（読み取りのみ）
mkjira          # 起動
```

`config.toml` に `site` と `email` を書き、APIトークンを `token_command`（例: `pass show jira/token`）か
環境変数 `MKJIRA_TOKEN` で渡します。トークンは <https://id.atlassian.com/manage-profile/security/api-tokens> で発行します。
スコープ付きトークンを使う場合は `cloud_id` も必要です。そのほかの設定は `mkjira init` が作るひな形にあります。

## 画面

| キー | 内容 |
|---|---|
| `1` ボード | 列を縦に積んで表示。`H`/`L` で隣の列へ移す |
| `2` ツリー | 親、タスク、サブタスクをインデントして表示 |
| `3` リリース | 進み具合の確認、作成、編集、リリースの実行 |
| `4` 自分 / `5` 最近 | 自分の未完了の課題 / 最近見た課題 |
| `:` | JQL検索。`Ctrl-s` でタブに保存 |

どの画面でも `Enter` 詳細、`t` 状態、`a` 担当、`f` フィールド、`v` 修正バージョン、`c` コメント、`e` 本文、
`o` ブラウザ、`/` 絞り込み。すべてのキーは `?` で確認できます。

## 動作の仕様

- 描画はキー入力とデータの受信時だけ行います。自動更新は表示中のタブだけです（既定は5分ごと）。
- 一覧は最大500件です。それより多いときは件数に `+` が付きます。
- エピックはボードに出しません（設定 `epics = true` で表示）。
- 表、画像、メンションなどを含む文章は、書式が失われるため編集できません。ブラウザで編集してください。
- 選択式の入れ子や複数ユーザーなど、一部のカスタムフィールドは表示のみです。
- リリース時に課題を別のバージョンへ移す処理は1件ずつ行います。途中で失敗した場合はリリースせずに止まります。
- 課題の一覧は `~/.cache/mkjira` に本人だけが読める権限で保存します。`cache = false` で止められます。
- 追加したタブとJQLの履歴は `~/.local/state/mkjira` に保存します。
- `Ctrl-b` は herdr の既定プレフィックスなので使いません。

## 開発

```sh
cargo test
cargo clippy --all-targets -- -D warnings
```

`src/jira.rs` がAPIクライアント、`src/ui` が画面、`src/demo.rs` がメモリ上の模擬Jira（デモとテストで使用）です。

`Cargo.toml` の `version` を上げて `main` に入れると、GitHub Actionsが3環境分をビルドし、`v<version>` のリリースとして公開します。
