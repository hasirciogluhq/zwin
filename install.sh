#!/bin/sh
# Installs zwin for macOS. Works in sh, bash and zsh.
#
#   curl -fsSL https://raw.githubusercontent.com/hasirciogluhq/zwin/main/install.sh | sh
#   curl -fsSL https://raw.githubusercontent.com/hasirciogluhq/zwin/main/install.sh | sh -s -- --version 1.0.0

# Everything is in a function, so that a download that breaks off runs nothing.
main() {
  set -eu
  repo=${ZWIN_REPO:-hasirciogluhq/zwin}
  version=${ZWIN_VERSION:-latest}
  dir=${ZWIN_INSTALL_DIR:-$HOME/.local/bin}
  arch=
  action=install
  setup=no

  while [ $# -gt 0 ]; do
    case $1 in
      --version | --dir | --arch)
        [ $# -ge 2 ] || fail "$1 needs a value"
        case $1 in
          --version) version=$2 ;;
          --dir) dir=$2 ;;
          --arch) arch=$2 ;;
        esac
        shift
        ;;
      --version=*) version=${1#*=} ;;
      --dir=*) dir=${1#*=} ;;
      --arch=*) arch=${1#*=} ;;
      --setup) setup=yes ;;
      --uninstall) action=uninstall ;;
      -h | --help)
        usage
        return 0
        ;;
      *) fail "unknown option $1; see --help" ;;
    esac
    shift
  done

  if [ "$action" = uninstall ]; then
    rm -f "$dir/zwin"
    echo "removed $dir/zwin; the VM stays in ${ZWIN_HOME:-$HOME/.window-vm}"
    return 0
  fi

  [ "$(uname -s)" = Darwin ] || fail "zwin runs on macOS; for the Windows side take zwin-x86_64-pc-windows-msvc.zip from https://github.com/$repo/releases"
  if [ -z "$arch" ]; then
    arch=$(uname -m)
    # A shell under Rosetta says x86_64 on Apple silicon.
    [ "$(sysctl -n hw.optional.arm64 2>/dev/null || echo 0)" = 1 ] && arch=arm64
  fi
  case $arch in
    arm64 | aarch64) target=aarch64-apple-darwin ;;
    x86_64 | amd64) target=x86_64-apple-darwin ;;
    *) fail "no zwin for $arch" ;;
  esac

  base=${ZWIN_DOWNLOAD_URL:-https://github.com/$repo/releases}
  case $version in
    latest) url=$base/latest/download ;;
    *) url=$base/download/v${version#v} ;;
  esac
  file=zwin-$target.tar.gz
  tmp=$(mktemp -d)
  trap 'rm -rf "$tmp"' EXIT
  trap 'exit 130' INT TERM

  echo "downloading zwin ($version, $target)"
  get "$url/$file" "$tmp/$file"
  get "$url/SHA256SUMS" "$tmp/SHA256SUMS"
  expected=$(awk -v f="$file" '$2 == f { print $1 }' "$tmp/SHA256SUMS")
  actual=$(shasum -a 256 "$tmp/$file" | cut -d ' ' -f 1)
  if [ -z "$expected" ] || [ "$expected" != "$actual" ]; then
    fail "the checksum of $file is wrong; nothing was installed"
  fi

  tar -xzf "$tmp/$file" -C "$tmp"
  mkdir -p "$dir"
  # Beside the old one and then over it: a zwin that runs now is not disturbed.
  install -m 755 "$tmp/zwin" "$dir/.zwin.new"
  mv -f "$dir/.zwin.new" "$dir/zwin"
  echo "installed $("$dir/zwin" --version) in $dir"

  case :$PATH: in
    *":$dir:"*) ;;
    *)
      case ${SHELL:-} in
        */zsh) rc="$HOME/.zshrc" ;;
        */bash) rc="$HOME/.bash_profile" ;;
        *) rc="$HOME/.profile" ;;
      esac
      echo "$dir is not in your PATH; add it with:"
      echo "  echo 'export PATH=\"$dir:\$PATH\"' >> $rc"
      ;;
  esac

  if [ "$setup" = yes ]; then
    "$dir/zwin" setup
  elif [ ! -e "${ZWIN_HOME:-$HOME/.window-vm}/img/win.raw" ]; then
    echo "next: zwin setup   (installs QEMU and Windows)"
  fi
}

usage() {
  cat <<'EOF'
Installs zwin for macOS.

Usage: install.sh [options]
  --version VERSION  install this version instead of the latest one (1.0.0 or v1.0.0)
  --dir DIR          install to DIR instead of ~/.local/bin
  --arch ARCH        arm64 or x86_64 instead of the one of this Mac
  --setup            run `zwin setup` afterwards: QEMU and Windows
  --uninstall        remove zwin; the VM stays
  -h, --help         show this help

The environment variables ZWIN_VERSION and ZWIN_INSTALL_DIR do the same as --version and --dir.
EOF
}

get() {
  curl -fsSL --proto '=https,file' --retry 3 -o "$2" "$1" || fail "could not download $1"
}

fail() {
  echo "install.sh: $1" >&2
  exit 1
}

main "$@"
