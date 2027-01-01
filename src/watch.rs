use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    path::Path,
    time::{Duration, Instant},
};

use crate::{
    path::CommonPath,
    prelude::StrictPath,
    resource::{
        config::{Config, Root, Watch},
        manifest::{Game, GameFileEntry, GameLaunchEntry, Manifest, Os, Store, placeholder},
    },
    scan::{Launchers, SteamShortcut, SteamShortcuts},
};

pub const INDEX_REFRESH_INTERVAL: Duration = Duration::from_secs(60 * 5);

const IGNORED_HELPER_EXES: &[&str] = &[
    "unitycrashhandler32.exe",
    "unitycrashhandler64.exe",
    "crashpad_handler.exe",
    "crashpad_handler",
    "crashreportclient.exe",
    "crashreportclienteditor.exe",
    "ueprereqsetup_x64.exe",
    "ueprereqsetup_x86.exe",
    "dxsetup.exe",
    "vcredist_x64.exe",
    "vcredist_x86.exe",
    "vc_redist.x64.exe",
    "vc_redist.x86.exe",
];

#[derive(Clone, Debug)]
pub struct Monitor {
    revision: u64,
    exit_delay: Duration,
    running: BTreeSet<String>,
    pending: BTreeMap<String, Instant>,
}

impl Default for Monitor {
    fn default() -> Self {
        Self::new(Watch::default().exit_delay_duration())
    }
}

impl Monitor {
    pub fn new(exit_delay: Duration) -> Self {
        Self {
            revision: 0,
            exit_delay,
            running: BTreeSet::new(),
            pending: BTreeMap::new(),
        }
    }

    pub fn set_exit_delay(&mut self, exit_delay: Duration) {
        self.exit_delay = exit_delay;
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn reset(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.running.clear();
        self.pending.clear();
    }

    pub fn retain(&mut self, keep: impl Fn(&str) -> bool) {
        let prev_running = self.running.len();
        let prev_pending = self.pending.len();
        self.running.retain(|game| keep(game));
        self.pending.retain(|game, _| keep(game));
        if self.running.len() != prev_running || self.pending.len() != prev_pending {
            self.revision = self.revision.wrapping_add(1);
        }
    }

    pub fn observe(&mut self, running: BTreeSet<String>, now: Instant) {
        for game in self.running.difference(&running) {
            log::info!(
                "Game process exited; scheduling backup in {}s: {game}",
                self.exit_delay.as_secs()
            );
            self.pending.insert(game.clone(), now);
        }
        for game in &running {
            if self.pending.remove(game).is_some() {
                log::debug!("Game process restarted; cancelling pending backup: {game}");
            }
        }
        for game in running.difference(&self.running) {
            log::info!("Game process detected: {game}");
        }

        self.running = running;
    }

    pub fn ready(&self, now: Instant) -> Vec<String> {
        self.pending
            .iter()
            .filter(|(_, exited_at)| {
                now.checked_duration_since(**exited_at)
                    .is_some_and(|elapsed| elapsed >= self.exit_delay)
            })
            .map(|(game, _)| game.clone())
            .collect()
    }

    pub fn consume(&mut self, game: &str) {
        self.pending.remove(game);
    }

    pub fn running(&self) -> &BTreeSet<String> {
        &self.running
    }

    pub fn pending(&self) -> impl Iterator<Item = &str> {
        self.pending.keys().map(String::as_str)
    }
}

/// Convert a `StrictPath` into a normalized comparison key for matching process paths.
/// Uses `StrictPath`'s analysis/resolution for slashes, `~`, placeholders, and verbatim disk prefixes,
/// then strips Windows `//?/UNC/` prefixes and applies OS-appropriate case folding.
fn path_key(path: &StrictPath, os: Os) -> Option<String> {
    let resolved = if os == Os::HOST {
        path.interpret_nearest().or_else(|_| path.try_resolve()).ok()?
    } else {
        path.render()
    };
    let resolved_path = StrictPath::new(&resolved);
    if !resolved_path.is_absolute() {
        return None;
    }

    let rendered = resolved_path.render().replace('\\', "/");
    let stripped = if let Some(rest) = rendered
        .strip_prefix("//?/UNC/")
        .or_else(|| rendered.strip_prefix("//?/unc/"))
    {
        format!("//{rest}")
    } else {
        rendered
    };

    let trimmed = if stripped.len() > 1 && !stripped.ends_with(":/") {
        stripped.trim_end_matches('/')
    } else {
        stripped.as_str()
    };
    if trimmed.is_empty() {
        return None;
    }

    if os.is_case_sensitive() {
        Some(trimmed.to_string())
    } else {
        Some(trimmed.to_lowercase())
    }
}

fn std_path_key(path: &Path, os: Os) -> Option<String> {
    path_key(&StrictPath::from(path), os)
}

fn as_dir_key(key: &str) -> String {
    if key.ends_with('/') {
        key.to_string()
    } else {
        format!("{key}/")
    }
}

fn is_ignored_helper_exe(normalized_path: &str) -> bool {
    let Some(file_name) = normalized_path.rsplit('/').next() else {
        return false;
    };
    let lower = file_name.to_lowercase();
    IGNORED_HELPER_EXES.contains(&lower.as_str()) || lower.starts_with("unins")
}

fn launch_entries_match_os(entries: &[GameLaunchEntry], host_os: Os) -> bool {
    if entries.is_empty() {
        return true;
    }
    entries.iter().any(|entry| {
        if entry.when.is_empty() {
            return true;
        }
        entry.when.iter().any(|when| match when.os {
            None => true,
            Some(os) if os == host_os => true,
            // Linux commonly runs Windows games via Wine/Proton.
            Some(Os::Windows) if host_os == Os::Linux => true,
            _ => false,
        })
    })
}

fn is_app_bundle_path(normalized_path: &str) -> bool {
    normalized_path.to_lowercase().ends_with(".app")
}

fn is_windows_exe_path(normalized_path: &str) -> bool {
    normalized_path.to_lowercase().ends_with(".exe")
}

/// Extract the executable path from a Linux Wine/Proton `cmdline` argument.
/// Wine commonly packs the entire Windows command line (executable plus flags) into `argv[0]`.
#[cfg(any(target_os = "linux", test))]
fn extract_wine_cmd_path(arg: &str) -> &str {
    let mut trimmed = arg.trim();
    if let Some(rest) = trimmed.strip_prefix('"') {
        if let Some(end) = rest.find('"') {
            return &rest[..end];
        }
        trimmed = rest;
    }

    let bytes = trimmed.as_bytes();
    for i in 0..bytes.len().saturating_sub(3) {
        if bytes[i] == b'.'
            && bytes[i + 1].eq_ignore_ascii_case(&b'e')
            && bytes[i + 2].eq_ignore_ascii_case(&b'x')
            && bytes[i + 3].eq_ignore_ascii_case(&b'e')
        {
            let end = i + 4;
            if end == bytes.len() || bytes[end].is_ascii_whitespace() {
                return &trimmed[..end];
            }
        }
    }

    trimmed
}

/// Determine the Wine `drive_c/` directory for a Linux process from its environment variables.
/// Returns `None` when the process environment does not specify a Wine prefix (e.g. unreadable `/proc/<pid>/environ`).
#[cfg(any(target_os = "linux", test))]
fn linux_wine_drive_c_dir(environ: &[String]) -> Option<String> {
    let mut compat_data_path = None;
    let mut home = None;

    for env_entry in environ {
        if let Some(value) = env_entry.strip_prefix("WINEPREFIX=") {
            let value = value.trim();
            if value.starts_with('/') {
                let key = path_key(&StrictPath::new(value).joined("drive_c"), Os::Linux)?;
                return Some(as_dir_key(&key));
            }
        } else if let Some(value) = env_entry.strip_prefix("STEAM_COMPAT_DATA_PATH=") {
            let value = value.trim();
            if value.starts_with('/') {
                compat_data_path = Some(StrictPath::new(value).joined("pfx"));
            }
        } else if let Some(value) = env_entry.strip_prefix("HOME=") {
            let value = value.trim();
            if value.starts_with('/') {
                home = Some(StrictPath::new(value).joined(".wine"));
            }
        }
    }

    let prefix = compat_data_path.or(home)?;
    let key = path_key(&prefix.joined("drive_c"), Os::Linux)?;
    Some(as_dir_key(&key))
}

#[derive(Clone, Debug)]
struct DirTarget {
    /// Normalized directory path ending with `/`.
    dir: String,
    /// Canonical game name in the manifest.
    game: String,
}

#[derive(Clone, Debug, Default)]
pub struct Index {
    /// Target OS used when building and matching keys.
    /// Stored on the struct so unit tests can exercise other OS logic.
    host_os: Os,
    /// Normalized executable path -> canonical game names.
    exact_exes: HashMap<String, BTreeSet<String>>,
    /// Lowercased executable path -> canonical game names (used on Linux for Wine/Proton `.exe` matching).
    exact_exes_ci: HashMap<String, BTreeSet<String>>,
    /// macOS `.app/Contents/MacOS/` directories -> canonical game name, sorted longest path first.
    app_bundles: Vec<DirTarget>,
    /// Launcher-discovered install directories -> canonical game name, sorted longest path first.
    install_dirs: Vec<DirTarget>,
    /// Lowercased install directories -> canonical game name (used on Linux for Wine/Proton matching).
    install_dirs_ci: Vec<DirTarget>,
    /// `<wine-prefix>/drive_c/` directories (used on Linux as a fallback for `C:\` Wine paths when `WINEPREFIX` is unavailable).
    wine_drive_c_dirs: Vec<String>,
    /// Steam App ID -> canonical game name.
    steam_ids: HashMap<u32, String>,
    /// Canonical names of all games that have at least one detection target.
    watched_games: BTreeSet<String>,
}

fn file_entry_matches_os(entry: &GameFileEntry, host_os: Os) -> bool {
    if entry.when.is_empty() {
        return true;
    }
    entry.when.iter().any(|constraint| match constraint.os {
        None => true,
        Some(os) if os == host_os => true,
        Some(Os::Windows) if host_os == Os::Linux => true,
        _ => false,
    })
}

fn game_has_data_to_back_up(
    game: &Game,
    shortcut: Option<&SteamShortcut>,
    host_os: Os,
    has_steam_root: bool,
    has_wine_root: bool,
) -> bool {
    let has_files = game.files.values().any(|entry| file_entry_matches_os(entry, host_os));
    let has_registry = !game.registry.is_empty()
        && (host_os == Os::Windows || host_os == Os::Linux || has_wine_root || !game.wine_prefix.is_empty());
    let has_steam_data = has_steam_root && game.all_ids().steam(shortcut.map(|x| x.id)).next().is_some();

    has_files || has_registry || has_steam_data
}

impl Index {
    pub fn build(
        config: &Config,
        manifest: &Manifest,
        roots: &[Root],
        launchers: &Launchers,
        steam_shortcuts: &SteamShortcuts,
        existing_backups: &BTreeSet<String>,
        only_games: Option<&HashSet<String>>,
        include_disabled: bool,
    ) -> Self {
        Self::build_inner(
            Os::HOST,
            config,
            manifest,
            roots,
            launchers,
            steam_shortcuts,
            existing_backups,
            only_games,
            include_disabled,
        )
    }

    fn build_inner(
        host_os: Os,
        config: &Config,
        manifest: &Manifest,
        roots: &[Root],
        launchers: &Launchers,
        steam_shortcuts: &SteamShortcuts,
        existing_backups: &BTreeSet<String>,
        only_games: Option<&HashSet<String>>,
        include_disabled: bool,
    ) -> Self {
        let mut index = Self {
            host_os,
            ..Default::default()
        };
        let has_steam_root = roots.iter().any(|root| root.store() == Store::Steam);
        let has_wine_root = roots.iter().any(|root| root.store() == Store::OtherWine);

        let mut excluded_dirs = HashSet::new();
        for root in roots {
            if let Some(key) = path_key(root.path(), host_os) {
                excluded_dirs.insert(as_dir_key(&key));
            }
            if let Some(key) = path_key(&root.games_path(), host_os) {
                excluded_dirs.insert(as_dir_key(&key));
            }
        }
        if let Some(home) = CommonPath::Home.get()
            && let Some(key) = path_key(&StrictPath::new(home), host_os)
        {
            excluded_dirs.insert(as_dir_key(&key));
        }

        let mut install_dirs_by_game: HashMap<String, Vec<StrictPath>> = HashMap::new();
        let mut prefixes_by_game: HashMap<String, Vec<StrictPath>> = HashMap::new();

        for (game_name, entry) in launchers.all_games() {
            if let Some(install_dir) = &entry.install_dir {
                install_dirs_by_game
                    .entry(game_name.to_string())
                    .or_default()
                    .push(install_dir.clone());
            }
            if let Some(prefix) = &entry.prefix {
                prefixes_by_game
                    .entry(game_name.to_string())
                    .or_default()
                    .push(prefix.clone());
            }
        }

        for (game_name, shortcut) in steam_shortcuts.iter() {
            if let Some(start_dir) = &shortcut.start_dir {
                install_dirs_by_game
                    .entry(game_name.to_string())
                    .or_default()
                    .push(start_dir.clone());
            }
        }

        let mut seen_install_dirs: HashSet<(String, String)> = HashSet::new();
        let mut seen_app_bundles: HashSet<(String, String)> = HashSet::new();
        let mut seen_wine_prefixes: HashSet<String> = HashSet::new();

        for (game_name, game) in manifest.processable_games() {
            if let Some(allowed) = only_games
                && !allowed.contains(game_name)
            {
                continue;
            }
            if only_games.is_none() {
                if !include_disabled && !config.is_game_enabled_for_backup(game_name) {
                    log::trace!("[{game_name}] skipped from watch index: disabled for backup");
                    continue;
                }
                let has_backup = existing_backups.contains(game_name);
                if config
                    .backup
                    .filter
                    .excludes(false, has_backup, &game.cloud, || launchers.installed_stores(game_name))
                {
                    log::trace!("[{game_name}] skipped from watch index: excluded by cloud filter");
                    continue;
                }
            }

            let shortcut = steam_shortcuts.get(game_name);
            if !game_has_data_to_back_up(game, shortcut, host_os, has_steam_root, has_wine_root) {
                log::trace!("[{game_name}] skipped from watch index: no backupable save definitions");
                continue;
            }
            let mut game_has_target = false;

            for steam_id in game.all_ids().steam(shortcut.map(|x| x.id)) {
                index.steam_ids.entry(steam_id).or_insert_with(|| game_name.clone());
                game_has_target = true;
            }

            let game_install_dirs = install_dirs_by_game.get(game_name);

            let mut register_exe = |path: &StrictPath| {
                if let Some(key) = path_key(path, host_os) {
                    if host_os == Os::Mac && is_app_bundle_path(&key) {
                        // On macOS, `.app` bundle executables live under `Contents/MacOS/`.
                        let dir = format!("{}contents/macos/", as_dir_key(&key));
                        if seen_app_bundles.insert((dir.clone(), game_name.clone())) {
                            log::trace!("[{game_name}] registered macOS app bundle watch dir: {dir}");
                            index.app_bundles.push(DirTarget {
                                dir,
                                game: game_name.clone(),
                            });
                        }
                    } else {
                        log::trace!("[{game_name}] registered exact watch executable: {key}");
                        index
                            .exact_exes
                            .entry(key.clone())
                            .or_default()
                            .insert(game_name.clone());
                        if host_os == Os::Linux && is_windows_exe_path(&key) {
                            index
                                .exact_exes_ci
                                .entry(key.to_lowercase())
                                .or_default()
                                .insert(game_name.clone());
                        }
                    }
                    game_has_target = true;
                } else {
                    log::debug!(
                        "[{game_name}] ignoring non-absolute or unresolvable watch executable: '{}'",
                        path.raw()
                    );
                }
            };

            for (template, entries) in &game.launch {
                let template = template.trim();
                if template.is_empty() {
                    continue;
                }
                if !launch_entries_match_os(entries, host_os) {
                    log::trace!("[{game_name}] skipping launch entry for other OS: '{template}'");
                    continue;
                }

                if template.contains(placeholder::BASE) {
                    if let Some(dirs) = game_install_dirs {
                        for dir in dirs {
                            let expanded = template.replace(placeholder::BASE, &dir.render());
                            register_exe(&StrictPath::new(expanded));
                        }
                    } else {
                        log::trace!(
                            "[{game_name}] skipping <base> launch entry '{template}': no install directory found"
                        );
                    }
                } else {
                    register_exe(&StrictPath::new(template));
                }
            }

            if let Some(exe) = shortcut.and_then(|s| s.exe.as_ref()) {
                register_exe(exe);
            }

            if let Some(dirs) = game_install_dirs {
                for dir in dirs {
                    if let Some(key) = path_key(dir, host_os) {
                        let dir_key = as_dir_key(&key);
                        if excluded_dirs.contains(&dir_key) || dir_key == "/" || dir_key.ends_with(":/") {
                            log::debug!(
                                "[{game_name}] skipping install directory watch target (matches root/home): {dir_key}"
                            );
                            continue;
                        }
                        if seen_install_dirs.insert((dir_key.clone(), game_name.clone())) {
                            log::trace!("[{game_name}] registered install directory watch target: {dir_key}");
                            index.install_dirs.push(DirTarget {
                                dir: dir_key.clone(),
                                game: game_name.clone(),
                            });
                            if host_os == Os::Linux {
                                index.install_dirs_ci.push(DirTarget {
                                    dir: dir_key.to_lowercase(),
                                    game: game_name.clone(),
                                });
                            }
                            game_has_target = true;
                        }
                    }
                }
            }

            if host_os == Os::Linux {
                let wine_prefixes = prefixes_by_game
                    .get(game_name)
                    .into_iter()
                    .flatten()
                    .cloned()
                    .chain(game.wine_prefix.iter().map(StrictPath::new));

                for prefix in wine_prefixes {
                    let drive_c = prefix.joined("drive_c");
                    if let Some(key) = path_key(&drive_c, host_os) {
                        let dir_key = as_dir_key(&key);
                        if seen_wine_prefixes.insert(dir_key.clone()) {
                            log::trace!("[{game_name}] registered Wine drive_c watch dir: {dir_key}");
                            index.wine_drive_c_dirs.push(dir_key);
                        }
                    }
                }
            }

            if game_has_target {
                index.watched_games.insert(game_name.clone());
            }
        }

        // Longest path first so nested install directories match the most specific game.
        index.app_bundles.sort_by_key(|t| std::cmp::Reverse(t.dir.len()));
        index.install_dirs.sort_by_key(|t| std::cmp::Reverse(t.dir.len()));
        index.install_dirs_ci.sort_by_key(|t| std::cmp::Reverse(t.dir.len()));
        index.wine_drive_c_dirs.sort_by_key(|dir| std::cmp::Reverse(dir.len()));

        log::debug!(
            "Built watch index: {} games ({} exact exes, {} app bundles, {} install dirs, {} steam IDs)",
            index.watched_games.len(),
            index.exact_exes.len(),
            index.app_bundles.len(),
            index.install_dirs.len(),
            index.steam_ids.len(),
        );

        index
    }

    pub fn is_empty(&self) -> bool {
        self.watched_games.is_empty()
    }

    pub fn watched_game_count(&self) -> usize {
        self.watched_games.len()
    }

    pub fn contains(&self, game: &str) -> bool {
        self.watched_games.contains(game)
    }

    #[cfg_attr(not(any(windows, target_os = "linux", test)), allow(unused))]
    fn match_steam_id(&self, app_id: u32) -> Option<&str> {
        self.steam_ids.get(&app_id).map(String::as_str)
    }

    fn match_exe_path(&self, exe: &Path) -> Vec<String> {
        let Some(key) = std_path_key(exe, self.host_os) else {
            return vec![];
        };
        self.match_normalized_path(&key, false)
    }

    fn match_normalized_path(&self, key: &str, case_insensitive_fallback: bool) -> Vec<String> {
        let mut matched = BTreeSet::new();

        if let Some(games) = self.exact_exes.get(key) {
            for game in games {
                log::trace!("[{game}] matched running process via exact executable: {key}");
                matched.insert(game.clone());
            }
        }
        if case_insensitive_fallback && matched.is_empty() {
            let lower = key.to_lowercase();
            if let Some(games) = self.exact_exes_ci.get(&lower) {
                for game in games {
                    log::trace!("[{game}] matched running process via case-insensitive executable: {key}");
                    matched.insert(game.clone());
                }
            }
        }

        if matched.is_empty() && !is_ignored_helper_exe(key) {
            if self.host_os == Os::Mac {
                for target in &self.app_bundles {
                    if key.starts_with(&target.dir) {
                        log::trace!("[{}] matched running process via macOS app bundle: {key}", target.game);
                        matched.insert(target.game.clone());
                        break;
                    }
                }
            }

            if matched.is_empty() {
                for target in &self.install_dirs {
                    if key.starts_with(&target.dir) {
                        log::trace!("[{}] matched running process via install dir: {key}", target.game);
                        matched.insert(target.game.clone());
                        break;
                    }
                }
            }

            if matched.is_empty() && case_insensitive_fallback {
                let lower = key.to_lowercase();
                for target in &self.install_dirs_ci {
                    if lower.starts_with(&target.dir) {
                        log::trace!(
                            "[{}] matched running process via case-insensitive install dir: {key}",
                            target.game
                        );
                        matched.insert(target.game.clone());
                        break;
                    }
                }
            }
        } else if matched.is_empty()
            && log::log_enabled!(log::Level::Trace)
            && let Some(target) = self.install_dirs.iter().find(|t| key.starts_with(&t.dir))
        {
            log::trace!("[{}] ignored helper executable: {key}", target.game);
        }

        matched.into_iter().collect()
    }

    #[cfg(any(target_os = "linux", test))]
    fn match_linux_process(&self, exe: Option<&Path>, cmd: &[String], environ: &[String]) -> Vec<String> {
        let mut matched = BTreeSet::new();

        for env_entry in environ {
            if let Some(raw_id) = env_entry
                .strip_prefix("SteamAppId=")
                .or_else(|| env_entry.strip_prefix("STEAMAPPID="))
                .or_else(|| env_entry.strip_prefix("SteamGameId="))
                && let Ok(id) = raw_id.trim().parse::<u32>()
                && id > 0
            {
                match self.match_steam_id(id) {
                    Some(game) => {
                        log::trace!("[{game}] matched running process via Linux Steam env ({env_entry}), exe={exe:?}");
                        matched.insert(game.to_string());
                    }
                    None => {
                        log::trace!("Unmatched Linux Steam env ({env_entry}), exe={exe:?}");
                    }
                }
            }
        }

        if let Some(exe) = exe {
            for game in self.match_exe_path(exe) {
                matched.insert(game);
            }
        }

        for arg in cmd {
            let arg = extract_wine_cmd_path(arg);
            if let Some(rest) = arg
                .strip_prefix(r"Z:\")
                .or_else(|| arg.strip_prefix(r"z:\"))
                .or_else(|| arg.strip_prefix("Z:/"))
                .or_else(|| arg.strip_prefix("z:/"))
            {
                let unix_path = format!("/{}", rest.replace('\\', "/"));
                let mut arg_matched = false;
                if let Some(key) = path_key(&StrictPath::new(unix_path), Os::Linux) {
                    for game in self.match_normalized_path(&key, true) {
                        arg_matched = true;
                        matched.insert(game);
                    }
                }
                if !arg_matched {
                    log::trace!("Unmatched Linux Wine Z: cmd arg: {arg} (exe={exe:?})");
                }
            } else if let Some(rest) = arg
                .strip_prefix(r"C:\")
                .or_else(|| arg.strip_prefix(r"c:\"))
                .or_else(|| arg.strip_prefix("C:/"))
                .or_else(|| arg.strip_prefix("c:/"))
            {
                let rel = rest.replace('\\', "/");
                let mut arg_matched = false;
                let env_drive_c = linux_wine_drive_c_dir(environ);
                let drive_c_dirs: &[String] = match &env_drive_c {
                    Some(dir) => std::slice::from_ref(dir),
                    None => &self.wine_drive_c_dirs,
                };
                for drive_c_dir in drive_c_dirs {
                    let candidate = format!("{drive_c_dir}{rel}");
                    if let Some(key) = path_key(&StrictPath::new(candidate), Os::Linux) {
                        for game in self.match_normalized_path(&key, true) {
                            arg_matched = true;
                            matched.insert(game);
                        }
                    }
                }
                if !arg_matched {
                    log::trace!("Unmatched Linux Wine C: cmd arg: {arg} (exe={exe:?})");
                }
            } else if arg.starts_with('/') && is_windows_exe_path(arg) {
                let mut arg_matched = false;
                if let Some(key) = path_key(&StrictPath::new(arg), Os::Linux) {
                    for game in self.match_normalized_path(&key, true) {
                        arg_matched = true;
                        matched.insert(game);
                    }
                }
                if !arg_matched {
                    log::trace!("Unmatched Linux .exe cmd arg: {arg} (exe={exe:?})");
                }
            } else if arg.len() >= 3
                && arg.as_bytes()[0].is_ascii_alphabetic()
                && arg.as_bytes()[1] == b':'
                && matches!(arg.as_bytes()[2], b'\\' | b'/')
            {
                log::trace!("Unmatched Linux Wine drive cmd arg: {arg} (exe={exe:?})");
            }
        }

        matched.into_iter().collect()
    }
}

#[derive(Default)]
pub struct Scanner {
    system: sysinfo::System,
}

impl Scanner {
    pub fn new() -> Self {
        Self {
            system: sysinfo::System::new(),
        }
    }

    pub fn running_games(&mut self, index: &Index) -> Option<BTreeSet<String>> {
        use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, UpdateKind};

        if index.is_empty() {
            return Some(BTreeSet::new());
        }

        // On Unix, `fork` + `exec` reuses the same PID, so refresh always to avoid caching
        // pre-`exec` wrapper metadata. On Windows, new processes always get a new PID.
        #[cfg(target_os = "linux")]
        let refresh = ProcessRefreshKind::nothing()
            .with_exe(UpdateKind::Always)
            .with_cmd(UpdateKind::Always)
            .with_environ(UpdateKind::Always);
        #[cfg(all(not(target_os = "linux"), not(windows)))]
        let refresh = ProcessRefreshKind::nothing().with_exe(UpdateKind::Always);
        #[cfg(windows)]
        let refresh = ProcessRefreshKind::nothing().with_exe(UpdateKind::OnlyIfNotSet);

        self.system
            .refresh_processes_specifics(ProcessesToUpdate::All, true, refresh);

        // Track whether *any* process yielded an executable path (Ludusavi itself should always appear).
        // Returning `None` when none are readable prevents a transient OS/permission failure from
        // falsely marking still-running games as exited (unlike `detected.is_empty()`, which is normal
        // when no watched games are running).
        let mut observed_any_exe = false;
        let mut detected = BTreeSet::new();

        for process in self.system.processes().values() {
            let exe = process.exe().filter(|path| path.is_absolute());
            if exe.is_some() {
                observed_any_exe = true;
            }

            #[cfg(target_os = "linux")]
            {
                let cmd: Vec<String> = process.cmd().iter().map(|s| s.to_string_lossy().into_owned()).collect();
                let environ: Vec<String> = process
                    .environ()
                    .iter()
                    .map(|s| s.to_string_lossy().into_owned())
                    .collect();
                let games = index.match_linux_process(exe, &cmd, &environ);
                if !games.is_empty() {
                    log::trace!(
                        "Linux pid={} matched [{}]: exe={exe:?}, cmd={cmd:?}",
                        process.pid(),
                        games.join(", ")
                    );
                    detected.extend(games);
                }
            }

            #[cfg(not(target_os = "linux"))]
            if let Some(exe) = exe {
                for game in index.match_exe_path(exe) {
                    detected.insert(game);
                }
            }
        }

        #[cfg(windows)]
        if let Some(app_id) = active_windows_steam_app_id()
            && let Some(game) = index.match_steam_id(app_id)
        {
            log::trace!("[{game}] matched running game via Windows Steam RunningAppID={app_id}");
            detected.insert(game.to_string());
        }

        if !observed_any_exe {
            log::warn!("Process scan failed: unable to read any process executable paths");
            return None;
        }

        Some(detected)
    }
}

#[cfg(windows)]
fn active_windows_steam_app_id() -> Option<u32> {
    let hkcu = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
    let steam_key = hkcu.open_subkey(r"Software\Valve\Steam").ok()?;
    let app_id: u32 = steam_key.get_value("RunningAppID").ok()?;
    (app_id > 0).then_some(app_id)
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::resource::{
        config::CustomGame,
        manifest::{Game, GameFileEntry, GameLaunchConstraint},
    };

    const TEST_POLL_INTERVAL: Duration = Duration::from_secs(2);
    const TEST_EXIT_DELAY: Duration = Duration::from_secs(4);

    #[test]
    fn monitor_waits_for_exit_delay_and_consumes_once() {
        let mut monitor = Monitor::new(TEST_EXIT_DELAY);
        let now = Instant::now();

        monitor.observe(BTreeSet::new(), now);
        assert!(monitor.ready(now + TEST_EXIT_DELAY).is_empty());

        monitor.observe(BTreeSet::from(["Example".into()]), now);
        monitor.observe(BTreeSet::new(), now + TEST_POLL_INTERVAL);
        assert!(monitor.ready(now + TEST_EXIT_DELAY).is_empty());

        let ready_at = now + TEST_POLL_INTERVAL + TEST_EXIT_DELAY;
        assert_eq!(monitor.ready(ready_at), vec!["Example".to_string()]);
        monitor.consume("Example");
        assert!(monitor.ready(ready_at).is_empty());
    }

    #[test]
    fn monitor_restart_or_reset_cancels_pending_backup() {
        let mut monitor = Monitor::new(TEST_EXIT_DELAY);
        let now = Instant::now();

        monitor.observe(BTreeSet::from(["One".into(), "Two".into()]), now);
        monitor.observe(BTreeSet::new(), now);
        assert_eq!(monitor.ready(now + TEST_EXIT_DELAY).len(), 2);

        monitor.observe(BTreeSet::from(["One".into()]), now + TEST_EXIT_DELAY);
        assert_eq!(monitor.ready(now + TEST_EXIT_DELAY), vec!["Two".to_string()]);

        monitor.reset();
        assert!(monitor.ready(now + TEST_EXIT_DELAY).is_empty());
    }

    #[test]
    fn index_matches_manifest_launch_and_install_dir_and_ignores_helpers() {
        let temp = tempfile::tempdir().unwrap();
        let install_dir = temp.path().join("MyGame");
        std::fs::create_dir_all(install_dir.join("Binaries")).unwrap();

        let mut manifest = Manifest::default();
        manifest.0.insert(
            "My Game".to_string(),
            Game {
                files: BTreeMap::from([("<base>/save.dat".to_string(), GameFileEntry::default())]),
                launch: BTreeMap::from([(
                    "<base>/MyGame.exe".to_string(),
                    vec![GameLaunchEntry {
                        when: BTreeSet::from([GameLaunchConstraint { os: Some(Os::HOST) }]),
                    }],
                )]),
                ..Default::default()
            },
        );

        let config = Config::default();
        let launchers = Launchers::scan_dirs(&[], &manifest, &[]);
        let shortcuts = SteamShortcuts::with(
            "My Game",
            crate::scan::SteamShortcut {
                id: 12345,
                start_dir: Some(StrictPath::from(install_dir.clone())),
                exe: None,
            },
        );

        let index = Index::build(
            &config,
            &manifest,
            &[],
            &launchers,
            &shortcuts,
            &BTreeSet::new(),
            None,
            false,
        );
        assert_eq!(index.match_steam_id(12345), Some("My Game"));
        assert_eq!(index.match_exe_path(&install_dir.join("MyGame.exe")), vec!["My Game"]);
        assert_eq!(
            index.match_exe_path(&install_dir.join("Binaries").join("RealGame.exe")),
            vec!["My Game"]
        );
        assert!(
            index
                .match_exe_path(&install_dir.join("UnityCrashHandler64.exe"))
                .is_empty()
        );
        assert!(index.match_exe_path(&install_dir.join("unins000.exe")).is_empty());
    }

    #[test]
    fn index_matches_macos_app_bundles_under_contents_macos_only() {
        let mut config = Config::default();
        config.custom_games.push(CustomGame {
            name: "Mac Game".to_string(),
            files: vec!["/Users/test/save.dat".to_string()],
            executables: vec!["/Applications/Mac Game.app".to_string()],
            ..Default::default()
        });
        let manifest = Manifest::default().with_extensions(&config);
        let index = Index::build_inner(
            Os::Mac,
            &config,
            &manifest,
            &[],
            &Launchers::default(),
            &SteamShortcuts::default(),
            &BTreeSet::new(),
            None,
            false,
        );

        assert_eq!(
            index.match_exe_path(Path::new("/Applications/Mac Game.app/Contents/MacOS/MacGame")),
            vec!["Mac Game"]
        );
        assert_eq!(
            index.match_exe_path(Path::new("/applications/mac game.app/contents/macos/macgame")),
            vec!["Mac Game"]
        );
        assert!(
            index
                .match_exe_path(Path::new(
                    "/Applications/Mac Game.app/Contents/Frameworks/Helper.framework/Helper"
                ))
                .is_empty()
        );
        assert!(
            index
                .match_exe_path(Path::new("/Applications/Mac Game.app/Contents/MacOS/crashpad_handler"))
                .is_empty()
        );
    }

    #[test]
    fn index_matches_linux_proton_steam_env_and_wine_cmd() {
        let mut config = Config::default();
        config.custom_games.push(CustomGame {
            name: "Wine Game".to_string(),
            files: vec!["/home/user/save.dat".to_string()],
            executables: vec!["/games/WineGame/Game.exe".to_string()],
            ..Default::default()
        });
        let mut manifest = Manifest::default().with_extensions(&config);
        manifest.0.insert(
            "Steam Game".to_string(),
            Game {
                files: BTreeMap::from([("<base>/save.dat".to_string(), GameFileEntry::default())]),
                steam: crate::resource::manifest::SteamMetadata { id: Some(420) },
                ..Default::default()
            },
        );

        let index = Index::build_inner(
            Os::Linux,
            &config,
            &manifest,
            &[],
            &Launchers::default(),
            &SteamShortcuts::default(),
            &BTreeSet::new(),
            None,
            false,
        );

        assert_eq!(
            index.match_linux_process(
                Some(Path::new("/usr/bin/wine64-preloader")),
                &[r"Z:\games\WineGame\game.exe".to_string()],
                &[],
            ),
            vec!["Wine Game"]
        );
        assert_eq!(
            index.match_linux_process(
                Some(Path::new("/usr/bin/wine64-preloader")),
                &[],
                &["SteamAppId=420".to_string()],
            ),
            vec!["Steam Game"]
        );
        assert_eq!(
            index.match_linux_process(
                Some(Path::new("/usr/bin/wine64-preloader")),
                &[],
                &["STEAMAPPID=420".to_string()],
            ),
            vec!["Steam Game"]
        );
    }

    #[test]
    fn scanner_detects_running_current_executable() {
        let temp = tempfile::tempdir().unwrap();
        let current_exe = std::env::current_exe().unwrap();
        let nonexistent_exe = temp.path().join("not-running-game.exe");

        let mut config = Config::default();
        config.custom_games.push(CustomGame {
            name: "Running Game".to_string(),
            files: vec![temp.path().join("save1.txt").to_string_lossy().into_owned()],
            executables: vec![current_exe.to_string_lossy().into_owned()],
            ..Default::default()
        });
        config.custom_games.push(CustomGame {
            name: "Stopped Game".to_string(),
            files: vec![temp.path().join("save2.txt").to_string_lossy().into_owned()],
            executables: vec![nonexistent_exe.to_string_lossy().into_owned()],
            ..Default::default()
        });
        let manifest = Manifest::default().with_extensions(&config);
        let index = Index::build(
            &config,
            &manifest,
            &[],
            &Launchers::default(),
            &SteamShortcuts::default(),
            &BTreeSet::new(),
            None,
            false,
        );

        let mut scanner = Scanner::new();
        let running = scanner.running_games(&index).unwrap();
        assert!(running.contains("Running Game"));
        assert!(!running.contains("Stopped Game"));
    }

    #[test]
    fn index_skips_unbackupable_and_cloud_filtered_games() {
        use crate::resource::manifest::{CloudMetadata, GameFileConstraint, SteamMetadata};

        let mut manifest = Manifest::default();
        manifest.0.insert(
            "Steam Only No Files".to_string(),
            Game {
                steam: SteamMetadata { id: Some(100) },
                ..Default::default()
            },
        );
        manifest.0.insert(
            "Other OS Only".to_string(),
            Game {
                files: BTreeMap::from([(
                    "/Users/test/save.dat".to_string(),
                    GameFileEntry {
                        when: BTreeSet::from([GameFileConstraint {
                            os: Some(Os::Mac),
                            store: None,
                        }]),
                        ..Default::default()
                    },
                )]),
                steam: SteamMetadata { id: Some(200) },
                ..Default::default()
            },
        );
        manifest.0.insert(
            "Cloud Filtered".to_string(),
            Game {
                files: BTreeMap::from([("<base>/save.dat".to_string(), GameFileEntry::default())]),
                steam: SteamMetadata { id: Some(300) },
                cloud: CloudMetadata {
                    steam: true,
                    ..Default::default()
                },
                ..Default::default()
            },
        );

        let mut config = Config::default();
        config.backup.filter.cloud.exclude = true;
        config.backup.filter.cloud.steam = true;

        // Without Steam root and without existing backup, all three are excluded on Windows.
        let index = Index::build_inner(
            Os::Windows,
            &config,
            &manifest,
            &[],
            &Launchers::default(),
            &SteamShortcuts::default(),
            &BTreeSet::new(),
            None,
            false,
        );
        assert!(index.is_empty());

        // With a Steam root and an existing backup for "Cloud Filtered", the two applicable games are watched.
        let steam_root = vec![Root::Steam(crate::resource::config::root::Steam {
            path: StrictPath::new("C:/Steam"),
        })];
        let existing = BTreeSet::from(["Cloud Filtered".to_string()]);
        let index = Index::build_inner(
            Os::Windows,
            &config,
            &manifest,
            &steam_root,
            &Launchers::default(),
            &SteamShortcuts::default(),
            &existing,
            None,
            false,
        );
        assert_eq!(index.match_steam_id(100), Some("Steam Only No Files"));
        assert_eq!(index.match_steam_id(200), Some("Other OS Only"));
        assert_eq!(index.match_steam_id(300), Some("Cloud Filtered"));
    }

    #[test]
    fn index_cloud_filter_checks_which_store_a_game_is_installed_from() {
        use crate::resource::manifest::CloudMetadata;

        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("Cloud Game")).unwrap();

        let mut manifest = Manifest::default();
        manifest.0.insert(
            "Cloud Game".to_string(),
            Game {
                files: BTreeMap::from([("<base>/save.dat".to_string(), GameFileEntry::default())]),
                cloud: CloudMetadata {
                    gog: true,
                    ..Default::default()
                },
                ..Default::default()
            },
        );

        let mut config = Config::default();
        config.backup.filter.cloud.exclude = true;
        config.backup.filter.cloud.gog = true;

        for (store, watched) in [(Store::Gog, false), (Store::Uplay, true)] {
            let roots = vec![Root::new(StrictPath::from(tmp.path()), store)];
            let launchers = Launchers::scan_dirs(&roots, &manifest, &["Cloud Game".to_string()]);
            let index = Index::build(
                &config,
                &manifest,
                &roots,
                &launchers,
                &SteamShortcuts::default(),
                &BTreeSet::new(),
                None,
                false,
            );
            assert_eq!(watched, index.contains("Cloud Game"), "{store:?}");
        }
    }

    #[test]
    fn index_include_disabled_still_respects_cloud_filter() {
        use crate::resource::manifest::{CloudMetadata, SteamMetadata};

        let mut manifest = Manifest::default();
        manifest.0.insert(
            "Disabled Local".to_string(),
            Game {
                files: BTreeMap::from([("<base>/save.dat".to_string(), GameFileEntry::default())]),
                steam: SteamMetadata { id: Some(100) },
                ..Default::default()
            },
        );
        manifest.0.insert(
            "Enabled Cloud".to_string(),
            Game {
                files: BTreeMap::from([("<base>/save.dat".to_string(), GameFileEntry::default())]),
                steam: SteamMetadata { id: Some(200) },
                cloud: CloudMetadata {
                    steam: true,
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        manifest.0.insert(
            "Disabled Cloud".to_string(),
            Game {
                files: BTreeMap::from([("<base>/save.dat".to_string(), GameFileEntry::default())]),
                steam: SteamMetadata { id: Some(300) },
                cloud: CloudMetadata {
                    steam: true,
                    ..Default::default()
                },
                ..Default::default()
            },
        );

        let mut config = Config::default();
        config.disable_game_for_backup("Disabled Local");
        config.disable_game_for_backup("Disabled Cloud");
        config.backup.filter.cloud.exclude = true;
        config.backup.filter.cloud.steam = true;

        let default_index = Index::build_inner(
            Os::Windows,
            &config,
            &manifest,
            &[],
            &Launchers::default(),
            &SteamShortcuts::default(),
            &BTreeSet::new(),
            None,
            false,
        );
        assert!(default_index.is_empty());

        let include_disabled_index = Index::build_inner(
            Os::Windows,
            &config,
            &manifest,
            &[],
            &Launchers::default(),
            &SteamShortcuts::default(),
            &BTreeSet::new(),
            None,
            true,
        );
        assert_eq!(include_disabled_index.match_steam_id(100), Some("Disabled Local"));
        assert_eq!(include_disabled_index.match_steam_id(200), None);
        assert_eq!(include_disabled_index.match_steam_id(300), None);

        let explicit = HashSet::from(["Disabled Cloud".to_string()]);
        let explicit_index = Index::build_inner(
            Os::Windows,
            &config,
            &manifest,
            &[],
            &Launchers::default(),
            &SteamShortcuts::default(),
            &BTreeSet::new(),
            Some(&explicit),
            false,
        );
        assert_eq!(explicit_index.match_steam_id(300), Some("Disabled Cloud"));
    }

    #[test]
    fn index_matches_linux_wine_drive_c_from_launcher_and_custom_prefix() {
        let tmp = tempfile::tempdir().unwrap();
        let games_json = serde_json::json!([
            {
                "gameid": "launcher-wine",
                "title": "Launcher Wine Game",
                "path": "/prefixes/LauncherPfx/drive_c/Program Files/LauncherGame/Play.exe",
                "prefix": "/prefixes/LauncherPfx"
            }
        ]);
        std::fs::write(tmp.path().join("games.json"), games_json.to_string()).unwrap();

        let mut config = Config::default();
        config.custom_games.push(CustomGame {
            name: "Custom Wine Game".to_string(),
            files: vec!["/home/user/save.dat".to_string()],
            wine_prefix: vec!["/prefixes/CustomPfx".to_string()],
            executables: vec!["/prefixes/CustomPfx/drive_c/Games/Custom/Game.exe".to_string()],
            ..Default::default()
        });
        let mut manifest = Manifest::default().with_extensions(&config);
        manifest.0.insert(
            "Launcher Wine Game".to_string(),
            Game {
                files: BTreeMap::from([("<base>/save.dat".to_string(), GameFileEntry::default())]),
                ..Default::default()
            },
        );

        let title_finder = crate::scan::TitleFinder::new(&config, manifest.clone(), BTreeSet::new());
        let launchers = Launchers::scan(
            &[Root::new(StrictPath::from(tmp.path()), Store::Faugus)],
            &manifest,
            &[],
            &title_finder,
            None,
        );

        let index = Index::build_inner(
            Os::Linux,
            &config,
            &manifest,
            &[],
            &launchers,
            &SteamShortcuts::default(),
            &BTreeSet::new(),
            None,
            false,
        );

        // Launcher-provided Wine prefix (case-insensitive, backslash and forward slash).
        assert_eq!(
            index.match_linux_process(None, &[r"C:\Program Files\LauncherGame\PLAY.EXE".to_string()], &[]),
            vec!["Launcher Wine Game"],
        );
        assert_eq!(
            index.match_linux_process(None, &["c:/program files/launchergame/play.exe".to_string()], &[]),
            vec!["Launcher Wine Game"],
        );
        assert_eq!(
            index.match_linux_process(None, &[r#""C:\Program Files\LauncherGame\play.exe""#.to_string()], &[],),
            vec!["Launcher Wine Game"],
        );

        // Custom game `wine_prefix` (case-insensitive, backslash, forward slash, and quoted).
        assert_eq!(
            index.match_linux_process(None, &[r"C:\Games\Custom\GAME.EXE".to_string()], &[]),
            vec!["Custom Wine Game"],
        );
        assert_eq!(
            index.match_linux_process(None, &["c:/games/custom/game.exe".to_string()], &[]),
            vec!["Custom Wine Game"],
        );
        assert_eq!(
            index.match_linux_process(None, &[r#""c:\games\custom\Game.exe""#.to_string()], &[]),
            vec!["Custom Wine Game"],
        );
    }

    #[test]
    fn index_matches_linux_wine_cmd_with_embedded_args_and_ignores_helpers() {
        let tmp = tempfile::tempdir().unwrap();
        let games_json = serde_json::json!([
            {
                "gameid": "space-game",
                "title": "Space Game",
                "path": "/games/My Game/Game.exe",
                "prefix": "/prefixes/SpacePfx"
            }
        ]);
        std::fs::write(tmp.path().join("games.json"), games_json.to_string()).unwrap();

        let mut config = Config::default();
        config.custom_games.push(CustomGame {
            name: "Exact Exe Game".to_string(),
            files: vec!["/home/user/save.dat".to_string()],
            executables: vec!["/games/sub.exe.dir/Exact.exe".to_string()],
            ..Default::default()
        });
        let mut manifest = Manifest::default().with_extensions(&config);
        manifest.0.insert(
            "Space Game".to_string(),
            Game {
                files: BTreeMap::from([("<base>/save.dat".to_string(), GameFileEntry::default())]),
                ..Default::default()
            },
        );

        let title_finder = crate::scan::TitleFinder::new(&config, manifest.clone(), BTreeSet::new());
        let launchers = Launchers::scan(
            &[Root::new(StrictPath::from(tmp.path()), Store::Faugus)],
            &manifest,
            &[],
            &title_finder,
            None,
        );
        let index = Index::build_inner(
            Os::Linux,
            &config,
            &manifest,
            &[],
            &launchers,
            &SteamShortcuts::default(),
            &BTreeSet::new(),
            None,
            false,
        );

        // Unquoted and quoted Wine argv[0] with embedded flags and spaces in the path.
        assert_eq!(
            index.match_linux_process(
                None,
                &[r#"Z:\games\My Game\Game.exe -dx11 --other "C:\foo.exe""#.to_string()],
                &[],
            ),
            vec!["Space Game"],
        );
        assert_eq!(
            index.match_linux_process(None, &[r#""Z:\games\My Game\Game.exe" -dx11"#.to_string()], &[]),
            vec!["Space Game"],
        );
        assert_eq!(
            index.match_linux_process(None, &[r"Z:\games\sub.exe.dir\Exact.exe -fullscreen".to_string()], &[],),
            vec!["Exact Exe Game"],
        );
        assert_eq!(
            index.match_linux_process(None, &["/games/sub.exe.dir/Exact.exe -dx11".to_string()], &[]),
            vec!["Exact Exe Game"],
        );
        assert_eq!(
            index.match_linux_process(None, &[r#""/games/sub.exe.dir/Exact.exe" -dx11"#.to_string()], &[]),
            vec!["Exact Exe Game"],
        );

        // Helper executable with embedded arguments (including `/` in flag values) is still ignored.
        assert!(
            index
                .match_linux_process(
                    None,
                    &[r"Z:\games\My Game\UnityCrashHandler64.exe --database=/tmp/crash".to_string()],
                    &[],
                )
                .is_empty()
        );
        assert!(
            index
                .match_linux_process(
                    None,
                    &[r#""Z:\games\My Game\UnityCrashHandler64.exe" --database=/tmp/crash"#.to_string()],
                    &[],
                )
                .is_empty()
        );
    }

    #[test]
    fn index_scopes_linux_wine_drive_c_matching_by_wineprefix_env() {
        let mut config = Config::default();
        config.custom_games.push(CustomGame {
            name: "Game A".to_string(),
            files: vec!["/home/user/save_a.dat".to_string()],
            wine_prefix: vec!["/prefixes/PfxA".to_string()],
            executables: vec!["/prefixes/PfxA/drive_c/Games/Shared/Play.exe".to_string()],
            ..Default::default()
        });
        config.custom_games.push(CustomGame {
            name: "Game B".to_string(),
            files: vec!["/home/user/save_b.dat".to_string()],
            wine_prefix: vec!["/prefixes/PfxB".to_string()],
            executables: vec!["/prefixes/PfxB/drive_c/Games/Shared/Play.exe".to_string()],
            ..Default::default()
        });
        config.custom_games.push(CustomGame {
            name: "Proton Game".to_string(),
            files: vec!["/home/user/save_p.dat".to_string()],
            executables: vec!["/compat/123/pfx/drive_c/Games/Shared/Play.exe".to_string()],
            ..Default::default()
        });
        config.custom_games.push(CustomGame {
            name: "Default Wine Game".to_string(),
            files: vec!["/home/user/save_d.dat".to_string()],
            executables: vec!["/home/user/.wine/drive_c/Games/Shared/Play.exe".to_string()],
            ..Default::default()
        });
        let manifest = Manifest::default().with_extensions(&config);
        let index = Index::build_inner(
            Os::Linux,
            &config,
            &manifest,
            &[],
            &Launchers::default(),
            &SteamShortcuts::default(),
            &BTreeSet::new(),
            None,
            false,
        );

        let cmd = [r"C:\Games\Shared\Play.exe -windowed".to_string()];

        // Explicit WINEPREFIX matches only that prefix, even when multiple games share the same C:\ relative path.
        assert_eq!(
            index.match_linux_process(None, &cmd, &["WINEPREFIX=/prefixes/PfxA".to_string()]),
            vec!["Game A"],
        );
        assert_eq!(
            index.match_linux_process(None, &cmd, &["WINEPREFIX=/prefixes/PfxB".to_string()]),
            vec!["Game B"],
        );
        assert!(
            index
                .match_linux_process(None, &cmd, &["WINEPREFIX=/prefixes/Unrelated".to_string()])
                .is_empty()
        );

        // STEAM_COMPAT_DATA_PATH scopes to `<path>/pfx/drive_c/` when WINEPREFIX is unset.
        assert_eq!(
            index.match_linux_process(
                None,
                &cmd,
                &[
                    "HOME=/home/user".to_string(),
                    "STEAM_COMPAT_DATA_PATH=/compat/123".to_string(),
                ],
            ),
            vec!["Proton Game"],
        );

        // HOME without WINEPREFIX or STEAM_COMPAT_DATA_PATH scopes to `$HOME/.wine/drive_c/`.
        assert_eq!(
            index.match_linux_process(None, &cmd, &["HOME=/home/user".to_string()]),
            vec!["Default Wine Game"],
        );

        // Empty environ falls back to registered wine_drive_c_dirs.
        assert_eq!(
            index.match_linux_process(None, &cmd, &[]),
            vec!["Game A".to_string(), "Game B".to_string()],
        );
    }

    #[test]
    fn index_matches_linux_steam_game_id_rejects_zero_and_handles_direct_and_quoted_args() {
        let mut config = Config::default();
        config.custom_games.push(CustomGame {
            name: "Wine Game".to_string(),
            files: vec!["/home/user/save.dat".to_string()],
            executables: vec!["/games/WineGame/Game.exe".to_string()],
            ..Default::default()
        });
        let mut manifest = Manifest::default().with_extensions(&config);
        manifest.0.insert(
            "Steam Game".to_string(),
            Game {
                files: BTreeMap::from([("<base>/save.dat".to_string(), GameFileEntry::default())]),
                steam: crate::resource::manifest::SteamMetadata { id: Some(420) },
                ..Default::default()
            },
        );
        manifest.0.insert(
            "Zero Id Game".to_string(),
            Game {
                files: BTreeMap::from([("<base>/save.dat".to_string(), GameFileEntry::default())]),
                steam: crate::resource::manifest::SteamMetadata { id: Some(0) },
                ..Default::default()
            },
        );

        let index = Index::build_inner(
            Os::Linux,
            &config,
            &manifest,
            &[],
            &Launchers::default(),
            &SteamShortcuts::default(),
            &BTreeSet::new(),
            None,
            false,
        );

        // SteamGameId= matches.
        assert_eq!(
            index.match_linux_process(None, &[], &["SteamGameId=420".to_string()]),
            vec!["Steam Game"],
        );
        // SteamAppId=0 (and other zero/invalid IDs) are rejected even if 0 is in steam_ids.
        assert!(
            index
                .match_linux_process(None, &[], &["SteamAppId=0".to_string()])
                .is_empty()
        );
        assert!(
            index
                .match_linux_process(None, &[], &["STEAMAPPID=0".to_string()])
                .is_empty()
        );
        assert!(
            index
                .match_linux_process(None, &[], &["SteamGameId=0".to_string()])
                .is_empty()
        );
        assert!(
            index
                .match_linux_process(None, &[], &["SteamAppId=abc".to_string()])
                .is_empty()
        );

        // Direct `/path/to/game.exe` cmd arg (exact and case-insensitive, plain and quoted).
        assert_eq!(
            index.match_linux_process(None, &["/games/WineGame/game.exe".to_string()], &[]),
            vec!["Wine Game"],
        );
        assert_eq!(
            index.match_linux_process(None, &[r#""/games/WineGame/GAME.EXE""#.to_string()], &[]),
            vec!["Wine Game"],
        );
        // Quoted Z: cmd args (backslash and forward slash).
        assert_eq!(
            index.match_linux_process(None, &[r#""Z:\games\WineGame\game.exe""#.to_string()], &[]),
            vec!["Wine Game"],
        );
        assert_eq!(
            index.match_linux_process(None, &[r#""z:/games/winegame/game.exe""#.to_string()], &[]),
            vec!["Wine Game"],
        );
        // Non-.exe direct path and unrelated drive letters do not match.
        assert!(
            index
                .match_linux_process(None, &["/games/WineGame/game.bin".to_string()], &[])
                .is_empty()
        );
        assert!(
            index
                .match_linux_process(None, &[r"D:\games\WineGame\game.exe".to_string()], &[])
                .is_empty()
        );
    }

    #[test]
    fn index_uses_longest_prefix_for_nested_install_dirs_and_app_bundles() {
        // Nested install_dirs and install_dirs_ci on Linux.
        let tmp = tempfile::tempdir().unwrap();
        let games_json = serde_json::json!([
            { "gameid": "parent", "title": "Parent Game", "path": "/games/Suite/parent.exe" },
            { "gameid": "child", "title": "Child Game", "path": "/games/Suite/Expansion/child.exe" }
        ]);
        std::fs::write(tmp.path().join("games.json"), games_json.to_string()).unwrap();

        let config = Config::default();
        let mut manifest = Manifest::default();
        for name in ["Parent Game", "Child Game"] {
            manifest.0.insert(
                name.to_string(),
                Game {
                    files: BTreeMap::from([("<base>/save.dat".to_string(), GameFileEntry::default())]),
                    ..Default::default()
                },
            );
        }

        let title_finder = crate::scan::TitleFinder::new(&config, manifest.clone(), BTreeSet::new());
        let launchers = Launchers::scan(
            &[Root::new(StrictPath::from(tmp.path()), Store::Faugus)],
            &manifest,
            &[],
            &title_finder,
            None,
        );
        let linux_index = Index::build_inner(
            Os::Linux,
            &config,
            &manifest,
            &[],
            &launchers,
            &SteamShortcuts::default(),
            &BTreeSet::new(),
            None,
            false,
        );

        assert_eq!(
            linux_index.match_exe_path(Path::new("/games/Suite/Expansion/bin/play")),
            vec!["Child Game"],
        );
        assert_eq!(
            linux_index.match_exe_path(Path::new("/games/Suite/bin/play")),
            vec!["Parent Game"],
        );
        assert_eq!(
            linux_index.match_linux_process(None, &[r"Z:\games\suite\expansion\bin\play.exe".to_string()], &[]),
            vec!["Child Game"],
        );
        assert_eq!(
            linux_index.match_linux_process(None, &[r"Z:\games\suite\bin\play.exe".to_string()], &[]),
            vec!["Parent Game"],
        );

        // Nested macOS app bundles.
        let mut mac_config = Config::default();
        mac_config.custom_games.push(CustomGame {
            name: "Outer App".to_string(),
            files: vec!["/Users/test/outer.dat".to_string()],
            executables: vec!["/Applications/Outer.app".to_string()],
            ..Default::default()
        });
        mac_config.custom_games.push(CustomGame {
            name: "Inner App".to_string(),
            files: vec!["/Users/test/inner.dat".to_string()],
            executables: vec!["/Applications/Outer.app/Contents/MacOS/Inner.app".to_string()],
            ..Default::default()
        });
        let mac_manifest = Manifest::default().with_extensions(&mac_config);
        let mac_index = Index::build_inner(
            Os::Mac,
            &mac_config,
            &mac_manifest,
            &[],
            &Launchers::default(),
            &SteamShortcuts::default(),
            &BTreeSet::new(),
            None,
            false,
        );

        assert_eq!(
            mac_index.match_exe_path(Path::new(
                "/Applications/Outer.app/Contents/MacOS/Inner.app/Contents/MacOS/InnerBin"
            )),
            vec!["Inner App"],
        );
        assert_eq!(
            mac_index.match_exe_path(Path::new("/Applications/Outer.app/Contents/MacOS/OuterBin")),
            vec!["Outer App"],
        );
    }

    #[test]
    fn index_excludes_root_games_path_home_and_filesystem_roots_as_install_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let base = StrictPath::from(tmp.path()).interpreted().unwrap().rendered();
        let steam_root_dir = base.joined("Steam");
        let steam_root = Root::new(steam_root_dir.clone(), Store::Steam);
        let games_path = steam_root.games_path();
        let valid_game_dir = games_path.joined("ValidGame");

        let mut entries = vec![
            serde_json::json!({
                "gameid": "1",
                "title": "At Root",
                "path": steam_root_dir.joined("game.exe").render(),
            }),
            serde_json::json!({
                "gameid": "2",
                "title": "At Games Path",
                "path": games_path.joined("game.exe").render(),
            }),
            serde_json::json!({
                "gameid": "3",
                "title": "Valid Game",
                "path": valid_game_dir.joined("game.exe").render(),
            }),
        ];
        if let Some(home) = CommonPath::Home.get() {
            entries.push(serde_json::json!({
                "gameid": "4",
                "title": "At Home",
                "path": StrictPath::new(home).joined("game.exe").render(),
            }));
        }

        let faugus_dir = base.joined("faugus");
        faugus_dir.create_dirs().unwrap();
        faugus_dir
            .joined("games.json")
            .write_with_content(&serde_json::Value::Array(entries).to_string())
            .unwrap();

        let config = Config::default();
        let mut manifest = Manifest::default();
        for name in ["At Root", "At Games Path", "At Home", "Valid Game"] {
            manifest.0.insert(
                name.to_string(),
                Game {
                    files: BTreeMap::from([("<base>/save.dat".to_string(), GameFileEntry::default())]),
                    ..Default::default()
                },
            );
        }

        let title_finder = crate::scan::TitleFinder::new(&config, manifest.clone(), BTreeSet::new());
        let launchers = Launchers::scan(
            &[Root::new(faugus_dir, Store::Faugus)],
            &manifest,
            &[],
            &title_finder,
            None,
        );

        let index = Index::build_inner(
            Os::HOST,
            &config,
            &manifest,
            &[steam_root],
            &launchers,
            &SteamShortcuts::default(),
            &BTreeSet::new(),
            None,
            false,
        );
        assert_eq!(index.install_dirs.len(), 1);
        assert_eq!(index.install_dirs[0].game, "Valid Game");

        // Bare `/` on Linux is rejected.
        let mut root_manifest = Manifest::default();
        root_manifest.0.insert(
            "Root Slash".to_string(),
            Game {
                files: BTreeMap::from([("<base>/save.dat".to_string(), GameFileEntry::default())]),
                ..Default::default()
            },
        );
        let linux_shortcuts = SteamShortcuts::with(
            "Root Slash",
            SteamShortcut {
                id: 10,
                start_dir: Some(StrictPath::new("/")),
                exe: None,
            },
        );
        let linux_index = Index::build_inner(
            Os::Linux,
            &config,
            &root_manifest,
            &[],
            &Launchers::default(),
            &linux_shortcuts,
            &BTreeSet::new(),
            None,
            false,
        );
        assert!(linux_index.install_dirs.is_empty());
        assert!(linux_index.install_dirs_ci.is_empty());

        // Bare `C:/` on Windows is rejected.
        let win_shortcuts = SteamShortcuts::with(
            "Root Slash",
            SteamShortcut {
                id: 11,
                start_dir: Some(StrictPath::new("C:/")),
                exe: None,
            },
        );
        let win_index = Index::build_inner(
            Os::Windows,
            &config,
            &root_manifest,
            &[],
            &Launchers::default(),
            &win_shortcuts,
            &BTreeSet::new(),
            None,
            false,
        );
        assert!(win_index.install_dirs.is_empty());
    }

    #[test]
    fn index_returns_all_games_sharing_an_exact_executable() {
        let mut config = Config::default();
        for name in ["Game Beta", "Game Alpha"] {
            config.custom_games.push(CustomGame {
                name: name.to_string(),
                files: vec!["/home/user/save.dat".to_string()],
                executables: vec!["/games/Shared/Launcher.exe".to_string()],
                ..Default::default()
            });
        }
        let manifest = Manifest::default().with_extensions(&config);
        let index = Index::build_inner(
            Os::Linux,
            &config,
            &manifest,
            &[],
            &Launchers::default(),
            &SteamShortcuts::default(),
            &BTreeSet::new(),
            None,
            false,
        );

        assert_eq!(
            index.match_exe_path(Path::new("/games/Shared/Launcher.exe")),
            vec!["Game Alpha".to_string(), "Game Beta".to_string()],
        );
        assert_eq!(
            index.match_linux_process(None, &[r"Z:\games\shared\launcher.exe".to_string()], &[]),
            vec!["Game Alpha".to_string(), "Game Beta".to_string()],
        );
    }

    #[test]
    fn path_key_normalizes_unc_roots_slashes_and_rejects_relative() {
        // Verbatim UNC and standard UNC normalize to `//Server/Share/...` (using `Os::Other`
        // to avoid filesystem canonicalization / SMB timeouts on nonexistent hosts).
        assert_eq!(
            Some("//Server/Share/Game".to_string()),
            path_key(&StrictPath::new(r"\\?\UNC\Server\Share\Game\"), Os::Other),
        );
        assert_eq!(
            Some("//Server/Share/Game".to_string()),
            path_key(&StrictPath::new(r"\\?\unc\Server\Share\Game\"), Os::Other),
        );
        assert_eq!(
            Some("//Server/Share/Game".to_string()),
            path_key(&StrictPath::new("//?/unc/Server/Share/Game/"), Os::Other),
        );
        assert_eq!(
            Some("//Server/Share/Game".to_string()),
            path_key(&StrictPath::new(r"\\?\UNC\Server\Share/Game/"), Os::Other),
        );
        assert_eq!(
            Some("//Server/Share/Game".to_string()),
            path_key(&StrictPath::new(r"\\Server\Share\Game\"), Os::Other),
        );
        assert_eq!(
            Some("c:/games/mygame".to_string()),
            path_key(&StrictPath::new(r"\\?\C:\Games\MyGame\"), Os::Windows),
        );

        // Root paths `/` and `C:/` are preserved instead of trimmed empty.
        assert_eq!(Some("/".to_string()), path_key(&StrictPath::new("/"), Os::Linux));
        assert_eq!(Some("c:/".to_string()), path_key(&StrictPath::new("C:/"), Os::Windows));
        assert_eq!(Some("c:/".to_string()), path_key(&StrictPath::new(r"C:\"), Os::Windows));

        // Trailing slashes stripped and case sensitivity matches OS.
        assert_eq!(
            Some("/Games/MyGame".to_string()),
            path_key(&StrictPath::new("/Games/MyGame/"), Os::Linux),
        );
        assert_eq!(
            Some("/applications/mygame".to_string()),
            path_key(&StrictPath::new("/Applications/MyGame/"), Os::Mac),
        );

        // Relative and empty paths are rejected.
        assert_eq!(None, path_key(&StrictPath::new("relative/game.exe"), Os::Windows));
        assert_eq!(None, path_key(&StrictPath::new("relative/game.exe"), Os::Linux));
        assert_eq!(None, path_key(&StrictPath::new("./game.exe"), Os::Linux));
        assert_eq!(None, path_key(&StrictPath::new(""), Os::Windows));
        assert_eq!(None, path_key(&StrictPath::new(""), Os::Linux));
    }

    #[test]
    fn launch_entries_match_os_and_game_has_data_to_back_up_cover_all_rules() {
        use crate::resource::manifest::{GameFileConstraint, GameRegistryEntry, IdMetadata, SteamMetadata};

        // launch_entries_match_os
        assert!(launch_entries_match_os(&[], Os::Windows));
        assert!(launch_entries_match_os(&[], Os::Linux));
        assert!(launch_entries_match_os(&[], Os::Mac));

        let unconstrained = [GameLaunchEntry::default()];
        assert!(launch_entries_match_os(&unconstrained, Os::Mac));

        let none_os = [GameLaunchEntry {
            when: BTreeSet::from([GameLaunchConstraint { os: None }]),
        }];
        assert!(launch_entries_match_os(&none_os, Os::Mac));

        let win_only = [GameLaunchEntry {
            when: BTreeSet::from([GameLaunchConstraint { os: Some(Os::Windows) }]),
        }];
        assert!(launch_entries_match_os(&win_only, Os::Windows));
        assert!(launch_entries_match_os(&win_only, Os::Linux));
        assert!(!launch_entries_match_os(&win_only, Os::Mac));

        let mac_only = [GameLaunchEntry {
            when: BTreeSet::from([GameLaunchConstraint { os: Some(Os::Mac) }]),
        }];
        assert!(launch_entries_match_os(&mac_only, Os::Mac));
        assert!(!launch_entries_match_os(&mac_only, Os::Windows));
        assert!(!launch_entries_match_os(&mac_only, Os::Linux));

        // game_has_data_to_back_up
        assert!(!game_has_data_to_back_up(
            &Game::default(),
            None,
            Os::Windows,
            true,
            true
        ));

        let win_file_game = Game {
            files: BTreeMap::from([(
                "<base>/save.dat".to_string(),
                GameFileEntry {
                    when: BTreeSet::from([GameFileConstraint {
                        os: Some(Os::Windows),
                        store: None,
                    }]),
                    ..Default::default()
                },
            )]),
            ..Default::default()
        };
        assert!(game_has_data_to_back_up(
            &win_file_game,
            None,
            Os::Windows,
            false,
            false
        ));
        assert!(game_has_data_to_back_up(&win_file_game, None, Os::Linux, false, false));
        assert!(!game_has_data_to_back_up(&win_file_game, None, Os::Mac, false, false));

        // Registry-only game: Windows/Linux always, Mac only with wine root or wine_prefix.
        let reg_game = Game {
            registry: BTreeMap::from([("HKEY_CURRENT_USER/Key".to_string(), GameRegistryEntry::default())]),
            ..Default::default()
        };
        assert!(game_has_data_to_back_up(&reg_game, None, Os::Windows, false, false));
        assert!(game_has_data_to_back_up(&reg_game, None, Os::Linux, false, false));
        assert!(!game_has_data_to_back_up(&reg_game, None, Os::Mac, false, false));
        assert!(game_has_data_to_back_up(&reg_game, None, Os::Mac, false, true));

        let mut reg_with_prefix = reg_game;
        reg_with_prefix.wine_prefix.push("/pfx".to_string());
        assert!(game_has_data_to_back_up(&reg_with_prefix, None, Os::Mac, false, false));

        // Steam ID only (primary, extra, or shortcut): requires a Steam root.
        let steam_game = Game {
            steam: SteamMetadata { id: Some(42) },
            ..Default::default()
        };
        assert!(!game_has_data_to_back_up(&steam_game, None, Os::Mac, false, false));
        assert!(game_has_data_to_back_up(&steam_game, None, Os::Mac, true, false));

        let steam_extra_game = Game {
            id: IdMetadata {
                steam_extra: BTreeSet::from([99]),
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(game_has_data_to_back_up(&steam_extra_game, None, Os::Mac, true, false));

        let shortcut = SteamShortcut {
            id: 777,
            start_dir: None,
            exe: None,
        };
        assert!(!game_has_data_to_back_up(
            &Game::default(),
            Some(&shortcut),
            Os::Mac,
            false,
            false
        ));
        assert!(game_has_data_to_back_up(
            &Game::default(),
            Some(&shortcut),
            Os::Mac,
            true,
            false
        ));
    }

    #[test]
    fn monitor_handles_zero_exit_delay_revision_and_staggered_exits() {
        let mut monitor = Monitor::new(Duration::ZERO);
        let t0 = Instant::now();
        assert_eq!(0, monitor.revision());

        // Zero exit delay makes exited games ready immediately.
        monitor.observe(BTreeSet::from(["Alpha".to_string()]), t0);
        assert_eq!(&BTreeSet::from(["Alpha".to_string()]), monitor.running());
        assert!(monitor.pending().next().is_none());

        let t1 = t0 + Duration::from_secs(1);
        monitor.observe(BTreeSet::new(), t1);
        assert_eq!(vec!["Alpha".to_string()], monitor.ready(t1));
        assert_eq!(vec!["Alpha"], monitor.pending().collect::<Vec<_>>());

        // reset() increments revision and clears running & pending state.
        monitor.reset();
        assert_eq!(1, monitor.revision());
        assert!(monitor.running().is_empty());
        assert!(monitor.pending().next().is_none());

        monitor.reset();
        assert_eq!(2, monitor.revision());

        // Staggered exits become ready independently at their respective deadlines.
        monitor.set_exit_delay(Duration::from_secs(4));
        monitor.observe(BTreeSet::from(["A".to_string(), "B".to_string()]), t0);
        monitor.observe(BTreeSet::from(["B".to_string()]), t0 + Duration::from_secs(1));
        monitor.observe(BTreeSet::new(), t0 + Duration::from_secs(3));

        assert!(monitor.ready(t0 + Duration::from_secs(4)).is_empty());
        assert_eq!(vec!["A".to_string()], monitor.ready(t0 + Duration::from_secs(5)));
        monitor.consume("A");
        assert!(monitor.ready(t0 + Duration::from_secs(6)).is_empty());
        assert_eq!(vec!["B".to_string()], monitor.ready(t0 + Duration::from_secs(7)));

        // Huge exit delays do not panic by overflowing Instant + Duration.
        monitor.set_exit_delay(Duration::from_secs(u64::MAX));
        monitor.observe(BTreeSet::from(["Huge".to_string()]), t0);
        monitor.observe(BTreeSet::new(), t0 + Duration::from_secs(1));
        assert!(monitor.ready(t0 + Duration::from_secs(10)).is_empty());
    }

    #[test]
    fn scanner_short_circuits_on_empty_index() {
        let mut scanner = Scanner::new();
        let index = Index::default();

        assert!(index.is_empty());
        assert_eq!(0, index.watched_game_count());
        assert_eq!(Some(BTreeSet::new()), scanner.running_games(&index));
    }
}
