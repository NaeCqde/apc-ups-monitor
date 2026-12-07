# Witness: per-host TCP probes while the UPS fails (opt-in, default off)

## Why
The devices on the UPS all lose power at the same moment when the UPS output drops. The Mac that runs the daemon is
on a wall outlet, so it keeps running and can record **which of those devices went away, and when**. The witness
probes a short list of LAN hosts every `interval_s` and writes one CSV row per round: one column per host, the
round-trip in milliseconds, or `-` when the host did not answer.

## Alive means the host answered — a refused connect counts
One probe is `TcpStream::connect((host, port))` under `timeout_ms`:

| result | cell |
|---|---|
| connected (SYN, ACK) | round-trip in ms, integer |
| `ConnectionRefused` (RST) | round-trip in ms — **the host answered** |
| timeout, `unreachable`, no route, anything else | `-` |

**Windows:** a non-blocking connect to a closed port reports the reset only after about 2 s there (measured
2026-12-07 on the Windows 11 PC; a blocking connect refuses at once, so this is the async path). With a
`timeout_ms` below that — the 400 ms default, say — a refused port is recorded as `-` on Windows, so a Windows
host needs a port it actually listens on.

TCP is used instead of ICMP because a TCP connect needs no root, and a kernel that answers with a reset proves the
machine is up even when nothing listens on that port. **Consequence:** a host whose firewall **drops** packets
silently gives no answer at all and is indistinguishable from a dead machine, so such a host needs a port in the list
that answers with a reset (any closed port). A dropping firewall plus a dead machine look the same on purpose: the
CSV records "answered / did not answer", not "the OS was up".

## Config: `[witness]`
All keys are live (`config set` / `record set`-style: applied now, saved to config.toml, no restart). `enabled =
false` (the default) means the daemon never opens a socket and never writes a file.

| key | type | range | default | live |
|---|---|---|---|---|
| `witness.enabled` | boolean | | `false` | yes |
| `witness.interval_s` | number | >= 0.1 | `1.0` | yes |
| `witness.timeout_ms` | integer | >= 10 | `400` | yes |
| `witness.hosts` | array | `["name=host:port", ...]` | `[]` | yes |
| `witness.dir` | string | path, `~` expanded | empty = `<record.dir>/witness` | yes |

```toml
[witness]
enabled = true
interval_s = 1.0
timeout_ms = 400
# the PC by its Tailscale address: a launchd daemon cannot reach LAN hosts (see the macOS note below)
hosts = ["gw=192.168.0.1:80", "win=100.67.47.92:22", "inet=1.1.1.1:443"]
# dir = "~/Library/Logs/apc-ups/witness"
```

- `name` is 1..=32 characters of `[A-Za-z0-9_-]` and must be unique in the list (it is a CSV column).
- Changing `hosts` changes the header, and a file with another header sends the new rows to `-2.csv` (same rule as
  the record CSV), so a tuning session leaves `witness-YYYY-MM-DD-2.csv` behind.
- `host` is a hostname, an IPv4 literal or an IPv6 literal (`::1:22` and `[::1]:22` both work; the last colon
  splits off the port). `port` is 1..=65535.
- A bad entry is rejected with a message that names it: ``invalid witness host `x=1.1.1.1`: missing `:port` (want
  name=host:port)``, and the config is not changed.
- With `hosts = []` and `enabled = true` the daemon writes nothing and says so once in the log.

## macOS: a launchd daemon cannot reach LAN hosts (Local Network permission)
Measured 2026-12-07 on the real machine, daemon started by launchd (`ProcessType=Interactive`), same host and second
as `nc` from a terminal:

| probed | from the terminal | from the launchd daemon |
|---|---|---|
| `192.168.0.1:80` (default gateway) | alive | alive, 1 ms |
| `192.168.0.22:7000` (the Mac itself) | alive | alive, 0 ms |
| `192.168.0.17:80` (other LAN device) | alive | `-` `HostUnreachable: No route to host (os error 65)` |
| `192.168.0.29:22` (the Windows PC) | alive | `-` `HostUnreachable: No route to host (os error 65)` |
| `100.67.47.92:22` (the same PC over Tailscale) | alive | alive, 0 ms |
| `1.1.1.1:443` | alive | alive, 8-17 ms |

This is macOS's Local Network privacy: a launchd agent has no way to be granted it (no GUI prompt, no entry to
toggle), so its connects to LAN hosts fail at once with `EHOSTUNREACH` instead of timing out. The default gateway
and loopback keep working, and anything over `utun` (Tailscale) is not "local network" and works.

**So on macOS probe LAN devices by their Tailscale address**, or keep to `gw` + `inet`. `EHOSTUNREACH` in the debug
log (`DEBUG witness: win no answer (HostUnreachable: ...)`) is the signature; a real power loss looks like a timeout
instead. On Linux/Windows there is no such restriction, so plain LAN addresses work there.

## File format
`<dir>/witness-YYYY-MM-DD.csv`, one file per **local** date of the row (the same `record::daily::DailyFile` code the
record CSV uses, so the rules are identical: the header is written into every new file; an existing file with a
different header — another host list — sends rows to `-2.csv`, `-3`, ... instead of mixing columns).

```
timestamp,router,win,inet
2026-12-07T21:14:03.001+09:00,2,1,14
2026-12-07T21:14:04.002+09:00,2,-,15
```

- `timestamp`: local RFC 3339 with milliseconds (identical to the `records` rows).
- One row per round; the column order is the order of `hosts` in the config.
- Integer milliseconds, `-` = did not answer.

## Timing and determinism
- All hosts are probed **concurrently** each round (one task per host); the row is written when the slowest of them
  has finished or timed out, so a round takes `max(rtt)` up to `timeout_ms`, never `hosts.len() * timeout`.
- Rounds are scheduled by a `tokio::time::interval` with `MissedTickBehavior::Delay`: a slow round (all hosts
  timing out) delays the next one instead of piling up missed ticks. Expect rows roughly `interval_s` apart, and
  never closer.
- The round-trip is measured from just before `connect` to its result; it is wall-clock, not a ping RTT.
- Rows are flushed after each one, never `fsync`ed: the data only matters while the machine itself is alive, and the
  probe loop must not wait for a busy disk.
- The task runs on the tokio runtime and touches no file from the device thread; the device thread only publishes new
  settings over a `tokio::sync::watch` channel (`try`-style, never blocking).
- Changing `enabled`, `hosts`, `interval_s`, `timeout_ms` or `dir` restarts the probe loop from the new values
  immediately; other keys leave the running round alone.

## Log
Only a change of the alive set is logged (one warning line, so the daemon log stays readable):

```
2026-12-07T21:14:03.010+09:00 WARN witness: win inet stopped answering (no answer in 400 ms; still up: gw)
2026-12-07T21:20:11.002+09:00 WARN witness: win answering again
```

The reason of the first silent round is in the parentheses (`no answer in 400 ms`, `HostUnreachable: ...`,
`ConnectionReset: ...`); a host that never answered in this daemon run has no transition to log, so its reason is
only visible at `daemon.log_level = debug` (`DEBUG witness: win no answer (...)` per round).

`witness: probing 3 host(s) every 1 s (timeout 400 ms) into /…/witness` is logged once when the task starts.

## CLI
`apc-ups-monitor witness [--tail N]` (through the daemon socket, like `record get`) prints the effective config, the
file rows go to, its row count and the last `N` rows (default 10). Protocol: `witness_get {n?}` ->
`{enabled, interval_s, timeout_ms, dir, hosts, path, rows, header, tail}`.

## Limits
- No ICMP, no root, no UDP: only TCP connect.
- A round is not real-time precise; at `interval_s = 1.0` the rows are ~1 s apart, and a 400 ms timeout on every host
  makes a dead host visible at most ~400 ms late.
- The witness does not decide anything (no shutdown, no events); it only writes the CSV and the log line.
- Files are not rotated by size, only by date, and nothing is deleted.
