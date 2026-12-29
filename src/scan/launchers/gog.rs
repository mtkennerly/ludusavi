use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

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

fn parse_id_from_filename(file_name: &str) -> Option<u64> {
    let lower = file_name.to_ascii_lowercase();
    let id = lower.strip_prefix("goggame-")?.strip_suffix(".info")?;
    id.parse().ok()
}

fn read_goggame_info(path: &Path, file_name: &str) -> Option<ParsedGameInfo> {
    let content = std::fs::read_to_string(path).ok()?;
    let parsed = serde_json::from_str::<GogGameInfo>(&content).ok()?;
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

fn match_gameinfo(path: &Path, title_finder: &TitleFinder) -> Option<String> {
    let content = std::fs::read_to_string(path).ok()?;
    let lines: Vec<&str> = content.lines().collect();
    let name = lines
        .first()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let game_id = lines.get(4).and_then(|s| s.trim().parse::<u64>().ok());
    let root_game_id = lines.get(5).and_then(|s| s.trim().parse::<u64>().ok());

    let primary_id = game_id.or(root_game_id);
    if primary_id.is_some() || name.is_some() {
        let query = TitleQuery {
            gog_id: primary_id,
            names: name.into_iter().collect(),
            normalized: true,
            ..Default::default()
        };
        if let Some(title) = title_finder.find_one(query) {
            return Some(title);
        }
    }

    if let Some(root_id) = root_game_id
        && root_game_id != game_id
    {
        return title_finder.find_one(TitleQuery {
            gog_id: Some(root_id),
            ..Default::default()
        });
    }

    None
}

fn match_dir_metadata(dir_path: &Path, title_finder: &TitleFinder) -> Option<String> {
    let entries = std::fs::read_dir(dir_path).ok()?;

    let mut info_files: Vec<(String, PathBuf)> = vec![];
    let mut gameinfo_path: Option<PathBuf> = None;

    for entry in entries.flatten() {
        let path = entry.path();
        let is_file = match entry.file_type() {
            Ok(ft) if ft.is_file() => true,
            Ok(ft) if ft.is_symlink() => path.is_file(),
            _ => false,
        };
        if !is_file {
            continue;
        }

        let file_name = entry.file_name().to_string_lossy().to_string();
        let lower = file_name.to_ascii_lowercase();
        if lower.starts_with("goggame-") && lower.ends_with(".info") {
            info_files.push((file_name, path));
        } else if lower == "gameinfo" && gameinfo_path.is_none() {
            gameinfo_path = Some(path);
        }
    }

    info_files.sort_by(|(a, _), (b, _)| a.cmp(b));

    let mut base_entries = vec![];
    let mut dlc_root_ids = vec![];
    let mut seen_dlc_root_ids = HashSet::new();

    for (file_name, path) in info_files {
        let Some(parsed) = read_goggame_info(&path, &file_name) else {
            continue;
        };
        if parsed.is_base() {
            base_entries.push(parsed);
        } else if let Some(root_id) = parsed.root_game_id
            && seen_dlc_root_ids.insert(root_id)
        {
            dlc_root_ids.push(root_id);
        }
    }

    for entry in base_entries {
        if entry.game_id.is_none() && entry.name.is_none() {
            continue;
        }
        let query = TitleQuery {
            gog_id: entry.game_id,
            names: entry.name.into_iter().collect(),
            normalized: true,
            ..Default::default()
        };
        if let Some(title) = title_finder.find_one(query) {
            return Some(title);
        }
    }

    for root_id in dlc_root_ids {
        let query = TitleQuery {
            gog_id: Some(root_id),
            ..Default::default()
        };
        if let Some(title) = title_finder.find_one(query) {
            return Some(title);
        }
    }

    if let Some(path) = gameinfo_path {
        return match_gameinfo(&path, title_finder);
    }

    None
}

pub fn scan(
    root: &Root,
    manifest: &Manifest,
    subjects: &[String],
    title_finder: &TitleFinder,
) -> HashMap<String, HashSet<LauncherGame>> {
    log::trace!("GOG: Scanning root for games: {root:?}");

    let install_parent = root.games_path();
    let Ok(parent_std) = install_parent.as_std_path_buf() else {
        return HashMap::new();
    };
    let Ok(entries) = std::fs::read_dir(parent_std) else {
        return HashMap::new();
    };

    let mut actual_dirs: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            match entry.file_type() {
                Ok(ft) if ft.is_dir() => Some((entry.file_name().to_string_lossy().to_string(), path)),
                Ok(ft) if ft.is_symlink() && path.is_dir() => {
                    Some((entry.file_name().to_string_lossy().to_string(), path))
                }
                _ => None,
            }
        })
        .collect();
    if actual_dirs.is_empty() {
        return HashMap::new();
    }
    actual_dirs.sort_by(|(a, _), (b, _)| a.cmp(b));

    let mut out = HashMap::<String, HashSet<LauncherGame>>::new();
    let mut matched_dirs = HashSet::<StrictPath>::new();
    let mut has_unmatched_dirs = false;

    for (subdir, dir_path) in actual_dirs {
        if let Some(official_title) = match_dir_metadata(&dir_path, title_finder) {
            let install_dir = install_parent.joined(&subdir);
            log::trace!("GOG: Matched '{subdir}' -> '{official_title}'");
            matched_dirs.insert(install_dir.clone());
            out.entry(official_title).or_default().insert(LauncherGame {
                install_dir: Some(install_dir),
                prefix: None,
                platform: None,
            });
        } else {
            has_unmatched_dirs = true;
        }
    }

    if has_unmatched_dirs {
        for (title, mut games) in generic::scan(root, manifest, subjects) {
            games.retain(|game| game.install_dir.as_ref().is_none_or(|dir| !matched_dirs.contains(dir)));
            if !games.is_empty() {
                out.entry(title).or_default().extend(games);
            }
        }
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
        let title_finder = TitleFinder::new(&Default::default(), &manifest, Default::default());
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
        let title_finder = TitleFinder::new(&Default::default(), &manifest, Default::default());
        let root = Root::new(root_path.clone(), Store::Gog);

        let expected = hash_map! {
            "Exact Game".to_string(): hash_set![LauncherGame {
                install_dir: Some(root_path.joined("Renamed Folder 1")),
                prefix: None,
                platform: None,
            }],
            "Extra Id Game".to_string(): hash_set![LauncherGame {
                install_dir: Some(root_path.joined("Renamed Folder 2")),
                prefix: None,
                platform: None,
            }],
            "Name Only Game".to_string(): hash_set![LauncherGame {
                install_dir: Some(root_path.joined("Renamed Folder 3")),
                prefix: None,
                platform: None,
            }],
            "Numeric Id Game".to_string(): hash_set![LauncherGame {
                install_dir: Some(root_path.joined("Renamed Folder 4")),
                prefix: None,
                platform: None,
            }],
            "Filename Fallback Game".to_string(): hash_set![LauncherGame {
                install_dir: Some(root_path.joined("Renamed Folder 5")),
                prefix: None,
                platform: None,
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
        let title_finder = TitleFinder::new(&Default::default(), &manifest, Default::default());
        let root = Root::new(root_path.clone(), Store::Gog);

        let expected = hash_map! {
            "Base With Dlc".to_string(): hash_set![
                LauncherGame {
                    install_dir: Some(root_path.joined("Game With Base And DLC")),
                    prefix: None,
                    platform: None,
                },
                LauncherGame {
                    install_dir: Some(root_path.joined("Game With Malformed Base")),
                    prefix: None,
                    platform: None,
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
        let title_finder = TitleFinder::new(&Default::default(), &manifest, Default::default());
        let root = Root::new(root_path.clone(), Store::Gog);

        let expected = hash_map! {
            "Linux Full Game".to_string(): hash_set![LauncherGame {
                install_dir: Some(root_path.joined("linux-full")),
                prefix: None,
                platform: None,
            }],
            "Linux Short Game".to_string(): hash_set![LauncherGame {
                install_dir: Some(root_path.joined("linux-short")),
                prefix: None,
                platform: None,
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
        let title_finder = TitleFinder::new(&Default::default(), &manifest, Default::default());
        let root_path = StrictPath::from(library_dir.as_path());

        let expected = hash_map! {
            "Exact Game".to_string(): hash_set![LauncherGame {
                install_dir: Some(root_path.joined("Fuzzy Competitor")),
                prefix: None,
                platform: None,
            }],
            "Extra Id Game".to_string(): hash_set![LauncherGame {
                install_dir: Some(root_path.joined("Linked Extra")),
                prefix: None,
                platform: None,
            }],
            "Generic Fallback".to_string(): hash_set![LauncherGame {
                install_dir: Some(root_path.joined("Generic Fallback")),
                prefix: None,
                platform: None,
            }],
        };

        for store in [Store::Gog, Store::GogGalaxy] {
            let root = Root::new(root_path.clone(), store);
            assert_eq!(expected, scan(&root, &manifest, &subjects(&manifest), &title_finder));
        }
    }
}
