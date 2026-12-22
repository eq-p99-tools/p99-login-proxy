# Writing release notes

For a change users will notice, add a UTF-8 Markdown file here with a unique,
descriptive name. Use `<slug>.feature.md` for features, `<slug>.fix.md` for
fixes or `<slug>.md` for other changes. Internal work needs no invented entry.

Start each bullet with `- `. Describe what changed for the user. You can add
more bullets or indent a continuation by two spaces. Skip headings, links to
the build and version numbers. The release workflow supplies them.

Leave the files in Git after the release. The [release runbook](../docs/RELEASE.md#release-notes)
explains which entries appear in each draft and when to use `rollup/`.
