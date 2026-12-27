# Contributing to pez

For vulnerabilities, use the [private reporting process](SECURITY.md).
For other bugs, include the pez version or commit, operating system, fish
version and a minimal reproduction. Remove credentials, private URLs and
personal paths from examples and logs.

## Set up

Use stable Rust with rustfmt and Clippy, Git and fish 3.7 or 4.x. For
native dependencies, install a C toolchain, CMake, Make, Perl and
`pkg-config` or use the [Nix development shell](docs/install.md#development-shell).
Run the commands below from the repository root.

## Write a regression test

Use a temporary directory and a local fixture so the test leaves your
own fish setup untouched. The [CLI tests](tests/cli_main.rs) use
`run_pez` to isolate the configuration, data and target directories.
For unit tests, reuse the [test helpers](src/tests_support/).
To see how pez protects an unmanaged file during install, run the focused test below.

```sh
cargo test --locked --all-features --test cli_main -- --exact cli_install_rejects_unmanaged_files_before_copying_any_plugin
```

Add a regression test that fails before the fix and passes afterward.
For changes that write files, also verify what happens to existing edits
when the operation fails. Use the [activation test](tests/activation.rs)
for shell events and `conf.d` behavior.

## Check your change

```sh
cargo fmt --all
cargo clippy --locked --workspace --all-targets --all-features
cargo test --locked --workspace --all-features
cargo test --locked --all-features --test activation -- --ignored
RUSTDOCFLAGS=-Dwarnings cargo doc --locked --workspace --all-features --no-deps --document-private-items
```

The activation test runs separately because it needs fish. If the config
schema changes, run `cargo run --locked -p xtask -- gen-config-schema`
and review the diff in `config.schema.json`. For workflow or tooling changes,
run the relevant [CI checks](docs/install.md#run-the-security-checks).

## Check representative fish plugins

The optional [lifecycle test](tests/fisher_plugins.py) runs third-party
fish code. Review the pinned revisions and use a disposable environment.
The test uses separate temporary homes and a local Node index. These
isolate fish state but do not sandbox plugin code. Use Python 3.11 or
later, fish 4.1 or later, Git, curl and fzf.

```sh
cargo build --locked -p pez
python3 tests/fisher_plugins.py --fetch
```

Use `--mirrors DIR` in place of `--fetch` to read local Git repositories
at `DIR/owner/repo` containing both pinned commits. The test advances a
temporary branch between two revisions of Tide, fzf.fish, nvm.fish, z and
autopair.fish. It checks install, upgrade, repeated commands, uninstall,
fresh shells, event arguments, functions and completions or key bindings.
The regular activation tests cover local fixtures in CI without fetching
or running those plugins.

## Open a pull request

Keep each PR focused on one change. Include the affected commands, the
expected behavior and the checks you ran. Update examples and command
help alongside behavior changes. Use a conventional commit subject of
at most 72 characters, such as `fix(install): preserve edited plugin files`.
