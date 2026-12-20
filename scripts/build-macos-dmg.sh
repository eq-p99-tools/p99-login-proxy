#!/usr/bin/env bash
# Build a universal macOS DMG (Apple Silicon + Intel).
set -euo pipefail

cd "$(dirname "$0")/.."

npm run tauri build -- --target universal-apple-darwin --config src-tauri/tauri.macos.bundle.json "$@"
