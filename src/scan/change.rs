use crate::{
    lang::{ADD_SYMBOL, CHANGE_SYMBOL, REMOVAL_SYMBOL},
    prelude::StrictPath,
    scan::ScanKind,
};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Hash, serde::Serialize, schemars::JsonSchema)]
pub enum ScanChange {
    New,
    Different,
    Removed,
    Same,
    #[default]
    Unknown,
}

impl ScanChange {
    pub fn symbol(&self) -> &'static str {
        match self {
            ScanChange::New => ADD_SYMBOL,
            ScanChange::Different => CHANGE_SYMBOL,
            ScanChange::Removed => REMOVAL_SYMBOL,
            ScanChange::Same => "=",
            ScanChange::Unknown => "?",
        }
    }

    pub fn normalize(&self, ignored: bool, scan_kind: ScanKind) -> Self {
        match self {
            ScanChange::New if ignored => Self::Same,
            ScanChange::New => *self,
            ScanChange::Different if ignored && scan_kind.is_restore() => Self::Same,
            ScanChange::Different if ignored && scan_kind.is_backup() => Self::Removed,
            ScanChange::Different => Self::Different,
            ScanChange::Removed => *self,
            ScanChange::Same if ignored && scan_kind.is_backup() => Self::Removed,
            ScanChange::Same => *self,
            ScanChange::Unknown => *self,
        }
    }

    pub fn is_changed(&self) -> bool {
        match self {
            Self::New => true,
            Self::Different => true,
            Self::Removed => true,
            Self::Same => false,
            // This is because we want unchanged and unscanned games to be filtered differently:
            Self::Unknown => true,
        }
    }

    pub fn will_take_space(&self) -> bool {
        match self {
            Self::New => true,
            Self::Different => true,
            Self::Removed => false,
            Self::Same => true,
            Self::Unknown => true,
        }
    }

    pub fn is_inert(&self) -> bool {
        match self {
            ScanChange::New => false,
            ScanChange::Different => false,
            ScanChange::Removed => true,
            ScanChange::Same => false,
            ScanChange::Unknown => true,
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Hash, serde::Serialize, schemars::JsonSchema)]
pub struct ScanChangeCount {
    pub new: usize,
    pub different: usize,
    #[serde(skip)]
    pub removed: usize,
    pub same: usize,
}

impl ScanChangeCount {
    pub fn new() -> Self {
        Self {
            new: 0,
            different: 0,
            removed: 0,
            same: 0,
        }
    }

    pub fn add(&mut self, change: ScanChange) {
        match change {
            ScanChange::New => self.new += 1,
            ScanChange::Different => self.different += 1,
            ScanChange::Removed => self.removed += 1,
            ScanChange::Same => self.same += 1,
            ScanChange::Unknown => (),
        }
    }

    pub fn brand_new(&self) -> bool {
        self.only(ScanChange::New)
    }

    pub fn updated(&self) -> bool {
        !self.brand_new() && (self.new > 0 || self.different > 0 || self.removed > 0)
    }

    fn only(&self, change: ScanChange) -> bool {
        let total = self.new + self.different + self.removed + self.same;
        let only = |count: usize| count > 0 && count == total;
        match change {
            ScanChange::New => only(self.new),
            ScanChange::Different => only(self.different),
            ScanChange::Removed => only(self.removed),
            ScanChange::Same => only(self.same),
            ScanChange::Unknown => false,
        }
    }

    pub fn overall(&self, only_constructive: bool) -> ScanChange {
        if self.brand_new() {
            ScanChange::New
        } else if self.only(ScanChange::Removed) {
            ScanChange::Removed
        } else if self.updated() {
            if only_constructive && self.new == 0 && self.different == 0 {
                ScanChange::Same
            } else {
                ScanChange::Different
            }
        } else if self.same != 0 {
            ScanChange::Same
        } else {
            ScanChange::Unknown
        }
    }
}

impl ScanChange {
    pub fn evaluate_backup(current_hash: &str, previous_hash: Option<&&String>) -> Self {
        match previous_hash {
            None => Self::New,
            Some(&previous) => {
                if current_hash == previous {
                    Self::Same
                } else {
                    Self::Different
                }
            }
        }
    }

    pub fn evaluate_restore(original_path: &StrictPath, previous_hash: &str) -> Self {
        match original_path.try_sha1() {
            Err(_) => Self::New,
            Ok(current_hash) => {
                if current_hash == previous_hash {
                    Self::Same
                } else {
                    Self::Different
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn normalize_full_matrix() {
        let cases = [
            // Not ignored: Backup
            (ScanChange::New, false, ScanKind::Backup, ScanChange::New),
            (ScanChange::Different, false, ScanKind::Backup, ScanChange::Different),
            (ScanChange::Removed, false, ScanKind::Backup, ScanChange::Removed),
            (ScanChange::Same, false, ScanKind::Backup, ScanChange::Same),
            (ScanChange::Unknown, false, ScanKind::Backup, ScanChange::Unknown),
            // Not ignored: Restore
            (ScanChange::New, false, ScanKind::Restore, ScanChange::New),
            (ScanChange::Different, false, ScanKind::Restore, ScanChange::Different),
            (ScanChange::Removed, false, ScanKind::Restore, ScanChange::Removed),
            (ScanChange::Same, false, ScanKind::Restore, ScanChange::Same),
            (ScanChange::Unknown, false, ScanKind::Restore, ScanChange::Unknown),
            // Ignored: Backup
            (ScanChange::New, true, ScanKind::Backup, ScanChange::Same),
            (ScanChange::Different, true, ScanKind::Backup, ScanChange::Removed),
            (ScanChange::Removed, true, ScanKind::Backup, ScanChange::Removed),
            (ScanChange::Same, true, ScanKind::Backup, ScanChange::Removed),
            (ScanChange::Unknown, true, ScanKind::Backup, ScanChange::Unknown),
            // Ignored: Restore
            (ScanChange::New, true, ScanKind::Restore, ScanChange::Same),
            (ScanChange::Different, true, ScanKind::Restore, ScanChange::Same),
            (ScanChange::Removed, true, ScanKind::Restore, ScanChange::Removed),
            (ScanChange::Same, true, ScanKind::Restore, ScanChange::Same),
            (ScanChange::Unknown, true, ScanKind::Restore, ScanChange::Unknown),
        ];

        for (change, ignored, scan_kind, expected) in cases {
            assert_eq!(
                expected,
                change.normalize(ignored, scan_kind),
                "normalize({change:?}, ignored={ignored}, {scan_kind:?})"
            );
        }
    }

    #[test]
    fn scan_change_count_overall() {
        let empty = ScanChangeCount::new();
        assert_eq!(ScanChange::Unknown, empty.overall(false));
        assert_eq!(ScanChange::Unknown, empty.overall(true));
        assert!(!empty.brand_new());
        assert!(!empty.updated());

        let only_new = ScanChangeCount {
            new: 2,
            ..Default::default()
        };
        assert_eq!(ScanChange::New, only_new.overall(false));
        assert_eq!(ScanChange::New, only_new.overall(true));
        assert!(only_new.brand_new());
        assert!(!only_new.updated());

        let only_removed = ScanChangeCount {
            removed: 2,
            ..Default::default()
        };
        assert_eq!(ScanChange::Removed, only_removed.overall(false));
        assert_eq!(ScanChange::Removed, only_removed.overall(true));

        let only_same = ScanChangeCount {
            same: 3,
            ..Default::default()
        };
        assert_eq!(ScanChange::Same, only_same.overall(false));
        assert_eq!(ScanChange::Same, only_same.overall(true));

        let only_different = ScanChangeCount {
            different: 1,
            ..Default::default()
        };
        assert_eq!(ScanChange::Different, only_different.overall(false));
        assert_eq!(ScanChange::Different, only_different.overall(true));

        let removed_and_same = ScanChangeCount {
            removed: 1,
            same: 2,
            ..Default::default()
        };
        assert_eq!(ScanChange::Different, removed_and_same.overall(false));
        assert_eq!(ScanChange::Same, removed_and_same.overall(true));

        let removed_and_new = ScanChangeCount {
            new: 1,
            removed: 1,
            ..Default::default()
        };
        assert_eq!(ScanChange::Different, removed_and_new.overall(false));
        assert_eq!(ScanChange::Different, removed_and_new.overall(true));

        let removed_and_different = ScanChangeCount {
            different: 1,
            removed: 1,
            ..Default::default()
        };
        assert_eq!(ScanChange::Different, removed_and_different.overall(false));
        assert_eq!(ScanChange::Different, removed_and_different.overall(true));

        let new_and_same = ScanChangeCount {
            new: 1,
            same: 1,
            ..Default::default()
        };
        assert_eq!(ScanChange::Different, new_and_same.overall(false));
        assert_eq!(ScanChange::Different, new_and_same.overall(true));

        let mut counted = ScanChangeCount::new();
        counted.add(ScanChange::New);
        counted.add(ScanChange::Different);
        counted.add(ScanChange::Removed);
        counted.add(ScanChange::Same);
        counted.add(ScanChange::Unknown);
        assert_eq!(
            ScanChangeCount {
                new: 1,
                different: 1,
                removed: 1,
                same: 1,
            },
            counted
        );
    }

    #[test]
    fn evaluate_backup_compares_hashes() {
        let prev = "abc123".to_string();
        let prev_ref = &prev;

        assert_eq!(ScanChange::New, ScanChange::evaluate_backup("abc123", None));
        assert_eq!(ScanChange::Same, ScanChange::evaluate_backup("abc123", Some(&prev_ref)));
        assert_eq!(
            ScanChange::Different,
            ScanChange::evaluate_backup("def456", Some(&prev_ref))
        );
    }

    #[test]
    fn evaluate_restore_checks_file_sha1() {
        let dir = tempfile::tempdir().unwrap();
        let missing = StrictPath::from(dir.path().join("missing.sav"));
        assert_eq!(ScanChange::New, ScanChange::evaluate_restore(&missing, "any-hash"));

        let existing = StrictPath::from(dir.path().join("save.sav"));
        existing.write_with_content("hello").unwrap();
        let sha1 = existing.try_sha1().unwrap();
        assert_eq!("aaf4c61ddcc5e8a2dabede0f3b482cd9aea9434d", sha1);

        assert_eq!(ScanChange::Same, ScanChange::evaluate_restore(&existing, &sha1));
        assert_eq!(
            ScanChange::Different,
            ScanChange::evaluate_restore(&existing, "0000000000000000000000000000000000000000")
        );
    }
}
