"""ctypes binding for the apc-ups C ABI (libapc_ups.dylib / .so / apc_ups.dll).

Example:
    from apc_ups import Ups
    with Ups() as ups:
        snap = ups.snapshot()
        print(snap["battery.charge_pct"]["value"], snap["battery.runtime"]["unit"])
"""
import ctypes
import json
import os
import socket
import sys

__all__ = ["Ups", "ApcError", "load_library"]

ERRORS = {
    -1: "no device", -2: "disconnected", -3: "hid error", -4: "bad descriptor",
    -5: "unknown field", -6: "not settable", -7: "writes not allowed", -8: "out of range",
    -9: "invalid argument", -10: "unsupported", -11: "internal panic",
}


class ApcError(Exception):
    def __init__(self, code, message):
        super().__init__(f"{message} (code {code}: {ERRORS.get(code, 'unknown')})")
        self.code = code


def load_library(path=None):
    """Load the shared library: explicit path, $APC_UPS_LIB, next to this file, or target/{release,debug}."""
    name = {"darwin": "libapc_ups.dylib", "win32": "apc_ups.dll"}.get(sys.platform, "libapc_ups.so")
    here = os.path.dirname(os.path.abspath(__file__))
    root = os.path.join(here, "..", "..", "target")
    candidates = [path, os.environ.get("APC_UPS_LIB"), os.path.join(here, name),
                  os.path.join(root, "release", name), os.path.join(root, "debug", name), name]
    for c in candidates:
        if c:
            try:
                return ctypes.CDLL(c)
            except OSError:
                continue
    raise OSError(f"cannot load {name}; build with `cargo build --release` or set APC_UPS_LIB")


class Ups:
    def __init__(self, lib_path=None, allow_write=False):
        lib = self._lib = load_library(lib_path)
        lib.apc_ups_open.argtypes = [ctypes.POINTER(ctypes.c_void_p)]
        lib.apc_ups_open.restype = ctypes.c_int
        lib.apc_ups_close.argtypes = [ctypes.c_void_p]
        lib.apc_ups_close.restype = None
        lib.apc_ups_set_allow_write.argtypes = [ctypes.c_void_p, ctypes.c_int]
        lib.apc_ups_set_allow_write.restype = ctypes.c_int
        lib.apc_ups_snapshot_json.argtypes = [ctypes.c_void_p]
        lib.apc_ups_snapshot_json.restype = ctypes.c_void_p  # keep the pointer to free it
        lib.apc_ups_set.argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_double,
                                    ctypes.POINTER(ctypes.c_double)]
        lib.apc_ups_set.restype = ctypes.c_int
        lib.apc_ups_self_test.argtypes = [ctypes.c_void_p, ctypes.c_int]
        lib.apc_ups_self_test.restype = ctypes.c_int
        lib.apc_ups_last_error.argtypes = []
        lib.apc_ups_last_error.restype = ctypes.c_char_p
        lib.apc_ups_free_string.argtypes = [ctypes.c_void_p]
        lib.apc_ups_free_string.restype = None
        self._h = ctypes.c_void_p()
        self._check(lib.apc_ups_open(ctypes.byref(self._h)))
        if allow_write:
            self.allow_write(True)

    def _check(self, code):
        if code != 0:
            msg = self._lib.apc_ups_last_error()
            raise ApcError(code, msg.decode("utf-8", "replace") if msg else "error")

    def close(self):
        if self._h:
            self._lib.apc_ups_close(self._h)
            self._h = ctypes.c_void_p()

    def __enter__(self):
        return self

    def __exit__(self, *a):
        self.close()

    def __del__(self):
        try:
            self.close()
        except Exception:
            pass

    def allow_write(self, allow=True):
        self._check(self._lib.apc_ups_set_allow_write(self._h, 1 if allow else 0))

    def snapshot_list(self):
        p = self._lib.apc_ups_snapshot_json(self._h)
        if not p:
            self._check(-3)
        try:
            return json.loads(ctypes.string_at(p).decode("utf-8"))["fields"]
        finally:
            self._lib.apc_ups_free_string(p)

    def snapshot(self):
        """dict: field name -> {value, raw, unit, writable, ...}"""
        return {f["name"]: f for f in self.snapshot_list()}

    def set(self, name, value):
        """Set a settable field (needs allow_write). Returns the read-back value."""
        back = ctypes.c_double()
        self._check(self._lib.apc_ups_set(self._h, name.encode(), float(value), ctypes.byref(back)))
        return back.value

    def self_test(self, deep=False):
        """Start a battery test. Really exercises the UPS; needs allow_write."""
        self._check(self._lib.apc_ups_self_test(self._h, 1 if deep else 0))


def default_socket_path():
    return os.environ.get("APC_UPS_SOCKET") or os.path.expanduser(
        "~/Library/Application Support/apc-ups/apc-ups-monitor-daemon.sock")


class Client:
    """Talks to the apc-ups-monitor daemon (`apc-ups-monitor daemon run`) over its Unix socket (newline-delimited JSON). Pure Python."""

    def __init__(self, path=None):
        self._sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        try:
            self._sock.connect(path or default_socket_path())
        except OSError as e:
            self._sock.close()
            raise ApcError(-12, f"cannot reach the apc-ups-monitor daemon: {e}")
        self._file = self._sock.makefile("rwb")
        self._id = 0

    def close(self):
        self._file.close()
        self._sock.close()

    def __enter__(self):
        return self

    def __exit__(self, *a):
        self.close()

    def _read(self):
        line = self._file.readline()
        if not line:
            raise ApcError(-12, "daemon closed the connection")
        return json.loads(line)

    def call(self, cmd, **args):
        """Send one command, return its result; raises ApcError(-13, 'code: message') on daemon errors."""
        self._id += 1
        self._file.write((json.dumps({"id": self._id, "cmd": cmd, **args}) + "\n").encode())
        self._file.flush()
        r = self._read()
        if not r.get("ok"):
            e = r.get("error", {})
            raise ApcError(-13, f"{e.get('code')}: {e.get('message')}")
        return r["result"]

    def ping(self):
        return self.call("ping")

    def snapshot_list(self):
        return self.call("snapshot")["fields"]

    def snapshot(self):
        """Dict name -> field dict, like Ups.snapshot()."""
        return {f["name"]: f for f in self.snapshot_list()}

    def set(self, name, value):
        """Set a settable field (the daemon enables writes for this call). Returns the read-back value."""
        return self.call("set", name=name, value=float(value))["readback"]

    def self_test(self, deep=False):
        return self.call("self_test", deep=bool(deep))

    def record_get(self):
        return self.call("record_get")

    def record_set(self, **kw):
        """mode, interval_s, event_poll_ms, dir, voltage_delta_v. Applies now and persists."""
        return self.call("record_set", **kw)

    def log_tail(self, n=20, which="records"):
        return self.call("log_tail", n=n, which=which)

    def subscribe(self, events=True, snapshots=False):
        """Turns this connection into a stream; yields dicts like {"event": {...}} until closed."""
        self.call("subscribe", events=events, snapshots=snapshots)
        while True:
            line = self._file.readline()
            if not line:
                return
            yield json.loads(line)


if __name__ == "__main__":
    # Read-only example.
    with Ups() as ups:
        s = ups.snapshot()
        for key in ("battery.charge_pct", "battery.runtime", "input.voltage", "ups.load_pct"):
            f = s.get(key)
            if f:
                print(f"{key:22} {f['value']} {f['unit']}")
