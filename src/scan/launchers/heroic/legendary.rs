use std::collections::{HashMap, HashSet};

use crate::prelude::StrictPath;

use crate::{
    prelude::ENV_DEBUG,
    resource::{
        config::root,
        manifest::{Os, Store},
    },
    scan::{
        TitleFinder,
        launchers::{LauncherGame, heroic::find_prefix, legendary as legendary_standalone},
    },
};

pub mod library {
    pub const PATH: &str = "store_cache/legendary_library.json";

    #[derive(serde::Deserialize)]
    pub struct Data {
        pub library: Vec<Game>,
    }

    #[derive(serde::Deserialize)]
    pub struct Game {
        /// This is an opaque ID, not the human-readable title.
        pub app_name: String,
        pub title: String,
    }
}

pub fn scan(
    root: &root::Heroic,
    title_finder: &TitleFinder,
    legendary: Option<&StrictPath>,
) -> HashMap<String, HashSet<LauncherGame>> {
    let mut games = HashMap::<String, HashSet<LauncherGame>>::new();
    let mut installed_ids = HashSet::<String>::new();
    let mut unmatched_installed = Vec::<(String, String)>::new();

    for game in get_installed(root, legendary) {
        let Some(official_title) = title_finder.find_one_by_normalized_name(&game.title) else {
            log::trace!(
                "Ignoring unrecognized installed game: {}, app: {}",
                game.title,
                game.app_name
            );
            if std::env::var(ENV_DEBUG).is_ok() {
                eprintln!(
                    "Ignoring unrecognized game from Heroic/Legendary: {} (app = {})",
                    game.title, game.app_name
                );
            }
            unmatched_installed.push((game.app_name, game.title));
            continue;
        };

        log::trace!(
            "Detected game from installation: {} | app: {}, raw title: {}",
            official_title,
            game.app_name,
            game.title
        );
        installed_ids.insert(game.app_name.clone());
        let platform = Some(game.platform.as_str()).filter(|x| !x.trim().is_empty());
        let prefix = find_prefix(&root.path, &game.title, platform, &game.app_name);
        games.entry(official_title).or_default().insert(LauncherGame {
            install_dir: Some(game.install_path.as_str())
                .filter(|x| !x.trim().is_empty())
                .map(StrictPath::new),
            prefix,
            platform: platform.map(Os::from),
            store: Some(Store::Epic),
        });
    }

    for (id, game) in get_library(root) {
        if installed_ids.contains(&id) {
            continue;
        }

        let Some(official_title) = title_finder.find_one_by_normalized_name(&game.title) else {
            log::trace!(
                "Ignoring unrecognized library game: {}, app: {}",
                game.title,
                game.app_name
            );
            continue;
        };

        // The finder may skip titles unrelated to its subjects,
        // but an installed entry for any known game still takes precedence.
        if unmatched_installed
            .iter()
            .any(|(app, title)| *app == id && title_finder.recognizes_normalized_name(title))
        {
            continue;
        }

        log::trace!(
            "Detected game from library: {} | app: {}, raw title: {}",
            official_title,
            game.app_name,
            game.title
        );
        let prefix = find_prefix(&root.path, &game.title, None, &game.app_name);
        games.entry(official_title).or_default().insert(LauncherGame {
            install_dir: None,
            prefix,
            platform: None,
            store: Some(Store::Epic),
        });
    }

    games
}

pub fn get_library(root: &root::Heroic) -> HashMap<String, library::Game> {
    let mut out = HashMap::new();

    let file = root.path.joined(library::PATH);

    let content = match file.try_read() {
        Ok(content) => content,
        Err(e) => {
            log::debug!(
                "In Heroic Legendary source '{:?}', unable to read library | {:?}",
                file,
                e
            );
            return out;
        }
    };

    if let Ok(data) = serde_json::from_str::<library::Data>(&content) {
        for game in data.library {
            out.insert(game.app_name.clone(), game);
        }
    }

    out
}

pub fn get_installed(
    root: &root::Heroic,
    legendary: Option<&StrictPath>,
) -> Vec<legendary_standalone::installed::Game> {
    let mut out = vec![];

    let legendary_paths = match legendary {
        None => vec![
            root.path.popped().joined("legendary"),
            root.path.joined("legendaryConfig/legendary"),
            StrictPath::new("~/.config/legendary".to_string()),
        ],
        Some(x) => vec![x.clone()],
    };

    for legendary_path in legendary_paths {
        out.extend(legendary_standalone::get_games(&legendary_path));
    }

    out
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
            game-2:
              files:
                <base>/file2.txt: {}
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
        let legendary = Some(StrictPath::new(format!("{}/tests/launchers/legendary", repo())));
        let games = scan(&root, &title_finder(), legendary.as_ref());
        assert_eq!(
            hash_map! {
                "game-1".to_string(): hash_set![LauncherGame {
                    install_dir: Some(StrictPath::new("/games/game-1".to_string())),
                    prefix: Some(StrictPath::new("/prefixes/game-1".to_string())),
                    platform: Some(Os::Windows),
                    store: Some(Store::Epic),
                }],
            },
            games,
        );
    }

    #[test]
    fn scan_finds_all_games_with_store_cache() {
        let root = root::Heroic {
            path: format!("{}/tests/launchers/heroic-legendary", repo()).into(),
        };
        let legendary = Some(StrictPath::new(format!("{}/tests/launchers/legendary", repo())));
        let games = scan(&root, &title_finder(), legendary.as_ref());
        assert_eq!(
            hash_map! {
                "game-1".to_string(): hash_set![LauncherGame {
                    install_dir: Some(StrictPath::new("/games/game-1".to_string())),
                    prefix: None,
                    platform: Some(Os::Windows),
                    store: Some(Store::Epic),
                }],
                "game-2".to_string(): hash_set![LauncherGame {
                    install_dir: None,
                    prefix: Some(StrictPath::new("/prefixes/game-2".to_string())),
                    platform: None,
                    store: Some(Store::Epic),
                }]
            },
            games,
        );
    }

    #[test]
    fn scan_does_not_duplicate_installed_game_present_in_store_cache() {
        let tmp = tempfile::tempdir().unwrap();
        let base = StrictPath::from(tmp.path());
        let heroic_dir = base.joined("heroic");
        let legendary_dir = base.joined("legendary");

        let installed_file = legendary_dir.joined("installed.json");
        installed_file.create_parent_dir().unwrap();
        installed_file
            .write_with_content(
                r#"{
                    "app-1": {
                        "app_name": "app-1",
                        "install_path": "/games/game-1",
                        "platform": "Windows",
                        "title": "game-1"
                    }
                }"#,
            )
            .unwrap();
        let library_file = heroic_dir.joined("store_cache/legendary_library.json");
        library_file.create_parent_dir().unwrap();
        library_file
            .write_with_content(
                r#"{
                    "library": [
                        { "app_name": "app-1", "title": "game-1" },
                        { "app_name": "app-2", "title": "game-2" }
                    ]
                }"#,
            )
            .unwrap();

        let root = root::Heroic { path: heroic_dir };
        let games = scan(&root, &title_finder(), Some(&legendary_dir));
        assert_eq!(
            hash_map! {
                "game-1".to_string(): hash_set![LauncherGame {
                    install_dir: Some(StrictPath::new("/games/game-1".to_string())),
                    prefix: None,
                    platform: Some(Os::Windows),
                    store: Some(Store::Epic),
                }],
                "game-2".to_string(): hash_set![LauncherGame {
                    install_dir: None,
                    prefix: None,
                    platform: None,
                    store: Some(Store::Epic),
                }],
            },
            games,
        );
    }

    #[test]
    fn scan_ignores_empty_install_path_and_platform() {
        let tmp = tempfile::tempdir().unwrap();
        let base = StrictPath::from(tmp.path());
        let heroic_dir = base.joined("heroic");
        let legendary_dir = base.joined("legendary");

        let installed_file = legendary_dir.joined("installed.json");
        installed_file.create_parent_dir().unwrap();
        installed_file
            .write_with_content(
                r#"{
                    "app-1": {
                        "app_name": "app-1",
                        "install_path": "   ",
                        "platform": "",
                        "title": "game-1"
                    }
                }"#,
            )
            .unwrap();

        let root = root::Heroic { path: heroic_dir };
        assert_eq!(
            hash_map! {
                "game-1".to_string(): hash_set![LauncherGame {
                    install_dir: None,
                    prefix: None,
                    platform: None,
                    store: Some(Store::Epic),
                }],
            },
            scan(&root, &title_finder(), Some(&legendary_dir)),
        );
    }

    #[test]
    fn scan_with_subjects_prefers_installed_title_over_store_cache() {
        let tmp = tempfile::tempdir().unwrap();
        let base = StrictPath::from(tmp.path());
        let heroic_dir = base.joined("heroic");
        let legendary_dir = base.joined("legendary");

        let installed_file = legendary_dir.joined("installed.json");
        installed_file.create_parent_dir().unwrap();
        installed_file
            .write_with_content(
                r#"{
                    "app-1": {
                        "app_name": "app-1",
                        "install_path": "/games/game-1",
                        "platform": "Windows",
                        "title": "GAME-1"
                    }
                }"#,
            )
            .unwrap();
        let library_file = heroic_dir.joined("store_cache/legendary_library.json");
        library_file.create_parent_dir().unwrap();
        library_file
            .write_with_content(r#"{ "library": [{ "app_name": "app-1", "title": "game-2" }] }"#)
            .unwrap();

        let root = root::Heroic { path: heroic_dir };
        let subject = "game-2".to_string();

        let full = scan(&root, &title_finder(), Some(&legendary_dir));
        assert!(full.contains_key("game-1"));
        assert_eq!(None, full.get(&subject));

        let limited = scan(
            &root,
            &title_finder().for_subjects(std::slice::from_ref(&subject)),
            Some(&legendary_dir),
        );
        assert_eq!(None, limited.get(&subject));

        // An installed title that no known game matches does not hide the library entry.
        installed_file
            .write_with_content(
                r#"{
                    "app-1": {
                        "app_name": "app-1",
                        "install_path": "/games/game-1",
                        "platform": "Windows",
                        "title": "Unlisted Title"
                    }
                }"#,
            )
            .unwrap();
        let full = scan(&root, &title_finder(), Some(&legendary_dir));
        let limited = scan(
            &root,
            &title_finder().for_subjects(std::slice::from_ref(&subject)),
            Some(&legendary_dir),
        );
        assert!(full.contains_key(&subject));
        assert_eq!(full.get(&subject), limited.get(&subject));
    }
}
