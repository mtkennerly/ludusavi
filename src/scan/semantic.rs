use std::collections::HashMap;

use crate::{
    api::{Config, StrictPath},
    resource::{
        config::{Integration, Root},
        manifest::{Manifest, Store},
    },
    scan::{
        Launchers, SteamShortcuts, TitleFinder, detected_game_prefixes,
        layout::{BackupSemantics, SemanticDirKind},
    },
};

pub use self::{convert::KnownFolders, prefix::Prefix};

mod convert;
mod prefix;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Base {
    WinHome,
    WinDocuments,
    WinAppData,
    WinLocalAppData,
    WinLocalAppDataLow,
    WinSavedGames,
    WinPublic,
    WinProgramData,
    WinDir,
    WinDrive(char),
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Path {
    pub base: Base,
    pub tail: String,
}

/// Context for generating Wine ↔ Windows redirects at restore time.
pub struct Wine {
    /// First valid `wine_prefix` from the matching custom game,
    /// or else the first valid prefix detected from a launcher or Steam.
    pub preferred_prefix: Option<Prefix>,
    /// Whether `preferred_prefix` was detected, rather than configured by the user.
    /// A detected prefix does not override the original one while that still exists,
    /// but an explicitly configured prefix always does.
    pub detected: bool,
    /// Current Windows known folders, only populated on Windows.
    pub known_folders: Option<KnownFolders>,
}

impl Wine {
    /// Build a context from the current game's config and system state.
    /// Returns None if redirect_wine is disabled or no usable context exists.
    fn for_game(game_name: &str, config: &Config, detected_prefixes: &[StrictPath]) -> Option<Self> {
        if !config.scan.redirect_wine {
            return None;
        }

        // Find the first valid wine_prefix from matching enabled custom games
        // or else from locally detected prefixes.
        let configured_prefix = config
            .custom_games
            .iter()
            .filter(|cg| !cg.ignore && cg.name == game_name)
            .fold(None, |acc, cg| {
                let next = || {
                    cg.wine_prefix
                        .iter()
                        .filter(|wp| !wp.trim().is_empty())
                        .find_map(|wp| Prefix::validated(&StrictPath::new(StrictPath::normalize_user_input(wp))))
                };
                match cg.integration {
                    Integration::Override => next(),
                    Integration::Extend => acc.or_else(next),
                }
            });
        let detected = configured_prefix.is_none();
        let preferred_prefix = configured_prefix.or_else(|| detected_prefixes.iter().find_map(Prefix::validated));

        // On Windows, populate known_folders so that Wine→Windows restore can
        // convert semantic paths to physical paths.
        let known_folders = KnownFolders::windows();

        // Return context if we have either a usable prefix or known folders.
        if preferred_prefix.is_some() || known_folders.is_some() {
            Some(Self {
                preferred_prefix,
                detected,
                known_folders,
            })
        } else {
            None
        }
    }
}

/// Paths that may be a game's local Wine prefix, found via launchers and Steam.
/// They are not checked here: `Wine::for_game` validates them and uses the first valid one
/// when a game has no custom Wine prefix.
#[derive(Clone, Debug, Default)]
pub struct PrefixCandidates {
    prefixes: HashMap<String, Vec<StrictPath>>,
}

impl PrefixCandidates {
    pub fn new(
        config: &Config,
        manifest: &Manifest,
        roots: &[Root],
        launchers: &Launchers,
        steam_shortcuts: &SteamShortcuts,
        games: &[String],
    ) -> Self {
        let mut prefixes = HashMap::<String, Vec<StrictPath>>::new();

        if !config.scan.redirect_wine {
            return Self { prefixes };
        }

        for game in games {
            let detected =
                detected_game_prefixes(game, manifest.0.get(game), roots, launchers, steam_shortcuts.get(game));
            if !detected.is_empty() {
                prefixes.insert(game.clone(), detected);
            }
        }

        Self { prefixes }
    }

    pub fn scan(config: &Config, manifest: &Manifest, title_finder: &TitleFinder, games: &[String]) -> Self {
        if !config.scan.redirect_wine || games.is_empty() {
            return Self::default();
        }

        let roots = config.expanded_roots();
        let launchers = Launchers::scan_prefixes(&roots, title_finder, None);
        let steam_shortcuts = if roots.iter().any(|root| root.store() == Store::Steam) {
            SteamShortcuts::scan(title_finder)
        } else {
            SteamShortcuts::default()
        };
        Self::new(config, manifest, &roots, &launchers, &steam_shortcuts, games)
    }

    pub fn for_game(&self, game_name: &str, config: &Config) -> Option<Wine> {
        let detected = self.prefixes.get(game_name).map(Vec::as_slice).unwrap_or_default();
        Wine::for_game(game_name, config, detected)
    }
}

/// Return the most specific recorded Wine prefix containing `stored_path`
/// along with the remaining tail component count, if any.
fn matching_wine_prefix<'a>(stored_path: &StrictPath, semantics: &'a BackupSemantics) -> Option<(&'a str, usize)> {
    semantics
        .directories
        .iter()
        .filter_map(|(dir, semantics)| {
            if semantics.kind != SemanticDirKind::Wine {
                return None;
            }
            let tail = stored_path.case_insensitive_tail_for(&StrictPath::new(dir.clone()))?;
            Some((dir.as_str(), tail.len()))
        })
        .min_by_key(|(_, tail_len)| *tail_len)
}

/// Whether `stored_path` belongs to a Proton `pfx` (or nested Wine) prefix rather than
/// a plain parent Wine prefix, used to break ties when two backed-up files collide on restore.
pub fn is_proton_prefix_path(stored_path: &StrictPath, semantics: &[&BackupSemantics]) -> bool {
    let best_match = semantics
        .iter()
        .filter_map(|sem| matching_wine_prefix(stored_path, sem).map(|(prefix, tail_len)| (prefix, tail_len, *sem)))
        .min_by_key(|(_, tail_len, _)| *tail_len);

    if let Some((prefix, _, sem)) = best_match {
        let prefix_sp = StrictPath::new(prefix);
        if prefix_sp
            .leaf_lexical()
            .is_some_and(|leaf| leaf.eq_ignore_ascii_case("pfx"))
        {
            return true;
        }
        return sem.directories.iter().any(|(other, other_sem)| {
            other_sem.kind == SemanticDirKind::Wine
                && other.as_str() != prefix
                && prefix_sp
                    .case_insensitive_tail_for(&StrictPath::new(other.clone()))
                    .is_some()
        });
    }

    // Fallback for backups without recorded semantics (e.g., older backups or user redirects).
    stored_path.render().to_ascii_lowercase().contains("/pfx/drive_c/")
}

/// Generate a redirect for restoring a file from a backup with Wine semantics.
///
/// Linux/Wine backup → Windows restore: convert Wine path to Windows known-folder path.
/// Windows backup → Linux/Wine restore: convert Windows path to Wine prefix path.
pub fn generate_restore_redirect(
    stored_path: &StrictPath,
    semantics: &BackupSemantics,
    context: &Wine,
) -> Option<StrictPath> {
    let stored_raw = stored_path.raw();

    if let Some((prefix_path, _)) = matching_wine_prefix(stored_path, semantics) {
        // Linux/Wine backup → Windows restore: preferred_prefix is None, known_folders is Some.
        if let Some(kf) = &context.known_folders
            && context.preferred_prefix.is_none()
        {
            let prefix_sp = StrictPath::new(prefix_path);
            let wine_user = prefix::detect_wine_user_from_raw_path(stored_raw, prefix_path);
            let semantic = convert::wine_physical_to_semantic(stored_path, &prefix_sp, wine_user.as_deref())?;
            return materialize_to_windows(&semantic, kf);
        }

        // Wine backup → Wine restore (same or different prefix):
        // Use semantic conversion to handle username changes correctly.
        if let Some(prefix) = &context.preferred_prefix {
            let prefix_sp = StrictPath::new(prefix_path);
            let wine_user = prefix::detect_wine_user_from_raw_path(stored_raw, prefix_path);
            // If the original prefix still exists (along with the stored user folder, if any),
            // stay in it unless the user explicitly configured a different prefix for this game.
            let target_prefix = if context.detected {
                if Prefix::has_valid_layout_for_user(&prefix_sp, wine_user.as_deref()) {
                    return None;
                }
                if let Some(existing) = Prefix::validated(&prefix_sp) {
                    existing
                } else {
                    prefix.clone()
                }
            } else {
                prefix.clone()
            };
            if let Some(target) = convert::wine_physical_to_semantic(stored_path, &prefix_sp, wine_user.as_deref())
                .and_then(|s| materialize_to_wine(&s, &target_prefix))
                && target.render() != stored_path.render()
            {
                return Some(target);
            }
        }
    }

    // Windows backup → Linux/Wine restore: detect Windows special folders heuristically.
    // This handles the case where the stored path is a Windows path (e.g., C:/Users/...)
    // and we're restoring into a Wine prefix.
    if let Some(prefix) = &context.preferred_prefix
        && let Some(semantic) = convert::windows_physical_to_semantic(stored_path, &KnownFolders::default())
        && let Some(target) = materialize_to_wine(&semantic, prefix)
    {
        return Some(target);
    }

    None
}

/// Materialize a semantic path to a Windows physical path using known folders.
fn materialize_to_windows(semantic: &Path, known_folders: &KnownFolders) -> Option<StrictPath> {
    if semantic.tail.contains('\\') {
        return None;
    }
    let base_path = match &semantic.base {
        Base::WinHome => known_folders.user_profile.as_deref()?,
        Base::WinDocuments => known_folders.documents.as_deref()?,
        Base::WinAppData => known_folders.app_data.as_deref()?,
        Base::WinLocalAppData => known_folders.local_app_data.as_deref()?,
        Base::WinLocalAppDataLow => known_folders.local_low_app_data.as_deref()?,
        Base::WinSavedGames => known_folders.saved_games.as_deref()?,
        Base::WinPublic => known_folders.public.as_deref()?,
        Base::WinProgramData => known_folders.program_data.as_deref()?,
        Base::WinDir => known_folders.windows.as_deref()?,
        Base::WinDrive(_) => return None,
    };

    let path = format!("{}/{}", base_path.trim_end_matches('/'), semantic.tail);
    Some(StrictPath::new(path))
}

/// Materialize a semantic path into a Wine prefix path.
/// Maps semantic bases to their Wine directory equivalents under `drive_c/`.
fn materialize_to_wine(semantic: &Path, prefix: &Prefix) -> Option<StrictPath> {
    let base_path = match &semantic.base {
        Base::WinDocuments => format!("drive_c/users/{}/Documents", prefix.wine_user),
        Base::WinAppData => format!("drive_c/users/{}/AppData/Roaming", prefix.wine_user),
        Base::WinLocalAppData => format!("drive_c/users/{}/AppData/Local", prefix.wine_user),
        Base::WinLocalAppDataLow => format!("drive_c/users/{}/AppData/LocalLow", prefix.wine_user),
        Base::WinSavedGames => format!("drive_c/users/{}/Saved Games", prefix.wine_user),
        Base::WinPublic => "drive_c/users/Public".to_string(),
        Base::WinProgramData => "drive_c/ProgramData".to_string(),
        Base::WinDir => "drive_c/windows".to_string(),
        Base::WinHome => format!("drive_c/users/{}", prefix.wine_user),
        Base::WinDrive(c) => {
            let drive = prefix.path.joined(format!("drive_{c}"));
            if *c != 'c' && !drive.is_dir() {
                return None;
            }
            format!("drive_{}", c)
        }
    };

    let tail = match (&semantic.base, semantic.tail.split_once('/')) {
        (Base::WinDrive('c'), Some((first, rest))) if first.eq_ignore_ascii_case("users") => {
            format!("users/{rest}")
        }
        _ => semantic.tail.clone(),
    };

    let path = format!("{}/{}/{}", prefix.path.raw().trim_end_matches('/'), base_path, tail);
    Some(StrictPath::new(path))
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    fn make_prefix(path: &std::path::Path, user: &str) {
        std::fs::create_dir_all(path.join("drive_c/users").join(user)).unwrap();
        std::fs::File::create(path.join("system.reg")).unwrap();
    }

    fn config() -> Config {
        let mut config = Config::default();
        config.scan.redirect_wine = true;
        config
    }

    fn env(game: &str, prefix: &StrictPath) -> PrefixCandidates {
        PrefixCandidates {
            prefixes: HashMap::from([(game.to_string(), vec![prefix.joined("pfx"), prefix.clone()])]),
        }
    }

    #[test]
    fn detected_prefix_prefers_pfx() {
        let tmp = tempfile::tempdir().unwrap();
        make_prefix(tmp.path(), "deck");
        make_prefix(&tmp.path().join("pfx"), "steamuser");
        let prefix = StrictPath::from(tmp.path());

        let wine = env("game", &prefix).for_game("game", &config()).unwrap();
        let preferred = wine.preferred_prefix.unwrap();
        assert_eq!(prefix.joined("pfx"), preferred.path);
        assert_eq!("steamuser", preferred.wine_user);

        assert!(env("game", &prefix).for_game("game", &Config::default()).is_none());
        // On Windows, the context still exists for its known folders, but without a prefix.
        let other = env("game", &prefix).for_game("other", &config());
        assert!(other.is_none_or(|x| x.preferred_prefix.is_none()));
    }

    #[test]
    fn restores_windows_path_into_detected_prefix() {
        let tmp = tempfile::tempdir().unwrap();
        make_prefix(&tmp.path().join("pfx"), "steamuser");
        let prefix = StrictPath::from(tmp.path());
        let wine = env("game", &prefix).for_game("game", &config()).unwrap();

        assert_eq!(
            Some(StrictPath::new(format!(
                "{}/drive_c/users/steamuser/AppData/Roaming/game/save.dat",
                prefix.joined("pfx").raw()
            ))),
            generate_restore_redirect(
                &StrictPath::new("C:/Users/Alice/AppData/Roaming/game/save.dat"),
                &BackupSemantics::default(),
                &wine,
            )
        );
        assert_eq!(
            Some(StrictPath::new(format!(
                "{}/drive_c/users/Public/Documents/game/save.dat",
                prefix.joined("pfx").raw()
            ))),
            generate_restore_redirect(
                &StrictPath::new("C:/Users/Public/Documents/game/save.dat"),
                &BackupSemantics::default(),
                &wine,
            )
        );
        assert_eq!(
            Some(StrictPath::new(format!(
                "{}/drive_c/users/Default/AppData/Roaming/game/save.dat",
                prefix.joined("pfx").raw()
            ))),
            generate_restore_redirect(
                &StrictPath::new("C:/Users/Default/AppData/Roaming/game/save.dat"),
                &BackupSemantics::default(),
                &wine,
            )
        );
        assert_eq!(
            Some(StrictPath::new(format!(
                "{}/drive_c/windows/game.ini",
                prefix.joined("pfx").raw()
            ))),
            generate_restore_redirect(
                &StrictPath::new("C:/Windows/game.ini"),
                &BackupSemantics::default(),
                &wine,
            )
        );
    }

    #[test]
    fn keeps_original_path_when_original_prefix_exists() {
        let tmp = tempfile::tempdir().unwrap();
        make_prefix(tmp.path(), "deck");
        make_prefix(&tmp.path().join("pfx"), "steamuser");
        let prefix = StrictPath::from(tmp.path());
        let wine = env("game", &prefix).for_game("game", &config()).unwrap();

        let semantics = BackupSemantics {
            directories: [(
                prefix.render(),
                crate::scan::layout::DirectorySemantics {
                    kind: SemanticDirKind::Wine,
                },
            )]
            .into(),
        };
        assert_eq!(
            None,
            generate_restore_redirect(
                &StrictPath::new(format!(
                    "{}/drive_c/users/deck/AppData/Roaming/game/save.dat",
                    prefix.render()
                )),
                &semantics,
                &wine,
            )
        );

        // Even when the original prefix also contains `steamuser` (so `Prefix::validated` picks `steamuser`),
        // a backup from an existing `deck` user folder stays in `deck`.
        std::fs::create_dir_all(tmp.path().join("drive_c/users/steamuser")).unwrap();
        assert_eq!(
            None,
            generate_restore_redirect(
                &StrictPath::new(format!(
                    "{}/drive_c/users/deck/AppData/Roaming/game/save.dat",
                    prefix.render()
                )),
                &semantics,
                &wine,
            )
        );
    }

    #[test]
    fn remaps_username_when_original_prefix_exists_with_different_user() {
        let tmp = tempfile::tempdir().unwrap();
        make_prefix(tmp.path(), "newuser");
        make_prefix(&tmp.path().join("pfx"), "steamuser");
        let prefix = StrictPath::from(tmp.path());
        let wine = env("game", &prefix).for_game("game", &config()).unwrap();

        let semantics = BackupSemantics {
            directories: [(
                prefix.render(),
                crate::scan::layout::DirectorySemantics {
                    kind: SemanticDirKind::Wine,
                },
            )]
            .into(),
        };
        assert_eq!(
            Some(StrictPath::new(format!(
                "{}/drive_c/users/newuser/AppData/Roaming/game/save.dat",
                prefix.render()
            ))),
            generate_restore_redirect(
                &StrictPath::new(format!(
                    "{}/drive_c/users/olduser/AppData/Roaming/game/save.dat",
                    prefix.render()
                )),
                &semantics,
                &wine,
            )
        );
    }

    #[test]
    fn preserves_public_and_program_data_paths_on_wine_restore() {
        let tmp = tempfile::tempdir().unwrap();
        make_prefix(tmp.path(), "deck");
        let prefix = StrictPath::from(tmp.path());
        let wine = env("game", &prefix).for_game("game", &config()).unwrap();

        let existing_semantics = BackupSemantics {
            directories: [(
                prefix.render(),
                crate::scan::layout::DirectorySemantics {
                    kind: SemanticDirKind::Wine,
                },
            )]
            .into(),
        };
        assert_eq!(
            None,
            generate_restore_redirect(
                &StrictPath::new(format!(
                    "{}/drive_c/users/Public/Documents/game/save.dat",
                    prefix.render()
                )),
                &existing_semantics,
                &wine,
            )
        );

        let remote_prefix = "/home/other/prefix";
        let remote_semantics = BackupSemantics {
            directories: [(
                remote_prefix.to_string(),
                crate::scan::layout::DirectorySemantics {
                    kind: SemanticDirKind::Wine,
                },
            )]
            .into(),
        };
        assert_eq!(
            Some(StrictPath::new(format!(
                "{}/drive_c/users/Public/Documents/game/save.dat",
                prefix.raw()
            ))),
            generate_restore_redirect(
                &StrictPath::new(format!("{remote_prefix}/drive_c/users/Public/Documents/game/save.dat")),
                &remote_semantics,
                &wine,
            )
        );
        assert_eq!(
            Some(StrictPath::new(format!(
                "{}/drive_c/ProgramData/game/save.dat",
                prefix.raw()
            ))),
            generate_restore_redirect(
                &StrictPath::new(format!("{remote_prefix}/drive_c/ProgramData/game/save.dat")),
                &remote_semantics,
                &wine,
            )
        );

        let windows_ctx = Wine {
            preferred_prefix: None,
            detected: true,
            known_folders: Some(KnownFolders {
                public: Some("C:/Users/Public".to_string()),
                program_data: Some("C:/ProgramData".to_string()),
                ..Default::default()
            }),
        };
        assert_eq!(
            Some(StrictPath::new("C:/Users/Public/Documents/game/save.dat")),
            generate_restore_redirect(
                &StrictPath::new(format!("{remote_prefix}/drive_c/users/Public/Documents/game/save.dat")),
                &remote_semantics,
                &windows_ctx,
            )
        );
        assert_eq!(
            Some(StrictPath::new("C:/ProgramData/game/save.dat")),
            generate_restore_redirect(
                &StrictPath::new(format!("{remote_prefix}/drive_c/ProgramData/game/save.dat")),
                &remote_semantics,
                &windows_ctx,
            )
        );
    }

    #[test]
    fn configured_prefix_overrides_original_prefix() {
        let original = tempfile::tempdir().unwrap();
        make_prefix(original.path(), "deck");
        let original = StrictPath::from(original.path());
        let configured = tempfile::tempdir().unwrap();
        make_prefix(configured.path(), "steamuser");
        let configured = StrictPath::from(configured.path());

        let mut config = config();
        config.custom_games.push(crate::resource::config::CustomGame {
            name: "game".to_string(),
            wine_prefix: vec![configured.render()],
            ..Default::default()
        });
        let wine = PrefixCandidates::default().for_game("game", &config).unwrap();
        assert!(!wine.detected);

        let semantics = BackupSemantics {
            directories: [(
                original.render(),
                crate::scan::layout::DirectorySemantics {
                    kind: SemanticDirKind::Wine,
                },
            )]
            .into(),
        };
        assert_eq!(
            Some(StrictPath::new(format!(
                "{}/drive_c/users/steamuser/AppData/Roaming/game/save.dat",
                configured.render()
            ))),
            generate_restore_redirect(
                &StrictPath::new(format!(
                    "{}/drive_c/users/deck/AppData/Roaming/game/save.dat",
                    original.render()
                )),
                &semantics,
                &wine,
            )
        );
    }

    #[test]
    fn restores_into_local_steam_shortcut_prefix() {
        use crate::{resource::manifest::Store, scan::steam::SteamShortcut};

        let tmp = tempfile::tempdir().unwrap();
        make_prefix(&tmp.path().join("steamapps/compatdata/4000000001/pfx"), "steamuser");
        let steam = StrictPath::from(tmp.path());
        let prefix_candidates = PrefixCandidates::new(
            &config(),
            &Manifest::default(),
            &[Root::new(steam.clone(), Store::Steam)],
            &Launchers::default(),
            &SteamShortcuts::with(
                "game",
                SteamShortcut {
                    id: 4000000001,
                    start_dir: None,
                    exe: None,
                },
            ),
            &["game".to_string()],
        );
        let wine = prefix_candidates.for_game("game", &config()).unwrap();

        // Backed up on another machine, where the shortcut had a different ID.
        let source = "/home/deck/.local/share/Steam/steamapps/compatdata/4000000002/pfx";
        let semantics = BackupSemantics {
            directories: [(
                source.to_string(),
                crate::scan::layout::DirectorySemantics {
                    kind: SemanticDirKind::Wine,
                },
            )]
            .into(),
        };
        assert_eq!(
            Some(
                steam.joined(
                    "steamapps/compatdata/4000000001/pfx/drive_c/users/steamuser/AppData/Roaming/game/save.dat"
                )
            ),
            generate_restore_redirect(
                &StrictPath::new(format!(
                    "{source}/drive_c/users/steamuser/AppData/Roaming/game/save.dat"
                )),
                &semantics,
                &wine,
            )
        );
    }

    #[test]
    fn is_proton_prefix_path_prefers_pfx_and_nested_wine_prefixes() {
        let semantics = BackupSemantics {
            directories: [
                (
                    "/home/deck/prefix".to_string(),
                    crate::scan::layout::DirectorySemantics {
                        kind: SemanticDirKind::Wine,
                    },
                ),
                (
                    "/home/deck/prefix/pfx".to_string(),
                    crate::scan::layout::DirectorySemantics {
                        kind: SemanticDirKind::Wine,
                    },
                ),
            ]
            .into(),
        };

        assert!(!is_proton_prefix_path(
            &StrictPath::new("/home/deck/prefix/drive_c/users/deck/save.dat"),
            &[&semantics],
        ));
        assert!(is_proton_prefix_path(
            &StrictPath::new("/home/deck/prefix/pfx/drive_c/users/steamuser/save.dat"),
            &[&semantics],
        ));
        assert!(is_proton_prefix_path(
            &StrictPath::new("/home/deck/prefix/pfx/drive_d/game/save.dat"),
            &[&semantics],
        ));

        // Fallback when no Wine semantics are recorded.
        let empty = BackupSemantics::default();
        assert!(is_proton_prefix_path(
            &StrictPath::new("/home/deck/prefix/pfx/drive_c/users/steamuser/save.dat"),
            &[&empty],
        ));
        assert!(!is_proton_prefix_path(
            &StrictPath::new("/home/deck/prefix/drive_c/users/deck/save.dat"),
            &[&empty],
        ));
    }

    #[test]
    fn disabled_custom_game_does_not_override_detected_prefix() {
        let detected_dir = tempfile::tempdir().unwrap();
        make_prefix(&detected_dir.path().join("pfx"), "steamuser");
        let detected = StrictPath::from(detected_dir.path());

        let configured_dir = tempfile::tempdir().unwrap();
        make_prefix(configured_dir.path(), "customuser");
        let configured = StrictPath::from(configured_dir.path());

        let mut config = config();
        config.custom_games.push(crate::resource::config::CustomGame {
            name: "game".to_string(),
            ignore: true,
            wine_prefix: vec![configured.render()],
            ..Default::default()
        });

        let wine = env("game", &detected).for_game("game", &config).unwrap();
        assert!(wine.detected);
        assert_eq!(detected.joined("pfx"), wine.preferred_prefix.unwrap().path);
    }

    #[test]
    fn multiple_custom_game_entries_respect_integration_order() {
        let first_dir = tempfile::tempdir().unwrap();
        make_prefix(first_dir.path(), "user1");
        let first = StrictPath::from(first_dir.path());

        let second_dir = tempfile::tempdir().unwrap();
        make_prefix(second_dir.path(), "user2");
        let second = StrictPath::from(second_dir.path());

        // Extend keeps earlier prefixes first and falls back to later ones.
        let mut extend_config = config();
        extend_config.custom_games = vec![
            crate::resource::config::CustomGame {
                name: "game".to_string(),
                integration: Integration::Extend,
                wine_prefix: vec!["/nonexistent/prefix".to_string()],
                ..Default::default()
            },
            crate::resource::config::CustomGame {
                name: "game".to_string(),
                integration: Integration::Extend,
                wine_prefix: vec![second.render()],
                ..Default::default()
            },
        ];
        let wine = PrefixCandidates::default().for_game("game", &extend_config).unwrap();
        assert!(!wine.detected);
        assert_eq!(second.render(), wine.preferred_prefix.unwrap().path.render());

        // Override replaces prefixes from earlier entries.
        let mut override_config = config();
        override_config.custom_games = vec![
            crate::resource::config::CustomGame {
                name: "game".to_string(),
                integration: Integration::Extend,
                wine_prefix: vec![first.render()],
                ..Default::default()
            },
            crate::resource::config::CustomGame {
                name: "game".to_string(),
                integration: Integration::Override,
                wine_prefix: vec![second.render()],
                ..Default::default()
            },
        ];
        let wine = PrefixCandidates::default().for_game("game", &override_config).unwrap();
        assert!(!wine.detected);
        assert_eq!(second.render(), wine.preferred_prefix.unwrap().path.render());
    }

    #[test]
    fn detected_prefixes_follow_configured_root_order() {
        use crate::resource::{
            config::root,
            manifest::{Game, SteamMetadata},
        };

        let tmp = tempfile::tempdir().unwrap();
        let steam_root_dir = tmp.path().join("steam");
        let steam_pfx = steam_root_dir.join("steamapps/compatdata/12345/pfx");
        make_prefix(&steam_pfx, "steamuser");

        let faugus_root_dir = tmp.path().join("faugus");
        let faugus_pfx = tmp.path().join("faugus-prefix");
        make_prefix(&faugus_pfx, "faugususer");
        std::fs::create_dir_all(&faugus_root_dir).unwrap();
        std::fs::write(
            faugus_root_dir.join("games.json"),
            serde_json::json!([{
                "gameid": "game",
                "title": "game",
                "path": "/games/game/game.exe",
                "prefix": faugus_pfx.to_string_lossy(),
            }])
            .to_string(),
        )
        .unwrap();

        let steam_root = Root::Steam(root::Steam {
            path: StrictPath::from(steam_root_dir.as_path()),
        });
        let faugus_root = Root::Faugus(root::Faugus {
            path: StrictPath::from(faugus_root_dir.as_path()),
        });

        let mut manifest = Manifest::default();
        manifest.0.insert(
            "game".to_string(),
            Game {
                steam: SteamMetadata { id: Some(12345) },
                ..Default::default()
            },
        );
        let cfg = config();
        let title_finder = TitleFinder::new(&cfg, &manifest, Default::default());
        let games = vec!["game".to_string()];

        // Steam listed first -> Steam prefix wins.
        let roots = vec![steam_root.clone(), faugus_root.clone()];
        let launchers = Launchers::scan(&roots, &manifest, &games, &title_finder, None);
        let candidates = PrefixCandidates::new(&cfg, &manifest, &roots, &launchers, &SteamShortcuts::default(), &games);
        let preferred = candidates.for_game("game", &cfg).unwrap().preferred_prefix.unwrap();
        assert_eq!(StrictPath::from(steam_pfx.as_path()).render(), preferred.path.render());

        // Faugus listed first -> Faugus prefix wins.
        let roots = vec![faugus_root, steam_root];
        let launchers = Launchers::scan(&roots, &manifest, &games, &title_finder, None);
        let candidates = PrefixCandidates::new(&cfg, &manifest, &roots, &launchers, &SteamShortcuts::default(), &games);
        let preferred = candidates.for_game("game", &cfg).unwrap().preferred_prefix.unwrap();
        assert_eq!(StrictPath::from(faugus_pfx.as_path()).render(), preferred.path.render());
    }

    #[test]
    fn prefix_candidates_scan_detects_prefixes_and_handles_missing_manifest_titles() {
        use std::collections::BTreeSet;

        use crate::resource::{
            config::root,
            manifest::{Game, SteamMetadata},
        };

        let tmp = tempfile::tempdir().unwrap();
        let steam_root_dir = tmp.path().join("steam");
        let steam_pfx = steam_root_dir.join("steamapps/compatdata/12345/pfx");
        make_prefix(&steam_pfx, "steamuser");

        let faugus_root_dir = tmp.path().join("faugus");
        let faugus_pfx = tmp.path().join("faugus-prefix");
        make_prefix(&faugus_pfx, "faugususer");
        std::fs::create_dir_all(&faugus_root_dir).unwrap();
        std::fs::write(
            faugus_root_dir.join("games.json"),
            serde_json::json!([{
                "gameid": "old-name",
                "title": "Old Name",
                "path": "/games/old-name/game.exe",
                "prefix": faugus_pfx.to_string_lossy(),
            }])
            .to_string(),
        )
        .unwrap();

        let other_root_dir = tmp.path().join("other");
        std::fs::create_dir_all(other_root_dir.join("Old Name")).unwrap();

        let mut cfg = config();
        cfg.roots = vec![
            Root::Other(root::Other {
                path: StrictPath::from(other_root_dir.as_path()),
            }),
            Root::Steam(root::Steam {
                path: StrictPath::from(steam_root_dir.as_path()),
            }),
            Root::Faugus(root::Faugus {
                path: StrictPath::from(faugus_root_dir.as_path()),
            }),
        ];

        let mut manifest = Manifest::default();
        manifest.0.insert(
            "Steam Game".to_string(),
            Game {
                steam: SteamMetadata { id: Some(12345) },
                ..Default::default()
            },
        );

        let games = vec!["Steam Game".to_string(), "Old Name".to_string()];
        let restorables: BTreeSet<String> = games.iter().cloned().collect();
        let title_finder = TitleFinder::new(&cfg, &manifest, restorables);

        let candidates = PrefixCandidates::scan(&cfg, &manifest, &title_finder, &games);
        let steam_preferred = candidates
            .for_game("Steam Game", &cfg)
            .unwrap()
            .preferred_prefix
            .unwrap();
        assert_eq!(
            StrictPath::from(steam_pfx.as_path()).render(),
            steam_preferred.path.render()
        );

        let faugus_preferred = candidates.for_game("Old Name", &cfg).unwrap().preferred_prefix.unwrap();
        assert_eq!(
            StrictPath::from(faugus_pfx.as_path()).render(),
            faugus_preferred.path.render()
        );

        assert!(
            PrefixCandidates::scan(&cfg, &manifest, &title_finder, &[])
                .prefixes
                .is_empty()
        );

        cfg.scan.redirect_wine = false;
        assert!(
            PrefixCandidates::scan(&cfg, &manifest, &title_finder, &games)
                .prefixes
                .is_empty()
        );
    }

    #[test]
    fn multiple_prefixes_in_one_launcher_root_are_deterministic() {
        use crate::resource::{config::root, manifest::Game};

        let tmp = tempfile::tempdir().unwrap();
        let faugus_root_dir = tmp.path().join("faugus");
        let pfx_a = tmp.path().join("prefix-a");
        let pfx_b = tmp.path().join("prefix-b");
        make_prefix(&pfx_a, "usera");
        make_prefix(&pfx_b, "userb");
        std::fs::create_dir_all(&faugus_root_dir).unwrap();
        std::fs::write(
            faugus_root_dir.join("games.json"),
            serde_json::json!([
                {
                    "gameid": "game-b",
                    "title": "game",
                    "path": "/games/game/game.exe",
                    "prefix": pfx_b.to_string_lossy(),
                },
                {
                    "gameid": "game-a",
                    "title": "game",
                    "path": "/games/game/game.exe",
                    "prefix": pfx_a.to_string_lossy(),
                }
            ])
            .to_string(),
        )
        .unwrap();

        let roots = vec![Root::Faugus(root::Faugus {
            path: StrictPath::from(faugus_root_dir.as_path()),
        })];
        let mut manifest = Manifest::default();
        manifest.0.insert("game".to_string(), Game::default());
        let cfg = config();
        let title_finder = TitleFinder::new(&cfg, &manifest, Default::default());
        let games = vec!["game".to_string()];

        let launchers = Launchers::scan(&roots, &manifest, &games, &title_finder, None);
        let candidates = PrefixCandidates::new(&cfg, &manifest, &roots, &launchers, &SteamShortcuts::default(), &games);
        let preferred = candidates.for_game("game", &cfg).unwrap().preferred_prefix.unwrap();
        assert_eq!(StrictPath::from(pfx_a.as_path()).render(), preferred.path.render());
    }

    #[test]
    fn materialize_to_windows_handles_win_drive_and_missing_known_folders() {
        let full_kf = KnownFolders {
            saved_games: Some("C:/Users/Alice/Saved Games".to_string()),
            documents: Some("C:/Users/Alice/Documents/".to_string()),
            local_app_data: Some("C:/Users/Alice/AppData/Local".to_string()),
            local_low_app_data: Some("C:/Users/Alice/AppData/LocalLow".to_string()),
            app_data: Some("C:/Users/Alice/AppData/Roaming".to_string()),
            public: Some("C:/Users/Public".to_string()),
            program_data: Some("C:/ProgramData".to_string()),
            windows: Some("C:/Windows".to_string()),
            user_profile: Some("C:/Users/Alice".to_string()),
        };

        // WinDrive(_) cannot be materialized to a Windows known folder.
        assert_eq!(
            None,
            materialize_to_windows(
                &Path {
                    base: Base::WinDrive('c'),
                    tail: "Games/save.dat".to_string(),
                },
                &full_kf,
            ),
        );
        assert_eq!(
            None,
            materialize_to_windows(
                &Path {
                    base: Base::WinDrive('d'),
                    tail: "Games/save.dat".to_string(),
                },
                &full_kf,
            ),
        );

        // Trailing slash on known folder path is trimmed cleanly.
        assert_eq!(
            Some(StrictPath::new("C:/Users/Alice/Documents/Game/save.dat")),
            materialize_to_windows(
                &Path {
                    base: Base::WinDocuments,
                    tail: "Game/save.dat".to_string(),
                },
                &full_kf,
            ),
        );

        // Missing known folders return None for every known-folder base.
        let empty_kf = KnownFolders::default();
        for base in [
            Base::WinHome,
            Base::WinDocuments,
            Base::WinAppData,
            Base::WinLocalAppData,
            Base::WinLocalAppDataLow,
            Base::WinSavedGames,
            Base::WinPublic,
            Base::WinProgramData,
            Base::WinDir,
        ] {
            assert_eq!(
                None,
                materialize_to_windows(
                    &Path {
                        base,
                        tail: "Game/save.dat".to_string(),
                    },
                    &empty_kf,
                ),
            );
        }
    }

    #[test]
    fn override_custom_game_with_empty_or_invalid_prefix_falls_back_to_detected() {
        let first_dir = tempfile::tempdir().unwrap();
        make_prefix(first_dir.path(), "user1");
        let first = StrictPath::from(first_dir.path());

        let detected_dir = tempfile::tempdir().unwrap();
        make_prefix(&detected_dir.path().join("pfx"), "steamuser");
        let detected = StrictPath::from(detected_dir.path());

        for override_prefixes in [vec![], vec!["   ".to_string()], vec!["/nonexistent/prefix".to_string()]] {
            let mut cfg = config();
            cfg.custom_games = vec![
                crate::resource::config::CustomGame {
                    name: "game".to_string(),
                    integration: Integration::Extend,
                    wine_prefix: vec![first.render()],
                    ..Default::default()
                },
                crate::resource::config::CustomGame {
                    name: "game".to_string(),
                    integration: Integration::Override,
                    wine_prefix: override_prefixes,
                    ..Default::default()
                },
            ];

            let wine = Wine::for_game("game", &cfg, &[detected.joined("pfx"), detected.clone()]).unwrap();
            assert!(wine.detected);
            assert_eq!(detected.joined("pfx"), wine.preferred_prefix.unwrap().path);
        }
    }

    #[test]
    fn is_proton_prefix_path_detects_nested_non_pfx_prefix() {
        let nested_semantics = BackupSemantics {
            directories: [
                (
                    "/home/deck/prefix".to_string(),
                    crate::scan::layout::DirectorySemantics {
                        kind: SemanticDirKind::Wine,
                    },
                ),
                (
                    "/home/deck/prefix/custom_nested".to_string(),
                    crate::scan::layout::DirectorySemantics {
                        kind: SemanticDirKind::Wine,
                    },
                ),
            ]
            .into(),
        };

        assert!(is_proton_prefix_path(
            &StrictPath::new("/home/deck/prefix/custom_nested/drive_c/users/deck/save.dat"),
            &[&nested_semantics],
        ));
        assert!(!is_proton_prefix_path(
            &StrictPath::new("/home/deck/prefix/drive_c/users/deck/save.dat"),
            &[&nested_semantics],
        ));

        // Without an enclosing Wine prefix, a non-pfx directory is not treated as nested.
        let standalone_semantics = BackupSemantics {
            directories: [(
                "/home/deck/prefix/custom_nested".to_string(),
                crate::scan::layout::DirectorySemantics {
                    kind: SemanticDirKind::Wine,
                },
            )]
            .into(),
        };
        assert!(!is_proton_prefix_path(
            &StrictPath::new("/home/deck/prefix/custom_nested/drive_c/users/deck/save.dat"),
            &[&standalone_semantics],
        ));
    }
}
