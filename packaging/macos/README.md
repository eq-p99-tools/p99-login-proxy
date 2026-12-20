# macOS packaging notes

- Tagged releases publish `P99LoginProxy-{version}-universal.dmg` beside the Windows zip
  and Linux AppImage. The DMG contains a universal `.app` for Apple Silicon and Intel.
- The DMG is uploaded with MIME type `application/x-apple-diskimage`.
- Copy `P99 Login Proxy.app` into Applications before launching. Config, CSVs, and logs
  live in `~/Library/Application Support/P99LoginProxy`, not inside the bundle.
- Native v2 auto-update downloads the universal DMG, verifies `SHA256SUMS`, mounts it,
  replaces the installed `.app`, and relaunches. Running the app from the mounted DMG
  is rejected.
- Release builds are signed with a Developer ID Application certificate and notarized.
  See [`docs/RELEASE.md`](../../docs/RELEASE.md) for the required GitHub Actions secret
  names.
- **Launch EverQuest** uses the same PATH-based `wine eqgame.exe patchme` approach as
  Linux.

Build the DMG with:

```bash
rustup target add aarch64-apple-darwin x86_64-apple-darwin
bash scripts/build-macos-dmg.sh
```

The bundle lands under `target/universal-apple-darwin/release/bundle/dmg/` before CI
renames it to the canonical release filename.
