use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use rayon::iter::{IndexedParallelIterator, IntoParallelRefIterator, ParallelIterator};

use crate::{
    cloud::{CloudChange, Rclone},
    prelude::{Error, app_dir},
    report,
    scan::{
        BackupId, DuplicateDetector, Launchers, OperationStepDecision, ScanInfo, ScanKind, SteamIndex, SteamShortcuts,
        TitleFinder, TitleMatch, layout::BackupLayout, prepare_backup_target, scan_game_for_backup, semantic,
    },
};

pub use crate::{
    path::StrictPath,
    prelude::{Finality, SyncDirection},
    report::ApiOutput,
    resource::{config::Config, manifest::Manifest},
    scan::TitleQuery,
};

/// Unlike the CLI, this always uses the config's backup path, never the restore path.
pub struct Ludusavi {
    pub config: Config,
    pub manifest: Arc<Manifest>,
    layout: BackupLayout,
    title_finder: TitleFinder,
    steam_shortcuts: SteamShortcuts,
}

impl Ludusavi {
    pub fn new(config: Config, manifest: impl Into<Arc<Manifest>>) -> Self {
        let manifest = manifest.into();
        let (layout, title_finder, steam_shortcuts) = Self::make_state(&config, &manifest);

        Self {
            config,
            manifest,
            layout,
            title_finder,
            steam_shortcuts,
        }
    }

    pub fn load() -> Result<Self, Error> {
        let config = Config::load()?;
        let manifest = Manifest::load()?;

        Ok(Self::new(config, manifest))
    }

    fn make_state(config: &Config, manifest: &Arc<Manifest>) -> (BackupLayout, TitleFinder, SteamShortcuts) {
        let layout = BackupLayout::new(config.backup.path.clone());

        let title_finder = TitleFinder::new(config, Arc::clone(manifest), layout.restorable_game_set());

        let steam_shortcuts = SteamShortcuts::scan(&title_finder);

        (layout, title_finder, steam_shortcuts)
    }

    /// Update internal state after a change to config, manifest, or backups.
    pub fn refresh(&mut self) {
        let (layout, title_finder, steam_shortcuts) = Self::make_state(&self.config, &self.manifest);

        self.layout = layout;
        self.title_finder = title_finder;
        self.steam_shortcuts = steam_shortcuts;
    }

    fn target(&self) -> &StrictPath {
        &self.config.backup.path
    }

    fn sync_cloud(&self, sync: SyncDirection, finality: Finality, games: &[String]) -> Result<Vec<CloudChange>, Error> {
        match finality {
            Finality::Preview => log::info!("checking cloud sync"),
            Finality::Final => log::info!("performing cloud sync"),
        }

        let remote = crate::cloud::validate_cloud_config(&self.config, &self.config.cloud.path)?;

        let games = if !games.is_empty() {
            self.layout.cloud_game_folders(games.iter())?
        } else {
            vec![]
        };

        let rclone = Rclone::new(self.config.apps.rclone.clone(), remote);
        let mut process = match rclone.sync(self.target(), &self.config.cloud.path, sync, finality, &games) {
            Ok(p) => p,
            Err(e) => return Err(Error::UnableToSynchronizeCloud(e)),
        };

        let mut changes = vec![];
        loop {
            let events = process.events(std::time::Duration::from_millis(100));
            for event in events {
                match event {
                    crate::cloud::RcloneProcessEvent::Progress { .. } => {}
                    crate::cloud::RcloneProcessEvent::Change(change) => {
                        changes.push(change);
                    }
                }
            }
            match process.succeeded() {
                Some(Ok(_)) => {
                    return Ok(changes);
                }
                Some(Err(e)) => {
                    return Err(Error::UnableToSynchronizeCloud(e));
                }
                None => (),
            }
        }
    }

    /// Back up games.
    pub fn back_up(
        &mut self,
        parameters::BackUp {
            games,
            finality,
            resolve_cloud_conflict,
            wine_prefix,
            include_disabled,
            skip_downgrade,
            self_contained,
        }: parameters::BackUp,
    ) -> Result<ApiOutput, Error> {
        let mut reporter = report::Reporter::json();

        let roots = self.config.expanded_roots();
        let backup_dir = self.target().clone();

        if !finality.preview() {
            prepare_backup_target(&backup_dir)?;
        }

        let games_specified = !games.is_empty();
        let games = evaluate_backup_games(|| self.manifest.primary_titles(), games, &self.title_finder)?;

        let mut duplicate_detector = DuplicateDetector::default();
        let launchers = Launchers::scan(&roots, &self.manifest, &games, &self.title_finder, None);
        let steam_index = SteamIndex::scan(&roots, &app_dir(), &games, &self.manifest, &self.steam_shortcuts);
        let prefix_candidates = semantic::PrefixCandidates::new(
            &self.config,
            &self.manifest,
            &roots,
            &launchers,
            &self.steam_shortcuts,
            &games,
        );

        let cloud_sync = self.config.cloud.synchronize
            && !finality.preview()
            && crate::cloud::validate_cloud_config(&self.config, &self.config.cloud.path).is_ok();
        let mut should_sync_cloud_after = cloud_sync && !finality.preview();
        let mut should_sync_cloud_after_even_if_unchanged = false;
        if cloud_sync {
            let changes = self.sync_cloud(
                SyncDirection::Upload,
                Finality::Preview,
                if games_specified { &games } else { &[] },
            );
            match changes {
                Ok(changes) => {
                    if changes.iter().any(CloudChange::can_conflict) {
                        match resolve_cloud_conflict {
                            Some(direction @ SyncDirection::Download) => {
                                // We need to download before the new backup
                                // to keep mapping.yaml in a coherent state.
                                match self.sync_cloud(
                                    direction,
                                    Finality::Final,
                                    if games_specified { &games } else { &[] },
                                ) {
                                    Ok(_) => {
                                        self.layout = BackupLayout::new(self.target().clone());
                                        self.title_finder = TitleFinder::new(
                                            &self.config,
                                            Arc::clone(&self.manifest),
                                            self.layout.restorable_game_set(),
                                        );
                                    }
                                    Err(e) => {
                                        log::error!(
                                            "Failed to resolve save conflict pre-backup with direction {direction:?}: {e:?}"
                                        );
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
            let Some(game) = self.manifest.0.get(name) else {
                log::warn!("[{name}] missing from manifest during backup; skipping");
                return None;
            };

            let wine_ctx = prefix_candidates.for_game(name, &self.config);
            let previous = if self_contained {
                self.layout.latest_record(
                    name,
                    &self.config.redirects,
                    self.config.restore.reverse_redirects,
                    &self.config.restore.toggled_paths,
                    self.config.backup.only_constructive,
                    wine_ctx.as_ref(),
                )
            } else {
                self.layout.latest_backup(
                    name,
                    ScanKind::Backup,
                    &self.config.redirects,
                    self.config.restore.reverse_redirects,
                    &self.config.restore.toggled_paths,
                    self.config.backup.only_constructive,
                    wine_ctx.as_ref(),
                )
            };

            if self
                .config
                .backup
                .filter
                .excludes(games_specified, previous.is_some(), &game.cloud)
            {
                log::trace!("[{name}] excluded by backup filter");
                return None;
            }

            let scan_info = scan_game_for_backup(
                game,
                name,
                &roots,
                &app_dir(),
                &launchers,
                &self.config.backup.filter,
                wine_prefix.as_ref(),
                &self.config.backup.toggled_paths,
                &self.config.backup.toggled_registry,
                previous.as_ref(),
                &self.config.redirects,
                self.config.restore.reverse_redirects,
                &self.steam_shortcuts,
                self.config.backup.only_constructive,
                &steam_index,
            );
            let ignored = !&self.config.is_game_enabled_for_backup(name) && !games_specified && !include_disabled;
            let decision = if ignored {
                OperationStepDecision::Ignored
            } else {
                OperationStepDecision::Processed
            };
            let backup_info = if finality.preview()
                || ignored
                || (skip_downgrade && previous.is_some_and(|x| scan_info.is_downgraded_backup(x.when)))
            {
                None
            } else {
                let retention = self.config.backup_retention_for_game(name);
                let mut layout = self.layout.game_layout(name);
                let now = chrono::Utc::now();
                let format = &self.config.backup.format;
                let only_constructive = self.config.backup.only_constructive;
                if self_contained {
                    layout.create_record(&scan_info, &now, format, only_constructive)
                } else {
                    layout.back_up(&scan_info, &now, format, retention, only_constructive)
                }
            };
            log::trace!("step {i} completed");
            if !scan_info.can_report_game() {
                None
            } else {
                let display_title = self.config.display_name(name);
                Some((display_title, scan_info, backup_info, decision))
            }
        };

        log::info!("beginning backup with {} steps", games.len());

        let info: Vec<_> = games
            .par_iter()
            .enumerate()
            .filter_map(|(i, name)| step(i, name))
            .collect();
        log::info!("completed backup");

        if should_sync_cloud_after {
            let changed_games: Vec<_> = info
                .par_iter()
                .filter(|(_, scan_info, backup_info, decision)| {
                    crate::cloud::should_upload_after_backup(
                        &self.layout,
                        scan_info,
                        backup_info.as_ref(),
                        decision,
                        should_sync_cloud_after_even_if_unchanged,
                    )
                })
                .map(|(_, scan_info, _, _)| scan_info.game_name.clone())
                .collect();
            if !changed_games.is_empty() {
                let sync_result = self.sync_cloud(SyncDirection::Upload, Finality::Final, &changed_games);
                if sync_result.is_err() {
                    reporter.trip_cloud_sync_failed();
                }
            }
        }

        for (_, scan_info, _, _) in info.iter() {
            duplicate_detector.add_game(
                scan_info,
                self.config
                    .is_game_enabled_for_operation(&scan_info.game_name, ScanKind::Backup),
            );
        }

        for (name, scan_info, backup_info, decision) in &info {
            reporter.add_game(
                name,
                scan_info,
                backup_info.as_ref(),
                decision,
                &duplicate_detector,
                false,
            );
        }

        self.refresh();
        reporter.json_output().ok_or(Error::SomeEntriesFailed)
    }

    /// Restore backups.
    pub fn restore(
        &mut self,
        parameters::Restore {
            games,
            finality,
            backup,
            resolve_cloud_conflict,
            include_disabled,
            skip_downgrade,
        }: parameters::Restore,
    ) -> Result<ApiOutput, Error> {
        let mut reporter = report::Reporter::json();

        if backup.is_some() && games.len() != 1 {
            return Err(Error::CliBackupIdWithMultipleGames);
        }
        let backup_id = backup.as_ref().map(|x| BackupId::Named(x.clone()));

        let games_specified = !games.is_empty();
        let mut games = evaluate_games(|| self.layout.restorable_game_set(), games, &self.title_finder)?;

        let mut duplicate_detector = DuplicateDetector::default();

        let cloud_sync = self.config.cloud.synchronize
            && !finality.preview()
            && crate::cloud::validate_cloud_config(&self.config, &self.config.cloud.path).is_ok();
        if cloud_sync {
            let changes = self.sync_cloud(
                SyncDirection::Upload,
                Finality::Preview,
                if games_specified { &games } else { &[] },
            );
            match changes {
                Ok(changes) => {
                    if changes.iter().any(CloudChange::can_conflict) {
                        match resolve_cloud_conflict {
                            Some(direction) => {
                                match self.sync_cloud(
                                    direction,
                                    Finality::Final,
                                    if games_specified { &games } else { &[] },
                                ) {
                                    Ok(_) if direction == SyncDirection::Download => {
                                        self.layout = BackupLayout::new(self.target().clone());
                                        self.title_finder = TitleFinder::new(
                                            &self.config,
                                            Arc::clone(&self.manifest),
                                            self.layout.restorable_game_set(),
                                        );
                                        if !games_specified {
                                            games = self.layout.restorable_game_set().into_iter().collect();
                                        }
                                    }
                                    Ok(_) => {}
                                    Err(e) => {
                                        log::error!(
                                            "Failed to resolve save conflict pre-restore with direction {direction:?}: {e:?}"
                                        );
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

        let prefix_candidates =
            semantic::PrefixCandidates::scan(&self.config, &self.manifest, &self.title_finder, &games);

        let step = |i, name| {
            log::trace!("step {i} / {}: {name}", games.len());
            let requested = backup_id.as_ref().unwrap_or(&BackupId::Latest);
            let mut layout = match self.layout.game_layout(name).select(requested) {
                Ok(layout) => layout,
                Err(error) => {
                    log::trace!("step {i} completed (unusable backup)");
                    return Some((
                        self.config.display_name(name),
                        ScanInfo::default(),
                        None,
                        OperationStepDecision::Processed,
                        Some(error),
                    ));
                }
            };

            let wine_ctx = prefix_candidates.for_game(name, &self.config);
            let scan_info = layout.scan_for_restoration(
                name,
                requested,
                &self.config.redirects,
                self.config.restore.reverse_redirects,
                &self.config.restore.toggled_paths,
                &self.config.restore.toggled_registry,
                wine_ctx.as_ref(),
            );

            let ignored = !&self.config.is_game_enabled_for_restore(name) && !games_specified && !include_disabled;
            let decision = if ignored {
                OperationStepDecision::Ignored
            } else {
                OperationStepDecision::Processed
            };

            if let Some(backup) = &backup
                && !layout.is_record()
                && let Some(BackupId::Named(scanned_backup)) = scan_info.backup.as_ref().map(|x| x.id())
                && backup != &scanned_backup
            {
                log::trace!("step {i} completed (backup mismatch)");
                let display_title = self.config.display_name(name);
                return Some((
                    display_title,
                    scan_info,
                    Default::default(),
                    decision,
                    Some(Error::CliInvalidBackupId),
                ));
            }

            let restore_info = if scan_info.backup.is_none()
                || finality.preview()
                || ignored
                || (skip_downgrade && scan_info.is_downgraded_restore())
            {
                None
            } else {
                Some(layout.restore(&scan_info, &self.config.restore.toggled_registry))
            };
            log::trace!("step {i} completed");
            if !scan_info.can_report_game_with_result(restore_info.as_ref()) {
                None
            } else {
                let display_title = self.config.display_name(name);
                Some((display_title, scan_info, restore_info, decision, None))
            }
        };

        log::info!("beginning restore with {} steps", games.len());

        let info: Vec<_> = games
            .par_iter()
            .enumerate()
            .filter_map(|(i, name)| step(i, name))
            .collect();
        log::info!("completed restore");

        for (_, scan_info, _, _, failure) in info.iter() {
            if let Some(failure) = failure {
                return Err(failure.clone());
            }
            duplicate_detector.add_game(
                scan_info,
                self.config
                    .is_game_enabled_for_operation(&scan_info.game_name, ScanKind::Restore),
            );
        }

        for (name, scan_info, backup_info, decision, _) in info {
            reporter.add_game(
                name,
                &scan_info,
                backup_info.as_ref(),
                &decision,
                &duplicate_detector,
                false,
            );
        }

        reporter.json_output().ok_or(Error::SomeEntriesFailed)
    }

    /// List backups.
    pub fn list_backups(&self, parameters::ListBackups { games }: parameters::ListBackups) -> Result<ApiOutput, Error> {
        let mut reporter = report::Reporter::json();
        reporter.suppress_overall();

        let games = evaluate_games(|| self.layout.restorable_game_set(), games, &self.title_finder)?;

        let info: Vec<_> = games
            .par_iter()
            .map(|name| {
                let mut layout = self.layout.game_layout(name);
                // The newest legacy backup stays last.
                let mut backups = layout.list_records();
                backups.extend(layout.get_backups());
                let display_title = self.config.display_name(name);
                let backup_dir = layout.path;
                (name, display_title, backup_dir, backups)
            })
            .collect();

        for (name, display_title, backup_dir, backups) in info {
            reporter.add_backups(name, display_title, backup_dir, &backups);
        }

        reporter.json_output().ok_or(Error::SomeEntriesFailed)
    }

    /// Edit a backup.
    ///
    /// These changes are not automatically synced with the cloud.
    pub fn edit_backup(
        &mut self,
        parameters::EditBackup {
            game,
            backup,
            locked,
            comment,
        }: parameters::EditBackup,
    ) -> Result<(), Error> {
        let backup = backup.map(BackupId::Named).unwrap_or(BackupId::Latest);

        let Some(game) = self.title_finder.find_one_by_name(&game) else {
            return Err(Error::GameIsUnrecognized);
        };

        let mut layout = self.layout.game_layout(&game);
        if layout.edit_record(&backup, locked, comment.as_deref())? {
            self.refresh();
            return Ok(());
        }
        layout.validate_id(&backup)?;

        if let Some(locked) = locked {
            layout.set_backup_locked(&backup, locked);
        }
        if let Some(comment) = comment {
            layout.set_backup_comment(&backup, &comment);
        }
        let result = layout.save();
        self.refresh();
        result
    }

    /// Look up games based on certain criteria.
    ///
    /// Only returns one result when querying for exact titles or store IDs.
    /// Precedence: Steam ID -> GOG ID -> exact title -> normalized title.
    ///
    /// Otherwise, returns all results that match the query.
    pub fn find_title(&self, query: TitleQuery) -> BTreeMap<String, TitleMatch> {
        self.title_finder.find(query)
    }
}

pub mod parameters {
    use super::*;

    #[derive(Clone, Debug, Default, PartialEq, Eq)]
    pub struct BackUp {
        /// Which game to process. Defaults to all games.
        pub games: Vec<String>,
        /// Whether to actually perform the operation or just preview the results.
        pub finality: Finality,
        /// Automatically resolve cloud conflicts by performing an upload or download.
        pub resolve_cloud_conflict: Option<SyncDirection>,
        /// Extra Wine/Proton prefix to check for saves.
        /// This should be a folder with an immediate child folder named "drive_c" (or another letter).
        pub wine_prefix: Option<StrictPath>,
        /// Process disabled games.
        pub include_disabled: bool,
        /// Skip a game when its backup is newer than the live data.
        /// Currently, this only considers file-based saves, not the Windows registry.
        ///
        /// You might want to use this if you force a backup on game exit,
        /// but you sometimes restore an older save temporarily to check something,
        /// and you don't want to accidentally back up that old save again.
        /// (If the save file gets updated during play, it will be considered newer.)
        pub skip_downgrade: bool,
        /// Store each new backup in its own folder that can be copied to other computers.
        /// These are always full backups, are never deleted automatically,
        /// and are only restored when requested by ID.
        pub self_contained: bool,
    }

    #[derive(Clone, Debug, Default, PartialEq, Eq)]
    pub struct Restore {
        /// Which game to process. Defaults to all games.
        pub games: Vec<String>,
        /// Whether to actually perform the operation or just preview the results.
        pub finality: Finality,
        /// Restore a specific backup, using an ID returned by the `backups` command.
        /// This is only valid when restoring a single game.
        pub backup: Option<String>,
        /// Automatically resolve cloud conflicts by performing an upload or download.
        pub resolve_cloud_conflict: Option<SyncDirection>,
        /// Process disabled games.
        pub include_disabled: bool,
        /// Skip a game when its backup is newer than the live data.
        /// Currently, this only considers file-based saves, not the Windows registry.
        ///
        /// You might want to use this if you force a backup on game exit,
        /// but you sometimes restore an older save temporarily to check something,
        /// and you don't want to accidentally back up that old save again.
        /// (If the save file gets updated during play, it will be considered newer.)
        pub skip_downgrade: bool,
    }

    #[derive(Clone, Debug, Default, PartialEq, Eq)]
    pub struct ListBackups {
        /// Which game to list. Defaults to all games.
        pub games: Vec<String>,
    }

    #[derive(Clone, Debug, Default, PartialEq, Eq)]
    pub struct EditBackup {
        /// Which game to edit.
        pub game: String,
        /// Edit a specific backup, using an ID returned by the `backups` command.
        /// When not specified, this defaults to the latest backup.
        pub backup: Option<String>,
        pub locked: Option<bool>,
        pub comment: Option<String>,
    }
}

fn evaluate_games(
    default: impl FnOnce() -> BTreeSet<String>,
    requested: Vec<String>,
    title_finder: &TitleFinder,
) -> Result<Vec<String>, Error> {
    title_finder
        .evaluate_games(default, requested)
        .map_err(|games| Error::CliUnrecognizedGames { games })
}

fn evaluate_backup_games(
    default: impl FnOnce() -> BTreeSet<String>,
    requested: Vec<String>,
    title_finder: &TitleFinder,
) -> Result<Vec<String>, Error> {
    title_finder
        .evaluate_backup_games(default, requested)
        .map_err(|games| Error::CliUnrecognizedGames { games })
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use velcro::{btree_map, btree_set};

    use super::*;
    use crate::{
        report::ApiGame,
        resource::{
            config::Retention,
            manifest::{CloudMetadata, Game, GameFileEntry, SteamMetadata},
        },
        scan::ScanChange,
        testing::s,
    };

    fn write_file(path: &StrictPath, content: &[u8]) {
        path.create_parent_dir().unwrap();
        std::fs::write(path.as_std_path_buf().unwrap(), content).unwrap();
    }

    fn read_file(path: &StrictPath) -> Vec<u8> {
        std::fs::read(path.as_std_path_buf().unwrap()).unwrap()
    }

    fn make_manifest(entries: Vec<(&str, Game)>) -> Manifest {
        Manifest(entries.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
    }

    fn game_with_file(file: &StrictPath) -> Game {
        Game {
            files: btree_map! {
                file.render(): GameFileEntry::default(),
            },
            ..Default::default()
        }
    }

    fn make_config(backup_dir: StrictPath) -> Config {
        let mut config = Config::default();
        config.backup.path = backup_dir.clone();
        config.restore.path = backup_dir;
        config.roots.clear();
        config
    }

    #[test]
    fn evaluate_games_handles_defaults_aliases_dedup_and_unrecognized() {
        let manifest = Arc::new(make_manifest(vec![
            ("Alpha", Game::default()),
            ("Beta", Game::default()),
            (
                "Alpha Alias",
                Game {
                    alias: Some(s("Alpha")),
                    ..Default::default()
                },
            ),
        ]));
        let config = Config::default();
        let finder = TitleFinder::new(&config, Arc::clone(&manifest), BTreeSet::new());

        let unused = || -> BTreeSet<String> { panic!("named requests should not build the default set") };

        assert_eq!(
            Ok(vec![s("Alpha"), s("Beta")]),
            evaluate_games(|| btree_set! { s("Beta"), s("Alpha") }, vec![], &finder),
        );

        assert_eq!(
            Ok(vec![s("Alpha"), s("Beta")]),
            evaluate_games(unused, vec![s("Alpha Alias"), s("Alpha"), s("Beta")], &finder),
        );

        assert_eq!(
            Err(Error::CliUnrecognizedGames {
                games: vec![s("Missing A"), s("Missing Z")],
            }),
            evaluate_games(unused, vec![s("Missing Z"), s("Alpha"), s("Missing A")], &finder),
        );

        let finder_with_restore_only = TitleFinder::new(&config, manifest, btree_set! { s("Old Name") });
        assert_eq!(
            Ok(vec![s("Old Name")]),
            evaluate_games(unused, vec![s("Old Name")], &finder_with_restore_only),
        );
        assert_eq!(
            Err(Error::CliUnrecognizedGames {
                games: vec![s("Old Name")],
            }),
            evaluate_backup_games(unused, vec![s("Old Name")], &finder_with_restore_only),
        );
    }

    #[test]
    fn load_rejects_zero_full_retention() {
        crate::resource::with_temp_config_dir(|dir| {
            write_file(&dir.joined("config.yaml"), b"backup:\n  retention: { full: 0 }\n");
            assert!(matches!(Ludusavi::load(), Err(Error::ConfigInvalid { .. })));
        });
    }

    #[test]
    fn back_up_preview_and_final_refresh_state() {
        let tmp = tempfile::tempdir().unwrap();
        let root = StrictPath::from(tmp.path());
        let save = root.joined("saves/game1/save.txt");
        let backup_dir = root.joined("backups");
        write_file(&save, b"hello");

        let manifest = make_manifest(vec![("Game 1", game_with_file(&save))]);
        let mut api = Ludusavi::new(make_config(backup_dir.clone()), manifest);

        // Preview does not create backup dir or write any backup.
        let preview = api
            .back_up(parameters::BackUp {
                finality: Finality::Preview,
                ..Default::default()
            })
            .unwrap();
        assert!(!backup_dir.exists());
        match preview.games.get("Game 1") {
            Some(ApiGame::Operative {
                decision,
                change,
                files,
                ..
            }) => {
                assert_eq!(&OperationStepDecision::Processed, decision);
                assert_eq!(&ScanChange::New, change);
                assert_eq!(1, files.len());
            }
            other => panic!("expected operative game output, got {other:?}"),
        }
        let listed_before = api.list_backups(parameters::ListBackups::default()).unwrap();
        assert!(listed_before.games.is_empty());

        // Final writes backup and calls refresh() so list_backups sees it immediately.
        let final_out = api
            .back_up(parameters::BackUp {
                finality: Finality::Final,
                ..Default::default()
            })
            .unwrap();
        assert!(backup_dir.is_dir());
        assert!(final_out.games.contains_key("Game 1"));

        let listed_after = api.list_backups(parameters::ListBackups::default()).unwrap();
        assert!(listed_after.games.contains_key("Game 1"));

        // Unrecognized game returns error.
        let err = api
            .back_up(parameters::BackUp {
                games: vec![s("No Such Game")],
                finality: Finality::Preview,
                ..Default::default()
            })
            .unwrap_err();
        assert_eq!(
            Error::CliUnrecognizedGames {
                games: vec![s("No Such Game")],
            },
            err,
        );
    }

    #[test]
    fn back_up_respects_disabled_games_filter_and_skip_downgrade() {
        let tmp = tempfile::tempdir().unwrap();
        let root = StrictPath::from(tmp.path());
        let save_disabled = root.joined("saves/disabled/save.txt");
        let save_cloud = root.joined("saves/cloud/save.txt");
        let backup_dir = root.joined("backups");
        write_file(&save_disabled, b"v1");
        write_file(&save_cloud, b"cloud-v1");

        let mut cloud_game = game_with_file(&save_cloud);
        cloud_game.cloud = CloudMetadata {
            epic: false,
            gog: false,
            origin: false,
            steam: true,
            uplay: false,
        };

        let manifest = make_manifest(vec![
            ("Disabled Game", game_with_file(&save_disabled)),
            ("Cloud Game", cloud_game),
        ]);
        let mut config = make_config(backup_dir.clone());
        config.disable_game_for_backup("Disabled Game");
        config.backup.filter.cloud.exclude = true;
        config.backup.filter.cloud.steam = true;

        let mut api = Ludusavi::new(config, manifest);

        // With no games specified and include_disabled = false:
        // - Disabled Game is reported as Ignored and not backed up
        // - Cloud Game is excluded by filter
        let out = api
            .back_up(parameters::BackUp {
                finality: Finality::Final,
                ..Default::default()
            })
            .unwrap();
        assert!(!out.games.contains_key("Cloud Game"));
        match out.games.get("Disabled Game") {
            Some(ApiGame::Operative { decision, .. }) => {
                assert_eq!(&OperationStepDecision::Ignored, decision);
            }
            other => panic!("expected ignored Disabled Game, got {other:?}"),
        }
        assert!(
            api.list_backups(parameters::ListBackups::default())
                .unwrap()
                .games
                .is_empty()
        );

        // Explicitly naming a cloud-filtered game overrides the filter.
        let cloud_out = api
            .back_up(parameters::BackUp {
                games: vec![s("Cloud Game")],
                finality: Finality::Final,
                ..Default::default()
            })
            .unwrap();
        assert!(cloud_out.games.contains_key("Cloud Game"));

        // include_disabled = true backs up Disabled Game.
        let enabled_out = api
            .back_up(parameters::BackUp {
                finality: Finality::Final,
                include_disabled: true,
                ..Default::default()
            })
            .unwrap();
        match enabled_out.games.get("Disabled Game") {
            Some(ApiGame::Operative { decision, .. }) => {
                assert_eq!(&OperationStepDecision::Processed, decision);
            }
            other => panic!("expected processed Disabled Game, got {other:?}"),
        }

        // skip_downgrade skips backup when live file mtime is older than the previous backup.
        write_file(&save_disabled, b"older-v2");
        let old_mtime: std::time::SystemTime = (chrono::Utc::now() - chrono::Duration::hours(2)).into();
        save_disabled.set_mtime(old_mtime).unwrap();

        api.back_up(parameters::BackUp {
            games: vec![s("Disabled Game")],
            finality: Finality::Final,
            skip_downgrade: true,
            ..Default::default()
        })
        .unwrap();

        // Restore to verify the backup still has v1 (older-v2 was skipped).
        write_file(&save_disabled, b"corrupted");
        api.restore(parameters::Restore {
            games: vec![s("Disabled Game")],
            finality: Finality::Final,
            ..Default::default()
        })
        .unwrap();
        assert_eq!(b"v1", read_file(&save_disabled).as_slice());

        // Without skip_downgrade, the older-mtime edit IS backed up.
        write_file(&save_disabled, b"older-v2");
        save_disabled.set_mtime(old_mtime).unwrap();
        api.back_up(parameters::BackUp {
            games: vec![s("Disabled Game")],
            finality: Finality::Final,
            skip_downgrade: false,
            ..Default::default()
        })
        .unwrap();
        write_file(&save_disabled, b"corrupted");
        api.restore(parameters::Restore {
            games: vec![s("Disabled Game")],
            finality: Finality::Final,
            ..Default::default()
        })
        .unwrap();
        assert_eq!(b"older-v2", read_file(&save_disabled).as_slice());
    }

    #[test]
    fn restore_handles_validation_preview_disabled_skip_downgrade_and_named_backup() {
        let tmp = tempfile::tempdir().unwrap();
        let root = StrictPath::from(tmp.path());
        let save = root.joined("saves/game1/save.txt");
        let backup_dir = root.joined("backups");
        write_file(&save, b"v1");

        let manifest = make_manifest(vec![("Game 1", game_with_file(&save)), ("Game 2", Game::default())]);
        let mut config = make_config(backup_dir);
        config.backup.retention = Retention::new(1, 1);
        let mut api = Ludusavi::new(config, manifest);

        // Named backup requires exactly 1 game (rejects 0 and 2+).
        assert_eq!(
            Err(Error::CliBackupIdWithMultipleGames),
            api.restore(parameters::Restore {
                games: vec![],
                backup: Some(s("b1")),
                ..Default::default()
            })
            .map(|_| ()),
        );
        assert_eq!(
            Err(Error::CliBackupIdWithMultipleGames),
            api.restore(parameters::Restore {
                games: vec![s("Game 1"), s("Game 2")],
                backup: Some(s("b1")),
                ..Default::default()
            })
            .map(|_| ()),
        );

        // Create two distinct backups (full v1, then differential v2).
        api.back_up(parameters::BackUp {
            games: vec![s("Game 1")],
            finality: Finality::Final,
            ..Default::default()
        })
        .unwrap();
        write_file(&save, b"v2");
        api.back_up(parameters::BackUp {
            games: vec![s("Game 1")],
            finality: Finality::Final,
            ..Default::default()
        })
        .unwrap();

        let listed = api.list_backups(parameters::ListBackups::default()).unwrap();
        let backups = match listed.games.get("Game 1") {
            Some(ApiGame::Stored { backups, .. }) => backups,
            other => panic!("expected stored backups, got {other:?}"),
        };
        assert_eq!(2, backups.len());
        let first_backup_id = backups[0].name.clone();

        // Invalid named backup ID fails with CliInvalidBackupId.
        assert_eq!(
            Err(Error::CliInvalidBackupId),
            api.restore(parameters::Restore {
                games: vec![s("Game 1")],
                backup: Some(s("does-not-exist")),
                finality: Finality::Final,
                ..Default::default()
            })
            .map(|_| ()),
        );

        // Preview leaves live file untouched.
        write_file(&save, b"live-change");
        api.restore(parameters::Restore {
            games: vec![s("Game 1")],
            finality: Finality::Preview,
            ..Default::default()
        })
        .unwrap();
        assert_eq!(b"live-change", read_file(&save).as_slice());

        // Disabled game is skipped when games=[] and include_disabled=false.
        api.config.disable_game_for_restore("Game 1");
        let disabled_out = api
            .restore(parameters::Restore {
                finality: Finality::Final,
                include_disabled: false,
                ..Default::default()
            })
            .unwrap();
        match disabled_out.games.get("Game 1") {
            Some(ApiGame::Operative { decision, .. }) => {
                assert_eq!(&OperationStepDecision::Ignored, decision);
            }
            other => panic!("expected ignored Game 1, got {other:?}"),
        }
        assert_eq!(b"live-change", read_file(&save).as_slice());

        // skip_downgrade skips restore when live file mtime is newer than backup.
        let future_mtime: std::time::SystemTime = (chrono::Utc::now() + chrono::Duration::hours(2)).into();
        save.set_mtime(future_mtime).unwrap();
        api.restore(parameters::Restore {
            finality: Finality::Final,
            include_disabled: true,
            skip_downgrade: true,
            ..Default::default()
        })
        .unwrap();
        assert_eq!(b"live-change", read_file(&save).as_slice());

        // Restoring the specific older named backup ID restores v1.
        api.restore(parameters::Restore {
            games: vec![s("Game 1")],
            backup: Some(first_backup_id),
            finality: Finality::Final,
            skip_downgrade: false,
            ..Default::default()
        })
        .unwrap();
        assert_eq!(b"v1", read_file(&save).as_slice());
    }

    #[test]
    fn list_backups_edit_backup_and_find_title() {
        let tmp = tempfile::tempdir().unwrap();
        let root = StrictPath::from(tmp.path());
        let save = root.joined("saves/game1/save.txt");
        let backup_dir = root.joined("backups");
        write_file(&save, b"v1");

        let manifest = make_manifest(vec![
            (
                "Game 1",
                Game {
                    files: btree_map! {
                        save.render(): GameFileEntry::default(),
                    },
                    steam: SteamMetadata { id: Some(4242) },
                    ..Default::default()
                },
            ),
            (
                "Game 1 Alias",
                Game {
                    alias: Some(s("Game 1")),
                    ..Default::default()
                },
            ),
        ]);
        let mut config = make_config(backup_dir);
        config.backup.retention = Retention::new(1, 1);
        let mut api = Ludusavi::new(config, manifest);

        // Errors before any backups exist:
        assert_eq!(
            Err(Error::GameIsUnrecognized),
            api.edit_backup(parameters::EditBackup {
                game: s("Unknown"),
                ..Default::default()
            }),
        );
        assert_eq!(
            Err(Error::NoSaveDataFound),
            api.edit_backup(parameters::EditBackup {
                game: s("Game 1"),
                backup: None,
                locked: Some(true),
                comment: None,
            }),
        );
        assert_eq!(
            Err(Error::CliInvalidBackupId),
            api.edit_backup(parameters::EditBackup {
                game: s("Game 1"),
                backup: Some(s("nope")),
                locked: Some(true),
                comment: None,
            }),
        );

        // Create two backups (full + differential) and edit both latest and named.
        api.back_up(parameters::BackUp {
            games: vec![s("Game 1")],
            finality: Finality::Final,
            ..Default::default()
        })
        .unwrap();
        write_file(&save, b"v2");
        api.back_up(parameters::BackUp {
            games: vec![s("Game 1")],
            finality: Finality::Final,
            ..Default::default()
        })
        .unwrap();

        let listed = api
            .list_backups(parameters::ListBackups {
                games: vec![s("Game 1 Alias")],
            })
            .unwrap();
        assert!(listed.overall.is_none());
        let first_id = match listed.games.get("Game 1") {
            Some(ApiGame::Stored { backups, .. }) => backups[0].name.clone(),
            other => panic!("expected stored backups, got {other:?}"),
        };

        // A failed lock must not be reported as saved, and a retry should still work.
        let mapping = api.layout.game_folder("Game 1").joined("mapping.yaml");
        let before = read_file(&mapping);
        let mut permissions = mapping.metadata().unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(mapping.as_std_path_buf().unwrap(), permissions).unwrap();
        assert!(matches!(
            api.edit_backup(parameters::EditBackup {
                game: s("Game 1"),
                locked: Some(true),
                ..Default::default()
            }),
            Err(Error::UnableToSaveBackupMapping { path, .. }) if path == mapping
        ));
        assert_eq!(before, read_file(&mapping));
        mapping.unset_readonly().unwrap();

        api.edit_backup(parameters::EditBackup {
            game: s("Game 1 Alias"),
            backup: None,
            locked: Some(true),
            comment: Some(s("latest note")),
        })
        .unwrap();
        api.edit_backup(parameters::EditBackup {
            game: s("Game 1"),
            backup: Some(first_id),
            locked: Some(true),
            comment: Some(s("first note")),
        })
        .unwrap();
        // Clear comment on latest with empty string.
        api.edit_backup(parameters::EditBackup {
            game: s("Game 1"),
            backup: None,
            locked: None,
            comment: Some(s("")),
        })
        .unwrap();

        let listed_after = api.list_backups(parameters::ListBackups::default()).unwrap();
        match listed_after.games.get("Game 1") {
            Some(ApiGame::Stored { backups, .. }) => {
                assert_eq!(2, backups.len());
                assert!(backups[0].locked);
                assert_eq!(Some(s("first note")), backups[0].comment);
                assert!(backups[1].locked);
                assert_eq!(None, backups[1].comment);
            }
            other => panic!("expected stored backups, got {other:?}"),
        }

        // Unrecognized game in list_backups returns error.
        assert_eq!(
            Err(Error::CliUnrecognizedGames {
                games: vec![s("Missing")],
            }),
            api.list_backups(parameters::ListBackups {
                games: vec![s("Missing")],
            })
            .map(|_| ()),
        );

        // find_title delegates to TitleFinder (Steam ID + alias).
        let by_steam = api.find_title(TitleQuery {
            steam_id: Some(4242),
            ..Default::default()
        });
        assert_eq!(vec![s("Game 1")], by_steam.keys().cloned().collect::<Vec<_>>());
        let by_alias = api.find_title(TitleQuery {
            names: vec![s("Game 1 Alias")],
            ..Default::default()
        });
        assert_eq!(vec![s("Game 1")], by_alias.keys().cloned().collect::<Vec<_>>());
    }

    #[test]
    fn restore_all_includes_backed_up_games_absent_from_manifest() {
        let tmp = tempfile::tempdir().unwrap();
        let root = StrictPath::from(tmp.path());
        let save = root.joined("saves/removed-game/save.txt");
        let backup_dir = root.joined("backups");
        write_file(&save, b"backed-up-data");

        let manifest = make_manifest(vec![("Removed From Manifest", game_with_file(&save))]);
        let mut api = Ludusavi::new(make_config(backup_dir.clone()), manifest);
        api.back_up(parameters::BackUp {
            finality: Finality::Final,
            ..Default::default()
        })
        .unwrap();

        // Remove live save and restore using an empty manifest (game is no longer in manifest).
        save.remove().unwrap();
        let mut restore_api = Ludusavi::new(make_config(backup_dir), Manifest::default());
        let out = restore_api
            .restore(parameters::Restore {
                finality: Finality::Final,
                ..Default::default()
            })
            .unwrap();
        assert!(out.games.contains_key("Removed From Manifest"));
        assert_eq!(b"backed-up-data", read_file(&save).as_slice());
    }

    #[test]
    fn backup_uses_custom_game_retention_override() {
        let tmp = tempfile::tempdir().unwrap();
        let root = StrictPath::from(tmp.path());
        let save_global = root.joined("saves/global/save.txt");
        let save_custom = root.joined("saves/custom/save.txt");
        let backup_dir = root.joined("backups");
        write_file(&save_global, b"v1");
        write_file(&save_custom, b"v1");

        let manifest = make_manifest(vec![
            ("Global Game", game_with_file(&save_global)),
            ("Custom Game", game_with_file(&save_custom)),
        ]);
        let mut config = make_config(backup_dir);
        config.backup.retention = Retention::new(1, 0);
        config.custom_games.push(crate::resource::config::CustomGame {
            name: s("Custom Game"),
            integration: crate::resource::config::Integration::Extend,
            retention: Some(Retention::new(2, 0)),
            ..Default::default()
        });

        let mut api = Ludusavi::new(config, manifest);
        api.back_up(parameters::BackUp {
            finality: Finality::Final,
            ..Default::default()
        })
        .unwrap();

        write_file(&save_global, b"v2");
        write_file(&save_custom, b"v2");
        api.back_up(parameters::BackUp {
            finality: Finality::Final,
            ..Default::default()
        })
        .unwrap();

        let listed = api.list_backups(parameters::ListBackups::default()).unwrap();
        let count = |name: &str| match listed.games.get(name) {
            Some(ApiGame::Stored { backups, .. }) => backups.len(),
            other => panic!("expected stored backups for {name}, got {other:?}"),
        };
        assert_eq!(1, count("Global Game"));
        assert_eq!(2, count("Custom Game"));
    }
}
