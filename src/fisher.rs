use crate::{lock_file::LockFile, models::TargetDir, utils};
use anyhow::{Result, ensure};
use std::{
    collections::{BTreeSet, HashMap},
    fs, io,
    path::{Component, Path, PathBuf},
};

pub(crate) fn inventory(contents: &str, target: &Path) -> Result<(BTreeSet<PathBuf>, usize)> {
    let mut paths = BTreeSet::new();
    let mut outside = 0;
    for line in contents.lines().filter(|line| !line.trim().is_empty()) {
        let mut fields = line.split_ascii_whitespace();
        ensure!(
            fields
                .next()
                .and_then(|v| v.strip_prefix("plugin="))
                .is_some_and(|v| !v.is_empty()),
            "invalid fisher record"
        );
        let mut has_file = false;
        for field in fields {
            if let Some(value) = field.strip_prefix("file=") {
                has_file = true;
                if let Some(path) = asset(value, target)? {
                    paths.insert(path);
                } else {
                    outside += 1;
                }
            } else {
                ensure!(field.starts_with("commit="), "unknown fisher field");
            }
        }
        ensure!(has_file, "fisher record has no files");
    }

    Ok((paths, outside))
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

pub(crate) fn ownership_issues(
    contents: &str,
    target: &Path,
    lock: Option<&LockFile>,
    shared_only: bool,
) -> Result<Vec<String>> {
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
    let (paths, outside) = inventory(contents, target)?;
    let mut issues = Vec::new();
    if outside > 0 && !shared_only {
        issues.push(format!(
            "{outside} recorded paths outside the install target were not checked"
        ));
    } else if outside == 0 && paths.is_empty() {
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
        } else if shared_only {
            continue;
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
