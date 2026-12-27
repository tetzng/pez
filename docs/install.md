# Install and Build

Already using pez? [Read the upgrade notes](upgrading.md) before changing
installed plugins. This guide covers 0.7.0. Check `pez --version` after
installation. Homebrew and GitHub Releases can lag behind this checkout.

## Requirements

- A prebuilt `pez` binary does not require Cargo.
- Cargo is required for `cargo install` and source builds.
- Use fish 3.7 or 4.x for shell activation. CI runs the wrapper on
  [Ubuntu 24.04's fish 3.7](https://packages.ubuntu.com/noble/fish) and
  the current Ubuntu and Homebrew packages. Each job reports its exact
  fish version. Individual plugins may require a newer shell.
- Nix is optional.

## Install with Homebrew

The [tap](https://github.com/tetzng/homebrew-pez) installs the stable binary
and its fish completions on Apple silicon and Intel Macs, and on Arm64 and
x86-64 Linux.

```sh
brew install tetzng/pez/pez
brew test tetzng/pez/pez
```

Open a new fish session to load the completions. To check the build
attestation yourself, follow the manual installation steps below.

## Install a Release Binary

Download the archive for your platform from
[GitHub Releases](https://github.com/tetzng/pez/releases).

For releases with build attestations, verify the archive with the
[GitHub CLI](https://cli.github.com/manual/gh_attestation_verify) before you
extract it. Replace `TAG` with the release tag, including the `v` prefix.
Use the name of the archive you downloaded.

```sh
gh attestation verify pez-aarch64-apple-darwin.tar.xz --repo tetzng/pez --signer-workflow tetzng/pez/.github/workflows/release.yml --source-ref refs/tags/TAG
```

If verification fails, do not run the binary. Older releases may lack
attestations. Comparing the archive's SHA-256 digest with `sha256.sum` checks
for corruption but cannot prove which workflow built the archive.

On macOS or Linux, substitute your archive name in this Apple silicon example.

```sh
tar -xf pez-aarch64-apple-darwin.tar.xz
./pez-aarch64-apple-darwin/pez --version
```

On Windows, extract the ZIP file in PowerShell. This example uses the x64 build.

```powershell
Expand-Archive .\pez-x86_64-pc-windows-msvc.zip -DestinationPath .\pez-release
.\pez-release\pez.exe --version
```

Asset names vary by release and platform, so use the release page as the source
of truth. After verification, place `pez` or `pez.exe` on your `PATH`.

## Install with Cargo

Install the latest stable [crates.io package](https://crates.io/crates/pez)
using its published lockfile.

```sh
cargo install --locked pez
pez --version
```

Check the printed version before using the examples. GitHub Releases
and Homebrew shipped 0.6.0 without a corresponding crate. Starting with
0.7.0, stable releases target all three channels. A channel can lag during
publication or recovery. To select a specific published version, use
`cargo install --locked --version '=0.7.0' pez` once that version appears.

For an unreleased version, run the following from the source checkout.

```sh
cargo install --locked --path .
pez --version
```

## Run with Nix

The flake supports Apple silicon Macs (`aarch64-darwin`) and Linux
(`aarch64-linux` and `x86_64-linux`). On Intel Macs, use
[Homebrew](#install-with-homebrew), the `x86_64-apple-darwin`
[release archive](#install-a-release-binary) or [Cargo](#build-from-source).

```sh
nix run github:tetzng/pez -- --version
```

If flakes are not enabled globally:

```sh
nix --extra-experimental-features 'nix-command flakes' run github:tetzng/pez -- --version
```

## Build from Source

Build with Cargo from the repository root. On both Intel and Apple
silicon Macs, install Rust and the Xcode Command Line Tools first.

```sh
cargo build --locked --release
./target/release/pez --version
```

On [supported Nix systems](#run-with-nix), you can also use the flake.

```sh
nix build .#
./result/bin/pez --version
```

## Development Shell

On [supported Nix systems](#run-with-nix), the development shell provides
the Rust toolchain, `rustfmt`, `clippy` and fish from the pinned flake input.

```sh
nix develop .#
```

CI runs the workspace tests on stable, beta, nightly and the exact
[release compiler](../.github/release/rust-version). The release workflow
reads the same version for all seven targets. To run the pinned tests locally
in a POSIX shell, use the version from that file.

```sh
version="$(tr -d '\r' < .github/release/rust-version)"
rustup toolchain install "$version" --profile minimal
cargo +"$version" test --locked --workspace --all-features
```

The Windows x64 job runs selected CLI tests with temporary Git repositories.
It covers installation, cache checks, offline restore, upgrades and removal.
It does not exercise fish startup or Unix permissions.

With fish on your `PATH`, run the activation test that CI runs on Linux and macOS.

```sh
cargo test --locked --all-features --test activation -- --ignored
```

## Shell Files

Install completions:

```sh
pez completions fish > ~/.config/fish/completions/pez.fish
```

Activate current-shell hooks:

```fish
pez activate fish | source
```

Persist activation from `~/.config/fish/config.fish`:

```fish
if status is-interactive
    pez activate fish | source
end
```

## Release Notes for Maintainers

### Run the security checks

The [Security workflow](../.github/workflows/security.yaml) runs on pull requests,
on pushes to `main`, and once a day. With mise and Python 3.11 or newer installed,
run these checks from the repository root. The [CI lockfile](../.github/mise.lock) covers
Linux x86-64 and macOS on Apple silicon.

```sh
MISE_CONFIG_FILE="$PWD/.github/mise.toml" mise exec --locked -- sh -ec '
  cargo audit --deny warnings
  cargo deny --locked --workspace --all-features check --hide-inclusion-graph bans licenses sources
  actionlint
  shellcheck .github/*.sh
  zizmor --strict-collection .
  ruff check --isolated --no-cache --target-version py311 .github
  python3 -B -m unittest discover -s .github/release
  python3 -B -m unittest discover -s .github/maintenance
'
```

Ruff checks the release and maintenance scripts and their tests with the
default rules of the locked version. The isolated check ignores local settings.
Set `GH_TOKEN` for zizmor's online checks. Run `pinact run` with the workflow's
path to pin new actions to full commit SHAs.

`cargo audit` checks advisories. `cargo deny` rejects registry dependencies
with a bare `*` requirement, registries other than crates.io, and Git sources.
Its [license list](../deny.toml) covers the current workspace dependencies.
Review any new license requirements before expanding the list.

On pull requests, the Security job summary compares the base `Cargo.lock`
with the proposed merge. It lists external package additions, removals,
version changes and new or resolved duplicates. A package is direct if
either lockfile lists it under a workspace package. Review the lockfile
diff itself for source and checksum changes. To trace a duplicate locally,
run `cargo tree --locked --workspace --all-features --target all -i NAME@VERSION`.

### Review updates

The daily [Maintenance workflow](../.github/workflows/maintenance.yaml)
checks the Cargo and GitHub Actions queues independently. It fails when a
successful Dependabot root scan is missing for seven days, a PR has been
open for 14 days or five bot PRs are open for one ecosystem. A week covers
weekends and short outages. The longer PR window allows time for review.
The five-PR warning uses the [default version update limit](https://docs.github.com/en/code-security/reference/supply-chain-security/dependabot-options-reference#open-pull-requests-limit).
Security updates have a separate limit but can share branch names, so
confirm capacity in [Dependabot](https://github.com/tetzng/pez/network/updates).
Review open PRs and check for paused updates or changes to the scan names.
Individual PR refreshes do not count as root scans. Run the workflow
manually on `main` to recheck. It never updates or closes PRs.

Maintenance also compares mise, its locked tools and the release compiler
with their stable GitHub releases. It flags a changed nixpkgs revision
when the upstream commit is at least 30 days newer than the lock, allowing
monthly review of the moving branch. Available updates produce warnings.
Inconsistent tool locks and failed lookups fail the job. Run
`python3 -B .github/maintenance/pins.py` with an authenticated GitHub CLI
to reproduce the report. Review compatibility and checksums before changing
pins. Test all supported systems before updating `flake.lock`.

The [Nix update check](../.github/workflows/nix-update.yaml) runs on Mondays
and on manual dispatch from `main`. Each Linux runner updates the inputs
in a temporary archive of the checked-out commit. It reports the old and
candidate nixpkgs revisions, evaluates every supported system, checks
package homepages and builds and runs the native package. The job has
read-only access and discards the temporary lockfile. Check that both
runners tested the same revision before proposing an update.

To try the current upstream revision locally, run the following from
the repository root with Git, Nix flakes, Python 3.11 or newer and jq.
The archive includes only files committed in `HEAD`.

```sh
bash .github/check-nix.sh --update
```

### Prepare a release

In the Actions allowlist, pin `actions/attest` and
`rust-lang/crates-io-auth-action` to the commits in the
[release workflow](../.github/workflows/release.yml).
When upgrading either action, verify the new commit and update its
allowlist entry before merging. Keep full-length SHA pinning enabled.

Run the [Release workflow](../.github/workflows/release.yml) manually on
`main` to test all seven [build targets](../.github/release/release.py).
Both manual and tag runs list the crate contents, dry-run Cargo publication,
verify the archived commit and install the extracted package offline.
Manual runs skip attestation, publication, the Homebrew update and
crates.io authentication.
Both manual and tag runs check the commit before building. It must be on
`main` and have successful CI and Security push runs on that exact SHA.
The plan checks the GitHub Actions app, workflow path, check suite and
result for `cargo fmt`, `cargo clippy`, `cargo test (stable)`,
`config schema` and `security checks`. Keep the required names in
`release.py` in sync with the main ruleset. A check on the pull request
cannot satisfy the release check. Wait for the main runs to finish before
starting a rehearsal or creating a tag.

Each runner builds with locked dependencies and checks `pez --version`.
Packaging verifies the executable format and CPU architecture, checks that
GNU/Linux binaries require at most glibc 2.35, and rejects dynamic musl
executables. Archive timestamps, ownership and permissions are normalized.
This makes packaging repeatable for identical inputs. Separate compiler
runs can still produce different binaries.

After packaging, each target runner extracts its own archive, checks the
README and license, and runs the packaged executable. Attestation requires
all seven smoke tests and the Cargo package check to succeed.
Download the `release-assets` artifact and run `sha256sum --check sha256.sum`
in the extracted directory to verify the archives and source tarball.

To publish, tag a trusted commit with `v` followed by the exact version in
`Cargo.toml`, for example `v0.7.0`. A separate job attests each file in
`release-assets` before publication. Only that job has `attestations: write`.
The attestation and crates.io jobs both have `id-token: write`.
The attestation remains in
[Sigstore's public transparency log](https://docs.github.com/en/actions/concepts/security/artifact-attestations)
even if publication later fails.

Only the GitHub release job has `contents: write`.
Stable releases also update `Formula/pez.rb` in
`tetzng/homebrew-pez`. Prereleases skip both the tap update and
crates.io publication.
Updates to the tap run one at a time. Retrying an older release or the
identical formula leaves the tap unchanged. If the same version has
different contents, compare the published checksums and the tap in a PR
before making a correction. A concurrent edit causes the write to fail.
Review the current formula before retrying the failed job.
When multiple releases overlap, check the newest stable release against
the tap. GitHub can replace a pending update with a later request.

Restrict the `homebrew` environment to tags matching `v*`. Store
`HOMEBREW_TAP_TOKEN` as a secret in that environment and grant it
write access to contents only in `tetzng/homebrew-pez`. Remove any
repository-level copy after migrating the secret.

### Set up Trusted Publishing

Before the first stable tag, create the `crates-io` environment in
`tetzng/pez`. Under **Selected branches and tags**, add only a **Tag**
rule for `v*`. Leave the environment free of secrets. As a crate owner,
open [pez settings](https://crates.io/crates/pez/settings), choose
**Trusted Publishing** → **Add** and select **GitHub**. Use owner
`tetzng`, repository `pez`, workflow filename `release.yml` and
environment `crates-io`. Include the environment even though the field
is optional. Do not store a crates.io API token in GitHub.

After a stable GitHub release succeeds, the crates.io job runs independently
of Homebrew. It repackages the same commit with the pinned compiler and
compares the SHA-256 with the archive installed in this run. It skips
authentication if that version already has the same checksum on crates.io.
A yanked version or a checksum mismatch stops the job. Only the publish
step receives the short-lived token. The job skips a second build so no
dependency build scripts run with publishing credentials.

After both distribution jobs succeed, **Verify stable distribution** checks
the latest GitHub release, the tap version and the latest stable crate
against the tag. It waits briefly for the crates.io API and index to agree,
checks the published archive digest, installs that exact version with
`--locked` in a temporary directory and checks `pez --version`. This
read-only job has no publishing credentials.

### Recovering a failed release

1. Check the failing job and the exact commit. If checks on `main` were
   still running, wait for them before retrying. For a code change, merge
   the fix and rehearse again. Never move or recreate a release tag.
2. If a build or smoke test fails, check the target, runtime dependencies
   and archive contents. Retry transient failures for the same commit.
   If signing fails, check the action allowlist, OIDC permissions and
   artifact availability. Keep publication blocked until signing succeeds.
3. If GitHub publication fails, inspect drafts and published releases.
   A failed workflow can already have created a release. Compare every asset
   with the checksums and attestations from that run. If nothing exists
   and the verified artifacts are still available, retry the failed job.
   Resolve a partial draft before publishing. Use a new patch version for
   missing or incorrect assets on an immutable published release.
4. If only Homebrew fails, verify the published archives first, then check
   the environment secret, tap permissions and current Formula. Retry the
   failed Homebrew job alone. If artifacts have expired, submit the verified
   `pez.rb` to the tap in a PR and run its platform tests. Keep the GitHub
   release and tag unchanged.
5. If **Publish to crates.io** fails or times out, first check the
   [pez index](https://index.crates.io/3/p/pez) for the exact `vers`.
   Check `yanked` and compare `cksum` with the SHA-256 from **Verify Cargo
   package** in the same run. Allow time for the index to update.
   If the version is missing, check the publisher settings and action
   allowlist, then retry only the failed job. If the digest matches and
   the version is active, rerunning that job skips upload and lets the
   dependent check proceed. Stop on a mismatch or a yanked version.
   Investigate before preparing a new version. Published crates cannot
   be overwritten.
6. If only **Verify stable distribution** fails, compare the three versions
   first. For a propagation delay, retry only that check. If a newer
   stable release has superseded this run, verify the newer release instead.
   Leave successful releases, packages and tap updates in place.
