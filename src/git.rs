pub(crate) mod deadline;

use crate::resolver::Selection;
use anyhow::Context;
use git2::{Cred, FetchOptions, RemoteCallbacks};
use std::path;
#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};

#[cfg(test)]
static CALLBACKS_CONFIGURED: AtomicUsize = AtomicUsize::new(0);
#[cfg(test)]
static FETCH_OPTIONS_CONFIGURED: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn retry_limit() -> anyhow::Result<u8> {
    match std::env::var("PEZ_GIT_RETRIES") {
        Err(std::env::VarError::NotPresent) => Some(1),
        Ok(raw) => raw.parse::<u8>().ok().filter(|n| *n <= 5),
        Err(_) => None,
    }
    .context("PEZ_GIT_RETRIES must be a whole number from 0 to 5")
}

fn transient(error: &git2::Error) -> bool {
    use git2::{ErrorClass, ErrorCode};
    error.code() == ErrorCode::Timeout
        || (error.code() == ErrorCode::Eof
            && matches!(
                error.class(),
                ErrorClass::Net | ErrorClass::Http | ErrorClass::Ssl | ErrorClass::Ssh
            ))
}

fn retry_transfer<T>(
    limit: u8,
    mut transfer: impl FnMut() -> Result<T, git2::Error>,
) -> Result<T, git2::Error> {
    let mut result = transfer();
    for retry in 0..limit {
        match &result {
            Err(err) if transient(err) => {
                let delay = std::time::Duration::from_millis(100 << retry);
                tracing::warn!(
                    "Git transfer interrupted. Retrying {}/{} in {} ms.",
                    retry + 1,
                    limit,
                    delay.as_millis()
                );
                std::thread::sleep(delay);
                result = transfer();
            }
            _ => break,
        }
    }
    result
}

pub(crate) fn clone_repository(
    repo_url: &str,
    target_path: &path::Path,
) -> anyhow::Result<git2::Repository> {
    if repo_url.contains("://") || repo_url.starts_with("git@") {
        crate::models::check_remote_url(repo_url)?;
    }
    let mirror = deadline::download(repo_url)?;
    let source = mirror.as_ref().map_or(repo_url, |m| m.url.as_str());
    let repo = retry_transfer(retry_limit()?, || {
        let mut options = git2::build::RepoBuilder::new();
        options.fetch_options(setup_fetch_options(setup_remote_callbacks()));
        options.clone(source, target_path)
    })?;
    if mirror.is_some() {
        repo.remote_set_url("origin", repo_url)?;
    }
    Ok(repo)
}

fn setup_remote_callbacks() -> RemoteCallbacks<'static> {
    let mut callbacks = RemoteCallbacks::new();
    // Use libgit2's default credential negotiation which covers HTTPS, SSH agent,
    // and other common flows. This matches the behavior used in clone_repository.
    callbacks.credentials(|_, _, _| Cred::default());
    #[cfg(test)]
    CALLBACKS_CONFIGURED.fetch_add(1, Ordering::SeqCst);
    callbacks
}

fn setup_fetch_options(callbacks: RemoteCallbacks<'static>) -> FetchOptions<'static> {
    let mut fetch_options = FetchOptions::new();
    fetch_options.remote_callbacks(callbacks);
    // Download all tags to support @tag checkouts.
    fetch_options.download_tags(git2::AutotagOption::All);
    #[cfg(test)]
    FETCH_OPTIONS_CONFIGURED.fetch_add(1, Ordering::SeqCst);
    fetch_options
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde_derive::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CacheStatus {
    Local,
    Ready,
    Missing,
    OriginMismatch,
    RevisionMismatch,
    Invalid,
    Unsafe,
}

impl CacheStatus {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Ready => "ready",
            Self::Missing => "missing",
            Self::OriginMismatch => "origin mismatch",
            Self::RevisionMismatch => "revision mismatch",
            Self::Invalid => "invalid",
            Self::Unsafe => "unsafe",
        }
    }
}

pub(crate) fn cache_status(root: &path::Path, plugin: &crate::lock_file::Plugin) -> CacheStatus {
    match locked_checkout(root, plugin) {
        Ok(_) => CacheStatus::Ready,
        Err(status) => status,
    }
}

pub(crate) fn locked_checkout(
    root: &path::Path,
    plugin: &crate::lock_file::Plugin,
) -> Result<git2::Repository, CacheStatus> {
    let repo = open_cache(root, plugin)?;
    let commit = get_latest_commit_sha(&repo).map_err(|_| CacheStatus::Invalid)?;
    if !commit.eq_ignore_ascii_case(&plugin.commit_sha) {
        return Err(CacheStatus::RevisionMismatch);
    }
    Ok(repo)
}

pub(crate) fn open_cache(
    root: &path::Path,
    plugin: &crate::lock_file::Plugin,
) -> Result<git2::Repository, CacheStatus> {
    if is_local_source(&plugin.source) {
        return Err(CacheStatus::Local);
    }
    let path = root.join(plugin.repo.as_str());
    crate::utils::check_managed_path(root, &path).map_err(|_| CacheStatus::Unsafe)?;
    if !path.try_exists().map_err(|_| CacheStatus::Invalid)? {
        return Err(CacheStatus::Missing);
    }
    let metadata = path.join(".git");
    if metadata.is_symlink() || metadata.is_file() {
        return Err(CacheStatus::Unsafe);
    }
    let repo = git2::Repository::open(&path).map_err(|_| CacheStatus::Invalid)?;
    let workdir = repo.workdir().ok_or(CacheStatus::Invalid)?;
    if workdir.canonicalize().map_err(|_| CacheStatus::Invalid)?
        != path.canonicalize().map_err(|_| CacheStatus::Invalid)?
    {
        return Err(CacheStatus::Invalid);
    }
    if repo
        .find_remote("origin")
        .map_err(|_| CacheStatus::Invalid)?
        .url()
        .map_err(|_| CacheStatus::Invalid)?
        != plugin.source
    {
        return Err(CacheStatus::OriginMismatch);
    }
    Ok(repo)
}

pub(crate) fn get_latest_commit_sha(repo: &git2::Repository) -> Result<String, git2::Error> {
    let commit = repo.head()?.peel_to_commit()?;

    Ok(commit.id().to_string())
}

pub(crate) fn checkout_detached(repo: &git2::Repository, oid: git2::Oid) -> anyhow::Result<()> {
    repo.set_head_detached(oid)?;
    if repo.is_bare() {
        return Ok(());
    }
    let mut checkout = git2::build::CheckoutBuilder::new();
    checkout.force();
    repo.checkout_head(Some(&mut checkout))?;
    Ok(())
}

pub(crate) fn checkout_commit(repo: &git2::Repository, commit: &str) -> anyhow::Result<()> {
    let oid = git2::Oid::from_str(commit)?;
    checkout_detached(repo, oid)
}

/// Rough heuristic: a source is a local path if it starts with '/', './', '../', or '~'.
pub(crate) fn is_local_source(source: &str) -> bool {
    source.starts_with('/')
        || source.starts_with("./")
        || source.starts_with("../")
        || source.starts_with('~')
}

#[derive(Debug)]
pub(crate) struct MissingRef(String);

impl std::fmt::Display for MissingRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

struct RefSet<'a> {
    repo: &'a git2::Repository,
    branches: &'static str,
    tags: &'static str,
}

impl RefSet<'_> {
    fn lookup(&self, prefix: &str, name: &str) -> anyhow::Result<Option<String>> {
        let path = format!("{prefix}{name}");
        match self.repo.find_reference(&path) {
            Ok(reference) if reference.target().is_some() => {
                Ok(Some(reference.peel_to_commit()?.id().to_string()))
            }
            Ok(_) => Ok(None),
            Err(e) if e.code() == git2::ErrorCode::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn branch(&self, name: &str) -> anyhow::Result<String> {
        self.lookup(self.branches, name)?
            .with_context(|| MissingRef(format!("Branch not found: {name}")))
    }

    fn tag(&self, name: &str) -> anyhow::Result<String> {
        self.lookup(self.tags, name)?
            .with_context(|| MissingRef(format!("Tag not found: {name}")))
    }

    fn version(&self, version: &str, include_prereleases: bool) -> anyhow::Result<String> {
        if let Some(commit) = self.lookup(self.branches, version)? {
            if self
                .repo
                .find_reference(&format!("{}{version}", self.tags))
                .is_ok()
            {
                tracing::warn!(
                    "{version:?} is both a branch and a tag. pez is using the branch. Set branch or tag explicitly in pez.toml."
                );
            }
            return Ok(commit);
        }
        let mut tags = Vec::new();
        for reference in self.repo.references_glob(&format!("{}*", self.tags))? {
            if let Some(name) = reference?.name()?.strip_prefix(self.tags) {
                tags.push(name.to_owned());
            }
        }
        let name =
            pick_tag_for_version(&tags, version, include_prereleases)?.with_context(|| {
                MissingRef(format!("No matching branch or tag for version: {version}"))
            })?;
        self.tag(&name)
    }

    fn resolve(
        &self,
        selection: &Selection,
        default_head: impl FnOnce() -> anyhow::Result<String>,
    ) -> anyhow::Result<String> {
        match selection {
            Selection::DefaultHead | Selection::Latest => default_head(),
            Selection::Branch(name) => self.branch(name),
            Selection::Tag(name) => self.tag(name),
            Selection::Version(v) if v == "latest" => default_head(),
            Selection::Version(v) => self.version(v, false),
            Selection::VersionWithPrereleases(v) => self.version(v, true),
            Selection::Commit(sha) => commit_id(self.repo, sha),
        }
    }
}

pub(crate) fn valid_commit_prefix(sha: &str) -> bool {
    (7..=64).contains(&sha.len()) && sha.bytes().all(|b| b.is_ascii_hexdigit())
}

fn commit_id(repo: &git2::Repository, sha: &str) -> anyhow::Result<String> {
    if !valid_commit_prefix(sha) {
        anyhow::bail!("Expected a hexadecimal commit ID with at least seven digits");
    }
    let commit = repo.find_commit_by_prefix(sha).map_err(|err| {
        let message = format!("Failed to resolve commit '{sha}'");
        if err.code() == git2::ErrorCode::NotFound {
            anyhow::Error::new(err).context(MissingRef(message))
        } else {
            anyhow::Error::new(err).context(message)
        }
    })?;
    Ok(commit.id().to_string())
}

pub(crate) fn resolve_after_clone(
    repo: &git2::Repository,
    selection: &Selection,
) -> anyhow::Result<String> {
    let refs = RefSet {
        repo,
        branches: "refs/remotes/origin/",
        tags: "refs/tags/",
    };
    refs.resolve(selection, || Ok(get_latest_commit_sha(repo)?))
}

pub(crate) fn resolve_selection(
    repo: &git2::Repository,
    selection: &Selection,
) -> anyhow::Result<String> {
    if let Selection::Commit(sha) = selection
        && let Ok(id) = commit_id(repo, sha)
        && id.eq_ignore_ascii_case(sha)
    {
        return Ok(id);
    }
    let origin = repo.find_remote("origin")?;
    let url = origin.url()?;
    if url.contains("://") || url.starts_with("git@") {
        crate::models::check_remote_url(url)?;
    }
    let mirror = deadline::download(url)?;
    let remote = retry_transfer(retry_limit()?, || {
        let mut remote = match &mirror {
            Some(m) => repo.remote_anonymous(m.url.as_str())?,
            None => {
                let remote = repo.find_remote("origin")?;
                if remote.url()? != url {
                    return Err(git2::Error::from_str("Git origin changed before fetch"));
                }
                remote
            }
        };
        let mut options = FetchOptions::new();
        options
            .remote_callbacks(setup_remote_callbacks())
            .prune(git2::FetchPrune::On)
            .download_tags(git2::AutotagOption::None);
        remote.fetch(
            &[
                "+refs/heads/*:refs/pez/heads/*",
                "+refs/tags/*:refs/pez/tags/*",
            ],
            Some(&mut options),
            None,
        )?;
        Ok(remote)
    })?;
    let refs = RefSet {
        repo,
        branches: "refs/pez/heads/",
        tags: "refs/pez/tags/",
    };
    refs.resolve(selection, || {
        let default = remote.default_branch()?;
        let branch = default
            .as_str()?
            .strip_prefix("refs/heads/")
            .context("Remote HEAD does not name a branch")?;
        refs.branch(branch)
    })
}

fn pick_tag_for_version(
    tags: &[String],
    v: &str,
    include_prereleases: bool,
) -> anyhow::Result<Option<String>> {
    use semver::Version;
    let v_trim = v.strip_prefix('v').unwrap_or(v);
    if let Ok(exact) = Version::parse(v_trim) {
        return Ok(tags
            .iter()
            .find(|name| name.as_str() == v)
            .or_else(|| {
                tags.iter().find(|name| {
                    Version::parse(name.strip_prefix('v').unwrap_or(name))
                        .as_ref()
                        .ok()
                        == Some(&exact)
                })
            })
            .cloned());
    }
    let prefix = crate::resolver::version_prefix(v);
    if let Some((major, minor)) = prefix {
        let best = tags
            .iter()
            .filter_map(|name| {
                let version = Version::parse(name.strip_prefix('v').unwrap_or(name)).ok()?;
                (version.major == major
                    && minor.is_none_or(|n| n == version.minor)
                    && (include_prereleases || version.pre.is_empty()))
                .then_some((version, name))
            })
            .max();
        if let Some((_, name)) = best {
            return Ok(Some(name.clone()));
        }
    }
    if tags.iter().any(|t| t == v) {
        tracing::debug!(version = %v, tag = %v, "Matched non-semver exact tag");
        return Ok(Some(v.to_string()));
    }
    let mut candidates: Vec<(Vec<u64>, String)> = Vec::new();
    let dotted = format!("{v}.");
    let with_v = format!("v{v}.");
    for t in tags {
        if let Some(rest) = t.strip_prefix(&dotted).or_else(|| t.strip_prefix(&with_v)) {
            if prefix.is_some() && !rest.split('.').all(|n| n.parse::<u64>().is_ok()) {
                continue;
            }
            let nums = rest
                .split('.')
                .map(|s| s.parse::<u64>().unwrap_or(0))
                .collect();
            candidates.push((nums, t.clone()));
        }
    }
    if !candidates.is_empty() {
        candidates.sort_by(|a, b| a.0.cmp(&b.0));
        let tag = candidates.last().map(|(_, tag)| tag.clone());
        if let Some(ref t) = tag {
            tracing::debug!(version = %v, tag = %t, "Selected highest non-semver dotted suffix tag");
        }
        return Ok(tag);
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;
    use tempfile::tempdir;

    #[test]
    fn retries_only_transient_transfers_within_the_limit() {
        use git2::ErrorClass::{Http, Net, Odb};
        use git2::ErrorCode::{Auth, Certificate, Eof, NotFound, Timeout};
        for (code, class, limit, expected) in [
            (Timeout, Net, 0, 1),
            (Timeout, Net, 2, 3),
            (Eof, Http, 1, 2),
            (Eof, Odb, 2, 1),
            (Auth, Net, 2, 1),
            (Certificate, Net, 2, 1),
            (NotFound, Net, 2, 1),
        ] {
            let mut attempts = 0;
            let result = retry_transfer(limit, || {
                attempts += 1;
                Err::<(), _>(git2::Error::new(code, class, "test"))
            });
            assert_eq!(result.unwrap_err().code(), code);
            assert_eq!(attempts, expected);
        }
        let mut attempts = 0;
        let result = retry_transfer(2, || {
            attempts += 1;
            if attempts == 1 {
                Err(git2::Error::new(Timeout, git2::ErrorClass::Net, "test"))
            } else {
                Ok(42)
            }
        });
        assert_eq!(result.unwrap(), 42);
        assert_eq!(attempts, 2);

        let mut errors = [Timeout, Auth].into_iter();
        let error = retry_transfer(3, || {
            Err::<(), _>(git2::Error::new(errors.next().unwrap(), Net, "test"))
        })
        .unwrap_err();
        assert_eq!(error.code(), Auth);
    }

    #[test]
    fn libgit2_is_built_with_https_support() {
        let version = git2::Version::get();
        assert!(
            version.https(),
            "libgit2 must be built with HTTPS support: {version:?}"
        );
    }

    fn init_repo_with_commit(path: &Path) -> (git2::Repository, git2::Oid) {
        let repo = git2::Repository::init(path).unwrap();
        let mut cfg = repo.config().unwrap();
        cfg.set_str("user.name", "tester").unwrap();
        cfg.set_str("user.email", "tester@example.com").unwrap();

        fs::create_dir_all(path).unwrap();
        fs::write(path.join("README.md"), "hello").unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(Path::new("README.md")).unwrap();
        let tree_oid = index.write_tree().unwrap();
        let commit_oid = {
            let tree = repo.find_tree(tree_oid).unwrap();
            let sig = repo.signature().unwrap();
            repo.commit(Some("HEAD"), &sig, &sig, "init", &tree, &[])
                .unwrap()
        };
        (repo, commit_oid)
    }

    fn commit_file(repo: &git2::Repository, rel_path: &Path, message: &str) -> git2::Oid {
        let mut index = repo.index().unwrap();
        index.add_path(rel_path).unwrap();
        index.write().unwrap();
        let tree_id = index.write_tree().unwrap();
        let tree = repo.find_tree(tree_id).unwrap();
        let sig = git2::Signature::now("tester", "tester@example.com").unwrap();
        let parent = repo
            .head()
            .ok()
            .and_then(|head| head.target())
            .and_then(|oid| repo.find_commit(oid).ok());
        match parent {
            Some(ref parent) => repo
                .commit(Some("HEAD"), &sig, &sig, message, &tree, &[parent])
                .unwrap(),
            None => repo
                .commit(Some("HEAD"), &sig, &sig, message, &tree, &[])
                .unwrap(),
        }
    }

    #[test]
    fn setup_remote_callbacks_configures_credentials() {
        CALLBACKS_CONFIGURED.store(0, Ordering::SeqCst);
        let _ = setup_remote_callbacks();
        assert!(CALLBACKS_CONFIGURED.load(Ordering::SeqCst) > 0);
    }

    #[test]
    fn setup_fetch_options_configures_download_tags() {
        FETCH_OPTIONS_CONFIGURED.store(0, Ordering::SeqCst);
        let cb = setup_remote_callbacks();
        let _ = setup_fetch_options(cb);
        assert!(FETCH_OPTIONS_CONFIGURED.load(Ordering::SeqCst) > 0);
    }

    #[test]
    fn get_latest_commit_sha_returns_head_commit() {
        let tmp = tempdir().unwrap();
        let (repo, commit_oid) = init_repo_with_commit(tmp.path());
        let sha = get_latest_commit_sha(&repo).unwrap();
        assert_eq!(sha, commit_oid.to_string());
    }

    #[test]
    fn explicit_commits_accept_ids_but_never_expressions() {
        let tmp = tempdir().unwrap();
        let (repo, oid) = init_repo_with_commit(tmp.path());
        let sha = oid.to_string();
        let resolve = |value: &str| resolve_after_clone(&repo, &Selection::Commit(value.into()));
        for id in [&sha[..7], &sha] {
            assert_eq!(resolve(id).unwrap(), sha);
        }
        for value in ["HEAD", "HEAD^{commit}", &sha[..6], &format!("{sha}0")] {
            assert!(resolve(value).is_err(), "{value}");
        }
    }

    #[test]
    fn checkout_commit_updates_worktree() {
        let tmp = tempdir().unwrap();
        let repo = git2::Repository::init(tmp.path()).unwrap();
        let mut cfg = repo.config().unwrap();
        cfg.set_str("user.name", "tester").unwrap();
        cfg.set_str("user.email", "tester@example.com").unwrap();

        let file_path = tmp.path().join("README.md");
        std::fs::write(&file_path, "one").unwrap();
        let first = commit_file(&repo, Path::new("README.md"), "first");

        std::fs::write(&file_path, "two").unwrap();
        let second = commit_file(&repo, Path::new("README.md"), "second");

        let head_oid = repo.head().unwrap().target().unwrap();
        assert_eq!(head_oid, second);

        checkout_commit(&repo, &first.to_string()).unwrap();

        let contents = std::fs::read_to_string(&file_path).unwrap();
        assert_eq!(contents, "one");

        let head = repo.head().unwrap();
        assert_eq!(head.target().unwrap(), first);
        assert!(repo.head_detached().unwrap());
    }

    #[test]
    fn is_local_source_recognizes_prefixes() {
        assert!(is_local_source("/abs/path"));
        assert!(is_local_source("./rel/path"));
        assert!(is_local_source("../rel/path"));
        assert!(is_local_source("~/rel/path"));
        assert!(!is_local_source("https://github.com/o/r"));
    }

    #[test]
    fn pick_tag_for_version_semver_prefix() {
        let tags = vec![
            "v1.0.0".to_string(),
            "v1.2.0".to_string(),
            "v1.2.1".to_string(),
            "v2.0.0".to_string(),
            "v1.3.0-beta1".to_string(),
        ];
        let sel = pick_tag_for_version(&tags, "v1", false).unwrap().unwrap();
        assert_eq!(sel, "v1.2.1");
        let exact = pick_tag_for_version(&tags, "v2.0.0", false)
            .unwrap()
            .unwrap();
        assert_eq!(exact, "v2.0.0");
    }

    #[test]
    fn pick_tag_for_version_dotted_non_semver_prefix() {
        let tags = vec![
            "1.2.1".to_string(),
            "1.3.0".to_string(),
            "v1.4.5".to_string(),
            "2.0.0".to_string(),
        ];
        let sel = pick_tag_for_version(&tags, "1", false).unwrap().unwrap();
        assert_eq!(sel, "v1.4.5");
    }

    #[test]
    fn pick_tag_for_version_prefers_exact_semver_match() {
        let tags = vec!["1.2.3".to_string(), "1.2.4".to_string()];
        let sel = pick_tag_for_version(&tags, "1.2.3", false)
            .unwrap()
            .unwrap();
        assert_eq!(sel, "1.2.3");
    }

    #[test]
    fn pick_tag_for_version_respects_minor_prefix() {
        let tags = vec![
            "1.1.9".to_string(),
            "1.2.3".to_string(),
            "1.3.0".to_string(),
        ];
        let sel = pick_tag_for_version(&tags, "1.2", false).unwrap().unwrap();
        assert_eq!(sel, "1.2.3");
    }

    #[test]
    fn version_prefix_prefers_a_final_release_and_keeps_dotted_tag_support() {
        let tags = vec!["v1.2.0-rc.1".into(), "1.2.0".into(), "v2.0.0-alpha".into()];
        assert_eq!(
            pick_tag_for_version(&tags, "v1", true).unwrap().as_deref(),
            Some("1.2.0")
        );
        assert_eq!(pick_tag_for_version(&tags, "2", false).unwrap(), None);
        let partial = vec![
            "v1.2".into(),
            "v1.3-rc".into(),
            "release.2".into(),
            "release.10".into(),
        ];
        assert_eq!(
            pick_tag_for_version(&partial, "1", false)
                .unwrap()
                .as_deref(),
            Some("v1.2")
        );
        assert_eq!(
            pick_tag_for_version(&partial, "release", false)
                .unwrap()
                .as_deref(),
            Some("release.10")
        );
    }

    #[test]
    fn pick_tag_for_version_missing_non_semver_returns_none() {
        let tags = vec!["alpha".to_string(), "beta".to_string()];
        let sel = pick_tag_for_version(&tags, "release", false).unwrap();
        assert!(sel.is_none());
    }

    #[test]
    fn version_prefix_only_selects_prereleases_when_requested() {
        let tags = vec!["1.2.0-beta".to_string(), "1.3.0-rc1".to_string()];
        assert_eq!(pick_tag_for_version(&tags, "1", false).unwrap(), None);
        assert_eq!(
            pick_tag_for_version(&tags, "1", true).unwrap().as_deref(),
            Some("1.3.0-rc1")
        );
        assert_eq!(
            pick_tag_for_version(&tags, "v1.2.0-beta", false)
                .unwrap()
                .as_deref(),
            Some("1.2.0-beta")
        );
    }

    #[test]
    fn ignores_deleted_remote_refs_and_preserves_local_tags() {
        let tmp = tempdir().unwrap();
        let source = tmp.path().join("source");
        let (origin, oid) = init_repo_with_commit(&source);
        origin
            .branch("retired", &origin.find_commit(oid).unwrap(), false)
            .unwrap();
        origin
            .tag_lightweight("v1.0.0", &origin.find_object(oid, None).unwrap(), false)
            .unwrap();
        let repo = clone_repository(source.to_str().unwrap(), &tmp.path().join("cache")).unwrap();
        repo.config()
            .unwrap()
            .set_bool("remote.origin.prune", false)
            .unwrap();
        assert_eq!(repo.refname_to_id("refs/tags/v1.0.0").unwrap(), oid);
        let selectors = [
            Selection::Branch("retired".into()),
            Selection::Tag("v1.0.0".into()),
            Selection::Version("v1".into()),
        ];
        for sel in &selectors {
            assert_eq!(resolve_selection(&repo, sel).unwrap(), oid.to_string());
        }
        origin
            .find_branch("retired", git2::BranchType::Local)
            .unwrap()
            .delete()
            .unwrap();
        origin.tag_delete("v1.0.0").unwrap();
        for sel in &selectors {
            assert!(resolve_selection(&repo, sel).is_err(), "{sel:?}");
        }
        assert_eq!(repo.refname_to_id("refs/tags/v1.0.0").unwrap(), oid);
    }

    #[test]
    fn a_missing_patch_never_selects_another_patch() {
        let tags = vec!["v1.2.4".to_string()];
        assert_eq!(pick_tag_for_version(&tags, "v1.2.3", false).unwrap(), None);
        assert_eq!(
            pick_tag_for_version(&tags, "v1.2", false)
                .unwrap()
                .as_deref(),
            Some("v1.2.4")
        );
    }

    #[test]
    fn a_single_fetch_includes_new_tag_only_commits() {
        let tmp = tempdir().unwrap();
        let origin_path = tmp.path().join("origin.git");
        let workdir_path = tmp.path().join("work");
        let clone_path = tmp.path().join("clone");

        let origin = git2::Repository::init_bare(&origin_path).unwrap();
        let (work, _commit_oid) = init_repo_with_commit(&workdir_path);

        work.remote("origin", origin_path.to_str().unwrap())
            .unwrap();
        let head_ref = work.head().unwrap().name().unwrap().to_string();
        let refspec = format!("{head_ref}:{head_ref}");
        {
            let mut remote = work.find_remote("origin").unwrap();
            remote
                .connect(git2::Direction::Push)
                .and_then(|_| remote.push(&[refspec.as_str()], None))
                .unwrap();
        }
        origin.set_head(&head_ref).unwrap();

        let clone = clone_repository(origin_path.to_str().unwrap(), &clone_path).unwrap();

        // Create a new commit and tag it locally, then push only the tag.
        fs::write(workdir_path.join("TAG.txt"), "tagged").unwrap();
        let mut index = work.index().unwrap();
        index.add_path(Path::new("TAG.txt")).unwrap();
        let tree_oid = index.write_tree().unwrap();
        let tree = work.find_tree(tree_oid).unwrap();
        let sig = work.signature().unwrap();
        let parent = work.head().unwrap().peel_to_commit().unwrap();
        let tag_commit = work
            .commit(Some("HEAD"), &sig, &sig, "tag commit", &tree, &[&parent])
            .unwrap();
        let obj = work.find_object(tag_commit, None).unwrap();
        work.tag_lightweight("orphan", &obj, false).unwrap();
        {
            let mut remote = work.find_remote("origin").unwrap();
            remote
                .connect(git2::Direction::Push)
                .and_then(|_| remote.push(&["refs/tags/orphan:refs/tags/orphan"], None))
                .unwrap();
        }

        let target = resolve_selection(&clone, &Selection::Version("orphan".into())).unwrap();
        assert_eq!(target, tag_commit.to_string());
        origin
            .reference("refs/heads/current", tag_commit, true, "change default")
            .unwrap();
        origin.set_head("refs/heads/current").unwrap();
        assert_eq!(
            resolve_selection(&clone, &Selection::Latest).unwrap(),
            target
        );
        let sig = work.signature().unwrap();
        origin
            .tag(
                "annotated",
                &origin.find_object(tag_commit, None).unwrap(),
                &sig,
                "test",
                false,
            )
            .unwrap();
        assert_eq!(
            resolve_selection(&clone, &Selection::Tag("annotated".into())).unwrap(),
            target
        );
    }

    #[test]
    fn resolve_fresh_clone_without_a_second_connection() {
        use std::fs;
        use tempfile::tempdir;

        // Setup temporary directories
        let tmp = tempdir().unwrap();
        let origin_path = tmp.path().join("origin.git");
        let workdir_path = tmp.path().join("work");
        let clone_path = tmp.path().join("clone");

        // Initialize bare origin and a working repo
        let origin = git2::Repository::init_bare(&origin_path).unwrap();
        let work = git2::Repository::init(&workdir_path).unwrap();

        // Configure identity for committing
        {
            let mut cfg = work.config().unwrap();
            cfg.set_str("user.name", "tester").unwrap();
            cfg.set_str("user.email", "tester@example.com").unwrap();
        }

        // Create initial commit on main
        fs::create_dir_all(&workdir_path).unwrap();
        fs::write(workdir_path.join("README.md"), "hello").unwrap();

        let mut index = work.index().unwrap();
        index.add_path(std::path::Path::new("README.md")).unwrap();
        let tree_oid = index.write_tree().unwrap();
        let tree = work.find_tree(tree_oid).unwrap();
        let sig = work.signature().unwrap();
        let commit_oid = work
            .commit(Some("refs/heads/main"), &sig, &sig, "init", &tree, &[])
            .unwrap();

        // Add origin and push main
        work.remote("origin", origin_path.to_str().unwrap())
            .unwrap();
        {
            let mut remote = work.find_remote("origin").unwrap();
            remote
                .connect(git2::Direction::Push)
                .and_then(|_| remote.push(&["refs/heads/main:refs/heads/main"], None))
                .unwrap();
        }

        // Set default branch on origin to refs/heads/main
        origin.set_head("refs/heads/main").unwrap();

        // Clone into consumer repo using our clone logic
        let clone = clone_repository(origin_path.to_str().unwrap(), &clone_path).unwrap();

        clone.remote_delete("origin").unwrap();
        let latest = resolve_after_clone(&clone, &Selection::DefaultHead).unwrap();
        assert_eq!(latest, commit_oid.to_string());
    }
}
