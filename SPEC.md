# apc-ups-monitor: Rust library + CLI to read/control APC USB UPS (HID Power Device class)

Target device (on this Mac): VID 0x051D PID 0x0002 "APC RS 1200S" (BR1200S). `device-dump.txt` has the real
report descriptor (hex) and every readable FEATURE report (id: bytes). A working probe is in ../hiddump/src/main.rs
(hidapi crate: HidApi::new, device_list, open_device, get_report_descriptor, get_feature_report, send_feature_report).

## Layout (cargo workspace in this dir)
- crates/apc-ups-core : lib, crate-type = ["rlib","cdylib","staticlib"]. No CLI code.
- crates/apc-ups-cli  : binary `apc-ups-monitor` (clap). Subcommands: `list`, `status` (human + `--json`), `dump` (all fields raw+decoded),
  `watch --interval 1 [--csv file]` (one line per poll, timestamp in local time), `set <field> <value>`, `test <quick|deep>`, `beep <on|off|mute>`.
- bindings/python/apc_ups.py : ctypes wrapper over the C ABI, with a tiny example. (Other languages bind the same C ABI.)
- include/apc_ups.h : generated with cbindgen (commit the generated file; add cbindgen.toml).

## Core design (do NOT hardcode report ids as magic numbers in logic)
1. Parse the HID report descriptor generically (short items: usage page 0x05, usage 0x09, collection, report id 0x85,
   report size 0x75, count 0x95, logical min/max 0x15/0x25/0x16/0x26/0x17/0x27, unit exponent 0x55, unit 0x65/0x66/0x67,
   input 0x81 / output 0x91 / feature 0xB1, end collection). Result: list of Field { report_id, kind(Input|Feature),
   usage_page, usage, bit_offset, bit_size, logical_min, logical_max, unit_exponent, unit, writable(from Feature flags: bit0 Const=0 and not read-only 0xb1 0x22 = Data,Var,Abs,NoPref? -> writable only if flags has Volatile/Buffered semantics; treat 0xA2 (Data,Var,Abs,Volatile) as read-only status and 0x22 as settable config) }.
   Note multi-byte values are little-endian; sign extension when logical_min < 0. The descriptor is untrusted input
   from the device: the parser rejects (with `Error::Descriptor`) a report larger than 64 KiB, a Report Count above
   65535, more than 1 000 000 values or more than 4096 fields in one descriptor, so a crafted device cannot make the
   daemon loop or allocate without bound.
2. A table maps (usage_page, usage) -> stable string name + unit + scale, e.g. (0x84,0x66)->"battery.charge_pct"? Use the HID
   Power Device usage table (page 0x84 Power Device, 0x85 Battery System). Include at least: remaining capacity (0x85/0x66),
   runtime to empty (0x85/0x68, seconds), input voltage (0x84/0x30), output voltage, load percent (0x84/0x35), frequency,
   config voltage / high & low transfer voltage (0x84/0x53, 0x84/0x54), sensitivity, AC present, charging, discharging,
   need replacement, shutdown imminent, below remaining capacity limit, overload, beeper status (0x84/0x5A), delay before
   shutdown/startup/reboot, test result, battery test, manufacturer date, serial, product name. Unknown usages are still
   exposed as "usage_PPPP_UUUU". Vendor page 0xFF86 fields are exposed raw.
   Verify the mapping against device-dump.txt (e.g. report 0x0c = 64 28 0a: charge 100%, ...). Do not guess units:
   use the unit exponent / unit from the descriptor and show raw too.
3. Reading: `get_feature_report(id)` for Feature fields, and read Input reports are not required (device answers feature gets).
   Cache the descriptor. Provide `snapshot()` that reads each report id once and decodes all fields in it.
4. Writing: only fields classified settable, only through `set_field(name, value)`, clamp/verify against logical min/max,
   read back after write and return the read-back value. Refuse writes by default unless the caller passes allow_write=true
   (CLI: `--yes`). Never expose raw arbitrary report writes.
5. Errors: single `Error` enum (thiserror). Device disconnect must be a recoverable error (watch keeps retrying).

## C ABI (stable, opaque handles, UTF-8 strings, no panics across FFI: catch_unwind)
```
typedef struct ApcUps ApcUps;
int  apc_ups_open(ApcUps **out);                       // first APC device; 0 = ok, <0 error code
void apc_ups_close(ApcUps *h);
char *apc_ups_snapshot_json(ApcUps *h);                // malloc'd JSON {fields:[{name,usage_page,usage,report_id,value,raw,unit,writable}]}; free with apc_ups_free_string
int  apc_ups_set(ApcUps *h, const char *name, double value, double *readback);
int  apc_ups_self_test(ApcUps *h, int deep);
const char *apc_ups_last_error(void);                  // thread-local, valid until next call
void apc_ups_free_string(char *s);
```
## Quality bar
- `cargo test` has unit tests for the descriptor parser using the real descriptor hex from device-dump.txt (assert number of
  fields, that report 0x0c has 3 fields, signed/unsigned, 16-bit LE) and decode tests from the dumped feature report bytes.
- `cargo clippy -- -D warnings` clean. No unsafe except the FFI layer.
- README.md: how to build, CLI examples, C/Python usage, list of supported fields (generated from the real device), and a
  section "Compared with PowerChute Personal Edition": which functions are covered. Be honest about what is not covered.
- Do not run any write command against the real UPS in tests.
