use std::collections::{HashMap, HashSet};

use itertools::Itertools;

use crate::{
    prelude::StrictPath,
    resource::{config::Root, manifest::Manifest},
    scan::{
        TitleFinder, TitleQuery,
        launchers::{LauncherGame, generic},
    },
};

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum IdValue {
    String(String),
    Number(u64),
}

impl IdValue {
    fn as_u64(&self) -> Option<u64> {
        match self {
            Self::String(s) => s.trim().parse().ok(),
            Self::Number(n) => Some(*n),
        }
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct GogGameInfo {
    #[serde(default)]
    game_id: Option<IdValue>,
    #[serde(default)]
    root_game_id: Option<IdValue>,
    #[serde(default)]
    name: Option<String>,
}

struct ParsedGameInfo {
    game_id: Option<u64>,
    root_game_id: Option<u64>,
    name: Option<String>,
}

impl ParsedGameInfo {
    fn is_base(&self) -> bool {
        self.root_game_id.is_none() || self.root_game_id == self.game_id
    }
}

#[derive(Default)]
struct DirMetadata {
    gog_ids: Vec<u64>,
    names: Vec<String>,
}

impl DirMetadata {
    fn resolve(&self, title_finder: &TitleFinder) -> Option<String> {
        self.gog_ids
            .iter()
            .find_map(|&id| {
                title_finder.find_one(TitleQuery {
                    gog_id: Some(id),
                    ..Default::default()
                })
            })
            .or_else(|| {
                self.names
                    .iter()
                    .find_map(|name| title_finder.find_one_by_normalized_name(name))
            })
    }
}

fn parse_id_from_filename(file_name: &str) -> Option<u64> {
    let lower = file_name.to_ascii_lowercase();
    let id = lower.strip_prefix("goggame-")?.strip_suffix(".info")?;
    id.parse().ok()
}

fn read_goggame_info(dir: &StrictPath, file_name: &str) -> Option<ParsedGameInfo> {
    let path = dir.joined(file_name);
    let content = match path.try_read() {
        Ok(content) => content,
        Err(e) => {
            log::trace!("GOG: Failed to read {:?}: {}", path, e);
            return None;
        }
    };
    let parsed = match serde_json::from_str::<GogGameInfo>(&content) {
        Ok(parsed) => parsed,
        Err(e) => {
            log::trace!("GOG: Failed to parse {:?}: {}", path, e);
            return None;
        }
    };
    let game_id = parsed
        .game_id
        .and_then(|v| v.as_u64())
        .or_else(|| parse_id_from_filename(file_name));
    let root_game_id = parsed.root_game_id.and_then(|v| v.as_u64());
    let name = parsed.name.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());

    Some(ParsedGameInfo {
        game_id,
        root_game_id,
        name,
    })
}

fn read_gameinfo(path: &StrictPath) -> Option<ParsedGameInfo> {
    let content = match path.try_read() {
        Ok(content) => content,
        Err(e) => {
            log::trace!("GOG: Failed to read {:?}: {}", path, e);
            return None;
        }
    };
    let lines: Vec<&str> = content.lines().collect();
    let name = lines
        .first()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let game_id = lines.get(4).and_then(|s| s.trim().parse::<u64>().ok());
    let root_game_id = lines.get(5).and_then(|s| s.trim().parse::<u64>().ok());

    Some(ParsedGameInfo {
        game_id,
        root_game_id,
        name,
    })
}

fn read_dir_metadata(dir: &StrictPath) -> DirMetadata {
    let Ok(entries) = dir.read_dir() else {
        return DirMetadata::default();
    };

    let mut info_files = vec![];
    let mut gameinfo_files = vec![];

    for entry in entries.flatten() {
        let is_file = match entry.file_type() {
            Ok(ft) if ft.is_file() => true,
            Ok(ft) if ft.is_symlink() => entry.path().is_file(),
            _ => false,
        };
        if !is_file {
            continue;
        }

        let file_name = entry.file_name().to_string_lossy().to_string();
        let lower = file_name.to_ascii_lowercase();
        if lower.starts_with("goggame-") && lower.ends_with(".info") {
            info_files.push(file_name);
        } else if lower == "gameinfo" {
            gameinfo_files.push(file_name);
        }
    }

    info_files.sort();
    gameinfo_files.sort_by(|a, b| (a != "gameinfo").cmp(&(b != "gameinfo")).then_with(|| a.cmp(b)));

    let mut base_ids = vec![];
    let mut dlc_root_ids = vec![];
    let mut names = vec![];

    for file_name in info_files {
        let Some(parsed) = read_goggame_info(dir, &file_name) else {
            continue;
        };
        if parsed.is_base() {
            base_ids.extend(parsed.game_id);
            names.extend(parsed.name);
        } else {
            dlc_root_ids.extend(parsed.root_game_id);
        }
    }

    let mut gameinfo_ids = vec![];
    if let Some(file_name) = gameinfo_files.first()
        && let Some(info) = read_gameinfo(&dir.joined(file_name))
    {
        gameinfo_ids.extend(info.game_id);
        gameinfo_ids.extend(info.root_game_id);
        names.extend(info.name);
    }

    let gog_ids = base_ids
        .into_iter()
        .chain(dlc_root_ids)
        .chain(gameinfo_ids)
        .unique()
        .collect();

    DirMetadata { gog_ids, names }
}

pub fn scan(
    root: &Root,
    manifest: &Manifest,
    subjects: &[String],
    title_finder: &TitleFinder,
) -> HashMap<String, HashSet<LauncherGame>> {
    log::trace!("GOG: Scanning root for games: {root:?}");

    let install_parent = root.games_path();
    let mut actual_dirs = generic::read_subdirs(&install_parent);
    if actual_dirs.is_empty() {
        return HashMap::new();
    }
    actual_dirs.sort();

    let mut out = HashMap::<String, HashSet<LauncherGame>>::new();
    let mut unmatched_dirs = Vec::<String>::new();
    let mut unmatched_metadata_names = HashMap::<StrictPath, (String, Vec<String>)>::new();

    for subdir in actual_dirs {
        let install_dir = install_parent.joined(&subdir);
        let metadata = read_dir_metadata(&install_dir);
        if let Some(official_title) = metadata.resolve(title_finder) {
            log::trace!("GOG: Matched '{subdir}' -> '{official_title}'");
            out.entry(official_title).or_default().insert(LauncherGame {
                install_dir: Some(install_dir),
                prefix: None,
                platform: None,
                store: None,
            });
        } else {
            if !metadata.names.is_empty() {
                log::trace!("GOG: Unrecognized metadata in '{subdir}': {:?}", metadata.names);
                unmatched_metadata_names.insert(install_dir, (subdir.clone(), metadata.names));
            }
            unmatched_dirs.push(subdir);
        }
    }

    while !unmatched_dirs.is_empty() {
        let generic_matches = generic::scan_with_dirs(root, manifest, subjects, unmatched_dirs.clone());
        let newly_excluded: HashSet<String> = generic_matches
            .values()
            .flatten()
            .filter_map(|game| game.install_dir.as_ref())
            .filter_map(|dir| unmatched_metadata_names.remove(dir))
            .filter(|(_, names)| names.iter().any(|name| title_finder.recognizes_normalized_name(name)))
            .map(|(subdir, _)| {
                log::trace!("GOG: Skipping generic match for '{subdir}' owned by another known title");
                subdir
            })
            .collect();

        if newly_excluded.is_empty() {
            for (title, games) in generic_matches {
                out.entry(title).or_default().extend(games);
            }
            break;
        }

        unmatched_dirs.retain(|dir| !newly_excluded.contains(dir));
    }

    out
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use velcro::{hash_map, hash_set};

    use super::*;
    use crate::{
        prelude::StrictPath,
        resource::{ResourceFile, manifest::Store},
        testing::repo,
    };

    fn make_manifest() -> Manifest {
        Manifest::load_from_string(
            r#"
            Exact Game:
              gog:
                id: 100
              files:
                <base>/save.dat: {}
            Extra Id Game:
              id:
                gogExtra: [200]
              files:
                <base>/save.dat: {}
            Name Only Game:
              files:
                <base>/save.dat: {}
            Numeric Id Game:
              gog:
                id: 300
              files:
                <base>/save.dat: {}
            Filename Fallback Game:
              gog:
                id: 400
              files:
                <base>/save.dat: {}
            Base With Dlc:
              gog:
                id: 500
              files:
                <base>/save.dat: {}
            Dlc Name Collision:
              files:
                <base>/save.dat: {}
            Linux Full Game:
              gog:
                id: 600
              files:
                <base>/save.dat: {}
            Linux Short Game:
              files:
                <base>/save.dat: {}
            Fuzzy Competitor:
              files:
                <base>/save.dat: {}
            Generic Fallback:
              files:
                <base>/save.dat: {}
            "#,
        )
        .unwrap()
    }

    fn subjects(manifest: &Manifest) -> Vec<String> {
        manifest.0.keys().cloned().collect()
    }

    #[test]
    fn scan_finds_nothing_when_folder_does_not_exist() {
        let manifest = make_manifest();
        let title_finder = TitleFinder::new(&Default::default(), manifest.clone(), Default::default());
        let root = Root::new(format!("{}/tests/nonexistent", repo()), Store::Gog);

        assert_eq!(
            HashMap::new(),
            scan(&root, &manifest, &subjects(&manifest), &title_finder)
        );
    }

    #[test]
    fn scan_matches_goggame_info_by_gog_id_extra_id_and_normalized_name() {
        let tmp = tempfile::tempdir().unwrap();
        let root_path = StrictPath::from(tmp.path());

        let exact_dir = tmp.path().join("Renamed Folder 1");
        std::fs::create_dir_all(&exact_dir).unwrap();
        std::fs::write(
            exact_dir.join("goggame-100.info"),
            r#"{"gameId":"100","rootGameId":"100","name":"Unrelated Localized Title"}"#,
        )
        .unwrap();

        let extra_dir = tmp.path().join("Renamed Folder 2");
        std::fs::create_dir_all(&extra_dir).unwrap();
        std::fs::write(
            extra_dir.join("goggame-200.info"),
            r#"{"gameId":"200","rootGameId":"200","name":"Other Title"}"#,
        )
        .unwrap();

        let name_dir = tmp.path().join("Renamed Folder 3");
        std::fs::create_dir_all(&name_dir).unwrap();
        std::fs::write(
            name_dir.join("goggame-999999.info"),
            r#"{"gameId":"999999","rootGameId":"999999","name":"name only game - Enhanced Edition"}"#,
        )
        .unwrap();

        let numeric_dir = tmp.path().join("Renamed Folder 4");
        std::fs::create_dir_all(&numeric_dir).unwrap();
        std::fs::write(
            numeric_dir.join("goggame-300.info"),
            r#"{"gameId":300,"rootGameId":300,"name":"Numeric"}"#,
        )
        .unwrap();

        let filename_dir = tmp.path().join("Renamed Folder 5");
        std::fs::create_dir_all(&filename_dir).unwrap();
        std::fs::write(filename_dir.join("goggame-400.info"), r#"{"name":"No ID In JSON"}"#).unwrap();

        let manifest = make_manifest();
        let title_finder = TitleFinder::new(&Default::default(), manifest.clone(), Default::default());
        let root = Root::new(root_path.clone(), Store::Gog);

        let expected = hash_map! {
            "Exact Game".to_string(): hash_set![LauncherGame {
                install_dir: Some(root_path.joined("Renamed Folder 1")),
                prefix: None,
                platform: None,
                store: None,
            }],
            "Extra Id Game".to_string(): hash_set![LauncherGame {
                install_dir: Some(root_path.joined("Renamed Folder 2")),
                prefix: None,
                platform: None,
                store: None,
            }],
            "Name Only Game".to_string(): hash_set![LauncherGame {
                install_dir: Some(root_path.joined("Renamed Folder 3")),
                prefix: None,
                platform: None,
                store: None,
            }],
            "Numeric Id Game".to_string(): hash_set![LauncherGame {
                install_dir: Some(root_path.joined("Renamed Folder 4")),
                prefix: None,
                platform: None,
                store: None,
            }],
            "Filename Fallback Game".to_string(): hash_set![LauncherGame {
                install_dir: Some(root_path.joined("Renamed Folder 5")),
                prefix: None,
                platform: None,
                store: None,
            }],
        };

        assert_eq!(expected, scan(&root, &manifest, &subjects(&manifest), &title_finder));
    }

    #[test]
    fn scan_prefers_base_goggame_info_over_dlc_and_falls_back_to_root_game_id() {
        let tmp = tempfile::tempdir().unwrap();
        let root_path = StrictPath::from(tmp.path());

        // DLC file sorts before base file alphabetically, but base entry must win.
        let both_dir = tmp.path().join("Game With Base And DLC");
        std::fs::create_dir_all(&both_dir).unwrap();
        std::fs::write(
            both_dir.join("goggame-0501.info"),
            r#"{"gameId":"501","rootGameId":"500","name":"Dlc Name Collision"}"#,
        )
        .unwrap();
        std::fs::write(
            both_dir.join("goggame-500.info"),
            r#"{"gameId":"500","rootGameId":"500","name":"Base With Dlc"}"#,
        )
        .unwrap();

        // Base .info is malformed; DLC's rootGameId must resolve to Base With Dlc,
        // and must NOT match the DLC's own name ("Dlc Name Collision").
        let dlc_only_dir = tmp.path().join("Game With Malformed Base");
        std::fs::create_dir_all(&dlc_only_dir).unwrap();
        std::fs::write(dlc_only_dir.join("goggame-500.info"), "{not valid json").unwrap();
        std::fs::write(
            dlc_only_dir.join("goggame-501.info"),
            r#"{"gameId":"501","rootGameId":"500","name":"Dlc Name Collision"}"#,
        )
        .unwrap();

        let manifest = make_manifest();
        let title_finder = TitleFinder::new(&Default::default(), manifest.clone(), Default::default());
        let root = Root::new(root_path.clone(), Store::Gog);

        let expected = hash_map! {
            "Base With Dlc".to_string(): hash_set![
                LauncherGame {
                    install_dir: Some(root_path.joined("Game With Base And DLC")),
                    prefix: None,
                    platform: None,
                    store: None,
                },
                LauncherGame {
                    install_dir: Some(root_path.joined("Game With Malformed Base")),
                    prefix: None,
                    platform: None,
                    store: None,
                },
            ],
        };

        assert_eq!(expected, scan(&root, &manifest, &subjects(&manifest), &title_finder));
    }

    #[test]
    fn scan_matches_linux_gameinfo_with_id_and_title_fallback() {
        let tmp = tempfile::tempdir().unwrap();
        let root_path = StrictPath::from(tmp.path());

        let full_dir = tmp.path().join("linux-full");
        std::fs::create_dir_all(&full_dir).unwrap();
        std::fs::write(
            full_dir.join("gameinfo"),
            "Some Different Title\ngog-2\n20150\nen-US\n600\n600\n664777434\n",
        )
        .unwrap();

        let short_dir = tmp.path().join("linux-short");
        std::fs::create_dir_all(&short_dir).unwrap();
        std::fs::write(short_dir.join("gameinfo"), "Linux Short Game\n1.0.0\n12345\nen-US\n").unwrap();

        let manifest = make_manifest();
        let title_finder = TitleFinder::new(&Default::default(), manifest.clone(), Default::default());
        let root = Root::new(root_path.clone(), Store::Gog);

        let expected = hash_map! {
            "Linux Full Game".to_string(): hash_set![LauncherGame {
                install_dir: Some(root_path.joined("linux-full")),
                prefix: None,
                platform: None,
                store: None,
            }],
            "Linux Short Game".to_string(): hash_set![LauncherGame {
                install_dir: Some(root_path.joined("linux-short")),
                prefix: None,
                platform: None,
                store: None,
            }],
        };

        assert_eq!(expected, scan(&root, &manifest, &subjects(&manifest), &title_finder));
    }

    #[test]
    fn scan_falls_back_to_generic_only_for_unmatched_dirs_and_supports_gog_galaxy_and_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let library_dir = tmp.path().join("library");
        let external_dir = tmp.path().join("external/Linked Extra");
        std::fs::create_dir_all(&library_dir).unwrap();
        std::fs::create_dir_all(&external_dir).unwrap();

        // Folder name matches "Fuzzy Competitor", but metadata identifies "Exact Game".
        // "Fuzzy Competitor" must NOT also claim this directory via generic fallback.
        let metadata_dir = library_dir.join("Fuzzy Competitor");
        std::fs::create_dir_all(&metadata_dir).unwrap();
        std::fs::write(
            metadata_dir.join("goggame-100.info"),
            r#"{"gameId":"100","rootGameId":"100","name":"Exact Game"}"#,
        )
        .unwrap();

        // Folder without metadata falls back to generic::scan.
        let generic_dir = library_dir.join("Generic Fallback");
        std::fs::create_dir_all(&generic_dir).unwrap();

        // Symlinked/junctioned folder with metadata.
        std::fs::write(
            external_dir.join("goggame-200.info"),
            r#"{"gameId":"200","rootGameId":"200","name":"Extra Id Game"}"#,
        )
        .unwrap();
        let link_path = library_dir.join("Linked Extra");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&external_dir, &link_path).unwrap();
        #[cfg(target_os = "windows")]
        {
            let status = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&link_path)
                .arg(&external_dir)
                .status()
                .unwrap();
            assert!(status.success());
        }

        let manifest = make_manifest();
        let title_finder = TitleFinder::new(&Default::default(), manifest.clone(), Default::default());
        let root_path = StrictPath::from(library_dir.as_path());

        let expected = hash_map! {
            "Exact Game".to_string(): hash_set![LauncherGame {
                install_dir: Some(root_path.joined("Fuzzy Competitor")),
                prefix: None,
                platform: None,
                store: None,
            }],
            "Extra Id Game".to_string(): hash_set![LauncherGame {
                install_dir: Some(root_path.joined("Linked Extra")),
                prefix: None,
                platform: None,
                store: None,
            }],
            "Generic Fallback".to_string(): hash_set![LauncherGame {
                install_dir: Some(root_path.joined("Generic Fallback")),
                prefix: None,
                platform: None,
                store: None,
            }],
        };

        for store in [Store::Gog, Store::GogGalaxy] {
            let root = Root::new(root_path.clone(), store);
            assert_eq!(expected, scan(&root, &manifest, &subjects(&manifest), &title_finder));
        }
    }

    #[test]
    fn scan_metadata_matched_dir_does_not_suppress_unmatched_generic_candidate() {
        let tmp = tempfile::tempdir().unwrap();
        let root_path = StrictPath::from(tmp.path());

        // Exact folder name for "A Fun Game 2" actually belongs to "Exact Game" via metadata.
        let metadata_dir = tmp.path().join("A Fun Game 2");
        std::fs::create_dir_all(&metadata_dir).unwrap();
        std::fs::write(
            metadata_dir.join("goggame-100.info"),
            r#"{"gameId":"100","rootGameId":"100","name":"Exact Game"}"#,
        )
        .unwrap();

        // Unmatched folder should still fuzzy-match "A Fun Game 2" instead of being suppressed.
        let unmatched_dir = tmp.path().join("A Fun Game");
        std::fs::create_dir_all(&unmatched_dir).unwrap();

        let manifest = Manifest::load_from_string(
            r#"
            Exact Game:
              gog:
                id: 100
              files:
                <base>/save.dat: {}
            A Fun Game 2:
              files:
                <base>/save.dat: {}
            "#,
        )
        .unwrap();
        let title_finder = TitleFinder::new(&Default::default(), manifest.clone(), Default::default());
        let root = Root::new(root_path.clone(), Store::Gog);

        let expected = hash_map! {
            "Exact Game".to_string(): hash_set![LauncherGame {
                install_dir: Some(root_path.joined("A Fun Game 2")),
                prefix: None,
                platform: None,
                store: None,
            }],
            "A Fun Game 2".to_string(): hash_set![LauncherGame {
                install_dir: Some(root_path.joined("A Fun Game")),
                prefix: None,
                platform: None,
                store: None,
            }],
        };

        assert_eq!(expected, scan(&root, &manifest, &subjects(&manifest), &title_finder));
    }

    #[test]
    fn scan_targeted_subject_filter_still_prevents_generic_claim_of_metadata_owned_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let root_path = StrictPath::from(tmp.path());

        // Folder named "A Fun Game 2" has GOG metadata matching "Name Only Game" by normalized name only.
        let owned_dir = tmp.path().join("A Fun Game 2");
        std::fs::create_dir_all(&owned_dir).unwrap();
        std::fs::write(
            owned_dir.join("goggame-999999.info"),
            r#"{"gameId":"999999","rootGameId":"999999","name":"name only game - Enhanced Edition"}"#,
        )
        .unwrap();

        // Separate unmatched folder that actually belongs to "A Fun Game 2".
        let unmatched_dir = tmp.path().join("A Fun Game");
        std::fs::create_dir_all(&unmatched_dir).unwrap();

        let manifest = Manifest::load_from_string(
            r#"
            Name Only Game:
              files:
                <base>/save.dat: {}
            A Fun Game 2:
              files:
                <base>/save.dat: {}
            "#,
        )
        .unwrap();
        let target_subjects = vec!["A Fun Game 2".to_string()];
        let title_finder =
            TitleFinder::new(&Default::default(), manifest.clone(), Default::default()).for_subjects(&target_subjects);
        let root = Root::new(root_path.clone(), Store::Gog);

        let expected = hash_map! {
            "A Fun Game 2".to_string(): hash_set![LauncherGame {
                install_dir: Some(root_path.joined("A Fun Game")),
                prefix: None,
                platform: None,
                store: None,
            }],
        };

        assert_eq!(expected, scan(&root, &manifest, &target_subjects, &title_finder));
    }

    #[test]
    fn scan_prefers_gog_ids_over_normalized_names_across_info_and_gameinfo() {
        let tmp = tempfile::tempdir().unwrap();
        let root_path = StrictPath::from(tmp.path());

        // Earlier base .info only matches by normalized name; later base .info matches by exact gog_id.
        let multi_base_dir = tmp.path().join("multi-base");
        std::fs::create_dir_all(&multi_base_dir).unwrap();
        std::fs::write(
            multi_base_dir.join("goggame-0001.info"),
            r#"{"gameId":"999999","rootGameId":"999999","name":"name only game - Enhanced Edition"}"#,
        )
        .unwrap();
        std::fs::write(
            multi_base_dir.join("goggame-0100.info"),
            r#"{"gameId":"100","rootGameId":"100","name":"Unrelated"}"#,
        )
        .unwrap();

        // Linux gameinfo has unknown game_id (line 5), known root_game_id (line 6), and a colliding title (line 1).
        let linux_root_id_dir = tmp.path().join("linux-root-id");
        std::fs::create_dir_all(&linux_root_id_dir).unwrap();
        std::fs::write(
            linux_root_id_dir.join("gameinfo"),
            "Fuzzy Competitor\ngog-2\n20150\nen-US\n999999\n600\n664777434\n",
        )
        .unwrap();

        let manifest = make_manifest();
        let title_finder = TitleFinder::new(&Default::default(), manifest.clone(), Default::default());
        let root = Root::new(root_path.clone(), Store::Gog);

        let expected = hash_map! {
            "Exact Game".to_string(): hash_set![LauncherGame {
                install_dir: Some(root_path.joined("multi-base")),
                prefix: None,
                platform: None,
                store: None,
            }],
            "Linux Full Game".to_string(): hash_set![LauncherGame {
                install_dir: Some(root_path.joined("linux-root-id")),
                prefix: None,
                platform: None,
                store: None,
            }],
        };

        assert_eq!(expected, scan(&root, &manifest, &subjects(&manifest), &title_finder));
    }
}
