use crate::{
    lang::TRANSLATOR,
    resource::manifest,
    scan::{Duplication, ScanInfo},
};

use super::ScanChange;

#[derive(Clone, Debug)]
pub enum Event {
    Toggled,
    ToggledFilter { filter: FilterKind, enabled: bool },
    EditedGameName(String),
    Reset,
    EditedFilterUniqueness(Uniqueness),
    EditedFilterCompleteness(Completeness),
    EditedFilterEnablement(Enablement),
    EditedFilterChange(Change),
    EditedFilterManifest(Manifest),
}

#[derive(Clone, Copy, Debug)]
pub enum FilterKind {
    Uniqueness,
    Completeness,
    Enablement,
    Change,
    Manifest,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Uniqueness {
    Unique,
    #[default]
    Duplicate,
}

impl Uniqueness {
    pub const ALL: &'static [Self] = &[Self::Unique, Self::Duplicate];

    pub fn qualifies(&self, duplicated: Duplication) -> bool {
        match self {
            Self::Unique => duplicated.unique(),
            Self::Duplicate => !duplicated.unique(),
        }
    }
}

impl ToString for Uniqueness {
    fn to_string(&self) -> String {
        TRANSLATOR.filter_uniqueness(*self)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Completeness {
    Complete,
    #[default]
    Partial,
}

impl Completeness {
    pub const ALL: &'static [Self] = &[Self::Complete, Self::Partial];

    pub fn qualifies(&self, scan: &ScanInfo) -> bool {
        match self {
            Self::Complete => !scan.any_ignored(),
            Self::Partial => scan.any_ignored(),
        }
    }
}

impl ToString for Completeness {
    fn to_string(&self) -> String {
        TRANSLATOR.filter_completeness(*self)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Enablement {
    Enabled,
    #[default]
    Disabled,
}

impl Enablement {
    pub const ALL: &'static [Self] = &[Self::Enabled, Self::Disabled];

    pub fn qualifies(&self, enabled: bool) -> bool {
        match self {
            Self::Enabled => enabled,
            Self::Disabled => !enabled,
        }
    }
}

impl ToString for Enablement {
    fn to_string(&self) -> String {
        TRANSLATOR.filter_enablement(*self)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Change {
    New,
    Updated,
    Unchanged,
    #[default]
    Unscanned,
}

impl ToString for Change {
    fn to_string(&self) -> String {
        TRANSLATOR.filter_freshness(*self)
    }
}

impl Change {
    pub const ALL: &'static [Self] = &[Self::New, Self::Updated, Self::Unchanged, Self::Unscanned];

    pub fn qualifies(&self, scan: &ScanInfo) -> bool {
        match self {
            Change::New => scan.overall_change() == ScanChange::New,
            Change::Updated => scan.overall_change() == ScanChange::Different,
            Change::Unchanged => scan.overall_change() == ScanChange::Same,
            Change::Unscanned => scan.overall_change() == ScanChange::Unknown,
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Manifest {
    source: manifest::Source,
}

impl Manifest {
    pub fn new(source: manifest::Source) -> Self {
        Self { source }
    }
}

impl ToString for Manifest {
    fn to_string(&self) -> String {
        match &self.source {
            manifest::Source::Primary => TRANSLATOR.primary_manifest_label(),
            manifest::Source::Custom => TRANSLATOR.custom_games_label(),
            manifest::Source::Secondary(id) => id.to_string(),
        }
    }
}

impl Manifest {
    pub fn qualifies(&self, game: Option<&manifest::Game>, customized: bool) -> bool {
        game.map(|game| game.sources.contains(&self.source)).unwrap_or_default()
            || (self.source == manifest::Source::Custom && customized)
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use velcro::{btree_set, hash_map};

    use super::*;
    use crate::{
        path::StrictPath,
        scan::{ScannedFile, ScannedRegistry, registry::RegistryItem},
    };

    #[test]
    fn uniqueness_qualifies() {
        assert!(Uniqueness::Unique.qualifies(Duplication::Unique));
        assert!(!Uniqueness::Unique.qualifies(Duplication::Resolved));
        assert!(!Uniqueness::Unique.qualifies(Duplication::Duplicate));

        assert!(!Uniqueness::Duplicate.qualifies(Duplication::Unique));
        assert!(Uniqueness::Duplicate.qualifies(Duplication::Resolved));
        assert!(Uniqueness::Duplicate.qualifies(Duplication::Duplicate));
    }

    #[test]
    fn completeness_qualifies() {
        let complete = ScanInfo {
            found_files: hash_map! {
                StrictPath::new("/a"): ScannedFile::new(1, "h1"),
            },
            found_registry_keys: hash_map! {
                RegistryItem::from("HKEY_CURRENT_USER/a"): ScannedRegistry::new().with_value_same("v1"),
            },
            ..Default::default()
        };
        assert!(Completeness::Complete.qualifies(&complete));
        assert!(!Completeness::Partial.qualifies(&complete));

        let partial_file = ScanInfo {
            found_files: hash_map! {
                StrictPath::new("/a"): ScannedFile::new(1, "h1").ignored(),
            },
            ..Default::default()
        };
        assert!(!Completeness::Complete.qualifies(&partial_file));
        assert!(Completeness::Partial.qualifies(&partial_file));

        let partial_reg_key = ScanInfo {
            found_registry_keys: hash_map! {
                RegistryItem::from("HKEY_CURRENT_USER/a"): ScannedRegistry::new().ignored(),
            },
            ..Default::default()
        };
        assert!(!Completeness::Complete.qualifies(&partial_reg_key));
        assert!(Completeness::Partial.qualifies(&partial_reg_key));

        let partial_reg_value = ScanInfo {
            found_registry_keys: hash_map! {
                RegistryItem::from("HKEY_CURRENT_USER/a"): ScannedRegistry::new().with_value("v1", ScanChange::Same, true),
            },
            ..Default::default()
        };
        assert!(!Completeness::Complete.qualifies(&partial_reg_value));
        assert!(Completeness::Partial.qualifies(&partial_reg_value));
    }

    #[test]
    fn enablement_qualifies() {
        assert!(Enablement::Enabled.qualifies(true));
        assert!(!Enablement::Enabled.qualifies(false));
        assert!(!Enablement::Disabled.qualifies(true));
        assert!(Enablement::Disabled.qualifies(false));
    }

    #[test]
    fn change_qualifies_including_removed_matching_none() {
        let scan_new = ScanInfo {
            found_files: hash_map! {
                StrictPath::new("/a"): ScannedFile::with_change(1, "h1", ScanChange::New),
            },
            ..Default::default()
        };
        let scan_diff = ScanInfo {
            found_files: hash_map! {
                StrictPath::new("/a"): ScannedFile::with_change(1, "h1", ScanChange::Different),
            },
            ..Default::default()
        };
        let scan_same = ScanInfo {
            found_files: hash_map! {
                StrictPath::new("/a"): ScannedFile::with_change(1, "h1", ScanChange::Same),
            },
            ..Default::default()
        };
        let scan_unknown = ScanInfo::default();
        let scan_removed = ScanInfo {
            found_files: hash_map! {
                StrictPath::new("/a"): ScannedFile::with_change(1, "h1", ScanChange::Removed),
            },
            ..Default::default()
        };

        assert_eq!(ScanChange::Removed, scan_removed.overall_change());

        for (scan, expected) in [
            (&scan_new, Some(Change::New)),
            (&scan_diff, Some(Change::Updated)),
            (&scan_same, Some(Change::Unchanged)),
            (&scan_unknown, Some(Change::Unscanned)),
            (&scan_removed, None),
        ] {
            for filter in Change::ALL {
                assert_eq!(expected == Some(*filter), filter.qualifies(scan));
            }
        }
    }

    #[test]
    fn manifest_qualifies_combines_sources_and_customized() {
        let primary_filter = Manifest::new(manifest::Source::Primary);
        let custom_filter = Manifest::new(manifest::Source::Custom);
        let secondary_filter = Manifest::new(manifest::Source::Secondary("extra".to_string()));

        let primary_game = manifest::Game {
            sources: btree_set![manifest::Source::Primary],
            ..Default::default()
        };
        let custom_source_game = manifest::Game {
            sources: btree_set![manifest::Source::Custom],
            ..Default::default()
        };
        let secondary_game = manifest::Game {
            sources: btree_set![manifest::Source::Secondary("extra".to_string())],
            ..Default::default()
        };
        let multi_source_game = manifest::Game {
            sources: btree_set![
                manifest::Source::Primary,
                manifest::Source::Secondary("extra".to_string()),
            ],
            ..Default::default()
        };

        // Primary filter
        assert!(!primary_filter.qualifies(None, false));
        assert!(!primary_filter.qualifies(None, true));
        assert!(primary_filter.qualifies(Some(&primary_game), false));
        assert!(!primary_filter.qualifies(Some(&secondary_game), true));
        assert!(primary_filter.qualifies(Some(&multi_source_game), false));

        // Secondary filter
        assert!(!secondary_filter.qualifies(None, true));
        assert!(!secondary_filter.qualifies(Some(&primary_game), true));
        assert!(secondary_filter.qualifies(Some(&secondary_game), false));
        assert!(secondary_filter.qualifies(Some(&multi_source_game), false));

        // Custom filter matches either Source::Custom in game.sources OR customized=true
        assert!(!custom_filter.qualifies(None, false));
        assert!(custom_filter.qualifies(None, true));
        assert!(custom_filter.qualifies(Some(&custom_source_game), false));
        assert!(!custom_filter.qualifies(Some(&primary_game), false));
        assert!(custom_filter.qualifies(Some(&primary_game), true));
    }
}
