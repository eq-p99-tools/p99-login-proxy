# P99 Login Proxy (Native)

Rust + Tauri 2 + React rewrite of the P99 SSO Login Proxy.

## Stack

- **[eq-network](https://github.com/eq-p99-tools/eq-network)** — shared SOE
  transport and EQ login packet codecs
- **protocol** — proxy session rewriting and P99 server-list policy
- **proxy-core** — config, credential routing, EQ files, log patterns
- **runtime** — UDP proxy, WebSocket, watchers, `AppSupervisor`
- **src-tauri** — desktop shell, tray, single-instance, updater
- **src/** — modular React UI (`src/features/*`, `src/ipc/*`)

## Launcher integration

Launching with `--background` starts the proxy in the tray. For a newly
started child only, a launcher can set `P99_LOGIN_PROXY_CONTROL=stdin-v1`
and supply a private pipe as standard input. To request the same cleanup
as **Quit** in the tray, write exactly the five ASCII bytes `quit\n` (LF only)
and close the pipe. Closing it without a command leaves the proxy running.
Incomplete or additional input, a terminal, and redirected files are ignored.
This control does not transfer to a previously running instance or an
updated proxy that relaunches itself.

## Development

Before you send a change, read [AGENTS.md](AGENTS.md), also if a coding agent writes
it for you.

For user-facing changes, add a [release note](releasenotes/README.md).
Maintainers can follow the [release and migration runbook](docs/RELEASE.md).

```powershell
cd p99-login-proxy-native
npm install
npm run tauri dev
```

```powershell
cargo test -p protocol -p proxy-core
```

Regenerate protocol oracle fixtures:

```powershell
..\.venv\Scripts\python.exe tools\generate_oracle.py
```

## Platforms

- Windows 10/11 (portable `P99LoginProxy.exe` zip + Python-compatible self-update)
- Linux x86_64 (AppImage; WebKitGTK required)
- macOS 10.15+ (universal DMG for Apple Silicon and Intel)

Linux and macOS can launch `wine eqgame.exe patchme` when Wine is on `PATH`.

On macOS, `proxyconfig.ini`, local CSVs, `github_auth.json`, and `proxy.log` live in
`~/Library/Application Support/P99LoginProxy`. Copy `P99 Login Proxy.app` from the DMG
into Applications before using in-app updates.

## Open MA Client from the roster

Start the login proxy on loopback and choose your EverQuest folder. Install MA
Client with EQ Launcher or select its executable there. The roster checks for
the client when the window regains focus and every five seconds while the
roster is open. If the client is missing, the rows keep their usual behavior.

When the login hint appears, double-click an account for character selection
or a character to enter directly. Enter also works. Choose Blue or Green if
the row has no known world. A successful launch ignores further clicks for
three seconds.

Each launch opens a new process. Check your existing sessions before starting
another one. If MA Client exits with an error in the first three seconds, the
roster shows its last diagnostic, skipping Rust's backtrace hint. The client
can still write diagnostics after the proxy closes. The temporary file is
removed automatically when both programs release it. A launch confirmation
only means the program started. MA Client shows a refused login on its login
screen. An older client may show the form while connecting.

The proxy uses the existing `--online` option. The child receives the login
name, the placeholder `proxy`, the local listener, world and optional character
in its environment. Actual account passwords stay with the proxy or SSO
backend. The proxy applies its usual account rules to standalone logins
from the local client as well as combined logins. No backend update is needed.

## Login notes and popups

SSO accounts and characters can carry notes (for example "kael factioned"). When an
SSO login resolves to an account with notes, the proxy logs you in as usual (the login
is never held) and shows them in a popup window that stays on top of other windows
until you click **Acknowledge** or close it. It appears on every login to that account,
lists the account note and that account's character notes, and marks the character
whose name you typed. Notes are plain text and visible to everyone with access to the
account; edit them in Discord (`/sso_owner ... notes_set`) or the SSO dashboard.

The SSO server can also send its own popups (info, warning or error) with a
`show_modal` message, either in that topmost window or as a dialog in the proxy window.
Built-in popups such as a rejected login or a connection error use the same dialogs.

The topmost window cannot appear over EverQuest running in **exclusive fullscreen**. Run EQ in
windowed mode (`WindowedMode=TRUE` in `eqclient.ini`) to see it, or alt-tab after
logging in. On Linux the always-on-top behavior depends on the window manager. On macOS
the popup is also marked visible on all Spaces.

## Inventory and spellbook uploads

When you run `/outputfile inventory` or `/outputfile spellbook` in game, EQ writes
`<Char>-Inventory.txt` or `<Char>-Spellbook.txt` to the EQ folder. For SSO characters
the proxy sends the whole file to the SSO server each time it changes (always on). The
server tracks keys and items from the inventory and stores the spell list from the
spellbook. Files saved under a custom name are ignored. Inventory files for local-only
characters update `local_characters.csv` instead; their spellbooks are not used.

## Portable configuration

`proxyconfig.ini`, `local_accounts.csv`, `local_characters.csv`, and `proxy.log` live
beside the executable on Windows and beside the AppImage on Linux. On macOS they live in
`~/Library/Application Support/P99LoginProxy`. Existing Python INI settings are preserved.
Plaintext API tokens are migrated to the OS keyring on first launch and removed from the
INI. The login DES key and IV default to eight zero bytes, matching the game protocol.

## Migration

See [docs/parity.md](docs/parity.md) for intentional deviations from the Python app.

## SSO backend protocol

This repo owns the wire contract between the proxy and an SSO backend:

- [`schemas/ws-protocol.schema.json`](schemas/ws-protocol.schema.json) and
  [`schemas/fixtures/`](schemas/fixtures/): the normative WebSocket message schema
  (see [`schemas/README.md`](schemas/README.md)).
- [`docs/backend-protocol.md`](docs/backend-protocol.md): the guide for implementing a
  compatible backend (flows, credential crypto, access control, size caps, checklists).

[roboToald](https://github.com/eq-p99-tools/roboToald) is the reference backend. It keeps no
copy of the schema; its tests load it from a checkout of this repo.
