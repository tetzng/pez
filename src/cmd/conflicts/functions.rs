use super::{Claim, Inventory};
use crate::cmd::definitions::{Definitions, read_text};
use serde_derive::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
};

#[derive(Serialize, PartialOrd, Ord, PartialEq, Eq, Clone)]
struct Provider {
    repo: String,
    path: PathBuf,
    line: usize,
}

#[derive(Serialize)]
pub(super) struct Duplicate {
    name: String,
    scope: &'static str,
    providers: BTreeSet<Provider>,
}

impl Duplicate {
    pub(super) fn print(&self) {
        println!("function  {}  {}", self.name, self.scope);
        for item in &self.providers {
            println!(
                "  {}  {}:{}",
                item.repo.escape_debug(),
                item.path.to_string_lossy().escape_debug(),
                item.line
            );
        }
    }
}

type Index = BTreeMap<String, BTreeSet<Provider>>;

fn declarations(
    root: &Path,
    file: &Claim,
    installed: bool,
    unchecked: &mut BTreeSet<String>,
) -> BTreeMap<String, usize> {
    let empty = BTreeMap::new();
    if file.path.starts_with("themes") || file.path.extension() != Some("fish".as_ref()) {
        return empty;
    }
    match read_text(root, &file.path) {
        Ok(text) => {
            let names = Definitions::scan(&text).functions;
            if names.uncertain {
                unchecked.insert(file.repo.clone());
            }
            names.lines
        }
        Err(err) => {
            if !installed
                || !err
                    .downcast_ref::<io::Error>()
                    .is_some_and(|e| e.kind() == io::ErrorKind::NotFound)
            {
                unchecked.insert(file.repo.clone());
            }
            empty
        }
    }
}

pub(super) fn duplicates(root: &Path, inventory: &mut Inventory) -> Vec<Duplicate> {
    let mut installed = Index::new();
    let mut candidate = Index::new();
    for claims in inventory.paths.values() {
        for (files, active) in [(&claims.locked, true), (&claims.local, false)] {
            for file in files {
                if active && files.len() > 1 {
                    inventory.unchecked.insert(file.repo.clone());
                    continue;
                }
                let base = if active {
                    root
                } else {
                    &inventory.sources[&file.repo]
                };
                for (name, line) in declarations(base, file, active, &mut inventory.unchecked) {
                    let item = Provider {
                        repo: file.repo.clone(),
                        path: file.path.clone(),
                        line,
                    };
                    if active {
                        installed
                            .entry(name.clone())
                            .or_default()
                            .insert(item.clone());
                        if inventory.sources.contains_key(&file.repo) {
                            continue;
                        }
                    }
                    candidate.entry(name).or_default().insert(item);
                }
            }
        }
    }
    let mut rows = Vec::new();
    candidate.retain(|name, providers| installed.get(name) != Some(providers));
    for (scope, index) in [("installed", installed), ("candidate", candidate)] {
        for (name, providers) in index {
            let Some(first) = providers.first() else {
                continue;
            };
            let path = inventory.case.key(&first.path);
            if providers.iter().any(|p| p.repo != first.repo)
                && providers
                    .iter()
                    .any(|p| inventory.case.key(&p.path) != path)
            {
                rows.push(Duplicate {
                    name,
                    scope,
                    providers,
                });
            }
        }
    }
    rows
}
