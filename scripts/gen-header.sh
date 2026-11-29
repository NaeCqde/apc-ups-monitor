#!/bin/sh
# Regenerate include/apc_ups.h (needs: cargo install cbindgen)
set -e
cd "$(dirname "$0")/.."
cbindgen --config cbindgen.toml --crate apc-ups-core --output include/apc_ups.h
