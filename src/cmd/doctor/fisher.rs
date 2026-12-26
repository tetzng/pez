use super::DoctorCheck;
use crate::{lock_file::LockFile, models::TargetDir, utils};
use anyhow::{Result, ensure};
use std::{
    collections::{BTreeSet, HashMap},
    fs, io,
    path::{Component, Path, PathBuf},
};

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
    let mut owners = HashMap::new();
    for plugin in lock.into_iter().flat_map(|lock| &lock.plugins) {
        for file in &plugin.files {
            owners.insert(file.get_path(target), &plugin.repo);
        }
    }
    let mut paths = BTreeSet::new();
    for line in contents.lines().filter(|line| !line.trim().is_empty()) {
        let mut fields = line.split_ascii_whitespace();
        ensure!(
            fields.next().is_some_and(|v| v.starts_with("plugin=")),
            "invalid fisher record"
        );
        for field in fields {
            if let Some(value) = field.strip_prefix("file=")
                && let Some(path) = asset(value, target)?
            {
                paths.insert(path);
            }
        }
    }

    let mut issues = Vec::new();
    for path in paths {
        let relative = path.strip_prefix(target)?.to_string_lossy();
        let label = relative.escape_debug();
        if let Some(owner) = owners.get(&path) {
            issues.push(format!("listed by both managers: {label} (pez: {owner})"));
        }
        utils::check_managed_path(target, &path)?;
        if !path.try_exists()? {
            issues.push(format!("missing: {label}"));
        }
    }
    Ok(issues)
}

fn asset(encoded: &str, target: &Path) -> Result<Option<PathBuf>> {
    let decoded = percent_encoding::percent_decode_str(encoded).decode_utf8()?;
    let path = match decoded.strip_prefix("~/") {
        Some(relative) => {
            PathBuf::from(std::env::var_os("HOME").ok_or_else(|| anyhow::anyhow!("missing HOME"))?)
                .join(relative)
        }
        None => PathBuf::from(decoded.as_ref()),
    };
    ensure!(path.is_absolute(), "expected an absolute path");
    let Ok(relative) = path.strip_prefix(target) else {
        return Ok(None);
    };
    let mut parts = relative.components();
    let Some(Component::Normal(dir)) = parts.next() else {
        anyhow::bail!("invalid asset directory")
    };
    ensure!(
        dir.to_str()
            .and_then(|name| name.parse::<TargetDir>().ok())
            .is_some()
            && matches!(parts.next(), Some(Component::Normal(_)))
            && parts.next().is_none(),
        "invalid fisher asset"
    );
    Ok(Some(path))
}
