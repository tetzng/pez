# Report a security issue

Use [GitHub's private reporting form](https://github.com/tetzng/pez/security/advisories/new)
for vulnerabilities in pez, its build process, or its release artifacts.
Keep sensitive details out of public issues and pull requests.

## Supported versions

We investigate reports against the [latest stable GitHub release](https://github.com/tetzng/pez/releases/latest)
and the current `main` branch. Reports about earlier versions are welcome,
especially when upgrading could put user files at risk. Include the exact
tag or commit if you can. Development builds may share a version number
with the last release.

Fixes normally land on `main` and ship in a new release. Plan to upgrade
to receive fixes. Older releases have no guaranteed backports. See the
[upgrade guide](docs/upgrading.md) before changing versions.

## Reporting and response

Include the affected version or commit, your operating system, the steps to
reproduce the problem, and its impact. Remove tokens, private repository URLs,
and personal data from any logs or configuration you share.

For a summary without file paths, URLs or plugin names, use
[`pez doctor --report`](docs/commands.md#share-a-diagnostic-summary).
Review the platform and check results before including them in a report.
Keep the full output of `pez doctor --format json` private.

Treat lockfiles, backup directories, recovery journals and shell startup
scripts as private. A minimal reproduction with a temporary plugin is
usually enough.

Maintainers review reports privately, assess the affected versions and
impact, and coordinate fixes and disclosure with the reporter. We may ask
for more information through the private report. Response times depend on
maintainer availability.

If the problem is in a third-party fish plugin, contact the plugin's maintainer
privately. If pez contributes to the problem, report that here too.
