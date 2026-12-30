use std::{
    collections::{HashMap, HashSet},
    ffi::OsStr,
    path::{Path, PathBuf},
};

use crate::{
    path::CommonPath,
    prelude::StrictPath,
    resource::{
        config::Root,
        manifest::{Manifest, Os, Store},
    },
    scan::{TitleFinder, launchers::find_parent_install_dirs},
};

const USERDATA_DIR: &str = "userdata";
const STEAMAPPS_DIR: &str = "steamapps";
const COMPATDATA_DIR: &str = "compatdata";
const COMPATDATA_SUBDIR: &str = "steamapps/compatdata";

pub fn compatdata_subpath(id: u32) -> String {
    format!("{COMPATDATA_SUBDIR}/{id}/pfx")
}

/// Per-operation index of each Steam root's `userdata` and `steamapps/compatdata`
/// folders, so scans only add globs for Steam IDs that have a folder in a root.
/// An empty index (or anything unknown) falls back to adding the patterns.
#[derive(Clone, Debug, Default)]
pub struct SteamIndex {
    /// Keyed by `root.path().globbable()`.
    roots: HashMap<String, RootIds>,
}

#[derive(Clone, Debug, Default)]
struct RootIds {
    /// `None` means the root's userdata is unknown.
    userdata: Option<UserdataIds>,
    /// `None` means the root's compatdata is unknown.
    compatdata: Option<HashSet<u32>>,
}

#[derive(Clone, Debug, Default)]
struct UserdataIds {
    cloud: HashSet<u32>,
    screenshots: HashSet<u32>,
}

impl SteamIndex {
    /// Build an index when scanning multiple games where at least one has a Steam ID.
    /// Single-game scans and non-Steam subsets return an empty index (no-op fallback)
    /// to avoid scanning whole Steam roots.
    pub fn scan(
        roots: &[Root],
        manifest_dir: &StrictPath,
        games: &[String],
        manifest: &Manifest,
        steam_shortcuts: &SteamShortcuts,
    ) -> Self {
        if games.len() <= 1 {
            return Self::default();
        }
        let has_steam_root = roots
            .iter()
            .any(|r| r.store() == Store::Steam && !r.is_game_specific() && !r.path().raw().trim().is_empty());
        if !has_steam_root {
            return Self::default();
        }
        let has_steam_game = games.iter().any(|name| {
            let shortcut = steam_shortcuts.get(name).map(|x| x.id);
            match manifest.0.get(name) {
                Some(game) => game.all_ids().steam(shortcut).next().is_some(),
                None => shortcut.is_some(),
            }
        });
        if !has_steam_game {
            return Self::default();
        }
        Self::from_roots(roots, manifest_dir)
    }

    #[cfg(test)]
    pub(crate) fn new(roots: &[Root], manifest_dir: &StrictPath) -> Self {
        Self::from_roots(roots, manifest_dir)
    }

    fn from_roots(roots: &[Root], manifest_dir: &StrictPath) -> Self {
        let mut index = Self::default();

        for root in roots {
            if root.store() != Store::Steam || root.is_game_specific() || root.path().raw().trim().is_empty() {
                continue;
            }
            let root_globbable = root.path().globbable();
            if index.roots.contains_key(&root_globbable) {
                continue;
            }
            let mut root_path = root.path().clone();
            if root_path.try_resolve().is_err() {
                root_path.rebase(manifest_dir);
            }
            let ids = Self::scan_root(&root_path);
            index.roots.insert(root_globbable, ids);
        }

        index
    }

    fn scan_root(root_path: &StrictPath) -> RootIds {
        let root_entries = match root_path.read_dir() {
            Ok(x) => x,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return RootIds {
                    userdata: Some(UserdataIds::default()),
                    compatdata: Some(HashSet::new()),
                };
            }
            Err(_) => return RootIds::default(),
        };

        let mut userdata_dirs = Some(Vec::new());
        let mut steamapps_dirs = Some(Vec::new());

        for entry in root_entries {
            let Ok(entry) = entry else {
                return RootIds::default();
            };
            let name = entry.file_name();
            if name_eq_ignore_ascii_case(&name, USERDATA_DIR) {
                match entry_is_dir(&entry) {
                    Ok(true) => {
                        if let Some(dirs) = &mut userdata_dirs {
                            dirs.push(entry.path());
                        }
                    }
                    Ok(false) => {}
                    Err(_) => userdata_dirs = None,
                }
            } else if name_eq_ignore_ascii_case(&name, STEAMAPPS_DIR) {
                match entry_is_dir(&entry) {
                    Ok(true) => {
                        if let Some(dirs) = &mut steamapps_dirs {
                            dirs.push(entry.path());
                        }
                    }
                    Ok(false) => {}
                    Err(_) => steamapps_dirs = None,
                }
            }
        }

        RootIds {
            userdata: userdata_dirs.and_then(|dirs| Self::scan_userdata_dirs(&dirs)),
            compatdata: steamapps_dirs.and_then(|dirs| Self::scan_compatdata_dirs(&dirs)),
        }
    }

    fn scan_userdata_dirs(userdata_dirs: &[PathBuf]) -> Option<UserdataIds> {
        let mut ids = UserdataIds::default();
        for userdata_dir in userdata_dirs {
            let Some(entries) = read_dir_if_exists(userdata_dir).ok()? else {
                continue;
            };
            for entry in entries {
                let entry = entry.ok()?;
                if !entry_is_dir(&entry).ok()? {
                    continue;
                }
                let Some(user_entries) = read_dir_if_exists(&entry.path()).ok()? else {
                    continue;
                };
                let mut app760_dir = None;
                for child in user_entries {
                    let child = child.ok()?;
                    let child_name = child.file_name();
                    if let Some(id) = numeric_dir_id(&child_name) {
                        ids.cloud.insert(id);
                        if child_name == "760" && entry_is_dir(&child).ok()? {
                            app760_dir = Some(child.path());
                        }
                    }
                }
                if let Some(app760) = app760_dir {
                    for remote_dir in matching_subdirs(&[app760], "remote")? {
                        let Some(remote_entries) = read_dir_if_exists(&remote_dir).ok()? else {
                            continue;
                        };
                        for child in remote_entries {
                            let child = child.ok()?;
                            if let Some(id) = numeric_dir_id(&child.file_name()) {
                                ids.screenshots.insert(id);
                            }
                        }
                    }
                }
            }
        }
        Some(ids)
    }

    fn scan_compatdata_dirs(steamapps_dirs: &[PathBuf]) -> Option<HashSet<u32>> {
        let mut ids = HashSet::new();
        for compatdata_dir in matching_subdirs(steamapps_dirs, COMPATDATA_DIR)? {
            let Some(entries) = read_dir_if_exists(&compatdata_dir).ok()? else {
                continue;
            };
            for entry in entries {
                let entry = entry.ok()?;
                if let Some(id) = numeric_dir_id(&entry.file_name())
                    && entry_is_dir(&entry).ok()?
                {
                    ids.insert(id);
                }
            }
        }
        Some(ids)
    }

    pub fn may_have_cloud(&self, root_globbable: &str, id: u32) -> bool {
        self.roots
            .get(root_globbable)
            .and_then(|x| x.userdata.as_ref())
            .is_none_or(|ids| ids.cloud.contains(&id))
    }

    pub fn may_have_screenshots(&self, root_globbable: &str, id: u32) -> bool {
        self.roots
            .get(root_globbable)
            .and_then(|x| x.userdata.as_ref())
            .is_none_or(|ids| ids.screenshots.contains(&id))
    }

    pub fn may_have_compatdata(&self, root_globbable: &str, id: u32) -> bool {
        self.roots
            .get(root_globbable)
            .and_then(|x| x.compatdata.as_ref())
            .is_none_or(|ids| ids.contains(&id))
    }

    pub fn may_have_compatdata_path(&self, root_globbable: &str, candidate_raw: &str) -> bool {
        let Some(ids) = self.roots.get(root_globbable).and_then(|x| x.compatdata.as_ref()) else {
            return true;
        };
        let Some(rest) = candidate_raw
            .strip_prefix(root_globbable)
            .and_then(|x| x.strip_prefix('/'))
            .and_then(|x| x.strip_prefix(COMPATDATA_SUBDIR))
            .and_then(|x| x.strip_prefix('/'))
        else {
            return true;
        };
        let Some(id) = rest.split('/').next().and_then(|x| x.parse::<u32>().ok()) else {
            return true;
        };
        ids.contains(&id)
    }
}

fn read_dir_if_exists(path: &Path) -> std::io::Result<Option<std::fs::ReadDir>> {
    match std::fs::read_dir(path) {
        Ok(entries) => Ok(Some(entries)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn matching_subdirs(parents: &[PathBuf], expected_name: &str) -> Option<Vec<PathBuf>> {
    let mut dirs = Vec::new();
    for parent in parents {
        let Some(entries) = read_dir_if_exists(parent).ok()? else {
            continue;
        };
        for entry in entries {
            let entry = entry.ok()?;
            if name_eq_ignore_ascii_case(&entry.file_name(), expected_name) && entry_is_dir(&entry).ok()? {
                dirs.push(entry.path());
            }
        }
    }
    Some(dirs)
}

fn entry_is_dir(entry: &std::fs::DirEntry) -> std::io::Result<bool> {
    let file_type = entry.file_type()?;
    if file_type.is_dir() {
        return Ok(true);
    }
    if !file_type.is_symlink() {
        return Ok(false);
    }
    match std::fs::metadata(entry.path()) {
        Ok(metadata) => Ok(metadata.is_dir()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn name_eq_ignore_ascii_case(name: &OsStr, expected: &str) -> bool {
    name.to_str().is_some_and(|name| name.eq_ignore_ascii_case(expected))
}

fn numeric_dir_id(name: &OsStr) -> Option<u32> {
    name.to_str()?.parse::<u32>().ok()
}

fn shortcut_path(raw: &str) -> &Path {
    Path::new(raw.trim_matches('"'))
}

pub fn is_home_or_root(start_dir: &StrictPath, home: Option<&StrictPath>) -> bool {
    start_dir.parent().is_none()
        || home.is_some_and(|home| {
            let start_dir = start_dir.interpret().unwrap_or_else(|_| start_dir.render());
            let home = home.interpret().unwrap_or_else(|_| home.render());
            if Os::HOST.is_case_sensitive() {
                start_dir == home
            } else {
                start_dir.to_lowercase() == home.to_lowercase()
            }
        })
}

#[derive(Clone, Debug, Default)]
pub struct SteamShortcuts(HashMap<String, SteamShortcut>);

#[derive(Clone, Debug, Default)]
pub struct SteamShortcut {
    pub id: u32,
    pub start_dir: Option<StrictPath>,
    /// Parents of the `start_dir` that are named like the game's install folder.
    pub parent_install_dirs: Vec<StrictPath>,
    pub exe: Option<StrictPath>,
}

impl SteamShortcut {
    pub fn install_dirs(&self) -> impl Iterator<Item = &StrictPath> {
        self.start_dir.iter().chain(&self.parent_install_dirs)
    }
}

impl SteamShortcuts {
    pub fn scan(manifest: &Manifest, title_finder: &TitleFinder) -> Self {
        let mut instance = Self::default();

        let steam = match steamlocate::SteamDir::locate() {
            Ok(x) => x,
            Err(e) => {
                log::info!("Unable to locate Steam directory: {:?}", e);
                return instance;
            }
        };

        log::info!("Inspecting Steam shortcuts from: {:?}", steam.path());

        let Ok(shortcuts) = steam.shortcuts() else {
            log::warn!("Unable to load Steam shortcuts");
            return instance;
        };

        let home = CommonPath::Home.get().map(StrictPath::new);
        for shortcut in shortcuts.filter_map(|x| x.ok()) {
            let Some(official_title) = title_finder.find_one_by_normalized_name(&shortcut.app_name) else {
                log::debug!("Ignoring unrecognized Steam shortcut: {}", shortcut.app_name);
                continue;
            };

            log::trace!(
                "Found Steam shortcut: app_name='{}', official_title='{}', id={}, start_dir='{}', exe='{}'",
                shortcut.app_name,
                official_title,
                shortcut.app_id,
                shortcut.start_dir,
                shortcut.executable,
            );
            let start_dir = shortcut_path(&shortcut.start_dir);
            let start_dir = start_dir
                .is_absolute()
                .then(|| StrictPath::from(start_dir))
                .filter(|dir| {
                    if is_home_or_root(dir, home.as_ref()) {
                        log::debug!(
                            "[{}] skipping Steam shortcut start directory (matches root/home): {}",
                            official_title,
                            dir.raw()
                        );
                        return false;
                    }
                    true
                });
            let parent_install_dirs = start_dir
                .as_ref()
                .zip(manifest.0.get(&official_title))
                .map(|(start_dir, game)| find_parent_install_dirs(start_dir, &official_title, game))
                .unwrap_or_default();
            if !parent_install_dirs.is_empty() {
                log::debug!(
                    "[{}] found install folders above Steam shortcut start directory: {:?}",
                    official_title,
                    parent_install_dirs
                );
            }
            let exe = shortcut_path(&shortcut.executable);
            instance.0.insert(
                official_title,
                SteamShortcut {
                    id: shortcut.app_id,
                    start_dir,
                    parent_install_dirs,
                    exe: if exe.is_absolute() {
                        Some(StrictPath::from(exe))
                    } else {
                        None
                    },
                },
            );
        }

        instance
    }

    pub fn get(&self, name: &str) -> Option<&SteamShortcut> {
        self.0.get(name)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &SteamShortcut)> {
        self.0.iter().map(|(k, v)| (k.as_str(), v))
    }

    #[cfg(test)]
    pub fn with(name: &str, shortcut: SteamShortcut) -> Self {
        Self(HashMap::from([(name.to_string(), shortcut)]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: &str = if cfg!(windows) {
        "C:/Users/Player"
    } else {
        "/home/player"
    };

    #[test]
    fn shortcut_start_dir_rejects_home() {
        let home = StrictPath::new(HOME);
        let mut variants = vec![HOME.to_string(), format!("{HOME}/"), format!("\"{HOME}\"")];
        if cfg!(windows) {
            let backslash_home = HOME.replace('/', "\\");
            variants.extend([
                backslash_home.clone(),
                format!("{backslash_home}\\"),
                format!("\"{backslash_home}\""),
            ]);
        }
        for raw in variants {
            assert!(is_home_or_root(&StrictPath::from(shortcut_path(&raw)), Some(&home)));
        }
    }

    #[test]
    fn shortcut_start_dir_keeps_home_parent() {
        let home = StrictPath::new(HOME);
        assert!(!is_home_or_root(&home.parent().unwrap(), Some(&home)));
    }

    #[test]
    fn shortcut_start_dir_rejects_filesystem_roots() {
        let home = StrictPath::new(HOME);
        for root in ["/", r"C:\", "C:/", "C:"] {
            assert!(is_home_or_root(&StrictPath::new(root), Some(&home)));
        }
    }

    #[test]
    fn shortcut_start_dir_matches_home_using_host_case_policy() {
        let home = StrictPath::new(HOME);
        let different_case = StrictPath::new(HOME.to_uppercase());
        assert_eq!(
            !Os::HOST.is_case_sensitive(),
            is_home_or_root(&different_case, Some(&home))
        );
    }

    #[test]
    fn shortcut_start_dir_keeps_game_under_home() {
        let home = StrictPath::new(HOME);
        assert!(!is_home_or_root(&home.joined("Games/LegitGame"), Some(&home)));
    }

    #[test]
    fn shortcut_start_dir_keeps_unrelated_path() {
        let home = StrictPath::new(HOME);
        let unrelated = StrictPath::new(if cfg!(windows) {
            "C:/Games/LegitGame"
        } else {
            "/opt/games/legit"
        });
        assert!(!is_home_or_root(&unrelated, Some(&home)));
    }

    #[test]
    fn shortcut_start_dir_keeps_home_sibling_with_shared_prefix() {
        let home = StrictPath::new(HOME);
        let sibling = StrictPath::new(format!("{HOME}2"));
        assert!(!is_home_or_root(&sibling, Some(&home)));
    }

    #[test]
    fn shortcut_start_dir_rejects_only_roots_without_home() {
        assert!(is_home_or_root(&StrictPath::new("/"), None));
        assert!(!is_home_or_root(&StrictPath::new(HOME), None));
    }

    #[test]
    fn steam_index_handles_case_variant_userdata_and_compatdata() {
        let tmp = tempfile::tempdir().unwrap();
        let steam_root = tmp.path().join("steam");
        std::fs::create_dir_all(steam_root.join("UserData/123/4200/remote")).unwrap();
        std::fs::create_dir_all(steam_root.join("UserData/123/760/Remote/7777/screenshots")).unwrap();
        std::fs::create_dir_all(steam_root.join("SteamApps/CompatData/8888/pfx")).unwrap();
        // Regular file in compatdata should be ignored.
        std::fs::write(steam_root.join("SteamApps/CompatData/9999"), "not a dir").unwrap();

        let roots = &[Root::new(StrictPath::from(steam_root), Store::Steam)];
        let index = SteamIndex::new(roots, &StrictPath::from(tmp.path()));
        let key = roots[0].path().globbable();

        assert!(index.may_have_cloud(&key, 4200));
        assert!(!index.may_have_cloud(&key, 5555));
        assert!(index.may_have_screenshots(&key, 7777));
        assert!(!index.may_have_screenshots(&key, 4200));
        assert!(index.may_have_compatdata(&key, 8888));
        assert!(!index.may_have_compatdata(&key, 9999));
        assert!(!index.may_have_compatdata(&key, 5555));
        assert!(index.may_have_compatdata_path(&key, &format!("{key}/steamapps/compatdata/8888/pfx/drive_c")));
        assert!(!index.may_have_compatdata_path(&key, &format!("{key}/steamapps/compatdata/5555/pfx/drive_c")));
    }

    #[test]
    fn steam_index_handles_bracketed_root_and_deduplicates_roots() {
        let tmp = tempfile::tempdir().unwrap();
        let steam_root = tmp.path().join("steam[1]");
        std::fs::create_dir_all(steam_root.join("userdata/123/4200/remote")).unwrap();
        std::fs::create_dir_all(steam_root.join("steamapps/compatdata/4200/pfx")).unwrap();

        let root_a = Root::new(StrictPath::from(steam_root.as_path()), Store::Steam);
        let root_b = Root::new(StrictPath::new(format!("{}/", steam_root.display())), Store::Steam);
        let roots = &[root_a, root_b];
        let index = SteamIndex::new(roots, &StrictPath::from(tmp.path()));
        let key = roots[0].path().globbable();

        assert_eq!(1, index.roots.len());
        assert!(index.may_have_cloud(&key, 4200));
        assert!(!index.may_have_cloud(&key, 9999));
        assert!(index.may_have_compatdata(&key, 4200));
        assert!(!index.may_have_compatdata(&key, 9999));
        assert!(index.may_have_compatdata_path(&key, &format!("{key}/steamapps/compatdata/4200/pfx/drive_c")));
        assert!(!index.may_have_compatdata_path(&key, &format!("{key}/steamapps/compatdata/9999/pfx/drive_c")));
    }

    #[test]
    fn steam_index_skips_game_specific_roots() {
        let tmp = tempfile::tempdir().unwrap();
        let roots = &[Root::new(
            StrictPath::new(format!("{}/<game>", tmp.path().display())),
            Store::Steam,
        )];
        let index = SteamIndex::new(roots, &StrictPath::from(tmp.path()));
        let key = roots[0].path().globbable();

        assert!(index.roots.is_empty());
        assert!(index.may_have_cloud(&key, 4200));
        assert!(index.may_have_compatdata(&key, 4200));
    }

    #[cfg(unix)]
    #[test]
    fn steam_index_handles_compatdata_symlinks_and_broken_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let steam_root = tmp.path().join("steam");
        let compatdata = steam_root.join("steamapps/compatdata");
        std::fs::create_dir_all(&compatdata).unwrap();

        let real_prefix = tmp.path().join("real-prefix");
        std::fs::create_dir_all(real_prefix.join("pfx")).unwrap();
        std::os::unix::fs::symlink(&real_prefix, compatdata.join("4200")).unwrap();
        std::os::unix::fs::symlink(tmp.path().join("missing-target"), compatdata.join("4300")).unwrap();

        let roots = &[Root::new(StrictPath::from(steam_root), Store::Steam)];
        let index = SteamIndex::new(roots, &StrictPath::from(tmp.path()));
        let key = roots[0].path().globbable();

        assert!(index.may_have_compatdata(&key, 4200));
        assert!(!index.may_have_compatdata(&key, 4300));
    }

    #[test]
    fn steam_index_scan_skips_single_game_and_non_steam_subsets() {
        use crate::resource::ResourceFile;

        let tmp = tempfile::tempdir().unwrap();
        let steam_root = tmp.path().join("steam");
        std::fs::create_dir_all(&steam_root).unwrap();
        let manifest_dir = StrictPath::from(tmp.path());
        let steam_roots = &[Root::new(StrictPath::from(steam_root.as_path()), Store::Steam)];
        let other_roots = &[Root::new(StrictPath::from(steam_root.as_path()), Store::Other)];

        let manifest = Manifest::load_from_string(
            r#"
            steam-game:
              steam:
                id: 4200
            non-steam-1: {}
            non-steam-2: {}
            shortcut-game: {}
            "#,
        )
        .unwrap();
        let empty_shortcuts = SteamShortcuts::default();
        let shortcuts = SteamShortcuts::with(
            "shortcut-game",
            SteamShortcut {
                id: 4444,
                start_dir: None,
                parent_install_dirs: vec![],
                exe: None,
            },
        );

        assert!(
            SteamIndex::scan(steam_roots, &manifest_dir, &[], &manifest, &empty_shortcuts)
                .roots
                .is_empty()
        );
        assert!(
            SteamIndex::scan(
                steam_roots,
                &manifest_dir,
                &["steam-game".to_string()],
                &manifest,
                &empty_shortcuts,
            )
            .roots
            .is_empty()
        );
        assert!(
            SteamIndex::scan(
                steam_roots,
                &manifest_dir,
                &["non-steam-1".to_string(), "non-steam-2".to_string()],
                &manifest,
                &empty_shortcuts,
            )
            .roots
            .is_empty()
        );
        assert!(
            SteamIndex::scan(
                other_roots,
                &manifest_dir,
                &["steam-game".to_string(), "non-steam-1".to_string()],
                &manifest,
                &empty_shortcuts,
            )
            .roots
            .is_empty()
        );
        assert!(
            !SteamIndex::scan(
                steam_roots,
                &manifest_dir,
                &["steam-game".to_string(), "non-steam-1".to_string()],
                &manifest,
                &empty_shortcuts,
            )
            .roots
            .is_empty()
        );
        assert!(
            !SteamIndex::scan(
                steam_roots,
                &manifest_dir,
                &["shortcut-game".to_string(), "non-steam-1".to_string()],
                &manifest,
                &shortcuts,
            )
            .roots
            .is_empty()
        );
    }
}
