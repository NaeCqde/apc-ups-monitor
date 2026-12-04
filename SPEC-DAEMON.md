# Daemon mode for apc-ups-monitor (read SPEC.md and README.md first; the core lib and CLI already exist and work)

Goal: a resident daemon `apc-ups-monitor-daemon` owns the USB HID device (macOS opens it exclusively, so only one process can).
Everything else (CLI, Python/other-language bindings) talks to the daemon over a local socket.

## 1. New crate crates/apc-ups-daemon (binary `apc-ups-monitor-daemon`), add to workspace
- tokio is allowed; or std threads. HID reads are blocking (hidapi `read_timeout`), so run the device on ONE dedicated thread
  that owns `Ups`; other threads talk to it through channels.
- Reconnect automatically when the UPS is unplugged / re-plugged (retry every 2 s, log it, keep serving the socket;
  requests during disconnect return error {"code":"no_device"}).
- SIGTERM/SIGINT: flush the log, remove the socket, exit 0.

## 2. IPC protocol (Unix domain socket, newline-delimited JSON, one request -> one response, except `subscribe`)
Socket path: `$APC_UPS_SOCKET` or default `~/Library/Application Support/apc-ups/apc-ups-monitor-daemon.sock`, dir mode 0700
(created with 0700 when missing; an existing directory keeps its own mode), socket 0600. A path that holds a regular file is
refused; only a stale socket is replaced.
Requests `{"id":1,"cmd":"...", ...}`, responses `{"id":1,"ok":true,"result":...}` or `{"id":1,"ok":false,"error":{"code","message"}}`.
- `ping` -> {version, uptime_s, device_connected}
- `snapshot` -> same JSON shape as `apc_ups_snapshot_json` today (fields array)
- `set` {name,value} -> {readback}. Same allowlist/validation as core `Ups::set_field`. Daemon enables writes only for this call.
- `self_test` {deep:bool}
- `record_get` -> current recording config; `record_set` {mode?, interval_s?, event_poll_ms?, path?} -> applies immediately AND persists to the config file
- `subscribe` {events:true,snapshots:false} -> after the ok response the daemon streams lines `{"event":{"ts","name","old","new"}}`
  for every detected change until the client disconnects.
- `log_tail` {n} -> last n recorded rows (for convenience)
Client library: put a small reusable client in crates/apc-ups-core (feature "client", std only): `Client::connect(path)`, `call(cmd) -> Value`.

## 3. Recording (the important feature) — user can choose time-based or event-based
Config file `~/Library/Application Support/apc-ups/config.toml` (create with defaults if missing):
```
[record]
mode = "both"          # "interval" | "event" | "both" | "off"
interval_s = 1.0       # used by interval and both
event_poll_ms = 100    # fallback poll period for event detection (see below)
path = "~/Library/Logs/apc-ups/records.csv"
voltage_delta_v = 2    # input.voltage change that counts as an event
```
- Output CSV: first columns `timestamp` (local, ISO8601 with milliseconds and numeric UTC offset, e.g. 2026-11-30T04:46:07.123+09:00),
  `trigger` ("interval" or "event:<field name>"), then all snapshot fields (same names as today). One full snapshot row per record.
  If the field set/header changes (different device), start a new file with a timestamp suffix instead of corrupting the old one.
  Rotate daily-or-at-50MB (rename to records-YYYYMMDD.csv). Always flush after each row (the point is surviving a power cut).
- **interval mode**: snapshot every interval_s.
- **event mode**: record only when something changes. Event detection, two sources, both implemented:
  (a) HID INPUT reports: the descriptor has Input fields (e.g. report ids 0x06, 0x0c, 0x13, 0x14, 0x16). Read with `read_timeout(…, event_poll_ms)`
      on the device thread; first VERIFY on the real device whether it ever sends them (run the daemon, observe for some seconds). Report findings in README.
  (b) fallback/complement: every event_poll_ms read ONLY the cheap status feature reports (status flags report 0x16 and report 0x31 input voltage,
      0x50 load) and diff against the previous values. Status flag change (any status.* bit), test.result change, or |input.voltage delta| >= voltage_delta_v => event.
  On an event: take ONE full snapshot, write a row with trigger `event:<field>`, also append a line to events.csv next to records.csv
  (ts, field, old, new) and broadcast to subscribers. Keep the status polling cost low (never block interval snapshots).
- **both**: interval rows plus event rows. **off**: nothing is written (daemon still serves requests).
- Mode can be switched at runtime via `record_set` without restarting.
- Also write one event row at daemon start ("event:daemon_start") and at stop ("event:daemon_stop"), and on reconnect/disconnect of the UPS.

## 4. CLI changes (crates/apc-ups-cli)
- `status`, `dump`, `set`, `test`, `beep`, `watch` now go through the daemon by default. `watch` becomes a live view using `subscribe`/polling `snapshot`
  (no exclusive device access any more). `--direct` flag keeps the old direct-HID behaviour for when the daemon is not running.
  If the daemon is not reachable and `--direct` not given: print a clear error telling to run `apc-ups-monitor daemon install` or use --direct.
- New: `apc-ups-monitor record get|set --mode interval|event|both|off [--interval 1.0] [--path ...]`
- New: `apc-ups-monitor daemon install|uninstall|start|stop|status|logs` (macOS launchd, see §5). `status` shows launchctl state + ping result.
- New: `apc-ups-monitor events [--follow]` prints events from the daemon.

## 5. launchd auto start (macOS LaunchAgent, user domain)
- `daemon install`: copy the signed `apc-ups-monitor-daemon` binary to `~/.local/bin/apc-ups-monitor-daemon`, write `~/Library/LaunchAgents/quest.nae.apc-ups-monitor-daemon.plist`
  (Label quest.nae.apc-ups-monitor-daemon, ProgramArguments [binary], RunAtLoad true, KeepAlive true, ThrottleInterval 5,
  StandardOutPath/StandardErrorPath ~/Library/Logs/apc-ups/apc-ups-monitor-daemon.log, ProcessType Background), then `launchctl bootstrap gui/$(id -u) <plist>`
  (use `bootout` first if already loaded). `uninstall` does bootout and removes the plist (keep logs and config).
- Do the signing in install via an optional step ONLY if `codesign` identity "gh-updater local signing" exists:
  `codesign --force --sign "gh-updater local signing" --identifier quest.nae.apc-ups-monitor-daemon ~/.local/bin/apc-ups-monitor-daemon`. Never ad-hoc.
- Do not run `daemon install` yourself at the end; the maintainer will run it. But write and unit-test the plist generator (string output).

## 6. Core/FFI
- Core lib keeps direct HID access. Add to the C ABI a daemon client: `apc_ups_client_open(const char *socket_path_or_null, ApcClient **out)`,
  `apc_ups_client_call(ApcClient*, const char *request_json, char **response_json)`, `apc_ups_client_close`. Regenerate include/apc_ups.h.
- Update bindings/python/apc_ups.py with a `Client` class (pure Python over the unix socket is fine, no ctypes needed) with snapshot(), set(), record_get/set(), subscribe().

## 7. Quality bar
- `cargo test` (unit tests: protocol parsing, record config parse/serialize, CSV row writer incl. header change and rotation using a temp dir,
  event diff logic with synthetic snapshots, plist generation), `cargo clippy --all-targets -- -D warnings` clean.
- Integration test: a mock device behind the same device-thread trait (a mock `Transport` already exists in core — reuse it) so the daemon can be
  tested without hardware: start daemon with the mock on a temp socket, call snapshot/set/record_set, flip a status flag in the mock, assert an event row.
- Manual test on the real UPS (read-only): run `apc-ups-monitor-daemon` in the foreground with APC_UPS_SOCKET in /tmp and a temp config, check `apc-ups-monitor status`, `record set --mode event`, etc.
  NEVER run set / test / beep on the real device. IMPORTANT: a `apc-ups-monitor watch` process (old binary) currently holds the UPS exclusively; before the manual test run
  `pkill -f "apc-ups-monitor watch"`; when finished do NOT restart it.
- README: new "Daemon" section (architecture, protocol, record modes, launchd, finding about input reports).
- Commit your work to git in small commits (git is initialised; use -c user.name/user.email flags).
