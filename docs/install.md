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

For macOS and Linux `.tar.xz` assets:

```sh
tar -xf pez-<target>.tar.xz
chmod +x pez
./pez --version
```

For Windows `.zip` assets in PowerShell:

```powershell
Expand-Archive .\pez-<target>.zip -DestinationPath .\pez-release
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
on pushes to `main`, and once a day. With mise and jq installed, run these
checks from the repository root. The [CI lockfile](../.github/mise.lock) covers
Linux x86-64 and macOS on Apple silicon.

```sh
MISE_CONFIG_FILE="$PWD/.github/mise.toml" mise exec --locked -- sh -ec '
  cargo audit --deny warnings
  actionlint
  zizmor --strict-collection .
  dist plan --output-format=json | jq -e -f .github/check-release-plan.jq
'
```

Set `GH_TOKEN` for zizmor's online checks. To pin a new action in a handwritten
workflow, run `pinact run` with the workflow's path.

Release tags must start with `v`, as in `v0.5.1`. Only tag commits you trust.
The Release workflow uses the tag in shell commands to publish GitHub releases.
Pull requests run `dist plan` with read-only access. CI checks that the
publishing workflow skips pull requests and each build container has a digest.

Change release action pins in [dist-workspace.toml](../dist-workspace.toml)
and run `dist generate --mode ci` to regenerate `v-release.yml`. Review the
[actionlint](../.github/actionlint.yaml) and [zizmor](../.github/zizmor.yml)
exceptions against the generated lines whenever you update cargo-dist.
