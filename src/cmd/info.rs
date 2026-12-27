use super::list::describe_selection;
use crate::{
    git,
    lock_file::{Plugin, file_status_label},
    models::{PluginRepo, TargetDir, displayed_source},
    resolver::{RefKind, selection_from_ref_kind},
    utils,
};
use anyhow::{Context, Result};
use serde_derive::Serialize;
use std::path::{Path, PathBuf};

#[derive(Serialize)]
struct Asset {
    path: PathBuf,
    status: &'static str,
}

#[derive(Serialize)]
struct Report<'a> {
    repo: String,
    name: String,
    source: &'a str,
    selector: Option<String>,
    pinned_from: Option<String>,
    commit: Option<&'a str>,
    source_sha256: Option<&'a str>,
    description: String,
    target_dir: PathBuf,
    files: Vec<Asset>,
}

fn describe_assets(plugin: &Plugin) -> String {
    let mut groups = Vec::new();
    for dir in TargetDir::all() {
        let count = plugin.files.iter().filter(|f| f.dir == dir).count();
        if count == 0 {
            continue;
        }
        let kind = match dir {
            TargetDir::Functions => "function",
            TargetDir::Completions => "completion",
            TargetDir::ConfD => "startup",
            TargetDir::Themes => "theme",
        };
        let suffix = if count == 1 { "" } else { "s" };
        groups.push(format!("{count} {kind} file{suffix}"));
    }
    if groups.is_empty() {
        return "No files recorded".into();
    }
    format!("The lockfile records {}", groups.join(", "))
}

fn selector(kind: &RefKind) -> String {
    describe_selection(&selection_from_ref_kind(kind))
}

pub(crate) fn run(repo: &PluginRepo, json: bool) -> Result<()> {
    let (lock, _) = utils::load_lock_file()?;
    let plugin = lock
        .index()?
        .get(&repo.as_str())
        .copied()
        .with_context(|| format!("Plugin is not installed: {repo}"))?;
    let target_dir = utils::load_fish_config_dir()?;
    let mut files: Vec<_> = plugin
        .files
        .iter()
        .map(|file| Asset {
            path: file.get_path(Path::new("")),
            status: file_status_label(&file.status(&target_dir)),
        })
        .collect();
    files.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    let commit = plugin.commit_sha.as_str();
    let report = Report {
        repo: repo.as_str(),
        name: plugin.get_name(),
        source: displayed_source(&plugin.source),
        selector: plugin.selector.as_ref().map(selector),
        pinned_from: plugin.metadata.pinned_from.as_ref().map(selector),
        commit: (commit == "local" || git::valid_commit_prefix(commit)).then_some(commit),
        source_sha256: plugin.metadata.source_sha256.as_deref(),
        description: describe_assets(plugin),
        target_dir,
        files,
    };
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }

    println!("{} ({})", report.name.escape_debug(), report.repo);
    println!("{}", report.description);
    println!("Source       {}", report.source.escape_debug());
    if let Some(value) = &report.selector {
        println!("Selector     {}", value.escape_debug());
    }
    if let Some(value) = &report.pinned_from {
        println!("Pinned from  {}", value.escape_debug());
    }
    println!("Revision     {}", report.commit.unwrap_or("unknown"));
    if let Some(hash) = report.source_sha256 {
        println!("SHA-256      {hash}");
    }
    println!(
        "Target       {}",
        report.target_dir.to_string_lossy().escape_debug()
    );
    for file in report.files {
        println!(
            "  {:<11} {}",
            file.status,
            file.path.to_string_lossy().escape_debug()
        );
    }
    Ok(())
}
