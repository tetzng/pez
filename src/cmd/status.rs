use crate::{
    git,
    lock_file::{self, FileStatus, Plugin},
    utils,
};
use std::{collections::BTreeMap, path::Path};
use tabled::{Table, Tabled};

#[derive(Tabled)]
struct Row {
    repo: String,
    lock: &'static str,
    cache: &'static str,
    files: String,
}

fn files(plugin: &Plugin, root: &Path) -> String {
    if plugin.files.is_empty() {
        return "none".into();
    }
    let mut counts = BTreeMap::new();
    for file in &plugin.files {
        let state = match file.status(root) {
            Ok(FileStatus::Verified) => "verified",
            Ok(FileStatus::Modified) => "modified",
            Ok(FileStatus::Missing) => "missing",
            Ok(FileStatus::Unverified(_)) => "unverified",
            Err(_) => "unsafe",
        };
        *counts.entry(state).or_insert(0) += 1;
    }
    counts
        .into_iter()
        .map(|(name, n)| format!("{n} {name}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn row(plugin: &Plugin, lock: &'static str, data: &Path, fish: &Path) -> Row {
    Row {
        repo: plugin.repo.as_str(),
        lock,
        cache: if git::is_local_source(&plugin.source) {
            "local"
        } else {
            git::cache_status(data, plugin).label()
        },
        files: files(plugin, fish),
    }
}

pub(crate) fn run() -> anyhow::Result<()> {
    let (config, _) = utils::load_optional_config()?;
    let (lock, _) = utils::load_optional_lock_file()?;
    let data = utils::load_pez_data_dir()?;
    let fish = utils::load_fish_config_dir()?;
    let mut notes = Vec::new();
    if config.is_none() {
        notes.push("pez.toml missing");
    }
    if lock.is_none() {
        notes.push("pez-lock.toml missing");
    }
    if crate::recovery::check().is_err() {
        notes.push("Pending operation or unreadable recovery state. Run pez doctor");
    }

    let lock = lock.unwrap_or_else(lock_file::init);
    let mut entries = lock.index()?;
    let mut rows = Vec::new();
    for spec in config.iter().flat_map(|c| c.plugins.iter().flatten()) {
        let target = spec.to_resolved()?;
        let repo = target.plugin_repo.as_str();
        rows.push(match entries.remove(&repo) {
            Some(plugin) => {
                let state = if plugin.check_target(&target, &spec.get_name()?).is_ok() {
                    "matched"
                } else {
                    "drift"
                };
                row(plugin, state, &data, &fish)
            }
            None => Row {
                repo,
                lock: "missing",
                cache: "-",
                files: "-".into(),
            },
        });
    }
    rows.extend(entries.into_values().map(|p| row(p, "extra", &data, &fish)));
    rows.sort_by(|a, b| a.repo.cmp(&b.repo));
    for note in notes {
        println!("{note}");
    }
    if rows.is_empty() {
        println!("No plugins.");
    } else {
        println!("{}", Table::new(rows));
    }
    Ok(())
}
