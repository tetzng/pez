use super::{preview, restore_locked, sync_plugin_files};
use crate::{
    cli::{InstallArgs, PreviewArgs, SyncArgs},
    cmd::{prune, upgrade},
    utils,
};
use anyhow::{Result, ensure};

pub(crate) async fn run(args: &SyncArgs) -> Result<()> {
    crate::recovery::check()?;
    let install = InstallArgs {
        locked: args.locked,
        offline: args.offline,
        prune: args.prune,
        preview: PreviewArgs {
            dry_run: !args.apply,
            json: args.json,
            format: args.format.clone(),
        },
        ..Default::default()
    };
    if install.locked || install.offline {
        return restore_locked(&install, "sync");
    }
    let mut batch = preview::prepare(&install, true).await?;
    let removals = batch.plan.removals();
    batch.plan.operation = "sync";
    batch.plan.report(&install.preview)?;
    if !args.apply {
        return Ok(());
    }
    ensure!(
        utils::load_config()?.0 == batch.config,
        "Configuration changed. Preview again"
    );
    let (mut lock, path) = utils::load_or_create_lock_file()?;
    ensure!(lock == batch.lock, "Lockfile changed. Preview again");
    sync_plugin_files(
        batch.installs,
        &utils::load_pez_data_dir()?,
        &mut lock,
        &path,
        || Ok(()),
    )?;
    upgrade::apply_planned(&batch.upgrades, &batch.config, &mut lock, &path).await?;
    if !removals.is_empty() {
        prune::after_sync(&batch.config, &mut lock, &path, &removals).await?;
    }
    Ok(())
}
