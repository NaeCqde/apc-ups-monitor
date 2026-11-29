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


if __name__ == "__main__":
    # Read-only example.
    with Ups() as ups:
        s = ups.snapshot()
        for key in ("battery.charge_pct", "battery.runtime", "input.voltage", "ups.load_pct"):
            f = s.get(key)
            if f:
                print(f"{key:22} {f['value']} {f['unit']}")
