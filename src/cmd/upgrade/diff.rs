use super::{prepare_upgrade, preview::plan_upgrade, restore_config_entry};
use crate::{
    cli::DiffArgs,
    copy::CopyPlan,
    lock_file::{self, Plugin},
    plan::{Change, FileChange},
    utils,
};
use anyhow::{Context, Result};
use std::{
    collections::{BTreeSet, HashSet},
    fs,
    path::Path,
};

pub(crate) async fn run(args: &DiffArgs) -> Result<()> {
    crate::recovery::check()?;
    let (mut config, _) = utils::load_config()?;
    if args.install {
        return crate::cmd::install::diff(args, &config);
    }
    let (installed, _) = utils::load_lock_file()?;
    installed.index()?;
    let root = utils::load_fish_config_dir()?;
    let mut repos = if args.plugins.is_empty() {
        config
            .plugins
            .iter()
            .flatten()
            .map(|spec| spec.get_plugin_repo())
            .collect::<Result<Vec<_>>>()?
    } else {
        args.plugins.clone()
    };
    let mut seen = HashSet::new();
    repos.retain(|repo| seen.insert(repo.as_str()));
    let mut next = installed.clone();
    let mut copies = CopyPlan::new(&root, &installed);
    for repo in repos {
        if let Some(plugin) = installed.get_plugin_by_repo(&repo) {
            restore_config_entry(&mut config, plugin)?;
        }
        let Some(upgrade) =
            prepare_upgrade(&repo, &config, &installed, true, args.include_local).await?
        else {
            continue;
        };
        let change = plan_upgrade(&upgrade, &root, &mut next, &mut copies)?;
        let source = upgrade.source_dir()?;
        let dir = repo.asset_root(source)?;
        show(args, &root, &dir, Some(upgrade.installed), change)?;
    }
    Ok(())
}

pub(in crate::cmd) fn show(
    args: &DiffArgs,
    root: &Path,
    source: &Path,
    installed: Option<&Plugin>,
    mut change: Change,
) -> Result<()> {
    println!(
        "{}  {} -> {}",
        change.repo,
        change.from.as_deref().unwrap_or("new").escape_debug(),
        change
            .to
            .as_deref()
            .context("Missing candidate revision")?
            .escape_debug()
    );
    let mut before = PublicFunctions::default();
    let mut after = PublicFunctions::default();
    change.files.sort_by(|a, b| a.path.cmp(&b.path));
    for file in change.files {
        if args.conf_d && !file.startup {
            continue;
        }
        let path = file.path.strip_prefix(root)?;
        if args.functions && !file.startup && !path.starts_with("functions") {
            continue;
        }
        let (old, new) = contents(&file, root, source, installed, args.functions)?;
        if args.functions {
            before.scan(&old)?;
            after.scan(&new)?;
        } else {
            show_file(&file, path, &old, &new, args.stat)?;
        }
    }
    if args.functions {
        for removed in before.names.difference(&after.names) {
            println!("- {removed}");
        }
        for added in after.names.difference(&before.names) {
            println!("+ {added}");
        }
        if before.uncertain || after.uncertain {
            println!("Dynamic definitions detected. Function list may be incomplete.");
        }
    }
    Ok(())
}

#[derive(Default)]
struct PublicFunctions {
    names: BTreeSet<String>,
    uncertain: bool,
}

impl PublicFunctions {
    fn scan(&mut self, bytes: &[u8]) -> Result<()> {
        let text = std::str::from_utf8(bytes).context("Expected UTF-8 fish text")?;
        let functions = crate::cmd::definitions::Definitions::scan(text).functions;
        self.uncertain |= functions.uncertain;
        self.names.extend(
            functions
                .lines
                .into_keys()
                .filter(|name| !name.starts_with('_')),
        );
        Ok(())
    }
}

fn contents(
    file: &FileChange,
    root: &Path,
    source: &Path,
    installed: Option<&Plugin>,
    functions: bool,
) -> Result<(Vec<u8>, Vec<u8>)> {
    let path = file.path.strip_prefix(root)?;
    let read = |base: &Path| -> Result<Vec<u8>> {
        if functions {
            return Ok(crate::cmd::definitions::read_text(base, path)?.into_bytes());
        }
        let full = base.join(path);
        utils::check_managed_path(base, &full)?;
        Ok(fs::read(full)?)
    };
    let old = if file.action == "add" {
        vec![]
    } else {
        let expected = installed
            .context("Missing installed plugin")?
            .files
            .iter()
            .find(|entry| entry.get_path(root) == file.path)
            .and_then(|entry| entry.sha256.as_deref())
            .context("Missing installed checksum")?;
        let bytes = read(root)?;
        let hash = lock_file::copy_and_hash(&bytes[..], std::io::sink())?;
        anyhow::ensure!(hash == expected, "Installed file changed during diff");
        bytes
    };
    let new = if file.action == "remove" {
        vec![]
    } else {
        read(source)?
    };
    Ok((old, new))
}

fn show_file(file: &FileChange, path: &Path, old: &[u8], new: &[u8], stat: bool) -> Result<()> {
    if file.action == "replace" && old == new {
        return Ok(());
    }
    let mut patch = git2::Patch::from_buffers(old, Some(path), new, Some(path), None)?;
    let name = path.to_string_lossy();
    let label = name.escape_debug();
    if patch.delta().old_file().is_binary() || patch.delta().new_file().is_binary() {
        println!("{} {label}  binary", file.action);
    } else if stat {
        let (_, added, removed) = patch.line_stats()?;
        println!("{} {label}  +{added} -{removed}", file.action);
    } else {
        println!("{} {label}", file.action);
        print!("{}", escape_patch(&patch.to_buf()?));
    }
    Ok(())
}

pub(in crate::cmd) fn escape_patch(bytes: &[u8]) -> String {
    let mut text = String::new();
    for c in String::from_utf8_lossy(bytes).chars() {
        match c {
            '\n' | '\t' => text.push(c),
            c if c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}') => {
                text.extend(c.escape_default())
            }
            c => text.push(c),
        }
    }
    text
}
