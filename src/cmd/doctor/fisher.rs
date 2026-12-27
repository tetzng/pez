use super::DoctorCheck;
use crate::lock_file::LockFile;

use std::{fs, io, path::Path};

pub(super) fn check(
    runtime: &Path,
    target: &Path,
    lock: Option<&LockFile>,
    shared_only: bool,
) -> Option<DoctorCheck> {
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
        .map(|contents| crate::fisher::ownership_issues(&contents, target, lock, shared_only));
    let (status, details) = match report {
        Some(Ok(issues)) if issues.is_empty() && shared_only => (
            "ok",
            "no shared Fisher paths detected for this plugin".to_owned(),
        ),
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
