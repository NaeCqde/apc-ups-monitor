# 変更点

最新の変更(`bin: rename the executables to apc-ups-monitor and apc-ups-monitor-daemon, publish releases from the CI`)の内容です。このファイルはコミットごとに書き直します。

## やったこと

実行ファイル名をリポジトリ名に合わせました。CLI が `apc-ups-monitor`、デーモンが `apc-ups-monitor-daemon` です(crate 名と C のライブラリ名 `apc_ups` はそのまま)。

- LaunchAgent のラベルを `quest.nae.apc-ups-monitor-daemon` にし、配置先を `~/.local/bin/apc-ups-monitor-daemon`、ログを `~/Library/Logs/apc-ups/apc-ups-monitor-daemon.log`、ソケットを `~/Library/Application Support/apc-ups/apc-ups-monitor-daemon.sock` に変えました。設定と記録の置き場所(`apc-ups/`)は変えていないので、それまでの記録はそのまま読めます。
- `.github/workflows/ci.yml` を足しました。テスト(macOS・Linux)、Linux x86_64/aarch64 の musl 静的ビルドと macOS aarch64 のビルド、macOS の署名、`latest` の更新(main への push)とバージョンタグのリリースです。配布物は `<プログラム>-<プラットフォーム>` とその SHA-256 に LICENSE と Changes.md を添えたものです。
- macOS の実行ファイルは `signing` 環境の証明書(`MACOS_SIGN_P12` / `MACOS_SIGN_P12_PASSWORD`)で署名します。識別子はプログラム名で固定です。
- Linux は hidapi の `linux-native-basic-udev` を使うようにしました。C の libudev をリンクしないので、musl の静的ビルドに C コンパイラも libudev も要りません。
- `.github/workflows/security.yml` を足しました(週次は金曜 03:37 JST、`SPEC.md` を仕様として扱う)。
- MIT の LICENSE を足しました。
