# 変更点

最新の変更(`windows: run over a named pipe and register a logon task`)の内容です。このファイルはコミットごとに書き直します。

## やったこと

Windows でもデーモンと CLI が動くようにしました。IPC をプラットフォームごとに切り替え、常駐登録は Scheduled Task に、CI に Windows のテストとビルドを足しました。

- IPC を `crates/apc-ups-daemon/src/ipc.rs` にまとめました。待ち受けの `accept` は取り消し安全にしてあります(クライアントが切れた・停止した、で `select!` が accept を捨ててもインスタンスを失わない)。クライアント側はパイプが一時的に全部埋まっていた場合(`ERROR_PIPE_BUSY`)に 20 ms × 50 回まで建て直します。macOS・Linux は Unix ドメインソケット(権限は今までどおり 0700 / 0600)、Windows は名前付きパイプ `\\.\pipe\apc-ups-monitor-daemon-<ユーザー名>` です。`first_pipe_instance` を使うので二重起動はできず、待ち受けは常に 1 本用意し、接続はローカルのみ受け付けます。CLI と Python・C の各バインディングも同じ経路を使います。
- 保存先をプラットフォームで分けました。Windows は `HOME` が無いので、設定が `%LOCALAPPDATA%\apc-ups\config.toml`、記録が `%LOCALAPPDATA%\apc-ups\records|events\`、デーモンのログが `%LOCALAPPDATA%\apc-ups\logs\apc-ups-monitor-daemon.log` です(`record.dir` の既定も `%LOCALAPPDATA%\apc-ups`。`~/` の展開は `HOME` が無ければ `USERPROFILE` を使います)。`HOME` がある環境では今までどおり macOS のパスです。`APC_UPS_CONFIG`、`APC_UPS_LOG`、`APC_UPS_SOCKET`(Windows ではパイプ名)で上書きできます。
- シグナルを分けました。Unix は SIGTERM / SIGINT / SIGHUP、Windows は Ctrl+C と、パイプ経由の `shutdown` 要求です。設定の再読み込みは Windows でシグナルが使えないので `config reload` 要求で行います(Unix も同じ要求で再読み込みできます)。
- `apc-ups-monitor daemon` を OS ごとのモジュールに分けました(`daemon_cmd/macos.rs`、`daemon_cmd/windows.rs`)。Windows は `%LOCALAPPDATA%\apc-ups\bin\apc-ups-monitor-daemon.exe` に写し、ログオン時のタスク `apc-ups-monitor-daemon`(`schtasks /SC ONLOGON`)に登録します。管理者権限が無い環境では `schtasks` が拒否されるので、ユーザーの `Run` キー(`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`)に登録します。タスクは管理者権限が無いと即時実行できないので、`start` はプログラムを直接起動します(このとき継承するコンソールを切り離すので、ssh やスクリプトの出力を掴んだままにしませんし、呼び出し元が終了しても残ります)。また、`stop` はパイプ経由で `shutdown` を送ります。クラッシュを再起動する監視は Windows にはありません(KeepAlive 相当が権限なしでは作れません)。
- Linux は hidapi の `linux-native-basic-udev`を使うようにしました。C の libudev をリンクしないので、musl の静的ビルドに C コンパイラも libudev も要りません。
- `.github/workflows/ci.yml` を足しました。テスト(macOS・Linux・Windows)、Linux x86_64/aarch64 の musl 静的ビルド、macOS aarch64、Windows x86_64 のビルド、macOS の署名、`latest` の更新(main への push)とバージョンタグのリリースです。配布物は `<プログラム>-<プラットフォーム>` (Windows は拡張子 `.exe` 付き)とその SHA-256 に LICENSE と Changes.md を添えたものです。
- macOS の実行ファイルは `signing` 環境の証明書(`MACOS_SIGN_P12` / `MACOS_SIGN_P12_PASSWORD`)で署名します。識別子はプログラム名で固定です。
- `.github/workflows/security.yml` を足しました(週次は金曜 03:37 JST、`SPEC.md` を仕様として扱う)。
- MIT の LICENSE を足しました。

## 確認したこと

- macOS: テスト 61 件が全て通り、clippy の警告はありません。デーモンは LaunchAgent で動いたままです。
- Windows(x86_64-pc-windows-msvc): `cargo check --workspace --all-targets` が警告なしで通りました。モックデーモンの結合テストも Windows 向けにビルドできることを確認しています。
- Linux(musl): `cargo check` が警告なしで通りました。
