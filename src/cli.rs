use clap::{Args, Parser, Subcommand};
// keep derives in case of future clap value types
#[allow(unused_imports)]
use serde_derive::{Deserialize, Serialize};

fn parse_jobs_override(raw: &str) -> Result<usize, String> {
    let value: usize = raw
        .parse()
        .map_err(|_| format!("Invalid value '{raw}'. Expected a positive integer."))?;
    if value == 0 {
        return Err("Job count must be at least 1.".to_string());
    }
    Ok(value)
}

#[derive(Parser, Debug)]
#[command(name = "pez", version, about, long_about = None)]
pub(crate) struct Cli {
    /// Set log verbosity (default: info; -vv enables debug logs)
    #[arg(short, long, action = clap::ArgAction::Count, global = true)]
    pub(crate) verbose: u8,

    #[arg(
        short,
        long,
        global = true,
        conflicts_with = "verbose",
        help = "Hide informational logs and keep warnings, errors and command output"
    )]
    pub(crate) quiet: bool,

    /// Set the number of parallel jobs for explicit install clones, upgrade, uninstall, and prune (default: PEZ_JOBS, falling back to 4)
    #[arg(long, value_name = "N", value_parser = parse_jobs_override, global = true)]
    pub(crate) jobs: Option<usize>,

    #[arg(
        long,
        global = true,
        help = "Skip pez hook scripts and events for this command"
    )]
    pub(crate) no_hooks: bool,

    #[command(subcommand)]
    pub(crate) command: Commands,
}

#[derive(Subcommand, Debug)]
pub(crate) enum LockCommand {
    #[command(about = "Compare the recorded revisions and files in two lockfiles offline")]
    Diff {
        old: std::path::PathBuf,
        new: std::path::PathBuf,
        #[arg(long, value_enum)]
        format: Option<ReportFormat>,
    },
    #[command(about = "Preview a version 1 to 2 migration without recording new hashes")]
    Migrate {
        #[arg(long, help = "Write the migrated lockfile")]
        apply: bool,
    },
}

#[derive(Subcommand, Debug)]
pub(crate) enum ConfigCommand {
    #[command(about = "Check pez.toml without installing or fetching plugins")]
    Validate,
}

#[derive(Subcommand, Debug)]
pub(crate) enum SnapshotCommand {
    #[command(about = "Compare files and revisions in two named snapshots offline")]
    Diff {
        old: String,
        new: String,
        #[arg(long, value_enum)]
        format: Option<ReportFormat>,
    },
    #[command(about = "Save private copies of pez state and verified installed files")]
    Create {
        name: String,
        #[arg(
            long,
            help = "Also save config.fish, fish_plugins, fisher_records and recorded assets"
        )]
        fisher: bool,
    },
    #[command(about = "Restore missing files or review a managed replacement")]
    Restore {
        name: String,
        #[arg(long, help = "Check every file and show the changes without writing")]
        dry_run: bool,
        #[arg(
            long,
            help = "Preview replacing pez state and removing later managed files"
        )]
        replace_managed: bool,
        #[arg(
            long,
            value_name = "ID",
            requires = "replace_managed",
            conflicts_with = "dry_run",
            help = "Apply the reviewed replacement after saving a reverse backup"
        )]
        apply: Option<String>,
    },
    #[command(about = "List saved snapshots for the current setup")]
    List {
        #[arg(long, value_enum)]
        format: Option<ReportFormat>,
    },
}

#[derive(Subcommand, Debug)]
pub(crate) enum Commands {
    #[command(about = "Preview or undo the last recorded plugin change")]
    Rollback {
        #[arg(
            long,
            value_name = "ID",
            conflicts_with = "dry_run",
            help = "Undo the reviewed change and record the current files"
        )]
        apply: Option<String>,
        #[arg(long, help = "Show the proposed changes without writing (default)")]
        dry_run: bool,
    },

    #[command(about = "List recorded plugin operations for the current setup")]
    History {
        #[arg(long, value_enum)]
        format: Option<ReportFormat>,
    },

    #[command(subcommand, about = "Save and inspect named backups")]
    Snapshot(SnapshotCommand),

    /// Initialize pez
    Init,

    #[command(subcommand, about = "Check plugin configuration")]
    Config(ConfigCommand),

    #[command(
        about = "Check, compare or migrate lockfiles",
        args_conflicts_with_subcommands = true,
        subcommand_negates_reqs = true
    )]
    Lock {
        #[arg(
            long,
            required = true,
            help = "Check for drift without writing or fetching"
        )]
        check: bool,

        #[command(subcommand)]
        command: Option<LockCommand>,
    },

    #[command(about = "Preview configured installs, upgrades and removals")]
    Plan {
        #[arg(long, value_enum)]
        format: Option<ReportFormat>,
        #[arg(long, conflicts_with = "format", help = "Shorthand for --format json")]
        json: bool,
    },

    #[command(about = "Preview or apply configured installs and updates without hooks")]
    Sync(SyncArgs),

    /// Install fish plugin(s)
    Install(InstallArgs),

    #[command(
        about = "Register or refresh a local plugin by copying its files without running hooks"
    )]
    Dev {
        #[arg(value_hint = clap::ValueHint::DirPath)]
        path: String,
        #[command(flatten)]
        preview: PreviewArgs,
    },

    /// Uninstall fish plugin(s)
    Uninstall(UninstallArgs),

    #[command(about = "Review proposed plugin files before an upgrade or install")]
    Diff(DiffArgs),

    #[command(about = "Pin an installed Git plugin to its verified revision")]
    Pin(PinArgs),

    #[command(about = "Restore a pinned plugin's previous tracking policy without upgrading")]
    Unpin {
        #[command(flatten)]
        args: PinArgs,
        #[arg(long, help = "Explicitly track the remote default branch")]
        default_branch: bool,
    },

    /// Upgrade installed fish plugin(s)
    Upgrade(UpgradeArgs),

    #[command(about = "Compare configured, locked, cached and installed plugins offline")]
    Status(StatusArgs),

    /// List installed fish plugins
    List(ListArgs),

    #[command(about = "Show the recorded source, revision and files of an installed plugin")]
    Info {
        repo: PluginRepo,
        #[arg(long, value_enum)]
        format: Option<ReportFormat>,
    },

    #[command(about = "Check installed plugins for updates and explain incomplete checks")]
    Outdated {
        #[arg(long, value_enum)]
        format: Option<ReportFormat>,
    },

    /// Prune uninstalled plugins
    Prune(PruneArgs),

    /// Generate shell completion scripts
    Completions {
        #[arg(value_enum)]
        shell: ShellType,
    },

    /// Output shell activation code
    Activate(ActivateArgs),

    /// Diagnose common setup issues
    Doctor(DoctorArgs),

    /// Check installed files against SHA-256 hashes in pez-lock.toml
    Verify(VerifyArgs),

    /// Migrate from fisher (reads fish_plugins)
    Migrate(MigrateArgs),

    #[command(about = "List theme files recorded by pez, their owners and verification status")]
    Themes {
        #[arg(long, value_enum)]
        format: Option<ReportFormat>,
    },

    /// List installed files for plugins
    Files(FilesArgs),

    #[command(about = "Find recorded owners of a fish file, function or completion")]
    Why(WhyArgs),

    #[command(about = "List file and function conflicts without fetching plugins or writing files")]
    Conflicts(ConflictsArgs),
}

#[derive(Args, Debug)]
pub(crate) struct ConflictsArgs {
    #[arg(
        long,
        value_name = "PATH",
        conflicts_with_all = ["format", "strict"],
        help = "Show local changes for one shared file (may reveal sensitive text)"
    )]
    pub(crate) diff: Option<std::path::PathBuf>,

    #[arg(long, help = "Fail after reporting conflicts or incomplete checks")]
    pub(crate) strict: bool,

    #[arg(long, value_enum, help = "Print a machine-readable report")]
    pub(crate) format: Option<ReportFormat>,
}

#[derive(Args, Debug)]
#[command(group(clap::ArgGroup::new("lookup").required(true).args(["file","function","completion"])))]
pub(crate) struct WhyArgs {
    #[arg(value_name = "FUNCTION", help = "Look up a function name")]
    pub(crate) function: Option<String>,

    #[arg(
        long,
        value_name = "COMMAND",
        help = "Look up completions for a command"
    )]
    pub(crate) completion: Option<String>,

    #[arg(
        long,
        value_name = "PATH",
        help = "File relative to the fish target or an absolute path inside it"
    )]
    pub(crate) file: Option<std::path::PathBuf>,

    #[arg(long, value_enum, help = "Print a machine-readable report")]
    pub(crate) format: Option<ReportFormat>,
}

#[derive(Args, Debug)]
pub(crate) struct SyncArgs {
    #[arg(long, conflicts_with_all = ["dry_run", "json", "format"], help = "Apply changes after checking the plan")]
    pub(crate) apply: bool,

    #[arg(long, help = "Preview changes only (the default)")]
    pub(crate) dry_run: bool,

    #[arg(long, conflicts_with_all = ["locked", "offline"], help = "Include removals after successful installs and upgrades")]
    pub(crate) prune: bool,

    #[arg(long, help = "Restore from the matching lockfile without updating it")]
    pub(crate) locked: bool,

    #[arg(
        long,
        visible_alias = "frozen",
        help = "Restore locked files using only local paths and existing caches"
    )]
    pub(crate) offline: bool,

    #[arg(long, value_enum, help = "Output format for the preview")]
    pub(crate) format: Option<ReportFormat>,

    #[arg(long, conflicts_with = "format", help = "Shorthand for --format json")]
    pub(crate) json: bool,
}

#[derive(Args, Debug, Default)]
pub(crate) struct InstallArgs {
    #[command(flatten)]
    pub(crate) preview: PreviewArgs,

    /// Plugin sources: `owner/repo[@ref]`, `host/owner/repo[@ref]`, full URL, or local path (absolute, ~/, ./, ../)
    pub(crate) plugins: Option<Vec<crate::models::InstallTarget>>,

    #[arg(long, conflicts_with_all = ["plugins", "prune", "locked", "offline"], help = "Read one plugin source per line from standard input")]
    pub(crate) stdin: bool,

    /// Force install even if the plugin is already installed
    #[arg(short, long)]
    pub(crate) force: bool,

    /// Prune uninstalled plugins
    #[arg(short, long, conflicts_with = "plugins")]
    pub(crate) prune: bool,

    #[arg(long, conflicts_with_all = ["plugins", "prune", "force"], help = "Restore missing files without changing the lockfile or running hooks")]
    pub(crate) locked: bool,

    #[arg(long, visible_alias = "frozen", conflicts_with_all = ["plugins", "prune", "force"], help = "Restore locked files using only local paths and existing Git caches")]
    pub(crate) offline: bool,
}

#[derive(Args, Clone, Debug, Default)]
pub(crate) struct PreviewArgs {
    #[arg(
        long,
        conflicts_with = "format",
        help = "Print actual results as JSON, or the plan with --dry-run"
    )]
    pub(crate) json: bool,

    #[arg(long, help = "Preview changes without writing state or running hooks")]
    pub(crate) dry_run: bool,

    #[arg(
        long,
        value_enum,
        requires = "dry_run",
        help = "Output format for the preview"
    )]
    pub(crate) format: Option<ReportFormat>,
}

#[derive(Args, Debug)]
pub(crate) struct UninstallArgs {
    #[command(flatten)]
    pub(crate) preview: PreviewArgs,

    /// Repo in the format `owner/repo` or `host/owner/repo`
    pub(crate) plugins: Option<Vec<crate::models::PluginRepo>>,

    /// Force uninstall even if the plugin data directory does not exist
    #[arg(short, long)]
    pub(crate) force: bool,

    /// Read plugin repos from stdin (one per line)
    #[arg(long)]
    pub(crate) stdin: bool,
}

#[derive(Args, Debug)]
pub(crate) struct DiffArgs {
    #[arg(long, conflicts_with = "install", help = "Include local path upgrades")]
    pub(crate) include_local: bool,

    #[arg(help = "Repository IDs, or all configured plugins when omitted")]
    pub(crate) plugins: Vec<PluginRepo>,

    #[arg(
        long,
        help = "Review configured install candidates instead of upgrades"
    )]
    pub(crate) install: bool,

    #[arg(long, help = "Show only startup files in conf.d")]
    pub(crate) conf_d: bool,

    #[arg(
        long,
        conflicts_with = "stat",
        help = "Show added and removed public function names without code"
    )]
    pub(crate) functions: bool,

    #[arg(long, help = "Show per-file additions and deletions without code")]
    pub(crate) stat: bool,
}

#[derive(Args, Debug)]
pub(crate) struct UpgradeArgs {
    #[arg(long, help = "Refresh changed files from installed local paths too")]
    pub(crate) include_local: bool,

    #[command(flatten)]
    pub(crate) preview: PreviewArgs,

    /// Repo in the format `owner/repo` or `host/owner/repo`
    pub(crate) plugins: Option<Vec<crate::models::PluginRepo>>,
}

#[derive(Args, Debug)]
pub(crate) struct PinArgs {
    pub(crate) repo: PluginRepo,

    #[arg(long, help = "Show the proposed revision policy without writing")]
    pub(crate) dry_run: bool,
}

#[derive(Args, Debug)]
pub(crate) struct ListArgs {
    #[arg(
        long,
        value_name = "PATTERN",
        help = "Match installed plugin names or IDs with a regular expression"
    )]
    pub(crate) regex: Option<regex::Regex>,

    /// Output format. JSON returns an array, including [] when no plugins match
    #[arg(long, value_enum)]
    pub(crate) format: Option<ListFormat>,

    /// Show only outdated plugins
    #[arg(long)]
    pub(crate) outdated: bool,

    #[arg(
        long,
        value_enum,
        help = "Filter by source kind or show Git plugins without a matching full commit pin"
    )]
    pub(crate) filter: Option<ListFilter>,
}

#[derive(Args, Debug)]
pub(crate) struct PruneArgs {
    /// Force prune even if the plugin data directory does not exist
    #[arg(short, long)]
    pub(crate) force: bool,

    #[command(flatten)]
    pub(crate) preview: PreviewArgs,

    /// Confirm all prompts
    #[arg(short, long)]
    pub(crate) yes: bool,
}

#[derive(Debug, Clone, clap::ValueEnum)]
pub(crate) enum ListFormat {
    Plain,
    Table,
    Json,
}

#[derive(Debug, Clone, clap::ValueEnum)]
pub(crate) enum ListFilter {
    All,
    Local,
    Remote,
    Unpinned,
}

#[derive(clap::ValueEnum, Clone, Debug)]
pub(crate) enum ShellType {
    Fish,
}

#[derive(clap::ValueEnum, Clone, Debug, PartialEq, Eq)]
pub(crate) enum FilesDir {
    Themes,
    #[value(name = "conf.d")]
    ConfD,
    #[value(name = "all")]
    All,
}

#[derive(clap::ValueEnum, Clone, Debug, PartialEq, Eq)]
pub(crate) enum FilesFormat {
    #[value(name = "paths")]
    Paths,
    Null,
    #[value(hide = true)]
    FishHooks,
    #[value(hide = true)]
    FishDefinitions,
    #[value(name = "json")]
    Json,
}

#[derive(clap::ValueEnum, Clone, Debug, PartialEq, Eq)]
pub(crate) enum FilesFrom {
    Install,
    Update,
    Upgrade,
    Uninstall,
    Remove,
}

#[derive(Args, Debug, Clone)]
pub(crate) struct FilesArgs {
    /// Plugin identifiers (owner/repo, host/owner/repo, or URL; @ref accepted for shorthand/host forms)
    pub(crate) plugins: Option<Vec<String>>,

    /// List files for all installed plugins
    #[arg(long)]
    pub(crate) all: bool,

    /// Only list regular files that match a recorded checksum
    #[arg(long)]
    pub(crate) verified_only: bool,

    #[arg(
        long,
        value_enum,
        default_value = "all",
        help = "Filter by destination directory"
    )]
    pub(crate) dir: FilesDir,

    /// Output format. Use null for NUL-terminated paths
    #[arg(long, value_enum, default_value = "paths")]
    pub(crate) format: FilesFormat,

    /// Derive target plugins by parsing argv for a subcommand (install/update/upgrade/uninstall/remove)
    #[arg(long, value_enum)]
    pub(crate) from: Option<FilesFrom>,

    /// Arguments intended for the subcommand when using --from (captured after --)
    #[arg(last = true)]
    pub(crate) passthrough: Vec<String>,
}

#[derive(Args, Debug)]
pub(crate) struct ActivateArgs {
    /// Target shell for activation code
    #[arg(value_enum)]
    pub(crate) shell: ShellType,

    #[arg(
        long,
        help = "Check the current fish wrapper instead of printing activation code"
    )]
    pub(crate) check: bool,
}

#[derive(Args, Debug)]
pub(crate) struct StatusArgs {
    #[arg(long, value_enum, help = "Print a machine-readable report")]
    pub(crate) format: Option<ReportFormat>,

    #[arg(
        long,
        help = "Exit unsuccessfully after reporting missing or inconsistent state"
    )]
    pub(crate) strict: bool,
}

#[derive(Args, Debug)]
pub(crate) struct DoctorArgs {
    #[arg(
        long,
        value_name = "REPO",
        conflicts_with = "fix",
        help = "Check one plugin and its shared destinations"
    )]
    pub(crate) plugin: Option<PluginRepo>,

    #[arg(
        long,
        conflicts_with = "fix",
        help = "Print a shareable JSON summary without paths or check details"
    )]
    pub(crate) report: bool,

    #[arg(
        long,
        conflicts_with = "strict",
        help = "Preview restoring missing tracked files from local sources"
    )]
    pub(crate) fix: bool,

    #[arg(
        long,
        requires = "fix",
        help = "Back up the current state, apply the offline repair and run diagnostics"
    )]
    pub(crate) apply: bool,

    /// Output format. JSON includes each check's name, status, and details
    #[arg(long, value_enum)]
    pub(crate) format: Option<ReportFormat>,

    /// Exit with a nonzero status after reporting any warnings or errors
    #[arg(long)]
    pub(crate) strict: bool,
}

#[derive(Args, Debug)]
pub(crate) struct VerifyArgs {
    /// Output format. JSON includes each file's repo, path, and status
    #[arg(long, value_enum)]
    pub(crate) format: Option<ReportFormat>,

    /// Trust and record current contents of all files without hashes. Review them first
    #[arg(long)]
    pub(crate) record_unverified: bool,
}

#[derive(clap::ValueEnum, Clone, Debug)]
pub(crate) enum ReportFormat {
    Json,
}

// Types moved to models.rs: PluginRepo, InstallTarget, ResolvedInstallTarget

use crate::models::{InstallTarget, PluginRepo, ResolvedInstallTarget};

impl InstallTarget {
    /// Create an InstallTarget from a raw string.
    pub fn from_raw<S: Into<String>>(s: S) -> Self {
        InstallTarget { raw: s.into() }
    }
    /// Parse the raw string into a `ResolvedInstallTarget`.
    /// Rules:
    /// - `owner/repo[@ref]` => github.com
    /// - `host/owner/repo[@ref]` (no scheme) => <https://host/owner/repo>
    /// - URLs with scheme left as-is (no `@ref` parsing to avoid ssh user@ conflicts)
    /// - Paths beginning with '/', './', '../', or '~' are treated as local
    pub fn resolve(&self) -> anyhow::Result<ResolvedInstallTarget> {
        use anyhow::Context;
        let raw = self.raw.trim();

        // Local path detection
        let looks_like_path = crate::git::is_local_source(raw);

        // URL/scheme detection
        let has_scheme =
            raw.contains("://") || raw.starts_with("git@") || raw.starts_with("ssh://");

        if looks_like_path {
            let mut path_str = crate::config::expand_tilde(raw)?;
            // Normalize relative paths (./, ../, .) to absolute using current_dir
            if path_str == "." || path_str.starts_with("./") || path_str.starts_with("../") {
                let abs = std::env::current_dir()
                    .context("Failed to read current working directory")?
                    .join(&path_str);
                path_str = abs.to_string_lossy().to_string();
            }
            let plugin_name = std::path::Path::new(&path_str)
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or_else(|| anyhow::anyhow!("Invalid local path: {path_str}"))?
                .to_string();
            let plugin_repo = PluginRepo::new(None, "local".to_string(), plugin_name)
                .map_err(|e| anyhow::anyhow!(e))?;
            return Ok(ResolvedInstallTarget {
                plugin_repo,
                source: path_str,
                ref_kind: crate::resolver::RefKind::None,
                is_local: true,
            });
        }

        // Full URL (leave as-is; no @ref parsing to avoid ssh user@host conflict)
        if has_scheme {
            crate::models::check_remote_url(raw)?;
            let url = raw.to_string();
            let plugin_repo = PluginRepo::from_git_source(&url)?;
            return Ok(ResolvedInstallTarget {
                plugin_repo,
                source: url,
                ref_kind: crate::resolver::RefKind::None,
                is_local: false,
            });
        }

        // host/owner/repo[@ref] or owner/repo[@ref]
        let (base, ref_kind) = match raw.split_once('@') {
            Some((lhs, rhs)) => (lhs.to_string(), crate::resolver::parse_ref_kind(rhs)),
            None => (raw.to_string(), crate::resolver::RefKind::None),
        };

        let plugin_repo = base
            .parse::<PluginRepo>()
            .map_err(anyhow::Error::msg)
            .context("Failed to parse install target")?;
        Ok(ResolvedInstallTarget {
            source: plugin_repo.default_remote_source(),
            plugin_repo,
            ref_kind,
            is_local: false,
        })
    }
}

#[derive(Args, Debug)]
pub(crate) struct MigrateArgs {
    /// Check import completeness and Fisher 5 ownership without writing files
    #[arg(long, conflicts_with_all = ["dry_run", "install"])]
    pub(crate) check: bool,

    /// Do not write files; print planned changes
    #[arg(long)]
    pub(crate) dry_run: bool,

    /// Replace the plugin list only when every entry is resolved
    #[arg(long)]
    pub(crate) force: bool,

    /// Convert supported git@host:path entries to explicit SSH URLs
    #[arg(long)]
    pub(crate) ssh_urls: bool,

    /// Install migrated plugins immediately only if the import is complete
    #[arg(long)]
    pub(crate) install: bool,
}

impl MigrateArgs {
    pub(crate) fn read_only(&self) -> bool {
        self.dry_run || self.check
    }
}

#[cfg(test)]
mod reference;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests_support::log::env_lock;
    use std::ffi::OsString;
    use std::path::PathBuf;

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

    struct CwdGuard {
        original: PathBuf,
    }

    impl CwdGuard {
        fn new() -> Self {
            Self {
                original: std::env::current_dir().unwrap(),
            }
        }
    }

    impl Drop for CwdGuard {
        fn drop(&mut self) {
            let _ = std::env::set_current_dir(&self.original);
        }
    }

    #[test]
    fn sourcehut_owners_retain_the_tilde_on_supported_transports() {
        let id = "git.sr.ht/~owner/plugin";
        for raw in [
            id,
            "https://git.sr.ht/~owner/plugin",
            "git@git.sr.ht:~owner/plugin",
            "ssh://git@git.sr.ht/~owner/plugin",
        ] {
            let target = InstallTarget::from_raw(raw).resolve().unwrap();
            assert_eq!(target.plugin_repo.as_str(), id);
            assert_eq!(
                target.plugin_repo.default_remote_source(),
                format!("https://{id}")
            );
        }
        for invalid in [
            "git.sr.ht/~/plugin",
            "git.sr.ht/~../repo",
            "example.org/~owner/plugin",
            "~owner/plugin",
        ] {
            assert!(invalid.parse::<PluginRepo>().is_err(), "{invalid}");
        }
    }

    #[test]
    fn nested_gitlab_ids_are_opt_in_and_validate_every_segment() {
        let id = "gitlab.com/group/team/subgroup/repo";
        let target = InstallTarget::from_raw(format!("{id}@branch:main"))
            .resolve()
            .unwrap();
        assert_eq!(target.plugin_repo.as_str(), id);
        assert_eq!(target.source, format!("https://{id}"));
        assert_eq!(
            target.ref_kind,
            crate::resolver::RefKind::Branch("main".into())
        );
        let legacy = InstallTarget::from_raw(&target.source).resolve().unwrap();
        assert_eq!(legacy.plugin_repo.as_str(), "gitlab.com/subgroup/repo");
        for invalid in [
            "gitlab.com/org/../repo",
            "gitlab.com/./team/repo",
            "gitlab.com//team/repo",
            "gitlab.com/org/bad%2fteam/repo",
            "example.org/org/team/repo",
        ] {
            assert!(
                InstallTarget::from_raw(invalid).resolve().is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn resolve_owner_repo_and_variants() {
        let _lock = env_lock().lock().unwrap();
        let _cwd_guard = CwdGuard::new();

        // owner/repo (github)
        let t: InstallTarget = "o/r".parse().unwrap();
        let r = t.resolve().unwrap();
        assert_eq!(r.plugin_repo.as_str(), "o/r");
        assert_eq!(r.plugin_repo.host.as_deref(), None);
        assert_eq!(r.source, "https://github.com/o/r");
        assert!(!r.is_local);

        // owner/repo@v3 -> Version
        let t: InstallTarget = "o/r@v3".parse().unwrap();
        let r = t.resolve().unwrap();
        matches!(r.ref_kind, crate::resolver::RefKind::Version(_));

        // explicit tag/branch/commit
        let t: InstallTarget = "o/r@tag:v1.0.0".parse().unwrap();
        let r = t.resolve().unwrap();
        matches!(r.ref_kind, crate::resolver::RefKind::Tag(_));

        let t: InstallTarget = "gitlab.com/o/r@branch:dev".parse().unwrap();
        let r = t.resolve().unwrap();
        assert_eq!(r.source, "https://gitlab.com/o/r");
        assert_eq!(r.plugin_repo.host.as_deref(), Some("gitlab.com"));
        assert_eq!(r.plugin_repo.as_str(), "gitlab.com/o/r");
        matches!(r.ref_kind, crate::resolver::RefKind::Branch(_));

        let t: InstallTarget = "https://example.com/o/r".parse().unwrap();
        let r = t.resolve().unwrap();
        assert_eq!(r.source, "https://example.com/o/r");
        assert_eq!(r.plugin_repo.host.as_deref(), Some("example.com"));
        assert_eq!(r.plugin_repo.as_str(), "example.com/o/r");
        matches!(r.ref_kind, crate::resolver::RefKind::None);

        let t: InstallTarget = "https://github.com/o/r".parse().unwrap();
        let r = t.resolve().unwrap();
        assert_eq!(r.plugin_repo.host.as_deref(), None);
        assert_eq!(r.plugin_repo.as_str(), "o/r");
        assert_eq!(r.source, "https://github.com/o/r");

        let t: InstallTarget = "git@bitbucket.org:o/r.git".parse().unwrap();
        let r = t.resolve().unwrap();
        assert_eq!(r.plugin_repo.host.as_deref(), Some("bitbucket.org"));
        assert_eq!(r.plugin_repo.as_str(), "bitbucket.org/o/r");
        assert_eq!(r.source, "git@bitbucket.org:o/r.git");
        matches!(r.ref_kind, crate::resolver::RefKind::None);

        // local path
        let home = std::env::var("HOME").unwrap();
        let t = InstallTarget::from_raw(home.to_string());
        let r = t.resolve().unwrap();
        assert!(r.is_local);

        // Relative paths are normalized to absolute using the current working directory
        let t = InstallTarget::from_raw("./some/dir");
        let r = t.resolve().unwrap();
        assert!(r.is_local);
        let cwd = std::env::current_dir().unwrap();
        assert!(r.source.starts_with(&*cwd.to_string_lossy()));
    }

    #[test]
    fn resolve_tilde_path_expands_and_marks_local() {
        let _lock = env_lock().lock().unwrap();
        let _guard = EnvGuard::capture(&["HOME"]);
        let temp = tempfile::tempdir().unwrap();
        unsafe {
            std::env::set_var("HOME", temp.path());
        }

        let target = InstallTarget::from_raw("~/plugins");
        let resolved = target.resolve().unwrap();
        assert!(resolved.is_local);
        let expected = temp.path().join("plugins").to_string_lossy().to_string();
        assert_eq!(resolved.source, expected);
        assert_eq!(resolved.plugin_repo.owner, "local");
        assert_eq!(resolved.plugin_repo.repo, "plugins");
    }

    #[test]
    fn resolve_absolute_path_does_not_require_current_dir() {
        let _lock = env_lock().lock().unwrap();
        let _cwd_guard = CwdGuard::new();
        let temp = tempfile::tempdir().unwrap();
        std::env::set_current_dir(temp.path()).unwrap();
        drop(temp);

        let abs_path = _cwd_guard.original.join("absolute-plugin");
        let target = InstallTarget::from_raw(abs_path.to_string_lossy().to_string());
        let resolved = target.resolve().expect("absolute path should resolve");
        assert!(resolved.is_local);
        assert_eq!(resolved.source, abs_path.to_string_lossy().to_string());
    }

    #[test]
    fn parse_jobs_override() {
        let cli = Cli::parse_from(["pez", "--jobs", "3", "list"]);
        assert_eq!(cli.jobs, Some(3));
        assert!(matches!(cli.command, Commands::List(_)));
    }

    #[test]
    fn parse_verbose_after_subcommand() {
        let cli = Cli::parse_from(["pez", "list", "-v"]);
        assert_eq!(cli.verbose, 1);
        assert!(matches!(cli.command, Commands::List(_)));
    }

    #[test]
    fn parse_jobs_after_subcommand() {
        let cli = Cli::parse_from(["pez", "install", "--jobs", "2"]);
        assert_eq!(cli.jobs, Some(2));
        assert!(matches!(cli.command, Commands::Install(_)));
    }

    #[test]
    fn jobs_override_rejects_zero() {
        assert!(Cli::try_parse_from(["pez", "--jobs", "0", "list"]).is_err());
    }
}
