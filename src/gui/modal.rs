use std::collections::BTreeSet;

use iced::{
    Alignment, Length, padding,
    widget::{mouse_area, opaque},
};
use itertools::Itertools;

use crate::{
    cloud::{CloudChange, Remote, RemoteChoice, WebDavProvider},
    gui::{
        badge::Badge,
        button,
        common::{BackupPhase, GameSelection, Message, Operation, RestorePhase, ScrollSubject, UndoSubject},
        icon::Icon,
        shortcuts::TextHistories,
        style,
        widget::{Column, Container, Element, IcedParentExt, Row, Space, checkbox, number_input, pick_list, text},
    },
    lang::TRANSLATOR,
    prelude::{Error, Finality, SyncDirection},
    resource::{
        config::{Config, RetentionOverride, Root},
        manifest,
    },
};

const CHANGES_PER_PAGE: usize = 500;

pub enum ModalVariant {
    Loading,
    Info,
    Confirm,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModalInputKind {
    Url,
    Host,
    Port,
    Username,
    Password,
}

#[derive(Debug, Clone)]
pub enum ModalField {
    FullRetention(Option<u8>),
    DifferentialRetention(Option<u8>),
    Url(String),
    Host(String),
    Port(String),
    Username(String),
    Password(String),
    WebDavProvider(WebDavProvider),
}

impl ModalField {
    pub fn view<'a>(kind: ModalInputKind, histories: &TextHistories) -> Row<'a> {
        let label = match kind {
            ModalInputKind::Url => TRANSLATOR.url_field(),
            ModalInputKind::Host => TRANSLATOR.host_label(),
            ModalInputKind::Port => TRANSLATOR.port_label(),
            ModalInputKind::Username => TRANSLATOR.username_label(),
            ModalInputKind::Password => TRANSLATOR.password_label(),
        };

        Row::new()
            .align_y(Alignment::Center)
            .push(text(label).width(150))
            .push(histories.input(UndoSubject::ModalField(kind)))
    }

    pub fn view_pick_list<'a, T>(label: String, value: &'a T, choices: &'a [T], change: fn(T) -> Self) -> Row<'a>
    where
        T: Copy + Eq + PartialEq + ToString + 'static,
    {
        Row::new().align_y(Alignment::Center).push(text(label).width(150)).push(
            Container::new(pick_list(choices, Some(*value), move |x| {
                Message::EditedModalField(change(x))
            }))
            .width(Length::Fill),
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudModalState {
    Initial,
    Previewing,
    Previewed,
    Syncing,
    Synced,
    NoChanges,
}

impl CloudModalState {
    pub fn idle(&self) -> bool {
        match self {
            Self::Initial => true,
            Self::Previewing => false,
            Self::Previewed => true,
            Self::Syncing => false,
            Self::Synced => true,
            Self::NoChanges => true,
        }
    }

    pub fn done(&self) -> bool {
        match self {
            Self::Initial => false,
            Self::Previewing => false,
            Self::Previewed => false,
            Self::Syncing => false,
            Self::Synced => true,
            Self::NoChanges => true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Error,
    Errors,
    Exiting,
    ConfirmBackup,
    ConfirmRestore,
    NoMissingRoots,
    ConfirmAddMissingRoots,
    BackupValidation,
    AppUpdate,
    UpdatingManifest,
    ConfirmCloudSync,
    ConfigureFtpRemote,
    ConfigureSmbRemote,
    ConfigureWebDavRemote,
    GameRetention,
    GameNotes,
    ActiveScanGames,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Modal {
    Error {
        variant: Error,
    },
    Errors {
        errors: Vec<Error>,
    },
    Exiting,
    ConfirmBackup {
        games: Option<GameSelection>,
    },
    ConfirmRestore {
        games: Option<GameSelection>,
    },
    NoMissingRoots,
    ConfirmAddMissingRoots(Vec<Root>),
    BackupValidation {
        /// Any games with invalid backups.
        games: BTreeSet<String>,
    },
    AppUpdate {
        release: crate::metadata::Release,
    },
    UpdatingManifest,
    ConfirmCloudSync {
        local: String,
        cloud: String,
        direction: SyncDirection,
        changes: Vec<CloudChange>,
        page: usize,
        state: CloudModalState,
    },
    ConfigureFtpRemote,
    ConfigureSmbRemote,
    ConfigureWebDavRemote {
        provider: WebDavProvider,
    },
    GameRetention {
        game: String,
        limits: RetentionOverride,
    },
    GameNotes {
        game: String,
        notes: Vec<manifest::Note>,
    },
    ActiveScanGames,
}

fn retention_row(
    label: String,
    global: u8,
    limit: Option<u8>,
    minimum: u8,
    change: fn(Option<u8>) -> ModalField,
) -> Row<'static> {
    Row::new()
        .spacing(10)
        .align_y(Alignment::Center)
        .push(text(label).width(180))
        .push(
            checkbox(TRANSLATOR.use_global_limit(global), limit.is_none(), move |inherit| {
                Message::EditedModalField(change((!inherit).then_some(global.max(minimum))))
            })
            .class(style::Checkbox)
            .width(180),
        )
        .push(
            Container::new(limit.map(|value| {
                number_input(value.into(), String::new(), i32::from(minimum)..=255, move |x| {
                    Message::EditedModalField(change(Some(x as u8)))
                })
            }))
            .width(145)
            .height(30),
        )
}

impl Modal {
    pub fn kind(&self) -> Kind {
        match self {
            Modal::Error { .. } => Kind::Error,
            Modal::Errors { .. } => Kind::Errors,
            Modal::Exiting => Kind::Exiting,
            Modal::ConfirmBackup { .. } => Kind::ConfirmBackup,
            Modal::ConfirmRestore { .. } => Kind::ConfirmRestore,
            Modal::NoMissingRoots => Kind::NoMissingRoots,
            Modal::ConfirmAddMissingRoots(..) => Kind::ConfirmAddMissingRoots,
            Modal::BackupValidation { .. } => Kind::BackupValidation,
            Modal::AppUpdate { .. } => Kind::AppUpdate,
            Modal::UpdatingManifest => Kind::UpdatingManifest,
            Modal::ConfirmCloudSync { .. } => Kind::ConfirmCloudSync,
            Modal::ConfigureFtpRemote => Kind::ConfigureFtpRemote,
            Modal::ConfigureSmbRemote => Kind::ConfigureSmbRemote,
            Modal::ConfigureWebDavRemote { .. } => Kind::ConfigureWebDavRemote,
            Modal::GameRetention { .. } => Kind::GameRetention,
            Modal::GameNotes { .. } => Kind::GameNotes,
            Modal::ActiveScanGames => Kind::ActiveScanGames,
        }
    }

    pub fn blocks_automatic_backup(&self) -> bool {
        match self {
            Modal::Exiting
            | Modal::ConfirmBackup { .. }
            | Modal::ConfirmRestore { .. }
            | Modal::UpdatingManifest
            | Modal::ConfirmCloudSync { .. }
            | Modal::ConfigureFtpRemote
            | Modal::ConfigureSmbRemote
            | Modal::GameRetention { .. }
            | Modal::ConfigureWebDavRemote { .. } => true,
            Modal::Error { .. }
            | Modal::Errors { .. }
            | Modal::NoMissingRoots
            | Modal::ConfirmAddMissingRoots(..)
            | Modal::BackupValidation { .. }
            | Modal::AppUpdate { .. }
            | Modal::GameNotes { .. }
            | Modal::ActiveScanGames => false,
        }
    }

    /// Should we allow two of the same kind back-to-back in the list?
    pub fn stackable(&self) -> bool {
        match self {
            Modal::Error { .. } => true,
            Modal::Errors { .. } => true,
            Modal::Exiting => false,
            Modal::ConfirmBackup { .. } => false,
            Modal::ConfirmRestore { .. } => false,
            Modal::NoMissingRoots => false,
            Modal::ConfirmAddMissingRoots(..) => false,
            Modal::BackupValidation { .. } => false,
            Modal::AppUpdate { .. } => false,
            Modal::UpdatingManifest => false,
            Modal::ConfirmCloudSync { .. } => false,
            Modal::ConfigureFtpRemote => false,
            Modal::ConfigureSmbRemote => false,
            Modal::ConfigureWebDavRemote { .. } => false,
            Modal::GameRetention { .. } => false,
            Modal::GameNotes { .. } => false,
            Modal::ActiveScanGames => false,
        }
    }

    pub fn variant(&self) -> ModalVariant {
        match self {
            Self::Exiting | Self::UpdatingManifest => ModalVariant::Loading,
            Self::Error { .. }
            | Self::Errors { .. }
            | Self::NoMissingRoots
            | Self::GameNotes { .. }
            | Self::ActiveScanGames => ModalVariant::Info,
            Self::ConfirmBackup { .. }
            | Self::ConfirmRestore { .. }
            | Self::ConfirmAddMissingRoots(..)
            | Self::ConfigureFtpRemote { .. }
            | Self::ConfigureSmbRemote { .. }
            | Self::GameRetention { .. }
            | Self::ConfigureWebDavRemote { .. }
            | Self::AppUpdate { .. } => ModalVariant::Confirm,
            Self::BackupValidation { games } => {
                if games.is_empty() {
                    ModalVariant::Info
                } else {
                    ModalVariant::Confirm
                }
            }
            Self::ConfirmCloudSync { state, .. } => {
                if state.done() {
                    ModalVariant::Info
                } else {
                    ModalVariant::Confirm
                }
            }
        }
    }

    pub fn text(&self, config: &Config) -> String {
        match self {
            Self::Error { variant } => TRANSLATOR.handle_error(variant),
            Self::Errors { errors } => errors.iter().map(|x| TRANSLATOR.handle_error(x)).join("\n\n"),
            Self::Exiting => TRANSLATOR.cancelling_button(),
            Self::ConfirmBackup { .. } => {
                TRANSLATOR.confirm_backup(&config.backup.path, config.backup.path.exists(), true)
            }
            Self::ConfirmRestore { .. } => TRANSLATOR.confirm_restore(&config.restore.path, true),
            Self::NoMissingRoots => TRANSLATOR.no_missing_roots(),
            Self::ConfirmAddMissingRoots(missing) => TRANSLATOR.confirm_add_missing_roots(missing),
            Self::AppUpdate { release } => TRANSLATOR.new_version_available(release.version.to_string().as_str()),
            Self::UpdatingManifest => TRANSLATOR.updating_manifest(),
            Self::BackupValidation { games } => {
                if games.is_empty() {
                    TRANSLATOR.backups_are_valid()
                } else {
                    TRANSLATOR.backups_are_invalid()
                }
            }
            Self::ConfirmCloudSync {
                local,
                cloud,
                direction,
                state,
                ..
            } => {
                if *state == CloudModalState::NoChanges {
                    TRANSLATOR.no_cloud_changes()
                } else {
                    match direction {
                        SyncDirection::Upload => TRANSLATOR.confirm_cloud_upload(local, cloud),
                        SyncDirection::Download => TRANSLATOR.confirm_cloud_download(local, cloud),
                    }
                }
            }
            Self::ConfigureFtpRemote { .. } => RemoteChoice::Ftp.to_string(),
            Self::ConfigureSmbRemote { .. } => RemoteChoice::Smb.to_string(),
            Self::ConfigureWebDavRemote { .. } => RemoteChoice::WebDav.to_string(),
            Self::GameRetention { game, .. } => {
                format!("{} — {}", TRANSLATOR.backup_retention(), config.display_name(game))
            }
            Self::GameNotes { game, .. } => game.clone(),
            Self::ActiveScanGames => "".to_string(),
        }
    }

    pub fn message(&self, histories: &TextHistories) -> Option<Message> {
        match self {
            Self::Error { .. }
            | Self::Errors { .. }
            | Self::NoMissingRoots
            | Self::BackupValidation { .. }
            | Self::GameNotes { .. }
            | Self::ActiveScanGames => Some(Message::CloseModal),
            Self::GameRetention { .. } => Some(Message::ApplyGameRetention),
            Self::Exiting => None,
            Self::ConfirmBackup { games } => Some(Message::Backup(BackupPhase::Start {
                preview: false,
                repair: false,
                jump: false,
                games: games.clone(),
            })),
            Self::ConfirmRestore { games } => Some(Message::Restore(RestorePhase::Start {
                preview: false,
                games: games.clone(),
            })),
            Self::ConfirmAddMissingRoots(missing) => Some(Message::ConfirmAddMissingRoots(missing.clone())),
            Self::AppUpdate { release } => Some(Message::OpenUrlAndCloseModal(release.url.clone())),
            Self::UpdatingManifest => None,
            Self::ConfirmCloudSync { direction, state, .. } => {
                if state.done() {
                    Some(Message::CloseModal)
                } else {
                    state.idle().then_some(Message::SynchronizeCloud {
                        direction: *direction,
                        finality: Finality::Final,
                    })
                }
            }
            Self::ConfigureFtpRemote => {
                let host = histories.modal.host.current();
                let port = histories.modal.port.current();
                let username = histories.modal.username.current();
                let password = histories.modal.password.current();

                let Ok(port) = port.parse::<i32>() else { return None };
                if host.is_empty() || username.is_empty() {
                    None
                } else {
                    Some(Message::FinalizeRemote(Remote::Ftp {
                        id: Remote::generate_id(),
                        host,
                        port,
                        username,
                        password,
                    }))
                }
            }
            Self::ConfigureSmbRemote => {
                let host = histories.modal.host.current();
                let port = histories.modal.port.current();
                let username = histories.modal.username.current();
                let password = histories.modal.password.current();

                let Ok(port) = port.parse::<i32>() else { return None };
                if host.is_empty() || username.is_empty() {
                    None
                } else {
                    Some(Message::FinalizeRemote(Remote::Smb {
                        id: Remote::generate_id(),
                        host,
                        port,
                        username,
                        password,
                    }))
                }
            }
            Self::ConfigureWebDavRemote { provider } => {
                let url = histories.modal.url.current();
                let username = histories.modal.username.current();
                let password = histories.modal.password.current();

                if url.is_empty() || username.is_empty() {
                    None
                } else {
                    Some(Message::FinalizeRemote(Remote::WebDav {
                        id: Remote::generate_id(),
                        url,
                        username,
                        password,
                        provider: *provider,
                    }))
                }
            }
        }
    }

    fn extra_controls(&self) -> Vec<Element> {
        match self {
            Self::ConfirmCloudSync { direction, state, .. } => {
                if state.done() {
                    vec![]
                } else {
                    vec![button::primary(
                        TRANSLATOR.preview_button(),
                        state.idle().then_some(Message::SynchronizeCloud {
                            direction: *direction,
                            finality: Finality::Preview,
                        }),
                    )]
                }
            }
            Self::BackupValidation { games } => {
                if games.is_empty() {
                    vec![]
                } else {
                    vec![button::primary(
                        TRANSLATOR.backup_button(),
                        Some(Message::Backup(BackupPhase::Start {
                            preview: false,
                            repair: true,
                            jump: false,
                            games: Some(GameSelection::group(games.iter().cloned().collect())),
                        })),
                    )]
                }
            }
            Self::Error { .. }
            | Self::Errors { .. }
            | Self::Exiting
            | Self::ConfirmBackup { .. }
            | Self::ConfirmRestore { .. }
            | Self::NoMissingRoots
            | Self::ConfirmAddMissingRoots(_)
            | Self::UpdatingManifest
            | Self::AppUpdate { .. }
            | Self::ConfigureFtpRemote { .. }
            | Self::ConfigureSmbRemote { .. }
            | Self::GameRetention { .. }
            | Self::ConfigureWebDavRemote { .. }
            | Self::GameNotes { .. }
            | Self::ActiveScanGames => vec![],
        }
    }

    pub fn body(&self, config: &Config, histories: &TextHistories, operation: &Operation) -> Column {
        let mut col = Column::new()
            .width(Length::Fill)
            .spacing(15)
            .padding(padding::right(10))
            .align_x(Alignment::Center)
            .push(text(self.text(config)));

        match self {
            Self::Error { .. }
            | Self::Errors { .. }
            | Self::Exiting
            | Self::ConfirmBackup { .. }
            | Self::ConfirmRestore { .. }
            | Self::NoMissingRoots
            | Self::ConfirmAddMissingRoots(_)
            | Self::AppUpdate { .. }
            | Self::UpdatingManifest => (),
            Self::BackupValidation { games } => {
                for game in games.iter().sorted() {
                    col = col.push(text(game))
                }
            }
            Self::ConfirmCloudSync {
                changes, page, state, ..
            } => {
                if !changes.is_empty() || !state.idle() {
                    col = col
                        .push_if(!state.idle(), || {
                            Row::new()
                                .spacing(20)
                                .align_y(Alignment::Center)
                                .push(text(TRANSLATOR.change_count_label(changes.len())))
                                .push_if(changes.is_empty(), || text(TRANSLATOR.loading()))
                                .push(Space::new().width(Length::Fill))
                                .push(button::previous_page(Message::ModalChangePage, *page))
                                .push(button::next_page(
                                    Message::ModalChangePage,
                                    *page,
                                    changes.len() / CHANGES_PER_PAGE,
                                ))
                        })
                        .push(
                            changes
                                .iter()
                                .skip(page * CHANGES_PER_PAGE)
                                .take(CHANGES_PER_PAGE)
                                .fold(
                                    Column::new().width(Length::Fill).align_x(Alignment::Start),
                                    |parent, CloudChange { change, path }| {
                                        parent.push(
                                            Row::new()
                                                .spacing(20)
                                                .align_y(Alignment::Start)
                                                .push(Badge::scan_change(*change).view())
                                                .push(text(path)),
                                        )
                                    },
                                ),
                        );
                }
            }
            Self::ConfigureFtpRemote { .. } | Self::ConfigureSmbRemote { .. } => {
                col = col
                    .width(500)
                    .push(ModalField::view(ModalInputKind::Host, histories))
                    .push(ModalField::view(ModalInputKind::Port, histories))
                    .push(ModalField::view(ModalInputKind::Username, histories))
                    .push(ModalField::view(ModalInputKind::Password, histories));
            }
            Self::ConfigureWebDavRemote { provider, .. } => {
                col = col
                    .width(500)
                    .push(ModalField::view(ModalInputKind::Url, histories))
                    .push(ModalField::view(ModalInputKind::Username, histories))
                    .push(ModalField::view(ModalInputKind::Password, histories))
                    .push(ModalField::view_pick_list(
                        TRANSLATOR.provider_label(),
                        provider,
                        WebDavProvider::ALL,
                        ModalField::WebDavProvider,
                    ));
            }
            Self::GameRetention { limits, .. } => {
                let global = config.backup.retention;
                col = col
                    .push(retention_row(
                        TRANSLATOR.full_retention(),
                        global.full,
                        limits.full.map(|x| x.get()),
                        1,
                        ModalField::FullRetention,
                    ))
                    .push(retention_row(
                        TRANSLATOR.differential_retention(),
                        global.differential,
                        limits.differential,
                        0,
                        ModalField::DifferentialRetention,
                    ));
            }
            Self::GameNotes { notes, .. } => {
                col = notes.iter().fold(col, |parent, note| {
                    parent.push(
                        Row::new()
                            .push(Container::new(Icon::Info.text_narrow()).padding(padding::top(2).left(5).right(10)))
                            .push(
                                Column::new()
                                    .spacing(5)
                                    .push(text(&note.message).size(16))
                                    .push(note.source.as_ref().map(|source| text(source).size(12))),
                            ),
                    )
                });
            }
            Self::ActiveScanGames => {
                if let Some(games) = operation.active_games() {
                    let now = chrono::Utc::now();
                    col = games
                        .iter()
                        .sorted_by_key(|(_, v)| *v)
                        .fold(col, |parent, (game, started)| {
                            let elapsed = now - started;
                            let readable = format!(
                                "{:0>2}:{:0>2}:{:0>2}.{:0>3}",
                                elapsed.num_hours(),
                                elapsed.num_minutes() % 60,
                                elapsed.num_seconds() % 60,
                                elapsed.num_milliseconds() % 1000,
                            );
                            parent.push(text(format!("{readable} - {game}")))
                        });
                    col = col.align_x(Alignment::Start).spacing(2);
                }
            }
        }

        col
    }

    fn content(&self, config: &Config, histories: &TextHistories, operation: &Operation) -> Container {
        let positive_button = button::primary(
            match self.variant() {
                ModalVariant::Loading => TRANSLATOR.okay_button(), // dummy
                ModalVariant::Info => TRANSLATOR.okay_button(),
                ModalVariant::Confirm => TRANSLATOR.continue_button(),
            },
            self.message(histories),
        );

        let negative_button = button::negative(TRANSLATOR.cancel_button(), Some(Message::CloseModal));

        Container::new(
            Column::new()
                .width(Length::Fill)
                .height(Length::Fill)
                .push(
                    Container::new(
                        ScrollSubject::Modal.into_widget(self.body(config, histories, operation).padding([0, 30])),
                    )
                    .padding(padding::top(30).right(5))
                    .width(Length::Fill)
                    .height(Length::Fill),
                )
                .push(
                    Container::new(
                        match self.variant() {
                            ModalVariant::Loading => Row::new(),
                            ModalVariant::Info => Row::with_children(self.extra_controls()).push(positive_button),
                            ModalVariant::Confirm => Row::with_children(self.extra_controls())
                                .push_if(!matches!(self, Modal::BackupValidation { .. }), || positive_button)
                                .push(negative_button),
                        }
                        .padding([30, 0])
                        .spacing(20)
                        .align_y(Alignment::Center),
                    )
                    .width(Length::Fill)
                    .center_x(Length::Fill),
                ),
        )
        .class(style::Container::ModalForeground)
        .center_x(Length::Fill)
        .height(Length::Fill)
    }

    pub fn add_cloud_change(&mut self, change: CloudChange) {
        match self {
            Self::ConfirmCloudSync { changes, .. } => {
                changes.push(change);
                changes.sort();
            }
            Self::Error { .. }
            | Self::Errors { .. }
            | Self::Exiting
            | Self::ConfirmBackup { .. }
            | Self::ConfirmRestore { .. }
            | Self::NoMissingRoots
            | Self::ConfirmAddMissingRoots(_)
            | Self::BackupValidation { .. }
            | Self::AppUpdate { .. }
            | Self::UpdatingManifest
            | Self::ConfigureFtpRemote { .. }
            | Self::ConfigureSmbRemote { .. }
            | Self::GameRetention { .. }
            | Self::ConfigureWebDavRemote { .. }
            | Self::GameNotes { .. }
            | Self::ActiveScanGames => (),
        }
    }

    pub fn finish_cloud_scan(&mut self) {
        match self {
            Self::ConfirmCloudSync { state, changes, .. } => {
                *state = match *state {
                    CloudModalState::Previewing => {
                        if changes.is_empty() {
                            CloudModalState::NoChanges
                        } else {
                            CloudModalState::Previewed
                        }
                    }
                    CloudModalState::Syncing => {
                        if changes.is_empty() {
                            CloudModalState::NoChanges
                        } else {
                            CloudModalState::Synced
                        }
                    }
                    x => x,
                };
            }
            Self::Error { .. }
            | Self::Errors { .. }
            | Self::Exiting
            | Self::ConfirmBackup { .. }
            | Self::ConfirmRestore { .. }
            | Self::NoMissingRoots
            | Self::ConfirmAddMissingRoots(_)
            | Self::BackupValidation { .. }
            | Self::AppUpdate { .. }
            | Self::UpdatingManifest
            | Self::ConfigureFtpRemote { .. }
            | Self::ConfigureSmbRemote { .. }
            | Self::GameRetention { .. }
            | Self::ConfigureWebDavRemote { .. }
            | Self::GameNotes { .. }
            | Self::ActiveScanGames => (),
        }
    }

    pub fn set_page(&mut self, new_page: usize) {
        match self {
            Self::ConfirmCloudSync { page, .. } => {
                *page = new_page;
            }
            Self::Error { .. }
            | Self::Errors { .. }
            | Self::Exiting
            | Self::ConfirmBackup { .. }
            | Self::ConfirmRestore { .. }
            | Self::NoMissingRoots
            | Self::ConfirmAddMissingRoots(_)
            | Self::BackupValidation { .. }
            | Self::AppUpdate { .. }
            | Self::UpdatingManifest
            | Self::ConfigureFtpRemote { .. }
            | Self::ConfigureSmbRemote { .. }
            | Self::GameRetention { .. }
            | Self::ConfigureWebDavRemote { .. }
            | Self::GameNotes { .. }
            | Self::ActiveScanGames => (),
        }
    }

    pub fn is_cloud_active(&self) -> bool {
        match self {
            Self::ConfirmCloudSync { state, .. } => !state.idle(),
            Self::Error { .. }
            | Self::Errors { .. }
            | Self::Exiting
            | Self::ConfirmBackup { .. }
            | Self::ConfirmRestore { .. }
            | Self::NoMissingRoots
            | Self::ConfirmAddMissingRoots(_)
            | Self::BackupValidation { .. }
            | Self::AppUpdate { .. }
            | Self::UpdatingManifest
            | Self::ConfigureFtpRemote { .. }
            | Self::ConfigureSmbRemote { .. }
            | Self::GameRetention { .. }
            | Self::ConfigureWebDavRemote { .. }
            | Self::GameNotes { .. }
            | Self::ActiveScanGames => false,
        }
    }

    pub fn body_height_portion(&self) -> u16 {
        match self {
            Self::ConfirmCloudSync { .. } => 4,
            Self::Error { .. }
            | Self::Errors { .. }
            | Self::Exiting
            | Self::ConfirmBackup { .. }
            | Self::ConfirmRestore { .. }
            | Self::NoMissingRoots
            | Self::ConfirmAddMissingRoots(_)
            | Self::BackupValidation { .. }
            | Self::AppUpdate { .. }
            | Self::UpdatingManifest
            | Self::ConfigureFtpRemote { .. }
            | Self::ConfigureSmbRemote { .. }
            | Self::GameRetention { .. }
            | Self::ConfigureWebDavRemote { .. }
            | Self::GameNotes { .. }
            | Self::ActiveScanGames => 2,
        }
    }

    pub fn view(&self, config: &Config, histories: &TextHistories, operation: &Operation) -> Element {
        let horizontal = || {
            Container::new(Space::new().width(Length::FillPortion(1)).height(Length::Fill))
                .class(style::Container::ModalBackground)
        };

        let vertical = || {
            Container::new(Space::new())
                .width(Length::Fill)
                .height(Length::FillPortion(1))
                .class(style::Container::ModalBackground)
        };

        let modal = Container::new(
            Row::new()
                .push(horizontal())
                .push(
                    Column::new()
                        .width(Length::FillPortion(8))
                        .push(vertical())
                        .push(
                            Container::new(opaque(self.content(config, histories, operation)))
                                .class(style::Container::ModalBackground)
                                .width(Length::Fill)
                                .height(Length::FillPortion(self.body_height_portion())),
                        )
                        .push(vertical()),
                )
                .push(horizontal()),
        )
        .width(Length::Fill)
        .height(Length::Fill);

        opaque({
            let mut area = mouse_area(modal);

            match self.variant() {
                ModalVariant::Loading => {}
                ModalVariant::Info | ModalVariant::Confirm => {
                    area = area.on_press(Message::CloseModal);
                }
            }

            area
        })
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use velcro::btree_set;

    use super::*;
    use crate::{resource::manifest::Store, scan::ScanChange};

    fn cloud_sync_modal(direction: SyncDirection, state: CloudModalState, changes: Vec<CloudChange>) -> Modal {
        Modal::ConfirmCloudSync {
            local: "/local".to_string(),
            cloud: "remote:backup".to_string(),
            direction,
            changes,
            page: 0,
            state,
        }
    }

    fn sample_release() -> crate::metadata::Release {
        crate::metadata::Release {
            version: semver::Version::new(1, 2, 3),
            url: "https://example.com/release".to_string(),
        }
    }

    #[test]
    fn cloud_modal_state_idle_and_done() {
        let cases = [
            (CloudModalState::Initial, true, false),
            (CloudModalState::Previewing, false, false),
            (CloudModalState::Previewed, true, false),
            (CloudModalState::Syncing, false, false),
            (CloudModalState::Synced, true, true),
            (CloudModalState::NoChanges, true, true),
        ];

        for (state, expected_idle, expected_done) in cases {
            assert_eq!(state.idle(), expected_idle, "idle for {state:?}");
            assert_eq!(state.done(), expected_done, "done for {state:?}");
        }
    }

    #[test]
    fn finish_cloud_scan_transitions() {
        let change = CloudChange {
            path: "game/save.dat".to_string(),
            change: ScanChange::New,
        };

        let mut preview_empty = cloud_sync_modal(SyncDirection::Upload, CloudModalState::Previewing, vec![]);
        preview_empty.finish_cloud_scan();
        assert_eq!(
            preview_empty,
            cloud_sync_modal(SyncDirection::Upload, CloudModalState::NoChanges, vec![])
        );

        let mut preview_changes =
            cloud_sync_modal(SyncDirection::Upload, CloudModalState::Previewing, vec![change.clone()]);
        preview_changes.finish_cloud_scan();
        assert_eq!(
            preview_changes,
            cloud_sync_modal(SyncDirection::Upload, CloudModalState::Previewed, vec![change.clone()],)
        );

        let mut sync_empty = cloud_sync_modal(SyncDirection::Download, CloudModalState::Syncing, vec![]);
        sync_empty.finish_cloud_scan();
        assert_eq!(
            sync_empty,
            cloud_sync_modal(SyncDirection::Download, CloudModalState::NoChanges, vec![])
        );

        let mut sync_changes =
            cloud_sync_modal(SyncDirection::Download, CloudModalState::Syncing, vec![change.clone()]);
        sync_changes.finish_cloud_scan();
        assert_eq!(
            sync_changes,
            cloud_sync_modal(SyncDirection::Download, CloudModalState::Synced, vec![change.clone()])
        );

        // Non-active states remain unchanged.
        for state in [
            CloudModalState::Initial,
            CloudModalState::Previewed,
            CloudModalState::Synced,
            CloudModalState::NoChanges,
        ] {
            let mut modal = cloud_sync_modal(SyncDirection::Upload, state, vec![change.clone()]);
            let before = modal.clone();
            modal.finish_cloud_scan();
            assert_eq!(modal, before);
        }

        // Other modal variants are no-ops.
        let mut other = Modal::NoMissingRoots;
        other.finish_cloud_scan();
        assert_eq!(other, Modal::NoMissingRoots);
    }

    #[test]
    fn add_cloud_change_sorts_and_ignores_other_variants() {
        let mut modal = cloud_sync_modal(SyncDirection::Upload, CloudModalState::Previewing, vec![]);
        let c1 = CloudChange {
            path: "z/file.sav".to_string(),
            change: ScanChange::New,
        };
        let c2 = CloudChange {
            path: "a/file.sav".to_string(),
            change: ScanChange::Different,
        };
        let c3 = CloudChange {
            path: "a/file.sav".to_string(),
            change: ScanChange::New,
        };
        let c4 = CloudChange {
            path: "m/file.sav".to_string(),
            change: ScanChange::Removed,
        };

        modal.add_cloud_change(c1.clone());
        modal.add_cloud_change(c2.clone());
        modal.add_cloud_change(c3.clone());
        modal.add_cloud_change(c4.clone());

        assert_eq!(
            modal,
            cloud_sync_modal(SyncDirection::Upload, CloudModalState::Previewing, vec![c3, c2, c4, c1],)
        );

        let mut other = Modal::ConfigureFtpRemote;
        other.add_cloud_change(CloudChange {
            path: "ignored".to_string(),
            change: ScanChange::New,
        });
        assert_eq!(other, Modal::ConfigureFtpRemote);
    }

    #[test]
    fn message_validates_ftp_smb_and_webdav_forms() {
        // FTP validation.
        let mut histories = TextHistories::default();
        assert!(Modal::ConfigureFtpRemote.message(&histories).is_none());

        histories.modal.host.push("ftp.example.com");
        histories.modal.port.push("not-a-port");
        histories.modal.username.push("alice");
        assert!(Modal::ConfigureFtpRemote.message(&histories).is_none());

        histories.modal.port.push("21");
        histories.modal.host.clear();
        assert!(Modal::ConfigureFtpRemote.message(&histories).is_none());

        histories.modal.host.push("ftp.example.com");
        histories.modal.username.clear();
        assert!(Modal::ConfigureFtpRemote.message(&histories).is_none());

        // Empty password is valid once host, numeric port, and username are set.
        histories.modal.username.push("alice");
        assert!(matches!(
            Modal::ConfigureFtpRemote.message(&histories),
            Some(Message::FinalizeRemote(Remote::Ftp {
                id,
                host,
                port: 21,
                username,
                password,
            })) if !id.is_empty() && host == "ftp.example.com" && username == "alice" && password.is_empty()
        ));

        histories.modal.port.push("2121");
        histories.modal.password.push("s3cr3t");
        assert!(matches!(
            Modal::ConfigureFtpRemote.message(&histories),
            Some(Message::FinalizeRemote(Remote::Ftp {
                id,
                host,
                port: 2121,
                username,
                password,
            })) if !id.is_empty() && host == "ftp.example.com" && username == "alice" && password == "s3cr3t"
        ));

        // SMB validation.
        let mut smb_histories = TextHistories::default();
        assert!(Modal::ConfigureSmbRemote.message(&smb_histories).is_none());

        smb_histories.modal.host.push("nas.local");
        smb_histories.modal.port.push("bad");
        smb_histories.modal.username.push("bob");
        assert!(Modal::ConfigureSmbRemote.message(&smb_histories).is_none());

        smb_histories.modal.port.push("445");
        smb_histories.modal.host.clear();
        assert!(Modal::ConfigureSmbRemote.message(&smb_histories).is_none());

        smb_histories.modal.host.push("nas.local");
        smb_histories.modal.username.clear();
        assert!(Modal::ConfigureSmbRemote.message(&smb_histories).is_none());

        smb_histories.modal.username.push("bob");
        smb_histories.modal.password.push("pw");
        assert!(matches!(
            Modal::ConfigureSmbRemote.message(&smb_histories),
            Some(Message::FinalizeRemote(Remote::Smb {
                id,
                host,
                port: 445,
                username,
                password,
            })) if !id.is_empty() && host == "nas.local" && username == "bob" && password == "pw"
        ));

        // WebDAV validation.
        let webdav = Modal::ConfigureWebDavRemote {
            provider: WebDavProvider::Nextcloud,
        };
        let mut dav_histories = TextHistories::default();
        assert!(webdav.message(&dav_histories).is_none());

        dav_histories.modal.url.push("https://cloud.example.com/dav");
        assert!(webdav.message(&dav_histories).is_none());

        dav_histories.modal.url.clear();
        dav_histories.modal.username.push("carol");
        assert!(webdav.message(&dav_histories).is_none());

        dav_histories.modal.url.push("https://cloud.example.com/dav");
        assert!(matches!(
            webdav.message(&dav_histories),
            Some(Message::FinalizeRemote(Remote::WebDav {
                id,
                url,
                username,
                password,
                provider: WebDavProvider::Nextcloud,
            })) if !id.is_empty()
                && url == "https://cloud.example.com/dav"
                && username == "carol"
                && password.is_empty()
        ));

        dav_histories.modal.password.push("tok");
        assert!(matches!(
            webdav.message(&dav_histories),
            Some(Message::FinalizeRemote(Remote::WebDav {
                url,
                username,
                password,
                provider: WebDavProvider::Nextcloud,
                ..
            })) if url == "https://cloud.example.com/dav" && username == "carol" && password == "tok"
        ));
    }

    #[test]
    fn message_confirm_cloud_sync_gating_and_other_variants() {
        let histories = TextHistories::default();

        // ConfirmCloudSync gating by CloudModalState.
        for state in [CloudModalState::Initial, CloudModalState::Previewed] {
            let modal = cloud_sync_modal(SyncDirection::Upload, state, vec![]);
            assert!(matches!(
                modal.message(&histories),
                Some(Message::SynchronizeCloud {
                    direction: SyncDirection::Upload,
                    finality: Finality::Final,
                })
            ));
        }
        for state in [CloudModalState::Previewing, CloudModalState::Syncing] {
            let modal = cloud_sync_modal(SyncDirection::Download, state, vec![]);
            assert!(modal.message(&histories).is_none());
        }
        for state in [CloudModalState::Synced, CloudModalState::NoChanges] {
            let modal = cloud_sync_modal(SyncDirection::Download, state, vec![]);
            assert!(matches!(modal.message(&histories), Some(Message::CloseModal)));
        }

        // Loading modals produce no confirm message.
        assert!(Modal::Exiting.message(&histories).is_none());
        assert!(Modal::UpdatingManifest.message(&histories).is_none());

        // Info modals close the modal.
        for modal in [
            Modal::Error {
                variant: Error::NoSaveDataFound,
            },
            Modal::Errors {
                errors: vec![Error::NoSaveDataFound],
            },
            Modal::NoMissingRoots,
            Modal::BackupValidation { games: BTreeSet::new() },
            Modal::GameNotes {
                game: "G".to_string(),
                notes: vec![],
            },
            Modal::ActiveScanGames,
        ] {
            assert!(matches!(modal.message(&histories), Some(Message::CloseModal)));
        }

        let sel = Some(GameSelection::single("Game 1".to_string()));
        assert!(matches!(
            Modal::ConfirmBackup { games: sel.clone() }.message(&histories),
            Some(Message::Backup(BackupPhase::Start {
                preview: false,
                repair: false,
                jump: false,
                games,
            })) if games == sel
        ));
        assert!(matches!(
            Modal::ConfirmRestore { games: sel.clone() }.message(&histories),
            Some(Message::Restore(RestorePhase::Start { preview: false, games })) if games == sel
        ));

        let roots = vec![Root::new("/steam", Store::Steam)];
        assert!(matches!(
            Modal::ConfirmAddMissingRoots(roots.clone()).message(&histories),
            Some(Message::ConfirmAddMissingRoots(r)) if r == roots
        ));

        let release = sample_release();
        assert!(matches!(
            Modal::AppUpdate { release: release.clone() }.message(&histories),
            Some(Message::OpenUrlAndCloseModal(url)) if url == release.url
        ));
    }

    #[test]
    fn blocks_automatic_backup_stackable_variant_is_cloud_active_and_set_page() {
        let error_modal = Modal::Error {
            variant: Error::NoSaveDataFound,
        };
        let errors_modal = Modal::Errors {
            errors: vec![Error::NoSaveDataFound],
        };
        let confirm_backup = Modal::ConfirmBackup { games: None };
        let confirm_restore = Modal::ConfirmRestore { games: None };
        let missing_roots = Modal::ConfirmAddMissingRoots(vec![]);
        let validation_empty = Modal::BackupValidation { games: BTreeSet::new() };
        let validation_invalid = Modal::BackupValidation {
            games: btree_set!["Bad Game".to_string()],
        };
        let app_update = Modal::AppUpdate {
            release: sample_release(),
        };
        let webdav = Modal::ConfigureWebDavRemote {
            provider: WebDavProvider::Other,
        };
        let game_notes = Modal::GameNotes {
            game: "G".to_string(),
            notes: vec![manifest::Note {
                message: "hello".to_string(),
                source: None,
            }],
        };
        let cloud_initial = cloud_sync_modal(SyncDirection::Upload, CloudModalState::Initial, vec![]);
        let cloud_previewing = cloud_sync_modal(SyncDirection::Upload, CloudModalState::Previewing, vec![]);
        let cloud_previewed = cloud_sync_modal(SyncDirection::Upload, CloudModalState::Previewed, vec![]);
        let cloud_syncing = cloud_sync_modal(SyncDirection::Upload, CloudModalState::Syncing, vec![]);
        let cloud_synced = cloud_sync_modal(SyncDirection::Upload, CloudModalState::Synced, vec![]);
        let cloud_no_changes = cloud_sync_modal(SyncDirection::Upload, CloudModalState::NoChanges, vec![]);

        // blocks_automatic_backup
        for modal in [
            &Modal::Exiting,
            &confirm_backup,
            &confirm_restore,
            &Modal::UpdatingManifest,
            &cloud_initial,
            &Modal::ConfigureFtpRemote,
            &Modal::ConfigureSmbRemote,
            &webdav,
        ] {
            assert!(modal.blocks_automatic_backup(), "expected block for {:?}", modal.kind());
        }
        for modal in [
            &error_modal,
            &errors_modal,
            &Modal::NoMissingRoots,
            &missing_roots,
            &validation_empty,
            &app_update,
            &game_notes,
            &Modal::ActiveScanGames,
        ] {
            assert!(
                !modal.blocks_automatic_backup(),
                "expected no block for {:?}",
                modal.kind()
            );
        }

        // stackable
        assert!(error_modal.stackable());
        assert!(errors_modal.stackable());
        for modal in [
            &Modal::Exiting,
            &confirm_backup,
            &confirm_restore,
            &Modal::NoMissingRoots,
            &missing_roots,
            &validation_empty,
            &app_update,
            &Modal::UpdatingManifest,
            &cloud_initial,
            &Modal::ConfigureFtpRemote,
            &Modal::ConfigureSmbRemote,
            &webdav,
            &game_notes,
            &Modal::ActiveScanGames,
        ] {
            assert!(!modal.stackable(), "expected non-stackable for {:?}", modal.kind());
        }

        // variant
        assert!(matches!(Modal::Exiting.variant(), ModalVariant::Loading));
        assert!(matches!(Modal::UpdatingManifest.variant(), ModalVariant::Loading));

        for modal in [
            &error_modal,
            &errors_modal,
            &Modal::NoMissingRoots,
            &game_notes,
            &Modal::ActiveScanGames,
            &validation_empty,
            &cloud_synced,
            &cloud_no_changes,
        ] {
            assert!(
                matches!(modal.variant(), ModalVariant::Info),
                "expected Info for {modal:?}"
            );
        }

        for modal in [
            &confirm_backup,
            &confirm_restore,
            &missing_roots,
            &Modal::ConfigureFtpRemote,
            &Modal::ConfigureSmbRemote,
            &webdav,
            &app_update,
            &validation_invalid,
            &cloud_initial,
            &cloud_previewing,
            &cloud_previewed,
            &cloud_syncing,
        ] {
            assert!(
                matches!(modal.variant(), ModalVariant::Confirm),
                "expected Confirm for {modal:?}"
            );
        }

        // is_cloud_active
        assert!(cloud_previewing.is_cloud_active());
        assert!(cloud_syncing.is_cloud_active());
        assert!(!cloud_initial.is_cloud_active());
        assert!(!cloud_previewed.is_cloud_active());
        assert!(!cloud_synced.is_cloud_active());
        assert!(!cloud_no_changes.is_cloud_active());
        for modal in [
            &error_modal,
            &errors_modal,
            &Modal::Exiting,
            &confirm_backup,
            &confirm_restore,
            &Modal::NoMissingRoots,
            &missing_roots,
            &validation_empty,
            &app_update,
            &Modal::UpdatingManifest,
            &Modal::ConfigureFtpRemote,
            &Modal::ConfigureSmbRemote,
            &webdav,
            &game_notes,
            &Modal::ActiveScanGames,
        ] {
            assert!(!modal.is_cloud_active(), "expected inactive for {:?}", modal.kind());
        }

        // set_page
        let mut paged = cloud_initial.clone();
        paged.set_page(3);
        assert!(matches!(paged, Modal::ConfirmCloudSync { page: 3, .. }));

        let mut other = Modal::ActiveScanGames;
        other.set_page(5);
        assert_eq!(other, Modal::ActiveScanGames);
    }
}
