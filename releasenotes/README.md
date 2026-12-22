# Writing release notes

Add a note in the same pull request as a change users will notice.
Internal changes can skip this step.

## Write for the person using P99 Login Proxy

Start with what someone can do or the problem they’ll recognize. Aim for
one or two short sentences per bullet. For a new option, say where to find
it and whether it starts on. If an upgrade needs action, lead with that step.

Use **bold** for controls, **→** for menu paths and backticks for commands,
settings and filenames. Leave out issue numbers, commit IDs and
implementation details.

If a change affects SSO accounts, say whether it also applies to local
accounts. For automatic uploads, name the data and where it goes.

- **Good** — **Characters** and the logged-in tooltip show fractional levels to two decimal places. Level 59.5 appears as 59.50, and 60 stays 60.
- **Too vague** — Improved level display.

## Add a file

Run `reno new account-search` from the repository root. Keep the generated
suffix and replace the template with only the sections you need.

You can also write the file by hand without Reno or PyYAML. Use a short
slug and a fresh 16-character lowercase hexadecimal suffix, for example
`releasenotes/notes/account-search-a4c27e1b3d905f68.yaml`.
To generate a suffix with the Python standard library, run
`python -c "import secrets; print(secrets.token_hex(8))"`.

Use `features` for new capabilities, `fixes` for bugs and `other` for
removals, upgrade tips and compatibility changes. Each section holds a
list of Markdown strings. The workflow adds the headings and bullets.

```yaml
features:
  - "Search SSO **Accounts**, **Aliases** and **Tags** by character name. Hover over an account’s character list to see all its names."
```

For a fix, name the symptom and when it happened.

```yaml
fixes:
  - "The proxy now waits for EQ to finish writing `/outputfile inventory` exports. This prevents duplicate uploads during a save."
```

Check the [pull request preview](../.github/workflows/release-notes.yml).
Keep the file in Git after release. Create a new file for each later change.

## How notes reach a release

The [release workflow](../.github/workflows/release.yml) uses Reno to
collect notes from the tagged commit.

- A release candidate covers changes since the previous candidate in the
  same series. The first candidate starts from the previous stable release.
- A stable release combines changes since the previous stable release.
  The `notes/rollup/` directory holds stable-only highlights from earlier
  candidates that predate this workflow. Add new files directly to `notes/`.

Keep recurring setup instructions in
[the release footer](../.github/RELEASE_FOOTER.md).
