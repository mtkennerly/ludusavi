use std::collections::{HashMap, HashSet};

use crate::prelude::StrictPath;

use crate::{
    prelude::ENV_DEBUG,
    resource::{
        config::root,
        manifest::{Os, Store},
    },
    scan::{
        TitleFinder, TitleQuery,
        launchers::{LauncherGame, heroic::find_prefix},
    },
};

pub mod installed {
    pub const PATH: &str = "gog_store/installed.json";

    #[derive(serde::Deserialize)]
    pub struct Data {
        pub installed: Vec<Game>,
    }

    #[derive(serde::Deserialize)]
    pub struct Game {
        /// This is an opaque ID, not the human-readable title.
        #[serde(rename = "appName")]
        pub app_name: String,
        pub platform: String,
        pub install_path: String,
    }
}

pub mod library {
    pub const PATH: &str = "store_cache/gog_library.json";
    pub const PATH_LEGACY: &str = "gog_store/library.json";

    #[derive(serde::Deserialize)]
    pub struct Data {
        pub games: Vec<Game>,
    }

    #[derive(serde::Deserialize)]
    pub struct Game {
        /// This is an opaque ID, not the human-readable title.
        pub app_name: String,
        pub title: String,
    }
}

pub fn scan(root: &root::Heroic, title_finder: &TitleFinder) -> HashMap<String, HashSet<LauncherGame>> {
    let mut games = HashMap::<String, HashSet<LauncherGame>>::new();

    let game_titles: HashMap<String, String> = get_library(root)
        .iter()
        .map(|game| (game.app_name.clone(), game.title.clone()))
        .collect();

    if game_titles.is_empty() {
        return games;
    }

    let installed_path = root.path.joined(installed::PATH);
    let content = installed_path.read();

    match serde_json::from_str::<installed::Data>(&content.unwrap_or_default()) {
        Ok(installed_games) => {
            for game in installed_games.installed {
                let Some(game_title) = game_titles.get(&game.app_name) else {
                    continue;
                };

                let gog_id: Option<u64> = game.app_name.parse().ok();

                let query = TitleQuery {
                    names: vec![game_title.to_owned()],
                    gog_id,
                    normalized: true,
                    ..Default::default()
                };
                let Some(official_title) = title_finder.find_one(query) else {
                    log::trace!("Ignoring unrecognized game: {}, app: {}", game_title, game.app_name);
                    if std::env::var(ENV_DEBUG).is_ok() {
                        eprintln!(
                            "Ignoring unrecognized game from Heroic/GOG: {} (app = {})",
                            game_title, game.app_name
                        );
                    }
                    continue;
                };

                log::trace!(
                    "Detected game: {} | app: {}, raw title: {}",
                    official_title,
                    game.app_name,
                    game_title
                );
                let platform = Some(game.platform.as_str()).filter(|x| !x.trim().is_empty());
                let prefix = find_prefix(&root.path, game_title, platform, &game.app_name);
                games.entry(official_title).or_default().insert(LauncherGame {
                    install_dir: Some(game.install_path.as_str())
                        .filter(|x| !x.trim().is_empty())
                        .map(StrictPath::new),
                    prefix,
                    platform: platform.map(Os::from),
                    store: Some(Store::Gog),
                });
            }
        }
        Err(e) => {
            log::warn!("Unable to parse installed list from {:?}: {}", installed_path, e);
        }
    }

    games
}

pub fn get_library(root: &root::Heroic) -> Vec<library::Game> {
    let libraries = [root.path.joined(library::PATH), root.path.joined(library::PATH_LEGACY)];

    let library_path = 'outer: {
        for library in libraries {
            if library.is_file() {
                break 'outer library;
            }
        }
        log::warn!("Could not find library in {:?}", root);
        return vec![];
    };

    match serde_json::from_str::<library::Data>(&library_path.read().unwrap_or_default()) {
        Ok(gog_library) => {
            log::trace!("Found {} games in {:?}", gog_library.games.len(), library_path);

            gog_library.games
        }
        Err(e) => {
            log::warn!("Unable to parse library in {:?}: {}", library_path, e);
            vec![]
        }
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use velcro::{hash_map, hash_set};

    use super::*;
    use crate::{
        resource::{
            ResourceFile,
            manifest::{Manifest, Os, Store},
        },
        testing::repo,
    };

    fn manifest() -> Manifest {
        Manifest::load_from_string(
            r#"
            game-1:
              files:
                <base>/file1.txt: {}
            "#,
        )
        .unwrap()
    }

    fn title_finder() -> TitleFinder {
        TitleFinder::new(&Default::default(), manifest(), Default::default())
    }

    #[test]
    fn scan_finds_all_games_without_store_cache() {
        let root = root::Heroic {
            path: format!("{}/tests/launchers/heroic-gog-without-store-cache", repo()).into(),
        };
        let games = scan(&root, &title_finder());
        assert_eq!(
            hash_map! {
                "game-1".to_string(): hash_set![LauncherGame {
                    install_dir: Some(StrictPath::new("/games/game-1".to_string())),
                    prefix: Some(StrictPath::new("/prefixes/game-1".to_string())),
                    platform: Some(Os::Windows),
                    store: Some(Store::Gog),
                }],
            },
            games,
        );
    }

    #[test]
    fn scan_finds_all_games_with_store_cache() {
        let root = root::Heroic {
            path: format!("{}/tests/launchers/heroic-gog-with-store-cache", repo()).into(),
        };
        let games = scan(&root, &title_finder());
        assert_eq!(
            hash_map! {
                "game-1".to_string(): hash_set![LauncherGame {
                    install_dir: Some(StrictPath::new("/games/game-1".to_string())),
                    prefix: Some(StrictPath::new("/prefixes/game-1".to_string())),
                    platform: Some(Os::Windows),
                    store: Some(Store::Gog),
                }],
            },
            games,
        );
    }

    #[test]
    fn scan_falls_back_to_gog_id_when_title_does_not_match() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("store_cache")).unwrap();
        std::fs::create_dir_all(tmp.path().join("gog_store")).unwrap();
        std::fs::write(
            tmp.path().join("store_cache/gog_library.json"),
            serde_json::json!({
                "games": [
                    {
                        "app_name": "1234567890",
                        "title": "Completely Unrelated Store Title"
                    },
                    {
                        "app_name": "not-a-number",
                        "title": "Unrecognized Game"
                    }
                ]
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            tmp.path().join("gog_store/installed.json"),
            serde_json::json!({
                "installed": [
                    {
                        "appName": "1234567890",
                        "platform": "windows",
                        "install_path": "/games/gog-id-match"
                    },
                    {
                        "appName": "not-a-number",
                        "platform": "windows",
                        "install_path": "/games/unrecognized"
                    },
                    {
                        "appName": "9999999999",
                        "platform": "windows",
                        "install_path": "/games/not-in-library"
                    }
                ]
            })
            .to_string(),
        )
        .unwrap();

        let manifest = Manifest::load_from_string(
            r#"
            Official GOG Title:
              gog:
                id: 1234567890
              files:
                <base>/file1.txt: {}
            "#,
        )
        .unwrap();
        let finder = TitleFinder::new(&Default::default(), manifest, Default::default());
        let root = root::Heroic {
            path: StrictPath::from(tmp.path()),
        };

        assert_eq!(
            hash_map! {
                "Official GOG Title".to_string(): hash_set![LauncherGame {
                    install_dir: Some(StrictPath::new("/games/gog-id-match")),
                    prefix: None,
                    platform: Some(Os::Windows),
                    store: Some(Store::Gog),
                }],
            },
            scan(&root, &finder),
        );
    }

    #[test]
    fn scan_handles_missing_and_corrupt_json_files() {
        // Missing library and installed files.
        let empty = tempfile::tempdir().unwrap();
        let empty_root = root::Heroic {
            path: StrictPath::from(empty.path()),
        };
        assert!(get_library(&empty_root).is_empty());
        assert_eq!(HashMap::new(), scan(&empty_root, &title_finder()));

        // Corrupt library JSON.
        let corrupt_lib = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(corrupt_lib.path().join("store_cache")).unwrap();
        std::fs::write(corrupt_lib.path().join("store_cache/gog_library.json"), "{corrupt").unwrap();
        let corrupt_lib_root = root::Heroic {
            path: StrictPath::from(corrupt_lib.path()),
        };
        assert!(get_library(&corrupt_lib_root).is_empty());
        assert_eq!(HashMap::new(), scan(&corrupt_lib_root, &title_finder()));

        // Valid library JSON with missing installed.json.
        let missing_installed = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(missing_installed.path().join("store_cache")).unwrap();
        std::fs::write(
            missing_installed.path().join("store_cache/gog_library.json"),
            serde_json::json!({ "games": [{ "app_name": "app-1", "title": "game-1" }] }).to_string(),
        )
        .unwrap();
        let missing_installed_root = root::Heroic {
            path: StrictPath::from(missing_installed.path()),
        };
        assert_eq!(HashMap::new(), scan(&missing_installed_root, &title_finder()));

        // Valid library JSON with corrupt installed.json.
        std::fs::create_dir_all(missing_installed.path().join("gog_store")).unwrap();
        std::fs::write(missing_installed.path().join("gog_store/installed.json"), "{corrupt").unwrap();
        assert_eq!(HashMap::new(), scan(&missing_installed_root, &title_finder()));
    }

    #[test]
    fn scan_ignores_empty_install_path_and_platform() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("store_cache")).unwrap();
        std::fs::create_dir_all(tmp.path().join("gog_store")).unwrap();
        std::fs::write(
            tmp.path().join("store_cache/gog_library.json"),
            serde_json::json!({
                "games": [{ "app_name": "app-1", "title": "game-1" }]
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            tmp.path().join("gog_store/installed.json"),
            serde_json::json!({
                "installed": [{
                    "appName": "app-1",
                    "platform": "   ",
                    "install_path": "  "
                }]
            })
            .to_string(),
        )
        .unwrap();

        let root = root::Heroic {
            path: StrictPath::from(tmp.path()),
        };
        assert_eq!(
            hash_map! {
                "game-1".to_string(): hash_set![LauncherGame {
                    install_dir: None,
                    prefix: None,
                    platform: None,
                    store: Some(Store::Gog),
                }],
            },
            scan(&root, &title_finder()),
        );
    }
}
