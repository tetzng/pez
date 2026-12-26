use crate::utils;
use anyhow::{Context, Result, bail};
use std::{
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    sync::Mutex,
};

const PREFIX: &str = ".pez-recovery-";

fn pending() -> Result<Option<PathBuf>> {
    let config = utils::load_pez_config_dir()?;
    if !config.try_exists()? {
        return Ok(None);
    }
    for entry in fs::read_dir(config)? {
        let entry = entry?;
        if entry
            .file_name()
            .as_encoded_bytes()
            .starts_with(PREFIX.as_bytes())
        {
            return Ok(Some(entry.path()));
        }
    }
    Ok(None)
}

pub(crate) fn check() -> Result<()> {
    if let Some(path) = pending()? {
        bail!(
            "A pez operation is active or was interrupted. Check for a running writer before inspecting {}. See docs/configuration.md#interrupted-operations.",
            path.display()
        );
    }
    Ok(())
}

pub(crate) struct Recovery {
    log: Mutex<File>,
    dir: tempfile::TempDir,
}

impl Recovery {
    pub(crate) fn begin(lock_path: &Path, action: &str) -> Result<Self> {
        let root = lock_path.parent().context("Missing lockfile directory")?;
        let mut builder = tempfile::Builder::new();
        builder.prefix(PREFIX);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(fs::Permissions::from_mode(0o700));
        }
        let dir = builder
            .tempdir_in(root)
            .context("Cannot create recovery directory")?;
        fs::write(dir.path().join(".gitignore"), "*\n")?;
        for name in ["pez.toml", "pez-lock.toml"] {
            let path = root.join(name);
            if path.try_exists()? && fs::metadata(&path)?.is_file() {
                let mut snapshot = File::create_new(dir.path().join(name))?;
                std::io::copy(&mut File::open(&path)?, &mut snapshot)?;
                snapshot.sync_all()?;
            }
        }
        let log = Mutex::new(File::create_new(dir.path().join("operations.jsonl"))?);
        let recovery = Self { log, dir };
        recovery.record(action, lock_path, None)?;
        Ok(recovery)
    }

    pub(crate) fn preserve(&mut self) {
        self.dir.disable_cleanup(true);
    }

    pub(crate) fn state_saved(&self, lock_path: &Path) {
        if let Err(err) = self.record("state-saved", lock_path, None) {
            tracing::warn!("Could not record a completed state write: {err}");
        }
    }

    pub(crate) fn record(&self, step: &str, path: &Path, staged: Option<&Path>) -> Result<()> {
        let mut log = self
            .log
            .lock()
            .map_err(|_| anyhow::anyhow!("Cannot access recovery log"))?;
        let path = std::path::absolute(path)?;
        let staged = staged.map(std::path::absolute).transpose()?;
        let row = serde_json::json!({
            "step": step,
            "path": path.to_str().context("Recovery path is not UTF-8")?,
            "staged": staged.as_deref().map(|p| p.to_str().context("Staging path is not UTF-8")).transpose()?,
        });
        writeln!(log, "{row}")?;
        log.sync_data()?;
        Ok(())
    }
}

impl Drop for Recovery {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.dir.disable_cleanup(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_original_state_and_staged_file_paths() {
        let root = tempfile::tempdir().unwrap();
        let lock = root.path().join("pez-lock.toml");
        fs::write(&lock, "version = 2").unwrap();
        let file = root.path().join("example.fish");
        fs::write(&file, "original").unwrap();
        let txn = Recovery::begin(&lock, "uninstall").unwrap();
        let dir = txn.dir.path().to_owned();
        let files = utils::stage_files_for_removal(&txn, std::slice::from_ref(&file)).unwrap();
        fs::write(&lock, "changed").unwrap();
        txn.state_saved(&lock);
        let text = fs::read_to_string(dir.join("operations.jsonl")).unwrap();
        let events: Vec<serde_json::Value> = text
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(events[1]["step"], "stage");
        assert_eq!(events[1]["path"], file.to_str().unwrap());
        assert_eq!(
            fs::read_to_string(events[1]["staged"].as_str().unwrap()).unwrap(),
            "original"
        );
        assert_eq!(events[2]["step"], "state-saved");
        assert_eq!(
            fs::read_to_string(dir.join("pez-lock.toml")).unwrap(),
            "version = 2"
        );
        assert!(!dir.join("pez.toml").exists());
        files.commit();
        drop(txn);
        assert!(!dir.exists());
    }
}
