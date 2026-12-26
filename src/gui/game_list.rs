use std::collections::{BTreeSet, HashSet};

use iced::{
    Alignment, Length, alignment::Horizontal as HorizontalAlignment, keyboard::Modifiers, padding, widget::tooltip,
};

use crate::{
    gui::{
        badge::Badge,
        button,
        common::{
            BackupPhase, GameAction, GameSelection, Message, Operation, RestorePhase, Screen, ScrollSubject,
            UndoSubject,
        },
        file_tree::FileTree,
        icon::Icon,
        search::FilterComponent,
        shortcuts::TextHistories,
        style,
        widget::{
            Button, Column, Container, IcedButtonExt, IcedParentExt, Row, Tooltip, checkbox, pick_list, text,
            text_editor,
        },
    },
    lang::TRANSLATOR,
    prelude::Error,
    resource::{
        cache::Cache,
        config::{self, Config, Sort},
        manifest::{self, Manifest, Os},
    },
    scan::{
        BackupInfo, DuplicateDetector, OperationStatus, ScanChange, ScanInfo, ScanKind, game_filter, layout::GameLayout,
    },
};

#[derive(Default)]
pub struct GameListEntry {
    pub scan_info: ScanInfo,
    pub backup_info: Option<BackupInfo>,
    pub tree: Option<FileTree>,
    pub comment_editor: Option<iced::widget::text_editor::Content<iced::Renderer>>,
    pub game_layout: Option<GameLayout>,
    /// The `scan_info` gets mutated in response to things like toggling saves off,
    /// so we need a persistent flag to say if the game has been scanned yet.
    pub scanned: bool,
}

impl GameListEntry {
    fn view(
        &self,
        scan_kind: ScanKind,
        config: &Config,
        manifest: &Manifest,
        duplicate_detector: &DuplicateDetector,
        operation: &Operation,
        expanded: bool,
        modifiers: &Modifiers,
        filtering_duplicates: bool,
    ) -> Container {
        let successful = match &self.backup_info {
            Some(x) => x.successful(),
            _ => true,
        };

        let enabled = config.is_game_enabled_for_operation(&self.scan_info.game_name, scan_kind);
        let all_items_ignored = self.scan_info.all_ignored();
        let customized = config.is_game_customized(&self.scan_info.game_name);
        let customized_pure = customized && !manifest.0.contains_key(&self.scan_info.game_name);
        let name = self.scan_info.game_name.clone();
        let operating = !operation.idle();
        let changes = self.scan_info.overall_change();
        let duplication = duplicate_detector.is_game_duplicated(&self.scan_info.game_name);
        let display_name = config.display_name(&self.scan_info.game_name);

        Container::new(
            Column::new()
                .padding(5)
                .spacing(5)
                .align_x(Alignment::Center)
                .push(
                    Row::new()
                        .spacing(15)
                        .align_y(Alignment::Center)
                        .push({
                            let name = name.clone();
                            checkbox(
                                "",
                                enabled,
                                Message::config(move |enabled| config::Event::GameListEntryEnabled {
                                    name: name.clone(),
                                    enabled,
                                    scan_kind,
                                }),
                            )
                            .spacing(0)
                            .class(style::Checkbox)
                        })
                        .push(
                            Button::new(text(display_name.to_string()).align_x(HorizontalAlignment::Center))
                                .on_press_maybe(if self.scanned {
                                    Some(Message::ToggleGameListEntryExpanded {
                                        name: self.scan_info.game_name.clone(),
                                    })
                                } else if !operating {
                                    match scan_kind {
                                        ScanKind::Backup => Some(Message::Backup(BackupPhase::Start {
                                            preview: true,
                                            repair: false,
                                            jump: false,
                                            games: Some(GameSelection::single(self.scan_info.game_name.clone())),
                                        })),
                                        ScanKind::Restore => Some(Message::Restore(RestorePhase::Start {
                                            preview: true,
                                            games: Some(GameSelection::single(self.scan_info.game_name.clone())),
                                        })),
                                    }
                                } else {
                                    None
                                })
                                .class(if !self.scanned {
                                    style::Button::GameListEntryTitleUnscanned
                                } else if !enabled || all_items_ignored {
                                    style::Button::GameListEntryTitleDisabled
                                } else if successful {
                                    style::Button::GameListEntryTitle
                                } else {
                                    style::Button::GameListEntryTitleFailed
                                })
                                .width(Length::Fill)
                                .padding(2),
                        )
                        .push(match changes {
                            ScanChange::New => Some(Badge::new_entry().faded(!enabled).view()),
                            ScanChange::Different => Some(Badge::changed_entry().faded(!enabled).view()),
                            ScanChange::Removed => None,
                            ScanChange::Same => None,
                            ScanChange::Unknown => None,
                        })
                        .push_if(self.scan_info.any_ignored(), || {
                            Badge::new(
                                &TRANSLATOR
                                    .processed_subset(self.scan_info.total_items(), self.scan_info.enabled_items()),
                            )
                            .view()
                        })
                        .push_if(!duplication.unique(), || {
                            Badge::new(&TRANSLATOR.badge_duplicates())
                                .faded(duplication.resolved())
                                .on_press(Message::FilterDuplicates {
                                    scan_kind,
                                    game: (!filtering_duplicates).then_some(name.clone()),
                                })
                                .view()
                        })
                        .push_if(customized, || {
                            Badge::new(&TRANSLATOR.custom_label().to_uppercase())
                                .on_press(Message::ShowCustomGame { name: name.clone() })
                                .view()
                        })
                        .push_if(display_name != name, || {
                            Badge::new(&TRANSLATOR.alias_label().to_uppercase())
                                .on_press(Message::ShowCustomGame {
                                    name: display_name.to_string(),
                                })
                                .view()
                        })
                        .push_if(!successful, || Badge::new(&TRANSLATOR.badge_failed()).view())
                        .push({
                            self.scan_info
                                .backup
                                .as_ref()
                                .and_then(|backup| backup.comment().cloned())
                                .map(|comment| {
                                    Tooltip::new(
                                        Icon::Comment.text().width(Length::Shrink),
                                        text(comment).size(16),
                                        tooltip::Position::Top,
                                    )
                                    .gap(5)
                                    .class(style::Container::Tooltip)
                                })
                        })
                        .push({
                            manifest.0.get(&name).and_then(|data| {
                                (scan_kind.is_backup() && !data.notes.is_empty())
                                    .then(|| button::show_game_notes(name.clone(), data.notes.clone()))
                            })
                        })
                        .push({
                            self.scan_info
                                .backup
                                .as_ref()
                                .and_then(|backup| backup.os())
                                .and_then(|os| {
                                    (os != Os::HOST && os != Os::Other).then(|| Badge::new(&format!("{os:?}")).view())
                                })
                        })
                        .push({
                            self.scan_info
                                .backup
                                .as_ref()
                                .and_then(|backup| backup.locked().then_some(Icon::Lock.text().width(Length::Shrink)))
                        })
                        .push(
                            Row::new()
                                .push({
                                    if self.scan_info.available_backups.len() == 1 {
                                        self.scan_info.backup.as_ref().map(|backup| {
                                            Container::new(
                                                text(backup.label())
                                                    .size(14)
                                                    .line_height(1.1)
                                                    .align_x(HorizontalAlignment::Center),
                                            )
                                            .padding(padding::top(2).right(2))
                                            .center_x(150)
                                            .center_y(20)
                                        })
                                    } else if !self.scan_info.available_backups.is_empty() {
                                        if operating {
                                            self.scan_info.backup.as_ref().map(|backup| {
                                                Container::new(
                                                    Container::new(
                                                        text(backup.label())
                                                            .size(14)
                                                            .align_x(HorizontalAlignment::Center),
                                                    )
                                                    .padding(padding::top(2))
                                                    .center_x(148)
                                                    .center_y(25)
                                                    .class(style::Container::DisabledBackup),
                                                )
                                                .padding(padding::right(2))
                                            })
                                        } else {
                                            let game = self.scan_info.game_name.clone();
                                            let content = Container::new(
                                                pick_list(
                                                    self.scan_info.available_backups.clone(),
                                                    self.scan_info.backup.as_ref().cloned(),
                                                    move |backup| Message::SelectedBackupToRestore {
                                                        game: game.clone(),
                                                        backup,
                                                    },
                                                )
                                                .text_size(12)
                                                .width(Length::Fill)
                                                .class(style::PickList::Backup),
                                            )
                                            .padding(padding::right(2))
                                            .center_x(150)
                                            .center_y(25);
                                            Some(content)
                                        }
                                    } else {
                                        None
                                    }
                                })
                                .push({
                                    let confirm = !modifiers.alt();
                                    let action = if modifiers.shift() {
                                        Some(match scan_kind {
                                            ScanKind::Backup => GameAction::PreviewBackup,
                                            ScanKind::Restore => GameAction::PreviewRestore,
                                        })
                                    } else if modifiers.command() {
                                        Some(match scan_kind {
                                            ScanKind::Backup => GameAction::Backup { confirm },
                                            ScanKind::Restore => GameAction::Restore { confirm },
                                        })
                                    } else {
                                        None
                                    };
                                    if let Some(action) = action {
                                        let button = Button::new(action.icon().text().width(45))
                                            .on_press_if(!operating, || Message::GameAction {
                                                action,
                                                game: self.scan_info.game_name.clone(),
                                            })
                                            .class(style::Button::GameActionPrimary)
                                            .padding(2);
                                        Container::new(
                                            Tooltip::new(
                                                button,
                                                text(action.to_string()).size(16),
                                                tooltip::Position::Top,
                                            )
                                            .gap(5)
                                            .class(style::Container::Tooltip),
                                        )
                                    } else {
                                        let options = GameAction::options(
                                            scan_kind,
                                            operating,
                                            customized,
                                            customized_pure,
                                            self.scan_info.backup.is_some(),
                                            self.scan_info
                                                .backup
                                                .as_ref()
                                                .map(|backup| backup.locked())
                                                .unwrap_or_default(),
                                        );
                                        let game_name = self.scan_info.game_name.clone();

                                        let menu = crate::gui::popup_menu::PopupMenu::new(options, move |action| {
                                            Message::GameAction {
                                                action,
                                                game: game_name.clone(),
                                            }
                                        })
                                        .width(49)
                                        .class(style::PickList::Popup);
                                        Container::new(menu)
                                    }
                                })
                                .push(
                                    Container::new(text({
                                        let summed = self.scan_info.sum_bytes(self.backup_info.as_ref());
                                        if summed == 0 && !self.scan_info.found_anything() {
                                            "".to_string()
                                        } else {
                                            TRANSLATOR.adjusted_size(summed)
                                        }
                                    }))
                                    .center_x(115),
                                ),
                        ),
                )
                .push(self.comment_editor.as_ref().map(|x| {
                    Row::new()
                        .align_y(Alignment::Center)
                        .padding([0, 20])
                        .spacing(20)
                        .push(text(TRANSLATOR.comment_label()))
                        .push(text_editor(
                            x,
                            |action| Message::EditedBackupComment {
                                game: self.scan_info.game_name.clone(),
                                action,
                            },
                            UndoSubject::BackupComment(self.scan_info.game_name.clone()),
                        ))
                        .push(button::hide(Message::GameAction {
                            action: GameAction::Comment,
                            game: name.clone(),
                        }))
                }))
                .push({
                    expanded
                        .then(|| {
                            self.tree.as_ref().map(|tree| {
                                tree.view(&self.scan_info.game_name, config, scan_kind)
                                    .width(Length::Fill)
                            })
                        })
                        .flatten()
                }),
        )
        .id(name)
        .class(style::Container::GameListEntry)
    }

    pub fn refresh_tree(&mut self, duplicate_detector: &DuplicateDetector, config: &Config, scan_kind: ScanKind) {
        match self.tree.as_mut() {
            Some(tree) => tree.reset_nodes(
                self.scan_info.clone(),
                self.backup_info.as_ref(),
                duplicate_detector,
                config,
                scan_kind,
            ),
            None => {
                self.tree = Some(FileTree::new(
                    self.scan_info.clone(),
                    self.backup_info.as_ref(),
                    duplicate_detector,
                    config,
                    scan_kind,
                ))
            }
        }
    }

    pub fn clear_tree(&mut self) {
        if let Some(tree) = self.tree.as_mut() {
            tree.clear_nodes();
        }
    }
}

#[derive(Default)]
pub struct GameList {
    pub entries: Vec<GameListEntry>,
    pub search: FilterComponent,
    expanded_games: HashSet<String>,
    pub filter_duplicates_of: Option<String>,
}

impl GameList {
    pub fn duplicatees(&self, duplicate_detector: &DuplicateDetector) -> Option<HashSet<String>> {
        self.filter_duplicates_of.as_ref().and_then(|game| {
            let mut duplicatees = duplicate_detector.duplicate_games(game);
            if duplicatees.is_empty() {
                None
            } else {
                duplicatees.insert(game.clone());
                Some(duplicatees)
            }
        })
    }

    pub fn view(
        &self,
        scan_kind: ScanKind,
        config: &Config,
        manifest: &Manifest,
        duplicate_detector: &DuplicateDetector,
        duplicatees: Option<&HashSet<String>>,
        operation: &Operation,
        histories: &TextHistories,
        modifiers: &Modifiers,
    ) -> Container {
        Container::new(
            Column::new()
                .spacing(15)
                .push({
                    self.search.view(
                        match scan_kind {
                            ScanKind::Backup => Screen::Backup,
                            ScanKind::Restore => Screen::Restore,
                        },
                        histories,
                        config.scan.show_deselected_games,
                        self.manifests(manifest),
                    )
                })
                .push({
                    let content = self
                        .entries
                        .iter()
                        .filter(|entry| {
                            self.filter_game(entry, scan_kind, config, manifest, duplicate_detector, duplicatees)
                        })
                        .fold(
                            Column::new()
                                .width(Length::Fill)
                                .padding(padding::bottom(5).left(15).right(15))
                                .spacing(5),
                            |parent, x| {
                                parent.push(x.view(
                                    scan_kind,
                                    config,
                                    manifest,
                                    duplicate_detector,
                                    operation,
                                    self.expanded_games.contains(&x.scan_info.game_name),
                                    modifiers,
                                    duplicatees.is_some(),
                                ))
                            },
                        );
                    ScrollSubject::game_list(scan_kind).into_widget(content)
                }),
        )
    }

    pub fn all_visible_entries_selected(
        &self,
        config: &Config,
        scan_kind: ScanKind,
        manifest: &Manifest,
        duplicate_detector: &DuplicateDetector,
        duplicatees: Option<&HashSet<String>>,
    ) -> bool {
        self.entries
            .iter()
            .filter(|entry| self.filter_game(entry, scan_kind, config, manifest, duplicate_detector, duplicatees))
            .all(|x| config.is_game_enabled_for_operation(&x.scan_info.game_name, scan_kind))
    }

    fn filter_game(
        &self,
        entry: &GameListEntry,
        scan_kind: ScanKind,
        config: &Config,
        manifest: &Manifest,
        duplicate_detector: &DuplicateDetector,
        duplicatees: Option<&HashSet<String>>,
    ) -> bool {
        let show = config.should_show_game(
            &entry.scan_info.game_name,
            scan_kind,
            entry.scan_info.overall_change().is_changed(),
            entry.scanned,
        );

        let qualifies = self.search.qualifies(
            &entry.scan_info,
            manifest,
            config.is_game_enabled_for_operation(&entry.scan_info.game_name, scan_kind),
            config.is_game_customized(&entry.scan_info.game_name),
            duplicate_detector.is_game_duplicated(&entry.scan_info.game_name),
            config.scan.show_deselected_games,
        );

        let duplicate = duplicatees
            .as_ref()
            .map(|xs| xs.contains(&entry.scan_info.game_name))
            .unwrap_or(true);

        show && qualifies && duplicate
    }

    pub fn visible_games(
        &self,
        scan_kind: ScanKind,
        config: &Config,
        manifest: &Manifest,
        duplicate_detector: &DuplicateDetector,
    ) -> HashSet<String> {
        let duplicatees = self.filter_duplicates_of.as_ref().and_then(|game| {
            let mut duplicatees = duplicate_detector.duplicate_games(game);
            if duplicatees.is_empty() {
                None
            } else {
                duplicatees.insert(game.clone());
                Some(duplicatees)
            }
        });

        self.entries
            .iter()
            .filter(|entry| {
                self.filter_game(
                    entry,
                    scan_kind,
                    config,
                    manifest,
                    duplicate_detector,
                    duplicatees.as_ref(),
                )
            })
            .map(|x| x.scan_info.game_name.clone())
            .collect()
    }

    pub fn is_filtered(&self) -> bool {
        self.search.show || self.filter_duplicates_of.is_some()
    }

    pub fn compute_operation_status(
        &self,
        config: &Config,
        scan_kind: ScanKind,
        manifest: &Manifest,
        duplicate_detector: &DuplicateDetector,
        duplicatees: Option<&HashSet<String>>,
    ) -> OperationStatus {
        let mut status = OperationStatus::default();
        for entry in self.entries.iter() {
            if !self.filter_game(entry, scan_kind, config, manifest, duplicate_detector, duplicatees) {
                continue;
            }

            status.total_games += 1;
            status.total_bytes += entry.scan_info.total_possible_bytes();
            if !entry.scan_info.all_ignored()
                && config.is_game_enabled_for_operation(&entry.scan_info.game_name, scan_kind)
            {
                status.processed_games += 1;
                status.processed_bytes += entry.scan_info.sum_bytes(None);
                status.changed_games.add(entry.scan_info.overall_change());
            }
        }
        status
    }

    pub fn sort(&mut self, sort: &Sort, config: &Config) {
        self.entries.sort_by(|x, y| {
            crate::scan::compare_games(
                sort.key,
                config,
                config.display_name(&x.scan_info.game_name),
                &x.scan_info,
                x.backup_info.as_ref(),
                config.display_name(&y.scan_info.game_name),
                &y.scan_info,
                y.backup_info.as_ref(),
            )
        });
        if sort.reversed {
            self.entries.reverse();
        }
    }

    pub fn toggle_game_expanded(
        &mut self,
        game: &str,
        duplicate_detector: &DuplicateDetector,
        config: &Config,
        scan_kind: ScanKind,
    ) {
        if self.expanded_games.contains(game) {
            self.collapse_game(game);
        } else {
            self.expand_game(game, duplicate_detector, config, scan_kind);
        }
    }

    pub fn expand_game(
        &mut self,
        game: &str,
        duplicate_detector: &DuplicateDetector,
        config: &Config,
        scan_kind: ScanKind,
    ) {
        if self.expanded_games.contains(game) {
            return;
        }

        self.expanded_games.insert(game.to_string());
        for entry in self.entries.iter_mut() {
            if entry.scan_info.game_name == game {
                entry.refresh_tree(duplicate_detector, config, scan_kind);
                break;
            }
        }
    }

    pub fn is_game_expanded(&self, game: &str) -> bool {
        self.expanded_games.contains(game)
    }

    pub fn collapse_game(&mut self, game: &str) {
        if !self.expanded_games.contains(game) {
            return;
        }

        self.expanded_games.remove(game);
        for entry in self.entries.iter_mut() {
            if entry.scan_info.game_name == game {
                entry.clear_tree();
                break;
            }
        }
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.expanded_games.clear();
    }

    pub fn with_recent_games(scan_kind: ScanKind, config: &Config, cache: &Cache) -> Self {
        let games = match scan_kind {
            ScanKind::Backup => &cache.backup.recent_games,
            ScanKind::Restore => &cache.restore.recent_games,
        };
        let sort = match scan_kind {
            ScanKind::Backup => &config.backup.sort,
            ScanKind::Restore => &config.restore.sort,
        };

        let mut log = Self::default();
        for game in games {
            log.update_game(
                ScanInfo {
                    game_name: game.clone(),
                    ..Default::default()
                },
                Default::default(),
                sort,
                &DuplicateDetector::default(),
                &Default::default(),
                None,
                config,
                scan_kind,
            );
        }
        log
    }

    pub fn find_game(&self, game: &str) -> Option<usize> {
        let mut index = None;

        for (i, entry) in self.entries.iter().enumerate() {
            if entry.scan_info.game_name == game {
                index = Some(i);
                break;
            }
        }

        index
    }

    pub fn update_game(
        &mut self,
        scan_info: ScanInfo,
        backup_info: Option<BackupInfo>,
        sort: &Sort,
        duplicate_detector: &DuplicateDetector,
        duplicates: &HashSet<String>,
        game_layout: Option<GameLayout>,
        config: &Config,
        scan_kind: ScanKind,
    ) {
        let game_name = scan_info.game_name.clone();
        let index = self.find_game(&game_name);
        let scanned = scan_info.can_report_game_with_result(backup_info.as_ref());

        match index {
            Some(i) => {
                if scanned {
                    let entry = &mut self.entries[i];

                    entry.scan_info = scan_info;
                    entry.backup_info = backup_info;
                    entry.game_layout = game_layout;
                    entry.scanned = scanned || entry.scanned;
                    if let Some(editor) = entry.comment_editor.as_mut() {
                        *editor = entry
                            .scan_info
                            .backup
                            .as_ref()
                            .and_then(|x| x.comment())
                            .map(|x| x.as_str())
                            .map(iced::widget::text_editor::Content::with_text)
                            .unwrap_or_default();
                    }
                    if self.expanded_games.contains(&game_name) {
                        entry.refresh_tree(duplicate_detector, config, scan_kind);
                    }
                } else {
                    self.entries.remove(i);
                }
            }
            None => {
                let mut entry = GameListEntry {
                    scan_info,
                    backup_info,
                    game_layout,
                    scanned,
                    ..Default::default()
                };
                if self.expanded_games.contains(&game_name) {
                    entry.refresh_tree(duplicate_detector, config, scan_kind);
                }
                self.entries.push(entry);
                self.sort(sort, config);
            }
        }

        if !duplicates.is_empty() {
            for entry in self.entries.iter_mut() {
                if duplicates.contains(&entry.scan_info.game_name)
                    && self.expanded_games.contains(&entry.scan_info.game_name)
                {
                    entry.refresh_tree(duplicate_detector, config, scan_kind);
                }
            }
        }
    }

    pub fn refresh_game_tree(
        &mut self,
        game: &str,
        config: &Config,
        duplicate_detector: &mut DuplicateDetector,
        scan_kind: ScanKind,
    ) {
        if let Some(index) = self.find_game(game) {
            match scan_kind {
                ScanKind::Backup => {
                    self.entries[index]
                        .scan_info
                        .update_ignored(&config.backup.toggled_paths, &config.backup.toggled_registry);
                }
                ScanKind::Restore => {
                    self.entries[index]
                        .scan_info
                        .update_ignored(&config.restore.toggled_paths, &config.restore.toggled_registry);
                }
            }

            let stale = duplicate_detector.add_game(
                &self.entries[index].scan_info,
                config.is_game_enabled_for_operation(game, scan_kind),
            );

            self.entries[index].refresh_tree(duplicate_detector, config, scan_kind);

            for entry in &mut self.entries {
                if stale.contains(&entry.scan_info.game_name) {
                    entry.refresh_tree(duplicate_detector, config, scan_kind);
                }
            }
        }
    }

    pub fn remove_game(
        &mut self,
        game: &str,
        duplicate_detector: &DuplicateDetector,
        duplicates: &HashSet<String>,
        config: &Config,
        scan_kind: ScanKind,
    ) {
        self.entries.retain(|entry| entry.scan_info.game_name != game);
        for entry in self.entries.iter_mut() {
            if duplicates.contains(&entry.scan_info.game_name) {
                entry.refresh_tree(duplicate_detector, config, scan_kind);
            }
        }
    }

    pub fn unscan_games(&mut self, games: &GameSelection) {
        for entry in self.entries.iter_mut() {
            if games.contains(&entry.scan_info.game_name) {
                entry.scanned = false;
                entry.scan_info.found_files.clear();
                entry.scan_info.found_registry_keys.clear();
                if !games.is_single() {
                    entry.clear_tree();
                    self.expanded_games.remove(&entry.scan_info.game_name);
                }
            }
        }
    }

    pub fn contains_unscanned_games(&self) -> bool {
        self.entries.iter().any(|x| !x.scanned)
    }

    pub fn toggle_backup_comment_editor(&mut self, game: &str) {
        let index = self.find_game(game);

        if let Some(i) = index {
            self.entries[i].comment_editor = match self.entries[i].comment_editor {
                Some(_) => None,
                None => Some(
                    self.entries[i]
                        .scan_info
                        .backup
                        .as_ref()
                        .and_then(|x| x.comment())
                        .map(|x| iced::widget::text_editor::Content::with_text(x))
                        .unwrap_or_default(),
                ),
            };
        }
    }

    pub fn set_comment(&mut self, game: &str, comment: String) -> bool {
        let Some(index) = self.find_game(game) else {
            return false;
        };
        let entry = &mut self.entries[index];

        let Some(editor) = entry.comment_editor.as_mut() else {
            return false;
        };
        *editor = iced::widget::text_editor::Content::with_text(&comment);

        let Some(backup) = &mut entry.scan_info.backup else {
            return false;
        };
        let Some(layout) = &mut entry.game_layout else {
            return false;
        };

        layout.set_backup_comment(&backup.id(), &comment);
        backup.set_comment(comment);

        true
    }

    pub fn apply_comment_action(&mut self, game: &str, action: iced::widget::text_editor::Action) -> Option<String> {
        let index = self.find_game(game)?;
        let entry = &mut self.entries[index];

        let editor = entry.comment_editor.as_mut()?;
        let backup = entry.scan_info.backup.as_mut()?;
        let layout = entry.game_layout.as_mut()?;

        editor.perform(action);
        let comment = editor.text().trim().to_string();

        layout.set_backup_comment(&backup.id(), &comment);
        backup.set_comment(comment.clone());

        Some(comment)
    }

    pub fn save_backup_comment(&mut self, game: &str) -> Result<(), Error> {
        self.save_backup_edit(game, None, true)
    }

    pub fn set_backup_locked(&mut self, game: &str, locked: bool, save_comment: bool) -> Result<(), Error> {
        self.save_backup_edit(game, Some(locked), save_comment)
    }

    fn save_backup_edit(&mut self, game: &str, locked: Option<bool>, save_comment: bool) -> Result<(), Error> {
        let Some(index) = self.find_game(game) else {
            return Ok(());
        };
        let entry = &mut self.entries[index];
        let (Some(backup), Some(layout)) = (&entry.scan_info.backup, &mut entry.game_layout) else {
            return Ok(());
        };

        let id = backup.id();
        let comment = save_comment.then(|| backup.comment().map_or("", String::as_str));
        layout.save_backup_edit(&id, locked, comment)?;
        entry.scan_info.backup = layout.find_by_id_flattened(&id);
        entry.scan_info.available_backups = layout.restorable_backups_flattened();
        Ok(())
    }

    fn manifests(&self, manifest: &Manifest) -> Vec<game_filter::Manifest> {
        let mut manifests = BTreeSet::new();
        manifests.insert(&manifest::Source::Primary);
        manifests.insert(&manifest::Source::Custom);

        for entry in &self.entries {
            if let Some(data) = manifest.0.get(&entry.scan_info.game_name) {
                manifests.extend(data.sources.iter());
            }
        }

        manifests
            .into_iter()
            .map(|x| game_filter::Manifest::new(x.clone()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use velcro::{btree_map, btree_set, hash_map, hash_set};

    use super::*;
    use crate::{
        path::StrictPath,
        resource::config::{CustomGame, SortKey},
        scan::{
            BackupError, ScanChangeCount, ScannedFile, ScannedRegistry,
            layout::{Backup, FullBackup, IndividualMapping},
            registry::RegistryItem,
        },
    };

    fn make_file(size: u64, change: ScanChange, ignored: bool) -> ScannedFile {
        ScannedFile {
            size,
            hash: "h1".to_string(),
            ignored,
            change,
            ..Default::default()
        }
    }

    fn make_entry(name: &str, files: Vec<(&str, u64, ScanChange, bool)>, scanned: bool) -> GameListEntry {
        let mut found_files = std::collections::HashMap::new();
        for (path, size, change, ignored) in files {
            found_files.insert(StrictPath::new(path), make_file(size, change, ignored));
        }
        GameListEntry {
            scan_info: ScanInfo {
                game_name: name.to_string(),
                found_files,
                ..Default::default()
            },
            scanned,
            ..Default::default()
        }
    }

    fn make_backup_and_layout(
        temp_dir: &tempfile::TempDir,
        game: &str,
        backup_name: &str,
        comment: Option<&str>,
        locked: bool,
    ) -> (Backup, GameLayout) {
        let full = FullBackup {
            name: backup_name.to_string(),
            files: [("save.dat".into(), Default::default())].into(),
            comment: comment.map(str::to_string),
            locked,
            ..Default::default()
        };
        let mut mapping = IndividualMapping::new(game.to_string());
        mapping.backups.push_back(full.clone());

        let dir = StrictPath::from(temp_dir.path().to_path_buf());
        mapping.save(&dir.joined("mapping.yaml")).unwrap();
        let layout = GameLayout::load(dir).unwrap();
        (Backup::Full(full), layout)
    }

    #[test]
    fn duplicatees_returns_none_without_duplicates_and_includes_target_when_present() {
        let shared = "/shared/save.dat";
        let entry_a = make_entry("Game A", vec![(shared, 10, ScanChange::New, false)], true);
        let entry_b = make_entry("Game B", vec![(shared, 10, ScanChange::New, false)], true);
        let entry_c = make_entry("Game C", vec![("/unique/save.dat", 10, ScanChange::New, false)], true);

        let mut detector = DuplicateDetector::default();
        detector.add_game(&entry_a.scan_info, true);
        detector.add_game(&entry_b.scan_info, true);
        detector.add_game(&entry_c.scan_info, true);

        let mut list = GameList {
            entries: vec![entry_a, entry_b, entry_c],
            ..Default::default()
        };

        assert_eq!(list.duplicatees(&detector), None);

        list.filter_duplicates_of = Some("Game C".to_string());
        assert_eq!(list.duplicatees(&detector), None);

        list.filter_duplicates_of = Some("Game A".to_string());
        assert_eq!(
            list.duplicatees(&detector),
            Some(hash_set!["Game A".to_string(), "Game B".to_string()])
        );
    }

    #[test]
    fn is_filtered_tracks_search_and_duplicates() {
        let mut list = GameList::default();
        assert!(!list.is_filtered());

        list.search.show = true;
        assert!(list.is_filtered());

        list.search.show = false;
        list.filter_duplicates_of = Some("Game A".to_string());
        assert!(list.is_filtered());

        list.search.show = true;
        assert!(list.is_filtered());
    }

    #[test]
    fn filter_game_visible_games_and_all_visible_entries_selected() {
        let shared = "/shared/save.dat";
        let entry_a = make_entry("Alpha", vec![(shared, 10, ScanChange::New, false)], true);
        let entry_b = make_entry("Beta", vec![(shared, 10, ScanChange::Same, false)], true);
        let entry_c = make_entry("Gamma", vec![("/gamma.sav", 10, ScanChange::New, false)], false);

        let mut detector = DuplicateDetector::default();
        detector.add_game(&entry_a.scan_info, true);
        detector.add_game(&entry_b.scan_info, false);
        detector.add_game(&entry_c.scan_info, true);

        let mut list = GameList {
            entries: vec![entry_a, entry_b, entry_c],
            ..Default::default()
        };
        let manifest = Manifest::default();
        let mut config = Config::default();

        // Empty list has all visible entries selected.
        assert!(GameList::default().all_visible_entries_selected(
            &config,
            ScanKind::Backup,
            &manifest,
            &detector,
            None,
        ));

        // All enabled initially -> all visible and selected.
        assert_eq!(
            list.visible_games(ScanKind::Backup, &config, &manifest, &detector),
            hash_set!["Alpha".to_string(), "Beta".to_string(), "Gamma".to_string()]
        );
        assert!(list.all_visible_entries_selected(&config, ScanKind::Backup, &manifest, &detector, None));

        // Disable Beta: still visible by default, so not all visible entries are selected.
        config.disable_game_for_backup("Beta");
        assert!(!list.all_visible_entries_selected(&config, ScanKind::Backup, &manifest, &detector, None));

        // Hide deselected games -> Beta is filtered out, remaining visible entries are all selected.
        config.scan.show_deselected_games = false;
        assert!(!list.filter_game(&list.entries[1], ScanKind::Backup, &config, &manifest, &detector, None));
        assert_eq!(
            list.visible_games(ScanKind::Backup, &config, &manifest, &detector),
            hash_set!["Alpha".to_string(), "Gamma".to_string()]
        );
        assert!(list.all_visible_entries_selected(&config, ScanKind::Backup, &manifest, &detector, None));

        // Re-show deselected, hide unchanged (Beta is Same+scanned -> hidden, Gamma is unscanned -> still shown).
        config.scan.show_deselected_games = true;
        config.scan.show_unchanged_games = false;
        assert_eq!(
            list.visible_games(ScanKind::Backup, &config, &manifest, &detector),
            hash_set!["Alpha".to_string(), "Gamma".to_string()]
        );

        // Hide unscanned too -> only Alpha remains.
        config.scan.show_unscanned_games = false;
        assert_eq!(
            list.visible_games(ScanKind::Backup, &config, &manifest, &detector),
            hash_set!["Alpha".to_string()]
        );

        // Restore visibility toggles, test search filter hiding disabled Beta.
        config.scan.show_unchanged_games = true;
        config.scan.show_unscanned_games = true;
        list.search.show = true;
        list.search.game_name = "alpha".to_string();
        assert_eq!(
            list.visible_games(ScanKind::Backup, &config, &manifest, &detector),
            hash_set!["Alpha".to_string()]
        );
        assert!(list.all_visible_entries_selected(&config, ScanKind::Backup, &manifest, &detector, None));

        // Clear search and test duplicate filter.
        list.search.show = false;
        list.search.game_name.clear();
        list.filter_duplicates_of = Some("Alpha".to_string());
        assert_eq!(
            list.visible_games(ScanKind::Backup, &config, &manifest, &detector),
            hash_set!["Alpha".to_string(), "Beta".to_string()]
        );
        let dups = list.duplicatees(&detector);
        assert!(!list.all_visible_entries_selected(&config, ScanKind::Backup, &manifest, &detector, dups.as_ref(),));

        // When filter_duplicates_of has no duplicates, visible_games does not restrict by duplicates.
        list.filter_duplicates_of = Some("Gamma".to_string());
        assert_eq!(
            list.visible_games(ScanKind::Backup, &config, &manifest, &detector),
            hash_set!["Alpha".to_string(), "Beta".to_string(), "Gamma".to_string()]
        );
    }

    #[test]
    fn compute_operation_status_skips_filtered_disabled_and_all_ignored() {
        let mut config = Config::default();
        config.disable_game_for_backup("Disabled Game");

        let mut list = GameList {
            entries: vec![
                // Visible, enabled, partially ignored (100 included + 50 ignored).
                make_entry(
                    "Active Game",
                    vec![("/a1", 100, ScanChange::New, false), ("/a2", 50, ScanChange::New, true)],
                    true,
                ),
                // Visible, disabled (200 total, 0 processed).
                make_entry("Disabled Game", vec![("/d1", 200, ScanChange::Different, false)], true),
                // Visible, enabled, but all files ignored (80 total, 0 processed).
                make_entry("Ignored Game", vec![("/i1", 80, ScanChange::New, true)], true),
                // Filtered out by search (999 total, excluded completely).
                make_entry("Filtered Out", vec![("/f1", 999, ScanChange::New, false)], true),
            ],
            ..Default::default()
        };
        list.search.show = true;
        list.search.game_name = "Game".to_string();

        let status = list.compute_operation_status(
            &config,
            ScanKind::Backup,
            &Manifest::default(),
            &DuplicateDetector::default(),
            None,
        );

        assert_eq!(status.total_games, 3);
        assert_eq!(status.total_bytes, 150 + 200 + 80);
        assert_eq!(status.processed_games, 1);
        assert_eq!(status.processed_bytes, 100);
        assert_eq!(
            status.changed_games,
            ScanChangeCount {
                new: 1,
                different: 0,
                removed: 0,
                same: 0,
            }
        );
    }

    #[test]
    fn sort_by_name_alias_size_and_status_with_reversal() {
        let mut config = Config::default();
        config.custom_games.push(CustomGame {
            name: "Alpha Alias".to_string(),
            alias: Some("Zeta".to_string()),
            prefer_alias: true,
            ..Default::default()
        });
        config.disable_game_for_backup("Disabled New");

        let mut failed_entry = make_entry(
            "Middle",
            vec![
                ("/m1", 300, ScanChange::Same, false),
                ("/m2", 50, ScanChange::Same, false),
            ],
            true,
        );
        failed_entry.backup_info = Some(BackupInfo {
            failed_files: hash_map! {
                StrictPath::new("/m1"): BackupError::Raw("err".to_string()),
            },
            ..Default::default()
        });

        let mut list = GameList {
            entries: vec![
                failed_entry,                                                                // sum_bytes = 50, status = Same
                make_entry("Zeta", vec![("/z1", 200, ScanChange::Different, false)], true), // display_name = "Alpha Alias", sum_bytes = 200, status = Different
                make_entry("Beta", vec![("/b1", 100, ScanChange::New, false)], true), // sum_bytes = 100, status = New
                make_entry("Disabled New", vec![("/dn", 10, ScanChange::New, false)], true), // sum_bytes = 10, disabled -> status Same
            ],
            ..Default::default()
        };

        fn names(list: &GameList) -> Vec<&str> {
            list.entries.iter().map(|e| e.scan_info.game_name.as_str()).collect()
        }

        // Sort by Name uses config.display_name ("Zeta" -> "Alpha Alias").
        list.sort(
            &Sort {
                key: SortKey::Name,
                reversed: false,
            },
            &config,
        );
        assert_eq!(names(&list), vec!["Zeta", "Beta", "Disabled New", "Middle"]);

        list.sort(
            &Sort {
                key: SortKey::Name,
                reversed: true,
            },
            &config,
        );
        assert_eq!(names(&list), vec!["Middle", "Disabled New", "Beta", "Zeta"]);

        // Sort by Size accounts for backup_info failed files (Middle = 50).
        list.sort(
            &Sort {
                key: SortKey::Size,
                reversed: false,
            },
            &config,
        );
        assert_eq!(names(&list), vec!["Disabled New", "Middle", "Beta", "Zeta"]);

        list.sort(
            &Sort {
                key: SortKey::Size,
                reversed: true,
            },
            &config,
        );
        assert_eq!(names(&list), vec!["Zeta", "Beta", "Middle", "Disabled New"]);

        // Sort by Status: New ("Beta") < Different ("Zeta") < Same ("Disabled New", "Middle").
        list.sort(
            &Sort {
                key: SortKey::Status,
                reversed: false,
            },
            &config,
        );
        assert_eq!(names(&list), vec!["Beta", "Zeta", "Disabled New", "Middle"]);

        list.sort(
            &Sort {
                key: SortKey::Status,
                reversed: true,
            },
            &config,
        );
        assert_eq!(names(&list), vec!["Middle", "Disabled New", "Zeta", "Beta"]);
    }

    #[test]
    fn expand_collapse_toggle_and_clear() {
        let config = Config::default();
        let detector = DuplicateDetector::default();
        let mut list = GameList {
            entries: vec![make_entry("Game A", vec![("/a.sav", 10, ScanChange::New, false)], true)],
            ..Default::default()
        };

        assert!(!list.is_game_expanded("Game A"));
        assert!(list.entries[0].tree.is_none());

        list.expand_game("Game A", &detector, &config, ScanKind::Backup);
        assert!(list.is_game_expanded("Game A"));
        assert!(list.entries[0].tree.is_some());

        // Expanding an already expanded game is a no-op.
        list.expand_game("Game A", &detector, &config, ScanKind::Backup);
        assert!(list.is_game_expanded("Game A"));

        // Toggle collapses, then expands again.
        list.toggle_game_expanded("Game A", &detector, &config, ScanKind::Backup);
        assert!(!list.is_game_expanded("Game A"));
        // Collapsing an already collapsed game is a no-op.
        list.collapse_game("Game A");
        assert!(!list.is_game_expanded("Game A"));

        list.toggle_game_expanded("Game A", &detector, &config, ScanKind::Backup);
        assert!(list.is_game_expanded("Game A"));

        // Clear removes both entries and expanded state.
        list.clear();
        assert!(list.entries.is_empty());
        assert!(!list.is_game_expanded("Game A"));
    }

    #[test]
    fn with_recent_games_populates_unscanned_sorted_entries() {
        let mut config = Config::default();
        config.backup.sort = Sort {
            key: SortKey::Name,
            reversed: true,
        };
        config.restore.sort = Sort {
            key: SortKey::Name,
            reversed: false,
        };

        let mut cache = Cache::default();
        cache.backup.recent_games = btree_set!["Alpha".to_string(), "Zulu".to_string()];
        cache.restore.recent_games = btree_set!["Charlie".to_string(), "Bravo".to_string()];

        let backup_list = GameList::with_recent_games(ScanKind::Backup, &config, &cache);
        assert_eq!(
            backup_list
                .entries
                .iter()
                .map(|e| (e.scan_info.game_name.as_str(), e.scanned))
                .collect::<Vec<_>>(),
            vec![("Zulu", false), ("Alpha", false)]
        );
        assert!(backup_list.contains_unscanned_games());

        let restore_list = GameList::with_recent_games(ScanKind::Restore, &config, &cache);
        assert_eq!(
            restore_list
                .entries
                .iter()
                .map(|e| (e.scan_info.game_name.as_str(), e.scanned))
                .collect::<Vec<_>>(),
            vec![("Bravo", false), ("Charlie", false)]
        );
    }

    #[test]
    fn update_game_inserts_sorts_preserves_scanned_removes_unreportable_and_refreshes_duplicates() {
        let config = Config::default();
        let detector = DuplicateDetector::default();
        let sort = Sort {
            key: SortKey::Name,
            reversed: false,
        };
        let mut list = GameList::default();

        // Insert out-of-order games: sorted on insert.
        list.update_game(
            ScanInfo {
                game_name: "Beta".to_string(),
                ..Default::default()
            },
            None,
            &sort,
            &detector,
            &HashSet::new(),
            None,
            &config,
            ScanKind::Backup,
        );
        assert_eq!(list.entries.len(), 1);
        assert!(!list.entries[0].scanned);

        // Pre-mark "Alpha" as expanded so inserting it builds its tree immediately.
        list.expanded_games.insert("Alpha".to_string());
        list.update_game(
            ScanInfo {
                game_name: "Alpha".to_string(),
                found_files: hash_map! { StrictPath::new("/a"): make_file(10, ScanChange::New, false) },
                ..Default::default()
            },
            None,
            &sort,
            &detector,
            &HashSet::new(),
            None,
            &config,
            ScanKind::Backup,
        );
        assert_eq!(
            list.entries
                .iter()
                .map(|e| e.scan_info.game_name.as_str())
                .collect::<Vec<_>>(),
            vec!["Alpha", "Beta"]
        );
        assert!(list.entries[0].scanned);
        assert!(list.entries[0].tree.is_some());

        // Promote Beta from unscanned -> scanned and verify open comment_editor updates from backup comment.
        list.toggle_backup_comment_editor("Beta");
        let backup_with_comment = Backup::Full(FullBackup {
            name: "b1".to_string(),
            comment: Some("updated note".to_string()),
            ..Default::default()
        });
        // Reset Alpha's tree to None to confirm duplicates refresh rebuilds it since Alpha is expanded.
        list.entries[0].tree = None;
        list.update_game(
            ScanInfo {
                game_name: "Beta".to_string(),
                found_files: hash_map! { StrictPath::new("/b"): make_file(20, ScanChange::Same, false) },
                backup: Some(backup_with_comment),
                ..Default::default()
            },
            None,
            &sort,
            &detector,
            &hash_set!["Alpha".to_string()],
            None,
            &config,
            ScanKind::Restore,
        );
        assert!(list.entries[1].scanned);
        assert_eq!(
            list.entries[1].comment_editor.as_ref().unwrap().text().trim(),
            "updated note"
        );
        assert!(list.entries[0].tree.is_some());

        // Updating an existing game with !can_report_game() removes it (empty scan).
        list.update_game(
            ScanInfo {
                game_name: "Beta".to_string(),
                ..Default::default()
            },
            None,
            &sort,
            &detector,
            &HashSet::new(),
            None,
            &config,
            ScanKind::Backup,
        );
        assert_eq!(list.find_game("Beta"), None);
        assert_eq!(list.entries.len(), 1);

        // Updating an existing game with all Removed files (!can_report_game()) also removes it.
        list.update_game(
            ScanInfo {
                game_name: "Alpha".to_string(),
                found_files: hash_map! { StrictPath::new("/a"): make_file(10, ScanChange::Removed, false) },
                ..Default::default()
            },
            None,
            &sort,
            &detector,
            &HashSet::new(),
            None,
            &config,
            ScanKind::Backup,
        );
        assert!(list.entries.is_empty());
    }

    #[test]
    fn remove_game_removes_target_and_refreshes_duplicates() {
        let config = Config::default();
        let detector = DuplicateDetector::default();
        let mut list = GameList {
            entries: vec![
                make_entry("Target", vec![("/shared", 10, ScanChange::New, false)], true),
                make_entry("DupPeer", vec![("/shared", 10, ScanChange::New, false)], true),
                make_entry("Unrelated", vec![("/other", 10, ScanChange::New, false)], true),
            ],
            ..Default::default()
        };

        list.remove_game(
            "Target",
            &detector,
            &hash_set!["DupPeer".to_string()],
            &config,
            ScanKind::Backup,
        );

        assert_eq!(list.find_game("Target"), None);
        assert_eq!(list.entries.len(), 2);
        assert!(list.entries[0].tree.is_some());
        assert!(list.entries[1].tree.is_none());
    }

    #[test]
    fn unscan_games_and_contains_unscanned_games() {
        let config = Config::default();
        let detector = DuplicateDetector::default();
        assert!(!GameList::default().contains_unscanned_games());

        let mut entry_a = make_entry("Game A", vec![("/a", 10, ScanChange::New, false)], true);
        entry_a.scan_info.found_registry_keys.insert(
            RegistryItem::new("HKEY_CURRENT_USER/Software/A".to_string()),
            ScannedRegistry {
                ignored: false,
                change: ScanChange::New,
                values: Default::default(),
            },
        );
        let entry_b = make_entry("Game B", vec![("/b", 10, ScanChange::New, false)], true);
        let entry_c = make_entry("Game C", vec![("/c", 10, ScanChange::New, false)], true);

        let mut list = GameList {
            entries: vec![entry_a, entry_b, entry_c],
            ..Default::default()
        };
        assert!(!list.contains_unscanned_games());

        list.expand_game("Game A", &detector, &config, ScanKind::Backup);
        list.expand_game("Game B", &detector, &config, ScanKind::Backup);
        list.expand_game("Game C", &detector, &config, ScanKind::Backup);

        // Single selection clears scan data and marks unscanned, but keeps expansion.
        list.unscan_games(&GameSelection::single("Game A".to_string()));
        assert!(list.contains_unscanned_games());
        assert!(!list.entries[0].scanned);
        assert!(list.entries[0].scan_info.found_files.is_empty());
        assert!(list.entries[0].scan_info.found_registry_keys.is_empty());
        assert!(list.is_game_expanded("Game A"));
        assert!(list.entries[1].scanned);

        // Group selection also collapses expanded state for selected games, leaving others intact.
        list.unscan_games(&GameSelection::group(hash_set!["Game B".to_string()]));
        assert!(!list.entries[1].scanned);
        assert!(list.entries[1].scan_info.found_files.is_empty());
        assert!(!list.is_game_expanded("Game B"));
        assert!(list.entries[2].scanned);
        assert!(!list.entries[2].scan_info.found_files.is_empty());
        assert!(list.is_game_expanded("Game C"));
    }

    #[test]
    fn comment_editor_and_backup_lock() {
        let temp_dir = tempfile::tempdir().unwrap();
        let (backup, layout) = make_backup_and_layout(&temp_dir, "Game A", "backup-1", Some("initial"), false);
        let backup_id = backup.id();

        let mut list = GameList {
            entries: vec![
                GameListEntry {
                    scan_info: ScanInfo {
                        game_name: "Game A".to_string(),
                        backup: Some(backup),
                        ..Default::default()
                    },
                    game_layout: Some(layout),
                    scanned: true,
                    ..Default::default()
                },
                GameListEntry {
                    scan_info: ScanInfo {
                        game_name: "No Backup".to_string(),
                        ..Default::default()
                    },
                    scanned: true,
                    ..Default::default()
                },
                GameListEntry {
                    scan_info: ScanInfo {
                        game_name: "No Layout".to_string(),
                        backup: Some(Backup::Full(FullBackup {
                            name: "b2".to_string(),
                            ..Default::default()
                        })),
                        ..Default::default()
                    },
                    scanned: true,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        // Failure cases before editor is opened or for missing game/backup/layout.
        assert!(!list.set_comment("Missing", "x".to_string()));
        assert!(!list.set_comment("Game A", "x".to_string()));
        list.set_backup_locked("Missing", true, false).unwrap();
        list.set_backup_locked("No Backup", true, false).unwrap();
        list.set_backup_locked("No Layout", true, false).unwrap();

        // toggle_backup_comment_editor opens pre-populated and closes on second call.
        list.toggle_backup_comment_editor("Missing");
        list.toggle_backup_comment_editor("Game A");
        assert_eq!(
            list.entries[0].comment_editor.as_ref().unwrap().text().trim(),
            "initial"
        );

        // set_comment fails for No Backup / No Layout even when their editor is open.
        list.toggle_backup_comment_editor("No Backup");
        assert_eq!(list.entries[1].comment_editor.as_ref().unwrap().text().trim(), "");
        assert!(!list.set_comment("No Backup", "note".to_string()));

        list.toggle_backup_comment_editor("No Layout");
        assert!(!list.set_comment("No Layout", "note".to_string()));

        // set_comment succeeds for Game A and updates editor, ScanInfo backup, and GameLayout.
        assert!(list.set_comment("Game A", "new comment".to_string()));
        assert_eq!(
            list.entries[0].comment_editor.as_ref().unwrap().text().trim(),
            "new comment"
        );
        assert_eq!(
            list.entries[0].scan_info.backup.as_ref().unwrap().comment(),
            Some(&"new comment".to_string())
        );
        assert_eq!(
            list.entries[0]
                .game_layout
                .as_ref()
                .unwrap()
                .find_by_id_flattened(&backup_id)
                .unwrap()
                .comment(),
            Some(&"new comment".to_string())
        );

        // Empty string clears comment to None on both backup and layout.
        assert!(list.set_comment("Game A", "".to_string()));
        assert_eq!(list.entries[0].scan_info.backup.as_ref().unwrap().comment(), None);
        assert_eq!(
            list.entries[0]
                .game_layout
                .as_ref()
                .unwrap()
                .find_by_id_flattened(&backup_id)
                .unwrap()
                .comment(),
            None
        );

        // Second toggle closes editor.
        list.toggle_backup_comment_editor("Game A");
        assert!(list.entries[0].comment_editor.is_none());

        // Lock and unlock the selected backup.
        list.set_backup_locked("Game A", true, true).unwrap();
        assert!(list.entries[0].scan_info.backup.as_ref().unwrap().locked());
        assert!(
            list.entries[0]
                .game_layout
                .as_ref()
                .unwrap()
                .find_by_id_flattened(&backup_id)
                .unwrap()
                .locked()
        );

        list.set_backup_locked("Game A", false, false).unwrap();
        assert!(!list.entries[0].scan_info.backup.as_ref().unwrap().locked());
        assert!(
            !list.entries[0]
                .game_layout
                .as_ref()
                .unwrap()
                .find_by_id_flattened(&backup_id)
                .unwrap()
                .locked()
        );
    }

    #[test]
    fn manifests_includes_defaults_and_entry_secondary_sources() {
        let manifest = Manifest(btree_map! {
            "Game A".to_string(): manifest::Game {
                sources: btree_set![
                    manifest::Source::Primary,
                    manifest::Source::Secondary("sec-b".to_string()),
                ],
                ..Default::default()
            },
            "Game B".to_string(): manifest::Game {
                sources: btree_set![
                    manifest::Source::Secondary("sec-a".to_string()),
                    manifest::Source::Secondary("sec-b".to_string()),
                ],
                ..Default::default()
            },
            "Not In List".to_string(): manifest::Game {
                sources: btree_set![manifest::Source::Secondary("sec-unused".to_string())],
                ..Default::default()
            },
        });

        // Empty list always contains Primary and Custom.
        assert_eq!(
            GameList::default().manifests(&manifest),
            vec![
                game_filter::Manifest::new(manifest::Source::Primary),
                game_filter::Manifest::new(manifest::Source::Custom),
            ]
        );

        let list = GameList {
            entries: vec![make_entry("Game A", vec![], true), make_entry("Game B", vec![], true)],
            ..Default::default()
        };

        assert_eq!(
            list.manifests(&manifest),
            vec![
                game_filter::Manifest::new(manifest::Source::Primary),
                game_filter::Manifest::new(manifest::Source::Custom),
                game_filter::Manifest::new(manifest::Source::Secondary("sec-a".to_string())),
                game_filter::Manifest::new(manifest::Source::Secondary("sec-b".to_string())),
            ]
        );
    }

    #[test]
    fn update_game_marks_aborted_empty_restore_as_scanned_and_visible() {
        let mut config = Config::default();
        config.scan.show_unscanned_games = false;
        let sort = Sort::default();
        let detector = DuplicateDetector::default();
        let manifest = Manifest::default();
        let mut list = GameList::default();

        let scan_info = ScanInfo {
            game_name: "RegOnly".to_string(),
            backup: Some(Backup::Full(FullBackup::default())),
            ..Default::default()
        };
        let backup_info = BackupInfo {
            discarded: true,
            ..Default::default()
        };

        list.update_game(
            scan_info.clone(),
            Some(backup_info.clone()),
            &sort,
            &detector,
            &HashSet::new(),
            None,
            &config,
            ScanKind::Restore,
        );

        assert_eq!(list.entries.len(), 1);
        assert!(list.entries[0].scanned);
        assert!(list.filter_game(&list.entries[0], ScanKind::Restore, &config, &manifest, &detector, None,));

        // Re-updating the existing entry keeps it rather than removing it.
        list.update_game(
            scan_info,
            Some(backup_info),
            &sort,
            &detector,
            &HashSet::new(),
            None,
            &config,
            ScanKind::Restore,
        );
        assert_eq!(list.entries.len(), 1);
        assert!(list.entries[0].scanned);
    }
}
