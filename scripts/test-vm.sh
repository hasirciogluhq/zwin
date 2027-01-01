#!/bin/sh
# Runs the tests of tests/windows.rs against the local VM, which must run with the same version (zwin update-guest).
set -eu
cd "$(dirname "$0")/.."
export ZWIN_TEST_HOST=127.0.0.1:47777
export ZWIN_TOKEN_FILE="${ZWIN_HOME:-$HOME/.window-vm}/run/guest/token"
cargo test --release --locked --test windows -- "$@"
