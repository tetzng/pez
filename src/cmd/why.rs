use crate::{
    cli::WhyArgs,
    lock_file::{Plugin, PluginFile, file_status_label},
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
}

impl Owner {
    fn new(root: &Path, plugin: &Plugin, file: &PluginFile) -> Self {
        let id = &plugin.commit_sha;
        Self {
            repo: plugin.repo.as_str(),
            path: file.get_path(Path::new("")).to_string_lossy().into_owned(),
            status: file_status_label(&file.status(root)),
            commit: (id == "local" || crate::git::valid_commit_prefix(id)).then(|| id.clone()),
        }
    }
}

pub(crate) fn run(args: &WhyArgs) -> Result<()> {
    let root = utils::load_fish_config_dir()?;
    let case = utils::PathCase::at(&root);
    let key = case.target_key(&root, &args.file)?;
    let (lock, _) = utils::load_lock_file()?;
    let mut matches = Vec::new();
    for plugin in &lock.plugins {
        for file in &plugin.files {
            if case.key(&file.get_path(Path::new(""))) == key {
                matches.push(Owner::new(&root, plugin, file));
            }
        }
    }
    matches.sort_by(|a, b| (&a.repo, &a.path).cmp(&(&b.repo, &b.path)));
    if args.format.is_some() {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({ "matches": matches }))?
        );
    } else {
        for item in &matches {
            println!(
                "{}  {}  {}  {}",
                item.repo,
                item.path.escape_debug(),
                item.status,
                item.commit.as_deref().unwrap_or("unknown")
            );
        }
    }
    anyhow::ensure!(
        !matches.is_empty(),
        "No matching owner recorded in pez-lock.toml"
    );
    Ok(())
}
