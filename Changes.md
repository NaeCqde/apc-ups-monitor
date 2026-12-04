# 変更点

最新の変更(`refactor: one executable for the CLI and the daemon`)の内容です。このファイルはコミットごとに書き直します。

## やったこと

CLI とデーモンを**1つの実行ファイル**にしました。配布物は、プラットフォームごとに1ファイルだけになります。

- 常駐の実体は `apc-ups-monitor daemon run` で、別の実行ファイルではありません。`daemon install` は動いている `apc-ups-monitor` を `~/.local/bin/apc-ups-monitor`(Windows は `%LOCALAPPDATA%\apc-ups\bin\apc-ups-monitor.exe`)に複製し、LaunchAgent / Scheduled Task はその複製を `daemon run` 付きで起動します。以前は複製先の名前が `apc-ups-monitor-daemon` でした。
- 古いリリースが置いた複製(`apc-ups-monitor-daemon`、`apc-ups-monitor-daemon.exe`)は、もう誰も起動しません。`daemon install` は隣にあるのを見つけたら「古いので消してよい」と表示するだけにしました(勝手には消しません)。
- 名前の残りを片づけました。`apc-ups-monitor-daemon` を指していた文言を、デーモン(`apc-ups-monitor daemon run`)を指す言い方に直しました。
  - `crates/apc-ups-core/src/client.rs`、`crates/apc-ups-daemon/src/lib.rs`、`crates/apc-ups-daemon/src/ipc.rs` の説明と、二重起動のときのエラー(「すでに別のデーモンが待ち受けています」)。
  - `crates/apc-ups-core/src/ffi.rs` と `include/apc_ups.h`(cbindgen で作り直し)、`bindings/python/apc_ups.py` の docstring とエラー文言。
  - `crates/apc-ups-core/Cargo.toml` の feature のコメント。
- `README.md` を直しました。配布物は1つの実行ファイルで、`daemon install` の複製先が `apc-ups-monitor` になること、古い名前の複製は消してよいことを書きました。
- `.github/workflows/ci.yml` の説明のコメントが「2つのプログラム」のままだったので、1つに直しました。リリースの中身(ファイル名 `apc-ups-monitor-<platform>`)は変わりません。

## 確認したこと

- macOS: `cargo test --locked --workspace` が 61 件通り、`cargo clippy --workspace --all-targets -- -D warnings` が警告なしでした。
- `daemon install` のあと、LaunchAgent の `ProgramArguments` が `/Users/qwo/.local/bin/apc-ups-monitor` `daemon` `run` になり、`daemon status` がその複製に答えることを確認しました。
- Windows(実機、x86_64-pc-windows-msvc): `cargo test --locked` が 8 件通りました。`daemon install` で `%LOCALAPPDATA%\apc-ups\bin\apc-ups-monitor.exe` が置かれ、タスクの `<Command>` がそれを指すことを確認しました。
