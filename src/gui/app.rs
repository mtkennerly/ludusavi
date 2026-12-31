use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    num::{NonZeroU8, NonZeroU64},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use iced::{Alignment, Length, Subscription, Task, keyboard, widget::scrollable};

use crate::{
    cloud::{Rclone, Remote, rclone_monitor},
    gui::{
        button,
        common::{
            AutomaticBackupOutcome, BackupPhase, BrowseFileSubject, BrowseSubject, Flags, GameAction, GameSelection,
            LastAutomaticBackup, LoadedManifest, Message, Operation, RestorePhase, Screen, ScrollSubject, UndoSubject,
            ValidatePhase, WatchEvent, WatchStatus,
        },
        modal::{self, CloudModalState, Modal, ModalField, ModalInputKind},
        notification::Notification,
        screen,
        shortcuts::{RootHistory, Shortcut, TextHistories, TextHistory},
        single_instance, style, tray,
        widget::{
            Column, Container, Element, IcedParentExt, Progress, Row, Stack, id, operation::container_scroll_offset,
        },
    },
    lang::TRANSLATOR,
    prelude::{
        EditAction, Error, Finality, RedirectEditActionField, Security, StrictPath, SyncDirection, app_dir,
        get_threads_from_env, initialize_rayon,
    },
    resource::{
        ResourceFile, SaveableResourceFile,
        cache::{self, Cache},
        config::{self, Config, CustomGame, CustomGameKind, GameSettings, Root},
        manifest::{Manifest, placeholder},
    },
    scan::{
        BackupId, Launchers, ScanChange, ScanKind, SteamIndex, SteamShortcuts, TitleFinder, game_filter,
        layout::BackupLayout, prepare_backup_target, registry::RegistryItem, scan_game_for_backup, semantic,
    },
    watch,
};

pub struct Executor(tokio::runtime::Runtime);

impl iced::Executor for Executor {
    fn new() -> Result<Self, iced::futures::io::Error> {
        let mut builder = tokio::runtime::Builder::new_multi_thread();
        builder.enable_all();

        if let Some(threads) = get_threads_from_env().or_else(|| Config::load().ok().and_then(|x| x.runtime.threads)) {
            initialize_rayon(threads);
            builder.worker_threads(threads.get());
        }

        builder.build().map(Self)
    }

    #[allow(clippy::let_underscore_future)]
    fn spawn(&self, future: impl std::future::Future<Output = ()> + Send + 'static) {
        let _ = tokio::runtime::Runtime::spawn(&self.0, future);
    }

    fn enter<R>(&self, f: impl FnOnce() -> R) -> R {
        let _guard = tokio::runtime::Runtime::enter(&self.0);
        f()
    }

    fn block_on<T>(&self, future: impl std::prelude::rust_2024::Future<Output = T>) -> T {
        self.0.block_on(future)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SaveKind {
    Config,
    Cache,
    Backup(String),
}

pub struct OperationStep {
    title: String,
    task: Task<Message>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum LoadOutcome<E> {
    Stale,
    Loaded,
    Failed(E),
    Aborted,
}

#[derive(Clone, Debug, Default)]
struct AsyncResource<T> {
    value: T,
    loading: bool,
    loaded: bool,
    generation: u64,
}

impl<T> AsyncResource<T> {
    fn get(&self) -> &T {
        &self.value
    }

    fn is_loading(&self) -> bool {
        self.loading
    }

    fn is_loaded(&self) -> bool {
        self.loaded
    }

    fn has_attempted_load(&self) -> bool {
        self.generation > 0
    }

    fn begin_load(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.loading = true;
        self.generation
    }

    fn finish_load<E>(&mut self, generation: u64, result: Option<Result<T, E>>) -> LoadOutcome<E> {
        if generation != self.generation {
            return LoadOutcome::Stale;
        }
        self.loading = false;
        match result {
            Some(Ok(value)) => {
                self.value = value;
                self.loaded = true;
                LoadOutcome::Loaded
            }
            Some(Err(err)) => LoadOutcome::Failed(err),
            None => LoadOutcome::Aborted,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum WindowState {
    #[default]
    Closed,
    Opening(iced::window::Id),
    Open(iced::window::Id),
}

impl WindowState {
    fn id(&self) -> Option<iced::window::Id> {
        match self {
            Self::Closed => None,
            Self::Opening(id) | Self::Open(id) => Some(*id),
        }
    }

    fn is_closed(&self) -> bool {
        matches!(self, Self::Closed)
    }

    fn is_opening(&self) -> bool {
        matches!(self, Self::Opening(_))
    }

    fn take_id(&mut self) -> Option<iced::window::Id> {
        let id = self.id();
        *self = Self::Closed;
        id
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WindowTask {
    FindMissingRoots,
    CheckAppRelease,
}

#[derive(Clone, Debug, Default)]
struct ActiveAutomaticBackup {
    requested_games: Vec<String>,
    backed_up_games: BTreeMap<String, ScanChange>,
    failed_games: BTreeSet<String>,
}

#[derive(Default)]
struct WatchState {
    monitor: watch::Monitor,
    scanner: Arc<Mutex<watch::Scanner>>,
    index: Option<Arc<watch::Index>>,
    index_dirty: bool,
    index_generation: u64,
    scanning: bool,
    active_backup: Option<ActiveAutomaticBackup>,
    last_backup: Option<LastAutomaticBackup>,
}

impl WatchState {
    fn new(config: &config::Watch) -> Self {
        Self {
            monitor: watch::Monitor::new(config.exit_delay_duration()),
            ..Self::default()
        }
    }

    fn invalidate_index(&mut self) {
        self.index_dirty = true;
        self.index_generation = self.index_generation.wrapping_add(1);
    }

    fn set_enabled(&mut self, enabled: bool) {
        self.monitor.reset();
        self.index_generation = self.index_generation.wrapping_add(1);
        if enabled {
            self.index_dirty = true;
        } else {
            self.index = None;
            self.index_dirty = false;
        }
    }

    fn set_exit_delay(&mut self, exit_delay: Duration) {
        self.monitor.set_exit_delay(exit_delay);
    }

    fn needs_index_build(&self) -> bool {
        self.index.is_none() || self.index_dirty
    }

    fn status(&self) -> WatchStatus {
        WatchStatus {
            index_built: self.index.is_some(),
            running_games: self.monitor.running().iter().cloned().collect(),
            pending_games: self.monitor.pending().map(str::to_string).collect(),
            last_backup: self.last_backup.clone(),
        }
    }
}

#[derive(Default)]
pub struct App {
    flags: Flags,
    config: Config,
    manifest: AsyncResource<LoadedManifest>,
    cache: Cache,
    operation: Operation,
    backup_config: Option<Arc<Config>>,
    screen: Screen,
    modals: Vec<Modal>,
    backup_screen: screen::Backup,
    restore_screen: screen::Restore,
    custom_games_screen: screen::CustomGames,
    operation_should_cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    operation_steps: Vec<OperationStep>,
    operation_steps_active: usize,
    progress: Progress,
    backups_to_restore: HashMap<String, BackupId>,
    updating_manifest: bool,
    finding_roots: bool,
    pending_window_tasks: Vec<WindowTask>,
    pending_activations: Vec<single_instance::Activation>,
    notify_on_single_game_scanned: Option<(String, Screen)>,
    manifest_notification: Option<Notification>,
    timed_notification: Option<Notification>,
    scroll_offsets: HashMap<ScrollSubject, scrollable::AbsoluteOffset>,
    text_histories: TextHistories,
    active_text_input: Option<(UndoSubject, usize)>,
    rclone_monitor_sender: Option<iced::futures::channel::mpsc::Sender<rclone_monitor::Input>>,
    rclone_monitor_generation: u64,
    exiting: bool,
    system_theme: iced::theme::Mode,
    pending_save: HashMap<SaveKind, Instant>,
    modifiers: keyboard::Modifiers,
    jump_to_game_after_scan: Option<String>,
    watch: WatchState,
    window: WindowState,
    window_size: Option<iced::Size>,
    tray: Option<tray::Tray>,
}

impl App {
    fn go_idle(&mut self) {
        if self.exiting {
            self.flush_all_saves();
            self.tray = None;
            single_instance::cleanup();
            std::process::exit(0);
        }

        self.operation = Operation::Idle;
        if let Some(active) = self.backup_config.take()
            && active.backup.game_settings != self.config.backup.game_settings
        {
            self.clear_backup_results();
        }
        self.operation_steps.clear();
        self.operation_steps_active = 0;
        self.close_specific_modal_alt(modal::Kind::ActiveScanGames);
        self.progress.reset();
        self.operation_should_cancel
            .swap(false, std::sync::atomic::Ordering::Relaxed);
        self.notify_on_single_game_scanned = None;
        self.watch.active_backup = None;
    }

    fn show_modal(&mut self, modal: Modal) -> Task<Message> {
        let pos = if matches!(modal.variant(), modal::ModalVariant::Loading) {
            self.modals.len()
        } else {
            self.modals
                .iter()
                .rposition(|m| !matches!(m.variant(), modal::ModalVariant::Loading))
                .map_or(0, |i| i + 1)
        };

        let replace = pos > 0
            && self
                .modals
                .get(pos - 1)
                .is_some_and(|last| last.kind() == modal.kind() && !modal.stackable());

        if replace {
            self.modals[pos - 1] = modal;
        } else {
            self.modals.insert(pos, modal);
        }

        self.reset_scroll_position(ScrollSubject::Modal);
        self.refresh_scroll_position()
    }

    fn close_modal(&mut self) -> Task<Message> {
        if let Some(modal) = self.modals.pop() {
            self.reset_scroll_position(ScrollSubject::Modal);
            let need_cancel_cloud = modal.is_cloud_active();
            Task::batch([
                self.refresh_scroll_position(),
                if need_cancel_cloud {
                    self.cancel_operation()
                } else {
                    Task::none()
                },
            ])
        } else {
            Task::none()
        }
    }

    fn close_specific_modal(&mut self, kind: modal::Kind) -> Task<Message> {
        self.modals.retain(|modal| modal.kind() != kind);
        self.refresh_scroll_position()
    }

    fn close_specific_modal_alt(&mut self, kind: modal::Kind) {
        self.modals.retain(|modal| modal.kind() != kind);
    }

    fn show_error(&mut self, error: Error) -> Task<Message> {
        self.show_modal(Modal::Error { variant: error })
    }

    fn save(&mut self) {
        self.flush_saves(false, |_| true);
    }

    fn flush_all_saves(&mut self) {
        self.flush_saves(true, |_| true);
    }

    fn flush_backup_saves(&mut self, games: Option<&GameSelection>) {
        self.flush_saves(true, |kind| match kind {
            SaveKind::Backup(game) => games.is_none_or(|selection| selection.contains(game)),
            SaveKind::Config | SaveKind::Cache => false,
        });
    }

    fn flush_saves(&mut self, force: bool, should_flush: impl Fn(&SaveKind) -> bool) {
        let threshold = Duration::from_secs(1);
        let now = Instant::now();

        let mut failures = vec![];
        self.pending_save.retain(|item, then| {
            if !should_flush(item) || (!force && (now - *then) < threshold) {
                return true;
            }

            match item {
                SaveKind::Config => self.config.save(),
                SaveKind::Cache => self.cache.save(),
                SaveKind::Backup(game) => {
                    if let Err(error) = self.restore_screen.log.save_backup_comment(game) {
                        failures.push((game.clone(), error));
                    }
                }
            }

            false
        });

        let errors: Vec<_> = failures
            .into_iter()
            .map(|(game, error)| {
                log::error!("[{game}] Failed to save backup metadata: {error:?}");
                // The displayed comment was edited before the save.
                self.invalidate_restore_entry(&game);
                Error::BackupEditFailed {
                    game,
                    source: Box::new(error),
                }
            })
            .collect();
        if !errors.is_empty() {
            let _ = self.show_modal(Modal::Errors { errors });
        }
    }

    fn save_config(&mut self) {
        self.pending_save.insert(SaveKind::Config, Instant::now());
    }

    fn save_cache(&mut self) {
        self.pending_save.insert(SaveKind::Cache, Instant::now());
    }

    fn save_backup(&mut self, game: &str) {
        self.pending_save
            .insert(SaveKind::Backup(game.to_string()), Instant::now());
    }

    fn invalidate_path_caches(&self) {
        for x in &self.config.roots {
            x.path().invalidate_cache();
        }
        for x in &self.config.redirects {
            x.source.invalidate_cache();
            x.target.invalidate_cache();
        }
        self.config.backup.path.invalidate_cache();
        self.config.restore.path.invalidate_cache();
        self.config.backup.toggled_paths.invalidate_path_caches();
    }

    fn register_notify_on_single_game_scanned(&mut self) {
        if let Some(GameSelection::Single { game }) = self.operation.games() {
            self.notify_on_single_game_scanned = Some((game.clone(), self.screen));
        }
    }

    fn handle_notify_on_single_game_scanned(&mut self) -> bool {
        if let Some((name, screen)) = self.notify_on_single_game_scanned.as_ref() {
            let log = match self.operation {
                Operation::Backup { .. } => &self.backup_screen.log,
                Operation::Restore { .. } => &self.restore_screen.log,
                _ => return false,
            };
            let found = log.entries.iter().any(|x| &x.scan_info.game_name == name);

            if *screen != Screen::CustomGames && found {
                return found;
            }

            let msg = TRANSLATOR.notify_single_game_status(found);
            self.timed_notification = Some(Notification::new(msg).expires(3));
            return found;
        }

        false
    }

    fn clear_backup_results(&mut self) {
        self.backup_screen.log.clear();
        self.backup_screen.duplicate_detector.clear();
        self.backup_screen.previewed_games.clear();
    }

    fn backup_snapshot(&self) -> Arc<Config> {
        self.backup_config
            .clone()
            .unwrap_or_else(|| Arc::new(self.config.clone()))
    }

    fn cloud_sync_modal_mut(&mut self) -> Option<&mut Modal> {
        self.modals
            .iter_mut()
            .rev()
            .find(|modal| modal.kind() == modal::Kind::ConfirmCloudSync)
    }

    fn start_sync_cloud(
        &mut self,
        target: Result<(StrictPath, String), Error>,
        direction: SyncDirection,
        finality: Finality,
        games: Option<GameSelection>,
        standalone: bool,
    ) -> Result<(), Error> {
        let (local, cloud) = target?;
        let config = self.backup_config.as_deref().unwrap_or(&self.config);
        let remote = crate::cloud::validate_cloud_config(config, &cloud)?;

        let games = match games {
            Some(games) => BackupLayout::new(local.clone()).cloud_game_folders(games.iter())?,
            None => vec![],
        };

        if self.rclone_monitor_sender.is_none() {
            return Err(Error::UnableToSynchronizeCloud(
                crate::prelude::CommandError::Launched {
                    program: self.config.apps.rclone.path.raw().into(),
                    args: vec![],
                    raw: "Cloud sync monitor is not ready".to_string(),
                },
            ));
        }

        let rclone = Rclone::new(config.apps.rclone.clone(), remote);
        match rclone.sync(&local, &cloud, direction, finality, &games) {
            Ok(process) => {
                let next_generation = self.rclone_monitor_generation.wrapping_add(1);
                let send_result = match self.rclone_monitor_sender.as_mut() {
                    Some(sender) => sender
                        .try_send(rclone_monitor::Input::Process(next_generation, process))
                        .map_err(|e| e.to_string()),
                    None => Err("Cloud sync monitor is not ready".to_string()),
                };
                if let Err(raw) = send_result {
                    return Err(Error::UnableToSynchronizeCloud(
                        crate::prelude::CommandError::Launched {
                            program: self.config.apps.rclone.path.raw().into(),
                            args: vec![],
                            raw,
                        },
                    ));
                }

                if standalone {
                    self.operation = Operation::new_cloud(direction, finality);
                } else {
                    self.operation.update_integrated_cloud(finality);
                }
                self.progress.start();
                self.rclone_monitor_generation = next_generation;
            }
            Err(e) => {
                return Err(Error::UnableToSynchronizeCloud(e));
            }
        }

        Ok(())
    }

    fn handle_backup(&mut self, phase: BackupPhase) -> Task<Message> {
        const SCAN_KIND: ScanKind = ScanKind::Backup;

        match phase {
            BackupPhase::Confirm { games } => self.show_modal(Modal::ConfirmBackup { games }),
            BackupPhase::Start {
                preview,
                repair,
                jump,
                mut games,
            } => {
                if !self.operation.idle() {
                    return Task::none();
                }

                let will_clear_log = games.is_none() && !self.backup_screen.log.is_filtered();
                if games.is_none() && self.backup_screen.log.is_filtered() {
                    games = Some(GameSelection::group(self.backup_screen.log.visible_games(
                        SCAN_KIND,
                        &self.config,
                        &self.manifest.get().extended,
                        &self.backup_screen.duplicate_detector,
                    )));
                }

                if !preview {
                    self.flush_backup_saves(games.as_ref());
                    if self.modals.iter().any(Modal::blocks_new_backups) {
                        return Task::none();
                    }
                }

                if !self.config.backup.game_settings.together() && self.config.backup.path.raw().trim().is_empty() {
                    let notification_task = self.finish_automatic_backup(true);
                    let error = Error::CannotPrepareBackupTarget {
                        path: self.config.backup.path.clone(),
                    };
                    return Task::batch([notification_task, self.show_error(error)]);
                }
                if self.config.backup.game_settings == GameSettings::Separate && config::MACHINE.is_none() {
                    let notification_task = self.finish_automatic_backup(true);
                    let error = Error::ConfigInvalid {
                        why: TRANSLATOR.machine_unavailable(),
                    };
                    return Task::batch([notification_task, self.show_error(error)]);
                }
                let mut cleared_log = false;
                if will_clear_log {
                    self.backup_screen.log.clear();
                    self.backup_screen.duplicate_detector.clear();
                    self.reset_scroll_position(ScrollSubject::Backup);
                    cleared_log = true;
                }

                if jump && let Some(GameSelection::Single { game }) = &games {
                    self.jump_to_game_after_scan = Some(game.clone());
                }

                self.operation =
                    Operation::new_backup(if preview { Finality::Preview } else { Finality::Final }, games);
                self.operation.set_force_new_full_backups(repair);
                // Settings stay editable. Pin both cloud phases and the intervening scan to one config.
                self.invalidate_path_caches();
                self.backup_config = Some(Arc::new(self.config.clone()));

                if !preview
                    && let Err(e) = self
                        .config
                        .backup
                        .targets()
                        .iter()
                        .try_for_each(|(_, path)| prepare_backup_target(path))
                {
                    let notification_task = self.finish_automatic_backup(true);
                    self.go_idle();
                    return Task::batch([notification_task, self.show_error(e)]);
                }

                Task::batch([
                    self.close_specific_modal(modal::Kind::ConfirmBackup),
                    if repair {
                        self.switch_screen(Screen::Backup)
                    } else {
                        Task::none()
                    },
                    self.refresh_scroll_position_on_log(cleared_log),
                    self.handle_backup(BackupPhase::CloudCheck),
                ])
            }
            BackupPhase::CloudCheck => {
                if self.operation.preview()
                    || !self.config.cloud.synchronize
                    || crate::cloud::validate_cloud_config(&self.config, &self.config.cloud.path).is_err()
                {
                    return self.handle_backup(BackupPhase::Load);
                }

                let target = crate::cloud::target(&self.backup_snapshot(), false);
                let games = self.operation.games();

                match self.start_sync_cloud(target, SyncDirection::Upload, Finality::Preview, games.cloned(), false) {
                    Ok(_) => {
                        // deferring to `transition_from_cloud_step`
                        Task::none()
                    }
                    Err(e) => {
                        self.operation.push_error(e);
                        self.handle_backup(BackupPhase::Load)
                    }
                }
            }
            BackupPhase::Load => {
                self.invalidate_path_caches();
                self.timed_notification = None;

                let preview = self.operation.preview();
                let full = self.operation.full();
                let games = self.operation.games().cloned();

                if preview && full {
                    self.backup_screen.previewed_games.clear();
                }

                let all_scanned = !self.backup_screen.log.contains_unscanned_games();
                if let Some(games) = &games {
                    self.backup_screen.log.unscan_games(games);
                }
                self.progress.start();

                let mut manifest = self.manifest.get().primary.clone();
                let config = self.backup_snapshot();
                let previewed_games = self.backup_screen.previewed_games.clone();

                Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || {
                            manifest.incorporate_extensions(&config);
                            let subjects: HashSet<_> = if let Some(games) = &games {
                                manifest.0.keys().filter(|k| games.contains(k)).cloned().collect()
                            } else if !previewed_games.is_empty() && all_scanned {
                                manifest
                                    .0
                                    .keys()
                                    .filter(|k| previewed_games.contains(*k))
                                    .cloned()
                                    .collect()
                            } else {
                                manifest.processable_titles().cloned().collect()
                            };

                            // HashSet -> Vec because randomized order looks nicer in the GUI.
                            let subjects: Vec<_> = subjects.into_iter().collect();

                            let roots = config.expanded_roots();
                            let layouts = config.backup.layouts();
                            let existing = layouts.iter().flat_map(|(_, l)| l.restorable_game_set()).collect();
                            let manifest = Arc::new(manifest);
                            let mut title_finder = TitleFinder::new(&config, Arc::clone(&manifest), existing);
                            if games.is_some() || (!previewed_games.is_empty() && all_scanned) {
                                title_finder = title_finder.for_subjects(&subjects);
                            }
                            let steam = SteamShortcuts::scan(&title_finder);
                            let steam_index =
                                Arc::new(SteamIndex::scan(&roots, &app_dir(), &subjects, &manifest, &steam));
                            let launchers = Launchers::scan(&roots, &manifest, &subjects, &title_finder, None);

                            (
                                subjects,
                                manifest,
                                layouts,
                                Arc::new(roots),
                                steam,
                                steam_index,
                                launchers,
                            )
                        })
                        .await
                        .unwrap_or_else(|error| {
                            log::error!("Backup load task failed: {error}");
                            (
                                vec![],
                                Arc::new(Manifest::default()),
                                vec![],
                                Arc::new(vec![]),
                                SteamShortcuts::default(),
                                Arc::new(SteamIndex::default()),
                                Launchers::default(),
                            )
                        })
                    },
                    move |(subjects, manifest, layouts, roots, steam, steam_index, heroic)| {
                        Message::Backup(BackupPhase::RegisterCommands {
                            subjects,
                            manifest,
                            layouts,
                            roots,
                            steam,
                            steam_index,
                            launchers: heroic,
                        })
                    },
                )
            }
            BackupPhase::RegisterCommands {
                subjects,
                manifest,
                layouts,
                roots,
                steam,
                steam_index,
                launchers,
            } => {
                log::info!("beginning backup with {} steps", subjects.len());
                let preview = self.operation.preview();
                let single = self.operation.games().is_some_and(|x| x.is_single());

                if self.operation_should_cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    self.go_idle();
                    return Task::none();
                }

                if subjects.is_empty() {
                    if let Some(games) = self.operation.games() {
                        for game in games.iter() {
                            let duplicates = self.backup_screen.duplicate_detector.remove_game(game);
                            self.backup_screen.log.remove_game(
                                game,
                                &self.backup_screen.duplicate_detector,
                                &duplicates,
                                &self.config,
                                SCAN_KIND,
                            );
                        }
                        self.cache.backup.recent_games.retain(|x| !games.contains(x));
                        self.save_cache();
                    }
                    self.go_idle();
                    return Task::none();
                }

                self.progress.set_max(subjects.len() as f32);
                if self.watch.active_backup.is_none() {
                    self.register_notify_on_single_game_scanned();
                }

                let config = self.backup_snapshot();
                let layouts = Arc::new(layouts);
                let launchers = std::sync::Arc::new(launchers);
                let filter = std::sync::Arc::new(config.backup.filter.clone());
                let prefix_candidates = std::sync::Arc::new(semantic::PrefixCandidates::new(
                    &config, &manifest, &roots, &launchers, &steam, &subjects,
                ));
                let steam_shortcuts = std::sync::Arc::new(steam);
                let games_specified = self.operation.games_specified();
                let force_new_full = self.operation.should_force_new_full_backups();

                for key in subjects {
                    let Some(game) = manifest.0.get(&key).cloned() else {
                        log::warn!("[{key}] missing from manifest during backup; skipping");
                        continue;
                    };
                    let config = config.clone();
                    let roots = roots.clone();
                    let launchers = launchers.clone();
                    let prefix_candidates = prefix_candidates.clone();
                    let layouts = layouts.clone();
                    let filter = filter.clone();
                    let steam_shortcuts = steam_shortcuts.clone();
                    let steam_index = steam_index.clone();
                    let cancel_flag = self.operation_should_cancel.clone();
                    let title = key.clone();
                    let key_for_error = key.clone();
                    let task = Task::perform(
                        async move {
                            tokio::task::spawn_blocking(move || {
                                if key.trim().is_empty() || cancel_flag.load(std::sync::atomic::Ordering::Relaxed) {
                                    return (None, None, false);
                                }
                                let wine_ctx = prefix_candidates.for_game(&key, &config);
                                let mut syncable = false;
                                let mut scan: Option<crate::scan::ScanInfo> = None;
                                let mut backup: Option<crate::scan::BackupInfo> = None;
                                // The cloud filter applies to the whole game, including a new partition.
                                let existing = layouts.len() > 1
                                    && filter.excludes(games_specified, false, &game.cloud)
                                    && layouts.iter().any(|(_, layout)| layout.game_layout(&key).has_backups());
                                let now = chrono::Utc::now();
                                for (partition, layout) in layouts.iter() {
                                    let previous = layout.latest_backup(
                                        &key,
                                        SCAN_KIND,
                                        &config.redirects,
                                        config.restore.reverse_redirects,
                                        &config.restore.toggled_paths,
                                        config.backup.only_constructive,
                                        wine_ctx.as_ref(),
                                    );

                                    if filter.excludes(games_specified, existing || previous.is_some(), &game.cloud) {
                                        log::trace!("[{key}] excluded by backup filter");
                                        continue;
                                    }

                                    let mut scan_info = scan_game_for_backup(
                                        &game,
                                        &key,
                                        &roots,
                                        &app_dir(),
                                        &launchers,
                                        &filter,
                                        None,
                                        &config.backup.toggled_paths,
                                        &config.backup.toggled_registry,
                                        previous.as_ref(),
                                        &config.redirects,
                                        config.restore.reverse_redirects,
                                        &steam_shortcuts,
                                        config.backup.only_constructive,
                                        &steam_index,
                                    );
                                    partition.filter(&mut scan_info);
                                    let backup_info = if !preview && (single || config.is_game_enabled_for_backup(&key))
                                    {
                                        let retention = config
                                            .backup_retention_for_game(&key)
                                            .with_force_new_full(force_new_full);
                                        layout.game_layout(&key).back_up(
                                            &scan_info,
                                            &now,
                                            &config.backup.format,
                                            retention,
                                            config.backup.only_constructive,
                                        )
                                    } else {
                                        None
                                    };
                                    if *partition != crate::scan::Partition::Settings {
                                        syncable = backup_info
                                            .as_ref()
                                            .is_some_and(|info| scan_info.needs_cloud_sync(info));
                                    }
                                    // The GUI has one row per game. Keep failures from either history.
                                    if let Some(combined) = &mut scan {
                                        combined.has_backups |= scan_info.has_backups;
                                        combined.found_files.extend(scan_info.found_files);
                                    } else {
                                        scan = Some(scan_info);
                                    }
                                    if let Some(info) = backup_info {
                                        let combined = backup.get_or_insert_default();
                                        combined.failed_files.extend(info.failed_files);
                                        combined.failed_registry.extend(info.failed_registry);
                                        combined.discarded |= info.discarded;
                                    }
                                }
                                (scan, backup, syncable)
                            })
                            .await
                            .unwrap_or_else(|error| {
                                log::error!("[{key_for_error}] Backup task failed: {error}");
                                (None, None, false)
                            })
                        },
                        move |(scan_info, backup_info, syncable)| {
                            Message::Backup(BackupPhase::GameScanned {
                                scan_info,
                                backup_info,
                                syncable,
                            })
                        },
                    );
                    self.operation_steps.push(OperationStep { title, task });
                }

                self.operation_steps_active = 100.min(self.operation_steps.len());

                let mut tasks = vec![];
                for step in self.operation_steps.drain(..self.operation_steps_active) {
                    self.operation.add_active_game(step.title);
                    tasks.push(step.task);
                }
                Task::batch(tasks)
            }
            BackupPhase::GameScanned {
                scan_info,
                backup_info,
                syncable,
            } => {
                self.progress.step();
                let full = self.operation.full();

                if let Some(mut scan_info) = scan_info {
                    log::trace!(
                        "step {} / {}: {}",
                        self.progress.current,
                        self.progress.max,
                        scan_info.game_name
                    );
                    self.operation.remove_active_game(&scan_info.game_name);
                    if let Some(backup_info) = backup_info.as_ref()
                        && !backup_info.successful()
                    {
                        self.operation.flag_failed_entries();
                    }
                    if let Some(active) = &mut self.watch.active_backup
                        && let Some(backup_info) = backup_info.as_ref()
                    {
                        if backup_info.successful() {
                            let change = match scan_info.overall_change() {
                                ScanChange::New => ScanChange::New,
                                _ => ScanChange::Different,
                            };
                            active.backed_up_games.insert(scan_info.game_name.clone(), change);
                        } else {
                            active.failed_games.insert(scan_info.game_name.clone());
                        }
                    }
                    if scan_info.can_report_game() {
                        if let Some(backup_info) = backup_info.as_ref() {
                            if syncable {
                                self.operation.add_syncable_game(scan_info.game_name.clone());
                            }
                            // Reload the displayed history even if publication could not be confirmed.
                            if !backup_info.discarded || backup_info.mapping_save_failed() {
                                self.invalidate_restore_entry(&scan_info.game_name);
                            }
                            scan_info.clear_processed_changes(backup_info, SCAN_KIND);
                        }

                        let duplicates = self.backup_screen.duplicate_detector.add_game(
                            &scan_info,
                            self.config
                                .is_game_enabled_for_operation(&scan_info.game_name, SCAN_KIND),
                        );
                        self.backup_screen.previewed_games.insert(scan_info.game_name.clone());
                        self.backup_screen.log.update_game(
                            scan_info,
                            backup_info,
                            &self.config.backup.sort,
                            &self.backup_screen.duplicate_detector,
                            &duplicates,
                            None,
                            &self.config,
                            SCAN_KIND,
                        );
                    } else if !full {
                        let duplicates = self.backup_screen.duplicate_detector.remove_game(&scan_info.game_name);
                        self.backup_screen.log.remove_game(
                            &scan_info.game_name,
                            &self.backup_screen.duplicate_detector,
                            &duplicates,
                            &self.config,
                            SCAN_KIND,
                        );
                        self.cache.backup.recent_games.remove(&scan_info.game_name);
                    }
                } else {
                    log::trace!(
                        "step {} / {}, awaiting {}",
                        self.progress.current,
                        self.progress.max,
                        self.operation_steps_active
                    );
                }

                match self.operation_steps.pop() {
                    Some(step) => {
                        self.operation.add_active_game(step.title);
                        step.task
                    }
                    None => {
                        self.operation_steps_active -= 1;
                        if self.operation_steps_active == 0 {
                            self.handle_backup(BackupPhase::CloudSync)
                        } else {
                            Task::none()
                        }
                    }
                }
            }
            BackupPhase::CloudSync => {
                if self.operation_should_cancel.load(std::sync::atomic::Ordering::Relaxed)
                    || !self.operation.should_sync_cloud_after()
                {
                    return self.handle_backup(BackupPhase::Done);
                }

                let target = crate::cloud::target(&self.backup_snapshot(), false);
                let games = GameSelection::group(self.operation.syncable_games().cloned().unwrap_or_default());

                if games.is_empty() {
                    return self.handle_backup(BackupPhase::Done);
                }

                match self.start_sync_cloud(target, SyncDirection::Upload, Finality::Final, Some(games), false) {
                    Ok(_) => {
                        // deferring to `transition_from_cloud_step`
                        Task::none()
                    }
                    Err(e) => {
                        self.operation.push_error(e);
                        self.handle_backup(BackupPhase::Done)
                    }
                }
            }
            BackupPhase::Done => {
                log::info!("completed backup");
                let preview = self.operation.preview();
                let full = self.operation.full();

                let found_single = self.handle_notify_on_single_game_scanned();

                if full {
                    self.cache.backup.recent_games.clear();
                }

                for entry in &self.backup_screen.log.entries {
                    self.cache.backup.recent_games.insert(entry.scan_info.game_name.clone());
                }

                if !preview && full {
                    self.backup_screen.previewed_games.clear();
                }

                self.save_cache();

                if self.operation.failed_entries() {
                    self.operation.push_error(Error::SomeEntriesFailed);
                }

                let errors = self.operation.errors().cloned();
                let has_errors = errors.as_ref().is_some_and(|e| !e.is_empty());
                let desktop_notification_task = self.finish_automatic_backup(has_errors);
                self.go_idle();

                let next_task = if let Some(errors) = errors
                    && !errors.is_empty()
                {
                    self.show_modal(Modal::Errors { errors })
                } else if let Some(jump) = self.jump_to_game_after_scan.take()
                    && found_single
                {
                    use crate::gui::widget::operation::container_scroll_offset;

                    self.backup_screen.log.expand_game(
                        &jump,
                        &self.backup_screen.duplicate_detector,
                        &self.config,
                        SCAN_KIND,
                    );

                    self.switch_screen(Screen::Backup)
                        .chain(container_scroll_offset(jump.into()).map(move |offset| match offset {
                            Some(position) => Message::Scroll {
                                subject: ScrollSubject::Backup,
                                position,
                            },
                            None => Message::Ignore,
                        }))
                } else {
                    Task::none()
                };

                Task::batch([desktop_notification_task, next_task])
            }
        }
    }

    fn handle_restore(&mut self, phase: RestorePhase) -> Task<Message> {
        const SCAN_KIND: ScanKind = ScanKind::Restore;

        match phase {
            RestorePhase::Confirm { games } => self.show_modal(Modal::ConfirmRestore { games }),
            RestorePhase::Start { preview, mut games } => {
                if !self.operation.idle() {
                    return Task::none();
                }

                let path = self.config.restore.path.clone();
                if !path.is_dir() {
                    return self.show_modal(Modal::Error {
                        variant: Error::RestorationSourceInvalid { path },
                    });
                }

                let mut cleared_log = false;
                if games.is_none() {
                    if self.restore_screen.log.is_filtered() {
                        games = Some(GameSelection::group(self.restore_screen.log.visible_games(
                            SCAN_KIND,
                            &self.config,
                            &self.manifest.get().extended,
                            &self.restore_screen.duplicate_detector,
                        )));
                    } else {
                        self.flush_backup_saves(None);
                        self.restore_screen.log.clear();
                        self.restore_screen.duplicate_detector.clear();
                        self.reset_scroll_position(ScrollSubject::Restore);
                        cleared_log = true;
                    }
                }
                if !cleared_log {
                    self.flush_backup_saves(games.as_ref());
                }

                self.operation =
                    Operation::new_restore(if preview { Finality::Preview } else { Finality::Final }, games);

                self.invalidate_path_caches();
                self.timed_notification = None;

                Task::batch([
                    self.close_modal(),
                    self.refresh_scroll_position_on_log(cleared_log),
                    self.handle_restore(RestorePhase::CloudCheck),
                ])
            }
            RestorePhase::CloudCheck => {
                let Some(cloud) = crate::cloud::restore_remote(&self.config, &self.config.restore.path) else {
                    return self.handle_restore(RestorePhase::Load);
                };
                if self.operation.preview()
                    || !self.config.cloud.synchronize
                    || crate::cloud::validate_cloud_config(&self.config, &self.config.cloud.path).is_err()
                {
                    return self.handle_restore(RestorePhase::Load);
                }

                let local = self.config.restore.path.clone();
                let games = self.operation.games();

                match self.start_sync_cloud(
                    Ok((local, cloud)),
                    SyncDirection::Upload,
                    Finality::Preview,
                    games.cloned(),
                    false,
                ) {
                    Ok(_) => {
                        // waiting for background thread
                        Task::none()
                    }
                    Err(e) => {
                        self.operation.push_error(e);
                        self.handle_restore(RestorePhase::Load)
                    }
                }
            }
            RestorePhase::Load => {
                let restore_path = self.config.restore.path.clone();
                let candidate_scan_input = self
                    .config
                    .scan
                    .redirect_wine
                    .then(|| (self.config.clone(), self.manifest.get().primary.clone()));

                self.progress.start();

                let fallback_restore_path = restore_path.clone();

                Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || {
                            let layout = BackupLayout::new(restore_path);
                            let restorables = layout.restorable_games();
                            let prefix_candidates = candidate_scan_input
                                .map(|(config, mut manifest)| {
                                    manifest.incorporate_extensions(&config);
                                    let manifest = Arc::new(manifest);
                                    let title_finder =
                                        TitleFinder::new(&config, Arc::clone(&manifest), layout.restorable_game_set())
                                            .for_subjects(&restorables);
                                    semantic::PrefixCandidates::scan(&config, &manifest, &title_finder, &restorables)
                                })
                                .unwrap_or_default();
                            (layout, restorables, prefix_candidates)
                        })
                        .await
                        .unwrap_or_else(|error| {
                            log::error!("Restore load task failed: {error}");
                            (
                                BackupLayout::new(fallback_restore_path),
                                vec![],
                                semantic::PrefixCandidates::default(),
                            )
                        })
                    },
                    move |(layout, restorables, prefix_candidates)| {
                        Message::Restore(RestorePhase::RegisterCommands {
                            layout,
                            restorables,
                            prefix_candidates,
                        })
                    },
                )
            }
            RestorePhase::RegisterCommands {
                mut restorables,
                layout,
                prefix_candidates,
            } => {
                log::info!("beginning restore with {} steps", restorables.len());
                let preview = self.operation.preview();
                let games = self.operation.games();
                let single = games.is_some_and(|x| x.is_single());

                if self.operation_should_cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    self.go_idle();
                    return Task::none();
                }

                if let Some(games) = &games {
                    restorables.retain(|v| games.contains(v));
                    self.restore_screen.log.unscan_games(games);
                }

                if restorables.is_empty() {
                    if let Some(games) = games {
                        for game in games.iter() {
                            let duplicates = self.restore_screen.duplicate_detector.remove_game(game);
                            self.restore_screen.log.remove_game(
                                game,
                                &self.restore_screen.duplicate_detector,
                                &duplicates,
                                &self.config,
                                SCAN_KIND,
                            );
                        }
                        self.cache.restore.recent_games.retain(|x| !games.contains(x));
                        self.save_cache();
                    }
                    self.go_idle();
                    return Task::none();
                }

                self.progress.set_max(restorables.len() as f32);

                self.register_notify_on_single_game_scanned();

                let config = std::sync::Arc::new(self.config.clone());
                let layout = std::sync::Arc::new(layout);
                let prefix_candidates = std::sync::Arc::new(prefix_candidates);

                for name in restorables {
                    let config = config.clone();
                    let layout = layout.clone();
                    let prefix_candidates = prefix_candidates.clone();
                    let cancel_flag = self.operation_should_cancel.clone();
                    let backup_id = self.backups_to_restore.get(&name).cloned().unwrap_or(BackupId::Latest);
                    let name_for_error = name.clone();
                    let layout_for_error = layout.clone();
                    self.operation_steps.push(OperationStep {
                        title: name.clone(),
                        task: Task::perform(
                            async move {
                                tokio::task::spawn_blocking(move || {
                                    let mut layout = layout.game_layout(&name);

                                    if cancel_flag.load(std::sync::atomic::Ordering::Relaxed) {
                                        return (None, None, layout);
                                    }

                                    let wine_ctx = prefix_candidates.for_game(&name, &config);
                                    let scan_info = layout.scan_for_restoration(
                                        &name,
                                        &backup_id,
                                        &config.redirects,
                                        config.restore.reverse_redirects,
                                        &config.restore.toggled_paths,
                                        &config.restore.toggled_registry,
                                        wine_ctx.as_ref(),
                                    );

                                    if !config.is_game_enabled_for_restore(&name) && !single {
                                        return (Some(scan_info), None, layout);
                                    }

                                    let backup_info = if scan_info.backup.is_some() && !preview {
                                        Some(layout.restore(&scan_info, &config.restore.toggled_registry))
                                    } else {
                                        None
                                    };
                                    (Some(scan_info), backup_info, layout)
                                })
                                .await
                                .unwrap_or_else(|error| {
                                    log::error!("[{name_for_error}] Restore task failed: {error}");
                                    (None, None, layout_for_error.game_layout(&name_for_error))
                                })
                            },
                            move |(scan_info, backup_info, game_layout)| {
                                Message::Restore(RestorePhase::GameScanned {
                                    scan_info,
                                    backup_info,
                                    game_layout: Box::new(game_layout),
                                })
                            },
                        ),
                    });
                }

                self.operation_steps_active = 100.min(self.operation_steps.len());

                let mut tasks = vec![];
                for step in self.operation_steps.drain(..self.operation_steps_active) {
                    self.operation.add_active_game(step.title);
                    tasks.push(step.task);
                }
                Task::batch(tasks)
            }
            RestorePhase::GameScanned {
                scan_info,
                backup_info,
                game_layout,
            } => {
                self.progress.step();
                let full = self.operation.full();

                if let Some(mut scan_info) = scan_info {
                    log::trace!(
                        "step {} / {}: {}",
                        self.progress.current,
                        self.progress.max,
                        scan_info.game_name
                    );
                    self.operation.remove_active_game(&scan_info.game_name);
                    if let Some(backup_info) = backup_info.as_ref()
                        && !backup_info.successful()
                    {
                        self.operation.flag_failed_entries();
                    }

                    if scan_info.can_report_game_with_result(backup_info.as_ref()) {
                        if let Some(backup_info) = backup_info.as_ref() {
                            scan_info.clear_processed_changes(backup_info, SCAN_KIND);
                        }

                        let comment = scan_info.backup.as_ref().and_then(|x| x.comment()).map(|x| x.as_str());
                        self.text_histories.backup_comments.insert(
                            scan_info.game_name.clone(),
                            TextHistory::raw(comment.unwrap_or_default()),
                        );

                        let duplicates = self.restore_screen.duplicate_detector.add_game(
                            &scan_info,
                            self.config
                                .is_game_enabled_for_operation(&scan_info.game_name, SCAN_KIND),
                        );
                        self.restore_screen.log.update_game(
                            scan_info,
                            backup_info,
                            &self.config.restore.sort,
                            &self.restore_screen.duplicate_detector,
                            &duplicates,
                            Some(*game_layout),
                            &self.config,
                            SCAN_KIND,
                        );
                    } else if !full {
                        let duplicates = self.restore_screen.duplicate_detector.remove_game(&scan_info.game_name);
                        self.restore_screen.log.remove_game(
                            &scan_info.game_name,
                            &self.restore_screen.duplicate_detector,
                            &duplicates,
                            &self.config,
                            SCAN_KIND,
                        );
                        self.cache.restore.recent_games.remove(&scan_info.game_name);
                    }
                } else {
                    log::trace!(
                        "step {} / {}, awaiting {}",
                        self.progress.current,
                        self.progress.max,
                        self.operation_steps_active
                    );
                }
                match self.operation_steps.pop() {
                    Some(step) => {
                        self.operation.add_active_game(step.title);
                        step.task
                    }
                    None => {
                        self.operation_steps_active -= 1;
                        if self.operation_steps_active == 0 {
                            self.handle_restore(RestorePhase::Done)
                        } else {
                            Task::none()
                        }
                    }
                }
            }
            RestorePhase::Done => {
                log::info!("completed restore");
                let full = self.operation.full();

                self.handle_notify_on_single_game_scanned();

                if full {
                    self.cache.restore.recent_games.clear();
                }

                for entry in &self.restore_screen.log.entries {
                    self.cache
                        .restore
                        .recent_games
                        .insert(entry.scan_info.game_name.clone());
                }

                self.save_cache();

                if self.operation.failed_entries() {
                    self.operation.push_error(Error::SomeEntriesFailed);
                }

                let errors = self.operation.errors().cloned();
                self.go_idle();

                if let Some(errors) = errors
                    && !errors.is_empty()
                {
                    return self.show_modal(Modal::Errors { errors });
                }

                Task::none()
            }
        }
    }

    fn handle_validation(&mut self, phase: ValidatePhase) -> Task<Message> {
        match phase {
            ValidatePhase::Start => {
                if !self.operation.idle() {
                    return Task::none();
                }

                let path = self.config.restore.path.clone();
                if !path.is_dir() {
                    return self.show_modal(Modal::Error {
                        variant: Error::RestorationSourceInvalid { path },
                    });
                }

                self.operation = Operation::new_validate_backups();

                self.invalidate_path_caches();
                self.timed_notification = None;

                Task::batch([self.close_modal(), self.handle_validation(ValidatePhase::Load)])
            }
            ValidatePhase::Load => {
                let restore_path = self.config.restore.path.clone();

                self.progress.start();

                let fallback_restore_path = restore_path.clone();

                Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || {
                            let layout = BackupLayout::new(restore_path);
                            let subjects = layout.validatable_games();
                            (layout, subjects)
                        })
                        .await
                        .unwrap_or_else(|error| {
                            log::error!("Validation load task failed: {error}");
                            (BackupLayout::new(fallback_restore_path), vec![])
                        })
                    },
                    move |(layout, subjects)| {
                        Message::ValidateBackups(ValidatePhase::RegisterCommands { layout, subjects })
                    },
                )
            }
            ValidatePhase::RegisterCommands { subjects, layout } => {
                log::info!("beginning validation with {} steps", subjects.len());

                if self.operation_should_cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    self.go_idle();
                    return Task::none();
                }

                if subjects.is_empty() {
                    self.go_idle();
                    return Task::none();
                }

                self.progress.set_max(subjects.len() as f32);

                let layout = std::sync::Arc::new(layout);

                for name in subjects {
                    let layout = layout.clone();
                    let cancel_flag = self.operation_should_cancel.clone();
                    let backup_id = self.backups_to_restore.get(&name).cloned().unwrap_or(BackupId::Latest);
                    let name_for_error = name.clone();
                    self.operation_steps.push(OperationStep {
                        title: name.clone(),
                        task: Task::perform(
                            async move {
                                tokio::task::spawn_blocking(move || {
                                    if cancel_flag.load(std::sync::atomic::Ordering::Relaxed) {
                                        return (name, true);
                                    }

                                    // TODO: Add an option to validate all backups at once.
                                    let valid = layout.validate_game(&name, backup_id);
                                    (name, valid)
                                })
                                .await
                                .unwrap_or_else(|error| {
                                    log::error!("[{name_for_error}] Validation task failed: {error}");
                                    (name_for_error, false)
                                })
                            },
                            move |(game, valid)| Message::ValidateBackups(ValidatePhase::GameScanned { game, valid }),
                        ),
                    });
                }

                self.operation_steps_active = 100.min(self.operation_steps.len());

                let mut tasks = vec![];
                for step in self.operation_steps.drain(..self.operation_steps_active) {
                    self.operation.add_active_game(step.title);
                    tasks.push(step.task);
                }
                Task::batch(tasks)
            }
            ValidatePhase::GameScanned { game, valid } => {
                self.progress.step();
                log::trace!("step {} / {}: {}", self.progress.current, self.progress.max, game);
                self.operation.remove_active_game(&game);

                if !valid && let Operation::ValidateBackups { faulty_games, .. } = &mut self.operation {
                    faulty_games.insert(game);
                }

                match self.operation_steps.pop() {
                    Some(step) => {
                        self.operation.add_active_game(step.title);
                        step.task
                    }
                    None => {
                        self.operation_steps_active -= 1;
                        if self.operation_steps_active == 0 {
                            self.handle_validation(ValidatePhase::Done)
                        } else {
                            Task::none()
                        }
                    }
                }
            }
            ValidatePhase::Done => {
                log::info!("completed validation");
                let faulty_games = if let Operation::ValidateBackups { faulty_games, .. } = &self.operation {
                    faulty_games.clone()
                } else {
                    Default::default()
                };
                self.go_idle();
                self.show_modal(Modal::BackupValidation { games: faulty_games })
            }
        }
    }

    fn invalidate_watch_index(&mut self) {
        self.watch.invalidate_index();
    }

    fn automatic_backup_desktop_notification(
        &self,
        outcome: AutomaticBackupOutcome,
        games: &[String],
    ) -> Option<crate::notification::DesktopNotification> {
        if !self.config.backup.watch.notifications {
            return None;
        }
        let summary = match outcome {
            AutomaticBackupOutcome::New | AutomaticBackupOutcome::Updated => {
                TRANSLATOR.automatic_backup_completed_label()
            }
            AutomaticBackupOutcome::Unchanged => TRANSLATOR.automatic_backup_unchanged_label(),
            AutomaticBackupOutcome::Failed => TRANSLATOR.automatic_backup_failed_label(),
        };
        Some(crate::notification::DesktopNotification::new(summary, games.join(", ")))
    }

    fn finish_automatic_backup(&mut self, has_errors: bool) -> Task<Message> {
        let Some(active_auto) = self.watch.active_backup.take() else {
            return Task::none();
        };
        let outcome = if !active_auto.failed_games.is_empty() || has_errors {
            AutomaticBackupOutcome::Failed
        } else if !active_auto.backed_up_games.is_empty() {
            if active_auto
                .backed_up_games
                .values()
                .all(|change| *change == ScanChange::New)
            {
                AutomaticBackupOutcome::New
            } else {
                AutomaticBackupOutcome::Updated
            }
        } else {
            AutomaticBackupOutcome::Unchanged
        };
        let games: Vec<String> = match outcome {
            AutomaticBackupOutcome::New | AutomaticBackupOutcome::Updated => {
                active_auto.backed_up_games.into_keys().collect()
            }
            AutomaticBackupOutcome::Unchanged => active_auto.requested_games,
            AutomaticBackupOutcome::Failed => {
                if active_auto.failed_games.is_empty() {
                    active_auto.requested_games
                } else {
                    active_auto.failed_games.into_iter().collect()
                }
            }
        };
        let desktop_notification_task = self.automatic_backup_desktop_notification(outcome, &games).map_or_else(
            Task::none,
            |desktop_notification| {
                Task::future(async move {
                    let _ = tokio::task::spawn_blocking(move || {
                        desktop_notification.send();
                    })
                    .await;
                })
                .discard()
            },
        );
        let notification = match outcome {
            AutomaticBackupOutcome::New | AutomaticBackupOutcome::Updated => {
                TRANSLATOR.automatic_backup_completed(&games)
            }
            AutomaticBackupOutcome::Unchanged => TRANSLATOR.automatic_backup_no_changes(&games),
            AutomaticBackupOutcome::Failed => TRANSLATOR.automatic_backup_failed(&games),
        };
        self.timed_notification = Some(Notification::new(notification).expires(6));
        self.watch.last_backup = Some(LastAutomaticBackup {
            games,
            when: chrono::Local::now(),
            outcome,
        });
        desktop_notification_task
    }

    fn invalidate_restore_entry(&mut self, game: &str) {
        use crate::{gui::game_list::GameListEntry, scan::ScanInfo};

        let log = &mut self.restore_screen.log;
        if let Some(index) = log.find_game(game) {
            log.entries[index] = GameListEntry {
                scan_info: ScanInfo {
                    game_name: game.to_string(),
                    ..Default::default()
                },
                ..Default::default()
            };
            log.collapse_game(game);
            if log.filter_duplicates_of.as_deref() == Some(game) {
                log.filter_duplicates_of = None;
            }
            let duplicates = self.restore_screen.duplicate_detector.remove_game(game);
            let expanded_duplicates: Vec<_> = log
                .entries
                .iter()
                .enumerate()
                .filter(|(_, entry)| {
                    duplicates.contains(&entry.scan_info.game_name) && log.is_game_expanded(&entry.scan_info.game_name)
                })
                .map(|(i, _)| i)
                .collect();
            for i in expanded_duplicates {
                log.entries[i].refresh_tree(&self.restore_screen.duplicate_detector, &self.config, ScanKind::Restore);
            }
            self.backups_to_restore.remove(game);
            self.text_histories.backup_comments.remove(game);
        }
    }

    fn handle_watch(&mut self, event: WatchEvent) -> Task<Message> {
        match event {
            WatchEvent::RefreshIndex => {
                self.watch.invalidate_index();
                Task::none()
            }
            WatchEvent::Tick => {
                if !self.config.backup.watch.enable || *crate::prelude::FLATPAK || self.watch.scanning || self.exiting {
                    return Task::none();
                }

                let revision = self.watch.monitor.revision();

                if self.watch.needs_index_build() {
                    if self.is_manifest_pending() {
                        return Task::none();
                    }

                    self.watch.scanning = true;
                    let generation = self.watch.index_generation;
                    let config = self.config.clone();
                    let mut manifest = self.manifest.get().primary.clone();
                    return Task::perform(
                        async move {
                            tokio::task::spawn_blocking(move || {
                                manifest.incorporate_extensions(&config);
                                let manifest = Arc::new(manifest);
                                let roots = config.expanded_roots();
                                let existing_backups: BTreeSet<_> = config
                                    .backup
                                    .layouts()
                                    .iter()
                                    .flat_map(|(_, l)| l.restorable_game_set())
                                    .collect();
                                let title_finder =
                                    TitleFinder::new(&config, Arc::clone(&manifest), existing_backups.clone());
                                let subjects: Vec<_> = manifest.processable_titles().cloned().collect();
                                let launchers = Launchers::scan(&roots, &manifest, &subjects, &title_finder, None);
                                let shortcuts = SteamShortcuts::scan(&title_finder);
                                Arc::new(watch::Index::build(
                                    &config,
                                    &manifest,
                                    &roots,
                                    &launchers,
                                    &shortcuts,
                                    &existing_backups,
                                    None,
                                    false,
                                ))
                            })
                            .await
                            .unwrap_or_else(|error| {
                                log::warn!("Unable to build automatic backup watch index: {error}");
                                Arc::new(watch::Index::default())
                            })
                        },
                        move |index| Message::Watch(WatchEvent::IndexBuilt { generation, index }),
                    );
                }

                let Some(index) = self.watch.index.clone() else {
                    return Task::none();
                };
                if index.is_empty() {
                    self.watch.monitor.retain(|_| false);
                    return Task::none();
                }

                self.watch.scanning = true;
                let scanner = self.watch.scanner.clone();
                Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || match scanner.lock() {
                            Ok(mut scanner) => scanner.running_games(&index),
                            Err(error) => {
                                log::warn!("Unable to lock process scanner: {error}");
                                None
                            }
                        })
                        .await
                        .unwrap_or_else(|error| {
                            log::warn!("Unable to check for running games: {error}");
                            None
                        })
                    },
                    move |running| Message::Watch(WatchEvent::Scanned { revision, running }),
                )
            }
            WatchEvent::IndexBuilt { generation, index } => {
                self.watch.scanning = false;
                if !self.config.backup.watch.enable || self.exiting {
                    return Task::none();
                }
                if generation != self.watch.index_generation {
                    log::trace!("Ignoring stale watch index build (generation {generation})");
                    return Task::none();
                }
                log::debug!(
                    "Built automatic backup watch index for {} games",
                    index.watched_game_count()
                );
                self.watch.monitor.retain(|game| index.contains(game));
                self.watch.index = Some(index);
                self.watch.index_dirty = false;
                Task::none()
            }
            WatchEvent::Scanned { revision, running } => {
                self.watch.scanning = false;
                if revision != self.watch.monitor.revision() {
                    log::trace!("Ignoring stale watch scan result (revision {revision})");
                    return Task::none();
                }
                if !self.config.backup.watch.enable || self.exiting {
                    return Task::none();
                }
                let Some(running) = running else {
                    log::debug!("Skipping watch observation because process scan failed");
                    return Task::none();
                };
                let now = Instant::now();
                self.watch.monitor.observe(running, now);
                let ready = self.watch.monitor.ready(now);
                if ready.is_empty() {
                    return Task::none();
                }
                if self.watch.index.is_some() && self.watch.index_dirty {
                    log::debug!(
                        "Deferring automatic backup for [{}] while watch index rebuild is pending",
                        ready.join(", ")
                    );
                    return Task::none();
                }
                if !self.operation.idle() {
                    log::debug!(
                        "Deferring automatic backup for [{}] while another operation is active",
                        ready.join(", ")
                    );
                    return Task::none();
                }
                if self.modals.iter().any(Modal::blocks_automatic_backup) {
                    log::debug!(
                        "Deferring automatic backup for [{}] while a blocking modal is open",
                        ready.join(", ")
                    );
                    return Task::none();
                }

                let mut games_to_back_up = Vec::new();
                for game in ready {
                    if self.pending_save.contains_key(&SaveKind::Backup(game.clone())) {
                        log::debug!("Deferring automatic backup while backup metadata save is pending: {game}");
                        continue;
                    }
                    self.watch.monitor.consume(&game);
                    if !self.config.is_game_enabled_for_backup(&game) {
                        log::debug!("Skipping automatic backup for disabled game: {game}");
                        continue;
                    }
                    games_to_back_up.push(game);
                }

                if games_to_back_up.is_empty() {
                    return Task::none();
                }

                log::info!("Starting automatic backup: {}", games_to_back_up.join(", "));
                self.watch.active_backup = Some(ActiveAutomaticBackup {
                    requested_games: games_to_back_up.clone(),
                    ..Default::default()
                });
                let selection = if games_to_back_up.len() == 1 {
                    GameSelection::single(games_to_back_up.remove(0))
                } else {
                    GameSelection::group(games_to_back_up.into_iter().collect())
                };
                self.handle_backup(BackupPhase::Start {
                    preview: false,
                    repair: false,
                    jump: false,
                    games: Some(selection),
                })
            }
        }
    }

    fn transition_from_cloud_step(&mut self) -> Option<Task<Message>> {
        let synced = self.operation.cloud_changes() == 0;

        if self.operation.integrated_checking_cloud() {
            self.operation.transition_from_cloud_step(synced);

            match self.operation {
                Operation::Backup { .. } => Some(self.handle_backup(BackupPhase::Load)),
                Operation::Restore { .. } => Some(self.handle_restore(RestorePhase::Load)),
                Operation::Idle | Operation::ValidateBackups { .. } | Operation::Cloud { .. } => None,
            }
        } else if self.operation.integrated_syncing_cloud() {
            self.operation.transition_from_cloud_step(synced);
            match self.operation {
                Operation::Backup { .. } => Some(self.handle_backup(BackupPhase::Done)),
                Operation::Idle
                | Operation::ValidateBackups { .. }
                | Operation::Restore { .. }
                | Operation::Cloud { .. } => None,
            }
        } else {
            None
        }
    }

    fn is_manifest_pending(&self) -> bool {
        self.manifest.is_loading() || (!self.manifest.is_loaded() && self.updating_manifest)
    }

    fn is_ready_for_activations(&self) -> bool {
        !self.is_manifest_pending() && !self.window.is_opening()
    }

    fn queue_or_apply_activation_actions(&mut self, activation: single_instance::Activation) -> Task<Message> {
        if self.is_ready_for_activations() {
            self.apply_activation_actions(activation)
        } else {
            self.pending_activations.push(activation);
            Task::none()
        }
    }

    fn flush_pending_activations(&mut self) -> Vec<Task<Message>> {
        if !self.is_ready_for_activations() {
            return vec![];
        }
        let pending = std::mem::take(&mut self.pending_activations);
        pending
            .into_iter()
            .map(|activation| self.apply_activation_actions(activation))
            .collect()
    }

    fn apply_activation_actions(&mut self, activation: single_instance::Activation) -> Task<Message> {
        let mut tasks = vec![];
        if let Some(custom_game) = activation.custom_game {
            tasks.push(self.open_custom_game(custom_game));
        }
        Task::batch(tasks)
    }

    fn is_ready_for_window_tasks(&self) -> bool {
        !self.window.is_closed() && !self.exiting
    }

    fn queue_or_run_window_task(&mut self, task: WindowTask) -> Task<Message> {
        if self.is_ready_for_window_tasks() {
            self.run_window_task(task)
        } else {
            if !self.pending_window_tasks.contains(&task) {
                self.pending_window_tasks.push(task);
            }
            Task::none()
        }
    }

    fn flush_pending_window_tasks(&mut self) -> Vec<Task<Message>> {
        if !self.is_ready_for_window_tasks() {
            return vec![];
        }
        let pending = std::mem::take(&mut self.pending_window_tasks);
        pending.into_iter().map(|task| self.run_window_task(task)).collect()
    }

    fn run_window_task(&self, task: WindowTask) -> Task<Message> {
        match task {
            WindowTask::FindMissingRoots => Self::find_missing_roots(self.config.clone(), true),
            WindowTask::CheckAppRelease => {
                if !self.config.release.check || !self.cache.should_check_app_update() {
                    return Task::none();
                }

                let security = self.config.runtime.network_security;
                Task::future(async move {
                    let result = crate::metadata::Release::fetch(security).await;

                    Message::AppReleaseChecked(result.map_err(|x| x.to_string()))
                })
            }
        }
    }

    fn start_load_manifest(&mut self) -> Task<Message> {
        let generation = self.manifest.begin_load();
        let config = self.config.clone();

        Task::perform(
            async move { tokio::task::spawn_blocking(move || LoadedManifest::load(&config)).await },
            move |join| match join {
                Ok(result) => Message::ManifestLoaded {
                    generation,
                    result: Some(result.map(Box::new)),
                },
                Err(e) => {
                    log::error!("Manifest load task failed: {e}");
                    Message::ManifestLoaded {
                        generation,
                        result: None,
                    }
                }
            },
        )
    }

    fn cancel_operation(&mut self) -> Task<Message> {
        self.operation_should_cancel
            .swap(true, std::sync::atomic::Ordering::Relaxed);
        self.operation_steps.clear();
        self.operation.flag_cancel();
        if self.operation.is_cloud_active()
            && let Some(sender) = self.rclone_monitor_sender.as_mut()
        {
            let _ = sender.try_send(rclone_monitor::Input::Cancel(self.rclone_monitor_generation));
        }
        Task::none()
    }

    fn make_custom_game(name: String, manifest: &LoadedManifest) -> CustomGame {
        if let Some(standard) = manifest.extended.0.get(&name) {
            CustomGame {
                name: name.clone(),
                ignore: false,
                integration: config::Integration::Override,
                alias: standard.alias.clone(),
                prefer_alias: false,
                files: standard.files.keys().cloned().collect(),
                registry: standard.registry.keys().cloned().collect(),
                install_dir: standard.install_dir.keys().filter(|x| *x != &name).cloned().collect(),
                wine_prefix: vec![],
                executables: standard.launch.keys().cloned().collect(),
                retention: None,
                expanded: true,
            }
        } else {
            CustomGame {
                name: name.clone(),
                ignore: false,
                integration: config::Integration::Override,
                alias: None,
                prefer_alias: false,
                files: vec![],
                registry: vec![],
                install_dir: vec![],
                wine_prefix: vec![],
                executables: vec![],
                retention: None,
                expanded: true,
            }
        }
    }

    fn customize_game(&mut self, name: String) -> Task<Message> {
        let game = Self::make_custom_game(name, self.manifest.get());

        self.text_histories.add_custom_game(&game);
        self.config.custom_games.push(game);
        self.invalidate_watch_index();
        self.save_config();

        self.scroll_offsets.insert(
            ScrollSubject::CustomGames,
            scrollable::AbsoluteOffset { x: 0.0, y: f32::MAX },
        );
        self.switch_screen(Screen::CustomGames)
    }

    fn customize_game_as_alias(&mut self, name: String) -> Task<Message> {
        let game = CustomGame {
            name: "".to_string(),
            ignore: false,
            integration: config::Integration::Override,
            alias: Some(name),
            prefer_alias: true,
            files: vec![],
            registry: vec![],
            install_dir: vec![],
            wine_prefix: vec![],
            executables: vec![],
            retention: None,
            expanded: true,
        };

        self.text_histories.add_custom_game(&game);
        self.config.custom_games.push(game);
        self.invalidate_watch_index();
        self.save_config();

        self.scroll_offsets.insert(
            ScrollSubject::CustomGames,
            scrollable::AbsoluteOffset { x: 0.0, y: f32::MAX },
        );
        self.switch_screen(Screen::CustomGames)
    }

    fn open_custom_game(&mut self, custom_game: String) -> Task<Message> {
        self.screen = Screen::CustomGames;

        if let Some(entry) = self
            .config
            .custom_games
            .iter_mut()
            .find(|entry| entry.name == custom_game)
        {
            entry.expanded = true;
            if !self.custom_games_screen.filter.qualifies(entry) {
                self.custom_games_screen.filter.reset();
                self.text_histories.custom_games_search_game_name.push("");
            }
        } else {
            let game = Self::make_custom_game(custom_game.clone(), self.manifest.get());
            if !self.custom_games_screen.filter.qualifies(&game) {
                self.custom_games_screen.filter.reset();
                self.text_histories.custom_games_search_game_name.push("");
            }
            self.text_histories.add_custom_game(&game);
            self.config.custom_games.push(game);
            self.invalidate_watch_index();
            self.save_config();
        }

        container_scroll_offset(custom_game.into()).map(move |offset| match offset {
            Some(position) => Message::Scroll {
                subject: ScrollSubject::CustomGames,
                position,
            },
            None => Message::Ignore,
        })
    }

    fn find_missing_roots(config: Config, startup: bool) -> Task<Message> {
        Task::perform(
            async move { tokio::task::spawn_blocking(move || config.find_missing_roots()).await },
            move |join| match join {
                Ok(roots) => Message::FoundRoots {
                    roots: Some(roots),
                    startup,
                },
                Err(e) => {
                    log::error!("Find missing roots task failed: {e}");
                    Message::FoundRoots { roots: None, startup }
                }
            },
        )
    }

    fn update_manifest(
        config: config::ManifestConfig,
        cache: cache::Manifests,
        force: bool,
        network_security: Security,
    ) -> Task<Message> {
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || Manifest::update(config, cache, force, network_security)).await
            },
            move |join| match join {
                Ok(updates) => Message::ManifestUpdated { updates, force },
                Err(e) => {
                    log::error!("Manifest update task failed: {e}");
                    Message::ManifestUpdated { updates: vec![], force }
                }
            },
        )
    }

    fn open_url(url: String) -> Task<Message> {
        let url2 = url.clone();
        Task::future(async move {
            let result = async { opener::open(url) }.await;

            match result {
                Ok(_) => Message::Ignore,
                Err(e) => {
                    log::error!("Unable to open URL: `{}` - {}", url2, e);
                    Message::OpenUrlFailure { url: url2 }
                }
            }
        })
    }

    fn open_wiki(game: String) -> Task<Message> {
        let url = format!("https://www.pcgamingwiki.com/wiki/{}", game.replace(' ', "_"));
        Self::open_url(url)
    }

    fn toggle_backup_comment_editor(&mut self, name: String) -> Task<Message> {
        self.restore_screen.log.toggle_backup_comment_editor(&name);
        Task::none()
    }

    fn switch_screen(&mut self, screen: Screen) -> Task<Message> {
        self.screen = screen;
        self.refresh_scroll_position()
    }

    fn scroll_subject(&self) -> ScrollSubject {
        if !self.modals.is_empty() {
            ScrollSubject::Modal
        } else {
            ScrollSubject::from(self.screen)
        }
    }

    fn refresh_scroll_position(&mut self) -> Task<Message> {
        let subject = self.scroll_subject();
        let offset = self.scroll_offsets.get(&subject).copied().unwrap_or_default();

        iced::widget::operation::scroll_to(subject.id(), offset)
    }

    fn refresh_scroll_position_on_log(&mut self, cleared: bool) -> Task<Message> {
        if cleared {
            self.refresh_scroll_position()
        } else {
            Task::none()
        }
    }

    fn reset_scroll_position(&mut self, subject: ScrollSubject) {
        self.scroll_offsets
            .insert(subject, scrollable::AbsoluteOffset::default());
    }

    fn configure_remote(&self, remote: Remote) -> Task<Message> {
        let rclone = self.config.apps.rclone.clone();
        let old_remote = self.config.cloud.remote.clone();
        let new_remote = remote.clone();
        Task::future(async move {
            let result = async {
                if let Some(old_remote) = old_remote {
                    _ = Rclone::new(rclone.clone(), old_remote).unconfigure_remote();
                }
                Rclone::new(rclone, new_remote).configure_remote()
            }
            .await;

            match result {
                Ok(_) => Message::ConfigureCloudSuccess(remote),
                Err(e) => Message::ConfigureCloudFailure(e),
            }
        })
    }

    fn should_load_manifest_on_startup(manifest_exists: bool, manifest_enabled: bool, update_manifest: bool) -> bool {
        manifest_exists || !manifest_enabled || !update_manifest
    }

    pub fn new(flags: Flags, mut config: Config) -> (Self, Task<Message>) {
        let mut commands = vec![];
        let mut modals: Vec<Modal> = vec![];

        let cache = Cache::load().unwrap_or_default().migrate_config(&mut config);
        TRANSLATOR.set_language(config.language);

        let manifest_exists = Manifest::path().exists();
        let should_load_manifest =
            Self::should_load_manifest_on_startup(manifest_exists, config.manifest.enable, flags.update_manifest);

        if should_load_manifest {
            modals.push(Modal::Loading);
        } else {
            modals.push(Modal::UpdatingManifest);
        }

        let text_histories = TextHistories::new(&config);

        let watch = WatchState::new(&config.backup.watch);
        let start_in_tray = flags.start_in_tray;
        let activation = flags.to_activation();
        let tray = (config.runtime.close_to_tray || start_in_tray).then(tray::Tray::default);

        let mut app = Self {
            backup_screen: screen::Backup::new(&config, &cache),
            restore_screen: screen::Restore::new(&config, &cache),
            config,
            manifest: AsyncResource::default(),
            cache,
            modals,
            updating_manifest: flags.update_manifest,
            text_histories,
            flags,
            watch,
            tray,
            ..Self::default()
        };

        if should_load_manifest {
            commands.push(app.start_load_manifest());
        }

        commands.push(iced::system::theme().map(Message::SystemThemeChanged));

        if app.flags.update_manifest {
            commands.push(Self::update_manifest(
                app.config.manifest.clone(),
                app.cache.manifests.clone(),
                false,
                app.config.runtime.network_security,
            ));
        }

        if start_in_tray {
            commands.push(Task::done(Message::InitTray { startup: true }));
        } else {
            commands.push(app.open_or_focus_window(Task::none()));
            if app.tray.is_some() {
                commands.push(Task::done(Message::InitTray { startup: false }));
            }
        }

        commands.push(app.queue_or_run_window_task(WindowTask::FindMissingRoots));
        commands.push(app.queue_or_run_window_task(WindowTask::CheckAppRelease));

        if activation.has_actions() {
            commands.push(app.queue_or_apply_activation_actions(activation));
        }

        log::debug!("Config on startup: {:?}", app.config);

        (app, Task::batch(commands))
    }

    fn open_or_focus_window(&mut self, after_open: Task<Message>) -> Task<Message> {
        if !self.config.runtime.close_to_tray {
            self.tray = None;
        }

        if let Some(id) = self.window.id() {
            Task::batch([
                iced::window::minimize(id, false),
                iced::window::gain_focus(id),
                after_open,
            ])
        } else {
            let (id, open) = iced::window::open(crate::gui::window_settings(self.window_size));
            self.window = WindowState::Opening(id);
            let mut after = Some(after_open);
            open.then(move |id| {
                Task::batch([
                    iced::window::gain_focus(id),
                    Task::done(Message::WindowOpened(id)),
                    after.take().unwrap_or_else(Task::none),
                ])
            })
        }
    }

    fn exit(&mut self, user: bool) -> Task<Message> {
        if self.operation.idle() || (user && self.exiting) {
            self.flush_all_saves();
            self.tray = None;
            single_instance::cleanup();
            std::process::exit(0)
        } else {
            self.exiting = true;
            let mut tasks = vec![self.show_modal(Modal::Exiting), self.cancel_operation()];
            if self.window.is_closed() {
                tasks.push(self.open_or_focus_window(Task::none()));
            }
            Task::batch(tasks)
        }
    }

    pub fn title(&self, _window: iced::window::Id) -> String {
        TRANSLATOR.window_title()
    }

    pub fn theme(&self, _window: iced::window::Id) -> crate::gui::style::Theme {
        crate::gui::style::Theme::new(self.config.theme, self.system_theme)
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Ignore => Task::none(),
            Message::Activate(activation) => {
                log::info!("Activated by another Ludusavi instance: {activation:?}");
                let mut tasks = vec![];

                if activation.show_window {
                    let reopening = self.window.is_closed();
                    let after_open = if reopening && !activation.has_actions() {
                        self.refresh_scroll_position()
                    } else {
                        Task::none()
                    };
                    tasks.push(self.open_or_focus_window(after_open));
                }

                if activation.has_actions() {
                    tasks.push(self.queue_or_apply_activation_actions(activation));
                }

                Task::batch(tasks)
            }
            Message::CloseRequested => {
                if self.config.runtime.close_to_tray && self.tray.as_ref().is_some_and(tray::Tray::is_active) {
                    if let Some(id) = self.window.take_id() {
                        log::debug!("Closing window to system tray");
                        return iced::window::close(id);
                    }
                    Task::none()
                } else {
                    self.exit(true)
                }
            }
            Message::WindowOpened(id) => {
                if self.window.id() == Some(id) {
                    self.window = WindowState::Open(id);
                    let mut tasks = self.flush_pending_activations();
                    tasks.extend(self.flush_pending_window_tasks());
                    return Task::batch(tasks);
                }
                Task::none()
            }
            Message::WindowResized(size) => {
                self.window_size = Some(size);
                Task::none()
            }
            Message::WindowClosed(id) => {
                if self.window.id() == Some(id) {
                    self.window = WindowState::Closed;
                }
                Task::none()
            }
            Message::InitTray { startup } => {
                if let Some(tray) = &mut self.tray {
                    tray.start(tray::Labels::current())
                        .map(move |result| Message::TrayInitialized { startup, result })
                } else if startup && self.window.is_closed() {
                    self.open_or_focus_window(Task::none())
                } else {
                    Task::none()
                }
            }
            Message::TrayInitialized { startup, result } => {
                if startup && result == tray::InitResult::Unavailable && self.window.is_closed() {
                    log::warn!("Starting with visible window because system tray is unavailable");
                    return self.open_or_focus_window(Task::none());
                }
                Task::none()
            }
            Message::Tray(event) => match event {
                tray::Event::Show => {
                    let after_open = if self.window.is_closed() {
                        self.refresh_scroll_position()
                    } else {
                        Task::none()
                    };
                    self.open_or_focus_window(after_open)
                }
                tray::Event::Exit => self.exit(true),
            },
            Message::CloseModal => self.close_modal(),
            Message::Exit { user } => self.exit(user),
            Message::SystemThemeChanged(mode) => {
                self.system_theme = mode;
                Task::none()
            }
            Message::Save => {
                self.save();
                Task::none()
            }
            Message::UpdateTime => {
                self.progress.update_time();
                Task::none()
            }
            Message::PruneNotifications => {
                if let Some(notification) = &self.timed_notification
                    && notification.expired()
                {
                    self.timed_notification = None;
                }
                Task::none()
            }
            Message::TextInputCursorChanged { subject, position } => {
                self.active_text_input = Some((subject, position));
                Task::none()
            }
            Message::InsertPlaceholder { subject, placeholder } => {
                let (game_index, file_index) = match &subject {
                    UndoSubject::CustomGameFile(game_index, file_index) => (*game_index, *file_index),
                    _ => return Task::none(),
                };
                let Some(current) = self
                    .config
                    .custom_games
                    .get(game_index)
                    .and_then(|game| game.files.get(file_index))
                else {
                    return Task::none();
                };

                let value = iced::widget::text_input::Value::new(current);
                let position = self
                    .active_text_input
                    .as_ref()
                    .filter(|(active, _)| active == &subject)
                    .map(|(_, position)| *position)
                    .unwrap_or_else(|| value.len())
                    .min(value.len());
                let updated = format!(
                    "{}{}{}",
                    value.until(position),
                    placeholder,
                    value.select(position, value.len()),
                );
                let cursor_position = position + iced::widget::text_input::Value::new(&placeholder).len();

                self.text_histories.custom_games[game_index].files[file_index].push(&updated);
                self.config.custom_games[game_index].files[file_index] = updated;
                self.active_text_input = Some((subject.clone(), cursor_position));
                self.invalidate_watch_index();
                self.save_config();

                iced::widget::operation::move_cursor_to(subject.input_id(), cursor_position)
            }
            Message::SelectRestoreSource(path) => {
                if !self.operation.idle() || self.pending_save.keys().any(|k| matches!(k, SaveKind::Backup(_))) {
                    return Task::none();
                }
                self.restore_screen.log.clear();
                self.restore_screen.duplicate_detector.clear();
                self.update(config::Event::RestoreSource(path.raw().to_owned()).into())
            }
            Message::ConvertToPlaceholder { subject } => {
                let (game_index, file_index) = match &subject {
                    UndoSubject::CustomGameFile(game_index, file_index) => (*game_index, *file_index),
                    _ => return Task::none(),
                };
                let Some(current) = self
                    .config
                    .custom_games
                    .get(game_index)
                    .and_then(|game| game.files.get(file_index))
                else {
                    return Task::none();
                };
                let Some(updated) = placeholder::from_path(current) else {
                    return Task::none();
                };

                let cursor_position = iced::widget::text_input::Value::new(&updated).len();
                self.text_histories.custom_games[game_index].files[file_index].push(&updated);
                self.config.custom_games[game_index].files[file_index] = updated;
                self.active_text_input = Some((subject.clone(), cursor_position));
                self.invalidate_watch_index();
                self.save_config();

                iced::widget::operation::move_cursor_to(subject.input_id(), cursor_position)
            }
            Message::Config { event } => {
                let mut task = None;
                let invalidates_watch = event.invalidates_watch();

                match event {
                    config::Event::Theme(theme) => {
                        self.config.theme = theme;
                    }
                    config::Event::Language(language) => {
                        TRANSLATOR.set_language(language);
                        self.config.language = language;
                        if let Some(tray) = &mut self.tray {
                            task = Some(tray.update_labels(tray::Labels::current()).discard());
                        }
                    }
                    config::Event::CheckRelease(enabled) => {
                        self.config.release.check = enabled;
                    }
                    config::Event::CloseToTray(enabled) => {
                        self.config.runtime.close_to_tray = enabled;
                        if enabled {
                            let tray = self.tray.get_or_insert_with(tray::Tray::default);
                            task = Some(
                                tray.start(tray::Labels::current())
                                    .map(|result| Message::TrayInitialized { startup: false, result }),
                            );
                        } else {
                            self.tray = None;
                        }
                    }
                    config::Event::BackupTarget(text) => {
                        self.text_histories.backup_target.push(&text);
                        self.config.backup.path.reset(text);
                    }
                    config::Event::RestoreSource(text) => {
                        self.text_histories.restore_source.push(&text);
                        self.config.restore.path.reset(text);
                    }
                    config::Event::Root(action) => match action {
                        EditAction::Add => {
                            self.text_histories.roots.push(Default::default());
                            self.config.roots.push(Root::default());
                        }
                        EditAction::Change(index, value) => {
                            if let (Some(history), Some(root)) = (
                                self.text_histories.roots.get_mut(index),
                                self.config.roots.get_mut(index),
                            ) {
                                history.path.push(&value);
                                root.path_mut().reset(value);
                            }
                        }
                        EditAction::Remove(index) => {
                            self.text_histories.roots.remove(index);
                            self.config.roots.remove(index);
                        }
                        EditAction::Move(index, direction) => {
                            let offset = direction.shift(index);
                            self.text_histories.roots.swap(index, offset);
                            self.config.roots.swap(index, offset);
                        }
                    },
                    config::Event::RootLutrisDatabase(index, value) => {
                        if let (Some(history), Some(root)) = (
                            self.text_histories.roots.get_mut(index),
                            self.config.roots.get_mut(index),
                        ) {
                            history.lutris_database.push(&value);
                            if let Root::Lutris(root) = root {
                                root.database = if value.is_empty() { None } else { Some(value.into()) };
                            }
                        }
                    }
                    config::Event::SecondaryManifest(action) => match action {
                        EditAction::Add => {
                            self.text_histories.secondary_manifests.push(Default::default());
                            self.config.manifest.secondary.push(Default::default());
                        }
                        EditAction::Change(index, value) => {
                            if let (Some(history), Some(manifest)) = (
                                self.text_histories.secondary_manifests.get_mut(index),
                                self.config.manifest.secondary.get_mut(index),
                            ) {
                                history.push(&value);
                                manifest.set(value);
                            }
                        }
                        EditAction::Remove(index) => {
                            self.text_histories.secondary_manifests.remove(index);
                            self.config.manifest.secondary.remove(index);
                        }
                        EditAction::Move(index, direction) => {
                            let offset = direction.shift(index);
                            self.text_histories.secondary_manifests.swap(index, offset);
                            self.config.manifest.secondary.swap(index, offset);
                        }
                    },
                    config::Event::RootStore(index, store) => {
                        self.text_histories.roots[index].clear_secondary();
                        self.config.roots[index].set_store(store);
                    }
                    config::Event::RedirectKind(index, kind) => {
                        self.config.redirects[index].kind = kind;
                    }
                    config::Event::SecondaryManifestKind(index, kind) => {
                        self.config.manifest.secondary[index].convert(kind);
                    }
                    config::Event::SecondaryManifestIntegration(index, integration) => {
                        self.config.manifest.secondary[index].set_integration(integration);
                    }
                    config::Event::CustomGameKind(index, kind) => {
                        self.config.custom_games[index].convert(kind);
                        match kind {
                            CustomGameKind::Game => {
                                self.text_histories.custom_games[index].alias.clear();
                            }
                            CustomGameKind::Alias => {}
                        }
                    }
                    config::Event::CustomGameIntegration(index, integration) => {
                        self.config.custom_games[index].integration = integration;
                    }
                    config::Event::Redirect(action, field) => {
                        // TODO: Automatically refresh redirected paths in the game list.
                        match action {
                            EditAction::Add => {
                                self.text_histories.redirects.push(Default::default());
                                self.config.add_redirect(&StrictPath::default(), &StrictPath::default());
                            }
                            EditAction::Change(index, value) => {
                                if let (Some(history), Some(redirect)) = (
                                    self.text_histories.redirects.get_mut(index),
                                    self.config.redirects.get_mut(index),
                                ) {
                                    match field {
                                        Some(RedirectEditActionField::Source) => {
                                            history.source.push(&value);
                                            redirect.source.reset(value);
                                        }
                                        Some(RedirectEditActionField::Target) => {
                                            history.target.push(&value);
                                            redirect.target.reset(value);
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            EditAction::Remove(index) => {
                                self.text_histories.redirects.remove(index);
                                self.config.redirects.remove(index);
                            }
                            EditAction::Move(index, direction) => {
                                let offset = direction.shift(index);
                                self.text_histories.redirects.swap(index, offset);
                                self.config.redirects.swap(index, offset);
                            }
                        }
                    }
                    config::Event::ReverseRedirectsOnRestore(enabled) => {
                        self.config.restore.reverse_redirects = enabled;
                    }
                    config::Event::RedirectWine(enabled) => {
                        self.config.scan.redirect_wine = enabled;
                    }
                    config::Event::CustomGame(action) => {
                        let mut snap = false;
                        match action {
                            EditAction::Add => {
                                self.text_histories.custom_games.push(Default::default());
                                self.config.add_custom_game();
                                snap = true;
                            }
                            EditAction::Change(index, value) => {
                                self.text_histories.custom_games[index].name.push(&value);
                                self.config.custom_games[index].name = value;
                            }
                            EditAction::Remove(index) => {
                                self.text_histories.custom_games.remove(index);
                                self.config.custom_games.remove(index);
                            }
                            EditAction::Move(index, direction) => {
                                let offset = direction.shift(index);
                                self.text_histories.custom_games.swap(index, offset);
                                self.config.custom_games.swap(index, offset);
                            }
                        }
                        if snap {
                            self.scroll_offsets.insert(
                                ScrollSubject::CustomGames,
                                scrollable::AbsoluteOffset { x: 0.0, y: f32::MAX },
                            );
                            task = Some(self.refresh_scroll_position());
                        }
                    }
                    config::Event::CustomGameAlias(index, value) => {
                        self.text_histories.custom_games[index].alias.push(&value);
                        self.config.custom_games[index].alias = Some(value);
                    }
                    config::Event::CustomGaleAliasDisplay(index, value) => {
                        self.config.custom_games[index].prefer_alias = value;
                    }
                    config::Event::CustomGameFile(game_index, action) => match action {
                        EditAction::Add => {
                            self.text_histories.custom_games[game_index]
                                .files
                                .push(Default::default());
                            self.config.custom_games[game_index].files.push("".to_string());
                        }
                        EditAction::Change(index, value) => {
                            if let (Some(game_history), Some(game)) = (
                                self.text_histories.custom_games.get_mut(game_index),
                                self.config.custom_games.get_mut(game_index),
                            ) && let (Some(history), Some(file)) =
                                (game_history.files.get_mut(index), game.files.get_mut(index))
                            {
                                history.push(&value);
                                *file = value;
                            }
                        }
                        EditAction::Remove(index) => {
                            self.text_histories.custom_games[game_index].files.remove(index);
                            self.config.custom_games[game_index].files.remove(index);
                        }
                        EditAction::Move(index, direction) => {
                            let offset = direction.shift(index);
                            self.text_histories.custom_games[game_index].files.swap(index, offset);
                            self.config.custom_games[game_index].files.swap(index, offset);
                        }
                    },
                    config::Event::CustomGameRegistry(game_index, action) => match action {
                        EditAction::Add => {
                            self.text_histories.custom_games[game_index]
                                .registry
                                .push(Default::default());
                            self.config.custom_games[game_index].registry.push("".to_string());
                        }
                        EditAction::Change(index, value) => {
                            self.text_histories.custom_games[game_index].registry[index].push(&value);
                            self.config.custom_games[game_index].registry[index] = value;
                        }
                        EditAction::Remove(index) => {
                            self.text_histories.custom_games[game_index].registry.remove(index);
                            self.config.custom_games[game_index].registry.remove(index);
                        }
                        EditAction::Move(index, direction) => {
                            let offset = direction.shift(index);
                            self.text_histories.custom_games[game_index]
                                .registry
                                .swap(index, offset);
                            self.config.custom_games[game_index].registry.swap(index, offset);
                        }
                    },
                    config::Event::CustomGameInstallDir(game_index, action) => match action {
                        EditAction::Add => {
                            self.text_histories.custom_games[game_index]
                                .install_dir
                                .push(Default::default());
                            self.config.custom_games[game_index].install_dir.push("".to_string());
                        }
                        EditAction::Change(index, value) => {
                            self.text_histories.custom_games[game_index].install_dir[index].push(&value);
                            self.config.custom_games[game_index].install_dir[index] = value;
                        }
                        EditAction::Remove(index) => {
                            self.text_histories.custom_games[game_index].install_dir.remove(index);
                            self.config.custom_games[game_index].install_dir.remove(index);
                        }
                        EditAction::Move(index, direction) => {
                            let offset = direction.shift(index);
                            self.text_histories.custom_games[game_index]
                                .install_dir
                                .swap(index, offset);
                            self.config.custom_games[game_index].install_dir.swap(index, offset);
                        }
                    },
                    config::Event::CustomGameWinePrefix(game_index, action) => match action {
                        EditAction::Add => {
                            self.text_histories.custom_games[game_index]
                                .wine_prefix
                                .push(Default::default());
                            self.config.custom_games[game_index].wine_prefix.push("".to_string());
                        }
                        EditAction::Change(index, value) => {
                            self.text_histories.custom_games[game_index].wine_prefix[index].push(&value);
                            self.config.custom_games[game_index].wine_prefix[index] = value;
                        }
                        EditAction::Remove(index) => {
                            self.text_histories.custom_games[game_index].wine_prefix.remove(index);
                            self.config.custom_games[game_index].wine_prefix.remove(index);
                        }
                        EditAction::Move(index, direction) => {
                            let offset = direction.shift(index);
                            self.text_histories.custom_games[game_index]
                                .wine_prefix
                                .swap(index, offset);
                            self.config.custom_games[game_index].wine_prefix.swap(index, offset);
                        }
                    },
                    config::Event::CustomGameExecutable(game_index, action) => match action {
                        EditAction::Add => {
                            self.text_histories.custom_games[game_index]
                                .executables
                                .push(Default::default());
                            self.config.custom_games[game_index].executables.push("".to_string());
                        }
                        EditAction::Change(index, value) => {
                            if let (Some(game_history), Some(game)) = (
                                self.text_histories.custom_games.get_mut(game_index),
                                self.config.custom_games.get_mut(game_index),
                            ) && let (Some(history), Some(executable)) =
                                (game_history.executables.get_mut(index), game.executables.get_mut(index))
                            {
                                history.push(&value);
                                *executable = value;
                            }
                        }
                        EditAction::Remove(index) => {
                            self.text_histories.custom_games[game_index].executables.remove(index);
                            self.config.custom_games[game_index].executables.remove(index);
                        }
                        EditAction::Move(index, direction) => {
                            let offset = direction.shift(index);
                            self.text_histories.custom_games[game_index]
                                .executables
                                .swap(index, offset);
                            self.config.custom_games[game_index].executables.swap(index, offset);
                        }
                    },
                    config::Event::ExcludeStoreScreenshots(enabled) => {
                        self.config.backup.filter.exclude_store_screenshots = enabled;
                    }
                    config::Event::CloudFilter(filter) => {
                        self.config.backup.filter.cloud = filter;
                    }
                    config::Event::BackupFilterIgnoredPath(action) => {
                        match action {
                            EditAction::Add => {
                                self.text_histories.backup_filter_ignored_paths.push(Default::default());
                                self.config
                                    .backup
                                    .filter
                                    .ignored_paths
                                    .push(StrictPath::new("".to_string()));
                            }
                            EditAction::Change(index, value) => {
                                if let (Some(history), Some(path)) = (
                                    self.text_histories.backup_filter_ignored_paths.get_mut(index),
                                    self.config.backup.filter.ignored_paths.get_mut(index),
                                ) {
                                    history.push(&value);
                                    *path = StrictPath::new(value);
                                }
                            }
                            EditAction::Remove(index) => {
                                self.text_histories.backup_filter_ignored_paths.remove(index);
                                self.config.backup.filter.ignored_paths.remove(index);
                            }
                            EditAction::Move(index, direction) => {
                                let offset = direction.shift(index);
                                self.text_histories.backup_filter_ignored_paths.swap(index, offset);
                                self.config.backup.filter.ignored_paths.swap(index, offset);
                            }
                        }
                        self.config.backup.filter.build_globs();
                    }
                    config::Event::BackupFilterIgnoredRegistry(action) => match action {
                        EditAction::Add => {
                            self.text_histories
                                .backup_filter_ignored_registry
                                .push(Default::default());
                            self.config
                                .backup
                                .filter
                                .ignored_registry
                                .push(RegistryItem::new("".to_string()));
                        }
                        EditAction::Change(index, value) => {
                            self.text_histories.backup_filter_ignored_registry[index].push(&value);
                            self.config.backup.filter.ignored_registry[index] = RegistryItem::new(value);
                        }
                        EditAction::Remove(index) => {
                            self.text_histories.backup_filter_ignored_registry.remove(index);
                            self.config.backup.filter.ignored_registry.remove(index);
                        }
                        EditAction::Move(index, direction) => {
                            let offset = direction.shift(index);
                            self.text_histories.backup_filter_ignored_registry.swap(index, offset);
                            self.config.backup.filter.ignored_registry.swap(index, offset);
                        }
                    },
                    config::Event::GameListEntryEnabled {
                        name,
                        enabled,
                        scan_kind,
                    } => {
                        match (scan_kind, enabled) {
                            (ScanKind::Backup, false) => self.config.disable_game_for_backup(&name),
                            (ScanKind::Backup, true) => self.config.enable_game_for_backup(&name),
                            (ScanKind::Restore, false) => self.config.disable_game_for_restore(&name),
                            (ScanKind::Restore, true) => self.config.enable_game_for_restore(&name),
                        };

                        match scan_kind {
                            ScanKind::Backup => {
                                self.backup_screen.log.refresh_game_tree(
                                    &name,
                                    &self.config,
                                    &mut self.backup_screen.duplicate_detector,
                                    scan_kind,
                                );
                            }
                            ScanKind::Restore => {
                                self.restore_screen.log.refresh_game_tree(
                                    &name,
                                    &self.config,
                                    &mut self.restore_screen.duplicate_detector,
                                    scan_kind,
                                );
                            }
                        }
                    }
                    config::Event::CustomGameEnabled { index, enabled } => {
                        if enabled {
                            self.config.enable_custom_game(index);
                        } else {
                            self.config.disable_custom_game(index);
                        }
                    }
                    config::Event::PrimaryManifestEnabled { enabled } => {
                        self.config.manifest.enable = enabled;
                    }
                    config::Event::SecondaryManifestEnabled { index, enabled } => {
                        self.config.manifest.secondary[index].enable(enabled);
                    }
                    config::Event::ToggleSpecificGamePathIgnored { name, path, scan_kind } => match scan_kind {
                        ScanKind::Backup => {
                            self.config.backup.toggled_paths.toggle(&name, &path);
                            self.backup_screen.log.refresh_game_tree(
                                &name,
                                &self.config,
                                &mut self.backup_screen.duplicate_detector,
                                scan_kind,
                            );
                        }
                        ScanKind::Restore => {
                            self.config.restore.toggled_paths.toggle(&name, &path);
                            self.restore_screen.log.refresh_game_tree(
                                &name,
                                &self.config,
                                &mut self.restore_screen.duplicate_detector,
                                scan_kind,
                            );
                        }
                    },
                    config::Event::ToggleSpecificGameRegistryIgnored {
                        name,
                        path,
                        value,
                        scan_kind,
                    } => match scan_kind {
                        ScanKind::Backup => {
                            self.config.backup.toggled_registry.toggle_owned(&name, &path, value);
                            self.backup_screen.log.refresh_game_tree(
                                &name,
                                &self.config,
                                &mut self.backup_screen.duplicate_detector,
                                scan_kind,
                            );
                        }
                        ScanKind::Restore => {
                            self.config.restore.toggled_registry.toggle_owned(&name, &path, value);
                            self.restore_screen.log.refresh_game_tree(
                                &name,
                                &self.config,
                                &mut self.restore_screen.duplicate_detector,
                                scan_kind,
                            );
                        }
                    },
                    config::Event::SortKey(value) => match self.screen {
                        Screen::Backup => {
                            self.config.backup.sort.key = value;
                            self.backup_screen.log.sort(&self.config.backup.sort, &self.config);
                        }
                        Screen::Restore => {
                            self.config.restore.sort.key = value;
                            self.restore_screen.log.sort(&self.config.restore.sort, &self.config);
                        }
                        _ => {}
                    },
                    config::Event::SortReversed(value) => match self.screen {
                        Screen::Backup => {
                            self.config.backup.sort.reversed = value;
                            self.backup_screen.log.sort(&self.config.backup.sort, &self.config);
                        }
                        Screen::Restore => {
                            self.config.restore.sort.reversed = value;
                            self.restore_screen.log.sort(&self.config.restore.sort, &self.config);
                        }
                        _ => {}
                    },
                    config::Event::FullRetention(value) => {
                        if let Some(value) = NonZeroU8::new(value) {
                            self.config.backup.retention.full = value;
                        }
                    }
                    config::Event::DiffRetention(value) => {
                        self.config.backup.retention.differential = value;
                    }
                    config::Event::CustomGameRetentionEnabled { index, enabled } => {
                        self.config.custom_games[index].retention = if enabled {
                            Some(self.config.backup.retention)
                        } else {
                            None
                        };
                    }
                    config::Event::CustomGameFullRetention(index, value) => {
                        if let Some(value) = NonZeroU8::new(value)
                            && let Some(retention) = self.config.custom_games[index].retention.as_mut()
                        {
                            retention.full = value;
                        }
                    }
                    config::Event::CustomGameDiffRetention(index, value) => {
                        if let Some(retention) = self.config.custom_games[index].retention.as_mut() {
                            retention.differential = value;
                        }
                    }
                    config::Event::BackupFormat(format) => {
                        self.config.backup.format.chosen = format;
                    }
                    config::Event::BackupCompression(compression) => {
                        self.config.backup.format.zip.compression = compression;
                    }
                    config::Event::CompressionLevel(value) => {
                        self.config.backup.format.set_level(value);
                    }
                    config::Event::ToggleCloudSynchronize => {
                        self.config.cloud.synchronize = !self.config.cloud.synchronize;
                    }
                    config::Event::ShowDeselectedGames(value) => {
                        self.config.scan.show_deselected_games = value;
                    }
                    config::Event::ShowUnchangedGames(value) => {
                        self.config.scan.show_unchanged_games = value;
                    }
                    config::Event::ShowUnscannedGames(value) => {
                        self.config.scan.show_unscanned_games = value;
                    }
                    config::Event::OverrideMaxThreads(overridden) => {
                        self.config.override_threads(overridden);
                    }
                    config::Event::MaxThreads(threads) => {
                        self.config.set_threads(threads);
                    }
                    config::Event::RcloneExecutable(text) => {
                        self.text_histories.rclone_executable.push(&text);
                        self.config.apps.rclone.path.reset(text);
                    }
                    config::Event::RcloneArguments(text) => {
                        self.text_histories.rclone_arguments.push(&text);
                        self.config.apps.rclone.arguments = text;
                    }
                    config::Event::CloudRemoteId(text) => {
                        self.text_histories.cloud_remote_id.push(&text);
                        if let Some(Remote::Custom { id }) = &mut self.config.cloud.remote {
                            *id = text;
                        }
                    }
                    config::Event::CloudPath(text) => {
                        self.text_histories.cloud_path.push(&text);
                        self.config.cloud.path = text;
                    }
                    config::Event::SortCustomGames => {
                        self.config.custom_games.sort_by(|x, y| x.name.cmp(&y.name));
                        self.text_histories.custom_games.sort_by_key(|x| x.name.current());
                    }
                    config::Event::OnlyConstructiveBackups(value) => {
                        self.config.backup.only_constructive = value;
                        for entry in &mut self.backup_screen.log.entries {
                            entry.scan_info.only_constructive_backups = value;
                        }
                    }
                    config::Event::GameSettings(mode) => {
                        if mode == GameSettings::Separate && config::MACHINE.is_none() {
                            return self.show_error(Error::ConfigInvalid {
                                why: TRANSLATOR.machine_unavailable(),
                            });
                        }
                        self.config.backup.game_settings = mode;
                        if self.backup_config.is_none() {
                            self.clear_backup_results();
                        }
                    }
                    config::Event::WatchEnabled(enabled) => {
                        self.config.backup.watch.enable = enabled;
                        self.watch.set_enabled(enabled);
                    }
                    config::Event::WatchPollInterval(seconds) => {
                        if let Some(seconds) = NonZeroU64::new(seconds) {
                            self.config.backup.watch.poll_interval = seconds;
                        }
                    }
                    config::Event::WatchExitDelay(seconds) => {
                        self.config.backup.watch.exit_delay = seconds;
                        self.watch
                            .set_exit_delay(self.config.backup.watch.exit_delay_duration());
                    }
                    config::Event::WatchNotifications(enabled) => {
                        self.config.backup.watch.notifications = enabled;
                    }
                }

                if invalidates_watch {
                    self.invalidate_watch_index();
                }
                self.save_config();
                task.unwrap_or_else(Task::none)
            }
            Message::CheckAppRelease => self.queue_or_run_window_task(WindowTask::CheckAppRelease),
            Message::AppReleaseChecked(outcome) => {
                self.save_cache();
                self.cache.release.checked = chrono::offset::Utc::now();

                match outcome {
                    Ok(release) => {
                        let previous_latest = self.cache.release.latest.clone();
                        self.cache.release.latest = Some(release.version.clone());

                        if previous_latest.as_ref() != Some(&release.version) {
                            // The latest available version has changed (or this is our first time checking)
                            if release.is_update() {
                                return self.show_modal(Modal::AppUpdate { release });
                            }
                        }
                    }
                    Err(e) => {
                        log::warn!("App update check failed: {e:?}");
                    }
                }

                Task::none()
            }
            Message::UpdateManifest { force } => {
                if self.updating_manifest || self.manifest.is_loading() {
                    return Task::none();
                }

                self.updating_manifest = true;
                self.manifest_notification = Some(Notification::new(TRANSLATOR.updating_manifest()));
                Self::update_manifest(
                    self.config.manifest.clone(),
                    self.cache.manifests.clone(),
                    force,
                    self.config.runtime.network_security,
                )
            }
            Message::ManifestUpdated { updates, force } => {
                self.updating_manifest = false;
                let mut errors = vec![];
                let mut any_modified = false;
                let mut updated_cache = false;

                for update in updates {
                    match update {
                        Ok(Some(update)) => {
                            if update.modified {
                                any_modified = true;
                            }
                            self.cache.update_manifest(update);
                            updated_cache = true;
                        }
                        Ok(None) => {}
                        Err(e) => {
                            errors.push(e);
                        }
                    }
                }

                if updated_cache {
                    self.save_cache();
                }

                let should_reload = any_modified || force || !self.manifest.has_attempted_load();

                let mut tasks = vec![];
                if should_reload {
                    tasks.push(self.start_load_manifest());
                } else if !self.manifest.is_loading() {
                    self.manifest_notification = None;
                    tasks.push(self.close_specific_modal(modal::Kind::Loading));
                    tasks.push(self.close_specific_modal(modal::Kind::UpdatingManifest));
                    tasks.extend(self.flush_pending_activations());
                }

                if !errors.is_empty() {
                    tasks.push(self.show_modal(Modal::Errors { errors }));
                }

                Task::batch(tasks)
            }
            Message::ManifestLoaded { generation, result } => {
                let outcome = self.manifest.finish_load(generation, result.map(|r| r.map(|x| *x)));
                if matches!(outcome, LoadOutcome::Stale) {
                    return Task::none();
                }

                let mut tasks = vec![self.close_specific_modal(modal::Kind::Loading)];

                if !self.updating_manifest {
                    self.manifest_notification = None;
                    tasks.push(self.close_specific_modal(modal::Kind::UpdatingManifest));
                }

                match outcome {
                    LoadOutcome::Loaded => {
                        self.invalidate_watch_index();
                    }
                    LoadOutcome::Failed(e) => {
                        tasks.push(self.show_error(e));
                    }
                    LoadOutcome::Aborted | LoadOutcome::Stale => {}
                }

                tasks.extend(self.flush_pending_activations());

                Task::batch(tasks)
            }
            Message::Backup(phase) => self.handle_backup(phase),
            Message::Watch(event) => self.handle_watch(event),
            Message::Restore(phase) => self.handle_restore(phase),
            Message::ValidateBackups(phase) => self.handle_validation(phase),
            Message::CancelOperation => self.cancel_operation(),
            Message::ShowGameNotes { game, notes } => self.show_modal(Modal::GameNotes { game, notes }),
            Message::FindRoots => {
                if self.finding_roots {
                    return Task::none();
                }
                self.finding_roots = true;
                Self::find_missing_roots(self.config.clone(), false)
            }
            Message::FoundRoots { roots, startup } => {
                if !startup {
                    self.finding_roots = false;
                }
                let Some(roots) = roots else {
                    return Task::none();
                };

                let missing: Vec<_> = roots
                    .into_iter()
                    .filter(|x| !startup || !self.cache.has_root(x))
                    .filter(|x| !self.config.has_root(x))
                    .collect();

                if missing.is_empty() {
                    if startup {
                        Task::none()
                    } else {
                        self.show_modal(Modal::NoMissingRoots)
                    }
                } else {
                    self.cache.add_roots(&missing);
                    self.save_cache();
                    self.show_modal(Modal::ConfirmAddMissingRoots(missing))
                }
            }
            Message::ConfirmAddMissingRoots(missing) => {
                for root in missing {
                    let path = root.path().render();
                    let lutris_database = root.lutris_database().map(|x| x.render()).unwrap_or_default();

                    if let Some(updated) = self.config.merge_root(&root) {
                        self.text_histories.roots[updated].path.push(&path);
                        self.text_histories.roots[updated]
                            .lutris_database
                            .push(&lutris_database);
                    } else {
                        self.text_histories.roots.push(RootHistory {
                            path: TextHistory::raw(&path),
                            lutris_database: TextHistory::raw(&lutris_database),
                        });
                        self.config.roots.push(root);
                    }
                }
                self.save_config();
                self.invalidate_watch_index();
                self.close_specific_modal(modal::Kind::ConfirmAddMissingRoots)
            }
            Message::SwitchScreen(screen) => self.switch_screen(screen),
            Message::ToggleGameListEntryExpanded { name } => {
                match self.screen {
                    Screen::Backup => {
                        self.backup_screen.log.toggle_game_expanded(
                            &name,
                            &self.backup_screen.duplicate_detector,
                            &self.config,
                            ScanKind::Backup,
                        );
                    }
                    Screen::Restore => {
                        self.restore_screen.log.toggle_game_expanded(
                            &name,
                            &self.restore_screen.duplicate_detector,
                            &self.config,
                            ScanKind::Restore,
                        );
                    }
                    _ => {}
                }
                Task::none()
            }
            Message::ToggleGameListEntryTreeExpanded { name, keys } => {
                match self.screen {
                    Screen::Backup => {
                        for entry in &mut self.backup_screen.log.entries {
                            if entry.scan_info.game_name == name
                                && let Some(tree) = entry.tree.as_mut()
                            {
                                tree.expand_or_collapse_keys(&keys);
                            }
                        }
                    }
                    Screen::Restore => {
                        for entry in &mut self.restore_screen.log.entries {
                            if entry.scan_info.game_name == name
                                && let Some(tree) = entry.tree.as_mut()
                            {
                                tree.expand_or_collapse_keys(&keys);
                            }
                        }
                    }
                    _ => {}
                }
                Task::none()
            }
            Message::ToggleCustomGameExpanded { index, expanded } => {
                self.config.custom_games[index].expanded = expanded;
                self.save_config();
                Task::none()
            }
            Message::Filter { event } => {
                let mut task = None;

                match event {
                    game_filter::Event::Toggled => match self.screen {
                        Screen::Backup => {
                            self.backup_screen.log.search.show = !self.backup_screen.log.search.show;
                            task = Some(iced::widget::operation::focus(id::backup_search()));
                        }
                        Screen::Restore => {
                            self.restore_screen.log.search.show = !self.restore_screen.log.search.show;
                            task = Some(iced::widget::operation::focus(id::restore_search()));
                        }
                        Screen::CustomGames => {
                            self.custom_games_screen.filter.enabled = !self.custom_games_screen.filter.enabled;
                            task = Some(iced::widget::operation::focus(id::custom_games_search()));
                        }
                        Screen::Other => {}
                    },
                    game_filter::Event::ToggledFilter { filter, enabled } => match self.screen {
                        Screen::Backup => {
                            self.backup_screen.log.search.toggle_filter(filter, enabled);
                        }
                        Screen::Restore => {
                            self.restore_screen.log.search.toggle_filter(filter, enabled);
                        }
                        Screen::CustomGames => {}
                        Screen::Other => {}
                    },
                    game_filter::Event::EditedGameName(value) => match self.screen {
                        Screen::Backup => {
                            self.text_histories.backup_search_game_name.push(&value);
                            self.backup_screen.log.search.game_name = value;
                        }
                        Screen::Restore => {
                            self.text_histories.restore_search_game_name.push(&value);
                            self.restore_screen.log.search.game_name = value;
                        }
                        Screen::CustomGames => {
                            self.text_histories.custom_games_search_game_name.push(&value);
                            self.custom_games_screen.filter.name = value;
                        }
                        Screen::Other => {}
                    },
                    game_filter::Event::Reset => match self.screen {
                        Screen::Backup => {
                            self.backup_screen.log.search.reset();
                            self.text_histories.backup_search_game_name.push("");
                        }
                        Screen::Restore => {
                            self.restore_screen.log.search.reset();
                            self.text_histories.restore_search_game_name.push("");
                        }
                        Screen::CustomGames => {
                            self.custom_games_screen.filter.reset();
                            self.text_histories.custom_games_search_game_name.push("");
                        }
                        Screen::Other => {}
                    },
                    game_filter::Event::EditedFilterUniqueness(value) => match self.screen {
                        Screen::Backup => {
                            self.backup_screen.log.search.uniqueness.choice = value;
                        }
                        Screen::Restore => {
                            self.restore_screen.log.search.uniqueness.choice = value;
                        }
                        Screen::CustomGames => {}
                        Screen::Other => {}
                    },
                    game_filter::Event::EditedFilterCompleteness(value) => match self.screen {
                        Screen::Backup => {
                            self.backup_screen.log.search.completeness.choice = value;
                        }
                        Screen::Restore => {
                            self.restore_screen.log.search.completeness.choice = value;
                        }
                        Screen::CustomGames => {}
                        Screen::Other => {}
                    },
                    game_filter::Event::EditedFilterEnablement(value) => match self.screen {
                        Screen::Backup => {
                            self.backup_screen.log.search.enablement.choice = value;
                        }
                        Screen::Restore => {
                            self.restore_screen.log.search.enablement.choice = value;
                        }
                        Screen::CustomGames => {}
                        Screen::Other => {}
                    },
                    game_filter::Event::EditedFilterChange(value) => match self.screen {
                        Screen::Backup => {
                            self.backup_screen.log.search.change.choice = value;
                        }
                        Screen::Restore => {
                            self.restore_screen.log.search.change.choice = value;
                        }
                        Screen::CustomGames => {}
                        Screen::Other => {}
                    },
                    game_filter::Event::EditedFilterManifest(value) => match self.screen {
                        Screen::Backup => {
                            self.backup_screen.log.search.manifest.choice = value;
                        }
                        Screen::Restore => {
                            self.restore_screen.log.search.manifest.choice = value;
                        }
                        Screen::CustomGames => {}
                        Screen::Other => {}
                    },
                }

                task.unwrap_or_else(Task::none)
            }
            Message::BrowseDir(subject) => Task::future(async move {
                let choice = async move { rfd::AsyncFileDialog::new().pick_folder().await }.await;

                Message::browsed_dir(subject, choice.map(|x| x.path().to_path_buf()))
            }),
            Message::BrowseFile(subject) => Task::future(async move {
                let choice = async move { rfd::AsyncFileDialog::new().pick_file().await }.await;

                Message::browsed_file(subject, choice.map(|x| x.path().to_path_buf()))
            }),
            Message::SelectedFile(subject, path) => {
                let mut changed = false;
                match subject {
                    BrowseFileSubject::CustomGameFile(i, j) => {
                        return self.update(Message::picked_custom_game_path(i, j, path.raw()));
                    }
                    BrowseFileSubject::RcloneExecutable => {
                        self.text_histories.rclone_executable.push(path.raw());
                        self.config.apps.rclone.path = path;
                        changed = true;
                    }
                    BrowseFileSubject::RootLutrisDatabase(i) => {
                        if let (Some(history), Some(root)) =
                            (self.text_histories.roots.get_mut(i), self.config.roots.get_mut(i))
                        {
                            history.lutris_database.push(path.raw());
                            if let Root::Lutris(root) = root {
                                root.database = Some(path);
                            }
                            self.invalidate_watch_index();
                            changed = true;
                        }
                    }
                    BrowseFileSubject::SecondaryManifest(i) => {
                        if let (Some(history), Some(manifest)) = (
                            self.text_histories.secondary_manifests.get_mut(i),
                            self.config.manifest.secondary.get_mut(i),
                        ) {
                            history.push(path.raw());
                            manifest.set(path.raw().into());
                            self.invalidate_watch_index();
                            changed = true;
                        }
                    }
                    BrowseFileSubject::CustomGameExecutable(i, j) => {
                        if let (Some(game_history), Some(game)) = (
                            self.text_histories.custom_games.get_mut(i),
                            self.config.custom_games.get_mut(i),
                        ) && let (Some(history), Some(executable)) =
                            (game_history.executables.get_mut(j), game.executables.get_mut(j))
                        {
                            history.push(path.raw());
                            *executable = path.raw().to_string();
                            self.invalidate_watch_index();
                            changed = true;
                        }
                    }
                }
                if changed {
                    self.save_config();
                }
                Task::none()
            }
            Message::SelectAllGames => {
                match self.screen {
                    Screen::Backup => {
                        for name in self.backup_screen.log.visible_games(
                            ScanKind::Backup,
                            &self.config,
                            &self.manifest.get().extended,
                            &self.backup_screen.duplicate_detector,
                        ) {
                            self.config.enable_game_for_backup(&name);
                        }
                    }
                    Screen::Restore => {
                        for name in self.restore_screen.log.visible_games(
                            ScanKind::Restore,
                            &self.config,
                            &self.manifest.get().extended,
                            &self.restore_screen.duplicate_detector,
                        ) {
                            self.config.enable_game_for_restore(&name);
                        }
                    }
                    Screen::CustomGames => {
                        for i in self.custom_games_screen.visible_games(&self.config) {
                            self.config.enable_custom_game(i);
                        }
                    }
                    _ => {}
                }
                self.invalidate_watch_index();
                self.save_config();
                Task::none()
            }
            Message::DeselectAllGames => {
                match self.screen {
                    Screen::Backup => {
                        for name in self.backup_screen.log.visible_games(
                            ScanKind::Backup,
                            &self.config,
                            &self.manifest.get().extended,
                            &self.backup_screen.duplicate_detector,
                        ) {
                            self.config.disable_game_for_backup(&name);
                        }
                    }
                    Screen::Restore => {
                        for name in self.restore_screen.log.visible_games(
                            ScanKind::Restore,
                            &self.config,
                            &self.manifest.get().extended,
                            &self.restore_screen.duplicate_detector,
                        ) {
                            self.config.disable_game_for_restore(&name);
                        }
                    }
                    Screen::CustomGames => {
                        for i in self.custom_games_screen.visible_games(&self.config) {
                            self.config.disable_custom_game(i);
                        }
                    }
                    _ => {}
                }
                self.invalidate_watch_index();
                self.save_config();
                Task::none()
            }
            Message::OpenDir { path } => {
                let path2 = path.clone();
                Task::future(async move {
                    let result = async { opener::open(path.resolve()) }.await;

                    match result {
                        Ok(_) => Message::Ignore,
                        Err(e) => {
                            log::error!("Unable to open directory: `{}` - {:?}", path2.resolve(), e);
                            Message::OpenDirFailure { path: path2 }
                        }
                    }
                })
            }
            Message::OpenDirSubject(subject) => {
                let path = match subject {
                    BrowseSubject::BackupTarget => self.config.backup.path.clone(),
                    BrowseSubject::RestoreSource => self.config.restore.path.clone(),
                    BrowseSubject::Root(i) => self.config.roots[i].path().unescaped_glob(),
                    BrowseSubject::RedirectSource(i) => self.config.redirects[i].source.clone(),
                    BrowseSubject::RedirectTarget(i) => self.config.redirects[i].target.clone(),
                    BrowseSubject::CustomGameFile(i, j) => {
                        StrictPath::new(self.config.custom_games[i].files[j].clone()).unescaped_glob()
                    }
                    BrowseSubject::BackupFilterIgnoredPath(i) => {
                        self.config.backup.filter.ignored_paths[i].unescaped_glob()
                    }
                };

                match path.parent_if_file() {
                    Ok(path) => self.update(Message::OpenDir { path }),
                    Err(_) => self.show_error(Error::UnableToOpenDir(path)),
                }
            }
            Message::OpenFileSubject(subject) => {
                let path = match subject {
                    BrowseFileSubject::CustomGameFile(i, j) => {
                        return self.update(Message::OpenDirSubject(BrowseSubject::CustomGameFile(i, j)));
                    }
                    BrowseFileSubject::RcloneExecutable => self.config.apps.rclone.path.clone(),
                    BrowseFileSubject::RootLutrisDatabase(i) => {
                        let Root::Lutris(root) = &self.config.roots[i] else {
                            return Task::none();
                        };
                        let Some(database) = root.database.as_ref() else {
                            return Task::none();
                        };
                        database.clone()
                    }
                    BrowseFileSubject::SecondaryManifest(i) => {
                        let Some(path) = self.config.manifest.secondary[i].path() else {
                            return Task::none();
                        };
                        path.clone()
                    }
                    BrowseFileSubject::CustomGameExecutable(i, j) => {
                        StrictPath::new(self.config.custom_games[i].executables[j].clone())
                    }
                };

                match path.parent_if_file() {
                    Ok(path) => self.update(Message::OpenDir { path }),
                    Err(_) => self.show_error(Error::UnableToOpenDir(path)),
                }
            }
            Message::OpenDirFailure { path } => self.show_modal(Modal::Error {
                variant: Error::UnableToOpenDir(path),
            }),
            Message::OpenUrlFailure { url } => self.show_modal(Modal::Error {
                variant: Error::UnableToOpenUrl(url),
            }),
            Message::KeyboardEvent(event) => {
                if let iced::keyboard::Event::ModifiersChanged(modifiers) = event {
                    self.modifiers = modifiers;
                }
                match event {
                    iced::keyboard::Event::KeyPressed {
                        key: iced::keyboard::Key::Named(iced::keyboard::key::Named::Tab),
                        modifiers,
                        ..
                    } => {
                        if modifiers.shift() {
                            iced::widget::operation::focus_previous()
                        } else {
                            iced::widget::operation::focus_next()
                        }
                    }
                    _ => Task::none(),
                }
            }
            Message::UndoRedo(action, subject) => {
                let shortcut = Shortcut::from(action);
                let invalidates_watch = subject.invalidates_watch();
                match subject {
                    UndoSubject::BackupTarget => shortcut.apply_to_strict_path_field(
                        &mut self.config.backup.path,
                        &mut self.text_histories.backup_target,
                    ),
                    UndoSubject::RestoreSource => shortcut.apply_to_strict_path_field(
                        &mut self.config.restore.path,
                        &mut self.text_histories.restore_source,
                    ),
                    UndoSubject::BackupSearchGameName => shortcut.apply_to_string_field(
                        &mut self.backup_screen.log.search.game_name,
                        &mut self.text_histories.backup_search_game_name,
                    ),
                    UndoSubject::RestoreSearchGameName => shortcut.apply_to_string_field(
                        &mut self.restore_screen.log.search.game_name,
                        &mut self.text_histories.restore_search_game_name,
                    ),
                    UndoSubject::CustomGamesSearchGameName => shortcut.apply_to_string_field(
                        &mut self.custom_games_screen.filter.name,
                        &mut self.text_histories.custom_games_search_game_name,
                    ),
                    UndoSubject::RootPath(i) => shortcut.apply_to_strict_path_field(
                        self.config.roots[i].path_mut(),
                        &mut self.text_histories.roots[i].path,
                    ),
                    UndoSubject::RootLutrisDatabase(i) => {
                        if let Root::Lutris(root) = &mut self.config.roots[i] {
                            shortcut.apply_to_option_strict_path_field(
                                &mut root.database,
                                &mut self.text_histories.roots[i].lutris_database,
                            )
                        }
                    }
                    UndoSubject::SecondaryManifest(i) => {
                        let history = &mut self.text_histories.secondary_manifests[i];
                        match shortcut {
                            Shortcut::Undo => {
                                self.config.manifest.secondary[i].set(history.undo());
                            }
                            Shortcut::Redo => {
                                self.config.manifest.secondary[i].set(history.redo());
                            }
                        }
                    }
                    UndoSubject::RedirectSource(i) => shortcut.apply_to_strict_path_field(
                        &mut self.config.redirects[i].source,
                        &mut self.text_histories.redirects[i].source,
                    ),
                    UndoSubject::RedirectTarget(i) => shortcut.apply_to_strict_path_field(
                        &mut self.config.redirects[i].target,
                        &mut self.text_histories.redirects[i].target,
                    ),
                    UndoSubject::CustomGameName(i) => shortcut.apply_to_string_field(
                        &mut self.config.custom_games[i].name,
                        &mut self.text_histories.custom_games[i].name,
                    ),
                    UndoSubject::CustomGameAlias(i) => {
                        if let Some(alias) = self.config.custom_games[i].alias.as_mut() {
                            shortcut.apply_to_string_field(alias, &mut self.text_histories.custom_games[i].alias)
                        }
                    }
                    UndoSubject::CustomGameFile(i, j) => shortcut.apply_to_string_field(
                        &mut self.config.custom_games[i].files[j],
                        &mut self.text_histories.custom_games[i].files[j],
                    ),
                    UndoSubject::CustomGameRegistry(i, j) => shortcut.apply_to_string_field(
                        &mut self.config.custom_games[i].registry[j],
                        &mut self.text_histories.custom_games[i].registry[j],
                    ),
                    UndoSubject::CustomGameInstallDir(i, j) => shortcut.apply_to_string_field(
                        &mut self.config.custom_games[i].install_dir[j],
                        &mut self.text_histories.custom_games[i].install_dir[j],
                    ),
                    UndoSubject::CustomGameWinePrefix(i, j) => shortcut.apply_to_string_field(
                        &mut self.config.custom_games[i].wine_prefix[j],
                        &mut self.text_histories.custom_games[i].wine_prefix[j],
                    ),
                    UndoSubject::CustomGameExecutable(i, j) => shortcut.apply_to_string_field(
                        &mut self.config.custom_games[i].executables[j],
                        &mut self.text_histories.custom_games[i].executables[j],
                    ),
                    UndoSubject::BackupFilterIgnoredPath(i) => shortcut.apply_to_strict_path_field(
                        &mut self.config.backup.filter.ignored_paths[i],
                        &mut self.text_histories.backup_filter_ignored_paths[i],
                    ),
                    UndoSubject::BackupFilterIgnoredRegistry(i) => shortcut.apply_to_registry_path_field(
                        &mut self.config.backup.filter.ignored_registry[i],
                        &mut self.text_histories.backup_filter_ignored_registry[i],
                    ),
                    UndoSubject::RcloneExecutable => shortcut.apply_to_strict_path_field(
                        &mut self.config.apps.rclone.path,
                        &mut self.text_histories.rclone_executable,
                    ),
                    UndoSubject::RcloneArguments => shortcut.apply_to_string_field(
                        &mut self.config.apps.rclone.arguments,
                        &mut self.text_histories.rclone_arguments,
                    ),
                    UndoSubject::CloudRemoteId => {
                        if let Some(Remote::Custom { id }) = &mut self.config.cloud.remote {
                            shortcut.apply_to_string_field(id, &mut self.text_histories.cloud_remote_id)
                        }
                    }
                    UndoSubject::CloudPath => {
                        shortcut.apply_to_string_field(&mut self.config.cloud.path, &mut self.text_histories.cloud_path)
                    }
                    UndoSubject::ModalField(field) => {
                        match field {
                            ModalInputKind::Url => self.text_histories.modal.url.apply(shortcut),
                            ModalInputKind::Host => self.text_histories.modal.host.apply(shortcut),
                            ModalInputKind::Port => self.text_histories.modal.port.apply(shortcut),
                            ModalInputKind::Username => self.text_histories.modal.username.apply(shortcut),
                            ModalInputKind::Password => self.text_histories.modal.password.apply(shortcut),
                        }
                        return Task::none();
                    }
                    UndoSubject::BackupComment(game) => {
                        if let Some(info) = self.text_histories.backup_comments.get_mut(&game) {
                            let comment = match shortcut {
                                Shortcut::Undo => info.undo(),
                                Shortcut::Redo => info.redo(),
                            };

                            let updated = self.restore_screen.log.set_comment(&game, comment);
                            if updated {
                                self.save_backup(&game);
                            }
                        }
                    }
                }
                if invalidates_watch {
                    self.invalidate_watch_index();
                }
                self.save_config();
                Task::none()
            }
            Message::SelectedBackupToRestore { game, backup } => {
                self.backups_to_restore.insert(game.clone(), backup.id());
                self.handle_restore(RestorePhase::Start {
                    preview: true,
                    games: Some(GameSelection::single(game)),
                })
            }
            Message::GameAction { action, game } => match action {
                GameAction::PreviewBackup => self.handle_backup(BackupPhase::Start {
                    preview: true,
                    repair: false,
                    jump: false,
                    games: Some(GameSelection::single(game)),
                }),
                GameAction::Backup { confirm } => {
                    if confirm {
                        self.handle_backup(BackupPhase::Confirm {
                            games: Some(GameSelection::single(game)),
                        })
                    } else {
                        self.handle_backup(BackupPhase::Start {
                            preview: false,
                            repair: false,
                            jump: false,
                            games: Some(GameSelection::single(game)),
                        })
                    }
                }
                GameAction::PreviewRestore => self.handle_restore(RestorePhase::Start {
                    preview: true,
                    games: Some(GameSelection::single(game)),
                }),
                GameAction::Restore { confirm } => {
                    if confirm {
                        self.handle_restore(RestorePhase::Confirm {
                            games: Some(GameSelection::single(game)),
                        })
                    } else {
                        self.handle_restore(RestorePhase::Start {
                            preview: false,
                            games: Some(GameSelection::single(game)),
                        })
                    }
                }
                GameAction::Customize => self.customize_game(game),
                GameAction::Wiki => Self::open_wiki(game),
                GameAction::Comment => {
                    if !self.operation.idle() {
                        return Task::none();
                    }
                    self.toggle_backup_comment_editor(game)
                }
                GameAction::Lock | GameAction::Unlock => {
                    if !self.operation.idle() {
                        return Task::none();
                    }
                    let pending_comment = self.pending_save.remove(&SaveKind::Backup(game.clone())).is_some();
                    if let Err(error) =
                        self.restore_screen
                            .log
                            .set_backup_locked(&game, action == GameAction::Lock, pending_comment)
                    {
                        log::error!("[{game}] Failed to save backup metadata: {error:?}");
                        self.invalidate_restore_entry(&game);
                        return self.show_error(Error::BackupEditFailed {
                            game,
                            source: Box::new(error),
                        });
                    }
                    Task::none()
                }
                GameAction::MakeAlias => self.customize_game_as_alias(game),
            },
            Message::Scrolled { subject, position } => {
                self.scroll_offsets.insert(subject, position);
                Task::none()
            }
            Message::Scroll { subject, position } => {
                self.scroll_offsets.insert(subject, position);
                iced::widget::operation::scroll_to(subject.id(), position)
            }
            Message::EditedBackupComment { game, action } => {
                if let Some(comment) = self.restore_screen.log.apply_comment_action(&game, action) {
                    self.save_backup(&game);
                    if let Some(info) = self.text_histories.backup_comments.get_mut(&game) {
                        info.push(&comment);
                    }
                }

                Task::none()
            }
            Message::FilterDuplicates { scan_kind, game } => {
                let log = match scan_kind {
                    ScanKind::Backup => &mut self.backup_screen.log,
                    ScanKind::Restore => &mut self.restore_screen.log,
                };
                log.filter_duplicates_of = game;
                Task::none()
            }
            Message::OpenUrl(url) => Self::open_url(url),
            Message::OpenUrlAndCloseModal(url) => Task::batch([Self::open_url(url), self.close_modal()]),
            Message::EditedCloudRemote(choice) => {
                if let Ok(remote) = Remote::try_from(choice) {
                    match &remote {
                        Remote::Custom { id } => {
                            self.text_histories.cloud_remote_id.push(id);
                            self.config.cloud.remote = Some(remote);
                            self.save_config();
                            Task::none()
                        }
                        Remote::Ftp {
                            id: _,
                            host,
                            port,
                            username,
                            password,
                        } => {
                            self.text_histories.modal.host.initialize(host.clone());
                            self.text_histories.modal.port.initialize(port.to_string());
                            self.text_histories.modal.username.initialize(username.clone());
                            self.text_histories.modal.password.initialize(password.clone());

                            self.show_modal(Modal::ConfigureFtpRemote)
                        }
                        Remote::Smb {
                            id: _,
                            host,
                            port,
                            username,
                            password,
                        } => {
                            self.text_histories.modal.host.initialize(host.clone());
                            self.text_histories.modal.port.initialize(port.to_string());
                            self.text_histories.modal.username.initialize(username.clone());
                            self.text_histories.modal.password.initialize(password.clone());

                            self.show_modal(Modal::ConfigureSmbRemote)
                        }
                        Remote::WebDav {
                            id: _,
                            url,
                            username,
                            password,
                            provider,
                        } => {
                            self.text_histories.modal.url.initialize(url.clone());
                            self.text_histories.modal.username.initialize(username.clone());
                            self.text_histories.modal.password.initialize(password.clone());

                            self.show_modal(Modal::ConfigureWebDavRemote { provider: *provider })
                        }
                        Remote::Box { .. }
                        | Remote::Dropbox { .. }
                        | Remote::GoogleDrive { .. }
                        | Remote::OneDrive { .. } => self.configure_remote(remote),
                    }
                } else {
                    self.config.cloud.remote = None;
                    self.save_config();
                    Task::none()
                }
            }
            Message::ConfigureCloudSuccess(remote) => {
                self.text_histories.clear_modal_fields();

                self.config.cloud.remote = Some(remote);
                self.save_config();
                self.close_modal()
            }
            Message::ConfigureCloudFailure(error) => {
                self.text_histories.clear_modal_fields();

                self.config.cloud.remote = None;
                self.save_config();
                self.show_error(Error::UnableToConfigureCloud(error))
            }
            Message::ConfirmSynchronizeCloud { direction } | Message::ConfirmSettingsCloud(direction) => {
                let settings = matches!(message, Message::ConfirmSettingsCloud(_));
                let (local, cloud) = match crate::cloud::target(&self.config, settings) {
                    Ok(target) => target,
                    Err(error) => return self.show_error(error),
                };
                self.show_modal(Modal::ConfirmCloudSync {
                    local: local.render(),
                    cloud,
                    direction,
                    changes: vec![],
                    page: 0,
                    state: CloudModalState::Initial,
                })
            }
            Message::SynchronizeCloud { direction, finality } => {
                self.flush_backup_saves(None);
                // Use only the pair the user confirmed, including when repeating a preview.
                let Some(Modal::ConfirmCloudSync {
                    local,
                    cloud,
                    direction: confirmed,
                    ..
                }) = self.modals.last()
                else {
                    return Task::none();
                };
                let Some((local, cloud)) = [false, true]
                    .into_iter()
                    .filter_map(|settings| crate::cloud::target(&self.config, settings).ok())
                    .find(|(path, remote)| *confirmed == direction && path.render() == *local && remote == cloud)
                else {
                    return self.show_error(Error::CloudPathInvalid);
                };
                if let Err(e) =
                    self.start_sync_cloud(Ok((local.clone(), cloud.clone())), direction, finality, None, true)
                {
                    return self.show_error(e);
                }

                self.show_modal(Modal::ConfirmCloudSync {
                    local: local.render(),
                    cloud,
                    direction,
                    changes: vec![],
                    page: 0,
                    state: match finality {
                        Finality::Preview => CloudModalState::Previewing,
                        Finality::Final => CloudModalState::Syncing,
                    },
                })
            }
            Message::RcloneMonitor(event) => {
                match event {
                    rclone_monitor::Event::Ready(sender) => {
                        self.rclone_monitor_sender = Some(sender);
                    }
                    rclone_monitor::Event::Data(id, events) => {
                        if id == self.rclone_monitor_generation && self.operation.is_cloud_active() {
                            for event in events {
                                match event {
                                    crate::cloud::RcloneProcessEvent::Progress { current, max } => {
                                        self.progress.set(current, max);
                                    }
                                    crate::cloud::RcloneProcessEvent::Change(change) => {
                                        self.operation.add_cloud_change();
                                        if let Some(modal) = self.cloud_sync_modal_mut() {
                                            modal.add_cloud_change(change);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    rclone_monitor::Event::Succeeded(id) | rclone_monitor::Event::Failed(id, _)
                        if id != self.rclone_monitor_generation || !self.operation.is_cloud_active() => {}
                    rclone_monitor::Event::Succeeded(_) | rclone_monitor::Event::Failed(_, _)
                        if self.operation_should_cancel.load(std::sync::atomic::Ordering::Relaxed) =>
                    {
                        // Rclone finished just as the operation was cancelled, so don't continue it.
                        self.go_idle();
                        return self.close_specific_modal(modal::Kind::ConfirmCloudSync);
                    }
                    rclone_monitor::Event::Succeeded(_) => {
                        if let Some(cmd) = self.transition_from_cloud_step() {
                            return cmd;
                        }

                        if let Some(modal) = self.cloud_sync_modal_mut() {
                            modal.finish_cloud_scan();
                            self.operation = Operation::Idle;
                            self.progress.reset();
                        } else {
                            self.go_idle();
                        }
                    }
                    rclone_monitor::Event::Failed(_, e) => {
                        self.operation.push_error(Error::UnableToSynchronizeCloud(e.clone()));
                        if let Some(cmd) = self.transition_from_cloud_step() {
                            return cmd;
                        }

                        self.go_idle();
                        return Task::batch([
                            self.close_specific_modal(modal::Kind::ConfirmCloudSync),
                            self.show_error(Error::UnableToSynchronizeCloud(e)),
                        ]);
                    }
                    rclone_monitor::Event::Cancelled(id, error) => {
                        let mut tasks = vec![];
                        // The operation may have already finished, and another may have started since.
                        let active = id == self.rclone_monitor_generation
                            && self.operation.is_cloud_active()
                            && self.operation_should_cancel.load(std::sync::atomic::Ordering::Relaxed);
                        if error.is_some() && self.exiting {
                            // Cancel the exit so the user sees that Rclone may still be running.
                            self.exiting = false;
                            tasks.push(self.close_specific_modal(modal::Kind::Exiting));
                        }
                        if active {
                            self.go_idle();
                            tasks.push(self.close_specific_modal(modal::Kind::ConfirmCloudSync));
                        }
                        if let Some(error) = error {
                            tasks.push(self.show_error(Error::UnableToSynchronizeCloud(error)));
                        }
                        return Task::batch(tasks);
                    }
                }
                Task::none()
            }
            Message::EditedModalField(field) => {
                match field {
                    ModalField::Url(new) => {
                        self.text_histories.modal.url.push(&new);
                    }
                    ModalField::Host(new) => {
                        self.text_histories.modal.host.push(&new);
                    }
                    ModalField::Port(new) => {
                        self.text_histories.modal.port.push(&new);
                    }
                    ModalField::Username(new) => {
                        self.text_histories.modal.username.push(&new);
                    }
                    ModalField::Password(new) => {
                        self.text_histories.modal.password.push(&new);
                    }
                    ModalField::WebDavProvider(new) => {
                        if let Some(Modal::ConfigureWebDavRemote { provider }) = self.modals.last_mut() {
                            *provider = new;
                        }
                    }
                }
                Task::none()
            }
            Message::FinalizeRemote(remote) => self.configure_remote(remote),
            Message::ModalChangePage(page) => {
                if let Some(modal) = self.modals.last_mut() {
                    modal.set_page(page);
                }
                Task::none()
            }
            Message::ShowCustomGame { name } => {
                use crate::gui::widget::operation::container_scroll_offset;

                let subject = ScrollSubject::CustomGames;

                self.scroll_offsets.remove(&subject);
                self.screen = Screen::CustomGames;

                container_scroll_offset(name.clone().into()).map(move |offset| match offset {
                    Some(position) => Message::Scroll { subject, position },
                    None => Message::Ignore,
                })
            }
            Message::ShowScanActiveGames => self.show_modal(Modal::ActiveScanGames),
            Message::CopyText(text) => iced::clipboard::write(text),
            #[cfg_attr(not(windows), allow(unused))]
            Message::OpenRegistry(item) => {
                #[cfg(windows)]
                {
                    use windows::{
                        Win32::UI::{
                            Shell::{SHELLEXECUTEINFOA, ShellExecuteExA},
                            WindowsAndMessaging::{SW_HIDE, SW_SHOWNORMAL},
                        },
                        core::s,
                    };

                    let mut system = sysinfo::System::new_all();
                    system.refresh_all();
                    if system.processes_by_exact_name("regedit.exe".as_ref()).next().is_some() {
                        let mut info = SHELLEXECUTEINFOA {
                            cbSize: size_of::<SHELLEXECUTEINFOA>() as u32,
                            lpVerb: s!("runas"),
                            lpFile: s!("taskkill.exe"),
                            lpParameters: s!("/im regedit.exe"),
                            nShow: SW_HIDE.0,
                            ..Default::default()
                        };
                        unsafe {
                            if let Err(e) = ShellExecuteExA(&mut info) {
                                log::error!("Failed to close Regedit: {e:?}");
                                return Task::none();
                            }
                        }

                        // When already running as admin (i.e., no UAC prompts),
                        // this is needed or else Regedit won't reopen.
                        // Maybe `taskkill` returns while the process is still shutting down?
                        std::thread::sleep(std::time::Duration::from_millis(500));
                    }

                    let hive = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
                    let Ok(key) = hive.create_subkey(r"Software\Microsoft\Windows\CurrentVersion\Applets\Regedit")
                    else {
                        return Task::none();
                    };
                    if let Err(e) = key.0.set_value("LastKey", &format!("Computer\\{}", item.interpret())) {
                        log::error!("Failed to edit Regedit last key: {e:?}");
                        return Task::none();
                    }

                    let mut info = SHELLEXECUTEINFOA {
                        cbSize: size_of::<SHELLEXECUTEINFOA>() as u32,
                        lpVerb: s!("runas"),
                        lpFile: s!("regedit.exe"),
                        nShow: SW_SHOWNORMAL.0,
                        ..Default::default()
                    };
                    unsafe {
                        if let Err(e) = ShellExecuteExA(&mut info) {
                            log::error!("Failed to open Regedit: {e:?}");
                            return Task::none();
                        }
                    }
                }
                Task::none()
            }
        }
    }

    fn map_subscription_event(
        event: iced::Event,
        status: iced::event::Status,
        window: iced::window::Id,
    ) -> Option<Message> {
        match event {
            iced::Event::Keyboard(event @ keyboard::Event::ModifiersChanged(_)) => Some(Message::KeyboardEvent(event)),
            iced::Event::Keyboard(event) if status == iced::event::Status::Ignored => {
                Some(Message::KeyboardEvent(event))
            }
            iced::Event::Window(iced::window::Event::CloseRequested) => Some(Message::CloseRequested),
            iced::Event::Window(iced::window::Event::Resized(size)) => Some(Message::WindowResized(size)),
            iced::Event::Window(iced::window::Event::Closed) => Some(Message::WindowClosed(window)),
            _ => None,
        }
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let mut subscriptions = vec![
            iced::system::theme_changes().map(Message::SystemThemeChanged),
            iced::event::listen_with(Self::map_subscription_event),
            rclone_monitor::run().map(Message::RcloneMonitor),
            single_instance::subscription().map(Message::Activate),
            tray::subscription().map(Message::Tray),
        ];

        if self.timed_notification.is_some() {
            subscriptions.push(iced::time::every(Duration::from_millis(250)).map(|_| Message::PruneNotifications));
        }

        if self.progress.visible() {
            subscriptions.push(iced::time::every(Duration::from_millis(100)).map(|_| Message::UpdateTime));
        }

        if !self.pending_save.is_empty() {
            subscriptions.push(iced::time::every(Duration::from_millis(200)).map(|_| Message::Save));
        }

        if self.config.backup.watch.enable && !*crate::prelude::FLATPAK {
            let poll_interval = self
                .config
                .backup
                .watch
                .poll_interval_duration()
                .min(Duration::from_secs(86_400 * 365));
            subscriptions.push(iced::time::every(poll_interval).map(|_| Message::Watch(WatchEvent::Tick)));
            subscriptions.push(
                iced::time::every(watch::INDEX_REFRESH_INTERVAL).map(|_| Message::Watch(WatchEvent::RefreshIndex)),
            );
        }

        if self.flags.update_manifest {
            subscriptions.push(
                iced::time::every(Duration::from_secs(60 * 60 * 24)).map(|_| Message::UpdateManifest { force: false }),
            );
        }

        if self.config.release.check {
            subscriptions.push(iced::time::every(Duration::from_secs(60 * 60 * 24)).map(|_| Message::CheckAppRelease));
        }

        if self.exiting {
            subscriptions.push(iced::time::every(Duration::from_millis(50)).map(|_| Message::Exit { user: false }));
        }

        iced::Subscription::batch(subscriptions)
    }

    pub fn view(&self, _window: iced::window::Id) -> Element {
        let content = Column::new()
            .align_x(Alignment::Center)
            .push(
                Row::new()
                    .padding([10, 20])
                    .spacing(20)
                    .push(button::nav(Screen::Backup, self.screen))
                    .push(button::nav(Screen::Restore, self.screen))
                    .push(button::nav(Screen::CustomGames, self.screen))
                    .push(button::nav(Screen::Other, self.screen)),
            )
            .push(match self.screen {
                Screen::Backup => self.backup_screen.view(
                    &self.config,
                    &self.manifest.get().extended,
                    &self.operation,
                    &self.text_histories,
                    &self.modifiers,
                ),
                Screen::Restore => self.restore_screen.view(
                    &self.config,
                    &self.manifest.get().extended,
                    &self.operation,
                    &self.text_histories,
                    &self.modifiers,
                ),
                Screen::CustomGames => self.custom_games_screen.view(
                    &self.config,
                    &self.manifest.get().extended,
                    !self.operation.idle(),
                    &self.text_histories,
                    &self.modifiers,
                ),
                Screen::Other => screen::other(
                    self.updating_manifest || self.manifest.is_loading(),
                    &self.config,
                    &self.cache,
                    &self.operation,
                    &self.watch.status(),
                    &self.text_histories,
                    &self.modifiers,
                ),
            })
            .push(self.timed_notification.as_ref().map(|x| x.view()))
            .push(self.manifest_notification.as_ref().map(|x| x.view()));

        let stack = Stack::new()
            .push(Container::new(content).class(style::Container::Primary))
            .push(
                self.modals
                    .last()
                    .map(|modal| modal.view(&self.config, &self.text_histories, &self.operation)),
            );

        Column::new()
            .width(Length::Fill)
            .height(Length::Fill)
            .push(stack)
            .push_if(self.progress.visible(), || self.progress.view(&self.operation))
            .into()
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::{
        gui::game_list::GameListEntry,
        scan::{Duplication, ScanChange, ScanInfo, ScannedFile},
    };

    #[test]
    fn split_config_uses_separate_histories_and_explicit_restore_sources() {
        use iced::futures::StreamExt;
        use iced_runtime::{Action, task::into_stream};

        let temp = tempfile::tempdir().unwrap();
        let slot = StrictPath::from(temp.path().join("slot"));
        let prefs = StrictPath::from(temp.path().join("prefs"));
        slot.write_with_content("first").unwrap();
        prefs.write_with_content("low").unwrap();
        // Scans report resolved paths, which look different on Windows and Mac.
        let slot = slot.interpreted().unwrap().rendered();
        let prefs = prefs.interpreted().unwrap().rendered();
        let mut app = App::default();
        let root = StrictPath::from(temp.path().join("backups"));
        app.config.backup.path = root.clone();
        app.config.roots.clear();
        app.config.backup.retention.full = NonZeroU8::new(3).unwrap();
        let manifest = Manifest::load_from_string(
            &serde_json::json!({
                "Example": {"files": {
                    (slot.render()): {"tags": ["save"]},
                    (prefs.render()): {"tags": ["config"]}
                }}
            })
            .to_string(),
        )
        .unwrap();
        assert!(app.config.backup.game_settings.together());
        let _ = app.update(config::Event::GameSettings(GameSettings::Separate).into());
        let saves = root.joined("saves");
        let settings = root.joined(format!("config/machine-{}", config::MACHINE.as_deref().unwrap()));
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let run = |app: &mut App, preview| {
            app.operation = Operation::new_backup(if preview { Finality::Preview } else { Finality::Final }, None);
            let task = app.handle_backup(BackupPhase::RegisterCommands {
                subjects: vec!["Example".into()],
                manifest: Arc::new(manifest.clone()),
                layouts: app.config.backup.layouts(),
                roots: Arc::new(app.config.expanded_roots()),
                steam: Default::default(),
                steam_index: Default::default(),
                launchers: Default::default(),
            });
            let mut stream = into_stream(task).unwrap();
            let Some(Action::Output(Message::Backup(BackupPhase::GameScanned {
                scan_info,
                backup_info,
                syncable,
            }))) = runtime.block_on(stream.next())
            else {
                panic!("expected game scan")
            };
            let scan = scan_info.unwrap();
            assert_eq!(syncable, !preview && scan.found_files[&slot].change != ScanChange::Same);
            let files = scan.found_files;
            assert!(files.contains_key(&slot));
            assert_eq!(
                app.config.backup.game_settings != GameSettings::Exclude,
                files.contains_key(&prefs)
            );
            assert_eq!(!preview, backup_info.is_some_and(|x| x.successful()));
            app.operation = Default::default();
        };
        run(&mut app, true);
        assert!(!root.exists());
        run(&mut app, false);
        prefs.write_with_content("high").unwrap();
        run(&mut app, false);
        let mapping = settings.joined("Example/mapping.yaml");
        let before = mapping.try_read().unwrap();
        let _ = app.update(config::Event::GameSettings(GameSettings::Exclude).into());
        assert_eq!(
            vec![(crate::scan::Partition::Saves, saves.clone())],
            app.config.backup.targets()
        );
        prefs.write_with_content("ultra").unwrap();
        slot.write_with_content("second").unwrap();
        run(&mut app, true);
        run(&mut app, false);
        assert_eq!(before, mapping.try_read().unwrap());
        for (path, count, filename) in [(saves, 2, "slot"), (settings, 2, "prefs")] {
            let game = BackupLayout::new(path.clone()).game_layout("Example");
            assert_eq!(count, game.restorable_backups_flattened().len());
            let files = game.restorable_files(
                &BackupId::Latest,
                ScanKind::Backup,
                &[],
                false,
                &Default::default(),
                None,
            );
            assert_eq!(1, files.len());
            assert!(files.keys().next().unwrap().render().ends_with(filename));
            let _ = app.update(Message::SelectRestoreSource(path.clone()));
            assert_eq!(path, app.config.restore.path);
            assert!(app.operation.idle());
        }
        let _ = app.update(config::Event::GameSettings(GameSettings::Together).into());
        assert_eq!(vec![(crate::scan::Partition::All, root)], app.config.backup.targets());
    }

    #[test]
    fn clearing_duplicates_filter_restores_visible_games_after_disabling_all_matches() {
        for scan_kind in [ScanKind::Backup, ScanKind::Restore] {
            let mut app = App::default();
            app.config.scan.show_deselected_games = false;

            let (log, detector) = match scan_kind {
                ScanKind::Backup => (&mut app.backup_screen.log, &mut app.backup_screen.duplicate_detector),
                ScanKind::Restore => (&mut app.restore_screen.log, &mut app.restore_screen.duplicate_detector),
            };
            for (name, path) in [
                ("duplicate1", "shared.sav"),
                ("duplicate2", "shared.sav"),
                ("other", "other.sav"),
            ] {
                let scan_info = ScanInfo {
                    game_name: name.to_owned(),
                    found_files: HashMap::from([(
                        StrictPath::from(path),
                        ScannedFile {
                            original_path: (scan_kind == ScanKind::Restore).then(|| StrictPath::from(path)),
                            change: ScanChange::New,
                            ..Default::default()
                        },
                    )]),
                    backup: (scan_kind == ScanKind::Restore)
                        .then(|| crate::scan::layout::Backup::Full(Default::default())),
                    has_backups: scan_kind == ScanKind::Restore,
                    ..Default::default()
                };
                detector.add_game(&scan_info, true);
                log.entries.push(GameListEntry {
                    scan_info,
                    scanned: true,
                    ..Default::default()
                });
            }

            let visible_games = |app: &App| {
                let (log, detector) = match scan_kind {
                    ScanKind::Backup => (&app.backup_screen.log, &app.backup_screen.duplicate_detector),
                    ScanKind::Restore => (&app.restore_screen.log, &app.restore_screen.duplicate_detector),
                };
                log.visible_games(scan_kind, &app.config, &app.manifest.get().extended, detector)
            };
            let _ = app.update(Message::FilterDuplicates {
                scan_kind,
                game: Some("duplicate1".to_owned()),
            });
            assert_eq!(
                visible_games(&app),
                HashSet::from(["duplicate1".to_owned(), "duplicate2".to_owned()])
            );

            for name in ["duplicate1", "duplicate2"] {
                let _ = app.update(Message::Config {
                    event: config::Event::GameListEntryEnabled {
                        name: name.to_owned(),
                        enabled: false,
                        scan_kind,
                    },
                });
            }
            assert!(visible_games(&app).is_empty());
            let detector = match scan_kind {
                ScanKind::Backup => &app.backup_screen.duplicate_detector,
                ScanKind::Restore => &app.restore_screen.duplicate_detector,
            };
            assert_eq!(detector.overall(), Duplication::Resolved);

            let _ = app.update(Message::FilterDuplicates { scan_kind, game: None });
            assert_eq!(visible_games(&app), HashSet::from(["other".to_owned()]));
            assert!(!app.config.scan.show_deselected_games);
            let log = match scan_kind {
                ScanKind::Backup => &app.backup_screen.log,
                ScanKind::Restore => &app.restore_screen.log,
            };
            assert!(!log.is_filtered());
        }
    }

    #[test]
    fn locking_from_a_stale_restore_row_preserves_the_shared_folder_history() {
        let original = "A/B";
        let other = "A:B";
        for (initial_limit, next_limit, expected_lock_for_old_id) in [
            (2, 2, Some(true)),  // The selected backup is still in the history.
            (2, 1, None),        // The selected backup was pruned.
            (1, 1, Some(false)), // The new backup replaced the selection in place at ".".
        ] {
            let keep_old = expected_lock_for_old_id == Some(true);
            let tmp = tempfile::tempdir().unwrap();
            let root = StrictPath::from(tmp.path());
            let backups = root.joined("backups");
            let save = root.joined("save.dat");
            let load = |game: &str| BackupLayout::new(backups.clone()).game_layout(game);
            let back_up = |game: &str, content: &str, time, full, change| {
                save.write_with_content(content).unwrap();
                let scan = ScanInfo {
                    game_name: game.into(),
                    found_files: [(
                        save.clone(),
                        ScannedFile {
                            size: save.size(),
                            hash: save.sha1(),
                            change,
                            ..Default::default()
                        },
                    )]
                    .into(),
                    ..Default::default()
                };
                let retention = config::Retention {
                    full: NonZeroU8::new(full).unwrap(),
                    ..Default::default()
                };
                let info = load(game)
                    .back_up(
                        &scan,
                        &chrono::DateTime::from_timestamp(time, 0).unwrap(),
                        &Default::default(),
                        retention,
                        false,
                    )
                    .unwrap();
                assert!(info.successful());
                (scan, info)
            };

            back_up(original, "old", 1, initial_limit, ScanChange::New);
            let layout = load(original);
            assert!(layout.path.equivalent(&load(other).path));
            let old = layout.find_by_id_flattened(&BackupId::Latest).unwrap();
            let old_id = old.id();
            let mut app = App {
                operation: Operation::new_backup(Finality::Final, Some(GameSelection::single(other.into()))),
                operation_steps_active: 1,
                ..Default::default()
            };
            app.config.restore.path = backups.clone();
            app.restore_screen.log.entries.push(GameListEntry {
                scan_info: ScanInfo {
                    game_name: original.into(),
                    backup: Some(old),
                    ..Default::default()
                },
                game_layout: Some(layout),
                scanned: true,
                ..Default::default()
            });
            // A title seen under an earlier restore source still has a row after switching sources.
            app.restore_screen.log.entries.push(GameListEntry {
                scan_info: ScanInfo {
                    game_name: other.into(),
                    ..Default::default()
                },
                ..Default::default()
            });
            let (scan, info) = back_up(other, "new", 2, next_limit, ScanChange::Different);
            let latest = load(other).find_by_id_flattened(&BackupId::Latest).unwrap().id();
            assert_eq!(old_id == latest, initial_limit == 1);
            assert_eq!(latest == BackupId::Named(".".into()), next_limit == 1);
            let _ = app.update(Message::Backup(BackupPhase::GameScanned {
                syncable: false,
                scan_info: Some(scan),
                backup_info: Some(info),
            }));
            assert!(app.operation.idle());
            assert!(app.restore_screen.log.entries[0].scanned);
            if keep_old {
                // Preview just the other title. Its fresh row and the old row now point to the same mapping.
                let _ = app.update(Message::GameAction {
                    game: other.into(),
                    action: GameAction::PreviewRestore,
                });
                let layout = BackupLayout::new(backups.clone());
                let mut game_layout = layout.game_layout(other);
                let _ = app.update(Message::Restore(RestorePhase::RegisterCommands {
                    restorables: layout.restorable_games(),
                    layout,
                    prefix_candidates: Default::default(),
                }));
                let scan = game_layout.scan_for_restoration(
                    other,
                    &latest,
                    &[],
                    false,
                    &Default::default(),
                    &Default::default(),
                    None,
                );
                let _ = app.update(Message::Restore(RestorePhase::GameScanned {
                    scan_info: Some(scan),
                    backup_info: None,
                    game_layout: Box::new(game_layout),
                }));
                assert!(app.operation.idle());
                edit_backup_comment(&mut app, other);
                *app.pending_save.get_mut(&SaveKind::Backup(other.into())).unwrap() =
                    Instant::now() - Duration::from_secs(2);
            }
            let _ = app.update(Message::GameAction {
                game: original.into(),
                action: GameAction::Lock,
            });

            if keep_old {
                assert!(load(other).find_by_id_flattened(&old_id).unwrap().locked());
                app.pending_save.remove(&SaveKind::Cache);
                let _ = app.update(Message::Save);
                let saved = load(other);
                assert!(
                    saved.find_by_id_flattened(&old_id).unwrap().locked(),
                    "the other title's comment undid the lock"
                );
                assert_eq!(
                    saved
                        .find_by_id_flattened(&latest)
                        .unwrap()
                        .comment()
                        .map(String::as_str),
                    Some("x")
                );
            }
            assert_eq!(
                BackupLayout::new(backups.clone()).restorable_games(),
                vec![other.to_string()]
            );
            let mut disk = load(other);
            assert_eq!(disk.restorable_backups_flattened().len(), if keep_old { 2 } else { 1 });
            assert_eq!(
                disk.find_by_id_flattened(&old_id).map(|b| b.locked()),
                expected_lock_for_old_id
            );
            assert!(!disk.find_by_id_flattened(&latest).unwrap().locked());
            assert_eq!(app.modals.is_empty(), keep_old);
            for (id, bytes) in [(latest, "new")].into_iter().chain(keep_old.then_some((old_id, "old"))) {
                save.remove().unwrap();
                let scan =
                    disk.scan_for_restoration(other, &id, &[], false, &Default::default(), &Default::default(), None);
                assert!(disk.restore(&scan, &Default::default()).successful());
                assert_eq!(bytes, save.try_read().unwrap());
            }
        }
    }

    fn edit_backup_comment(app: &mut App, game: &str) {
        use iced::widget::text_editor::{Action, Edit};

        let _ = app.update(Message::GameAction {
            action: GameAction::Comment,
            game: game.into(),
        });
        let _ = app.update(Message::EditedBackupComment {
            game: game.into(),
            action: Action::Edit(Edit::Insert('x')),
        });
    }

    #[test]
    fn failed_backup_edits_share_one_modal_and_invalidate_cached_metadata() {
        use crate::scan::layout::{Backup, FullBackup, GameLayout, IndividualMapping};

        let tmp = tempfile::tempdir().unwrap();
        let mut app = App::default();
        let mut protected_files = vec![];
        for game in ["First", "Second"] {
            let dir = StrictPath::from(tmp.path().join(game));
            let file = dir.joined("mapping.yaml");
            let backup = FullBackup {
                name: "backup-1".into(),
                files: [("save.dat".into(), Default::default())].into(),
                ..Default::default()
            };
            let mut mapping = IndividualMapping::new(game.to_string());
            mapping.backups.push_back(backup.clone());
            mapping.save(&file).unwrap();
            app.restore_screen.log.entries.push(GameListEntry {
                scan_info: ScanInfo {
                    game_name: game.to_string(),
                    backup: Some(Backup::Full(backup)),
                    ..Default::default()
                },
                game_layout: Some(GameLayout::load(dir).unwrap()),
                scanned: true,
                ..Default::default()
            });

            edit_backup_comment(&mut app, game);
            let key = SaveKind::Backup(game.to_string());
            *app.pending_save.get_mut(&key).unwrap() = Instant::now() - Duration::from_secs(2);
            let path = file.as_std_path_buf().unwrap();
            let original = std::fs::metadata(&path).unwrap().permissions();
            let mut protected = original.clone();
            protected.set_readonly(true);
            std::fs::set_permissions(&path, protected).unwrap();
            protected_files.push((file, original));
        }

        let _ = app.update(Message::Save);

        let [Modal::Errors { errors }] = app.modals.as_slice() else {
            panic!("expected one modal with both errors: {:?}", app.modals);
        };
        assert_eq!(protected_files.len(), errors.len());
        for (file, original) in protected_files {
            std::fs::set_permissions(file.as_std_path_buf().unwrap(), original).unwrap();
            assert!(errors.iter().any(|error| {
                matches!(
                    error,
                    Error::BackupEditFailed { source, .. }
                        if matches!(source.as_ref(), Error::UnableToSaveBackupMapping { path, .. } if path == &file)
                )
            }));
        }
        assert!(app.modals[0].blocks_new_backups());
        assert!(app.modals[0].blocks_automatic_backup());
        assert!(app.pending_save.is_empty());
        assert!(app.restore_screen.log.entries.iter().all(|entry| !entry.scanned));
        for entry in &app.restore_screen.log.entries {
            assert!(entry.scan_info.backup.is_none());
            assert!(entry.game_layout.is_none());
        }
    }

    #[test]
    fn failed_mapping_publication_reports_failure_and_keeps_eligible_siblings_syncable() {
        use crate::scan::{BackupError, BackupInfo};

        let game = "Example".to_string();
        let mut app = App {
            operation: Operation::new_backup(Finality::Final, None),
            operation_steps_active: 2,
            ..Default::default()
        };
        app.operation.update_integrated_cloud(Finality::Preview);
        app.operation.transition_from_cloud_step(true);
        app.operation.add_syncable_game("Other".to_string());
        assert!(app.operation.should_sync_cloud_after());
        app.watch.active_backup = Some(ActiveAutomaticBackup {
            requested_games: vec![game.clone()],
            ..Default::default()
        });
        app.restore_screen.log.entries.push(GameListEntry {
            scan_info: ScanInfo {
                game_name: game.clone(),
                ..Default::default()
            },
            scanned: true,
            ..Default::default()
        });
        let scan = ScanInfo {
            game_name: game.clone(),
            found_files: HashMap::from([(
                StrictPath::from("save.dat"),
                ScannedFile {
                    change: ScanChange::New,
                    ..Default::default()
                },
            )]),
            ..Default::default()
        };
        let error = Error::UnableToSaveBackupMapping {
            path: StrictPath::from("mapping.yaml"),
            why: "permission denied".into(),
        };
        let failure = BackupInfo {
            discarded: true,
            ..BackupInfo::total_failure(&scan, BackupError::App(error))
        };

        let _ = app.update(Message::Backup(BackupPhase::GameScanned {
            syncable: false,
            scan_info: Some(scan),
            backup_info: Some(failure),
        }));
        assert!(app.operation.should_sync_cloud_after());
        assert_eq!(
            app.operation.syncable_games().unwrap(),
            &HashSet::from(["Other".to_string()])
        );
        assert!(!app.restore_screen.log.entries[0].scanned);
        let result = &app.backup_screen.log.entries[0];
        assert!(!result.backup_info.as_ref().unwrap().successful());
        assert_eq!(result.scan_info.overall_change(), ScanChange::New);

        let _ = app.update(Message::Backup(BackupPhase::Done));
        let last = app.watch.status().last_backup.unwrap();
        assert_eq!(last.games, vec![game]);
        assert_eq!(last.outcome, AutomaticBackupOutcome::Failed);
        assert_eq!(
            app.modals,
            vec![Modal::Errors {
                errors: vec![Error::SomeEntriesFailed]
            }]
        );
    }

    #[test]
    fn automatic_backup_waits_for_operations_blocking_modals_and_metadata_edits() {
        use std::collections::BTreeSet;

        use crate::scan::layout::{FullBackup, GameLayout};

        let temporary = tempfile::tempdir().unwrap();
        let game = "Example".to_string();
        let disabled_game = "Disabled".to_string();
        let game_path = StrictPath::from(temporary.path().join("backups").join(&game));
        let mut app = app_with_backup(
            &game_path,
            FullBackup {
                name: "backup-1".into(),
                files: [("save.dat".into(), Default::default())].into(),
                ..Default::default()
            },
        );
        app.config.disable_game_for_backup(&disabled_game);

        // Enabling via config event debounces save instead of writing directly to disk.
        let _ = app.update(Message::Config {
            event: config::Event::WatchEnabled(true),
        });
        assert!(app.config.backup.watch.enable);
        assert!(app.pending_save.contains_key(&SaveKind::Config));
        app.pending_save.remove(&SaveKind::Config);

        app.restore_screen.log.filter_duplicates_of = Some(game.clone());
        app.text_histories
            .backup_comments
            .insert(game.clone(), TextHistory::raw("old comment"));

        let past = Instant::now() - Duration::from_secs(10);
        let revision = app.watch.monitor.revision();
        app.watch
            .monitor
            .observe(BTreeSet::from([disabled_game.clone(), game.clone()]), past);
        assert_eq!(
            app.watch.status().running_games,
            vec![disabled_game.clone(), game.clone()]
        );
        app.watch.monitor.observe(BTreeSet::new(), past);
        assert!(app.watch.status().running_games.is_empty());
        assert_eq!(
            app.watch.status().pending_games,
            vec![disabled_game.clone(), game.clone()]
        );
        let scanned = Message::Watch(WatchEvent::Scanned {
            revision,
            running: Some(BTreeSet::new()),
        });

        // Blocked while another operation is running.
        app.operation = Operation::new_backup(Finality::Preview, None);
        let _ = app.update(scanned.clone());
        assert!(app.operation.preview());
        assert!(app.restore_screen.log.entries[0].scanned);

        // Blocked while a blocking modal is open.
        app.go_idle();
        app.modals.push(Modal::ConfirmRestore { games: None });
        let _ = app.update(scanned.clone());
        assert!(app.operation.idle());
        app.modals.clear();

        // Blocked while backup metadata edits for this game are pending save.
        edit_backup_comment(&mut app, &game);
        let _ = app.update(scanned.clone());
        assert!(app.operation.idle());
        assert!(app.restore_screen.log.entries[0].scanned);

        // Once saved, an informational modal (like NoMissingRoots) does not stall automatic backup,
        // disabled games are skipped without delaying ready enabled games, and restore entry is invalidated.
        app.modals.push(Modal::NoMissingRoots);
        *app.pending_save.get_mut(&SaveKind::Backup(game.clone())).unwrap() = past;
        app.save();
        let saved = GameLayout::load(game_path).unwrap();
        assert_eq!(
            Some("x"),
            saved.restorable_backups_flattened()[0].comment().map(String::as_str)
        );

        let _ = app.update(scanned);
        assert!(app.operation.games().is_some_and(|games| games.contains(&game)));
        // Unrelated modal is preserved.
        assert_eq!(app.modals, vec![Modal::NoMissingRoots]);
        // Restore entry is not invalidated until a backup is actually created.
        assert!(app.restore_screen.log.entries[0].scanned);

        app.operation_steps_active = 2;
        let scan_info = ScanInfo {
            game_name: game.clone(),
            found_files: HashMap::from([(
                StrictPath::from("save.dat"),
                ScannedFile {
                    change: ScanChange::New,
                    ..Default::default()
                },
            )]),
            ..Default::default()
        };
        // Scanning without creating a new backup keeps the restore entry intact.
        let _ = app.update(Message::Backup(BackupPhase::GameScanned {
            syncable: false,
            scan_info: Some(scan_info.clone()),
            backup_info: None,
        }));
        assert!(app.restore_screen.log.entries[0].scanned);

        // Creating a new backup invalidates the cached restore entry and records completion.
        let _ = app.update(Message::Backup(BackupPhase::GameScanned {
            syncable: false,
            scan_info: Some(scan_info),
            backup_info: Some(Default::default()),
        }));
        let entry = &app.restore_screen.log.entries[0];
        assert!(!entry.scanned);
        assert!(entry.scan_info.backup.is_none());
        assert!(app.restore_screen.log.filter_duplicates_of.is_none());
        assert!(!app.text_histories.backup_comments.contains_key(&game));
        assert!(app.timed_notification.is_some());
        let last = app.watch.status().last_backup.expect("last automatic backup recorded");
        assert_eq!(last.games, vec![game.clone()]);
        assert_eq!(last.outcome, AutomaticBackupOutcome::New);

        // Updated outcome when updating an existing backup.
        app.timed_notification = None;
        app.operation = Operation::new_backup(Finality::Final, Some(GameSelection::single(game.clone())));
        app.operation_steps_active = 1;
        app.watch.active_backup = Some(ActiveAutomaticBackup {
            requested_games: vec![game.clone()],
            ..Default::default()
        });
        let _ = app.update(Message::Backup(BackupPhase::GameScanned {
            syncable: false,
            scan_info: Some(ScanInfo {
                game_name: game.clone(),
                has_backups: true,
                found_files: HashMap::from([(
                    StrictPath::from("save.dat"),
                    ScannedFile {
                        change: ScanChange::Different,
                        ..Default::default()
                    },
                )]),
                ..Default::default()
            }),
            backup_info: Some(Default::default()),
        }));
        let last = app.watch.status().last_backup.expect("updated outcome recorded");
        assert_eq!(last.games, vec![game.clone()]);
        assert_eq!(last.outcome, AutomaticBackupOutcome::Updated);

        // Unchanged outcome when backup finishes without writing a new backup.
        app.timed_notification = None;
        app.operation = Operation::new_backup(Finality::Final, Some(GameSelection::single(game.clone())));
        app.watch.active_backup = Some(ActiveAutomaticBackup {
            requested_games: vec![game.clone()],
            ..Default::default()
        });
        let _ = app.update(Message::Backup(BackupPhase::Done));
        assert!(app.timed_notification.is_some());
        let last = app.watch.status().last_backup.expect("unchanged outcome recorded");
        assert_eq!(last.games, vec![game.clone()]);
        assert_eq!(last.outcome, AutomaticBackupOutcome::Unchanged);

        // Failed outcome when backup errors occur.
        app.timed_notification = None;
        app.operation = Operation::new_backup(Finality::Final, Some(GameSelection::single(game.clone())));
        app.operation.push_error(Error::SomeEntriesFailed);
        app.watch.active_backup = Some(ActiveAutomaticBackup {
            requested_games: vec![game.clone()],
            ..Default::default()
        });
        let _ = app.update(Message::Backup(BackupPhase::Done));
        assert!(app.timed_notification.is_some());
        let last = app.watch.status().last_backup.expect("failed outcome recorded");
        assert_eq!(last.games, vec![game]);
        assert_eq!(last.outcome, AutomaticBackupOutcome::Failed);
    }

    #[test]
    fn targeted_backup_and_restore_ignore_prior_failed_entries_for_other_games() {
        use crate::scan::{BackupError, BackupInfo, ScannedFile, layout::GameLayout};

        let failed_game = "Failed Game".to_string();
        let healthy_game = "Healthy Game".to_string();

        let make_scan = |game_name: &str| ScanInfo {
            game_name: game_name.to_string(),
            found_files: HashMap::from([(
                StrictPath::from("save.dat"),
                ScannedFile {
                    change: ScanChange::New,
                    ..Default::default()
                },
            )]),
            ..Default::default()
        };

        // Backup: prior failed entry for Failed Game should not mark Healthy Game's automatic backup as failed.
        let mut app = App::default();
        let failed_scan = make_scan(&failed_game);
        let failed_info = BackupInfo::total_failure(&failed_scan, BackupError::Raw("test".into()));
        app.backup_screen.log.update_game(
            failed_scan,
            Some(failed_info.clone()),
            &app.config.backup.sort,
            &app.backup_screen.duplicate_detector,
            &Default::default(),
            None,
            &app.config,
            ScanKind::Backup,
        );

        app.operation = Operation::new_backup(Finality::Final, Some(GameSelection::single(healthy_game.clone())));
        app.operation_steps_active = 1;
        app.watch.active_backup = Some(ActiveAutomaticBackup {
            requested_games: vec![healthy_game.clone()],
            ..Default::default()
        });
        let _ = app.update(Message::Backup(BackupPhase::GameScanned {
            syncable: false,
            scan_info: Some(make_scan(&healthy_game)),
            backup_info: Some(BackupInfo::default()),
        }));
        assert!(app.modals.is_empty());
        let last = app.watch.status().last_backup.expect("automatic backup recorded");
        assert_eq!(last.games, vec![healthy_game.clone()]);
        assert_eq!(last.outcome, AutomaticBackupOutcome::New);

        // Restore: prior failed entry for Failed Game should not trigger an error modal when Healthy Game succeeds.
        let failed_restore_scan = make_scan(&failed_game);
        app.restore_screen.log.update_game(
            failed_restore_scan,
            Some(failed_info),
            &app.config.restore.sort,
            &app.restore_screen.duplicate_detector,
            &Default::default(),
            Some(GameLayout::default()),
            &app.config,
            ScanKind::Restore,
        );
        app.operation = Operation::new_restore(Finality::Final, Some(GameSelection::single(healthy_game.clone())));
        app.operation_steps_active = 1;
        let _ = app.update(Message::Restore(RestorePhase::GameScanned {
            scan_info: Some(make_scan(&healthy_game)),
            backup_info: Some(BackupInfo::default()),
            game_layout: Box::new(GameLayout::default()),
        }));
        assert!(app.modals.is_empty());

        // Restore: a failure during the current operation still shows Modal::Errors.
        let failing_scan = make_scan(&healthy_game);
        let failing_info = BackupInfo::total_failure(&failing_scan, BackupError::Raw("test".into()));
        app.operation = Operation::new_restore(Finality::Final, Some(GameSelection::single(healthy_game)));
        app.operation_steps_active = 1;
        let _ = app.update(Message::Restore(RestorePhase::GameScanned {
            scan_info: Some(failing_scan),
            backup_info: Some(failing_info),
            game_layout: Box::new(GameLayout::default()),
        }));
        assert_eq!(
            app.modals,
            vec![Modal::Errors {
                errors: vec![Error::SomeEntriesFailed],
            }]
        );
    }

    #[test]
    fn automatic_backup_desktop_notification_respects_config_and_formats_outcomes() {
        let mut app = App::default();
        let games = vec!["Game A".to_string(), "Game B".to_string()];

        assert!(!app.config.backup.watch.notifications);
        assert!(
            app.automatic_backup_desktop_notification(AutomaticBackupOutcome::New, &games)
                .is_none()
        );

        let _ = app.update(Message::Config {
            event: config::Event::WatchNotifications(true),
        });
        assert!(app.config.backup.watch.notifications);

        assert_eq!(
            app.automatic_backup_desktop_notification(AutomaticBackupOutcome::New, &games),
            Some(crate::notification::DesktopNotification::new(
                TRANSLATOR.automatic_backup_completed_label(),
                "Game A, Game B",
            ))
        );
        assert_eq!(
            app.automatic_backup_desktop_notification(AutomaticBackupOutcome::Updated, &games),
            Some(crate::notification::DesktopNotification::new(
                TRANSLATOR.automatic_backup_completed_label(),
                "Game A, Game B",
            ))
        );
        assert_eq!(
            app.automatic_backup_desktop_notification(AutomaticBackupOutcome::Unchanged, &games),
            Some(crate::notification::DesktopNotification::new(
                TRANSLATOR.automatic_backup_unchanged_label(),
                "Game A, Game B",
            ))
        );
        assert_eq!(
            app.automatic_backup_desktop_notification(AutomaticBackupOutcome::Failed, &games),
            Some(crate::notification::DesktopNotification::new(
                TRANSLATOR.automatic_backup_failed_label(),
                "Game A, Game B",
            ))
        );
    }

    #[test]
    fn tray_startup_fallback_and_window_lifecycle() {
        let mut app = App {
            tray: Some(tray::Tray::default()),
            ..App::default()
        };

        // Starting in tray with an available tray leaves the window closed.
        let _ = app.update(Message::TrayInitialized {
            startup: true,
            result: tray::InitResult::Ready,
        });
        assert!(app.window.is_closed());

        // A secondary `--tray` activation does not open the window (even with `--custom-game`).
        let _ = app.update(Message::Activate(single_instance::Activation {
            custom_game: Some("My Custom Game".to_string()),
            show_window: false,
        }));
        assert!(app.window.is_closed());
        assert_eq!(app.screen, Screen::CustomGames);
        assert!(app.config.custom_games.iter().any(|x| x.name == "My Custom Game"));

        // If the tray is unavailable on `--tray` startup, fall back to opening the window
        // and drop the temporary tray when `close_to_tray` is disabled.
        let _ = app.update(Message::TrayInitialized {
            startup: true,
            result: tray::InitResult::Unavailable,
        });
        let id = app.window.id().expect("fallback window should open");
        assert!(app.tray.is_none());

        // Resizing remembers window dimensions; closing clears the active window id.
        let size = iced::Size::new(1024.0, 768.0);
        let _ = app.update(Message::WindowResized(size));
        assert_eq!(app.window_size, Some(size));

        let _ = app.update(Message::WindowClosed(id));
        assert!(app.window.is_closed());

        // With `close_to_tray` enabled, reopening from tray keeps the tray active.
        app.config.runtime.close_to_tray = true;
        app.tray = Some(tray::Tray::default());
        let _ = app.update(Message::Tray(tray::Event::Show));
        let reopened = app.window.id().expect("tray Show should reopen window");
        assert!(app.tray.is_some());
        let _ = app.update(Message::WindowClosed(reopened));
        assert!(app.window.is_closed());

        // With `close_to_tray` disabled, reopening from tray removes the temporary tray.
        app.config.runtime.close_to_tray = false;
        let _ = app.update(Message::Activate(single_instance::Activation::default()));
        assert!(!app.window.is_closed());
        assert!(app.tray.is_none());

        // Disabling close-to-tray updates config, drops tray, and queues save.
        app.config.runtime.close_to_tray = true;
        app.tray = Some(tray::Tray::default());
        let _ = app.update(Message::Config {
            event: config::Event::CloseToTray(false),
        });
        assert!(!app.config.runtime.close_to_tray);
        assert!(app.tray.is_none());
        assert!(app.pending_save.contains_key(&SaveKind::Config));
    }

    #[test]
    fn modal_stack_handles_replacement_stacking_and_closing() {
        use std::sync::atomic::Ordering;

        use iced::futures::{FutureExt, StreamExt, channel::mpsc};

        let mut app = App::default();
        app.scroll_offsets
            .insert(ScrollSubject::Modal, scrollable::AbsoluteOffset { x: 0.0, y: 42.0 });

        // Non-stackable modal of the same kind replaces the top modal and resets modal scroll.
        let _ = app.show_modal(Modal::ConfirmBackup { games: None });
        assert_eq!(app.modals, vec![Modal::ConfirmBackup { games: None }]);
        let offset = app.scroll_offsets.get(&ScrollSubject::Modal).copied().unwrap();
        assert_eq!((offset.x, offset.y), (0.0, 0.0));

        let single = Some(GameSelection::single("Alpha".to_string()));
        let _ = app.show_modal(Modal::ConfirmBackup { games: single.clone() });
        assert_eq!(app.modals, vec![Modal::ConfirmBackup { games: single.clone() }]);

        // A different non-stackable modal stacks on top without replacing.
        let _ = app.show_modal(Modal::NoMissingRoots);
        assert_eq!(
            app.modals,
            vec![Modal::ConfirmBackup { games: single.clone() }, Modal::NoMissingRoots],
        );

        // Stackable Error and Errors modals stack back-to-back instead of replacing.
        let _ = app.show_modal(Modal::Error {
            variant: Error::NoSaveDataFound,
        });
        let _ = app.show_modal(Modal::Error {
            variant: Error::SomeEntriesFailed,
        });
        let _ = app.show_modal(Modal::Errors {
            errors: vec![Error::NoSaveDataFound],
        });
        let _ = app.show_modal(Modal::Errors {
            errors: vec![Error::CloudConflict],
        });
        assert_eq!(app.modals.len(), 6);

        // `close_specific_modal` removes all matching modals regardless of stack position.
        let _ = app.close_specific_modal(modal::Kind::Error);
        assert_eq!(
            app.modals,
            vec![
                Modal::ConfirmBackup { games: single.clone() },
                Modal::NoMissingRoots,
                Modal::Errors {
                    errors: vec![Error::NoSaveDataFound],
                },
                Modal::Errors {
                    errors: vec![Error::CloudConflict],
                },
            ],
        );
        let _ = app.close_specific_modal(modal::Kind::NoMissingRoots);
        assert_eq!(app.modals.len(), 3);

        // `close_modal` pops the top modal, resets scroll offset, and is a no-op when empty.
        app.scroll_offsets
            .insert(ScrollSubject::Modal, scrollable::AbsoluteOffset { x: 0.0, y: 15.0 });
        let _ = app.update(Message::CloseModal);
        assert_eq!(
            app.modals,
            vec![
                Modal::ConfirmBackup { games: single },
                Modal::Errors {
                    errors: vec![Error::NoSaveDataFound],
                },
            ],
        );
        let offset = app.scroll_offsets.get(&ScrollSubject::Modal).copied().unwrap();
        assert_eq!((offset.x, offset.y), (0.0, 0.0));
        let _ = app.close_modal();
        let _ = app.close_modal();
        assert!(app.modals.is_empty());
        let _ = app.close_modal();
        assert!(app.modals.is_empty());

        // Closing an idle cloud modal does not cancel operations.
        let (sender, mut receiver) = mpsc::channel(4);
        let _ = app.update(Message::RcloneMonitor(rclone_monitor::Event::Ready(sender)));
        app.operation = Operation::new_cloud(SyncDirection::Upload, Finality::Preview);
        let _ = app.show_modal(Modal::ConfirmCloudSync {
            local: "/local".to_string(),
            cloud: "remote".to_string(),
            direction: SyncDirection::Upload,
            changes: vec![],
            page: 0,
            state: CloudModalState::Previewed,
        });
        let _ = app.close_modal();
        assert!(!app.operation_should_cancel.load(Ordering::Relaxed));
        assert!(receiver.next().now_or_never().is_none());

        // Closing an active cloud modal cancels the operation and notifies the monitor.
        let _ = app.show_modal(Modal::ConfirmCloudSync {
            local: "/local".to_string(),
            cloud: "remote".to_string(),
            direction: SyncDirection::Upload,
            changes: vec![],
            page: 0,
            state: CloudModalState::Previewing,
        });
        let _ = app.close_modal();
        assert!(app.modals.is_empty());
        assert!(app.operation_should_cancel.load(Ordering::Relaxed));
        assert!(matches!(app.operation, Operation::Cloud { cancelling: true, .. }));
        assert!(matches!(
            receiver.next().now_or_never(),
            Some(Some(rclone_monitor::Input::Cancel(0))),
        ));
    }

    #[test]
    fn insert_placeholder_inserts_at_cursor_clamps_and_falls_back_to_end() {
        let mut app = App::default();
        let _ = app.update(Message::Config {
            event: config::Event::CustomGame(EditAction::Add),
        });
        let _ = app.update(Message::Config {
            event: config::Event::CustomGameFile(0, EditAction::Add),
        });
        let _ = app.update(Message::Config {
            event: config::Event::CustomGameFile(0, EditAction::Change(0, "dir/save.dat".to_string())),
        });
        app.pending_save.clear();

        let subject = UndoSubject::CustomGameFile(0, 0);

        // Without an active cursor, falls back to appending at the end.
        let _ = app.update(Message::InsertPlaceholder {
            subject: subject.clone(),
            placeholder: "/<game>".to_string(),
        });
        assert_eq!(app.config.custom_games[0].files[0], "dir/save.dat/<game>");
        assert_eq!(
            app.text_histories.custom_games[0].files[0].current(),
            "dir/save.dat/<game>"
        );
        assert_eq!(app.active_text_input, Some((subject.clone(), 19)));
        assert!(app.pending_save.contains_key(&SaveKind::Config));

        // With a tracked cursor for the same subject, inserts at that position.
        let _ = app.update(Message::TextInputCursorChanged {
            subject: subject.clone(),
            position: 4,
        });
        let _ = app.update(Message::InsertPlaceholder {
            subject: subject.clone(),
            placeholder: "<base>/".to_string(),
        });
        assert_eq!(app.config.custom_games[0].files[0], "dir/<base>/save.dat/<game>");
        assert_eq!(
            app.text_histories.custom_games[0].files[0].current(),
            "dir/<base>/save.dat/<game>",
        );
        assert_eq!(app.active_text_input, Some((subject.clone(), 11)));

        // Out-of-range cursor position is clamped to the end of the current value.
        let _ = app.update(Message::TextInputCursorChanged {
            subject: subject.clone(),
            position: 999,
        });
        let _ = app.update(Message::InsertPlaceholder {
            subject: subject.clone(),
            placeholder: ".bak".to_string(),
        });
        assert_eq!(app.config.custom_games[0].files[0], "dir/<base>/save.dat/<game>.bak");
        assert_eq!(app.active_text_input, Some((subject.clone(), 30)));

        // Cursor tracked on a different subject does not affect insertion; falls back to end.
        let _ = app.update(Message::TextInputCursorChanged {
            subject: UndoSubject::BackupTarget,
            position: 0,
        });
        let _ = app.update(Message::InsertPlaceholder {
            subject: subject.clone(),
            placeholder: "!".to_string(),
        });
        assert_eq!(app.config.custom_games[0].files[0], "dir/<base>/save.dat/<game>.bak!");
        assert_eq!(app.active_text_input, Some((subject, 31)));

        // Non-custom-game-file subjects and out-of-bounds indices are ignored.
        app.pending_save.clear();
        let _ = app.update(Message::InsertPlaceholder {
            subject: UndoSubject::BackupTarget,
            placeholder: "<root>".to_string(),
        });
        let _ = app.update(Message::InsertPlaceholder {
            subject: UndoSubject::CustomGameFile(0, 5),
            placeholder: "<root>".to_string(),
        });
        let _ = app.update(Message::InsertPlaceholder {
            subject: UndoSubject::CustomGameFile(3, 0),
            placeholder: "<root>".to_string(),
        });
        assert!(!app.pending_save.contains_key(&SaveKind::Config));
        assert_eq!(app.config.custom_games[0].files[0], "dir/<base>/save.dat/<game>.bak!");
    }

    #[test]
    fn convert_to_placeholder_rewrites_path_supports_undo_and_ignores_invalid() {
        use crate::gui::undoable::Action;

        let base = crate::path::CommonPath::Data
            .get()
            .or_else(|| crate::path::CommonPath::Home.get())
            .expect("host should have data or home directory");
        let original = format!("{}/MyGame/save.dat", base.trim_end_matches(['/', '\\']));
        let expected = placeholder::from_path(&original).expect("host path should convert to a placeholder");

        let mut app = App::default();
        let _ = app.update(Message::Config {
            event: config::Event::CustomGame(EditAction::Add),
        });
        let _ = app.update(Message::Config {
            event: config::Event::CustomGameFile(0, EditAction::Add),
        });
        let _ = app.update(Message::Config {
            event: config::Event::CustomGameFile(0, EditAction::Change(0, original.clone())),
        });
        app.pending_save.clear();
        app.watch.index_dirty = false;

        let subject = UndoSubject::CustomGameFile(0, 0);
        let _ = app.update(Message::ConvertToPlaceholder {
            subject: subject.clone(),
        });
        assert_eq!(app.config.custom_games[0].files[0], expected);
        assert_eq!(app.text_histories.custom_games[0].files[0].current(), expected);
        assert!(app.pending_save.contains_key(&SaveKind::Config));
        assert!(app.watch.index_dirty);

        // Undo restores the original absolute path.
        let _ = app.update(Message::UndoRedo(Action::Undo, subject));
        assert_eq!(app.config.custom_games[0].files[0], original);

        // Non-matching path, non-CustomGameFile subject, and out-of-bounds indices are no-ops.
        let _ = app.update(Message::Config {
            event: config::Event::CustomGameFile(0, EditAction::Change(0, "/nonexistent-root/save.dat".to_string())),
        });
        app.pending_save.clear();
        for msg in [
            Message::ConvertToPlaceholder {
                subject: UndoSubject::CustomGameFile(0, 0),
            },
            Message::ConvertToPlaceholder {
                subject: UndoSubject::BackupTarget,
            },
            Message::ConvertToPlaceholder {
                subject: UndoSubject::CustomGameFile(0, 5),
            },
            Message::ConvertToPlaceholder {
                subject: UndoSubject::CustomGameFile(3, 0),
            },
        ] {
            let _ = app.update(msg);
        }
        assert!(!app.pending_save.contains_key(&SaveKind::Config));
        assert_eq!(app.config.custom_games[0].files[0], "/nonexistent-root/save.dat");
    }

    #[test]
    fn config_events_keep_config_and_text_histories_aligned() {
        use crate::resource::manifest::Store;

        let mut app = App::default();

        // Roots: Add, Change, RootStore, RootLutrisDatabase, Move, Remove.
        for event in [
            config::Event::Root(EditAction::Add),
            config::Event::Root(EditAction::Add),
            config::Event::Root(EditAction::Change(0, "/roots/a".to_string())),
            config::Event::Root(EditAction::Change(1, "/roots/b".to_string())),
            config::Event::RootStore(0, Store::Lutris),
            config::Event::RootLutrisDatabase(0, "/lutris/pga.db".to_string()),
        ] {
            let _ = app.update(Message::Config { event });
        }
        assert!(app.watch.index_dirty);
        assert!(app.pending_save.contains_key(&SaveKind::Config));
        assert_eq!(app.config.roots.len(), 2);
        assert_eq!(app.text_histories.roots.len(), 2);
        assert_eq!(
            app.config.roots[0].lutris_database().map(|p| p.raw()),
            Some("/lutris/pga.db")
        );
        assert_eq!(app.text_histories.roots[0].lutris_database.current(), "/lutris/pga.db");

        let _ = app.update(Message::Config {
            event: config::Event::Root(EditAction::move_down(0)),
        });
        assert_eq!(app.config.roots[0].path().raw(), "/roots/b");
        assert_eq!(app.text_histories.roots[0].path.current(), "/roots/b");
        assert_eq!(app.config.roots[1].path().raw(), "/roots/a");
        assert_eq!(app.text_histories.roots[1].path.current(), "/roots/a");
        assert_eq!(
            app.config.roots[1].lutris_database().map(|p| p.raw()),
            Some("/lutris/pga.db")
        );
        assert_eq!(app.text_histories.roots[1].lutris_database.current(), "/lutris/pga.db");

        let _ = app.update(Message::Config {
            event: config::Event::RootLutrisDatabase(1, "".to_string()),
        });
        assert_eq!(app.config.roots[1].lutris_database(), None);
        assert_eq!(app.text_histories.roots[1].lutris_database.current(), "");

        let _ = app.update(Message::Config {
            event: config::Event::Root(EditAction::Remove(0)),
        });
        assert_eq!(app.config.roots.len(), 1);
        assert_eq!(app.text_histories.roots.len(), 1);
        assert_eq!(app.config.roots[0].path().raw(), "/roots/a");
        assert_eq!(app.text_histories.roots[0].path.current(), "/roots/a");

        // Redirects: Add, Change (Source & Target), Move, Remove.
        for event in [
            config::Event::Redirect(EditAction::Add, None),
            config::Event::Redirect(EditAction::Add, None),
            config::Event::Redirect(
                EditAction::Change(0, "/src0".to_string()),
                Some(RedirectEditActionField::Source),
            ),
            config::Event::Redirect(
                EditAction::Change(0, "/dst0".to_string()),
                Some(RedirectEditActionField::Target),
            ),
            config::Event::Redirect(
                EditAction::Change(1, "/src1".to_string()),
                Some(RedirectEditActionField::Source),
            ),
            config::Event::Redirect(
                EditAction::Change(1, "/dst1".to_string()),
                Some(RedirectEditActionField::Target),
            ),
            config::Event::Redirect(EditAction::move_up(1), None),
        ] {
            let _ = app.update(Message::Config { event });
        }
        assert_eq!(app.config.redirects.len(), 2);
        assert_eq!(app.text_histories.redirects.len(), 2);
        assert_eq!(app.config.redirects[0].source.raw(), "/src1");
        assert_eq!(app.config.redirects[0].target.raw(), "/dst1");
        assert_eq!(app.text_histories.redirects[0].source.current(), "/src1");
        assert_eq!(app.text_histories.redirects[0].target.current(), "/dst1");

        let _ = app.update(Message::Config {
            event: config::Event::Redirect(EditAction::Remove(0), None),
        });
        assert_eq!(app.config.redirects.len(), 1);
        assert_eq!(app.text_histories.redirects.len(), 1);
        assert_eq!(app.config.redirects[0].source.raw(), "/src0");
        assert_eq!(app.config.redirects[0].target.raw(), "/dst0");
        assert_eq!(app.text_histories.redirects[0].source.current(), "/src0");
        assert_eq!(app.text_histories.redirects[0].target.current(), "/dst0");

        // Custom games: Add, Change, nested files, Move, SortCustomGames, Remove.
        for (i, (name, file)) in [("Zelda", "z.sav"), ("Alpha", "a.sav"), ("Middle", "m.sav")]
            .into_iter()
            .enumerate()
        {
            let _ = app.update(Message::Config {
                event: config::Event::CustomGame(EditAction::Add),
            });
            let _ = app.update(Message::Config {
                event: config::Event::CustomGame(EditAction::Change(i, name.to_string())),
            });
            let _ = app.update(Message::Config {
                event: config::Event::CustomGameFile(i, EditAction::Add),
            });
            let _ = app.update(Message::Config {
                event: config::Event::CustomGameFile(i, EditAction::Change(0, file.to_string())),
            });
        }

        let _ = app.update(Message::Config {
            event: config::Event::CustomGame(EditAction::move_down(0)),
        });
        fn names(app: &App) -> Vec<&str> {
            app.config.custom_games.iter().map(|g| g.name.as_str()).collect()
        }
        let history_names = |app: &App| -> Vec<String> {
            app.text_histories
                .custom_games
                .iter()
                .map(|h| h.name.current())
                .collect()
        };
        let history_files = |app: &App| -> Vec<String> {
            app.text_histories
                .custom_games
                .iter()
                .map(|h| h.files[0].current())
                .collect()
        };
        assert_eq!(names(&app), vec!["Alpha", "Zelda", "Middle"]);
        assert_eq!(history_names(&app), vec!["Alpha", "Zelda", "Middle"]);
        assert_eq!(history_files(&app), vec!["a.sav", "z.sav", "m.sav"]);

        let _ = app.update(Message::Config {
            event: config::Event::SortCustomGames,
        });
        assert_eq!(names(&app), vec!["Alpha", "Middle", "Zelda"]);
        assert_eq!(history_names(&app), vec!["Alpha", "Middle", "Zelda"]);
        assert_eq!(history_files(&app), vec!["a.sav", "m.sav", "z.sav"]);

        let _ = app.update(Message::Config {
            event: config::Event::CustomGame(EditAction::Remove(1)),
        });
        assert_eq!(names(&app), vec!["Alpha", "Zelda"]);
        assert_eq!(history_names(&app), vec!["Alpha", "Zelda"]);
        assert_eq!(history_files(&app), vec!["a.sav", "z.sav"]);
    }

    #[test]
    fn picking_a_custom_game_file_preserves_literal_names_and_undoes_to_the_typed_glob() {
        use crate::gui::undoable::Action;

        let mut app = App::default();
        for event in [
            config::Event::CustomGame(EditAction::Add),
            config::Event::CustomGame(EditAction::Add),
            config::Event::CustomGameFile(1, EditAction::Add),
            config::Event::CustomGameFile(1, EditAction::Add),
            config::Event::CustomGameFile(1, EditAction::Add),
            config::Event::CustomGameFile(1, EditAction::Change(2, "saves/*.ini".into())),
        ] {
            let _ = app.update(Message::Config { event });
        }
        app.pending_save.clear();

        let subject = BrowseFileSubject::CustomGameFile(1, 2);
        let _ = app.update(Message::browsed_file(subject.clone(), None));
        assert_eq!("saves/*.ini", app.config.custom_games[1].files[2]);
        assert!(!app.pending_save.contains_key(&SaveKind::Config));

        let path = "saves/client [1].ini";
        let _ = app.update(Message::browsed_file(subject, Some(path.into())));
        let selected = &app.config.custom_games[1].files[2];
        assert_eq!("saves/client [[]1[]].ini", selected);
        assert_eq!(path, StrictPath::new(selected).unescaped_glob().raw());
        assert_eq!(selected, &app.text_histories.custom_games[1].files[2].current());
        assert!(app.pending_save.contains_key(&SaveKind::Config));

        let _ = app.update(Message::UndoRedo(Action::Undo, UndoSubject::CustomGameFile(1, 2)));
        assert_eq!("saves/*.ini", app.config.custom_games[1].files[2]);
    }

    #[test]
    fn undo_redo_handles_lutris_database_modal_fields_and_custom_game_executable() {
        use crate::{gui::undoable::Action, resource::manifest::Store};

        let mut app = App::default();

        // RootLutrisDatabase: undo to empty resets `database` to `None`; redo restores `Some(...)`.
        for event in [
            config::Event::Root(EditAction::Add),
            config::Event::RootStore(0, Store::Lutris),
            config::Event::RootLutrisDatabase(0, "/db/pga1.db".to_string()),
            config::Event::RootLutrisDatabase(0, "/db/pga2.db".to_string()),
        ] {
            let _ = app.update(Message::Config { event });
        }
        app.pending_save.clear();

        let _ = app.update(Message::UndoRedo(Action::Undo, UndoSubject::RootLutrisDatabase(0)));
        assert_eq!(
            app.config.roots[0].lutris_database().map(|p| p.raw()),
            Some("/db/pga1.db")
        );
        assert!(app.pending_save.contains_key(&SaveKind::Config));

        let _ = app.update(Message::UndoRedo(Action::Undo, UndoSubject::RootLutrisDatabase(0)));
        assert_eq!(app.config.roots[0].lutris_database(), None);
        assert_eq!(app.text_histories.roots[0].lutris_database.current(), "");

        let _ = app.update(Message::UndoRedo(Action::Redo, UndoSubject::RootLutrisDatabase(0)));
        assert_eq!(
            app.config.roots[0].lutris_database().map(|p| p.raw()),
            Some("/db/pga1.db")
        );

        // ModalField: undo/redo updates modal histories without scheduling a config save.
        app.pending_save.clear();
        for field in [
            ModalField::Url("https://one.example".to_string()),
            ModalField::Url("https://two.example".to_string()),
            ModalField::Host("host-1".to_string()),
            ModalField::Host("host-2".to_string()),
            ModalField::Port("21".to_string()),
            ModalField::Port("2121".to_string()),
            ModalField::Username("user-1".to_string()),
            ModalField::Username("user-2".to_string()),
            ModalField::Password("pass-1".to_string()),
            ModalField::Password("pass-2".to_string()),
        ] {
            let _ = app.update(Message::EditedModalField(field));
        }
        for kind in [
            ModalInputKind::Url,
            ModalInputKind::Host,
            ModalInputKind::Port,
            ModalInputKind::Username,
            ModalInputKind::Password,
        ] {
            let _ = app.update(Message::UndoRedo(Action::Undo, UndoSubject::ModalField(kind)));
        }
        assert_eq!(app.text_histories.modal.url.current(), "https://one.example");
        assert_eq!(app.text_histories.modal.host.current(), "host-1");
        assert_eq!(app.text_histories.modal.port.current(), "21");
        assert_eq!(app.text_histories.modal.username.current(), "user-1");
        assert_eq!(app.text_histories.modal.password.current(), "pass-1");
        assert!(!app.pending_save.contains_key(&SaveKind::Config));

        for kind in [
            ModalInputKind::Url,
            ModalInputKind::Host,
            ModalInputKind::Port,
            ModalInputKind::Username,
            ModalInputKind::Password,
        ] {
            let _ = app.update(Message::UndoRedo(Action::Redo, UndoSubject::ModalField(kind)));
        }
        assert_eq!(app.text_histories.modal.url.current(), "https://two.example");
        assert_eq!(app.text_histories.modal.host.current(), "host-2");
        assert_eq!(app.text_histories.modal.port.current(), "2121");
        assert_eq!(app.text_histories.modal.username.current(), "user-2");
        assert_eq!(app.text_histories.modal.password.current(), "pass-2");
        assert!(!app.pending_save.contains_key(&SaveKind::Config));

        // CustomGameExecutable: undo/redo updates config + history and invalidates watch index.
        for event in [
            config::Event::CustomGame(EditAction::Add),
            config::Event::CustomGameExecutable(0, EditAction::Add),
            config::Event::CustomGameExecutable(0, EditAction::Change(0, "bin/game1.exe".to_string())),
            config::Event::CustomGameExecutable(0, EditAction::Change(0, "bin/game2.exe".to_string())),
        ] {
            let _ = app.update(Message::Config { event });
        }
        app.watch.index_dirty = false;
        app.pending_save.clear();

        let _ = app.update(Message::UndoRedo(Action::Undo, UndoSubject::CustomGameExecutable(0, 0)));
        assert_eq!(app.config.custom_games[0].executables[0], "bin/game1.exe");
        assert_eq!(
            app.text_histories.custom_games[0].executables[0].current(),
            "bin/game1.exe"
        );
        assert!(app.watch.index_dirty);
        assert!(app.pending_save.contains_key(&SaveKind::Config));

        app.watch.index_dirty = false;
        let _ = app.update(Message::UndoRedo(Action::Redo, UndoSubject::CustomGameExecutable(0, 0)));
        assert_eq!(app.config.custom_games[0].executables[0], "bin/game2.exe");
        assert!(app.watch.index_dirty);
    }

    #[test]
    fn custom_game_helpers_create_alias_and_open_respecting_filter() {
        use crate::resource::manifest;

        let mut manifest = LoadedManifest::default();
        manifest.extended.0.insert(
            "Chrono".to_string(),
            manifest::Game {
                alias: Some("Chrono Alias".to_string()),
                files: BTreeMap::from([("<base>/save.dat".to_string(), Default::default())]),
                registry: BTreeMap::from([("HKEY_CURRENT_USER/Software/Chrono".to_string(), Default::default())]),
                install_dir: BTreeMap::from([
                    ("Chrono".to_string(), Default::default()),
                    ("ChronoAlt".to_string(), Default::default()),
                ]),
                launch: BTreeMap::from([("<base>/chrono.exe".to_string(), vec![])]),
                ..Default::default()
            },
        );

        // `make_custom_game` copies manifest fields (filtering redundant install_dir) or creates empty entry.
        let from_manifest = App::make_custom_game("Chrono".to_string(), &manifest);
        assert_eq!(
            from_manifest,
            CustomGame {
                name: "Chrono".to_string(),
                ignore: false,
                integration: config::Integration::Override,
                alias: Some("Chrono Alias".to_string()),
                prefer_alias: false,
                files: vec!["<base>/save.dat".to_string()],
                registry: vec!["HKEY_CURRENT_USER/Software/Chrono".to_string()],
                install_dir: vec!["ChronoAlt".to_string()],
                wine_prefix: vec![],
                executables: vec!["<base>/chrono.exe".to_string()],
                retention: None,
                expanded: true,
            },
        );
        let unknown = App::make_custom_game("Unknown".to_string(), &manifest);
        assert_eq!(
            unknown,
            CustomGame {
                name: "Unknown".to_string(),
                expanded: true,
                ..Default::default()
            },
        );

        // `customize_game_as_alias` adds a prefer_alias entry, invalidates watch, queues save, and switches screen.
        let mut app = App {
            manifest: AsyncResource {
                value: manifest,
                ..Default::default()
            },
            ..App::default()
        };
        let _ = app.update(Message::GameAction {
            action: GameAction::MakeAlias,
            game: "Chrono".to_string(),
        });
        assert_eq!(app.screen, Screen::CustomGames);
        assert_eq!(app.config.custom_games.len(), 1);
        assert_eq!(app.text_histories.custom_games.len(), 1);
        assert_eq!(app.config.custom_games[0].name, "");
        assert_eq!(app.config.custom_games[0].alias.as_deref(), Some("Chrono"));
        assert!(app.config.custom_games[0].prefer_alias);
        assert!(app.config.custom_games[0].expanded);
        assert_eq!(app.text_histories.custom_games[0].alias.current(), "Chrono");
        assert!(app.watch.index_dirty);
        assert!(app.pending_save.contains_key(&SaveKind::Config));
        let offset = app.scroll_offsets.get(&ScrollSubject::CustomGames).copied().unwrap();
        assert_eq!((offset.x, offset.y), (0.0, f32::MAX));

        // `open_custom_game` expands an existing collapsed game and resets filter only when hidden.
        let existing = CustomGame {
            name: "Existing".to_string(),
            expanded: false,
            ..Default::default()
        };
        app.text_histories.add_custom_game(&existing);
        app.config.custom_games.push(existing);
        app.screen = Screen::Backup;
        app.custom_games_screen.filter.enabled = true;
        app.custom_games_screen.filter.name = "zzzz".to_string();
        app.text_histories.custom_games_search_game_name.push("zzzz");
        app.watch.index_dirty = false;
        app.pending_save.clear();

        let _ = app.open_custom_game("Existing".to_string());
        assert_eq!(app.screen, Screen::CustomGames);
        assert_eq!(app.config.custom_games.len(), 2);
        assert!(app.config.custom_games[1].expanded);
        assert_eq!(app.custom_games_screen.filter.name, "");
        assert_eq!(app.text_histories.custom_games_search_game_name.current(), "");
        assert!(!app.watch.index_dirty);
        assert!(!app.pending_save.contains_key(&SaveKind::Config));

        // When the filter already matches the existing game, it is left intact.
        app.config.custom_games[1].expanded = false;
        app.custom_games_screen.filter.name = "exist".to_string();
        app.text_histories.custom_games_search_game_name.push("exist");
        let _ = app.open_custom_game("Existing".to_string());
        assert!(app.config.custom_games[1].expanded);
        assert_eq!(app.custom_games_screen.filter.name, "exist");

        // Opening a non-existent game creates it from manifest, resets hiding filter, invalidates watch, and queues save.
        let _ = app.open_custom_game("Chrono".to_string());
        assert_eq!(app.config.custom_games.len(), 3);
        assert_eq!(app.text_histories.custom_games.len(), 3);
        assert_eq!(app.config.custom_games[2].name, "Chrono");
        assert_eq!(app.config.custom_games[2].files, vec!["<base>/save.dat".to_string()]);
        assert!(app.config.custom_games[2].expanded);
        assert_eq!(app.custom_games_screen.filter.name, "");
        assert_eq!(app.text_histories.custom_games_search_game_name.current(), "");
        assert!(app.watch.index_dirty);
        assert!(app.pending_save.contains_key(&SaveKind::Config));
    }

    #[test]
    fn select_and_deselect_all_games_respect_active_filters() {
        for scan_kind in [ScanKind::Backup, ScanKind::Restore] {
            let mut app = App {
                screen: match scan_kind {
                    ScanKind::Backup => Screen::Backup,
                    ScanKind::Restore => Screen::Restore,
                },
                ..Default::default()
            };

            let log = match scan_kind {
                ScanKind::Backup => &mut app.backup_screen.log,
                ScanKind::Restore => &mut app.restore_screen.log,
            };
            for name in ["Alpha One", "Alpha Two", "Beta Three"] {
                let path = format!("{name}.sav");
                let scan_info = ScanInfo {
                    game_name: name.to_string(),
                    found_files: HashMap::from([(
                        StrictPath::from(path.as_str()),
                        ScannedFile {
                            original_path: (scan_kind == ScanKind::Restore).then(|| StrictPath::from(path.as_str())),
                            change: ScanChange::New,
                            ..Default::default()
                        },
                    )]),
                    backup: (scan_kind == ScanKind::Restore)
                        .then(|| crate::scan::layout::Backup::Full(Default::default())),
                    has_backups: scan_kind == ScanKind::Restore,
                    ..Default::default()
                };
                log.entries.push(GameListEntry {
                    scan_info,
                    scanned: true,
                    ..Default::default()
                });
            }
            log.search.show = true;
            log.search.game_name = "alpha".to_string();

            let _ = app.update(Message::DeselectAllGames);
            assert!(!app.config.is_game_enabled_for_operation("Alpha One", scan_kind));
            assert!(!app.config.is_game_enabled_for_operation("Alpha Two", scan_kind));
            assert!(app.config.is_game_enabled_for_operation("Beta Three", scan_kind));
            assert!(app.watch.index_dirty);
            assert!(app.pending_save.contains_key(&SaveKind::Config));

            match scan_kind {
                ScanKind::Backup => app.config.disable_game_for_backup("Beta Three"),
                ScanKind::Restore => app.config.disable_game_for_restore("Beta Three"),
            }
            let _ = app.update(Message::SelectAllGames);
            assert!(app.config.is_game_enabled_for_operation("Alpha One", scan_kind));
            assert!(app.config.is_game_enabled_for_operation("Alpha Two", scan_kind));
            assert!(!app.config.is_game_enabled_for_operation("Beta Three", scan_kind));
        }

        // CustomGames screen also respects its active filter.
        let mut app = App {
            screen: Screen::CustomGames,
            ..Default::default()
        };
        app.config.custom_games = vec![
            CustomGame {
                name: "Alpha One".to_string(),
                ignore: false,
                ..Default::default()
            },
            CustomGame {
                name: "Alpha Two".to_string(),
                ignore: false,
                ..Default::default()
            },
            CustomGame {
                name: "Beta Three".to_string(),
                ignore: false,
                ..Default::default()
            },
        ];
        app.custom_games_screen.filter.enabled = true;
        app.custom_games_screen.filter.name = "alpha".to_string();

        let _ = app.update(Message::DeselectAllGames);
        assert!(!app.config.is_custom_game_enabled(0));
        assert!(!app.config.is_custom_game_enabled(1));
        assert!(app.config.is_custom_game_enabled(2));

        app.config.disable_custom_game(2);
        let _ = app.update(Message::SelectAllGames);
        assert!(app.config.is_custom_game_enabled(0));
        assert!(app.config.is_custom_game_enabled(1));
        assert!(!app.config.is_custom_game_enabled(2));
    }

    #[test]
    fn app_release_checked_deduplicates_seen_versions_and_handles_errors() {
        let mut app = App::default();
        let current = semver::Version::parse(*crate::prelude::VERSION).unwrap();

        let same = crate::metadata::Release {
            version: current.clone(),
            url: "https://example.com/same".to_string(),
        };
        let newer1 = crate::metadata::Release {
            version: semver::Version::new(current.major, current.minor, current.patch + 1),
            url: "https://example.com/1".to_string(),
        };
        let newer2 = crate::metadata::Release {
            version: semver::Version::new(current.major, current.minor, current.patch + 2),
            url: "https://example.com/2".to_string(),
        };

        // Current version updates cache without showing an update modal.
        let _ = app.update(Message::AppReleaseChecked(Ok(same)));
        assert_eq!(app.cache.release.latest, Some(current));
        assert!(app.modals.is_empty());
        assert!(app.pending_save.contains_key(&SaveKind::Cache));

        // First time seeing a newer version shows the AppUpdate modal.
        app.pending_save.clear();
        let _ = app.update(Message::AppReleaseChecked(Ok(newer1.clone())));
        assert_eq!(app.cache.release.latest, Some(newer1.version.clone()));
        assert_eq!(
            app.modals,
            vec![Modal::AppUpdate {
                release: newer1.clone()
            }]
        );
        assert!(app.pending_save.contains_key(&SaveKind::Cache));

        // Seeing the exact same newer version again does not re-open the modal.
        let _ = app.close_modal();
        let _ = app.update(Message::AppReleaseChecked(Ok(newer1.clone())));
        assert!(app.modals.is_empty());
        assert_eq!(app.cache.release.latest, Some(newer1.version));

        // Seeing an even newer unseen version opens the modal again.
        let _ = app.update(Message::AppReleaseChecked(Ok(newer2.clone())));
        assert_eq!(app.cache.release.latest, Some(newer2.version.clone()));
        assert_eq!(
            app.modals,
            vec![Modal::AppUpdate {
                release: newer2.clone()
            }]
        );

        // Check failures still queue cache save and leave previously recorded version untouched.
        let _ = app.close_modal();
        app.pending_save.clear();
        let _ = app.update(Message::AppReleaseChecked(Err("network failure".to_string())));
        assert!(app.modals.is_empty());
        assert_eq!(app.cache.release.latest, Some(newer2.version));
        assert!(app.pending_save.contains_key(&SaveKind::Cache));
    }

    #[test]
    fn confirm_add_missing_roots_appends_new_and_merges_lutris_roots() {
        use crate::resource::manifest::Store;

        let temporary = tempfile::tempdir().unwrap();
        let lutris_path = StrictPath::from(temporary.path().join("lutris"));
        let lutris_db = StrictPath::from(temporary.path().join("lutris").join("pga.db"));
        let steam_path = StrictPath::from(temporary.path().join("steam"));

        let mut app = App::default();
        app.config.roots = vec![Root::Lutris(config::root::Lutris {
            path: lutris_path.clone(),
            database: None,
        })];
        app.text_histories = TextHistories::new(&app.config);

        let missing = vec![
            Root::Lutris(config::root::Lutris {
                path: lutris_path,
                database: Some(lutris_db.clone()),
            }),
            Root::new(steam_path.clone(), Store::Steam),
        ];
        app.modals = vec![Modal::NoMissingRoots, Modal::ConfirmAddMissingRoots(missing.clone())];
        app.watch.index_dirty = false;
        app.pending_save.clear();

        let _ = app.update(Message::ConfirmAddMissingRoots(missing));

        assert_eq!(app.config.roots.len(), 2);
        assert_eq!(app.text_histories.roots.len(), 2);
        assert_eq!(app.config.roots[0].lutris_database(), Some(&lutris_db));
        assert_eq!(
            app.text_histories.roots[0].lutris_database.current(),
            lutris_db.render()
        );
        assert_eq!(app.config.roots[1], Root::new(steam_path.clone(), Store::Steam));
        assert_eq!(app.text_histories.roots[1].path.current(), steam_path.render());
        assert_eq!(app.text_histories.roots[1].lutris_database.current(), "");
        assert!(app.watch.index_dirty);
        assert!(app.pending_save.contains_key(&SaveKind::Config));
        assert_eq!(app.modals, vec![Modal::NoMissingRoots]);
    }

    #[test]
    fn watch_state_and_handle_watch_gate_stale_revisions() {
        let mut watch = WatchState::new(&config::Watch::default());
        assert!(watch.needs_index_build());
        assert!(!watch.status().index_built);

        watch.index = Some(Arc::new(watch::Index::default()));
        assert!(!watch.needs_index_build());
        assert!(watch.status().index_built);

        watch.invalidate_index();
        assert!(watch.needs_index_build());

        let rev0 = watch.monitor.revision();
        watch
            .monitor
            .observe(BTreeSet::from(["Game".to_string()]), Instant::now());
        assert_eq!(watch.status().running_games, vec!["Game".to_string()]);

        watch.set_enabled(false);
        assert_eq!(watch.monitor.revision(), rev0.wrapping_add(1));
        assert!(watch.index.is_none());
        assert!(!watch.index_dirty);
        assert!(watch.status().running_games.is_empty());

        watch.set_enabled(true);
        assert_eq!(watch.monitor.revision(), rev0.wrapping_add(2));
        assert!(watch.index_dirty);
        assert!(watch.needs_index_build());

        let mut app = App::default();

        // RefreshIndex marks index dirty; Tick and IndexBuilt while disabled are ignored.
        let _ = app.update(Message::Watch(WatchEvent::RefreshIndex));
        assert!(app.watch.index_dirty);
        let _ = app.update(Message::Watch(WatchEvent::Tick));
        assert!(!app.watch.scanning);
        app.watch.scanning = true;
        let _ = app.update(Message::Watch(WatchEvent::IndexBuilt {
            generation: app.watch.index_generation,
            index: Arc::new(watch::Index::default()),
        }));
        assert!(!app.watch.scanning);
        assert!(app.watch.index.is_none());

        // Enable automatic backups and verify IndexBuilt generation gating.
        let _ = app.update(Message::Config {
            event: config::Event::WatchEnabled(true),
        });
        let rev1 = app.watch.monitor.revision();
        let gen1 = app.watch.index_generation;
        assert!(app.watch.needs_index_build());

        // Mid-build invalidation bumps index_generation so the in-flight build is ignored
        // and `index_dirty` remains true for a fresh rebuild.
        app.watch.scanning = true;
        let _ = app.update(Message::Watch(WatchEvent::RefreshIndex));
        assert_ne!(app.watch.index_generation, gen1);
        let gen2 = app.watch.index_generation;
        let _ = app.update(Message::Watch(WatchEvent::IndexBuilt {
            generation: gen1,
            index: Arc::new(watch::Index::default()),
        }));
        assert!(!app.watch.scanning);
        assert!(app.watch.index.is_none());
        assert!(app.watch.index_dirty);

        // Matching generation installs the index and clears `index_dirty`.
        app.watch.scanning = true;
        let _ = app.update(Message::Watch(WatchEvent::IndexBuilt {
            generation: gen2,
            index: Arc::new(watch::Index::default()),
        }));
        assert!(!app.watch.scanning);
        assert!(app.watch.index.is_some());
        assert!(!app.watch.index_dirty);
        assert!(!app.watch.needs_index_build());

        // Empty index does not launch a process scan on Tick.
        let _ = app.update(Message::Watch(WatchEvent::Tick));
        assert!(!app.watch.scanning);

        // Stale Scanned event is ignored.
        app.watch.scanning = true;
        let _ = app.update(Message::Watch(WatchEvent::Scanned {
            revision: rev1.wrapping_add(1),
            running: Some(BTreeSet::from(["StaleGame".to_string()])),
        }));
        assert!(!app.watch.scanning);
        assert!(app.watch.status().running_games.is_empty());

        // Matching revision observes running games; `None` skips without clearing them.
        let _ = app.update(Message::Watch(WatchEvent::Scanned {
            revision: rev1,
            running: Some(BTreeSet::from(["LiveGame".to_string()])),
        }));
        assert_eq!(app.watch.status().running_games, vec!["LiveGame".to_string()]);

        let _ = app.update(Message::Watch(WatchEvent::Scanned {
            revision: rev1,
            running: None,
        }));
        assert_eq!(app.watch.status().running_games, vec!["LiveGame".to_string()]);

        // Re-enabling bumps revision, invalidating subsequent scans tagged with the old revision.
        let _ = app.update(Message::Config {
            event: config::Event::WatchEnabled(false),
        });
        let _ = app.update(Message::Config {
            event: config::Event::WatchEnabled(true),
        });
        assert!(app.watch.monitor.revision() > rev1);
        let _ = app.update(Message::Watch(WatchEvent::Scanned {
            revision: rev1,
            running: Some(BTreeSet::from(["OldRevGame".to_string()])),
        }));
        assert!(app.watch.status().running_games.is_empty());
    }

    #[test]
    fn automatic_backup_is_finished_if_split_folders_have_no_root() {
        let mut app = App::default();
        app.config.backup.game_settings = GameSettings::Exclude;
        app.config.backup.path = StrictPath::new("");
        app.watch.active_backup = Some(ActiveAutomaticBackup {
            requested_games: vec!["Game".into()],
            ..Default::default()
        });
        let _ = app.handle_backup(BackupPhase::Start {
            preview: false,
            repair: false,
            jump: false,
            games: Some(GameSelection::single("Game".into())),
        });
        assert!(app.watch.active_backup.is_none());
        assert!(app.watch.last_backup.is_some());
        assert!(app.operation.idle());
    }

    #[test]
    fn backup_keeps_its_cloud_target_while_preferences_change() {
        let mut app = App::default();
        app.config.backup.game_settings = GameSettings::Exclude;
        let _ = app.handle_backup(BackupPhase::Start {
            preview: true,
            repair: false,
            jump: false,
            games: None,
        });
        let target = crate::cloud::target(&app.backup_snapshot(), false).unwrap();
        assert_eq!(target.0, app.config.backup.path.joined("saves"));
        let _ = app.update(config::Event::GameSettings(GameSettings::Together).into());
        assert!(app.config.backup.game_settings.together());
        app.config.cloud.path = "changed".into();
        assert_eq!(target, crate::cloud::target(&app.backup_snapshot(), false).unwrap());
        app.go_idle();
        assert!(app.backup_config.is_none());
        assert_eq!(app.backup_snapshot().cloud.path, "changed");
    }

    #[test]
    fn settings_confirmation_uses_only_this_machine_and_rejects_stale_destinations() {
        let mut app = App::default();
        app.config.backup.game_settings = GameSettings::Separate;
        let _ = app.update(Message::ConfirmSettingsCloud(SyncDirection::Upload));
        let Some(Modal::ConfirmCloudSync { local, cloud, .. }) = app.modals.last() else {
            panic!()
        };
        let name = config::MACHINE.as_deref().unwrap();
        assert!(local.ends_with(&format!("config/machine-{name}")));
        assert!(cloud.ends_with(&format!("-settings/machine-{name}")));
        app.config.backup.game_settings = GameSettings::Exclude;
        let _ = app.update(Message::SynchronizeCloud {
            direction: SyncDirection::Upload,
            finality: Finality::Final,
        });
        assert!(matches!(
            app.modals.last(),
            Some(Modal::Error {
                variant: Error::CloudPathInvalid
            })
        ));
        assert!(app.operation.idle());
    }

    #[test]
    fn empty_cloud_selection_cannot_start_a_sync() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = App::default();
        app.config.cloud.remote = Some(Remote::Custom { id: "test".into() });
        let stub = tempfile::NamedTempFile::new_in(tmp.path()).unwrap();
        app.config.apps.rclone.path = StrictPath::from(stub.path());

        assert_eq!(
            Err(Error::NoSaveDataFound),
            app.start_sync_cloud(
                Ok((StrictPath::from(tmp.path()), app.config.cloud.path.clone())),
                SyncDirection::Upload,
                Finality::Preview,
                Some(GameSelection::group(HashSet::new())),
                false,
            ),
        );
    }

    #[test]
    fn rclone_monitor_handles_data_succeeded_failed_and_cancelled() {
        use crate::{
            cloud::{CloudChange, RcloneProcessEvent},
            prelude::CommandError,
        };

        let mut app = App {
            operation: Operation::new_cloud(SyncDirection::Upload, Finality::Preview),
            ..Default::default()
        };
        let _ = app.show_modal(Modal::ConfirmCloudSync {
            local: "/local".to_string(),
            cloud: "cloud".to_string(),
            direction: SyncDirection::Upload,
            changes: vec![],
            page: 0,
            state: CloudModalState::Previewing,
        });

        // Data updates progress, increments cloud_changes, and appends sorted changes to modal.
        let _ = app.update(Message::RcloneMonitor(rclone_monitor::Event::Data(
            0,
            vec![
                RcloneProcessEvent::Progress {
                    current: 50.0,
                    max: 200.0,
                },
                RcloneProcessEvent::Change(CloudChange {
                    path: "b.sav".to_string(),
                    change: ScanChange::New,
                }),
                RcloneProcessEvent::Change(CloudChange {
                    path: "a.sav".to_string(),
                    change: ScanChange::Different,
                }),
            ],
        )));
        assert_eq!(app.progress.current, 50.0);
        assert_eq!(app.progress.max, 200.0);
        assert_eq!(app.operation.cloud_changes(), 2);
        assert_eq!(
            app.modals,
            vec![Modal::ConfirmCloudSync {
                local: "/local".to_string(),
                cloud: "cloud".to_string(),
                direction: SyncDirection::Upload,
                changes: vec![
                    CloudChange {
                        path: "a.sav".to_string(),
                        change: ScanChange::Different,
                    },
                    CloudChange {
                        path: "b.sav".to_string(),
                        change: ScanChange::New,
                    },
                ],
                page: 0,
                state: CloudModalState::Previewing,
            }],
        );

        // Succeeded on standalone preview transitions modal to Previewed and resets operation/progress.
        let _ = app.update(Message::RcloneMonitor(rclone_monitor::Event::Succeeded(0)));
        assert!(app.operation.idle());
        assert!(!app.progress.visible());
        assert!(matches!(
            app.modals.last(),
            Some(Modal::ConfirmCloudSync {
                state: CloudModalState::Previewed,
                ..
            }),
        ));

        // Succeeded with no changes transitions Previewing -> NoChanges; Syncing with changes -> Synced.
        app.operation = Operation::new_cloud(SyncDirection::Upload, Finality::Preview);
        app.modals = vec![Modal::ConfirmCloudSync {
            local: "/local".to_string(),
            cloud: "cloud".to_string(),
            direction: SyncDirection::Upload,
            changes: vec![],
            page: 0,
            state: CloudModalState::Previewing,
        }];
        let _ = app.update(Message::RcloneMonitor(rclone_monitor::Event::Succeeded(0)));
        assert!(matches!(
            app.modals.last(),
            Some(Modal::ConfirmCloudSync {
                state: CloudModalState::NoChanges,
                ..
            }),
        ));

        app.operation = Operation::new_cloud(SyncDirection::Upload, Finality::Final);
        app.modals = vec![Modal::ConfirmCloudSync {
            local: "/local".to_string(),
            cloud: "cloud".to_string(),
            direction: SyncDirection::Upload,
            changes: vec![CloudChange {
                path: "a.sav".to_string(),
                change: ScanChange::New,
            }],
            page: 0,
            state: CloudModalState::Syncing,
        }];
        let _ = app.update(Message::RcloneMonitor(rclone_monitor::Event::Succeeded(0)));
        assert!(matches!(
            app.modals.last(),
            Some(Modal::ConfirmCloudSync {
                state: CloudModalState::Synced,
                ..
            }),
        ));

        // Integrated cloud check during Backup: 0 changes sets `should_sync_cloud_after`; >0 pushes CloudConflict.
        app.modals.clear();
        app.operation = Operation::new_backup(Finality::Final, None);
        app.operation.update_integrated_cloud(Finality::Preview);
        let _ = app.update(Message::RcloneMonitor(rclone_monitor::Event::Succeeded(0)));
        assert!(!app.operation.integrated_checking_cloud());
        assert!(app.operation.should_sync_cloud_after());
        assert!(app.operation.errors().unwrap().is_empty());
        assert!(app.progress.visible());

        app.operation = Operation::new_backup(Finality::Final, None);
        app.operation.update_integrated_cloud(Finality::Preview);
        let _ = app.update(Message::RcloneMonitor(rclone_monitor::Event::Data(
            0,
            vec![RcloneProcessEvent::Change(CloudChange {
                path: "conflict.sav".to_string(),
                change: ScanChange::Different,
            })],
        )));
        let _ = app.update(Message::RcloneMonitor(rclone_monitor::Event::Succeeded(0)));
        assert!(!app.operation.integrated_checking_cloud());
        assert!(!app.operation.should_sync_cloud_after());
        assert_eq!(app.operation.errors(), Some(&vec![Error::CloudConflict]));

        // Integrated cloud sync after Backup finishes and returns to Idle.
        app.operation = Operation::new_backup(Finality::Final, None);
        app.operation.update_integrated_cloud(Finality::Final);
        let _ = app.update(Message::RcloneMonitor(rclone_monitor::Event::Succeeded(0)));
        assert!(app.operation.idle());

        // Failed on standalone sync goes idle, closes ConfirmCloudSync, and shows an Error modal.
        let cmd_err = CommandError::Terminated {
            program: "rclone".to_string(),
            args: vec!["sync".to_string()],
        };
        app.operation = Operation::new_cloud(SyncDirection::Upload, Finality::Final);
        app.modals = vec![Modal::ConfirmCloudSync {
            local: "/local".to_string(),
            cloud: "cloud".to_string(),
            direction: SyncDirection::Upload,
            changes: vec![],
            page: 0,
            state: CloudModalState::Syncing,
        }];
        let _ = app.update(Message::RcloneMonitor(rclone_monitor::Event::Failed(
            0,
            cmd_err.clone(),
        )));
        assert!(app.operation.idle());
        assert_eq!(
            app.modals,
            vec![Modal::Error {
                variant: Error::UnableToSynchronizeCloud(cmd_err.clone()),
            }],
        );

        // Failed on integrated cloud check records the error on the backup operation and proceeds to Load.
        app.modals.clear();
        app.operation = Operation::new_backup(Finality::Final, None);
        app.operation.update_integrated_cloud(Finality::Preview);
        let _ = app.update(Message::RcloneMonitor(rclone_monitor::Event::Failed(
            0,
            cmd_err.clone(),
        )));
        assert!(!app.operation.idle());
        assert!(!app.operation.integrated_checking_cloud());
        assert_eq!(
            app.operation.errors(),
            Some(&vec![Error::UnableToSynchronizeCloud(cmd_err)]),
        );
        assert!(app.modals.is_empty());

        // Cancelled goes idle and closes ConfirmCloudSync while preserving unrelated modals.
        app.operation = Operation::new_cloud(SyncDirection::Download, Finality::Preview);
        app.modals = vec![
            Modal::NoMissingRoots,
            Modal::ConfirmCloudSync {
                local: "/local".to_string(),
                cloud: "cloud".to_string(),
                direction: SyncDirection::Download,
                changes: vec![],
                page: 0,
                state: CloudModalState::Previewing,
            },
        ];
        let _ = app.update(Message::CancelOperation);
        let _ = app.update(Message::RcloneMonitor(rclone_monitor::Event::Cancelled(0, None)));
        assert!(app.operation.idle());
        assert_eq!(app.modals, vec![Modal::NoMissingRoots]);

        // If Rclone could not be stopped, the cancellation still finishes, but the error is shown.
        let unstopped = CommandError::Unstopped {
            program: "rclone".to_string(),
            args: vec!["sync".to_string()],
            raw: "Rclone did not exit after being killed".to_string(),
        };
        app.operation = Operation::new_cloud(SyncDirection::Upload, Finality::Final);
        app.modals.clear();
        let _ = app.update(Message::CancelOperation);
        let _ = app.update(Message::RcloneMonitor(rclone_monitor::Event::Cancelled(
            0,
            Some(unstopped.clone()),
        )));
        assert!(app.operation.idle());
        assert_eq!(
            app.modals,
            vec![Modal::Error {
                variant: Error::UnableToSynchronizeCloud(unstopped.clone()),
            }],
        );
        app.modals.clear();

        // If Rclone could not be stopped while exiting, abort the exit and show the error.
        app.operation = Operation::new_cloud(SyncDirection::Upload, Finality::Final);
        app.exiting = true;
        app.modals = vec![Modal::Exiting];
        let _ = app.update(Message::CancelOperation);
        let _ = app.update(Message::RcloneMonitor(rclone_monitor::Event::Cancelled(
            0,
            Some(unstopped.clone()),
        )));
        assert!(!app.exiting);
        assert!(app.operation.idle());
        assert_eq!(
            app.modals,
            vec![Modal::Error {
                variant: Error::UnableToSynchronizeCloud(unstopped),
            }],
        );
        app.modals.clear();

        // Rclone may finish just as the operation is cancelled, but the backup must not continue.
        let cmd_err = CommandError::Terminated {
            program: "rclone".to_string(),
            args: vec!["sync".to_string()],
        };
        for event in [
            rclone_monitor::Event::Succeeded(0),
            rclone_monitor::Event::Failed(0, cmd_err),
        ] {
            app.operation = Operation::new_backup(Finality::Final, None);
            app.operation.update_integrated_cloud(Finality::Preview);
            let _ = app.update(Message::CancelOperation);
            let _ = app.update(Message::RcloneMonitor(event));
            assert!(app.operation.idle());
            assert!(!app.operation_should_cancel.load(std::sync::atomic::Ordering::Relaxed));

            // A stale cancellation acknowledgement must not idle a new non-cloud operation being cancelled.
            app.operation = Operation::new_backup(Finality::Final, None);
            let _ = app.update(Message::CancelOperation);
            let _ = app.update(Message::RcloneMonitor(rclone_monitor::Event::Cancelled(0, None)));
            assert!(!app.operation.idle());
            assert!(app.operation_should_cancel.load(std::sync::atomic::Ordering::Relaxed));
            app.go_idle();

            // Nor must a stale cancellation from an earlier generation idle a newer cloud operation being cancelled.
            app.rclone_monitor_generation = 1;
            app.operation = Operation::new_cloud(SyncDirection::Upload, Finality::Final);
            let _ = app.update(Message::CancelOperation);
            let _ = app.update(Message::RcloneMonitor(rclone_monitor::Event::Cancelled(0, None)));
            assert!(!app.operation.idle());
            assert!(app.operation_should_cancel.load(std::sync::atomic::Ordering::Relaxed));
            app.go_idle();
            app.rclone_monitor_generation = 0;
        }
    }

    #[test]
    fn cancel_operation_and_go_idle_reset_transient_state() {
        use std::sync::atomic::Ordering;

        use iced::futures::{FutureExt, StreamExt, channel::mpsc};

        let mut app = App::default();
        let (sender, mut receiver) = mpsc::channel(4);
        let _ = app.update(Message::RcloneMonitor(rclone_monitor::Event::Ready(sender)));

        app.operation = Operation::new_backup(Finality::Final, Some(GameSelection::single("Game".to_string())));
        app.operation_steps.push(OperationStep {
            title: "Game".to_string(),
            task: Task::none(),
        });
        app.operation_steps_active = 1;
        app.progress.set(1.0, 5.0);
        app.notify_on_single_game_scanned = Some(("Game".to_string(), Screen::Backup));
        app.watch.active_backup = Some(ActiveAutomaticBackup {
            requested_games: vec!["Game".to_string()],
            ..Default::default()
        });
        app.modals = vec![Modal::NoMissingRoots, Modal::ActiveScanGames];

        // Cancelling a non-cloud operation flags cancellation and clears queued steps without messaging rclone.
        let _ = app.update(Message::CancelOperation);
        assert!(app.operation_should_cancel.load(Ordering::Relaxed));
        assert!(app.operation_steps.is_empty());
        assert!(matches!(app.operation, Operation::Backup { cancelling: true, .. }));
        assert!(receiver.next().now_or_never().is_none());

        // Cancelling while cloud is active forwards `Input::Cancel` to the monitor.
        app.operation.update_integrated_cloud(Finality::Final);
        let _ = app.update(Message::CancelOperation);
        assert!(matches!(
            receiver.next().now_or_never(),
            Some(Some(rclone_monitor::Input::Cancel(0))),
        ));

        // `go_idle` resets all transient operation state and closes only ActiveScanGames.
        app.go_idle();
        assert_eq!(app.operation, Operation::Idle);
        assert!(app.operation_steps.is_empty());
        assert_eq!(app.operation_steps_active, 0);
        assert_eq!(app.modals, vec![Modal::NoMissingRoots]);
        assert!(!app.progress.visible());
        assert_eq!(app.progress.current, 0.0);
        assert_eq!(app.progress.max, 0.0);
        assert!(!app.operation_should_cancel.load(Ordering::Relaxed));
        assert!(app.notify_on_single_game_scanned.is_none());
        assert!(app.watch.active_backup.is_none());
    }

    #[test]
    fn handle_restore_game_scanned_uses_restore_sort_order() {
        use crate::resource::config::{Sort, SortKey};

        let mut app = App {
            operation: Operation::new_restore(Finality::Preview, None),
            ..Default::default()
        };
        app.config.backup.sort = Sort {
            key: SortKey::Name,
            reversed: false,
        };
        app.config.restore.sort = Sort {
            key: SortKey::Name,
            reversed: true,
        };

        let make_scan = |name: &str| ScanInfo {
            game_name: name.to_string(),
            found_files: HashMap::from([(
                StrictPath::from(format!("/{name}.sav").as_str()),
                ScannedFile {
                    size: 1,
                    hash: "h".to_string(),
                    original_path: Some(StrictPath::from(format!("/{name}.sav").as_str())),
                    change: ScanChange::New,
                    ..Default::default()
                },
            )]),
            backup: Some(crate::scan::layout::Backup::Full(Default::default())),
            has_backups: true,
            ..Default::default()
        };

        for name in ["Alpha", "Zeta"] {
            app.operation_steps_active += 1;
            let _ = app.update(Message::Restore(RestorePhase::GameScanned {
                scan_info: Some(make_scan(name)),
                backup_info: None,
                game_layout: Box::default(),
            }));
        }

        let names: Vec<_> = app
            .restore_screen
            .log
            .entries
            .iter()
            .map(|e| e.scan_info.game_name.as_str())
            .collect();
        assert_eq!(vec!["Zeta", "Alpha"], names);
    }

    #[test]
    fn async_resource_tracks_generations_and_outcomes() {
        let mut resource = AsyncResource::<String>::default();
        assert!(!resource.is_loading());
        assert!(!resource.is_loaded());
        assert!(!resource.has_attempted_load());

        let gen1 = resource.begin_load();
        assert_eq!(gen1, 1);
        assert!(resource.is_loading());
        assert!(resource.has_attempted_load());

        let gen2 = resource.begin_load();
        assert_eq!(gen2, 2);

        // Stale completion is ignored without clearing `loading`.
        assert_eq!(
            resource.finish_load::<&str>(gen1, Some(Ok("stale".to_string()))),
            LoadOutcome::Stale,
        );
        assert!(resource.is_loading());
        assert!(!resource.is_loaded());

        // Matching completion updates value and marks loaded.
        assert_eq!(
            resource.finish_load::<&str>(gen2, Some(Ok("fresh".to_string()))),
            LoadOutcome::Loaded,
        );
        assert!(!resource.is_loading());
        assert!(resource.is_loaded());
        assert_eq!(resource.get(), "fresh");

        // Failure and abort clear `loading` while keeping previously loaded value.
        let gen3 = resource.begin_load();
        assert_eq!(
            resource.finish_load(gen3, Some(Err("boom"))),
            LoadOutcome::Failed("boom")
        );
        assert!(!resource.is_loading());
        assert_eq!(resource.get(), "fresh");

        let gen4 = resource.begin_load();
        assert_eq!(resource.finish_load::<&str>(gen4, None), LoadOutcome::Aborted);
        assert!(!resource.is_loading());
    }

    #[test]
    fn manifest_updated_skips_reload_when_unmodified_and_reloads_when_modified_or_forced() {
        use crate::resource::manifest::ManifestUpdate;

        let url = "https://example.com/manifest.yaml".to_string();
        let now = chrono::Utc::now();

        // Already loaded (generation 1): `Ok(None)` does not reload or schedule a cache save.
        let mut app = App {
            updating_manifest: true,
            manifest: AsyncResource {
                loaded: true,
                generation: 1,
                ..Default::default()
            },
            manifest_notification: Some(Notification::new("updating".to_string())),
            modals: vec![Modal::UpdatingManifest],
            ..Default::default()
        };
        let _ = app.update(Message::ManifestUpdated {
            updates: vec![Ok(None)],
            force: false,
        });
        assert!(!app.updating_manifest);
        assert!(!app.manifest.is_loading());
        assert_eq!(app.manifest.generation, 1);
        assert!(app.manifest_notification.is_none());
        assert!(app.modals.is_empty());
        assert!(!app.pending_save.contains_key(&SaveKind::Cache));

        // 304 Not Modified (`modified: false`, `force: false`): updates cache metadata without reloading.
        app.updating_manifest = true;
        let _ = app.update(Message::ManifestUpdated {
            updates: vec![Ok(Some(ManifestUpdate {
                url: url.clone(),
                etag: Some("etag-1".to_string()),
                timestamp: now,
                modified: false,
            }))],
            force: false,
        });
        assert!(!app.updating_manifest);
        assert!(!app.manifest.is_loading());
        assert_eq!(app.manifest.generation, 1);
        assert!(app.pending_save.contains_key(&SaveKind::Cache));
        assert_eq!(
            app.cache.manifests.get(&url).and_then(|x| x.etag.as_deref()),
            Some("etag-1"),
        );

        // Modified download (`modified: true`): triggers background reload and keeps modal/notification until loaded.
        app.updating_manifest = true;
        app.manifest_notification = Some(Notification::new("updating".to_string()));
        app.modals.push(Modal::UpdatingManifest);
        let _ = app.update(Message::ManifestUpdated {
            updates: vec![Ok(Some(ManifestUpdate {
                url: url.clone(),
                etag: Some("etag-2".to_string()),
                timestamp: now,
                modified: true,
            }))],
            force: false,
        });
        assert!(!app.updating_manifest);
        assert!(app.manifest.is_loading());
        assert_eq!(app.manifest.generation, 2);
        assert!(app.manifest_notification.is_some());
        assert_eq!(app.modals, vec![Modal::UpdatingManifest]);

        // Manual refresh (`force: true`) triggers reload even when unmodified.
        app.manifest.loading = false;
        app.updating_manifest = true;
        let _ = app.update(Message::ManifestUpdated {
            updates: vec![Ok(Some(ManifestUpdate {
                url,
                etag: Some("etag-2".to_string()),
                timestamp: now,
                modified: false,
            }))],
            force: true,
        });
        assert!(!app.updating_manifest);
        assert!(app.manifest.is_loading());
        assert_eq!(app.manifest.generation, 3);

        // Initial startup update failure when manifest was never loaded still triggers a load
        // so secondary manifests and custom games are populated.
        let mut offline_app = App {
            updating_manifest: true,
            modals: vec![Modal::UpdatingManifest],
            ..Default::default()
        };
        assert!(!offline_app.manifest.has_attempted_load());
        let _ = offline_app.update(Message::ManifestUpdated {
            updates: vec![Err(Error::ManifestCannotBeUpdated { identifier: None })],
            force: false,
        });
        assert!(!offline_app.updating_manifest);
        assert!(offline_app.manifest.is_loading());
        assert_eq!(offline_app.manifest.generation, 1);
        assert_eq!(
            offline_app.modals,
            vec![
                Modal::Errors {
                    errors: vec![Error::ManifestCannotBeUpdated { identifier: None }],
                },
                Modal::UpdatingManifest,
            ]
        );
    }

    #[test]
    fn startup_manifest_load_runs_when_missing_without_update() {
        assert!(App::should_load_manifest_on_startup(true, true, true));
        assert!(App::should_load_manifest_on_startup(true, true, false));
        assert!(App::should_load_manifest_on_startup(false, false, true));
        assert!(App::should_load_manifest_on_startup(false, false, false));
        assert!(App::should_load_manifest_on_startup(false, true, false));
        assert!(!App::should_load_manifest_on_startup(false, true, true));
    }

    #[test]
    fn manifest_loaded_ignores_stale_generation_closes_loading_modal_and_opens_pending_custom_game() {
        use crate::resource::manifest;

        let mut loaded = LoadedManifest::default();
        loaded.extended.0.insert(
            "Chrono".to_string(),
            manifest::Game {
                files: BTreeMap::from([("<base>/save.dat".to_string(), Default::default())]),
                ..Default::default()
            },
        );

        let mut app = App {
            manifest: AsyncResource {
                loading: true,
                generation: 2,
                ..Default::default()
            },
            manifest_notification: Some(Notification::new("updating".to_string())),
            modals: vec![Modal::NoMissingRoots, Modal::Loading],
            ..Default::default()
        };
        app.config.backup.watch.enable = true;

        // Watch tick waits while manifest load is pending.
        let _ = app.update(Message::Watch(WatchEvent::Tick));
        assert!(!app.watch.scanning);

        // Activation with custom game defers until manifest loads.
        let activation = single_instance::Activation {
            custom_game: Some("Chrono".to_string()),
            show_window: false,
        };
        let _ = app.update(Message::Activate(activation.clone()));
        assert!(app.config.custom_games.is_empty());
        assert_eq!(app.pending_activations, vec![activation]);

        // Stale generation is ignored and keeps the loading modal up.
        let _ = app.update(Message::ManifestLoaded {
            generation: 1,
            result: Some(Ok(Box::new(LoadedManifest::default()))),
        });
        assert!(app.manifest.is_loading());
        assert!(!app.manifest.is_loaded());
        assert_eq!(app.modals, vec![Modal::NoMissingRoots, Modal::Loading]);
        assert!(app.config.custom_games.is_empty());

        // Matching generation applies manifest, removes only Modal::Loading, and flushes pending activation.
        let _ = app.update(Message::ManifestLoaded {
            generation: 2,
            result: Some(Ok(Box::new(loaded))),
        });
        assert!(!app.manifest.is_loading());
        assert!(app.manifest.is_loaded());
        assert!(app.watch.index_dirty);
        assert!(app.manifest_notification.is_none());
        assert_eq!(app.modals, vec![Modal::NoMissingRoots]);
        assert!(app.pending_activations.is_empty());
        assert_eq!(app.screen, Screen::CustomGames);
        assert_eq!(app.config.custom_games.len(), 1);
        assert_eq!(app.config.custom_games[0].name, "Chrono");
        assert_eq!(app.config.custom_games[0].files, vec!["<base>/save.dat"]);
    }

    #[test]
    fn pending_activation_waits_for_window_open_when_manifest_loads_first() {
        use crate::resource::manifest;

        let mut loaded = LoadedManifest::default();
        loaded.extended.0.insert(
            "Chrono".to_string(),
            manifest::Game {
                files: BTreeMap::from([("<base>/save.dat".to_string(), Default::default())]),
                ..Default::default()
            },
        );

        let window_id = iced::window::Id::unique();
        let mut app = App {
            manifest: AsyncResource {
                loading: true,
                generation: 1,
                ..Default::default()
            },
            window: WindowState::Opening(window_id),
            modals: vec![Modal::Loading],
            ..Default::default()
        };

        let activation = single_instance::Activation {
            custom_game: Some("Chrono".to_string()),
            show_window: true,
        };
        let _ = app.queue_or_apply_activation_actions(activation.clone());
        assert_eq!(app.pending_activations, vec![activation.clone()]);

        // Manifest finishes before window finishes opening: modal closes, but activation waits for WindowOpened.
        let _ = app.update(Message::ManifestLoaded {
            generation: 1,
            result: Some(Ok(Box::new(loaded))),
        });
        assert!(app.modals.is_empty());
        assert_eq!(app.pending_activations, vec![activation]);
        assert!(app.config.custom_games.is_empty());

        // Window finishes opening: pending activation runs with the loaded manifest.
        let _ = app.update(Message::WindowOpened(window_id));
        assert_eq!(app.window, WindowState::Open(window_id));
        assert!(app.pending_activations.is_empty());
        assert_eq!(app.screen, Screen::CustomGames);
        assert_eq!(app.config.custom_games.len(), 1);
        assert_eq!(app.config.custom_games[0].name, "Chrono");
        assert_eq!(app.config.custom_games[0].files, vec!["<base>/save.dat"]);
    }

    #[test]
    fn manifest_load_error_closes_loading_modal_shows_error_and_opens_pending_custom_game() {
        let mut app = App {
            manifest: AsyncResource {
                loading: true,
                generation: 1,
                ..Default::default()
            },
            manifest_notification: Some(Notification::new("updating".to_string())),
            modals: vec![Modal::Loading],
            ..Default::default()
        };

        let _ = app.queue_or_apply_activation_actions(single_instance::Activation {
            custom_game: Some("Unknown".to_string()),
            show_window: false,
        });
        assert!(app.config.custom_games.is_empty());

        let _ = app.update(Message::ManifestLoaded {
            generation: 1,
            result: Some(Err(Error::ManifestInvalid {
                why: "bad yaml".to_string(),
                identifier: None,
            })),
        });
        assert!(!app.manifest.is_loading());
        assert!(!app.manifest.is_loaded());
        assert!(app.manifest_notification.is_none());
        assert!(app.pending_activations.is_empty());
        assert_eq!(app.config.custom_games.len(), 1);
        assert_eq!(app.config.custom_games[0].name, "Unknown");
        assert!(matches!(
            app.modals.as_slice(),
            [Modal::Error {
                variant: Error::ManifestInvalid { .. }
            }]
        ));
    }

    #[test]
    fn found_roots_handles_startup_filtering_manual_results_and_loading_modal_ordering() {
        use crate::{resource::manifest::Store, testing::absolute_path};

        let configured = Root::new(absolute_path("/games/configured"), Store::Steam);
        let cached = Root::new(absolute_path("/games/cached"), Store::Epic);
        let discovered = Root::new(absolute_path("/games/new"), Store::Gog);

        let mut app = App {
            modals: vec![Modal::Loading],
            ..Default::default()
        };
        app.config.roots.push(configured.clone());
        app.cache.add_roots(&vec![cached.clone()]);

        // Startup with only already-configured/cached roots shows no modal.
        let _ = app.update(Message::FoundRoots {
            roots: Some(vec![configured.clone(), cached.clone()]),
            startup: true,
        });
        assert_eq!(app.modals, vec![Modal::Loading]);
        assert!(!app.pending_save.contains_key(&SaveKind::Cache));

        // Startup with a new root inserts ConfirmAddMissingRoots beneath Modal::Loading.
        let _ = app.update(Message::FoundRoots {
            roots: Some(vec![configured.clone(), cached.clone(), discovered.clone()]),
            startup: true,
        });
        assert_eq!(
            app.modals,
            vec![Modal::ConfirmAddMissingRoots(vec![discovered.clone()]), Modal::Loading],
        );
        assert!(app.cache.has_root(&discovered));
        assert!(app.pending_save.contains_key(&SaveKind::Cache));

        // Manual search sets `finding_roots` and clears it cleanly on aborted task without showing NoMissingRoots.
        app.modals.clear();
        let _ = app.update(Message::FindRoots);
        assert!(app.finding_roots);
        let _ = app.update(Message::FoundRoots {
            roots: None,
            startup: false,
        });
        assert!(!app.finding_roots);
        assert!(app.modals.is_empty());

        // Manual search with no missing roots shows NoMissingRoots.
        app.finding_roots = true;
        let _ = app.update(Message::FoundRoots {
            roots: Some(vec![configured]),
            startup: false,
        });
        assert!(!app.finding_roots);
        assert_eq!(app.modals, vec![Modal::NoMissingRoots]);

        // Manual search still prompts for roots already recorded in cache (unlike startup).
        app.modals.clear();
        app.finding_roots = true;
        let _ = app.update(Message::FoundRoots {
            roots: Some(vec![cached.clone()]),
            startup: false,
        });
        assert!(!app.finding_roots);
        assert_eq!(app.modals, vec![Modal::ConfirmAddMissingRoots(vec![cached])]);
    }

    #[test]
    fn window_tasks_defer_while_closed_deduplicate_and_flush_on_window_open() {
        let mut app = App::default();
        assert!(app.window.is_closed());

        // Queuing while closed defers and deduplicates tasks.
        let _ = app.queue_or_run_window_task(WindowTask::FindMissingRoots);
        let _ = app.update(Message::CheckAppRelease);
        let _ = app.update(Message::CheckAppRelease);
        assert_eq!(
            app.pending_window_tasks,
            vec![WindowTask::FindMissingRoots, WindowTask::CheckAppRelease]
        );

        // Opening the window only to show Modal::Exiting does not flush pending tasks.
        let window_id = iced::window::Id::unique();
        app.exiting = true;
        app.window = WindowState::Opening(window_id);
        let _ = app.update(Message::WindowOpened(window_id));
        assert_eq!(
            app.pending_window_tasks,
            vec![WindowTask::FindMissingRoots, WindowTask::CheckAppRelease]
        );

        // Normal window open flushes queued tasks once; subsequent tasks run immediately.
        let window_id2 = iced::window::Id::unique();
        app.exiting = false;
        app.window = WindowState::Opening(window_id2);
        let _ = app.update(Message::WindowOpened(window_id2));
        assert!(app.pending_window_tasks.is_empty());

        let _ = app.update(Message::CheckAppRelease);
        assert!(app.pending_window_tasks.is_empty());
    }

    #[test]
    fn manual_backup_preserves_just_locked_differential() {
        check_locked_differential(false);
    }

    #[test]
    fn validation_repair_preserves_just_locked_differential() {
        check_locked_differential(true);
    }

    fn check_locked_differential(repair: bool) {
        let tmp = tempfile::tempdir().unwrap();
        let root = StrictPath::from(tmp.path());
        let game = "Game";
        let backups = root.joined("backups");
        let load = || BackupLayout::new(backups.clone()).game_layout(game);
        let changed = root.joined("changed.txt");
        let inherited = root.joined("inherited.txt");
        let back_up = |at, retention, changes: [ScanChange; 2]| {
            let scan = ScanInfo {
                game_name: game.into(),
                found_files: [&changed, &inherited]
                    .into_iter()
                    .zip(changes)
                    .map(|(path, change)| {
                        let file = ScannedFile {
                            size: path.size(),
                            hash: path.sha1(),
                            change,
                            ..Default::default()
                        };
                        (path.clone(), file)
                    })
                    .collect(),
                ..Default::default()
            };
            let now = chrono::DateTime::from_timestamp(at, 0).unwrap();
            assert!(
                load()
                    .back_up(&scan, &now, &Default::default(), retention, false)
                    .unwrap()
                    .successful()
            );
        };

        let retention = config::Retention {
            differential: 1,
            ..Default::default()
        };
        changed.write_with_content("full").unwrap();
        inherited.write_with_content("inherited").unwrap();
        back_up(1, retention, [ScanChange::New, ScanChange::New]);
        changed.write_with_content("differential").unwrap();
        back_up(2, retention, [ScanChange::Different, ScanChange::Same]);
        let layout = load();
        let child = layout.find_by_id_flattened(&BackupId::Latest).unwrap();
        assert!(!child.full());
        let id = child.id();

        let mut app = App::default();
        app.config.backup.path = backups.clone();
        app.config.cloud.synchronize = false;
        app.config.backup.retention = if repair {
            retention
        } else {
            config::Retention::default()
        };
        app.restore_screen.log.entries.push(GameListEntry {
            scan_info: ScanInfo {
                game_name: game.into(),
                backup: Some(child),
                ..Default::default()
            },
            game_layout: Some(layout),
            scanned: true,
            ..Default::default()
        });
        let _ = app.update(Message::GameAction {
            action: GameAction::Lock,
            game: game.into(),
        });

        // Start the next operation before the GUI's debounced save tick.
        let _ = app.update(if repair {
            Message::Backup(BackupPhase::Start {
                preview: false,
                repair: true,
                jump: false,
                games: Some(GameSelection::group([game.into()].into())),
            })
        } else {
            Message::GameAction {
                action: GameAction::Backup { confirm: false },
                game: game.into(),
            }
        });
        assert!(app.operation.games().unwrap().contains(game));
        let retention = app
            .config
            .backup_retention_for_game(game)
            .with_force_new_full(app.operation.should_force_new_full_backups());
        changed.write_with_content("new full").unwrap();
        inherited.write_with_content("new full").unwrap();
        back_up(3, retention, [ScanChange::Different, ScanChange::Different]);

        let mut layout = load();
        assert!(layout.find_by_id_flattened(&BackupId::Latest).unwrap().full());
        assert!(
            layout.validate(id.clone()),
            "historical differential missing after backup"
        );
        assert!(layout.find_by_id_flattened(&id).unwrap().locked());
        let scan = layout.scan_for_restoration(game, &id, &[], false, &Default::default(), &Default::default(), None);
        assert!(layout.restore(&scan, &Default::default()).successful());
        assert_eq!("differential", changed.try_read().unwrap());
        assert_eq!("inherited", inherited.try_read().unwrap());
    }

    fn app_with_backup(game_path: &StrictPath, backup: crate::scan::layout::FullBackup) -> App {
        use crate::scan::layout::{Backup, GameLayout, IndividualMapping};

        let game = game_path.leaf().unwrap();
        let mut mapping = IndividualMapping::new(game.clone());
        mapping.backups.push_back(backup.clone());
        mapping.save(&game_path.joined("mapping.yaml")).unwrap();
        let mut app = App::default();
        app.config.backup.path = game_path.parent().unwrap();
        app.config.cloud.synchronize = false;
        app.restore_screen.log.entries.push(GameListEntry {
            scan_info: ScanInfo {
                game_name: game,
                backup: Some(Backup::Full(backup)),
                ..Default::default()
            },
            game_layout: Some(GameLayout::load(game_path.clone()).unwrap()),
            scanned: true,
            ..Default::default()
        });
        app
    }

    #[test]
    fn a_failed_lock_is_reported_before_a_ready_backup_can_prune() {
        use crate::scan::layout::{FullBackup, GameLayout};

        let tmp = tempfile::tempdir().unwrap();
        let path = StrictPath::from(tmp.path().join("Game"));
        let file = path.joined("mapping.yaml").as_std_path_buf().unwrap();
        let mut app = app_with_backup(
            &path,
            FullBackup {
                name: "older".into(),
                files: [("save.dat".into(), Default::default())].into(),
                ..Default::default()
            },
        );
        let permissions = std::fs::metadata(&file).unwrap().permissions();
        let mut protected = permissions.clone();
        protected.set_readonly(true);
        std::fs::set_permissions(&file, protected).unwrap();
        let _ = app.update(Message::GameAction {
            game: "Game".into(),
            action: GameAction::Lock,
        });
        std::fs::set_permissions(&file, permissions).unwrap(); // The next write would succeed.

        let [Modal::Error { variant }] = app.modals.as_slice() else {
            panic!("expected the lock error")
        };
        assert!(matches!(variant, Error::BackupEditFailed { game, source }
            if game == "Game" && matches!(source.as_ref(), Error::UnableToSaveBackupMapping { .. })));
        let entry = &app.restore_screen.log.entries[0];
        assert!(entry.scan_info.backup.is_none() && entry.game_layout.is_none());
        assert!(!GameLayout::load(path).unwrap().restorable_backups_flattened()[0].locked());

        for repair in [false, true] {
            let _ = app.update(Message::Backup(BackupPhase::Start {
                preview: false,
                repair,
                jump: false,
                games: None,
            }));
            assert!(app.operation.idle());
        }
        app.config.backup.watch.enable = true;
        app.watch.set_exit_delay(Duration::ZERO);
        app.watch.monitor.observe(["Game".into()].into(), Instant::now());
        let scanned = Message::Watch(WatchEvent::Scanned {
            revision: app.watch.monitor.revision(),
            running: Some(BTreeSet::new()),
        });
        let _ = app.update(scanned.clone());
        assert!(app.operation.idle());
        assert_eq!(app.watch.status().pending_games, ["Game"]);

        let okay = app.modals.last().unwrap().message(&app.text_histories).unwrap();
        let _ = app.update(okay);
        let _ = app.update(scanned);
        assert!(app.operation.games().unwrap().contains("Game"));
    }

    #[test]
    fn lock_saves_its_pending_comment_and_leaves_other_debounce_deadlines_alone() {
        use crate::scan::layout::{FullBackup, GameLayout};

        let tmp = tempfile::tempdir().unwrap();
        let path = StrictPath::from(tmp.path().join("Game"));
        let mut app = app_with_backup(
            &path,
            FullBackup {
                name: "older".into(),
                files: [("save.dat".into(), Default::default())].into(),
                ..Default::default()
            },
        );
        app.save_config();
        app.save_cache();
        app.save_backup("Other");
        let unrelated = app.pending_save.clone();
        edit_backup_comment(&mut app, "Game");
        for (action, locked) in [
            (GameAction::Lock, true),
            (GameAction::Lock, true),
            (GameAction::Unlock, false),
        ] {
            let _ = app.update(Message::GameAction {
                game: "Game".into(),
                action,
            });
            let backup = GameLayout::load(path.clone())
                .unwrap()
                .restorable_backups_flattened()
                .remove(0);
            assert_eq!(Some("x"), backup.comment().map(String::as_str));
            assert_eq!(locked, backup.locked());
            assert_eq!(unrelated, app.pending_save);
        }
    }

    #[test]
    fn a_lock_edit_waits_for_active_operations() {
        use crate::scan::layout::{FullBackup, GameLayout};

        let tmp = tempfile::tempdir().unwrap();
        let path = StrictPath::from(tmp.path().join("Game"));
        let mut app = app_with_backup(
            &path,
            FullBackup {
                name: "backup-1".into(),
                files: [("save.dat".into(), Default::default())].into(),
                ..Default::default()
            },
        );
        let mapping = path.joined("mapping.yaml");
        let before = mapping.try_read().unwrap();
        let lock = Message::GameAction {
            action: GameAction::Lock,
            game: "Game".into(),
        };
        for operation in [
            Operation::new_backup(Finality::Preview, None),
            Operation::new_backup(Finality::Final, None),
            Operation::new_restore(Finality::Preview, None),
            Operation::new_restore(Finality::Final, None),
            Operation::new_validate_backups(),
            Operation::new_cloud(SyncDirection::Upload, Finality::Final),
            Operation::new_cloud(SyncDirection::Download, Finality::Final),
        ] {
            app.operation = operation;
            let _ = app.update(lock.clone());
            assert_eq!(before, mapping.try_read().unwrap());
            assert!(app.modals.is_empty());
        }

        app.operation = Operation::Idle;
        let _ = app.update(lock);
        let locked = || GameLayout::load(path.clone()).unwrap().restorable_backups_flattened()[0].locked();
        assert!(locked());
        let _ = app.update(Message::GameAction {
            action: GameAction::Unlock,
            game: "Game".into(),
        });
        assert!(!locked());
    }

    #[test]
    fn custom_game_retention_events_toggle_and_update_limits() {
        let retention = |full, differential| config::Retention {
            full: NonZeroU8::new(full).unwrap(),
            differential,
            ..Default::default()
        };
        let mut app = App {
            config: Config {
                backup: config::BackupConfig {
                    retention: retention(3, 2),
                    ..Default::default()
                },
                ..Default::default()
            },
            ..Default::default()
        };
        let _ = app.update(Message::Config {
            event: config::Event::CustomGame(EditAction::Add),
        });
        assert_eq!(None, app.config.custom_games[0].retention);

        // Editing full/diff while disabled is a no-op.
        let _ = app.update(Message::Config {
            event: config::Event::CustomGameFullRetention(0, 7),
        });
        let _ = app.update(Message::Config {
            event: config::Event::CustomGameDiffRetention(0, 4),
        });
        assert_eq!(None, app.config.custom_games[0].retention);

        // Enabling copies the current global retention as the initial value.
        let _ = app.update(Message::Config {
            event: config::Event::CustomGameRetentionEnabled {
                index: 0,
                enabled: true,
            },
        });
        assert_eq!(Some(retention(3, 2)), app.config.custom_games[0].retention);

        // Updating full (non-zero) and differential modifies only the custom game's retention.
        let _ = app.update(Message::Config {
            event: config::Event::CustomGameFullRetention(0, 5),
        });
        let _ = app.update(Message::Config {
            event: config::Event::CustomGameDiffRetention(0, 1),
        });
        assert_eq!(Some(retention(5, 1)), app.config.custom_games[0].retention);
        assert_eq!(retention(3, 2), app.config.backup.retention);

        // Zero full retention is ignored.
        let _ = app.update(Message::Config {
            event: config::Event::CustomGameFullRetention(0, 0),
        });
        assert_eq!(Some(retention(5, 1)), app.config.custom_games[0].retention);

        // Disabling clears back to None.
        let _ = app.update(Message::Config {
            event: config::Event::CustomGameRetentionEnabled {
                index: 0,
                enabled: false,
            },
        });
        assert_eq!(None, app.config.custom_games[0].retention);
    }

    #[test]
    fn empty_watch_index_clears_stale_running_and_pending_games() {
        let mut app = App::default();
        app.config.backup.watch.enable = true;

        let now = Instant::now();
        app.watch.monitor.observe(
            BTreeSet::from(["RunningGame".to_string(), "ExitingGame".to_string()]),
            now,
        );
        app.watch
            .monitor
            .observe(BTreeSet::from(["RunningGame".to_string()]), now);
        assert_eq!(app.watch.status().running_games, vec!["RunningGame".to_string()]);
        assert_eq!(app.watch.status().pending_games, vec!["ExitingGame".to_string()]);

        let generation = app.watch.index_generation;
        app.watch.scanning = true;
        let _ = app.update(Message::Watch(WatchEvent::IndexBuilt {
            generation,
            index: Arc::new(watch::Index::default()),
        }));

        assert!(app.watch.status().running_games.is_empty());
        assert!(app.watch.status().pending_games.is_empty());
    }

    #[test]
    fn watch_index_invalidates_on_placeholder_lutris_db_and_undo_redo() {
        use crate::resource::config::root;

        let mut app = App::default();
        app.config.roots.push(Root::Lutris(root::Lutris {
            path: StrictPath::new("/lutris"),
            database: None,
        }));
        app.text_histories.roots.push(RootHistory {
            path: TextHistory::raw("/lutris"),
            lutris_database: TextHistory::raw(""),
        });
        app.config.custom_games.push(CustomGame {
            name: "Custom".to_string(),
            files: vec!["save.dat".to_string()],
            ..Default::default()
        });
        app.text_histories.add_custom_game(&app.config.custom_games[0]);

        app.watch.index_dirty = false;
        let _ = app.update(Message::InsertPlaceholder {
            subject: UndoSubject::CustomGameFile(0, 0),
            placeholder: "<base>/".to_string(),
        });
        assert!(app.watch.index_dirty);

        app.watch.index_dirty = false;
        let _ = app.update(Message::SelectedFile(
            BrowseFileSubject::RootLutrisDatabase(0),
            StrictPath::new("/lutris/pga.db"),
        ));
        assert!(app.watch.index_dirty);

        for subject in [
            UndoSubject::BackupTarget,
            UndoSubject::RootPath(0),
            UndoSubject::RootLutrisDatabase(0),
            UndoSubject::CustomGameName(0),
            UndoSubject::CustomGameFile(0, 0),
        ] {
            app.watch.index_dirty = false;
            let _ = app.update(Message::UndoRedo(crate::gui::undoable::Action::Undo, subject.clone()));
            assert!(
                app.watch.index_dirty,
                "expected UndoRedo({subject:?}) to invalidate watch"
            );
        }

        app.watch.index_dirty = false;
        let _ = app.update(Message::UndoRedo(
            crate::gui::undoable::Action::Undo,
            UndoSubject::RestoreSource,
        ));
        assert!(!app.watch.index_dirty);
    }

    #[test]
    fn watch_index_rebuild_prunes_unwatched_games_and_defers_while_dirty() {
        use crate::resource::manifest::{CloudMetadata, Game};

        let tmp = tempfile::tempdir().unwrap();
        let mut app = App::default();
        app.config.backup.path = StrictPath::from(tmp.path());
        app.config.backup.watch.enable = true;
        app.watch.set_exit_delay(Duration::ZERO);

        let exe = if cfg!(windows) {
            "C:/games/game.exe"
        } else {
            "/games/game"
        };
        let mut manifest = Manifest::default();
        for name in ["KeptGame", "CloudGame"] {
            manifest.0.insert(
                name.to_string(),
                Game {
                    files: BTreeMap::from([("/save.dat".to_string(), Default::default())]),
                    launch: BTreeMap::from([(exe.to_string(), vec![])]),
                    cloud: CloudMetadata {
                        steam: name == "CloudGame",
                        ..Default::default()
                    },
                    ..Default::default()
                },
            );
        }

        let build_index = |config: &Config| {
            Arc::new(watch::Index::build(
                config,
                &manifest,
                &[],
                &Launchers::default(),
                &SteamShortcuts::default(),
                &BTreeSet::new(),
                None,
                false,
            ))
        };

        // Initial index watches both games; both exit and become ready.
        let _ = app.update(Message::Watch(WatchEvent::IndexBuilt {
            generation: app.watch.index_generation,
            index: build_index(&app.config),
        }));
        let past = Instant::now() - Duration::from_secs(10);
        app.watch
            .monitor
            .observe(BTreeSet::from(["KeptGame".to_string(), "CloudGame".to_string()]), past);
        app.watch.monitor.observe(BTreeSet::new(), past);

        // Enabling cloud exclusion marks the index dirty, so an in-flight Scanned event defers.
        let mut cloud_filter = app.config.backup.filter.cloud.clone();
        cloud_filter.exclude = true;
        cloud_filter.steam = true;
        let _ = app.update(Message::Config {
            event: config::Event::CloudFilter(cloud_filter),
        });
        assert!(app.watch.index_dirty);
        let _ = app.update(Message::Watch(WatchEvent::Scanned {
            revision: app.watch.monitor.revision(),
            running: Some(BTreeSet::new()),
        }));
        assert!(app.operation.idle());
        assert_eq!(
            app.watch.status().pending_games,
            vec!["CloudGame".to_string(), "KeptGame".to_string()]
        );

        // Once the rebuilt index arrives without CloudGame, monitor prunes CloudGame immediately
        // and the next scan triggers backup only for KeptGame.
        let _ = app.update(Message::Watch(WatchEvent::IndexBuilt {
            generation: app.watch.index_generation,
            index: build_index(&app.config),
        }));
        assert_eq!(app.watch.status().pending_games, vec!["KeptGame".to_string()]);
        let _ = app.update(Message::Watch(WatchEvent::Scanned {
            revision: app.watch.monitor.revision(),
            running: Some(BTreeSet::new()),
        }));
        let games = app.operation.games().expect("expected automatic backup");
        assert!(games.contains("KeptGame"));
        assert!(!games.contains("CloudGame"));
    }

    #[test]
    fn automatic_backup_records_failure_when_prepare_backup_target_fails() {
        let tmp = tempfile::tempdir().unwrap();
        let file_as_target = tmp.path().join("not-a-dir");
        std::fs::write(&file_as_target, b"blocking file").unwrap();

        let mut app = App::default();
        app.config.backup.path = StrictPath::from(file_as_target);
        app.config.backup.watch.enable = true;
        app.config.backup.watch.notifications = false;
        app.watch.set_exit_delay(Duration::ZERO);

        let past = Instant::now() - Duration::from_secs(10);
        let revision = app.watch.monitor.revision();
        app.watch
            .monitor
            .observe(BTreeSet::from(["BrokenTargetGame".to_string()]), past);
        app.watch.monitor.observe(BTreeSet::new(), past);

        let _ = app.update(Message::Watch(WatchEvent::Scanned {
            revision,
            running: Some(BTreeSet::new()),
        }));

        assert!(app.operation.idle());
        assert!(app.watch.active_backup.is_none());
        let last = app.watch.last_backup.as_ref().expect("expected recorded failure");
        assert_eq!(last.outcome, AutomaticBackupOutcome::Failed);
        assert_eq!(last.games, vec!["BrokenTargetGame".to_string()]);
        assert!(app.timed_notification.is_some());
        assert!(matches!(app.modals.last(), Some(Modal::Error { .. })));
    }

    #[test]
    fn stale_browse_indices_do_not_panic() {
        let mut app = App::default();
        let chosen = std::path::PathBuf::from("/picked/path");

        for subject in [
            BrowseSubject::Root(0),
            BrowseSubject::RedirectSource(0),
            BrowseSubject::RedirectTarget(0),
            BrowseSubject::CustomGameFile(0, 0),
            BrowseSubject::BackupFilterIgnoredPath(0),
        ] {
            let _ = app.update(Message::browsed_dir(subject, Some(chosen.clone())));
        }

        for subject in [
            BrowseFileSubject::CustomGameFile(0, 0),
            BrowseFileSubject::RootLutrisDatabase(0),
            BrowseFileSubject::SecondaryManifest(0),
            BrowseFileSubject::CustomGameExecutable(0, 0),
        ] {
            let _ = app.update(Message::browsed_file(subject, Some(chosen.clone())));
        }

        assert!(app.config.roots.is_empty());
        assert!(app.config.redirects.is_empty());
        assert!(app.config.custom_games.is_empty());
        assert!(app.config.manifest.secondary.is_empty());
        assert!(app.config.backup.filter.ignored_paths.is_empty());
    }

    #[test]
    fn flush_all_saves_persists_recent_pending_backup_comment_immediately() {
        use crate::scan::layout::{FullBackup, GameLayout};

        let tmp = tempfile::tempdir().unwrap();
        let game_path = StrictPath::from(tmp.path().join("Game"));
        let mut app = app_with_backup(
            &game_path,
            FullBackup {
                name: "full".into(),
                files: [("save.dat".into(), Default::default())].into(),
                ..Default::default()
            },
        );
        app.config.restore.path = StrictPath::from(tmp.path());

        edit_backup_comment(&mut app, "Game");
        assert!(app.pending_save.contains_key(&SaveKind::Backup("Game".to_string())));

        // Debounced save() does not flush immediately.
        app.save();
        assert!(app.pending_save.contains_key(&SaveKind::Backup("Game".to_string())));

        // Forced flush persists immediately even within the 1-second debounce window.
        app.flush_all_saves();
        assert!(app.pending_save.is_empty());
        let saved = GameLayout::load(game_path).unwrap();
        assert_eq!(
            Some("x"),
            saved
                .restorable_backups_flattened()
                .remove(0)
                .comment()
                .map(String::as_str)
        );
    }

    #[test]
    fn restore_start_flushes_pending_backup_comment_before_clearing_or_reloading() {
        use crate::scan::layout::{Backup, FullBackup, GameLayout, IndividualMapping};

        let tmp = tempfile::tempdir().unwrap();
        let game_path = StrictPath::from(tmp.path().join("Game"));
        let other_path = StrictPath::from(tmp.path().join("Other"));
        let backup = FullBackup {
            name: "full".into(),
            files: [("save.dat".into(), Default::default())].into(),
            ..Default::default()
        };

        let mut app = app_with_backup(&game_path, backup.clone());
        app.config.restore.path = StrictPath::from(tmp.path());

        let mut other_mapping = IndividualMapping::new("Other".into());
        other_mapping.backups.push_back(backup.clone());
        other_mapping.save(&other_path.joined("mapping.yaml")).unwrap();
        app.restore_screen.log.entries.push(GameListEntry {
            scan_info: ScanInfo {
                game_name: "Other".into(),
                backup: Some(Backup::Full(backup.clone())),
                ..Default::default()
            },
            game_layout: Some(GameLayout::load(other_path.clone()).unwrap()),
            scanned: true,
            ..Default::default()
        });

        edit_backup_comment(&mut app, "Game");
        edit_backup_comment(&mut app, "Other");

        // Switching the selected backup for "Game" flushes "Game"'s comment immediately
        // while keeping "Other"'s debounce timer untouched.
        let _ = app.update(Message::SelectedBackupToRestore {
            game: "Game".to_string(),
            backup: Backup::Full(backup),
        });
        assert!(!app.pending_save.contains_key(&SaveKind::Backup("Game".to_string())));
        assert!(app.pending_save.contains_key(&SaveKind::Backup("Other".to_string())));
        let saved_game = GameLayout::load(game_path).unwrap();
        assert_eq!(
            Some("x"),
            saved_game
                .restorable_backups_flattened()
                .remove(0)
                .comment()
                .map(String::as_str)
        );

        // Full restore preview clears the log, so it flushes remaining pending comments first.
        app.operation = Operation::Idle;
        let _ = app.handle_restore(RestorePhase::Start {
            preview: true,
            games: None,
        });
        assert!(!app.pending_save.contains_key(&SaveKind::Backup("Other".to_string())));
        let saved_other = GameLayout::load(other_path).unwrap();
        assert_eq!(
            Some("x"),
            saved_other
                .restorable_backups_flattened()
                .remove(0)
                .comment()
                .map(String::as_str)
        );
    }

    #[test]
    fn start_sync_cloud_errors_when_monitor_is_unavailable() {
        let mut app = App::default();
        app.config.cloud.remote = Some(crate::cloud::Remote::Custom { id: "remote".into() });
        app.config.cloud.path = "backups".into();
        app.config.apps.rclone.path = StrictPath::new(std::env::current_exe().unwrap().to_string_lossy().into_owned());
        app.rclone_monitor_sender = None;

        let result = app.start_sync_cloud(
            Ok((StrictPath::new("/tmp"), app.config.cloud.path.clone())),
            SyncDirection::Upload,
            Finality::Preview,
            None,
            true,
        );
        assert!(matches!(result, Err(Error::UnableToSynchronizeCloud(_))));
        assert!(app.operation.idle());
    }

    #[test]
    fn cancelled_backup_skips_cloud_sync_and_completes_cleanly() {
        let mut app = App::default();
        app.config.cloud.remote = Some(crate::cloud::Remote::Custom { id: "remote".into() });
        app.config.cloud.path = "backups".into();
        app.operation = Operation::new_backup(Finality::Final, None);
        app.operation.update_integrated_cloud(Finality::Preview);
        app.operation.transition_from_cloud_step(true);
        assert!(app.operation.should_sync_cloud_after());
        app.operation.add_syncable_game("Game".into());
        app.operation_should_cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);

        let _ = app.handle_backup(BackupPhase::CloudSync);

        // Must skip cloud sync and finish cleanly to Idle rather than attempting upload or reporting cloud errors.
        assert!(app.operation.idle());
        assert!(app.modals.is_empty());
    }

    #[test]
    fn rclone_monitor_updates_cloud_sync_modal_beneath_stacked_modal() {
        use crate::{cloud::CloudChange, scan::ScanChange};

        let mut app = App {
            operation: Operation::new_cloud(SyncDirection::Upload, Finality::Preview),
            rclone_monitor_generation: 1,
            modals: vec![
                Modal::ConfirmCloudSync {
                    local: "/local".into(),
                    cloud: "cloud".into(),
                    direction: SyncDirection::Upload,
                    changes: vec![],
                    page: 0,
                    state: CloudModalState::Previewing,
                },
                Modal::NoMissingRoots,
            ],
            ..Default::default()
        };

        let change = CloudChange {
            path: "Game/mapping.yaml".into(),
            change: ScanChange::New,
        };
        let _ = app.update(Message::RcloneMonitor(rclone_monitor::Event::Data(
            1,
            vec![crate::cloud::RcloneProcessEvent::Change(change.clone())],
        )));
        let _ = app.update(Message::RcloneMonitor(rclone_monitor::Event::Succeeded(1)));

        assert!(app.operation.idle());
        match &app.modals[0] {
            Modal::ConfirmCloudSync { changes, state, .. } => {
                assert_eq!(vec![change], *changes);
                assert_eq!(CloudModalState::Previewed, *state);
            }
            other => panic!("expected ConfirmCloudSync, got {other:?}"),
        }
    }

    #[test]
    fn captured_keyboard_events_are_ignored_except_modifiers() {
        let window = iced::window::Id::unique();
        let tab = iced::Event::Keyboard(keyboard::Event::KeyPressed {
            key: keyboard::Key::Named(keyboard::key::Named::Tab),
            modified_key: keyboard::Key::Named(keyboard::key::Named::Tab),
            physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Tab),
            location: keyboard::Location::Standard,
            modifiers: keyboard::Modifiers::empty(),
            text: None,
            repeat: false,
        });
        assert!(App::map_subscription_event(tab.clone(), iced::event::Status::Captured, window).is_none());
        assert!(matches!(
            App::map_subscription_event(tab, iced::event::Status::Ignored, window),
            Some(Message::KeyboardEvent(_))
        ));

        let modifiers = iced::Event::Keyboard(keyboard::Event::ModifiersChanged(keyboard::Modifiers::SHIFT));
        assert!(matches!(
            App::map_subscription_event(modifiers, iced::event::Status::Captured, window),
            Some(Message::KeyboardEvent(_))
        ));
    }
}
