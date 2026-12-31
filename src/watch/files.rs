//! Filesystem events are hints. Only the normal backup scan decides what to save.
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};

use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use super::{Config, Launchers, Manifest, Os, Root, SteamShortcuts, StrictPath, path_key, std_path_key};
use crate::{
    prelude::app_dir,
    scan::{SteamIndex, backup_candidates},
};

const QUIET: Duration = Duration::from_secs(10);

const MAX_WAIT: Duration = Duration::from_secs(60);

#[derive(Debug)]
struct Burst {
    first: Instant,
    last: Instant,
}

impl Burst {
    fn ready(&self, now: Instant) -> bool {
        now.duration_since(self.last) >= QUIET || now.duration_since(self.first) >= MAX_WAIT
    }
}

type Stamp = (SystemTime, u64);

fn stamp(path: &std::path::Path) -> Option<Stamp> {
    let meta = path.metadata().ok()?;
    meta.is_file().then_some((meta.modified().ok()?, meta.len()))
}

#[derive(Debug, Default)]
struct State {
    pending: BTreeMap<String, Burst>,
    files: HashMap<PathBuf, Stamp>,
    /// Games whose files were covered by the last check.
    games: BTreeSet<String>,
    checked: Option<Instant>,
    rescan: bool,
}

impl State {
    fn mark(&mut self, game: &str, now: Instant) {
        self.pending
            .entry(game.to_owned())
            .and_modify(|burst| burst.last = now)
            .or_insert(Burst { first: now, last: now });
    }
}

#[derive(Clone, Debug, Default)]
pub struct Changes(Arc<Mutex<State>>);

impl Changes {
    // Limit rebuilds on persistently failing backends so ticks can still dispatch backups.
    pub fn needs_rescan(&self, now: Instant) -> bool {
        let state = self.0.lock().unwrap();
        state.rescan && state.checked.is_none_or(|last| now.duration_since(last) >= MAX_WAIT)
    }

    pub fn pending(&self) -> Vec<String> {
        self.0.lock().unwrap().pending.keys().cloned().collect()
    }

    pub fn ready(&self, now: Instant) -> Vec<String> {
        self.0
            .lock()
            .unwrap()
            .pending
            .iter()
            .filter(|(_, burst)| burst.ready(now))
            .map(|(game, _)| game.clone())
            .collect()
    }

    // A write may have arrived between checking readiness and dispatch.
    pub fn consume(&self, game: &str, now: Instant) -> bool {
        let pending = &mut self.0.lock().unwrap().pending;
        if pending.get(game).is_none_or(|burst| burst.ready(now)) {
            pending.remove(game);
            true
        } else {
            false
        }
    }

    pub fn watch(
        &self,
        config: &Config,
        manifest: &Manifest,
        roots: &[Root],
        launchers: &Launchers,
        shortcuts: &SteamShortcuts,
        recent: &BTreeSet<String>,
        backups: &BTreeSet<String>,
    ) -> Option<RecommendedWatcher> {
        self.0.lock().unwrap().rescan = false;
        let mut targets = Targets::default();
        let base = app_dir();
        let destination = path_key(&config.backup.path, Os::HOST)?;
        let filter = &config.backup.filter;
        let games: Vec<_> = manifest
            .processable_games()
            .filter(|(name, game)| {
                (recent.contains(*name) || backups.contains(*name))
                    && config.is_game_enabled_for_backup(name)
                    && !filter.excludes(false, backups.contains(*name), &game.cloud)
            })
            .collect();
        let names: Vec<_> = games.iter().map(|(name, _)| name.to_string()).collect();
        let steam_index = SteamIndex::scan(roots, &base, &names, manifest, shortcuts);
        for (name, game) in games {
            let candidates = backup_candidates(
                game,
                name,
                roots,
                &base,
                launchers,
                filter,
                None,
                shortcuts.get(name),
                &steam_index,
            );
            for (paths, _) in candidates.matches(filter) {
                for path in paths {
                    if !filter.is_path_ignored(&path) && !config.backup.toggled_paths.is_ignored(name, &path) {
                        targets.add(name, &path, &destination);
                    }
                }
            }
        }
        let filter = filter.clone();
        let ignored = config.backup.toggled_paths.clone();
        let changes = self.clone();
        let dirs = std::mem::take(&mut targets.dirs);
        let paths = std::mem::take(&mut targets.paths);
        let mut watcher = RecommendedWatcher::new(
            move |result: notify::Result<Event>| match result {
                Ok(event) => targets.record(event, &changes, |game, path| {
                    !filter.is_path_ignored(path) && !ignored.is_ignored(game, path)
                }),
                Err(error) => {
                    log::warn!("Unable to monitor game files: {error}");
                    changes.0.lock().unwrap().rescan = true;
                }
            },
            notify::Config::default().with_follow_symlinks(false),
        )
        .map_err(|error| log::warn!("Unable to start file watcher: {error}"))
        .ok()?;
        for (dir, mode) in dirs {
            if let Err(error) = watcher.watch(&dir, mode) {
                log::warn!("Unable to watch {}: {error}", dir.display());
            }
        }
        self.reconcile(paths, names.into_iter().collect(), config);
        Some(watcher)
    }

    // Already on the index worker. Compare metadata without holding the callback lock.
    fn reconcile(&self, paths: BTreeMap<PathBuf, BTreeSet<String>>, watched: BTreeSet<String>, config: &Config) {
        // When we start to watch a game, its current files are the baseline.
        // Otherwise, a preview or enabling a game would lead to a backup without any changes.
        let known = self.0.lock().unwrap().games.clone();
        let mut files = HashMap::new();
        for (root, games) in paths {
            for entry in walkdir::WalkDir::new(root)
                .max_depth(100)
                .follow_root_links(false)
                .into_iter()
                .flatten()
            {
                if !entry.file_type().is_file() {
                    continue;
                }
                let path = entry.into_path();
                let Some(current) = stamp(&path) else { continue };
                files.insert(path.clone(), current);
                let changed = self.0.lock().unwrap().files.get(&path) != Some(&current);
                if changed {
                    let file = StrictPath::from(path);
                    for game in games.intersection(&known) {
                        if !config.backup.filter.is_path_ignored(&file)
                            && !config.backup.toggled_paths.is_ignored(game, &file)
                        {
                            self.0.lock().unwrap().mark(game, Instant::now());
                        }
                    }
                }
            }
        }
        let mut state = self.0.lock().unwrap();
        state.checked = Some(Instant::now());
        state.files = files;
        state.games = watched;
    }
}

#[derive(Default)]
struct Targets {
    games: HashMap<String, BTreeSet<String>>,
    paths: BTreeMap<PathBuf, BTreeSet<String>>,
    dirs: BTreeMap<PathBuf, RecursiveMode>,
}

impl Targets {
    fn add(&mut self, game: &str, path: &StrictPath, destination: &str) {
        let Some(key) = path_key(path, Os::HOST) else { return };
        let Ok(mut dir) = path.as_std_path_buf() else { return };
        let root = dir.clone();
        let recursive = path.is_dir();
        // Watch a file's parent so replacing it by rename keeps working.
        if !recursive && (!path.is_file() || !dir.pop()) {
            return;
        }
        let dest = std::path::Path::new(destination);
        let source = std::path::Path::new(&key);
        if dir.parent().is_none() || source.starts_with(dest) || (recursive && dest.starts_with(source)) {
            return;
        }
        let mode = self.dirs.entry(dir).or_insert(RecursiveMode::NonRecursive);
        if recursive {
            *mode = RecursiveMode::Recursive;
        }
        self.paths.entry(root).or_default().insert(game.to_owned());
        self.games.entry(key).or_default().insert(game.to_owned());
    }

    fn record(&self, event: Event, changes: &Changes, included: impl Fn(&str, &StrictPath) -> bool) {
        if event.need_rescan() {
            changes.0.lock().unwrap().rescan = true;
        }
        if !matches!(event.kind, EventKind::Create(_) | EventKind::Modify(_)) {
            return;
        }
        for path in event.paths {
            if !path.is_file() {
                continue;
            }
            let Some(key) = std_path_key(&path, Os::HOST) else {
                continue;
            };
            let file = StrictPath::from(path.as_path());
            let mut ancestor = key.as_str();
            loop {
                if let Some(games) = self.games.get(ancestor) {
                    for game in games {
                        if included(game, &file) {
                            let current = stamp(&path);
                            let mut state = changes.0.lock().unwrap();
                            state.mark(game, Instant::now());
                            if let Some(current) = current {
                                state.files.insert(path.clone(), current);
                            }
                        }
                    }
                }
                let Some((parent, _)) = ancestor.rsplit_once('/') else {
                    break;
                };
                ancestor = parent;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resource::manifest::Game;
    use notify::event::{AccessKind, ModifyKind, RemoveKind};
    use std::fs;

    #[test]
    fn continuous_writes_have_a_deadline_per_burst() {
        let changes = Changes::default();
        let start = Instant::now();
        for i in 0..3600 {
            let now = start + Duration::from_secs(i);
            if i % 5 == 0 {
                changes.0.lock().unwrap().mark("A", now);
            }
            if i % 65 == 60 {
                assert_eq!(changes.ready(now), ["A"]);
                assert!(changes.consume("A", now));
            } else {
                assert!(changes.ready(now).is_empty());
            }
        }
    }

    #[test]
    fn refresh_recovers_missed_writes_even_without_an_overflow_hint() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("slot");
        fs::write(&file, "old").unwrap();
        let changes = Changes::default();
        let config = Config::default();
        let refresh = || {
            changes.reconcile(
                [(tmp.path().to_owned(), ["A".into()].into())].into(),
                ["A".into()].into(),
                &config,
            )
        };
        refresh();
        assert!(changes.pending().is_empty());
        fs::write(&file, "missed").unwrap();
        refresh();
        assert_eq!(changes.pending(), ["A"]);
        assert!(changes.consume("A", Instant::now() + QUIET));
        Targets::default().record(
            Event::new(EventKind::Other).set_flag(notify::event::Flag::Rescan),
            &changes,
            |_, _| true,
        );
        assert!(changes.needs_rescan(Instant::now() + MAX_WAIT));
        refresh();
        assert!(changes.pending().is_empty());
        fs::remove_file(file).unwrap();
        refresh();
        assert!(changes.pending().is_empty());
    }

    #[test]
    fn newly_watched_games_are_not_pending_until_their_files_change() {
        let tmp = tempfile::tempdir().unwrap();
        let mut manifest = Manifest::default();
        for game in ["Old", "New", "Disabled", "Empty"] {
            let dir = tmp.path().join(game);
            fs::create_dir(&dir).unwrap();
            if game != "Empty" {
                fs::write(dir.join("slot1"), "old").unwrap();
            }
            manifest.0.insert(
                game.into(),
                Game {
                    files: [(format!("{}/slot*", StrictPath::from(dir).render()), Default::default())].into(),
                    ..Default::default()
                },
            );
        }
        let mut config = Config::default();
        config.backup.path = StrictPath::from(tmp.path().join("backups"));
        config.disable_game_for_backup("Disabled");

        let changes = Changes::default();
        // Drop each watcher so that only the refresh can detect changes.
        let refresh = |config: &Config, recent: &[&str]| {
            let watcher = changes.watch(
                config,
                &manifest,
                &[],
                &Launchers::default(),
                &SteamShortcuts::default(),
                &recent.iter().map(|x| x.to_string()).collect(),
                &BTreeSet::new(),
            );
            assert!(watcher.is_some());
        };

        refresh(&config, &["Old", "Disabled", "Empty"]);
        assert!(changes.pending().is_empty());

        // A preview finds another game, and the user enables one.
        config.enable_game_for_backup("Disabled");
        let all = ["Old", "New", "Disabled", "Empty"];
        refresh(&config, &all);
        assert!(changes.pending().is_empty());

        // Later changes still count, including new files.
        fs::write(tmp.path().join("New/slot1"), "changed").unwrap();
        fs::write(tmp.path().join("Disabled/slot2"), "new").unwrap();
        fs::write(tmp.path().join("Empty/slot1"), "new").unwrap();
        refresh(&config, &all);
        assert_eq!(changes.pending(), ["Disabled", "Empty", "New"]);
    }

    #[test]
    fn waits_for_quiet_per_game_and_rechecks_before_dispatch() {
        let changes = Changes::default();
        let now = Instant::now();
        changes.0.lock().unwrap().mark("A", now);
        changes.0.lock().unwrap().mark("B", now + QUIET);
        assert_eq!(changes.ready(now + QUIET), ["A"]);
        changes.0.lock().unwrap().mark("A", now + QUIET);
        assert!(!changes.consume("A", now + QUIET));
        assert_eq!(changes.ready(now + QUIET * 2), ["A", "B"]);
        assert!(changes.consume("A", now + QUIET * 2));
        assert_eq!(changes.pending(), ["B"]);
    }

    #[test]
    fn ignores_reads_removals_exclusions_and_unrelated_files() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("save");
        let other = tmp.path().join("other");
        fs::write(&file, "1").unwrap();
        fs::write(&other, "2").unwrap();
        let changes = Changes::default();
        let mut targets = Targets::default();
        targets.add("A", &StrictPath::from(file.clone()), "backups");
        let write = Event::new(EventKind::Modify(ModifyKind::Any));
        targets.record(write.clone().add_path(other), &changes, |_, _| true);
        targets.record(write.clone().add_path(file.clone()), &changes, |_, _| false);
        for kind in [EventKind::Access(AccessKind::Read), EventKind::Remove(RemoveKind::Any)] {
            targets.record(Event::new(kind).add_path(file.clone()), &changes, |_, _| true);
        }
        assert!(changes.pending().is_empty());
        for _ in 0..1000 {
            targets.record(write.clone().add_path(file.clone()), &changes, |_, _| true);
        }
        assert_eq!(changes.pending(), ["A"]);
    }

    #[test]
    fn rejects_overlapping_backup_and_save_trees() {
        let tmp = tempfile::tempdir().unwrap();
        let backup = StrictPath::from(tmp.path().join("backup"));
        let child = StrictPath::from(tmp.path().join("backup/game"));
        fs::create_dir_all(child.as_std_path_buf().unwrap()).unwrap();
        let dest = path_key(&backup, Os::HOST).unwrap();
        let mut targets = Targets::default();
        for path in [StrictPath::from(tmp.path()), backup, child] {
            targets.add("A", &path, &dest);
        }
        assert!(targets.dirs.is_empty());
    }

    #[test]
    fn native_watcher_handles_directory_and_replaced_file() {
        let tmp = tempfile::tempdir().unwrap();
        let saves = tmp.path().join("saves");
        fs::create_dir(&saves).unwrap();
        let file = saves.join("slot");
        fs::write(&file, "old").unwrap();
        let mut config = Config::default();
        config.backup.path = StrictPath::from(tmp.path().join("backups"));
        config.disable_game_for_backup("Disabled");
        let mut manifest = Manifest::default();
        for (game, path) in [
            ("Folder", &saves),
            ("File", &file),
            ("Disabled", &file),
            ("Unknown", &file),
        ] {
            manifest.0.insert(
                game.into(),
                Game {
                    files: [(StrictPath::from(path.clone()).render(), Default::default())].into(),
                    ..Default::default()
                },
            );
        }
        let changes = Changes::default();
        let _watcher = changes
            .watch(
                &config,
                &manifest,
                &[],
                &Launchers::default(),
                &SteamShortcuts::default(),
                &["File".into(), "Disabled".into()].into(),
                &["Folder".into()].into(),
            )
            .unwrap();
        let staged = tmp.path().join("new");
        fs::write(&staged, "new").unwrap();
        fs::rename(staged, file).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while changes.pending().len() < 2 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(changes.pending(), ["File", "Folder"]);
    }
}
