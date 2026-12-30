mod epic;
mod faugus;
mod generic;
pub mod heroic;
mod legendary;
mod lutris;

use std::collections::{BTreeSet, HashMap, HashSet};

use crate::{
    path::CommonPath,
    prelude::StrictPath,
    resource::{
        config::Root,
        manifest::{Game, Manifest, Os},
    },
    scan::{TitleFinder, steam::is_home_or_root},
};

/// Some launchers only track the folder where a game starts (e.g., its working directory),
/// which may be a subfolder of the actual install folder, such as `<base>/Binaries/Win64`.
/// This finds any parent folders with the same name as one of the game's known install folders,
/// aside from differences in case, spaces, and punctuation.
pub fn find_parent_install_dirs(start_dir: &StrictPath, title: &str, game: &Game) -> Vec<StrictPath> {
    fn simplify(name: &str) -> String {
        name.chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect()
    }

    // The manifest may have a nested folder, like `Series/Episode 1`.
    let known: Vec<Vec<String>> = std::iter::once(vec![simplify(title)])
        .chain(
            game.install_dir
                .keys()
                .map(|dir| dir.split(['/', '\\']).map(simplify).collect()),
        )
        .filter(|parts: &Vec<String>| parts.iter().all(|part| !part.is_empty()))
        .collect();

    let home = CommonPath::Home.get().map(StrictPath::new);
    // Innermost first. We stay inside of any Wine prefix, since that folder may be named like the game too.
    let parents: Vec<(String, StrictPath)> = std::iter::successors(Some(start_dir.clone()), StrictPath::parent)
        .take_while(|dir| !is_home_or_root(dir, home.as_ref()))
        .map(|dir| (dir.leaf_lexical().unwrap_or_default(), dir))
        .take_while(|(name, _)| name != "drive_c")
        .skip(1)
        .map(|(name, dir)| (simplify(&name), dir))
        .collect();

    (0..parents.len())
        .filter(|i| {
            let candidate = &parents[*i..];
            known.iter().any(|parts| {
                parts.len() <= candidate.len()
                    && parts.iter().rev().zip(candidate).all(|(part, (name, _))| part == name)
            })
        })
        .map(|i| parents[i].1.clone())
        .collect()
}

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

fn add_parent_install_dirs(games: &mut HashMap<String, HashSet<LauncherGame>>, manifest: &Manifest) {
    for (title, entries) in games {
        let Some(game) = manifest.0.get(title) else {
            continue;
        };
        let mut parents = vec![];
        for entry in entries.iter() {
            let Some(start_dir) = &entry.install_dir else {
                continue;
            };
            for install_dir in find_parent_install_dirs(start_dir, title, game) {
                log::debug!("[{title}] found install folder {install_dir:?} above {start_dir:?}");
                parents.push(LauncherGame {
                    install_dir: Some(install_dir),
                    // The original entry already covers the prefix.
                    prefix: None,
                    platform: entry.platform,
                });
            }
        }
        entries.extend(parents);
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
            if let Some((manifest, _)) = generic_input
                && matches!(root, Root::Faugus(_) | Root::Heroic(_) | Root::Lutris(_))
            {
                // These launchers may only know the executable or working directory (e.g., for sideloaded games).
                add_parent_install_dirs(&mut found, manifest);
            }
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

    use super::*;
    use crate::{
        resource::{
            ResourceFile,
            config::root,
            manifest::{GameInstallDirEntry, Store},
        },
        testing::repo,
    };

    #[test]
    fn parent_install_dirs() {
        for (start_dir, title, install_dirs, expected) in [
            // Different punctuation, case, and spacing:
            (
                "/games/FOO Bar BAZ/Project/Binaries/Win64",
                "Something Else",
                vec!["Foo Bar! Baz"],
                vec!["/games/FOO Bar BAZ"],
            ),
            ("/games/foo_bar/bin", "Foo: Bar", vec![], vec!["/games/foo_bar"]),
            ("C:/Games/Foo Bar/bin", "Foo: Bar", vec![], vec!["C:/Games/Foo Bar"]),
            // More than one possibility:
            (
                "/games/Foo/Foo/bin",
                "Foo",
                vec![],
                vec!["/games/Foo/Foo", "/games/Foo"],
            ),
            // Nested install folder:
            (
                "/games/Trilogy/Episode 1/bin",
                "Foo",
                vec!["Trilogy/Episode 1"],
                vec!["/games/Trilogy/Episode 1"],
            ),
            ("/games/Episode 1/bin", "Foo", vec!["Trilogy/Episode 1"], vec![]),
            // Wine prefix with a known name:
            (
                "/games/foo-bar/drive_c/Foo Bar/bin",
                "Foo: Bar",
                vec![],
                vec!["/games/foo-bar/drive_c/Foo Bar"],
            ),
            ("/games/foo-bar/drive_c", "Foo: Bar", vec![], vec![]),
            // No parent with a known name:
            ("/games/Foo", "Foo", vec![], vec![]),
            ("/games/Foo 2/bin", "Foo", vec!["Foo 3"], vec![]),
            ("/games/---/bin", "!!!", vec!["..."], vec![]),
        ] {
            let game = Game {
                install_dir: install_dirs
                    .into_iter()
                    .map(|x| (x.to_string(), GameInstallDirEntry {}))
                    .collect(),
                ..Default::default()
            };
            assert_eq!(
                expected.into_iter().map(StrictPath::new).collect::<Vec<_>>(),
                find_parent_install_dirs(&StrictPath::new(start_dir), title, &game),
                "{start_dir}"
            );
        }
    }

    #[test]
    fn parent_install_dirs_stops_at_home() {
        let home = StrictPath::new(CommonPath::Home.get().unwrap());
        let title = home.leaf_lexical().unwrap();

        assert_eq!(
            vec![home.joined(&title).rendered()],
            find_parent_install_dirs(&home.joined(&title).joined("bin"), &title, &Game::default()),
        );
    }

    #[test]
    fn scan_adds_parent_install_dir_when_game_starts_in_subfolder() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join("games")).unwrap();
        std::fs::write(
            tmp.path().join("games/foo-bar.yml"),
            r#"
            name: Foo Bar
            game:
              exe: /games/Foo Bar/bin/foo.exe
              prefix: /prefixes/foo-bar
            "#,
        )
        .unwrap();
        let manifest = Manifest::load_from_string(
            r#"
            "Foo: Bar":
              files:
                <base>/save.dat: {}
            "#,
        )
        .unwrap();
        let title_finder = TitleFinder::new(&Default::default(), &manifest, Default::default());
        let root = Root::new(StrictPath::from(tmp.path()), Store::Lutris);
        let title = "Foo: Bar".to_string();
        let roots = std::slice::from_ref(&root);

        let launchers = Launchers::scan(roots, &manifest, std::slice::from_ref(&title), &title_finder, None);

        assert_eq!(
            BTreeSet::from([
                LauncherGame {
                    install_dir: Some(StrictPath::new("/games/Foo Bar")),
                    prefix: None,
                    platform: Some(Os::Windows),
                },
                LauncherGame {
                    install_dir: Some(StrictPath::new("/games/Foo Bar/bin")),
                    prefix: Some(StrictPath::new("/prefixes/foo-bar")),
                    platform: Some(Os::Windows),
                },
            ]),
            launchers.get_game(&root, &title).cloned().collect::<BTreeSet<_>>(),
        );
    }

    fn game_with_prefix(prefix: StrictPath) -> LauncherGame {
        LauncherGame {
            install_dir: None,
            prefix: Some(prefix),
            platform: None,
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
            },
            replaced,
        );

        let partial = LauncherGame {
            install_dir: None,
            prefix: Some(StrictPath::new("/other/prefix")),
            platform: Some(Os::Linux),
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
        };
        assert_eq!(
            LauncherGame {
                install_dir: Some(StrictPath::new("/home/user/.var/app/com.epicgames.eglv2/games/foo")),
                prefix: Some(StrictPath::new(
                    "/home/user/.var/app/com.epicgames.eglv2/data/com.epicgames.eglv2/compat/compatdata/art/pfx",
                )),
                platform: Some(Os::Windows),
            },
            already_flatpak.replace_in_paths(
                &StrictPath::new("/home/user"),
                &StrictPath::new("/home/user/.var/app/com.epicgames.eglv2"),
            ),
        );
    }

    #[test]
    fn scan_dispatches_roots_skips_game_specific_and_collects_all_games() {
        let tmp = tempfile::tempdir().unwrap();
        let epic_v1_dir = tmp.path().join("epic-v1");
        std::fs::create_dir_all(epic_v1_dir.join("Generic Game")).unwrap();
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
        let title_finder = TitleFinder::new(&Default::default(), &manifest, Default::default());
        let subjects: Vec<_> = manifest.0.keys().cloned().collect();

        let epic_v2_root = Root::Epic(root::Epic {
            path: format!("{}/tests/launchers/epic-v2", repo()).into(),
        });
        let epic_v1_root = Root::Epic(root::Epic {
            path: StrictPath::from(epic_v1_dir.as_path()),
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
        };
        let epic_fuzzy = LauncherGame {
            install_dir: Some(StrictPath::new("/fuzzy")),
            prefix: None,
            platform: None,
        };
        let generic_entry = LauncherGame {
            install_dir: Some(epic_v1_root.path().joined("Generic Game")),
            prefix: None,
            platform: None,
        };
        let faugus_exact = LauncherGame {
            install_dir: Some(StrictPath::new("/path/to/game")),
            prefix: Some(StrictPath::new("/home/user/Faugus/game-title")),
            platform: Some(Os::Windows),
        };
        let faugus_fuzzy = LauncherGame {
            install_dir: None,
            prefix: None,
            platform: Some(Os::HOST),
        };
        let heroic_entry = LauncherGame {
            install_dir: Some(StrictPath::new("/games/game-1")),
            prefix: Some(StrictPath::new("/prefixes/game-1")),
            platform: Some(Os::Windows),
        };
        let legendary_entry = LauncherGame {
            install_dir: Some(StrictPath::new("/games/game-1")),
            prefix: None,
            platform: Some(Os::Windows),
        };
        let lutris_entry = LauncherGame {
            install_dir: Some(StrictPath::new("/home/deck/Games/service/windows-game/drive_c/game")),
            prefix: Some(StrictPath::new("/home/deck/Games/service/windows-game")),
            platform: Some(Os::Windows),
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
        let title_finder = TitleFinder::new(&Default::default(), &manifest, Default::default());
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
        let title_finder = TitleFinder::new(&Default::default(), &manifest, Default::default());

        let epic_v2_root = Root::Epic(root::Epic {
            path: format!("{}/tests/launchers/epic-v2", repo()).into(),
        });
        let epic_v1_root = Root::Epic(root::Epic {
            path: StrictPath::from(epic_v1_dir.as_path()),
        });
        let steam_root = Root::Steam(root::Steam {
            path: StrictPath::from(steam_dir.as_path()),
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
        };
        let faugus_exact = LauncherGame {
            install_dir: Some(StrictPath::new("/path/to/game")),
            prefix: Some(StrictPath::new("/home/user/Faugus/game-title")),
            platform: Some(Os::Windows),
        };
        let heroic_entry = LauncherGame {
            install_dir: Some(StrictPath::new("/games/game-1")),
            prefix: Some(StrictPath::new("/prefixes/game-1")),
            platform: Some(Os::Windows),
        };
        let lutris_entry = LauncherGame {
            install_dir: Some(StrictPath::new("/home/deck/Games/service/windows-game/drive_c/game")),
            prefix: Some(StrictPath::new("/home/deck/Games/service/windows-game")),
            platform: Some(Os::Windows),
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
        assert!(launchers.get_game(&legendary_root, "game-1").next().is_none());
        assert!(launchers.get_game(&game_specific_root, "windows-game").next().is_none());
    }
}
