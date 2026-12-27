mod diff;
mod functions;

use crate::{
    cli::ConflictsArgs,
    copy, fisher, lock_file,
    utils::{self, PathCase},
};
use anyhow::{Result, ensure};
use serde_derive::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

struct Claim {
    repo: String,
    sha256: Option<String>,
    path: PathBuf,
}

#[derive(Default)]
struct Claims {
    locked: Vec<Claim>,
    local: Vec<Claim>,
    directories: BTreeSet<String>,
    fisher: bool,
}

#[derive(Serialize)]
struct Conflict {
    path: PathBuf,
    kind: &'static str,
    repos: BTreeSet<String>,
}

struct Inventory {
    case: PathCase,
    paths: BTreeMap<PathBuf, Claims>,
    sources: BTreeMap<String, PathBuf>,
    unchecked: BTreeSet<String>,
}

impl Inventory {
    fn file(&mut self, file: &lock_file::PluginFile, repo: &str, locked: bool) {
        let path = file.get_path(Path::new(""));
        let key = self.case.key(&path);
        for dir in key
            .ancestors()
            .skip(1)
            .filter(|p| !p.as_os_str().is_empty())
        {
            self.paths
                .entry(dir.to_owned())
                .or_default()
                .directories
                .insert(repo.to_owned());
        }
        let claims = self.paths.entry(key).or_default();
        let claim = Claim {
            repo: repo.to_owned(),
            path,
            sha256: file.sha256.clone(),
        };
        if locked {
            claims.locked.push(claim);
        } else {
            claims.local.push(claim);
        }
    }

    fn load(root: &Path) -> Result<Self> {
        let mut inventory = Self {
            case: PathCase::at(root),
            paths: BTreeMap::new(),
            sources: BTreeMap::new(),
            unchecked: BTreeSet::new(),
        };
        let lock = utils::load_optional_lock_file()?
            .0
            .unwrap_or_else(lock_file::init);
        for plugin in &lock.plugins {
            for file in &plugin.files {
                inventory.file(file, &plugin.repo.as_str(), true);
            }
        }
        let (config, _) = utils::load_optional_config()?;
        for spec in config.and_then(|c| c.plugins).unwrap_or_default() {
            let target = spec.to_resolved()?;
            let repo = target.plugin_repo.as_str();
            let installed = lock.get_plugin_by_repo(&target.plugin_repo);
            if installed.is_some_and(|p| p.source != target.source)
                || (!target.is_local && installed.is_none())
            {
                inventory.unchecked.insert(repo.clone());
            }
            if !target.is_local {
                continue;
            }
            let source = Path::new(&target.source);
            if source.is_symlink() {
                inventory.unchecked.insert(repo);
                continue;
            }
            let Ok(assets) = copy::scan_source(source) else {
                inventory.unchecked.insert(repo);
                continue;
            };
            inventory.sources.insert(repo.clone(), source.to_owned());
            for dir in assets.dirs {
                inventory
                    .paths
                    .entry(PathBuf::from(dir.as_str()))
                    .or_default()
                    .directories
                    .insert(repo.clone());
            }
            for file in &assets.files {
                inventory.file(file, &repo, false);
            }
        }
        for dir in BTreeSet::from([utils::load_default_fish_config_dir()?, root.to_owned()]) {
            if inventory.fisher(&dir, root).is_err() {
                inventory.unchecked.insert("fisher".into());
            }
        }
        Ok(inventory)
    }

    fn fisher(&mut self, dir: &Path, root: &Path) -> Result<()> {
        let records = dir.join("fisher_records");
        let Some(meta) = copy::metadata(&records)? else {
            ensure!(
                !copy::metadata(&dir.join("fish_plugins"))?
                    .is_some_and(|m| !m.is_file() || m.len() > 0),
                "Missing inventory"
            );
            return Ok(());
        };
        ensure!(meta.is_file(), "Unsafe inventory");
        let (paths, outside) = fisher::inventory(&fs::read_to_string(records)?, root)?;
        let complete = outside == 0 && !paths.is_empty();
        for path in paths {
            let key = self.case.key(path.strip_prefix(root)?);
            if let Some(claims) = self.paths.get_mut(&key) {
                claims.fisher = true;
            }
        }
        ensure!(complete, "Incomplete inventory");
        Ok(())
    }

    fn conflicts(&self, root: &Path) -> Vec<Conflict> {
        let mut rows = Vec::new();
        for (path, claims) in &self.paths {
            let files: BTreeSet<_> = claims
                .locked
                .iter()
                .chain(&claims.local)
                .map(|claim| claim.repo.clone())
                .collect();
            let mut add = |kind, repos| {
                rows.push(Conflict {
                    path: path.clone(),
                    kind,
                    repos,
                })
            };
            if files.len() > 1 || claims.locked.len() > 1 || claims.local.len() > 1 {
                add("shared", files.clone());
            }
            let mut all = files.clone();
            all.extend(claims.directories.iter().cloned());
            if !files.is_empty() && !claims.directories.is_empty() {
                add("directory", all.clone());
            }
            if claims.fisher {
                add("fisher", all.clone());
            }
            let dest = root.join(path);
            match utils::check_managed_path(root, &dest).and_then(|_| copy::metadata(&dest)) {
                Ok(None) => (),
                Ok(Some(meta)) if meta.is_dir() && files.is_empty() => (),
                Ok(Some(meta)) if meta.is_file() && claims.directories.is_empty() => {
                    if claims.locked.is_empty() {
                        add("unmanaged", files);
                    }
                }
                _ => add("unsafe", all),
            }
        }
        rows
    }
}

pub(crate) fn run(args: &ConflictsArgs) -> Result<()> {
    let root = utils::load_fish_config_dir()?;
    let mut inventory = Inventory::load(&root)?;
    let conflicts = inventory.conflicts(&root);
    if let Some(path) = &args.diff {
        return diff::show(&root, &inventory, &conflicts, path);
    }
    let duplicate_functions = functions::duplicates(&root, &mut inventory);
    let unchecked = inventory.unchecked;
    let clean = conflicts.is_empty() && duplicate_functions.is_empty() && unchecked.is_empty();
    if args.format.is_some() {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "conflicts":conflicts,
                "duplicate_functions":duplicate_functions,
                "unchecked":unchecked
            }))?
        );
    } else {
        for row in conflicts {
            let repos = row.repos.into_iter().collect::<Vec<_>>().join(", ");
            println!(
                "{}  {}  {}",
                row.kind,
                row.path.to_string_lossy().escape_debug(),
                repos.escape_debug()
            );
        }
        for duplicate in duplicate_functions {
            duplicate.print();
        }
        for repo in unchecked {
            println!("unchecked  {}", repo.escape_debug());
        }
        if clean {
            println!("No file or function conflicts found");
        }
    }
    ensure!(
        !args.strict || clean,
        "Found conflicts or incomplete checks"
    );
    Ok(())
}
