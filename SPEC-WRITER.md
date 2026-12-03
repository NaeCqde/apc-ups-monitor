# Non-blocking recording writer + fsync policy (read README.md, crates/apc-ups-daemon/src/{record,device,config}/ first)

## Measured problem (reproduced, do not re-litigate)
Per-row `File::sync_data()` in the device loop can block 1-5.6 s when the disk is busy (verified: 32 CPU hogs on
10 cores -> "slow record write 0ms fsync 5590ms", loop late 4.1 s, 52 of 125 expected rows recorded; historical gaps
have the same 5 s median). Root cause = blocking fsync on the recording loop, NOT HID access.

## Goal
(1) File writing (records + events) moves to its OWN dedicated std::thread (blocking fsync is fine there, but it must
never stall the HID/device thread). (3) fsync policy: event rows are synced immediately; interval rows are batched —
fsync at most every `daemon.fsync_interval_s` (default 5.0) and always before a shutdown. Also make the writer side
async where it does not conflict with blocking I/O rules.

## Design
- New module `crates/apc-ups-daemon/src/record/writer.rs`: `RecordSink` = owning thread + bounded channel
  (`std::sync::mpsc::SyncSender`, capacity 256). Message enum: `Row { at: DateTime<Local>, trigger, snapshot }`,
  `Event { at, field, old, new }`, `Flush(Promise)`, `Stop(Promise)`. The thread owns `RecordWriter` + `EventLog` and
  loops: append, sync per policy, reply to promises (`std::sync::mpsc::Receiver<io::Result<()>>` or oneshot).
- Device thread: `try_send` only. NEVER blocks. On `Full`: drop the message if it is an interval row (increment a
  dropped counter, log a WARN at most once per 60 s with the count); for an Event row, fall back to `send` (blocking) —
  events are rare and must not be lost; if the sink is gone, log once and keep going.
- fsync policy: new config keys under `[daemon]`: `fsync` (bool, keep, now means "at all"), `fsync_interval_s`
  (f64, default 5.0, min 0.1): event rows -> sync immediately; interval rows -> no sync (only flush of the buffered
  writer, which is a userspace write) unless `now - last_sync >= fsync_interval_s`, then `sync_data()`. On `Flush`
  (used by set/self_test/record_set/config change/shutdown) sync everything first. `fsync=false` disables all syncs.
  Expose `fsync_interval_s` in the key table (config get/set/list) and in README.
- Async: the daemon runtime stays tokio::current_thread. Convert the *daemon side* of recording to async-friendly form:
  `Daemon` keeps an async `tokio::sync::oneshot` per Flush/Stop request (so waiting clients do not block a runtime
  thread: await the oneshot with a timeout, the writer thread replies through a std channel bridged with
  `tokio::task::spawn_blocking(...)` or a small std->tokio bridge using `tokio::sync::oneshot::Sender::send`). Do NOT
  put HID calls or File I/O inside async tasks. Justify the split in README: HID thread + writer thread are blocking,
  runtime only multiplexes sockets/subscription/signals. If bridging gets complicated, prefer correctness and say so.
- Also convert the *event detection poll* trigger that currently calls the writer directly (device thread) to the same
  sink. Keep the daemon_stop/daemon_start/lifecycle rows going through the sink and flushed before exit
  (`Stop` message + join with a 10 s timeout; log an error if the join times out).
- Metrics: report dropped interval rows and last sync time in `ping` (`record: {dropped, last_sync_ms_ago}`) so it is
  observable without reading logs.

## Tests (must be added)
- Unit: capacity-full behaviour drops interval rows but not events (fill the channel with a mock slow consumer);
  fsync batching logic (count syncs with a wrapper that records calls, or a temp dir + mtime/observed behaviour), and
  the WARN rate limit. Use an injectable "sync counter" seam rather than sleeping for real.
- Integration (mock device, existing harness): recording still lands rows in the right daily files; an event row is
  written and synced while interval rows are batched; Stop flushes and joins; ping reports dropped/last_sync.
- Manual on the real UPS (read-only): after `daemon install` (ONLY the maintainer does that; you may instead run a
  foreground daemon with /tmp socket+config, and you MAY reproduce the stall by loading the CPU with
  `for i in $(seq 1 32); do (timeout 60 bash -c 'while :; do :; done' &); done`) show that rows are no longer dropped
  under load and report the numbers before/after.
Quality: cargo test + cargo clippy --all-targets -- -D warnings clean; no non-test file over ~250 lines; keep the
diagnostic `APC_UPS_SLOW_MS` logging. Update README (architecture, new key, fsync policy, dropped counter). Commit in
small commits (git -c user.name=apc -c user.email=a@b). Do NOT touch the LaunchAgent, never run set/test/beep on the
real device. Finish with a summary: what changed, measured before/after, deviations.
