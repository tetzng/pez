mod diff;
pub(crate) mod history;
mod restore;
pub(crate) mod rollback;

use crate::{cli::SnapshotCommand, config, lock_file, utils};
use anyhow::{Context, Result, ensure};
use serde_derive::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Setup {
    config: PathBuf,
    target: PathBuf,
}

impl Setup {
    fn current() -> Result<Self> {
        fn root(path: PathBuf) -> Result<PathBuf> {
            Ok(if path.try_exists()? {
                path.canonicalize()?
            } else {
                std::path::absolute(path)?
            })
        }
        Ok(Self {
            config: root(utils::load_pez_config_dir()?)?,
            target: root(utils::load_fish_config_dir()?)?,
        })
    }
}

#[derive(Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Clone)]
#[serde(rename_all = "snake_case")]
enum Key {
    Config,
    Lock,
    Asset(PathBuf),
    Startup,
    FishPlugins,
    FisherRecords,
}

impl Key {
    fn relative_path(&self) -> &Path {
        match self {
            Self::Config => Path::new("pez.toml"),
            Self::Lock => Path::new("pez-lock.toml"),
            Self::Startup => Path::new("config.fish"),
            Self::FishPlugins => Path::new("fish_plugins"),
            Self::FisherRecords => Path::new("fisher_records"),
            Self::Asset(relative) => relative,
        }
    }

    fn path(&self, setup: &Setup) -> Result<PathBuf> {
        let root = match self {
            Self::Config | Self::Lock => &setup.config,
            _ => &setup.target,
        };
        let path = root.join(self.relative_path());
        utils::check_managed_path(root, &path)?;
        Ok(path)
    }
}

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Saved {
    key: Key,
    sha256: String,
    mode: u32,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: u32,
    setup: Setup,
    created_at: u64,
    files: Vec<Saved>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    command: Option<history::Action>,
}

#[derive(Serialize)]
struct Summary {
    name: String,
    created_at: u64,
    files: usize,
}

pub(crate) fn run(command: &SnapshotCommand) -> Result<()> {
    match command {
        SnapshotCommand::Diff { old, new, format } => diff::run(old, new, format.is_some()),
        SnapshotCommand::Create { name, fisher } => create(name, *fisher),
        SnapshotCommand::Restore {
            name,
            dry_run,
            replace_managed,
            apply,
        } => restore::run(name, *dry_run, *replace_managed, apply.as_deref()),
        SnapshotCommand::List { format } => {
            let snapshots = list()?;
            if format.is_some() {
                println!("{}", serde_json::to_string_pretty(&snapshots)?);
            } else {
                for snapshot in snapshots {
                    println!("{}  {} files", snapshot.name, snapshot.files);
                }
            }
            Ok(())
        }
    }
}

fn valid_name(name: &str) -> bool {
    !name.starts_with("auto-")
        && name
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}

fn store(create: bool) -> Result<PathBuf> {
    let root = utils::load_pez_data_dir()?;
    let path = root.join(".pez+snapshots");
    utils::check_managed_path(&root, &path)?;
    if create && !path.try_exists()? {
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new().mode(0o700).create(&path)?;
        }
        #[cfg(not(unix))]
        fs::create_dir(&path)?;
        File::create_new(path.join(".gitignore"))?.write_all(b"*\n")?;
    }
    if path.try_exists()? {
        check_private(&path)?;
    }
    Ok(path)
}

fn check_private(path: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    ensure!(metadata.is_dir(), "Expected a snapshot directory");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ensure!(
            metadata.permissions().mode() & 0o077 == 0,
            "Snapshot directory must be private"
        );
    }
    Ok(())
}

fn regular(path: &Path) -> Result<File> {
    ensure!(
        fs::symlink_metadata(path)?.is_file(),
        "Expected a regular file at {}",
        path.display()
    );
    Ok(File::open(path)?)
}

fn manifest(dir: &Path) -> Result<Manifest> {
    check_private(dir)?;
    let file = regular(&dir.join("manifest.json"))?;
    let data: Manifest = serde_json::from_reader(file).context("Invalid snapshot manifest")?;
    ensure!(data.version == 1, "Unsupported snapshot version");
    Ok(data)
}

fn list() -> Result<Vec<Summary>> {
    let root = store(false)?;
    if !root.try_exists()? {
        return Ok(Vec::new());
    }
    let setup = Setup::current()?;
    let mut result = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name().into_string().unwrap_or_default();
        if !valid_name(&name) {
            continue;
        }
        let data =
            manifest(&entry.path()).with_context(|| format!("Cannot inspect snapshot {name}"))?;
        if data.setup == setup {
            result.push(Summary {
                name,
                created_at: data.created_at,
                files: data.files.len(),
            });
        }
    }
    result.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(a.name.cmp(&b.name)));
    Ok(result)
}

fn mode(file: &File) -> Result<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        Ok(file.metadata()?.permissions().mode() & 0o777)
    }
    #[cfg(not(unix))]
    {
        Ok(u32::from(file.metadata()?.permissions().readonly()))
    }
}

fn save_file(
    data: &mut Manifest,
    dir: Option<&Path>,
    key: Key,
    expected: Option<&str>,
) -> Result<PathBuf> {
    let source = key.path(&data.setup)?;
    let input =
        regular(&source).with_context(|| format!("Cannot snapshot {}", source.display()))?;
    let (blob, sha256) = if let Some(dir) = dir {
        let blob = dir.join(data.files.len().to_string());
        let output = File::create_new(&blob)?;
        let hash = lock_file::copy_and_hash(&input, &output)?;
        output.sync_all()?;
        (blob, hash)
    } else {
        (
            source.clone(),
            lock_file::copy_and_hash(&input, std::io::sink())?,
        )
    };
    if let Some(expected) = expected {
        ensure!(sha256 == expected, "Modified file at {}", source.display());
    }
    data.files.push(Saved {
        key,
        sha256,
        mode: mode(&input)?,
    });
    Ok(blob)
}

fn fisher_assets<'a>(
    records: &Path,
    tracked: impl Iterator<Item = &'a PathBuf>,
) -> Result<Vec<PathBuf>> {
    let target = utils::load_fish_config_dir()?;
    ensure!(
        target == utils::load_default_fish_config_dir()?,
        "Fisher backups require the runtime fish directory as the target"
    );
    let (paths, outside) = crate::fisher::inventory(&fs::read_to_string(records)?, &target)?;
    ensure!(
        outside == 0,
        "Fisher records include files outside the install target"
    );
    ensure!(
        !paths.is_empty(),
        "Fisher records contain no files to back up"
    );
    let case = utils::PathCase::at(&target);
    let mut seen = tracked
        .map(|path| case.key(path))
        .collect::<std::collections::HashSet<_>>();
    let mut extra = Vec::new();
    for path in paths {
        let asset = path.strip_prefix(&target)?;
        if seen.insert(case.key(asset)) {
            extra.push(asset.to_owned());
        }
    }
    Ok(extra)
}

fn save_fisher(data: &mut Manifest, dir: &Path) -> Result<()> {
    let records = save_file(data, Some(dir), Key::FisherRecords, None)
        .context("Fisher backups require a readable fisher_records inventory")?;
    let tracked = data.files.iter().filter_map(|file| match &file.key {
        Key::Asset(path) => Some(path),
        _ => None,
    });
    let assets = fisher_assets(&records, tracked)?;
    save_file(data, Some(dir), Key::FishPlugins, None)?;
    if Key::Startup.path(&data.setup)?.try_exists()? {
        save_file(data, Some(dir), Key::Startup, None)?;
    }
    for asset in assets {
        save_file(data, Some(dir), Key::Asset(asset), None)?;
    }
    Ok(())
}

fn create(name: &str, fisher: bool) -> Result<()> {
    ensure!(
        valid_name(name),
        "Use an alphanumeric snapshot name with optional hyphens or underscores. The auto- prefix is reserved"
    );
    let (_, data) = backup(name, fisher, None)?;
    println!("Saved snapshot {name} ({} files)", data.files.len());
    Ok(())
}

fn capture(dir: Option<&Path>, command: Option<history::Action>) -> Result<Manifest> {
    let mut data = Manifest {
        version: 1,
        setup: Setup::current()?,
        created_at: SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
        files: Vec::new(),
        command,
    };
    if Key::Config.path(&data.setup)?.try_exists()? {
        let saved = save_file(&mut data, dir, Key::Config, None)?;
        config::load(&saved)?;
    }
    if Key::Lock.path(&data.setup)?.try_exists()? {
        let saved = save_file(&mut data, dir, Key::Lock, None)?;
        let lock = lock_file::load(&saved)?;
        lock.index()?;
        for plugin in &lock.plugins {
            plugin.check_source_digest()?;
            for file in &plugin.files {
                let expected = file
                    .sha256
                    .as_deref()
                    .context("Unverified file. Run pez verify before saving a snapshot")?;
                let key = Key::Asset(file.get_path(Path::new("")));
                if (dir.is_none() || command.is_some_and(history::Action::accepts_missing))
                    && !key.path(&data.setup)?.try_exists()?
                {
                    continue;
                }
                save_file(&mut data, dir, key, Some(expected))?;
            }
        }
    }
    Ok(data)
}

fn backup(
    name: &str,
    fisher: bool,
    command: Option<history::Action>,
) -> Result<(PathBuf, Manifest)> {
    let root = store(true)?;
    let dest = root.join(name);
    ensure!(
        !dest.try_exists()? && !dest.is_symlink(),
        "Snapshot already exists"
    );
    let temp = private_dir(&root, ".saving-")?;
    let mut data = capture(Some(temp.path()), command)?;
    if fisher {
        save_fisher(&mut data, temp.path())?;
    }
    ensure!(
        data.command.is_some() || !data.files.is_empty(),
        "No pez state to save"
    );
    let mut file = File::create_new(temp.path().join("manifest.json"))?;
    serde_json::to_writer(&mut file, &data)?;
    file.flush()?;
    file.sync_all()?;
    fs::rename(temp.path(), &dest)?;
    Ok((dest, data))
}

fn private_dir(root: &Path, prefix: &str) -> Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    Ok(builder.prefix(prefix).tempdir_in(root)?)
}
