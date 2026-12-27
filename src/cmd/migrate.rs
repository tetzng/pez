use crate::{
    cli::{InstallArgs, MigrateArgs},
    config::{self, PluginSource, PluginSpec},
    models::{InstallTarget, ResolvedInstallTarget},
    resolver::RefKind,
    utils,
};
use anyhow::Context;
use console::Emoji;
use std::{
    fs,
    io::{BufRead, BufReader},
};
use tracing::{info, warn};

#[derive(Clone)]
struct MigratedEntry {
    line: usize,
    raw: String,
    resolved: ResolvedInstallTarget,
    spec: PluginSpec,
}

impl MigratedEntry {
    fn new(line: usize, raw: String, resolved: ResolvedInstallTarget) -> Self {
        let spec = config::PluginSpec::from_resolved(&resolved);
        Self {
            line,
            raw,
            resolved,
            spec,
        }
    }

    fn revision_warning(&self) -> Option<&'static str> {
        match &self.resolved.ref_kind {
            RefKind::Latest => Some(
                "latest selects the default branch. Use an explicit tag or branch for a literal name",
            ),
            RefKind::Version(value) if self.raw.split_once('@')?.1 == value => {
                if (4..40).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_hexdigit()) {
                    Some(
                        "abbreviated ID or ref. Confirm the full commit ID or choose a tag or branch",
                    )
                } else {
                    Some(
                        "version selector checks branches first and can expand numeric prefixes. Confirm the intended branch, tag or version",
                    )
                }
            }
            _ => None,
        }
    }
}

fn is_github(target: &ResolvedInstallTarget) -> bool {
    !target.is_local
        && !target.source.starts_with("file:")
        && target
            .plugin_repo
            .host
            .as_deref()
            .is_none_or(|host| host.eq_ignore_ascii_case("github.com"))
}

fn same_plugin(a: &ResolvedInstallTarget, b: &ResolvedInstallTarget) -> bool {
    let (left, right) = (&a.plugin_repo, &b.plugin_repo);
    left == right
        || (is_github(a)
            && is_github(b)
            && left.owner.eq_ignore_ascii_case(&right.owner)
            && left.repo.eq_ignore_ascii_case(&right.repo))
}

fn remote_path(raw: &str) -> Option<&str> {
    raw.strip_prefix("git@")
        .and_then(|scp| scp.split_once(':'))
        .or_else(|| raw.split_once("://")?.1.split_once('/'))
        .map(|(_, path)| path)
}

fn namespace(source: &str) -> Option<&str> {
    remote_path(source)?
        .trim_matches('/')
        .rsplitn(3, '/')
        .nth(2)
}

fn source_conflict(a: &ResolvedInstallTarget, b: &ResolvedInstallTarget) -> Option<&'static str> {
    if a.source == b.source {
        return None;
    }
    if a.is_local && b.is_local {
        return Some(
            "Distinct local paths share a plugin name. Add the second path to pez.toml with a unique local_id",
        );
    }
    if a.is_local || b.is_local || a.source.starts_with("file:") || b.source.starts_with("file:") {
        return Some("Distinct local paths share a plugin name. Use distinct directory names");
    }
    if namespace(&a.source) != namespace(&b.source) {
        return Some(
            "Different namespaces share a repository ID. Check the full paths and use distinct local checkouts",
        );
    }
    None
}

fn parse_entry(
    line: usize,
    raw: &str,
    ssh_urls: bool,
) -> Result<Option<MigratedEntry>, &'static str> {
    if raw.ends_with('@') {
        return Err("empty ref. Supply a ref or remove the trailing @");
    }
    let url_path = remote_path(raw);
    if crate::git::is_local_source(raw) {
        if std::path::Path::new(raw)
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.contains(' '))
        {
            return Err(
                "local directory name contains spaces. Use a distinct plugin directory name without spaces",
            );
        }
    } else {
        let path = url_path.unwrap_or(raw);
        let base = path.split('@').next().unwrap_or_default();
        if base.contains("//")
            && (url_path.is_some() || base.parse::<crate::models::PluginRepo>().is_err())
        {
            return Err("subdirectory source. Review the plugin directory separately");
        }
        if url_path.is_none() {
            let base = base.split_once("//").map_or(base, |(repo, _)| repo);
            if base.split_once('/').is_some_and(|(host, path)| {
                host.eq_ignore_ascii_case("git.sr.ht")
                    && path.starts_with('~')
                    && base.parse::<crate::models::PluginRepo>().is_err()
            }) {
                return Err("SourceHut shorthand. Check the owner and repository name");
            }
            if base.split('/').count() > 3 && !base.starts_with("gitlab.com/") {
                return Err("nested namespace. Review the full Git URL before importing");
            }
        }
    }
    if url_path.is_some_and(|path| path.contains('@')) {
        return Err("URL with a ref. Set the selector separately in pez.toml");
    }
    let converted;
    let raw = if url_path.is_none()
        && !crate::git::is_local_source(raw)
        && let Some((repo, id)) = raw.split_once('@')
        && id.len() == 40
        && crate::git::valid_commit_prefix(id)
    {
        converted = format!("{repo}@commit:{id}");
        &converted
    } else if ssh_urls && raw.starts_with("git@") {
        let reason = "unsupported SCP path. Check the SSH URL manually";
        crate::models::check_remote_url(raw).map_err(|_| reason)?;
        let (host, path) = raw.split_once(':').ok_or(reason)?;
        let path = path.strip_prefix('/').unwrap_or(path);
        if path
            .split('/')
            .any(|part| crate::models::validate_repo_segment(part).is_err())
        {
            return Err(reason);
        }
        converted = format!("ssh://{host}/{path}");
        &converted
    } else {
        raw
    };
    let resolved = InstallTarget::from_raw(raw)
        .resolve()
        .map_err(|_| "invalid source or ref. Check the path, repository or credential-free URL")?;
    if is_github(&resolved)
        && namespace(&resolved.source).is_none()
        && resolved
            .plugin_repo
            .owner
            .eq_ignore_ascii_case("jorgebucaran")
        && resolved.plugin_repo.repo.eq_ignore_ascii_case("fisher")
    {
        return Ok(None);
    }
    let entry = MigratedEntry::new(line, raw.to_owned(), resolved);
    entry
        .spec
        .to_resolved()
        .map_err(|_| "invalid selector or source. Check the ref and path")?;
    Ok(Some(entry))
}

#[derive(Default)]
struct MigrationInput {
    entries: Vec<MigratedEntry>,
    unsupported: bool,
    skipped: std::collections::BTreeMap<usize, String>,
}

impl MigrationInput {
    fn read(reader: impl BufRead, ssh_urls: bool) -> anyhow::Result<Self> {
        let mut input = Self::default();
        for (index, line) in reader.lines().enumerate() {
            let number = index + 1;
            let line = line?;
            let raw = line.trim();
            if raw.is_empty() || raw.starts_with('#') {
                continue;
            }
            match parse_entry(number, raw, ssh_urls) {
                Ok(None) => {
                    input.skipped.insert(
                        number,
                        "fisher manages plugins and is not imported".to_owned(),
                    );
                }
                Ok(Some(entry)) => {
                    if let Some(old) = input
                        .entries
                        .iter_mut()
                        .find(|old| same_plugin(&old.resolved, &entry.resolved))
                    {
                        if let Some(reason) = source_conflict(&old.resolved, &entry.resolved) {
                            anyhow::bail!("Conflict on lines {} and {number}. {reason}", old.line);
                        }
                        input.skipped.insert(
                            old.line,
                            format!("superseded by line {number} for the same plugin"),
                        );
                        *old = entry;
                    } else {
                        input.entries.push(entry);
                    }
                }
                Err(reason) => {
                    input.unsupported = true;
                    input.skipped.insert(number, reason.to_owned());
                }
            }
        }
        Ok(input)
    }

    fn report_skipped(&self) {
        let count = self.skipped.len();
        if count == 0 {
            return;
        }
        let noun = if count == 1 { "entry" } else { "entries" };
        warn!("Skipped {count} {noun} in fish_plugins");
        for (number, reason) in &self.skipped {
            warn!("  line {number}: {reason}");
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum MigratedRef {
    Version(String),
    Tag(String),
    Branch(String),
    Commit(String),
}

impl MigratedRef {
    fn into_suffix(self) -> String {
        match self {
            MigratedRef::Version(v) if v.is_empty() => v,
            MigratedRef::Version(v) => format!("version:{v}"),
            MigratedRef::Tag(t) => format!("tag:{t}"),
            MigratedRef::Branch(b) => format!("branch:{b}"),
            MigratedRef::Commit(c) => format!("commit:{c}"),
        }
    }
}

fn spec_ref_descriptor(spec: &PluginSpec) -> Option<MigratedRef> {
    match &spec.source {
        PluginSource::Repo {
            version,
            branch,
            tag,
            commit,
            ..
        }
        | PluginSource::Url {
            version,
            branch,
            tag,
            commit,
            ..
        } => {
            if let Some(v) = version {
                Some(MigratedRef::Version(v.clone()))
            } else if let Some(t) = tag {
                Some(MigratedRef::Tag(t.clone()))
            } else if let Some(b) = branch {
                Some(MigratedRef::Branch(b.clone()))
            } else {
                commit.as_ref().map(|c| MigratedRef::Commit(c.clone()))
            }
        }
        PluginSource::Path { .. } => None,
    }
}

fn should_update_existing(existing: &PluginSpec, incoming: &PluginSpec) -> bool {
    if existing.source == incoming.source {
        return false;
    }
    let existing_ref = spec_ref_descriptor(existing);
    let incoming_ref = spec_ref_descriptor(incoming);

    match (&existing_ref, &incoming_ref) {
        (Some(_), None) => false,
        (Some(existing_ref), Some(incoming_ref)) => existing_ref != incoming_ref,
        (_, Some(_)) => true,
        (None, None) => {
            let existing_is_url = matches!(existing.source, PluginSource::Url { .. });
            let incoming_is_url = matches!(incoming.source, PluginSource::Url { .. });
            if existing_is_url && !incoming_is_url {
                return false;
            }
            let existing_is_path = matches!(existing.source, PluginSource::Path { .. });
            !existing_is_path || matches!(incoming.source, PluginSource::Path { .. })
        }
    }
}

fn describe_spec(spec: &PluginSpec) -> String {
    let mut base = match &spec.source {
        PluginSource::Repo { repo, .. } => repo.as_str(),
        PluginSource::Url { url, subdir, .. } => {
            let source = crate::models::displayed_source(url);
            match subdir {
                Some(dir) => format!("{source} (subdir {dir})"),
                None => source.to_owned(),
            }
        }
        PluginSource::Path { path, .. } => path.clone(),
    };
    if base.is_empty() {
        base = "[invalid source]".to_owned();
    }

    let suffix = spec_ref_descriptor(spec).map(|r| r.into_suffix());

    if let Some(suffix) = suffix.filter(|s| !s.is_empty()) {
        base.push('@');
        base.push_str(&suffix);
    }
    if let Some(name) = &spec.name {
        base.push_str(&format!(" (name: {name})"));
    }
    base.escape_debug().to_string()
}

fn show_changes(before: &[PluginSpec], after: &[PluginSpec]) -> anyhow::Result<()> {
    let mut previous = std::collections::HashMap::new();
    for spec in before {
        previous.insert(spec.get_plugin_repo()?.as_str(), spec);
    }
    let mut lines = Vec::new();
    for spec in after {
        let entry = describe_spec(spec);
        let change = match previous.remove(&spec.get_plugin_repo()?.as_str()) {
            None => format!("+ {entry}"),
            Some(old) if old == spec => format!("= {entry}"),
            Some(old) => format!("~ {} -> {entry}", describe_spec(old)),
        };
        lines.push(change);
    }
    for spec in before {
        if previous.contains_key(&spec.get_plugin_repo()?.as_str()) {
            lines.push(format!("- {}", describe_spec(spec)));
        }
    }
    println!("Plugins: {} -> {}", before.len(), after.len());
    for line in lines {
        println!("{line}");
    }
    Ok(())
}

fn suggested_migrate_command(args: &MigrateArgs) -> String {
    let mut command = String::from("pez migrate");
    if args.force {
        command.push_str(" --force");
    }
    if args.ssh_urls {
        command.push_str(" --ssh-urls");
    }
    if args.install {
        command.push_str(" --install");
    }
    command
}

fn print_next_steps(args: &MigrateArgs, planned_count: usize, install_executed: bool) {
    info!("{}Next steps:", Emoji("➡️  ", ""));

    if args.dry_run && planned_count > 0 {
        let command = suggested_migrate_command(args);
        info!("  1) Apply migration: {command}");
        if !args.install {
            info!("  2) Install migrated plugins: pez install");
            info!("  3) Verify installed plugins: pez list --format table");
            info!("  4) Run diagnostics: pez doctor");
            info!("  5) Enable shell hooks if needed: pez activate fish | source");
        } else {
            info!("  2) Verify installed plugins: pez list --format table");
            info!("  3) Run diagnostics: pez doctor");
            info!("  4) Enable shell hooks if needed: pez activate fish | source");
        }
        return;
    }

    if install_executed {
        info!("  1) Verify installed plugins: pez list --format table");
        info!("  2) Run diagnostics: pez doctor");
        info!("  3) Enable shell hooks if needed: pez activate fish | source");
        return;
    }

    if planned_count == 0 {
        info!(
            "  1) No config changes were applied. Update fish_plugins and rerun pez migrate if needed."
        );
        info!("  2) Verify current plugins: pez list --format table");
        info!("  3) Run diagnostics: pez doctor");
        return;
    }

    info!("  1) Install migrated plugins: pez install");
    info!("  2) Verify installed plugins: pez list --format table");
    info!("  3) Run diagnostics: pez doctor");
    info!("  4) Enable shell hooks if needed: pez activate fish | source");
}

struct MigrationPlan {
    input: MigrationInput,
    before: Vec<PluginSpec>,
    cfg: config::Config,
    cfg_path: std::path::PathBuf,
    planned: Vec<MigratedEntry>,
    review: bool,
    records_present: bool,
}

pub(crate) fn preflight(args: &MigrateArgs) -> anyhow::Result<()> {
    if !args.read_only() {
        assess(args)?;
    }
    Ok(())
}

fn assess(args: &MigrateArgs) -> anyhow::Result<MigrationPlan> {
    let path = utils::load_fish_config_dir()?.join("fish_plugins");
    let file = fs::File::open(&path)
        .with_context(|| format!("Cannot read fish_plugins at {}", path.display()))?;
    let mut input = MigrationInput::read(BufReader::new(file), args.ssh_urls)?;
    let (cfg, cfg_path) = utils::load_optional_config()?;
    let mut cfg = cfg.unwrap_or_else(config::init);
    let before = cfg.plugins.take().unwrap_or_default();
    let mut after = if args.force && !input.entries.is_empty() {
        Vec::new()
    } else {
        before.clone()
    };
    let mut planned = Vec::new();
    let mut review = input.unsupported;

    for entry in &input.entries {
        review |= entry.revision_warning().is_some();
        if let Some(existing) = after.iter_mut().find(|spec| {
            spec.to_resolved()
                .is_ok_and(|target| same_plugin(&target, &entry.resolved))
        }) {
            let previous = existing.to_resolved()?;
            if let Some(reason) = source_conflict(&previous, &entry.resolved) {
                anyhow::bail!(
                    "Conflict between line {} and pez.toml. {reason}",
                    entry.line
                );
            }
            if previous.plugin_repo != entry.resolved.plugin_repo
                || !should_update_existing(existing, &entry.spec)
            {
                let reason = if existing.source == entry.spec.source {
                    "already configured"
                } else {
                    review = true;
                    "keeping the existing source or selector in pez.toml"
                };
                input.skipped.insert(entry.line, reason.to_owned());
                continue;
            }
            existing.source = entry.spec.source.clone();
        } else {
            after.push(entry.spec.clone());
        }
        planned.push(entry.clone());
    }
    cfg.plugins = Some(after);
    cfg.validate()?;
    let records_present = !planned.is_empty()
        && (has_records(&utils::load_default_fish_config_dir()?)?
            || has_records(&utils::load_fish_config_dir()?)?);
    let plan = MigrationPlan {
        records_present,
        input,
        before,
        cfg,
        cfg_path,
        planned,
        review,
    };
    if review && (args.check || args.force || args.install || plan.input.entries.is_empty()) {
        plan.report();
        anyhow::bail!(
            "Migration is incomplete. Review the listed lines with pez migrate --dry-run before replacing or installing plugins"
        );
    }
    if args.check && !plan.input.entries.is_empty() {
        check_ownership()?;
    }
    if args.install && records_present {
        anyhow::bail!(
            "Found fisher_records. Use pez migrate without --install and verify exclusive ownership before installing in a clean target"
        );
    }
    Ok(plan)
}

fn has_records(dir: &std::path::Path) -> anyhow::Result<bool> {
    match fs::symlink_metadata(dir.join("fisher_records")) {
        Ok(_) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err).context("Cannot inspect fisher_records"),
    }
}

fn check_ownership() -> anyhow::Result<()> {
    let runtime = utils::load_default_fish_config_dir()?;
    let target = utils::load_fish_config_dir()?;
    let (lock, _) = utils::load_optional_lock_file()?;
    let mut roots = vec![&runtime];
    if runtime != target && has_records(&target)? {
        roots.push(&target);
    }
    for root in roots {
        let records = root.join("fisher_records");
        let meta = fs::symlink_metadata(&records).context(
            "Missing or unreadable fisher_records. Ownership is unknown. Compare your full backup",
        )?;
        anyhow::ensure!(meta.is_file(), "Expected regular fisher_records");
        let contents = fs::read_to_string(records).context("Cannot read fisher_records")?;
        let issues = crate::fisher::ownership_issues(&contents, &target, lock.as_ref(), false)
            .map_err(|_| anyhow::anyhow!("Cannot safely inspect fisher_records"))?;
        anyhow::ensure!(
            issues.is_empty(),
            "Review fisher_records. {}",
            issues.join(", ")
        );
    }
    Ok(())
}

impl MigrationPlan {
    fn report(&self) {
        self.input.report_skipped();
        for entry in &self.input.entries {
            if let Some(reason) = entry.revision_warning() {
                warn!("Review fish_plugins line {}: {reason}", entry.line);
            }
        }
    }
}

pub(crate) async fn run(args: &MigrateArgs) -> anyhow::Result<()> {
    info!(
        "{}Reading {}",
        Emoji("📄 ", ""),
        utils::load_fish_config_dir()?
            .join("fish_plugins")
            .display()
    );
    let plan = assess(args)?;
    plan.report();
    if args.check {
        if plan.input.entries.is_empty() {
            info!("No plugins to migrate.");
        } else {
            info!("No unresolved entries or conflicts detected in the current Fisher inventory.");
        }
        return Ok(());
    }
    if plan.input.entries.is_empty() {
        warn!("{}No valid entries to migrate.", Emoji("⚠ ", ""));
        print_next_steps(args, 0, false);
        return Ok(());
    }
    let MigrationPlan {
        cfg,
        cfg_path,
        planned,
        before,
        review,
        records_present,
        ..
    } = plan;
    if args.dry_run {
        info!("{}Dry run: planned updates to pez.toml", Emoji("🧪 ", ""));
        show_changes(&before, cfg.plugins.as_deref().unwrap_or_default())?;
    } else if !planned.is_empty() {
        fs::create_dir_all(utils::load_pez_config_dir()?)?;
        cfg.save(&cfg_path)?;
        info!("{}Updated {}", Emoji("✅ ", ""), cfg_path.display());
        for p in &planned {
            println!("  - {}", describe_spec(&p.spec));
        }
    }
    if records_present {
        warn!(
            "Found fisher_records. Check ownership with pez migrate --check and pez doctor before installing in a clean target."
        );
    }
    if review {
        warn!("Review the listed lines and pez.toml before installing any plugins.");
    }
    if review || records_present {
        return Ok(());
    }
    if planned.is_empty() {
        info!("{}Nothing to update.", Emoji("ℹ ", ""));
    }

    let mut install_executed = false;
    if !args.dry_run && args.install && !planned.is_empty() {
        let targets: Vec<_> = planned
            .iter()
            .map(|entry| InstallTarget::from_raw(entry.raw.clone()))
            .collect();
        let install_args = InstallArgs {
            preview: Default::default(),
            plugins: Some(targets),
            force: false,
            prune: false,
            locked: false,
            offline: false,
        };
        info!("{}Installing migrated plugins...", Emoji("🚀 ", ""));
        crate::cmd::install::run(&install_args).await?;
        install_executed = true;
    }

    print_next_steps(args, planned.len(), install_executed);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config,
        models::{PluginRepo, TargetDir},
        tests_support::env::TestEnvironmentSetup,
    };
    use std::fs;

    struct EnvGuard(Vec<(&'static str, Option<std::ffi::OsString>)>);

    impl EnvGuard {
        fn set(vars: &[(&'static str, std::ffi::OsString)]) -> Self {
            let saved = vars
                .iter()
                .map(|(key, _)| (*key, std::env::var_os(key)))
                .collect::<Vec<_>>();
            for (key, value) in vars {
                unsafe {
                    std::env::set_var(key, value);
                }
            }
            Self(saved)
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            for (key, original) in &self.0 {
                if let Some(value) = original {
                    unsafe {
                        std::env::set_var(key, value);
                    }
                } else {
                    unsafe {
                        std::env::remove_var(key);
                    }
                }
            }
        }
    }

    fn env_vars(env: &TestEnvironmentSetup) -> Vec<(&'static str, std::ffi::OsString)> {
        vec![
            (
                "PEZ_TARGET_DIR",
                env.fish_config_dir.clone().into_os_string(),
            ),
            ("PEZ_CONFIG_DIR", env.config_dir.clone().into_os_string()),
            ("PEZ_DATA_DIR", env.data_dir.clone().into_os_string()),
            (
                "__fish_config_dir",
                env.fish_config_dir.clone().into_os_string(),
            ),
            ("HOME", env._temp_dir.path().to_path_buf().into_os_string()),
            ("PEZ_SUPPRESS_EMIT", "1".into()),
        ]
    }

    fn run_migrate(args: &MigrateArgs) -> anyhow::Result<()> {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(super::run(args))
    }

    #[test]
    fn migrates_versioned_entries() {
        let mut env = TestEnvironmentSetup::new();
        let _lock = crate::tests_support::log::env_lock().lock().unwrap();
        let _guard = EnvGuard::set(&[
            (
                "PEZ_TARGET_DIR",
                env.fish_config_dir.clone().into_os_string(),
            ),
            ("PEZ_CONFIG_DIR", env.config_dir.clone().into_os_string()),
        ]);

        env.setup_config(config::init());

        let fish_plugins_path = env.fish_config_dir.join("fish_plugins");
        fs::write(
            &fish_plugins_path,
            "IlanCosman/tide@v5\njoseluisq/gitnow@2.13.0\n",
        )
        .unwrap();

        let args = MigrateArgs {
            check: false,
            ssh_urls: false,
            dry_run: false,
            force: false,
            install: false,
        };

        run_migrate(&args).unwrap();

        let cfg = config::load(&env.config_path).unwrap();
        let plugins = cfg.plugins.expect("plugins written");
        assert_eq!(plugins.len(), 2);

        let tide = plugins
            .iter()
            .find(|spec| {
                spec.get_plugin_repo()
                    .map(|repo| repo.as_str() == "IlanCosman/tide")
                    .unwrap_or(false)
            })
            .expect("tide entry");
        match &tide.source {
            PluginSource::Repo { version, .. } => {
                assert_eq!(version.as_deref(), Some("v5"));
            }
            other => panic!("expected repo source, got {other:?}"),
        }

        let gitnow = plugins
            .iter()
            .find(|spec| {
                spec.get_plugin_repo()
                    .map(|repo| repo.as_str() == "joseluisq/gitnow")
                    .unwrap_or(false)
            })
            .expect("gitnow entry");
        match &gitnow.source {
            PluginSource::Repo { version, .. } => {
                assert_eq!(version.as_deref(), Some("2.13.0"));
            }
            other => panic!("expected repo source, got {other:?}"),
        }
    }

    #[test]
    fn updates_existing_entry_with_version() {
        let mut env = TestEnvironmentSetup::new();
        let _lock = crate::tests_support::log::env_lock().lock().unwrap();
        let _guard = EnvGuard::set(&[
            (
                "PEZ_TARGET_DIR",
                env.fish_config_dir.clone().into_os_string(),
            ),
            ("PEZ_CONFIG_DIR", env.config_dir.clone().into_os_string()),
        ]);

        let existing_spec = PluginSpec {
            name: Some("gitnow".to_string()),
            source: PluginSource::Repo {
                repo: PluginRepo {
                    host: None,
                    owner: "joseluisq".to_string(),
                    repo: "gitnow".to_string(),
                },
                version: None,
                branch: None,
                tag: None,
                commit: None,
                include_prereleases: None,
            },
        };
        env.setup_config(config::Config {
            plugins: Some(vec![existing_spec]),
        });

        let target = InstallTarget::from_raw("joseluisq/gitnow@2.13.0");
        let resolved = target.resolve().unwrap();
        let spec = PluginSpec::from_resolved(&resolved);
        match spec.source {
            PluginSource::Repo { version, .. } => {
                assert_eq!(version.as_deref(), Some("2.13.0"));
            }
            _ => panic!("expected repo spec"),
        }

        let fish_plugins_path = env.fish_config_dir.join("fish_plugins");
        fs::write(&fish_plugins_path, "joseluisq/gitnow@2.13.0\n").unwrap();

        let args = MigrateArgs {
            check: false,
            ssh_urls: false,
            dry_run: false,
            force: false,
            install: false,
        };
        run_migrate(&args).unwrap();

        let cfg = config::load(&env.config_path).unwrap();
        let plugins = cfg.plugins.expect("plugins written");
        assert_eq!(plugins.len(), 1);

        match &plugins[0].source {
            PluginSource::Repo { version, .. } => {
                assert_eq!(version.as_deref(), Some("2.13.0"));
            }
            other => panic!("expected repo source, got {other:?}"),
        }
    }

    #[test]
    fn updates_existing_pinned_entry_when_ref_changes() {
        let mut env = TestEnvironmentSetup::new();
        let _lock = crate::tests_support::log::env_lock().lock().unwrap();
        let _guard = EnvGuard::set(&[
            (
                "PEZ_TARGET_DIR",
                env.fish_config_dir.clone().into_os_string(),
            ),
            ("PEZ_CONFIG_DIR", env.config_dir.clone().into_os_string()),
        ]);

        let existing_spec = PluginSpec {
            name: Some("gitnow".to_string()),
            source: PluginSource::Repo {
                repo: PluginRepo {
                    host: None,
                    owner: "joseluisq".to_string(),
                    repo: "gitnow".to_string(),
                },
                version: Some("1.0.0".to_string()),
                branch: None,
                tag: None,
                commit: None,
                include_prereleases: None,
            },
        };
        env.setup_config(config::Config {
            plugins: Some(vec![existing_spec]),
        });

        let fish_plugins_path = env.fish_config_dir.join("fish_plugins");
        fs::write(&fish_plugins_path, "joseluisq/gitnow@2.13.0\n").unwrap();

        let args = MigrateArgs {
            check: false,
            ssh_urls: false,
            dry_run: false,
            force: false,
            install: false,
        };
        run_migrate(&args).unwrap();

        let cfg = config::load(&env.config_path).unwrap();
        let plugins = cfg.plugins.expect("plugins written");
        assert_eq!(plugins.len(), 1);

        match &plugins[0].source {
            PluginSource::Repo { version, .. } => {
                assert_eq!(version.as_deref(), Some("2.13.0"));
            }
            other => panic!("expected repo source, got {other:?}"),
        }
        assert_eq!(plugins[0].name.as_deref(), Some("gitnow"));
    }

    #[test]
    fn keeps_existing_version_when_migrated_entry_is_unpinned() {
        let mut env = TestEnvironmentSetup::new();
        let _lock = crate::tests_support::log::env_lock().lock().unwrap();
        let _guard = EnvGuard::set(&[
            (
                "PEZ_TARGET_DIR",
                env.fish_config_dir.clone().into_os_string(),
            ),
            ("PEZ_CONFIG_DIR", env.config_dir.clone().into_os_string()),
        ]);

        let existing_spec = PluginSpec {
            name: None,
            source: PluginSource::Repo {
                repo: PluginRepo {
                    host: None,
                    owner: "IlanCosman".to_string(),
                    repo: "tide".to_string(),
                },
                version: Some("v5".to_string()),
                branch: None,
                tag: None,
                commit: None,
                include_prereleases: None,
            },
        };
        env.setup_config(config::Config {
            plugins: Some(vec![existing_spec]),
        });

        let fish_plugins_path = env.fish_config_dir.join("fish_plugins");
        fs::write(&fish_plugins_path, "IlanCosman/tide\n").unwrap();

        let args = MigrateArgs {
            check: false,
            ssh_urls: false,
            dry_run: false,
            force: false,
            install: false,
        };
        run_migrate(&args).unwrap();

        let cfg = config::load(&env.config_path).unwrap();
        let plugins = cfg.plugins.expect("plugins written");
        assert_eq!(plugins.len(), 1);

        match &plugins[0].source {
            PluginSource::Repo { version, .. } => {
                assert_eq!(version.as_deref(), Some("v5"));
            }
            other => panic!("expected repo source, got {other:?}"),
        }
    }

    #[test]
    fn skips_url_entries_with_ref_suffix() {
        let mut env = TestEnvironmentSetup::new();
        let _lock = crate::tests_support::log::env_lock().lock().unwrap();
        let vars = env_vars(&env);
        let _guard = EnvGuard::set(&vars);

        env.setup_config(config::init());

        let fish_plugins_path = env.fish_config_dir.join("fish_plugins");
        fs::write(
            &fish_plugins_path,
            "owner/valid\nhttps://gitlab.com/foo/bar@branch:main\n",
        )
        .unwrap();

        let args = MigrateArgs {
            check: false,
            ssh_urls: false,
            dry_run: false,
            force: false,
            install: false,
        };
        let (logs, result) = crate::tests_support::log::capture_logs(|| run_migrate(&args));
        assert!(result.is_ok());
        assert!(logs.iter().any(|line| line.contains("URL with a ref")));
        assert!(
            !logs
                .iter()
                .any(|line| line.contains("invalid source or ref"))
        );

        let cfg = config::load(&env.config_path).unwrap();
        let plugins = cfg.plugins.expect("plugins written");
        assert_eq!(plugins.len(), 1);
        assert_eq!(
            plugins[0].get_plugin_repo().unwrap().as_str(),
            "owner/valid"
        );
    }

    #[test]
    fn migrates_ssh_url_entry() {
        let mut env = TestEnvironmentSetup::new();
        let _lock = crate::tests_support::log::env_lock().lock().unwrap();
        let _guard = EnvGuard::set(&[
            (
                "PEZ_TARGET_DIR",
                env.fish_config_dir.clone().into_os_string(),
            ),
            ("PEZ_CONFIG_DIR", env.config_dir.clone().into_os_string()),
        ]);

        env.setup_config(config::Config { plugins: None });

        let fish_plugins_path = env.fish_config_dir.join("fish_plugins");
        fs::write(&fish_plugins_path, "git@bitbucket.org:team/pkg.git\n").unwrap();

        let args = MigrateArgs {
            check: false,
            ssh_urls: false,
            dry_run: false,
            force: false,
            install: false,
        };
        run_migrate(&args).unwrap();

        let cfg = config::load(&env.config_path).unwrap();
        let plugins = cfg.plugins.expect("plugins written");
        assert_eq!(plugins.len(), 1);
        assert_eq!(
            plugins[0].to_resolved().unwrap().source,
            "git@bitbucket.org:team/pkg.git"
        );
        match &plugins[0].source {
            PluginSource::Url { url, .. } => {
                assert_eq!(url, "git@bitbucket.org:team/pkg.git");
            }
            other => panic!("expected Url source, got {other:?}"),
        }
        let repo = plugins[0].get_plugin_repo().unwrap();
        assert_eq!(repo.host.as_deref(), Some("bitbucket.org"));
        assert_eq!(repo.owner, "team");
        assert_eq!(repo.repo, "pkg");
    }

    #[test]
    fn skips_empty_ref_entries() {
        let mut env = TestEnvironmentSetup::new();
        let _lock = crate::tests_support::log::env_lock().lock().unwrap();
        let _guard = EnvGuard::set(&[
            (
                "PEZ_TARGET_DIR",
                env.fish_config_dir.clone().into_os_string(),
            ),
            ("PEZ_CONFIG_DIR", env.config_dir.clone().into_os_string()),
        ]);

        env.setup_config(config::Config { plugins: None });

        let fish_plugins_path = env.fish_config_dir.join("fish_plugins");
        fs::write(&fish_plugins_path, "owner/repo@\n").unwrap();

        let args = MigrateArgs {
            check: false,
            ssh_urls: false,
            dry_run: false,
            force: false,
            install: false,
        };
        assert!(run_migrate(&args).is_err());

        let cfg = config::load(&env.config_path).unwrap();
        assert!(cfg.plugins.is_none());
    }

    #[test]
    fn skips_git_at_url_with_ref_suffix() {
        let mut env = TestEnvironmentSetup::new();
        let _lock = crate::tests_support::log::env_lock().lock().unwrap();
        let _guard = EnvGuard::set(&[
            (
                "PEZ_TARGET_DIR",
                env.fish_config_dir.clone().into_os_string(),
            ),
            ("PEZ_CONFIG_DIR", env.config_dir.clone().into_os_string()),
        ]);

        env.setup_config(config::Config { plugins: None });

        let fish_plugins_path = env.fish_config_dir.join("fish_plugins");
        fs::write(
            &fish_plugins_path,
            "git@bitbucket.org:team/pkg.git@branch:main\n",
        )
        .unwrap();

        let args = MigrateArgs {
            check: false,
            ssh_urls: false,
            dry_run: false,
            force: false,
            install: false,
        };
        let (logs, result) = crate::tests_support::log::capture_logs(|| run_migrate(&args));
        assert!(result.is_err());
        assert!(logs.iter().any(|line| line.contains("URL with a ref")));
        assert!(
            !logs
                .iter()
                .any(|line| line.contains("invalid source or ref"))
        );

        let cfg = config::load(&env.config_path).unwrap();
        assert!(cfg.plugins.is_none());
    }

    #[test]
    fn preserves_custom_url_when_pinned_ref_matches() {
        let mut env = TestEnvironmentSetup::new();
        let _lock = crate::tests_support::log::env_lock().lock().unwrap();
        let _guard = EnvGuard::set(&[
            (
                "PEZ_TARGET_DIR",
                env.fish_config_dir.clone().into_os_string(),
            ),
            ("PEZ_CONFIG_DIR", env.config_dir.clone().into_os_string()),
        ]);

        let existing_spec = PluginSpec {
            name: None,
            source: PluginSource::Url {
                url: "git@bitbucket.org:team/pkg.git".to_string(),
                subdir: None,
                version: Some("2.0.0".to_string()),
                branch: None,
                tag: None,
                commit: None,
                include_prereleases: None,
            },
        };
        env.setup_config(config::Config {
            plugins: Some(vec![existing_spec.clone()]),
        });

        let fish_plugins_path = env.fish_config_dir.join("fish_plugins");
        fs::write(&fish_plugins_path, "bitbucket.org/team/pkg@2.0.0\n").unwrap();

        let args = MigrateArgs {
            check: false,
            ssh_urls: false,
            dry_run: false,
            force: false,
            install: false,
        };
        run_migrate(&args).unwrap();

        let cfg = config::load(&env.config_path).unwrap();
        let plugins = cfg.plugins.expect("plugins written");
        assert_eq!(plugins.len(), 1);
        match &plugins[0].source {
            PluginSource::Url { url, version, .. } => {
                assert_eq!(url, "git@bitbucket.org:team/pkg.git");
                assert_eq!(version.as_deref(), Some("2.0.0"));
            }
            other => panic!("expected Url source, got {other:?}"),
        }
    }

    #[test]
    fn preserves_custom_url_when_incoming_is_unpinned_repo() {
        let mut env = TestEnvironmentSetup::new();
        let _lock = crate::tests_support::log::env_lock().lock().unwrap();
        let _guard = EnvGuard::set(&[
            (
                "PEZ_TARGET_DIR",
                env.fish_config_dir.clone().into_os_string(),
            ),
            ("PEZ_CONFIG_DIR", env.config_dir.clone().into_os_string()),
        ]);

        let existing_spec = PluginSpec {
            name: None,
            source: PluginSource::Url {
                url: "git@bitbucket.org:team/pkg.git".to_string(),
                subdir: None,
                version: None,
                branch: None,
                tag: None,
                commit: None,
                include_prereleases: None,
            },
        };
        env.setup_config(config::Config {
            plugins: Some(vec![existing_spec.clone()]),
        });

        let fish_plugins_path = env.fish_config_dir.join("fish_plugins");
        fs::write(&fish_plugins_path, "bitbucket.org/team/pkg\n").unwrap();

        let args = MigrateArgs {
            check: false,
            ssh_urls: false,
            dry_run: false,
            force: false,
            install: false,
        };
        run_migrate(&args).unwrap();

        let cfg = config::load(&env.config_path).unwrap();
        let plugins = cfg.plugins.expect("plugins written");
        assert_eq!(plugins.len(), 1);
        match &plugins[0].source {
            PluginSource::Url { url, .. } => {
                assert_eq!(url, "git@bitbucket.org:team/pkg.git");
            }
            other => panic!("expected Url source, got {other:?}"),
        }
    }

    #[test]
    fn migrated_ref_suffixes_render() {
        assert_eq!(
            MigratedRef::Version("1.2.3".to_string()).into_suffix(),
            "version:1.2.3"
        );
        assert_eq!(MigratedRef::Tag("v1".to_string()).into_suffix(), "tag:v1");
        assert_eq!(
            MigratedRef::Branch("main".to_string()).into_suffix(),
            "branch:main"
        );
        assert_eq!(
            MigratedRef::Commit("deadbeef".to_string()).into_suffix(),
            "commit:deadbeef"
        );
    }

    #[test]
    fn describe_spec_uses_suffix_and_skips_empty_suffix() {
        let repo = PluginRepo {
            host: None,
            owner: "owner".to_string(),
            repo: "repo".to_string(),
        };
        let with_tag = PluginSpec {
            name: None,
            source: PluginSource::Repo {
                repo: repo.clone(),
                version: None,
                branch: None,
                tag: Some("v1".to_string()),
                commit: None,
                include_prereleases: None,
            },
        };
        assert_eq!(describe_spec(&with_tag), "owner/repo@tag:v1");

        let empty_version = PluginSpec {
            name: None,
            source: PluginSource::Repo {
                repo,
                version: Some(String::new()),
                branch: None,
                tag: None,
                commit: None,
                include_prereleases: None,
            },
        };
        assert_eq!(describe_spec(&empty_version), "owner/repo");
    }

    #[test]
    fn describe_spec_marks_an_empty_source_as_invalid() {
        let spec = PluginSpec {
            name: None,
            source: PluginSource::Url {
                url: String::new(),
                subdir: None,
                version: Some("1.0.0".to_string()),
                branch: None,
                tag: None,
                commit: None,
                include_prereleases: None,
            },
        };
        assert_eq!(describe_spec(&spec), "[invalid source]@version:1.0.0");
    }

    #[test]
    fn should_update_existing_handles_unpinned_sources() {
        let existing = PluginSpec {
            name: None,
            source: PluginSource::Repo {
                repo: PluginRepo {
                    host: None,
                    owner: "owner".to_string(),
                    repo: "repo".to_string(),
                },
                version: None,
                branch: None,
                tag: None,
                commit: None,
                include_prereleases: None,
            },
        };
        let incoming = PluginSpec {
            name: None,
            source: PluginSource::Repo {
                repo: PluginRepo {
                    host: Some("example.com".to_string()),
                    owner: "owner".to_string(),
                    repo: "repo".to_string(),
                },
                version: None,
                branch: None,
                tag: None,
                commit: None,
                include_prereleases: None,
            },
        };
        assert!(should_update_existing(&existing, &incoming));
    }

    #[test]
    fn should_update_existing_preserves_custom_url() {
        let existing = PluginSpec {
            name: None,
            source: PluginSource::Url {
                url: "https://example.com/owner/repo".to_string(),
                subdir: None,
                version: None,
                branch: None,
                tag: None,
                commit: None,
                include_prereleases: None,
            },
        };
        let incoming = PluginSpec {
            name: None,
            source: PluginSource::Repo {
                repo: PluginRepo {
                    host: None,
                    owner: "owner".to_string(),
                    repo: "repo".to_string(),
                },
                version: None,
                branch: None,
                tag: None,
                commit: None,
                include_prereleases: None,
            },
        };
        assert!(!should_update_existing(&existing, &incoming));
    }

    #[test]
    fn should_update_existing_allows_path_updates() {
        let existing = PluginSpec {
            name: None,
            source: PluginSource::Path {
                path: "/tmp/one".to_string(),
                local_id: None,
            },
        };
        let incoming = PluginSpec {
            name: None,
            source: PluginSource::Path {
                path: "/tmp/two".to_string(),
                local_id: None,
            },
        };
        assert!(should_update_existing(&existing, &incoming));
    }

    #[test]
    fn should_update_existing_tracks_ref_changes() {
        let repo = PluginRepo {
            host: None,
            owner: "owner".to_string(),
            repo: "repo".to_string(),
        };
        let existing = PluginSpec {
            name: None,
            source: PluginSource::Repo {
                repo: repo.clone(),
                version: Some("1.0.0".to_string()),
                branch: None,
                tag: None,
                commit: None,
                include_prereleases: None,
            },
        };
        let incoming_same = PluginSpec {
            name: None,
            source: PluginSource::Repo {
                repo: repo.clone(),
                version: Some("1.0.0".to_string()),
                branch: None,
                tag: None,
                commit: None,
                include_prereleases: None,
            },
        };
        let incoming_new = PluginSpec {
            name: None,
            source: PluginSource::Repo {
                repo,
                version: Some("2.0.0".to_string()),
                branch: None,
                tag: None,
                commit: None,
                include_prereleases: None,
            },
        };
        assert!(!should_update_existing(&existing, &incoming_same));
        assert!(should_update_existing(&existing, &incoming_new));
    }

    #[test]
    fn skips_fisher_repo_but_keeps_other_entries() {
        let mut env = TestEnvironmentSetup::new();
        let _lock = crate::tests_support::log::env_lock().lock().unwrap();
        let vars = env_vars(&env);
        let _guard = EnvGuard::set(&vars);

        env.setup_config(config::Config { plugins: None });
        let fish_plugins_path = env.fish_config_dir.join("fish_plugins");
        fs::write(
            &fish_plugins_path,
            "jorgebucaran/fisher\njorgebucaran/other\n",
        )
        .unwrap();

        let args = MigrateArgs {
            check: false,
            ssh_urls: false,
            dry_run: false,
            force: false,
            install: false,
        };
        run_migrate(&args).unwrap();

        let cfg = config::load(&env.config_path).unwrap();
        let plugins = cfg.plugins.expect("plugins written");
        assert!(plugins.iter().any(|spec| {
            spec.get_plugin_repo()
                .map(|repo| repo.as_str() == "jorgebucaran/other")
                .unwrap_or(false)
        }));
        assert!(!plugins.iter().any(|spec| {
            spec.get_plugin_repo()
                .map(|repo| repo.as_str() == "jorgebucaran/fisher")
                .unwrap_or(false)
        }));
    }

    #[test]
    fn ignores_blank_and_comment_lines_without_warning() {
        let mut env = TestEnvironmentSetup::new();
        let _lock = crate::tests_support::log::env_lock().lock().unwrap();
        let vars = env_vars(&env);
        let _guard = EnvGuard::set(&vars);

        env.setup_config(config::init());

        let fish_plugins_path = env.fish_config_dir.join("fish_plugins");
        fs::write(&fish_plugins_path, "# comment\n\nowner/repo\n").unwrap();

        let args = MigrateArgs {
            check: false,
            ssh_urls: false,
            dry_run: false,
            force: false,
            install: false,
        };
        let (logs, result) = crate::tests_support::log::capture_logs(|| run_migrate(&args));
        assert!(result.is_ok());
        assert!(
            !logs
                .iter()
                .any(|line| line.contains("invalid source or ref"))
        );
    }

    #[test]
    fn dry_run_force_does_not_overwrite_config() {
        let mut env = TestEnvironmentSetup::new();
        let _lock = crate::tests_support::log::env_lock().lock().unwrap();
        let vars = env_vars(&env);
        let _guard = EnvGuard::set(&vars);

        let existing_spec = PluginSpec {
            name: None,
            source: PluginSource::Repo {
                repo: PluginRepo {
                    host: None,
                    owner: "owner".to_string(),
                    repo: "keep".to_string(),
                },
                version: None,
                branch: None,
                tag: None,
                commit: None,
                include_prereleases: None,
            },
        };
        env.setup_config(config::Config {
            plugins: Some(vec![existing_spec]),
        });

        let fish_plugins_path = env.fish_config_dir.join("fish_plugins");
        fs::write(&fish_plugins_path, "owner/new@tag:1.0.0\n").unwrap();

        let args = MigrateArgs {
            check: false,
            ssh_urls: false,
            dry_run: true,
            force: true,
            install: false,
        };
        run_migrate(&args).unwrap();

        let cfg = config::load(&env.config_path).unwrap();
        let plugins = cfg.plugins.expect("plugins written");
        assert_eq!(plugins.len(), 1);
        assert_eq!(plugins[0].get_plugin_repo().unwrap().as_str(), "owner/keep");
    }

    #[test]
    fn dry_run_does_not_add_new_entries() {
        let mut env = TestEnvironmentSetup::new();
        let _lock = crate::tests_support::log::env_lock().lock().unwrap();
        let vars = env_vars(&env);
        let _guard = EnvGuard::set(&vars);

        let existing_spec = PluginSpec {
            name: None,
            source: PluginSource::Repo {
                repo: PluginRepo {
                    host: None,
                    owner: "owner".to_string(),
                    repo: "keep".to_string(),
                },
                version: None,
                branch: None,
                tag: None,
                commit: None,
                include_prereleases: None,
            },
        };
        env.setup_config(config::Config {
            plugins: Some(vec![existing_spec]),
        });

        let fish_plugins_path = env.fish_config_dir.join("fish_plugins");
        fs::write(&fish_plugins_path, "owner/new\n").unwrap();

        let args = MigrateArgs {
            check: false,
            ssh_urls: false,
            dry_run: true,
            force: false,
            install: false,
        };
        run_migrate(&args).unwrap();

        let cfg = config::load(&env.config_path).unwrap();
        let plugins = cfg.plugins.expect("plugins written");
        assert_eq!(plugins.len(), 1);
        assert_eq!(plugins[0].get_plugin_repo().unwrap().as_str(), "owner/keep");
    }

    #[test]
    fn dry_run_with_install_does_not_install() {
        let mut env = TestEnvironmentSetup::new();
        let _lock = crate::tests_support::log::env_lock().lock().unwrap();
        let vars = env_vars(&env);
        let _guard = EnvGuard::set(&vars);

        env.setup_config(config::init());

        let source_dir = env._temp_dir.path().join("local-migrate");
        let conf_dir = source_dir.join(TargetDir::ConfD.as_str());
        fs::create_dir_all(&conf_dir).unwrap();
        fs::write(conf_dir.join("local-migrate.fish"), "echo local\n").unwrap();

        let fish_plugins_path = env.fish_config_dir.join("fish_plugins");
        fs::write(&fish_plugins_path, source_dir.to_string_lossy().to_string()).unwrap();

        assert!(!env.lock_file_path.exists());

        let args = MigrateArgs {
            check: false,
            ssh_urls: false,
            dry_run: true,
            force: false,
            install: true,
        };
        run_migrate(&args).unwrap();

        assert!(!env.lock_file_path.exists());
        let installed_file = env
            .fish_config_dir
            .join(TargetDir::ConfD.as_str())
            .join("local-migrate.fish");
        assert!(!installed_file.exists());
    }

    #[test]
    fn dry_run_logs_next_steps() {
        let mut env = TestEnvironmentSetup::new();
        let _lock = crate::tests_support::log::env_lock().lock().unwrap();
        let vars = env_vars(&env);
        let _guard = EnvGuard::set(&vars);

        env.setup_config(config::init());
        let fish_plugins_path = env.fish_config_dir.join("fish_plugins");
        fs::write(&fish_plugins_path, "owner/repo\n").unwrap();

        let args = MigrateArgs {
            check: false,
            ssh_urls: false,
            dry_run: true,
            force: false,
            install: false,
        };
        let (logs, result) = crate::tests_support::log::capture_logs(|| run_migrate(&args));
        assert!(result.is_ok());
        assert!(logs.iter().any(|line| line.contains("Next steps:")));
        assert!(
            logs.iter()
                .any(|line| line.contains("Apply migration: pez migrate"))
        );
        assert!(
            logs.iter()
                .any(|line| line.contains("Install migrated plugins: pez install"))
        );
    }

    #[test]
    fn install_mode_logs_next_steps_after_install() {
        let mut env = TestEnvironmentSetup::new();
        let _lock = crate::tests_support::log::env_lock().lock().unwrap();
        let vars = env_vars(&env);
        let _guard = EnvGuard::set(&vars);

        env.setup_config(config::init());

        let source_dir = env._temp_dir.path().join("local-migrate-install");
        let conf_dir = source_dir.join(TargetDir::ConfD.as_str());
        fs::create_dir_all(&conf_dir).unwrap();
        fs::write(conf_dir.join("local-migrate-install.fish"), "echo local\n").unwrap();

        let fish_plugins_path = env.fish_config_dir.join("fish_plugins");
        fs::write(&fish_plugins_path, source_dir.to_string_lossy().to_string()).unwrap();

        let args = MigrateArgs {
            check: false,
            ssh_urls: false,
            dry_run: false,
            force: false,
            install: true,
        };
        let (logs, result) = crate::tests_support::log::capture_logs(|| run_migrate(&args));
        assert!(result.is_ok());
        assert!(
            logs.iter()
                .any(|line| line.contains("Installing migrated plugins"))
        );
        assert!(logs.iter().any(|line| line.contains("Next steps:")));
        assert!(
            !logs
                .iter()
                .any(|line| line.contains("Install migrated plugins: pez install"))
        );
    }

    #[test]
    fn install_skipped_when_no_planned_changes() {
        let mut env = TestEnvironmentSetup::new();
        let _lock = crate::tests_support::log::env_lock().lock().unwrap();
        let vars = env_vars(&env);
        let _guard = EnvGuard::set(&vars);

        let existing_spec = PluginSpec {
            name: None,
            source: PluginSource::Repo {
                repo: PluginRepo {
                    host: None,
                    owner: "owner".to_string(),
                    repo: "repo".to_string(),
                },
                version: None,
                branch: None,
                tag: None,
                commit: None,
                include_prereleases: None,
            },
        };
        env.setup_config(config::Config {
            plugins: Some(vec![existing_spec]),
        });

        let fish_plugins_path = env.fish_config_dir.join("fish_plugins");
        fs::write(&fish_plugins_path, "owner/repo\n").unwrap();

        assert!(!env.lock_file_path.exists());

        let args = MigrateArgs {
            check: false,
            ssh_urls: false,
            dry_run: false,
            force: false,
            install: true,
        };
        run_migrate(&args).unwrap();

        assert!(!env.lock_file_path.exists());
    }

    #[test]
    fn no_valid_entries_still_logs_next_steps() {
        let mut env = TestEnvironmentSetup::new();
        let _lock = crate::tests_support::log::env_lock().lock().unwrap();
        let vars = env_vars(&env);
        let _guard = EnvGuard::set(&vars);

        env.setup_config(config::init());
        let fish_plugins_path = env.fish_config_dir.join("fish_plugins");
        fs::write(&fish_plugins_path, "jorgebucaran/fisher\n").unwrap();

        let args = MigrateArgs {
            check: false,
            ssh_urls: false,
            dry_run: false,
            force: false,
            install: false,
        };
        let (logs, result) = crate::tests_support::log::capture_logs(|| run_migrate(&args));
        assert!(result.is_ok());
        assert!(
            logs.iter()
                .any(|line| line.contains("No valid entries to migrate"))
        );
        assert!(logs.iter().any(|line| line.contains("Next steps:")));
        assert!(
            logs.iter()
                .any(|line| line.contains("No config changes were applied"))
        );
    }
}
