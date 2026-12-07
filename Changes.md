# 変更点

最新の変更(`feat: witness - probe hosts so a UPS failure shows which devices dropped`)の内容です。このファイルはコミットごとに書き直します。

## やったこと

UPS の出力が落ちたときに**どの機器が落ちたか**を残す、`[witness]`(既定は無効)を足しました。Mac を壁コンセントに移したので、UPS が落ちても Mac は生き残り、記録を続けられます。

- `crates/apc-ups-daemon/src/witness.rs`: `interval_s` ごとに `hosts` へ TCP で接続し、1行1回分の CSV を書く tokio タスク。ホストは同時に探るので、1回の時間は最大でも `timeout_ms`。
- **「拒否された」も生存**と数えます。RST が返る＝機械は起きている、という判定です。タイムアウト・到達不能・経路なしだけが `-`。ICMP を使わないのは root が要るためで、その代わり**ファイアウォールが黙って捨てるホスト**は死んだ機械と区別できません(閉じたポートを指定すれば RST が返る)。この規則はコードのコメントと `SPEC-WITNESS.md` に書きました。
- 記録先は `<record.dir>/witness/witness-YYYY-MM-DD.csv`(既定)。列は `timestamp,<名前>...`、値は往復 ms か `-`。日付での分割・ヘッダ違いの `-2.csv` は記録 CSV と同じコードを使っています。
- 1行ごとに flush し、fsync はしません(機械が生きている間の記録なので、ディスクの都合で探査を止めないため)。HID スレッドは watch チャネルに設定を流すだけで、ファイルには触りません。
- 設定は `[witness]` の `enabled` / `interval_s` / `timeout_ms` / `hosts` / `dir` で、すべて起動したまま変更できます(`config set`)。`hosts` は `"名前=ホスト:ポート"` の配列で、名前は CSV の列名になります。壊れた指定はその文字列を名指しして拒否します。
- ログは**生存集合が変わったときだけ**警告を出します: `witness: win stopped answering (no answer in 400 ms; still up: gw)`。理由付きにしたのは、`-` だけでは「タイムアウト」「到達不能」を区別できないためです。`daemon.log_level = debug` なら毎回の理由も出ます。
- `apc-ups-monitor witness [--tail N]` で、設定・今日のファイル・行数・末尾の行を表示します(ソケット経由、`witness_get`)。
- `config set` が配列を受け付けるようになりました(`witness.hosts` のみ。他のキーは従来どおりスカラー)。README の「配列は拒否」の記述を直しました。

## 実機で分かったこと(重要)

**launchd から起動したデーモンは、許可されるまで LAN のホストに到達できません。** 2026-12-07、同じ秒に端末から `nc` すると成功するのに、デーモンは即座に `HostUnreachable: No route to host (os error 65)` で失敗しました。

| 宛先 | 端末から | 許可前のデーモン | 許可後 |
|---|---|---|---|
| 192.168.0.1:80(既定ゲートウェイ) | 生存 | 生存 1 ms | 生存 |
| 192.168.0.22:7000(Mac 自身) | 生存 | 生存 0 ms | 生存 |
| 192.168.0.17:80(他の LAN 機器) | 生存 | `-` HostUnreachable | 生存 0〜1 ms |
| 192.168.0.29:22(Windows PC の LAN) | 生存 | `-` HostUnreachable | 生存 |
| 100.67.47.92:22(同じ PC を Tailscale 経由) | 生存 | 生存 0 ms | 生存 |
| 1.1.1.1:443 | 生存 | 生存 8〜17 ms | 生存 |

これは macOS のローカルネットワークのプライバシー制御です。許可が無いと、LAN 宛ての接続はタイムアウトせず即座に `EHOSTUNREACH` になります。一方、ゲートウェイ・ループバック・`utun`(Tailscale)は影響を受けません。そのため「半分生きている」ように見えます(2026-12-07 にこの誤読で一度、対策を間違えました)。

**常駐でも許可できます。** システムが一度だけ「apc-ups-monitor がローカルネットワーク上のデバイスの検索を求めています」と尋ね、許可するとシステム設定の「プライバシーとセキュリティ > ローカルネットワーク」に項目が残りました。デーモンを再起動しなくても、その後の探査は 0〜1 ms で通っています。

**許可はコード署名に紐づきます。** 許可後、`daemon install` が署名した導入版(識別子 `quest.nae.apc-ups-monitor-daemon`)と `quest.nae.apc-ups-monitor.app` の両方が LAN に届きましたが、`cargo build` 直後のコピーを `/tmp` から動かすと(ad-hoc 署名)`HostUnreachable` のままでした。したがって `apc-ups-monitor daemon install`(ローカル署名で署名する)で導入し、出たプロンプトを一度許可するのが正解です。

CSV には `-` しか残らないので、経路系の失敗は**その場で1回だけ**警告にしました(そのホストがまた答えるまで再掲しません)。

```
WARN witness: win no answer (HostUnreachable: No route to host (os error 65)); macOS may be blocking Local Network access: allow apc-ups-monitor in System Settings > Privacy & Security > Local Network, or use its Tailscale address
```

本物の電源断はタイムアウト(`no answer in 400 ms`)になり、ポートを開けていないだけの機械はリセットが返る(`ConnectionRefused` = 生存)ので、区別できます。Linux と Windows にはこの制限がありません。

対策として、macOS では LAN の機器も指定できます(今の設定は `gw=192.168.0.1:80` / `win=192.168.0.29:22` / `tail=100.67.47.92:22` / `inet=1.1.1.1:443`)。Linux と Windows にはこの制限がありません。

**Windows では「拒否」が約2秒遅れます。** 閉じたポートへの非同期 connect は、Windows 11 の実機で測ると約 2 秒たってからリセットが返りました(同期の connect なら即座に拒否されます)。既定の `timeout_ms = 400` では閉じたポートは `-` になるので、Windows のホストには実際に開いているポートを指定します。テストはこの差を吸収するように分けました。

## 確認したこと

- `cargo test --locked --workspace` が 72 件通り、`cargo clippy --locked --workspace --all-targets -- -D warnings` と Windows 向けの clippy がどちらも警告なし。
- 追加したテスト: ホスト指定の解析と重複、開いたポート(生存・ms)、閉じたポート(拒否＝生存)、応答しない宛先(192.0.2.1 → `-`)、`-` を含む行の書式、日付ごとのファイル名、ホスト一覧を変えたときの新しいヘッダ、生存集合が変わったときだけ警告すること。
- 実機: 一時ディレクトリのデーモンで `hosts` を切り替えながら 41 行が約 1.000 秒間隔で書かれること、`witness --tail` の表示、SIGTERM での停止を確認。
- 本番の LaunchAgent で有効化し、`gw` / `win` / `inet` の3列が毎秒書かれることを確認(`witness-2026-12-07.csv`)。
