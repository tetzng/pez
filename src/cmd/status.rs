use crate::{
    cli,
    git::{self, CacheStatus},
    lock_file::{self, FileStatus, Plugin},
    utils,
};
use serde_derive::Serialize;
use std::{collections::BTreeMap, path::Path};
use tabled::{Table, Tabled};

type FileCounts = BTreeMap<&'static str, usize>;

#[derive(Serialize)]
struct Report {
    config_present: bool,
    lockfile_present: bool,
    recovery_clear: bool,
    plugins: Vec<Row>,
}

#[derive(Serialize, Tabled)]
struct Row {
    repo: String,
    lock: &'static str,
    #[tabled(display = "display_cache")]
    cache: Option<CacheStatus>,
    #[tabled(display = "display_files")]
    files: Option<FileCounts>,
}

fn display_cache(state: &Option<CacheStatus>) -> &'static str {
    state.map_or("-", CacheStatus::label)
}

fn display_files(files: &Option<FileCounts>) -> String {
    let Some(counts) = files else {
        return "-".into();
    };
    if counts.is_empty() {
        return "none".into();
    }
    counts
        .iter()
        .map(|(name, n)| format!("{n} {name}"))
        .collect::<Vec<_>>()
        .join(", ")
}

impl Row {
    fn healthy(&self) -> bool {
        self.lock == "matched"
            && matches!(self.cache, Some(CacheStatus::Ready | CacheStatus::Local))
            && self
                .files
                .as_ref()
                .is_some_and(|files| files.len() == 1 && files.contains_key("verified"))
    }
}

fn row(plugin: &Plugin, lock: &'static str, data: &Path, fish: &Path) -> Row {
    let mut counts = FileCounts::new();
    for file in &plugin.files {
        let state = match file.status(fish) {
            Ok(FileStatus::Verified) => "verified",
            Ok(FileStatus::Modified) => "modified",
            Ok(FileStatus::Missing) => "missing",
            Ok(FileStatus::Unverified(_)) => "unverified",
            Err(_) => "unsafe",
        };
        *counts.entry(state).or_default() += 1;
    }
    Row {
        repo: plugin.repo.as_str(),
        lock,
        cache: Some(git::cache_status(data, plugin)),
        files: Some(counts),
    }
}

impl Report {
    fn print_table(&self) {
        if !self.config_present {
            println!("pez.toml missing");
        }
        if !self.lockfile_present {
            println!("pez-lock.toml missing");
        }
        if !self.recovery_clear {
            println!("Pending operation or unreadable recovery state. Run pez doctor");
        }
        if self.plugins.is_empty() {
            println!("No plugins.");
        } else {
            println!("{}", Table::new(&self.plugins));
        }
    }

    fn healthy(&self) -> bool {
        self.config_present
            && self.lockfile_present
            && self.recovery_clear
            && self.plugins.iter().all(Row::healthy)
    }
}

pub(crate) fn run(args: &cli::StatusArgs) -> anyhow::Result<()> {
    let (config, _) = utils::load_optional_config()?;
    let (lock, _) = utils::load_optional_lock_file()?;
    let data = utils::load_pez_data_dir()?;
    let fish = utils::load_fish_config_dir()?;
    let mut report = Report {
        config_present: config.is_some(),
        lockfile_present: lock.is_some(),
        recovery_clear: crate::recovery::check().is_ok(),
        plugins: Vec::new(),
    };

    let lock = lock.unwrap_or_else(lock_file::init);
    let mut entries = lock.index()?;
    let rows = &mut report.plugins;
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
                cache: None,
                files: None,
            },
        });
    }
    rows.extend(entries.into_values().map(|p| row(p, "extra", &data, &fish)));
    rows.sort_by(|a, b| a.repo.cmp(&b.repo));
    match args.format {
        Some(cli::ReportFormat::Json) => println!("{}", serde_json::to_string_pretty(&report)?),
        None => report.print_table(),
    }
    anyhow::ensure!(
        !args.strict || report.healthy(),
        "Plugin status needs attention"
    );
    Ok(())
}
