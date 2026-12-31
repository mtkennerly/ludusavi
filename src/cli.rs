mod api;
pub mod parse;
pub(crate) mod ui;

use std::{
    collections::{BTreeSet, HashSet},
    process::Command,
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};

use clap::CommandFactory;
use indicatif::{ParallelProgressIterator, ProgressBar};
use rayon::{
    iter::{IntoParallelRefIterator, ParallelIterator},
    prelude::IndexedParallelIterator,
};

use crate::{
    cli::parse::{Cli, CompletionShell, ConfigSubcommand, ManifestSubcommand, Subcommand},
    cloud::{CloudChange, Rclone, Remote, RemoteSetup},
    lang::{Language, TRANSLATOR},
    notification::DesktopNotification,
    prelude::{
        Error, Finality, StrictPath, SyncDirection, app_dir, get_threads_from_env, initialize_rayon, register_sigint,
        unregister_sigint,
    },
    report::{self, Reporter, report_cloud_changes},
    resource::{
        ResourceFile, SaveableResourceFile,
        cache::Cache,
        config::{BackupFormat, BackupFormats, Config, ZipCompression},
        manifest::Manifest,
    },
    scan::{
        BackupId, DuplicateDetector, Launchers, OperationStepDecision, ScanKind, SteamIndex, SteamShortcuts,
        TitleFinder, TitleQuery, layout::BackupLayout, prepare_backup_target, scan_game_for_backup, semantic,
    },
    watch, wrap,
};

const PROGRESS_BAR_REFRESH_INTERVAL: Duration = Duration::from_millis(50);

pub fn show_error(games: &[String], error: &Error, gui: bool, force: bool) {
    let message = TRANSLATOR.handle_error(error);

    if gui && ui::is_interactive() {
        let _ = ui::alert(games, gui, force, &message);
    } else {
        eprintln!("{message}");
    }
}

fn negatable_flag(on: bool, off: bool, default: bool) -> bool {
    if on {
        true
    } else if off {
        false
    } else {
        default
    }
}

fn resolve_backup_format(
    base: &BackupFormats,
    format: Option<BackupFormat>,
    compression: Option<ZipCompression>,
    compression_level: Option<i32>,
) -> BackupFormats {
    let mut backup_format = base.clone();
    if let Some(format) = format {
        backup_format.chosen = format;
    }
    if let Some(compression) = compression {
        backup_format.zip.compression = compression;
    }
    if let Some(level) = compression_level {
        backup_format
            .compression
            .set_level(&backup_format.zip.compression, level);
    }
    backup_format
}

fn render_schema(format: parse::SerializationFormat, kind: &parse::SchemaSubcommand) -> String {
    let schema = match kind {
        parse::SchemaSubcommand::ApiInput => schemars::schema_for!(api::Input),
        parse::SchemaSubcommand::ApiOutput => schemars::schema_for!(api::Output),
        parse::SchemaSubcommand::GeneralOutput => schemars::schema_for!(report::ApiOutput),
        parse::SchemaSubcommand::Config => schemars::schema_for!(Config),
    };

    match format {
        parse::SerializationFormat::Json => serde_json::to_string_pretty(&schema).unwrap_or_default(),
        parse::SerializationFormat::Yaml => serde_yaml::to_string(&schema).unwrap_or_default(),
    }
}

fn load_manifest(
    config: &Config,
    cache: &mut Cache,
    no_manifest_update: bool,
    try_manifest_update: bool,
) -> Result<Manifest, Error> {
    if no_manifest_update {
        Ok(Manifest::load().unwrap_or_default().with_extensions(config))
    } else if try_manifest_update {
        if let Err(e) = Manifest::update_mut(config, cache, false) {
            eprintln!("{}", TRANSLATOR.handle_error(&e));
        }
        Ok(Manifest::load().unwrap_or_default().with_extensions(config))
    } else {
        Manifest::update_mut(config, cache, false)?;
        Manifest::load().map(|x| x.with_extensions(config))
    }
}

fn parse_game(game: Option<String>) -> Option<String> {
    match game {
        Some(game) => Some(game),
        None => {
            use std::io::IsTerminal;

            let stdin = std::io::stdin();
            if stdin.is_terminal() {
                None
            } else {
                let game = stdin.lines().next().and_then(Result::ok);
                log::debug!("Game from stdin: {:?}", game);
                game
            }
        }
    }
}

fn parse_games(games: Vec<String>) -> Vec<String> {
    if !games.is_empty() {
        games
    } else {
        use std::io::IsTerminal;

        let stdin = std::io::stdin();
        if stdin.is_terminal() {
            vec![]
        } else {
            let games = stdin.lines().map_while(Result::ok).collect();
            log::debug!("Games from stdin: {:?}", games);
            games
        }
    }
}

fn evaluate_games_with(
    default: BTreeSet<String>,
    requested: Vec<String>,
    mut resolve: impl FnMut(&str, &BTreeSet<String>) -> Option<String>,
) -> Result<Vec<String>, Vec<String>> {
    if requested.is_empty() {
        return Ok(default.into_iter().collect());
    }

    let mut valid = BTreeSet::new();
    let mut invalid = BTreeSet::new();

    for game in requested {
        match resolve(&game, &default) {
            Some(found) => {
                valid.insert(found);
            }
            None => {
                invalid.insert(game);
            }
        }
    }

    if !invalid.is_empty() {
        return Err(invalid.into_iter().collect());
    }

    Ok(valid.into_iter().collect())
}

pub fn parse() -> Result<Cli, clap::Error> {
    use clap::Parser;
    Cli::try_parse()
}

#[derive(Default, Debug, PartialEq, Eq)]
struct WatchBackupSummary {
    backed_up_games: BTreeSet<String>,
    failed_games: BTreeSet<String>,
    cloud_sync_failed: bool,
}

fn watch_backup_notification(
    requested_games: &[String],
    summary: &WatchBackupSummary,
    has_error: bool,
) -> DesktopNotification {
    let (title, games): (String, Vec<String>) =
        if !summary.failed_games.is_empty() || summary.cloud_sync_failed || has_error {
            let games = if summary.failed_games.is_empty() {
                requested_games.to_vec()
            } else {
                summary.failed_games.iter().cloned().collect()
            };
            (TRANSLATOR.automatic_backup_failed_label(), games)
        } else if !summary.backed_up_games.is_empty() {
            (
                TRANSLATOR.automatic_backup_completed_label(),
                summary.backed_up_games.iter().cloned().collect(),
            )
        } else {
            (TRANSLATOR.automatic_backup_unchanged_label(), requested_games.to_vec())
        };

    DesktopNotification::new(title, games.join(", "))
}

enum Invocation<'a> {
    Direct,
    Wrapped,
    Watched(&'a mut WatchBackupSummary),
}

pub fn run(sub: Subcommand, no_manifest_update: bool, try_manifest_update: bool, config: Config) -> Result<(), Error> {
    run_inner(sub, no_manifest_update, try_manifest_update, Invocation::Direct, config)
}

fn run_inner(
    sub: Subcommand,
    no_manifest_update: bool,
    try_manifest_update: bool,
    mut invocation: Invocation<'_>,
    mut config: Config,
) -> Result<(), Error> {
    if let Some(threads) = get_threads_from_env().or(config.runtime.threads) {
        initialize_rayon(threads);
    }
    let mut cache = Cache::load().unwrap_or_default().migrate_config(&mut config);
    TRANSLATOR.set_language(config.language);
    let mut failed = false;
    let mut exit_manifest: Option<Arc<Manifest>> = None;
    let mut exit_title_finder = None;
    let mut duplicate_detector = DuplicateDetector::default();

    log::debug!("Config on startup: {config:?}");

    match sub {
        Subcommand::Backup {
            preview,
            path,
            force,
            no_force_cloud_conflict,
            wine_prefix,
            api,
            gui,
            sort,
            format,
            compression,
            compression_level,
            full_limit,
            differential_limit,
            cloud_sync,
            no_cloud_sync,
            dump_registry,
            include_disabled,
            ask_downgrade,
            games,
        } => {
            let games = parse_games(games);

            let mut reporter = if api { Reporter::json() } else { Reporter::standard() };

            let manifest = Arc::new(load_manifest(
                &config,
                &mut cache,
                no_manifest_update,
                try_manifest_update,
            )?);

            let backup_dir = match path {
                None => config.backup.path.clone(),
                Some(p) => p,
            };
            let roots = config.expanded_roots();

            if !ui::confirm(
                &games,
                gui,
                force,
                preview,
                &TRANSLATOR.confirm_backup(&backup_dir, backup_dir.exists(), false),
            )? {
                return Ok(());
            }

            if !preview {
                prepare_backup_target(&backup_dir)?;
            }

            let mut layout = BackupLayout::new(backup_dir.clone());
            let title_finder = TitleFinder::new(&config, Arc::clone(&manifest), layout.restorable_game_set());

            let games_specified = !games.is_empty();
            let games = match title_finder.evaluate_backup_games(|| manifest.primary_titles(), games) {
                Ok(games) => games,
                Err(games) => {
                    reporter.trip_unknown_games(games.clone());
                    reporter.print_failure();
                    return Err(Error::CliUnrecognizedGames { games });
                }
            };
            let title_finder = if games_specified {
                title_finder.for_subjects(&games)
            } else {
                title_finder
            };

            let launchers = Launchers::scan(&roots, &manifest, &games, &title_finder, None);
            let filter = config.backup.filter.clone();
            let toggled_paths = config.backup.toggled_paths.clone();
            let toggled_registry = config.backup.toggled_registry.clone();
            let steam_shortcuts = SteamShortcuts::scan(&title_finder);
            let steam_index = SteamIndex::scan(&roots, &app_dir(), &games, &manifest, &steam_shortcuts);
            let prefix_candidates =
                semantic::PrefixCandidates::new(&config, &manifest, &roots, &launchers, &steam_shortcuts, &games);

            let cloud_sync = negatable_flag(
                cloud_sync && !preview,
                no_cloud_sync,
                config.cloud.synchronize
                    && !preview
                    && crate::cloud::validate_cloud_config(&config, &config.cloud.path).is_ok(),
            );
            let mut should_sync_cloud_after = cloud_sync && !preview;
            let mut should_sync_cloud_after_even_if_unchanged = false;
            if cloud_sync {
                let changes = sync_cloud(
                    &config,
                    &backup_dir,
                    &config.cloud.path,
                    SyncDirection::Upload,
                    Finality::Preview,
                    if games_specified { &games } else { &[] },
                );
                match changes {
                    Ok(changes) => {
                        if !changes.is_empty() {
                            match ui::ask_cloud_conflict(&games, gui, force && !no_force_cloud_conflict, preview)? {
                                Some(direction @ SyncDirection::Download) => {
                                    // We need to download before the new backup
                                    // to keep mapping.yaml in a coherent state.
                                    match sync_cloud(
                                        &config,
                                        &backup_dir,
                                        &config.cloud.path,
                                        direction,
                                        Finality::Final,
                                        if games_specified { &games } else { &[] },
                                    ) {
                                        Ok(_) => {
                                            layout = BackupLayout::new(backup_dir.clone());
                                        }
                                        Err(e) => {
                                            log::error!(
                                                "Failed to resolve save conflict pre-backup with direction {direction:?}: {e:?}"
                                            );
                                            ui::alert(
                                                &games,
                                                gui,
                                                force && !no_force_cloud_conflict,
                                                &TRANSLATOR.unable_to_synchronize_with_cloud(),
                                            )?;
                                            should_sync_cloud_after = false;
                                            reporter.trip_cloud_sync_failed();
                                        }
                                    }
                                }
                                Some(SyncDirection::Upload) => {
                                    // We'll make the new backup first and then sync after.
                                    should_sync_cloud_after_even_if_unchanged = true;
                                }
                                None => {
                                    should_sync_cloud_after = false;
                                    reporter.trip_cloud_conflict();
                                }
                            }
                        }
                    }
                    Err(_) => {
                        should_sync_cloud_after = false;
                        reporter.trip_cloud_sync_failed();
                    }
                }
            }

            let step = |i, name| {
                log::trace!("step {i} / {}: {name}", games.len());
                let Some(game) = manifest.0.get(name) else {
                    log::warn!("[{name}] missing from manifest during backup; skipping");
                    return None;
                };

                let wine_ctx = prefix_candidates.for_game(name, &config);
                let previous = layout.latest_backup(
                    name,
                    ScanKind::Backup,
                    &config.redirects,
                    config.restore.reverse_redirects,
                    &config.restore.toggled_paths,
                    config.backup.only_constructive,
                    wine_ctx.as_ref(),
                );

                if filter.excludes(games_specified, previous.is_some(), &game.cloud) {
                    log::trace!("[{name}] excluded by backup filter");
                    return None;
                }

                let scan_info = scan_game_for_backup(
                    game,
                    name,
                    &roots,
                    &app_dir(),
                    &launchers,
                    &filter,
                    wine_prefix.as_ref(),
                    &toggled_paths,
                    &toggled_registry,
                    previous.as_ref(),
                    &config.redirects,
                    config.restore.reverse_redirects,
                    &steam_shortcuts,
                    config.backup.only_constructive,
                    &steam_index,
                );
                let ignored = !&config.is_game_enabled_for_backup(name) && !games_specified && !include_disabled;
                let decision = if ignored {
                    OperationStepDecision::Ignored
                } else {
                    OperationStepDecision::Processed
                };
                let backup_format =
                    || resolve_backup_format(&config.backup.format, format, compression, compression_level);
                let retention = config
                    .backup_retention_for_game(name)
                    .with_limits(full_limit, differential_limit);
                let backup_info = if preview || ignored {
                    None
                } else if ask_downgrade
                    && previous
                        .map(|x| scan_info.is_downgraded_backup(x.when))
                        .unwrap_or_default()
                {
                    match ui::confirm_with_question(
                        &[name.to_string()],
                        gui,
                        false,
                        preview,
                        &TRANSLATOR.backup_is_newer_than_current_data(),
                        &TRANSLATOR.back_up_one_game_confirm(name),
                    ) {
                        Ok(true) => layout.game_layout(name).back_up(
                            &scan_info,
                            &chrono::Utc::now(),
                            &backup_format(),
                            retention,
                            config.backup.only_constructive,
                        ),
                        Ok(false) | Err(_) => None,
                    }
                } else {
                    layout.game_layout(name).back_up(
                        &scan_info,
                        &chrono::Utc::now(),
                        &backup_format(),
                        retention,
                        config.backup.only_constructive,
                    )
                };
                log::trace!("step {i} completed");
                if !scan_info.can_report_game() {
                    None
                } else {
                    let display_title = config.display_name(name);
                    Some((display_title, scan_info, backup_info, decision))
                }
            };

            log::info!("beginning backup with {} steps", games.len());

            let mut info: Vec<_> = if ask_downgrade {
                // Don't parallelize to avoid dialog spam.
                // Don't show progress bar because it blocks the prompt.
                games.iter().enumerate().filter_map(|(i, name)| step(i, name)).collect()
            } else {
                games
                    .par_iter()
                    .enumerate()
                    .progress_with(scan_progress_bar(games.len() as u64))
                    .filter_map(|(i, name)| step(i, name))
                    .collect()
            };
            log::info!("completed backup");

            if should_sync_cloud_after {
                let changed_games: Vec<_> = info
                    .par_iter()
                    .filter(|(_, scan_info, backup_info, decision)| {
                        crate::cloud::should_upload_after_backup(
                            &layout,
                            scan_info,
                            backup_info.as_ref(),
                            decision,
                            should_sync_cloud_after_even_if_unchanged,
                        )
                    })
                    .map(|(_, scan_info, _, _)| scan_info.game_name.clone())
                    .collect();
                if !changed_games.is_empty() {
                    let sync_result = sync_cloud(
                        &config,
                        &backup_dir,
                        &config.cloud.path,
                        SyncDirection::Upload,
                        Finality::Final,
                        &changed_games,
                    );
                    if sync_result.is_err() {
                        reporter.trip_cloud_sync_failed();
                        if let Invocation::Watched(summary) = &mut invocation {
                            summary.cloud_sync_failed = true;
                        }
                    }
                }
            }

            for (_, scan_info, _, _) in info.iter() {
                duplicate_detector.add_game(
                    scan_info,
                    config.is_game_enabled_for_operation(&scan_info.game_name, ScanKind::Backup),
                );
            }

            let sort = sort.map(From::from).unwrap_or_else(|| config.backup.sort.clone());
            info.sort_by(
                |(name1, scan_info1, backup_info1, ..), (name2, scan_info2, backup_info2, ..)| {
                    crate::scan::compare_games(
                        sort.key,
                        &config,
                        name1,
                        scan_info1,
                        backup_info1.as_ref(),
                        name2,
                        scan_info2,
                        backup_info2.as_ref(),
                    )
                },
            );
            if sort.reversed {
                info.reverse();
            }

            for (name, scan_info, backup_info, decision) in &info {
                if let Invocation::Watched(summary) = &mut invocation
                    && let Some(backup_info) = backup_info.as_ref()
                {
                    if backup_info.successful() {
                        summary.backed_up_games.insert(scan_info.game_name.clone());
                    } else {
                        summary.failed_games.insert(scan_info.game_name.clone());
                    }
                }
                if !reporter.add_game(
                    name,
                    scan_info,
                    backup_info.as_ref(),
                    decision,
                    &duplicate_detector,
                    dump_registry,
                ) {
                    failed = true;
                }
            }
            reporter.print(&backup_dir);
            exit_manifest = Some(manifest);
            exit_title_finder = Some(title_finder);
        }
        Subcommand::Restore {
            preview,
            path,
            force,
            no_force_cloud_conflict,
            api,
            gui,
            sort,
            backup,
            cloud_sync,
            no_cloud_sync,
            dump_registry,
            include_disabled,
            ask_downgrade,
            games,
        } => {
            let games = parse_games(games);

            let mut reporter = if api { Reporter::json() } else { Reporter::standard() };

            let restore_dir = match path {
                None => config.restore.path.clone(),
                Some(p) => p,
            };

            if !ui::confirm(
                &games,
                gui,
                force,
                preview,
                &TRANSLATOR.confirm_restore(&restore_dir, false),
            )? {
                return Ok(());
            }

            let mut layout = BackupLayout::new(restore_dir.clone());

            if backup.is_some() && games.len() != 1 {
                return Err(Error::CliBackupIdWithMultipleGames);
            }
            let backup_id = backup.as_ref().map(|x| BackupId::Named(x.clone()));

            let manifest = Arc::new(load_manifest(&config, &mut cache, true, false).unwrap_or_default());
            let mut title_finder = TitleFinder::new(&config, Arc::clone(&manifest), layout.restorable_game_set());

            let games_specified = !games.is_empty();
            let mut games = match title_finder.evaluate_games(|| layout.restorable_game_set(), games) {
                Ok(games) => games,
                Err(games) => {
                    reporter.trip_unknown_games(games.clone());
                    reporter.print_failure();
                    return Err(Error::CliUnrecognizedGames { games });
                }
            };
            if games_specified {
                title_finder = title_finder.for_subjects(&games);
            }

            let cloud_sync = negatable_flag(
                cloud_sync && !preview,
                no_cloud_sync,
                config.cloud.synchronize
                    && !preview
                    && crate::cloud::validate_cloud_config(&config, &config.cloud.path).is_ok(),
            );
            if cloud_sync {
                let changes = sync_cloud(
                    &config,
                    &restore_dir,
                    &config.cloud.path,
                    SyncDirection::Upload,
                    Finality::Preview,
                    if games_specified { &games } else { &[] },
                );
                match changes {
                    Ok(changes) => {
                        if !changes.is_empty() {
                            match ui::ask_cloud_conflict(&games, gui, force && !no_force_cloud_conflict, preview)? {
                                Some(direction) => {
                                    match sync_cloud(
                                        &config,
                                        &restore_dir,
                                        &config.cloud.path,
                                        direction,
                                        Finality::Final,
                                        if games_specified { &games } else { &[] },
                                    ) {
                                        Ok(_) if direction == SyncDirection::Download => {
                                            layout = BackupLayout::new(restore_dir.clone());
                                            title_finder = TitleFinder::new(
                                                &config,
                                                Arc::clone(&manifest),
                                                layout.restorable_game_set(),
                                            );
                                            if games_specified {
                                                title_finder = title_finder.for_subjects(&games);
                                            } else {
                                                games = layout.restorable_game_set().into_iter().collect();
                                            }
                                        }
                                        Ok(_) => {}
                                        Err(e) => {
                                            log::error!(
                                                "Failed to resolve save conflict pre-restore with direction {direction:?}: {e:?}"
                                            );
                                            ui::alert(
                                                &games,
                                                gui,
                                                force && !no_force_cloud_conflict,
                                                &TRANSLATOR.unable_to_synchronize_with_cloud(),
                                            )?;
                                            reporter.trip_cloud_sync_failed();
                                        }
                                    }
                                }
                                None => {
                                    reporter.trip_cloud_conflict();
                                }
                            }
                        }
                    }
                    Err(_) => {
                        reporter.trip_cloud_sync_failed();
                    }
                }
            }

            let prefix_candidates = semantic::PrefixCandidates::scan(&config, &manifest, &title_finder, &games);

            let step = |i, name| {
                log::trace!("step {i} / {}: {name}", games.len());
                let mut layout = layout.game_layout(name);

                let wine_ctx = prefix_candidates.for_game(name, &config);
                let scan_info = layout.scan_for_restoration(
                    name,
                    backup_id.as_ref().unwrap_or(&BackupId::Latest),
                    &config.redirects,
                    config.restore.reverse_redirects,
                    &config.restore.toggled_paths,
                    &config.restore.toggled_registry,
                    wine_ctx.as_ref(),
                );

                let ignored = !&config.is_game_enabled_for_restore(name) && !games_specified && !include_disabled;
                let decision = if ignored {
                    OperationStepDecision::Ignored
                } else {
                    OperationStepDecision::Processed
                };

                if let Some(backup) = &backup
                    && let Some(BackupId::Named(scanned_backup)) = scan_info.backup.as_ref().map(|x| x.id())
                    && backup != &scanned_backup
                {
                    log::trace!("step {i} completed (backup mismatch)");
                    let display_title = config.display_name(name);
                    return Some((
                        display_title,
                        scan_info,
                        Default::default(),
                        decision,
                        Some(Err(Error::CliInvalidBackupId)),
                    ));
                }

                let restore_info = if scan_info.backup.is_none() || preview || ignored {
                    None
                } else if ask_downgrade && scan_info.is_downgraded_restore() {
                    match ui::confirm_with_question(
                        &[name.to_string()],
                        gui,
                        false,
                        preview,
                        &TRANSLATOR.backup_is_older_than_current_data(),
                        &TRANSLATOR.restore_one_game_confirm(name),
                    ) {
                        Ok(true) => Some(layout.restore(&scan_info, &config.restore.toggled_registry)),
                        Ok(false) | Err(_) => None,
                    }
                } else {
                    Some(layout.restore(&scan_info, &config.restore.toggled_registry))
                };
                log::trace!("step {i} completed");
                if !scan_info.can_report_game_with_result(restore_info.as_ref()) {
                    None
                } else {
                    let display_title = config.display_name(name);
                    Some((display_title, scan_info, restore_info, decision, None))
                }
            };

            log::info!("beginning restore with {} steps", games.len());

            let mut info: Vec<_> = if ask_downgrade {
                // Don't parallelize to avoid dialog spam.
                // Don't show progress bar because it blocks the prompt.
                games.iter().enumerate().filter_map(|(i, name)| step(i, name)).collect()
            } else {
                games
                    .par_iter()
                    .enumerate()
                    .progress_with(scan_progress_bar(games.len() as u64))
                    .filter_map(|(i, name)| step(i, name))
                    .collect()
            };
            log::info!("completed restore");

            for (_, scan_info, _, _, failure) in info.iter() {
                if let Some(failure) = failure {
                    return failure.clone();
                }
                duplicate_detector.add_game(
                    scan_info,
                    config.is_game_enabled_for_operation(&scan_info.game_name, ScanKind::Restore),
                );
            }

            let sort = sort.map(From::from).unwrap_or_else(|| config.restore.sort.clone());
            info.sort_by(
                |(name1, scan_info1, backup_info1, ..), (name2, scan_info2, backup_info2, ..)| {
                    crate::scan::compare_games(
                        sort.key,
                        &config,
                        name1,
                        scan_info1,
                        backup_info1.as_ref(),
                        name2,
                        scan_info2,
                        backup_info2.as_ref(),
                    )
                },
            );
            if sort.reversed {
                info.reverse();
            }

            for (name, scan_info, backup_info, decision, _) in info {
                if !reporter.add_game(
                    name,
                    &scan_info,
                    backup_info.as_ref(),
                    &decision,
                    &duplicate_detector,
                    dump_registry,
                ) {
                    failed = true;
                }
            }
            reporter.print(&restore_dir);
            exit_manifest = Some(manifest);
            exit_title_finder = Some(title_finder);
        }
        Subcommand::Complete { shell } => {
            let clap_shell = match shell {
                CompletionShell::Bash => clap_complete::Shell::Bash,
                CompletionShell::Fish => clap_complete::Shell::Fish,
                CompletionShell::Zsh => clap_complete::Shell::Zsh,
                CompletionShell::PowerShell => clap_complete::Shell::PowerShell,
                CompletionShell::Elvish => clap_complete::Shell::Elvish,
            };
            clap_complete::generate(
                clap_shell,
                &mut Cli::command(),
                env!("CARGO_PKG_NAME"),
                &mut std::io::stdout(),
            )
        }
        Subcommand::Backups { sub, path, api, games } => match sub {
            Some(parse::BackupsSubcommand::Edit {
                path,
                backup,
                lock,
                unlock,
                comment,
                game,
            }) => {
                let backup = backup.map(BackupId::Named).unwrap_or(BackupId::Latest);

                let Some(game) = parse_game(game) else {
                    return Err(Error::GameIsUnrecognized);
                };

                let restore_dir = match path {
                    None => config.restore.path.clone(),
                    Some(p) => p,
                };

                let layout = BackupLayout::new(restore_dir.clone());
                let manifest = Arc::new(load_manifest(&config, &mut cache, true, false).unwrap_or_default());
                let title_finder = TitleFinder::new(&config, Arc::clone(&manifest), layout.restorable_game_set());

                let Some(game) = title_finder.find_one_by_name(&game) else {
                    return Err(Error::GameIsUnrecognized);
                };

                let mut layout = layout.game_layout(&game);
                layout.validate_id(&backup)?;

                if lock {
                    layout.set_backup_locked(&backup, true);
                }
                if unlock {
                    layout.set_backup_locked(&backup, false);
                }
                if let Some(comment) = comment {
                    layout.set_backup_comment(&backup, &comment);
                }
                layout.save()?;
                exit_manifest = Some(manifest);
                exit_title_finder = Some(title_finder);
            }
            None => {
                let games = parse_games(games);

                let mut reporter = if api { Reporter::json() } else { Reporter::standard() };
                reporter.suppress_overall();

                let restore_dir = match path {
                    None => config.restore.path.clone(),
                    Some(p) => p,
                };

                let layout = BackupLayout::new(restore_dir.clone());
                // Listing every backup needs no name lookup, so skip loading the manifest.
                let games = if games.is_empty() {
                    layout.restorable_game_set().into_iter().collect()
                } else {
                    let manifest = Arc::new(load_manifest(&config, &mut cache, true, false).unwrap_or_default());
                    let title_finder = TitleFinder::new(&config, Arc::clone(&manifest), layout.restorable_game_set());
                    let games = match title_finder.evaluate_games(BTreeSet::new, games) {
                        Ok(games) => games,
                        Err(games) => {
                            reporter.trip_unknown_games(games.clone());
                            reporter.print_failure();
                            return Err(Error::CliUnrecognizedGames { games });
                        }
                    };
                    exit_manifest = Some(manifest);
                    exit_title_finder = Some(title_finder);
                    games
                };

                let info: Vec<_> = games
                    .par_iter()
                    .progress_count(games.len() as u64)
                    .map(|name| {
                        let mut layout = layout.game_layout(name);
                        let backups = layout.get_backups();
                        let display_title = config.display_name(name);
                        let backup_dir = layout.path;
                        (name, display_title, backup_dir, backups)
                    })
                    .collect();

                for (name, display_title, backup_dir, backups) in info {
                    reporter.add_backups(name, display_title, backup_dir, &backups);
                }
                reporter.print(&restore_dir);
            }
        },
        Subcommand::Validate { path, api, games } => {
            let path = path.unwrap_or_else(|| config.restore.path.clone());
            if !path.is_dir() {
                return Err(Error::RestorationSourceInvalid { path });
            }

            let mut reporter = if api { Reporter::json() } else { Reporter::standard() };
            reporter.suppress_overall();

            let layout = BackupLayout::new(path.clone());
            let mut manifest = None;
            let selected =
                evaluate_games_with(layout.validatable_game_set(), parse_games(games), |name, discovered| {
                    if let Some(found) = discovered.get(name) {
                        return Some(found.clone());
                    }
                    if let Some(found) = layout.find_invalid_game(name) {
                        return Some(found);
                    }
                    let manifest = manifest
                        .get_or_insert_with(|| load_manifest(&config, &mut cache, true, false).unwrap_or_default());
                    let target = manifest.resolve_alias(name)?;
                    discovered
                        .get(target)
                        .cloned()
                        .or_else(|| layout.find_invalid_game(target))
                });
            exit_manifest = manifest.map(Arc::new);
            let games = match selected {
                Ok(games) => games,
                Err(games) => {
                    reporter.trip_unknown_games(games.clone());
                    reporter.print_failure();
                    return Err(Error::CliUnrecognizedGames { games });
                }
            };

            log::info!("beginning validation with {} steps", games.len());
            let info: Vec<_> = games
                .par_iter()
                .enumerate()
                .progress_with(scan_progress_bar(games.len() as u64))
                .map(|(i, name)| {
                    log::trace!("step {i} / {}: {name}", games.len());
                    let valid = layout.validate_game(name, BackupId::Latest);
                    let display_title = config.display_name(name);
                    log::trace!("step {i} completed");
                    (name, display_title, valid)
                })
                .collect();
            log::info!("completed validation");

            for (name, display_title, valid) in info {
                reporter.add_validation(name, display_title, valid);
                failed |= !valid;
            }
            reporter.print(&path);
        }
        Subcommand::Find {
            api,
            multiple,
            path,
            backup,
            restore,
            steam_id,
            gog_id,
            lutris_id,
            normalized,
            fuzzy,
            disabled,
            partial,
            names,
        } => {
            let names = parse_games(names);

            let mut reporter = if api { Reporter::json() } else { Reporter::standard() };
            reporter.suppress_overall();

            let manifest = Arc::new(load_manifest(
                &config,
                &mut cache,
                no_manifest_update,
                try_manifest_update,
            )?);

            let restore_dir = match path {
                None => config.restore.path.clone(),
                Some(p) => p,
            };
            let layout = BackupLayout::new(restore_dir.clone());

            let title_finder = TitleFinder::new(&config, Arc::clone(&manifest), layout.restorable_game_set());
            let found = title_finder.find(TitleQuery {
                multiple,
                names: names.clone(),
                steam_id,
                gog_id,
                lutris_id: lutris_id.clone(),
                normalized,
                fuzzy,
                backup,
                restore,
                disabled,
                partial,
            });
            reporter.add_found_titles(&found);

            if found.is_empty() {
                let invalid = unrecognized_find_queries(names, steam_id, gog_id, lutris_id);
                reporter.trip_unknown_games(invalid.clone());
                reporter.print_failure();
                return Err(Error::CliUnrecognizedGames { games: invalid });
            }

            reporter.print(&restore_dir);
            exit_manifest = Some(manifest);
            exit_title_finder = Some(title_finder);
        }
        Subcommand::Manifest { sub: manifest_sub } => match manifest_sub {
            ManifestSubcommand::Show { api } => {
                let manifest = load_manifest(&config, &mut cache, true, false).unwrap_or_default();

                if api {
                    println!("{}", serde_json::to_string(&manifest).unwrap());
                } else {
                    println!("{}", serde_yaml::to_string(&manifest).unwrap());
                }
                exit_manifest = Some(Arc::new(manifest));
            }
            ManifestSubcommand::Update { force } => {
                Manifest::update_mut(&config, &mut cache, force)?;
            }
        },
        Subcommand::Config { sub: config_sub } => match config_sub {
            ConfigSubcommand::Path => {
                println!("{}", Config::path().render());
            }
            ConfigSubcommand::Show { api, default } => {
                if default {
                    config = Config::default();
                }

                if api {
                    println!("{}", serde_json::to_string(&config).unwrap());
                } else {
                    println!("{}", serde_yaml::to_string(&config).unwrap());
                }
            }
        },
        Subcommand::Cloud { sub: cloud_sub } => match cloud_sub {
            parse::CloudSubcommand::Set { sub } => match sub {
                parse::CloudSetSubcommand::None => {
                    config.cloud.remote = None;
                    config.save();
                }
                parse::CloudSetSubcommand::Custom { id } => {
                    configure_cloud(&mut config, Remote::Custom { id })?;
                }
                parse::CloudSetSubcommand::Box => {
                    configure_cloud(
                        &mut config,
                        Remote::Box {
                            id: Remote::generate_id(),
                        },
                    )?;
                }
                parse::CloudSetSubcommand::Dropbox => {
                    configure_cloud(
                        &mut config,
                        Remote::Dropbox {
                            id: Remote::generate_id(),
                        },
                    )?;
                }
                parse::CloudSetSubcommand::Ftp {
                    host,
                    port,
                    username,
                    password,
                } => {
                    configure_cloud(
                        &mut config,
                        Remote::Ftp {
                            id: Remote::generate_id(),
                            host,
                            port,
                            username,
                            password,
                        },
                    )?;
                }
                parse::CloudSetSubcommand::GoogleDrive => {
                    configure_cloud(
                        &mut config,
                        Remote::GoogleDrive {
                            id: Remote::generate_id(),
                        },
                    )?;
                }
                parse::CloudSetSubcommand::OneDrive => {
                    configure_cloud(
                        &mut config,
                        Remote::OneDrive {
                            id: Remote::generate_id(),
                        },
                    )?;
                }
                parse::CloudSetSubcommand::Smb {
                    host,
                    port,
                    username,
                    password,
                } => {
                    configure_cloud(
                        &mut config,
                        Remote::Smb {
                            id: Remote::generate_id(),
                            host,
                            port,
                            username,
                            password,
                        },
                    )?;
                }
                parse::CloudSetSubcommand::WebDav {
                    url,
                    username,
                    password,
                    provider,
                } => {
                    configure_cloud(
                        &mut config,
                        Remote::WebDav {
                            id: Remote::generate_id(),
                            url,
                            username,
                            password,
                            provider,
                        },
                    )?;
                }
            },
            parse::CloudSubcommand::Upload {
                local,
                cloud,
                force,
                preview,
                api,
                gui,
                games,
            } => {
                let games = parse_games(games);

                let local = local.unwrap_or(config.backup.path.clone());
                let cloud = cloud.unwrap_or(config.cloud.path.clone());

                let finality = if preview { Finality::Preview } else { Finality::Final };
                let direction = SyncDirection::Upload;

                let games = if games.is_empty() {
                    vec![]
                } else {
                    let manifest = Arc::new(load_manifest(&config, &mut cache, true, false).unwrap_or_default());
                    let (games, title_finder) = match resolve_cloud_games(&config, Arc::clone(&manifest), &local, games)
                    {
                        Ok(result) => result,
                        Err(games) => {
                            let mut reporter = if api { Reporter::json() } else { Reporter::standard() };
                            reporter.trip_unknown_games(games.clone());
                            reporter.print_failure();
                            return Err(Error::CliUnrecognizedGames { games });
                        }
                    };
                    exit_manifest = Some(manifest);
                    exit_title_finder = title_finder;
                    games
                };

                if !ui::confirm(
                    &games,
                    gui,
                    force,
                    finality.preview(),
                    &TRANSLATOR.confirm_cloud_upload(&local.render(), &cloud),
                )? {
                    return Ok(());
                }

                let changes = sync_cloud(&config, &local, &cloud, direction, finality, &games)?;
                report_cloud_changes(&changes, api);
            }
            parse::CloudSubcommand::Download {
                local,
                cloud,
                force,
                preview,
                api,
                gui,
                games,
            } => {
                let games = parse_games(games);

                let local = local.unwrap_or(config.backup.path.clone());
                let cloud = cloud.unwrap_or(config.cloud.path.clone());

                let finality = if preview { Finality::Preview } else { Finality::Final };
                let direction = SyncDirection::Download;

                let games = if games.is_empty() {
                    vec![]
                } else {
                    let manifest = Arc::new(load_manifest(&config, &mut cache, true, false).unwrap_or_default());
                    let (games, title_finder) = match resolve_cloud_games(&config, Arc::clone(&manifest), &local, games)
                    {
                        Ok(result) => result,
                        Err(games) => {
                            let mut reporter = if api { Reporter::json() } else { Reporter::standard() };
                            reporter.trip_unknown_games(games.clone());
                            reporter.print_failure();
                            return Err(Error::CliUnrecognizedGames { games });
                        }
                    };
                    exit_manifest = Some(manifest);
                    exit_title_finder = title_finder;
                    games
                };

                if !ui::confirm(
                    &games,
                    gui,
                    force,
                    finality.preview(),
                    &TRANSLATOR.confirm_cloud_download(&local.render(), &cloud),
                )? {
                    return Ok(());
                }

                let changes = sync_cloud(&config, &local, &cloud, direction, finality, &games)?;
                report_cloud_changes(&changes, api);
            }
        },
        Subcommand::Wrap {
            name_source,
            force,
            force_backup,
            force_restore,
            no_backup,
            no_restore,
            no_force_cloud_conflict,
            gui,
            path,
            format,
            compression,
            compression_level,
            full_limit,
            differential_limit,
            cloud_sync,
            no_cloud_sync,
            ask_downgrade,
            commands,
        } => {
            let manifest = Arc::new(load_manifest(
                &config,
                &mut cache,
                no_manifest_update,
                try_manifest_update,
            )?);
            let restore_dir = path.clone().unwrap_or_else(|| config.restore.path.clone());
            let layout = BackupLayout::new(restore_dir);
            let title_finder = TitleFinder::new(&config, Arc::clone(&manifest), layout.restorable_game_set());
            let preview = false;

            let force_backup = force || force_backup;
            let force_restore = force || force_restore;

            // Determine raw game identifiers
            let wrap_game_info = if let Some(name) = name_source.name.as_ref() {
                Some(wrap::WrapGameInfo {
                    name: Some(name.clone()),
                    ..Default::default()
                })
            } else if let Some(infer) = name_source.infer {
                let roots = config.expanded_roots();
                match infer {
                    parse::Launcher::Heroic => wrap::heroic::infer_game_from_heroic(&roots),
                    parse::Launcher::Lutris => wrap::lutris::infer(),
                    parse::Launcher::Steam => wrap::infer_game_from_steam(),
                }
            } else {
                unreachable!();
            };
            log::debug!("Wrap game info: {:?}", wrap_game_info);

            // Check game identifiers against the manifest
            //
            // e.g. "Slain: Back From Hell" from legendary to "Slain: Back from
            // Hell" as known to ludusavi
            let game_name = wrap_game_info.clone().and_then(|info| {
                let names = info.name.map(|x| vec![x]).unwrap_or_default();
                title_finder.find_one(TitleQuery {
                    names,
                    steam_id: info.steam_id,
                    gog_id: info.gog_id,
                    normalized: true,
                    ..Default::default()
                })
            });
            let games = game_name.as_ref().map(|game| vec![game.clone()]).unwrap_or_default();
            log::debug!("Title finder result: {:?}", game_name);

            match game_name.as_ref() {
                Some(game_name) => {
                    wrap::lutris::save_normalized_title(game_name.clone());
                }
                None => {
                    if !ui::confirm_with_question(
                        &games,
                        gui,
                        force,
                        preview,
                        &TRANSLATOR.game_is_unrecognized(),
                        &TRANSLATOR.launch_game_after_error(),
                    )? {
                        return Ok(());
                    }
                }
            }

            // Restore
            // TODO: Detect if saves are unchanged and skip the question?
            'restore: {
                if no_restore {
                    break 'restore;
                }

                let Some(game_name) = game_name.as_ref() else {
                    break 'restore;
                };

                let game_layout = layout.game_layout(game_name);
                if !game_layout.has_backups() {
                    if ui::confirm_with_question(
                        &games,
                        gui,
                        force_restore,
                        preview,
                        &TRANSLATOR.game_has_nothing_to_restore(),
                        &TRANSLATOR.launch_game_after_error(),
                    )? {
                        break 'restore;
                    } else {
                        return Ok(());
                    }
                }

                if !ui::confirm(
                    &games,
                    gui,
                    force_restore,
                    preview,
                    &TRANSLATOR.restore_one_game_confirm(game_name),
                )? {
                    break 'restore;
                }

                if let Err(err) = run_inner(
                    Subcommand::Restore {
                        games: vec![game_name.clone()],
                        force: true,
                        no_force_cloud_conflict: no_force_cloud_conflict || !force,
                        preview,
                        path: path.clone(),
                        api: Default::default(),
                        gui,
                        sort: Default::default(),
                        backup: Default::default(),
                        cloud_sync,
                        no_cloud_sync,
                        dump_registry: Default::default(),
                        include_disabled: Default::default(),
                        ask_downgrade,
                    },
                    no_manifest_update,
                    try_manifest_update,
                    Invocation::Wrapped,
                    config.clone(),
                ) {
                    log::error!("Wrap failed to restore game {:?} with: {:?}", wrap_game_info, err);
                    ui::alert_with_error(
                        &games,
                        gui,
                        force_restore,
                        &TRANSLATOR.restore_one_game_failed(game_name),
                        &err,
                    )?;
                    return Err(err);
                }
            }

            // Launch game
            // TODO: Legendary returns immediately. Can we handle that?
            let result = Command::new(&commands[0]).args(&commands[1..]).status();
            match result {
                Ok(status) => {
                    log::debug!("Wrapped game command executed, returning status: {:#?}", status);
                }
                Err(err) => {
                    log::error!("Wrapped game command execution failed with: {:#?}", err);
                    ui::alert_with_raw_error(&games, gui, force, &TRANSLATOR.game_did_not_launch(), &err.to_string())?;
                    return Err(Error::GameDidNotLaunch { why: err.to_string() });
                }
            }

            // Backup
            'backup: {
                if no_backup {
                    break 'backup;
                }

                let Some(game_name) = game_name.as_ref() else {
                    break 'backup;
                };

                if !ui::confirm(
                    &games,
                    gui,
                    force_backup,
                    preview,
                    &TRANSLATOR.back_up_one_game_confirm(game_name),
                )? {
                    break 'backup;
                }

                if let Err(err) = run_inner(
                    Subcommand::Backup {
                        games: vec![game_name.clone()],
                        force: true,
                        no_force_cloud_conflict: no_force_cloud_conflict || !force,
                        preview,
                        path,
                        wine_prefix: Default::default(),
                        api: Default::default(),
                        gui,
                        sort: Default::default(),
                        format,
                        compression,
                        compression_level,
                        full_limit,
                        differential_limit,
                        cloud_sync,
                        no_cloud_sync,
                        dump_registry: Default::default(),
                        include_disabled: Default::default(),
                        ask_downgrade,
                    },
                    no_manifest_update,
                    try_manifest_update,
                    Invocation::Wrapped,
                    config.clone(),
                ) {
                    log::error!("Wrap failed to back up with: {:#?}", err);
                    ui::alert_with_error(
                        &games,
                        gui,
                        force_backup,
                        &TRANSLATOR.back_up_one_game_failed(game_name),
                        &err,
                    )?;
                    return Err(err);
                }
            }
            exit_manifest = Some(manifest);
            exit_title_finder = Some(title_finder);
        }
        Subcommand::Watch {
            preview,
            path,
            format,
            compression,
            compression_level,
            full_limit,
            differential_limit,
            cloud_sync,
            no_cloud_sync,
            include_disabled,
            poll_interval,
            exit_delay,
            notifications,
            no_notifications,
            games,
        } => {
            if *crate::prelude::FLATPAK {
                eprintln!(
                    "{}",
                    TRANSLATOR.prefix_warning(&TRANSLATOR.automatic_backup_flatpak_warning())
                );
            }

            let requested = parse_games(games);
            let games_specified = !requested.is_empty();
            let manifest = Arc::new(load_manifest(
                &config,
                &mut cache,
                no_manifest_update,
                try_manifest_update,
            )?);

            let backup_dir = path.clone().unwrap_or_else(|| config.backup.path.clone());
            if !preview {
                prepare_backup_target(&backup_dir)?;
            }

            let layout = BackupLayout::new(backup_dir.clone());
            let title_finder = TitleFinder::new(&config, Arc::clone(&manifest), layout.restorable_game_set());
            let games = match title_finder.evaluate_backup_games(|| manifest.primary_titles(), requested) {
                Ok(games) => games,
                Err(games) => {
                    return Err(Error::CliUnrecognizedGames { games });
                }
            };

            let only_games: Option<HashSet<String>> = games_specified.then(|| games.into_iter().collect());

            let build_index = |config: &Config, manifest: &Arc<Manifest>| {
                let roots = config.expanded_roots();
                let layout = BackupLayout::new(backup_dir.clone());
                let existing_backups = layout.restorable_game_set();
                let subjects: Vec<_> = match &only_games {
                    Some(set) => manifest
                        .processable_titles()
                        .filter(|name| set.contains(*name))
                        .cloned()
                        .collect(),
                    None => manifest.processable_titles().cloned().collect(),
                };
                let mut title_finder = TitleFinder::new(config, Arc::clone(manifest), existing_backups.clone());
                if games_specified {
                    title_finder = title_finder.for_subjects(&subjects);
                }
                let launchers = Launchers::scan(&roots, manifest, &subjects, &title_finder, None);
                let shortcuts = SteamShortcuts::scan(&title_finder);
                watch::Index::build(
                    config,
                    manifest,
                    &roots,
                    &launchers,
                    &shortcuts,
                    &existing_backups,
                    only_games.as_ref(),
                    include_disabled,
                )
            };

            let mut index = build_index(&config, &manifest);
            let mut last_index_refresh = Instant::now();
            log::info!("Watching {} games for automatic backup", index.watched_game_count());

            let poll_duration = poll_interval
                .map(|seconds| Duration::from_secs(seconds.get()))
                .unwrap_or_else(|| config.backup.watch.poll_interval_duration());
            let exit_delay_duration = exit_delay
                .map(Duration::from_secs)
                .unwrap_or_else(|| config.backup.watch.exit_delay_duration());
            let show_notifications =
                !preview && negatable_flag(notifications, no_notifications, config.backup.watch.notifications);

            let mut monitor = watch::Monitor::new(exit_delay_duration);
            let mut scanner = watch::Scanner::new();
            let sleep_step = Duration::from_millis(100);
            let mut interrupted = register_sigint();

            loop {
                if interrupted.load(Ordering::Relaxed) {
                    break;
                }

                if last_index_refresh.elapsed() >= watch::INDEX_REFRESH_INTERVAL {
                    log::debug!("Refreshing automatic backup watch index");
                    index = build_index(&config, &manifest);
                    last_index_refresh = Instant::now();
                }

                if let Some(running) = scanner.running_games(&index) {
                    let now = Instant::now();
                    monitor.observe(running, now);

                    let mut games_to_back_up = Vec::new();
                    for game in monitor.ready(now) {
                        monitor.consume(&game);

                        if !games_specified && let Some(meta) = manifest.0.get(&game) {
                            let has_backup = layout.game_layout(&game).has_backups();
                            if config.backup.filter.excludes(false, has_backup, &meta.cloud) {
                                log::debug!("Skipping automatic backup for cloud-filtered game: {game}");
                                continue;
                            }
                        }

                        games_to_back_up.push(game);
                    }

                    if !games_to_back_up.is_empty() {
                        log::info!("Starting automatic backup: {}", games_to_back_up.join(", "));
                        let mut summary = WatchBackupSummary::default();
                        let has_error = match run_inner(
                            Subcommand::Backup {
                                preview,
                                path: path.clone(),
                                force: true,
                                no_force_cloud_conflict: false,
                                wine_prefix: Default::default(),
                                api: false,
                                gui: false,
                                sort: Default::default(),
                                format,
                                compression,
                                compression_level,
                                full_limit,
                                differential_limit,
                                cloud_sync,
                                no_cloud_sync,
                                dump_registry: false,
                                include_disabled: false,
                                ask_downgrade: false,
                                games: games_to_back_up.clone(),
                            },
                            true,
                            false,
                            Invocation::Watched(&mut summary),
                            config.clone(),
                        ) {
                            Ok(()) => false,
                            Err(err) => {
                                log::error!("Automatic backup failed for [{}]: {err:?}", games_to_back_up.join(", "));
                                show_error(&games_to_back_up, &err, false, true);
                                true
                            }
                        };
                        if show_notifications {
                            watch_backup_notification(&games_to_back_up, &summary, has_error).send();
                        }
                        // `Subcommand::Backup` may run `sync_cloud`, which replaces and unregisters
                        // the process-wide SIGINT handler; re-register so Ctrl-C still exits cleanly.
                        interrupted = register_sigint();
                    }
                }

                let sleep_until = Instant::now().checked_add(poll_duration);
                while sleep_until.is_none_or(|until| Instant::now() < until) {
                    if interrupted.load(Ordering::Relaxed) {
                        break;
                    }
                    let remaining = sleep_until
                        .map(|until| until.saturating_duration_since(Instant::now()))
                        .unwrap_or(sleep_step);
                    std::thread::sleep(remaining.min(sleep_step));
                }
            }

            unregister_sigint();
        }
        Subcommand::Api { input } => {
            TRANSLATOR.set_language(Language::English);

            let manifest = match load_manifest(&config, &mut cache, no_manifest_update, try_manifest_update) {
                Ok(x) => Arc::new(x),
                Err(e) => {
                    api::abort_error(e);
                }
            };

            match api::process(input, &config, Arc::clone(&manifest)) {
                Ok(data) => {
                    let output = serde_json::to_string_pretty(&data).unwrap();
                    println!("{output}");
                }
                Err(e) => {
                    api::abort_message(e);
                }
            }
            exit_manifest = Some(manifest);
        }
        Subcommand::Schema { format, kind } => {
            let serialized = render_schema(format.unwrap_or_default(), &kind);
            println!("{serialized}");
        }
        Subcommand::Gui { .. } => {
            unreachable!("`gui` command must be handled in main");
        }
    }
    if failed {
        return Err(Error::SomeEntriesFailed);
    }
    if !cfg!(test) && matches!(invocation, Invocation::Direct) {
        // The process exits next; freeing the manifest and title finder would cost tens of milliseconds.
        std::mem::forget((exit_manifest, exit_title_finder));
    }
    Ok(())
}

fn configure_cloud(config: &mut Config, remote: Remote) -> Result<(), Error> {
    let setup = RemoteSetup::new(config, remote);
    let interrupted = register_sigint();
    let created = setup.create(&interrupted);
    let outcome = setup.commit(config, &created, &interrupted);
    let rollback = setup.finish(created, matches!(outcome, Ok(true)));
    unregister_sigint();
    // `process::exit` below would otherwise drop warnings from `finish` that are still buffered.
    log::logger().flush();
    if let Some(e) = &rollback {
        eprintln!("{}", TRANSLATOR.handle_error(e));
    }

    match outcome {
        Ok(true) => Ok(()),
        Ok(false) => std::process::exit(1),
        Err(e @ Error::UnableToConfigureCloud(crate::prelude::CommandError::Unstopped { .. })) => {
            eprintln!("{}", TRANSLATOR.handle_error(&e));
            std::process::exit(1);
        }
        Err(e) => Err(e),
    }
}

fn scan_progress_bar(length: u64) -> ProgressBar {
    let template = format!(
        "{} ({{elapsed_precise}}) {{wide_bar}} {}: {{pos}} / {{len}}",
        TRANSLATOR.scan_label(),
        TRANSLATOR.total_games()
    );
    let style = indicatif::ProgressStyle::default_bar()
        .template(&template)
        .expect("progress bar");
    let bar = ProgressBar::new(length).with_style(style);
    bar.enable_steady_tick(PROGRESS_BAR_REFRESH_INTERVAL);
    bar
}

fn cloud_progress_bar() -> ProgressBar {
    let template = format!(
        "{} ({{elapsed_precise}}) {{wide_bar}} {{msg}}",
        TRANSLATOR.cloud_label()
    );
    let style = indicatif::ProgressStyle::default_bar()
        .template(&template)
        .expect("progress bar");
    let bar = ProgressBar::new(100).with_style(style);
    bar.enable_steady_tick(PROGRESS_BAR_REFRESH_INTERVAL);
    bar
}

fn resolve_cloud_games(
    config: &Config,
    manifest: Arc<Manifest>,
    local: &StrictPath,
    games: Vec<String>,
) -> Result<(Vec<String>, Option<TitleFinder>), Vec<String>> {
    if games.is_empty() {
        return Ok((vec![], None));
    }

    let layout = BackupLayout::new(local.clone());
    let title_finder = TitleFinder::new(config, manifest, layout.restorable_game_set());
    let games = title_finder.evaluate_games(BTreeSet::new, games)?;
    Ok((games, Some(title_finder)))
}

fn sync_cloud(
    config: &Config,
    local: &StrictPath,
    cloud: &str,
    sync: SyncDirection,
    finality: Finality,
    games: &[String],
) -> Result<Vec<CloudChange>, Error> {
    match finality {
        Finality::Preview => log::info!("checking cloud sync"),
        Finality::Final => log::info!("performing cloud sync"),
    }

    let remote = crate::cloud::validate_cloud_config(config, cloud)?;

    let games = if !games.is_empty() {
        let layout = BackupLayout::new(local.clone());
        layout.cloud_game_folders(games.iter())?
    } else {
        vec![]
    };

    let rclone = Rclone::new(config.apps.rclone.clone(), remote);
    // Handle Ctrl-C before starting Rclone, so that it can't be left running.
    let interrupted = register_sigint();
    let stop_handling_interrupts = || {
        unregister_sigint();
        // Ctrl-C may have arrived just as Rclone finished or failed to start.
        if interrupted.load(std::sync::atomic::Ordering::Relaxed) {
            std::process::exit(1);
        }
    };
    let mut process = match rclone.sync(local, cloud, sync, finality, &games) {
        Ok(p) => p,
        Err(e) => {
            stop_handling_interrupts();
            return Err(Error::UnableToSynchronizeCloud(e));
        }
    };

    let progress_bar = cloud_progress_bar();
    let mut changes = vec![];
    loop {
        if interrupted.load(std::sync::atomic::Ordering::Relaxed) {
            progress_bar.finish_and_clear();
            if let Err(e) = process.stop() {
                eprintln!("{}", TRANSLATOR.handle_error(&Error::UnableToSynchronizeCloud(e)));
            }
            std::process::exit(1);
        }

        let events = process.events(Duration::from_millis(100));
        for event in events {
            match event {
                crate::cloud::RcloneProcessEvent::Progress { current, max } => {
                    progress_bar.set_length(max as u64);
                    progress_bar.set_position(current as u64);
                    progress_bar.set_message(TRANSLATOR.cloud_progress(current as u64, max as u64))
                }
                crate::cloud::RcloneProcessEvent::Change(change) => {
                    changes.push(change);
                }
            }
        }
        if let Some(outcome) = process.succeeded() {
            stop_handling_interrupts();
            return match outcome {
                Ok(_) => Ok(changes),
                Err(e) => {
                    progress_bar.finish_and_clear();
                    Err(Error::UnableToSynchronizeCloud(e))
                }
            };
        }
    }
}

fn unrecognized_find_queries(
    mut names: Vec<String>,
    steam_id: Option<u32>,
    gog_id: Option<u64>,
    lutris_id: Option<String>,
) -> Vec<String> {
    if let Some(steam_id) = steam_id {
        names.push(steam_id.to_string());
    }
    if let Some(gog_id) = gog_id {
        names.push(gog_id.to_string());
    }
    if let Some(lutris_id) = lutris_id {
        names.push(lutris_id);
    }
    names
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn cloud_setup_cli() {
        use crate::{
            prelude::{CommandError, Privacy, run_command},
            testing::*,
        };
        use std::sync::{Arc, atomic::AtomicBool};

        let Some((case, mut config)) = setup_child() else {
            let test = "cli::tests::cloud_setup_cli";
            let both = format!("{OLD}{NEW}");
            cloud_case(
                test,
                "collision",
                "ludusavi-2-2",
                SUFFIXED,
                "ludusavi-1@ludusavi-2-2",
                0,
            );
            cloud_case(
                test,
                "collision-refused",
                "ludusavi-1",
                OLD,
                "ludusavi-2-2@ludusavi-1",
                0,
            );
            cloud_case(
                test,
                "collision-interrupt",
                "ludusavi-1",
                OLD,
                "ludusavi-2-2@ludusavi-1",
                1,
            );
            cloud_case(test, "replace", "ludusavi-2", NEW, "ludusavi-1@ludusavi-2", 0);
            cloud_case(test, "initial", "ludusavi-2", &both, "", 0);
            cloud_case(test, "from-custom", "ludusavi-2", &both, "", 0);
            cloud_case(test, "custom", "personal", "", "ludusavi-1@personal", 0);
            cloud_case(
                test,
                "equal",
                "ludusavi-1-2",
                "[ludusavi-1-2]\ntype = box\n",
                "ludusavi-1@ludusavi-1-2",
                0,
            );
            cloud_case(test, "equal-refused", "ludusavi-1", OLD, "ludusavi-1-2@ludusavi-1", 0);
            cloud_case(test, "list-failure", "ludusavi-1", OLD, "", 0);
            // Rclone can't confirm what changed, so its config is left alone.
            cloud_case(test, "verify-failure", "ludusavi-1", &both, "", 0);
            cloud_case(test, "list-interrupt", "ludusavi-1", OLD, "", 1);
            cloud_case(test, "obscure-interrupt", "ludusavi-1", OLD, "", 1);
            cloud_case(test, "create-unsaved", "ludusavi-1", OLD, "", 0);
            cloud_case(test, "readonly", "ludusavi-1", OLD, "ludusavi-2@ludusavi-1", 0);
            cloud_case(
                test,
                "rollback-unsaved",
                "ludusavi-1",
                &both,
                "ludusavi-2@ludusavi-1",
                0,
            );
            cloud_case(test, "refused", "ludusavi-1", OLD, "ludusavi-2@ludusavi-1", 0);
            cloud_case(test, "interrupt", "ludusavi-1", OLD, "ludusavi-2@ludusavi-1", 1);
            cloud_case(test, "after-interrupt", "ludusavi-2", NEW, "ludusavi-1@ludusavi-2", 0);
            for case in ["cleanup", "cleanup-unsaved"] {
                cloud_case(test, case, "ludusavi-2", &both, "ludusavi-1@ludusavi-2", 0);
            }
            cloud_case(test, "cleanup-list", "ludusavi-2", NEW, "ludusavi-1@ludusavi-2", 0);
            cloud_case(test, "concurrent", "ludusavi-1", &both, "", 0);
            for case in ["vanished", "replaced"] {
                cloud_case(test, case, "ludusavi-1", OLD, "", 1);
            }
            cloud_case(test, "command", "ludusavi-1", OLD, "", 0);
            return;
        };

        let _logger = flexi_logger::Logger::try_with_str("warn").unwrap().start().unwrap();
        let old = config.cloud.remote.clone();
        let new = match case.as_str() {
            "custom" => Remote::Custom { id: "personal".into() },
            "equal" | "equal-refused" => old.clone().unwrap(),
            "interrupt"
            | "collision-interrupt"
            | "after-interrupt"
            | "list-interrupt"
            | "obscure-interrupt"
            | "vanished"
            | "replaced" => {
                let after = case == "after-interrupt";
                std::thread::spawn(move || {
                    wait_for_fake_file(if after { "deleted" } else { "ready" });
                    signal_hook::low_level::raise(signal_hook::consts::SIGINT).unwrap();
                    if after {
                        app_dir()
                            .joined("fake-setup.interrupted")
                            .write_with_content("")
                            .unwrap();
                    }
                });
                if case == "obscure-interrupt" {
                    Remote::Ftp {
                        id: "ludusavi-2".into(),
                        host: "example.org".into(),
                        port: 21,
                        username: String::new(),
                        password: String::new(),
                    }
                } else {
                    replacement()
                }
            }
            "concurrent" => {
                let first = RemoteSetup::new(&config, replacement());
                let cancel = Arc::new(AtomicBool::new(false));
                let flag = cancel.clone();
                let handle = std::thread::spawn(move || first.create(&flag));
                wait_for_fake_file("ready");
                let other = Remote::Box {
                    id: "ludusavi-3".into(),
                };
                let error = configure_cloud(&mut config, other).unwrap_err();
                assert!(
                    matches!(error, Error::UnableToConfigureCloud(CommandError::Exited { stderr: Some(ref msg), .. }) if msg == "address already in use")
                );
                assert_eq!(old, config.cloud.remote);
                cancel.store(true, Ordering::Relaxed);
                assert!(matches!(
                    handle.join().unwrap().result,
                    Err(CommandError::Terminated { .. })
                ));
                return;
            }
            "command" => {
                let flag = AtomicBool::new(false);
                let start = Instant::now();
                let run = |mode, cancel| {
                    run_command(
                        config.apps.rclone.path.raw(),
                        &["--exact", "testing::fake_rclone", mode],
                        &[0],
                        Privacy::Private,
                        cancel,
                    )
                };
                std::thread::scope(|scope| {
                    scope.spawn(|| {
                        wait_for_fake_file("ready");
                        flag.store(true, Ordering::Relaxed);
                    });
                    assert!(
                        matches!(run("fake-rclone=silent", Some(&flag)), Err(CommandError::Terminated { args, .. }) if args == ["**REDACTED**"])
                    );
                });
                assert!(start.elapsed() < Duration::from_secs(10));
                assert!(run("fake-rclone=success", None).unwrap().stderr.contains("999.txt"));
                return;
            }
            _ => replacement(),
        };
        let outcome = configure_cloud(&mut config, new.clone());
        match case.as_str() {
            "refused" | "collision-refused" | "equal-refused" | "create-unsaved" | "list-failure"
            | "verify-failure" => {
                let (expected_code, expected_error) = match case.as_str() {
                    "create-unsaved" => (0, "Failed to save config"),
                    "list-failure" | "verify-failure" => (2, "Listing failed"),
                    _ => (2, "Auth Error"),
                };
                let Err(Error::UnableToConfigureCloud(CommandError::Exited { stderr, code, .. })) = outcome else {
                    panic!("{outcome:?}");
                };
                assert_eq!(expected_code, code);
                assert_eq!(Some(expected_error), stderr.as_deref());
                assert_eq!(old, config.cloud.remote);
            }
            "readonly" | "rollback-unsaved" => {
                assert!(matches!(outcome, Err(Error::UnableToSaveCloudConfig { .. })));
                assert_eq!(old, config.cloud.remote);
            }
            _ => {
                outcome.unwrap();
                let expected = match case.as_str() {
                    "collision" => Remote::Dropbox {
                        id: "ludusavi-2-2".into(),
                    },
                    "equal" => Remote::Box {
                        id: "ludusavi-1-2".into(),
                    },
                    _ => new,
                };
                assert_eq!(Some(expected), config.cloud.remote);
            }
        }
    }

    #[test]
    fn negatable_flag_follows_precedence() {
        assert!(negatable_flag(true, true, false));
        assert!(negatable_flag(true, true, true));
        assert!(negatable_flag(true, false, false));
        assert!(negatable_flag(true, false, true));
        assert!(!negatable_flag(false, true, false));
        assert!(!negatable_flag(false, true, true));
        assert!(!negatable_flag(false, false, false));
        assert!(negatable_flag(false, false, true));
    }

    #[test]
    fn resolve_backup_format_applies_overrides_in_order() {
        let base = BackupFormats::default();

        // No overrides preserves base configuration.
        assert_eq!(base, resolve_backup_format(&base, None, None, None));

        // Format override alone keeps existing compression and level.
        let zip_default = resolve_backup_format(&base, Some(BackupFormat::Zip), None, None);
        assert_eq!(BackupFormat::Zip, zip_default.chosen);
        assert_eq!(ZipCompression::Deflate, zip_default.zip.compression);
        assert_eq!(Some(6), zip_default.level());

        // Level override without compression override applies to base compression and clamps.
        let deflate_level = resolve_backup_format(&base, Some(BackupFormat::Zip), None, Some(9));
        assert_eq!(Some(9), deflate_level.level());
        let deflate_clamped = resolve_backup_format(&base, Some(BackupFormat::Zip), None, Some(99));
        assert_eq!(Some(9), deflate_clamped.level());

        // Compression and level overrides together apply level to the overridden compression.
        let zstd_override = resolve_backup_format(&base, Some(BackupFormat::Zip), Some(ZipCompression::Zstd), Some(15));
        assert_eq!(BackupFormat::Zip, zstd_override.chosen);
        assert_eq!(ZipCompression::Zstd, zstd_override.zip.compression);
        assert_eq!(Some(15), zstd_override.level());

        // Base deflate level was left untouched.
        let mut check_deflate = zstd_override.clone();
        check_deflate.zip.compression = ZipCompression::Deflate;
        assert_eq!(Some(6), check_deflate.level());

        // Negative and out-of-range zstd levels are respected/clamped.
        let zstd_min = resolve_backup_format(&base, Some(BackupFormat::Zip), Some(ZipCompression::Zstd), Some(-7));
        assert_eq!(Some(-7), zstd_min.level());
        let zstd_clamped = resolve_backup_format(&base, Some(BackupFormat::Zip), Some(ZipCompression::Zstd), Some(100));
        assert_eq!(Some(22), zstd_clamped.level());

        // Uncompressed zip ignores level override.
        let uncompressed = resolve_backup_format(&base, Some(BackupFormat::Zip), Some(ZipCompression::None), Some(5));
        assert_eq!(ZipCompression::None, uncompressed.zip.compression);
        assert_eq!(None, uncompressed.level());
    }

    #[test]
    fn render_schema_produces_valid_json_and_yaml_for_all_kinds() {
        let kinds = [
            parse::SchemaSubcommand::ApiInput,
            parse::SchemaSubcommand::ApiOutput,
            parse::SchemaSubcommand::GeneralOutput,
            parse::SchemaSubcommand::Config,
        ];

        for kind in &kinds {
            let json = render_schema(parse::SerializationFormat::Json, kind);
            let parsed_json: serde_json::Value = serde_json::from_str(&json).unwrap();
            assert!(parsed_json.is_object());
            assert!(parsed_json.get("$schema").is_some());

            let yaml = render_schema(parse::SerializationFormat::Yaml, kind);
            let parsed_yaml: serde_yaml::Value = serde_yaml::from_str(&yaml).unwrap();
            assert!(parsed_yaml.is_mapping());
            assert!(parsed_yaml.get("$schema").is_some());
        }
    }

    #[test]
    fn formats_watch_backup_notifications_by_outcome() {
        let requested = vec!["Game A".to_string(), "Game B".to_string()];

        let completed = WatchBackupSummary {
            backed_up_games: BTreeSet::from(["Game B".to_string()]),
            ..Default::default()
        };
        assert_eq!(
            watch_backup_notification(&requested, &completed, false),
            DesktopNotification::new(TRANSLATOR.automatic_backup_completed_label(), "Game B")
        );

        let unchanged = WatchBackupSummary::default();
        assert_eq!(
            watch_backup_notification(&requested, &unchanged, false),
            DesktopNotification::new(TRANSLATOR.automatic_backup_unchanged_label(), "Game A, Game B")
        );

        let failed_game = WatchBackupSummary {
            backed_up_games: BTreeSet::from(["Game A".to_string()]),
            failed_games: BTreeSet::from(["Game B".to_string()]),
            cloud_sync_failed: false,
        };
        assert_eq!(
            watch_backup_notification(&requested, &failed_game, true),
            DesktopNotification::new(TRANSLATOR.automatic_backup_failed_label(), "Game B")
        );

        let failed_cloud = WatchBackupSummary {
            backed_up_games: BTreeSet::from(["Game A".to_string()]),
            failed_games: BTreeSet::new(),
            cloud_sync_failed: true,
        };
        assert_eq!(
            watch_backup_notification(&requested, &failed_cloud, false),
            DesktopNotification::new(TRANSLATOR.automatic_backup_failed_label(), "Game A, Game B")
        );

        assert_eq!(
            watch_backup_notification(&requested, &unchanged, true),
            DesktopNotification::new(TRANSLATOR.automatic_backup_failed_label(), "Game A, Game B")
        );
    }

    #[test]
    fn unrecognized_find_queries_includes_names_and_all_store_ids() {
        assert_eq!(
            vec![
                "Unknown".to_string(),
                "123".to_string(),
                "456".to_string(),
                "my-lutris-slug".to_string(),
            ],
            unrecognized_find_queries(
                vec!["Unknown".to_string()],
                Some(123),
                Some(456),
                Some("my-lutris-slug".to_string()),
            ),
        );
        assert_eq!(
            vec!["only-lutris".to_string()],
            unrecognized_find_queries(vec![], None, None, Some("only-lutris".to_string())),
        );
    }

    #[test]
    fn resolve_cloud_games_keeps_empty_unscoped_and_uses_local_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let restore_dir = StrictPath::from(tmp.path().join("restore"));
        let local_dir = StrictPath::from(tmp.path().join("local"));

        restore_dir
            .joined("RestoreOnlyGame/mapping.yaml")
            .create_parent_dir()
            .unwrap();
        restore_dir
            .joined("RestoreOnlyGame/mapping.yaml")
            .write_with_content(
                "name: RestoreOnlyGame\nbackups:\n  - name: \".\"\n    when: \"2026-01-01T00:00:00Z\"\n",
            )
            .unwrap();
        local_dir
            .joined("LocalOnlyGame/mapping.yaml")
            .create_parent_dir()
            .unwrap();
        local_dir
            .joined("LocalOnlyGame/mapping.yaml")
            .write_with_content("name: LocalOnlyGame\nbackups:\n  - name: \".\"\n    when: \"2026-01-01T00:00:00Z\"\n")
            .unwrap();

        let mut config = Config::default();
        config.restore.path = restore_dir;
        let manifest = Arc::new(Manifest::default());

        // Empty games list must remain empty (full sync), not scoped to restore_dir or local_dir.
        let (unscoped, finder) = resolve_cloud_games(&config, Arc::clone(&manifest), &local_dir, vec![]).unwrap();
        assert!(unscoped.is_empty());
        assert!(finder.is_none());

        // Explicit game lookup uses `local_dir`, not `config.restore.path`.
        let (scoped, finder) = resolve_cloud_games(
            &config,
            Arc::clone(&manifest),
            &local_dir,
            vec!["LocalOnlyGame".to_string()],
        )
        .unwrap();
        assert_eq!(vec!["LocalOnlyGame".to_string()], scoped);
        assert!(finder.is_some());

        assert_eq!(
            Err(vec!["RestoreOnlyGame".to_string()]),
            resolve_cloud_games(&config, manifest, &local_dir, vec!["RestoreOnlyGame".to_string()])
                .map(|(games, _)| games),
        );
    }
}
