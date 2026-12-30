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
mkjira --demo       # 接続せずに架空の課題で試す
mkjira auth login   # 接続先とAPIトークンを設定する
mkjira check        # 接続と権限を確認する（読み取りのみ）
mkjira              # 起動
```

### 認証

`mkjira auth login` が、サイト、メールアドレス、APIトークンを順に尋ね、接続を確かめてから保存します。
トークンは <https://id.atlassian.com/manage-profile/security/api-tokens> で発行します。スコープ付きのトークンも使えます。

- 接続先は `~/.config/mkjira/config.toml` に書きます。ほかの設定とコメントは残します。
- トークンは `~/.local/state/mkjira/<サイト>/token` に、本人だけが読める平文で保存します。
- `mkjira auth status` は接続先と接続の可否を表示し、`mkjira auth logout` は保存したトークンを消します。
- 対話せずに設定する場合は、トークンを標準入力で渡します:
  `pass show jira/token | mkjira auth login --site example.atlassian.net --email you@example.com`

トークンは、環境変数 `MKJIRA_TOKEN`、保存したトークン、設定の `token_command`（例: `pass show jira/token`）の順に探します。
平文で保存したくない場合は、`mkjira init` で作った設定に `site`、`email`、`token_command` を書いてください。

### 補完

`~/.zshrc` の `compinit` より後に書きます。bashとfishにも対応しています。

```sh
source <(mkjira completion zsh)
```

## 画面

| キー | 内容 |
|---|---|
| `1` ボード | 列を縦に積み、列の中で親、タスク、サブタスクをインデントして表示。`H`/`L` で隣の列へ移す。最初は自分の課題だけを表示し、`m` で全員の課題と切り替える |
| `2` リリース | 進み具合の確認、作成、編集、リリースの実行 |
| `3` 最近 | 最近見た課題 |
| `:` | JQL検索。`Ctrl-s` でタブに保存 |

どの画面でも `Enter` 詳細、`t` 状態、`a` 担当、`f` フィールド、`v` 修正バージョン、`c` コメント、`e` 本文、
`o` ブラウザ、`/` 絞り込み。すべてのキーは `?` で確認できます。

## 動作の仕様

- 描画はキー入力とデータの受信時だけ行います。自動更新は表示中のタブだけです（既定は5分ごと）。
- 一覧は最大500件です。それより多いときは件数に `+` が付きます。
- 課題の行には、作業タイプの名前の先頭（バグ、タス、サブなど）を出します。正式な名前はプレビューと詳細に出ます。
- ボードの列は、進行中、未着手、完了の順に並べます。`H`/`L` の移動先は、Jiraのボードの列の順です。完了の列は閉じておき、`Enter` か `l` で開きます。
- ボードでは、別の列にある親も、階層がわかるよう薄い色で出します。件数と列の上限には数えません。
- エピックはボードでは親の行としてだけ出します（設定 `epics = true` で通常の課題として表示）。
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
