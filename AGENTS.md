# Contributing to P99 Login Proxy with a coding agent

This is what a pull request needs before we merge it. It is written for coding agents and
holds for people too. Read all of it before you write code, then the linked page for the part
you change.

In short: this program stands between players and their login. If anything goes wrong, the
login must still go through as if the proxy were not there, and no password or token may leave
its place.

## Before you start

- Look through the open pull requests for the same work. You need no issue: open a pull
  request.
- Open it against `main`. The `python` branch holds the old 1.x version.

## Set up

You need Rust 1.99, which `rust-toolchain.toml` selects, and Node 22. On Linux you also need
the libraries below, even for the crates without a window. On Debian and Ubuntu:

```console
sudo apt-get install pkg-config libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev patchelf
npm ci
npm test
cargo test --workspace --locked
```

`npm run tauri dev` starts the program. It reads and writes real settings, the system keyring
and, once you choose an EverQuest folder, that folder's `eqhost.txt`. Start it only if your user
agrees, and never let it run against a real login without their yes: logging in to a public
server is at their own risk. The automated tests need none of this.

## Where a change goes

| Change | Place |
| --- | --- |
| The login transport and login records | [eq-network](https://github.com/eq-p99-tools/eq-network), first |
| Rewriting a session, the server list | `crates/protocol`, with no files, network or window |
| Settings, accounts, which login applies, log patterns, EverQuest's files | `crates/proxy-core`, with no network or window |
| The running proxy, the connection to an SSO backend, watching files | `crates/runtime`, with no window |
| Tray, windows, start, update | `src-tauri` |
| The interface | `src/features`, one folder for each part |

A command between the interface and the program has several places, and all of them change
together: `src-tauri/src/commands.rs`, the handler list in `src-tauri/src/lib.rs`,
`src-tauri/permissions/allow-app-commands.toml`, and `Client.ts`, `TauriClient.ts`,
`MockClient.ts` and `schemas.ts` in `src/ipc`. The zone names stand in two files that must stay
the same: `src/data/zone_aliases.json` and `crates/proxy-core/src/zone_aliases.json`.

## How the program must behave

1. **When in doubt, pass the login on unchanged.** A missing backend, a late or broken answer or
   an unknown account sends the player's own packet on, complete. Never send a login that is
   rewritten in part.
2. **Secrets stay where they are.** Tokens live in the system keyring. No password, token or
   decrypted login appears in a log, an error, a notification or a test. Hold them in
   `SecretString`, whose `Debug` shows nothing, and send the interface none that it doesn't need
   for editing a local account.
3. **The player's files are theirs.** `eqhost.txt` is backed up before it changes and restored
   when the proxy stops. Settings the program doesn't know are kept. A file that can't be read is
   not overwritten. EverQuest writes its logs and exports while we read them: expect half a line
   and a file that shrinks.
4. **The messages to an SSO backend are a contract.** Change the
   [schema](schemas/README.md), its fixtures, the [guide](docs/backend-protocol.md) and the code
   together. Backends test against `main`, and older programs stay in use: add optional fields,
   and don't change or remove one.
5. **The names and layout of the release files are a contract too.** Installed versions look for
   them when they update. See [the release page](docs/RELEASE.md) before you touch the updater or
   a file name.
6. **The proxy listens only to its own computer**, unless the player chose otherwise. Don't weaken
   the check of a backend's certificate.
7. **Old settings keep working.** Players come from the 1.x version. A deliberate difference from
   it gets a row in [docs/parity.md](docs/parity.md).
8. **Never block the login or the window.** Files, network and keyring are read off the packet
   loop and off the interface's thread, with a time limit where someone may not answer.
9. **One general rule in one place.** Correct the rule that is wrong. Don't add a second special
   case beside a first.

## Code

- Follow the module you are in, and look for an existing helper or component before you write one.
- `unsafe` is denied. The few places that need it for Windows say why.
- Most players are on Windows, and code behind `cfg(windows)` is not even compiled on Linux. Say
  which system you built and tested on.
- `Cargo.toml` follows the `main` branch of eq-network, and `Cargo.lock` fixes the commit. Don't
  move it in passing, and use `--locked`.
- A comment says what the rule is and what it rests on, not the history of the change.

## Tests

- **Prove each test.** Break the rule, see the test fail for the right reason, then restore it.
  A bug fix needs a test that fails with the old behaviour.
- Test what the player's program and the server receive, through the proxy on the loopback
  address, as `crates/runtime/tests/proxy_loopback.rs` does. Cover the late answer, none, a
  repeated packet and packets out of order.
- Test the interface with `MockClient`, by what the player sees and does.
- The packets in `crates/protocol/tests/fixtures` show what the 1.x version did. Don't edit one to
  get a pass.
- Use made-up accounts, names and tokens, and temporary folders. No test touches the real keyring
  or a real EverQuest folder.
- Do not weaken, delete or ignore a test to get a pass.

## Checks to run

```console
npm test
npm run build
cargo fmt --all -- --check
cargo clippy --workspace --locked --all-targets -- -D warnings
cargo test --workspace --locked
```

The automatic checks run the same on Linux, and nothing tests a pull request on Windows. On a
first pull request they wait for a maintainer, so run them yourself.

## Documents and release note

- Update the page that describes what you changed, in the same pull request.
- A change players will notice needs one file in `releasenotes/notes/`, as
  [Writing release notes](releasenotes/README.md) describes. Leave version numbers alone: the
  release sets them.

## The pull request

Make one topic complete: code, tests, documents and note together. Leave out unrelated
clean-ups, formatting and dependency updates. Keep it a draft until the checks pass.

The title says what changes for the player, as in "Read exports only after the write finishes".
The description is short and in plain words:

1. **What was wrong**, as a player sees it, and the cause.
2. **What changes**, for SSO accounts and for local ones, and what stays as it was.
3. **Compatibility** with older versions, their settings and SSO backends.
4. **Tests and checks**: what is new, what you ran, on which system, with the result.
5. **Not checked**, such as Windows or a real login, with short steps for whoever tries it. For a
   change to a window, add a picture that shows no real account or character.

Only write what you did. "Not run" is a fine answer.

## Never commit or post

- `proxyconfig.ini`, account or character lists, `proxy.log`, EverQuest logs, exports or packet
  captures.
- Account, character and other players' names, passwords, tokens or addresses.
- Code copied from any other project, whatever its license, or decompiled code. Read how it
  behaves, then write your own. Using a project as a dependency is fine.
- Details of a server's login protection or cheat detection, or ways round them.
- Your own machine's paths, or links to agent sessions and chats, also in commit messages.
