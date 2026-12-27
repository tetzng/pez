use crate::{
    lock_file::{LockFile, Plugin, PluginFile},
    models::TargetDir,
    utils,
};
use anyhow::{Context, Result, bail};
use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
};
use tracing::{info, warn};
use walkdir::WalkDir;

pub(crate) struct Assets {
    pub(crate) dirs: Vec<TargetDir>,
    pub(crate) files: Vec<PluginFile>,
    excluded: usize,
}

pub(crate) fn scan_source(source: &Path) -> Result<Assets> {
    let mut excluded = 0;
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    if !source.is_dir() {
        bail!("Cannot open plugin directory {}", source.display());
    }
    for dir in TargetDir::all() {
        let base = source.join(dir.as_str());
        match fs::symlink_metadata(&base) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e).with_context(|| format!("Cannot inspect {}", base.display())),
            Ok(meta) if !meta.is_dir() => {
                excluded += 1;
                continue;
            }
            Ok(_) => {}
        }
        dirs.push(dir.clone());
        let ext = if dir == TargetDir::Themes {
            "theme"
        } else {
            "fish"
        };
        let start = files.len();
        for entry in WalkDir::new(&base).follow_root_links(false) {
            let entry = entry.with_context(|| format!("Failed to scan {}", base.display()))?;
            if entry.file_type().is_dir() {
                continue;
            }
            if !entry.file_type().is_file() || entry.path().extension() != Some(ext.as_ref()) {
                excluded += 1;
                continue;
            }
            let relative = entry.path().strip_prefix(&base)?;
            let file = PluginFile {
                sha256: None,
                dir: dir.clone(),
                name: relative
                    .to_str()
                    .context("Plugin filename is not UTF-8")?
                    .to_owned(),
            };
            files.push(file);
        }
        files[start..].sort_unstable_by(|a, b| a.name.cmp(&b.name));
    }
    Ok(Assets {
        dirs,
        files,
        excluded,
    })
}

pub(crate) struct CopyPlan<'a> {
    root: &'a Path,
    case: utils::PathCase,
    owners: HashMap<PathBuf, Vec<&'a Plugin>>,
    claims: HashMap<PathBuf, (PathBuf, String)>,
    dirs: HashMap<PathBuf, PathBuf>,
    copies: Vec<(PathBuf, PathBuf)>,
    expected: HashMap<PathBuf, &'a str>,
}

impl<'a> CopyPlan<'a> {
    pub(crate) fn new(root: &'a Path, lock: &'a LockFile) -> Self {
        let case = utils::PathCase::at(root);
        let mut owners = HashMap::<_, Vec<_>>::new();
        for plugin in &lock.plugins {
            for file in &plugin.files {
                owners
                    .entry(case.key(&file.get_path(root)))
                    .or_default()
                    .push(plugin);
            }
        }
        Self {
            root,
            case,
            owners,
            claims: HashMap::new(),
            dirs: HashMap::new(),
            copies: Vec::new(),
            expected: HashMap::new(),
        }
    }

    pub(crate) fn add(&mut self, source: &Path, plugin: &Plugin) -> Result<Vec<PluginFile>> {
        let dir = plugin.repo.asset_root(source)?;
        self.add_assets(&dir, plugin)
    }

    fn add_assets(&mut self, source: &Path, plugin: &Plugin) -> Result<Vec<PluginFile>> {
        let Assets {
            dirs,
            files,
            excluded,
        } = scan_source(source)?;
        if excluded > 0 {
            warn!(
                "{} excluded unsupported files or links ({excluded}). Check whether the plugin needs auxiliary files",
                plugin.repo
            );
        }
        for dir in dirs {
            self.directory(&self.root.join(dir.as_str()))?;
        }
        for file in &files {
            let dest = file.get_path(self.root);
            self.claim(&dest, plugin)?;
            self.copies.push((file.get_path(source), dest));
        }
        if files.is_empty() {
            warn!("No valid files found in {}", plugin.repo);
        }
        Ok(files)
    }

    pub(crate) fn add_locked(&mut self, source: &Path, plugin: &'a Plugin) -> Result<()> {
        use crate::lock_file::FileStatus;
        let repo = plugin.repo.as_str();
        let start = self.copies.len();
        let dir = plugin.repo.asset_root(source)?;
        let source = dir.as_path();
        let found = self.add_assets(source, plugin)?;
        anyhow::ensure!(
            found.len() == plugin.files.len(),
            "File list changed for {repo}"
        );
        self.copies.truncate(start);
        for file in &plugin.files {
            let dest = file.get_path(self.root);
            anyhow::ensure!(
                self.claims
                    .get(&self.case.key(&dest))
                    .is_some_and(|(path, owner)| path == &dest && owner == &repo),
                "File list changed for {repo}"
            );
            let hash = file
                .sha256
                .as_deref()
                .with_context(|| format!("Missing locked checksum for {}", dest.display()))?;
            anyhow::ensure!(
                file.status(source)? == FileStatus::Verified,
                "Source does not match the locked checksum for {}",
                dest.display()
            );
            match file.status(self.root)? {
                FileStatus::Verified => {}
                FileStatus::Missing => {
                    self.expected.insert(dest.clone(), hash);
                    self.copies.push((file.get_path(source), dest));
                }
                _ => bail!(
                    "Refusing to replace {}. Review the file with `pez verify`",
                    dest.display()
                ),
            }
        }
        Ok(())
    }

    pub(crate) fn restores(&self, path: &Path) -> bool {
        self.expected.contains_key(path)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.copies.is_empty()
    }

    fn directory(&mut self, dir: &Path) -> Result<()> {
        let key = self.case.key(dir);
        if let std::collections::hash_map::Entry::Vacant(entry) = self.dirs.entry(key) {
            if self.claims.contains_key(entry.key()) || self.owners.contains_key(entry.key()) {
                bail!("A plugin file conflicts with directory {}", dir.display());
            }
            if let Some(meta) = metadata(dir)?
                && !meta.is_dir()
            {
                bail!("Expected a directory without symlinks at {}", dir.display());
            }
            entry.insert(dir.to_owned());
        }
        Ok(())
    }

    fn claim(&mut self, dest: &Path, plugin: &Plugin) -> Result<()> {
        let mut dir = self.root.to_owned();
        for component in dest
            .parent()
            .context("Missing parent")?
            .strip_prefix(self.root)?
        {
            dir.push(component);
            self.directory(&dir)?;
        }
        let key = self.case.key(dest);
        if self.dirs.contains_key(&key)
            || self
                .owners
                .keys()
                .any(|path| path != &key && path.starts_with(&key))
        {
            bail!(
                "{} conflicts with a plugin directory at {}",
                plugin.repo,
                dest.display()
            );
        }
        if let Some((previous, owner)) = self.claims.get(&key) {
            bail!(
                "{} and {owner} both install {} (already claimed as {})",
                plugin.repo,
                dest.display(),
                previous.display()
            );
        }
        let owners = self.owners.get(&key);
        if let Some(owner) = owners
            .into_iter()
            .flatten()
            .find(|p| p.repo != plugin.repo || p.source != plugin.source)
        {
            bail!(
                "{} cannot replace {} owned by {}",
                plugin.repo,
                dest.display(),
                owner.repo
            );
        }
        if let Some(meta) = metadata(dest)?
            && (!meta.is_file() || owners.is_none())
        {
            bail!(
                "{} cannot overwrite existing path {}",
                plugin.repo,
                dest.display()
            );
        }
        self.claims
            .insert(key, (dest.to_owned(), plugin.repo.as_str()));
        Ok(())
    }

    pub(crate) fn apply(self, recovery: &crate::recovery::Recovery) -> Result<CopiedFiles> {
        for dir in self.dirs.into_values() {
            fs::create_dir_all(&dir)
                .with_context(|| format!("Failed to create {}", dir.display()))?;
        }
        let mut files = CopiedFiles {
            created: HashMap::new(),
        };
        for (src, dest) in self.copies {
            info!("   - {}", dest.display());
            let mut input =
                fs::File::open(&src).with_context(|| format!("Cannot read {}", src.display()))?;
            let mut output =
                tempfile::NamedTempFile::new_in(dest.parent().context("Missing parent")?)?;
            let hash = crate::lock_file::copy_and_hash(&mut input, &mut output)
                .with_context(|| format!("Failed to copy {}", src.display()))?;
            if let Some(expected) = self.expected.get(&dest) {
                anyhow::ensure!(
                    hash == *expected,
                    "Source changed while restoring {}",
                    dest.display()
                );
            }
            output
                .as_file()
                .set_permissions(input.metadata()?.permissions())?;
            recovery.record("copy", &dest, None)?;
            output
                .persist_noclobber(&dest)
                .with_context(|| format!("Cannot create {}", dest.display()))?;
            files.created.insert(dest, hash);
        }
        Ok(files)
    }
}

pub(crate) fn metadata(path: &Path) -> Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err).with_context(|| format!("Cannot inspect {}", path.display())),
    }
}

pub(crate) struct CopiedFiles {
    created: HashMap<PathBuf, String>,
}

impl CopiedFiles {
    pub(crate) fn record(&self, root: &Path, plugin: &mut Plugin) -> Result<()> {
        for file in &mut plugin.files {
            let path = file.get_path(root);
            file.sha256 = Some(
                self.created
                    .get(&path)
                    .with_context(|| format!("Missing checksum for {}", path.display()))?
                    .clone(),
            );
        }
        if crate::git::is_local_source(&plugin.source) {
            plugin.metadata.source_sha256 = Some(plugin.asset_digest()?);
        }
        Ok(())
    }

    pub(crate) fn commit(mut self) {
        self.created.clear();
    }
}

impl Drop for CopiedFiles {
    fn drop(&mut self) {
        for path in self.created.keys() {
            if let Err(err) = utils::remove_file_if_exists(path) {
                warn!("Failed to remove {} during rollback: {err}", path.display());
            }
        }
    }
}
