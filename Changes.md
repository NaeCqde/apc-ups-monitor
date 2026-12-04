# 変更点

最新の変更(`windows: register the logon task with its arguments`)の内容です。このファイルはコミットごとに書き直します。

## やったこと

Windows の常駐登録が `daemon run` を渡せていなかったのを直しました。あわせて、入れ替えのときの競合と、Windows 側の clippy の指摘を直しました。

- ログオン時のタスクを `schtasks /TR` ではなく PowerShell の `New-ScheduledTaskAction -Execute <exe> -Argument 'daemon run'` + `Register-ScheduledTask` で作るようにしました。`schtasks` は引用符付きのコマンドを受け取ると `<Command>` に丸ごと入れ、後ろの `daemon run` を捨ててしまうため、タスクが引数なしでプログラムを起動していました(その場合 CLI が使い方を出して終わるだけで、デーモンは動きません)。`-RunLevel Limited` で権限は今までと同じ、失敗したときは今までどおり `Run` キーに `"<exe>" daemon run` を書きます。
- 置き換えの書き込みを最大 20 回(0.5 秒間隔)やり直すようにしました。止めたばかりのデーモンはイメージを掴んだままで、Windows は実行中の実行ファイルの置き換えを拒否する(`os error 5`)ので、1 回で諦めると `daemon install` が失敗していました。
- 文言を直しました。`schtasks failed` → `the logon task failed`、`(no administrator rights: schtasks was denied)` → `(no administrator rights: the task was denied)`。
- `crates/apc-ups-daemon/src/lib.rs` の `log_file()` から不要な `return` を削りました(Windows 向け clippy の `needless_return`)。
- CI のテストのジョブで、3 つの OS それぞれで `cargo clippy --locked --all-targets -- -D warnings` を流すようにしました。macOS だけで見ていたので、Windows 向けのコードの警告が残っていました。

## 確認したこと

- macOS: `cargo test`(61 件)、`cargo clippy --all-targets -- -D warnings` が通りました。
- `cargo clippy --target x86_64-pc-windows-msvc --all-targets -- -D warnings` が警告なしで通りました(Windows 向けのコードも含む)。
- Windows(x86_64-pc-windows-msvc、実機): `daemon install` でタスクの `<Command>` と `<Arguments>daemon run</Arguments>` が分かれて登録され、起動したデーモンに `status` が答えることを確認しました。
