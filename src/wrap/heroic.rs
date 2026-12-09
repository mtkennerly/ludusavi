use std::env;

use crate::{
    resource::config::Root,
    scan::launchers::heroic::{gog, legendary, nile, sideload},
    wrap::WrapGameInfo,
};

/// Tries to find a game with ID `game_id` in the given game roots, actual
/// search algorithm used varies with `game_runner`.  Returns game name or None.
fn find_in_roots(roots: &[Root], game_id: &str, game_runner: &str) -> Option<String> {
    roots
        .iter()
        .filter_map(|root| match root {
            Root::Heroic(root) => Some(root),
            _ => None,
        })
        .find_map(|root| {
            log::debug!("Looking for game ID '{}' in root {:?}", game_id, root);

            match game_runner {
                "gog" => gog::get_library(root)
                    .iter()
                    .find_map(|g| match g.app_name == *game_id {
                        true => Some(g.title.clone()),
                        false => None,
                    }),
                "legendary" => legendary::get_installed(root, None).iter().find_map(|legendary_game| {
                    match legendary_game.app_name == *game_id {
                        true => Some(legendary_game.title.clone()),
                        false => None,
                    }
                }),

                "nile" => nile::get_library(&root.path).get(game_id).map(|x| x.title.clone()),
                "sideload" => sideload::get_library(&root.path).get(game_id).map(|x| x.title.clone()),
                value => {
                    log::debug!("Ignoring Heroic game with unknown runner '{}'.", value);
                    None
                }
            }
        })
}

fn infer_game_from_heroic_with(roots: &[Root], heroic_app_name: &str, heroic_app_runner: &str) -> Option<WrapGameInfo> {
    log::debug!(
        "Found Heroic environment variables: heroic_app_name={}, heroic_app_runner={}",
        heroic_app_name,
        heroic_app_runner,
    );

    let result = WrapGameInfo {
        name: find_in_roots(roots, heroic_app_name, heroic_app_runner),
        gog_id: match heroic_app_runner {
            "gog" => heroic_app_name.parse().ok(),
            _ => None,
        },
        ..Default::default()
    };

    if result.is_empty() { None } else { Some(result) }
}

/// Parse environment variables set by heroic (starting with 2.9.2):
///
/// HEROIC_APP_NAME (the ID, not the human-friendly title)
/// HEROIC_APP_RUNNER (one of: gog, legendary, nile, sideload)
/// HEROIC_APP_SOURCE (one of: gog, epic, amazon, sideload)
///
/// We rely on HEROIC_APP_NAME and HEROIC_APP_RUNNER only.
pub fn infer_game_from_heroic(roots: &[Root]) -> Option<WrapGameInfo> {
    let heroic_app_name = env::var("HEROIC_APP_NAME").ok()?;

    let heroic_app_runner = env::var("HEROIC_APP_RUNNER").ok()?;

    infer_game_from_heroic_with(roots, &heroic_app_name, &heroic_app_runner)
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::{
        path::StrictPath,
        resource::{config::root, manifest::Store},
        testing::repo,
    };

    fn heroic_fixture_root(fixture: &str) -> Root {
        Root::Heroic(root::Heroic {
            path: format!("{}/tests/launchers/{fixture}", repo()).into(),
        })
    }

    #[test]
    fn find_in_roots_handles_all_runners_filtering_and_misses() {
        let gog_with_cache = [heroic_fixture_root("heroic-gog-with-store-cache")];
        assert_eq!(
            Some("game-1".to_string()),
            find_in_roots(&gog_with_cache, "app-1", "gog")
        );
        assert_eq!(None, find_in_roots(&gog_with_cache, "unknown-id", "gog"));

        let gog_without_cache = [heroic_fixture_root("heroic-gog-without-store-cache")];
        assert_eq!(
            Some("game-1".to_string()),
            find_in_roots(&gog_without_cache, "app-1", "gog"),
        );
        assert_eq!(None, find_in_roots(&gog_without_cache, "unknown-id", "gog"));

        let legendary = [heroic_fixture_root("heroic-legendary")];
        assert_eq!(
            Some("game-1".to_string()),
            find_in_roots(&legendary, "app-1", "legendary"),
        );
        assert_eq!(None, find_in_roots(&legendary, "unknown-id", "legendary"));

        let nile = [heroic_fixture_root("heroic-nile")];
        assert_eq!(Some("game-1".to_string()), find_in_roots(&nile, "app-1", "nile"));
        assert_eq!(None, find_in_roots(&nile, "unknown-id", "nile"));

        let sideload = [heroic_fixture_root("heroic-sideload")];
        assert_eq!(
            Some("game-1".to_string()),
            find_in_roots(&sideload, "app-1", "sideload"),
        );
        assert_eq!(None, find_in_roots(&sideload, "unknown-id", "sideload"));

        // Non-Heroic roots are ignored even when pointing to a valid Heroic directory.
        let non_heroic = Root::new(
            format!("{}/tests/launchers/heroic-gog-with-store-cache", repo()),
            Store::Steam,
        );
        assert_eq!(None, find_in_roots(std::slice::from_ref(&non_heroic), "app-1", "gog"));

        // Non-Heroic roots are skipped in favor of subsequent Heroic roots.
        let mixed = [non_heroic, heroic_fixture_root("heroic-gog-with-store-cache")];
        assert_eq!(Some("game-1".to_string()), find_in_roots(&mixed, "app-1", "gog"));

        // Unknown runner returns None.
        assert_eq!(None, find_in_roots(&gog_with_cache, "app-1", "unknown"));
    }

    #[test]
    fn infer_game_from_heroic_handles_gog_id_fallback_and_non_matches() {
        // Numeric GOG ID falls back to gog_id even when not found in roots.
        assert_eq!(
            Some(WrapGameInfo {
                name: None,
                steam_id: None,
                gog_id: Some(1234567890),
            }),
            infer_game_from_heroic_with(&[], "1234567890", "gog"),
        );

        // Numeric GOG ID found in roots populates both name and gog_id.
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("store_cache")).unwrap();
        std::fs::write(
            tmp.path().join("store_cache/gog_library.json"),
            serde_json::json!({
                "games": [{ "app_name": "1234567890", "title": "GOG Title" }]
            })
            .to_string(),
        )
        .unwrap();
        let temp_root = [Root::Heroic(root::Heroic {
            path: StrictPath::from(tmp.path()),
        })];
        assert_eq!(
            Some(WrapGameInfo {
                name: Some("GOG Title".to_string()),
                steam_id: None,
                gog_id: Some(1234567890),
            }),
            infer_game_from_heroic_with(&temp_root, "1234567890", "gog"),
        );

        // Non-numeric GOG ID found in fixture populates name only.
        let gog_roots = [heroic_fixture_root("heroic-gog-with-store-cache")];
        assert_eq!(
            Some(WrapGameInfo {
                name: Some("game-1".to_string()),
                steam_id: None,
                gog_id: None,
            }),
            infer_game_from_heroic_with(&gog_roots, "app-1", "gog"),
        );

        // Non-numeric GOG ID not found in roots returns None.
        assert_eq!(None, infer_game_from_heroic_with(&[], "not-a-number", "gog"));

        // Non-GOG runners do not parse gog_id and return None when not in roots.
        for runner in ["legendary", "nile", "sideload", "unknown"] {
            assert_eq!(None, infer_game_from_heroic_with(&[], "1234567890", runner));
        }

        // Non-GOG runner found in roots populates name only.
        let nile_roots = [heroic_fixture_root("heroic-nile")];
        assert_eq!(
            Some(WrapGameInfo {
                name: Some("game-1".to_string()),
                steam_id: None,
                gog_id: None,
            }),
            infer_game_from_heroic_with(&nile_roots, "app-1", "nile"),
        );
    }
}
