use std::collections::{HashMap, HashSet};

use crate::{
    prelude::StrictPath,
    scan::{ScanChange, ScanInfo, ScannedFile, registry::RegistryItem},
};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Duplication {
    #[default]
    Unique,
    Resolved,
    Duplicate,
}

impl Duplication {
    pub fn unique(&self) -> bool {
        matches!(self, Self::Unique)
    }

    pub fn resolved(&self) -> bool {
        matches!(self, Self::Resolved | Self::Unique)
    }

    pub fn evaluate<'a>(items: impl Iterator<Item = &'a DuplicateDetectorEntry> + Clone) -> Duplication {
        let mut total = 0;
        let mut active = 0;

        for item in items {
            total += 1;
            if item.enabled && item.change != ScanChange::Removed {
                active += 1;
            }
            if total >= 2 && active >= 2 {
                return Duplication::Duplicate;
            }
        }

        if total < 2 {
            Duplication::Unique
        } else if active <= 1 {
            Duplication::Resolved
        } else {
            Duplication::Duplicate
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DuplicateDetectorEntry {
    enabled: bool,
    change: ScanChange,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct DuplicateDetectorCount {
    non_unique: u32,
    resolved: u32,
}

impl DuplicateDetectorCount {
    pub fn evaluate(&self) -> Duplication {
        if self.non_unique == 0 {
            Duplication::Unique
        } else if self.non_unique == self.resolved {
            Duplication::Resolved
        } else {
            Duplication::Duplicate
        }
    }

    pub fn add(&mut self, other: &Self) {
        self.non_unique += other.non_unique;
        self.resolved += other.resolved;
    }
}

#[derive(Clone, Debug, Default)]
pub struct DuplicateDetector {
    files: HashMap<StrictPath, HashMap<String, DuplicateDetectorEntry>>,
    registry: HashMap<RegistryItem, HashMap<String, DuplicateDetectorEntry>>,
    registry_values: HashMap<RegistryItem, HashMap<String, HashMap<String, DuplicateDetectorEntry>>>,
    game_files: HashMap<String, HashSet<StrictPath>>,
    game_registry: HashMap<String, HashSet<RegistryItem>>,
    game_registry_values: HashMap<String, HashMap<RegistryItem, HashSet<String>>>,
    game_duplicated_items: HashMap<String, DuplicateDetectorCount>,
}

impl DuplicateDetector {
    pub fn add_game(&mut self, scan_info: &ScanInfo, game_enabled: bool) -> HashSet<String> {
        let mut stale = self.remove_game_and_refresh(&scan_info.game_name, false);
        stale.insert(scan_info.game_name.clone());

        for (scan_key, item) in &scan_info.found_files {
            let path = self.pick_path(scan_key, item);
            self.files.entry(path.clone()).or_default().insert(
                scan_info.game_name.clone(),
                DuplicateDetectorEntry {
                    enabled: game_enabled && !item.ignored,
                    change: item.change(),
                },
            );
            self.game_files
                .entry(scan_info.game_name.clone())
                .or_default()
                .insert(path);
        }

        for (scan_key, item) in &scan_info.found_registry_keys {
            let path = scan_key.clone();
            self.registry.entry(path.clone()).or_default().insert(
                scan_info.game_name.clone(),
                DuplicateDetectorEntry {
                    enabled: game_enabled && !item.ignored,
                    change: item.change(scan_info.scan_kind()),
                },
            );
            self.game_registry
                .entry(scan_info.game_name.clone())
                .or_default()
                .insert(path.clone());

            for (value_name, value) in item.values.iter() {
                self.registry_values
                    .entry(path.clone())
                    .or_default()
                    .entry(value_name.to_string())
                    .or_default()
                    .insert(
                        scan_info.game_name.clone(),
                        DuplicateDetectorEntry {
                            enabled: game_enabled && !value.ignored,
                            change: value.change(scan_info.scan_kind()),
                        },
                    );
                self.game_registry_values
                    .entry(scan_info.game_name.clone())
                    .or_default()
                    .entry(path.clone())
                    .or_default()
                    .insert(value_name.to_string());
            }
        }

        stale.extend(self.duplicate_games(&scan_info.game_name));

        for game in &stale {
            self.game_duplicated_items
                .insert(game.clone(), self.count_duplicated_items_for(game));
        }

        stale.remove(&scan_info.game_name);
        stale
    }

    pub fn remove_game(&mut self, game: &str) -> HashSet<String> {
        self.remove_game_and_refresh(game, true)
    }

    fn remove_game_and_refresh(&mut self, game: &str, refresh: bool) -> HashSet<String> {
        let mut stale = HashSet::new();

        self.game_duplicated_items.remove(game);

        if let Some(files) = self.game_files.remove(game) {
            for file in files {
                if let Some(games) = self.files.get_mut(&file) {
                    games.remove(game);
                    for duplicate in games.keys() {
                        stale.insert(duplicate.clone());
                    }
                }
            }
        }
        if let Some(registry_keys) = self.game_registry.remove(game) {
            for registry in registry_keys {
                if let Some(games) = self.registry.get_mut(&registry) {
                    games.remove(game);
                    for duplicate in games.keys() {
                        stale.insert(duplicate.clone());
                    }
                }
            }
        }
        if let Some(registry_keys) = self.game_registry_values.remove(game) {
            for (registry_key, registry_values) in registry_keys {
                for registry_value in registry_values {
                    if let Some(games) = self
                        .registry_values
                        .get_mut(&registry_key)
                        .and_then(|x| x.get_mut(&registry_value))
                    {
                        games.remove(game);
                        for duplicate in games.keys() {
                            stale.insert(duplicate.clone());
                        }
                    }
                }
            }
        }

        if refresh {
            for game in &stale {
                self.game_duplicated_items
                    .insert(game.clone(), self.count_duplicated_items_for(game));
            }
        }

        stale
    }

    pub fn is_game_duplicated(&self, game: &str) -> Duplication {
        self.count_duplicates_for(game).evaluate()
    }

    fn pick_path(&self, scan_key: &StrictPath, file: &ScannedFile) -> StrictPath {
        match &file.original_path {
            Some(op) => file.redirected.as_ref().unwrap_or(op).clone(),
            None => scan_key.clone(),
        }
    }

    pub fn file(&self, scan_key: &StrictPath, file: &ScannedFile) -> HashMap<String, DuplicateDetectorEntry> {
        match self.files.get(&self.pick_path(scan_key, file)) {
            Some(games) => games.clone(),
            None => Default::default(),
        }
    }

    pub fn is_file_duplicated(&self, scan_key: &StrictPath, file: &ScannedFile) -> Duplication {
        Duplication::evaluate(self.file(scan_key, file).values())
    }

    pub fn registry(&self, path: &RegistryItem) -> HashMap<String, DuplicateDetectorEntry> {
        match self.registry.get(path) {
            Some(games) => games.clone(),
            None => Default::default(),
        }
    }

    pub fn is_registry_duplicated(&self, path: &RegistryItem) -> Duplication {
        Duplication::evaluate(self.registry(path).values())
    }

    pub fn registry_value(&self, path: &RegistryItem, value: &str) -> HashMap<String, DuplicateDetectorEntry> {
        match self.registry_values.get(path).and_then(|key| key.get(value)) {
            Some(games) => games.clone(),
            None => Default::default(),
        }
    }

    pub fn is_registry_value_duplicated(&self, path: &RegistryItem, value: &str) -> Duplication {
        Duplication::evaluate(self.registry_value(path, value).values())
    }

    pub fn clear(&mut self) {
        self.files.clear();
        self.registry.clear();
        self.registry_values.clear();
        self.game_files.clear();
        self.game_registry.clear();
        self.game_registry_values.clear();
        self.game_duplicated_items.clear();
    }

    pub fn overall(&self) -> Duplication {
        let mut count = DuplicateDetectorCount::default();

        for item in self.game_duplicated_items.values() {
            count.add(item);
        }

        count.evaluate()
    }

    fn count_duplicated_items_for(&self, game: &str) -> DuplicateDetectorCount {
        let mut tally = DuplicateDetectorCount::default();
        let mut count_item =
            |games: &HashMap<String, DuplicateDetectorEntry>| match Duplication::evaluate(games.values()) {
                Duplication::Unique => {}
                Duplication::Resolved => {
                    tally.non_unique += 1;
                    tally.resolved += 1;
                }
                Duplication::Duplicate => {
                    tally.non_unique += 1;
                }
            };

        if let Some(files) = self.game_files.get(game) {
            for file in files {
                if let Some(games) = self.files.get(file) {
                    count_item(games);
                }
            }
        }
        if let Some(registry_keys) = self.game_registry.get(game) {
            for registry in registry_keys {
                if let Some(games) = self.registry.get(registry) {
                    count_item(games);
                }
            }
        }
        if let Some(registry_keys) = self.game_registry_values.get(game) {
            for (registry_key, registry_values) in registry_keys {
                if let Some(values) = self.registry_values.get(registry_key) {
                    for registry_value in registry_values {
                        if let Some(games) = values.get(registry_value) {
                            count_item(games);
                        }
                    }
                }
            }
        }

        tally
    }

    fn count_duplicates_for(&self, game: &str) -> DuplicateDetectorCount {
        self.game_duplicated_items.get(game).copied().unwrap_or_default()
    }

    pub fn duplicate_games(&self, game: &str) -> HashSet<String> {
        let mut duplicates = HashSet::new();

        if let Some(files) = self.game_files.get(game) {
            for file in files {
                if let Some(games) = self.files.get(file) {
                    if games.len() < 2 {
                        continue;
                    }
                    for duplicate in games.keys() {
                        duplicates.insert(duplicate.clone());
                    }
                }
            }
        }
        if let Some(registry_keys) = self.game_registry.get(game) {
            for registry in registry_keys {
                if let Some(games) = self.registry.get(registry) {
                    if games.len() < 2 {
                        continue;
                    }
                    for duplicate in games.keys() {
                        duplicates.insert(duplicate.clone());
                    }
                }
            }
        }
        if let Some(registry_keys) = self.game_registry_values.get(game) {
            for (registry_key, registry_values) in registry_keys {
                for registry_value in registry_values {
                    if let Some(games) = self
                        .registry_values
                        .get(registry_key)
                        .and_then(|x| x.get(registry_value))
                    {
                        if games.len() < 2 {
                            continue;
                        }
                        for duplicate in games.keys() {
                            duplicates.insert(duplicate.clone());
                        }
                    }
                }
            }
        }

        duplicates.remove(game);
        duplicates
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use velcro::{hash_map, hash_set};

    use super::*;
    use crate::{scan::ScannedRegistry, testing::s};

    #[test]
    fn can_add_games_in_backup_mode() {
        let mut detector = DuplicateDetector::default();

        let game1 = s("game1");
        let game2 = s("game2");
        let scan_key1 = StrictPath::from("file1.txt");
        let scan_key2 = StrictPath::from("file2.txt");
        let file1 = ScannedFile::new(1, "1");
        let file2 = ScannedFile::new(2, "2");
        let reg1 = RegistryItem::from("reg1");
        let reg2 = RegistryItem::from("reg2");

        detector.add_game(
            &ScanInfo {
                game_name: game1.clone(),
                found_files: hash_map! { scan_key1.clone(): file1.clone(), scan_key2.clone(): file2.clone() },
                found_registry_keys: hash_map! { reg1.clone(): ScannedRegistry::new() },
                ..Default::default()
            },
            true,
        );
        detector.add_game(
            &ScanInfo {
                game_name: game2.clone(),
                found_files: hash_map! { scan_key1.clone(): file1.clone() },
                found_registry_keys: hash_map! { reg1.clone(): ScannedRegistry::new(), reg2.clone(): ScannedRegistry::new() },
                ..Default::default()
            },
            true,
        );

        assert_eq!(Duplication::Duplicate, detector.is_file_duplicated(&scan_key1, &file1));
        assert_eq!(
            hash_map! {
                game1.clone(): DuplicateDetectorEntry { enabled: true, change: ScanChange::Unknown },
                game2.clone(): DuplicateDetectorEntry { enabled: true, change: ScanChange::Unknown }
            },
            detector.file(&scan_key1, &file1)
        );

        assert_eq!(Duplication::Unique, detector.is_file_duplicated(&scan_key2, &file2));
        assert_eq!(
            hash_map! {
                game1.clone(): DuplicateDetectorEntry { enabled: true, change: ScanChange::Unknown }
            },
            detector.file(&scan_key2, &file2)
        );

        assert_eq!(Duplication::Duplicate, detector.is_registry_duplicated(&reg1));
        assert_eq!(
            hash_map! {
                game1: DuplicateDetectorEntry { enabled: true, change: ScanChange::Unknown },
                game2.clone(): DuplicateDetectorEntry { enabled: true, change: ScanChange::Unknown }
            },
            detector.registry(&reg1)
        );

        assert_eq!(Duplication::Unique, detector.is_registry_duplicated(&reg2));
        assert_eq!(
            hash_map! {
                game2: DuplicateDetectorEntry { enabled: true, change: ScanChange::Unknown }
            },
            detector.registry(&reg2)
        );
    }

    #[test]
    fn can_add_games_in_restore_mode() {
        let mut detector = DuplicateDetector::default();

        let game1 = s("game1");
        let game2 = s("game2");
        let scan_key_1a = StrictPath::from("file1a.txt");
        let file1a = ScannedFile {
            size: 1,
            hash: "1".to_string(),
            original_path: Some(StrictPath::new(s("file1.txt"))),
            ignored: false,
            change: Default::default(),
            container: None,
            redirected: None,
            tags: Default::default(),
        };
        let scan_key_1b = StrictPath::from("file1b.txt");
        let file1b = ScannedFile {
            size: 1,
            hash: "1b".to_string(),
            original_path: Some(StrictPath::new(s("file1.txt"))),
            ignored: false,
            change: Default::default(),
            container: None,
            redirected: None,
            tags: Default::default(),
        };

        detector.add_game(
            &ScanInfo {
                game_name: game1.clone(),
                found_files: hash_map! { scan_key_1a.clone(): file1a.clone() },
                ..Default::default()
            },
            true,
        );
        detector.add_game(
            &ScanInfo {
                game_name: game2.clone(),
                found_files: hash_map! { scan_key_1b.clone(): file1b.clone() },
                ..Default::default()
            },
            true,
        );

        assert_eq!(
            Duplication::Duplicate,
            detector.is_file_duplicated(&scan_key_1a, &file1a)
        );
        assert_eq!(
            hash_map! {
                game1.clone(): DuplicateDetectorEntry { enabled: true, change: ScanChange::Unknown },
                game2.clone(): DuplicateDetectorEntry { enabled: true, change: ScanChange::Unknown }
            },
            detector.file(&scan_key_1a, &file1a)
        );
        assert_eq!(
            Duplication::Unique,
            detector.is_file_duplicated(
                &scan_key_1a,
                &ScannedFile {
                    size: 1,
                    hash: "1a".to_string(),
                    original_path: None,
                    ignored: false,
                    change: Default::default(),
                    container: None,
                    redirected: None,
                    tags: Default::default(),
                }
            )
        );

        assert_eq!(
            Duplication::Duplicate,
            detector.is_file_duplicated(&scan_key_1b, &file1b)
        );
        assert_eq!(
            hash_map! {
                game1: DuplicateDetectorEntry { enabled: true, change: ScanChange::Unknown },
                game2: DuplicateDetectorEntry { enabled: true, change: ScanChange::Unknown }
            },
            detector.file(&scan_key_1b, &file1b)
        );
        assert_eq!(
            Duplication::Unique,
            detector.is_file_duplicated(
                &scan_key_1b,
                &ScannedFile {
                    size: 1,
                    hash: "1b".to_string(),
                    original_path: None,
                    ignored: false,
                    change: Default::default(),
                    container: None,
                    redirected: None,
                    tags: Default::default(),
                }
            )
        );
    }

    #[test]
    fn removed_file_is_resolved() {
        let mut detector = DuplicateDetector::default();

        detector.add_game(
            &ScanInfo {
                game_name: "base".into(),
                found_files: hash_map! {
                    "unique-base".into(): ScannedFile::default(),
                    "file1".into(): ScannedFile::default().change_as(ScanChange::Removed),
                },
                ..Default::default()
            },
            true,
        );
        detector.add_game(
            &ScanInfo {
                game_name: "conflict".into(),
                found_files: hash_map! {
                    "unique-conflict".into(): ScannedFile::default(),
                    "file1".into(): ScannedFile::default().change_as(ScanChange::Removed),
                },
                ..Default::default()
            },
            true,
        );

        assert_eq!(Duplication::Resolved, detector.is_game_duplicated("conflict"));
        assert_eq!(
            Duplication::Resolved,
            detector.is_file_duplicated(&StrictPath::from("file1"), &ScannedFile::default())
        );
    }

    #[test]
    fn ignored_file_is_resolved() {
        let mut detector = DuplicateDetector::default();

        detector.add_game(
            &ScanInfo {
                game_name: "base".into(),
                found_files: hash_map! {
                    "unique-base".into(): ScannedFile::default(),
                    "file1".into(): ScannedFile::default().change_as(ScanChange::Different),
                },
                ..Default::default()
            },
            true,
        );
        detector.add_game(
            &ScanInfo {
                game_name: "conflict".into(),
                found_files: hash_map! {
                    "unique-conflict".into(): ScannedFile::default(),
                    "file1".into(): ScannedFile::default().change_as(ScanChange::Different).ignored(),
                },
                ..Default::default()
            },
            true,
        );

        assert_eq!(Duplication::Resolved, detector.is_game_duplicated("conflict"));
        assert_eq!(
            Duplication::Resolved,
            detector.is_file_duplicated(&StrictPath::from("file1"), &ScannedFile::default())
        );
    }

    #[test]
    fn can_remove_game_and_refresh_duplicates() {
        let mut detector = DuplicateDetector::default();

        let shared_file = StrictPath::from("shared.sav");
        let unique1 = StrictPath::from("unique1.sav");
        let unique2 = StrictPath::from("unique2.sav");
        let shared_reg = RegistryItem::from("HKEY_CURRENT_USER/Software/Shared");

        detector.add_game(
            &ScanInfo {
                game_name: s("game1"),
                found_files: hash_map! {
                    shared_file.clone(): ScannedFile::new(1, "h1").change_new(),
                    unique1.clone(): ScannedFile::new(1, "h2").change_new(),
                },
                found_registry_keys: hash_map! {
                    shared_reg.clone(): ScannedRegistry::new()
                        .change_as(ScanChange::New)
                        .with_value_new("shared_val")
                        .with_value_new("only1"),
                },
                ..Default::default()
            },
            true,
        );
        detector.add_game(
            &ScanInfo {
                game_name: s("game2"),
                found_files: hash_map! {
                    shared_file.clone(): ScannedFile::new(1, "h1").change_new(),
                    unique2.clone(): ScannedFile::new(1, "h3").change_new(),
                },
                found_registry_keys: hash_map! {
                    shared_reg.clone(): ScannedRegistry::new()
                        .change_as(ScanChange::New)
                        .with_value_new("shared_val")
                        .with_value_new("only2"),
                },
                ..Default::default()
            },
            true,
        );

        assert_eq!(Duplication::Duplicate, detector.overall());
        assert_eq!(Duplication::Duplicate, detector.is_game_duplicated("game1"));
        assert_eq!(Duplication::Duplicate, detector.is_game_duplicated("game2"));

        let stale = detector.remove_game("game1");
        assert_eq!(hash_set![s("game2")], stale);
        assert_eq!(Duplication::Unique, detector.is_game_duplicated("game1"));
        assert_eq!(Duplication::Unique, detector.is_game_duplicated("game2"));
        assert_eq!(Duplication::Unique, detector.overall());
        assert_eq!(
            Duplication::Unique,
            detector.is_file_duplicated(&shared_file, &ScannedFile::default())
        );
        assert_eq!(Duplication::Unique, detector.is_registry_duplicated(&shared_reg));
        assert_eq!(
            Duplication::Unique,
            detector.is_registry_value_duplicated(&shared_reg, "shared_val")
        );
        assert_eq!(hash_set![], detector.duplicate_games("game1"));
        assert_eq!(hash_set![], detector.duplicate_games("game2"));
        assert!(!detector.game_files.contains_key("game1"));
        assert!(!detector.game_registry.contains_key("game1"));
        assert!(!detector.game_registry_values.contains_key("game1"));

        // Removing a non-existent game is a no-op.
        assert_eq!(hash_set![], detector.remove_game("nonexistent"));

        // Re-add game1 and remove with refresh=false to verify cached counts are deferred.
        detector.add_game(
            &ScanInfo {
                game_name: s("game1"),
                found_files: hash_map! {
                    shared_file.clone(): ScannedFile::new(1, "h1").change_new(),
                },
                ..Default::default()
            },
            true,
        );
        assert_eq!(Duplication::Duplicate, detector.is_game_duplicated("game2"));

        let stale = detector.remove_game_and_refresh("game1", false);
        assert_eq!(hash_set![s("game2")], stale);
        assert_eq!(Duplication::Unique, detector.is_game_duplicated("game1"));
        assert_eq!(
            Duplication::Unique,
            detector.is_file_duplicated(&shared_file, &ScannedFile::default())
        );
        // Without refresh, game2's cached count was not recomputed yet.
        assert_eq!(Duplication::Duplicate, detector.is_game_duplicated("game2"));
    }

    #[test]
    fn re_adding_game_with_changed_files_updates_partners() {
        let mut detector = DuplicateDetector::default();

        let shared_a = StrictPath::from("shared_a.sav");
        let shared_b = StrictPath::from("shared_b.sav");
        let unique_c = StrictPath::from("unique_c.sav");

        detector.add_game(
            &ScanInfo {
                game_name: s("game1"),
                found_files: hash_map! {
                    shared_a.clone(): ScannedFile::new(1, "a").change_new(),
                    shared_b.clone(): ScannedFile::new(1, "b").change_new(),
                },
                ..Default::default()
            },
            true,
        );
        detector.add_game(
            &ScanInfo {
                game_name: s("game2"),
                found_files: hash_map! {
                    shared_a.clone(): ScannedFile::new(1, "a").change_new(),
                },
                ..Default::default()
            },
            true,
        );
        detector.add_game(
            &ScanInfo {
                game_name: s("game3"),
                found_files: hash_map! {
                    shared_b.clone(): ScannedFile::new(1, "b").change_new(),
                },
                ..Default::default()
            },
            true,
        );

        assert_eq!(hash_set![s("game2"), s("game3")], detector.duplicate_games("game1"));
        assert_eq!(Duplication::Duplicate, detector.is_game_duplicated("game3"));

        // Re-add game1 without shared_b and with a new unique_c.
        let stale = detector.add_game(
            &ScanInfo {
                game_name: s("game1"),
                found_files: hash_map! {
                    shared_a.clone(): ScannedFile::new(1, "a").change_new(),
                    unique_c.clone(): ScannedFile::new(1, "c").change_new(),
                },
                ..Default::default()
            },
            true,
        );

        assert_eq!(hash_set![s("game2"), s("game3")], stale);
        assert_eq!(hash_set![s("game2")], detector.duplicate_games("game1"));
        assert_eq!(hash_set![], detector.duplicate_games("game3"));
        assert_eq!(Duplication::Unique, detector.is_game_duplicated("game3"));
        assert_eq!(
            Duplication::Unique,
            detector.is_file_duplicated(&shared_b, &ScannedFile::default())
        );
        assert_eq!(Duplication::Duplicate, detector.is_game_duplicated("game1"));
        assert_eq!(Duplication::Duplicate, detector.is_game_duplicated("game2"));

        // Disabling game1 on re-add resolves the remaining duplication with game2.
        let stale = detector.add_game(
            &ScanInfo {
                game_name: s("game1"),
                found_files: hash_map! {
                    shared_a.clone(): ScannedFile::new(1, "a").change_new(),
                    unique_c: ScannedFile::new(1, "c").change_new(),
                },
                ..Default::default()
            },
            false,
        );

        assert_eq!(hash_set![s("game2")], stale);
        assert_eq!(Duplication::Resolved, detector.is_game_duplicated("game1"));
        assert_eq!(Duplication::Resolved, detector.is_game_duplicated("game2"));
        assert_eq!(Duplication::Resolved, detector.overall());
    }

    #[test]
    fn can_detect_registry_value_duplication() {
        let mut detector = DuplicateDetector::default();

        let reg = RegistryItem::from("HKEY_CURRENT_USER/Software/Game");
        let missing_reg = RegistryItem::from("HKEY_CURRENT_USER/Software/Missing");

        detector.add_game(
            &ScanInfo {
                game_name: s("game1"),
                found_registry_keys: hash_map! {
                    reg.clone(): ScannedRegistry::new()
                        .change_as(ScanChange::New)
                        .with_value("val_shared", ScanChange::New, false)
                        .with_value("val_only1", ScanChange::New, false),
                },
                ..Default::default()
            },
            true,
        );
        detector.add_game(
            &ScanInfo {
                game_name: s("game2"),
                found_registry_keys: hash_map! {
                    reg.clone(): ScannedRegistry::new()
                        .change_as(ScanChange::Different)
                        .with_value("val_shared", ScanChange::Different, false)
                        .with_value("val_only2", ScanChange::New, false),
                },
                ..Default::default()
            },
            true,
        );

        assert_eq!(
            Duplication::Duplicate,
            detector.is_registry_value_duplicated(&reg, "val_shared")
        );
        assert_eq!(
            hash_map! {
                s("game1"): DuplicateDetectorEntry { enabled: true, change: ScanChange::New },
                s("game2"): DuplicateDetectorEntry { enabled: true, change: ScanChange::Different },
            },
            detector.registry_value(&reg, "val_shared")
        );
        assert_eq!(
            Duplication::Unique,
            detector.is_registry_value_duplicated(&reg, "val_only1")
        );
        assert_eq!(
            Duplication::Unique,
            detector.is_registry_value_duplicated(&reg, "val_only2")
        );
        assert_eq!(
            Duplication::Unique,
            detector.is_registry_value_duplicated(&missing_reg, "val_shared")
        );
        assert_eq!(hash_map! {}, detector.registry_value(&missing_reg, "val_shared"));
        assert_eq!(
            Some(&hash_map! {
                reg.clone(): hash_set![s("val_shared"), s("val_only1")],
            }),
            detector.game_registry_values.get("game1")
        );
        assert_eq!(
            Some(&hash_map! {
                reg.clone(): hash_set![s("val_shared"), s("val_only2")],
            }),
            detector.game_registry_values.get("game2")
        );
        assert_eq!(hash_set![s("game2")], detector.duplicate_games("game1"));
        assert_eq!(hash_set![s("game1")], detector.duplicate_games("game2"));

        // Ignoring the shared registry key and value on game2 resolves duplication.
        detector.add_game(
            &ScanInfo {
                game_name: s("game2"),
                found_registry_keys: hash_map! {
                    reg.clone(): ScannedRegistry::new()
                        .ignored()
                        .change_as(ScanChange::Different)
                        .with_value("val_shared", ScanChange::Different, true),
                },
                ..Default::default()
            },
            true,
        );

        assert_eq!(
            Duplication::Resolved,
            detector.is_registry_value_duplicated(&reg, "val_shared")
        );
        assert_eq!(
            hash_map! {
                s("game1"): DuplicateDetectorEntry { enabled: true, change: ScanChange::New },
                s("game2"): DuplicateDetectorEntry { enabled: false, change: ScanChange::Removed },
            },
            detector.registry_value(&reg, "val_shared")
        );
        assert_eq!(
            Some(&hash_map! {
                reg.clone(): hash_set![s("val_shared")],
            }),
            detector.game_registry_values.get("game2")
        );
        assert_eq!(Duplication::Resolved, detector.is_game_duplicated("game1"));
        assert_eq!(Duplication::Resolved, detector.overall());
    }

    #[test]
    fn overall_and_duplicate_games_reflect_duplication_state() {
        let mut detector = DuplicateDetector::default();

        assert_eq!(Duplication::Unique, detector.overall());
        assert!(detector.overall().unique());
        assert!(detector.overall().resolved());
        assert_eq!(hash_set![], detector.duplicate_games("missing"));

        detector.add_game(
            &ScanInfo {
                game_name: s("g1"),
                found_files: hash_map! { "f1".into(): ScannedFile::new(1, "h1").change_new() },
                ..Default::default()
            },
            true,
        );
        detector.add_game(
            &ScanInfo {
                game_name: s("g2"),
                found_files: hash_map! { "f2".into(): ScannedFile::new(1, "h2").change_new() },
                ..Default::default()
            },
            true,
        );
        assert_eq!(Duplication::Unique, detector.overall());
        assert_eq!(hash_set![], detector.duplicate_games("g1"));

        // Introduce a resolved conflict between g1 and g2 (g2 disabled).
        detector.add_game(
            &ScanInfo {
                game_name: s("g2"),
                found_files: hash_map! { "f1".into(): ScannedFile::new(1, "h1").change_new() },
                ..Default::default()
            },
            false,
        );
        assert_eq!(Duplication::Resolved, detector.overall());
        assert!(!detector.overall().unique());
        assert!(detector.overall().resolved());
        assert_eq!(hash_set![s("g2")], detector.duplicate_games("g1"));
        assert_eq!(hash_set![s("g1")], detector.duplicate_games("g2"));

        // Introduce an unresolved conflict between g3 and g4; overall becomes Duplicate.
        detector.add_game(
            &ScanInfo {
                game_name: s("g3"),
                found_files: hash_map! { "f3".into(): ScannedFile::new(1, "h3").change_new() },
                ..Default::default()
            },
            true,
        );
        detector.add_game(
            &ScanInfo {
                game_name: s("g4"),
                found_files: hash_map! { "f3".into(): ScannedFile::new(1, "h3").change_new() },
                ..Default::default()
            },
            true,
        );
        assert_eq!(Duplication::Duplicate, detector.overall());
        assert!(!detector.overall().unique());
        assert!(!detector.overall().resolved());
        assert_eq!(hash_set![s("g4")], detector.duplicate_games("g3"));
        assert_eq!(hash_set![s("g3")], detector.duplicate_games("g4"));
    }

    #[test]
    fn clear_resets_per_game_tracking_maps() {
        let mut detector = DuplicateDetector::default();
        let reg = RegistryItem::from("HKEY_CURRENT_USER/Software/Game");
        detector.add_game(
            &ScanInfo {
                game_name: s("g1"),
                found_files: hash_map! { "f1".into(): ScannedFile::new(1, "h1").change_new() },
                found_registry_keys: hash_map! {
                    reg.clone(): ScannedRegistry::new()
                        .change_as(ScanChange::New)
                        .with_value_new("v1"),
                },
                ..Default::default()
            },
            true,
        );
        detector.clear();

        assert!(detector.files.is_empty());
        assert!(detector.registry.is_empty());
        assert!(detector.registry_values.is_empty());
        assert!(detector.game_files.is_empty());
        assert!(detector.game_registry.is_empty());
        assert!(detector.game_registry_values.is_empty());
        assert!(detector.game_duplicated_items.is_empty());
        assert_eq!(Duplication::Unique, detector.overall());
    }

    #[test]
    fn evaluate_and_overall_agree_when_three_games_have_disabled_and_removed_entries() {
        let mut detector = DuplicateDetector::default();
        // g1: enabled + Same (active)
        // g2: disabled + Same (inert)
        // g3: enabled + Removed (inert)
        // Only 1 active entry remains, so both per-file evaluation and overall status are Resolved.
        detector.add_game(
            &ScanInfo {
                game_name: s("g1"),
                found_files: hash_map! { "f1".into(): ScannedFile::new(1, "h1").change_as(ScanChange::Same) },
                ..Default::default()
            },
            true,
        );
        detector.add_game(
            &ScanInfo {
                game_name: s("g2"),
                found_files: hash_map! { "f1".into(): ScannedFile::new(1, "h1").change_as(ScanChange::Same) },
                ..Default::default()
            },
            false,
        );
        detector.add_game(
            &ScanInfo {
                game_name: s("g3"),
                found_files: hash_map! { "f1".into(): ScannedFile::new(1, "h1").change_as(ScanChange::Removed) },
                ..Default::default()
            },
            true,
        );

        assert_eq!(
            Duplication::Resolved,
            detector.is_file_duplicated(&"f1".into(), &ScannedFile::new(1, "h1")),
        );
        assert_eq!(Duplication::Resolved, detector.is_game_duplicated("g1"));
        assert_eq!(Duplication::Resolved, detector.overall());
    }

    #[test]
    fn adding_third_game_refreshes_existing_games_from_resolved_to_duplicate() {
        let mut detector = DuplicateDetector::default();
        let reg = RegistryItem::from("HKEY_CURRENT_USER/Software/Game");

        // g1 (enabled) and g2 (disabled) share a file, registry key, and registry value -> Resolved.
        detector.add_game(
            &ScanInfo {
                game_name: s("g1"),
                found_files: hash_map! { "f1".into(): ScannedFile::new(1, "h1").change_new() },
                found_registry_keys: hash_map! {
                    reg.clone(): ScannedRegistry::new()
                        .change_as(ScanChange::New)
                        .with_value_new("v1"),
                },
                ..Default::default()
            },
            true,
        );
        detector.add_game(
            &ScanInfo {
                game_name: s("g2"),
                found_files: hash_map! { "f1".into(): ScannedFile::new(1, "h1").change_new() },
                found_registry_keys: hash_map! {
                    reg.clone(): ScannedRegistry::new()
                        .change_as(ScanChange::New)
                        .with_value_new("v1"),
                },
                ..Default::default()
            },
            false,
        );
        assert_eq!(Duplication::Resolved, detector.is_game_duplicated("g1"));
        assert_eq!(Duplication::Resolved, detector.is_game_duplicated("g2"));

        // Adding g3 (enabled) turns those resolved duplicates into active duplicates for all games.
        let stale = detector.add_game(
            &ScanInfo {
                game_name: s("g3"),
                found_files: hash_map! { "f1".into(): ScannedFile::new(1, "h1").change_new() },
                found_registry_keys: hash_map! {
                    reg.clone(): ScannedRegistry::new()
                        .change_as(ScanChange::New)
                        .with_value_new("v1"),
                },
                ..Default::default()
            },
            true,
        );
        assert_eq!(hash_set![s("g1"), s("g2")], stale);
        assert_eq!(Duplication::Duplicate, detector.is_game_duplicated("g1"));
        assert_eq!(Duplication::Duplicate, detector.is_game_duplicated("g2"));
        assert_eq!(Duplication::Duplicate, detector.is_game_duplicated("g3"));
        assert_eq!(Duplication::Duplicate, detector.overall());
    }

    #[test]
    fn restore_mode_uses_redirected_target_path_for_duplication() {
        let mut detector = DuplicateDetector::default();

        // Two games with the same original_path restored to different Wine prefixes are unique.
        let key_a = StrictPath::from("backup-a/save.dat");
        let file_a = ScannedFile {
            original_path: Some(StrictPath::new(s("C:/users/steamuser/save.dat"))),
            redirected: Some(StrictPath::new(s("/prefixes/111/drive_c/users/steamuser/save.dat"))),
            change: ScanChange::New,
            ..Default::default()
        };
        let key_b = StrictPath::from("backup-b/save.dat");
        let file_b = ScannedFile {
            original_path: Some(StrictPath::new(s("C:/users/steamuser/save.dat"))),
            redirected: Some(StrictPath::new(s("/prefixes/222/drive_c/users/steamuser/save.dat"))),
            change: ScanChange::New,
            ..Default::default()
        };

        // Two games with different original_paths restored to the same redirected target collide.
        let key_c = StrictPath::from("backup-c/shared.dat");
        let file_c = ScannedFile {
            original_path: Some(StrictPath::new(s("C:/Users/Alice/shared.dat"))),
            redirected: Some(StrictPath::new(s("/shared/target/shared.dat"))),
            change: ScanChange::New,
            ..Default::default()
        };
        let key_d = StrictPath::from("backup-d/shared.dat");
        let file_d = ScannedFile {
            original_path: Some(StrictPath::new(s("C:/Users/Bob/shared.dat"))),
            redirected: Some(StrictPath::new(s("/shared/target/shared.dat"))),
            change: ScanChange::New,
            ..Default::default()
        };

        detector.add_game(
            &ScanInfo {
                game_name: s("game1"),
                found_files: hash_map! {
                    key_a.clone(): file_a.clone(),
                    key_c.clone(): file_c.clone(),
                },
                ..Default::default()
            },
            true,
        );
        detector.add_game(
            &ScanInfo {
                game_name: s("game2"),
                found_files: hash_map! {
                    key_b.clone(): file_b.clone(),
                    key_d.clone(): file_d.clone(),
                },
                ..Default::default()
            },
            true,
        );

        assert_eq!(Duplication::Unique, detector.is_file_duplicated(&key_a, &file_a));
        assert_eq!(Duplication::Unique, detector.is_file_duplicated(&key_b, &file_b));
        assert_eq!(Duplication::Duplicate, detector.is_file_duplicated(&key_c, &file_c));
        assert_eq!(Duplication::Duplicate, detector.is_file_duplicated(&key_d, &file_d));
        assert_eq!(Duplication::Duplicate, detector.is_game_duplicated("game1"));
        assert_eq!(Duplication::Duplicate, detector.is_game_duplicated("game2"));
        assert_eq!(Duplication::Duplicate, detector.overall());
    }

    #[test]
    fn evaluate_and_overall_agree_for_unknown_change() {
        let mut detector = DuplicateDetector::default();
        let file = ScannedFile::new(1, "h1");
        assert_eq!(ScanChange::Unknown, file.change());

        detector.add_game(
            &ScanInfo {
                game_name: s("g1"),
                found_files: hash_map! { "f1".into(): file.clone() },
                ..Default::default()
            },
            true,
        );
        detector.add_game(
            &ScanInfo {
                game_name: s("g2"),
                found_files: hash_map! { "f1".into(): file.clone() },
                ..Default::default()
            },
            true,
        );

        assert_eq!(Duplication::Duplicate, detector.is_file_duplicated(&"f1".into(), &file));
        assert_eq!(Duplication::Duplicate, detector.is_game_duplicated("g1"));
        assert_eq!(Duplication::Duplicate, detector.is_game_duplicated("g2"));
        assert_eq!(Duplication::Duplicate, detector.overall());
    }
}
