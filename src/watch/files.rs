//! Filesystem events are hints. Only the normal backup scan decides what to save.
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use super::{Config, Launchers, Manifest, Os, Root, SteamShortcuts, StrictPath, path_key, std_path_key};
use crate::{prelude::app_dir, scan::backup_candidates};

const QUIET: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, Default)]
pub struct Changes(Arc<Mutex<BTreeMap<String, Instant>>>);

impl Changes {
    pub fn pending(&self) -> Vec<String> {
        self.0.lock().unwrap().keys().cloned().collect()
    }

    pub fn ready(&self, now: Instant) -> Vec<String> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, last)| now.duration_since(**last) >= QUIET)
            .map(|(game, _)| game.clone())
            .collect()
    }

    // A write may have arrived between checking readiness and dispatch.
    pub fn consume(&self, game: &str, now: Instant) -> bool {
        let mut pending = self.0.lock().unwrap();
        if pending.get(game).is_none_or(|last| now.duration_since(*last) >= QUIET) {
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
        let mut targets = Targets::default();
        let base = app_dir();
        let destination = path_key(&config.backup.path, Os::HOST)?;
        let filter = &config.backup.filter;
        for (name, game) in manifest.processable_games() {
            if !(recent.contains(name) || backups.contains(name))
                || !config.is_game_enabled_for_backup(name)
                || filter.excludes(false, backups.contains(name), &game.cloud)
            {
                continue;
            }
            let candidates = backup_candidates(game, name, roots, &base, launchers, filter, None, shortcuts.get(name));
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
        let mut watcher = RecommendedWatcher::new(
            move |result: notify::Result<Event>| match result {
                Ok(event) => targets.record(event, &changes, |game, path| {
                    !filter.is_path_ignored(path) && !ignored.is_ignored(game, path)
                }),
                Err(error) => log::warn!("Unable to monitor game files: {error}"),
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
        Some(watcher)
    }
}

#[derive(Default)]
struct Targets {
    games: HashMap<String, BTreeSet<String>>,
    dirs: BTreeMap<PathBuf, RecursiveMode>,
}

impl Targets {
    fn add(&mut self, game: &str, path: &StrictPath, destination: &str) {
        let Some(key) = path_key(path, Os::HOST) else { return };
        let Ok(mut dir) = path.as_std_path_buf() else { return };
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
        self.games.entry(key).or_default().insert(game.to_owned());
    }

    fn record(&self, event: Event, changes: &Changes, included: impl Fn(&str, &StrictPath) -> bool) {
        if event.need_rescan() {
            log::warn!("File watcher lost events. Run a backup to check for missed changes.");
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
                            changes.0.lock().unwrap().insert(game.clone(), Instant::now());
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
    fn waits_for_quiet_per_game_and_rechecks_before_dispatch() {
        let changes = Changes::default();
        let now = Instant::now();
        changes
            .0
            .lock()
            .unwrap()
            .extend([("A".into(), now), ("B".into(), now + QUIET)]);
        assert_eq!(changes.ready(now + QUIET), ["A"]);
        changes.0.lock().unwrap().insert("A".into(), now + QUIET);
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
