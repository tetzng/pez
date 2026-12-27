mod diff;

pub(crate) use diff::plugin_changes;

use crate::{cli::LockCommand, git, lock_file, utils};
use anyhow::{Context, Result, ensure};
use serde_derive::Deserialize;
use std::fs;

pub(crate) fn run(command: Option<&LockCommand>) -> Result<()> {
    match command {
        Some(LockCommand::Diff { old, new, format }) => diff::run(old, new, format.is_some()),
        Some(LockCommand::Migrate { apply }) => migrate(*apply),
        None => {
            let (config, _) = utils::load_config()?;
            let (lock, path) = utils::load_lock_file()?;
            lock.check_config(&config)?;
            println!("Lockfile matches configuration at {}", path.display());
            Ok(())
        }
    }
}

#[derive(Deserialize)]
struct Header {
    version: toml::Spanned<u32>,
}

fn migrate(apply: bool) -> Result<()> {
    crate::recovery::check()?;
    let path = utils::load_lock_file_dir()?.join("pez-lock.toml");
    let mut text =
        fs::read_to_string(&path).with_context(|| format!("Cannot read {}", path.display()))?;
    let lock = lock_file::parse(&path, &text)?;
    lock.index()?;
    let unverified = lock
        .plugins
        .iter()
        .flat_map(|p| &p.files)
        .filter(|f| f.sha256.is_none())
        .count();
    let missing = lock
        .plugins
        .iter()
        .filter(|p| !git::is_local_source(&p.source) && p.selector.is_none())
        .count();
    if lock.version == 2 {
        println!("Lockfile is already at version 2.");
    } else {
        ensure!(lock.version == 1, "Expected lockfile version 1");
        let header: Header =
            toml::from_str(&text).map_err(|_| anyhow::anyhow!("Cannot locate lockfile version"))?;
        let span = header.version.span();
        ensure!(
            text.get(span.clone()).is_some(),
            "Invalid lockfile version position"
        );
        text.replace_range(span, "2");
        ensure!(
            lock_file::parse(&path, &text)?.version == 2,
            "Cannot update lockfile version safely"
        );
        if apply {
            utils::save_state_file(&path, &text)?;
            println!("Migrated lockfile from version 1 to version 2.");
        } else {
            println!(
                "Would migrate lockfile from version 1 to version 2. Run pez lock migrate --apply to write."
            );
        }
    }
    println!("{unverified} unverified file(s), {missing} missing selector(s).");
    if unverified > 0 || missing > 0 {
        println!(
            "Review the original sources and run pez verify and pez lock --check. Migration does not establish trust."
        );
    }
    Ok(())
}
