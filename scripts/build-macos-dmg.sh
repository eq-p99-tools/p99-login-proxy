#!/usr/bin/env bash
# Build a universal macOS DMG (Apple Silicon + Intel).
set -euo pipefail

cd "$(dirname "$0")/.."

if command -v rustup >/dev/null 2>&1; then
  rustup target add aarch64-apple-darwin x86_64-apple-darwin
fi

npm run tauri build -- --target universal-apple-darwin --config src-tauri/tauri.macos.bundle.json "$@"
