#!/usr/bin/env sh
# plasma installer — made by ryze (github.com/snipe1337) · discord.gg/cse · https://grave.lat
set -eu

REPO="snipe1337/plasma"
BIN_DIR="${PLASMA_INSTALL_DIR:-$HOME/.local/bin}"

OS="$(uname -s | tr '[:upper:]' '[:lower:]')"
ARCH="$(uname -m)"

case "$OS" in
  linux)
    case "$ARCH" in
      x86_64) TARGET="x86_64-unknown-linux-gnu" ;;
      aarch64|arm64) TARGET="aarch64-unknown-linux-gnu" ;;
      *) echo "unsupported arch: $ARCH"; exit 1 ;;
    esac
    ;;
  darwin)
    case "$ARCH" in
      x86_64) TARGET="x86_64-apple-darwin" ;;
      arm64) TARGET="aarch64-apple-darwin" ;;
      *) echo "unsupported arch: $ARCH"; exit 1 ;;
    esac
    ;;
  *)
    echo "unsupported os: $OS (use cargo install or windows release zip)"
    exit 1
    ;;
esac

mkdir -p "$BIN_DIR"
URL="https://github.com/$REPO/releases/latest/download/plasma-${TARGET}.tar.gz"
echo "downloading $URL..."
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
curl -fsSL "$URL" -o "$TMP/plasma.tar.gz"
tar -xzf "$TMP/plasma.tar.gz" -C "$TMP"
install -m 755 "$TMP/plasma" "$BIN_DIR/plasma"
echo "installed plasma to $BIN_DIR/plasma"
