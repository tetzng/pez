use regex::Regex;
use serde_derive::{Deserialize, Serialize};
use url::Url;

// Generic destination directory kinds for fish assets

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub(crate) enum TargetDir {
    #[serde(rename = "functions")]
    Functions,
    #[serde(rename = "completions")]
    Completions,
    #[serde(rename = "conf.d")]
    ConfD,
    #[serde(rename = "themes")]
    Themes,
}

impl TargetDir {
    pub(crate) fn as_str(&self) -> &str {
        match self {
            TargetDir::Functions => "functions",
            TargetDir::Completions => "completions",
            TargetDir::ConfD => "conf.d",
            TargetDir::Themes => "themes",
        }
    }
    pub(crate) fn all() -> Vec<Self> {
        vec![
            TargetDir::Functions,
            TargetDir::Completions,
            TargetDir::ConfD,
            TargetDir::Themes,
        ]
    }
}

impl std::str::FromStr for TargetDir {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "functions" => Ok(TargetDir::Functions),
            "completions" => Ok(TargetDir::Completions),
            "conf.d" => Ok(TargetDir::ConfD),
            "themes" => Ok(TargetDir::Themes),
            _ => Err(format!("Invalid target dir: {s}")),
        }
    }
}

// Core typed identifiers and inputs used across CLI and core logic

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(try_from = "String", into = "String")]
pub(crate) struct PluginRepo {
    pub host: Option<String>,
    pub owner: String,
    pub repo: String,
}

impl TryFrom<String> for PluginRepo {
    type Error = String;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

impl From<PluginRepo> for String {
    fn from(plugin_repo: PluginRepo) -> Self {
        plugin_repo.as_str()
    }
}

impl PluginRepo {
    pub fn new(host: Option<String>, owner: String, repo: String) -> Result<Self, String> {
        if owner.contains('/') && host.as_deref() != Some("gitlab.com") {
            return Err("Nested groups require a gitlab.com repository ID".to_owned());
        }
        for segment in owner.split('/') {
            let name = if host.as_deref() == Some("git.sr.ht") {
                segment.strip_prefix('~').unwrap_or(segment)
            } else {
                segment
            };
            validate_repo_segment(name)
                .map_err(|e| format!("Invalid owner segment '{segment}': {e}"))?;
        }
        validate_repo_segment(&repo).map_err(|e| format!("Invalid repo segment '{repo}': {e}"))?;
        if let Some(ref host_str) = host {
            validate_host_segment(host_str)
                .map_err(|e| format!("Invalid host segment '{host_str}': {e}"))?;
        }
        Ok(Self { host, owner, repo })
    }

    pub fn as_str(&self) -> String {
        match &self.host {
            Some(host) => format!("{}/{}/{}", host, self.owner, self.repo),
            None => format!("{}/{}", self.owner, self.repo),
        }
    }

    pub(crate) fn cache_path(&self) -> std::path::PathBuf {
        let id = self.as_str();
        match id.split_once("//") {
            Some((base, path)) => format!("{base}+{}", path.replace('/', "+")).into(),
            None => id.into(),
        }
    }

    pub(crate) fn with_subdirectory(mut self, path: &str) -> Result<Self, String> {
        for part in path.split('/') {
            validate_repo_segment(part).map_err(|_| "Invalid plugin subdirectory")?;
            if part.eq_ignore_ascii_case(".git") {
                return Err("Invalid plugin subdirectory".to_owned());
            }
        }
        self.repo.push_str("//");
        self.repo.push_str(path);
        Ok(self)
    }

    pub(crate) fn subdirectory(&self) -> Option<&str> {
        self.repo.split_once("//").map(|(_, path)| path)
    }

    pub(crate) fn asset_root(&self, root: &std::path::Path) -> anyhow::Result<std::path::PathBuf> {
        let Some(path) = self.subdirectory() else {
            return Ok(root.to_owned());
        };
        let dir = root.join(path);
        crate::utils::check_managed_path(root, &dir)?;
        anyhow::ensure!(dir.is_dir(), "Missing plugin subdirectory for {self}");
        Ok(dir)
    }

    pub fn owner_repo_path(&self) -> String {
        let repo = self
            .repo
            .split_once("//")
            .map_or(self.repo.as_str(), |(base, _)| base);
        format!("{}/{repo}", self.owner)
    }

    pub fn default_remote_source(&self) -> String {
        match &self.host {
            Some(host) => format!("https://{host}/{}", self.owner_repo_path()),
            None => format!("https://github.com/{}", self.owner_repo_path()),
        }
    }

    pub(crate) fn from_git_source(url: &str) -> anyhow::Result<Self> {
        if let Some(repo) = Self::from_remote_url(url) {
            return Ok(repo);
        }
        let mut parts = url.trim_end_matches('/').rsplit('/');
        let repo = parts.next().unwrap_or_default().trim_end_matches(".git");
        let owner = parts.next().unwrap_or("url");
        Self::new(None, owner.to_owned(), repo.to_owned()).map_err(|_| {
            anyhow::anyhow!("Cannot determine the owner and repository from the Git URL")
        })
    }

    pub fn from_remote_url(raw: &str) -> Option<Self> {
        parse_standard_url(raw)
            .or_else(|| parse_scp_like(raw))
            .and_then(|(host, owner, repo)| PluginRepo::new(host, owner, repo).ok())
    }
}

impl std::fmt::Display for PluginRepo {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

impl std::str::FromStr for PluginRepo {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s.trim().is_empty() {
            return Err("Plugin repo cannot be empty".to_string());
        }

        let (base, subdirectory) = s
            .split_once("//")
            .map_or((s, None), |(base, path)| (base, Some(path)));
        let parts: Vec<_> = base.split('/').collect();
        let repo = match parts.as_slice() {
            [owner, repo] => PluginRepo::new(None, (*owner).to_string(), (*repo).to_string()),
            [host, groups @ .., repo] => PluginRepo::new(
                Some((*host).to_string()),
                groups.join("/"),
                (*repo).to_string(),
            ),
            _ => Err("Expected <owner>/<repo> or <host>/<owner>/<repo>".to_owned()),
        }?;
        match subdirectory {
            Some(path) => repo.with_subdirectory(path),
            None => Ok(repo),
        }
    }
}

pub(crate) fn validate_repo_segment(segment: &str) -> Result<(), &'static str> {
    let re = Regex::new(r"^[a-zA-Z0-9_.-]+$").unwrap();
    if re.is_match(segment) && !segment.ends_with('.') {
        Ok(())
    } else {
        Err("must contain letters, digits, underscore, dot, or dash")
    }
}

pub(crate) fn validate_host_segment(segment: &str) -> Result<(), &'static str> {
    let re = Regex::new(r"^[a-zA-Z0-9.-]+$").unwrap();
    if re.is_match(segment) && !segment.starts_with('.') && !segment.ends_with('.') {
        Ok(())
    } else {
        Err("must contain letters, digits, dot, or dash without leading/trailing dots")
    }
}

pub(crate) fn check_remote_url(raw: &str) -> anyhow::Result<()> {
    let invalid = || anyhow::anyhow!("Use a Git URL without credentials, a query or a fragment");
    if raw.contains(['?', '#']) || raw.chars().any(char::is_control) {
        return Err(invalid());
    }
    if let Some(scp) = raw.strip_prefix("git@") {
        let (host, path) = scp.split_once(':').ok_or_else(invalid)?;
        if validate_host_segment(host).is_err() || path.is_empty() || path.contains('@') {
            return Err(invalid());
        }
        return Ok(());
    }
    if !raw.contains("://") {
        return Err(invalid());
    }
    let parsed = Url::parse(raw).map_err(|_| invalid())?;
    if parsed.password().is_some()
        || (!parsed.username().is_empty()
            && !(parsed.scheme() == "ssh" && parsed.username() == "git"))
    {
        return Err(invalid());
    }
    Ok(())
}

pub(crate) fn displayed_source(raw: &str) -> &str {
    if crate::git::is_local_source(raw) {
        return raw;
    }
    if (raw.contains("://") || raw.contains(['@', '?', '#'])) && check_remote_url(raw).is_err() {
        return "[redacted]";
    }
    raw
}

fn parse_standard_url(raw: &str) -> Option<(Option<String>, String, String)> {
    let parsed = Url::parse(raw).ok()?;
    if parsed.scheme() == "file" {
        return None;
    }
    let host_str = parsed.host_str().map(|s| s.to_string());
    let host = match host_str {
        Some(ref h) if h.eq_ignore_ascii_case("github.com") => None,
        other => other,
    };
    let mut segments: Vec<String> = parsed
        .path()
        .trim_start_matches('/')
        .split('/')
        .filter(|s| !s.is_empty())
        .map(|s| s.trim_end_matches(".git").to_string())
        .collect();
    if segments.len() < 2 {
        return None;
    }
    let repo = segments.pop()?;
    let owner = segments.pop()?;
    Some((host, owner, repo))
}

fn parse_scp_like(raw: &str) -> Option<(Option<String>, String, String)> {
    if raw.contains("://") {
        return None;
    }
    let (host_part, path_part) = raw.split_once(':')?;
    let host_str = host_part
        .strip_prefix("git@")
        .unwrap_or(host_part)
        .to_string();
    let host = if host_str.eq_ignore_ascii_case("github.com") {
        None
    } else {
        Some(host_str)
    };
    let path = path_part.trim_start_matches('/');
    let mut segments: Vec<String> = path
        .split('/')
        .filter(|s| !s.is_empty())
        .map(|s| s.trim_end_matches(".git").to_string())
        .collect();
    if segments.len() < 2 {
        return None;
    }
    let repo = segments.pop()?;
    let owner = segments.pop()?;
    Some((host, owner, repo))
}

/// A user-supplied install target that can be a repo, URL, or local path.
/// Supported examples:
/// - `owner/repo`
/// - `owner/repo@v3`
/// - `gitlab.com/owner/repo`
/// - `gitlab.com/owner/repo@branch:main`
/// - `https://example.com/owner/repo`
/// - `~/path/to/repo` or `./relative/path`
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(try_from = "String", into = "String")]
pub(crate) struct InstallTarget {
    pub(crate) raw: String,
}

impl TryFrom<String> for InstallTarget {
    type Error = String;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Ok(InstallTarget { raw: value })
    }
}

impl From<InstallTarget> for String {
    fn from(val: InstallTarget) -> Self {
        val.raw
    }
}

impl std::str::FromStr for InstallTarget {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(InstallTarget { raw: s.to_string() })
    }
}

/// Result of parsing an `InstallTarget` into concrete fields used by commands.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ResolvedInstallTarget {
    pub plugin_repo: PluginRepo,
    /// Repository base source (URL or local path, without @ref).
    pub source: String,
    /// Optional ref selection.
    pub ref_kind: crate::resolver::RefKind,
    /// Whether the source is a local filesystem path.
    pub is_local: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{PluginSource, PluginSpec};

    #[test]
    fn plugin_repo_parsing_variants() {
        struct Case {
            input: &'static str,
            expected_host: Option<&'static str>,
            expected_owner: &'static str,
            expected_repo: &'static str,
        }

        let cases = [
            Case {
                input: "owner/repo",
                expected_host: None,
                expected_owner: "owner",
                expected_repo: "repo",
            },
            Case {
                input: "gitlab.com/owner/repo",
                expected_host: Some("gitlab.com"),
                expected_owner: "owner",
                expected_repo: "repo",
            },
        ];

        for case in cases {
            let repo: PluginRepo = case.input.parse().expect("parse repo");
            assert_eq!(repo.host.as_deref(), case.expected_host);
            assert_eq!(repo.owner, case.expected_owner);
            assert_eq!(repo.repo, case.expected_repo);
        }

        struct RemoteCase {
            url: &'static str,
            expected_host: Option<&'static str>,
            expected_owner: &'static str,
            expected_repo: &'static str,
        }

        let remote_cases = [
            RemoteCase {
                url: "https://github.com/owner/repo",
                expected_host: None,
                expected_owner: "owner",
                expected_repo: "repo",
            },
            RemoteCase {
                url: "https://gitlab.com/owner/repo.git",
                expected_host: Some("gitlab.com"),
                expected_owner: "owner",
                expected_repo: "repo",
            },
            RemoteCase {
                url: "https://gitlab.com/group/subgroup/repo",
                expected_host: Some("gitlab.com"),
                expected_owner: "subgroup",
                expected_repo: "repo",
            },
            RemoteCase {
                url: "git@bitbucket.org:team/pkg.git",
                expected_host: Some("bitbucket.org"),
                expected_owner: "team",
                expected_repo: "pkg",
            },
            RemoteCase {
                url: "git@gitlab.com:group/subgroup/repo.git",
                expected_host: Some("gitlab.com"),
                expected_owner: "subgroup",
                expected_repo: "repo",
            },
        ];

        for case in remote_cases {
            let repo = PluginRepo::from_remote_url(case.url).expect("parse remote url");
            assert_eq!(repo.host.as_deref(), case.expected_host);
            assert_eq!(repo.owner, case.expected_owner);
            assert_eq!(repo.repo, case.expected_repo);
        }
    }

    #[test]
    fn install_target_resolves_host_metadata() {
        struct Case {
            raw: &'static str,
            expected_host: Option<&'static str>,
            expected_owner: &'static str,
            expected_repo: &'static str,
            expected_source: &'static str,
        }

        let cases = [
            Case {
                raw: "owner/repo",
                expected_host: None,
                expected_owner: "owner",
                expected_repo: "repo",
                expected_source: "https://github.com/owner/repo",
            },
            Case {
                raw: "gitlab.com/owner/repo",
                expected_host: Some("gitlab.com"),
                expected_owner: "owner",
                expected_repo: "repo",
                expected_source: "https://gitlab.com/owner/repo",
            },
            Case {
                raw: "https://gitlab.com/owner/repo.git",
                expected_host: Some("gitlab.com"),
                expected_owner: "owner",
                expected_repo: "repo",
                expected_source: "https://gitlab.com/owner/repo.git",
            },
            Case {
                raw: "git@bitbucket.org:team/pkg.git",
                expected_host: Some("bitbucket.org"),
                expected_owner: "team",
                expected_repo: "pkg",
                expected_source: "git@bitbucket.org:team/pkg.git",
            },
        ];

        for case in cases {
            let resolved = crate::models::InstallTarget::from_raw(case.raw)
                .resolve()
                .expect("resolve target");
            assert_eq!(resolved.plugin_repo.host.as_deref(), case.expected_host);
            assert_eq!(resolved.plugin_repo.owner, case.expected_owner);
            assert_eq!(resolved.plugin_repo.repo, case.expected_repo);
            assert_eq!(resolved.source, case.expected_source);
        }
    }

    #[test]
    fn plugin_spec_from_resolved_preserves_host_metadata() {
        struct Case {
            raw: &'static str,
            expected_host: Option<&'static str>,
            expected_owner: &'static str,
            expected_repo: &'static str,
            expect_repo_source: bool,
        }

        let cases = [
            Case {
                raw: "owner/repo",
                expected_host: None,
                expected_owner: "owner",
                expected_repo: "repo",
                expect_repo_source: true,
            },
            Case {
                raw: "gitlab.com/owner/repo",
                expected_host: Some("gitlab.com"),
                expected_owner: "owner",
                expected_repo: "repo",
                expect_repo_source: true,
            },
            Case {
                raw: "https://gitlab.com/owner/repo.git",
                expected_host: Some("gitlab.com"),
                expected_owner: "owner",
                expected_repo: "repo",
                expect_repo_source: false,
            },
            Case {
                raw: "git@bitbucket.org:team/pkg.git",
                expected_host: Some("bitbucket.org"),
                expected_owner: "team",
                expected_repo: "pkg",
                expect_repo_source: false,
            },
        ];

        for case in cases {
            let resolved = crate::models::InstallTarget::from_raw(case.raw)
                .resolve()
                .expect("resolve target");
            let spec = PluginSpec::from_resolved(&resolved);
            match spec.source {
                PluginSource::Repo { repo, .. } => {
                    assert!(
                        case.expect_repo_source,
                        "expected Repo source for {}",
                        case.raw
                    );
                    assert_eq!(repo.host.as_deref(), case.expected_host);
                    assert_eq!(repo.owner, case.expected_owner);
                    assert_eq!(repo.repo, case.expected_repo);
                }
                PluginSource::Url { url, .. } => {
                    assert!(
                        !case.expect_repo_source,
                        "expected Url source for {}",
                        case.raw
                    );
                    assert_eq!(url, resolved.source);
                }
                other => panic!("unexpected source variant for {}: {other:?}", case.raw),
            }
        }
    }

    #[test]
    fn target_dir_parsing_accepts_all_variants() {
        let cases = [
            ("functions", TargetDir::Functions),
            ("completions", TargetDir::Completions),
            ("conf.d", TargetDir::ConfD),
            ("themes", TargetDir::Themes),
        ];

        for (raw, expected) in cases {
            let parsed: TargetDir = raw.parse().expect("parse target dir");
            assert_eq!(parsed, expected);
        }

        let invalid = "not-a-dir";
        assert!(invalid.parse::<TargetDir>().is_err());
    }

    #[test]
    fn plugin_repo_validation_rejects_invalid_segments() {
        let bad_owner = PluginRepo::new(None, "owner!".to_string(), "repo".to_string());
        assert!(bad_owner.is_err());

        let bad_repo = PluginRepo::new(None, "owner".to_string(), "repo.".to_string());
        assert!(bad_repo.is_err());

        let bad_host_leading = PluginRepo::new(
            Some(".github.com".to_string()),
            "owner".to_string(),
            "repo".to_string(),
        );
        assert!(bad_host_leading.is_err());

        let bad_host_trailing = PluginRepo::new(
            Some("github.com.".to_string()),
            "owner".to_string(),
            "repo".to_string(),
        );
        assert!(bad_host_trailing.is_err());
    }

    #[test]
    fn parse_standard_url_requires_owner_and_repo() {
        let missing_repo = PluginRepo::from_remote_url("https://github.com/owner");
        assert!(missing_repo.is_none());

        let file_scheme = PluginRepo::from_remote_url("file:///tmp/owner/repo");
        assert!(file_scheme.is_none());
    }

    #[test]
    fn parse_scp_like_requires_owner_and_repo() {
        let missing_repo = PluginRepo::from_remote_url("git@github.com:owner");
        assert!(missing_repo.is_none());

        let http_like = PluginRepo::from_remote_url("https://github.com/owner/repo");
        assert!(http_like.is_some());
    }

    #[test]
    fn install_target_round_trip_preserves_raw() {
        let target = InstallTarget {
            raw: "owner/repo".to_string(),
        };
        let raw: String = target.into();
        assert_eq!(raw, "owner/repo");
    }
}
