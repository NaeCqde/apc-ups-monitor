# Async, non-blocking recording with in-memory buffering (read README.md and crates/apc-ups-daemon/src/{record,device,config}/ first)

## Decision (user, 2026-12-03) — do not redesign, implement this
Delayed persistence is ACCEPTABLE. What must never be lost or delayed is the capture of UPS state together with its
time: that happens in memory. So: the device thread only pushes timestamped snapshots/events into an in-memory buffer;
async writer task(s) drain the buffer to disk, and a slow/blocked disk (fsync taking seconds) must not delay capture.

## Measured background
Per-row `File::sync_data()` on the device loop blocked 1-5.6 s under load (verified: 32 hogs on 10 cores -> 52 of 125
expected rows, "fsync 5590ms", loop late 4.1 s). Root cause is blocking file I/O on the capture loop, not HID.

## Design
1. `record/sink.rs`: `RecordSink` (cheap, Clone):
   - `tokio::sync::mpsc::Sender<Msg>`, capacity 8192, plus an unbounded-ish overflow `Arc<Mutex<VecDeque<Msg>>>`
     (cap 1_000_000 rows, then log ERROR once and drop oldest).
   - `Msg`: `Row { at: DateTime<Local>, trigger: String, snapshot: Snapshot }`, `Event { at, field, old, new }`,
     `Flush { done: tokio::sync::oneshot::Sender<io::Result<()>> }`, `Stop { done: ... }`.
   - `offer(&self, msg)`: `try_send`; on `Full` push into overflow and bump `buffered()` counter; never blocks. Used from
     the (sync) device thread.
   - Counters in `Arc<RecordStats>`: `pending` (queued+overflow), `written`, `overflowed`, `last_sync` (Instant),
     `slow_events`. Report them in `ping` as `record: {pending, written, overflowed, last_sync_ms_ago}`.
2. `record/writer_async.rs`: ONE async writer task owns the files (order matters):
   `loop { drain overflow first, then recv(); handle }` with `tokio::select!` also on a `tokio::time::interval` tick
   (fsync timer) and on the Flush/Stop oneshots. File work uses `tokio::fs` (`OpenOptions`, `write_all`,
   `File::sync_data`). fsync policy: Event rows sync immediately; Row rows only flushed (no sync) unless
   `now - last_sync >= daemon.fsync_interval_s` (new key, f64 default 5.0, 0.1..86400); `daemon.fsync=false` disables all
   syncs; `Flush`/`Stop` sync first. Keep the existing date-based file naming/rotation (`record/daily.rs`): reuse the
   row-formating code by extracting pure functions (header/line building) so the async writer does not need the old
   synchronous `RecordWriter` internals; keep `DailyFile` logic but make the I/O path async (tokio::fs).
3. Device thread: replace every `writer.write(...)` / `events.append(...)` call with `sink.offer(...)` (never blocks).
   On shutdown: `stop()` sends `Stop`, the runtime awaits the oneshot (10 s timeout, then log ERROR) before exit;
   `daemon_stop` row goes through the sink. On `set`/`self_test`/`record_set`/`config_set`/SIGHUP: send `Flush` and
   await it (these are rare, blocking is fine) so the operator sees their effect persisted.
4. Async sweep: the daemon is tokio (current_thread) — keep that, and make sure ONLY these are blocking-thread work:
   HID (`std::thread` as today) and nothing else. Socket handling, subscription broadcast, signal handling, the writer,
   flush/stop coordination = async tokio tasks with `tokio::sync` primitives. No `std::thread::sleep`, no blocking I/O
   in async code (grep to prove: `std::thread::sleep` and `std::fs::` must not appear in async fns; `tokio::fs` or
   `spawn_blocking` only).
5. Config: add `[daemon] fsync_interval_s` to the key table (get/set/list/README), keep `fsync` bool meaning "sync at
   all". `record_get`/`ping` expose the stats above.

## Tests (must be added)
- Unit: sink offer/overflow ordering and counters (insert 20k msgs with a blocked consumer, assert none lost, order kept);
  fsync batching (injectable clock or seam counting syncs; assert event rows sync immediately, interval rows batched, Flush syncs).
- Integration (existing mock harness): rows land in the dated files; with a deliberately slow writer (a `#[cfg(test)]`
  hook or a tiny channel capacity) capture keeps its timestamps and nothing is dropped; `ping` shows counters;
  Stop flushes rows to disk before the process exits.
- Real device, read-only, you MAY reproduce load with
  `for i in $(seq 1 32); do (timeout 60 bash -c 'while :; do :; done' &); done`:
  run a foreground daemon with /tmp socket+config, then show rows-per-second is ~1.0 during the load and, after the
  load ends, that all buffered rows were written (no holes in the file for that window). Report before/after numbers.
Quality: cargo test + cargo clippy --all-targets -- -D warnings clean; no non-test file over ~250 lines; keep the
`APC_UPS_SLOW_MS` diagnostics. Update README (architecture diagram in words: HID thread -> sink -> async writer;
fsync policy; new key; counters). Commit in small commits (git -c user.name=apc -c user.email=a@b).
Do NOT touch the LaunchAgent, never run set/test/beep on the real device. Finish with a summary: what changed,
measured before/after under load, deviations.
