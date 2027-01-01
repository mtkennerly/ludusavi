mod epic;
mod faugus;
mod generic;
mod gog;
pub mod heroic;
mod legendary;
mod lutris;

use std::collections::{BTreeSet, HashMap};

use crate::{
    prelude::StrictPath,
    resource::{
        config::Root,
        manifest::{Manifest, Os, Store},
    },
    scan::TitleFinder,
};

#[derive(Clone, Default, Debug)]
pub struct Launchers {
    games: HashMap<Root, HashMap<String, BTreeSet<LauncherGame>>>,
    empty: BTreeSet<LauncherGame>,
}

#[derive(Debug, Clone, Eq, PartialEq, PartialOrd, Ord, Hash)]
pub struct LauncherGame {
    pub install_dir: Option<StrictPath>,
    pub prefix: Option<StrictPath>,
    pub platform: Option<Os>,
    /// Store that the game came from, if that's different from the root's store.
    pub store: Option<Store>,
}

impl LauncherGame {
    pub fn is_empty(&self) -> bool {
        self.install_dir.is_none() && self.prefix.is_none() && self.platform.is_none()
    }

    pub fn replace_in_paths(&self, old: &StrictPath, new: &StrictPath) -> Self {
        let replace = |path: &StrictPath| {
            if new.is_prefix_of(path) || path == new {
                path.clone()
            } else {
                path.replace(old, new)
            }
        };
        Self {
            install_dir: self.install_dir.as_ref().map(replace),
            prefix: self.prefix.as_ref().map(replace),
            platform: self.platform,
            store: self.store,
        }
    }

    /// A launcher's prefix may hold the real prefix in `pfx`, so that comes first.
    /// But if `pfx` is a broken symlink or links back to the prefix (e.g., with umu),
    /// then only the prefix itself is a candidate.
    pub fn prefix_candidates(&self) -> Vec<StrictPath> {
        let Some(prefix) = &self.prefix else {
            return vec![];
        };
        let mut candidates = vec![];
        let pfx = prefix.joined("pfx");
        if !(pfx.is_symlink() && (!pfx.exists() || pfx.equivalent(prefix))) {
            candidates.push(pfx);
        }
        candidates.push(prefix.clone());
        candidates
    }
}

impl Launchers {
    pub fn get_game(&self, root: &Root, game: &str) -> impl Iterator<Item = &LauncherGame> {
        self.games
            .get(root)
            .and_then(|root| root.get(game))
            .unwrap_or(&self.empty)
            .iter()
    }

    pub fn all_games(&self) -> impl Iterator<Item = (&str, &LauncherGame)> {
        self.games.values().flat_map(|by_game| {
            by_game
                .iter()
                .flat_map(|(name, entries)| entries.iter().map(move |entry| (name.as_str(), entry)))
        })
    }

    /// Stores of the copies that are currently installed.
    /// A launcher may also list games that only have a leftover prefix, so those don't count.
    pub fn installed_stores(&self, game: &str) -> BTreeSet<Store> {
        let copies: Vec<_> = self
            .games
            .iter()
            .flat_map(|(root, by_game)| {
                by_game.get(game).into_iter().flatten().filter_map(|entry| {
                    let store = entry.store.unwrap_or_else(|| root.store());
                    Some((store, entry.install_dir.as_ref()?))
                })
            })
            .collect();

        // An "other" root may contain the same copy that we already found for a specific store.
        let is_duplicate = |dir: &StrictPath| {
            copies
                .iter()
                .any(|(store, other)| *store != Store::Other && other.equivalent(dir))
        };

        copies
            .iter()
            .filter(|(store, dir)| *store != Store::Other || !is_duplicate(dir))
            .map(|(store, _)| *store)
            .collect()
    }

    pub fn scan(
        roots: &[Root],
        manifest: &Manifest,
        subjects: &[String],
        title_finder: &TitleFinder,
        legendary: Option<StrictPath>,
    ) -> Self {
        Self::scan_roots(roots, Some((manifest, subjects)), title_finder, legendary)
    }

    pub fn scan_prefixes(roots: &[Root], title_finder: &TitleFinder, legendary: Option<StrictPath>) -> Self {
        Self::scan_roots(roots, None, title_finder, legendary)
    }

    fn scan_roots(
        roots: &[Root],
        generic_input: Option<(&Manifest, &[String])>,
        title_finder: &TitleFinder,
        legendary: Option<StrictPath>,
    ) -> Self {
        let mut instance = Self::default();
        let prefixes_only = generic_input.is_none();

        for root in roots {
            if root.is_game_specific() {
                log::trace!("Skipping launcher info for game-specific root: {:?}", root);
                continue;
            }

            let found = match root {
                Root::Epic(inner) if epic::is_v2(inner) => Some(epic::scan(inner, title_finder)),
                Root::Faugus(inner) => Some(faugus::scan(inner, title_finder)),
                Root::Gog(_) | Root::GogGalaxy(_) => {
                    generic_input.map(|(manifest, subjects)| gog::scan(root, manifest, subjects, title_finder))
                }
                Root::Heroic(inner) => Some(heroic::scan(inner, title_finder, legendary.as_ref())),
                Root::Legendary(inner) if !prefixes_only => Some(legendary::scan(inner, title_finder)),
                Root::Lutris(inner) => Some(lutris::scan(inner, title_finder)),
                _ => generic_input.map(|(manifest, subjects)| generic::scan(root, manifest, subjects)),
            };
            let Some(mut found) = found else {
                log::trace!("Skipping launcher info without prefixes for root: {:?}", root);
                continue;
            };
            found.retain(|_k, v| {
                v.retain(|x| {
                    if prefixes_only {
                        x.prefix.is_some()
                    } else {
                        !x.is_empty()
                    }
                });
                !v.is_empty()
            });
            log::debug!("launcher games found ({:?}): {:#?}", root, found);
            if !found.is_empty() {
                let root_games = instance.games.entry(root.clone()).or_default();
                for (game, entries) in found {
                    root_games.entry(game).or_default().extend(entries);
                }
            }
        }

        instance
    }

    #[cfg(test)]
    pub fn scan_dirs(roots: &[Root], manifest: &Manifest, subjects: &[String]) -> Self {
        Self::scan(roots, manifest, subjects, &TitleFinder::default(), None)
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use velcro::{btree_set, hash_map};

    use super::*;
    use crate::{
        resource::{ResourceFile, config::root},
        testing::repo,
    };

    fn game_with_prefix(prefix: StrictPath) -> LauncherGame {
        LauncherGame {
            install_dir: None,
            prefix: Some(prefix),
            platform: None,
            store: None,
        }
    }

    fn game_with_install_dir(install_dir: StrictPath) -> LauncherGame {
        LauncherGame {
            install_dir: Some(install_dir),
            prefix: None,
            platform: None,
            store: None,
        }
    }

    #[test]
    fn launcher_prefix_tries_pfx_first() {
        let tmp = tempfile::tempdir().unwrap();
        let prefix = StrictPath::from(tmp.path());

        assert_eq!(
            vec![prefix.joined("pfx"), prefix.clone()],
            game_with_prefix(prefix).prefix_candidates()
        );
    }

    #[cfg(unix)]
    #[test]
    fn launcher_prefix_skips_pfx_that_links_back() {
        let tmp = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(tmp.path(), tmp.path().join("pfx")).unwrap();
        let prefix = StrictPath::from(tmp.path());

        assert_eq!(vec![prefix.clone()], game_with_prefix(prefix).prefix_candidates());
    }

    #[cfg(unix)]
    #[test]
    fn launcher_prefix_keeps_pfx_symlink_to_different_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let prefix_dir = tmp.path().join("prefix");
        let external_pfx = tmp.path().join("external_pfx");
        std::fs::create_dir(&prefix_dir).unwrap();
        std::fs::create_dir(&external_pfx).unwrap();
        std::os::unix::fs::symlink(&external_pfx, prefix_dir.join("pfx")).unwrap();
        let prefix = StrictPath::from(prefix_dir.as_path());

        assert_eq!(
            vec![prefix.joined("pfx"), prefix.clone()],
            game_with_prefix(prefix).prefix_candidates()
        );
    }

    #[test]
    fn launcher_game_replace_in_paths() {
        let game = LauncherGame {
            install_dir: Some(StrictPath::new("/home/user/games/foo")),
            prefix: Some(StrictPath::new("/home/user/prefixes/foo")),
            platform: Some(Os::Windows),
            store: Some(Store::Gog),
        };
        let replaced = game.replace_in_paths(
            &StrictPath::new("/home/user"),
            &StrictPath::new("/home/user/.var/app/example"),
        );
        assert_eq!(
            LauncherGame {
                install_dir: Some(StrictPath::new("/home/user/.var/app/example/games/foo")),
                prefix: Some(StrictPath::new("/home/user/.var/app/example/prefixes/foo")),
                platform: Some(Os::Windows),
                store: Some(Store::Gog),
            },
            replaced,
        );

        let partial = LauncherGame {
            install_dir: None,
            prefix: Some(StrictPath::new("/other/prefix")),
            platform: Some(Os::Linux),
            store: None,
        };
        assert_eq!(
            partial,
            partial.replace_in_paths(&StrictPath::new("/home/user"), &StrictPath::new("/translated")),
        );

        // Paths already rooted under `new` (e.g., host-resolved Flatpak prefixes) are not double-prefixed.
        let already_flatpak = LauncherGame {
            install_dir: Some(StrictPath::new("/home/user/games/foo")),
            prefix: Some(StrictPath::new(
                "/home/user/.var/app/com.epicgames.eglv2/data/com.epicgames.eglv2/compat/compatdata/art/pfx",
            )),
            platform: Some(Os::Windows),
            store: None,
        };
        assert_eq!(
            LauncherGame {
                install_dir: Some(StrictPath::new("/home/user/.var/app/com.epicgames.eglv2/games/foo")),
                prefix: Some(StrictPath::new(
                    "/home/user/.var/app/com.epicgames.eglv2/data/com.epicgames.eglv2/compat/compatdata/art/pfx",
                )),
                platform: Some(Os::Windows),
                store: None,
            },
            already_flatpak.replace_in_paths(
                &StrictPath::new("/home/user"),
                &StrictPath::new("/home/user/.var/app/com.epicgames.eglv2"),
            ),
        );
    }

    #[test]
    fn installed_stores_ignores_entries_without_install_dir() {
        let installed = game_with_install_dir(StrictPath::new("/games/foo"));
        let uninstalled = game_with_prefix(StrictPath::new("/prefixes/foo"));

        let launchers = Launchers {
            games: hash_map! {
                Root::new("/steam", Store::Steam): hash_map! {
                    "both".to_string(): btree_set! { installed.clone() },
                    "steam".to_string(): btree_set! { installed.clone() },
                },
                Root::new("/gog", Store::Gog): hash_map! {
                    "both".to_string(): btree_set! { installed.clone(), uninstalled.clone() },
                    "steam".to_string(): btree_set! { uninstalled.clone() },
                    "neither".to_string(): btree_set! { uninstalled.clone() },
                },
            },
            ..Default::default()
        };

        assert_eq!(
            btree_set! { Store::Gog, Store::Steam },
            launchers.installed_stores("both")
        );
        assert_eq!(btree_set! { Store::Steam }, launchers.installed_stores("steam"));
        assert_eq!(BTreeSet::new(), launchers.installed_stores("neither"));
        assert_eq!(BTreeSet::new(), launchers.installed_stores("unknown"));
    }

    #[test]
    fn installed_stores_ignores_other_root_with_same_install_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let root = StrictPath::from(tmp.path());
        let installed = |dir: &str| btree_set! { game_with_install_dir(root.joined(dir)) };

        let launchers = Launchers {
            games: hash_map! {
                Root::new(root.clone(), Store::Gog): hash_map! {
                    "same".to_string(): installed("foo"),
                    "separate".to_string(): installed("foo"),
                },
                Root::new(root.clone(), Store::Other): hash_map! {
                    "same".to_string(): installed("foo"),
                    "separate".to_string(): installed("bar"),
                    "other".to_string(): installed("foo"),
                },
            },
            ..Default::default()
        };

        assert_eq!(btree_set! { Store::Gog }, launchers.installed_stores("same"));
        assert_eq!(
            btree_set! { Store::Gog, Store::Other },
            launchers.installed_stores("separate")
        );
        assert_eq!(btree_set! { Store::Other }, launchers.installed_stores("other"));
    }

    #[test]
    fn installed_stores_uses_original_store_for_heroic_games() {
        let manifest = Manifest::load_from_string("{ game-1: {}, game-2: {} }").unwrap();
        let title_finder = TitleFinder::new(&Default::default(), manifest.clone(), Default::default());
        let installed_stores = |heroic: &str, legendary: &str, game: &str| {
            let root = Root::new(format!("{}/tests/launchers/{heroic}", repo()), Store::Heroic);
            let legendary = StrictPath::new(format!("{}/tests/launchers/{legendary}", repo()));
            Launchers::scan(&[root], &manifest, &[], &title_finder, Some(legendary)).installed_stores(game)
        };

        assert_eq!(
            btree_set! { Store::Epic },
            installed_stores("heroic-legendary", "legendary", "game-1")
        );
        assert_eq!(
            btree_set! { Store::Gog },
            installed_stores("heroic-gog-with-store-cache", "missing", "game-1")
        );
        assert_eq!(
            btree_set! { Store::Prime },
            installed_stores("heroic-nile", "missing", "game-1")
        );
        assert_eq!(
            btree_set! { Store::Other },
            installed_stores("heroic-sideload", "missing", "game-1")
        );

        // This one is in the library and has a leftover prefix, but it isn't installed.
        assert_eq!(
            BTreeSet::new(),
            installed_stores("heroic-legendary", "legendary", "game-2")
        );
    }

    #[test]
    fn scan_dispatches_roots_skips_game_specific_and_collects_all_games() {
        let tmp = tempfile::tempdir().unwrap();
        let epic_v1_dir = tmp.path().join("epic-v1");
        std::fs::create_dir_all(epic_v1_dir.join("Generic Game")).unwrap();
        let gog_dir = tmp.path().join("gog");
        std::fs::create_dir_all(gog_dir.join("Renamed GOG")).unwrap();
        std::fs::write(
            gog_dir.join("Renamed GOG/goggame-100.info"),
            r#"{"gameId":"100","rootGameId":"100","name":"Unrelated"}"#,
        )
        .unwrap();
        let gog_galaxy_dir = tmp.path().join("gog-galaxy");
        std::fs::create_dir_all(gog_galaxy_dir.join("Renamed Galaxy")).unwrap();
        std::fs::write(
            gog_galaxy_dir.join("Renamed Galaxy/goggame-100.info"),
            r#"{"gameId":"100","rootGameId":"100","name":"Unrelated"}"#,
        )
        .unwrap();
        let empty_legendary = tmp.path().join("empty-legendary");
        std::fs::create_dir_all(&empty_legendary).unwrap();

        let manifest = Manifest::load_from_string(
            r#"
            Exact Match:
              files:
                <base>/file1.txt: {}
            Fuzzy Match:
              files:
                <base>/file1.txt: {}
            game-1:
              files:
                <base>/file1.txt: {}
            windows-game:
              files:
                <base>/file1.txt: {}
            Generic Game:
              files:
                <base>/file1.txt: {}
            GOG Game:
              gog:
                id: 100
              files:
                <base>/file1.txt: {}
            "#,
        )
        .unwrap();
        let title_finder = TitleFinder::new(&Default::default(), manifest.clone(), Default::default());
        let subjects: Vec<_> = manifest.0.keys().cloned().collect();

        let epic_v2_root = Root::Epic(root::Epic {
            path: format!("{}/tests/launchers/epic-v2", repo()).into(),
        });
        let epic_v1_root = Root::Epic(root::Epic {
            path: StrictPath::from(epic_v1_dir.as_path()),
        });
        let gog_root = Root::Gog(root::Gog {
            path: StrictPath::from(gog_dir.as_path()),
        });
        let gog_galaxy_root = Root::GogGalaxy(root::GogGalaxy {
            path: StrictPath::from(gog_galaxy_dir.as_path()),
        });
        let faugus_root = Root::Faugus(root::Faugus {
            path: format!("{}/tests/launchers/faugus", repo()).into(),
        });
        let heroic_root = Root::Heroic(root::Heroic {
            path: format!("{}/tests/launchers/heroic-gog-with-store-cache", repo()).into(),
        });
        let legendary_root = Root::Legendary(root::Legendary {
            path: format!("{}/tests/launchers/legendary", repo()).into(),
        });
        let lutris_root = Root::Lutris(root::Lutris {
            path: format!("{}/tests/launchers/lutris-spec", repo()).into(),
            database: None,
        });
        let game_specific_root = Root::Lutris(root::Lutris {
            path: StrictPath::new("/games/<game>"),
            database: Some(format!("{}/tests/launchers/lutris-db/pga.db", repo()).into()),
        });

        let roots = vec![
            epic_v2_root.clone(),
            epic_v1_root.clone(),
            gog_root.clone(),
            gog_galaxy_root.clone(),
            faugus_root.clone(),
            heroic_root.clone(),
            legendary_root.clone(),
            lutris_root.clone(),
            game_specific_root.clone(),
        ];

        let launchers = Launchers::scan(
            &roots,
            &manifest,
            &subjects,
            &title_finder,
            Some(StrictPath::from(empty_legendary.as_path())),
        );

        let epic_exact = LauncherGame {
            install_dir: Some(StrictPath::new("/exact")),
            prefix: Some(epic_v2_root.path().joined("compat/compatdata/exact/pfx")),
            platform: Some(Os::Windows),
            store: None,
        };
        let epic_fuzzy = LauncherGame {
            install_dir: Some(StrictPath::new("/fuzzy")),
            prefix: None,
            platform: None,
            store: None,
        };
        let generic_entry = LauncherGame {
            install_dir: Some(epic_v1_root.path().joined("Generic Game")),
            prefix: None,
            platform: None,
            store: None,
        };
        let gog_entry = LauncherGame {
            install_dir: Some(gog_root.path().joined("Renamed GOG")),
            prefix: None,
            platform: None,
            store: None,
        };
        let gog_galaxy_entry = LauncherGame {
            install_dir: Some(gog_galaxy_root.path().joined("Renamed Galaxy")),
            prefix: None,
            platform: None,
            store: None,
        };
        let faugus_exact = LauncherGame {
            install_dir: Some(StrictPath::new("/path/to/game")),
            prefix: Some(StrictPath::new("/home/user/Faugus/game-title")),
            platform: Some(Os::Windows),
            store: None,
        };
        let faugus_fuzzy = LauncherGame {
            install_dir: None,
            prefix: None,
            platform: Some(Os::HOST),
            store: None,
        };
        let heroic_entry = LauncherGame {
            install_dir: Some(StrictPath::new("/games/game-1")),
            prefix: Some(StrictPath::new("/prefixes/game-1")),
            platform: Some(Os::Windows),
            store: Some(Store::Gog),
        };
        let legendary_entry = LauncherGame {
            install_dir: Some(StrictPath::new("/games/game-1")),
            prefix: None,
            platform: Some(Os::Windows),
            store: None,
        };
        let lutris_entry = LauncherGame {
            install_dir: Some(StrictPath::new("/home/deck/Games/service/windows-game/drive_c/game")),
            prefix: Some(StrictPath::new("/home/deck/Games/service/windows-game")),
            platform: Some(Os::Windows),
            store: None,
        };

        assert_eq!(
            vec![&epic_exact],
            launchers.get_game(&epic_v2_root, "Exact Match").collect::<Vec<_>>()
        );
        assert_eq!(
            vec![&epic_fuzzy],
            launchers.get_game(&epic_v2_root, "Fuzzy Match").collect::<Vec<_>>()
        );
        assert_eq!(
            vec![&generic_entry],
            launchers.get_game(&epic_v1_root, "Generic Game").collect::<Vec<_>>()
        );
        assert_eq!(
            vec![&gog_entry],
            launchers.get_game(&gog_root, "GOG Game").collect::<Vec<_>>()
        );
        assert_eq!(
            vec![&gog_galaxy_entry],
            launchers.get_game(&gog_galaxy_root, "GOG Game").collect::<Vec<_>>()
        );
        assert_eq!(
            vec![&faugus_exact],
            launchers.get_game(&faugus_root, "Exact Match").collect::<Vec<_>>()
        );
        assert_eq!(
            vec![&faugus_fuzzy],
            launchers.get_game(&faugus_root, "Fuzzy Match").collect::<Vec<_>>()
        );
        assert_eq!(
            vec![&heroic_entry],
            launchers.get_game(&heroic_root, "game-1").collect::<Vec<_>>()
        );
        assert_eq!(
            vec![&legendary_entry],
            launchers.get_game(&legendary_root, "game-1").collect::<Vec<_>>()
        );
        assert_eq!(
            vec![&lutris_entry],
            launchers.get_game(&lutris_root, "windows-game").collect::<Vec<_>>()
        );
        // Game-specific root is skipped even though its database points to a real Lutris DB.
        assert_eq!(
            Vec::<&LauncherGame>::new(),
            launchers
                .get_game(&game_specific_root, "windows-game")
                .collect::<Vec<_>>()
        );

        let all: BTreeSet<(&str, &LauncherGame)> = launchers.all_games().collect();
        assert_eq!(
            BTreeSet::from([
                ("Exact Match", &epic_exact),
                ("Fuzzy Match", &epic_fuzzy),
                ("Generic Game", &generic_entry),
                ("GOG Game", &gog_entry),
                ("GOG Game", &gog_galaxy_entry),
                ("Exact Match", &faugus_exact),
                ("Fuzzy Match", &faugus_fuzzy),
                ("game-1", &heroic_entry),
                ("game-1", &legendary_entry),
                ("windows-game", &lutris_entry),
            ]),
            all,
        );
    }

    #[test]
    fn scan_prunes_empty_launcher_game_entries() {
        let tmp = tempfile::tempdir().unwrap();
        let epic_dir = tmp.path().join("epic-v2");
        std::fs::create_dir_all(epic_dir.join("cache/prod")).unwrap();
        std::fs::write(
            epic_dir.join("installations.jsonl"),
            concat!(
                "{\"version\":1}\n",
                "{\"itemId\":\"empty-only\",\"complete\":true,\"platform\":\"Linux\"}\n",
                "{\"itemId\":\"mixed-empty\",\"complete\":true,\"platform\":\"Linux\"}\n",
                "{\"itemId\":\"mixed-valid\",\"complete\":true,\"dir\":\"/games/mixed\",\"platform\":\"Linux\"}\n",
            ),
        )
        .unwrap();
        std::fs::write(
            epic_dir.join("cache/prod/catalog-cache.json"),
            serde_json::json!({
                "items": {
                    "empty-only": { "item": { "id": "empty-only", "title": "Empty Game" } },
                    "mixed-empty": { "item": { "id": "mixed-empty", "title": "Mixed Game" } },
                    "mixed-valid": { "item": { "id": "mixed-valid", "title": "Mixed Game" } },
                }
            })
            .to_string(),
        )
        .unwrap();

        let manifest = Manifest::load_from_string(
            r#"
            Empty Game:
              files:
                <base>/file1.txt: {}
            Mixed Game:
              files:
                <base>/file1.txt: {}
            "#,
        )
        .unwrap();
        let title_finder = TitleFinder::new(&Default::default(), manifest.clone(), Default::default());
        let subjects: Vec<_> = manifest.0.keys().cloned().collect();
        let epic_root = Root::Epic(root::Epic {
            path: StrictPath::from(epic_dir.as_path()),
        });

        let launchers = Launchers::scan(
            std::slice::from_ref(&epic_root),
            &manifest,
            &subjects,
            &title_finder,
            None,
        );

        assert!(launchers.get_game(&epic_root, "Empty Game").next().is_none());
        let expected = LauncherGame {
            install_dir: Some(StrictPath::new("/games/mixed")),
            prefix: None,
            platform: None,
            store: None,
        };
        assert_eq!(
            vec![&expected],
            launchers.get_game(&epic_root, "Mixed Game").collect::<Vec<_>>(),
        );
        assert_eq!(
            vec![("Mixed Game", &expected)],
            launchers.all_games().collect::<Vec<_>>(),
        );
    }

    #[test]
    fn scan_prefixes_skips_non_prefix_roots_and_entries_without_prefix() {
        let tmp = tempfile::tempdir().unwrap();
        let epic_v1_dir = tmp.path().join("epic-v1");
        std::fs::create_dir_all(epic_v1_dir.join("Generic Game")).unwrap();
        let steam_dir = tmp.path().join("steam");
        std::fs::create_dir_all(steam_dir.join("steamapps/common/Generic Game")).unwrap();
        let gog_dir = tmp.path().join("gog");
        std::fs::create_dir_all(gog_dir.join("Generic Game")).unwrap();
        let gog_galaxy_dir = tmp.path().join("gog-galaxy");
        std::fs::create_dir_all(gog_galaxy_dir.join("Generic Game")).unwrap();
        let empty_legendary = tmp.path().join("empty-legendary");
        std::fs::create_dir_all(&empty_legendary).unwrap();

        let manifest = Manifest::load_from_string(
            r#"
            Exact Match:
              files:
                <base>/file1.txt: {}
            Fuzzy Match:
              files:
                <base>/file1.txt: {}
            game-1:
              files:
                <base>/file1.txt: {}
            windows-game:
              files:
                <base>/file1.txt: {}
            Generic Game:
              files:
                <base>/file1.txt: {}
            "#,
        )
        .unwrap();
        let title_finder = TitleFinder::new(&Default::default(), manifest.clone(), Default::default());

        let epic_v2_root = Root::Epic(root::Epic {
            path: format!("{}/tests/launchers/epic-v2", repo()).into(),
        });
        let epic_v1_root = Root::Epic(root::Epic {
            path: StrictPath::from(epic_v1_dir.as_path()),
        });
        let steam_root = Root::Steam(root::Steam {
            path: StrictPath::from(steam_dir.as_path()),
        });
        let gog_root = Root::Gog(root::Gog {
            path: StrictPath::from(gog_dir.as_path()),
        });
        let gog_galaxy_root = Root::GogGalaxy(root::GogGalaxy {
            path: StrictPath::from(gog_galaxy_dir.as_path()),
        });
        let faugus_root = Root::Faugus(root::Faugus {
            path: format!("{}/tests/launchers/faugus", repo()).into(),
        });
        let heroic_root = Root::Heroic(root::Heroic {
            path: format!("{}/tests/launchers/heroic-gog-with-store-cache", repo()).into(),
        });
        let legendary_root = Root::Legendary(root::Legendary {
            path: format!("{}/tests/launchers/legendary", repo()).into(),
        });
        let lutris_root = Root::Lutris(root::Lutris {
            path: format!("{}/tests/launchers/lutris-spec", repo()).into(),
            database: None,
        });
        let game_specific_root = Root::Lutris(root::Lutris {
            path: StrictPath::new("/games/<game>"),
            database: Some(format!("{}/tests/launchers/lutris-db/pga.db", repo()).into()),
        });

        let roots = vec![
            epic_v2_root.clone(),
            epic_v1_root.clone(),
            steam_root.clone(),
            gog_root.clone(),
            gog_galaxy_root.clone(),
            faugus_root.clone(),
            heroic_root.clone(),
            legendary_root.clone(),
            lutris_root.clone(),
            game_specific_root.clone(),
        ];

        let launchers =
            Launchers::scan_prefixes(&roots, &title_finder, Some(StrictPath::from(empty_legendary.as_path())));

        let epic_exact = LauncherGame {
            install_dir: Some(StrictPath::new("/exact")),
            prefix: Some(epic_v2_root.path().joined("compat/compatdata/exact/pfx")),
            platform: Some(Os::Windows),
            store: None,
        };
        let faugus_exact = LauncherGame {
            install_dir: Some(StrictPath::new("/path/to/game")),
            prefix: Some(StrictPath::new("/home/user/Faugus/game-title")),
            platform: Some(Os::Windows),
            store: None,
        };
        let heroic_entry = LauncherGame {
            install_dir: Some(StrictPath::new("/games/game-1")),
            prefix: Some(StrictPath::new("/prefixes/game-1")),
            platform: Some(Os::Windows),
            store: Some(Store::Gog),
        };
        let lutris_entry = LauncherGame {
            install_dir: Some(StrictPath::new("/home/deck/Games/service/windows-game/drive_c/game")),
            prefix: Some(StrictPath::new("/home/deck/Games/service/windows-game")),
            platform: Some(Os::Windows),
            store: None,
        };

        assert_eq!(
            BTreeSet::from([
                ("Exact Match", &epic_exact),
                ("Exact Match", &faugus_exact),
                ("game-1", &heroic_entry),
                ("windows-game", &lutris_entry),
            ]),
            launchers.all_games().collect::<BTreeSet<_>>(),
        );
        assert!(launchers.get_game(&epic_v2_root, "Fuzzy Match").next().is_none());
        assert!(launchers.get_game(&faugus_root, "Fuzzy Match").next().is_none());
        assert!(launchers.get_game(&epic_v1_root, "Generic Game").next().is_none());
        assert!(launchers.get_game(&steam_root, "Generic Game").next().is_none());
        assert!(launchers.get_game(&gog_root, "Generic Game").next().is_none());
        assert!(launchers.get_game(&gog_galaxy_root, "Generic Game").next().is_none());
        assert!(launchers.get_game(&legendary_root, "game-1").next().is_none());
        assert!(launchers.get_game(&game_specific_root, "windows-game").next().is_none());
    }
}
