use crate::{models::PluginRepo, models::TargetDir};

use anyhow::anyhow;
use serde_derive::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{fs, io, path};
use tracing::error;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub(crate) struct LockFile {
    pub(crate) version: u32,
    pub(crate) plugins: Vec<Plugin>,
}

pub(crate) fn init() -> LockFile {
    LockFile {
        version: 2,
        plugins: vec![],
    }
}

pub(crate) fn load(path: &path::Path) -> anyhow::Result<LockFile> {
    parse(path, &fs::read_to_string(path)?)
}

pub(crate) fn parse(path: &path::Path, content: &str) -> anyhow::Result<LockFile> {
    let lock_file: LockFile = toml::from_str(content).map_err(|err| {
        crate::utils::invalid_toml(
            path,
            content,
            err.span().map(|span| span.start),
            "Restore the matching lockfile from a trusted backup, then run pez lock --check. Keep the original until you verify the backup.",
        )
    })?;
    lock_file.validate()?;

    Ok(lock_file)
}

fn valid_sha256(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

impl LockFile {
    pub(crate) fn index(&self) -> anyhow::Result<std::collections::HashMap<String, &Plugin>> {
        let case = crate::utils::load_fish_config_dir()
            .as_deref()
            .map(crate::utils::PathCase::at)
            .unwrap_or_default();
        let cache_case = crate::utils::load_pez_data_dir()
            .as_deref()
            .map(crate::utils::PathCase::at)
            .unwrap_or_default();
        let mut entries = std::collections::HashMap::new();
        let mut files = std::collections::HashSet::new();
        for plugin in &self.plugins {
            let repo = &plugin.repo;
            anyhow::ensure!(
                entries.insert(repo.as_str(), plugin).is_none(),
                "Duplicate lock entry for {repo}"
            );
            self.check_cache_path(repo, cache_case)?;
            for file in &plugin.files {
                let path = file.get_path(path::Path::new(""));
                anyhow::ensure!(
                    files.insert(case.key(&path)),
                    "Duplicate locked file {}",
                    path.display()
                );
            }
        }
        Ok(entries)
    }

    pub(crate) fn check_config(&self, config: &crate::config::Config) -> anyhow::Result<()> {
        let mut entries = self.index()?;
        for spec in config.plugins.iter().flatten() {
            let target = spec.to_resolved()?;
            let repo = &target.plugin_repo;
            let plugin = entries
                .remove(&repo.as_str())
                .ok_or_else(|| anyhow!("Missing lock entry for {repo}"))?;
            plugin.check_target(&target, &spec.get_name()?)?;
        }
        if let Some(repo) = entries.keys().min() {
            anyhow::bail!("Unexpected lock entry for {repo}");
        }
        Ok(())
    }

    pub(crate) fn save(&self, path: &path::Path) -> anyhow::Result<()> {
        self.validate()?;

        let mut current = self.clone();
        current.version = 2;
        let contents = toml::to_string(&current)?;
        crate::utils::save_state_file(path, &format!("{AUTO_GENERATED_COMMENT}{contents}"))
    }

    fn validate(&self) -> anyhow::Result<()> {
        if !matches!(self.version, 1 | 2) {
            anyhow::bail!("Unsupported lockfile version {}", self.version);
        }
        for plugin in &self.plugins {
            if let Some(hash) = &plugin.metadata.source_sha256 {
                anyhow::ensure!(
                    valid_sha256(hash),
                    "Invalid source SHA-256 for {}",
                    plugin.repo
                );
            }
            for file in &plugin.files {
                file.validate_name()?;
                if let Some(hash) = &file.sha256
                    && !valid_sha256(hash)
                {
                    anyhow::bail!("Invalid SHA-256 for {}", file.name);
                }
            }
        }

        Ok(())
    }

    fn check_unique(&self, plugin: &Plugin, replacing: Option<usize>) -> anyhow::Result<()> {
        if self.plugins.iter().enumerate().any(|(index, p)| {
            let same_source =
                p.source == plugin.source && p.repo.subdirectory() == plugin.repo.subdirectory();
            Some(index) != replacing && (same_source || p.name == plugin.name)
        }) {
            error!(
                "Plugin already exists: name={}, source={}",
                plugin.name,
                crate::models::displayed_source(&plugin.source)
            );
            anyhow::bail!(
                "Plugin already exists: name={}, source={}",
                plugin.name,
                crate::models::displayed_source(&plugin.source)
            );
        }
        Ok(())
    }

    pub(crate) fn add_plugin(&mut self, plugin: Plugin) -> anyhow::Result<()> {
        self.check_unique(&plugin, None)?;
        self.plugins.push(plugin);
        Ok(())
    }

    pub(crate) fn remove_plugin(&mut self, repo: &PluginRepo) {
        self.plugins.retain(|p| &p.repo != repo);
    }

    pub(crate) fn check_cache_path(
        &self,
        repo: &PluginRepo,
        case: crate::utils::PathCase,
    ) -> anyhow::Result<()> {
        let candidate = case.key(&repo.cache_path());
        for plugin in &self.plugins {
            if plugin.repo == *repo {
                continue;
            }
            let other = case.key(&plugin.repo.cache_path());
            if candidate.starts_with(&other) || other.starts_with(&candidate) {
                anyhow::bail!(
                    "Cannot change overlapping cache paths for {} and {}",
                    repo,
                    plugin.repo
                );
            }
        }
        Ok(())
    }

    pub(crate) fn get_plugin_by_repo(&self, repo: &PluginRepo) -> Option<&Plugin> {
        self.plugins.iter().find(|p| &p.repo == repo)
    }

    pub(crate) fn merge_plugins(&mut self, new_plugins: Vec<Plugin>) {
        for new_plugin in new_plugins {
            if let Some(plugin) = self.plugins.iter_mut().find(|p| p.repo == new_plugin.repo) {
                *plugin = new_plugin;
            } else {
                self.plugins.push(new_plugin);
            }
        }
    }

    /// Returns true if a plugin with the given repo exists.
    pub(crate) fn contains_repo(&self, repo: &PluginRepo) -> bool {
        self.plugins.iter().any(|p| &p.repo == repo)
    }

    pub(crate) fn upsert_plugin_by_repo(&mut self, plugin: Plugin) -> anyhow::Result<()> {
        let Some(index) = self.plugins.iter().position(|p| p.repo == plugin.repo) else {
            return self.add_plugin(plugin);
        };
        anyhow::ensure!(
            self.plugins[index].source == plugin.source,
            "Source mismatch for {}",
            plugin.repo
        );
        self.check_unique(&plugin, Some(index))?;
        self.plugins[index] = plugin;
        Ok(())
    }

    pub(crate) fn check_prune(
        &self,
        plugins: &[Plugin],
        fish_dir: &path::Path,
        data_dir: &path::Path,
    ) -> anyhow::Result<()> {
        let case = crate::utils::PathCase::at(data_dir);
        for plugin in plugins {
            self.check_files_before_change(plugin, fish_dir)?;
            self.check_cache_path(&plugin.repo, case)?;
            crate::utils::check_managed_path(data_dir, &data_dir.join(plugin.repo.cache_path()))?;
        }
        Ok(())
    }

    pub(crate) fn check_files_before_change(
        &self,
        plugin: &Plugin,
        root: &path::Path,
    ) -> anyhow::Result<()> {
        let case = crate::utils::PathCase::at(root);
        let mut owners = std::collections::HashMap::new();
        for other in &self.plugins {
            if other.repo != plugin.repo || other.source != plugin.source {
                for file in &other.files {
                    owners.insert(case.key(&file.get_path(root)), other);
                }
            }
        }
        for file in &plugin.files {
            let path = file.get_path(root);
            if let Some(other) = owners.get(&case.key(&path)) {
                anyhow::bail!(
                    "Cannot change {} shared by {} and {}",
                    path.display(),
                    plugin.repo,
                    other.repo
                );
            }
            match file.status(root)? {
                FileStatus::Verified | FileStatus::Missing => {}
                FileStatus::Modified => anyhow::bail!(
                    "Refusing to change modified file {}. Back up your edits and run `pez verify`",
                    path.display()
                ),
                FileStatus::Unverified(_) => anyhow::bail!(
                    "Refusing to change unverified file {}. Review all unverified files before running `pez verify --record-unverified`",
                    path.display()
                ),
            }
        }
        Ok(())
    }
}

pub(crate) const AUTO_GENERATED_COMMENT: &str =
    "# This file is automatically generated by pez. Do not edit it manually.\n";

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub(crate) struct Plugin {
    pub(crate) name: String,
    pub(crate) repo: PluginRepo,
    pub(crate) source: String,
    pub(crate) commit_sha: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) selector: Option<crate::resolver::RefKind>,
    #[serde(flatten)]
    pub(crate) metadata: PluginMetadata,
    pub(crate) files: Vec<PluginFile>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
pub(crate) struct PluginMetadata {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) pinned_from: Option<crate::resolver::RefKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) source_sha256: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub(crate) struct PluginFile {
    pub(crate) dir: TargetDir,
    pub(crate) name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) sha256: Option<String>,
}

pub(crate) fn copy_and_hash(
    mut input: impl io::Read,
    mut output: impl io::Write,
) -> anyhow::Result<String> {
    use std::fmt::Write;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 8192];
    loop {
        match input.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                output.write_all(&buf[..n])?;
                hasher.update(&buf[..n]);
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err.into()),
        }
    }
    let mut hex = String::with_capacity(64);
    for byte in hasher.finalize() {
        write!(hex, "{byte:02x}")?;
    }
    Ok(hex)
}

impl Plugin {
    pub(crate) fn switches_tag_to(&self, tag: &str) -> bool {
        matches!(&self.selector, Some(crate::resolver::RefKind::Tag(old)) if old != tag)
    }

    pub(crate) fn event_argument(&self) -> String {
        use crate::resolver::RefKind;
        let id = self.repo.as_str();
        if crate::git::is_local_source(&self.source) {
            let source = path::Path::new(&self.source);
            if !source.is_absolute() || self.source.contains('\0') {
                return id;
            }
            if let Some(home) = std::env::var_os("HOME")
                && !home.is_empty()
                && let Ok(relative) = source.strip_prefix(home)
            {
                return path::Path::new("~")
                    .join(relative)
                    .to_string_lossy()
                    .into_owned();
            }
            return self.source.clone();
        }
        let version = match &self.selector {
            None | Some(RefKind::None) => return id,
            Some(RefKind::Latest) => "latest",
            Some(
                RefKind::Tag(v)
                | RefKind::Branch(v)
                | RefKind::Version(v)
                | RefKind::VersionWithPrereleases(v)
                | RefKind::Commit(v),
            ) => v,
        };
        if version.is_empty() || version.chars().any(char::is_control) {
            return id;
        }
        format!("{id}@{version}")
    }

    pub(crate) fn asset_digest(&self) -> anyhow::Result<String> {
        let mut entries = Vec::with_capacity(self.files.len());
        for file in &self.files {
            let name = file.name.replace(path::MAIN_SEPARATOR, "/");
            let hash = file
                .sha256
                .as_deref()
                .ok_or_else(|| anyhow!("Missing checksum for {}", self.repo))?;
            entries.push((file.dir.as_str(), name, hash));
        }
        entries.sort_unstable();
        copy_and_hash(serde_json::to_vec(&entries)?.as_slice(), io::sink())
    }

    pub(crate) fn check_source_digest(&self) -> anyhow::Result<()> {
        if let Some(expected) = &self.metadata.source_sha256 {
            anyhow::ensure!(
                self.asset_digest()? == *expected,
                "Source digest mismatch for {}",
                self.repo
            );
        }
        Ok(())
    }

    pub(crate) fn check_target(
        &self,
        target: &crate::models::ResolvedInstallTarget,
        name: &str,
    ) -> anyhow::Result<()> {
        use crate::resolver::RefKind;
        let repo = &self.repo;
        anyhow::ensure!(self.name == name, "Name mismatch for {repo}");
        anyhow::ensure!(self.source == target.source, "Source mismatch for {repo}");
        let sha = &self.commit_sha;
        if target.is_local {
            anyhow::ensure!(
                sha == "local" && self.selector.is_none(),
                "Invalid local lock entry for {repo}"
            );
            return self.check_source_digest();
        }
        anyhow::ensure!(
            sha.len() == 40 && git2::Oid::from_str(sha).is_ok_and(|id| !id.is_zero()),
            "Invalid locked commit for {repo}"
        );
        let requested = &target.ref_kind;
        if let RefKind::Commit(prefix) = requested {
            anyhow::ensure!(
                sha.get(..prefix.len())
                    .is_some_and(|value| value.eq_ignore_ascii_case(prefix)),
                "Locked commit does not match the configured commit for {repo}"
            );
        }
        match &self.selector {
            Some(recorded) => {
                anyhow::ensure!(recorded == requested, "Selector mismatch for {repo}")
            }
            None if !matches!(requested, RefKind::None | RefKind::Commit(_)) => {
                anyhow::bail!(
                    "No recorded selector for {repo}. Review the locked commit before refreshing the lockfile"
                )
            }
            None => {}
        }
        Ok(())
    }

    pub(crate) fn get_name(&self) -> String {
        if self.name.is_empty() {
            self.repo.repo.clone()
        } else {
            self.name.clone()
        }
    }

    pub(crate) fn resolve_paths(&self, config_dir: &path::Path) -> Vec<path::PathBuf> {
        self.files.iter().map(|f| f.get_path(config_dir)).collect()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum FileStatus {
    Verified,
    Missing,
    Modified,
    Unverified(String),
}

pub(crate) fn file_status_label(status: &anyhow::Result<FileStatus>) -> &'static str {
    match status {
        Ok(FileStatus::Verified) => "verified",
        Ok(FileStatus::Modified) => "modified",
        Ok(FileStatus::Missing) => "missing",
        Ok(FileStatus::Unverified(_)) => "unverified",
        Err(_) => "unsafe",
    }
}

impl PluginFile {
    pub(crate) fn status(&self, root: &path::Path) -> anyhow::Result<FileStatus> {
        use anyhow::Context;
        let dest = self.get_path(root);
        crate::utils::check_managed_path(root, &dest)?;
        match fs::symlink_metadata(&dest) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(FileStatus::Missing),
            Err(err) => {
                return Err(err).with_context(|| format!("Cannot inspect {}", dest.display()));
            }
            Ok(meta) if !meta.is_file() => {
                anyhow::bail!("Expected a regular file at {}", dest.display())
            }
            Ok(_) => {}
        }
        let file =
            fs::File::open(&dest).with_context(|| format!("Cannot open {}", dest.display()))?;
        let hash = copy_and_hash(file, io::sink())
            .with_context(|| format!("Cannot read {}", dest.display()))?;
        Ok(match &self.sha256 {
            Some(expected) if hash == *expected => FileStatus::Verified,
            Some(_) => FileStatus::Modified,
            None => FileStatus::Unverified(hash),
        })
    }

    pub(crate) fn get_path(&self, config_dir: &path::Path) -> path::PathBuf {
        config_dir.join(self.dir.as_str()).join(&self.name)
    }

    fn validate_name(&self) -> anyhow::Result<()> {
        if self.name.is_empty() {
            anyhow::bail!(
                "Invalid plugin file path for {}: {}",
                self.dir.as_str(),
                self.name
            );
        }

        let file_path = path::Path::new(&self.name);
        if file_path.is_absolute()
            || !file_path
                .components()
                .all(|component| matches!(component, path::Component::Normal(_)))
        {
            anyhow::bail!(
                "Invalid plugin file path for {}: {}",
                self.dir.as_str(),
                self.name
            );
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plugin_repo(owner: &str, repo: &str) -> PluginRepo {
        PluginRepo::new(None, owner.to_string(), repo.to_string()).expect("valid repo")
    }

    fn plugin_with(source: &str, name: &str) -> Plugin {
        Plugin {
            name: name.to_string(),
            repo: plugin_repo("owner", "repo"),
            source: source.to_string(),
            commit_sha: "deadbeef".to_string(),
            selector: None,
            metadata: Default::default(),
            files: vec![],
        }
    }

    #[test]
    fn event_argument_uses_the_recorded_selector_and_never_the_git_url() {
        use crate::resolver::RefKind;
        let mut plugin = plugin_with("https://private@example.org/owner/repo", "custom");
        plugin.repo = "gitlab.com/owner/repo".parse().unwrap();
        let id = "gitlab.com/owner/repo";
        assert_eq!(plugin.event_argument(), id);
        for (kind, suffix) in [
            (RefKind::None, ""),
            (RefKind::Latest, "@latest"),
            (RefKind::Branch("feature/test".into()), "@feature/test"),
            (RefKind::Tag("v1.2.3".into()), "@v1.2.3"),
            (RefKind::Commit("deadbeef".into()), "@deadbeef"),
            (RefKind::Version("v3".into()), "@v3"),
            (RefKind::VersionWithPrereleases("v3".into()), "@v3"),
            (RefKind::Tag("v3\0bad".into()), ""),
        ] {
            plugin.selector = Some(kind);
            assert_eq!(plugin.event_argument(), format!("{id}{suffix}"));
        }
    }

    #[test]
    fn removal_refuses_a_path_shared_by_two_plugins() {
        let mut first = plugin_with("https://example.com/owner/repo", "first");
        first.files.push(PluginFile {
            sha256: None,
            dir: TargetDir::ConfD,
            name: "shared.fish".into(),
        });
        let mut second = first.clone();
        second.repo = plugin_repo("owner", "other");
        second.source = "https://example.com/owner/other".into();
        second.name = "other".into();
        let mut lock = init();
        lock.add_plugin(first.clone()).unwrap();
        lock.add_plugin(second).unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let err = lock
            .check_files_before_change(&first, tmp.path())
            .unwrap_err();
        assert!(err.to_string().contains("shared.fish"));
        assert!(err.to_string().contains("owner/other"));
    }

    #[test]
    fn add_plugin_rejects_duplicate_source() {
        let mut lock = init();
        lock.add_plugin(plugin_with("https://example.com/owner/repo", "alpha"))
            .expect("add initial plugin");

        let err = lock
            .add_plugin(plugin_with("https://example.com/owner/repo", "beta"))
            .expect_err("expected duplicate source error");
        assert!(
            err.to_string().contains("Plugin already exists"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn add_plugin_rejects_duplicate_name() {
        let mut lock = init();
        lock.add_plugin(plugin_with("https://example.com/owner/repo", "alpha"))
            .expect("add initial plugin");

        let err = lock
            .add_plugin(plugin_with("https://example.com/owner/other", "alpha"))
            .expect_err("expected duplicate name error");
        assert!(
            err.to_string().contains("Plugin already exists"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn rejected_updates_keep_the_original_entry_and_order() {
        let mut lock = init();
        let first = plugin_with("https://example.com/owner/repo", "alpha");
        let mut second = plugin_with("https://example.com/owner/other", "beta");
        second.repo = plugin_repo("owner", "other");
        lock.add_plugin(first.clone()).unwrap();
        lock.add_plugin(second).unwrap();
        let before = toml::to_string(&lock).unwrap();
        let mut renamed = first.clone();
        renamed.name = "beta".into();
        assert!(lock.upsert_plugin_by_repo(renamed).is_err());
        let mut moved = first;
        moved.source = "https://elsewhere.example/owner/repo".into();
        assert!(lock.upsert_plugin_by_repo(moved).is_err());
        assert_eq!(toml::to_string(&lock).unwrap(), before);
    }

    #[test]
    fn subdirectory_plugins_select_only_their_own_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for (path, name) in [
            ("functions", "root"),
            ("plugins/a/functions", "one"),
            ("plugins/b/functions", "two"),
        ] {
            fs::create_dir_all(root.join(path)).unwrap();
            fs::write(root.join(path).join(format!("{name}.fish")), "true\n").unwrap();
        }
        let dest = root.join("destination");
        let lock = init();
        let mut plan = crate::copy::CopyPlan::new(&dest, &lock);
        let mut next = init();
        for (subdir, name) in [("a", "one"), ("b", "two")] {
            let id = format!("owner/mono//plugins/{subdir}");
            let mut plugin = plugin_with("https://github.com/owner/mono", name);
            plugin.repo = id.parse().unwrap();
            assert_eq!(plugin.repo.default_remote_source(), plugin.source);
            assert_eq!(plugin.event_argument(), id);
            assert_eq!(
                plugin.repo.cache_path(),
                path::PathBuf::from(format!("owner/mono+plugins+{subdir}"))
            );
            plugin.files = plan.add(root, &plugin).unwrap();
            assert_eq!(plugin.files.len(), 1);
            assert_eq!(plugin.files[0].name, format!("{name}.fish"));
            next.add_plugin(plugin).unwrap();
        }
        next.index().unwrap();
        let mut missing = plugin_with("https://github.com/owner/mono", "missing");
        missing.repo = "owner/mono//link/a".parse().unwrap();
        assert!(plan.add(root, &missing).is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.join("plugins"), root.join("link")).unwrap();
            assert!(plan.add(root, &missing).is_err());
        }
    }

    #[test]
    fn merging_and_removing_one_id_preserves_another_with_the_same_source() {
        let mut lock = init();
        let first = plugin_with("https://example.com/group/mono", "one");
        let mut second = first.clone();
        second.repo = plugin_repo("group", "two");
        second.name = "two".to_owned();
        lock.merge_plugins(vec![first.clone(), second.clone()]);
        second.commit_sha = "updated".to_owned();
        lock.merge_plugins(vec![second.clone()]);
        assert_eq!(lock.plugins.len(), 2);
        assert_eq!(lock.plugins[0].commit_sha, first.commit_sha);
        lock.remove_plugin(&second.repo);
        assert_eq!(lock.plugins.len(), 1);
        assert_eq!(lock.plugins[0].repo, first.repo);
    }

    #[test]
    fn merge_plugins_updates_existing_and_adds_new() {
        let mut lock = LockFile {
            version: 1,
            plugins: vec![
                Plugin {
                    name: "alpha".to_string(),
                    repo: plugin_repo("owner", "alpha"),
                    source: "https://example.com/owner/alpha".to_string(),
                    commit_sha: "old".to_string(),
                    selector: None,
                    metadata: Default::default(),
                    files: vec![],
                },
                Plugin {
                    name: "beta".to_string(),
                    repo: plugin_repo("owner", "beta"),
                    source: "https://example.com/owner/beta".to_string(),
                    commit_sha: "stable".to_string(),
                    selector: None,
                    metadata: Default::default(),
                    files: vec![],
                },
            ],
        };

        let updated_alpha = Plugin {
            name: "alpha".to_string(),
            repo: plugin_repo("owner", "alpha"),
            source: "https://example.com/owner/alpha".to_string(),
            commit_sha: "new".to_string(),
            selector: None,
            metadata: Default::default(),
            files: vec![],
        };
        let new_plugin = Plugin {
            name: "gamma".to_string(),
            repo: plugin_repo("owner", "gamma"),
            source: "https://example.com/owner/gamma".to_string(),
            commit_sha: "fresh".to_string(),
            selector: None,
            metadata: Default::default(),
            files: vec![],
        };

        lock.merge_plugins(vec![updated_alpha.clone(), new_plugin.clone()]);

        let alpha = lock
            .plugins
            .iter()
            .find(|p| p.source == updated_alpha.source)
            .expect("alpha present");
        assert_eq!(alpha.commit_sha, "new");

        let beta = lock
            .plugins
            .iter()
            .find(|p| p.source == "https://example.com/owner/beta")
            .expect("beta present");
        assert_eq!(beta.commit_sha, "stable");

        let gamma = lock
            .plugins
            .iter()
            .find(|p| p.source == new_plugin.source)
            .expect("gamma present");
        assert_eq!(gamma.commit_sha, "fresh");
    }

    #[test]
    fn contains_repo_returns_false_for_missing_repo() {
        let lock = LockFile {
            version: 1,
            plugins: vec![Plugin {
                name: "alpha".to_string(),
                repo: plugin_repo("owner", "alpha"),
                source: "https://example.com/owner/alpha".to_string(),
                commit_sha: "deadbeef".to_string(),
                selector: None,
                metadata: Default::default(),
                files: vec![],
            }],
        };

        let missing = plugin_repo("owner", "missing");
        assert!(!lock.contains_repo(&missing));
    }

    #[test]
    fn plugin_get_name_prefers_explicit_name_or_last_path_segment() {
        let named = Plugin {
            name: "custom".to_string(),
            repo: plugin_repo("owner", "repo"),
            source: "https://example.com/owner/repo".to_string(),
            commit_sha: "deadbeef".to_string(),
            selector: None,
            metadata: Default::default(),
            files: vec![],
        };
        assert_eq!(named.get_name(), "custom");

        let unnamed = Plugin {
            name: "".to_string(),
            repo: plugin_repo("owner", "repo"),
            source: "https://example.com/owner/repo".to_string(),
            commit_sha: "deadbeef".to_string(),
            selector: None,
            metadata: Default::default(),
            files: vec![],
        };
        assert_eq!(unnamed.get_name(), "repo");
    }

    #[test]
    fn loading_a_legacy_lock_leaves_files_unverified_after_save() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("pez-lock.toml");
        let legacy = r#"version = 1
[[plugins]]
name = "repo"
repo = "owner/repo"
source = "https://example.com/owner/repo"
commit_sha = "deadbeef"
files = [{ dir = "functions", name = "foo.fish" }]
"#;
        fs::write(&path, legacy).unwrap();
        let lock = load(&path).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), legacy);
        lock.save(&path).unwrap();
        let saved = load(&path).unwrap();
        assert_eq!(saved.version, 2);
        assert_eq!(saved.plugins[0].files[0].sha256, None);
    }

    #[test]
    fn load_rejects_malformed_checksums() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("pez-lock.toml");
        for version in [1, 2] {
            for hash in ["0".repeat(63), "G".repeat(64), "A".repeat(64)] {
                let mut plugin = plugin_with("https://example.com/owner/repo", "repo");
                plugin.files.push(PluginFile {
                    dir: TargetDir::Functions,
                    name: "foo.fish".into(),
                    sha256: Some(hash),
                });
                let lock = LockFile {
                    version,
                    plugins: vec![plugin],
                };
                fs::write(&path, toml::to_string(&lock).unwrap()).unwrap();
                let err = load(&path).unwrap_err();
                assert!(err.to_string().contains("Invalid SHA-256 for foo.fish"));
            }
        }
    }

    #[test]
    fn load_rejects_parent_dir_plugin_file_name() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("pez-lock.toml");
        fs::write(
            &path,
            r#"
version = 1

[[plugins]]
name = "repo"
repo = "owner/repo"
source = "https://example.com/owner/repo"
commit_sha = "deadbeef"
files = [{ dir = "functions", name = "../config.fish" }]
"#,
        )
        .unwrap();

        let err = load(&path).expect_err("path traversal should be rejected");

        assert!(
            err.to_string().contains("Invalid plugin file path"),
            "unexpected error: {err}"
        );
        assert!(
            err.to_string().contains("../config.fish"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn load_rejects_absolute_plugin_file_name() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("pez-lock.toml");
        fs::write(
            &path,
            r#"
version = 1

[[plugins]]
name = "repo"
repo = "owner/repo"
source = "https://example.com/owner/repo"
commit_sha = "deadbeef"
files = [{ dir = "functions", name = "/tmp/evil.fish" }]
"#,
        )
        .unwrap();

        let err = load(&path).expect_err("absolute path should be rejected");

        assert!(
            err.to_string().contains("Invalid plugin file path"),
            "unexpected error: {err}"
        );
        assert!(
            err.to_string().contains("/tmp/evil.fish"),
            "unexpected error: {err}"
        );
    }
}
