pub mod heroic;

/// Returned game information with whatever we could find
#[derive(Clone, Default, Debug)]
#[cfg_attr(test, derive(PartialEq, Eq))]
pub struct WrapGameInfo {
    pub name: Option<String>,
    pub steam_id: Option<u32>,
    pub gog_id: Option<u64>,
}

impl WrapGameInfo {
    fn is_empty(&self) -> bool {
        let Self { name, steam_id, gog_id } = self;

        name.is_none() && steam_id.is_none() && gog_id.is_none()
    }
}

fn infer_game_from_steam_with(mut get_env: impl FnMut(&str) -> Option<String>) -> Option<WrapGameInfo> {
    for var in ["SteamAppId", "STEAMAPPID"] {
        let Some(raw) = get_env(var) else { continue };
        let Ok(app_id) = raw.parse::<u32>() else { continue };

        log::debug!("Found Steam environment variable: {}={}", var, app_id);

        let result = WrapGameInfo {
            steam_id: Some(app_id),
            ..Default::default()
        };

        return Some(result);
    }

    None
}

pub fn infer_game_from_steam() -> Option<WrapGameInfo> {
    infer_game_from_steam_with(|var| std::env::var(var).ok())
}

pub mod lutris {
    use super::*;

    use crate::path::StrictPath;

    use std::sync::Mutex;

    // TODO: Refactor to avoid shared state.
    static INFERRED_NORMALIZED_TITLE: Mutex<Option<String>> = Mutex::new(None);

    #[cfg_attr(test, derive(Debug, PartialEq, Eq))]
    pub struct Metadata {
        pub title: String,
        pub base: Option<StrictPath>,
        pub prefix: Option<StrictPath>,
    }

    pub(super) fn infer_with(mut get_env: impl FnMut(&str) -> Option<String>) -> Option<WrapGameInfo> {
        let title = if let Some(title) = get_env("GAME_NAME") {
            log::debug!("Found Lutris environment variable: GAME_NAME={}", title);
            title
        } else {
            let title = get_env("game_name")?;
            log::debug!("Found Lutris environment variable: game_name={}", title);
            title
        };

        let result = WrapGameInfo {
            name: Some(title),
            ..Default::default()
        };

        Some(result)
    }

    pub fn infer() -> Option<WrapGameInfo> {
        infer_with(|var| std::env::var(var).ok())
    }

    pub fn save_normalized_title(title: String) {
        let Ok(mut guard) = INFERRED_NORMALIZED_TITLE.lock() else {
            return;
        };
        *guard = Some(title.clone());
    }

    pub(super) fn infer_metadata_with(
        title: Option<String>,
        mut get_env: impl FnMut(&str) -> Option<String>,
    ) -> Option<Metadata> {
        let title = title?;

        let base = get_env("GAME_DIRECTORY");
        let prefix = get_env("WINEPREFIX");

        log::debug!(
            "Found Lutris environment variables for inferred game '{}': GAME_DIRECTORY={:?}, WINEPREFIX={:?}",
            title,
            base,
            prefix
        );

        Some(Metadata {
            title,
            base: base.map(StrictPath::new),
            prefix: prefix.map(StrictPath::new),
        })
    }

    pub fn infer_metadata() -> Option<Metadata> {
        let guard = INFERRED_NORMALIZED_TITLE.lock().ok()?;
        let title = (*guard).as_ref()?.clone();

        infer_metadata_with(Some(title), |var| std::env::var(var).ok())
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::path::StrictPath;

    #[test]
    fn wrap_game_info_is_empty() {
        assert!(WrapGameInfo::default().is_empty());
        assert!(
            !WrapGameInfo {
                name: Some("Game".to_string()),
                ..Default::default()
            }
            .is_empty()
        );
        assert!(
            !WrapGameInfo {
                steam_id: Some(42),
                ..Default::default()
            }
            .is_empty()
        );
        assert!(
            !WrapGameInfo {
                gog_id: Some(99),
                ..Default::default()
            }
            .is_empty()
        );
    }

    #[test]
    fn infer_game_from_steam_handles_precedence_and_invalid_values() {
        // SteamAppId takes precedence over STEAMAPPID.
        assert_eq!(
            Some(WrapGameInfo {
                steam_id: Some(123),
                ..Default::default()
            }),
            infer_game_from_steam_with(|var| match var {
                "SteamAppId" => Some("123".to_string()),
                "STEAMAPPID" => Some("456".to_string()),
                _ => None,
            }),
        );

        // Falls through to STEAMAPPID when SteamAppId is non-numeric.
        assert_eq!(
            Some(WrapGameInfo {
                steam_id: Some(456),
                ..Default::default()
            }),
            infer_game_from_steam_with(|var| match var {
                "SteamAppId" => Some("not-a-number".to_string()),
                "STEAMAPPID" => Some("456".to_string()),
                _ => None,
            }),
        );

        // Uses STEAMAPPID when SteamAppId is absent.
        assert_eq!(
            Some(WrapGameInfo {
                steam_id: Some(789),
                ..Default::default()
            }),
            infer_game_from_steam_with(|var| match var {
                "STEAMAPPID" => Some("789".to_string()),
                _ => None,
            }),
        );

        // Returns None when both are invalid or absent.
        assert_eq!(
            None,
            infer_game_from_steam_with(|var| match var {
                "SteamAppId" => Some("abc".to_string()),
                "STEAMAPPID" => Some("-1".to_string()),
                _ => None,
            }),
        );
        assert_eq!(None, infer_game_from_steam_with(|_| None));
    }

    #[test]
    fn lutris_infer_handles_precedence_and_absence() {
        // GAME_NAME takes precedence over game_name.
        assert_eq!(
            Some(WrapGameInfo {
                name: Some("Upper Game".to_string()),
                ..Default::default()
            }),
            lutris::infer_with(|var| match var {
                "GAME_NAME" => Some("Upper Game".to_string()),
                "game_name" => Some("Lower Game".to_string()),
                _ => None,
            }),
        );

        // Falls back to game_name when GAME_NAME is absent.
        assert_eq!(
            Some(WrapGameInfo {
                name: Some("Lower Game".to_string()),
                ..Default::default()
            }),
            lutris::infer_with(|var| match var {
                "game_name" => Some("Lower Game".to_string()),
                _ => None,
            }),
        );

        // Returns None when both are absent.
        assert_eq!(None, lutris::infer_with(|_| None));
    }

    #[test]
    fn lutris_infer_metadata_handles_title_and_optional_env_vars() {
        // Missing title returns None even when env vars are set.
        assert_eq!(
            None,
            lutris::infer_metadata_with(None, |var| match var {
                "GAME_DIRECTORY" => Some("/games/foo".to_string()),
                "WINEPREFIX" => Some("/prefixes/foo".to_string()),
                _ => None,
            }),
        );

        // Populates both base and prefix when set.
        assert_eq!(
            Some(lutris::Metadata {
                title: "My Game".to_string(),
                base: Some(StrictPath::new("/games/foo")),
                prefix: Some(StrictPath::new("/prefixes/foo")),
            }),
            lutris::infer_metadata_with(Some("My Game".to_string()), |var| match var {
                "GAME_DIRECTORY" => Some("/games/foo".to_string()),
                "WINEPREFIX" => Some("/prefixes/foo".to_string()),
                _ => None,
            }),
        );

        // Handles only one env var or neither set.
        assert_eq!(
            Some(lutris::Metadata {
                title: "My Game".to_string(),
                base: Some(StrictPath::new("/games/foo")),
                prefix: None,
            }),
            lutris::infer_metadata_with(Some("My Game".to_string()), |var| match var {
                "GAME_DIRECTORY" => Some("/games/foo".to_string()),
                _ => None,
            }),
        );
        assert_eq!(
            Some(lutris::Metadata {
                title: "My Game".to_string(),
                base: None,
                prefix: None,
            }),
            lutris::infer_metadata_with(Some("My Game".to_string()), |_| None),
        );
    }
}
