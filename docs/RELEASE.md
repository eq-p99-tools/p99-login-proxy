# Release and migration runbook

The tag workflow prepares a draft for manual review. A maintainer decides whether
to publish it. This guide also covers migration from Python v1.x portable installs.

## Branch and tag ownership

| Branch | Owns | Release tags |
|--------|------|--------------|
| `python` | Python v1.x maintenance | `v1.*` only |
| `main` | Native v2.x | `v2.*` only |

Tag v2 releases **only** from commits on `origin/main`. The release workflow refuses
tags that are not contained in that branch so a Python-tree commit cannot accidentally
publish a native build.

Keep the Python release workflow on `python` unchanged. Each tag runs the workflow
from the tagged tree. The shared validator checks the tag and branch ancestry,
then supplies the source commit and bare version to all platform builds.
The version stamp updates npm, Cargo and Tauri metadata in the build checkout.
Pin the shared Tauri release workflow to a reviewed commit SHA. That commit
supplies validation, signing, attestations and draft notes. Quality checks,
unsigned test builds and the pull request notes preview follow the shared `v1` tag.

## Release notes

Add [a short entry](../releasenotes/README.md) to each pull request that changes
what users see. The [pull request check](../.github/workflows/release-notes.yml)
uses the shared notes workflow. Reno assembles the entries for the draft
from the tagged commit. Keep the files tracked and use a fresh name for each
new change.

- A release candidate shows changes since the previous candidate for the same
  version. The first candidate uses the previous stable release.
- A stable release includes all changes since the previous stable release.
  Files under `releasenotes/notes/rollup/` carry forward selected highlights from
  candidates that shipped before we started collecting entries. They appear
  only in the stable draft. Keep new changes directly in `releasenotes/notes/`.

Keep recurring installation and rollback instructions in
[the release footer](../.github/RELEASE_FOOTER.md). The shared workflow appends
source, build and full changelog links. Review the draft alongside the changes
in the tagged commit. Correct the source files for future drafts if needed.

## Release assets

By default the shared draft workflow attests and stages the Windows ZIP,
Linux AppImage and `SHA256SUMS`. Set the GitHub Actions repository variable
`ENABLE_MACOS` to `true` before starting a run to include macOS in CI, manual
builds and tagged releases. When enabled, a signed and notarized DMG is
required for the draft. The checksum file lists the ZIP, AppImage and then
the DMG when present. The unsigned macOS build stays out of the draft.

| Asset | MIME type | Used by |
|-------|-----------|---------|
| `P99LoginProxy-{version}.zip` | `application/zip` | Windows portable updater (v1 + v2) |
| `P99LoginProxy-{version}-x86_64.AppImage` | `application/vnd.appimage` | Linux AppImage users/updater |
| `P99LoginProxy-{version}-universal.dmg` | `application/x-apple-diskimage` | macOS users/updater when enabled (Apple Silicon and Intel) |
| `SHA256SUMS` | `text/plain` | Native v2 artifact verification |

The zip contains exactly one top-level member: `P99LoginProxy-{version}.exe`. Native
updates fail closed unless the selected artifact matches its `SHA256SUMS` entry.

Legacy v1 updaters ignore the AppImage because it is neither named `.zip` nor uploaded
with a zip-like MIME type. Native v2 updaters select assets by exact filename, so asset
order on the release no longer matters.

## Release candidates

1. Push tested native history to `origin/main`.
2. Create `v2.<minor>.<patch>-rc.N` (for example `v2.0.1-rc.1`) on a `main` commit. The dot
   matters: semver compares `rc.10` above `rc.9` but `rc10` as text, below `rc9`, so the
   release workflow accepts only `-rc.N` suffixes. The old `v2.0.0-rcN`
   tags all sort below any 2.0.1 release.
3. CI creates a **draft** release with the platform assets. Inspect it before publishing.
4. Confirm the following before publication.
   - GitHub marks the release **prerelease** (tag contains `-`).
   - Windows zip layout is valid.
   - AppImage MIME type is `application/vnd.appimage`.
   - When macOS is enabled, the DMG MIME type is `application/x-apple-diskimage`.
   - `SHA256SUMS` contains and verifies every enabled platform package.
5. Publish the draft manually. Opted-in v1 clients (`opt_into_prereleases = True`) can
   then see the RC; ordinary v1.4.2 installs do not.

## Stable updates

Review the [migration matrix](TESTING.md) before a stable update. Normal Python v1.x
clients can receive a stable native executable because their updater does not
restrict the major version. Use a new tag for every corrected build.

## Draft inspection checklist

- [ ] Tag matches `v2.<minor>.<patch>` or `v2.<minor>.<patch>-rc.N`
- [ ] Tagged commit is on `origin/main`
- [ ] Draft is marked prerelease when the tag suffix is present
- [ ] Windows ZIP, Linux AppImage, `SHA256SUMS` and the macOS DMG when enabled have the expected names
- [ ] `sha256sum --check SHA256SUMS` succeeds in the downloaded draft directory
- [ ] Verify each asset, including `SHA256SUMS`, using `gh attestation verify <file> --repo eq-p99-tools/p99-login-proxy` and review its source commit and trusted workflow
- [ ] When macOS is enabled, confirm the signed DMG installs and launches on Intel and Apple Silicon Macs
- [ ] Release notes mention WebView2 bootstrap, stable exe, token backup, and rollback

## Portable update contract

Both Windows clients use the same zip contract:

1. `GET /repos/eq-p99-tools/p99-login-proxy/releases?per_page=10`
2. Semver-sort tags; require a newer release in the current major and respect the
   prerelease flag unless opted in
3. Download `P99LoginProxy-{version}.zip` and `SHA256SUMS`
4. Verify SHA-256, then require exactly one top-level member named
   `P99LoginProxy-{version}.exe`
5. Rename to stable `P99LoginProxy.exe` and spawn it in wait-for-parent mode
6. Shut down the old process; the replacement starts after the single-instance lock is released

Linux AppImage auto-update uses the same release list but downloads
`P99LoginProxy-{version}-x86_64.AppImage`, backs up the current AppImage, atomically
replaces the file referenced by `$APPIMAGE`, and relaunches.

macOS auto-update downloads `P99LoginProxy-{version}-universal.dmg`, verifies it against
`SHA256SUMS`, mounts the image, replaces the installed `.app` bundle, and relaunches.
The running app must already live outside the DMG (typically `/Applications`).

## Windows signing

Restrict the `windows-signing` environment to protected `v2.*` tags.
Configure its six [Azure signing variables](https://github.com/eq-p99-tools/release-workflows/tree/7ddbaf6f8aadb267da510fa65cca2803bafb9a9c/actions/sign-windows)
and bind a dedicated GitHub OIDC identity to this environment. Limit Azure
signing rights to the intended Public Trust profile.

The signing runner checks the unsigned build digest before requesting a
timestamped Authenticode signature. A missing or invalid signature blocks
the draft. Verify the published file hashes and GitHub attestations as well
as the executable's publisher and timestamp before running it.

The ZIP contains the exact signed executable. Its signature is independent
of the Microsoft signature on the WebView2 bootstrapper.

## macOS signing

Before enabling `ENABLE_MACOS`, restrict the GitHub environment `macos-signing` to protected `v2.*` tags.
Only the release owner should be able to create these tags. Block updates
and deletions. Review the tagged source and workflow pins before pushing.
Signing runs automatically and publication still requires draft review.
The release caller uses `secrets: inherit` to pass all available secrets to
the pinned workflow. When changing the pin, check that only the job using
`macos-signing` reads the Apple credentials.

Set the following names on
that environment. Do not put values into the repository or job logs.

| Setting | Kind | Purpose |
|---------|------|---------|
| `MACOS_CERTIFICATE_P12_BASE64` | Secret | Base64 of the Developer ID Application PKCS#12 |
| `MACOS_CERTIFICATE_PASSWORD` | Secret | Password for that certificate export |
| `APPLE_API_KEY_P8_BASE64` | Secret | Base64 of the App Store Connect team API private key |
| `APPLE_API_KEY_ID` | Variable | Team API key ID |
| `APPLE_API_ISSUER_ID` | Variable | App Store Connect issuer ID |
| `APPLE_TEAM_ID` | Variable | Expected Apple Developer Team ID |

The build job tests Rust and builds one universal app without Apple credentials.
A fresh runner downloads only that artifact. It verifies the bundle ID, executable,
version and both architectures before passing credentials to the pinned signing
action for that step alone. The action signs with the hardened runtime, notarizes
the disk image, staples the ticket and runs Gatekeeper checks. The job mounts the
image read-only and checks the app before handing the DMG to the draft workflow.
Signing or verification failure blocks the draft. There is no unsigned fallback.

The release workflow explicitly requests `com.apple.security.cs.allow-jit`
and `com.apple.security.cs.allow-unsigned-executable-memory` for the main
proxy app. These exceptions relax hardened runtime memory restrictions.
The shared action verifies the exact list on both CPU architectures.
The release does not request App Sandbox network entitlements.
Test the installed WebView, tray, Keychain, local networking and self-update
on both architectures before publication.

## Windows shortcuts

There is no bridge Python release. Users must launch the stable `P99LoginProxy.exe`
after migration — old Start Menu/desktop shortcuts may still point at
`P99LoginProxy-1.4.2.exe`.

## User migration notes (include in release announcements)

### WebView2 (Windows 10)

Native v2 embeds Microsoft’s Evergreen WebView2 bootstrapper (~2 MB). On first launch,
if WebView2 is missing, the app installs it silently and then continues. Internet access
is required for that first install. Windows 10 1809+ is required; Windows 11 usually
already has WebView2.

If bootstrap installation fails, install the Evergreen WebView2 Runtime manually from
Microsoft and retry.

### Config and CSV files

Place `proxyconfig.ini`, `local_accounts.csv`, and `local_characters.csv` beside
`P99LoginProxy.exe` on Windows or beside the launched `$APPIMAGE` on Linux. On macOS
those files, plus `proxy.log` and `github_auth.json`, live in
`~/Library/Application Support/P99LoginProxy`. v1 sometimes used CWD-relative paths.

On first start v2:

- Imports legacy INI keys, comments, and unknown settings
- Migrates plaintext `[api_tokens]` into the OS keyring, then scrubs them from the INI
- Auto-detects EverQuest when `eq_directory` is blank (same legacy search paths as v1)
- Loads custom `[sso_backends]` and `sso_ca_bundle` settings

**Back up** `proxyconfig.ini` and CSVs before testing an RC on live data.

### Token migration is one-way in the INI

After a successful keyring migration, tokens are removed from `proxyconfig.ini`. To run
Python v1 again, restore the backed-up INI or re-enter tokens manually.

### Manual rollback

1. Stop the native app and restore your saved `proxyconfig.ini` / CSV copies.
2. Launch the versioned Python backup if you kept one (e.g. `P99LoginProxy-1.4.2.exe`).
3. Use the stable `P99LoginProxy.exe` shortcut after a successful native update — do not
   rely on stale shortcuts to the old versioned Python binary.

## Rollback for operators

- Unpublish or mark bad releases as prerelease on GitHub if needed.
- Users can restore the previous stable `P99LoginProxy.exe` from the versioned backup
  the updater creates beside the portable folder.
- Do not add secondary zip assets to “fix” a release; publish a new tag instead.

## Local validation before tagging

```powershell
cd p99-login-proxy-native
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm ci
npm run build
npm test
```

The Windows portable build requires the Microsoft WebView2 bootstrapper. CI
checks its Microsoft Authenticode signature. Verify it before bundling locally.

```powershell
Invoke-WebRequest `
  -Uri "https://go.microsoft.com/fwlink/p/?LinkId=2124703" `
  -OutFile "src-tauri/resources/webview2/MicrosoftEdgeWebview2Setup.exe"
$sig = Get-AuthenticodeSignature "src-tauri/resources/webview2/MicrosoftEdgeWebview2Setup.exe"
if ($sig.Status -ne "Valid" -or $sig.SignerCertificate.Subject -notmatch '(^|,\s*)CN=Microsoft Corporation(,|$)') { throw "Invalid Microsoft signature" }
npm run tauri build -- --target x86_64-pc-windows-msvc --no-bundle
```

Linux AppImage build:

```bash
bash scripts/build-appimage.sh
```

Build the same unsigned universal macOS app as the release workflow.

```bash
rustup target add aarch64-apple-darwin x86_64-apple-darwin
bash scripts/build-macos-dmg.sh --bundles app --no-sign
```

Package and inspect the Windows zip locally:

```powershell
$version = (Select-String -Path Cargo.toml -Pattern '^\s*version\s*=' | Select-Object -First 1).Line.Split('"')[1]
$exe = "P99LoginProxy-$version.exe"
Copy-Item target/x86_64-pc-windows-msvc/release/P99LoginProxy.exe $exe
Compress-Archive -Path $exe -DestinationPath "P99LoginProxy-$version.zip" -Force
```

Automated archive and checksum checks live in the native updater tests. Tagged packaging
is gated on Rust format/tests/Clippy plus frontend tests/build before the platform builds.

## RC migration matrix (manual)

Test the Windows steps on clean Windows 10 and Windows 11 systems. Check the
other platform updaters on their native systems before a stable release.

1. Fresh v1.4.2 portable folder still running `P99LoginProxy-1.4.2.exe`
2. Previously updated install running stable `P99LoginProxy.exe`
3. Relaunch, INI/CSV import, tokens/keyring, EQ auto-detect, eqhost, `eqclient.ini` logging
4. All supported SSO backends (built-in and custom), local accounts, full exit/restore
5. RC-to-next-RC native self-update on Windows zip, Linux AppImage, and macOS DMG
6. Documented manual rollback, INI/token restoration, stale shortcut handling

Until this matrix passes, treat migration as **unverified** in support communications.
