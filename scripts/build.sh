#!/bin/sh
# Builds the Windows side with cargo-xwin and then zwin with it inside: target/release/zwin
# scripts/build.sh --install also copies it to ~/.local/bin (or $ZWIN_INSTALL_DIR).
set -eu
cd "$(dirname "$0")/.."
RUSTFLAGS="-C target-feature=+crt-static" cargo xwin build --release --locked --target x86_64-pc-windows-msvc
ZWIN_GUEST_EXE="$PWD/target/x86_64-pc-windows-msvc/release/zwin.exe" cargo build --release --locked
if [ "${1:-}" = --install ]; then
  dir=${ZWIN_INSTALL_DIR:-$HOME/.local/bin}
  mkdir -p "$dir"
  install -m 755 target/release/zwin "$dir/zwin"
  echo "$dir/zwin"
fi
