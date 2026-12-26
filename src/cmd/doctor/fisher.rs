use super::DoctorCheck;
use crate::{lock_file::LockFile, utils};
use anyhow::Result;
use std::{
    collections::{BTreeSet, HashMap},
    fs, io,
    path::{Path, PathBuf},
};

pub(super) fn check(runtime: &Path, target: &Path, lock: Option<&LockFile>) -> Option<DoctorCheck> {
    let records = runtime.join("fisher_records");
    let metadata = match fs::symlink_metadata(&records) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            let listed = match fs::symlink_metadata(runtime.join("fish_plugins")) {
                Ok(meta) => !meta.is_file() || meta.len() > 0,
                Err(e) => e.kind() != io::ErrorKind::NotFound,
            };
            return listed.then(|| DoctorCheck {
                name: "fisher_files",
                status: "warn",
                details: "fish_plugins without fisher_records. File ownership is unknown. Compare your backup before switching managers".to_owned(),
            });
        }
        result => result,
    };
    let report = metadata
        .ok()
        .filter(|m| m.is_file())
        .and_then(|_| fs::read_to_string(&records).ok())
        .map(|contents| compare(&contents, target, lock));
    let (status, details) = match report {
        Some(Ok(issues)) if issues.is_empty() => (
            "ok",
            "no missing or shared fisher files detected in the install target".to_owned(),
        ),
        Some(Ok(issues)) => (
            "warn",
            format!(
                "{}. Check your backup before running Fisher installs, updates or removals",
                issues.join(", ")
            ),
        ),
        _ => (
            "warn",
            "cannot safely inspect fisher_records. Check the file and its paths".to_owned(),
        ),
    };
    Some(DoctorCheck {
        name: "fisher_files",
        status,
        details,
    })
}

fn compare(contents: &str, target: &Path, lock: Option<&LockFile>) -> Result<Vec<String>> {
    let case = utils::PathCase::at(target);
    let mut owners = HashMap::new();
    for plugin in lock.into_iter().flat_map(|lock| &lock.plugins) {
        for file in &plugin.files {
            let path = file.get_path(target);
            let claim = path
                .strip_prefix(target)?
                .components()
                .take(2)
                .collect::<PathBuf>();
            owners
                .entry(case.key(&claim))
                .or_insert_with(BTreeSet::new)
                .insert(plugin.repo.as_str());
        }
    }
    let (paths, outside) = crate::fisher::inventory(contents, target)?;
    let mut issues = Vec::new();
    if outside > 0 {
        issues.push(format!(
            "{outside} recorded paths outside the install target were not checked"
        ));
    } else if paths.is_empty() {
        issues.push("empty fisher_records. File ownership is unknown".to_owned());
    }
    for path in paths {
        let relative = path.strip_prefix(target)?;
        let label = relative.to_string_lossy();
        let label = label.escape_debug();
        if let Some(repos) = owners.get(&case.key(relative)) {
            for owner in repos {
                issues.push(format!("listed by both managers: {label} (pez: {owner})"));
            }
        }
        utils::check_managed_path(target, &path)?;
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() => {}
            Ok(_) => issues.push(format!("expected a regular file: {label}")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                issues.push(format!("missing: {label}"))
            }
            Err(e) => return Err(e.into()),
        }
    }
    Ok(issues)
}
