use super::{Conflict, Inventory};
use crate::{
    cmd::{definitions::read_text, upgrade::diff::escape_patch},
    copy, lock_file,
};
use anyhow::{Context, Result, ensure};
use std::{fmt::Write, io, path::Path};

pub(super) fn show(
    root: &Path,
    inventory: &Inventory,
    conflicts: &[Conflict],
    input: &Path,
) -> Result<()> {
    let path = inventory.case.target_key(root, input)?;
    ensure!(
        conflicts
            .iter()
            .any(|row| row.path == path && row.kind == "shared"),
        "Choose a shared file from 'pez conflicts'"
    );
    ensure!(
        conflicts
            .iter()
            .filter(|row| path.starts_with(&row.path))
            .all(|row| row.kind == "shared"),
        "Cannot safely compare this destination"
    );
    let claims = &inventory.paths[&path];
    let mut files = Vec::new();
    if copy::metadata(&root.join(&path))?.is_some() {
        let [owner] = claims.locked.as_slice() else {
            anyhow::bail!("Expected one recorded owner for the installed file");
        };
        let text = read_text(root, &owner.path)
            .map_err(|_| anyhow::anyhow!("Cannot safely read installed text"))?;
        let hash = lock_file::copy_and_hash(text.as_bytes(), io::sink())?;
        ensure!(
            owner.sha256.as_ref() == Some(&hash),
            "Installed file is modified or unverified. Run 'pez verify'"
        );
        files.push((format!("installed {}", owner.repo), text));
    }
    let mut candidates: Vec<_> = claims.local.iter().collect();
    candidates.sort_by_key(|item| (&item.repo, &item.path));
    for item in candidates {
        let source = inventory
            .sources
            .get(&item.repo)
            .context("Local source unavailable")?;
        let text = read_text(source, &item.path)
            .map_err(|_| anyhow::anyhow!("Cannot compare unsafe, non-text or oversized files"))?;
        files.push((format!("{} {}", item.repo, item.path.display()), text));
    }
    ensure!(
        files.len() >= 2,
        "Need at least two available copies for a local comparison"
    );
    let mut output = String::new();
    let (baseline, old) = &files[0];
    for (label, new) in &files[1..] {
        writeln!(
            output,
            "{}  ->  {}",
            baseline.escape_debug(),
            label.escape_debug()
        )?;
        if old == new {
            writeln!(output, "identical")?;
            continue;
        }
        changes(&mut output, old, new)?;
    }
    print!("{output}");
    Ok(())
}

fn changes(output: &mut String, old: &str, new: &str) -> Result<()> {
    let mut options = git2::DiffOptions::new();
    options.context_lines(0);
    let patch = git2::Patch::from_buffers(
        old.as_bytes(),
        None,
        new.as_bytes(),
        None,
        Some(&mut options),
    )?;
    ensure!(patch.num_hunks() > 0, "Cannot compare these files as text");
    for i in 0..patch.num_hunks() {
        let (hunk, count) = patch.hunk(i)?;
        writeln!(
            output,
            "@@ -{},{} +{},{} @@",
            hunk.old_start(),
            hunk.old_lines(),
            hunk.new_start(),
            hunk.new_lines()
        )?;
        for j in 0..count {
            let line = patch.line_in_hunk(i, j)?;
            if matches!(line.origin(), '+' | '-') {
                output.push(line.origin());
                output.push_str(&escape_patch(line.content()));
                if !line.content().ends_with(b"\n") {
                    output.push_str("\n\\ No newline at end of file\n");
                }
            }
        }
    }
    Ok(())
}
