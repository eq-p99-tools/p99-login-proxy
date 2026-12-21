# macOS packaging notes

macOS jobs are off by default. Set the GitHub Actions repository variable
`ENABLE_MACOS` to `true` to enable them for CI and releases.
The enabled release workflow stages `P99LoginProxy-{version}-universal.dmg` in a draft
alongside the Windows ZIP, Linux AppImage and `SHA256SUMS`. The disk image uses
`application/x-apple-diskimage` and contains one universal app for Apple Silicon
and Intel.

Copy `P99 Login Proxy.app` into Applications before launching. Config, CSVs and
logs live in `~/Library/Application Support/P99LoginProxy`. Native v2 updates
verify the DMG against `SHA256SUMS`, mount it, replace the installed app and
relaunch it. Running from the mounted DMG prevents updates. **Launch EverQuest**
uses `wine eqgame.exe patchme` when Wine is on PATH.

## Build and verify

The release build creates an unsigned app in
`target/universal-apple-darwin/release/bundle/macos/` with this command.

```bash
bash scripts/build-macos-dmg.sh --bundles app --no-sign
```

The protected `macos-signing` job uses a fresh runner and the shared signing
action to sign the app and notarize the DMG. See the [release runbook](../../docs/RELEASE.md)
for the required environment settings and validation checklist. The signed
release uses the hardened runtime with the JIT and unsigned executable
memory exceptions declared in the release workflow. The shared signer
checks the resulting entitlements on both architectures.

For local testing only, build an ad hoc disk image under
`target/universal-apple-darwin/release/bundle/dmg/`.

```bash
APPLE_SIGNING_IDENTITY=- bash scripts/build-macos-dmg.sh
```
