use iced::{
    Alignment, Length, keyboard, padding,
    widget::{Space, space, tooltip},
};

use crate::{
    gui::{
        badge::Badge,
        button,
        common::{BackupPhase, BrowseFileSubject, BrowseSubject, GameSelection, Message, ScrollSubject, UndoSubject},
        icon::Icon,
        search::CustomGamesFilter,
        shortcuts::TextHistories,
        style,
        widget::{Column, Container, IcedParentExt, Row, Tooltip, checkbox, pick_list, text},
    },
    lang::TRANSLATOR,
    resource::{
        cache::Cache,
        config::{self, Config, CustomGameKind, Integration, RedirectKind, SecondaryManifestConfigKind},
        manifest::{Manifest, Store, placeholder},
    },
};

pub fn root<'a>(config: &Config, histories: &TextHistories, modifiers: &keyboard::Modifiers) -> Container<'a> {
    let mut content = Column::new().width(Length::Fill).spacing(5);
    if config.roots.is_empty() {
        content = content.push(text(TRANSLATOR.no_roots_are_configured()));
    } else {
        content = config
            .roots
            .iter()
            .enumerate()
            .fold(content, |parent, (i, root)| match root.store() {
                Store::Lutris => parent
                    .push(
                        Row::new()
                            .spacing(20)
                            .push(button::move_up(Message::config(config::Event::Root), i))
                            .push(button::move_down(
                                Message::config(config::Event::Root),
                                i,
                                config.roots.len(),
                            ))
                            .push(histories.input(UndoSubject::RootPath(i)))
                            .push(
                                pick_list(
                                    Store::ALL,
                                    Some(root.store()),
                                    Message::config(move |v| config::Event::RootStore(i, v)),
                                )
                                .class(style::PickList::Primary),
                            )
                            .push(button::choose_folder(BrowseSubject::Root(i), modifiers))
                            .push(button::remove(Message::config(config::Event::Root), i)),
                    )
                    .push(
                        Row::new()
                            .spacing(20)
                            .align_y(Alignment::Center)
                            .push(space::horizontal().width(70))
                            .push(text(TRANSLATOR.field("pga.db")))
                            .push(histories.input(UndoSubject::RootLutrisDatabase(i)))
                            .push(button::choose_file(BrowseFileSubject::RootLutrisDatabase(i), modifiers)),
                    ),
                _ => parent.push(
                    Row::new()
                        .spacing(20)
                        .push(button::move_up(Message::config(config::Event::Root), i))
                        .push(button::move_down(
                            Message::config(config::Event::Root),
                            i,
                            config.roots.len(),
                        ))
                        .push(histories.input(UndoSubject::RootPath(i)))
                        .push(
                            pick_list(
                                Store::ALL,
                                Some(root.store()),
                                Message::config(move |v| config::Event::RootStore(i, v)),
                            )
                            .class(style::PickList::Primary),
                        )
                        .push(button::choose_folder(BrowseSubject::Root(i), modifiers))
                        .push(button::remove(Message::config(config::Event::Root), i)),
                ),
            });
    };

    content = content.push(
        Row::new()
            .spacing(20)
            .push(button::add(Message::config(config::Event::Root)))
            .push(button::search(Message::FindRoots)),
    );

    Container::new(content)
}

pub fn manifest<'a>(
    config: &Config,
    cache: &'a Cache,
    histories: &TextHistories,
    modifiers: &keyboard::Modifiers,
) -> Container<'a> {
    let label_width = Length::Fixed(160.0);
    let right_offset = Length::Fixed(70.0);

    let get_checked = |url: Option<&str>, cache: &'a Cache| {
        let url = url?;
        let cached = cache.manifests.get(url)?;
        let checked = match cached.checked {
            Some(x) => chrono::DateTime::<chrono::Local>::from(x)
                .format("%Y-%m-%dT%H:%M:%S")
                .to_string(),
            None => "?".to_string(),
        };
        Some(Container::new(text(checked)).width(label_width))
    };

    let get_updated = |url: Option<&str>, cache: &'a Cache| {
        let url = url?;
        let cached = cache.manifests.get(url)?;
        let updated = match cached.updated {
            Some(x) => chrono::DateTime::<chrono::Local>::from(x)
                .format("%Y-%m-%dT%H:%M:%S")
                .to_string(),
            None => "?".to_string(),
        };
        Some(Container::new(text(updated)).width(label_width))
    };

    let mut content = Column::new()
        .padding(5)
        .spacing(5)
        .push(
            Row::new()
                .spacing(20)
                .align_y(Alignment::Center)
                .push(Space::new().width(Length::Fill))
                .push(Container::new(text(TRANSLATOR.checked_label())).width(label_width))
                .push(Container::new(text(TRANSLATOR.updated_label())).width(label_width))
                .push_if(!config.manifest.secondary.is_empty(), || {
                    Space::new().width(right_offset)
                }),
        )
        .push(
            Row::new()
                .spacing(20)
                .align_y(Alignment::Center)
                .push(
                    checkbox(
                        "",
                        config.manifest.enable,
                        Message::config(move |enabled| config::Event::PrimaryManifestEnabled { enabled }),
                    )
                    .spacing(0)
                    .class(style::Checkbox),
                )
                .push(iced::widget::TextInput::new("", config.manifest.url()).width(Length::Fill))
                .push(get_checked(Some(config.manifest.url()), cache))
                .push(get_updated(Some(config.manifest.url()), cache))
                .push_if(!config.manifest.secondary.is_empty(), || {
                    Space::new().width(right_offset)
                }),
        );

    content = config
        .manifest
        .secondary
        .iter()
        .enumerate()
        .fold(content, |column, (i, _)| {
            column.push(
                Row::new()
                    .spacing(20)
                    .align_y(Alignment::Center)
                    .push(
                        checkbox(
                            "",
                            config.manifest.secondary[i].enabled(),
                            Message::config(move |enabled| config::Event::SecondaryManifestEnabled {
                                index: i,
                                enabled,
                            }),
                        )
                        .spacing(0)
                        .class(style::Checkbox),
                    )
                    .push(button::move_up(Message::config(config::Event::SecondaryManifest), i))
                    .push(button::move_down(
                        Message::config(config::Event::SecondaryManifest),
                        i,
                        config.manifest.secondary.len(),
                    ))
                    .push(
                        pick_list(
                            SecondaryManifestConfigKind::ALL,
                            Some(config.manifest.secondary[i].kind()),
                            Message::config(move |v| config::Event::SecondaryManifestKind(i, v)),
                        )
                        .class(style::PickList::Primary)
                        .width(75),
                    )
                    .push(histories.input(UndoSubject::SecondaryManifest(i)))
                    .push(get_checked(config.manifest.secondary[i].url(), cache))
                    .push(get_updated(config.manifest.secondary[i].url(), cache))
                    .push(match config.manifest.secondary[i].kind() {
                        SecondaryManifestConfigKind::Local => {
                            Some(button::choose_file(BrowseFileSubject::SecondaryManifest(i), modifiers))
                        }
                        SecondaryManifestConfigKind::Remote => None,
                    })
                    .push(button::remove(Message::config(config::Event::SecondaryManifest), i)),
            )
        });

    content = content.push(button::add(Message::config(config::Event::SecondaryManifest)));

    Container::new(content).class(style::Container::GameListEntry)
}

pub fn redirect<'a>(config: &Config, histories: &TextHistories, modifiers: &keyboard::Modifiers) -> Container<'a> {
    let redirects = config.get_redirects();

    let wrapper = Container::new({
        let mut content = Column::new().padding(5).spacing(4).push(checkbox(
            TRANSLATOR.reverse_redirects_when_restoring(),
            config.restore.reverse_redirects,
            Message::config(config::Event::ReverseRedirectsOnRestore),
        ));

        content = config.redirects.iter().enumerate().fold(content, |parent, (i, _)| {
            parent.push(
                Row::new()
                    .spacing(20)
                    .push(button::move_up(
                        Message::config(move |x| config::Event::Redirect(x, None)),
                        i,
                    ))
                    .push(button::move_down(
                        Message::config(move |x| config::Event::Redirect(x, None)),
                        i,
                        config.redirects.len(),
                    ))
                    .push(
                        pick_list(
                            RedirectKind::ALL,
                            Some(redirects[i].kind),
                            Message::config(move |v| config::Event::RedirectKind(i, v)),
                        )
                        .class(style::PickList::Primary),
                    )
                    .push(histories.input(UndoSubject::RedirectSource(i)))
                    .push(button::choose_folder(BrowseSubject::RedirectSource(i), modifiers))
                    .push(histories.input(UndoSubject::RedirectTarget(i)))
                    .push(button::choose_folder(BrowseSubject::RedirectTarget(i), modifiers))
                    .push(button::remove(
                        Message::config(move |x| config::Event::Redirect(x, None)),
                        i,
                    )),
            )
        });

        content.push(button::add(Message::config(move |x| config::Event::Redirect(x, None))))
    })
    .class(style::Container::GameListEntry);

    Container::new(wrapper)
}

fn game_editor_header<'a>(expanded: bool, toggle: Message) -> Row<'a> {
    Row::new()
        .spacing(20)
        .align_y(Alignment::Center)
        .push(button::expand(expanded, toggle))
}

pub fn custom_games<'a>(
    config: &Config,
    manifest: &Manifest,
    operating: bool,
    histories: &TextHistories,
    modifiers: &keyboard::Modifiers,
    filter: &CustomGamesFilter,
) -> Container<'a> {
    if config.custom_games.is_empty() {
        return Container::new(Space::new());
    }

    let content = config.custom_games.iter().enumerate().fold(
        Column::new()
            .width(Length::Fill)
            .padding(padding::top(0).bottom(5).left(15).right(15))
            .spacing(10),
        |parent, (i, x)| {
            if !filter.qualifies(x) {
                return parent;
            }
            parent.push({
                let toggle = Message::ToggleCustomGameExpanded {
                    index: i,
                    expanded: !x.expanded,
                };
                let mut content = Column::new().padding(5).spacing(5).push(
                    game_editor_header(x.expanded, toggle)
                        .push(
                            Row::new()
                                .width(110)
                                .spacing(20)
                                .align_y(Alignment::Center)
                                .push(
                                    checkbox(
                                        "",
                                        config.is_custom_game_enabled(i),
                                        Message::config(move |enabled| config::Event::CustomGameEnabled {
                                            index: i,
                                            enabled,
                                        }),
                                    )
                                    .spacing(0)
                                    .class(style::Checkbox),
                                )
                                .push(button::move_up_maybe(
                                    Message::config(config::Event::CustomGame),
                                    i,
                                    !filter.enabled,
                                ))
                                .push(button::move_down_maybe(
                                    Message::config(config::Event::CustomGame),
                                    i,
                                    config.custom_games.len(),
                                    !filter.enabled,
                                )),
                        )
                        .push(histories.input(UndoSubject::CustomGameName(i)))
                        .push(if manifest.0.get(&x.name).is_some_and(|game| game.is_from_manifest()) {
                            Some(match x.effective_integration() {
                                Integration::Override => Badge::icon(Icon::CallSplit)
                                    .tooltip(TRANSLATOR.custom_game_will_override())
                                    .view(),
                                Integration::Extend => Badge::icon(Icon::CallMerge)
                                    .tooltip(TRANSLATOR.custom_game_will_extend())
                                    .view(),
                            })
                        } else {
                            None
                        })
                        .push(
                            pick_list(
                                CustomGameKind::ALL,
                                Some(config.custom_games[i].kind()),
                                Message::config(move |v| config::Event::CustomGameKind(i, v)),
                            )
                            .class(style::PickList::Primary)
                            .width(100),
                        )
                        .push(
                            Tooltip::new(
                                button::refresh_custom_game(
                                    Message::Backup(BackupPhase::Start {
                                        games: Some(GameSelection::single(config.custom_games[i].name.clone())),
                                        preview: true,
                                        jump: true,
                                        repair: false,
                                    }),
                                    operating,
                                    config.is_custom_game_individually_scannable(i),
                                ),
                                text(TRANSLATOR.preview_button_in_custom_mode()).size(16),
                                tooltip::Position::Top,
                            )
                            .gap(5)
                            .class(style::Container::Tooltip),
                        )
                        .push(button::delete(Message::config(config::Event::CustomGame), i)),
                );

                if x.expanded {
                    let top_side = 5;
                    let left_side = 165;

                    content = content
                        .push_if(config.custom_games[i].kind() == CustomGameKind::Alias, move || {
                            Row::new()
                                .spacing(10)
                                .align_y(Alignment::Center)
                                .push(
                                    Column::new()
                                        .width(left_side)
                                        .padding(padding::top(top_side))
                                        .push(text(TRANSLATOR.original_name_field())),
                                )
                                .push(histories.input(UndoSubject::CustomGameAlias(i)))
                        })
                        .push_if(config.custom_games[i].kind() == CustomGameKind::Alias, || {
                            Row::new()
                                .spacing(10)
                                .push(
                                    Container::new(space::horizontal().width(left_side))
                                        .padding(padding::top(top_side)),
                                )
                                .push(checkbox(
                                    TRANSLATOR.prefer_alias_display(),
                                    config.custom_games[i].prefer_alias,
                                    Message::config(move |x| config::Event::CustomGaleAliasDisplay(i, x)),
                                ))
                        })
                        .push_if(config.custom_games[i].kind() == CustomGameKind::Game, || {
                            Row::new()
                                .spacing(10)
                                .push(
                                    Column::new()
                                        .width(left_side)
                                        .padding(padding::top(top_side))
                                        .push(text(TRANSLATOR.field(&TRANSLATOR.integration_label()))),
                                )
                                .push(
                                    pick_list(
                                        Integration::ALL,
                                        Some(config.custom_games[i].integration),
                                        Message::config(move |v| config::Event::CustomGameIntegration(i, v)),
                                    )
                                    .class(style::PickList::Primary),
                                )
                        })
                        .push_if(config.custom_games[i].kind() == CustomGameKind::Game, || {
                            Row::new()
                                .spacing(10)
                                .push(
                                    Column::new()
                                        .width(left_side)
                                        .padding(padding::top(top_side))
                                        .push(text(TRANSLATOR.custom_files_label())),
                                )
                                .push(
                                    x.files
                                        .iter()
                                        .enumerate()
                                        .fold(Column::new().spacing(4), |column, (ii, _)| {
                                            column.push(
                                                Row::new()
                                                    .align_y(Alignment::Center)
                                                    .spacing(20)
                                                    .push(button::move_up_nested(
                                                        Message::config2(config::Event::CustomGameFile),
                                                        i,
                                                        ii,
                                                    ))
                                                    .push(button::move_down_nested(
                                                        Message::config2(config::Event::CustomGameFile),
                                                        i,
                                                        ii,
                                                        x.files.len(),
                                                    ))
                                                    .push(histories.input(UndoSubject::CustomGameFile(i, ii)))
                                                    .push(
                                                        crate::gui::popup_menu::PopupMenu::new(
                                                            placeholder::ALL,
                                                            move |placeholder| Message::InsertPlaceholder {
                                                                subject: UndoSubject::CustomGameFile(i, ii),
                                                                placeholder: placeholder.to_string(),
                                                            },
                                                        )
                                                        .width(70)
                                                        .menu_width(200.0)
                                                        .class(style::PickList::Button)
                                                        .button_like(),
                                                    )
                                                    .push(button::choose_folder(
                                                        BrowseSubject::CustomGameFile(i, ii),
                                                        modifiers,
                                                    ))
                                                    .push(button::remove_nested(
                                                        Message::config2(config::Event::CustomGameFile),
                                                        i,
                                                        ii,
                                                    )),
                                            )
                                        })
                                        .push(button::add_nested(Message::config2(config::Event::CustomGameFile), i)),
                                )
                        })
                        .push_if(config.custom_games[i].kind() == CustomGameKind::Game, || {
                            Row::new()
                                .spacing(10)
                                .push(
                                    Column::new()
                                        .width(left_side)
                                        .padding(padding::top(top_side))
                                        .push(text(TRANSLATOR.custom_registry_label())),
                                )
                                .push(
                                    x.registry
                                        .iter()
                                        .enumerate()
                                        .fold(Column::new().spacing(4), |column, (ii, _)| {
                                            column.push(
                                                Row::new()
                                                    .spacing(20)
                                                    .align_y(Alignment::Center)
                                                    .push(button::move_up_nested(
                                                        Message::config2(config::Event::CustomGameRegistry),
                                                        i,
                                                        ii,
                                                    ))
                                                    .push(button::move_down_nested(
                                                        Message::config2(config::Event::CustomGameRegistry),
                                                        i,
                                                        ii,
                                                        x.registry.len(),
                                                    ))
                                                    .push(histories.input(UndoSubject::CustomGameRegistry(i, ii)))
                                                    .push(button::remove_nested(
                                                        Message::config2(config::Event::CustomGameRegistry),
                                                        i,
                                                        ii,
                                                    )),
                                            )
                                        })
                                        .push(button::add_nested(
                                            Message::config2(config::Event::CustomGameRegistry),
                                            i,
                                        )),
                                )
                        })
                        .push_if(config.custom_games[i].kind() == CustomGameKind::Game, || {
                            Row::new()
                                .spacing(10)
                                .push(
                                    Column::new()
                                        .width(left_side)
                                        .padding(padding::top(top_side))
                                        .push(text(TRANSLATOR.field(&TRANSLATOR.custom_installed_name_label()))),
                                )
                                .push(
                                    x.install_dir
                                        .iter()
                                        .enumerate()
                                        .fold(Column::new().spacing(4), |column, (ii, _)| {
                                            column.push(
                                                Row::new()
                                                    .align_y(Alignment::Center)
                                                    .spacing(20)
                                                    .push(button::move_up_nested(
                                                        Message::config2(config::Event::CustomGameInstallDir),
                                                        i,
                                                        ii,
                                                    ))
                                                    .push(button::move_down_nested(
                                                        Message::config2(config::Event::CustomGameInstallDir),
                                                        i,
                                                        ii,
                                                        x.install_dir.len(),
                                                    ))
                                                    .push(histories.input(UndoSubject::CustomGameInstallDir(i, ii)))
                                                    .push(button::remove_nested(
                                                        Message::config2(config::Event::CustomGameInstallDir),
                                                        i,
                                                        ii,
                                                    )),
                                            )
                                        })
                                        .push(button::add_nested(
                                            Message::config2(config::Event::CustomGameInstallDir),
                                            i,
                                        )),
                                )
                        })
                        .push_if(config.custom_games[i].kind() == CustomGameKind::Game, || {
                            Row::new()
                                .spacing(10)
                                .push(
                                    Column::new()
                                        .width(left_side)
                                        .padding(padding::top(top_side))
                                        .push(text(TRANSLATOR.field(&TRANSLATOR.wine_prefix()))),
                                )
                                .push(
                                    x.wine_prefix
                                        .iter()
                                        .enumerate()
                                        .fold(Column::new().spacing(4), |column, (ii, _)| {
                                            column.push(
                                                Row::new()
                                                    .align_y(Alignment::Center)
                                                    .spacing(20)
                                                    .push(button::move_up_nested(
                                                        Message::config2(config::Event::CustomGameWinePrefix),
                                                        i,
                                                        ii,
                                                    ))
                                                    .push(button::move_down_nested(
                                                        Message::config2(config::Event::CustomGameWinePrefix),
                                                        i,
                                                        ii,
                                                        x.wine_prefix.len(),
                                                    ))
                                                    .push(histories.input(UndoSubject::CustomGameWinePrefix(i, ii)))
                                                    .push(button::remove_nested(
                                                        Message::config2(config::Event::CustomGameWinePrefix),
                                                        i,
                                                        ii,
                                                    )),
                                            )
                                        })
                                        .push(button::add_nested(
                                            Message::config2(config::Event::CustomGameWinePrefix),
                                            i,
                                        )),
                                )
                        });
                }

                Container::new(content)
                    .id(config.custom_games[i].name.clone())
                    .class(style::Container::GameListEntry)
            })
        },
    );

    Container::new(ScrollSubject::CustomGames.into_widget(content))
}

#[cfg(windows)]
pub fn automatic_backup<'a>(
    config: &'a config::AutomaticBackup,
    mut games: Vec<String>,
    expanded_games: &std::collections::HashSet<String>,
    adding_game: bool,
    picking_executable: Option<&'a String>,
) -> super::widget::Element<'a> {
    use super::{automatic_backup::Event, widget::Scrollable};

    let needs_preview = games.is_empty();
    games.retain(|game| !config.games.contains_key(game));
    games.sort();
    games.dedup();

    let mut content = Column::new()
        .spacing(5)
        .push(text(TRANSLATOR.automatic_backup_field()))
        .push(
            checkbox(TRANSLATOR.automatic_backup_enabled(), config.enabled, |enabled| {
                Message::AutomaticBackup(Event::Enable(enabled))
            })
            .class(style::Checkbox),
        );
    if adding_game && !games.is_empty() {
        content = content.push(
            Row::new()
                .align_y(Alignment::Center)
                .spacing(20)
                .push(
                    pick_list(
                        games,
                        picking_executable.filter(|game| !config.games.contains_key(*game)),
                        |game| Message::AutomaticBackup(Event::Browse(game)),
                    )
                    .width(Length::Fill)
                    .placeholder(TRANSLATOR.automatic_backup_choose_game())
                    .class(style::PickList::Primary),
                )
                .push(button::primary(
                    TRANSLATOR.cancel_button(),
                    picking_executable
                        .is_none()
                        .then_some(Message::AutomaticBackup(Event::SetAddingGame(false))),
                )),
        );
    } else {
        let add = Message::AutomaticBackup(Event::SetAddingGame(true));
        content = content.push(button::add_game((!games.is_empty()).then_some(add)));
    }
    if needs_preview {
        content = content.push(text(TRANSLATOR.automatic_backup_no_games()));
    }

    if !config.games.is_empty() {
        let mut list = Column::new().width(Length::Fill).spacing(10);
        for (index, (game, executables)) in config.games.iter().enumerate() {
            let expanded = expanded_games.contains(game);
            let header = game_editor_header(expanded, Message::AutomaticBackup(Event::ToggleGame(game.clone())))
                .push(text(game.as_str()).width(Length::Fill))
                .push(button::delete(
                    |_| Message::AutomaticBackup(Event::RemoveGame(game.clone())),
                    index,
                ));
            let mut entry = Column::new().padding(5).spacing(5).push(header);
            if expanded {
                let mut paths = Column::new().spacing(4);
                for (index, executable) in executables.iter().enumerate() {
                    paths = paths.push(
                        Row::new()
                            .spacing(20)
                            .align_y(Alignment::Center)
                            .push(text(executable.raw()).width(Length::Fill))
                            .push(button::remove(
                                |_| Message::AutomaticBackup(Event::RemoveExecutable(game.clone(), executable.clone())),
                                index,
                            )),
                    );
                }
                entry = entry.push(
                    Row::new()
                        .spacing(10)
                        .push(
                            Container::new(text(TRANSLATOR.field(&TRANSLATOR.executable_label())))
                                .width(165)
                                .padding(padding::top(5)),
                        )
                        .push(paths.push(button::add(|_| Message::AutomaticBackup(Event::Browse(game.clone()))))),
                );
            }
            list = list.push(Container::new(entry).class(style::Container::GameListEntry));
        }
        content = content.push(
            Container::new(Scrollable::new(list).height(Length::Shrink).class(style::Scrollable)).max_height(240),
        );
    }
    content.into()
}

pub fn ignored_items<'a>(config: &Config, histories: &TextHistories, modifiers: &keyboard::Modifiers) -> Container<'a> {
    Container::new({
        Column::new().spacing(10).push(
            Container::new(
                Column::new()
                    .padding(5)
                    .spacing(5)
                    .push(
                        Row::new()
                            .push(Column::new().width(100).push(text(TRANSLATOR.custom_files_label())))
                            .push(
                                config
                                    .backup
                                    .filter
                                    .ignored_paths
                                    .iter()
                                    .enumerate()
                                    .fold(Column::new().spacing(4), |column, (ii, _)| {
                                        column.push(
                                            Row::new()
                                                .spacing(20)
                                                .push(button::move_up(
                                                    Message::config(config::Event::BackupFilterIgnoredPath),
                                                    ii,
                                                ))
                                                .push(button::move_down(
                                                    Message::config(config::Event::BackupFilterIgnoredPath),
                                                    ii,
                                                    config.backup.filter.ignored_paths.len(),
                                                ))
                                                .push(histories.input(UndoSubject::BackupFilterIgnoredPath(ii)))
                                                .push(button::choose_folder(
                                                    BrowseSubject::BackupFilterIgnoredPath(ii),
                                                    modifiers,
                                                ))
                                                .push(button::remove(
                                                    Message::config(config::Event::BackupFilterIgnoredPath),
                                                    ii,
                                                )),
                                        )
                                    })
                                    .push(button::add(Message::config(config::Event::BackupFilterIgnoredPath))),
                            ),
                    )
                    .push(
                        Row::new()
                            .push(Column::new().width(100).push(text(TRANSLATOR.custom_registry_label())))
                            .push(
                                config
                                    .backup
                                    .filter
                                    .ignored_registry
                                    .iter()
                                    .enumerate()
                                    .fold(Column::new().spacing(4), |column, (ii, _)| {
                                        column.push(
                                            Row::new()
                                                .spacing(20)
                                                .push(button::move_up(
                                                    Message::config(config::Event::BackupFilterIgnoredRegistry),
                                                    ii,
                                                ))
                                                .push(button::move_down(
                                                    Message::config(config::Event::BackupFilterIgnoredRegistry),
                                                    ii,
                                                    config.backup.filter.ignored_registry.len(),
                                                ))
                                                .push(histories.input(UndoSubject::BackupFilterIgnoredRegistry(ii)))
                                                .push(button::remove(
                                                    Message::config(config::Event::BackupFilterIgnoredRegistry),
                                                    ii,
                                                )),
                                        )
                                    })
                                    .push(button::add(Message::config(config::Event::BackupFilterIgnoredRegistry))),
                            ),
                    ),
            )
            .class(style::Container::GameListEntry),
        )
    })
}
