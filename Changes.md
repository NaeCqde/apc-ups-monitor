# 変更点

最新の変更(`cli: drop the note about an older release's daemon copy`)の内容です。このファイルはコミットごとに書き直します。

## やったこと

`daemon install` が、古いリリースが置いた複製(`apc-ups-monitor-daemon`)を見つけたときに出す案内をやめました。表示しなくてよいという判断です。

- `crates/apc-ups-cli/src/daemon_cmd/macos.rs` と `crates/apc-ups-cli/src/daemon_cmd/windows.rs` から、古い複製を探して `note: ... is from an older release and is no longer used; delete it` を出す処理を削りました。
- `README.md` の説明は、案内を出すとは書かず「古い名前の複製はもう誰も起動しないので消してよい」だけにしました。

## 確認したこと

- macOS: `cargo test --locked --workspace` が 61 件通り、`cargo clippy --workspace --all-targets -- -D warnings` が警告なしでした(`dir` は今も使っているので未使用の警告も出ません)。
- `cargo clippy --target x86_64-pc-windows-msvc --all-targets -- -D warnings` が警告なしでした。
- `daemon install` の出力が `signed ...` と `installed ... and loaded ...` の 2 行だけになることを macOS で確認しました。
