#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
DESKTOP_DIR="${ARTHERA_DESKTOP_DIR:-$(cd "$ROOT/.." && pwd)/Arthera/apps/desktop}"

if [ ! -d "$DESKTOP_DIR" ]; then
  echo "Desktop directory not found: $DESKTOP_DIR" >&2
  echo "Set ARTHERA_DESKTOP_DIR=/path/to/Arthera/apps/desktop and retry." >&2
  exit 1
fi

echo "==> Building aria-native..."
(cd "$ROOT/aria-rs" && cargo build --bin aria-native)

CU_DIR="${ARIA_COMPUTER_USE_DIR:-$(cd "$ROOT/.." && pwd)/aria-computer-use}"
if [ -d "$CU_DIR" ]; then
  echo "==> Building aria-computer-use..."
  (cd "$CU_DIR" && npm run build)
  export ARIA_COMPUTER_USE_CLI="$CU_DIR/dist/cli.js"
fi

export ARIA_NATIVE_BINARY="$ROOT/aria-rs/target/debug/aria-native"

echo "==> Launching ARIA Desktop with:"
echo "    ARIA_NATIVE_BINARY=$ARIA_NATIVE_BINARY"
echo "    ARIA_COMPUTER_USE_CLI=$ARIA_COMPUTER_USE_CLI"
cd "$DESKTOP_DIR"
exec npm run dev
