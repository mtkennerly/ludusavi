use fuzzy_matcher::FuzzyMatcher;
use iced::{Alignment, padding};

use crate::{
    gui::{
        button,
        common::{Message, Screen, UndoSubject},
        shortcuts::TextHistories,
        style,
        widget::{Column, Container, Element, IcedParentExt, Row, checkbox, pick_list, text},
    },
    lang::TRANSLATOR,
    resource::{config::CustomGame, manifest::Manifest},
    scan::{
        Duplication, ScanInfo,
        game_filter::{self, FilterKind},
    },
};

#[derive(Default, Clone, Eq, PartialEq)]
pub struct Filter<T> {
    active: bool,
    pub choice: T,
}

#[derive(Default)]
pub struct FilterComponent {
    pub show: bool,
    pub game_name: String,
    pub uniqueness: Filter<game_filter::Uniqueness>,
    pub completeness: Filter<game_filter::Completeness>,
    pub enablement: Filter<game_filter::Enablement>,
    pub change: Filter<game_filter::Change>,
    pub manifest: Filter<game_filter::Manifest>,
}

fn template<'a, T: 'static + Default + Copy + Eq + PartialEq + ToString>(
    filter: &'a Filter<T>,
    kind: FilterKind,
    options: &'a [T],
    message: fn(T) -> Message,
) -> Element<'a> {
    Row::new()
        .spacing(10)
        .align_y(Alignment::Center)
        .push(
            checkbox("", filter.active, move |enabled| Message::Filter {
                event: game_filter::Event::ToggledFilter { filter: kind, enabled },
            })
            .spacing(0),
        )
        .push(pick_list(options, Some(filter.choice), message))
        .into()
}

fn template_noncopy<T: 'static + Default + Clone + Eq + PartialEq + ToString>(
    filter: &Filter<T>,
    kind: FilterKind,
    options: Vec<T>,
    message: fn(T) -> Message,
) -> Element {
    Row::new()
        .spacing(10)
        .align_y(Alignment::Center)
        .push(
            checkbox("", filter.active, move |enabled| Message::Filter {
                event: game_filter::Event::ToggledFilter { filter: kind, enabled },
            })
            .spacing(0),
        )
        .push(pick_list(options, Some(filter.choice.clone()), message))
        .into()
}

fn template_with_label<T: 'static + Default + Clone + Eq + PartialEq + ToString>(
    filter: &Filter<T>,
    label: String,
    kind: FilterKind,
    options: Vec<T>,
    message: fn(T) -> Message,
) -> Element {
    Row::new()
        .spacing(10)
        .align_y(Alignment::Center)
        .push(checkbox(label, filter.active, move |enabled| Message::Filter {
            event: game_filter::Event::ToggledFilter { filter: kind, enabled },
        }))
        .push(pick_list(options, Some(filter.choice.clone()), message))
        .into()
}

impl FilterComponent {
    pub fn reset(&mut self) {
        self.game_name.clear();
        self.uniqueness.active = false;
        self.completeness.active = false;
        self.enablement.active = false;
        self.change.active = false;
        self.manifest.active = false;
    }

    pub fn is_dirty(&self) -> bool {
        !self.game_name.is_empty()
            || self.uniqueness.active
            || self.completeness.active
            || self.enablement.active
            || self.change.active
            || self.manifest.active
    }

    pub fn qualifies(
        &self,
        scan: &ScanInfo,
        manifest: &Manifest,
        enabled: bool,
        customized: bool,
        duplicated: Duplication,
        show_deselected_games: bool,
    ) -> bool {
        if !self.show {
            return true;
        }

        let fuzzy = self.game_name.is_empty()
            || fuzzy_matcher::skim::SkimMatcherV2::default()
                .fuzzy_match(&scan.game_name.to_lowercase(), &self.game_name.to_lowercase())
                .is_some();
        let unique = !self.uniqueness.active || self.uniqueness.choice.qualifies(duplicated);
        let complete = !self.completeness.active || self.completeness.choice.qualifies(scan);
        let enable = !show_deselected_games || !self.enablement.active || self.enablement.choice.qualifies(enabled);
        let changed = !self.change.active || self.change.choice.qualifies(scan);
        let manifest = !self.manifest.active
            || self
                .manifest
                .choice
                .qualifies(manifest.0.get(&scan.game_name), customized);

        fuzzy && unique && complete && changed && enable && manifest
    }

    pub fn toggle_filter(&mut self, filter: FilterKind, enabled: bool) {
        match filter {
            FilterKind::Uniqueness => self.uniqueness.active = enabled,
            FilterKind::Completeness => self.completeness.active = enabled,
            FilterKind::Enablement => self.enablement.active = enabled,
            FilterKind::Change => self.change.active = enabled,
            FilterKind::Manifest => self.manifest.active = enabled,
        }
    }

    pub fn view(
        &self,
        screen: Screen,
        histories: &TextHistories,
        show_deselected_games: bool,
        manifests: Vec<game_filter::Manifest>,
    ) -> Option<Element> {
        if !self.show {
            return None;
        }

        let content = Column::new()
            .padding(padding::left(5).right(5))
            .spacing(15)
            .push(
                Row::new()
                    .spacing(20)
                    .align_y(Alignment::Center)
                    .push(text(TRANSLATOR.filter_label()))
                    .push(histories.input(match screen {
                        Screen::Restore => UndoSubject::RestoreSearchGameName,
                        _ => UndoSubject::BackupSearchGameName,
                    }))
                    .push(button::reset_filter(self.is_dirty())),
            )
            .push(
                Row::new()
                    .spacing(15)
                    .align_y(Alignment::Center)
                    .push(template(
                        &self.uniqueness,
                        FilterKind::Uniqueness,
                        game_filter::Uniqueness::ALL,
                        move |value| Message::Filter {
                            event: game_filter::Event::EditedFilterUniqueness(value),
                        },
                    ))
                    .push(template(
                        &self.completeness,
                        FilterKind::Completeness,
                        game_filter::Completeness::ALL,
                        move |value| Message::Filter {
                            event: game_filter::Event::EditedFilterCompleteness(value),
                        },
                    ))
                    .push(template(
                        &self.change,
                        FilterKind::Change,
                        game_filter::Change::ALL,
                        move |value| Message::Filter {
                            event: game_filter::Event::EditedFilterChange(value),
                        },
                    ))
                    .push_if(show_deselected_games, || {
                        template(
                            &self.enablement,
                            FilterKind::Enablement,
                            game_filter::Enablement::ALL,
                            move |value| Message::Filter {
                                event: game_filter::Event::EditedFilterEnablement(value),
                            },
                        )
                    })
                    .push_if(manifests.len() == 2, || {
                        template_noncopy(&self.manifest, FilterKind::Manifest, manifests.clone(), move |value| {
                            Message::Filter {
                                event: game_filter::Event::EditedFilterManifest(value),
                            }
                        })
                    })
                    .push_if(manifests.len() > 2, || {
                        template_with_label(
                            &self.manifest,
                            TRANSLATOR.source_field(),
                            FilterKind::Manifest,
                            manifests,
                            move |value| Message::Filter {
                                event: game_filter::Event::EditedFilterManifest(value),
                            },
                        )
                    })
                    .wrap(),
            );

        Some(
            Container::new(
                Container::new(content)
                    .class(style::Container::GameListEntry)
                    .padding(padding::top(5).bottom(5)),
            )
            .padding(padding::left(15).right(15))
            .into(),
        )
    }
}

#[derive(Default)]
pub struct CustomGamesFilter {
    pub enabled: bool,
    pub name: String,
}

impl CustomGamesFilter {
    pub fn reset(&mut self) {
        self.name.clear();
    }

    pub fn is_dirty(&self) -> bool {
        !self.name.is_empty()
    }

    pub fn qualifies(&self, game: &CustomGame) -> bool {
        !self.enabled
            || self.name.is_empty()
            || fuzzy_matcher::skim::SkimMatcherV2::default()
                .fuzzy_match(&game.name.to_lowercase(), &self.name.to_lowercase())
                .is_some()
    }

    pub fn view<'a>(&'a self, histories: &TextHistories) -> Option<Element<'a>> {
        if !self.enabled {
            return None;
        }

        let content = Row::new()
            .padding(padding::left(5).right(5))
            .spacing(20)
            .align_y(Alignment::Center)
            .push(text(TRANSLATOR.filter_label()))
            .push(histories.input(UndoSubject::CustomGamesSearchGameName))
            .push(button::reset_filter(self.is_dirty()));

        Some(
            Container::new(
                Container::new(content)
                    .class(style::Container::GameListEntry)
                    .padding(padding::top(5).bottom(5)),
            )
            .padding(padding::left(15).right(15))
            .into(),
        )
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use velcro::{btree_map, btree_set, hash_map};

    use super::*;
    use crate::{
        path::StrictPath,
        resource::manifest,
        scan::{ScanChange, ScannedFile},
    };

    fn make_file(change: ScanChange, ignored: bool) -> ScannedFile {
        ScannedFile {
            size: 10,
            hash: "h1".to_string(),
            ignored,
            change,
            ..Default::default()
        }
    }

    fn make_scan(name: &str, files: Vec<(&str, ScanChange, bool)>) -> ScanInfo {
        let mut found_files = std::collections::HashMap::new();
        for (path, change, ignored) in files {
            found_files.insert(StrictPath::new(path), make_file(change, ignored));
        }
        ScanInfo {
            game_name: name.to_string(),
            found_files,
            ..Default::default()
        }
    }

    #[test]
    fn filter_component_reset_is_dirty_and_toggle_filter() {
        let mut filter = FilterComponent::default();
        assert!(!filter.is_dirty());

        filter.game_name = "alpha".to_string();
        assert!(filter.is_dirty());
        filter.reset();
        assert!(!filter.is_dirty());
        assert_eq!(filter.game_name, "");

        for kind in [
            FilterKind::Uniqueness,
            FilterKind::Completeness,
            FilterKind::Enablement,
            FilterKind::Change,
            FilterKind::Manifest,
        ] {
            filter.toggle_filter(kind, true);
            assert!(filter.is_dirty());
            filter.toggle_filter(kind, false);
            assert!(!filter.is_dirty());
        }

        filter.show = true;
        filter.game_name = "query".to_string();
        filter.uniqueness.choice = game_filter::Uniqueness::Unique;
        filter.completeness.choice = game_filter::Completeness::Complete;
        filter.enablement.choice = game_filter::Enablement::Enabled;
        filter.change.choice = game_filter::Change::New;
        filter.manifest.choice = game_filter::Manifest::new(manifest::Source::Custom);
        for kind in [
            FilterKind::Uniqueness,
            FilterKind::Completeness,
            FilterKind::Enablement,
            FilterKind::Change,
            FilterKind::Manifest,
        ] {
            filter.toggle_filter(kind, true);
        }
        assert!(filter.is_dirty());

        filter.reset();
        assert!(!filter.is_dirty());
        assert!(filter.show);
        assert_eq!(filter.game_name, "");
        assert_eq!(filter.uniqueness.choice, game_filter::Uniqueness::Unique);
        assert_eq!(filter.completeness.choice, game_filter::Completeness::Complete);
        assert_eq!(filter.enablement.choice, game_filter::Enablement::Enabled);
        assert_eq!(filter.change.choice, game_filter::Change::New);
        assert_eq!(
            filter.manifest.choice,
            game_filter::Manifest::new(manifest::Source::Custom)
        );
    }

    #[test]
    fn filter_component_qualifies_bypasses_when_hidden() {
        let mut filter = FilterComponent {
            show: false,
            game_name: "definitely-does-not-match".to_string(),
            ..Default::default()
        };
        for kind in [
            FilterKind::Uniqueness,
            FilterKind::Completeness,
            FilterKind::Enablement,
            FilterKind::Change,
            FilterKind::Manifest,
        ] {
            filter.toggle_filter(kind, true);
        }

        let scan = make_scan("Half-Life 2", vec![("/a", ScanChange::New, false)]);
        let manifest = Manifest::default();

        assert!(filter.qualifies(&scan, &manifest, true, false, Duplication::Unique, true));
    }

    #[test]
    fn filter_component_qualifies_fuzzy_name_matching() {
        let scan = make_scan("Half-Life 2", vec![]);
        let manifest = Manifest::default();

        let mut filter = FilterComponent {
            show: true,
            ..Default::default()
        };
        assert!(filter.qualifies(&scan, &manifest, true, false, Duplication::Unique, true));

        filter.game_name = "hl2".to_string();
        assert!(filter.qualifies(&scan, &manifest, true, false, Duplication::Unique, true));

        filter.game_name = "HALF".to_string();
        assert!(filter.qualifies(&scan, &manifest, true, false, Duplication::Unique, true));

        filter.game_name = "portal".to_string();
        assert!(!filter.qualifies(&scan, &manifest, true, false, Duplication::Unique, true));
    }

    #[test]
    fn filter_component_qualifies_conjunction_and_show_deselected_games() {
        let secondary_id = "extra".to_string();
        let manifest = Manifest(btree_map! {
            "Alpha Game".to_string(): manifest::Game {
                sources: btree_set![
                    manifest::Source::Primary,
                    manifest::Source::Secondary(secondary_id.clone()),
                ],
                ..Default::default()
            },
        });
        let scan_new_partial = make_scan(
            "Alpha Game",
            vec![("/a", ScanChange::New, false), ("/b", ScanChange::New, true)],
        );
        let scan_complete_updated = make_scan("Alpha Game", vec![("/a", ScanChange::Different, false)]);

        // When show_deselected_games is false, active enablement filter is bypassed.
        let mut enablement_only = FilterComponent {
            show: true,
            ..Default::default()
        };
        enablement_only.toggle_filter(FilterKind::Enablement, true);
        enablement_only.enablement.choice = game_filter::Enablement::Disabled;
        assert!(!enablement_only.qualifies(&scan_new_partial, &manifest, true, false, Duplication::Unique, true));
        assert!(enablement_only.qualifies(&scan_new_partial, &manifest, true, false, Duplication::Unique, false));
        assert!(enablement_only.qualifies(&scan_new_partial, &manifest, false, false, Duplication::Unique, true));

        // All filters active together must all match (conjunction).
        let mut all = FilterComponent {
            show: true,
            game_name: "ag".to_string(),
            ..Default::default()
        };
        all.toggle_filter(FilterKind::Uniqueness, true);
        all.uniqueness.choice = game_filter::Uniqueness::Duplicate;
        all.toggle_filter(FilterKind::Completeness, true);
        all.completeness.choice = game_filter::Completeness::Partial;
        all.toggle_filter(FilterKind::Enablement, true);
        all.enablement.choice = game_filter::Enablement::Enabled;
        all.toggle_filter(FilterKind::Change, true);
        all.change.choice = game_filter::Change::New;
        all.toggle_filter(FilterKind::Manifest, true);
        all.manifest.choice = game_filter::Manifest::new(manifest::Source::Secondary(secondary_id));

        assert!(all.qualifies(&scan_new_partial, &manifest, true, false, Duplication::Duplicate, true));

        // Failing uniqueness rejects.
        assert!(!all.qualifies(&scan_new_partial, &manifest, true, false, Duplication::Unique, true));
        // Failing completeness (and change) rejects.
        assert!(!all.qualifies(
            &scan_complete_updated,
            &manifest,
            true,
            false,
            Duplication::Duplicate,
            true
        ));
        // Failing enablement rejects.
        assert!(!all.qualifies(&scan_new_partial, &manifest, false, false, Duplication::Duplicate, true));
        // Failing change alone rejects.
        let scan_updated_partial = ScanInfo {
            game_name: "Alpha Game".to_string(),
            found_files: hash_map! {
                StrictPath::new("/a"): make_file(ScanChange::Different, false),
                StrictPath::new("/b"): make_file(ScanChange::Same, true),
            },
            ..Default::default()
        };
        assert!(!all.qualifies(
            &scan_updated_partial,
            &manifest,
            true,
            false,
            Duplication::Duplicate,
            true
        ));
        // Failing manifest rejects.
        let empty_manifest = Manifest::default();
        assert!(!all.qualifies(
            &scan_new_partial,
            &empty_manifest,
            true,
            false,
            Duplication::Duplicate,
            true
        ));

        // Custom manifest source matches customized games even when absent from Manifest.
        all.manifest.choice = game_filter::Manifest::new(manifest::Source::Custom);
        assert!(all.qualifies(
            &scan_new_partial,
            &empty_manifest,
            true,
            true,
            Duplication::Duplicate,
            true
        ));
        assert!(!all.qualifies(
            &scan_new_partial,
            &empty_manifest,
            true,
            false,
            Duplication::Duplicate,
            true
        ));
    }

    #[test]
    fn custom_games_filter_qualifies_reset_and_is_dirty() {
        let game = CustomGame {
            name: "Hollow Knight".to_string(),
            ..Default::default()
        };

        let mut filter = CustomGamesFilter::default();
        assert!(!filter.enabled);
        assert!(!filter.is_dirty());
        assert!(filter.qualifies(&game));

        // Disabled filter bypasses non-matching name, but still reports dirty.
        filter.name = "celeste".to_string();
        assert!(filter.is_dirty());
        assert!(filter.qualifies(&game));

        // Enabled filter applies fuzzy matching.
        filter.enabled = true;
        assert!(!filter.qualifies(&game));

        filter.name = "hkn".to_string();
        assert!(filter.qualifies(&game));

        filter.name = "HOLLOW".to_string();
        assert!(filter.qualifies(&game));

        // Reset clears name and dirty flag, leaving enabled untouched.
        filter.reset();
        assert!(filter.enabled);
        assert!(!filter.is_dirty());
        assert_eq!(filter.name, "");
        assert!(filter.qualifies(&game));
    }
}
