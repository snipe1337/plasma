#!/usr/bin/env sh
# reproducible benchmark script: plasma (linux/macos)
# made by ryze (github.com/snipe1337) · discord.gg/cse · https://grave.lat
set -eu

PLASMA_BIN="${1:-./target/release/plasma}"
ITERS="${2:-30}"

if [ ! -x "$PLASMA_BIN" ]; then
  echo "plasma release binary not found at $PLASMA_BIN"
  exit 1
fi

TMP_HOME="$(mktemp -d)"
export PLASMA_HOME="$TMP_HOME"
trap '"$PLASMA_BIN" kill >/dev/null 2>&1 || true; rm -rf "$TMP_HOME"' EXIT

echo "=== system ==="
uname -a
echo "binary size: $(du -h "$PLASMA_BIN" | cut -f1)"

"$PLASMA_BIN" list >/dev/null
echo "=== built-in benchmark ==="
"$PLASMA_BIN" benchmark --iterations "$ITERS"

if [ -f "$TMP_HOME/plasma.pid" ]; then
  DPID="$(cat "$TMP_HOME/plasma.pid")"
  ps -p "$DPID" -o pid,rss,vsz,%cpu,comm
fi
