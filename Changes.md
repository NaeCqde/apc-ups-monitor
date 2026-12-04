# 変更点

最新の変更(`cli: run the daemon as `daemon run` of the same executable`)の内容です。このファイルはコミットごとに書き直します。

## やったこと

配布する実行ファイルを 1 本にしました。常駐するデーモンは `apc-ups-monitor daemon run` として同じバイナリで動きます。

- デーモンの本体を `crates/apc-ups-daemon/src/main.rs` から `src/cli.rs` へ移し、`pub fn run_from<I: IntoIterator<Item = OsString>>(cli: I) -> ExitCode` を公開しました。中身は今までどおりです(clap で `--socket` と `--config` を読み、`current_thread` のランタイムで `Daemon::start` → シグナル待ち → `stop`。エラーの終了コードも文言も同じ)。
- `apc-ups-monitor` は clap を走らせる前に引数を見て、`daemon run` ならそのままデーモンになります(`crates/apc-ups-cli/src/main.rs` の `run_daemon`)。`argv[0]` は引き継ぎ、残りを渡します。それ以外は今までどおりの CLI です。
- `apc-ups-monitor-daemon` のバイナリは無くしました(`crates/apc-ups-daemon` はライブラリだけ。`[[bin]]` と `src/main.rs` を削除)。CI の `PROGRAMS` も `apc-ups-monitor` だけになったので、リリースの添付は 1 プラットフォームにつき 1 本(`<プラットフォーム>` とその `.sha256`)です。
- `daemon install` は隣の `apc-ups-monitor-daemon` を探さず、`std::env::current_exe()` を写します。macOS は launchd の `ProgramArguments` を「写したファイル」+ `daemon` + `run` に、Windows はタスクの `/TR` と `Run` キーの値を `"<写した exe>" daemon run` にしました。`start` が直接起動するときも `daemon run` を渡します。ラベル・ソケット名・ログのファイル名・写す先は変えていません(既存のインストールからそのまま繋がります)。
- 文言を合わせました。`--direct` と `daemon` の説明、`cannot reach the daemon at ...`、`daemon install` の説明、Windows・macOS のエラーメッセージです。
- README を 1 本の実行ファイルに合わせて直しました(構成表、ビルド、Daemon の節、ソースの並び、`--socket` / `--config` の上書き、設定の再読み込み、launchd / Scheduled Task の節)。

## 確認したこと

- `cargo build --release`、`cargo test`(61 件)、`cargo clippy --all-targets -- -D warnings` が macOS で通りました。警告はありません。
- `./target/release/apc-ups-monitor --version` が `apc-ups-monitor 0.1.0` を出します。
- `./target/release/apc-ups-monitor daemon run --socket ~/apc-merge.sock` でソケットができ、`status` が答えました(このホストの UPS は本番のデーモンが掴んでいるので「exclusive access」の警告は出ます)。`kill` で停止し、ソケットも消えました。
