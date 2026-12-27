mod edit;

use anyhow::Context;
use serde_derive::{Deserialize, Serialize};
use std::{collections::HashMap, fs, path};

use crate::models::{PluginRepo, ResolvedInstallTarget};
use crate::resolver::{RefKind, ref_kind_to_repo_source, ref_kind_to_url_source};

#[cfg_attr(feature = "schema-gen", derive(schemars::JsonSchema))]
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Config {
    pub(crate) plugins: Option<Vec<PluginSpec>>,
}

#[cfg_attr(feature = "schema-gen", derive(schemars::JsonSchema))]
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub(crate) struct PluginSpec {
    pub(crate) name: Option<String>,
    #[serde(flatten)]
    pub(crate) source: PluginSource,
}

#[cfg_attr(feature = "schema-gen", derive(schemars::JsonSchema))]
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(untagged, deny_unknown_fields)]
pub(crate) enum PluginSource {
    // GitHub shorthand: { repo = "owner/repo", [version|branch|tag|commit] = "..." }
    Repo {
        #[cfg_attr(feature = "schema-gen", schemars(with = "String"))]
        repo: crate::models::PluginRepo,
        #[serde(default)]
        version: Option<String>,
        #[serde(default)]
        branch: Option<String>,
        #[serde(default)]
        tag: Option<String>,
        #[serde(default)]
        commit: Option<String>,
        #[serde(default)]
        include_prereleases: Option<bool>,
    },
    // Generic Git: { url = "https://host/owner/repo", [version|branch|tag|commit] = "..." }
    Url {
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subdir: Option<String>,
        #[serde(default)]
        version: Option<String>,
        #[serde(default)]
        branch: Option<String>,
        #[serde(default)]
        tag: Option<String>,
        #[serde(default)]
        commit: Option<String>,
        #[serde(default)]
        include_prereleases: Option<bool>,
    },
    // Local path: { path = "~/plugins/foo" }
    Path {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        local_id: Option<String>,
    },
}

pub(crate) fn init() -> Config {
    Config { plugins: None }
}

pub(crate) fn load(path: &path::PathBuf) -> anyhow::Result<Config> {
    let content = fs::read_to_string(path)?;
    parse_file(path, &content)
}

const CONFIG_HINT: &str = "For example, use [[plugins]] followed by repo = \"owner/plugin\" on the next line. Run pez config validate.";

fn parse_file(path: &path::Path, content: &str) -> anyhow::Result<Config> {
    parse_config(content).map_err(|err| {
        if err.is::<Duplicate>() {
            return err.context(format!("Invalid config file: {}", path.display()));
        }
        let offset = err
            .downcast_ref::<toml::de::Error>()
            .and_then(|e| e.span())
            .map(|span| span.start);
        crate::utils::invalid_toml(path, content, offset, CONFIG_HINT)
    })
}

fn parse_config(content: &str) -> anyhow::Result<Config> {
    let config: Config = toml::from_str(content)?;
    config.validate()?;
    Ok(config)
}

#[derive(Debug)]
pub(crate) struct Duplicate {
    kind: &'static str,
    first: usize,
    second: usize,
}

impl std::fmt::Display for Duplicate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Duplicate {} in plugins[{}] and plugins[{}]",
            self.kind, self.first, self.second
        )
    }
}

impl Config {
    pub(crate) fn save(&self, path: &path::Path) -> anyhow::Result<()> {
        self.validate()?;
        let contents = match fs::read_to_string(path) {
            Ok(original) => {
                let rendered = edit::render(path, &original, self)?;
                if rendered == original {
                    return Ok(());
                }
                rendered
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => toml::to_string(self)?,
            Err(err) => return Err(err.into()),
        };
        crate::utils::save_state_file(path, &contents)
    }

    pub(crate) fn validate(&self) -> anyhow::Result<()> {
        let mut repos = HashMap::new();
        let mut sources = HashMap::new();
        let mut names = HashMap::new();
        for (index, plugin) in self.plugins.iter().flatten().enumerate() {
            if let PluginSource::Path { path, local_id } = &plugin.source {
                let path = expand_tilde(path)?;
                if !path.starts_with('/') && !path::Path::new(&path).is_absolute() {
                    anyhow::bail!(
                        "invalid plugins[{index}]. A local path must be absolute or start with ~/"
                    );
                }
                if local_id.is_none() && path::Path::new(&path).file_name().is_none() {
                    continue;
                }
            }
            let target = plugin
                .to_resolved()
                .with_context(|| format!("invalid plugins[{index}]"))?;
            let name = plugin
                .name
                .clone()
                .unwrap_or_else(|| target.plugin_repo.repo.clone());
            let explicit = plugin.name.is_some();
            let duplicate = |kind, first| Duplicate {
                kind,
                first,
                second: index,
            };
            if let Some(first) = repos.insert(target.plugin_repo.as_str(), index) {
                return Err(anyhow::Error::msg(duplicate("repository", first)));
            }
            let subdir = target.plugin_repo.subdirectory().map(str::to_owned);
            if let Some(first) = sources.insert((target.source, subdir), index) {
                return Err(anyhow::Error::msg(duplicate("source", first)));
            }
            if let Some((first, named)) = names.insert(name, (index, explicit))
                && (explicit || named)
            {
                return Err(anyhow::Error::msg(duplicate("name", first)));
            }
        }
        Ok(())
    }

    pub(crate) fn target_for(
        &self,
        repo: &PluginRepo,
    ) -> anyhow::Result<Option<ResolvedInstallTarget>> {
        for spec in self.plugins.iter().flatten() {
            if spec.get_plugin_repo().as_ref().ok() == Some(repo) {
                return spec.to_resolved().map(Some);
            }
        }
        Ok(None)
    }

    /// Ensure that the config contains a plugin entry derived from the provided resolved target.
    /// Returns true when a new entry is inserted.
    pub(crate) fn ensure_plugin_from_resolved(&mut self, resolved: &ResolvedInstallTarget) -> bool {
        let plugin_specs = self.plugins.get_or_insert_with(Vec::new);
        if plugin_specs.iter().any(|spec| {
            spec.get_plugin_repo()
                .is_ok_and(|repo| repo == resolved.plugin_repo)
        }) {
            return false;
        }

        plugin_specs.push(PluginSpec::from_resolved(resolved));
        true
    }
}

fn normalized_url(raw: &str) -> anyhow::Result<String> {
    let url = if raw.contains("://") || raw.starts_with("git@") {
        raw.to_owned()
    } else {
        format!("https://{raw}")
    };
    crate::models::check_remote_url(&url)?;
    Ok(url)
}

impl PluginSpec {
    pub(crate) fn get_name(&self) -> anyhow::Result<String> {
        if let Some(name) = &self.name {
            return Ok(name.clone());
        }
        let repo = self.get_plugin_repo()?;
        Ok(repo.repo)
    }

    /// Derive a PluginRepo (owner/repo) for use as a stable identifier and data dir name.
    /// - GitHub: uses provided owner/repo
    /// - Git URL: attempts to parse last two path segments as owner/repo
    pub(crate) fn get_plugin_repo(&self) -> anyhow::Result<crate::models::PluginRepo> {
        match &self.source {
            PluginSource::Repo { repo, .. } => Ok(repo.clone()),
            PluginSource::Url { url, subdir, .. } => {
                let url = normalized_url(url)?;
                let repo = PluginRepo::from_git_source(&url)?;
                match subdir {
                    Some(path) => repo.with_subdirectory(path).map_err(anyhow::Error::msg),
                    None => Ok(repo),
                }
            }
            PluginSource::Path { path, local_id } => {
                let expanded = expand_tilde(path)?;
                let name = std::path::Path::new(&expanded)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .ok_or_else(|| anyhow::anyhow!("Invalid local path: {expanded}"))?;
                if let Some(id) = local_id {
                    return PluginRepo::new(None, "local".to_owned(), id.clone())
                        .map_err(|err| anyhow::anyhow!("Invalid local_id: {err}"));
                }
                Ok(PluginRepo {
                    host: None,
                    owner: "local".to_owned(),
                    repo: name.to_owned(),
                })
            }
        }
    }

    /// Convert to a ResolvedInstallTarget for installation flows.
    pub(crate) fn to_resolved(&self) -> anyhow::Result<crate::models::ResolvedInstallTarget> {
        let plugin_repo = self.get_plugin_repo()?;
        match &self.source {
            PluginSource::Repo {
                repo: _,
                version,
                branch,
                tag,
                commit,
                include_prereleases,
            } => {
                let src = plugin_repo.default_remote_source();
                let ref_kind = pick_single_ref(version, branch, tag, commit, *include_prereleases)?;
                Ok(crate::models::ResolvedInstallTarget {
                    plugin_repo,
                    source: src,
                    ref_kind,
                    is_local: false,
                })
            }
            PluginSource::Url {
                url,
                version,
                branch,
                tag,
                commit,
                include_prereleases,
                ..
            } => {
                let normalized = normalized_url(url)?;
                let ref_kind = pick_single_ref(version, branch, tag, commit, *include_prereleases)?;
                Ok(crate::models::ResolvedInstallTarget {
                    plugin_repo,
                    source: normalized,
                    ref_kind,
                    is_local: false,
                })
            }
            PluginSource::Path { path, .. } => {
                let expanded = expand_tilde(path)?;
                if !expanded.starts_with('/') && !path::Path::new(&expanded).is_absolute() {
                    anyhow::bail!(
                        "path must be absolute or start with ~/ (after expansion must be absolute)"
                    );
                }
                Ok(crate::models::ResolvedInstallTarget {
                    plugin_repo,
                    source: expanded,
                    ref_kind: crate::resolver::RefKind::None,
                    is_local: true,
                })
            }
        }
    }

    pub(crate) fn from_resolved(resolved: &ResolvedInstallTarget) -> Self {
        let source = if resolved.is_local {
            let id = &resolved.plugin_repo.repo;
            PluginSource::Path {
                path: resolved.source.clone(),
                local_id: (path::Path::new(&resolved.source).file_name() != Some(id.as_ref()))
                    .then(|| id.clone()),
            }
        } else {
            let default_source = resolved.plugin_repo.default_remote_source();
            if resolved.source == default_source {
                ref_kind_to_repo_source(&resolved.plugin_repo, &resolved.ref_kind)
            } else {
                ref_kind_to_url_source(
                    &resolved.source,
                    resolved.plugin_repo.subdirectory(),
                    &resolved.ref_kind,
                )
            }
        };

        PluginSpec { name: None, source }
    }
}

#[cfg(test)]
mod internal_tests {
    use super::*;

    #[test]
    fn local_id_only_overrides_the_path_identifier() {
        let input = "[[plugins]]\npath='/tmp/example'\nlocal_id='second'\nname='Display'";
        let spec = parse_config(input).unwrap().plugins.unwrap().remove(0);
        let target = spec.to_resolved().unwrap();
        assert_eq!(target.plugin_repo.as_str(), "local/second");
        assert_eq!(spec.get_name().unwrap(), "Display");
        assert_eq!(PluginSpec::from_resolved(&target).source, spec.source);
        for remote in ["repo='owner/repo'", "url='https://example.com/owner/repo'"] {
            assert!(parse_config(&format!("[[plugins]]\n{remote}\nlocal_id='alias'")).is_err());
        }
    }

    #[test]
    fn repo_to_resolved_latest() {
        let s = PluginSource::Repo {
            repo: crate::models::PluginRepo {
                host: None,
                owner: "o".into(),
                repo: "r".into(),
            },
            version: Some("latest".into()),
            branch: None,
            tag: None,
            commit: None,
            include_prereleases: None,
        };
        let spec = PluginSpec {
            name: None,
            source: s,
        };
        let r = spec.to_resolved().unwrap();
        assert_eq!(r.source, "https://github.com/o/r");
        assert_eq!(r.ref_kind, RefKind::Latest);
    }

    #[test]
    fn url_without_scheme_normalizes() {
        let s = PluginSource::Url {
            url: "gitlab.com/o/r".into(),
            subdir: None,
            version: Some("v3".into()),
            branch: None,
            tag: None,
            commit: None,
            include_prereleases: None,
        };
        let spec = PluginSpec {
            name: None,
            source: s,
        };
        let r = spec.to_resolved().unwrap();
        assert_eq!(r.source, "https://gitlab.com/o/r");
        assert_eq!(r.ref_kind, RefKind::Version("v3".into()));
    }

    #[test]
    fn path_requires_absolute_or_tilde() {
        let s = PluginSource::Path {
            path: "relative/path".into(),
            local_id: None,
        };
        let spec = PluginSpec {
            name: None,
            source: s,
        };
        let err = spec.to_resolved().unwrap_err();
        assert!(err.to_string().contains("absolute"));
    }

    #[test]
    fn one_of_rule_enforced() {
        let s = PluginSource::Repo {
            repo: crate::models::PluginRepo {
                host: None,
                owner: "o".into(),
                repo: "r".into(),
            },
            version: Some("v1".into()),
            branch: None,
            tag: Some("v1.0.0".into()),
            commit: None,
            include_prereleases: None,
        };
        let spec = PluginSpec {
            name: None,
            source: s,
        };
        let err = spec.to_resolved().unwrap_err();
        assert!(err.to_string().contains("Multiple version selectors"));
    }

    #[test]
    fn configured_selectors_keep_their_kind() {
        for source in [r#"repo = "o/r""#, r#"url = "https://example.org/o/r""#] {
            for (selector, expected) in [
                ("branch", RefKind::Branch("latest".into())),
                ("tag", RefKind::Tag("latest".into())),
                ("version", RefKind::Latest),
                ("commit", RefKind::Commit("deadbeef".into())),
            ] {
                let value = if selector == "commit" {
                    "deadbeef"
                } else {
                    "latest"
                };
                let text = format!("[[plugins]]\n{source}\n{selector} = \"{value}\"");
                let plugin = parse_config(&text).unwrap().plugins.unwrap().remove(0);
                assert_eq!(plugin.to_resolved().unwrap().ref_kind, expected);
            }
        }
    }

    #[test]
    fn from_resolved_builds_repo_spec() {
        let resolved = ResolvedInstallTarget {
            plugin_repo: PluginRepo {
                host: None,
                owner: "o".into(),
                repo: "r".into(),
            },
            source: "https://github.com/o/r".into(),
            ref_kind: crate::resolver::RefKind::Branch("dev".into()),
            is_local: false,
        };

        let spec = PluginSpec::from_resolved(&resolved);

        match spec.source {
            PluginSource::Repo {
                repo,
                branch,
                version,
                tag,
                commit,
                include_prereleases,
            } => {
                assert_eq!(repo.owner, "o");
                assert_eq!(repo.repo, "r");
                assert_eq!(branch.as_deref(), Some("dev"));
                assert!(version.is_none());
                assert!(tag.is_none());
                assert!(commit.is_none());
                assert!(include_prereleases.is_none());
            }
            other => panic!("expected repo source, got {other:?}"),
        }
    }

    #[test]
    fn from_resolved_builds_url_spec() {
        let resolved = ResolvedInstallTarget {
            plugin_repo: PluginRepo {
                host: Some("gitlab.com".into()),
                owner: "o".into(),
                repo: "r".into(),
            },
            source: "https://gitlab.com/o/r".into(),
            ref_kind: crate::resolver::RefKind::Tag("v1.0.0".into()),
            is_local: false,
        };

        let spec = PluginSpec::from_resolved(&resolved);

        match spec.source {
            PluginSource::Repo {
                repo,
                tag,
                version,
                branch,
                commit,
                include_prereleases,
            } => {
                assert_eq!(repo.host.as_deref(), Some("gitlab.com"));
                assert_eq!(repo.owner, "o");
                assert_eq!(repo.repo, "r");
                assert_eq!(tag.as_deref(), Some("v1.0.0"));
                assert!(version.is_none());
                assert!(branch.is_none());
                assert!(commit.is_none());
                assert!(include_prereleases.is_none());
            }
            other => panic!("expected repo source, got {other:?}"),
        }
    }

    #[test]
    fn from_resolved_builds_path_spec() {
        let resolved = ResolvedInstallTarget {
            plugin_repo: PluginRepo {
                host: None,
                owner: "local".into(),
                repo: "tool".into(),
            },
            source: "/tmp/tool".into(),
            ref_kind: crate::resolver::RefKind::None,
            is_local: true,
        };

        let spec = PluginSpec::from_resolved(&resolved);

        match spec.source {
            PluginSource::Path { path, .. } => assert_eq!(path, "/tmp/tool"),
            other => panic!("expected path source, got {other:?}"),
        }
    }

    #[test]
    fn ensure_plugin_from_resolved_inserts_once() {
        let mut config = Config { plugins: None };
        let resolved = ResolvedInstallTarget {
            plugin_repo: PluginRepo {
                host: None,
                owner: "o".into(),
                repo: "r".into(),
            },
            source: "https://github.com/o/r".into(),
            ref_kind: crate::resolver::RefKind::None,
            is_local: false,
        };

        assert!(config.ensure_plugin_from_resolved(&resolved));
        assert_eq!(config.plugins.as_ref().unwrap().len(), 1);
        assert!(!config.ensure_plugin_from_resolved(&resolved));
        assert_eq!(config.plugins.as_ref().unwrap().len(), 1);
    }
}
pub(crate) fn expand_tilde(p: &str) -> anyhow::Result<String> {
    if let Some(stripped) = p.strip_prefix("~/") {
        let home = std::env::var_os("HOME").ok_or_else(|| anyhow::anyhow!("HOME not set"))?;
        Ok(std::path::Path::new(&home)
            .join(stripped)
            .to_string_lossy()
            .to_string())
    } else if p == "~" {
        let home = std::env::var_os("HOME").ok_or_else(|| anyhow::anyhow!("HOME not set"))?;
        Ok(std::path::PathBuf::from(home).to_string_lossy().to_string())
    } else {
        Ok(p.to_string())
    }
}

fn pick_single_ref(
    version: &Option<String>,
    branch: &Option<String>,
    tag: &Option<String>,
    commit: &Option<String>,
    include_prereleases: Option<bool>,
) -> anyhow::Result<RefKind> {
    if include_prereleases.is_some() {
        anyhow::ensure!(
            version
                .as_deref()
                .and_then(crate::resolver::version_prefix)
                .is_some(),
            "include_prereleases requires a numeric version prefix such as v1 or v1.2"
        );
    }
    let mut selected = Vec::new();
    if let Some(v) = version {
        selected.push((
            "version",
            if include_prereleases == Some(true) {
                RefKind::VersionWithPrereleases(v.clone())
            } else if v.eq_ignore_ascii_case("latest") {
                RefKind::Latest
            } else {
                RefKind::Version(v.clone())
            },
        ));
    }
    if let Some(v) = branch {
        selected.push(("branch", RefKind::Branch(v.clone())));
    }
    if let Some(v) = tag {
        selected.push(("tag", RefKind::Tag(v.clone())));
    }
    if let Some(v) = commit {
        selected.push(("commit", RefKind::Commit(v.clone())));
    }
    if selected.len() > 1 {
        let kinds = selected
            .iter()
            .map(|(k, _)| *k)
            .collect::<Vec<_>>()
            .join(", ");
        anyhow::bail!(
            "Multiple version selectors set: {kinds}. Please specify only one of version, branch, tag, or commit."
        );
    }
    let kind = selected.pop().map_or(RefKind::None, |(_, kind)| kind);
    let valid = match &kind {
        RefKind::Tag(name) => git2::Reference::is_valid_name(&format!("refs/tags/{name}")),
        RefKind::Branch(name) => git2::Reference::is_valid_name(&format!("refs/heads/{name}")),
        RefKind::Commit(id) => crate::git::valid_commit_prefix(id),
        RefKind::Version(version) | RefKind::VersionWithPrereleases(version) => {
            !version.trim().is_empty()
        }
        RefKind::None | RefKind::Latest => true,
    };
    anyhow::ensure!(valid, "Invalid revision selector");
    Ok(kind)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests_support::log::env_lock;
    use std::ffi::OsString;

    struct EnvGuard {
        vars: Vec<(&'static str, Option<OsString>)>,
    }

    impl EnvGuard {
        fn capture(keys: &[&'static str]) -> Self {
            let vars = keys
                .iter()
                .map(|&key| (key, std::env::var_os(key)))
                .collect();
            Self { vars }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            for (key, value) in &self.vars {
                match value {
                    Some(val) => unsafe { std::env::set_var(key, val.clone()) },
                    None => unsafe { std::env::remove_var(key) },
                }
            }
        }
    }

    #[test]
    fn repo_to_resolved_latest() {
        let s = PluginSource::Repo {
            repo: crate::models::PluginRepo {
                host: None,
                owner: "o".into(),
                repo: "r".into(),
            },
            version: Some("latest".into()),
            branch: None,
            tag: None,
            commit: None,
            include_prereleases: None,
        };
        let spec = PluginSpec {
            name: None,
            source: s,
        };
        let r = spec.to_resolved().unwrap();
        assert_eq!(r.source, "https://github.com/o/r");
        assert_eq!(r.ref_kind, RefKind::Latest);
    }

    #[test]
    fn url_without_scheme_normalizes() {
        let s = PluginSource::Url {
            url: "gitlab.com/o/r".into(),
            subdir: None,
            version: Some("v3".into()),
            branch: None,
            tag: None,
            commit: None,
            include_prereleases: None,
        };
        let spec = PluginSpec {
            name: None,
            source: s,
        };
        let r = spec.to_resolved().unwrap();
        assert_eq!(r.source, "https://gitlab.com/o/r");
        assert_eq!(r.ref_kind, RefKind::Version("v3".into()));
    }

    #[test]
    fn path_requires_absolute_or_tilde() {
        let s = PluginSource::Path {
            path: "relative/path".into(),
            local_id: None,
        };
        let spec = PluginSpec {
            name: None,
            source: s,
        };
        let err = spec.to_resolved().unwrap_err();
        assert!(err.to_string().contains("absolute"));
    }

    #[test]
    fn one_of_rule_enforced() {
        let s = PluginSource::Repo {
            repo: crate::models::PluginRepo {
                host: None,
                owner: "o".into(),
                repo: "r".into(),
            },
            version: Some("v1".into()),
            branch: None,
            tag: Some("v1.0.0".into()),
            commit: None,
            include_prereleases: None,
        };
        let spec = PluginSpec {
            name: None,
            source: s,
        };
        let err = spec.to_resolved().unwrap_err();
        assert!(err.to_string().contains("Multiple version selectors"));
    }

    #[test]
    fn get_name_prefers_explicit_name() {
        let spec = PluginSpec {
            name: Some("custom-name".into()),
            source: PluginSource::Repo {
                repo: crate::models::PluginRepo {
                    host: None,
                    owner: "o".into(),
                    repo: "r".into(),
                },
                version: None,
                branch: None,
                tag: None,
                commit: None,
                include_prereleases: None,
            },
        };
        assert_eq!(spec.get_name().unwrap(), "custom-name");
    }

    #[test]
    fn get_name_falls_back_to_repo_name() {
        let spec = PluginSpec {
            name: None,
            source: PluginSource::Repo {
                repo: crate::models::PluginRepo {
                    host: None,
                    owner: "o".into(),
                    repo: "r".into(),
                },
                version: None,
                branch: None,
                tag: None,
                commit: None,
                include_prereleases: None,
            },
        };
        assert_eq!(spec.get_name().unwrap(), "r");
    }

    #[test]
    fn expand_tilde_resolves_home_variants() {
        let _lock = env_lock().lock().unwrap();
        let _guard = EnvGuard::capture(&["HOME"]);
        let temp = tempfile::tempdir().unwrap();

        unsafe {
            std::env::set_var("HOME", temp.path());
        }

        let expanded = expand_tilde("~/plugins").unwrap();
        assert_eq!(
            expanded,
            temp.path().join("plugins").to_string_lossy().to_string()
        );

        let home = expand_tilde("~").unwrap();
        assert_eq!(home, temp.path().to_string_lossy().to_string());

        let unchanged = expand_tilde("/absolute/path").unwrap();
        assert_eq!(unchanged, "/absolute/path");
    }

    #[test]
    fn rejects_conflicting_plugin_entries_before_saving() {
        let text = "[[plugins]]\nrepo='owner/pkg'\n[[plugins]]\nrepo='owner/pkg'\nbranch='other'";
        assert!(parse_config(text).is_err());
        let config: Config = toml::from_str(text).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pez.toml");
        assert!(config.save(&path).is_err());
        assert!(!path.exists());
    }

    #[test]
    fn parse_config_rejects_unknown_top_level_field() {
        let content = r#"
plugins = []
unexpected = "value"
"#;
        let err = parse_config(content).unwrap_err();
        assert!(err.to_string().contains("unknown field `unexpected`"));
    }

    #[test]
    fn parse_config_rejects_selector_for_path_source() {
        let content = r#"
[[plugins]]
path = "~/my-plugin"
branch = "main"
"#;
        let err = parse_config(content).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("unknown field `branch`") || msg.contains("did not match any variant"),
            "{msg}"
        );
    }

    #[test]
    fn config_validate_rejects_relative_path() {
        let config = Config {
            plugins: Some(vec![PluginSpec {
                name: None,
                source: PluginSource::Path {
                    path: "relative/plugin".to_string(),
                    local_id: None,
                },
            }]),
        };
        let err = config.validate().unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("invalid plugins[0]") || msg.contains("path must be absolute"),
            "{msg}"
        );
    }
}
