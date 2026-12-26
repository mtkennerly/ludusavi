use std::collections::HashMap;

use crate::{
    path::StrictPath,
    resource::config::{ToggledPaths, ToggledRegistry},
    scan::{
        BackupInfo, ScanChange, ScanChangeCount, ScanKind, ScannedFile, ScannedRegistry,
        layout::{Backup, BackupSemantics},
        registry::{self, RegistryItem},
    },
};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScanInfo {
    pub game_name: String,
    /// The key is the actual location on disk.
    /// When `ScannedFile::container` is set, this is the path inside of the container
    /// and should be used in its raw form.
    pub found_files: HashMap<StrictPath, ScannedFile>,
    pub found_registry_keys: HashMap<RegistryItem, ScannedRegistry>,
    /// Only populated by a restoration scan.
    pub available_backups: Vec<Backup>,
    /// Only populated by a restoration scan.
    pub backup: Option<Backup>,
    /// Cheaper version of `!available_backups.is_empty()`, always populated.
    pub has_backups: bool,
    /// Full registry data, if any.
    pub dumped_registry: Option<registry::Hives>,
    /// Last known configuration.
    pub only_constructive_backups: bool,
    /// Source environment metadata for generating cross-platform redirects.
    pub semantics: BackupSemantics,
}

impl ScanInfo {
    pub fn sum_bytes(&self, backup_info: Option<&BackupInfo>) -> u64 {
        if backup_info.is_some_and(|x| x.discarded) {
            return 0;
        }
        let successful_bytes = self
            .found_files
            .values()
            .filter(|x| x.will_take_space())
            .map(|x| x.size)
            .sum::<u64>();
        let failed_bytes = if let Some(backup_info) = &backup_info {
            self.found_files
                .iter()
                .map(|(scan_key, v)| {
                    if backup_info.failed_files.contains_key(scan_key) {
                        v.size
                    } else {
                        0
                    }
                })
                .sum::<u64>()
        } else {
            0
        };
        successful_bytes.saturating_sub(failed_bytes)
    }

    pub fn total_possible_bytes(&self) -> u64 {
        self.found_files.values().map(|x| x.size).sum::<u64>()
    }

    pub fn can_report_game(&self) -> bool {
        self.found_anything()
            && match self.overall_change() {
                ScanChange::New => true,
                ScanChange::Different => true,
                ScanChange::Removed => false,
                ScanChange::Same => true,
                ScanChange::Unknown => true,
            }
    }

    pub fn can_report_game_with_result(&self, result: Option<&BackupInfo>) -> bool {
        // An invalid registry-only backup can fail before any keys are discovered.
        self.can_report_game() || (self.scan_kind().is_restore() && result.is_some_and(|info| info.discarded))
    }

    pub fn found_anything(&self) -> bool {
        !self.found_files.is_empty() || !self.found_registry_keys.is_empty()
    }

    pub fn found_anything_processable(&self) -> bool {
        match self.overall_change() {
            ScanChange::New => true,
            ScanChange::Different => true,
            ScanChange::Removed => false,
            ScanChange::Same => false,
            ScanChange::Unknown => false,
        }
    }

    pub fn update_ignored(&mut self, toggled_paths: &ToggledPaths, toggled_registry: &ToggledRegistry) {
        for (scan_key, v) in self.found_files.iter_mut() {
            v.ignored = toggled_paths.is_ignored(&self.game_name, v.effective(scan_key));
        }
        for (scan_key, v) in self.found_registry_keys.iter_mut() {
            v.ignored = toggled_registry.is_ignored(&self.game_name, scan_key, None);
            for (value_name, value) in &mut v.values {
                value.ignored = toggled_registry.is_ignored(&self.game_name, scan_key, Some(value_name));
            }
        }
    }

    pub fn all_ignored(&self) -> bool {
        if !self.found_anything() {
            return false;
        }
        self.found_files.values().all(|x| x.ignored)
            && self
                .found_registry_keys
                .values()
                .all(|x| x.ignored && x.values.values().all(|y| y.ignored))
    }

    pub fn any_ignored(&self) -> bool {
        self.found_files.values().any(|x| x.ignored)
            || self
                .found_registry_keys
                .values()
                .any(|x| x.ignored || x.values.values().any(|y| y.ignored))
    }

    fn all_inert(&self) -> bool {
        self.found_anything()
            && self.found_files.values().all(|x| x.change().is_inert())
            && self.found_registry_keys.values().all(|x| {
                x.change(self.scan_kind()).is_inert()
                    && x.values.values().all(|y| y.change(self.scan_kind()).is_inert())
            })
    }

    /// Total removal means that this game no longer has any saves on the system.
    fn is_total_removal(&self) -> bool {
        // We check the saves' un-normalized `change` because
        // extant ignored saves shouldn't count toward total removal.
        self.found_anything()
            && self.found_files.values().all(|x| x.change == ScanChange::Removed)
            && self
                .found_registry_keys
                .values()
                .all(|x| x.change == ScanChange::Removed && x.values.values().all(|y| y.change == ScanChange::Removed))
    }

    pub fn found_constructive(&self) -> bool {
        let relevant = |change: ScanChange, ignored: bool| match change.normalize(ignored, self.scan_kind()) {
            ScanChange::New => true,
            ScanChange::Different => true,
            ScanChange::Removed => false,
            ScanChange::Same => false,
            ScanChange::Unknown => false,
        };

        self.found_files.values().any(|x| relevant(x.change, x.ignored))
            || self
                .found_registry_keys
                .values()
                .any(|x| relevant(x.change, x.ignored) || x.values.values().any(|y| relevant(y.change, y.ignored)))
    }

    pub fn total_items(&self) -> usize {
        self.found_files.len()
            + self
                .found_registry_keys
                .values()
                .map(|x| 1 + x.values.len())
                .sum::<usize>()
    }

    pub fn enabled_items(&self) -> usize {
        self.found_files.values().filter(|x| !x.ignored).count()
            + self
                .found_registry_keys
                .values()
                .map(|x| if x.ignored { 0 } else { 1 } + x.values.values().filter(|y| !y.ignored).count())
                .sum::<usize>()
    }

    pub fn scan_kind(&self) -> ScanKind {
        if self.backup.is_some() {
            ScanKind::Restore
        } else {
            ScanKind::Backup
        }
    }

    fn is_brand_new(&self) -> bool {
        // We check the saves' un-normalized `change` because
        // ignored saves should still count toward being brand new.
        self.found_anything()
            && self.found_files.values().all(|x| x.change == ScanChange::New)
            && self
                .found_registry_keys
                .values()
                .all(|x| x.change == ScanChange::New && x.values.values().all(|y| y.change == ScanChange::New))
    }

    pub fn count_changes(&self) -> ScanChangeCount {
        let mut count = ScanChangeCount::new();
        let all_ignored = self.all_ignored();

        for entry in self.found_files.values() {
            if all_ignored {
                count.add(ScanChange::Same);
            } else {
                count.add(entry.change());
            }
        }
        for (scan_key, entry) in &self.found_registry_keys {
            if all_ignored {
                count.add(ScanChange::Same);
            } else {
                let change = entry.change(self.scan_kind());
                if change == ScanChange::Removed && self.found_registry_keys.keys().any(|x| scan_key.is_prefix_of(x)) {
                    // There's a child key, so we won't be removing this parent key,
                    // even if we do remove some of its values.
                    count.add(ScanChange::Same);
                } else {
                    count.add(change);
                }
            }

            for entry in entry.values.values() {
                if all_ignored {
                    count.add(ScanChange::Same);
                } else {
                    count.add(entry.change(self.scan_kind()));
                }
            }
        }

        count
    }

    pub fn overall_change(&self) -> ScanChange {
        if self.is_total_removal() {
            ScanChange::Removed
        } else if self.is_brand_new() {
            if self.all_ignored() {
                ScanChange::Same
            } else if self.has_backups {
                // This can happen when all of the paths are affected by a new redirect.
                ScanChange::Different
            } else {
                ScanChange::New
            }
        } else if self.all_inert() {
            ScanChange::Same
        } else {
            self.count_changes()
                .overall(self.scan_kind().is_backup() && self.only_constructive_backups)
        }
    }

    pub fn needs_cloud_sync(&self, backup_info: &BackupInfo) -> bool {
        if backup_info.discarded {
            return false;
        }
        let changed = match self.overall_change() {
            ScanChange::New => true,
            ScanChange::Different => true,
            ScanChange::Removed => false,
            ScanChange::Same => false,
            ScanChange::Unknown => false,
        };
        changed && self.any_succeeded(backup_info)
    }

    fn any_succeeded(&self, backup_info: &BackupInfo) -> bool {
        self.found_files
            .iter()
            .any(|(k, v)| !v.ignored && !backup_info.failed_files.contains_key(k))
            || self
                .found_registry_keys
                .iter()
                .any(|(k, v)| !v.all_ignored() && !backup_info.failed_registry.contains_key(k))
    }

    /// This is meant to be used for the GUI after a backup/restore,
    /// so we don't show the previous change state anymore.
    pub fn clear_processed_changes(&mut self, backup_info: &BackupInfo, scan_kind: ScanKind) {
        if backup_info.discarded {
            return;
        }
        let resolve = |old: ScanChange, ignored: bool| match (scan_kind, ignored) {
            (ScanKind::Backup, true) => ScanChange::New,
            (ScanKind::Backup, false) => ScanChange::Same,
            (ScanKind::Restore, true) => old,
            (ScanKind::Restore, false) => ScanChange::Same,
        };

        self.found_files = self
            .found_files
            .clone()
            .into_iter()
            .filter(|(_, v)| v.change != ScanChange::Removed)
            .map(|(scan_key, mut v)| {
                if !backup_info.failed_files.contains_key(&scan_key) {
                    v.change = resolve(v.change, v.ignored);
                }
                (scan_key, v)
            })
            .collect();

        self.found_registry_keys = self
            .found_registry_keys
            .clone()
            .into_iter()
            .filter(|(_, v)| v.change != ScanChange::Removed)
            .map(|(scan_key, mut v)| {
                if !backup_info.failed_registry.contains_key(&scan_key) {
                    v.change = resolve(v.change, v.ignored);

                    for item in v.values.values_mut() {
                        item.change = resolve(item.change, item.ignored);
                    }
                }
                (scan_key, v)
            })
            .collect();
    }

    /// Is the backup newer than the current live data?
    pub fn is_downgraded_backup(&self, backup: chrono::DateTime<chrono::Utc>) -> bool {
        if self.overall_change() == ScanChange::Same {
            return false;
        }

        if self.backup.is_some() {
            // It's a restore.
            return false;
        }

        if self.found_files.is_empty() {
            return false;
        }

        self.found_files.keys().all(|scan_key| {
            let Ok(live) = scan_key.get_mtime() else {
                return true;
            };
            let live = chrono::DateTime::<chrono::Utc>::from(live);
            live < backup
        })
    }

    /// Is the backup older than the current live data?
    pub fn is_downgraded_restore(&self) -> bool {
        if self.overall_change() == ScanChange::Same {
            return false;
        }

        let Some(backup) = self.backup.as_ref().map(|x| *x.when()) else {
            return false;
        };

        self.found_files.iter().any(|(scan_key, file)| {
            let Ok(live) = file.effective(scan_key).get_mtime() else {
                return false;
            };
            let live = chrono::DateTime::<chrono::Utc>::from(live);
            live > backup
        })
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use velcro::{btree_map, hash_map};

    use crate::{path::StrictPath, scan::ScannedRegistryValue};

    use super::*;

    #[test]
    fn game_is_brand_new() {
        let scan = ScanInfo {
            found_files: hash_map! {
                "a".into(): ScannedFile::default().change_as(ScanChange::New),
                "b".into(): ScannedFile::default().change_as(ScanChange::New),
            },
            ..Default::default()
        };
        assert_eq!(ScanChange::New, scan.overall_change());

        let scan = ScanInfo {
            found_files: hash_map! {
                "a".into(): ScannedFile::default().change_as(ScanChange::New),
                "b".into(): ScannedFile::default().change_as(ScanChange::New).ignored(),
            },
            ..Default::default()
        };
        assert_eq!(ScanChange::New, scan.overall_change());
    }

    #[test]
    fn game_is_total_removal() {
        let scan = ScanInfo {
            found_files: hash_map! {
                "a".into(): ScannedFile::default().change_as(ScanChange::Removed),
                "b".into(): ScannedFile::default().change_as(ScanChange::Removed),
            },
            ..Default::default()
        };
        assert_eq!(ScanChange::Removed, scan.overall_change());
        assert!(scan.all_inert());

        let scan = ScanInfo {
            found_files: hash_map! {
                "a".into(): ScannedFile::default().change_as(ScanChange::Removed),
                "b".into(): ScannedFile::default().change_as(ScanChange::Removed).ignored(),
            },
            ..Default::default()
        };
        assert_eq!(ScanChange::Removed, scan.overall_change());
        assert!(scan.all_inert());

        // Ignored non-removed files don't count toward total removal.
        let scan = ScanInfo {
            found_files: hash_map! {
                "a".into(): ScannedFile::default().change_as(ScanChange::Removed),
                "b".into(): ScannedFile::default().change_as(ScanChange::Same).ignored(),
            },
            ..Default::default()
        };
        assert_eq!(ScanChange::Same, scan.overall_change());
        assert!(scan.all_inert());
    }

    #[test]
    fn count_changes_when_all_files_ignored() {
        let scan = ScanInfo {
            found_files: hash_map! {
                "a".into(): ScannedFile {
                    ignored: true,
                    change: ScanChange::Different,
                    ..Default::default()
                },
                "b".into(): ScannedFile {
                    ignored: true,
                    change: ScanChange::Same,
                    ..Default::default()
                },
            },
            ..Default::default()
        };

        assert_eq!(
            ScanChangeCount {
                new: 0,
                different: 0,
                removed: 0,
                same: 2
            },
            scan.count_changes(),
        );
    }

    #[test]
    fn overall_change_when_game_is_different_with_removed_file() {
        let scan = ScanInfo {
            found_files: hash_map! {
                "removed".into(): ScannedFile::default().change_as(ScanChange::Removed),
                "same".into(): ScannedFile::default().change_as(ScanChange::Same),
            },
            ..Default::default()
        };

        assert_eq!(ScanChange::Different, scan.overall_change());
    }

    #[test]
    fn overall_change_when_game_is_different_but_inert() {
        let scan = ScanInfo {
            found_files: hash_map! {
                "removed".into(): ScannedFile::default().change_as(ScanChange::Removed),
                "same".into(): ScannedFile::default().change_as(ScanChange::Different).ignored(),
            },
            ..Default::default()
        };

        assert_eq!(ScanChange::Same, scan.overall_change());
    }

    #[test]
    fn overall_change_when_game_is_fully_redirected() {
        let scan = ScanInfo {
            found_files: hash_map! {
                "/new".into(): ScannedFile {
                    redirected: Some(StrictPath::new("/old")),
                    change: ScanChange::New,
                    ..Default::default()
                },
            },
            has_backups: false,
            ..Default::default()
        };

        assert_eq!(ScanChange::New, scan.overall_change());

        let scan = ScanInfo {
            found_files: hash_map! {
                "/new".into(): ScannedFile {
                    redirected: Some(StrictPath::new("/old")),
                    change: ScanChange::New,
                    ..Default::default()
                },
            },
            has_backups: true,
            ..Default::default()
        };

        assert_eq!(ScanChange::Different, scan.overall_change());
    }

    #[test]
    fn count_changes_when_all_registry_keys_ignored() {
        let scan = ScanInfo {
            found_registry_keys: hash_map! {
                "a".into(): ScannedRegistry {
                    ignored: true,
                    change: ScanChange::Different,
                    values: Default::default(),
                },
                "b".into(): ScannedRegistry {
                    ignored: true,
                    change: ScanChange::Same,
                    values: Default::default(),
                },
            },
            ..Default::default()
        };

        assert_eq!(
            ScanChangeCount {
                new: 0,
                different: 0,
                removed: 0,
                same: 2
            },
            scan.count_changes(),
        );
    }

    #[test]
    fn count_changes_when_all_registry_values_ignored() {
        let scan = ScanInfo {
            found_registry_keys: hash_map! {
                "k".into(): ScannedRegistry {
                    change: ScanChange::Same,
                    ignored: true,
                    values: btree_map! {
                        "a".to_string(): ScannedRegistryValue { ignored: true, change: ScanChange::Different },
                        "b".to_string(): ScannedRegistryValue { ignored: true, change: ScanChange::Same },
                    },
                },
            },
            ..Default::default()
        };

        assert_eq!(
            ScanChangeCount {
                new: 0,
                different: 0,
                removed: 0,
                same: 3
            },
            scan.count_changes(),
        );
    }

    #[test]
    fn count_changes_when_registry_key_ignored_but_value_is_not() {
        let scan = ScanInfo {
            found_registry_keys: hash_map! {
                "k".into(): ScannedRegistry {
                    change: ScanChange::Same,
                    ignored: true,
                    values: btree_map! {
                        "a".to_string(): ScannedRegistryValue { ignored: false, change: ScanChange::Same },
                    },
                },
            },
            ..Default::default()
        };

        assert_eq!(
            ScanChangeCount {
                new: 0,
                different: 0,
                removed: 0,
                same: 2,
            },
            scan.count_changes(),
        );
    }

    #[test]
    fn registry_key_ignored_but_child_key_is_not() {
        let scan = ScanInfo {
            found_registry_keys: hash_map! {
                "HKEY_CURRENT_USER/foo".into(): ScannedRegistry {
                    change: ScanChange::Same,
                    ignored: true,
                    values: Default::default(),
                },
                "HKEY_CURRENT_USER/foo/bar".into(): ScannedRegistry {
                    change: ScanChange::Same,
                    ignored: false,
                    values: Default::default(),
                },
            },
            ..Default::default()
        };

        assert_eq!(
            ScanChangeCount {
                new: 0,
                different: 0,
                removed: 0,
                same: 2,
            },
            scan.count_changes(),
        );
        assert_eq!(ScanChange::Same, scan.overall_change());
    }

    #[test]
    fn registry_key_ignored_but_sibling_key_is_not() {
        let scan = ScanInfo {
            found_registry_keys: hash_map! {
                "HKEY_CURRENT_USER/foo".into(): ScannedRegistry {
                    change: ScanChange::Same,
                    ignored: true,
                    values: Default::default(),
                },
                "HKEY_CURRENT_USER/bar".into(): ScannedRegistry {
                    change: ScanChange::Same,
                    ignored: false,
                    values: Default::default(),
                },
            },
            ..Default::default()
        };

        assert_eq!(
            ScanChangeCount {
                new: 0,
                different: 0,
                removed: 1,
                same: 1,
            },
            scan.count_changes(),
        );
        assert_eq!(ScanChange::Different, scan.overall_change());
    }

    #[test]
    fn no_can_report_game_when_total_removal() {
        let scan = ScanInfo {
            found_files: hash_map! {
                "a".into(): ScannedFile {
                    ignored: false,
                    change: ScanChange::Removed,
                    ..Default::default()
                },
            },
            ..Default::default()
        };

        assert_eq!(
            ScanChangeCount {
                new: 0,
                different: 0,
                removed: 1,
                same: 0,
            },
            scan.count_changes(),
        );
        assert_eq!(ScanChange::Removed, scan.overall_change());
        assert!(!scan.can_report_game());
    }

    #[test]
    fn can_report_game_when_inert_but_not_total_removal() {
        let scan = ScanInfo {
            found_files: hash_map! {
                "a".into(): ScannedFile {
                    ignored: false,
                    change: ScanChange::Removed,
                    ..Default::default()
                },
                "b".into(): ScannedFile {
                    ignored: true,
                    change: ScanChange::Same,
                    ..Default::default()
                },
            },
            ..Default::default()
        };

        assert_eq!(
            ScanChangeCount {
                new: 0,
                different: 0,
                removed: 2,
                same: 0,
            },
            scan.count_changes(),
        );
        assert_eq!(ScanChange::Same, scan.overall_change());
        assert!(scan.can_report_game());
    }

    #[test]
    fn needs_cloud_sync_skips_total_failure() {
        use crate::scan::BackupError;

        let file1 = StrictPath::new("a");
        let file2 = StrictPath::new("b");
        let scan = ScanInfo {
            found_files: hash_map! {
                file1.clone(): ScannedFile::with_change(1, "h1", ScanChange::New),
                file2.clone(): ScannedFile::with_change(1, "h2", ScanChange::New),
            },
            ..Default::default()
        };

        assert!(scan.needs_cloud_sync(&BackupInfo::default()));

        let partial_failure = BackupInfo {
            failed_files: hash_map! { file1.clone(): BackupError::Test },
            ..Default::default()
        };
        assert!(scan.needs_cloud_sync(&partial_failure));

        let discarded_failure = BackupInfo {
            failed_files: hash_map! { file1.clone(): BackupError::Test },
            discarded: true,
            ..Default::default()
        };
        assert!(!scan.needs_cloud_sync(&discarded_failure));
        assert_eq!(0, scan.sum_bytes(Some(&discarded_failure)));

        let mut scan_copy = scan.clone();
        scan_copy.clear_processed_changes(&discarded_failure, ScanKind::Backup);
        assert_eq!(ScanChange::New, scan_copy.found_files[&file2].change);

        let total_failure = BackupInfo::total_failure(&scan, BackupError::Test);
        assert!(!scan.needs_cloud_sync(&total_failure));

        let unchanged = ScanInfo {
            found_files: hash_map! {
                file1: ScannedFile::with_change(1, "h1", ScanChange::Same),
            },
            ..Default::default()
        };
        assert!(!unchanged.needs_cloud_sync(&BackupInfo::default()));

        // A registry key marked ignored with an enabled value still needs cloud sync on success.
        let reg_key = RegistryItem::from("HKEY_CURRENT_USER/Software/Game");
        let reg_values_only = ScanInfo {
            found_registry_keys: hash_map! {
                reg_key.clone(): ScannedRegistry::new()
                    .change_as(ScanChange::Same)
                    .ignored()
                    .with_value("slot", ScanChange::New, false),
            },
            ..Default::default()
        };
        assert!(reg_values_only.needs_cloud_sync(&BackupInfo::default()));
        assert!(!reg_values_only.needs_cloud_sync(&BackupInfo::total_failure(&reg_values_only, BackupError::Test)));
    }

    #[test]
    fn clear_processed_changes_for_backup() {
        use crate::scan::BackupError;

        let f_new = StrictPath::new("/new");
        let f_diff = StrictPath::new("/diff");
        let f_ignored = StrictPath::new("/ignored");
        let f_removed = StrictPath::new("/removed");
        let f_failed = StrictPath::new("/failed");

        let r_ok = RegistryItem::from("HKEY_CURRENT_USER/Software/Ok");
        let r_ignored = RegistryItem::from("HKEY_CURRENT_USER/Software/Ignored");
        let r_removed = RegistryItem::from("HKEY_CURRENT_USER/Software/Removed");
        let r_failed = RegistryItem::from("HKEY_CURRENT_USER/Software/Failed");

        let mut scan = ScanInfo {
            found_files: hash_map! {
                f_new.clone(): ScannedFile::with_change(1, "h1", ScanChange::New),
                f_diff.clone(): ScannedFile::with_change(1, "h2", ScanChange::Different),
                f_ignored.clone(): ScannedFile::with_change(1, "h3", ScanChange::Same).ignored(),
                f_removed.clone(): ScannedFile::with_change(0, "", ScanChange::Removed),
                f_failed.clone(): ScannedFile::with_change(1, "h5", ScanChange::Different),
            },
            found_registry_keys: hash_map! {
                r_ok.clone(): ScannedRegistry {
                    ignored: false,
                    change: ScanChange::Different,
                    values: btree_map! {
                        "v_ok".to_string(): ScannedRegistryValue { ignored: false, change: ScanChange::New },
                        "v_ignored".to_string(): ScannedRegistryValue { ignored: true, change: ScanChange::Same },
                        "v_removed".to_string(): ScannedRegistryValue { ignored: false, change: ScanChange::Removed },
                    },
                },
                r_ignored.clone(): ScannedRegistry {
                    ignored: true,
                    change: ScanChange::Same,
                    values: btree_map! {
                        "v_child".to_string(): ScannedRegistryValue { ignored: true, change: ScanChange::Different },
                    },
                },
                r_removed.clone(): ScannedRegistry {
                    ignored: false,
                    change: ScanChange::Removed,
                    values: Default::default(),
                },
                r_failed.clone(): ScannedRegistry {
                    ignored: false,
                    change: ScanChange::Different,
                    values: btree_map! {
                        "v_failed".to_string(): ScannedRegistryValue { ignored: false, change: ScanChange::New },
                    },
                },
            },
            ..Default::default()
        };

        let backup_info = BackupInfo {
            failed_files: hash_map! { f_failed.clone(): BackupError::Test },
            failed_registry: hash_map! { r_failed.clone(): BackupError::Test },
            discarded: false,
        };

        scan.clear_processed_changes(&backup_info, ScanKind::Backup);

        assert_eq!(ScanChange::Same, scan.found_files[&f_new].change);
        assert_eq!(ScanChange::Same, scan.found_files[&f_diff].change);
        assert_eq!(ScanChange::New, scan.found_files[&f_ignored].change);
        assert!(!scan.found_files.contains_key(&f_removed));
        assert_eq!(ScanChange::Different, scan.found_files[&f_failed].change);

        assert_eq!(ScanChange::Same, scan.found_registry_keys[&r_ok].change);
        assert_eq!(ScanChange::Same, scan.found_registry_keys[&r_ok].values["v_ok"].change);
        assert_eq!(
            ScanChange::New,
            scan.found_registry_keys[&r_ok].values["v_ignored"].change
        );
        assert_eq!(
            ScanChange::Same,
            scan.found_registry_keys[&r_ok].values["v_removed"].change
        );
        assert_eq!(ScanChange::New, scan.found_registry_keys[&r_ignored].change);
        assert_eq!(
            ScanChange::New,
            scan.found_registry_keys[&r_ignored].values["v_child"].change
        );
        assert!(!scan.found_registry_keys.contains_key(&r_removed));
        assert_eq!(ScanChange::Different, scan.found_registry_keys[&r_failed].change);
        assert_eq!(
            ScanChange::New,
            scan.found_registry_keys[&r_failed].values["v_failed"].change
        );
    }

    #[test]
    fn clear_processed_changes_for_restore() {
        use crate::scan::BackupError;

        let f_ok = StrictPath::new("/ok");
        let f_ignored_diff = StrictPath::new("/ignored_diff");
        let f_ignored_new = StrictPath::new("/ignored_new");
        let f_removed = StrictPath::new("/removed");
        let f_failed = StrictPath::new("/failed");

        let r_ok = RegistryItem::from("HKEY_CURRENT_USER/Software/Ok");
        let r_ignored = RegistryItem::from("HKEY_CURRENT_USER/Software/Ignored");
        let r_removed = RegistryItem::from("HKEY_CURRENT_USER/Software/Removed");
        let r_failed = RegistryItem::from("HKEY_CURRENT_USER/Software/Failed");

        let mut scan = ScanInfo {
            found_files: hash_map! {
                f_ok.clone(): ScannedFile::with_change(1, "h1", ScanChange::Different),
                f_ignored_diff.clone(): ScannedFile::with_change(1, "h2", ScanChange::Different).ignored(),
                f_ignored_new.clone(): ScannedFile::with_change(1, "h3", ScanChange::New).ignored(),
                f_removed.clone(): ScannedFile::with_change(0, "", ScanChange::Removed),
                f_failed.clone(): ScannedFile::with_change(1, "h5", ScanChange::New),
            },
            found_registry_keys: hash_map! {
                r_ok.clone(): ScannedRegistry {
                    ignored: false,
                    change: ScanChange::New,
                    values: btree_map! {
                        "v_ok".to_string(): ScannedRegistryValue { ignored: false, change: ScanChange::Different },
                        "v_ignored".to_string(): ScannedRegistryValue { ignored: true, change: ScanChange::Different },
                    },
                },
                r_ignored.clone(): ScannedRegistry {
                    ignored: true,
                    change: ScanChange::Different,
                    values: Default::default(),
                },
                r_removed.clone(): ScannedRegistry {
                    ignored: false,
                    change: ScanChange::Removed,
                    values: Default::default(),
                },
                r_failed.clone(): ScannedRegistry {
                    ignored: false,
                    change: ScanChange::Different,
                    values: btree_map! {
                        "v_failed".to_string(): ScannedRegistryValue { ignored: false, change: ScanChange::New },
                    },
                },
            },
            ..Default::default()
        };

        let backup_info = BackupInfo {
            failed_files: hash_map! { f_failed.clone(): BackupError::Test },
            failed_registry: hash_map! { r_failed.clone(): BackupError::Test },
            discarded: false,
        };

        scan.clear_processed_changes(&backup_info, ScanKind::Restore);

        assert_eq!(ScanChange::Same, scan.found_files[&f_ok].change);
        assert_eq!(ScanChange::Different, scan.found_files[&f_ignored_diff].change);
        assert_eq!(ScanChange::New, scan.found_files[&f_ignored_new].change);
        assert!(!scan.found_files.contains_key(&f_removed));
        assert_eq!(ScanChange::New, scan.found_files[&f_failed].change);

        assert_eq!(ScanChange::Same, scan.found_registry_keys[&r_ok].change);
        assert_eq!(ScanChange::Same, scan.found_registry_keys[&r_ok].values["v_ok"].change);
        assert_eq!(
            ScanChange::Different,
            scan.found_registry_keys[&r_ok].values["v_ignored"].change
        );
        assert_eq!(ScanChange::Different, scan.found_registry_keys[&r_ignored].change);
        assert!(!scan.found_registry_keys.contains_key(&r_removed));
        assert_eq!(ScanChange::Different, scan.found_registry_keys[&r_failed].change);
        assert_eq!(
            ScanChange::New,
            scan.found_registry_keys[&r_failed].values["v_failed"].change
        );
    }

    #[test]
    fn is_downgraded_backup_checks_mtimes_and_redirects() {
        use crate::scan::layout::FullBackup;

        let tmp = tempfile::tempdir().unwrap();
        let older = StrictPath::from(tmp.path().join("older.sav"));
        let newer = StrictPath::from(tmp.path().join("newer.sav"));
        let missing = StrictPath::from(tmp.path().join("missing.sav"));

        older.write_with_content("old").unwrap();
        newer.write_with_content("new").unwrap();

        let t_old = chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        let t_mid = chrono::DateTime::from_timestamp(1_700_001_000, 0).unwrap();
        let t_new = chrono::DateTime::from_timestamp(1_700_002_000, 0).unwrap();
        older.set_mtime(t_old.into()).unwrap();
        newer.set_mtime(t_new.into()).unwrap();

        // All live files older than backup -> downgraded.
        let scan_older = ScanInfo {
            found_files: hash_map! {
                older.clone(): ScannedFile::with_change(3, "h1", ScanChange::Different),
            },
            ..Default::default()
        };
        assert!(scan_older.is_downgraded_backup(t_mid));

        // Any live file newer than backup -> not downgraded.
        let scan_mixed = ScanInfo {
            found_files: hash_map! {
                older.clone(): ScannedFile::with_change(3, "h1", ScanChange::Different),
                newer.clone(): ScannedFile::with_change(3, "h2", ScanChange::Different),
            },
            ..Default::default()
        };
        assert!(!scan_mixed.is_downgraded_backup(t_mid));

        // Unchanged scan (overall Same) -> not downgraded.
        let scan_same = ScanInfo {
            found_files: hash_map! {
                older.clone(): ScannedFile::with_change(3, "h1", ScanChange::Same),
            },
            ..Default::default()
        };
        assert!(!scan_same.is_downgraded_backup(t_mid));

        // Restore scan (backup is Some) -> not a downgraded backup.
        let scan_restore = ScanInfo {
            found_files: hash_map! {
                older.clone(): ScannedFile::with_change(3, "h1", ScanChange::Different),
            },
            backup: Some(Backup::Full(FullBackup {
                when: t_mid,
                ..Default::default()
            })),
            ..Default::default()
        };
        assert!(!scan_restore.is_downgraded_backup(t_mid));

        // Missing file treats unreadable mtime as older -> downgraded.
        let scan_missing = ScanInfo {
            found_files: hash_map! {
                older.clone(): ScannedFile::with_change(3, "h1", ScanChange::Different),
                missing.clone(): ScannedFile::with_change(0, "", ScanChange::Different),
            },
            ..Default::default()
        };
        assert!(scan_missing.is_downgraded_backup(t_mid));

        // Backup redirects point to virtual backup target paths, so mtime must come from the live `scan_key`.
        let scan_redirected_newer_live = ScanInfo {
            found_files: hash_map! {
                newer.clone(): ScannedFile {
                    change: ScanChange::Different,
                    redirected: Some(missing),
                    ..Default::default()
                },
            },
            ..Default::default()
        };
        assert!(!scan_redirected_newer_live.is_downgraded_backup(t_mid));

        let scan_redirected_older_live = ScanInfo {
            found_files: hash_map! {
                older: ScannedFile {
                    change: ScanChange::Different,
                    redirected: Some(newer),
                    ..Default::default()
                },
            },
            ..Default::default()
        };
        assert!(scan_redirected_older_live.is_downgraded_backup(t_mid));

        // Registry-only backup (no files) is never treated as a downgraded file backup.
        let scan_registry_only = ScanInfo {
            found_registry_keys: hash_map! {
                RegistryItem::from("HKEY_CURRENT_USER/Software/Game"): ScannedRegistry::new()
                    .change_as(ScanChange::Different),
            },
            ..Default::default()
        };
        assert!(!scan_registry_only.is_downgraded_backup(t_mid));
    }

    #[test]
    fn is_downgraded_restore_checks_mtimes_and_redirects() {
        use crate::scan::layout::FullBackup;

        let tmp = tempfile::tempdir().unwrap();
        let older = StrictPath::from(tmp.path().join("older.sav"));
        let newer = StrictPath::from(tmp.path().join("newer.sav"));
        let missing = StrictPath::from(tmp.path().join("missing.sav"));
        let backup_key = StrictPath::from(tmp.path().join("backup.sav"));

        older.write_with_content("old").unwrap();
        newer.write_with_content("new").unwrap();

        let t_old = chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        let t_mid = chrono::DateTime::from_timestamp(1_700_001_000, 0).unwrap();
        let t_new = chrono::DateTime::from_timestamp(1_700_002_000, 0).unwrap();
        older.set_mtime(t_old.into()).unwrap();
        newer.set_mtime(t_new.into()).unwrap();

        let backup = Backup::Full(FullBackup {
            when: t_mid,
            ..Default::default()
        });

        // Without backup metadata (backup scan) -> false.
        let no_backup = ScanInfo {
            found_files: hash_map! {
                newer.clone(): ScannedFile::with_change(3, "h1", ScanChange::Different),
            },
            backup: None,
            ..Default::default()
        };
        assert!(!no_backup.is_downgraded_restore());

        // Overall Same -> false even if live file is newer.
        let scan_same = ScanInfo {
            found_files: hash_map! {
                backup_key.clone(): ScannedFile {
                    original_path: Some(newer.clone()),
                    change: ScanChange::Same,
                    ..Default::default()
                },
            },
            backup: Some(backup.clone()),
            ..Default::default()
        };
        assert!(!scan_same.is_downgraded_restore());

        // Only older live file -> not downgraded.
        let scan_older = ScanInfo {
            found_files: hash_map! {
                backup_key.clone(): ScannedFile {
                    original_path: Some(older.clone()),
                    change: ScanChange::Different,
                    ..Default::default()
                },
            },
            backup: Some(backup.clone()),
            ..Default::default()
        };
        assert!(!scan_older.is_downgraded_restore());

        // Any live file newer than backup -> downgraded.
        let scan_mixed = ScanInfo {
            found_files: hash_map! {
                StrictPath::new("/b1"): ScannedFile {
                    original_path: Some(older.clone()),
                    change: ScanChange::Different,
                    ..Default::default()
                },
                StrictPath::new("/b2"): ScannedFile {
                    original_path: Some(newer.clone()),
                    change: ScanChange::Different,
                    ..Default::default()
                },
            },
            backup: Some(backup.clone()),
            ..Default::default()
        };
        assert!(scan_mixed.is_downgraded_restore());

        // Missing live file -> cannot be newer -> false.
        let scan_missing = ScanInfo {
            found_files: hash_map! {
                backup_key.clone(): ScannedFile {
                    original_path: Some(missing),
                    change: ScanChange::New,
                    ..Default::default()
                },
            },
            backup: Some(backup.clone()),
            ..Default::default()
        };
        assert!(!scan_missing.is_downgraded_restore());

        // Redirected path takes precedence over original_path.
        let scan_redirected_newer = ScanInfo {
            found_files: hash_map! {
                backup_key.clone(): ScannedFile {
                    original_path: Some(older.clone()),
                    redirected: Some(newer.clone()),
                    change: ScanChange::Different,
                    ..Default::default()
                },
            },
            backup: Some(backup.clone()),
            ..Default::default()
        };
        assert!(scan_redirected_newer.is_downgraded_restore());

        let scan_redirected_older = ScanInfo {
            found_files: hash_map! {
                backup_key: ScannedFile {
                    original_path: Some(newer),
                    redirected: Some(older),
                    change: ScanChange::Different,
                    ..Default::default()
                },
            },
            backup: Some(backup),
            ..Default::default()
        };
        assert!(!scan_redirected_older.is_downgraded_restore());
    }

    #[test]
    fn update_ignored_uses_effective_paths_and_registry_values() {
        use crate::resource::config::ToggledRegistryEntry;

        let tmp = tempfile::tempdir().unwrap();
        let root = StrictPath::from(tmp.path());
        let f_direct = root.joined("a");
        let f_reset = root.joined("b");
        let f_redirected_ignored = root.joined("live_redirected");
        let f_redirected_active = root.joined("toggled_raw");
        let f_redirected_off = root.joined("redirected_off");
        let f_redirected_on = root.joined("redirected_on");
        let r_all_off = RegistryItem::from("HKEY_CURRENT_USER/Software/AllOff");
        let r_partial = RegistryItem::from("HKEY_CURRENT_USER/Software/Partial");

        let mut scan = ScanInfo {
            game_name: "game".to_string(),
            found_files: hash_map! {
                f_direct.clone(): ScannedFile::new(1, "h1"),
                f_reset.clone(): ScannedFile::new(1, "h2").ignored(),
                f_redirected_ignored.clone(): ScannedFile {
                    redirected: Some(f_redirected_off.clone()),
                    ..Default::default()
                },
                f_redirected_active.clone(): ScannedFile {
                    redirected: Some(f_redirected_on),
                    ignored: true,
                    ..Default::default()
                },
            },
            found_registry_keys: hash_map! {
                r_all_off.clone(): ScannedRegistry {
                    ignored: false,
                    change: ScanChange::New,
                    values: btree_map! {
                        "v1".to_string(): ScannedRegistryValue { ignored: false, change: ScanChange::New },
                    },
                },
                r_partial.clone(): ScannedRegistry {
                    ignored: true,
                    change: ScanChange::New,
                    values: btree_map! {
                        "v_off".to_string(): ScannedRegistryValue { ignored: false, change: ScanChange::New },
                        "v_on".to_string(): ScannedRegistryValue { ignored: true, change: ScanChange::New },
                    },
                },
            },
            ..Default::default()
        };

        let toggled_paths = ToggledPaths::new(btree_map! {
            "game".to_string(): btree_map! {
                f_direct.clone(): false,
                f_redirected_off: false,
                f_redirected_active.clone(): false,
            },
        });
        let toggled_registry = ToggledRegistry::new(btree_map! {
            "game".to_string(): btree_map! {
                r_all_off.clone(): ToggledRegistryEntry::Key(false),
                r_partial.clone(): ToggledRegistryEntry::Complex {
                    key: None,
                    values: btree_map! {
                        "v_off".to_string(): false,
                    },
                },
            },
        });

        scan.update_ignored(&toggled_paths, &toggled_registry);

        assert!(scan.found_files[&f_direct].ignored);
        assert!(!scan.found_files[&f_reset].ignored);
        assert!(scan.found_files[&f_redirected_ignored].ignored);
        assert!(!scan.found_files[&f_redirected_active].ignored);

        assert!(scan.found_registry_keys[&r_all_off].ignored);
        assert!(scan.found_registry_keys[&r_all_off].values["v1"].ignored);
        assert!(!scan.found_registry_keys[&r_partial].ignored);
        assert!(scan.found_registry_keys[&r_partial].values["v_off"].ignored);
        assert!(!scan.found_registry_keys[&r_partial].values["v_on"].ignored);
    }

    #[test]
    fn found_constructive_checks_files_and_registry() {
        assert!(!ScanInfo::default().found_constructive());

        // Non-constructive file changes only.
        let non_constructive = ScanInfo {
            found_files: hash_map! {
                "same".into(): ScannedFile::default().change_as(ScanChange::Same),
                "removed".into(): ScannedFile::default().change_as(ScanChange::Removed),
                "unknown".into(): ScannedFile::default().change_as(ScanChange::Unknown),
                "ignored_new".into(): ScannedFile::default().change_as(ScanChange::New).ignored(),
                "ignored_diff".into(): ScannedFile::default().change_as(ScanChange::Different).ignored(),
            },
            ..Default::default()
        };
        assert!(!non_constructive.found_constructive());

        // Active New file is constructive.
        let new_file = ScanInfo {
            found_files: hash_map! {
                "new".into(): ScannedFile::default().change_as(ScanChange::New),
            },
            ..Default::default()
        };
        assert!(new_file.found_constructive());

        // Active Different file is constructive.
        let diff_file = ScanInfo {
            found_files: hash_map! {
                "diff".into(): ScannedFile::default().change_as(ScanChange::Different),
            },
            ..Default::default()
        };
        assert!(diff_file.found_constructive());

        // Registry key with Same and a constructive nested value.
        let reg_value_constructive = ScanInfo {
            found_registry_keys: hash_map! {
                "HKEY_CURRENT_USER/k".into(): ScannedRegistry {
                    ignored: false,
                    change: ScanChange::Same,
                    values: btree_map! {
                        "v".to_string(): ScannedRegistryValue { ignored: false, change: ScanChange::Different },
                    },
                },
            },
            ..Default::default()
        };
        assert!(reg_value_constructive.found_constructive());

        // Same nested value when ignored is no longer constructive.
        let reg_value_ignored = ScanInfo {
            found_registry_keys: hash_map! {
                "HKEY_CURRENT_USER/k".into(): ScannedRegistry {
                    ignored: false,
                    change: ScanChange::Same,
                    values: btree_map! {
                        "v".to_string(): ScannedRegistryValue { ignored: true, change: ScanChange::Different },
                    },
                },
            },
            ..Default::default()
        };
        assert!(!reg_value_ignored.found_constructive());
    }

    #[test]
    fn overall_change_with_only_constructive_backups() {
        use crate::scan::layout::FullBackup;

        // Removed + Same in backup mode becomes Same when only_constructive_backups=true.
        let backup_only_removals = ScanInfo {
            found_files: hash_map! {
                "removed".into(): ScannedFile::default().change_as(ScanChange::Removed),
                "same".into(): ScannedFile::default().change_as(ScanChange::Same),
            },
            only_constructive_backups: true,
            ..Default::default()
        };
        assert_eq!(ScanChange::Same, backup_only_removals.overall_change());

        // Constructive changes still produce Different.
        let backup_with_diff = ScanInfo {
            found_files: hash_map! {
                "removed".into(): ScannedFile::default().change_as(ScanChange::Removed),
                "diff".into(): ScannedFile::default().change_as(ScanChange::Different),
            },
            only_constructive_backups: true,
            ..Default::default()
        };
        assert_eq!(ScanChange::Different, backup_with_diff.overall_change());

        // Total removal still yields Removed.
        let total_removal = ScanInfo {
            found_files: hash_map! {
                "removed".into(): ScannedFile::default().change_as(ScanChange::Removed),
            },
            only_constructive_backups: true,
            ..Default::default()
        };
        assert_eq!(ScanChange::Removed, total_removal.overall_change());

        // In restore mode, only_constructive_backups does not apply.
        let restore_with_removal = ScanInfo {
            found_files: hash_map! {
                "removed".into(): ScannedFile::default().change_as(ScanChange::Removed),
                "same".into(): ScannedFile::default().change_as(ScanChange::Same),
            },
            backup: Some(Backup::Full(FullBackup::default())),
            only_constructive_backups: true,
            ..Default::default()
        };
        assert_eq!(ScanChange::Different, restore_with_removal.overall_change());
    }

    #[test]
    fn sum_bytes_handles_partial_failures_and_non_space_items() {
        use crate::scan::BackupError;

        let f_new = StrictPath::new("/new");
        let f_same = StrictPath::new("/same");
        let f_removed = StrictPath::new("/removed");
        let f_ignored = StrictPath::new("/ignored");

        let scan = ScanInfo {
            found_files: hash_map! {
                f_new.clone(): ScannedFile::with_change(100, "h1", ScanChange::New),
                f_same.clone(): ScannedFile::with_change(50, "h2", ScanChange::Same),
                f_removed.clone(): ScannedFile::with_change(40, "h3", ScanChange::Removed),
                f_ignored: ScannedFile::with_change(30, "h4", ScanChange::New).ignored(),
            },
            ..Default::default()
        };

        assert_eq!(220, scan.total_possible_bytes());
        assert_eq!(150, scan.sum_bytes(None));

        let partial = BackupInfo {
            failed_files: hash_map! { f_new.clone(): BackupError::Test },
            ..Default::default()
        };
        assert_eq!(50, scan.sum_bytes(Some(&partial)));

        // Saturates at 0 if failed bytes exceed space-taking bytes.
        let over_failed = BackupInfo {
            failed_files: hash_map! {
                f_new: BackupError::Test,
                f_same: BackupError::Test,
                f_removed: BackupError::Test,
            },
            ..Default::default()
        };
        assert_eq!(0, scan.sum_bytes(Some(&over_failed)));
    }

    #[test]
    fn total_and_enabled_items_count_files_and_registry() {
        let empty = ScanInfo::default();
        assert_eq!(0, empty.total_items());
        assert_eq!(0, empty.enabled_items());

        let scan = ScanInfo {
            found_files: hash_map! {
                "a".into(): ScannedFile::new(1, "h1"),
                "b".into(): ScannedFile::new(1, "h2").ignored(),
            },
            found_registry_keys: hash_map! {
                "HKEY_CURRENT_USER/k1".into(): ScannedRegistry {
                    ignored: false,
                    change: ScanChange::New,
                    values: btree_map! {
                        "v1".to_string(): ScannedRegistryValue { ignored: false, change: ScanChange::New },
                        "v2".to_string(): ScannedRegistryValue { ignored: true, change: ScanChange::New },
                    },
                },
                "HKEY_CURRENT_USER/k2".into(): ScannedRegistry {
                    ignored: true,
                    change: ScanChange::New,
                    values: btree_map! {
                        "v3".to_string(): ScannedRegistryValue { ignored: false, change: ScanChange::New },
                        "v4".to_string(): ScannedRegistryValue { ignored: true, change: ScanChange::New },
                    },
                },
            },
            ..Default::default()
        };

        assert_eq!(8, scan.total_items());
        assert_eq!(4, scan.enabled_items());
    }
}
