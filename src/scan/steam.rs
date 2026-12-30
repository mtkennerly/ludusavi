use std::{collections::HashMap, path::Path};

use crate::{
    path::CommonPath,
    prelude::StrictPath,
    resource::manifest::{Manifest, Os},
    scan::{TitleFinder, launchers::find_parent_install_dirs},
};

pub fn compatdata_subpath(id: u32) -> String {
    format!("steamapps/compatdata/{id}/pfx")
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
}
