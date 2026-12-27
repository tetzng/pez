# Upgrading pez

## Compatibility before 1.0

Use the documentation for the tag or commit you installed. A development
build can share the last release's version number. Check `pez --help` and
the relevant subcommand's help before using a new option. For security
updates, see [supported versions](../SECURITY.md#supported-versions).

### Scripts and stored state

Before 1.0, minor releases may change commands, flags and report formats.
We aim to preserve documented behavior in patch releases. Safety fixes can
reject inputs or operations that previously succeeded. Review the upgrade
notes and test automation against the exact build before switching.

- Pin the binary and use the [command reference](commands.md) for that
  version. Parse documented JSON on standard output where available.
  Allow extra fields and stop on unknown actions or statuses. Avoid
  parsing logs, prompts, human-readable details, tables or help text.
- Check the exit status even when a report is present. For example,
  `status --strict`, `doctor --strict`, `verify` and blocked previews can
  return a report with a nonzero exit. Input errors can fail before
  producing any JSON. A failed batch can still change individual plugins.
- Keep a trusted copy of the config and lockfile. The current reader
  accepts lockfile versions 1 and 2 and rejects unknown versions. Saving
  writes version 2. Never assume an older writer preserves newer fields.
  Treat snapshot manifests, history and journals as internal formats.
  Restore with the build that created them.

## 0.7.0

Use [status](commands.md#status) to check an installation offline and
[plan](commands.md#plan) to preview changes. You can now inspect startup
code before the first install, restore missing files from a lockfile
and undo recorded changes with [rollback](commands.md#rollback).

Stop other writers first. Back up `pez.toml`, `pez-lock.toml`, the plugin
cache and your fish files together. Keep your current binary until you
finish verifying the upgrade. If you are upgrading from a version before
0.6.0, also follow the [0.6.0 checks](#060) for files without recorded hashes.

### Intel Macs

[Nixpkgs 26.11 dropped Intel Mac support](https://nixos.org/manual/nixpkgs/unstable/release-notes#x86_64-darwin-26.11).
The pez flake no longer provides `x86_64-darwin` outputs. To build or
develop on an Intel Mac, use [Cargo](install.md#build-from-source)
outside the Nix shell. To install a binary, use
[Homebrew](install.md#install-with-homebrew) or the `x86_64-apple-darwin`
[release archive](install.md#install-a-release-binary).

### Inspect the installation

- Start with `pez status`, `pez verify` and `pez lock --check`. If the last
  command reports `No recorded selector`, follow the
  [0.6.0 lockfile steps](#missing-git-selectors) below.
- After reviewing startup code, run `pez activate fish | source` and
  `pez activate fish --check` in each active shell. Old wrappers may miss
  events. Use `--no-hooks` to suppress events for a single command.
  Fish can still load startup files when a new shell opens.
- Review `pez plan` and `pez diff --conf-d` before an update. Previews may
  contact remotes. A ref can move between review and execution. Use a
  reviewed full commit ID to pin a revision.
- Use `pez diff --install --conf-d` before an initial install. Review
  startup files even when you suppress hooks. Install and update events
  run only for plugins changed by a successful command. Uninstall events
  still precede removal. Run `pez status` after a failed batch.
- Review a warning about matching branch and tag names. The branch still
  wins for a version selector. Choose `branch` or `tag` to make it explicit.
- Check file and cache names that differ only in case. On a shared
  destination, resolve ownership before retrying an operation.

### Missing Git selectors

In 0.6.0, pez recorded the Git commit but omitted the branch, tag or
version used to select it. Even if every file passes `pez verify`,
`pez status` can report lock drift and `pez install --locked` can stop.
Review the plugin's `commit_sha` in [`pez-lock.toml`](configuration.md#pez-locktoml)
before proceeding.

- **Keep the exact commit.** In that plugin's `pez.toml` entry, replace
  `branch`, `tag` or `version` with `commit` set to the full reviewed ID.
  Run `pez lock --check` again. This works offline.
- **Keep tracking the configured reference.** Replace `owner/plugin` with
  the affected repository and run
  `pez upgrade --dry-run --format json owner/plugin`. This can contact
  the remote. Look for `action` set to `selector` with matching `from`
  and `to` commits. If the commit stays the same,
  `pez upgrade owner/plugin` records the selector without copying files
  or running hooks.

The real upgrade resolves the reference again. If it moves, the command
can change installed files. Review [the proposed changes](commands.md#diff)
before accepting a new revision. A [moved tag](commands.md#upgrade)
requires separate review. Repeat `pez lock --check` and `pez status`
afterward.

### Backups and repairs

- [History](commands.md#history) is opt-in for routine plugin changes.
  Applying a repair or rollback saves a backup even when history is off.
  Keep independent backups of the cache and fish configuration. Rollback
  cannot undo Git checkout changes or side effects of plugin code.
- `pez install --locked` fills missing files at the locked revision.
  Use `pez doctor --fix` to preview an offline repair. Review it before
  adding `--apply`. `pez rollback` previews the latest recorded change
  and requires its ID to apply it.
- Named [snapshots](commands.md#snapshot) restore missing files. Keep
  backups private. For a Fisher migration, review the
  [inventory and SSH paths](migrate-from-fisher.md) before switching.
- For help, review `pez doctor --report` before sharing its output.
  The detailed JSON diagnostics may expose personal paths and sources.

## 0.6.0

If you already use pez, **review the files on disk before upgrading any
plugins**. This release records a SHA-256 checksum for each file it installs.
A file copied by an older version may have no recorded checksum.

### Before replacing the binary

1. Stop other pez operations. Back up `pez.toml`, `pez-lock.toml`, your
   plugin cache, and your fish configuration together. Check the
   [directory overrides](configuration.md#locations) if you use dotfiles
   or multiple fish configurations.
2. Review `conf.d` before opening a new shell. A previous install may have
   left a startup file behind after an upstream rename. Inspect untracked
   files individually. Some may be your own scripts.
3. [Install the new binary](install.md). Check `pez --version` in each shell.
   Avoid mixing writers from different versions.

### Check existing state

Run these read-only checks first.

```fish
pez config validate
pez list --format table
pez verify
pez doctor --strict
```

A nonzero result from `verify` can mean the old lockfile lacks checksums.
Compare **every** unverified file with a trusted copy from the recorded
commit or local source. Save personal edits separately. Investigate missing,
changed or unexpected files before continuing.

Only after reviewing all unverified files, run
`pez verify --record-unverified` to trust their current contents. Then
repeat `pez verify` and `pez doctor --strict`. Recording checksums does not
authenticate plugin code.

Reading a version 1 lockfile leaves it unchanged. Preview a format-only
conversion with [`pez lock migrate`](commands.md#migrate-a-legacy-lockfile).
After backing up the original, run `pez lock migrate --apply`. Neither
command records hashes or fills in unknown selectors. An ordinary lockfile
save also writes version 2. An older binary may discard checksums. If you need to go back,
stop all writers and restore the matching backup together with the old
binary. See [interrupted operations](configuration.md#interrupted-operations)
if a previous command stopped midway.

### Changes that can affect scripts

- `--force` cannot overwrite edited, unverified or unrelated files. Resolve
  [file conflicts](commands.md#verify) first.
- `list --outdated` exits unsuccessfully when a comparison fails. Check the
  exit status before consuming JSON. Successful empty results are `[]`.
- Check [Git URL and selector rules](configuration.md#peztoml). Remove
  embedded credentials and resolve duplicate entries. A changed explicit
  tag requires [review](commands.md#upgrade) before upgrading.
- Refresh the [fish wrapper](commands.md#activate) with
  `pez activate fish | source` after reviewing startup scripts. The wrapper
  skips unverified hooks. Fish can still load these files at startup.
- Before migrating from Fisher, pause its updates and follow the
  [migration guide](migrate-from-fisher.md). Never remove shared paths
  through Fisher after installing their replacements with pez.
