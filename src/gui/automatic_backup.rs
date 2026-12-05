use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use crate::prelude::StrictPath;

pub const POLL_INTERVAL: Duration = Duration::from_secs(2);
const EXIT_DELAY: Duration = Duration::from_secs(4);

#[derive(Clone, Debug)]
pub enum Event {
    Tick,
    Scanned {
        revision: u64,
        running: Option<BTreeSet<String>>,
    },
    Enable(bool),
    SetAddingGame(bool),
    ToggleGame(String),
    RemoveGame(String),
    Browse(String),
    ExecutablePicked {
        path: Option<PathBuf>,
        new_game: bool,
    },
    RemoveExecutable(String, StrictPath),
}

#[derive(Default)]
pub struct Monitor {
    pub scanning: bool,
    pub revision: u64,
    running: BTreeSet<String>,
    pending: BTreeMap<String, Instant>,
}

impl Monitor {
    pub fn reset(&mut self, game: Option<&str>) {
        self.revision += 1;
        if let Some(game) = game {
            self.running.remove(game);
            self.pending.remove(game);
        } else {
            self.running.clear();
            self.pending.clear();
        }
    }

    pub fn observe(&mut self, running: BTreeSet<String>, now: Instant) {
        for game in self.running.difference(&running) {
            self.pending.insert(game.clone(), now + EXIT_DELAY);
        }
        for game in &running {
            self.pending.remove(game);
        }
        for game in running.difference(&self.running) {
            log::info!("Game process detected: {game}");
        }
        self.running = running;
    }

    pub fn ready(&self, now: Instant) -> impl Iterator<Item = &String> {
        self.pending
            .iter()
            .filter(move |(_, ready)| **ready <= now)
            .map(|(game, _)| game)
    }

    pub fn consume(&mut self, game: &str) {
        self.pending.remove(game);
    }
}

pub(super) fn path_key(path: &Path) -> String {
    let path = path.to_string_lossy().replace('\\', "/").to_lowercase();
    if let Some(path) = path.strip_prefix("//?/unc/") {
        format!("//{path}")
    } else {
        path.strip_prefix("//?/").unwrap_or(&path).to_string()
    }
}

pub fn running_games(games: &BTreeMap<String, Vec<StrictPath>>) -> Option<BTreeSet<String>> {
    use sysinfo::{ProcessRefreshKind, RefreshKind, System, UpdateKind};

    let system = System::new_with_specifics(
        RefreshKind::nothing().with_processes(ProcessRefreshKind::nothing().with_exe(UpdateKind::Always)),
    );
    if system.processes().is_empty() {
        return None;
    }
    let paths: BTreeSet<_> = system
        .processes()
        .values()
        .filter_map(|process| process.exe())
        .filter(|path| path.is_absolute())
        .map(path_key)
        .collect();
    Some(
        games
            .iter()
            .filter(|(_, executables)| {
                executables.iter().any(|path| {
                    let path = Path::new(path.raw());
                    path.is_absolute() && paths.contains(&path_key(path))
                })
            })
            .map(|(game, _)| game.clone())
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_for_an_observed_exit_and_consumes_it_once() {
        let mut monitor = Monitor::default();
        let now = Instant::now();
        monitor.observe(BTreeSet::new(), now);
        assert_eq!(monitor.ready(now + EXIT_DELAY).count(), 0);

        monitor.observe(BTreeSet::from(["Example".into()]), now);
        monitor.observe(BTreeSet::new(), now + POLL_INTERVAL);
        assert_eq!(monitor.ready(now + EXIT_DELAY).count(), 0);
        let ready = now + POLL_INTERVAL + EXIT_DELAY;
        assert_eq!(monitor.ready(ready).next().map(String::as_str), Some("Example"));
        monitor.consume("Example");
        monitor.observe(BTreeSet::new(), ready);
        assert_eq!(monitor.ready(ready).count(), 0);
    }

    #[test]
    fn restart_or_config_edit_cancels_a_queued_backup() {
        let mut monitor = Monitor::default();
        let now = Instant::now();
        let running = BTreeSet::from(["One".into(), "Two".into(), "Three".into()]);
        monitor.observe(running, now);
        monitor.observe(BTreeSet::new(), now);
        assert_eq!(monitor.ready(now + EXIT_DELAY).count(), 3);

        monitor.observe(BTreeSet::from(["One".into()]), now + EXIT_DELAY);
        monitor.reset(Some("Two"));
        assert_eq!(
            monitor.ready(now + EXIT_DELAY).next().map(String::as_str),
            Some("Three")
        );
        monitor.reset(None);
        assert_eq!(monitor.ready(now + EXIT_DELAY).count(), 0);
    }
}
