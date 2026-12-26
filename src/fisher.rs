use crate::models::TargetDir;
use anyhow::{Result, ensure};
use std::{
    collections::BTreeSet,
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
