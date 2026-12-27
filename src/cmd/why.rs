use super::definitions::{Definitions, read_text};
use crate::{
    cli::WhyArgs,
    lock_file::{Plugin, PluginFile, file_status_label},
    models::TargetDir,
    utils,
};
use anyhow::Result;
use serde_derive::Serialize;
use std::path::Path;

#[derive(Serialize)]
struct Owner {
    repo: String,
    path: String,
    status: &'static str,
    commit: Option<String>,
    evidence: &'static str,
    line: Option<usize>,
}

impl Owner {
    fn new(
        root: &Path,
        plugin: &Plugin,
        file: &PluginFile,
        evidence: &'static str,
        line: Option<usize>,
    ) -> Self {
        let id = &plugin.commit_sha;
        Self {
            repo: plugin.repo.as_str(),
            path: file.get_path(Path::new("")).to_string_lossy().into_owned(),
            status: file_status_label(&file.status(root)),
            commit: (id == "local" || crate::git::valid_commit_prefix(id)).then(|| id.clone()),
            evidence,
            line,
        }
    }
}

#[derive(Serialize, Ord, PartialOrd, Eq, PartialEq)]
struct Unchecked {
    repo: String,
    path: std::path::PathBuf,
    reason: &'static str,
}

pub(crate) fn run(args: &WhyArgs) -> Result<()> {
    let root = utils::load_fish_config_dir()?;
    let case = utils::PathCase::at(&root);
    let key = args
        .file
        .as_ref()
        .map(|p| case.target_key(&root, p))
        .transpose()?;
    let (name, dir) = match &args.completion {
        Some(command) => (command.as_str(), TargetDir::Completions),
        None => (
            args.function.as_deref().unwrap_or_default(),
            TargetDir::Functions,
        ),
    };
    let (lock, _) = utils::load_lock_file()?;
    let mut matches = Vec::new();
    let mut unchecked = Vec::new();
    for plugin in &lock.plugins {
        for file in &plugin.files {
            let path = file.get_path(Path::new(""));
            if let Some(wanted) = &key {
                if case.key(&path) == *wanted {
                    matches.push(Owner::new(&root, plugin, file, "lockfile", None));
                }
                continue;
            }
            if file.dir == TargetDir::Themes || !file.name.ends_with(".fish") {
                continue;
            }
            let (line, reason) = match read_text(&root, &path) {
                Ok(text) => {
                    let found = Definitions::scan(&text);
                    let names = if args.completion.is_some() {
                        found.completions
                    } else {
                        found.functions
                    };
                    (
                        names.lines.get(name).copied(),
                        names.uncertain.then_some("dynamic"),
                    )
                }
                Err(_) => (None, Some("unreadable")),
            };
            if let Some(reason) = reason {
                unchecked.push(Unchecked {
                    repo: plugin.repo.as_str(),
                    path,
                    reason,
                });
            }
            if line.is_some() {
                matches.push(Owner::new(&root, plugin, file, "declaration", line));
            } else if file.dir == dir
                && !file.name.contains('/')
                && file.name.strip_suffix(".fish") == Some(name)
            {
                matches.push(Owner::new(&root, plugin, file, "filename", None));
            }
        }
    }
    matches.sort_by(|a, b| (&a.repo, &a.path).cmp(&(&b.repo, &b.path)));
    unchecked.sort();
    if args.format.is_some() {
        println!(
            "{}",
            serde_json::to_string_pretty(
                &serde_json::json!({ "matches": matches,"unchecked":unchecked })
            )?
        );
    } else {
        for item in &matches {
            println!(
                "{}  {}{}  {}  {}  {}",
                item.repo,
                item.path.escape_debug(),
                item.line.map(|n| format!(":{n}")).unwrap_or_default(),
                item.evidence,
                item.status,
                item.commit.as_deref().unwrap_or("unknown")
            );
        }
        for item in unchecked {
            println!(
                "unchecked ({})  {}  {}",
                item.reason,
                item.repo,
                item.path.to_string_lossy().escape_debug()
            );
        }
    }
    anyhow::ensure!(
        !matches.is_empty(),
        "No matching owner recorded in pez-lock.toml"
    );
    Ok(())
}
