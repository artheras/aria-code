#!/usr/bin/env bash
# Run this checkout's Rust implementation without replacing installed commands.
set -euo pipefail
native_dev_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
native_dev_output="$native_dev_root/build/native-dev"
mkdir -p "$native_dev_output"
cargo build --locked --manifest-path "$native_dev_root/aria-rs/Cargo.toml" \
  --target-dir "$native_dev_root/aria-rs/target" -p aria-native
if [[ $# -eq 0 ]]; then
  set -- chat
fi
if [[ -d "$native_dev_output/tessdata" && -z "${ARIA_OCR_DATA:-}" ]]; then
  export ARIA_OCR_DATA="$native_dev_output/tessdata"
fi
exec "$native_dev_root/aria-rs/target/debug/aria-native" "$@"
