use std::collections::HashMap;

use crate::{
    lang::TRANSLATOR,
    path::StrictPath,
    prelude::Error,
    scan::{ScanChange, ScanChangeCount, ScanInfo, registry::RegistryItem},
};

#[derive(Clone, Debug)]
pub enum BackupError {
    Raw(String),
    App(Error),
    #[cfg(test)]
    Test,
}

impl BackupError {
    pub fn message(&self) -> String {
        match self {
            BackupError::Raw(error) => error.clone(),
            BackupError::App(error) => TRANSLATOR.handle_error(error),
            #[cfg(test)]
            BackupError::Test => "test".to_string(),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct BackupInfo {
    pub failed_files: HashMap<StrictPath, BackupError>,
    pub failed_registry: HashMap<RegistryItem, BackupError>,
    /// A discarded backup could not be confirmed and should not be synced. Some
    /// in-place files may have changed before a mapping failure.
    /// A discarded restore was aborted before writing anything.
    pub discarded: bool,
}

impl BackupInfo {
    pub fn successful(&self) -> bool {
        !self.discarded && self.failed_files.is_empty() && self.failed_registry.is_empty()
    }

    pub fn mapping_save_failed(&self) -> bool {
        self.failed_files
            .values()
            .chain(self.failed_registry.values())
            .any(|error| matches!(error, BackupError::App(Error::UnableToSaveBackupMapping { .. })))
    }

    pub fn total_failure(scan: &ScanInfo, error: BackupError) -> Self {
        let mut backup_info = Self::default();

        for (scan_key, file) in &scan.found_files {
            if file.ignored {
                continue;
            }
            backup_info.failed_files.insert(scan_key.clone(), error.clone());
        }
        for (scan_key, reg_path) in &scan.found_registry_keys {
            if reg_path.all_ignored() {
                continue;
            }
            backup_info.failed_registry.insert(scan_key.clone(), error.clone());
        }

        backup_info
    }
}

#[derive(Clone, Debug, Default, serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OperationStatus {
    /// How many games were found.
    pub total_games: usize,
    /// How many bytes are used by files associated with found games.
    pub total_bytes: u64,
    /// How many games were processed.
    /// This excludes ignored, failed, and cancelled games.
    pub processed_games: usize,
    /// How many bytes were processed.
    /// This excludes ignored, failed, and cancelled games.
    pub processed_bytes: u64,
    /// Total count of `new`, `same`, and `different` games.
    pub changed_games: ScanChangeCount,
}

impl OperationStatus {
    pub fn add_game(&mut self, scan_info: &ScanInfo, backup_info: Option<&BackupInfo>, processed: bool) {
        self.total_games += 1;
        self.total_bytes += scan_info.total_possible_bytes();
        if processed {
            self.processed_games += 1;
            self.processed_bytes += scan_info.sum_bytes(backup_info);

            match scan_info.overall_change() {
                ScanChange::New => {
                    self.changed_games.new += 1;
                }
                ScanChange::Different => {
                    self.changed_games.different += 1;
                }
                ScanChange::Removed => {
                    self.changed_games.removed += 1;
                }
                ScanChange::Same => {
                    self.changed_games.same += 1;
                }
                ScanChange::Unknown => {}
            }
        }
    }

    pub fn processed_all_games(&self) -> bool {
        self.total_games == self.processed_games
    }

    pub fn processed_all_bytes(&self) -> bool {
        self.total_bytes == self.processed_bytes
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize, schemars::JsonSchema)]
pub enum OperationStepDecision {
    #[default]
    Processed,
    #[allow(unused)]
    Cancelled,
    Ignored,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum BackupId {
    #[default]
    Latest,
    Named(String),
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use velcro::{hash_map, hash_set};

    use super::*;
    use crate::scan::{ScannedFile, ScannedRegistry};

    #[test]
    fn backup_info_successful_checks_discarded_and_failures() {
        assert!(BackupInfo::default().successful());

        assert!(
            !BackupInfo {
                discarded: true,
                ..Default::default()
            }
            .successful()
        );

        assert!(
            !BackupInfo {
                failed_files: hash_map! { StrictPath::new("/a"): BackupError::Test },
                ..Default::default()
            }
            .successful()
        );

        assert!(
            !BackupInfo {
                failed_registry: hash_map! { RegistryItem::from("HKEY_CURRENT_USER/a"): BackupError::Test },
                ..Default::default()
            }
            .successful()
        );
    }

    #[test]
    fn backup_info_total_failure_populates_non_ignored_items() {
        let file_active = StrictPath::new("/active.sav");
        let file_ignored = StrictPath::new("/ignored.sav");
        let reg_active = RegistryItem::from("HKEY_CURRENT_USER/Active");
        let reg_ignored = RegistryItem::from("HKEY_CURRENT_USER/Ignored");

        let scan = ScanInfo {
            found_files: hash_map! {
                file_active.clone(): ScannedFile::new(10, "h1"),
                file_ignored.clone(): ScannedFile::new(20, "h2").ignored(),
            },
            found_registry_keys: hash_map! {
                reg_active.clone(): ScannedRegistry::new(),
                reg_ignored.clone(): ScannedRegistry::new().ignored(),
            },
            ..Default::default()
        };

        let failure = BackupInfo::total_failure(&scan, BackupError::Raw("disk full".to_string()));
        assert!(!failure.discarded);
        assert!(!failure.successful());
        assert_eq!(
            hash_set![file_active.clone()],
            failure.failed_files.keys().cloned().collect()
        );
        assert_eq!("disk full", failure.failed_files[&file_active].message());
        assert_eq!(
            hash_set![reg_active.clone()],
            failure.failed_registry.keys().cloned().collect()
        );
        assert_eq!("disk full", failure.failed_registry[&reg_active].message());

        // An ignored key can still have values selected for backup.
        let values_only = ScanInfo {
            found_registry_keys: hash_map! {
                reg_ignored.clone(): ScannedRegistry::new().ignored().with_value_new("save"),
            },
            ..Default::default()
        };
        let failure = BackupInfo::total_failure(
            &values_only,
            BackupError::App(Error::UnableToSaveBackupMapping {
                path: StrictPath::new("mapping.yaml"),
                why: "permission denied".into(),
            }),
        );
        assert!(failure.failed_registry.contains_key(&reg_ignored));
        assert!(failure.mapping_save_failed());

        let all_ignored = ScanInfo {
            found_files: hash_map! {
                file_ignored: ScannedFile::new(20, "h2").ignored(),
            },
            found_registry_keys: hash_map! {
                reg_ignored: ScannedRegistry::new().ignored(),
            },
            ..Default::default()
        };
        let empty_failure = BackupInfo::total_failure(&all_ignored, BackupError::Test);
        assert!(empty_failure.failed_files.is_empty());
        assert!(empty_failure.failed_registry.is_empty());
        assert!(empty_failure.successful());
    }

    #[test]
    fn operation_status_add_game_tracks_processed_and_unprocessed() {
        let mut status = OperationStatus::default();
        assert!(status.processed_all_games());
        assert!(status.processed_all_bytes());

        let scan_new = ScanInfo {
            found_files: hash_map! {
                StrictPath::new("/new"): ScannedFile::with_change(100, "h1", ScanChange::New),
            },
            ..Default::default()
        };
        status.add_game(&scan_new, None, true);
        assert_eq!(1, status.total_games);
        assert_eq!(100, status.total_bytes);
        assert_eq!(1, status.processed_games);
        assert_eq!(100, status.processed_bytes);
        assert_eq!(
            ScanChangeCount {
                new: 1,
                different: 0,
                removed: 0,
                same: 0,
            },
            status.changed_games
        );
        assert!(status.processed_all_games());
        assert!(status.processed_all_bytes());

        // Unprocessed game increments totals only, not processed counts or changed_games.
        let scan_skipped = ScanInfo {
            found_files: hash_map! {
                StrictPath::new("/skipped"): ScannedFile::with_change(50, "h2", ScanChange::Different),
            },
            ..Default::default()
        };
        status.add_game(&scan_skipped, None, false);
        assert_eq!(2, status.total_games);
        assert_eq!(150, status.total_bytes);
        assert_eq!(1, status.processed_games);
        assert_eq!(100, status.processed_bytes);
        assert_eq!(
            ScanChangeCount {
                new: 1,
                different: 0,
                removed: 0,
                same: 0,
            },
            status.changed_games
        );
        assert!(!status.processed_all_games());
        assert!(!status.processed_all_bytes());
    }

    #[test]
    fn operation_status_add_game_tracks_all_change_variants_and_partial_bytes() {
        let mut status = OperationStatus::default();

        let failed_path = StrictPath::new("/diff_fail");
        let scan_diff = ScanInfo {
            found_files: hash_map! {
                StrictPath::new("/diff_ok"): ScannedFile::with_change(30, "h1", ScanChange::Different),
                failed_path.clone(): ScannedFile::with_change(20, "h2", ScanChange::Different),
            },
            ..Default::default()
        };
        let partial_backup = BackupInfo {
            failed_files: hash_map! { failed_path: BackupError::Test },
            ..Default::default()
        };
        status.add_game(&scan_diff, Some(&partial_backup), true);
        assert!(status.processed_all_games());
        assert!(!status.processed_all_bytes());
        assert_eq!(50, status.total_bytes);
        assert_eq!(30, status.processed_bytes);

        let scan_same = ScanInfo {
            found_files: hash_map! {
                StrictPath::new("/same"): ScannedFile::with_change(10, "h3", ScanChange::Same),
            },
            ..Default::default()
        };
        status.add_game(&scan_same, None, true);

        let scan_removed = ScanInfo {
            found_files: hash_map! {
                StrictPath::new("/removed"): ScannedFile::with_change(15, "h4", ScanChange::Removed),
            },
            ..Default::default()
        };
        status.add_game(&scan_removed, None, true);

        // Empty ScanInfo has overall_change() == ScanChange::Unknown, which does not increment changed_games.
        status.add_game(&ScanInfo::default(), None, true);

        assert_eq!(4, status.total_games);
        assert_eq!(4, status.processed_games);
        assert!(status.processed_all_games());
        assert_eq!(75, status.total_bytes);
        assert_eq!(40, status.processed_bytes);
        assert!(!status.processed_all_bytes());
        assert_eq!(
            ScanChangeCount {
                new: 0,
                different: 1,
                removed: 1,
                same: 1,
            },
            status.changed_games
        );
    }
}
