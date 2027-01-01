use std::collections::{HashMap, HashSet};

use crate::{
    prelude::{ENV_DEBUG, StrictPath},
    resource::{config::root, manifest::Os},
    scan::{TitleFinder, launchers::LauncherGame},
};

pub mod installed {
    use std::collections::HashMap;

    pub const PATH: &str = "installed.json";

    #[derive(serde::Deserialize)]
    pub struct Data(pub HashMap<String, Game>);

    #[derive(Clone, serde::Deserialize)]
    pub struct Game {
        /// This is an opaque ID, not the human-readable title.
        pub app_name: String,
        pub title: String,
        pub platform: String,
        pub install_path: String,
    }
}

pub fn scan(root: &root::Legendary, title_finder: &TitleFinder) -> HashMap<String, HashSet<LauncherGame>> {
    log::trace!("Legendary: Scanning root for games: {root:?}");
    let mut out = HashMap::<String, HashSet<LauncherGame>>::new();

    for game in get_games(&root.path) {
        let Some(official_title) = title_finder.find_one_by_normalized_name(&game.title) else {
            log::trace!("Ignoring unrecognized game: {}", game.title);
            if std::env::var(ENV_DEBUG).is_ok() {
                eprintln!(
                    "Ignoring unrecognized game from Legendary: {} (app = {})",
                    game.title, game.app_name
                );
            }
            continue;
        };

        log::trace!(
            "Detected game: {} | app: {}, raw title: {}",
            official_title,
            game.app_name,
            game.title
        );
        out.entry(official_title).or_default().insert(LauncherGame {
            install_dir: Some(game.install_path)
                .filter(|x| !x.trim().is_empty())
                .map(StrictPath::new),
            prefix: None,
            platform: Some(game.platform.as_str())
                .filter(|x| !x.trim().is_empty())
                .map(Os::from),
            store: None,
        });
    }

    out
}

pub fn get_games(source: &StrictPath) -> Vec<installed::Game> {
    let mut out = vec![];

    let library = source.joined(installed::PATH);

    let content = match library.try_read() {
        Ok(content) => content,
        Err(e) => {
            log::debug!(
                "In Legendary source '{:?}', unable to read installed.json | {:?}",
                library,
                e,
            );
            return out;
        }
    };

    if let Ok(installed_games) = serde_json::from_str::<installed::Data>(&content) {
        out.extend(installed_games.0.into_values());
    }

    out
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use velcro::{hash_map, hash_set};

    use super::*;
    use crate::{
        resource::{ResourceFile, manifest::Manifest},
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
    fn scan_finds_nothing_when_folder_does_not_exist() {
        let root = root::Legendary {
            path: format!("{}/tests/nonexistent", repo()).into(),
        };
        let games = scan(&root, &title_finder());
        assert_eq!(HashMap::new(), games);
    }

    #[test]
    fn scan_finds_all_games() {
        let root = root::Legendary {
            path: format!("{}/tests/launchers/legendary", repo()).into(),
        };
        let games = scan(&root, &title_finder());
        assert_eq!(
            hash_map! {
                "game-1".to_string(): hash_set![LauncherGame {
                    install_dir: Some(StrictPath::new("/games/game-1".to_string())),
                    prefix: None,
                    platform: Some(Os::Windows),
                    store: None,
                }],
            },
            games,
        );
    }

    #[test]
    fn scan_ignores_empty_install_path_and_platform() {
        let tmp = tempfile::tempdir().unwrap();
        let root_path = StrictPath::from(tmp.path());
        let installed_file = root_path.joined(installed::PATH);
        installed_file.create_parent_dir().unwrap();
        installed_file
            .write_with_content(
                r#"{
                    "app-1": {
                        "app_name": "app-1",
                        "install_path": "  ",
                        "platform": "",
                        "title": "game-1"
                    }
                }"#,
            )
            .unwrap();

        let root = root::Legendary { path: root_path };
        assert_eq!(
            hash_map! {
                "game-1".to_string(): hash_set![LauncherGame {
                    install_dir: None,
                    prefix: None,
                    platform: None,
                    store: None,
                }],
            },
            scan(&root, &title_finder()),
        );
    }
}
