# pez

A lockfile-backed plugin manager for fish.

pez installs fish plugins from Git repositories or local paths, copies their
fish assets into the standard config directories, and records the exact
installed state in `pez-lock.toml`.

Status: experimental. Back up your fish config before migrating, and verify the
result with `pez doctor` before removing another plugin manager.

> This guide follows the current checkout. Some commands are unreleased.
> Check `pez --version` and use the [0.7.0 guide](https://github.com/tetzng/pez/tree/v0.7.0)
> or the [0.6.0 guide](https://github.com/tetzng/pez/tree/v0.6.0) for those releases.
> Check [GitHub Releases](https://github.com/tetzng/pez/releases) for published
> versions or [build this checkout](docs/install.md#build-from-source).

## Why pez?

- A lockfile with installed commits and SHA-256 hashes of copied files
- [`pez config validate`](docs/commands.md#config-validate) to check configuration offline
- [`pez status`](docs/commands.md#status) to compare configuration, checkouts and installed files
- [`pez history`](docs/commands.md#history) to inspect operations recorded with `PEZ_HISTORY=1`
- [`pez snapshot create`](docs/commands.md#snapshot) to back up verified files and pez state
- [`pez snapshot diff`](docs/commands.md#compare-named-snapshots) to compare saved files and revisions offline
- [`pez rollback`](docs/commands.md#rollback) to review an undo before applying it
- [`pez plan`](docs/commands.md#plan) to preview installs, upgrades and removals together
- [`pez sync`](docs/commands.md#sync) to preview and apply configured changes without running hooks
- [`pez diff --conf-d`](docs/commands.md#diff) to review startup code before upgrading, or add `--install` before the first install
- [`pez lock --check`](docs/commands.md#lock) to detect drift between the config and lockfile
- [`pez lock diff`](docs/commands.md#compare-two-lockfiles) to compare saved revisions and file checksums offline
- [`pez install --locked`](docs/commands.md#restore-from-the-lockfile) to restore missing files at pinned revisions
- [`pez install --offline`](docs/commands.md#restore-from-the-lockfile) to restore from existing checkouts without fetching
- [`pez verify`](docs/commands.md#verify) to find local edits and missing files
- [`pez conflicts`](docs/commands.md#conflicts) to find file conflicts and duplicate functions
- [`pez info owner/repo`](docs/commands.md#info) to inspect an installed revision and its files offline
- [`pez dev .`](docs/commands.md#dev) to refresh local plugin copies without running hooks
- [`pez themes`](docs/commands.md#themes) to check the owner and status of installed themes
- [`pez why`](docs/commands.md#why) to trace a file, function or completion to its plugins
- GitHub shorthand, host-prefixed repos, full Git URLs, and local plugin paths
- [`pez doctor --fix`](docs/commands.md#repair-missing-files-offline) to preview recovery of missing files
- `doctor`, `files`, [`outdated`](docs/commands.md#outdated), `upgrade`, and `prune` commands for routine maintenance
- A guided migration path from fisher

**Upgrading to 0.7.0?** Back up your fish files, configuration, lockfile
and cache together. [Review the upgrade steps](docs/upgrading.md#070)
before changing plugins or reloading your shell.

## Install

Use a prebuilt binary from [GitHub Releases](https://github.com/tetzng/pez/releases)
when one is available.

On macOS or Linux, install the binary and fish completions with Homebrew.

```sh
brew install tetzng/pez/pez
```

Check [crates.io](https://crates.io/crates/pez) for the version you need.
The registry has no 0.6.0 package. If 0.7.0 is unavailable, use
[the source checkout](docs/install.md#install-with-cargo) for this guide.
These commands install the latest stable crate and show its version.

```sh
cargo install --locked pez
pez --version
```

Nix flakes support Apple silicon Macs and Linux (Arm64 and x86-64).

```sh
nix run github:tetzng/pez -- --version
```

More options: [docs/install.md](docs/install.md)

## Quick Start

Create the config file:

```fish
pez init
```

Add a plugin to `pez.toml`:

```toml
[[plugins]]
repo = "owner/repo"
```

Install and inspect:

```fish
pez install
pez list --format table
pez verify
pez doctor
```

Install a single plugin directly:

```fish
pez install owner/repo
pez install gitlab.com/owner/repo@branch:main
pez install ./local-plugin
```

Enable hooks in the current shell when plugins rely on `conf.d` events:

```fish
pez activate fish | source
```

Persist that activation from `~/.config/fish/config.fish` inside an
interactive-shell guard. Run
`pez activate fish --check` to check the wrapper in your current shell.
[Event handlers](docs/configuration.md#hooks-and-activation) receive one
argument, such as `owner/repo@v2` or `~/src/my-plugin`.

## Migrate from fisher

Pause Fisher and back up your entire fish setup before switching. Follow
the [migration guide](docs/migrate-from-fisher.md). Run `pez migrate --check`
against the original Fisher 5 inventory. Preview a copy of the list in a
clean target and review every [source](docs/migrate-from-fisher.md#source-formats)
and pin before installing.

```fish
pez activate fish | source
pez migrate --dry-run
```

After reviewing the preview and confirming exclusive ownership, run

```fish
pez migrate
pez install
pez list --format table
pez verify
pez doctor --strict
```

When you copy just the list, strict diagnostics warn about unknown file
ownership. Follow the [ownership checks](docs/migrate-from-fisher.md#verify-file-ownership)
before switching. Fisher 5 can claim identical files installed by pez. A
later Fisher removal can delete them even when `pez verify` passes.

## Docs

- [Upgrades and compatibility before 1.0](docs/upgrading.md)
- [Getting started](docs/getting-started.md)
- [Command reference](docs/commands.md)
- [Configuration and lockfile](docs/configuration.md)
- [Install and build](docs/install.md)
- [Migrate from fisher](docs/migrate-from-fisher.md)
- [FAQ](docs/faq.md)
- [Architecture](docs/architecture.md)
- [Contributing](https://github.com/tetzng/pez/blob/main/CONTRIBUTING.md)

## Security

[Report a vulnerability privately](SECURITY.md).

pez installs code from third-party repositories into your fish configuration.
It does not verify signatures or sandbox plugin code. Install plugins you trust,
check ownership before changing managers, and keep `pez doctor` in your
verification flow.

`pez verify` compares installed files with a trusted `pez-lock.toml`. If an
older lockfile lacks hashes, [review the files](docs/commands.md#verify)
before you record their current contents with `pez verify --record-unverified`.

## License

[MIT](./LICENSE)
