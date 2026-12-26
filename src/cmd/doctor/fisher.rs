use super::DoctorCheck;
use crate::{lock_file::LockFile, utils};
use anyhow::Result;
use std::{collections::HashMap, fs, io, path::Path};

pub(super) fn check(runtime: &Path, target: &Path, lock: Option<&LockFile>) -> Option<DoctorCheck> {
    let records = runtime.join("fisher_records");
    let metadata = match fs::symlink_metadata(&records) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => return None,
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
                "{}. Check your backup and avoid fisher updates while switching managers",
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
            owners.insert(case.key(&file.get_path(target)), &plugin.repo);
        }
    }
    let (paths, _) = crate::fisher::inventory(contents, target)?;
    let mut issues = Vec::new();
    for path in paths {
        let relative = path.strip_prefix(target)?.to_string_lossy();
        let label = relative.escape_debug();
        if let Some(owner) = owners.get(&case.key(&path)) {
            issues.push(format!("listed by both managers: {label} (pez: {owner})"));
        }
        utils::check_managed_path(target, &path)?;
        if !path.try_exists()? {
            issues.push(format!("missing: {label}"));
        }
    }
    Ok(issues)
}
