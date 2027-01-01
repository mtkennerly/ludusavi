use std::collections::{HashMap, HashSet};

use crate::{
    path::CommonPath,
    prelude::StrictPath,
    resource::{config::root, manifest::Os},
    scan::{LauncherGame, TitleFinder},
};

type ItemId = String;
type Title = String;

pub fn is_v2(root: &root::Epic) -> bool {
    root.path.joined(library::PATH).is_file() && root.path.joined(catalog::PATH).is_file()
}

mod library {
    use crate::prelude::AnyError;

    use super::*;

    pub const PATH: &str = "installations.jsonl";

    #[derive(Debug, serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct Game {
        /// Used for catalog lookups.
        pub item_id: Option<ItemId>,
        /// Used in prefix path.
        pub artifact_id: Option<ItemId>,
        /// Path to install folder.
        pub dir: Option<StrictPath>,
        /// Installed?
        pub complete: Option<bool>,
        /// Uninstalled?
        pub deleted: Option<bool>,
        /// OS.
        pub platform: Option<String>,
    }

    pub fn load(root: &StrictPath) -> Result<HashMap<ItemId, Game>, AnyError> {
        let content = root.joined(PATH).try_read()?;

        let mut games = HashMap::<ItemId, Game>::new();

        // First line is file metadata
        for line in content.lines().skip(1) {
            let Ok(game) = serde_json::from_str::<Game>(line) else {
                continue;
            };

            // Skip `deleted: true` records rather than removing earlier entries:
            // an uninstalled game may still have leftover saves or Wine prefixes on disk.
            if game.complete.unwrap_or(true)
                && !game.deleted.unwrap_or(false)
                && let Some(id) = &game.item_id
                && !id.trim().is_empty()
            {
                games.insert(id.clone(), game);
            }
        }

        Ok(games)
    }
}

mod catalog {
    pub const PATH: &str = "cache/prod/catalog-cache.json";

    use crate::prelude::AnyError;

    use super::*;

    #[derive(Debug, serde::Deserialize)]
    pub struct Data {
        #[serde(default)]
        pub items: HashMap<ItemId, Option<ItemWrapper>>,
    }

    #[derive(Debug, serde::Deserialize)]
    pub struct ItemWrapper {
        pub item: Option<Item>,
    }

    #[derive(Debug, serde::Deserialize)]
    pub struct Item {
        /// Item ID.
        pub id: Option<ItemId>,
        /// Human-readable title.
        pub title: Option<Title>,
    }

    pub fn load(root: &StrictPath) -> Result<HashMap<ItemId, Title>, AnyError> {
        let content = root.joined(PATH).try_read()?;
        let parsed = serde_json::from_str::<Data>(&content)?;

        Ok(parsed
            .items
            .into_iter()
            .filter_map(|(key, wrapper)| {
                let item = wrapper?.item?;
                let id = item.id.filter(|x| !x.trim().is_empty()).unwrap_or(key);
                let title = item.title.filter(|x| !x.trim().is_empty())?;
                Some((id, title))
            })
            .collect())
    }
}

pub fn scan(root: &root::Epic, title_finder: &TitleFinder) -> HashMap<String, HashSet<LauncherGame>> {
    log::trace!("Epic: Scanning root for games: {root:?}");

    let library = match library::load(&root.path) {
        Ok(x) => x,
        Err(e) => {
            log::error!("Epic: Failed to load library: {e:?}");
            return HashMap::new();
        }
    };
    let catalog = match catalog::load(&root.path) {
        Ok(x) => x,
        Err(e) => {
            log::error!("Epic: Failed to load catalog: {e:?}");
            return HashMap::new();
        }
    };

    let games = scan_spec(&root.path, library, catalog, title_finder);

    if Os::HOST == Os::Linux
        && let Some(normal_home) = CommonPath::Home.get().map(StrictPath::new)
        && let Some(flatpak_home) = root.flatpak_home()
    {
        log::debug!("Epic: For Flatpak root {root:?}, translating home {normal_home:?} to {flatpak_home:?}");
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

    log::trace!("Epic: Finished scanning root for games: {root:?} => {games:?}");

    games
}

fn scan_spec(
    root: &StrictPath,
    library: HashMap<Title, library::Game>,
    catalog: HashMap<ItemId, Title>,
    title_finder: &TitleFinder,
) -> HashMap<String, HashSet<LauncherGame>> {
    log::debug!("Epic: Inspecting library content");

    let mut out = HashMap::<String, HashSet<LauncherGame>>::new();

    for (id, info) in library.into_iter() {
        let title = match catalog.get(&id) {
            Some(title) => {
                let Some(title) = title_finder.find_one_by_normalized_name(title) else {
                    log::info!("Epic: Ignoring unrecognized title '{title}' for {id:?}");
                    continue;
                };
                title
            }
            None => {
                log::debug!("Epic: Skipping game {id:?} without title");
                continue;
            }
        };

        let install_dir = info.dir.filter(|x| !x.raw().trim().is_empty());

        let prefix = info
            .artifact_id
            .filter(|id| !id.trim().is_empty())
            .map(|id| root.joined(format!("compat/compatdata/{id}/pfx")))
            .filter(|path| path.exists());

        let platform = info
            .platform
            .as_ref()
            .is_some_and(|raw| raw.to_lowercase() == "windows")
            .then_some(Os::Windows);

        let entry = LauncherGame {
            install_dir,
            prefix,
            platform,
            store: None,
        };

        out.entry(title)
            .and_modify(|xs| {
                xs.insert(entry.clone());
            })
            .or_insert(HashSet::from_iter([entry]));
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
            Exact Match:
              files:
                <base>/file1.txt: {}
            Fuzzy Match:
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
        let root = root::Epic {
            path: format!("{}/tests/nonexistent", repo()).into(),
        };
        let games = scan(&root, &title_finder());
        assert_eq!(HashMap::new(), games);
    }

    #[test]
    fn scan_finds_all_games() {
        let root = root::Epic {
            path: format!("{}/tests/launchers/epic-v2", repo()).into(),
        };
        let games = scan(&root, &title_finder());
        assert_eq!(
            hash_map! {
                "Exact Match".to_string(): hash_set![LauncherGame {
                    install_dir: Some(StrictPath::new("/exact".to_string())),
                    prefix: Some(root.path.joined("compat/compatdata/exact/pfx")),
                    platform: Some(Os::Windows),
                    store: None,
                }],
                "Fuzzy Match".to_string(): hash_set![LauncherGame {
                    install_dir: Some(StrictPath::new("/fuzzy".to_string())),
                    prefix: None,
                    platform: None,
                    store: None,
                }],
            },
            games,
        );
    }

    #[test]
    fn is_v2_requires_both_library_and_catalog_files() {
        let fixture = root::Epic {
            path: format!("{}/tests/launchers/epic-v2", repo()).into(),
        };
        assert!(is_v2(&fixture));

        let tmp = tempfile::tempdir().unwrap();
        let root = root::Epic {
            path: StrictPath::from(tmp.path()),
        };
        assert!(!is_v2(&root));

        // Only library file present.
        std::fs::write(tmp.path().join(library::PATH), "").unwrap();
        assert!(!is_v2(&root));

        // Catalog path is a directory rather than a file.
        std::fs::create_dir_all(tmp.path().join(catalog::PATH)).unwrap();
        assert!(!is_v2(&root));

        // Replace catalog directory with a file -> now v2.
        std::fs::remove_dir(tmp.path().join(catalog::PATH)).unwrap();
        std::fs::write(tmp.path().join(catalog::PATH), "{}").unwrap();
        assert!(is_v2(&root));

        // Remove library file while catalog remains -> no longer v2.
        std::fs::remove_file(tmp.path().join(library::PATH)).unwrap();
        assert!(!is_v2(&root));
    }

    #[test]
    fn library_load_filters_incomplete_deleted_malformed_and_missing_id() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join(library::PATH),
            concat!(
                "{\"itemId\":\"header-skipped\",\"complete\":true,\"dir\":\"/header\"}\n",
                "{\"itemId\":\"incomplete\",\"complete\":false,\"dir\":\"/incomplete\"}\n",
                "{\"itemId\":\"deleted\",\"complete\":true,\"deleted\":true,\"dir\":\"/deleted\"}\n",
                "{this is not valid json}\n",
                "{\"complete\":true,\"dir\":\"/missing-id\"}\n",
                "{\"itemId\":\"defaults\",\"dir\":\"/defaults\"}\n",
                "{\"itemId\":\"valid\",\"complete\":true,\"deleted\":false,\"dir\":\"/valid\",\"platform\":\"Windows\",\"artifactId\":\"art-1\"}\n",
                "{\"itemId\":\"uninstalled\",\"complete\":true,\"dir\":\"/uninstalled\"}\n",
                "{\"itemId\":\"uninstalled\",\"deleted\":true}\n",
                "{\"itemId\":\"reinstalled\",\"complete\":true,\"dir\":\"/old\"}\n",
                "{\"itemId\":\"reinstalled\",\"deleted\":true}\n",
                "{\"itemId\":\"reinstalled\",\"complete\":true,\"deleted\":false,\"dir\":\"/new\"}\n",
            ),
        )
        .unwrap();

        let loaded = library::load(&StrictPath::from(tmp.path())).unwrap();
        assert_eq!(4, loaded.len());
        assert!(!loaded.contains_key("header-skipped"));
        assert!(!loaded.contains_key("incomplete"));
        assert!(!loaded.contains_key("deleted"));
        assert_eq!(Some(StrictPath::new("/uninstalled")), loaded["uninstalled"].dir);
        assert_eq!(Some(StrictPath::new("/new")), loaded["reinstalled"].dir);

        let defaults = &loaded["defaults"];
        assert_eq!(Some(StrictPath::new("/defaults")), defaults.dir);
        assert_eq!(None, defaults.complete);
        assert_eq!(None, defaults.deleted);

        let valid = &loaded["valid"];
        assert_eq!(Some(StrictPath::new("/valid")), valid.dir);
        assert_eq!(Some("art-1".to_string()), valid.artifact_id);
        assert_eq!(Some("Windows".to_string()), valid.platform);
    }

    #[test]
    fn scan_skips_missing_catalog_entry_and_handles_missing_catalog_file() {
        let tmp = tempfile::tempdir().unwrap();
        let root_path = StrictPath::from(tmp.path());

        let library = hash_map! {
            "known".to_string(): library::Game {
                item_id: Some("known".to_string()),
                artifact_id: None,
                dir: Some(StrictPath::new("/known")),
                complete: Some(true),
                deleted: Some(false),
                platform: Some("Windows".to_string()),
            },
            "missing-from-catalog".to_string(): library::Game {
                item_id: Some("missing-from-catalog".to_string()),
                artifact_id: None,
                dir: Some(StrictPath::new("/missing")),
                complete: Some(true),
                deleted: Some(false),
                platform: Some("Windows".to_string()),
            },
            "unrecognized-title".to_string(): library::Game {
                item_id: Some("unrecognized-title".to_string()),
                artifact_id: None,
                dir: Some(StrictPath::new("/unrecognized")),
                complete: Some(true),
                deleted: Some(false),
                platform: Some("Windows".to_string()),
            },
        };
        let catalog = hash_map! {
            "known".to_string(): "Exact Match".to_string(),
            "unrecognized-title".to_string(): "Not In Manifest".to_string(),
        };

        assert_eq!(
            hash_map! {
                "Exact Match".to_string(): hash_set![LauncherGame {
                    install_dir: Some(StrictPath::new("/known")),
                    prefix: None,
                    platform: Some(Os::Windows),
                    store: None,
                }],
            },
            scan_spec(&root_path, library, catalog, &title_finder()),
        );

        // Full scan returns empty when library exists but catalog file is missing.
        std::fs::write(
            tmp.path().join(library::PATH),
            "{\"version\":1}\n{\"itemId\":\"known\",\"complete\":true,\"dir\":\"/known\"}\n",
        )
        .unwrap();
        let root = root::Epic { path: root_path };
        assert_eq!(HashMap::new(), scan(&root, &title_finder()));
    }

    #[test]
    fn catalog_load_skips_incomplete_entries_and_scan_ignores_empty_dir_and_artifact_id() {
        let tmp = tempfile::tempdir().unwrap();
        let root_path = StrictPath::from(tmp.path());
        std::fs::create_dir_all(tmp.path().join("cache/prod")).unwrap();
        // Create `compat/compatdata/pfx` to ensure an empty `artifactId` does not resolve to it.
        std::fs::create_dir_all(tmp.path().join("compat/compatdata/pfx")).unwrap();

        std::fs::write(
            tmp.path().join(catalog::PATH),
            serde_json::json!({
                "items": {
                    "null-wrapper": null,
                    "missing-item": {},
                    "missing-title": { "item": { "id": "missing-title" } },
                    "empty-title": { "item": { "id": "empty-title", "title": "   " } },
                    "fallback-id": { "item": { "title": "Fuzzy Match" } },
                    "valid": { "item": { "id": "valid", "title": "Exact Match" } }
                }
            })
            .to_string(),
        )
        .unwrap();

        let loaded_catalog = catalog::load(&root_path).unwrap();
        assert_eq!(
            hash_map! {
                "valid".to_string(): "Exact Match".to_string(),
                "fallback-id".to_string(): "Fuzzy Match".to_string(),
            },
            loaded_catalog,
        );

        std::fs::write(
            tmp.path().join(library::PATH),
            concat!(
                "{\"version\":1}\n",
                "{\"itemId\":\"\",\"complete\":true,\"dir\":\"/ignored\"}\n",
                "{\"itemId\":\"valid\",\"complete\":true,\"dir\":\"\",\"artifactId\":\"\",\"platform\":\"Windows\"}\n",
                "{\"itemId\":\"fallback-id\",\"complete\":true,\"dir\":\"/fuzzy\"}\n",
            ),
        )
        .unwrap();

        let root = root::Epic { path: root_path };
        assert_eq!(
            hash_map! {
                "Exact Match".to_string(): hash_set![LauncherGame {
                    install_dir: None,
                    prefix: None,
                    platform: Some(Os::Windows),
                    store: None,
                }],
                "Fuzzy Match".to_string(): hash_set![LauncherGame {
                    install_dir: Some(StrictPath::new("/fuzzy")),
                    prefix: None,
                    platform: None,
                    store: None,
                }],
            },
            scan(&root, &title_finder()),
        );
    }
}
