# Install and Build

## Requirements

- A prebuilt `pez` binary does not require Cargo.
- Cargo is required for `cargo install` and source builds.
- The fish shell is required to use installed plugins and to source the
  activation code.
- Nix is optional.

## Install a Release Binary

Download the asset for your platform from
[GitHub Releases](https://github.com/tetzng/pez/releases). Release assets are
platform archives, so extract the downloaded file first.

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

When the crate is published to crates.io:

```sh
cargo install pez
```

From this repository checkout:

```sh
cargo install --path .
```

## Run with Nix

```sh
nix run github:tetzng/pez -- --version
```

If flakes are not enabled globally:

```sh
nix --extra-experimental-features 'nix-command flakes' run github:tetzng/pez -- --version
```

## Build from Source

```sh
cargo build --release
./target/release/pez --version
```

With Nix:

```sh
nix build .#
./result/bin/pez --version
```

## Development Shell

```sh
nix develop .#
```

The Nix shell provides the Rust toolchain, `rustfmt`, `clippy`, and fish from
the pinned flake input. Outside Nix, use your normal Rust toolchain.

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

The [Security workflow](../.github/workflows/security.yaml) runs on pull requests,
on pushes to `main`, and once a day. With mise and Python 3.11 or newer installed,
run these checks from the repository root. The [CI lockfile](../.github/mise.lock) covers
Linux x86-64 and macOS on Apple silicon.

```sh
MISE_CONFIG_FILE="$PWD/.github/mise.toml" mise exec --locked -- sh -ec '
  cargo audit --deny warnings
  cargo deny --locked --workspace --all-features check --hide-inclusion-graph bans licenses sources
  actionlint
  zizmor --strict-collection .
  python3 -B -m unittest discover -s .github/release
'
```

Set `GH_TOKEN` for zizmor's online checks. Run `pinact run` with the workflow's
path to pin new actions to full commit SHAs.

`cargo audit` checks advisories. `cargo deny` rejects registry dependencies
with a bare `*` requirement, registries other than crates.io, and Git sources.
Its [license list](../deny.toml) covers the current workspace dependencies.
Review any new license requirements before expanding the list.

Run the [Release workflow](../.github/workflows/release.yml) manually on
`main` to test all seven [build targets](../.github/release/release.py)
without publishing.
Each runner builds with the locked dependencies and checks `pez --version`.
Download the `release-assets` artifact and run `sha256sum --check sha256.sum`
in the extracted directory to verify the archives and source tarball.

To publish, tag a trusted commit with `v` followed by the exact version in
`Cargo.toml`, for example `v0.5.1`. Only the GitHub release job has
`contents: write`. Stable releases also update `Formula/pez.rb` in
`tetzng/homebrew-pez`. Prereleases skip the tap update.

Restrict the `homebrew` environment to tags matching `v*`. Store
`HOMEBREW_TAP_TOKEN` as a secret in that environment and grant it
write access to contents only in `tetzng/homebrew-pez`. Remove any
repository-level copy after migrating the secret.
