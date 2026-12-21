use std::collections::{HashMap, HashSet};

use fuzzy_matcher::FuzzyMatcher;
use rayon::prelude::*;

use crate::prelude::INVALID_FILE_CHARS;

use crate::{
    resource::{config::Root, manifest::Manifest},
    scan::launchers::LauncherGame,
};

fn make_fuzzy_matcher() -> fuzzy_matcher::skim::SkimMatcherV2 {
    fuzzy_matcher::skim::SkimMatcherV2::default()
        .ignore_case()
        .score_config(fuzzy_matcher::skim::SkimScoreConfig {
            penalty_case_mismatch: 0,
            ..Default::default()
        })
}

fn lower_chars(value: &str) -> Vec<char> {
    value.chars().map(|c| c.to_ascii_lowercase()).collect()
}

fn may_fuzzy_match(choice_lower: &[char], pattern_lower: &[char]) -> bool {
    // Mirrors fuzzy-matcher's `cheap_matches` with ASCII-only case folding,
    // so skipped pairs are exactly the pairs where `fuzzy_match` returns None.
    if pattern_lower.len() > choice_lower.len() {
        return false;
    }
    let mut pattern = pattern_lower.iter();
    let mut expected = match pattern.next() {
        Some(&c) => c,
        None => return true,
    };
    for &choice in choice_lower {
        if choice == expected {
            match pattern.next() {
                Some(&next) => expected = next,
                None => return true,
            }
        }
    }
    false
}

fn normalize_install_dir(candidate: &str) -> String {
    // A space-consolidating regex would be better, but is too much of a performance hit.
    // Also, this is used for files/folders, so we can always ignore illegal characters.
    candidate
        .replace(['_', '-'], " ")
        .replace(INVALID_FILE_CHARS, " ")
        .replace("    ", " ")
        .replace("   ", " ")
        .replace("  ", " ")
}

fn score_normalized(
    matcher: &fuzzy_matcher::skim::SkimMatcherV2,
    reference: &str,
    normalized_candidate: &str,
    ideal: Option<i64>,
) -> Option<i64> {
    let actual = matcher.fuzzy_match(reference, normalized_candidate);
    if let (Some(ideal), Some(actual)) = (ideal, actual) {
        if actual == ideal {
            return Some(i64::MAX);
        } else if actual > (ideal / 4 * 3) {
            return Some(actual);
        }
    }
    None
}

#[cfg(test)]
fn fuzzy_match(
    matcher: &fuzzy_matcher::skim::SkimMatcherV2,
    reference: &str,
    candidate: &str,
    ideal: Option<i64>,
) -> Option<i64> {
    if reference == candidate {
        return Some(i64::MAX);
    }

    score_normalized(matcher, reference, &normalize_install_dir(candidate), ideal)
}

fn fuzzy_match_precomputed(
    matcher: &fuzzy_matcher::skim::SkimMatcherV2,
    reference: &str,
    candidate: &str,
    normalized_candidate: &str,
    lowered_reference: &[char],
    lowered_candidate: &[char],
    ideal: Option<i64>,
) -> Option<i64> {
    if reference == candidate {
        return Some(i64::MAX);
    }

    if !may_fuzzy_match(lowered_reference, lowered_candidate) {
        return None;
    }

    score_normalized(matcher, reference, normalized_candidate, ideal)
}

pub fn scan(root: &Root, manifest: &Manifest, subjects: &[String]) -> HashMap<String, HashSet<LauncherGame>> {
    log::debug!("ranking installations for root: {:?}", root);

    let install_parent = root.games_path();
    let matcher = make_fuzzy_matcher();

    let actual_dirs: Vec<_> = install_parent
        .read_dir()
        .map(|entries| {
            entries
                .filter_map(|entry| entry.ok())
                .filter_map(|entry| match entry.file_type() {
                    Ok(ft) if ft.is_dir() => Some(entry.file_name().to_string_lossy().to_string()),
                    Ok(ft) if ft.is_symlink() && entry.path().is_dir() => {
                        Some(entry.file_name().to_string_lossy().to_string())
                    }
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();
    log::debug!("actual install folders: {}", actual_dirs.join(" | "));
    let normalized_dirs: Vec<_> = actual_dirs.iter().map(|dir| normalize_install_dir(dir)).collect();
    let lowered_dirs: Vec<_> = normalized_dirs.iter().map(|dir| lower_chars(dir)).collect();

    let scores: Vec<_> = subjects
        .into_par_iter()
        .filter_map(|name| {
            // Restore scans pass titles from the backup folder, which may no longer be in the manifest.
            let expected_install_dirs = manifest
                .0
                .get(name)
                .into_iter()
                .flat_map(|game| game.install_dir.keys())
                .chain(std::iter::once(name));

            let mut exact = HashSet::<&String>::new();
            let mut best_fuzzy: Option<(i64, &String)> = None;

            for expected_dir in expected_install_dirs {
                log::trace!("[{name}] looking for install dir: {expected_dir}");

                if expected_dir.contains(['/', '\\']) {
                    if install_parent.joined(expected_dir).is_dir() {
                        log::trace!("[{name}] using exact nested install dir: {expected_dir}");
                        exact.insert(expected_dir);
                    }
                    continue;
                }

                let lowered_expected_dir = lower_chars(expected_dir);
                let ideal = matcher.fuzzy_match(expected_dir, expected_dir);
                for ((actual_dir, normalized_dir), lowered_dir) in
                    actual_dirs.iter().zip(&normalized_dirs).zip(&lowered_dirs)
                {
                    let score = fuzzy_match_precomputed(
                        &matcher,
                        expected_dir,
                        actual_dir,
                        normalized_dir,
                        &lowered_expected_dir,
                        lowered_dir,
                        ideal,
                    );
                    if let Some(score) = score {
                        if score == i64::MAX {
                            log::trace!("[{name}] exact install dir match: {actual_dir}");
                            exact.insert(actual_dir);
                            break;
                        } else if exact.is_empty() {
                            if let Some((previous, _)) = best_fuzzy {
                                if score > previous {
                                    log::trace!("[{name}] score {score} beats previous {previous}: {actual_dir}");
                                    best_fuzzy = Some((score, actual_dir));
                                }
                            } else {
                                log::trace!("[{name}] new score {score}: {actual_dir}");
                                best_fuzzy = Some((score, actual_dir));
                            }
                        }
                    }
                }
            }

            if !exact.is_empty() {
                let matches: Vec<_> = exact.into_iter().map(|subdir| (i64::MAX, name, subdir)).collect();
                log::debug!(
                    "[{name}] selecting exact subdirs: {}",
                    matches
                        .iter()
                        .map(|(_, _, subdir)| subdir.as_str())
                        .collect::<Vec<_>>()
                        .join(" | ")
                );
                Some(matches)
            } else {
                best_fuzzy.map(|(score, subdir)| {
                    log::debug!("[{name}] selecting subdir with score {score}: {subdir}");
                    vec![(score, name, subdir)]
                })
            }
        })
        .flatten()
        .collect();

    let mut by_title = HashMap::<&str, Vec<(i64, &str)>>::new();
    let mut by_subdir_best = HashMap::<&str, (i64, &str)>::new();
    for &(score, name, subdir) in &scores {
        by_title
            .entry(name.as_str())
            .or_default()
            .push((score, subdir.as_str()));
        by_subdir_best
            .entry(subdir.as_str())
            .and_modify(|(best_score, best_name)| {
                if score > *best_score {
                    *best_score = score;
                    *best_name = name.as_str();
                }
            })
            .or_insert((score, name.as_str()));
    }

    subjects
        .iter()
        .filter_map(|name| {
            let entries = by_title.get(name.as_str())?;
            let games: HashSet<_> = entries
                .iter()
                .filter_map(|&(score, subdir)| {
                    if score < i64::MAX
                        && let Some(&(competitor_score, competitor)) = by_subdir_best.get(subdir)
                        && competitor_score > score
                    {
                        log::debug!("[{name}] outranked by '{competitor}' for subdir '{subdir}'");
                        return None;
                    }

                    Some(LauncherGame {
                        install_dir: Some(install_parent.joined(subdir)),
                        prefix: None,
                        platform: None,
                    })
                })
                .collect();

            (!games.is_empty()).then(|| (name.clone(), games))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    fn old_fuzzy_match(
        matcher: &fuzzy_matcher::skim::SkimMatcherV2,
        reference: &str,
        candidate: &str,
        ideal: Option<i64>,
    ) -> Option<i64> {
        if reference == candidate {
            return Some(i64::MAX);
        }

        let candidate = candidate
            .replace(['_', '-'], " ")
            .replace(INVALID_FILE_CHARS, " ")
            .replace("    ", " ")
            .replace("   ", " ")
            .replace("  ", " ");

        let actual = matcher.fuzzy_match(reference, &candidate);
        if let (Some(ideal), Some(actual)) = (ideal, actual) {
            if actual == ideal {
                return Some(i64::MAX);
            } else if actual > (ideal / 4 * 3) {
                return Some(actual);
            }
        }
        None
    }

    const NAME_PAIRS: &[(&str, &str)] = &[
        ("", ""),
        ("", "a"),
        ("a", ""),
        ("a", "a"),
        ("a", "A"),
        ("Hades", "hADES"),
        ("hADES", "Hades"),
        ("Éclair", "éclair"),
        ("éclair", "Éclair"),
        ("Straße", "STRASSE"),
        ("STRASSE", "Straße"),
        ("İ", "i"),
        ("i", "İ"),
        ("Portal 2", "portal 2"),
        ("Portal2", "portal 2"),
        ("Game!?", "game"),
        ("a_b-c", "A B C"),
        ("A  Fun   Game", "a fun game"),
        ("a", "abc"),
        ("ab", "acb"),
        ("aab", "ab"),
        ("abc", "acb"),
        ("ab", "aab"),
        ("Hollow Knight", "hollow  knight"),
        ("Final_Fantasy_VII", "Final Fantasy VII"),
    ];

    const REALISTIC_NAMES: &[&str] = &[
        "Hollow Knight",
        "Hades",
        "Hades II",
        "Dead Cells",
        "Celeste",
        "Stardew Valley",
        "Slay the Spire",
        "The Witcher 3",
        "DOOM",
        "Doom Eternal",
        "Portal 2",
        "Half-Life 2",
        "Terraria",
        "FINAL FANTASY VII",
        "Final_Fantasy_VII",
    ];

    fn fuzzy_pairs() -> Vec<(&'static str, &'static str)> {
        let mut pairs = NAME_PAIRS.to_vec();
        for &choice in REALISTIC_NAMES {
            for &pattern in REALISTIC_NAMES {
                pairs.push((choice, pattern));
            }
        }
        pairs
    }

    #[test]
    fn may_fuzzy_match_mirrors_cheap_matches() {
        let matcher = make_fuzzy_matcher();
        for (choice, pattern) in fuzzy_pairs() {
            let may_match = may_fuzzy_match(&lower_chars(choice), &lower_chars(pattern));
            let actual = matcher.fuzzy_match(choice, pattern);
            assert_eq!(may_match, actual.is_some(), "choice {choice:?}, pattern {pattern:?}",);
        }
    }

    #[test]
    fn prefiltered_scan_matches_unfiltered() {
        let matcher = make_fuzzy_matcher();
        for (expected_dir, actual_dir) in fuzzy_pairs() {
            let ideal = matcher.fuzzy_match(expected_dir, expected_dir);
            let normalized_dir = normalize_install_dir(actual_dir);
            let lowered_expected = lower_chars(expected_dir);
            let lowered_actual = lower_chars(&normalized_dir);
            assert_eq!(
                old_fuzzy_match(&matcher, expected_dir, actual_dir, ideal),
                fuzzy_match_precomputed(
                    &matcher,
                    expected_dir,
                    actual_dir,
                    &normalized_dir,
                    &lowered_expected,
                    &lowered_actual,
                    ideal,
                ),
                "expected {expected_dir:?}, actual {actual_dir:?}",
            );
        }
    }

    #[test]
    fn precomputed_candidates_match_per_pair_normalization() {
        let matcher = make_fuzzy_matcher();
        let actual_dirs = [
            "A Fun Game",
            "A_Fun_Game",
            "a-fun-game",
            "A  Fun   Game",
            "A!!! Fun??? Game",
            "A Fun Game!",
            "A Funner Game",
            "A FUN GAME",
            "A    Fun    Game",
            "Something Else",
            "A Fun Game 2",
            "A_Fun-Game",
            "a_fun-game ",
        ];
        let expected_dirs = ["A Fun Game", "A Funner Game", "A Fun Game 2", "a fun game"];

        let normalized_dirs: Vec<_> = actual_dirs.iter().map(|dir| normalize_install_dir(dir)).collect();
        let lowered_dirs: Vec<_> = normalized_dirs.iter().map(|dir| lower_chars(dir)).collect();

        for expected_dir in expected_dirs {
            let ideal = matcher.fuzzy_match(expected_dir, expected_dir);
            let lowered_expected_dir = lower_chars(expected_dir);
            for ((actual_dir, normalized_dir), lowered_dir) in
                actual_dirs.iter().zip(&normalized_dirs).zip(&lowered_dirs)
            {
                assert_eq!(
                    old_fuzzy_match(&matcher, expected_dir, actual_dir, ideal),
                    fuzzy_match_precomputed(
                        &matcher,
                        expected_dir,
                        actual_dir,
                        normalized_dir,
                        &lowered_expected_dir,
                        lowered_dir,
                        ideal,
                    ),
                    "expected {expected_dir:?}, actual {actual_dir:?}",
                );
            }
        }
    }

    #[test]
    fn fuzzy_matching() {
        let matcher = make_fuzzy_matcher();

        for (reference, candidate, output) in vec![
            ("a", "a", Some(i64::MAX)),
            ("a", "b", None),
            ("Something", "Something", Some(i64::MAX)),
            // Too short:
            ("ab", "a", None),
            ("ab", "b", None),
            ("abc", "ab", None),
            // Long enough:
            ("abcd", "abc", Some(71)),
            ("A Fun Game", "a fun game", Some(i64::MAX)),
            ("A Fun Game", "a  fun  game", Some(i64::MAX)),
            ("A Fun Game", "AFunGame", Some(171)),
            ("A Fun Game", "A_Fun_Game", Some(i64::MAX)),
            ("A Fun Game", "A _ Fun _ Game", Some(i64::MAX)),
            ("A Fun Game", "a-fun-game", Some(i64::MAX)),
            ("A Fun Game", "a - fun - game", Some(i64::MAX)),
            ("A Fun Game", "A FUN GAME", Some(i64::MAX)),
            ("A Fun Game!", "A Fun Game", Some(219)),
            ("A Funner Game", "A Fun Game", Some(209)),
            ("A Fun Game 2", "A Fun Game", Some(219)),
        ] {
            assert_eq!(
                output,
                fuzzy_match(
                    &matcher,
                    reference,
                    candidate,
                    matcher.fuzzy_match(reference, reference)
                )
            );
        }
    }

    #[test]
    fn scan_returns_multiple_exact_install_dirs_in_same_root() {
        use crate::resource::{ResourceFile, manifest::Store};

        let tmp = tempfile::tempdir().unwrap();
        let steam_common = tmp.path().join("steamapps/common");
        std::fs::create_dir_all(steam_common.join("Episodic Game Episode 1")).unwrap();
        std::fs::create_dir_all(steam_common.join("Episodic Game Episode 2")).unwrap();
        std::fs::create_dir_all(steam_common.join("Episodic Game Episode 3")).unwrap();
        std::fs::create_dir_all(steam_common.join("Episodic Game Episode 99")).unwrap();

        let manifest = Manifest::load_from_string(
            r#"
            Episodic Game:
              installDir:
                Episodic Game Episode 1: {}
                Episodic Game Episode 2: {}
                episodic game episode 3: {}
            Episodic Game Episode 2 Bonus:
              files:
                <base>/save.dat: {}
            "#,
        )
        .unwrap();

        let root = Root::new(tmp.path().to_string_lossy().into_owned(), Store::Steam);
        let subjects: Vec<_> = manifest.0.keys().cloned().collect();
        let scanned = scan(&root, &manifest, &subjects);

        let expected_common = root.games_path();
        assert_eq!(
            HashMap::from([(
                "Episodic Game".to_string(),
                HashSet::from([
                    LauncherGame {
                        install_dir: Some(expected_common.joined("Episodic Game Episode 1")),
                        prefix: None,
                        platform: None,
                    },
                    LauncherGame {
                        install_dir: Some(expected_common.joined("Episodic Game Episode 2")),
                        prefix: None,
                        platform: None,
                    },
                    LauncherGame {
                        install_dir: Some(expected_common.joined("Episodic Game Episode 3")),
                        prefix: None,
                        platform: None,
                    },
                ]),
            )]),
            scanned,
        );
    }

    #[test]
    fn scan_matches_subject_not_in_manifest_by_title() {
        use crate::resource::{ResourceFile, manifest::Store};

        let tmp = tempfile::tempdir().unwrap();
        let steam_common = tmp.path().join("steamapps/common");
        std::fs::create_dir_all(steam_common.join("Old Name")).unwrap();

        let manifest = Manifest::load_from_string(
            r#"
            New Name:
              files:
                <base>/save.dat: {}
            "#,
        )
        .unwrap();

        let root = Root::new(tmp.path().to_string_lossy().into_owned(), Store::Steam);
        let scanned = scan(&root, &manifest, &["Old Name".to_string()]);

        assert_eq!(
            HashMap::from([(
                "Old Name".to_string(),
                HashSet::from([LauncherGame {
                    install_dir: Some(root.games_path().joined("Old Name")),
                    prefix: None,
                    platform: None,
                }]),
            )]),
            scanned,
        );
    }

    #[test]
    fn scan_returns_multiple_nested_exact_install_dirs() {
        use crate::resource::{ResourceFile, manifest::Store};

        let tmp = tempfile::tempdir().unwrap();
        let steam_common = tmp.path().join("steamapps/common");
        std::fs::create_dir_all(steam_common.join("Trilogy/Episode 1")).unwrap();
        std::fs::create_dir_all(steam_common.join("Trilogy/Episode 2")).unwrap();

        let manifest = Manifest::load_from_string(
            r#"
            Episodic Trilogy:
              installDir:
                Trilogy/Episode 1: {}
                Trilogy/Episode 2: {}
            "#,
        )
        .unwrap();

        let root = Root::new(tmp.path().to_string_lossy().into_owned(), Store::Steam);
        let subjects: Vec<_> = manifest.0.keys().cloned().collect();
        let scanned = scan(&root, &manifest, &subjects);

        let expected_common = root.games_path();
        assert_eq!(
            HashMap::from([(
                "Episodic Trilogy".to_string(),
                HashSet::from([
                    LauncherGame {
                        install_dir: Some(expected_common.joined("Trilogy/Episode 1")),
                        prefix: None,
                        platform: None,
                    },
                    LauncherGame {
                        install_dir: Some(expected_common.joined("Trilogy/Episode 2")),
                        prefix: None,
                        platform: None,
                    },
                ]),
            )]),
            scanned,
        );
    }

    #[test]
    fn scan_outranks_weaker_fuzzy_competitor() {
        use crate::resource::{ResourceFile, manifest::Store};

        let tmp = tempfile::tempdir().unwrap();
        let steam_common = tmp.path().join("steamapps/common");
        std::fs::create_dir_all(steam_common.join("A Fun Game")).unwrap();

        // "A Fun Game 2" scores 219 against "A Fun Game", while "A Funner Game" scores 209.
        let manifest = Manifest::load_from_string(
            r#"
            A Fun Game 2:
              files:
                <base>/save.dat: {}
            A Funner Game:
              files:
                <base>/save.dat: {}
            "#,
        )
        .unwrap();

        let root = Root::new(tmp.path().to_string_lossy().into_owned(), Store::Steam);
        let subjects: Vec<_> = manifest.0.keys().cloned().collect();
        let scanned = scan(&root, &manifest, &subjects);

        let expected_common = root.games_path();
        assert_eq!(
            HashMap::from([(
                "A Fun Game 2".to_string(),
                HashSet::from([LauncherGame {
                    install_dir: Some(expected_common.joined("A Fun Game")),
                    prefix: None,
                    platform: None,
                }]),
            )]),
            scanned,
        );
    }

    #[test]
    fn scan_replaces_best_fuzzy_within_single_game() {
        use crate::resource::{ResourceFile, manifest::Store};

        let tmp = tempfile::tempdir().unwrap();
        let steam_common = tmp.path().join("steamapps/common");
        std::fs::create_dir_all(steam_common.join("abc")).unwrap();
        std::fs::create_dir_all(steam_common.join("A Fun Game")).unwrap();

        let root = Root::new(tmp.path().to_string_lossy().into_owned(), Store::Steam);
        let expected_common = root.games_path();

        // Lower-scoring expected dir ("abcd" -> "abc", 71) is checked before
        // higher-scoring title ("A Fun Game 2" -> "A Fun Game", 219), replacing best_fuzzy.
        let manifest_upgrade = Manifest::load_from_string(
            r#"
            A Fun Game 2:
              installDir:
                abcd: {}
            "#,
        )
        .unwrap();
        let subjects: Vec<_> = manifest_upgrade.0.keys().cloned().collect();
        assert_eq!(
            HashMap::from([(
                "A Fun Game 2".to_string(),
                HashSet::from([LauncherGame {
                    install_dir: Some(expected_common.joined("A Fun Game")),
                    prefix: None,
                    platform: None,
                }]),
            )]),
            scan(&root, &manifest_upgrade, &subjects),
        );

        // Higher-scoring expected dir checked first is not overwritten by a lower score.
        let manifest_keep = Manifest::load_from_string(
            r#"
            abcd:
              installDir:
                A Fun Game 2: {}
            "#,
        )
        .unwrap();
        let subjects: Vec<_> = manifest_keep.0.keys().cloned().collect();
        assert_eq!(
            HashMap::from([(
                "abcd".to_string(),
                HashSet::from([LauncherGame {
                    install_dir: Some(expected_common.joined("A Fun Game")),
                    prefix: None,
                    platform: None,
                }]),
            )]),
            scan(&root, &manifest_keep, &subjects),
        );
    }

    #[test]
    fn scan_exact_match_suppresses_fuzzy_matches() {
        use crate::resource::{ResourceFile, manifest::Store};

        let tmp = tempfile::tempdir().unwrap();
        let steam_common = tmp.path().join("steamapps/common");
        std::fs::create_dir_all(steam_common.join("abc")).unwrap();
        std::fs::create_dir_all(steam_common.join("A Fun Game")).unwrap();
        std::fs::create_dir_all(steam_common.join("Exact Target")).unwrap();

        let manifest = Manifest::load_from_string(
            r#"
            A Fun Game:
              installDir:
                abcd: {}
            abcd:
              installDir:
                Exact Target: {}
            "#,
        )
        .unwrap();

        let root = Root::new(tmp.path().to_string_lossy().into_owned(), Store::Steam);
        let subjects: Vec<_> = manifest.0.keys().cloned().collect();
        let scanned = scan(&root, &manifest, &subjects);

        let expected_common = root.games_path();
        assert_eq!(
            HashMap::from([
                (
                    "A Fun Game".to_string(),
                    HashSet::from([LauncherGame {
                        install_dir: Some(expected_common.joined("A Fun Game")),
                        prefix: None,
                        platform: None,
                    }]),
                ),
                (
                    "abcd".to_string(),
                    HashSet::from([LauncherGame {
                        install_dir: Some(expected_common.joined("Exact Target")),
                        prefix: None,
                        platform: None,
                    }]),
                ),
            ]),
            scanned,
        );
    }

    #[test]
    fn scan_follows_symlinked_and_junctioned_install_dirs() {
        use crate::resource::{ResourceFile, manifest::Store};

        let tmp = tempfile::tempdir().unwrap();
        let steam_common = tmp.path().join("steamapps/common");
        std::fs::create_dir_all(&steam_common).unwrap();
        let external_dir = tmp.path().join("external/Linked Game");
        std::fs::create_dir_all(&external_dir).unwrap();

        let link_path = steam_common.join("Linked Game");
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

        let manifest = Manifest::load_from_string(
            r#"
            Linked Game:
              files:
                <base>/save.dat: {}
            "#,
        )
        .unwrap();

        let root = Root::new(tmp.path().to_string_lossy().into_owned(), Store::Steam);
        let scanned = scan(&root, &manifest, &["Linked Game".to_string()]);

        assert_eq!(
            HashMap::from([(
                "Linked Game".to_string(),
                HashSet::from([LauncherGame {
                    install_dir: Some(root.games_path().joined("Linked Game")),
                    prefix: None,
                    platform: None,
                }]),
            )]),
            scanned,
        );
    }
}
