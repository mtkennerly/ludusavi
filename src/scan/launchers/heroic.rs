pub mod gog;
pub mod legendary;
pub mod nile;
pub mod sideload;

use std::collections::{HashMap, HashSet};

use crate::{path::CommonPath, prelude::StrictPath};

use crate::{
    resource::{config::root, manifest::Os},
    scan::{TitleFinder, launchers::LauncherGame},
};

mod games_config {
    use std::collections::HashMap;

    pub fn path(id: &str) -> String {
        format!("GamesConfig/{id}.json")
    }

    #[derive(serde::Deserialize, Debug)]
    pub struct Data(pub HashMap<String, Game>);

    #[derive(serde::Deserialize, Debug)]
    #[serde(untagged)]
    pub enum Game {
        #[serde(rename_all = "camelCase")]
        Config {
            wine_prefix: String,
            wine_version: Wine,
        },
        IgnoreOther(serde::de::IgnoredAny),
    }

    #[derive(serde::Deserialize, Debug)]
    pub struct Wine {
        #[serde(rename = "type")]
        pub wine_type: String,
    }
}

pub fn scan(
    root: &root::Heroic,
    title_finder: &TitleFinder,
    legendary: Option<&StrictPath>,
) -> HashMap<String, HashSet<LauncherGame>> {
    log::trace!("Heroic: Scanning root for games: {root:?}");
    let mut games = HashMap::<String, HashSet<LauncherGame>>::new();

    for (title, info) in legendary::scan(root, title_finder, legendary) {
        games.entry(title).or_default().extend(info);
    }

    for (title, info) in gog::scan(root, title_finder) {
        games.entry(title).or_default().extend(info);
    }

    for (title, info) in nile::scan(root, title_finder) {
        games.entry(title).or_default().extend(info);
    }

    for (title, info) in sideload::scan(root, title_finder) {
        games.entry(title).or_default().extend(info);
    }

    if Os::HOST == Os::Linux
        && let Some(normal_home) = CommonPath::Home.get().map(StrictPath::new)
        && let Some(flatpak_home) = root.flatpak_home()
    {
        log::debug!("For Flatpak root {root:?}, translating home {normal_home:?} to {flatpak_home:?}");
        return games
            .into_iter()
            .map(|(title, mut info)| {
                let flatpak: HashSet<_> = info
                    .iter()
                    .map(|info| info.replace_in_paths(&normal_home, &flatpak_home))
                    .collect();

                info.extend(flatpak);

                (title, info)
            })
            .collect();
    }

    games
}

fn find_prefix(
    heroic_path: &StrictPath,
    game_name: &str,
    platform: Option<&str>,
    app_name: &str,
) -> Option<StrictPath> {
    log::trace!(
        "Will try to find prefix for Heroic game: {} (app={}, platform={:?})",
        game_name,
        app_name,
        platform
    );

    let games_config_path = heroic_path.joined(games_config::path(app_name));

    let content = match games_config_path.try_read() {
        Ok(content) => content,
        Err(e) => {
            log::trace!("Failed to read {:?}: {}", games_config_path, e);
            return None;
        }
    };

    match serde_json::from_str::<games_config::Data>(&content) {
        Ok(games_config_wrapper) => {
            let game_config = games_config_wrapper.0.get(app_name)?;

            match game_config {
                games_config::Game::Config {
                    wine_version,
                    wine_prefix,
                } => {
                    if wine_prefix.trim().is_empty() {
                        return None;
                    }
                    match wine_version.wine_type.as_str() {
                        "wine" => {
                            log::trace!(
                                "Found Heroic Wine prefix for {} ({}) -> adding {}",
                                game_name,
                                app_name,
                                wine_prefix
                            );
                            Some(StrictPath::new(wine_prefix.clone()))
                        }

                        "proton" => {
                            // This would usually be `{wine_prefix}/pfx`,
                            // but in at least one case in a Flatpak install,
                            // that was a broken link and the real prefix was just `wine_prefix`.
                            log::trace!(
                                "Found Heroic Proton prefix for {} ({}), adding {}",
                                game_name,
                                app_name,
                                wine_prefix
                            );
                            Some(StrictPath::new(wine_prefix.clone()))
                        }

                        _ => {
                            log::info!(
                                "Found Heroic Windows game {} ({}) with unknown wine_type: {:#?}",
                                game_name,
                                app_name,
                                wine_version.wine_type
                            );
                            None
                        }
                    }
                }
                games_config::Game::IgnoreOther(_) => None,
            }
        }
        Err(e) => {
            log::trace!("Failed to parse {:?}: {}", games_config_path, e);
            None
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
            manifest::{Manifest, Store},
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
            game-3:
              files:
                <base>/file3.txt: {}
            game-4:
              files:
                <base>/file4.txt: {}
            "#,
        )
        .unwrap()
    }

    fn title_finder() -> TitleFinder {
        TitleFinder::new(&Default::default(), manifest(), Default::default())
    }

    #[test]
    fn scan_merges_existing_heroic_fixtures() {
        let empty_legendary = tempfile::tempdir().unwrap();
        let empty_legendary_path = StrictPath::from(empty_legendary.path());
        let legendary_fixture = StrictPath::new(format!("{}/tests/launchers/legendary", repo()));

        // Legendary fixture + standalone legendary installed.json
        let legendary_root = root::Heroic {
            path: format!("{}/tests/launchers/heroic-legendary", repo()).into(),
        };
        assert_eq!(
            hash_map! {
                "game-1".to_string(): hash_set![LauncherGame {
                    install_dir: Some(StrictPath::new("/games/game-1")),
                    prefix: None,
                    platform: Some(Os::Windows),
                    store: Some(Store::Epic),
                }],
                "game-2".to_string(): hash_set![LauncherGame {
                    install_dir: None,
                    prefix: Some(StrictPath::new("/prefixes/game-2")),
                    platform: None,
                    store: Some(Store::Epic),
                }],
            },
            scan(&legendary_root, &title_finder(), Some(&legendary_fixture)),
        );

        // GOG fixture
        let gog_root = root::Heroic {
            path: format!("{}/tests/launchers/heroic-gog-with-store-cache", repo()).into(),
        };
        assert_eq!(
            hash_map! {
                "game-1".to_string(): hash_set![LauncherGame {
                    install_dir: Some(StrictPath::new("/games/game-1")),
                    prefix: Some(StrictPath::new("/prefixes/game-1")),
                    platform: Some(Os::Windows),
                    store: Some(Store::Gog),
                }],
            },
            scan(&gog_root, &title_finder(), Some(&empty_legendary_path)),
        );

        // Nile fixture
        let nile_root = root::Heroic {
            path: format!("{}/tests/launchers/heroic-nile", repo()).into(),
        };
        assert_eq!(
            hash_map! {
                "game-1".to_string(): hash_set![LauncherGame {
                    install_dir: Some(StrictPath::new("/games/game-1")),
                    prefix: Some(StrictPath::new("/prefixes/game-1")),
                    platform: Some(Os::Windows),
                    store: Some(Store::Prime),
                }],
            },
            scan(&nile_root, &title_finder(), Some(&empty_legendary_path)),
        );

        // Sideload fixture
        let sideload_root = root::Heroic {
            path: format!("{}/tests/launchers/heroic-sideload", repo()).into(),
        };
        assert_eq!(
            hash_map! {
                "game-1".to_string(): hash_set![LauncherGame {
                    install_dir: Some(StrictPath::new("/games/game-1")),
                    prefix: Some(StrictPath::new("/prefixes/game-1")),
                    platform: Some(Os::Windows),
                    store: Some(Store::Other),
                }],
            },
            scan(&sideload_root, &title_finder(), Some(&empty_legendary_path)),
        );
    }

    #[test]
    fn scan_merges_all_sub_scanners_in_one_root() {
        let tmp = tempfile::tempdir().unwrap();
        let heroic_dir = tmp.path().join("heroic");
        std::fs::create_dir_all(heroic_dir.join("GamesConfig")).unwrap();
        std::fs::create_dir_all(heroic_dir.join("gog_store")).unwrap();
        std::fs::create_dir_all(heroic_dir.join("store_cache")).unwrap();
        std::fs::create_dir_all(heroic_dir.join("sideload_apps")).unwrap();

        // Copy GOG, Legendary, Nile, and Sideload fixture layouts into one Heroic root.
        let repo_root = repo();
        std::fs::copy(
            format!("{repo_root}/tests/launchers/heroic-gog-with-store-cache/GamesConfig/app-1.json"),
            heroic_dir.join("GamesConfig/app-1.json"),
        )
        .unwrap();
        std::fs::copy(
            format!("{repo_root}/tests/launchers/heroic-legendary/GamesConfig/app-2.json"),
            heroic_dir.join("GamesConfig/app-2.json"),
        )
        .unwrap();
        std::fs::copy(
            format!("{repo_root}/tests/launchers/heroic-gog-with-store-cache/gog_store/installed.json"),
            heroic_dir.join("gog_store/installed.json"),
        )
        .unwrap();
        std::fs::copy(
            format!("{repo_root}/tests/launchers/heroic-gog-with-store-cache/store_cache/gog_library.json"),
            heroic_dir.join("store_cache/gog_library.json"),
        )
        .unwrap();
        std::fs::copy(
            format!("{repo_root}/tests/launchers/heroic-legendary/store_cache/legendary_library.json"),
            heroic_dir.join("store_cache/legendary_library.json"),
        )
        .unwrap();
        std::fs::write(
            heroic_dir.join("store_cache/nile_library.json"),
            serde_json::json!({
                "library": [{
                    "app_name": "app-nile",
                    "title": "game-3",
                    "install": {
                        "install_path": "/games/game-3",
                        "platform": "Windows"
                    }
                }]
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            heroic_dir.join("sideload_apps/library.json"),
            serde_json::json!({
                "games": [{
                    "app_name": "app-sideload",
                    "title": "game-4",
                    "folder_name": "/games/game-4",
                    "install": { "platform": "Linux" }
                }]
            })
            .to_string(),
        )
        .unwrap();

        let root = root::Heroic {
            path: StrictPath::from(heroic_dir.as_path()),
        };
        let legendary_fixture = StrictPath::new(format!("{repo_root}/tests/launchers/legendary"));

        assert_eq!(
            hash_map! {
                "game-1".to_string(): hash_set![
                    LauncherGame {
                        install_dir: Some(StrictPath::new("/games/game-1")),
                        prefix: Some(StrictPath::new("/prefixes/game-1")),
                        platform: Some(Os::Windows),
                        store: Some(Store::Epic),
                    },
                    LauncherGame {
                        install_dir: Some(StrictPath::new("/games/game-1")),
                        prefix: Some(StrictPath::new("/prefixes/game-1")),
                        platform: Some(Os::Windows),
                        store: Some(Store::Gog),
                    },
                ],
                "game-2".to_string(): hash_set![LauncherGame {
                    install_dir: None,
                    prefix: Some(StrictPath::new("/prefixes/game-2")),
                    platform: None,
                    store: Some(Store::Epic),
                }],
                "game-3".to_string(): hash_set![LauncherGame {
                    install_dir: Some(StrictPath::new("/games/game-3")),
                    prefix: None,
                    platform: Some(Os::Windows),
                    store: Some(Store::Prime),
                }],
                "game-4".to_string(): hash_set![LauncherGame {
                    install_dir: Some(StrictPath::new("/games/game-4")),
                    prefix: None,
                    platform: Some(Os::Linux),
                    store: Some(Store::Other),
                }],
            },
            scan(&root, &title_finder(), Some(&legendary_fixture)),
        );
    }

    #[test]
    fn find_prefix_handles_proton_unknown_ignore_other_missing_and_malformed() {
        let tmp = tempfile::tempdir().unwrap();
        let config_dir = tmp.path().join("GamesConfig");
        std::fs::create_dir_all(&config_dir).unwrap();
        let heroic_path = StrictPath::from(tmp.path());

        // Proton wine_type returns the configured winePrefix.
        std::fs::write(
            config_dir.join("proton-app.json"),
            serde_json::json!({
                "proton-app": {
                    "winePrefix": "/prefixes/proton-game",
                    "wineVersion": { "type": "proton" }
                },
                "version": "v0"
            })
            .to_string(),
        )
        .unwrap();
        assert_eq!(
            Some(StrictPath::new("/prefixes/proton-game")),
            find_prefix(&heroic_path, "Proton Game", Some("windows"), "proton-app"),
        );

        // Unknown wine_type returns None.
        std::fs::write(
            config_dir.join("unknown-type.json"),
            serde_json::json!({
                "unknown-type": {
                    "winePrefix": "/prefixes/other",
                    "wineVersion": { "type": "crossover" }
                }
            })
            .to_string(),
        )
        .unwrap();
        assert_eq!(
            None,
            find_prefix(&heroic_path, "Unknown Wine", Some("windows"), "unknown-type"),
        );

        // Entry matching IgnoreOther (missing winePrefix / wineVersion) returns None.
        std::fs::write(
            config_dir.join("ignore-other.json"),
            serde_json::json!({
                "ignore-other": { "someOtherSetting": true }
            })
            .to_string(),
        )
        .unwrap();
        assert_eq!(
            None,
            find_prefix(&heroic_path, "Ignore Other", Some("windows"), "ignore-other"),
        );

        // Valid JSON missing the app_name key returns None.
        std::fs::write(
            config_dir.join("missing-key.json"),
            serde_json::json!({
                "different-app": {
                    "winePrefix": "/prefixes/other",
                    "wineVersion": { "type": "wine" }
                }
            })
            .to_string(),
        )
        .unwrap();
        assert_eq!(
            None,
            find_prefix(&heroic_path, "Missing Key", Some("windows"), "missing-key"),
        );

        // Malformed JSON returns None.
        std::fs::write(config_dir.join("malformed.json"), "{not valid json").unwrap();
        assert_eq!(
            None,
            find_prefix(&heroic_path, "Malformed", Some("windows"), "malformed"),
        );

        // Empty or whitespace winePrefix returns None.
        std::fs::write(
            config_dir.join("empty-prefix.json"),
            serde_json::json!({
                "empty-prefix": {
                    "winePrefix": "   ",
                    "wineVersion": { "type": "wine" }
                }
            })
            .to_string(),
        )
        .unwrap();
        assert_eq!(
            None,
            find_prefix(&heroic_path, "Empty Prefix", Some("windows"), "empty-prefix"),
        );

        // Missing config file returns None.
        assert_eq!(
            None,
            find_prefix(&heroic_path, "Missing File", Some("windows"), "does-not-exist"),
        );
    }
}
