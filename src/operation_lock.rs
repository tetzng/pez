use crate::{cli::Commands, utils};
use anyhow::{Context, Result, bail};
use std::{
    collections::BTreeSet,
    fs::{self, File, TryLockError},
    path::{Path, PathBuf},
};

pub(crate) fn acquire(command: &Commands) -> Result<Vec<File>> {
    let mut roots = match command {
        Commands::Snapshot(
            crate::cli::SnapshotCommand::List { .. }
            | crate::cli::SnapshotCommand::Diff { .. }
            | crate::cli::SnapshotCommand::Restore { dry_run: true, .. }
            | crate::cli::SnapshotCommand::Restore {
                replace_managed: true,
                apply: None,
                ..
            },
        ) => return Ok(Vec::new()),
        Commands::Init
        | Commands::Lock {
            command: Some(crate::cli::LockCommand::Migrate { apply: true }),
            ..
        } => vec![utils::load_pez_config_dir()?],
        Commands::Migrate(args) if args.read_only() => return Ok(Vec::new()),
        Commands::Migrate(args) if !args.install && !crate::snapshot::history::enabled() => {
            vec![utils::load_pez_config_dir()?]
        }
        Commands::Pin(args) | Commands::Unpin { args, .. } if args.dry_run => return Ok(Vec::new()),
        Commands::Dev { preview, .. } if preview.dry_run => return Ok(Vec::new()),
        Commands::Sync(args) if !args.apply => return Ok(Vec::new()),
        Commands::Install(args) if args.preview.dry_run => return Ok(Vec::new()),
        Commands::Upgrade(args) if args.preview.dry_run => return Ok(Vec::new()),
        Commands::Uninstall(args) if args.preview.dry_run => return Ok(Vec::new()),
        Commands::Prune(args) if args.preview.dry_run => return Ok(Vec::new()),
        Commands::Doctor(crate::cli::DoctorArgs { apply: true, .. })
        | Commands::Rollback { apply: Some(_), .. }
        | Commands::Snapshot(_)
        | Commands::Dev { .. }
        | Commands::Sync(_)
        | Commands::Install(_)
        | Commands::Uninstall(_)
        | Commands::Pin(_)
        | Commands::Unpin { .. }
        | Commands::Upgrade(_)
        | Commands::Prune(_)
        | Commands::Migrate(_) => vec![
            utils::load_pez_config_dir()?,
            utils::load_fish_config_dir()?,
            utils::load_pez_data_dir()?,
        ],
        Commands::Verify(args) if args.record_unverified => vec![
            utils::load_pez_config_dir()?,
            utils::load_fish_config_dir()?,
        ],
        Commands::List(crate::cli::ListArgs { outdated: true, .. }) | Commands::Outdated { .. } => {
            let cache = utils::load_pez_data_dir()?;
            return if cache.try_exists()? {
                let cache_lock = lock(&cache)?;
                crate::recovery::check()?;
                Ok(vec![cache_lock])
            } else {
                Ok(Vec::new())
            };
        }
        Commands::Rollback { .. }
        | Commands::History { .. }
        | Commands::Diff(_)
        | Commands::Plan { .. }
        | Commands::Config(_)
        | Commands::Lock { .. }
        | Commands::Verify(_)
        | Commands::List(_)
        | Commands::Why(_)
        | Commands::Conflicts(_)
        | Commands::Info { .. }
        | Commands::Themes { .. }
        | Commands::Files(_)
        | Commands::Status(_)
        | Commands::Doctor(_)
        | Commands::Activate(_)
        | Commands::Completions { .. } => return Ok(Vec::new()),
    };
    let config = utils::load_pez_config_dir()?;
    for name in ["pez.toml", "pez-lock.toml"] {
        let path = config.join(name);
        if path.is_symlink()
            && let Ok(target) = path.canonicalize()
            && let Some(parent) = target.parent()
        {
            roots.push(parent.to_owned());
        }
    }

    let mut unique = BTreeSet::<PathBuf>::new();
    for root in roots {
        fs::create_dir_all(&root).with_context(|| format!("Cannot prepare {}", root.display()))?;
        unique.insert(root.canonicalize()?);
    }
    let locks = unique
        .iter()
        .map(|path| lock(path))
        .collect::<Result<_>>()?;
    crate::recovery::check()?;
    Ok(locks)
}

fn lock(root: &Path) -> Result<File> {
    #[cfg(unix)]
    let handle = File::open(root);
    #[cfg(not(unix))]
    let handle = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join(".pez-write.lock"));
    let handle = handle.with_context(|| format!("Cannot open {} for locking", root.display()))?;
    match handle.try_lock() {
        Ok(()) => Ok(handle),
        Err(TryLockError::WouldBlock) => {
            bail!(
                "{} is in use by another pez process. Retry after it exits.",
                root.display()
            )
        }
        Err(TryLockError::Error(err)) => {
            Err(err).with_context(|| format!("Cannot lock {}", root.display()))
        }
    }
}
