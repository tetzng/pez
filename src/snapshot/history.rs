use super::{Manifest, Setup, backup, capture, manifest, regular, store};
use crate::{cli::Commands, lock_file, utils};
use anyhow::{Context, Result, ensure};
use serde_derive::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const GENERATIONS: usize = 10;
const MAX_AGE_SECS: u64 = 30 * 24 * 60 * 60;

#[derive(Serialize, Deserialize, Copy, Clone, Debug)]
#[serde(rename_all = "lowercase")]
pub(super) enum Action {
    Install,
    Upgrade,
    Uninstall,
    Pin,
    Unpin,
    Prune,
    Migrate,
    Rollback,
    Restore,
    Repair,
}

impl Action {
    pub(super) fn accepts_missing(self) -> bool {
        matches!(self, Self::Repair | Self::Rollback | Self::Restore)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Completed {
    success: bool,
    changed: bool,
    #[serde(default)]
    before: String,
    after: String,
}

pub(crate) struct Backup {
    dir: PathBuf,
    pub(super) data: Manifest,
}

pub(crate) fn enabled() -> bool {
    std::env::var_os("PEZ_HISTORY").is_some_and(|v| v == "1")
}

pub(crate) fn begin(command: &Commands) -> Result<Option<Backup>> {
    if matches!(command, Commands::Doctor(args) if args.apply) {
        return start(Action::Repair).map(Some);
    }
    if !enabled() {
        return Ok(None);
    }
    let action = match command {
        Commands::Install(args) if !args.preview.dry_run && (args.locked || args.offline) => {
            Action::Repair
        }
        Commands::Install(args) if !args.preview.dry_run => Action::Install,
        Commands::Pin(args) if !args.dry_run => Action::Pin,
        Commands::Unpin { args, .. } if !args.dry_run => Action::Unpin,
        Commands::Upgrade(args) if !args.preview.dry_run => Action::Upgrade,
        Commands::Uninstall(args) if !args.preview.dry_run => Action::Uninstall,
        Commands::Prune(args) if !args.preview.dry_run => Action::Prune,
        Commands::Migrate(args) if !args.read_only() => Action::Migrate,
        _ => return Ok(None),
    };
    start(action).map(Some)
}

pub(super) fn start(action: Action) -> Result<Backup> {
    let time = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let (dir, data) = backup(&format!("auto-{time:020}"), false, Some(action))
        .context("Cannot back up the current setup before this operation")?;
    Ok(Backup { dir, data })
}

fn fingerprint(data: &Manifest) -> Result<String> {
    let bytes = serde_json::to_vec(&data.files)?;
    lock_file::copy_and_hash(&bytes[..], io::sink())
}

impl Backup {
    pub(crate) fn finish(self, success: bool) -> Result<()> {
        let current = capture(None, None)?;
        ensure!(
            self.data.setup == current.setup,
            "Setup changed during operation"
        );
        let after = fingerprint(&current)?;
        let before = fingerprint(&self.data)?;
        let completed = Completed {
            success,
            changed: after != before,
            before,
            after,
        };
        utils::create_state_file(
            &self.dir.join("outcome.json"),
            &serde_json::to_string(&completed)?,
        )?;
        if let Err(err) = expire(self.data.created_at) {
            tracing::warn!("Could not expire old history: {err:#}");
        }
        Ok(())
    }
}

#[derive(Serialize)]
struct Entry {
    id: String,
    created_at: u64,
    command: Action,
    outcome: &'static str,
    #[serde(skip)]
    files: usize,
}

fn outcome(dir: &Path) -> Result<Option<Completed>> {
    let path = dir.join("outcome.json");
    if !path.is_symlink() && !path.try_exists()? {
        return Ok(None);
    }
    Ok(Some(serde_json::from_reader(regular(&path)?)?))
}

fn entries() -> Result<Vec<Entry>> {
    let root = store(false)?;
    let mut entries = Vec::new();
    if !root.try_exists()? {
        return Ok(entries);
    }
    let setup = Setup::current()?;
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let id = entry.file_name().into_string().unwrap_or_default();
        if !id
            .strip_prefix("auto-")
            .is_some_and(|v| v.len() == 20 && v.bytes().all(|c| c.is_ascii_digit()))
        {
            continue;
        }
        let data = manifest(&entry.path())?;
        let Some(command) = data.command else {
            continue;
        };
        if data.setup != setup {
            continue;
        }
        let outcome = match outcome(&entry.path())?.map(|r| (r.success, r.changed)) {
            Some((true, true)) => "success",
            Some((true, false)) => "unchanged",
            Some((false, true)) => "partial",
            Some((false, false)) => "failed",
            None => "incomplete",
        };
        entries.push(Entry {
            id,
            created_at: data.created_at,
            command,
            outcome,
            files: data.files.len(),
        });
    }
    entries.sort_by(|a, b| b.id.cmp(&a.id));
    Ok(entries)
}

pub(crate) fn show(json: bool) -> Result<()> {
    let entries = entries()?;
    if json {
        println!("{}", serde_json::to_string_pretty(&entries)?);
    } else {
        for entry in entries {
            println!(
                "{}  {}  {}",
                entry.id,
                format!("{:?}", entry.command).to_ascii_lowercase(),
                entry.outcome
            );
        }
    }
    Ok(())
}

pub(super) fn latest_change() -> Result<(String, Manifest, Manifest)> {
    let entry = entries()?
        .into_iter()
        .find(|entry| !matches!(entry.outcome, "unchanged" | "failed"))
        .context("No recorded changes to roll back")?;
    let dir = store(false)?.join(&entry.id);
    let outcome =
        outcome(&dir)?.context("Latest operation is incomplete. Inspect recovery records first")?;
    let before = manifest(&dir)?;
    ensure!(
        before.command.is_some() && fingerprint(&before)? == outcome.before,
        "Invalid backup or missing original fingerprint"
    );
    super::restore::validate(&dir, &before)?;
    let current = capture(None, None)?;
    ensure!(
        fingerprint(&current)? == outcome.after,
        "Current files or settings have changed since this operation"
    );
    Ok((entry.id, before, current))
}

fn expire(now: u64) -> Result<()> {
    let root = store(false)?;
    for (index, entry) in entries()?
        .into_iter()
        .filter(|e| e.outcome != "incomplete")
        .enumerate()
    {
        if index < GENERATIONS && now.saturating_sub(entry.created_at) <= MAX_AGE_SECS {
            continue;
        }
        let dir = root.join(entry.id);
        let known = |name: &str| {
            matches!(name, "manifest.json" | "outcome.json")
                || name
                    .parse::<usize>()
                    .is_ok_and(|n| n < entry.files && n.to_string() == name)
        };
        let mut paths = Vec::new();
        for item in fs::read_dir(&dir)? {
            let item = item?;
            ensure!(
                item.file_type()?.is_file() && item.file_name().to_str().is_some_and(known),
                "Unexpected files in an expired backup"
            );
            paths.push(item.path());
        }
        for path in paths {
            fs::remove_file(path)?;
        }
        fs::remove_dir(dir)?;
    }
    Ok(())
}
