use std::{
    collections::{BTreeSet, HashMap, HashSet},
    sync::Arc,
};

use iced::{Length, widget::text_input};

use crate::{
    cloud::{Remote, RemoteChoice, rclone_monitor},
    gui::{
        icon::Icon,
        modal::{ModalField, ModalInputKind},
    },
    lang::TRANSLATOR,
    prelude::{CommandError, EditAction, Error, Finality, Privacy, RedirectEditActionField, StrictPath, SyncDirection},
    resource::{
        config::{self, Root},
        manifest::{self, Manifest, ManifestUpdate},
    },
    scan::{
        BackupInfo, Launchers, ScanInfo, ScanKind, SteamIndex, SteamShortcuts, game_filter,
        layout::{Backup, BackupLayout, GameLayout},
        registry::RegistryItem,
        semantic::PrefixCandidates,
    },
};

pub const ERROR_ICON: text_input::Icon<iced::Font> = text_input::Icon {
    font: crate::gui::font::ICONS,
    code_point: crate::gui::icon::Icon::Error.as_char(),
    size: None,
    spacing: 5.0,
    side: text_input::Side::Right,
};

#[derive(Clone, Debug, Default)]
pub struct LoadedManifest {
    pub primary: Manifest,
    pub extended: Manifest,
}

impl LoadedManifest {
    pub fn load(config: &config::Config) -> Result<Self, Error> {
        let primary = Manifest::load()?;
        let extended = if config.manifest.enable {
            primary.clone().with_extensions(config)
        } else {
            Manifest::default().with_extensions(config)
        };
        Ok(Self { primary, extended })
    }
}

#[derive(Clone, Debug, Default)]
pub struct Flags {
    pub update_manifest: bool,
    pub custom_game: Option<String>,
    pub start_in_tray: bool,
}

impl Flags {
    pub fn to_activation(&self) -> crate::gui::single_instance::Activation {
        crate::gui::single_instance::Activation {
            custom_game: self.custom_game.clone(),
            show_window: !self.start_in_tray,
        }
    }
}

#[derive(Debug, Clone)]
pub enum BackupPhase {
    Confirm {
        games: Option<GameSelection>,
    },
    Start {
        preview: bool,
        /// Was this backup triggered by a validation check?
        repair: bool,
        /// Jump to the first game in the list after executing.
        jump: bool,
        games: Option<GameSelection>,
    },
    CloudCheck,
    Load,
    RegisterCommands {
        subjects: Vec<String>,
        manifest: Arc<Manifest>,
        layout: Box<BackupLayout>,
        roots: Arc<Vec<Root>>,
        steam: SteamShortcuts,
        steam_index: Arc<SteamIndex>,
        launchers: Launchers,
    },
    GameScanned {
        scan_info: Option<ScanInfo>,
        backup_info: Option<BackupInfo>,
    },
    CloudSync,
    Done,
}

#[derive(Debug, Clone)]
pub enum RestorePhase {
    Confirm {
        games: Option<GameSelection>,
    },
    Start {
        preview: bool,
        games: Option<GameSelection>,
    },
    CloudCheck,
    Load,
    RegisterCommands {
        restorables: Vec<String>,
        layout: BackupLayout,
        prefix_candidates: PrefixCandidates,
    },
    GameScanned {
        scan_info: Option<ScanInfo>,
        backup_info: Option<BackupInfo>,
        game_layout: Box<GameLayout>,
    },
    Done,
}

#[derive(Debug, Clone)]
pub enum ValidatePhase {
    Start,
    Load,
    RegisterCommands {
        subjects: Vec<String>,
        layout: BackupLayout,
    },
    GameScanned {
        game: String,
        valid: bool,
    },
    Done,
}

#[derive(Debug, Clone)]
pub enum WatchEvent {
    Tick,
    RefreshIndex,
    IndexBuilt {
        generation: u64,
        index: Arc<crate::watch::Index>,
    },
    Scanned {
        revision: u64,
        running: Option<BTreeSet<String>>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutomaticBackupOutcome {
    New,
    Updated,
    Unchanged,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LastAutomaticBackup {
    pub games: Vec<String>,
    pub when: chrono::DateTime<chrono::Local>,
    pub outcome: AutomaticBackupOutcome,
}

#[derive(Clone, Debug, Default)]
pub struct WatchStatus {
    pub index_built: bool,
    pub running_games: Vec<String>,
    pub pending_games: Vec<String>,
    pub last_backup: Option<LastAutomaticBackup>,
}

impl WatchStatus {
    pub fn has_display_info(&self) -> bool {
        !self.index_built
            || !self.running_games.is_empty()
            || !self.pending_games.is_empty()
            || self.last_backup.is_some()
    }
}

#[derive(Debug, Clone)]
pub enum Message {
    Ignore,
    SmartSync(crate::gui::smart_sync::Event),
    Activate(crate::gui::single_instance::Activation),
    CloseRequested,
    WindowOpened(iced::window::Id),
    WindowResized(iced::Size),
    WindowClosed(iced::window::Id),
    InitTray {
        startup: bool,
    },
    TrayInitialized {
        startup: bool,
        result: crate::gui::tray::InitResult,
    },
    Tray(crate::gui::tray::Event),
    Exit {
        user: bool,
    },
    Save,
    SystemThemeChanged(iced::theme::Mode),
    CloseModal,
    UpdateTime,
    PruneNotifications,
    TextInputCursorChanged {
        subject: UndoSubject,
        position: usize,
    },
    InsertPlaceholder {
        subject: UndoSubject,
        placeholder: String,
    },
    ConvertToPlaceholder {
        subject: UndoSubject,
    },
    Config {
        event: config::Event,
    },
    CheckAppRelease,
    AppReleaseChecked(Result<crate::metadata::Release, String>),
    UpdateManifest {
        force: bool,
    },
    ManifestUpdated {
        updates: Vec<Result<Option<ManifestUpdate>, Error>>,
        force: bool,
    },
    ManifestLoaded {
        generation: u64,
        result: Option<Result<Box<LoadedManifest>, Error>>,
    },
    Backup(BackupPhase),
    Watch(WatchEvent),
    Restore(RestorePhase),
    ValidateBackups(ValidatePhase),
    CancelOperation,
    FindRoots,
    FoundRoots {
        roots: Option<Vec<Root>>,
        startup: bool,
    },
    ConfirmAddMissingRoots(Vec<Root>),
    SwitchScreen(Screen),
    ToggleGameListEntryExpanded {
        name: String,
    },
    ToggleGameListEntryTreeExpanded {
        name: String,
        keys: Vec<TreeNodeKey>,
    },
    ToggleCustomGameExpanded {
        index: usize,
        expanded: bool,
    },
    Filter {
        event: game_filter::Event,
    },
    BrowseDir(BrowseSubject),
    BrowseFile(BrowseFileSubject),
    SelectedFile(BrowseFileSubject, StrictPath),
    SelectAllGames,
    DeselectAllGames,
    OpenDir {
        path: StrictPath,
    },
    OpenDirSubject(BrowseSubject),
    OpenFileSubject(BrowseFileSubject),
    OpenDirFailure {
        path: StrictPath,
    },
    OpenUrlFailure {
        url: String,
    },
    KeyboardEvent(iced::keyboard::Event),
    SelectedBackupToRestore {
        game: String,
        backup: Backup,
    },
    GameAction {
        action: GameAction,
        game: String,
    },
    UndoRedo(crate::gui::undoable::Action, UndoSubject),
    Scrolled {
        subject: ScrollSubject,
        position: iced::widget::scrollable::AbsoluteOffset,
    },
    Scroll {
        subject: ScrollSubject,
        position: iced::widget::scrollable::AbsoluteOffset,
    },
    ShowGameNotes {
        game: String,
        notes: Vec<manifest::Note>,
    },
    EditedBackupComment {
        game: String,
        action: iced::widget::text_editor::Action,
    },
    FilterDuplicates {
        scan_kind: ScanKind,
        game: Option<String>,
    },
    OpenUrl(String),
    OpenUrlAndCloseModal(String),
    EditedCloudRemote(RemoteChoice),
    ConfigureCloudSuccess(Remote),
    ConfigureCloudFailure(CommandError),
    ConfirmSynchronizeCloud {
        direction: SyncDirection,
    },
    SynchronizeCloud {
        direction: SyncDirection,
        finality: Finality,
    },
    RcloneMonitor(rclone_monitor::Event),
    FinalizeRemote(Remote),
    EditedModalField(ModalField),
    ModalChangePage(usize),
    ShowCustomGame {
        name: String,
    },
    ShowScanActiveGames,
    CopyText(String),
    OpenRegistry(RegistryItem),
}

impl Message {
    pub fn browsed_dir(subject: BrowseSubject, choice: Option<std::path::PathBuf>) -> Self {
        match choice {
            Some(path) => match subject {
                BrowseSubject::BackupTarget => config::Event::BackupTarget(crate::path::render_pathbuf(&path)),
                BrowseSubject::RestoreSource => config::Event::RestoreSource(crate::path::render_pathbuf(&path)),
                BrowseSubject::Root(i) => config::Event::Root(EditAction::Change(
                    i,
                    globetter::Pattern::escape(&crate::path::render_pathbuf(&path)),
                )),
                BrowseSubject::RedirectSource(i) => config::Event::Redirect(
                    EditAction::Change(i, crate::path::render_pathbuf(&path)),
                    Some(RedirectEditActionField::Source),
                ),
                BrowseSubject::RedirectTarget(i) => config::Event::Redirect(
                    EditAction::Change(i, crate::path::render_pathbuf(&path)),
                    Some(RedirectEditActionField::Target),
                ),
                BrowseSubject::CustomGameFile(i, j) => {
                    return Self::picked_custom_game_path(i, j, &crate::path::render_pathbuf(&path));
                }
                BrowseSubject::BackupFilterIgnoredPath(i) => config::Event::BackupFilterIgnoredPath(
                    EditAction::Change(i, globset::escape(&crate::path::render_pathbuf(&path))),
                ),
            }
            .into(),
            None => Message::Ignore,
        }
    }

    pub fn picked_custom_game_path(game: usize, row: usize, path: &str) -> Self {
        config::Event::CustomGameFile(game, EditAction::Change(row, globetter::Pattern::escape(path))).into()
    }

    pub fn browsed_file(subject: BrowseFileSubject, choice: Option<std::path::PathBuf>) -> Self {
        match choice {
            Some(path) => Message::SelectedFile(subject, StrictPath::from(path)),
            None => Message::Ignore,
        }
    }

    pub fn config<T>(convert: impl Fn(T) -> config::Event) -> impl Fn(T) -> Self {
        move |value: T| Self::Config { event: convert(value) }
    }

    pub fn config2<T, T2>(convert: impl Fn(T, T2) -> config::Event) -> impl Fn(T, T2) -> Self {
        move |v1: T, v2: T2| Self::Config { event: convert(v1, v2) }
    }
}

impl From<config::Event> for Message {
    fn from(event: config::Event) -> Self {
        Self::Config { event }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GameSelection {
    Single { game: String },
    Group { games: HashSet<String> },
}

impl GameSelection {
    pub fn single(game: String) -> Self {
        Self::Single { game }
    }

    pub fn group(games: HashSet<String>) -> Self {
        Self::Group { games }
    }

    pub fn is_single(&self) -> bool {
        matches!(self, Self::Single { .. })
    }

    pub fn contains(&self, query: &str) -> bool {
        match self {
            Self::Single { game } => game == query,
            Self::Group { games } => games.contains(query),
        }
    }

    pub fn is_empty(&self) -> bool {
        match self {
            Self::Single { .. } => false,
            Self::Group { games } => games.is_empty(),
        }
    }

    pub fn iter<'a>(&'a self) -> Box<dyn Iterator<Item = &'a String> + 'a> {
        match self {
            Self::Single { game } => Box::new(std::iter::once(game)),
            Self::Group { games } => Box::new(games.iter()),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Operation {
    #[default]
    Idle,
    Backup {
        finality: Finality,
        cancelling: bool,
        checking_cloud: bool,
        syncing_cloud: bool,
        should_sync_cloud_after: bool,
        games: Option<GameSelection>,
        errors: Vec<Error>,
        cloud_changes: i64,
        force_new_full_backup: bool,
        syncable_games: HashSet<String>,
        active_games: HashMap<String, chrono::DateTime<chrono::Utc>>,
        failed_entries: bool,
    },
    Restore {
        finality: Finality,
        cancelling: bool,
        checking_cloud: bool,
        games: Option<GameSelection>,
        errors: Vec<Error>,
        cloud_changes: i64,
        active_games: HashMap<String, chrono::DateTime<chrono::Utc>>,
        failed_entries: bool,
    },
    ValidateBackups {
        cancelling: bool,
        faulty_games: BTreeSet<String>,
        active_games: HashMap<String, chrono::DateTime<chrono::Utc>>,
    },
    Cloud {
        direction: SyncDirection,
        finality: Finality,
        cancelling: bool,
        errors: Vec<Error>,
        cloud_changes: i64,
    },
}

impl Operation {
    pub fn idle(&self) -> bool {
        matches!(self, Self::Idle)
    }

    pub fn new_backup(finality: Finality, games: Option<GameSelection>) -> Self {
        Self::Backup {
            finality,
            cancelling: false,
            checking_cloud: false,
            syncing_cloud: false,
            should_sync_cloud_after: false,
            games,
            errors: vec![],
            cloud_changes: 0,
            force_new_full_backup: false,
            syncable_games: HashSet::new(),
            active_games: HashMap::new(),
            failed_entries: false,
        }
    }

    pub fn new_restore(finality: Finality, games: Option<GameSelection>) -> Self {
        Self::Restore {
            finality,
            cancelling: false,
            checking_cloud: false,
            games,
            errors: vec![],
            cloud_changes: 0,
            active_games: HashMap::new(),
            failed_entries: false,
        }
    }

    pub fn new_validate_backups() -> Self {
        Self::ValidateBackups {
            cancelling: false,
            faulty_games: Default::default(),
            active_games: HashMap::new(),
        }
    }

    pub fn new_cloud(direction: SyncDirection, finality: Finality) -> Self {
        Self::Cloud {
            direction,
            finality,
            cancelling: false,
            errors: vec![],
            cloud_changes: 0,
        }
    }

    pub fn preview(&self) -> bool {
        match self {
            Operation::Idle => true,
            Operation::Backup { finality, .. } => finality.preview(),
            Operation::Restore { finality, .. } => finality.preview(),
            Operation::ValidateBackups { .. } => true,
            Operation::Cloud { finality, .. } => finality.preview(),
        }
    }

    pub fn full(&self) -> bool {
        match self {
            Operation::Idle => false,
            Operation::Backup { games, .. } => games.is_none(),
            Operation::Restore { games, .. } => games.is_none(),
            Operation::ValidateBackups { .. } => true,
            Operation::Cloud { .. } => true,
        }
    }

    pub fn games(&self) -> Option<&GameSelection> {
        match self {
            Operation::Idle => None,
            Operation::Backup { games, .. } => games.as_ref(),
            Operation::Restore { games, .. } => games.as_ref(),
            Operation::ValidateBackups { .. } => None,
            Operation::Cloud { .. } => None,
        }
    }

    pub fn games_specified(&self) -> bool {
        match self {
            Operation::Idle => false,
            Operation::Backup { games, .. } => games.as_ref().is_some_and(|xs| !xs.is_empty()),
            Operation::Restore { games, .. } => games.as_ref().is_some_and(|xs| !xs.is_empty()),
            Operation::ValidateBackups { .. } => false,
            Operation::Cloud { .. } => false,
        }
    }

    pub fn flag_cancel(&mut self) {
        match self {
            Operation::Idle => (),
            Operation::Backup { cancelling, .. } => *cancelling = true,
            Operation::Restore { cancelling, .. } => *cancelling = true,
            Operation::ValidateBackups { cancelling, .. } => *cancelling = true,
            Operation::Cloud { cancelling, .. } => *cancelling = true,
        }
    }

    pub fn flag_failed_entries(&mut self) {
        match self {
            Operation::Backup { failed_entries, .. } | Operation::Restore { failed_entries, .. } => {
                *failed_entries = true;
            }
            Operation::Idle | Operation::ValidateBackups { .. } | Operation::Cloud { .. } => (),
        }
    }

    pub fn failed_entries(&self) -> bool {
        match self {
            Operation::Backup { failed_entries, .. } | Operation::Restore { failed_entries, .. } => *failed_entries,
            Operation::Idle | Operation::ValidateBackups { .. } | Operation::Cloud { .. } => false,
        }
    }

    pub fn errors(&self) -> Option<&Vec<Error>> {
        match self {
            Operation::Idle => None,
            Operation::Backup { errors, .. } => Some(errors),
            Operation::Restore { errors, .. } => Some(errors),
            Operation::ValidateBackups { .. } => None,
            Operation::Cloud { errors, .. } => Some(errors),
        }
    }

    pub fn push_error(&mut self, error: Error) {
        match self {
            Operation::Idle => (),
            Operation::Backup { errors, .. } => errors.push(error),
            Operation::Restore { errors, .. } => errors.push(error),
            Operation::ValidateBackups { .. } => (),
            Operation::Cloud { errors, .. } => errors.push(error),
        }
    }

    pub fn update_integrated_cloud(&mut self, finality: Finality) {
        match self {
            Operation::Idle => (),
            Operation::Backup {
                checking_cloud,
                syncing_cloud,
                ..
            } => match finality {
                Finality::Preview => *checking_cloud = true,
                Finality::Final => *syncing_cloud = true,
            },
            Operation::Restore { checking_cloud, .. } => match finality {
                Finality::Preview => *checking_cloud = true,
                Finality::Final => (),
            },
            Operation::ValidateBackups { .. } => (),
            Operation::Cloud { .. } => (),
        }
    }

    pub fn transition_from_cloud_step(&mut self, synced: bool) {
        let preview = self.preview();

        match self {
            Operation::Idle => (),
            Operation::Backup {
                checking_cloud,
                syncing_cloud,
                should_sync_cloud_after,
                ..
            } => {
                if *checking_cloud {
                    *checking_cloud = false;
                    *should_sync_cloud_after = synced && !preview;
                    if !synced {
                        self.push_error(Error::CloudConflict);
                    }
                } else if *syncing_cloud {
                    *syncing_cloud = false;
                }
            }
            Operation::Restore { checking_cloud, .. } => {
                if *checking_cloud {
                    *checking_cloud = false;
                }
            }
            Operation::ValidateBackups { .. } => (),
            Operation::Cloud { .. } => (),
        }
    }

    pub fn is_cloud_active(&self) -> bool {
        match self {
            Operation::Idle => false,
            Operation::Backup {
                checking_cloud,
                syncing_cloud,
                ..
            } => *checking_cloud || *syncing_cloud,
            Operation::Restore { checking_cloud, .. } => *checking_cloud,
            Operation::ValidateBackups { .. } => false,
            Operation::Cloud { .. } => true,
        }
    }

    pub fn integrated_checking_cloud(&self) -> bool {
        match self {
            Operation::Idle => false,
            Operation::Backup { checking_cloud, .. } => *checking_cloud,
            Operation::Restore { checking_cloud, .. } => *checking_cloud,
            Operation::ValidateBackups { .. } => false,
            Operation::Cloud { .. } => false,
        }
    }

    pub fn integrated_syncing_cloud(&self) -> bool {
        match self {
            Operation::Idle => false,
            Operation::Backup { syncing_cloud, .. } => *syncing_cloud,
            Operation::Restore { .. } => false,
            Operation::ValidateBackups { .. } => false,
            Operation::Cloud { .. } => false,
        }
    }

    pub fn should_sync_cloud_after(&self) -> bool {
        match self {
            Operation::Idle => false,
            Operation::Backup {
                should_sync_cloud_after,
                ..
            } => *should_sync_cloud_after,
            Operation::Restore { .. } => false,
            Operation::ValidateBackups { .. } => false,
            Operation::Cloud { .. } => false,
        }
    }

    pub fn cloud_changes(&self) -> i64 {
        match self {
            Operation::Idle => 0,
            Operation::Backup { cloud_changes, .. } => *cloud_changes,
            Operation::Restore { cloud_changes, .. } => *cloud_changes,
            Operation::ValidateBackups { .. } => 0,
            Operation::Cloud { cloud_changes, .. } => *cloud_changes,
        }
    }

    pub fn add_cloud_change(&mut self) {
        match self {
            Operation::Idle => (),
            Operation::Backup { cloud_changes, .. } => *cloud_changes += 1,
            Operation::Restore { cloud_changes, .. } => *cloud_changes += 1,
            Operation::ValidateBackups { .. } => (),
            Operation::Cloud { cloud_changes, .. } => *cloud_changes += 1,
        }
    }

    pub fn should_force_new_full_backups(&mut self) -> bool {
        match self {
            Operation::Idle => false,
            Operation::Backup {
                force_new_full_backup, ..
            } => *force_new_full_backup,
            Operation::Restore { .. } => false,
            Operation::ValidateBackups { .. } => false,
            Operation::Cloud { .. } => false,
        }
    }

    pub fn set_force_new_full_backups(&mut self, value: bool) {
        match self {
            Operation::Idle => (),
            Operation::Backup {
                force_new_full_backup, ..
            } => *force_new_full_backup = value,
            Operation::Restore { .. } => (),
            Operation::ValidateBackups { .. } => (),
            Operation::Cloud { .. } => (),
        }
    }

    pub fn syncable_games(&self) -> Option<&HashSet<String>> {
        match self {
            Operation::Idle => None,
            Operation::Backup { syncable_games, .. } => Some(syncable_games),
            Operation::Restore { .. } => None,
            Operation::ValidateBackups { .. } => None,
            Operation::Cloud { .. } => None,
        }
    }

    pub fn add_syncable_game(&mut self, title: String) {
        match self {
            Operation::Idle => {}
            Operation::Backup { syncable_games, .. } => {
                syncable_games.insert(title);
            }
            Operation::Restore { .. } => {}
            Operation::ValidateBackups { .. } => {}
            Operation::Cloud { .. } => {}
        }
    }

    pub fn active_games(&self) -> Option<&HashMap<String, chrono::DateTime<chrono::Utc>>> {
        match self {
            Operation::Idle => None,
            Operation::Backup { active_games, .. } => Some(active_games),
            Operation::Restore { active_games, .. } => Some(active_games),
            Operation::ValidateBackups { active_games, .. } => Some(active_games),
            Operation::Cloud { .. } => None,
        }
    }

    pub fn add_active_game(&mut self, title: String) {
        match self {
            Operation::Idle | Operation::Cloud { .. } => {}
            Operation::Backup { active_games, .. }
            | Operation::Restore { active_games, .. }
            | Operation::ValidateBackups { active_games, .. } => {
                active_games.insert(title, chrono::Utc::now());
            }
        }
    }

    pub fn remove_active_game(&mut self, title: &str) {
        match self {
            Operation::Idle | Operation::Cloud { .. } => {}
            Operation::Backup { active_games, .. }
            | Operation::Restore { active_games, .. }
            | Operation::ValidateBackups { active_games, .. } => {
                active_games.remove(title);
            }
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    #[default]
    Backup,
    Restore,
    CustomGames,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowseSubject {
    BackupTarget,
    RestoreSource,
    Root(usize),
    RedirectSource(usize),
    RedirectTarget(usize),
    CustomGameFile(usize, usize),
    BackupFilterIgnoredPath(usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowseFileSubject {
    RcloneExecutable,
    RootLutrisDatabase(usize),
    SecondaryManifest(usize),
    CustomGameExecutable(usize, usize),
    CustomGameFile(usize, usize),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum UndoSubject {
    BackupTarget,
    RestoreSource,
    BackupSearchGameName,
    RestoreSearchGameName,
    CustomGamesSearchGameName,
    RootPath(usize),
    RootLutrisDatabase(usize),
    SecondaryManifest(usize),
    RedirectSource(usize),
    RedirectTarget(usize),
    CustomGameName(usize),
    CustomGameAlias(usize),
    CustomGameFile(usize, usize),
    CustomGameRegistry(usize, usize),
    CustomGameInstallDir(usize, usize),
    CustomGameWinePrefix(usize, usize),
    CustomGameExecutable(usize, usize),
    BackupFilterIgnoredPath(usize),
    BackupFilterIgnoredRegistry(usize),
    RcloneExecutable,
    RcloneArguments,
    CloudRemoteId,
    CloudPath,
    ModalField(ModalInputKind),
    BackupComment(String),
}

impl UndoSubject {
    pub fn input_id(&self) -> iced::widget::Id {
        format!("text-input-{self:?}").into()
    }

    pub fn invalidates_watch(&self) -> bool {
        match self {
            UndoSubject::BackupTarget
            | UndoSubject::RootPath(_)
            | UndoSubject::RootLutrisDatabase(_)
            | UndoSubject::SecondaryManifest(_)
            | UndoSubject::CustomGameName(_)
            | UndoSubject::CustomGameAlias(_)
            | UndoSubject::CustomGameFile(_, _)
            | UndoSubject::CustomGameRegistry(_, _)
            | UndoSubject::CustomGameInstallDir(_, _)
            | UndoSubject::CustomGameWinePrefix(_, _)
            | UndoSubject::CustomGameExecutable(_, _) => true,
            UndoSubject::RestoreSource
            | UndoSubject::BackupSearchGameName
            | UndoSubject::RestoreSearchGameName
            | UndoSubject::CustomGamesSearchGameName
            | UndoSubject::RedirectSource(_)
            | UndoSubject::RedirectTarget(_)
            | UndoSubject::BackupFilterIgnoredPath(_)
            | UndoSubject::BackupFilterIgnoredRegistry(_)
            | UndoSubject::RcloneExecutable
            | UndoSubject::RcloneArguments
            | UndoSubject::CloudRemoteId
            | UndoSubject::CloudPath
            | UndoSubject::ModalField(_)
            | UndoSubject::BackupComment(_) => false,
        }
    }

    pub fn privacy(&self) -> Privacy {
        match self {
            UndoSubject::BackupTarget
            | UndoSubject::RestoreSource
            | UndoSubject::BackupSearchGameName
            | UndoSubject::RestoreSearchGameName
            | UndoSubject::CustomGamesSearchGameName
            | UndoSubject::RootPath(_)
            | UndoSubject::RootLutrisDatabase(_)
            | UndoSubject::SecondaryManifest(_)
            | UndoSubject::RedirectSource(_)
            | UndoSubject::RedirectTarget(_)
            | UndoSubject::CustomGameName(_)
            | UndoSubject::CustomGameAlias(_)
            | UndoSubject::CustomGameFile(_, _)
            | UndoSubject::CustomGameRegistry(_, _)
            | UndoSubject::CustomGameInstallDir(_, _)
            | UndoSubject::CustomGameWinePrefix(_, _)
            | UndoSubject::CustomGameExecutable(_, _)
            | UndoSubject::BackupFilterIgnoredPath(_)
            | UndoSubject::BackupFilterIgnoredRegistry(_)
            | UndoSubject::RcloneExecutable
            | UndoSubject::RcloneArguments
            | UndoSubject::CloudRemoteId
            | UndoSubject::CloudPath
            | UndoSubject::BackupComment(_) => Privacy::Public,
            UndoSubject::ModalField(field) => match field {
                ModalInputKind::Url | ModalInputKind::Host | ModalInputKind::Port | ModalInputKind::Username => {
                    Privacy::Public
                }
                ModalInputKind::Password => Privacy::Private,
            },
        }
    }
}

#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq)]
pub enum ScrollSubject {
    Backup,
    Restore,
    CustomGames,
    Other,
    Modal,
}

impl ScrollSubject {
    pub fn game_list(scan_kind: ScanKind) -> Self {
        match scan_kind {
            ScanKind::Backup => Self::Backup,
            ScanKind::Restore => Self::Restore,
        }
    }

    pub fn id(&self) -> iced::widget::Id {
        match self {
            Self::Backup => crate::gui::widget::id::backup_scroll(),
            Self::Restore => crate::gui::widget::id::restore_scroll(),
            Self::CustomGames => crate::gui::widget::id::custom_games_scroll(),
            Self::Other => crate::gui::widget::id::other_scroll(),
            Self::Modal => crate::gui::widget::id::modal_scroll(),
        }
    }

    pub fn into_widget<'a>(
        self,
        content: impl Into<crate::gui::widget::Element<'a>>,
    ) -> crate::gui::widget::Scrollable<'a> {
        crate::gui::widget::Scrollable::new(content)
            .height(Length::Fill)
            .class(crate::gui::style::Scrollable)
            .id(self.id())
            .on_scroll(move |viewport| Message::Scrolled {
                subject: self,
                position: viewport.absolute_offset(),
            })
    }
}

impl From<Screen> for ScrollSubject {
    fn from(value: Screen) -> Self {
        match value {
            Screen::Backup => Self::Backup,
            Screen::Restore => Self::Restore,
            Screen::CustomGames => Self::CustomGames,
            Screen::Other => Self::Other,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GameAction {
    Customize,
    PreviewBackup,
    Backup { confirm: bool },
    PreviewRestore,
    Restore { confirm: bool },
    Wiki,
    Comment,
    Lock,
    Unlock,
    MakeAlias,
}

impl GameAction {
    pub fn options(
        scan_kind: ScanKind,
        operating: bool,
        customized: bool,
        invented: bool,
        has_backups: bool,
        locked: bool,
    ) -> Vec<Self> {
        let mut options = vec![];

        if !operating {
            match scan_kind {
                ScanKind::Backup => {
                    options.push(Self::PreviewBackup);
                    options.push(Self::Backup { confirm: true });
                }
                ScanKind::Restore => {
                    options.push(Self::PreviewRestore);
                    options.push(Self::Restore { confirm: true });
                }
            }
        }

        if scan_kind.is_backup() && !customized {
            options.push(Self::Customize);
        }

        options.push(Self::MakeAlias);

        if scan_kind.is_restore() && has_backups && !operating {
            options.push(Self::Comment);
            options.push(if locked { Self::Unlock } else { Self::Lock });
        }

        if !invented {
            options.push(Self::Wiki);
        }

        options
    }

    pub fn icon(&self) -> Icon {
        match self {
            GameAction::Backup { confirm } | GameAction::Restore { confirm } => {
                if *confirm {
                    Icon::PlayCircleOutline
                } else {
                    Icon::FastForward
                }
            }
            GameAction::PreviewBackup | GameAction::PreviewRestore => Icon::Refresh,
            GameAction::Customize => Icon::Edit,
            GameAction::Wiki => Icon::Language,
            GameAction::Comment => Icon::Comment,
            GameAction::Lock => Icon::Lock,
            GameAction::Unlock => Icon::LockOpen,
            GameAction::MakeAlias => Icon::Edit,
        }
    }
}

impl ToString for GameAction {
    fn to_string(&self) -> String {
        match self {
            Self::PreviewBackup | Self::PreviewRestore => TRANSLATOR.preview_button(),
            Self::Backup { confirm } => {
                if *confirm {
                    TRANSLATOR.backup_button()
                } else {
                    TRANSLATOR.backup_button_no_confirmation()
                }
            }
            Self::Restore { confirm } => {
                if *confirm {
                    TRANSLATOR.restore_button()
                } else {
                    TRANSLATOR.restore_button_no_confirmation()
                }
            }
            Self::Customize => TRANSLATOR.customize_button(),
            Self::Wiki => TRANSLATOR.pcgamingwiki(),
            Self::Comment => TRANSLATOR.comment_button(),
            Self::Lock => TRANSLATOR.lock_button(),
            Self::Unlock => TRANSLATOR.unlock_button(),
            Self::MakeAlias => TRANSLATOR.alias_label(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum TreeNodeKey {
    File(String),
    RegistryKey(String),
    RegistryValue(String),
}

impl TreeNodeKey {
    pub fn raw(&self) -> &str {
        match self {
            Self::File(x) => x,
            Self::RegistryKey(x) => x,
            Self::RegistryValue(x) => x,
        }
    }
}

fn split_path_segments(path: &str) -> Vec<&str> {
    let mut segments = Vec::new();
    if path.starts_with('/') {
        segments.push("");
    }
    for part in path.split('/') {
        if !part.is_empty() {
            segments.push(part);
        }
    }
    segments
}

fn convert_path_to_placeholder_with(path: &str, candidates: &[(&str, &str)], case_sensitive: bool) -> Option<String> {
    let trimmed = path.trim();
    if trimmed.is_empty() || trimmed.starts_with('<') {
        return None;
    }

    let normalized = trimmed.replace('\\', "/");
    let path_segs = split_path_segments(&normalized);
    if path_segs.is_empty() {
        return None;
    }

    let mut best: Option<(usize, &str)> = None;
    for &(prefix, placeholder) in candidates {
        let prefix_norm = prefix.trim().replace('\\', "/");
        let prefix_segs = split_path_segments(&prefix_norm);
        if prefix_segs.is_empty() || prefix_segs == [""] || prefix_segs.len() > path_segs.len() {
            continue;
        }

        let matches = path_segs.iter().zip(&prefix_segs).all(|(a, b)| {
            if case_sensitive {
                a == b
            } else {
                a.to_lowercase() == b.to_lowercase()
            }
        });
        if matches && best.is_none_or(|(best_len, _)| prefix_segs.len() > best_len) {
            best = Some((prefix_segs.len(), placeholder));
        }
    }

    let (prefix_len, placeholder) = best?;
    let tail = &path_segs[prefix_len..];
    if tail.is_empty() {
        Some(placeholder.to_string())
    } else {
        Some(format!("{placeholder}/{}", tail.join("/")))
    }
}

pub fn convert_path_to_placeholder(path: &str) -> Option<String> {
    use crate::{
        path::CommonPath,
        resource::manifest::{Os, placeholder},
    };

    fn push_common(candidates: &mut Vec<(String, &'static str)>, common: CommonPath, token: &'static str) {
        if let Some(raw) = common.get() {
            candidates.push((raw.to_string(), token));
        }
        if let Some(globbable) = common.get_globbable()
            && Some(globbable) != common.get()
        {
            candidates.push((globbable.to_string(), token));
        }
    }

    let mut candidates: Vec<(String, &'static str)> = Vec::new();

    if Os::HOST == Os::Windows {
        push_common(
            &mut candidates,
            CommonPath::DataLocalLow,
            placeholder::WIN_LOCAL_APP_DATA_LOW,
        );
        push_common(&mut candidates, CommonPath::DataLocal, placeholder::WIN_LOCAL_APP_DATA);
        push_common(&mut candidates, CommonPath::Data, placeholder::WIN_APP_DATA);
        push_common(&mut candidates, CommonPath::Document, placeholder::WIN_DOCUMENTS);
        push_common(&mut candidates, CommonPath::SavedGames, "<home>/Saved Games");
        push_common(&mut candidates, CommonPath::Public, placeholder::WIN_PUBLIC);
        candidates.push(("C:/ProgramData".to_string(), placeholder::WIN_PROGRAM_DATA));
        candidates.push(("C:/Windows".to_string(), placeholder::WIN_DIR));
        push_common(&mut candidates, CommonPath::Home, placeholder::HOME);
    } else {
        push_common(&mut candidates, CommonPath::Data, placeholder::XDG_DATA);
        push_common(&mut candidates, CommonPath::Config, placeholder::XDG_CONFIG);
        push_common(&mut candidates, CommonPath::Home, placeholder::HOME);
    }

    let candidate_refs: Vec<(&str, &str)> = candidates.iter().map(|(p, t)| (p.as_str(), *t)).collect();
    convert_path_to_placeholder_with(path, &candidate_refs, Os::HOST.is_case_sensitive())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use pretty_assertions::assert_eq;
    use velcro::hash_set;

    use super::*;

    #[test]
    fn operation_lifecycle_predicates_and_cancel() {
        let mut idle = Operation::Idle;
        assert!(idle.idle());
        assert!(idle.preview());
        assert!(!idle.full());
        assert_eq!(idle.games(), None);
        assert!(!idle.games_specified());
        assert!(!idle.is_cloud_active());
        assert_eq!(idle.errors(), None);
        assert_eq!(idle.cloud_changes(), 0);
        assert_eq!(idle.syncable_games(), None);
        assert!(!idle.should_force_new_full_backups());
        idle.flag_cancel();
        idle.push_error(Error::CloudConflict);
        idle.add_cloud_change();
        idle.set_force_new_full_backups(true);
        idle.add_syncable_game("g1".to_string());
        assert_eq!(idle, Operation::Idle);

        let mut backup_full_preview = Operation::new_backup(Finality::Preview, None);
        assert!(!backup_full_preview.idle());
        assert!(backup_full_preview.preview());
        assert!(backup_full_preview.full());
        assert_eq!(backup_full_preview.games(), None);
        assert!(!backup_full_preview.games_specified());
        backup_full_preview.set_force_new_full_backups(true);
        assert!(backup_full_preview.should_force_new_full_backups());
        backup_full_preview.add_syncable_game("g1".to_string());
        assert_eq!(backup_full_preview.syncable_games(), Some(&hash_set!["g1".to_string()]));
        backup_full_preview.add_cloud_change();
        assert_eq!(backup_full_preview.cloud_changes(), 1);
        backup_full_preview.flag_cancel();
        assert!(matches!(
            backup_full_preview,
            Operation::Backup { cancelling: true, .. }
        ));

        let backup_empty_group = Operation::new_backup(Finality::Final, Some(GameSelection::group(HashSet::new())));
        assert!(!backup_empty_group.preview());
        assert!(!backup_empty_group.full());
        assert!(!backup_empty_group.games_specified());

        let single = GameSelection::single("g1".to_string());
        let backup_single = Operation::new_backup(Finality::Final, Some(single.clone()));
        assert!(!backup_single.preview());
        assert!(!backup_single.full());
        assert!(backup_single.games_specified());
        assert_eq!(backup_single.games(), Some(&single));

        let mut restore_full = Operation::new_restore(Finality::Final, None);
        assert!(!restore_full.idle());
        assert!(!restore_full.preview());
        assert!(restore_full.full());
        assert!(!restore_full.games_specified());
        restore_full.add_cloud_change();
        assert_eq!(restore_full.cloud_changes(), 1);
        restore_full.push_error(Error::CloudConflict);
        assert_eq!(restore_full.errors(), Some(&vec![Error::CloudConflict]));
        restore_full.flag_cancel();
        assert!(matches!(restore_full, Operation::Restore { cancelling: true, .. }));

        let restore_empty_group = Operation::new_restore(Finality::Preview, Some(GameSelection::group(HashSet::new())));
        assert!(restore_empty_group.preview());
        assert!(!restore_empty_group.full());
        assert!(!restore_empty_group.games_specified());

        let restore_single = Operation::new_restore(Finality::Preview, Some(single.clone()));
        assert!(restore_single.games_specified());
        assert_eq!(restore_single.games(), Some(&single));

        let mut validate = Operation::new_validate_backups();
        assert!(!validate.idle());
        assert!(validate.preview());
        assert!(validate.full());
        assert_eq!(validate.games(), None);
        assert!(!validate.games_specified());
        assert!(!validate.is_cloud_active());
        assert_eq!(validate.errors(), None);
        validate.flag_cancel();
        assert!(matches!(validate, Operation::ValidateBackups { cancelling: true, .. }));

        let mut cloud_preview = Operation::new_cloud(SyncDirection::Upload, Finality::Preview);
        assert!(!cloud_preview.idle());
        assert!(cloud_preview.preview());
        assert!(cloud_preview.full());
        assert_eq!(cloud_preview.games(), None);
        assert!(!cloud_preview.games_specified());
        assert!(cloud_preview.is_cloud_active());
        assert!(!cloud_preview.integrated_checking_cloud());
        assert!(!cloud_preview.integrated_syncing_cloud());
        cloud_preview.add_cloud_change();
        assert_eq!(cloud_preview.cloud_changes(), 1);
        cloud_preview.push_error(Error::CloudNotConfigured);
        assert_eq!(cloud_preview.errors(), Some(&vec![Error::CloudNotConfigured]));
        cloud_preview.flag_cancel();
        assert!(matches!(cloud_preview, Operation::Cloud { cancelling: true, .. }));

        let cloud_final = Operation::new_cloud(SyncDirection::Download, Finality::Final);
        assert!(!cloud_final.preview());
    }

    #[test]
    fn operation_integrated_cloud_state_machine() {
        // Final backup: check cloud (synced) -> should_sync_cloud_after -> sync cloud -> done.
        let mut op = Operation::new_backup(Finality::Final, None);
        assert!(!op.is_cloud_active());
        assert!(!op.integrated_checking_cloud());
        assert!(!op.integrated_syncing_cloud());
        assert!(!op.should_sync_cloud_after());

        // Transition while neither checking nor syncing is a no-op.
        op.transition_from_cloud_step(false);
        assert_eq!(op.errors(), Some(&vec![]));

        op.update_integrated_cloud(Finality::Preview);
        assert!(op.is_cloud_active());
        assert!(op.integrated_checking_cloud());
        assert!(!op.integrated_syncing_cloud());

        op.transition_from_cloud_step(true);
        assert!(!op.is_cloud_active());
        assert!(!op.integrated_checking_cloud());
        assert!(op.should_sync_cloud_after());
        assert_eq!(op.errors(), Some(&vec![]));

        op.update_integrated_cloud(Finality::Final);
        assert!(op.is_cloud_active());
        assert!(!op.integrated_checking_cloud());
        assert!(op.integrated_syncing_cloud());

        // Finishing the sync step clears syncing_cloud without pushing CloudConflict.
        op.transition_from_cloud_step(false);
        assert!(!op.is_cloud_active());
        assert!(!op.integrated_syncing_cloud());
        assert_eq!(op.errors(), Some(&vec![]));

        // Final backup: cloud conflict during check records error and disables post-sync.
        let mut conflict = Operation::new_backup(Finality::Final, None);
        conflict.update_integrated_cloud(Finality::Preview);
        conflict.transition_from_cloud_step(false);
        assert!(!conflict.is_cloud_active());
        assert!(!conflict.should_sync_cloud_after());
        assert_eq!(conflict.errors(), Some(&vec![Error::CloudConflict]));

        // Preview backup: synced check still keeps should_sync_cloud_after false.
        let mut preview = Operation::new_backup(Finality::Preview, None);
        preview.update_integrated_cloud(Finality::Preview);
        preview.transition_from_cloud_step(true);
        assert!(!preview.is_cloud_active());
        assert!(!preview.should_sync_cloud_after());
        assert_eq!(preview.errors(), Some(&vec![]));

        preview.update_integrated_cloud(Finality::Preview);
        preview.transition_from_cloud_step(false);
        assert!(!preview.should_sync_cloud_after());
        assert_eq!(preview.errors(), Some(&vec![Error::CloudConflict]));

        // Restore: Finality::Final does nothing; Finality::Preview sets checking_cloud.
        let mut restore = Operation::new_restore(Finality::Final, None);
        restore.update_integrated_cloud(Finality::Final);
        assert!(!restore.is_cloud_active());

        restore.update_integrated_cloud(Finality::Preview);
        assert!(restore.is_cloud_active());
        assert!(restore.integrated_checking_cloud());
        assert!(!restore.integrated_syncing_cloud());
        restore.transition_from_cloud_step(false);
        assert!(!restore.is_cloud_active());
        assert!(!restore.integrated_checking_cloud());
        assert_eq!(restore.errors(), Some(&vec![]));

        // Idle, ValidateBackups, and Cloud ignore integrated cloud transitions.
        let mut idle = Operation::Idle;
        idle.update_integrated_cloud(Finality::Preview);
        idle.transition_from_cloud_step(false);
        assert!(!idle.is_cloud_active());

        let mut validate = Operation::new_validate_backups();
        validate.update_integrated_cloud(Finality::Preview);
        validate.transition_from_cloud_step(false);
        assert!(!validate.is_cloud_active());

        let mut cloud = Operation::new_cloud(SyncDirection::Upload, Finality::Final);
        cloud.update_integrated_cloud(Finality::Preview);
        cloud.transition_from_cloud_step(false);
        assert!(cloud.is_cloud_active());
    }

    #[test]
    fn operation_active_games_tracking() {
        let mut idle = Operation::Idle;
        assert!(idle.active_games().is_none());
        idle.add_active_game("g1".to_string());
        idle.remove_active_game("g1");
        assert!(idle.active_games().is_none());

        let mut cloud = Operation::new_cloud(SyncDirection::Upload, Finality::Final);
        assert!(cloud.active_games().is_none());
        cloud.add_active_game("g1".to_string());
        cloud.remove_active_game("g1");
        assert!(cloud.active_games().is_none());

        for mut op in [
            Operation::new_backup(Finality::Preview, None),
            Operation::new_restore(Finality::Preview, None),
            Operation::new_validate_backups(),
        ] {
            assert_eq!(op.active_games().map(|x| x.len()), Some(0));
            op.add_active_game("g1".to_string());
            op.add_active_game("g2".to_string());
            assert!(
                op.active_games()
                    .is_some_and(|x| x.contains_key("g1") && x.contains_key("g2"))
            );
            op.remove_active_game("g1");
            assert!(
                op.active_games()
                    .is_some_and(|x| !x.contains_key("g1") && x.contains_key("g2"))
            );
        }
    }

    #[test]
    fn game_selection_methods() {
        let single = GameSelection::single("Alpha".to_string());
        assert!(single.is_single());
        assert!(!single.is_empty());
        assert!(single.contains("Alpha"));
        assert!(!single.contains("Beta"));
        assert_eq!(single.iter().cloned().collect::<Vec<_>>(), vec!["Alpha".to_string()]);

        let empty_group = GameSelection::group(HashSet::new());
        assert!(!empty_group.is_single());
        assert!(empty_group.is_empty());
        assert!(!empty_group.contains("Alpha"));
        assert_eq!(empty_group.iter().count(), 0);

        let group = GameSelection::group(hash_set!["Alpha".to_string(), "Beta".to_string()]);
        assert!(!group.is_single());
        assert!(!group.is_empty());
        assert!(group.contains("Alpha"));
        assert!(group.contains("Beta"));
        assert!(!group.contains("Gamma"));
        assert_eq!(
            group.iter().cloned().collect::<HashSet<_>>(),
            hash_set!["Alpha".to_string(), "Beta".to_string()]
        );
    }

    #[test]
    fn game_action_options_matrix() {
        // Backup, idle, non-custom, known game.
        assert_eq!(
            GameAction::options(ScanKind::Backup, false, false, false, false, false),
            vec![
                GameAction::PreviewBackup,
                GameAction::Backup { confirm: true },
                GameAction::Customize,
                GameAction::MakeAlias,
                GameAction::Wiki,
            ]
        );

        // Backup ignores has_backups and locked; operating hides Preview/Backup; customized hides Customize; invented hides Wiki.
        assert_eq!(
            GameAction::options(ScanKind::Backup, true, true, true, true, true),
            vec![GameAction::MakeAlias]
        );

        // Restore never includes Customize, and omits Comment/Lock/Unlock when has_backups is false.
        assert_eq!(
            GameAction::options(ScanKind::Restore, false, false, false, false, false),
            vec![
                GameAction::PreviewRestore,
                GameAction::Restore { confirm: true },
                GameAction::MakeAlias,
                GameAction::Wiki,
            ]
        );

        // Restore with unlocked backups includes Comment and Lock.
        assert_eq!(
            GameAction::options(ScanKind::Restore, false, false, false, true, false),
            vec![
                GameAction::PreviewRestore,
                GameAction::Restore { confirm: true },
                GameAction::MakeAlias,
                GameAction::Comment,
                GameAction::Lock,
                GameAction::Wiki,
            ]
        );

        // Restore with locked backups on an invented game includes Comment and Unlock.
        assert_eq!(
            GameAction::options(ScanKind::Restore, false, true, true, true, true),
            vec![
                GameAction::PreviewRestore,
                GameAction::Restore { confirm: true },
                GameAction::MakeAlias,
                GameAction::Comment,
                GameAction::Unlock,
            ]
        );

        // Restore while operating hides Preview/Restore/Comment/Lock/Unlock.
        assert_eq!(
            GameAction::options(ScanKind::Restore, true, true, true, true, true),
            vec![GameAction::MakeAlias]
        );
    }

    #[test]
    fn message_browsed_dir_and_file() {
        assert!(matches!(
            Message::browsed_dir(BrowseSubject::BackupTarget, None),
            Message::Ignore
        ));
        assert!(matches!(
            Message::browsed_file(BrowseFileSubject::RcloneExecutable, None),
            Message::Ignore
        ));

        let glob_path = PathBuf::from("/games/my [1]*?{a}/saves");
        let raw = crate::path::render_pathbuf(&glob_path);
        let escaped_globetter = globetter::Pattern::escape(&raw);
        let escaped_globset = globset::escape(&raw);
        assert_ne!(raw, escaped_globetter);
        assert_ne!(escaped_globetter, escaped_globset);

        assert!(matches!(
            Message::browsed_dir(BrowseSubject::BackupTarget, Some(glob_path.clone())),
            Message::Config { event: config::Event::BackupTarget(p) } if p == raw
        ));
        assert!(matches!(
            Message::browsed_dir(BrowseSubject::RestoreSource, Some(glob_path.clone())),
            Message::Config { event: config::Event::RestoreSource(p) } if p == raw
        ));
        assert!(matches!(
            Message::browsed_dir(BrowseSubject::Root(2), Some(glob_path.clone())),
            Message::Config { event: config::Event::Root(EditAction::Change(2, p)) } if p == escaped_globetter
        ));
        assert!(matches!(
            Message::browsed_dir(BrowseSubject::CustomGameFile(1, 3), Some(glob_path.clone())),
            Message::Config { event: config::Event::CustomGameFile(1, EditAction::Change(3, p)) } if p == escaped_globetter
        ));
        assert!(matches!(
            Message::browsed_dir(BrowseSubject::RedirectSource(0), Some(glob_path.clone())),
            Message::Config {
                event: config::Event::Redirect(EditAction::Change(0, p), Some(RedirectEditActionField::Source))
            } if p == raw
        ));
        assert!(matches!(
            Message::browsed_dir(BrowseSubject::RedirectTarget(1), Some(glob_path.clone())),
            Message::Config {
                event: config::Event::Redirect(EditAction::Change(1, p), Some(RedirectEditActionField::Target))
            } if p == raw
        ));
        assert!(matches!(
            Message::browsed_dir(BrowseSubject::BackupFilterIgnoredPath(4), Some(glob_path.clone())),
            Message::Config {
                event: config::Event::BackupFilterIgnoredPath(EditAction::Change(4, p))
            } if p == escaped_globset
        ));

        let file_path = PathBuf::from("/tools/rclone");
        let expected_strict = StrictPath::from(file_path.clone());
        for subject in [
            BrowseFileSubject::RcloneExecutable,
            BrowseFileSubject::RootLutrisDatabase(0),
            BrowseFileSubject::SecondaryManifest(1),
            BrowseFileSubject::CustomGameExecutable(2, 3),
            BrowseFileSubject::CustomGameFile(2, 3),
        ] {
            assert!(matches!(
                Message::browsed_file(subject.clone(), Some(file_path.clone())),
                Message::SelectedFile(s, p) if s == subject && p == expected_strict
            ));
        }
    }

    #[test]
    fn watch_status_has_display_info() {
        // Default has index_built == false, so it displays status info.
        assert!(WatchStatus::default().has_display_info());

        let built_empty = WatchStatus {
            index_built: true,
            ..Default::default()
        };
        assert!(!built_empty.has_display_info());

        assert!(
            WatchStatus {
                index_built: true,
                running_games: vec!["Game A".to_string()],
                ..Default::default()
            }
            .has_display_info()
        );

        assert!(
            WatchStatus {
                index_built: true,
                pending_games: vec!["Game B".to_string()],
                ..Default::default()
            }
            .has_display_info()
        );

        assert!(
            WatchStatus {
                index_built: true,
                last_backup: Some(LastAutomaticBackup {
                    games: vec!["Game C".to_string()],
                    when: chrono::Local::now(),
                    outcome: AutomaticBackupOutcome::Updated,
                }),
                ..Default::default()
            }
            .has_display_info()
        );
    }

    #[test]
    fn undo_subject_privacy() {
        assert_eq!(
            UndoSubject::ModalField(ModalInputKind::Password).privacy(),
            Privacy::Private
        );

        for subject in [
            UndoSubject::BackupTarget,
            UndoSubject::RestoreSource,
            UndoSubject::BackupSearchGameName,
            UndoSubject::RestoreSearchGameName,
            UndoSubject::CustomGamesSearchGameName,
            UndoSubject::RootPath(0),
            UndoSubject::RootLutrisDatabase(0),
            UndoSubject::SecondaryManifest(0),
            UndoSubject::RedirectSource(0),
            UndoSubject::RedirectTarget(0),
            UndoSubject::CustomGameName(0),
            UndoSubject::CustomGameAlias(0),
            UndoSubject::CustomGameFile(0, 0),
            UndoSubject::CustomGameRegistry(0, 0),
            UndoSubject::CustomGameInstallDir(0, 0),
            UndoSubject::CustomGameWinePrefix(0, 0),
            UndoSubject::CustomGameExecutable(0, 0),
            UndoSubject::BackupFilterIgnoredPath(0),
            UndoSubject::BackupFilterIgnoredRegistry(0),
            UndoSubject::RcloneExecutable,
            UndoSubject::RcloneArguments,
            UndoSubject::CloudRemoteId,
            UndoSubject::CloudPath,
            UndoSubject::BackupComment("Game".to_string()),
            UndoSubject::ModalField(ModalInputKind::Url),
            UndoSubject::ModalField(ModalInputKind::Host),
            UndoSubject::ModalField(ModalInputKind::Port),
            UndoSubject::ModalField(ModalInputKind::Username),
        ] {
            assert_eq!(subject.privacy(), Privacy::Public, "expected Public for {subject:?}");
        }
    }

    #[test]
    fn convert_path_to_placeholder_matches_longest_prefix_and_handles_edge_cases() {
        let win_candidates = [
            ("C:/Users/Alice", "<home>"),
            ("C:/Users/Alice/AppData/Local", "<winLocalAppData>"),
            ("C:/Users/Alice/AppData/LocalLow", "<winLocalAppDataLow>"),
            ("C:/Users/Alice/AppData/Roaming", "<winAppData>"),
            ("C:/Users/Alice/Documents", "<winDocuments>"),
            ("D:/Saved Games", "<home>/Saved Games"),
        ];

        // Longest prefix wins regardless of candidate ordering, preserving tail casing.
        assert_eq!(
            Some("<winLocalAppDataLow>/Dev/MyGame/save.dat".to_string()),
            convert_path_to_placeholder_with(
                "c:/users/alice/appdata/locallow/Dev/MyGame/save.dat",
                &win_candidates,
                false,
            ),
        );
        assert_eq!(
            Some("<winLocalAppData>/MyGame".to_string()),
            convert_path_to_placeholder_with("C:/Users/Alice/AppData/Local/MyGame", &win_candidates, false),
        );

        // Exact folder match omits trailing slash; mixed/trailing slashes are normalized.
        assert_eq!(
            Some("<winDocuments>".to_string()),
            convert_path_to_placeholder_with(r"C:\Users\Alice\Documents\", &win_candidates, false),
        );
        assert_eq!(
            Some("<winDocuments>/My Game/saves".to_string()),
            convert_path_to_placeholder_with(r"C:\Users\Alice\Documents\My Game\saves\", &win_candidates, false),
        );

        // Moved Windows Saved Games.
        assert_eq!(
            Some("<home>/Saved Games/MyGame".to_string()),
            convert_path_to_placeholder_with("D:/Saved Games/MyGame", &win_candidates, false),
        );

        // Glob-escaped prefix matches while preserving escaping in the tail.
        let escaped_candidates = [("C:/Users/Alice [[]1[]]/AppData/Local", "<winLocalAppData>")];
        assert_eq!(
            Some("<winLocalAppData>/Game/save [[]2[]].dat".to_string()),
            convert_path_to_placeholder_with(
                "C:/Users/Alice [[]1[]]/AppData/Local/Game/save [[]2[]].dat",
                &escaped_candidates,
                false,
            ),
        );

        // Case-sensitive matching on Linux and component-boundary safety.
        let unix_candidates = [
            ("/home/alice", "<home>"),
            ("/home/alice/.local/share", "<xdgData>"),
            ("/", "<root>"),
        ];
        assert_eq!(
            Some("<xdgData>/MyGame".to_string()),
            convert_path_to_placeholder_with("/home/alice/.local/share/MyGame", &unix_candidates, true),
        );
        assert_eq!(
            None,
            convert_path_to_placeholder_with("/home/Alice/.local/share/MyGame", &unix_candidates, true),
        );
        assert_eq!(
            None,
            convert_path_to_placeholder_with("/home/alice2/saves", &unix_candidates, true),
        );
        // Bare `/` candidate is ignored so unrelated paths are not rewritten.
        assert_eq!(
            None,
            convert_path_to_placeholder_with("/opt/games/save.dat", &unix_candidates, true),
        );

        // Empty, relative, and already-placeholder paths return None.
        for raw in ["", "   ", "saves/save.dat", "<home>/saves", "<winAppData>/game"] {
            assert_eq!(None, convert_path_to_placeholder_with(raw, &win_candidates, false));
        }
    }
}
