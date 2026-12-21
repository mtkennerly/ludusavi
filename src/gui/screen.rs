use std::collections::HashSet;

use iced::{Alignment, Length, keyboard, padding, widget::tooltip};

use crate::{
    cloud::{Remote, RemoteChoice},
    gui::{
        badge::Badge,
        button,
        common::{
            AutomaticBackupOutcome, BrowseFileSubject, BrowseSubject, Message, Operation, ScrollSubject, UndoSubject,
            WatchStatus,
        },
        editor,
        game_list::GameList,
        icon::Icon,
        search::CustomGamesFilter,
        shortcuts::TextHistories,
        style,
        widget::{
            Button, Column, Container, Element, IcedParentExt, Row, Tooltip, checkbox, number_input, pick_list, text,
        },
    },
    lang::{Language, TRANSLATOR},
    prelude::{AVAILABLE_PARALELLISM, STEAM_DECK, SyncDirection},
    resource::{
        cache::Cache,
        config::{self, BackupFormat, CloudFilter, Config, SortKey, Theme, ZipCompression},
        manifest::{Manifest, Store},
    },
    scan::{DuplicateDetector, Duplication, OperationStatus, ScanKind},
};

const RCLONE_URL: &str = "https://rclone.org/downloads";
const RELEASE_URL: &str = "https://github.com/mtkennerly/ludusavi/releases";

fn machine_badge() -> Badge {
    Badge::new(&TRANSLATOR.machine_settings(config::MACHINE.as_deref().unwrap_or("?")))
}

fn template(content: Column) -> Element {
    Container::new(content.spacing(15).align_x(Alignment::Center))
        .height(Length::Fill)
        .center_x(Length::Fill)
        .padding(padding::all(5))
        .into()
}

fn make_status_row<'a>(
    status: &OperationStatus,
    duplication: Duplication,
    scan_kind: ScanKind,
    filtering_duplicates: bool,
) -> Row<'a> {
    let size = 25;

    Row::new()
        .padding([0, 20])
        .align_y(Alignment::Center)
        .spacing(15)
        .push(text(TRANSLATOR.processed_games(status)).size(size))
        .push_if(status.changed_games.new > 0, || {
            Badge::new_entry_with_count(status.changed_games.new).view()
        })
        .push_if(status.changed_games.different > 0, || {
            Badge::changed_entry_with_count(status.changed_games.different).view()
        })
        .push(text("|").size(size))
        .push(text(TRANSLATOR.processed_bytes(status)).size(size))
        .push_if(filtering_duplicates || !duplication.resolved(), || {
            let mut badge = Badge::new(&TRANSLATOR.badge_duplicates());
            if filtering_duplicates {
                badge = badge.on_press(Message::FilterDuplicates { scan_kind, game: None });
            }
            badge.view()
        })
}

#[derive(Default)]
pub struct Backup {
    pub log: GameList,
    pub previewed_games: HashSet<String>,
    pub duplicate_detector: DuplicateDetector,
}

impl Backup {
    const SCAN_KIND: ScanKind = ScanKind::Backup;

    pub fn new(config: &Config, cache: &Cache) -> Self {
        Self {
            log: GameList::with_recent_games(Self::SCAN_KIND, config, cache),
            ..Default::default()
        }
    }

    pub fn view(
        &self,
        config: &Config,
        manifest: &Manifest,
        operation: &Operation,
        histories: &TextHistories,
        modifiers: &keyboard::Modifiers,
    ) -> Element {
        let sort = &config.backup.sort;

        let duplicatees = self.log.duplicatees(&self.duplicate_detector);

        let content = Column::new()
            .push(
                Row::new()
                    .padding([0, 20])
                    .spacing(20)
                    .align_y(Alignment::Center)
                    .push(button::backup_preview(operation, self.log.is_filtered()))
                    .push(button::backup(operation, self.log.is_filtered()))
                    .push(button::toggle_all_scanned_games(
                        self.log.all_visible_entries_selected(
                            config,
                            Self::SCAN_KIND,
                            manifest,
                            &self.duplicate_detector,
                            duplicatees.as_ref(),
                        ),
                        self.log.is_filtered(),
                    ))
                    .push(button::filter(self.log.search.show))
                    .push_if(config.backup.game_settings == config::GameSettings::Separate, || {
                        machine_badge().view()
                    }),
            )
            .push(make_status_row(
                &self.log.compute_operation_status(
                    config,
                    Self::SCAN_KIND,
                    manifest,
                    &self.duplicate_detector,
                    duplicatees.as_ref(),
                ),
                self.duplicate_detector.overall(),
                Self::SCAN_KIND,
                self.log.filter_duplicates_of.is_some(),
            ))
            .push(
                Row::new()
                    .padding([0, 20])
                    .spacing(20)
                    .align_y(Alignment::Center)
                    .push(text(TRANSLATOR.backup_target_label()))
                    .push(histories.input(UndoSubject::BackupTarget))
                    .push(button::choose_folder(BrowseSubject::BackupTarget, modifiers))
                    .push("|")
                    .push(text(TRANSLATOR.sort_label()))
                    .push(
                        pick_list(SortKey::ALL, Some(sort.key), Message::config(config::Event::SortKey))
                            .class(style::PickList::Primary),
                    )
                    .push(button::sort_order(sort.reversed)),
            )
            .push(self.log.view(
                Self::SCAN_KIND,
                config,
                manifest,
                &self.duplicate_detector,
                duplicatees.as_ref(),
                operation,
                histories,
                modifiers,
            ));

        template(content)
    }
}

#[derive(Default)]
pub struct Restore {
    pub log: GameList,
    pub duplicate_detector: DuplicateDetector,
}

impl Restore {
    const SCAN_KIND: ScanKind = ScanKind::Restore;

    pub fn new(config: &Config, cache: &Cache) -> Self {
        Self {
            log: GameList::with_recent_games(Self::SCAN_KIND, config, cache),
            ..Default::default()
        }
    }

    pub fn view(
        &self,
        config: &Config,
        manifest: &Manifest,
        operation: &Operation,
        histories: &TextHistories,
        modifiers: &keyboard::Modifiers,
    ) -> Element {
        let sort = &config.restore.sort;

        let duplicatees = self.log.duplicatees(&self.duplicate_detector);

        let content = Column::new()
            .push(
                Row::new()
                    .padding([0, 20])
                    .spacing(20)
                    .align_y(Alignment::Center)
                    .push(button::restore_preview(operation, self.log.is_filtered()))
                    .push(button::restore(operation, self.log.is_filtered()))
                    .push(button::toggle_all_scanned_games(
                        self.log.all_visible_entries_selected(
                            config,
                            Self::SCAN_KIND,
                            manifest,
                            &self.duplicate_detector,
                            duplicatees.as_ref(),
                        ),
                        self.log.is_filtered(),
                    ))
                    .push(button::validate_backups(operation))
                    .push(button::filter(self.log.search.show)),
            )
            .push(make_status_row(
                &self.log.compute_operation_status(
                    config,
                    Self::SCAN_KIND,
                    manifest,
                    &self.duplicate_detector,
                    duplicatees.as_ref(),
                ),
                self.duplicate_detector.overall(),
                Self::SCAN_KIND,
                self.log.filter_duplicates_of.is_some(),
            ))
            .push(
                Row::new()
                    .padding([0, 20])
                    .spacing(20)
                    .align_y(Alignment::Center)
                    .push(text(TRANSLATOR.restore_source_label()))
                    .push(histories.input(UndoSubject::RestoreSource))
                    .push(button::choose_folder(BrowseSubject::RestoreSource, modifiers))
                    .push("|")
                    .push(text(TRANSLATOR.sort_label()))
                    .push(
                        pick_list(SortKey::ALL, Some(sort.key), Message::config(config::Event::SortKey))
                            .class(style::PickList::Primary),
                    )
                    .push(button::sort_order(sort.reversed)),
            )
            .push_if(!config.backup.game_settings.together(), || {
                let mut row = Row::new().spacing(10).align_y(Alignment::Center);
                for (part, path) in config.backup.targets() {
                    let mut badge = match part {
                        crate::scan::Partition::All => continue,
                        crate::scan::Partition::Saves => Badge::new(&TRANSLATOR.shared_saves()),
                        crate::scan::Partition::Settings => machine_badge(),
                    }
                    .tooltip(path.render());
                    if path != config.restore.path && operation.idle() {
                        badge = badge.faded(true).on_press(Message::SelectRestoreSource(path));
                    }
                    row = row.push(badge.view());
                }
                row
            })
            .push(self.log.view(
                Self::SCAN_KIND,
                config,
                manifest,
                &self.duplicate_detector,
                duplicatees.as_ref(),
                operation,
                histories,
                modifiers,
            ));

        template(content)
    }
}

#[derive(Default)]
pub struct CustomGames {
    pub filter: CustomGamesFilter,
}

impl CustomGames {
    pub fn view<'a>(
        &'a self,
        config: &Config,
        manifest: &Manifest,
        operating: bool,
        histories: &'a TextHistories,
        modifiers: &keyboard::Modifiers,
    ) -> Element<'a> {
        let content = Column::new()
            .push(
                Row::new()
                    .padding([0, 20])
                    .spacing(20)
                    .align_y(Alignment::Center)
                    .push(button::add_game())
                    .push(button::toggle_all_custom_games(
                        self.all_visible_game_selected(config),
                        self.is_filtered(),
                    ))
                    .push(button::sort(config::Event::SortCustomGames))
                    .push(button::filter(self.filter.enabled)),
            )
            .push(self.filter.view(histories))
            .push(editor::custom_games(
                config,
                manifest,
                operating,
                histories,
                modifiers,
                &self.filter,
            ));

        template(content)
    }

    fn is_filtered(&self) -> bool {
        self.filter.enabled
    }

    pub fn visible_games(&self, config: &Config) -> Vec<usize> {
        config
            .custom_games
            .iter()
            .enumerate()
            .filter_map(|(i, game)| self.filter.qualifies(game).then_some(i))
            .collect()
    }

    fn all_visible_game_selected(&self, config: &Config) -> bool {
        config
            .custom_games
            .iter()
            .filter(|game| self.filter.qualifies(game))
            .all(|x| !x.ignore)
    }
}

pub fn other<'a>(
    updating_manifest: bool,
    config: &'a Config,
    cache: &'a Cache,
    operation: &Operation,
    watch_status: &WatchStatus,
    histories: &'a TextHistories,
    modifiers: &keyboard::Modifiers,
) -> Element<'a> {
    let is_rclone_valid = config.apps.rclone.is_valid();
    let is_cloud_configured = config.cloud.remote.is_some();
    let is_cloud_path_valid = crate::cloud::validate_cloud_path(&config.cloud.path).is_ok();
    let can_sync = is_cloud_configured && is_cloud_path_valid;

    let content = Column::new()
        .push_if(*STEAM_DECK, || {
            Row::new()
                .padding([0, 20])
                .spacing(20)
                .align_y(iced::Alignment::Center)
                .push(
                    Button::new(text(TRANSLATOR.exit_button()).align_x(iced::alignment::Horizontal::Center))
                        .on_press(Message::Exit { user: true })
                        .width(125)
                        .class(style::Button::Negative)
                        .padding(5),
                )
        })
        .push({
            let content = Column::new()
                .spacing(20)
                .padding(padding::top(0).bottom(5).left(15).right(15))
                .width(Length::Fill)
                .push(
                    Container::new(
                        Column::new()
                            .padding(5)
                            .spacing(10)
                            .push(
                                Row::new()
                                    .align_y(iced::Alignment::Center)
                                    .spacing(20)
                                    .push(text(TRANSLATOR.field_language()))
                                    .push(
                                        pick_list(
                                            Language::ALL,
                                            Some(config.language),
                                            Message::config(config::Event::Language),
                                        )
                                        .class(style::PickList::Primary),
                                    ),
                            )
                            .push(
                                Row::new()
                                    .align_y(iced::Alignment::Center)
                                    .spacing(20)
                                    .push(text(TRANSLATOR.field_theme()))
                                    .push(
                                        pick_list(
                                            Theme::ALL,
                                            Some(config.theme),
                                            Message::config(config::Event::Theme),
                                        )
                                        .class(style::PickList::Primary),
                                    ),
                            )
                            .push(
                                Row::new()
                                    .align_y(iced::Alignment::Center)
                                    .spacing(20)
                                    .push(checkbox(
                                        TRANSLATOR.new_version_check(),
                                        config.release.check,
                                        Message::config(config::Event::CheckRelease),
                                    ))
                                    .push(button::open_url_icon(RELEASE_URL.to_string())),
                            )
                            .push(checkbox(
                                TRANSLATOR.close_to_tray(),
                                config.runtime.close_to_tray,
                                Message::config(config::Event::CloseToTray),
                            )),
                    )
                    .class(style::Container::GameListEntry),
                )
                .push(
                    Column::new().spacing(5).push(text(TRANSLATOR.scan_field())).push(
                        Container::new(
                            Column::new()
                                .padding(5)
                                .spacing(10)
                                .push({
                                    AVAILABLE_PARALELLISM.map(|max_threads| {
                                        Column::new()
                                            .spacing(5)
                                            .push(checkbox(
                                                TRANSLATOR.override_max_threads(),
                                                config.runtime.threads.is_some(),
                                                Message::config(config::Event::OverrideMaxThreads),
                                            ))
                                            .push({
                                                config.runtime.threads.map(|threads| {
                                                    Container::new(number_input(
                                                        threads.get() as i32,
                                                        TRANSLATOR.threads_label(),
                                                        1..=(max_threads.get() as i32),
                                                        Message::config(|x| config::Event::MaxThreads(x as usize)),
                                                    ))
                                                    .padding(padding::left(35))
                                                })
                                            })
                                    })
                                })
                                .push(
                                    checkbox(
                                        TRANSLATOR.explanation_for_exclude_store_screenshots(),
                                        config.backup.filter.exclude_store_screenshots,
                                        Message::config(config::Event::ExcludeStoreScreenshots),
                                    )
                                    .class(style::Checkbox),
                                )
                                .push(checkbox(
                                    TRANSLATOR.show_disabled_games(),
                                    config.scan.show_deselected_games,
                                    Message::config(config::Event::ShowDeselectedGames),
                                ))
                                .push(checkbox(
                                    TRANSLATOR.show_unchanged_games(),
                                    config.scan.show_unchanged_games,
                                    Message::config(config::Event::ShowUnchangedGames),
                                ))
                                .push(checkbox(
                                    TRANSLATOR.show_unscanned_games(),
                                    config.scan.show_unscanned_games,
                                    Message::config(config::Event::ShowUnscannedGames),
                                ))
                                .push(checkbox(
                                    TRANSLATOR.field(&TRANSLATOR.explanation_for_exclude_cloud_games()),
                                    config.backup.filter.cloud.exclude,
                                    Message::config(move |exclude| {
                                        config::Event::CloudFilter(CloudFilter {
                                            exclude,
                                            ..config.backup.filter.cloud
                                        })
                                    }),
                                ))
                                .push(
                                    Row::new()
                                        .padding(padding::left(35))
                                        .spacing(10)
                                        .push(
                                            checkbox(
                                                TRANSLATOR.store(&Store::Epic),
                                                config.backup.filter.cloud.epic,
                                                Message::config(move |epic| {
                                                    config::Event::CloudFilter(CloudFilter {
                                                        epic,
                                                        ..config.backup.filter.cloud
                                                    })
                                                }),
                                            )
                                            .class(style::Checkbox),
                                        )
                                        .push(
                                            checkbox(
                                                TRANSLATOR.store(&Store::Gog),
                                                config.backup.filter.cloud.gog,
                                                Message::config(move |gog| {
                                                    config::Event::CloudFilter(CloudFilter {
                                                        gog,
                                                        ..config.backup.filter.cloud
                                                    })
                                                }),
                                            )
                                            .class(style::Checkbox),
                                        )
                                        .push(
                                            checkbox(
                                                format!(
                                                    "{} / {}",
                                                    TRANSLATOR.store(&Store::Origin),
                                                    TRANSLATOR.store(&Store::Ea)
                                                ),
                                                config.backup.filter.cloud.origin,
                                                Message::config(move |origin| {
                                                    config::Event::CloudFilter(CloudFilter {
                                                        origin,
                                                        ..config.backup.filter.cloud
                                                    })
                                                }),
                                            )
                                            .class(style::Checkbox),
                                        )
                                        .push(
                                            checkbox(
                                                TRANSLATOR.store(&Store::Steam),
                                                config.backup.filter.cloud.steam,
                                                Message::config(move |steam| {
                                                    config::Event::CloudFilter(CloudFilter {
                                                        steam,
                                                        ..config.backup.filter.cloud
                                                    })
                                                }),
                                            )
                                            .class(style::Checkbox),
                                        )
                                        .push(
                                            checkbox(
                                                TRANSLATOR.store(&Store::Uplay),
                                                config.backup.filter.cloud.uplay,
                                                Message::config(move |uplay| {
                                                    config::Event::CloudFilter(CloudFilter {
                                                        uplay,
                                                        ..config.backup.filter.cloud
                                                    })
                                                }),
                                            )
                                            .class(style::Checkbox),
                                        ),
                                ),
                        )
                        .class(style::Container::GameListEntry),
                    ),
                )
                .push(
                    Column::new().spacing(5).push(text(TRANSLATOR.backup_field())).push(
                        Container::new(
                            Column::new()
                                .padding(5)
                                .spacing(10)
                                .push(
                                    Row::new()
                                        .spacing(20)
                                        .height(30)
                                        .align_y(Alignment::Center)
                                        .push({
                                            number_input(
                                                config.backup.retention.full.get() as i32,
                                                TRANSLATOR.full_retention(),
                                                1..=255,
                                                Message::config(|x| config::Event::FullRetention(x as u8)),
                                            )
                                        })
                                        .push({
                                            number_input(
                                                config.backup.retention.differential as i32,
                                                TRANSLATOR.differential_retention(),
                                                0..=255,
                                                Message::config(|x| config::Event::DiffRetention(x as u8)),
                                            )
                                        }),
                                )
                                .push(
                                    Row::new()
                                        .spacing(20)
                                        .align_y(Alignment::Center)
                                        .push(
                                            Row::new()
                                                .spacing(5)
                                                .align_y(Alignment::Center)
                                                .push(text(TRANSLATOR.backup_format_field()))
                                                .push(
                                                    pick_list(
                                                        BackupFormat::ALL,
                                                        Some(config.backup.format.chosen),
                                                        Message::config(config::Event::BackupFormat),
                                                    )
                                                    .class(style::PickList::Primary),
                                                ),
                                        )
                                        .push_if(config.backup.format.chosen == BackupFormat::Zip, || {
                                            Row::new()
                                                .spacing(5)
                                                .align_y(Alignment::Center)
                                                .push(text(TRANSLATOR.backup_compression_field()))
                                                .push(
                                                    pick_list(
                                                        ZipCompression::ALL,
                                                        Some(config.backup.format.zip.compression),
                                                        Message::config(config::Event::BackupCompression),
                                                    )
                                                    .class(style::PickList::Primary),
                                                )
                                        })
                                        .push(match (config.backup.format.level(), config.backup.format.range()) {
                                            (Some(level), Some(range)) => Some(number_input(
                                                level,
                                                TRANSLATOR.backup_compression_level_field(),
                                                range,
                                                Message::config(config::Event::CompressionLevel),
                                            )),
                                            _ => None,
                                        }),
                                )
                                .push(Row::new().spacing(5).align_y(Alignment::Center).push(checkbox(
                                    TRANSLATOR.skip_unconstructive_backups(),
                                    config.backup.only_constructive,
                                    Message::config(config::Event::OnlyConstructiveBackups),
                                )))
                                .push(
                                    Row::new()
                                        .spacing(5)
                                        .align_y(Alignment::Center)
                                        .push(text(TRANSLATOR.game_settings_field()))
                                        .push(
                                            pick_list(
                                                config::GameSettings::ALL,
                                                Some(config.backup.game_settings),
                                                Message::config(config::Event::GameSettings),
                                            )
                                            .class(style::PickList::Primary),
                                        )
                                        .push_if(config.backup.game_settings == config::GameSettings::Separate, || {
                                            machine_badge().view()
                                        }),
                                )
                                .push(Row::new().spacing(5).align_y(Alignment::Center).push(checkbox(
                                    TRANSLATOR.automatic_backup_enabled(),
                                    config.backup.automatic.enabled,
                                    Message::config(config::Event::AutomaticBackupEnabled),
                                )))
                                .push_if(config.backup.automatic.enabled, || {
                                    Row::new()
                                        .padding(padding::left(29))
                                        .spacing(20)
                                        .height(30)
                                        .align_y(Alignment::Center)
                                        .push(number_input(
                                            config.backup.automatic.poll_interval as i32,
                                            TRANSLATOR.automatic_backup_poll_interval(),
                                            config::AutomaticBackup::POLL_INTERVAL_RANGE,
                                            Message::config(|x| config::Event::AutomaticBackupPollInterval(x as u64)),
                                        ))
                                        .push(number_input(
                                            config.backup.automatic.exit_delay as i32,
                                            TRANSLATOR.automatic_backup_exit_delay(),
                                            config::AutomaticBackup::EXIT_DELAY_RANGE,
                                            Message::config(|x| config::Event::AutomaticBackupExitDelay(x as u64)),
                                        ))
                                })
                                .push_if(config.backup.automatic.enabled, || {
                                    Row::new()
                                        .padding(padding::left(29))
                                        .spacing(5)
                                        .align_y(Alignment::Center)
                                        .push(checkbox(
                                            TRANSLATOR.automatic_backup_notifications(),
                                            config.backup.automatic.notifications,
                                            Message::config(config::Event::AutomaticBackupNotifications),
                                        ))
                                })
                                .push_if(
                                    config.backup.automatic.enabled
                                        && !*crate::prelude::FLATPAK
                                        && watch_status.has_display_info(),
                                    || {
                                        let mut status = Column::new().padding(padding::left(29)).spacing(5);
                                        if !watch_status.index_built {
                                            status = status.push(text(TRANSLATOR.loading()));
                                        }
                                        if !watch_status.running_games.is_empty() {
                                            status = status.push(
                                                Row::new()
                                                    .spacing(5)
                                                    .align_y(Alignment::Center)
                                                    .push(Badge::new(&TRANSLATOR.running_label()).view())
                                                    .push(text(watch_status.running_games.join(", "))),
                                            );
                                        }
                                        if !watch_status.pending_games.is_empty() {
                                            status = status.push(
                                                Row::new()
                                                    .spacing(5)
                                                    .align_y(Alignment::Center)
                                                    .push(Badge::new(&TRANSLATOR.pending_label()).faded(true).view())
                                                    .push(text(watch_status.pending_games.join(", "))),
                                            );
                                        }
                                        if let Some(last) = &watch_status.last_backup {
                                            let short_time = last.when.format("%H:%M").to_string();
                                            let full_time = last.when.format("%Y-%m-%dT%H:%M:%S").to_string();
                                            let outcome_indicator: Element = match last.outcome {
                                                AutomaticBackupOutcome::New => Badge::new_entry().view().into(),
                                                AutomaticBackupOutcome::Updated => Badge::changed_entry().view().into(),
                                                AutomaticBackupOutcome::Unchanged => {
                                                    Badge::unchanged_entry().view().into()
                                                }
                                                AutomaticBackupOutcome::Failed => Tooltip::new(
                                                    Icon::Error.text_narrow().class(style::Text::Failure),
                                                    text(TRANSLATOR.badge_failed()).size(16),
                                                    tooltip::Position::Top,
                                                )
                                                .gap(5)
                                                .class(style::Container::Tooltip)
                                                .into(),
                                            };
                                            status = status.push(
                                                Row::new()
                                                    .spacing(5)
                                                    .align_y(Alignment::Center)
                                                    .push(
                                                        Badge::new(&TRANSLATOR.backup_at_time(&short_time))
                                                            .tooltip(full_time)
                                                            .view(),
                                                    )
                                                    .push(outcome_indicator)
                                                    .push(text(last.games.join(", "))),
                                            );
                                        }
                                        status
                                    },
                                )
                                .push_if(*crate::prelude::FLATPAK, || {
                                    text(TRANSLATOR.prefix_warning(&TRANSLATOR.automatic_backup_flatpak_warning()))
                                        .class(style::Text::Failure)
                                }),
                        )
                        .class(style::Container::GameListEntry),
                    ),
                )
                .push(
                    Column::new()
                        .spacing(5)
                        .push(
                            Row::new()
                                .align_y(iced::Alignment::Center)
                                .push(text(TRANSLATOR.manifest_label()).width(100))
                                .push(button::refresh(
                                    Message::UpdateManifest { force: true },
                                    updating_manifest,
                                )),
                        )
                        .push(editor::manifest(config, cache, histories, modifiers).padding(padding::top(10))),
                )
                .push(
                    Column::new()
                        .spacing(5)
                        .push(
                            Row::new()
                                .align_y(iced::Alignment::Center)
                                .push(text(TRANSLATOR.cloud_field()).width(100)),
                        )
                        .push(
                            Container::new({
                                let mut column = Column::new().spacing(5).push(
                                    Row::new()
                                        .spacing(20)
                                        .align_y(Alignment::Center)
                                        .push(text(TRANSLATOR.rclone_label()).width(70))
                                        .push(histories.input(UndoSubject::RcloneExecutable))
                                        .push_if(!is_rclone_valid, || {
                                            Icon::Error.text().width(Length::Shrink).class(style::Text::Failure)
                                        })
                                        .push(button::choose_file(BrowseFileSubject::RcloneExecutable, modifiers))
                                        .push(histories.input(UndoSubject::RcloneArguments)),
                                );

                                if is_rclone_valid {
                                    let choice: RemoteChoice = config.cloud.remote.as_ref().into();
                                    column = column
                                        .push({
                                            let mut row = Row::new()
                                                .spacing(20)
                                                .align_y(Alignment::Center)
                                                .push(text(TRANSLATOR.remote_label()).width(70))
                                                .push_if(!operation.idle(), || {
                                                    text(choice.to_string())
                                                        .height(30)
                                                        .align_y(iced::alignment::Vertical::Center)
                                                })
                                                .push_if(operation.idle(), || {
                                                    pick_list(
                                                        RemoteChoice::ALL,
                                                        Some(choice),
                                                        Message::EditedCloudRemote,
                                                    )
                                                });

                                            if let Some(Remote::Custom { .. }) = &config.cloud.remote {
                                                row = row
                                                    .push(text(TRANSLATOR.remote_name_label()))
                                                    .push(histories.input(UndoSubject::CloudRemoteId));
                                            }

                                            if let Some(description) =
                                                config.cloud.remote.as_ref().and_then(|x| x.description())
                                            {
                                                row = row.push(text(description));
                                            }

                                            row
                                        })
                                        .push_if(choice != RemoteChoice::None, || {
                                            Row::new()
                                                .spacing(20)
                                                .align_y(Alignment::Center)
                                                .push(text(TRANSLATOR.folder_label()).width(70))
                                                .push(histories.input(UndoSubject::CloudPath))
                                                .push_if(!is_cloud_path_valid, || {
                                                    Icon::Error.text().width(Length::Shrink).class(style::Text::Failure)
                                                })
                                        })
                                        .push_if(can_sync, || {
                                            Row::new()
                                                .spacing(20)
                                                .push_if(!config.backup.game_settings.together(), || {
                                                    Badge::new(&TRANSLATOR.shared_saves()).view()
                                                })
                                                .align_y(Alignment::Center)
                                                .push(button::upload(operation))
                                                .push(button::download(operation))
                                                .push(checkbox(
                                                    TRANSLATOR.synchronize_automatically(),
                                                    config.cloud.synchronize,
                                                    Message::config(|_| config::Event::ToggleCloudSynchronize),
                                                ))
                                        })
                                        .push_if(
                                            can_sync && config.backup.game_settings == config::GameSettings::Separate,
                                            || {
                                                Row::new()
                                                    .spacing(20)
                                                    .align_y(Alignment::Center)
                                                    .push(machine_badge().view())
                                                    .push(button::settings_cloud(operation, SyncDirection::Upload))
                                                    .push(button::settings_cloud(operation, SyncDirection::Download))
                                                    .push(text(TRANSLATOR.manual_cloud_only()))
                                            },
                                        )
                                        .push_if(!is_cloud_configured, || text(TRANSLATOR.cloud_not_configured()))
                                        .push_if(!is_cloud_path_valid, || {
                                            text(TRANSLATOR.prefix_warning(&TRANSLATOR.cloud_path_invalid()))
                                                .class(style::Text::Failure)
                                        });
                                } else {
                                    column = column
                                        .push(
                                            text(TRANSLATOR.prefix_warning(&TRANSLATOR.rclone_unavailable()))
                                                .class(style::Text::Failure),
                                        )
                                        .push(button::open_url(TRANSLATOR.get_rclone_button(), RCLONE_URL.to_string()));
                                }

                                column
                            })
                            .padding(5)
                            .class(style::Container::GameListEntry),
                        ),
                )
                .push(
                    Column::new().spacing(5).push(text(TRANSLATOR.roots_label())).push(
                        Container::new(
                            Column::new()
                                .padding(5)
                                .spacing(4)
                                .push(editor::root(config, histories, modifiers)),
                        )
                        .class(style::Container::GameListEntry),
                    ),
                )
                .push(
                    Column::new()
                        .push(text(TRANSLATOR.ignored_items_label()))
                        .push(editor::ignored_items(config, histories, modifiers).padding(padding::top(10))),
                )
                .push(
                    Column::new()
                        .push(text(TRANSLATOR.redirects_label()))
                        .push(editor::redirect(config, histories, modifiers).padding(padding::top(10))),
                );
            ScrollSubject::Other.into_widget(content)
        });

    template(content)
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::resource::config::CustomGame;

    #[test]
    fn custom_games_visible_games_and_all_visible_selected() {
        let mut config = Config {
            custom_games: vec![
                CustomGame {
                    name: "Alpha Quest".to_string(),
                    ignore: false,
                    ..Default::default()
                },
                CustomGame {
                    name: "Beta World".to_string(),
                    ignore: true,
                    ..Default::default()
                },
                CustomGame {
                    name: "Alpha Sequel".to_string(),
                    ignore: false,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        let mut screen = CustomGames::default();

        // Filter disabled: all games visible; one is ignored so not all selected.
        assert_eq!(screen.visible_games(&config), vec![0, 1, 2]);
        assert!(!screen.all_visible_game_selected(&config));

        // Filter enabled with empty query still shows all games.
        screen.filter.enabled = true;
        assert_eq!(screen.visible_games(&config), vec![0, 1, 2]);
        assert!(!screen.all_visible_game_selected(&config));

        // Filtering to "alpha" hides the ignored "Beta World" entry, so all visible are selected.
        screen.filter.name = "alpha".to_string();
        assert_eq!(screen.visible_games(&config), vec![0, 2]);
        assert!(screen.all_visible_game_selected(&config));

        // Ignoring one of the visible games flips all_visible_game_selected to false.
        config.custom_games[2].ignore = true;
        assert!(!screen.all_visible_game_selected(&config));

        // Filter matching no games yields empty vec and vacuous true for all_visible_game_selected.
        screen.filter.name = "zzzzzz".to_string();
        assert!(screen.visible_games(&config).is_empty());
        assert!(screen.all_visible_game_selected(&config));
    }
}
