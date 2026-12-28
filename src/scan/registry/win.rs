use std::collections::HashMap;
use winreg::types::{FromRegValue, ToRegValue};

use crate::{
    prelude::Error,
    resource::config::{BackupFilter, ToggledRegistry},
    scan::{
        BackupError, ScanChange, ScannedRegistry, ScannedRegistryValue, ScannedRegistryValues,
        registry::{Entries, Entry, Hives, RegistryItem, RegistryKind},
    },
};

impl From<winreg::enums::RegType> for RegistryKind {
    fn from(value: winreg::enums::RegType) -> Self {
        match value {
            winreg::enums::REG_NONE => Self::None,
            winreg::enums::REG_SZ => Self::Sz,
            winreg::enums::REG_EXPAND_SZ => Self::ExpandSz,
            winreg::enums::REG_BINARY => Self::Binary,
            winreg::enums::REG_DWORD => Self::Dword,
            winreg::enums::REG_DWORD_BIG_ENDIAN => Self::DwordBigEndian,
            winreg::enums::REG_LINK => Self::Link,
            winreg::enums::REG_MULTI_SZ => Self::MultiSz,
            winreg::enums::REG_RESOURCE_LIST => Self::ResourceList,
            winreg::enums::REG_FULL_RESOURCE_DESCRIPTOR => Self::FullResourceDescriptor,
            winreg::enums::REG_RESOURCE_REQUIREMENTS_LIST => Self::ResourceRequirementsList,
            winreg::enums::REG_QWORD => Self::Qword,
        }
    }
}

impl From<RegistryKind> for winreg::enums::RegType {
    fn from(value: RegistryKind) -> Self {
        match value {
            RegistryKind::None => Self::REG_NONE,
            RegistryKind::Sz => Self::REG_SZ,
            RegistryKind::ExpandSz => Self::REG_EXPAND_SZ,
            RegistryKind::Binary => Self::REG_BINARY,
            RegistryKind::Dword => Self::REG_DWORD,
            RegistryKind::DwordBigEndian => Self::REG_DWORD_BIG_ENDIAN,
            RegistryKind::Link => Self::REG_LINK,
            RegistryKind::MultiSz => Self::REG_MULTI_SZ,
            RegistryKind::ResourceList => Self::REG_RESOURCE_LIST,
            RegistryKind::FullResourceDescriptor => Self::REG_FULL_RESOURCE_DESCRIPTOR,
            RegistryKind::ResourceRequirementsList => Self::REG_RESOURCE_REQUIREMENTS_LIST,
            RegistryKind::Qword => Self::REG_QWORD,
        }
    }
}

impl From<winreg::RegValue> for Entry {
    fn from(item: winreg::RegValue) -> Self {
        macro_rules! map {
            ($variant:expr, $typ:ty) => {
                <$typ>::from_reg_value(&item)
                    .map($variant)
                    .unwrap_or_else(|_| Self::Raw {
                        kind: item.vtype.into(),
                        data: item.bytes,
                    })
            };
        }

        match item.vtype {
            winreg::enums::RegType::REG_SZ => map!(Self::Sz, String),
            winreg::enums::RegType::REG_EXPAND_SZ => map!(Self::ExpandSz, String),
            winreg::enums::RegType::REG_MULTI_SZ => map!(Self::MultiSz, String),
            winreg::enums::RegType::REG_DWORD => map!(Self::Dword, u32),
            winreg::enums::RegType::REG_QWORD => map!(Self::Qword, u64),
            winreg::enums::RegType::REG_BINARY => Self::Binary(item.bytes),
            _ => Self::Raw {
                kind: item.vtype.into(),
                data: item.bytes,
            },
        }
    }
}

impl From<&Entry> for Option<winreg::RegValue> {
    fn from(item: &Entry) -> Option<winreg::RegValue> {
        match item {
            Entry::Sz(x) => Some(x.to_reg_value()),
            Entry::ExpandSz(x) => Some(winreg::RegValue {
                bytes: x.to_reg_value().bytes,
                vtype: winreg::enums::RegType::REG_EXPAND_SZ,
            }),
            Entry::MultiSz(x) => {
                let lines: Vec<&str> = if x.is_empty() {
                    Vec::new()
                } else {
                    x.split('\n').collect()
                };
                Some(lines.to_reg_value())
            }
            Entry::Dword(x) => Some(x.to_reg_value()),
            Entry::Qword(x) => Some(x.to_reg_value()),
            Entry::Binary(x) => Some(winreg::RegValue {
                bytes: x.clone(),
                vtype: winreg::enums::RegType::REG_BINARY,
            }),
            Entry::Raw { kind, data } => Some(winreg::RegValue {
                bytes: data.clone(),
                vtype: (*kind).into(),
            }),
            Entry::Unknown => None,
        }
    }
}

fn get_hkey_from_name(name: &str) -> Option<winreg::HKEY> {
    match name {
        "HKEY_CURRENT_USER" => Some(winreg::enums::HKEY_CURRENT_USER),
        "HKEY_LOCAL_MACHINE" => Some(winreg::enums::HKEY_LOCAL_MACHINE),
        _ => None,
    }
}

pub fn scan_registry(
    game: &str,
    path: &str,
    filter: &BackupFilter,
    toggled: &ToggledRegistry,
    previous: Option<&Hives>,
) -> Result<HashMap<RegistryItem, ScannedRegistry>, Error> {
    let path = RegistryItem::new(path.to_string());

    let (hive_name, key) = path.split_hive().ok_or(Error::RegistryIssue)?;
    let hive = get_hkey_from_name(&hive_name).ok_or(Error::RegistryIssue)?;

    scan_registry_key(game, hive, &hive_name, &key, filter, toggled, previous)
}

fn scan_registry_key(
    game: &str,
    hive: winreg::HKEY,
    hive_name: &str,
    key: &str,
    filter: &BackupFilter,
    toggled: &ToggledRegistry,
    previous: Option<&Hives>,
) -> Result<HashMap<RegistryItem, ScannedRegistry>, Error> {
    let mut found = HashMap::new();
    let path = RegistryItem::new(format!("{hive_name}\\{key}"));

    let subkey = winreg::RegKey::predef(hive)
        .open_subkey(key)
        .map_err(|_| Error::RegistryIssue)?;

    if !filter.is_registry_ignored(&path) {
        let live_entries = read_registry_key(&subkey);
        let mut live_values = ScannedRegistryValues::new();

        for (live_entry_name, live_entry) in &live_entries.0 {
            live_values.insert(
                live_entry_name.clone(),
                ScannedRegistryValue {
                    ignored: toggled.is_ignored(game, &path, Some(live_entry_name)),
                    change: previous
                        .as_ref()
                        .and_then(|x| x.get(hive_name, key))
                        .and_then(|x| x.0.get(live_entry_name))
                        .map(|x| {
                            if x == live_entry {
                                ScanChange::Same
                            } else {
                                ScanChange::Different
                            }
                        })
                        .unwrap_or(ScanChange::New),
                },
            );
        }

        found.insert(
            path.rendered(),
            ScannedRegistry {
                ignored: toggled.is_ignored(game, &path, None),
                change: match previous {
                    None => ScanChange::New,
                    Some(previous) => match previous.get(hive_name, key) {
                        None => ScanChange::New,
                        Some(_) => ScanChange::Same,
                    },
                },
                values: live_values,
            },
        );

        for name in subkey.enum_keys().filter_map(|x| x.ok()) {
            if name.contains('/') {
                // TODO: Handle key names containing a slash.
                continue;
            }
            found.extend(
                scan_registry_key(
                    game,
                    hive,
                    hive_name,
                    &format!("{key}\\{name}"),
                    filter,
                    toggled,
                    previous,
                )
                .unwrap_or_default(),
            );
        }
    }

    Ok(found)
}

pub fn try_read_registry_key(hive_name: &str, key: &str) -> Option<Entries> {
    let hive = get_hkey_from_name(hive_name)?;
    let opened_key = winreg::RegKey::predef(hive).open_subkey(key).ok()?;
    Some(read_registry_key(&opened_key))
}

fn read_registry_key(key: &winreg::RegKey) -> Entries {
    let mut entries = Entries::default();
    for (name, value) in key.enum_values().filter_map(|x| x.ok()) {
        // TODO: The default value has an empty name. How should we represent it?
        let entry = Entry::from(value);
        if entry.is_set() {
            entries.0.insert(name, entry);
        }
    }
    entries
}

impl Hives {
    /// Since this backs up items that we already found during the scan,
    /// there shouldn't be any errors normally.
    pub fn back_up(
        &mut self,
        game: &str,
        scan: &HashMap<RegistryItem, ScannedRegistry>,
    ) -> Result<(), HashMap<RegistryItem, BackupError>> {
        let mut failed = HashMap::new();

        for (scan_key, scanned) in scan {
            if let Err(e) = self.back_up_key(game, scan_key, scanned) {
                failed.insert(scan_key.clone(), e);
            }
        }

        if failed.is_empty() { Ok(()) } else { Err(failed) }
    }

    pub fn back_up_key(
        &mut self,
        game: &str,
        scan_key: &RegistryItem,
        scan: &ScannedRegistry,
    ) -> Result<(), BackupError> {
        if scan.all_ignored() {
            return Ok(());
        }
        match scan.change {
            ScanChange::New | ScanChange::Different | ScanChange::Same => (),
            ScanChange::Removed | ScanChange::Unknown => return Ok(()),
        }

        let Some((hive_name, key)) = scan_key.split_hive() else {
            log::error!("[{game}] Unable to split hive: {:?}", scan_key);
            return Err(BackupError::Raw(format!("Unable to split hive: {}", scan_key.raw())));
        };

        let Some(hive) = get_hkey_from_name(&hive_name) else {
            log::error!("[{game}] Unable to parse hive name: {:?}", hive_name);
            return Err(BackupError::Raw(format!("Unable to parse hive: {}", hive_name)));
        };

        let subkey = match winreg::RegKey::predef(hive).open_subkey(&key) {
            Ok(x) => x,
            Err(e) => {
                log::error!("[{game}] Unable to open subkey: {}", key);
                return Err(BackupError::Raw(format!("Unable to open subkey: {e:?}")));
            }
        };

        let parent = self
            .0
            .entry(hive_name.to_string())
            .or_default()
            .0
            .entry(key.to_string())
            .or_default();

        for (name, value) in subkey.enum_values().filter_map(|x| match x {
            Ok(x) => Some(x),
            Err(e) => {
                log::warn!("[{game}] Skipping invalid registry value: {e:?}");
                None
            }
        }) {
            let data = Entry::from(value);
            let ignored = scan.values.get(&name).map(|x| x.ignored).unwrap_or_default();
            if !ignored && data.is_set() {
                parent.0.insert(name.to_string(), data);
            }
        }

        Ok(())
    }

    pub fn restore(
        &self,
        game_name: &str,
        toggled: &ToggledRegistry,
    ) -> Result<(), HashMap<RegistryItem, BackupError>> {
        let mut failed = HashMap::new();

        for (hive_name, keys) in self.0.iter() {
            let hive = get_hkey_from_name(hive_name).map(winreg::RegKey::predef);
            if hive.is_none() {
                log::error!("[{}] Registry - unknown hive: {}", game_name, hive_name);
            }

            for (key_name, entries) in keys.0.iter() {
                let path = RegistryItem::from_hive_and_key(hive_name, key_name);

                let Some(hive) = hive.as_ref() else {
                    failed.insert(path.clone(), BackupError::Raw(format!("Unknown hive: {hive_name}")));
                    continue;
                };

                if toggled.is_ignored(game_name, &path, None)
                    && entries.0.keys().all(|x| toggled.is_ignored(game_name, &path, Some(x)))
                {
                    continue;
                }

                let key = match hive.create_subkey(key_name) {
                    Ok((key, _)) => key,
                    Err(e) => {
                        log::error!("[{}] Registry - failed to create subkey: {:?} | {e:?}", game_name, path);
                        failed.insert(path.clone(), BackupError::Raw(e.to_string()));
                        continue;
                    }
                };

                for (entry_name, entry) in entries.0.iter() {
                    if toggled.is_ignored(game_name, &path, Some(entry_name)) {
                        continue;
                    }

                    // TODO: Track errors by specific entry, rather than the parent key.
                    if let Some(value) = Option::<winreg::RegValue>::from(entry) {
                        if let Err(e) = key.set_raw_value(entry_name, &value) {
                            log::error!(
                                "[{}] Registry - failed to set value: {:?} ; {} | {e:?}",
                                game_name,
                                path,
                                entry_name
                            );
                            failed.insert(path.clone(), BackupError::Raw(e.to_string()));
                        }
                    } else {
                        log::warn!(
                            "[{}] Registry - unparsed entry: {:?} ; {} | {:?}",
                            game_name,
                            path,
                            entry_name,
                            entry
                        );
                        failed.insert(path.clone(), BackupError::Raw(format!("Unparsed entry: {entry:?}")));
                    }
                }
            }
        }

        if failed.is_empty() { Ok(()) } else { Err(failed) }
    }
}

#[cfg(test)]
pub(crate) struct TempRegKey {
    hive: winreg::HKEY,
    hive_name: &'static str,
    pub subkey: String,
}

#[cfg(test)]
impl TempRegKey {
    pub fn new(label: &str) -> Self {
        Self::under_hkcu("Software\\LudusaviTest", label)
    }

    pub fn under_hkcu(base: &str, label: &str) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};

        static NEXT_TEST_ID: AtomicU64 = AtomicU64::new(0);
        let id = NEXT_TEST_ID.fetch_add(1, Ordering::Relaxed);
        Self::at_hkcu(format!("{base}\\{}-{}-{}", std::process::id(), id, label))
    }

    pub fn at_hkcu(subkey: String) -> Self {
        let _ = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER).delete_subkey_all(&subkey);
        Self {
            hive: winreg::enums::HKEY_CURRENT_USER,
            hive_name: "HKEY_CURRENT_USER",
            subkey,
        }
    }

    pub fn child(&self, rel: &str) -> String {
        format!("{}\\{}", self.subkey, rel)
    }

    pub fn item(&self, rel: Option<&str>) -> RegistryItem {
        match rel {
            Some(rel) => RegistryItem::from_hive_and_key(self.hive_name, &self.child(rel)),
            None => RegistryItem::from_hive_and_key(self.hive_name, &self.subkey),
        }
    }

    pub fn delete(&self) {
        let _ = winreg::RegKey::predef(self.hive).delete_subkey_all(&self.subkey);
    }
}

#[cfg(test)]
impl Drop for TempRegKey {
    fn drop(&mut self) {
        self.delete();
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use velcro::{btree_map, hash_map};

    use super::*;
    use crate::{resource::config::ToggledRegistryEntry, scan::registry::Keys, testing::s};

    #[test]
    fn can_store_key_from_full_path_of_leaf_key_with_values() {
        let scan_key = RegistryItem::from("HKEY_CURRENT_USER/Software/Ludusavi/game3");
        let scanned = ScannedRegistry::new().change_as(ScanChange::New);
        let mut hives = Hives::default();
        hives.back_up_key("foo", &scan_key, &scanned).unwrap();
        assert_eq!(
            Hives(btree_map! {
                s("HKEY_CURRENT_USER"): Keys(btree_map! {
                    s("Software\\Ludusavi\\game3"): Entries(btree_map! {
                        s("sz"): Entry::Sz(s("foo")),
                        s("multiSz"): Entry::MultiSz(s("bar")),
                        s("expandSz"): Entry::ExpandSz(s("baz")),
                        s("dword"): Entry::Dword(1),
                        s("qword"): Entry::Qword(2),
                        s("binary"): Entry::Binary(vec![65]),
                    })
                })
            }),
            hives,
        );
    }

    #[test]
    fn can_store_key_from_full_path_of_leaf_key_with_ignored_values() {
        let scan_key = RegistryItem::from("HKEY_CURRENT_USER/Software/Ludusavi/game3");
        let scanned = ScannedRegistry::new()
            .change_as(ScanChange::New)
            .with_value("binary", ScanChange::New, true);
        let mut hives = Hives::default();
        hives.back_up_key("foo", &scan_key, &scanned).unwrap();
        assert_eq!(
            Hives(btree_map! {
                s("HKEY_CURRENT_USER"): Keys(btree_map! {
                    s("Software\\Ludusavi\\game3"): Entries(btree_map! {
                        s("sz"): Entry::Sz(s("foo")),
                        s("multiSz"): Entry::MultiSz(s("bar")),
                        s("expandSz"): Entry::ExpandSz(s("baz")),
                        s("dword"): Entry::Dword(1),
                        s("qword"): Entry::Qword(2),
                    })
                })
            }),
            hives,
        );
    }

    #[test]
    fn can_store_key_from_full_path_of_leaf_key_with_invalid_values() {
        let scan_key = RegistryItem::from("HKEY_CURRENT_USER/Software/Ludusavi/invalid");
        let scanned = ScannedRegistry::new().change_as(ScanChange::New);
        let mut hives = Hives::default();
        hives.back_up_key("foo", &scan_key, &scanned).unwrap();
        assert_eq!(
            Hives(btree_map! {
                s("HKEY_CURRENT_USER"): Keys(btree_map! {
                    s("Software\\Ludusavi\\invalid"): Entries(btree_map! {
                        s("dword"): Entry::Raw { kind: RegistryKind::Dword, data: vec![0, 0, 0, 0, 0, 0, 0, 0] },
                    })
                })
            }),
            hives,
        );
    }

    #[test]
    fn can_store_key_from_full_path_of_leaf_key_without_values() {
        let scan_key = RegistryItem::from("HKEY_CURRENT_USER/Software/Ludusavi/other");
        let scanned = ScannedRegistry::new().change_as(ScanChange::New);
        let mut hives = Hives::default();
        hives.back_up_key("foo", &scan_key, &scanned).unwrap();
        assert_eq!(
            Hives(btree_map! {
                s("HKEY_CURRENT_USER"): Keys(btree_map! {
                    s("Software\\Ludusavi\\other"): Entries::default()
                })
            }),
            hives,
        );
    }

    #[test]
    fn can_store_key_from_full_path_of_parent_key_without_values() {
        let scan_key = RegistryItem::from("HKEY_CURRENT_USER/Software/Ludusavi");
        let scanned = ScannedRegistry::new().change_as(ScanChange::New);
        let mut hives = Hives::default();
        hives.back_up_key("foo", &scan_key, &scanned).unwrap();
        assert_eq!(
            Hives(btree_map! {
                s("HKEY_CURRENT_USER"): Keys(btree_map! {
                    s("Software\\Ludusavi"): Entries::default(),
                })
            }),
            hives,
        );
    }

    #[test]
    fn can_restore_and_read_back_all_value_types_and_empty_keys() {
        let temp = TempRegKey::new("restore-roundtrip");
        let leaf = temp.child("leaf");
        let empty = temp.child("empty");

        let hives = Hives(btree_map! {
            s("HKEY_CURRENT_USER"): Keys(btree_map! {
                temp.subkey.clone(): Entries::default(),
                leaf.clone(): Entries(btree_map! {
                    s(""): Entry::Sz(s("default-value")),
                    s("sz"): Entry::Sz(s("foo")),
                    s("expandSz"): Entry::ExpandSz(s("%APPDATA%\\baz")),
                    s("multiSz"): Entry::MultiSz(s("bar\nbaz")),
                    s("dword"): Entry::Dword(42),
                    s("qword"): Entry::Qword(9001),
                    s("binary"): Entry::Binary(vec![1, 2, 3]),
                    s("rawInvalidDword"): Entry::Raw {
                        kind: RegistryKind::Dword,
                        data: vec![0, 0, 0, 0, 0, 0, 0, 0],
                    },
                }),
                empty.clone(): Entries::default(),
            })
        });

        hives.restore("game", &ToggledRegistry::default()).unwrap();

        assert_eq!(
            Some(Entries::default()),
            try_read_registry_key("HKEY_CURRENT_USER", &temp.subkey)
        );
        assert_eq!(
            Some(Entries::default()),
            try_read_registry_key("HKEY_CURRENT_USER", &empty)
        );
        assert_eq!(
            hives.0["HKEY_CURRENT_USER"].0.get(&leaf).cloned(),
            try_read_registry_key("HKEY_CURRENT_USER", &leaf),
        );
        {
            let hkcu = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
            let opened = hkcu.open_subkey(&leaf).unwrap();
            let raw_multi = opened.get_raw_value("multiSz").unwrap();
            assert_eq!(winreg::enums::RegType::REG_MULTI_SZ, raw_multi.vtype);
            assert!(raw_multi.bytes.ends_with(&[0, 0, 0, 0]));
            let parsed: Vec<String> = opened.get_value("multiSz").unwrap();
            assert_eq!(vec![s("bar"), s("baz")], parsed);
        }

        // Overwriting an existing value updates it in place.
        let updated = Hives(btree_map! {
            s("HKEY_CURRENT_USER"): Keys(btree_map! {
                leaf.clone(): Entries(btree_map! {
                    s("sz"): Entry::Sz(s("updated")),
                    s("dword"): Entry::Dword(99),
                }),
            })
        });
        updated.restore("game", &ToggledRegistry::default()).unwrap();

        let after = try_read_registry_key("HKEY_CURRENT_USER", &leaf).unwrap();
        assert_eq!(Some(&Entry::Sz(s("updated"))), after.0.get("sz"));
        assert_eq!(Some(&Entry::Dword(99)), after.0.get("dword"));
        assert_eq!(Some(&Entry::Qword(9001)), after.0.get("qword"));
    }

    #[test]
    fn restore_respects_toggled_registry_keys_and_values() {
        let temp = TempRegKey::new("restore-toggled");
        let skipped_key = temp.child("skipped");
        let partial_key = temp.child("partial");
        let enabled_key = temp.child("enabled");

        let hives = Hives(btree_map! {
            s("HKEY_CURRENT_USER"): Keys(btree_map! {
                skipped_key.clone(): Entries(btree_map! {
                    s("a"): Entry::Dword(1),
                }),
                partial_key.clone(): Entries(btree_map! {
                    s("keep"): Entry::Dword(2),
                    s("skip"): Entry::Dword(3),
                }),
                enabled_key.clone(): Entries(btree_map! {
                    s("keep"): Entry::Sz(s("yes")),
                    s("skip"): Entry::Sz(s("no")),
                }),
            })
        });

        let toggled = ToggledRegistry::new(btree_map! {
            s("game"): btree_map! {
                temp.item(Some("skipped")): ToggledRegistryEntry::Key(false),
                temp.item(Some("partial")): ToggledRegistryEntry::Complex {
                    key: Some(false),
                    values: btree_map! {
                        s("keep"): true,
                    },
                },
                temp.item(Some("enabled")): ToggledRegistryEntry::Complex {
                    key: None,
                    values: btree_map! {
                        s("skip"): false,
                    },
                },
            }
        });

        hives.restore("game", &toggled).unwrap();

        assert_eq!(None, try_read_registry_key("HKEY_CURRENT_USER", &skipped_key));
        assert_eq!(
            Some(Entries(btree_map! { s("keep"): Entry::Dword(2) })),
            try_read_registry_key("HKEY_CURRENT_USER", &partial_key),
        );
        assert_eq!(
            Some(Entries(btree_map! { s("keep"): Entry::Sz(s("yes")) })),
            try_read_registry_key("HKEY_CURRENT_USER", &enabled_key),
        );
    }

    #[test]
    fn restore_reports_errors_for_unknown_hive_and_unknown_entry() {
        let temp = TempRegKey::new("restore-errors");
        let leaf = temp.child("leaf");

        let hives = Hives(btree_map! {
            s("HKEY_FAKE"): Keys(btree_map! {
                s("Software\\Nope"): Entries(btree_map! {
                    s("x"): Entry::Dword(1),
                }),
            }),
            s("HKEY_CURRENT_USER"): Keys(btree_map! {
                leaf.clone(): Entries(btree_map! {
                    s("valid"): Entry::Sz(s("ok")),
                    s("broken"): Entry::Unknown,
                }),
            }),
        });

        let failed = hives.restore("game", &ToggledRegistry::default()).unwrap_err();
        assert!(failed.contains_key(&RegistryItem::from_hive_and_key("HKEY_FAKE", "Software\\Nope")));
        assert!(failed.contains_key(&temp.item(Some("leaf"))));
        assert_eq!(2, failed.len());

        // Valid sibling entry in the same key was still restored.
        assert_eq!(
            Some(Entries(btree_map! { s("valid"): Entry::Sz(s("ok")) })),
            try_read_registry_key("HKEY_CURRENT_USER", &leaf),
        );
    }

    #[test]
    fn scan_registry_computes_same_different_and_new_against_previous() {
        let temp = TempRegKey::new("scan-diff");
        let sub = temp.child("sub");
        let brand_new = temp.child("brand_new");

        let live = Hives(btree_map! {
            s("HKEY_CURRENT_USER"): Keys(btree_map! {
                temp.subkey.clone(): Entries::default(),
                sub.clone(): Entries(btree_map! {
                    s("same"): Entry::Dword(1),
                    s("changed"): Entry::Dword(2),
                    s("added"): Entry::Sz(s("hi")),
                }),
                brand_new.clone(): Entries(btree_map! {
                    s("fresh"): Entry::Dword(7),
                }),
            })
        });
        live.restore("game", &ToggledRegistry::default()).unwrap();

        let previous = Hives(btree_map! {
            s("HKEY_CURRENT_USER"): Keys(btree_map! {
                temp.subkey.clone(): Entries::default(),
                sub.clone(): Entries(btree_map! {
                    s("same"): Entry::Dword(1),
                    s("changed"): Entry::Dword(999),
                }),
            })
        });

        let scanned = scan_registry(
            "game",
            &temp.item(None).raw(),
            &BackupFilter::default(),
            &ToggledRegistry::default(),
            Some(&previous),
        )
        .unwrap();

        assert_eq!(
            hash_map! {
                temp.item(None): ScannedRegistry::new().change_as(ScanChange::Same),
                temp.item(Some("sub")): ScannedRegistry::new()
                    .change_as(ScanChange::Same)
                    .with_value("same", ScanChange::Same, false)
                    .with_value("changed", ScanChange::Different, false)
                    .with_value("added", ScanChange::New, false),
                temp.item(Some("brand_new")): ScannedRegistry::new()
                    .change_as(ScanChange::New)
                    .with_value("fresh", ScanChange::New, false),
            },
            scanned,
        );
    }
}
