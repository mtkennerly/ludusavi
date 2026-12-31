pub mod backup;
pub mod change;
pub mod duplicate;
pub mod game_filter;
pub mod launchers;
pub mod layout;
pub mod preview;
pub mod registry;
pub mod saves;
pub mod semantic;
pub mod steam;
pub mod title;

use std::{
    borrow::Cow,
    collections::{BTreeSet, HashMap, HashSet},
    sync::LazyLock,
};

use regex::Regex;

#[allow(unused)]
pub use self::{
    backup::{BackupError, BackupId, BackupInfo, OperationStatus, OperationStepDecision},
    change::{ScanChange, ScanChangeCount},
    duplicate::{DuplicateDetector, Duplication},
    launchers::{LauncherGame, Launchers},
    preview::ScanInfo,
    saves::{ScannedFile, ScannedRegistry, ScannedRegistryValue, ScannedRegistryValues},
    steam::{SteamIndex, SteamShortcut, SteamShortcuts},
    title::{TitleFinder, TitleMatch, TitleQuery, compare_ranked_titles, compare_ranked_titles_ref},
};

use crate::{
    path::{CommonPath, StrictPath},
    prelude::{Error, SKIP, filter_map_walkdir},
    resource::{
        config::{
            BackupFilter, Config, RedirectConfig, RedirectKind, Root, SortKey, ToggledPaths, ToggledRegistry, root,
        },
        manifest::{Game, GameFileEntry, IdSet, Os, Store, Tag},
    },
    scan::layout::{BackupSemantics, DirectorySemantics, LatestBackup, SemanticDirKind},
};

#[cfg(target_os = "windows")]
use crate::scan::registry::RegistryItem;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanKind {
    Backup,
    Restore,
}

impl ScanKind {
    pub fn is_backup(&self) -> bool {
        *self == Self::Backup
    }

    pub fn is_restore(&self) -> bool {
        *self == Self::Restore
    }
}

/// Returns the effective target, if different from the original.
pub fn game_file_target(
    original: &StrictPath,
    redirects: &[RedirectConfig],
    reverse_redirects_on_restore: bool,
    scan_kind: ScanKind,
    semantics: Option<&BackupSemantics>,
    wine_redirect: Option<&semantic::Wine>,
) -> Option<StrictPath> {
    if redirects.is_empty() && wine_redirect.is_none() {
        return None;
    }

    let mut redirected = original.clone();

    // Apply user-configured redirects.
    if !redirects.is_empty() {
        let redirects_iter: &mut dyn Iterator<Item = &RedirectConfig> =
            if scan_kind.is_restore() && reverse_redirects_on_restore {
                &mut redirects.iter().rev()
            } else {
                &mut redirects.iter()
            };

        for redirect in redirects_iter {
            if redirect.source.raw().trim().is_empty() || redirect.target.raw().trim().is_empty() {
                continue;
            }
            let (source, target) = match scan_kind {
                ScanKind::Backup => match redirect.kind {
                    RedirectKind::Backup | RedirectKind::Bidirectional => (&redirect.source, &redirect.target),
                    RedirectKind::Restore => continue,
                },
                ScanKind::Restore => match redirect.kind {
                    RedirectKind::Backup => continue,
                    RedirectKind::Restore => (&redirect.source, &redirect.target),
                    RedirectKind::Bidirectional => (&redirect.target, &redirect.source),
                },
            };
            let candidate = redirected.replace(source, target);
            if candidate.split_drive().is_some() {
                redirected = candidate;
            } else {
                log::warn!(
                    "Ignoring redirect producing relative path: {:?} -> {:?}",
                    redirected,
                    candidate
                );
            }
        }
    }

    // If user-configured redirects already changed the path, done.
    if original != &redirected {
        return Some(redirected);
    }

    // On backup: no redirect needed (store absolute path). Semantics populated elsewhere.
    // On restore: generate redirect from stored path to current system path.
    if scan_kind.is_restore()
        && let Some(ctx) = wine_redirect
        && let Some(result) = semantics.and_then(|sem| semantic::generate_restore_redirect(&redirected, sem, ctx))
        && result.render() != redirected.render()
    {
        return Some(result);
    }

    None
}

fn check_windows_path(path: &str) -> &str {
    match Os::HOST {
        Os::Windows => path,
        _ => SKIP,
    }
}

fn check_nonwindows_path(path: &str) -> &str {
    match Os::HOST {
        Os::Windows => SKIP,
        _ => path,
    }
}

trait CowStrExt<'a> {
    fn replace_if_present(self, needle: &str, value: &str) -> Cow<'a, str>;
    fn replace_with_if_present(self, needle: &str, value: impl FnOnce() -> String) -> Cow<'a, str>;
    fn replace_leading_drive_c(self, replacement: &str) -> Cow<'a, str>;
}

impl<'a> CowStrExt<'a> for Cow<'a, str> {
    fn replace_if_present(self, needle: &str, value: &str) -> Cow<'a, str> {
        if self.contains(needle) {
            Cow::Owned(self.replace(needle, value))
        } else {
            self
        }
    }

    fn replace_with_if_present(self, needle: &str, value: impl FnOnce() -> String) -> Cow<'a, str> {
        if self.contains(needle) {
            Cow::Owned(self.replace(needle, &value()))
        } else {
            self
        }
    }

    fn replace_leading_drive_c(self, replacement: &str) -> Cow<'a, str> {
        if let Some(rest) = self
            .strip_prefix("C:/")
            .or_else(|| self.strip_prefix("c:/"))
            .or_else(|| self.strip_prefix(r"C:\"))
            .or_else(|| self.strip_prefix(r"c:\"))
        {
            Cow::Owned(format!("{replacement}/{rest}"))
        } else if self.eq_ignore_ascii_case("C:") {
            Cow::Owned(replacement.to_string())
        } else {
            self
        }
    }
}

fn push_unique_path(
    paths: &mut Vec<(String, bool)>,
    candidate: Cow<'_, str>,
    case_sensitive: bool,
    allow_placeholders: bool,
) {
    if !allow_placeholders && candidate.contains('<') {
        return;
    }
    if !paths
        .iter()
        .any(|(existing, cs)| *cs == case_sensitive && existing == &*candidate)
    {
        paths.push((candidate.into_owned(), case_sensitive));
    }
}

/// Returns paths to check and whether they require case-sensitive matching.
pub fn parse_paths(
    path: &str,
    data: &GameFileEntry,
    root: &Root,
    install_dir: Option<impl AsRef<str>>,
    full_install_dir: Option<&StrictPath>,
    ids: &IdSet,
    manifest_dir: &StrictPath,
    steam_shortcut: Option<&SteamShortcut>,
    platform: Os,
) -> HashSet<(StrictPath, bool)> {
    let manifest_dir_globbable = manifest_dir.globbable();
    parse_paths_raw(
        path,
        data,
        root,
        install_dir,
        full_install_dir,
        ids,
        None,
        steam_shortcut,
        platform,
    )
    .into_iter()
    .map(|(p, c)| (StrictPath::relative(p, Some(manifest_dir_globbable.clone())), c))
    .collect()
}

fn parse_paths_raw(
    path: &str,
    data: &GameFileEntry,
    root: &Root,
    install_dir: Option<impl AsRef<str>>,
    full_install_dir: Option<&StrictPath>,
    ids: &IdSet,
    root_globbable: Option<&str>,
    steam_shortcut: Option<&SteamShortcut>,
    platform: Os,
) -> Vec<(String, bool)> {
    use crate::resource::manifest::placeholder as p;

    // Since STORE_USER_ID becomes `*`, we don't want to end up with an invalid `**`.
    let path = Cow::Borrowed(path)
        .replace_if_present(p::STORE_USER_ID_WILDCARD_PREFIX, p::STORE_USER_ID)
        .replace_if_present(p::STORE_USER_ID_WILDCARD_SUFFIX, p::STORE_USER_ID);
    let path: &str = &path;

    let has_store_game_id = path.contains(p::STORE_GAME_ID);
    let mut paths = Vec::new();

    macro_rules! add_path {
        ($path:expr) => {
            push_unique_path(&mut paths, $path, platform.is_case_sensitive(), has_store_game_id)
        };
    }
    macro_rules! add_path_insensitive {
        ($path:expr) => {
            push_unique_path(&mut paths, $path, false, has_store_game_id)
        };
    }

    let install_dir: Cow<'_, str> = match install_dir {
        Some(x) if path.contains(p::GAME) || path.contains(p::BASE) || root.is_game_specific() => {
            Cow::Owned(globset::escape(x.as_ref()))
        }
        _ => Cow::Borrowed(SKIP),
    };
    let full_install_dir: Cow<'_, str> = match full_install_dir {
        Some(x) if path.contains(p::BASE) => Cow::Owned(x.globbable()),
        _ => Cow::Borrowed(SKIP),
    };

    let root_globbable: Cow<'_, str> = match root_globbable {
        Some(globbable) => Cow::Borrowed(globbable),
        None => {
            if root.is_game_specific() {
                // Pre-expansion, so still needs globbing
                Cow::Owned(root.path().render().replace(p::GAME, &install_dir))
            } else {
                // Post-expansion, so no need for further globbing
                Cow::Owned(root.path().globbable())
            }
        }
    };

    let data_dir = CommonPath::Data.get_globbable().unwrap_or(SKIP);
    let data_local_dir = CommonPath::DataLocal.get_globbable().unwrap_or(SKIP);
    let data_local_low_dir = CommonPath::DataLocalLow.get_globbable().unwrap_or(SKIP);
    let config_dir = CommonPath::Config.get_globbable().unwrap_or(SKIP);
    let home = CommonPath::Home.get_globbable().unwrap_or(SKIP);
    let document_dir = CommonPath::Document.get_globbable().unwrap_or(SKIP);
    let public_dir = CommonPath::Public.get_globbable().unwrap_or(SKIP);
    let saved_games_dir = CommonPath::SavedGames.get_globbable();

    add_path!(
        Cow::Borrowed(path)
            .replace_if_present(p::ROOT, &root_globbable)
            .replace_if_present(p::GAME, &install_dir)
            .replace_if_present(p::BASE, &full_install_dir)
            .replace_if_present(p::HOME, home)
            .replace_if_present(p::STORE_USER_ID, "*")
            .replace_if_present(p::OS_USER_NAME, &crate::prelude::OS_USERNAME)
            .replace_if_present(p::WIN_APP_DATA, check_windows_path(data_dir))
            .replace_if_present(p::WIN_LOCAL_APP_DATA, check_windows_path(data_local_dir))
            .replace_if_present(p::WIN_LOCAL_APP_DATA_LOW, check_windows_path(data_local_low_dir))
            .replace_if_present(p::WIN_DOCUMENTS, check_windows_path(document_dir))
            .replace_if_present(p::WIN_PUBLIC, check_windows_path(public_dir))
            .replace_if_present(p::WIN_PROGRAM_DATA, check_windows_path("C:/ProgramData"))
            .replace_if_present(p::WIN_DIR, check_windows_path("C:/Windows"))
            .replace_if_present(p::XDG_DATA, check_nonwindows_path(data_dir))
            .replace_if_present(p::XDG_CONFIG, check_nonwindows_path(config_dir))
    );

    macro_rules! add_flatpak_xdg {
        () => {
            add_path!(
                Cow::Borrowed(path)
                    .replace_with_if_present(p::XDG_DATA, || format!("{}/../../data", root_globbable))
                    .replace_with_if_present(p::XDG_CONFIG, || format!("{}/../../config", root_globbable))
                    .replace_if_present(p::STORE_USER_ID, "*")
                    .replace_if_present(p::OS_USER_NAME, &crate::prelude::OS_USERNAME)
            );
        };
    }

    match root.store() {
        Store::Epic => {
            if Os::HOST == Os::Linux && root_globbable.ends_with(root::Epic::FLATPAK_SUFFIX) {
                // Epic is installed via Flatpak.
                add_flatpak_xdg!();
            }
        }
        Store::Faugus => {
            if Os::HOST == Os::Linux && root_globbable.ends_with(root::Faugus::FLATPAK_SUFFIX) {
                // Faugus is installed via Flatpak.
                add_flatpak_xdg!();
            }
        }
        Store::Gog => {
            if Os::HOST == Os::Linux {
                add_path!(
                    Cow::Borrowed(path)
                        .replace_with_if_present(p::GAME, || format!("{install_dir}/game"))
                        .replace_with_if_present(p::BASE, || format!("{}/{}/game", root_globbable, install_dir))
                );
            }
        }
        Store::Heroic => {
            if Os::HOST == Os::Linux && root_globbable.ends_with(root::Heroic::FLATPAK_SUFFIX) {
                // Heroic is installed via Flatpak.
                add_flatpak_xdg!();
            }
        }
        Store::Lutris => {
            if Os::HOST == Os::Linux
                && (root_globbable.ends_with(root::Lutris::FLATPAK_SUFFIX_DATA)
                    || root_globbable.ends_with(root::Lutris::FLATPAK_SUFFIX_CONFIG))
            {
                // Lutris is installed via Flatpak.
                add_flatpak_xdg!();
            }
        }
        Store::Steam => {
            if let Some(steam_shortcut) = steam_shortcut
                && let Some(start_dir) = &steam_shortcut.start_dir
                && start_dir.interpret().is_ok()
            {
                add_path!(Cow::Borrowed(path).replace_with_if_present(p::BASE, || start_dir.globbable()));
            }

            if Os::HOST == Os::Linux {
                if root_globbable.ends_with(root::Steam::FLATPAK_SUFFIX) {
                    // Steam is installed via Flatpak.
                    add_path!(
                        Cow::Borrowed(path)
                            .replace_if_present(p::STORE_USER_ID, "*")
                            .replace_if_present(p::OS_USER_NAME, &crate::prelude::OS_USERNAME)
                            .replace_with_if_present(p::XDG_DATA, || format!("{}/../../.local/share", root_globbable))
                            .replace_with_if_present(p::XDG_CONFIG, || format!("{}/../../.config", root_globbable))
                    );
                }

                for id in ids.steam(steam_shortcut.map(|x| x.id)) {
                    let prefix = format!("{}/{}/drive_c", root_globbable, steam::compatdata_subpath(id));
                    let path2 = Cow::Borrowed(path)
                        .replace_leading_drive_c(&prefix)
                        .replace_if_present(p::ROOT, &root_globbable)
                        .replace_if_present(p::GAME, &install_dir)
                        .replace_if_present(p::BASE, &full_install_dir)
                        .replace_with_if_present(p::HOME, || format!("{prefix}/users/steamuser"))
                        .replace_if_present(p::STORE_USER_ID, "*")
                        .replace_if_present(p::OS_USER_NAME, "steamuser")
                        .replace_with_if_present(p::WIN_PUBLIC, || format!("{prefix}/users/Public"))
                        .replace_with_if_present(p::WIN_PROGRAM_DATA, || format!("{prefix}/ProgramData"))
                        .replace_with_if_present(p::WIN_DIR, || format!("{prefix}/windows"))
                        .replace_if_present(p::XDG_DATA, check_nonwindows_path(data_dir))
                        .replace_if_present(p::XDG_CONFIG, check_nonwindows_path(config_dir));

                    add_path_insensitive!(
                        Cow::Borrowed(&*path2)
                            .replace_with_if_present(p::WIN_DOCUMENTS, || format!("{prefix}/users/steamuser/Documents"))
                            .replace_with_if_present(p::WIN_APP_DATA, || {
                                format!("{prefix}/users/steamuser/AppData/Roaming")
                            })
                            .replace_with_if_present(p::WIN_LOCAL_APP_DATA, || {
                                format!("{prefix}/users/steamuser/AppData/Local")
                            })
                            .replace_with_if_present(p::WIN_LOCAL_APP_DATA_LOW, || {
                                format!("{prefix}/users/steamuser/AppData/LocalLow")
                            })
                    );
                    add_path_insensitive!(
                        path2
                            .replace_with_if_present(p::WIN_DOCUMENTS, || {
                                format!("{prefix}/users/steamuser/My Documents")
                            })
                            .replace_with_if_present(p::WIN_APP_DATA, || {
                                format!("{prefix}/users/steamuser/Application Data")
                            })
                            .replace_with_if_present(p::WIN_LOCAL_APP_DATA, || {
                                format!("{prefix}/users/steamuser/Local Settings/Application Data")
                            })
                    );

                    if data.when.iter().any(|x| x.store == Some(Store::Uplay)) {
                        let ubisoft = format!("{prefix}/Program Files (x86)/Ubisoft/Ubisoft Game Launcher");
                        add_path!(
                            Cow::Borrowed(path)
                                .replace_leading_drive_c(&prefix)
                                .replace_if_present(p::ROOT, &ubisoft)
                                .replace_if_present(p::GAME, &install_dir)
                                .replace_with_if_present(p::BASE, || format!("{}/{}", ubisoft, install_dir))
                                .replace_if_present(p::STORE_USER_ID, "*")
                                .replace_if_present(p::OS_USER_NAME, "steamuser")
                        );
                    }
                }
            }
        }
        Store::OtherHome => {
            add_path!(
                Cow::Borrowed(path)
                    .replace_if_present(p::ROOT, &root_globbable)
                    .replace_if_present(p::GAME, &install_dir)
                    .replace_with_if_present(p::BASE, || format!("{}/{}", root_globbable, install_dir))
                    .replace_if_present(p::STORE_USER_ID, "*")
                    .replace_if_present(p::OS_USER_NAME, &crate::prelude::OS_USERNAME)
                    .replace_if_present(p::WIN_APP_DATA, check_windows_path("<home>/AppData/Roaming"))
                    .replace_if_present(p::WIN_LOCAL_APP_DATA, check_windows_path("<home>/AppData/Local"))
                    .replace_if_present(p::WIN_LOCAL_APP_DATA_LOW, check_windows_path("<home>/AppData/LocalLow"))
                    .replace_if_present(p::WIN_DOCUMENTS, check_windows_path("<home>/Documents"))
                    .replace_if_present(p::WIN_PUBLIC, check_windows_path(public_dir))
                    .replace_if_present(p::WIN_PROGRAM_DATA, check_windows_path("C:/ProgramData"))
                    .replace_if_present(p::WIN_DIR, check_windows_path("C:/Windows"))
                    .replace_if_present(p::XDG_DATA, check_nonwindows_path("<home>/.local/share"))
                    .replace_if_present(p::XDG_CONFIG, check_nonwindows_path("<home>/.config"))
                    .replace_if_present(p::HOME, &root_globbable)
            );
        }
        Store::OtherWine => {
            let prefix = format!("{}/drive_*", root_globbable);
            let drive_c = format!("{}/drive_c", root_globbable);
            let path2 = Cow::Borrowed(path)
                .replace_leading_drive_c(&drive_c)
                .replace_if_present(p::ROOT, &root_globbable)
                .replace_if_present(p::GAME, &install_dir)
                .replace_with_if_present(p::BASE, || format!("{}/{}", root_globbable, install_dir))
                .replace_with_if_present(p::HOME, || format!("{prefix}/users/*"))
                .replace_if_present(p::STORE_USER_ID, "*")
                .replace_if_present(p::OS_USER_NAME, "*")
                .replace_with_if_present(p::WIN_PUBLIC, || format!("{prefix}/users/Public"))
                .replace_with_if_present(p::WIN_PROGRAM_DATA, || format!("{prefix}/ProgramData"))
                .replace_with_if_present(p::WIN_DIR, || format!("{prefix}/windows"))
                .replace_if_present(p::XDG_DATA, check_nonwindows_path(data_dir))
                .replace_if_present(p::XDG_CONFIG, check_nonwindows_path(config_dir));

            add_path_insensitive!(
                Cow::Borrowed(&*path2)
                    .replace_with_if_present(p::WIN_DOCUMENTS, || format!("{prefix}/users/*/Documents"))
                    .replace_with_if_present(p::WIN_APP_DATA, || format!("{prefix}/users/*/AppData/Roaming"))
                    .replace_with_if_present(p::WIN_LOCAL_APP_DATA, || format!("{prefix}/users/*/AppData/Local"))
                    .replace_with_if_present(p::WIN_LOCAL_APP_DATA_LOW, || {
                        format!("{prefix}/users/*/AppData/LocalLow")
                    })
            );
            add_path_insensitive!(
                path2
                    .replace_with_if_present(p::WIN_DOCUMENTS, || format!("{prefix}/users/*/My Documents"))
                    .replace_with_if_present(p::WIN_APP_DATA, || format!("{prefix}/users/*/Application Data"))
                    .replace_with_if_present(p::WIN_LOCAL_APP_DATA, || {
                        format!("{prefix}/users/*/Local Settings/Application Data")
                    })
            );
        }
        Store::OtherWindows => {
            add_path!(
                Cow::Borrowed(path)
                    .replace_with_if_present(p::HOME, || format!("{}/Users/*", root_globbable))
                    .replace_if_present(p::STORE_USER_ID, "*")
                    .replace_if_present(p::OS_USER_NAME, "*")
                    .replace_with_if_present(p::WIN_APP_DATA, || {
                        format!("{}/Users/*/AppData/Roaming", root_globbable)
                    })
                    .replace_with_if_present(p::WIN_LOCAL_APP_DATA, || {
                        format!("{}/Users/*/AppData/Local", root_globbable)
                    })
                    .replace_with_if_present(p::WIN_LOCAL_APP_DATA_LOW, || {
                        format!("{}/Users/*/AppData/LocalLow", root_globbable)
                    })
                    .replace_with_if_present(p::WIN_DOCUMENTS, || format!("{}/Users/*/Documents", root_globbable))
                    .replace_with_if_present(p::WIN_PUBLIC, || format!("{}/Users/Public", root_globbable))
                    .replace_with_if_present(p::WIN_PROGRAM_DATA, || format!("{}/ProgramData", root_globbable))
                    .replace_with_if_present(p::WIN_DIR, || format!("{}/Windows", root_globbable))
            );
        }
        Store::OtherLinux => {
            add_path!(
                Cow::Borrowed(path)
                    .replace_with_if_present(p::HOME, || format!("{}/home/*", root_globbable))
                    .replace_if_present(p::STORE_USER_ID, "*")
                    .replace_if_present(p::OS_USER_NAME, "*")
                    .replace_with_if_present(p::XDG_DATA, || format!("{}/home/*/.local/share", root_globbable))
                    .replace_with_if_present(p::XDG_CONFIG, || format!("{}/home/*/.config", root_globbable))
            );
        }
        Store::OtherMac => {
            add_path!(
                Cow::Borrowed(path)
                    .replace_with_if_present(p::HOME, || format!("{}/Users/*", root_globbable))
                    .replace_if_present(p::STORE_USER_ID, "*")
                    .replace_if_present(p::OS_USER_NAME, "*")
                    .replace_with_if_present(p::XDG_DATA, || format!("{}/Users/*/Library", root_globbable))
                    .replace_with_if_present(p::XDG_CONFIG, || {
                        format!("{}/Users/*/Library/Preferences", root_globbable)
                    })
            );
        }
        Store::Ea
        | Store::GogGalaxy
        | Store::Legendary
        | Store::Microsoft
        | Store::Origin
        | Store::Prime
        | Store::Uplay
        | Store::Other => {}
    }

    if Os::HOST == Os::Windows {
        if let Some(saved_games_dir) = saved_games_dir
            && let Some(rest) = path
                .strip_prefix(p::HOME)
                .and_then(|rest| rest.strip_prefix(['/', '\\']))
                .and_then(|rest| {
                    rest.get(.."Saved Games".len())
                        .filter(|prefix| prefix.eq_ignore_ascii_case("Saved Games"))
                        .map(|_| &rest["Saved Games".len()..])
                })
                .filter(|rest| rest.is_empty() || rest.starts_with(['/', '\\']))
        {
            let replaced = match rest.strip_prefix(['/', '\\']) {
                Some(sub) => {
                    let sub = Cow::Borrowed(sub)
                        .replace_if_present(p::GAME, &install_dir)
                        .replace_if_present(p::STORE_USER_ID, "*")
                        .replace_if_present(p::OS_USER_NAME, &crate::prelude::OS_USERNAME);
                    Cow::Owned(format!("{saved_games_dir}/{sub}"))
                }
                None => Cow::Borrowed(saved_games_dir),
            };
            add_path!(replaced);
        }

        if !paths.is_empty() {
            static VIRTUALIZED: LazyLock<Regex> = LazyLock::new(|| {
                Regex::new(r#"^C:[\\/](Program Files|Program Files \(x86\)|Windows|ProgramData)[\\/]"#).unwrap()
            });
            let virtual_prefix = format!("{data_local_dir}/VirtualStore/${{1}}/");
            let expanded: Vec<_> = paths
                .iter()
                .filter_map(|(p, c)| match VIRTUALIZED.replace(p, virtual_prefix.as_str()) {
                    Cow::Borrowed(_) => None,
                    Cow::Owned(p) => Some((p, *c)),
                })
                .collect();
            for (p, c) in expanded {
                push_unique_path(&mut paths, Cow::Owned(p), c, has_store_game_id);
            }
        }
    } else {
        if Os::HOST == Os::Linux {
            // Default XDG paths, in case we're in a Flatpak context.
            add_path!(
                Cow::Borrowed(path)
                    .replace_if_present(p::GAME, &install_dir)
                    .replace_if_present(p::STORE_USER_ID, "*")
                    .replace_if_present(p::OS_USER_NAME, &crate::prelude::OS_USERNAME)
                    .replace_if_present(p::XDG_DATA, "<home>/.local/share")
                    .replace_if_present(p::XDG_CONFIG, "<home>/.config")
                    .replace_if_present(p::HOME, home)
            );
        }

        if let Some(flatpak_id) = ids.flatpak.as_ref() {
            add_path!(
                Cow::Borrowed(path)
                    .replace_if_present(p::HOME, home)
                    .replace_if_present(p::STORE_USER_ID, "*")
                    .replace_if_present(p::OS_USER_NAME, "*")
                    .replace_with_if_present(p::XDG_DATA, || format!("{home}/.var/app/{flatpak_id}/data"))
                    .replace_with_if_present(p::XDG_CONFIG, || format!("{home}/.var/app/{flatpak_id}/config"))
            );

            if root.store() == Store::OtherHome {
                let home = &root_globbable;
                add_path!(
                    Cow::Borrowed(path)
                        .replace_if_present(p::HOME, home)
                        .replace_if_present(p::STORE_USER_ID, "*")
                        .replace_if_present(p::OS_USER_NAME, "*")
                        .replace_with_if_present(p::XDG_DATA, || format!("{home}/.var/app/{flatpak_id}/data"))
                        .replace_with_if_present(p::XDG_CONFIG, || format!("{home}/.var/app/{flatpak_id}/config"))
                );
            }
        }
    }

    if has_store_game_id {
        let mut expanded = Vec::new();

        for (p, c) in paths {
            match root.store() {
                Store::Gog | Store::GogGalaxy => {
                    for id in ids.gog() {
                        push_unique_path(
                            &mut expanded,
                            Cow::Owned(p.replace(p::STORE_GAME_ID, &id.to_string())),
                            c,
                            false,
                        );
                    }
                }
                Store::Lutris => {
                    if let Some(id) = ids.lutris.as_ref() {
                        push_unique_path(&mut expanded, Cow::Owned(p.replace(p::STORE_GAME_ID, id)), c, false);
                    }
                }
                Store::Steam => {
                    for id in ids.steam(steam_shortcut.map(|x| x.id)) {
                        push_unique_path(
                            &mut expanded,
                            Cow::Owned(p.replace(p::STORE_GAME_ID, &id.to_string())),
                            c,
                            false,
                        );
                    }
                }
                _ => continue,
            }
        }

        expanded
    } else {
        paths
    }
}

pub(crate) struct BackupCandidates {
    paths: HashSet<(StrictPath, Option<bool>)>,
    tags: HashMap<StrictPath, BTreeSet<Tag>>,
}

impl BackupCandidates {
    pub fn matches(self, filter: &BackupFilter) -> impl Iterator<Item = (Vec<StrictPath>, BTreeSet<Tag>)> {
        self.paths.into_iter().filter_map(move |(path, case)| {
            if filter.is_path_ignored(&path) {
                return None;
            }
            let paths = match case {
                None => path.glob(),
                Some(cs) => path.glob_case_sensitive(cs),
            };
            Some((paths, self.tags.get(&path).cloned().unwrap_or_default()))
        })
    }
}

pub(crate) fn backup_candidates(
    game: &Game,
    name: &str,
    roots: &[Root],
    manifest_dir: &StrictPath,
    launchers: &Launchers,
    filter: &BackupFilter,
    wine_prefix: Option<&StrictPath>,
    steam_shortcut: Option<&SteamShortcut>,
    steam_index: &SteamIndex,
) -> BackupCandidates {
    let mut paths_to_check = HashSet::<(StrictPath, Option<bool>)>::new();
    // Manifest tags for each candidate path, so found files can report whether
    // they are saves, configs, and so on. Paths that overlap accumulate all of
    // their tags.
    let mut path_tags = HashMap::<StrictPath, BTreeSet<Tag>>::new();

    // Add a dummy root for checking paths without `<root>`.
    let dummy_root = Root::new(SKIP, Store::Other);
    let mut prefix_roots: Vec<Root> = Vec::new();

    let manifest_dir_globbable = manifest_dir.globbable();
    let all_ids = game.all_ids();

    for wp in &game.wine_prefix {
        if wp.trim().is_empty() {
            continue;
        }
        scan_game_for_backup_add_prefix(
            &mut prefix_roots,
            &mut paths_to_check,
            &StrictPath::new(wp),
            !game.registry.is_empty(),
        );
    }
    if let Some(wp) = wine_prefix {
        // We can add this for Wine prefixes from the CLI because they're
        // typically going to be used for only one or a few games at a time.
        // For other Wine roots, it would trigger for every game.
        scan_game_for_backup_add_prefix(&mut prefix_roots, &mut paths_to_check, wp, !game.registry.is_empty());
    }
    for root in roots {
        for game_info in launchers.get_game(root, name) {
            for candidate in game_info.prefix_candidates() {
                if game_info.prefix.as_ref() == Some(&candidate) || candidate.exists() {
                    scan_game_for_backup_add_prefix(
                        &mut prefix_roots,
                        &mut paths_to_check,
                        &candidate,
                        !game.registry.is_empty(),
                    );
                }
            }
        }
    }

    for root in std::iter::once(&dummy_root)
        .chain(roots.iter())
        .chain(prefix_roots.iter())
    {
        log::trace!("[{name}] adding candidates from root: {:?}", root,);
        if root.path().raw().trim().is_empty() {
            continue;
        }
        let root_globbable = root.path().globbable();
        let precomputed_root_globbable = (!root.is_game_specific()).then_some(root_globbable.as_str());

        for (raw_path, path_data) in &game.files {
            log::trace!("[{name}] parsing candidates from: {}", raw_path);
            if raw_path.trim().is_empty() {
                continue;
            }

            let mut candidates = Vec::new();
            let mut extend_candidates = |parsed: Vec<(String, bool)>| {
                if candidates.is_empty() {
                    candidates = parsed;
                } else {
                    for item in parsed {
                        if !candidates.contains(&item) {
                            candidates.push(item);
                        }
                    }
                }
            };
            let mut launcher_entries = launchers.get_game(root, name).peekable();

            if launcher_entries.peek().is_none() {
                let platform = Os::HOST;
                let full_install_dir = None;
                let install_dirs = std::iter::once(name).chain(game.install_dir.keys().map(|k| k.as_ref()));

                for install_dir in install_dirs {
                    log::trace!("[{name}] parsing candidates with install dir: {}", install_dir);
                    extend_candidates(parse_paths_raw(
                        raw_path,
                        path_data,
                        root,
                        Some(install_dir),
                        full_install_dir,
                        &all_ids,
                        precomputed_root_globbable,
                        steam_shortcut,
                        platform,
                    ));
                }
            } else {
                for launcher_entry in launcher_entries {
                    log::trace!("[{name}] parsing candidates with launcher info: {:?}", launcher_entry);
                    let platform = launcher_entry.platform.unwrap_or(Os::HOST);
                    let full_install_dir = launcher_entry.install_dir.as_ref();
                    let install_dir = full_install_dir.and_then(|x| root.path().suffix_for(x));

                    extend_candidates(parse_paths_raw(
                        raw_path,
                        path_data,
                        root,
                        install_dir.as_ref(),
                        full_install_dir,
                        &all_ids,
                        precomputed_root_globbable,
                        steam_shortcut,
                        platform,
                    ));
                }
            }

            for (candidate, case_sensitive) in candidates {
                if root.store() == Store::Steam && !steam_index.may_have_compatdata_path(&root_globbable, &candidate) {
                    continue;
                }
                let candidate = StrictPath::relative(candidate, Some(manifest_dir_globbable.clone()));
                log::trace!("[{name}] parsed candidate: {candidate:?}");
                if !path_data.tags.is_empty() {
                    path_tags
                        .entry(candidate.clone())
                        .or_default()
                        .extend(path_data.tags.iter().cloned());
                }
                paths_to_check.insert((candidate, Some(case_sensitive)));
            }
        }
        if root.store() == Store::Steam {
            for id in all_ids.steam(steam_shortcut.map(|x| x.id)) {
                // Cloud saves:
                if steam_index.may_have_cloud(&root_globbable, id) {
                    paths_to_check.insert((
                        StrictPath::relative(
                            format!("{}/userdata/*/{}/remote/", root_globbable, id),
                            Some(manifest_dir_globbable.clone()),
                        ),
                        None,
                    ));
                }

                // Screenshots:
                if !filter.exclude_store_screenshots && steam_index.may_have_screenshots(&root_globbable, id) {
                    paths_to_check.insert((
                        StrictPath::relative(
                            format!("{}/userdata/*/760/remote/{}/screenshots/*.*", root_globbable, id),
                            Some(manifest_dir_globbable.clone()),
                        ),
                        None,
                    ));
                }

                // Registry:
                if !game.registry.is_empty() && steam_index.may_have_compatdata(&root_globbable, id) {
                    let prefix = format!("{}/{}", root_globbable, steam::compatdata_subpath(id));
                    paths_to_check.insert((
                        StrictPath::relative(format!("{prefix}/*.reg"), Some(manifest_dir_globbable.clone())),
                        None,
                    ));
                }
            }
        }
    }

    BackupCandidates {
        paths: paths_to_check,
        tags: path_tags,
    }
}

pub fn scan_game_for_backup(
    game: &Game,
    name: &str,
    roots: &[Root],
    manifest_dir: &StrictPath,
    launchers: &Launchers,
    filter: &BackupFilter,
    wine_prefix: Option<&StrictPath>,
    ignored_paths: &ToggledPaths,
    #[cfg_attr(not(target_os = "windows"), allow(unused))] ignored_registry: &ToggledRegistry,
    previous: Option<&LatestBackup>,
    redirects: &[RedirectConfig],
    reverse_redirects_on_restore: bool,
    steam_shortcuts: &SteamShortcuts,
    only_constructive_backups: bool,
    steam_index: &SteamIndex,
) -> ScanInfo {
    log::trace!("[{name}] beginning scan for backup");

    let mut found_files: HashMap<StrictPath, ScannedFile> = HashMap::new();
    #[cfg_attr(not(target_os = "windows"), allow(unused))]
    let mut found_registry_keys = HashMap::new();
    #[allow(unused)]
    let mut dumped_registry = None;
    let has_backups = previous.is_some();

    let steam_shortcut = steam_shortcuts.get(name);
    let candidates = backup_candidates(
        game,
        name,
        roots,
        manifest_dir,
        launchers,
        filter,
        wine_prefix,
        steam_shortcut,
        steam_index,
    );

    let previous_files: HashMap<&StrictPath, &String> = previous
        .as_ref()
        .map(|previous| {
            let mut files = HashMap::new();
            for (scan_key, file) in &previous.scan.found_files {
                files.insert(file.original_path(scan_key), &file.hash);
                files.insert(file.effective(scan_key), &file.hash);
            }
            files
        })
        .unwrap_or_default();
    let previous_files_for_removal: Vec<(&StrictPath, &StrictPath)> = previous
        .as_ref()
        .map(|previous| {
            previous
                .scan
                .found_files
                .iter()
                .map(|(scan_key, file)| (file.original_path(scan_key), file.effective(scan_key)))
                .collect()
        })
        .unwrap_or_default();

    for (paths, tags) in candidates.matches(filter) {
        for p in paths {
            if p.is_file() {
                let Ok(scan_key) = p.interpreted().map(|x| x.rendered()) else {
                    continue;
                };
                if filter.is_path_ignored(&scan_key) {
                    log::debug!("[{name}] excluded: {scan_key:?}");
                    continue;
                }
                let ignored = ignored_paths.is_ignored(name, &scan_key);
                log::debug!("[{name}] found: {scan_key:?}");
                let size = scan_key.size();
                let hash = scan_key.sha1();
                let redirected = game_file_target(
                    &scan_key,
                    redirects,
                    reverse_redirects_on_restore,
                    ScanKind::Backup,
                    None,
                    None,
                );
                let change =
                    ScanChange::evaluate_backup(&hash, previous_files.get(redirected.as_ref().unwrap_or(&scan_key)));
                found_files
                    .entry(scan_key)
                    .and_modify(|existing| existing.tags.extend(tags.iter().cloned()))
                    .or_insert_with(|| ScannedFile {
                        change,
                        size,
                        hash,
                        redirected,
                        original_path: None,
                        ignored,
                        container: None,
                        tags: tags.clone(),
                    });
            } else if p.is_dir() {
                log::trace!("[{name}] looking for files in: {p:?}");
                for child in walkdir::WalkDir::new(p.as_std_path_buf().unwrap())
                    .max_depth(100)
                    .follow_links(true)
                    .into_iter()
                    .filter_map(|x| filter_map_walkdir(name, x))
                {
                    #[cfg(not(target_os = "windows"))]
                    if child.path().to_string_lossy().contains('\\') {
                        // TODO: Support names containing a slash.
                        continue;
                    }

                    if child.file_type().is_file() {
                        let Ok(scan_key) = StrictPath::from(&child).interpreted().map(|x| x.rendered()) else {
                            continue;
                        };

                        if filter.is_path_ignored(&scan_key) {
                            log::debug!("[{name}] excluded: {scan_key:?}");
                            continue;
                        }
                        let ignored = ignored_paths.is_ignored(name, &scan_key);
                        log::debug!("[{name}] found: {scan_key:?}");
                        let size = scan_key.size();
                        let hash = scan_key.sha1();
                        let redirected = game_file_target(
                            &scan_key,
                            redirects,
                            reverse_redirects_on_restore,
                            ScanKind::Backup,
                            None,
                            None,
                        );
                        let change = ScanChange::evaluate_backup(
                            &hash,
                            previous_files.get(redirected.as_ref().unwrap_or(&scan_key)),
                        );
                        found_files
                            .entry(scan_key)
                            .and_modify(|existing| existing.tags.extend(tags.iter().cloned()))
                            .or_insert_with(|| ScannedFile {
                                change,
                                size,
                                hash,
                                redirected,
                                original_path: None,
                                ignored,
                                container: None,
                                tags: tags.clone(),
                            });
                    }
                }
            }
        }
    }

    // Mark removed files.
    let path_key = |path: &StrictPath| path.interpret().unwrap_or_else(|_| path.render());
    let current_files: HashSet<_> = found_files
        .iter()
        .map(|(scan_key, x)| path_key(x.redirected.as_ref().unwrap_or(scan_key)))
        .collect();
    // But if a file is only "removed" because now it has a redirect,
    // then the removal isn't very interesting
    // and would lead to duplicate hash keys during reporting.
    let current_files_with_redirects: HashSet<_> = found_files
        .iter()
        .filter(|(_, x)| x.redirected.is_some())
        .map(|(scan_key, _)| path_key(scan_key))
        .collect();
    for (previous_original, previous_effective) in previous_files_for_removal {
        let original_key = path_key(previous_original);
        let effective_key = path_key(previous_effective);
        if !current_files.contains(&effective_key)
            && !current_files_with_redirects.contains(&effective_key)
            && !current_files.contains(&original_key)
            && !current_files_with_redirects.contains(&original_key)
        {
            found_files.insert(
                previous_effective.to_owned(),
                ScannedFile {
                    change: ScanChange::Removed,
                    size: 0,
                    hash: "".to_string(),
                    redirected: None,
                    original_path: None,
                    ignored: ignored_paths.is_ignored(name, previous_effective),
                    container: None,
                    tags: Default::default(),
                },
            );
        }
    }

    #[cfg(target_os = "windows")]
    {
        let previous_registry = previous.and_then(|x| x.registry_content.clone());
        let mut current_registry = registry::Hives::default();

        for key in game.registry.keys() {
            if key.trim().is_empty() {
                continue;
            }

            log::trace!("[{name}] computing candidates for registry: {key}");
            let mut candidates = vec![key.clone()];
            let normalized = key.replace('\\', "/").to_lowercase();
            if normalized.starts_with("hkey_local_machine/software/") && !normalized.contains("/wow6432node/") {
                let tail = &key[28..];
                candidates.push(format!("HKEY_LOCAL_MACHINE/SOFTWARE/Wow6432Node/{tail}"));
                candidates.push(format!(
                    "HKEY_CURRENT_USER/Software/Classes/VirtualStore/MACHINE/SOFTWARE/{tail}"
                ));
                candidates.push(format!(
                    "HKEY_CURRENT_USER/Software/Classes/VirtualStore/MACHINE/SOFTWARE/Wow6432Node/{tail}"
                ));
            }

            for candidate in &candidates {
                log::trace!("[{name}] checking registry: {candidate}");
                for (scan_key, mut scanned) in
                    registry::win::scan_registry(name, candidate, filter, ignored_registry, previous_registry.as_ref())
                        .unwrap_or_default()
                {
                    log::debug!("[{name}] found registry: {}", scan_key.raw());

                    // Mark removed registry values.
                    let previous_values = previous_registry
                        .as_ref()
                        .and_then(|x| x.get_path(&scan_key).map(|y| y.0.keys().cloned().collect::<Vec<_>>()))
                        .unwrap_or_default();
                    for previous_value in previous_values {
                        #[allow(clippy::map_entry)]
                        if !scanned.values.contains_key(&previous_value) {
                            let ignored = ignored_registry.is_ignored(name, &scan_key, Some(&previous_value));
                            scanned.values.insert(
                                previous_value,
                                ScannedRegistryValue {
                                    ignored,
                                    change: ScanChange::Removed,
                                },
                            );
                        }
                    }

                    let _ = current_registry.back_up_key(name, &scan_key, &scanned);

                    found_registry_keys.insert(scan_key, scanned);
                }
            }
        }

        // Mark removed registry keys.
        if let Some(previous_registry) = &previous_registry {
            let current_registry_keys: Vec<_> = found_registry_keys.keys().map(|x| x.interpret()).collect();
            for (previous_hive, previous_keys) in &previous_registry.0 {
                for previous_key in previous_keys.0.keys() {
                    let path = RegistryItem::from_hive_and_key(previous_hive, previous_key);
                    if !current_registry_keys.contains(&path.interpret()) {
                        let ignored = ignored_registry.is_ignored(name, &path, None);
                        found_registry_keys.insert(
                            path,
                            ScannedRegistry {
                                change: ScanChange::Removed,
                                ignored,
                                values: Default::default(),
                            },
                        );
                    }
                }
            }
        }

        dumped_registry = (!current_registry.is_empty()).then_some(current_registry);
    }

    log::trace!("[{name}] completed scan for backup");

    let mut semantics = BackupSemantics::default();
    for prefix in
        wine_prefixes_with_included_files(game, name, roots, launchers, wine_prefix, steam_shortcut, &found_files)
    {
        semantics.directories.insert(
            prefix.render(),
            DirectorySemantics {
                kind: SemanticDirKind::Wine,
            },
        );
    }

    ScanInfo {
        game_name: name.to_string(),
        found_files,
        found_registry_keys,
        available_backups: vec![],
        backup: None,
        has_backups,
        dumped_registry,
        only_constructive_backups,
        semantics,
    }
}

/// Detect candidate Wine/Proton prefix paths for a game from launchers and Steam roots.
pub(crate) fn detected_game_prefixes(
    game_name: &str,
    game: Option<&Game>,
    roots: &[Root],
    launchers: &Launchers,
    steam_shortcut: Option<&SteamShortcut>,
) -> Vec<StrictPath> {
    let mut prefixes = Vec::new();
    let shortcut = steam_shortcut.map(|x| x.id);
    let steam_ids: Vec<_> = match game {
        Some(x) => x.all_ids().steam(shortcut).collect(),
        None => shortcut.into_iter().collect(),
    };

    for root in roots {
        for game_info in launchers.get_game(root, game_name) {
            prefixes.extend(game_info.prefix_candidates());
        }

        if root.store() == Store::Steam {
            for id in &steam_ids {
                prefixes.push(root.path().joined(steam::compatdata_subpath(*id)));
            }
        }
    }

    prefixes
}

fn wine_prefixes_with_included_files(
    game: &Game,
    name: &str,
    roots: &[Root],
    launchers: &Launchers,
    wine_prefix: Option<&StrictPath>,
    steam_shortcut: Option<&SteamShortcut>,
    found_files: &HashMap<StrictPath, ScannedFile>,
) -> Vec<StrictPath> {
    if !found_files.values().any(file_is_included_in_backup) {
        return Vec::new();
    }

    let mut prefixes = Vec::new();

    for wp in &game.wine_prefix {
        if !wp.trim().is_empty() {
            prefixes.push(StrictPath::new(wp));
        }
    }
    if let Some(wp) = wine_prefix {
        prefixes.push(wp.clone());
    }
    for root in roots.iter().filter(|x| x.store() == Store::OtherWine) {
        prefixes.push(root.path().clone());
    }
    prefixes.extend(detected_game_prefixes(
        name,
        Some(game),
        roots,
        launchers,
        steam_shortcut,
    ));

    let has_included_file = |prefix: &StrictPath| {
        found_files.iter().any(|(scan_key, file)| {
            file_is_included_in_backup(file) && scan_key.case_insensitive_tail_for(prefix).is_some()
        })
    };

    let mut valid = Vec::new();
    for prefix in prefixes {
        let prefix = if has_included_file(&prefix) {
            prefix
        } else if let Ok(canonical) = prefix.interpreted().map(|x| x.rendered())
            && canonical != prefix
            && has_included_file(&canonical)
        {
            canonical
        } else {
            continue;
        };
        if valid.iter().any(|seen: &StrictPath| seen.render() == prefix.render()) {
            continue;
        }
        if semantic::Prefix::validated(&prefix).is_some() {
            valid.push(prefix);
        }
    }

    valid
}

fn file_is_included_in_backup(file: &ScannedFile) -> bool {
    !file.ignored
        && matches!(
            file.change(),
            ScanChange::New | ScanChange::Different | ScanChange::Same
        )
}

fn scan_game_for_backup_add_prefix(
    roots_to_check: &mut Vec<Root>,
    paths_to_check: &mut HashSet<(StrictPath, Option<bool>)>,
    wp: &StrictPath,
    has_registry: bool,
) {
    roots_to_check.push(Root::new(wp.clone(), Store::OtherWine));
    if has_registry {
        paths_to_check.insert((wp.joined("*.reg"), None));
    }
}

pub fn prepare_backup_target(target: &StrictPath) -> Result<(), Error> {
    if target.exists() && !target.is_dir() {
        log::error!("Backup target exists, but is not a directory: {target:?}");
        return Err(Error::CannotPrepareBackupTarget { path: target.clone() });
    }

    target.create_dirs().map_err(|e| {
        log::error!("Failed to prepare backup target: {target:?} | {e:?}");
        Error::CannotPrepareBackupTarget { path: target.clone() }
    })?;

    Ok(())
}

pub fn compare_games(
    key: SortKey,
    config: &Config,
    display_title1: &str,
    scan_info1: &ScanInfo,
    backup_info1: Option<&BackupInfo>,
    display_title2: &str,
    scan_info2: &ScanInfo,
    backup_info2: Option<&BackupInfo>,
) -> std::cmp::Ordering {
    match key {
        SortKey::Name => compare_games_by_name(display_title1, display_title2),
        SortKey::Size => compare_games_by_size(scan_info1, backup_info1, scan_info2, backup_info2),
        SortKey::Status => compare_games_by_status(config, scan_info1, scan_info2),
    }
}

fn compare_games_by_name(name1: &str, name2: &str) -> std::cmp::Ordering {
    name1.to_lowercase().cmp(&name2.to_lowercase()).then(name1.cmp(name2))
}

fn compare_games_by_size(
    scan_info1: &ScanInfo,
    backup_info1: Option<&BackupInfo>,
    scan_info2: &ScanInfo,
    backup_info2: Option<&BackupInfo>,
) -> std::cmp::Ordering {
    scan_info1
        .sum_bytes(backup_info1)
        .cmp(&scan_info2.sum_bytes(backup_info2))
        .then_with(|| compare_games_by_name(&scan_info1.game_name, &scan_info2.game_name))
}

fn compare_games_by_status(config: &Config, scan_info1: &ScanInfo, scan_info2: &ScanInfo) -> std::cmp::Ordering {
    let evaluate = |scan_info: &ScanInfo| {
        let change = scan_info.overall_change();
        match change {
            ScanChange::Unknown => ScanChange::Unknown,
            change => {
                if !config.is_game_enabled_for_operation(&scan_info.game_name, scan_info.scan_kind()) {
                    ScanChange::Same
                } else {
                    change
                }
            }
        }
    };

    let change1 = evaluate(scan_info1);
    let change2 = evaluate(scan_info2);

    change1
        .cmp(&change2)
        .then_with(|| compare_games_by_name(&scan_info1.game_name, &scan_info2.game_name))
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use velcro::{btree_map, hash_map};

    use super::*;
    #[cfg(target_os = "windows")]
    use crate::resource::config::ToggledRegistryEntry;
    use crate::{
        resource::{ResourceFile, config::Config, manifest::Manifest},
        testing::{EMPTY_HASH, repo, s},
    };

    const ONLY_CONSTRUCTIVE: bool = false;

    fn wine_semantics(prefix: &str) -> BackupSemantics {
        BackupSemantics {
            directories: btree_map! {
                prefix.to_string(): DirectorySemantics {
                    kind: SemanticDirKind::Wine,
                },
            },
        }
    }

    fn config() -> Config {
        Config::load_from_string(&format!(
            r#"
            manifest:
              url: example.com
              etag: null
            roots:
              - path: {0}/tests/root1
                store: other
              - path: {0}/tests/root2
                store: other
            backup:
              path: ~/backup
            restore:
              path: ~/restore
            "#,
            repo()
        ))
        .unwrap()
    }

    fn manifest() -> Manifest {
        Manifest::load_from_string(
            r#"
            game1:
              files:
                <base>/file1.txt: {}
                <base>/subdir: {}
            game 2:
              files:
                <root>/<game>: {}
              installDir:
                game2: {}
            game3:
              registry:
                HKEY_CURRENT_USER/Software/Ludusavi/game3: {}
                HKEY_CURRENT_USER/Software/Ludusavi/fake: {}
            game3-outer:
              registry:
                HKEY_CURRENT_USER/Software/Ludusavi: {}
            game4:
              files:
                <home>/data.txt: {}
                <winAppData>/winAppData.txt: {}
                <winLocalAppData>/winLocalAppData.txt: {}
                <winDocuments>/winDocuments.txt: {}
                <xdgConfig>/xdgConfig.txt: {}
                <xdgData>/xdgData.txt: {}
            game5:
              files:
                <base>: {}
            fake-registry:
              registry:
                HKEY_CURRENT_USER/Software/Ludusavi/fake: {}
            install-dir-with-glob-characters:
              installDir:
                'game-[not]-glob': {}
              files:
                <base>/file1.txt: {}
                <root>/<game>/file2.txt: {}
            "#,
        )
        .unwrap()
    }

    #[test]
    fn can_compute_game_file_target() {
        // No redirects
        assert_eq!(
            None,
            game_file_target(&StrictPath::new("/foo"), &[], false, ScanKind::Backup, None, None)
        );

        // Match - backup
        assert_eq!(
            Some(StrictPath::new("/quux")),
            game_file_target(
                &StrictPath::new("/foo"),
                &[
                    RedirectConfig {
                        kind: RedirectKind::Backup,
                        source: StrictPath::new("/foo"),
                        target: StrictPath::new("/bar"),
                    },
                    RedirectConfig {
                        kind: RedirectKind::Restore,
                        source: StrictPath::new("/bar"),
                        target: StrictPath::new("/baz"),
                    },
                    RedirectConfig {
                        kind: RedirectKind::Bidirectional,
                        source: StrictPath::new("/bar"),
                        target: StrictPath::new("/quux"),
                    },
                ],
                false,
                ScanKind::Backup,
                None,
                None,
            ),
        );

        // Match - restore
        assert_eq!(
            Some(StrictPath::new("/foo")),
            game_file_target(
                &StrictPath::new("/quux"),
                &[
                    RedirectConfig {
                        kind: RedirectKind::Bidirectional,
                        source: StrictPath::new("/bar"),
                        target: StrictPath::new("/quux"),
                    },
                    RedirectConfig {
                        kind: RedirectKind::Restore,
                        source: StrictPath::new("/bar"),
                        target: StrictPath::new("/foo"),
                    },
                    RedirectConfig {
                        kind: RedirectKind::Backup,
                        source: StrictPath::new("/foo"),
                        target: StrictPath::new("/baz"),
                    },
                ],
                false,
                ScanKind::Restore,
                None,
                None,
            ),
        );

        // Match - restore, reversed
        assert_eq!(
            Some(StrictPath::new("/bar")),
            game_file_target(
                &StrictPath::new("/quux"),
                &[
                    RedirectConfig {
                        kind: RedirectKind::Bidirectional,
                        source: StrictPath::new("/bar"),
                        target: StrictPath::new("/quux"),
                    },
                    RedirectConfig {
                        kind: RedirectKind::Restore,
                        source: StrictPath::new("/bar"),
                        target: StrictPath::new("/foo"),
                    },
                    RedirectConfig {
                        kind: RedirectKind::Backup,
                        source: StrictPath::new("/foo"),
                        target: StrictPath::new("/baz"),
                    },
                ],
                true,
                ScanKind::Restore,
                None,
                None,
            ),
        );

        // Mismatch - partial name
        assert_eq!(
            None,
            game_file_target(
                &StrictPath::new("/foo"),
                &[RedirectConfig {
                    kind: RedirectKind::Backup,
                    source: StrictPath::new("/f"),
                    target: StrictPath::new("/b"),
                },],
                false,
                ScanKind::Backup,
                None,
                None,
            ),
        );
    }

    #[test]
    fn can_scan_game_for_backup_with_file_matches() {
        assert_eq!(
            ScanInfo {
                game_name: s("game1"),
                found_files: hash_map! {
                    format!("{}/tests/root1/game1/subdir/file2.txt", repo()).into(): ScannedFile::new(2, "9d891e731f75deae56884d79e9816736b7488080").change_new(),
                    format!("{}/tests/root2/game1/file1.txt", repo()).into(): ScannedFile::new(1, "3a52ce780950d4d969792a2559cd519d7ee8c727").change_new(),
                },
                found_registry_keys: hash_map! {},
                ..Default::default()
            },
            scan_game_for_backup(
                &manifest().0["game1"],
                "game1",
                &config().roots,
                &StrictPath::new(repo()),
                &Launchers::scan_dirs(&config().roots, &manifest(), &["game1".to_string()]),
                &BackupFilter::default(),
                None,
                &ToggledPaths::default(),
                &ToggledRegistry::default(),
                None,
                &[],
                false,
                &Default::default(),
                ONLY_CONSTRUCTIVE,
                &Default::default(),
            ),
        );

        assert_eq!(
            ScanInfo {
                game_name: s("game 2"),
                found_files: hash_map! {
                    format!("{}/tests/root2/game2/file1.txt", repo()).into(): ScannedFile::new(1, "3a52ce780950d4d969792a2559cd519d7ee8c727").change_new(),
                },
                found_registry_keys: hash_map! {},
                ..Default::default()
            },
            scan_game_for_backup(
                &manifest().0["game 2"],
                "game 2",
                &config().roots,
                &StrictPath::new(repo()),
                &Launchers::scan_dirs(&config().roots, &manifest(), &["game 2".to_string()]),
                &BackupFilter::default(),
                None,
                &ToggledPaths::default(),
                &ToggledRegistry::default(),
                None,
                &[],
                false,
                &Default::default(),
                ONLY_CONSTRUCTIVE,
                &Default::default(),
            ),
        );
    }

    #[test]
    fn can_scan_game_for_backup_with_tags() {
        let manifest = Manifest::load_from_string(
            r#"
            game1:
              files:
                <base>/file1.txt:
                  tags:
                    - config
                <base>/subdir:
                  tags:
                    - save
            "#,
        )
        .unwrap();

        assert_eq!(
            ScanInfo {
                game_name: s("game1"),
                found_files: hash_map! {
                    format!("{}/tests/root1/game1/subdir/file2.txt", repo()).into(): ScannedFile::with_tags(2, "9d891e731f75deae56884d79e9816736b7488080", BTreeSet::from([Tag::Save])).change_new(),
                    format!("{}/tests/root2/game1/file1.txt", repo()).into(): ScannedFile::with_tags(1, "3a52ce780950d4d969792a2559cd519d7ee8c727", BTreeSet::from([Tag::Config])).change_new(),
                },
                found_registry_keys: hash_map! {},
                ..Default::default()
            },
            scan_game_for_backup(
                &manifest.0["game1"],
                "game1",
                &config().roots,
                &StrictPath::new(repo()),
                &Launchers::scan_dirs(&config().roots, &manifest, &["game1".to_string()]),
                &BackupFilter::default(),
                None,
                &ToggledPaths::default(),
                &ToggledRegistry::default(),
                None,
                &[],
                false,
                &Default::default(),
                ONLY_CONSTRUCTIVE,
                &Default::default(),
            ),
        );
    }

    #[test]
    fn can_scan_game_for_backup_deduplicating_symlinks() {
        let roots = &[Root::new(format!("{}/tests/root3", repo()), Store::Other)];
        assert_eq!(
            ScanInfo {
                game_name: s("game5"),
                found_files: hash_map! {
                    format!("{}/tests/root3/game5/data/file1.txt", repo()).into(): ScannedFile::new(1, "3a52ce780950d4d969792a2559cd519d7ee8c727").change_new(),
                },
                found_registry_keys: hash_map! {},
                ..Default::default()
            },
            scan_game_for_backup(
                &manifest().0["game5"],
                "game5",
                roots,
                &StrictPath::new(repo()),
                &Launchers::scan_dirs(roots, &manifest(), &["game5".to_string()]),
                &BackupFilter::default(),
                None,
                &ToggledPaths::default(),
                &ToggledRegistry::default(),
                None,
                &[],
                false,
                &Default::default(),
                ONLY_CONSTRUCTIVE,
                &Default::default(),
            ),
        );
    }

    #[test]
    fn can_scan_game_for_backup_with_redirect_to_symlink() {
        let roots = &[Root::new(format!("{}/tests/root3", repo()), Store::Other)];
        assert_eq!(
            ScanInfo {
                game_name: s("game5"),
                found_files: hash_map! {
                    format!("{}/tests/root3/game5/data/file1.txt", repo()).into(): ScannedFile {
                        size: 1,
                        hash: "3a52ce780950d4d969792a2559cd519d7ee8c727".to_string(),
                        original_path: None,
                        ignored: false,
                        change: ScanChange::New,
                        container: None,
                        redirected: Some(StrictPath::new(format!("{}/tests/root3/game5/data-symlink/file1.txt", repo()))),
                        tags: Default::default(),
                    },
                },
                found_registry_keys: hash_map! {},
                ..Default::default()
            },
            scan_game_for_backup(
                &manifest().0["game5"],
                "game5",
                roots,
                &StrictPath::new(repo()),
                &Launchers::scan_dirs(roots, &manifest(), &["game5".to_string()]),
                &BackupFilter::default(),
                None,
                &ToggledPaths::default(),
                &ToggledRegistry::default(),
                None,
                &[RedirectConfig {
                    kind: RedirectKind::Bidirectional,
                    source: StrictPath::new(format!("{}/tests/root3/game5/data", repo())),
                    target: StrictPath::new(format!("{}/tests/root3/game5/data-symlink", repo())),
                }],
                false,
                &Default::default(),
                ONLY_CONSTRUCTIVE,
                &Default::default(),
            ),
        );
    }

    #[test]
    fn can_scan_game_for_backup_with_fuzzy_matched_install_dir() {
        let roots = &[Root::new(format!("{}/tests/root3", repo()), Store::Other)];
        assert_eq!(
            ScanInfo {
                game_name: s("game 2"),
                found_files: hash_map! {
                    format!("{}/tests/root3/game_2/file1.txt", repo()).into(): ScannedFile::new(1, "3a52ce780950d4d969792a2559cd519d7ee8c727").change_new(),
                },
                found_registry_keys: hash_map! {},
                ..Default::default()
            },
            scan_game_for_backup(
                &manifest().0["game 2"],
                "game 2",
                roots,
                &StrictPath::new(repo()),
                &Launchers::scan_dirs(roots, &manifest(), &["game 2".to_string()]),
                &BackupFilter::default(),
                None,
                &ToggledPaths::default(),
                &ToggledRegistry::default(),
                None,
                &[],
                false,
                &Default::default(),
                ONLY_CONSTRUCTIVE,
                &Default::default(),
            ),
        );
    }

    #[test]
    fn can_scan_game_for_backup_with_escaped_glob_characters() {
        let config = Config::load_from_string(&format!(
            r#"
            roots:
              - path: {0}/tests/root-[[]not[]]-glob
                store: other
            "#,
            repo()
        ))
        .unwrap();

        dbg!(&config.roots);
        let roots = config.expanded_roots();
        dbg!(&roots);

        assert_eq!(
            ScanInfo {
                game_name: s("install-dir-with-glob-characters"),
                found_files: hash_map! {
                    format!("{}/tests/root-[not]-glob/game-[not]-glob/file1.txt", repo()).into(): ScannedFile::new(0, EMPTY_HASH).change_new(),
                    format!("{}/tests/root-[not]-glob/game-[not]-glob/file2.txt", repo()).into(): ScannedFile::new(0, EMPTY_HASH).change_new(),
                },
                found_registry_keys: hash_map! {},
                ..Default::default()
            },
            scan_game_for_backup(
                &manifest().0["install-dir-with-glob-characters"],
                "install-dir-with-glob-characters",
                &roots,
                &StrictPath::new(repo()),
                &Launchers::scan_dirs(&roots, &manifest(), &["install-dir-with-glob-characters".to_string()]),
                &BackupFilter::default(),
                None,
                &ToggledPaths::default(),
                &ToggledRegistry::default(),
                None,
                &[],
                false,
                &Default::default(),
                ONLY_CONSTRUCTIVE,
                &Default::default(),
            ),
        );
    }

    #[test]
    #[cfg(target_os = "windows")]
    fn can_scan_game_for_backup_with_file_matches_in_custom_home_folder() {
        let roots = &[Root::new(format!("{}/tests/home", repo()), Store::OtherHome)];
        assert_eq!(
            ScanInfo {
                game_name: s("game4"),
                found_files: hash_map! {
                    format!("{}/tests/home/data.txt", repo()).into(): ScannedFile::new(0, EMPTY_HASH).change_new(),
                    format!("{}/tests/home/AppData/Roaming/winAppData.txt", repo()).into(): ScannedFile::new(0, EMPTY_HASH).change_new(),
                    format!("{}/tests/home/AppData/Local/winLocalAppData.txt", repo()).into(): ScannedFile::new(0, EMPTY_HASH).change_new(),
                    format!("{}/tests/home/Documents/winDocuments.txt", repo()).into(): ScannedFile::new(0, EMPTY_HASH).change_new(),
                },
                found_registry_keys: hash_map! {},
                ..Default::default()
            },
            scan_game_for_backup(
                &manifest().0["game4"],
                "game4",
                roots,
                &StrictPath::new(repo()),
                &Launchers::scan_dirs(roots, &manifest(), &["game4".to_string()]),
                &BackupFilter::default(),
                None,
                &ToggledPaths::default(),
                &ToggledRegistry::default(),
                None,
                &[],
                false,
                &Default::default(),
                ONLY_CONSTRUCTIVE,
                &Default::default(),
            ),
        );
    }

    #[test]
    #[cfg(not(target_os = "windows"))]
    fn can_scan_game_for_backup_with_file_matches_in_custom_home_folder() {
        let roots = &[Root::new(format!("{}/tests/home", repo()), Store::OtherHome)];
        assert_eq!(
            ScanInfo {
                game_name: s("game4"),
                found_files: hash_map! {
                    format!("{}/tests/home/data.txt", repo()).into(): ScannedFile::new(0, EMPTY_HASH).change_new(),
                    format!("{}/tests/home/.config/xdgConfig.txt", repo()).into(): ScannedFile::new(0, EMPTY_HASH).change_new(),
                    format!("{}/tests/home/.local/share/xdgData.txt", repo()).into(): ScannedFile::new(0, EMPTY_HASH).change_new(),
                },
                found_registry_keys: hash_map! {},
                ..Default::default()
            },
            scan_game_for_backup(
                &manifest().0["game4"],
                "game4",
                roots,
                &StrictPath::new(repo()),
                &Launchers::scan_dirs(roots, &manifest(), &["game4".to_string()]),
                &BackupFilter::default(),
                None,
                &ToggledPaths::default(),
                &ToggledRegistry::default(),
                None,
                &[],
                false,
                &Default::default(),
                ONLY_CONSTRUCTIVE,
                &Default::default(),
            ),
        );
    }

    #[test]
    fn can_scan_game_for_backup_with_file_matches_in_wine_prefix() {
        assert_eq!(
            ScanInfo {
                game_name: s("game4"),
                found_files: hash_map! {
                    format!("{}/tests/wine-prefix/drive_c/users/anyone/data.txt", repo()).into(): ScannedFile::new(0, EMPTY_HASH).change_new(),
                },
                found_registry_keys: hash_map! {},
                semantics: wine_semantics(&format!("{}/tests/wine-prefix", repo())),
                ..Default::default()
            },
            scan_game_for_backup(
                &manifest().0["game4"],
                "game4",
                &config().roots,
                &StrictPath::new(repo()),
                &Launchers::scan_dirs(&config().roots, &manifest(), &["game4".to_string()]),
                &BackupFilter::default(),
                Some(&StrictPath::new(format!("{}/tests/wine-prefix", repo()))),
                &ToggledPaths::default(),
                &ToggledRegistry::default(),
                None,
                &[],
                false,
                &Default::default(),
                ONLY_CONSTRUCTIVE,
                &Default::default(),
            ),
        );
    }

    #[test]
    fn can_scan_game_for_backup_with_registry_files_in_wine_prefix() {
        assert_eq!(
            ScanInfo {
                game_name: s("fake-registry"),
                found_files: hash_map! {
                    format!("{}/tests/wine-prefix/user.reg", repo()).into(): ScannedFile::new(37, "4a5b7e9de7d84ffb4bb3e9f38667f85741d5fbc0",).change_new(),
                },
                found_registry_keys: hash_map! {},
                semantics: wine_semantics(&format!("{}/tests/wine-prefix", repo())),
                ..Default::default()
            },
            scan_game_for_backup(
                &manifest().0["fake-registry"],
                "fake-registry",
                &config().roots,
                &StrictPath::new(repo()),
                &Launchers::scan_dirs(&config().roots, &manifest(), &["fake-registry".to_string()]),
                &BackupFilter::default(),
                Some(&StrictPath::new(format!("{}/tests/wine-prefix", repo()))),
                &ToggledPaths::default(),
                &ToggledRegistry::default(),
                None,
                &[],
                false,
                &Default::default(),
                ONLY_CONSTRUCTIVE,
                &Default::default(),
            ),
        );
    }

    #[test]
    fn can_scan_game_for_backup_with_file_matches_and_ignored_directory() {
        let mut filter = BackupFilter {
            ignored_paths: vec![StrictPath::new(format!("{}\\tests/root1/game1/subdir", repo()))],
            ..Default::default()
        };
        let ignored = ToggledPaths::default();
        let found = hash_map! {
            format!("{}/tests/root2/game1/file1.txt", repo()).into(): ScannedFile::new(1, "3a52ce780950d4d969792a2559cd519d7ee8c727").change_new(),
        };

        filter.build_globs();
        assert_eq!(
            ScanInfo {
                game_name: s("game1"),
                found_files: found,
                found_registry_keys: hash_map! {},
                ..Default::default()
            },
            scan_game_for_backup(
                &manifest().0["game1"],
                "game1",
                &config().roots,
                &StrictPath::new(repo()),
                &Launchers::scan_dirs(&config().roots, &manifest(), &["game1".to_string()]),
                &filter,
                None,
                &ignored,
                &ToggledRegistry::default(),
                None,
                &[],
                false,
                &Default::default(),
                ONLY_CONSTRUCTIVE,
                &Default::default(),
            ),
        );
    }

    #[test]
    fn can_scan_game_for_backup_with_file_matches_and_toggled_directory() {
        let mut filter = BackupFilter::default();
        let ignored = ToggledPaths::new(btree_map! {
            s("game1"): btree_map! {
                StrictPath::new(format!("{}\\tests/root1/game1/subdir", repo())): false
            }
        });
        let found = hash_map! {
            format!("{}/tests/root1/game1/subdir/file2.txt", repo()).into(): ScannedFile::new(2, "9d891e731f75deae56884d79e9816736b7488080").change_new().ignored(),
            format!("{}/tests/root2/game1/file1.txt", repo()).into(): ScannedFile::new(1, "3a52ce780950d4d969792a2559cd519d7ee8c727").change_new(),
        };

        filter.build_globs();
        assert_eq!(
            ScanInfo {
                game_name: s("game1"),
                found_files: found,
                found_registry_keys: hash_map! {},
                ..Default::default()
            },
            scan_game_for_backup(
                &manifest().0["game1"],
                "game1",
                &config().roots,
                &StrictPath::new(repo()),
                &Launchers::scan_dirs(&config().roots, &manifest(), &["game1".to_string()]),
                &filter,
                None,
                &ignored,
                &ToggledRegistry::default(),
                None,
                &[],
                false,
                &Default::default(),
                ONLY_CONSTRUCTIVE,
                &Default::default(),
            ),
        );
    }

    #[test]
    fn can_scan_game_for_backup_with_file_matches_and_toggled_file() {
        let mut filter = BackupFilter::default();
        let ignored = ToggledPaths::new(btree_map! {
            s("game1"): btree_map! {
                StrictPath::new(format!("{}\\tests/root1/game1/subdir/file2.txt", repo())): false
            }
        });
        let found = hash_map! {
            format!("{}/tests/root1/game1/subdir/file2.txt", repo()).into(): ScannedFile::new(2, "9d891e731f75deae56884d79e9816736b7488080").change_new().ignored(),
            format!("{}/tests/root2/game1/file1.txt", repo()).into(): ScannedFile::new(1, "3a52ce780950d4d969792a2559cd519d7ee8c727").change_new(),
        };

        filter.build_globs();
        assert_eq!(
            ScanInfo {
                game_name: s("game1"),
                found_files: found,
                found_registry_keys: hash_map! {},
                ..Default::default()
            },
            scan_game_for_backup(
                &manifest().0["game1"],
                "game1",
                &config().roots,
                &StrictPath::new(repo()),
                &Launchers::scan_dirs(&config().roots, &manifest(), &["game1".to_string()]),
                &filter,
                None,
                &ignored,
                &ToggledRegistry::default(),
                None,
                &[],
                false,
                &Default::default(),
                ONLY_CONSTRUCTIVE,
                &Default::default(),
            ),
        );
    }

    #[test]
    fn can_scan_game_for_backup_matches_previous_wine_redirect_target() {
        let current_path = StrictPath::new(format!("{}/tests/wine-prefix/drive_c/users/anyone/data.txt", repo()));
        let previous_source = StrictPath::new("/old-prefix/drive_c/users/steamuser/data.txt");
        let previous = LatestBackup {
            scan: ScanInfo {
                found_files: hash_map! {
                    StrictPath::new("/backup/game4/file.dat"): ScannedFile {
                        size: 0,
                        hash: EMPTY_HASH.to_string(),
                        original_path: Some(previous_source.clone()),
                        ignored: false,
                        change: ScanChange::Unknown,
                        container: None,
                        redirected: Some(current_path.clone()),
                        tags: Default::default(),
                    },
                },
                ..Default::default()
            },
            when: chrono::Utc::now(),
            registry_content: None,
        };

        let scan = scan_game_for_backup(
            &manifest().0["game4"],
            "game4",
            &config().roots,
            &StrictPath::new(repo()),
            &Launchers::scan_dirs(&config().roots, &manifest(), &["game4".to_string()]),
            &BackupFilter::default(),
            Some(&StrictPath::new(format!("{}/tests/wine-prefix", repo()))),
            &ToggledPaths::default(),
            &ToggledRegistry::default(),
            Some(&previous),
            &[],
            false,
            &Default::default(),
            ONLY_CONSTRUCTIVE,
            &Default::default(),
        );

        assert_eq!(
            Some(ScanChange::Same),
            scan.found_files.get(&current_path).map(|file| file.change)
        );
        assert!(!scan.found_files.contains_key(&previous_source));
    }

    #[test]
    fn can_scan_game_for_backup_matches_previous_user_redirect_key() {
        let live_path = StrictPath::new(format!("{}/tests/root2/game1/file1.txt", repo()));
        let stored_path = StrictPath::new("/redirected/file1.txt");
        let previous = LatestBackup {
            scan: ScanInfo {
                found_files: hash_map! {
                    StrictPath::new("/backup/game1/file1.txt"): ScannedFile {
                        size: 1,
                        hash: "3a52ce780950d4d969792a2559cd519d7ee8c727".to_string(),
                        original_path: Some(stored_path.clone()),
                        ignored: false,
                        change: ScanChange::Unknown,
                        container: None,
                        redirected: None,
                        tags: Default::default(),
                    },
                },
                ..Default::default()
            },
            when: chrono::Utc::now(),
            registry_content: None,
        };

        let scan = scan_game_for_backup(
            &manifest().0["game1"],
            "game1",
            &config().roots,
            &StrictPath::new(repo()),
            &Launchers::scan_dirs(&config().roots, &manifest(), &["game1".to_string()]),
            &BackupFilter::default(),
            None,
            &ToggledPaths::default(),
            &ToggledRegistry::default(),
            Some(&previous),
            &[RedirectConfig {
                kind: RedirectKind::Backup,
                source: live_path.clone(),
                target: stored_path,
            }],
            false,
            &Default::default(),
            ONLY_CONSTRUCTIVE,
            &Default::default(),
        );

        assert_eq!(
            Some(ScanChange::Same),
            scan.found_files.get(&live_path).map(|file| file.change)
        );
    }

    #[test]
    #[cfg(target_os = "windows")]
    fn can_scan_game_for_backup_with_registry_matches_on_leaf_key_with_values() {
        assert_eq!(
            ScanInfo {
                game_name: s("game3"),
                found_files: hash_map! {},
                found_registry_keys: hash_map! {
                    "HKEY_CURRENT_USER/Software/Ludusavi/game3".into(): ScannedRegistry::new().change_as(ScanChange::New)
                        .with_value_new("binary")
                        .with_value_new("dword")
                        .with_value_new("expandSz")
                        .with_value_new("multiSz")
                        .with_value_new("qword")
                        .with_value_new("sz")
                },
                dumped_registry: Some(registry::Hives(btree_map! {
                    r"HKEY_CURRENT_USER".into(): registry::Keys(btree_map! {
                        r"Software\Ludusavi\game3".into(): registry::Entries(btree_map! {
                            "binary".into(): registry::Entry::Binary(vec![65]),
                            "dword".into(): registry::Entry::Dword(1),
                            "expandSz".into(): registry::Entry::ExpandSz("baz".to_string()),
                            "multiSz".into(): registry::Entry::MultiSz("bar".to_string()),
                            "qword".into(): registry::Entry::Qword(2),
                            "sz".into(): registry::Entry::Sz("foo".to_string()),
                        }),
                    })
                })),
                ..Default::default()
            },
            scan_game_for_backup(
                &manifest().0["game3"],
                "game3",
                &config().roots,
                &StrictPath::new(repo()),
                &Launchers::scan_dirs(&config().roots, &manifest(), &["game3".to_string()]),
                &BackupFilter::default(),
                None,
                &ToggledPaths::default(),
                &ToggledRegistry::default(),
                None,
                &[],
                false,
                &Default::default(),
                ONLY_CONSTRUCTIVE,
                &Default::default(),
            ),
        );
    }

    #[test]
    #[cfg(target_os = "windows")]
    fn can_scan_game_for_backup_with_registry_matches_on_parent_key_without_values() {
        assert_eq!(
            ScanInfo {
                game_name: s("game3-outer"),
                found_files: hash_map! {},
                found_registry_keys: hash_map! {
                    "HKEY_CURRENT_USER/Software/Ludusavi".into(): ScannedRegistry::new().change_as(ScanChange::New),
                    "HKEY_CURRENT_USER/Software/Ludusavi/game3".into(): ScannedRegistry::new().change_as(ScanChange::New)
                        .with_value_new("binary")
                        .with_value_new("dword")
                        .with_value_new("expandSz")
                        .with_value_new("multiSz")
                        .with_value_new("qword")
                        .with_value_new("sz"),
                    "HKEY_CURRENT_USER/Software/Ludusavi/invalid".into(): ScannedRegistry::new().change_as(ScanChange::New)
                        .with_value_new("dword"),
                    "HKEY_CURRENT_USER/Software/Ludusavi/other".into(): ScannedRegistry::new().change_as(ScanChange::New),
                },
                dumped_registry: Some(registry::Hives(btree_map! {
                    r"HKEY_CURRENT_USER".into(): registry::Keys(btree_map! {
                        r"Software\Ludusavi".into(): registry::Entries(btree_map! {}),
                        r"Software\Ludusavi\game3".into(): registry::Entries(btree_map! {
                            "binary".into(): registry::Entry::Binary(vec![65]),
                            "dword".into(): registry::Entry::Dword(1),
                            "expandSz".into(): registry::Entry::ExpandSz("baz".to_string()),
                            "multiSz".into(): registry::Entry::MultiSz("bar".to_string()),
                            "qword".into(): registry::Entry::Qword(2),
                            "sz".into(): registry::Entry::Sz("foo".to_string()),
                        }),
                        r"Software\Ludusavi\invalid".into(): registry::Entries(btree_map! {
                            "dword".into(): registry::Entry::Raw { kind: registry::RegistryKind::Dword, data: vec![0, 0, 0, 0, 0, 0, 0, 0] },
                        }),
                        r"Software\Ludusavi\other".into(): registry::Entries(btree_map! {}),
                    })
                })),
                ..Default::default()
            },
            scan_game_for_backup(
                &manifest().0["game3-outer"],
                "game3-outer",
                &config().roots,
                &StrictPath::new(repo()),
                &Launchers::scan_dirs(&config().roots, &manifest(), &["game3-outer".to_string()]),
                &BackupFilter::default(),
                None,
                &ToggledPaths::default(),
                &ToggledRegistry::default(),
                None,
                &[],
                false,
                &Default::default(),
                ONLY_CONSTRUCTIVE,
                &Default::default(),
            ),
        );
    }

    #[test]
    #[cfg(target_os = "windows")]
    fn can_scan_game_for_backup_with_registry_matches_and_ignores() {
        let cases = vec![
            (
                BackupFilter {
                    ignored_registry: vec![
                        RegistryItem::new(s("HKEY_CURRENT_USER\\Software/Ludusavi/invalid")),
                        RegistryItem::new(s("HKEY_CURRENT_USER\\Software/Ludusavi/other")),
                    ],
                    ..Default::default()
                },
                ToggledRegistry::default(),
                hash_map! {
                    "HKEY_CURRENT_USER/Software/Ludusavi".into(): ScannedRegistry::new().change_as(ScanChange::New),
                    "HKEY_CURRENT_USER/Software/Ludusavi/game3".into(): ScannedRegistry::new().change_as(ScanChange::New)
                        .with_value_new("binary")
                        .with_value_new("dword")
                        .with_value_new("expandSz")
                        .with_value_new("multiSz")
                        .with_value_new("qword")
                        .with_value_new("sz"),
                },
                Some(registry::Hives(btree_map! {
                    r"HKEY_CURRENT_USER".into(): registry::Keys(btree_map! {
                        r"Software\Ludusavi".into(): registry::Entries(btree_map! {}),
                        r"Software\Ludusavi\game3".into(): registry::Entries(btree_map! {
                            "binary".into(): registry::Entry::Binary(vec![65]),
                            "dword".into(): registry::Entry::Dword(1),
                            "expandSz".into(): registry::Entry::ExpandSz("baz".to_string()),
                            "multiSz".into(): registry::Entry::MultiSz("bar".to_string()),
                            "qword".into(): registry::Entry::Qword(2),
                            "sz".into(): registry::Entry::Sz("foo".to_string()),
                        }),
                    })
                })),
            ),
            (
                BackupFilter::default(),
                ToggledRegistry::new(btree_map! {
                    s("game3-outer"): btree_map! {
                        RegistryItem::new(s("HKEY_CURRENT_USER\\Software/Ludusavi")): ToggledRegistryEntry::Key(false)
                    }
                }),
                hash_map! {
                    "HKEY_CURRENT_USER/Software/Ludusavi".into(): ScannedRegistry::new().ignored().change_as(ScanChange::New),
                    "HKEY_CURRENT_USER/Software/Ludusavi/game3".into():  ScannedRegistry::new().ignored().change_as(ScanChange::New)
                        .with_value("binary", ScanChange::New, true)
                        .with_value("dword", ScanChange::New, true)
                        .with_value("expandSz", ScanChange::New, true)
                        .with_value("multiSz", ScanChange::New, true)
                        .with_value("qword", ScanChange::New, true)
                        .with_value("sz", ScanChange::New, true),
                    "HKEY_CURRENT_USER/Software/Ludusavi/invalid".into(): ScannedRegistry::new().ignored().change_as(ScanChange::New)
                        .with_value("dword", ScanChange::New, true),
                    "HKEY_CURRENT_USER/Software/Ludusavi/other".into(): ScannedRegistry::new().ignored().change_as(ScanChange::New),
                },
                None,
            ),
            (
                BackupFilter::default(),
                ToggledRegistry::new(btree_map! {
                    s("game3-outer"): btree_map! {
                        RegistryItem::new(s("HKEY_CURRENT_USER\\Software/Ludusavi/game3")): ToggledRegistryEntry::Complex {
                            key: None,
                            values: btree_map! {
                                s("qword"): false,
                            },
                        },
                        RegistryItem::new(s("HKEY_CURRENT_USER\\Software/Ludusavi/other")): ToggledRegistryEntry::Key(false),
                    }
                }),
                hash_map! {
                    "HKEY_CURRENT_USER/Software/Ludusavi".into(): ScannedRegistry::new().change_as(ScanChange::New),
                    "HKEY_CURRENT_USER/Software/Ludusavi/game3".into(): ScannedRegistry::new().change_as(ScanChange::New)
                        .with_value_new("binary")
                        .with_value_new("dword")
                        .with_value_new("expandSz")
                        .with_value_new("multiSz")
                        .with_value("qword", ScanChange::New, true)
                        .with_value_new("sz"),
                    "HKEY_CURRENT_USER/Software/Ludusavi/invalid".into(): ScannedRegistry::new().change_as(ScanChange::New)
                        .with_value_new("dword"),
                    "HKEY_CURRENT_USER/Software/Ludusavi/other".into(): ScannedRegistry::new().ignored().change_as(ScanChange::New),
                },
                Some(registry::Hives(btree_map! {
                    r"HKEY_CURRENT_USER".into(): registry::Keys(btree_map! {
                        r"Software\Ludusavi".into(): registry::Entries(btree_map! {}),
                        r"Software\Ludusavi\game3".into(): registry::Entries(btree_map! {
                            "binary".into(): registry::Entry::Binary(vec![65]),
                            "dword".into(): registry::Entry::Dword(1),
                            "expandSz".into(): registry::Entry::ExpandSz("baz".to_string()),
                            "multiSz".into(): registry::Entry::MultiSz("bar".to_string()),
                            "sz".into(): registry::Entry::Sz("foo".to_string()),
                        }),
                        r"Software\Ludusavi\invalid".into(): registry::Entries(btree_map! {
                            "dword".into(): registry::Entry::Raw { kind: registry::RegistryKind::Dword, data: vec![0, 0, 0, 0, 0, 0, 0, 0] },
                        }),
                    })
                })),
            ),
        ];

        for (filter, ignored, found, dumped_registry) in cases {
            assert_eq!(
                ScanInfo {
                    game_name: s("game3-outer"),
                    found_files: hash_map! {},
                    found_registry_keys: found,
                    dumped_registry,
                    ..Default::default()
                },
                scan_game_for_backup(
                    &manifest().0["game3-outer"],
                    "game3-outer",
                    &config().roots,
                    &StrictPath::new(repo()),
                    &Launchers::scan_dirs(&config().roots, &manifest(), &["game1".to_string()]),
                    &filter,
                    None,
                    &ToggledPaths::default(),
                    &ignored,
                    None,
                    &[],
                    false,
                    &Default::default(),
                    ONLY_CONSTRUCTIVE,
                    &Default::default(),
                ),
            );
        }
    }

    #[test]
    #[cfg(target_os = "windows")]
    fn can_scan_game_for_backup_with_registry_diff_against_previous_backup() {
        let previous = LatestBackup {
            scan: ScanInfo::default(),
            when: chrono::Utc::now(),
            registry_content: Some(registry::Hives(btree_map! {
                s("HKEY_CURRENT_USER"): registry::Keys(btree_map! {
                    s("Software\\Ludusavi"): registry::Entries::default(),
                    s("Software\\Ludusavi\\game3"): registry::Entries(btree_map! {
                        s("sz"): registry::Entry::Sz(s("foo")),
                        s("dword"): registry::Entry::Dword(999),
                        s("removedVal"): registry::Entry::Dword(7),
                    }),
                    s("Software\\Ludusavi\\removedKey"): registry::Entries(btree_map! {
                        s("gone"): registry::Entry::Sz(s("bye")),
                    }),
                }),
            })),
        };

        let scan = scan_game_for_backup(
            &manifest().0["game3-outer"],
            "game3-outer",
            &config().roots,
            &StrictPath::new(repo()),
            &Launchers::scan_dirs(&config().roots, &manifest(), &["game3-outer".to_string()]),
            &BackupFilter::default(),
            None,
            &ToggledPaths::default(),
            &ToggledRegistry::default(),
            Some(&previous),
            &[],
            false,
            &Default::default(),
            ONLY_CONSTRUCTIVE,
            &Default::default(),
        );

        assert_eq!(
            hash_map! {
                "HKEY_CURRENT_USER/Software/Ludusavi".into(): ScannedRegistry::new().change_as(ScanChange::Same),
                "HKEY_CURRENT_USER/Software/Ludusavi/game3".into(): ScannedRegistry::new()
                    .change_as(ScanChange::Same)
                    .with_value("binary", ScanChange::New, false)
                    .with_value("dword", ScanChange::Different, false)
                    .with_value("expandSz", ScanChange::New, false)
                    .with_value("multiSz", ScanChange::New, false)
                    .with_value("qword", ScanChange::New, false)
                    .with_value("sz", ScanChange::Same, false)
                    .with_value("removedVal", ScanChange::Removed, false),
                "HKEY_CURRENT_USER/Software/Ludusavi/invalid".into(): ScannedRegistry::new()
                    .change_as(ScanChange::New)
                    .with_value_new("dword"),
                "HKEY_CURRENT_USER/Software/Ludusavi/other".into(): ScannedRegistry::new()
                    .change_as(ScanChange::New),
                "HKEY_CURRENT_USER/Software/Ludusavi/removedKey".into(): ScannedRegistry::new()
                    .change_as(ScanChange::Removed),
            },
            scan.found_registry_keys,
        );
        assert!(scan.has_backups);
        let dumped = scan.dumped_registry.unwrap();
        let hkcu = &dumped.0["HKEY_CURRENT_USER"].0;
        assert!(!hkcu.contains_key("Software\\Ludusavi\\removedKey"));
        assert!(!hkcu["Software\\Ludusavi\\game3"].0.contains_key("removedVal"));
        assert_eq!(
            Some(&registry::Entry::Dword(1)),
            hkcu["Software\\Ludusavi\\game3"].0.get("dword"),
        );
    }

    #[test]
    #[cfg(target_os = "windows")]
    fn can_scan_game_for_backup_with_registry_hklm_virtualstore_candidates() {
        let vs_key = registry::win::TempRegKey::under_hkcu(
            "Software\\Classes\\VirtualStore\\MACHINE\\SOFTWARE\\LudusaviTest",
            "hklm-expand",
        );
        let unique_leaf = vs_key.subkey.rsplit('\\').next().unwrap().to_string();
        let vs_wow_subkey =
            format!("Software\\Classes\\VirtualStore\\MACHINE\\SOFTWARE\\Wow6432Node\\LudusaviTest\\{unique_leaf}");
        let vs_wow_guard = registry::win::TempRegKey::at_hkcu(vs_wow_subkey.clone());

        let live = registry::Hives(btree_map! {
            s("HKEY_CURRENT_USER"): registry::Keys(btree_map! {
                vs_key.subkey.clone(): registry::Entries(btree_map! {
                    s("a"): registry::Entry::Dword(1),
                }),
                vs_wow_subkey.clone(): registry::Entries(btree_map! {
                    s("b"): registry::Entry::Dword(2),
                }),
            }),
        });
        live.restore("hklm-game", &ToggledRegistry::default()).unwrap();

        let game = Manifest::load_from_string(&format!(
            r#"
            hklm-game:
              registry:
                HKEY_LOCAL_MACHINE/SOFTWARE/LudusaviTest/{unique_leaf}: {{}}
            "#
        ))
        .unwrap()
        .0
        .remove("hklm-game")
        .unwrap();

        let scan = scan_game_for_backup(
            &game,
            "hklm-game",
            &[],
            &StrictPath::new(repo()),
            &Launchers::default(),
            &BackupFilter::default(),
            None,
            &ToggledPaths::default(),
            &ToggledRegistry::default(),
            None,
            &[],
            false,
            &Default::default(),
            ONLY_CONSTRUCTIVE,
            &Default::default(),
        );

        assert_eq!(
            hash_map! {
                vs_key.item(None): ScannedRegistry::new()
                    .change_as(ScanChange::New)
                    .with_value_new("a"),
                vs_wow_guard.item(None): ScannedRegistry::new()
                    .change_as(ScanChange::New)
                    .with_value_new("b"),
            },
            scan.found_registry_keys,
        );
    }

    #[test]
    fn can_scan_game_for_backup_with_exact_exclusions() {
        let mut filter = BackupFilter {
            ignored_paths: vec![format!("{}/tests/root1/game1/subdir/file2.txt", repo()).into()],
            ..Default::default()
        };
        filter.build_globs();

        assert_eq!(
            ScanInfo {
                game_name: s("game1"),
                found_files: hash_map! {
                    format!("{}/tests/root2/game1/file1.txt", repo()).into(): ScannedFile::new(1, "3a52ce780950d4d969792a2559cd519d7ee8c727").change_new(),
                },
                found_registry_keys: hash_map! {},
                ..Default::default()
            },
            scan_game_for_backup(
                &manifest().0["game1"],
                "game1",
                &config().roots,
                &StrictPath::new(repo()),
                &Launchers::scan_dirs(&config().roots, &manifest(), &["game1".to_string()]),
                &filter,
                None,
                &ToggledPaths::default(),
                &ToggledRegistry::default(),
                None,
                &[],
                false,
                &Default::default(),
                ONLY_CONSTRUCTIVE,
                &Default::default(),
            ),
        );
    }

    #[test]
    fn can_scan_game_for_backup_with_glob_exclusions() {
        let mut filter = BackupFilter {
            ignored_paths: vec!["**/*2.txt".into()],
            ..Default::default()
        };
        filter.build_globs();

        assert_eq!(
            ScanInfo {
                game_name: s("game1"),
                found_files: hash_map! {
                    format!("{}/tests/root2/game1/file1.txt", repo()).into(): ScannedFile::new(1, "3a52ce780950d4d969792a2559cd519d7ee8c727").change_new(),
                },
                found_registry_keys: hash_map! {},
                ..Default::default()
            },
            scan_game_for_backup(
                &manifest().0["game1"],
                "game1",
                &config().roots,
                &StrictPath::new(repo()),
                &Launchers::scan_dirs(&config().roots, &manifest(), &["game1".to_string()]),
                &filter,
                None,
                &ToggledPaths::default(),
                &ToggledRegistry::default(),
                None,
                &[],
                false,
                &Default::default(),
                ONLY_CONSTRUCTIVE,
                &Default::default(),
            ),
        );
    }

    #[test]
    fn can_scan_game_for_backup_with_game_specific_root() {
        let title = "by-title-1".to_string();

        let manifest = Manifest::load_from_string(&format!(
            r#"
            {title}:
              files:
                <root>/save.txt: {{}}
              installDir:
                by-install-1: {{}}
            "#
        ))
        .unwrap();

        let roots = &[Root::new(
            format!("{}/tests/root-by-game/<game>", repo()),
            Store::OtherHome,
        )];
        assert_eq!(
            ScanInfo {
                game_name: title.clone(),
                found_files: hash_map! {
                    format!("{}/tests/root-by-game/by-title-1/save.txt", repo()).into(): ScannedFile::new(0, EMPTY_HASH).change_new(),
                    format!("{}/tests/root-by-game/by-install-1/save.txt", repo()).into(): ScannedFile::new(0, EMPTY_HASH).change_new(),
                },
                ..Default::default()
            },
            scan_game_for_backup(
                &manifest.0[&title],
                &title,
                roots,
                &StrictPath::new(repo()),
                &Launchers::scan_dirs(roots, &manifest, std::slice::from_ref(&title)),
                &BackupFilter::default(),
                None,
                &ToggledPaths::default(),
                &ToggledRegistry::default(),
                None,
                &[],
                false,
                &Default::default(),
                ONLY_CONSTRUCTIVE,
                &Default::default(),
            ),
        );
    }

    #[test]
    fn wine_prefixes_with_included_files_includes_steam_compatdata() {
        let tmp = tempfile::tempdir().unwrap();
        let pfx = tmp.path().join("steamapps/compatdata/4000000001/pfx");
        std::fs::create_dir_all(pfx.join("drive_c/users/steamuser/AppData/Roaming/game")).unwrap();
        std::fs::File::create(pfx.join("system.reg")).unwrap();
        let save = StrictPath::from(pfx.join("drive_c/users/steamuser/AppData/Roaming/game/save.dat"));
        let root = Root::new(StrictPath::from(tmp.path()), Store::Steam);
        let shortcut = SteamShortcut {
            id: 4000000001,
            start_dir: None,
            exe: None,
        };

        assert_eq!(
            vec![StrictPath::from(tmp.path()).joined("steamapps/compatdata/4000000001/pfx")],
            wine_prefixes_with_included_files(
                &Game::default(),
                "game",
                &[root],
                &Launchers::default(),
                None,
                Some(&shortcut),
                &hash_map! { save: ScannedFile::new(0, EMPTY_HASH).change_new() },
            )
        );
    }

    #[test]
    fn wine_prefixes_with_included_files_includes_other_wine_root() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("drive_c/users/wineuser/AppData/Roaming/game")).unwrap();
        std::fs::File::create(tmp.path().join("system.reg")).unwrap();
        let save = StrictPath::from(tmp.path().join("drive_c/users/wineuser/AppData/Roaming/game/save.dat"));
        let root = Root::new(StrictPath::from(tmp.path()), Store::OtherWine);

        assert_eq!(
            vec![StrictPath::from(tmp.path())],
            wine_prefixes_with_included_files(
                &Game::default(),
                "game",
                &[root],
                &Launchers::default(),
                None,
                None,
                &hash_map! { save: ScannedFile::new(0, EMPTY_HASH).change_new() },
            )
        );
    }

    #[cfg(unix)]
    #[test]
    fn wine_prefixes_with_included_files_resolves_symlinked_prefix() {
        let tmp = tempfile::tempdir().unwrap();
        let real_prefix = tmp.path().join("real/pfx");
        std::fs::create_dir_all(real_prefix.join("drive_c/users/steamuser/AppData/Roaming/game")).unwrap();
        std::fs::File::create(real_prefix.join("system.reg")).unwrap();

        let link_root = tmp.path().join("link");
        std::os::unix::fs::symlink(tmp.path().join("real"), &link_root).unwrap();

        let canonical_prefix = StrictPath::from(real_prefix.as_path())
            .interpreted()
            .unwrap()
            .rendered();
        let save = canonical_prefix.joined("drive_c/users/steamuser/AppData/Roaming/game/save.dat");
        let symlinked_prefix = StrictPath::from(link_root.join("pfx"));

        assert_eq!(
            vec![canonical_prefix],
            wine_prefixes_with_included_files(
                &Game::default(),
                "game",
                &[],
                &Launchers::default(),
                Some(&symlinked_prefix),
                None,
                &hash_map! { save: ScannedFile::new(0, EMPTY_HASH).change_new() },
            )
        );
    }

    #[test]
    fn game_file_target_redirect_wine_false_preserves_behavior() {
        // With redirect_wine=false, no redirects generated even on restore.
        assert_eq!(
            None,
            game_file_target(
                &StrictPath::new("/home/user/prefix/drive_c/users/user/Documents/game/save.dat"),
                &[],
                false,
                ScanKind::Restore,
                None,
                None,
            )
        );
    }

    #[test]
    fn game_file_target_redirect_wine_on_backup_is_noop() {
        // On backup, Wine redirect is not applied (store absolute path).
        let sem = wine_semantics("/home/user/prefix");
        assert_eq!(
            None,
            game_file_target(
                &StrictPath::new("/home/user/prefix/drive_c/users/user/Documents/game/save.dat"),
                &[],
                false,
                ScanKind::Backup,
                Some(&sem),
                None,
            )
        );
    }

    #[test]
    fn game_file_target_redirect_wine_restore_linux_to_windows() {
        // Linux/Wine backup → Windows restore
        let sem = wine_semantics("/home/user/prefix");
        let kf = semantic::KnownFolders {
            documents: Some("C:/Users/Alice/Documents".to_string()),
            ..Default::default()
        };
        let ctx = semantic::Wine {
            detected: true,
            preferred_prefix: None,
            known_folders: Some(kf),
        };
        let result = game_file_target(
            &StrictPath::new("/home/user/prefix/drive_c/users/wineuser/Documents/game/save.dat"),
            &[],
            false,
            ScanKind::Restore,
            Some(&sem),
            Some(&ctx),
        );
        assert!(result.is_some(), "should generate redirect from Wine to Windows");
        let path = result.unwrap();
        assert!(
            path.raw().contains("C:/Users/Alice/Documents"),
            "should redirect to Windows Documents: {}",
            path.raw()
        );
        assert!(
            path.raw().contains("game/save.dat"),
            "should preserve relative path: {}",
            path.raw()
        );
    }

    #[test]
    fn game_file_target_redirect_wine_restore_windows_to_linux() {
        // Windows backup → Linux/Wine restore via heuristic detection.
        // No Wine directory in semantics — the heuristic detects "Documents" in the path.
        let sem = BackupSemantics::default();
        let prefix = semantic::Prefix {
            path: StrictPath::new("/home/user/new-prefix".to_string()),
            wine_user: "wineuser".to_string(),
        };
        let ctx = semantic::Wine {
            detected: true,
            preferred_prefix: Some(prefix),
            known_folders: None,
        };
        let result = game_file_target(
            &StrictPath::new("C:/Users/Alice/Documents/game/save.dat"),
            &[],
            false,
            ScanKind::Restore,
            Some(&sem),
            Some(&ctx),
        );
        assert!(result.is_some(), "should generate redirect from Windows to Wine");
        let path = result.unwrap();
        assert!(
            path.raw().contains("/home/user/new-prefix"),
            "should redirect to preferred prefix: {}",
            path.raw()
        );
        assert!(
            path.raw().contains("drive_c/users/wineuser"),
            "should map through Wine prefix structure: {}",
            path.raw()
        );
        assert!(
            path.raw().contains("Documents/game/save.dat"),
            "should include Documents folder in path: {}",
            path.raw()
        );
    }

    #[test]
    fn game_file_target_redirect_wine_restore_windows_drive_c_to_linux() {
        let prefix = semantic::Prefix {
            path: StrictPath::new("/home/user/prefix"),
            wine_user: "wineuser".to_string(),
        };
        let ctx = semantic::Wine {
            detected: true,
            preferred_prefix: Some(prefix),
            known_folders: None,
        };

        let result = game_file_target(
            &StrictPath::new("C:/Program Files/Game/save.dat"),
            &[],
            false,
            ScanKind::Restore,
            Some(&BackupSemantics::default()),
            Some(&ctx),
        );

        assert_eq!(
            Some(StrictPath::new("/home/user/prefix/drive_c/Program Files/Game/save.dat")),
            result,
        );
    }

    #[test]
    fn game_file_target_redirect_wine_restore_other_windows_drive_requires_existing_wine_drive() {
        let tmp = tempfile::tempdir().unwrap();
        let prefix = StrictPath::new(tmp.path().to_string_lossy().to_string());
        let ctx = semantic::Wine {
            detected: true,
            preferred_prefix: Some(semantic::Prefix {
                path: prefix.clone(),
                wine_user: "wineuser".to_string(),
            }),
            known_folders: None,
        };

        assert_eq!(
            None,
            game_file_target(
                &StrictPath::new("D:/Game/save.dat"),
                &[],
                false,
                ScanKind::Restore,
                Some(&BackupSemantics::default()),
                Some(&ctx),
            ),
        );

        std::fs::create_dir(prefix.joined("drive_d").as_std_path_buf().unwrap()).unwrap();
        assert_eq!(
            Some(StrictPath::new(format!("{}/drive_d/Game/save.dat", prefix.raw()))),
            game_file_target(
                &StrictPath::new("D:/Game/save.dat"),
                &[],
                false,
                ScanKind::Restore,
                Some(&BackupSemantics::default()),
                Some(&ctx),
            ),
        );
    }

    #[test]
    fn game_file_target_redirect_wine_restore_nested_prefix_to_windows() {
        let sem = BackupSemantics {
            directories: btree_map! {
                "/home/deck/prefix".to_string(): DirectorySemantics { kind: SemanticDirKind::Wine },
                "/home/deck/prefix/pfx".to_string(): DirectorySemantics { kind: SemanticDirKind::Wine },
            },
        };
        let ctx = semantic::Wine {
            detected: true,
            preferred_prefix: None,
            known_folders: Some(semantic::KnownFolders {
                app_data: Some("C:/Users/Alice/AppData/Roaming".to_string()),
                ..Default::default()
            }),
        };
        assert_eq!(
            Some(StrictPath::new("C:/Users/Alice/AppData/Roaming/game/save.dat")),
            game_file_target(
                &StrictPath::new("/home/deck/prefix/pfx/drive_c/users/steamuser/AppData/Roaming/game/save.dat"),
                &[],
                false,
                ScanKind::Restore,
                Some(&sem),
                Some(&ctx),
            )
        );
    }

    #[test]
    fn game_file_target_redirect_wine_no_prefix_returns_none() {
        let sem = wine_semantics("/some/other/prefix");
        let ctx = semantic::Wine {
            detected: true,
            preferred_prefix: None,
            known_folders: Some(semantic::KnownFolders::default()),
        };
        assert_eq!(
            None,
            game_file_target(
                &StrictPath::new("/home/user/prefix/drive_c/users/user/Documents/game/save.dat"),
                &[],
                false,
                ScanKind::Restore,
                Some(&sem),
                Some(&ctx),
            )
        );
    }

    #[test]
    fn game_file_target_redirect_wine_user_redirects_take_priority() {
        // User-configured redirects take precedence over Wine redirect.
        let sem = wine_semantics("/home/user/prefix");
        let ctx = semantic::Wine {
            detected: true,
            preferred_prefix: None,
            known_folders: Some(semantic::KnownFolders {
                documents: Some("C:/Users/Alice/Documents".to_string()),
                ..Default::default()
            }),
        };
        let result = game_file_target(
            &StrictPath::new("/home/user/prefix/drive_c/users/user/Documents/game/save.dat"),
            &[RedirectConfig {
                kind: RedirectKind::Restore,
                source: StrictPath::new("/home/user/prefix/drive_c/users/user/Documents/game/save.dat"),
                target: StrictPath::new("/custom/target/save.dat"),
            }],
            false,
            ScanKind::Restore,
            Some(&sem),
            Some(&ctx),
        );
        // User redirect should win.
        assert_eq!(result, Some(StrictPath::new("/custom/target/save.dat")));
    }

    // ── Real-path integration tests using Steam Deck / Proton backup data ──

    #[test]
    fn real_path_hades_wine_to_windows() {
        // Real Hades backup from Steam Deck with Proton.
        // Stored path: .../pfx/drive_c/users/steamuser/Documents/Saved Games/Hades/Profile1.sav
        // Expected Windows restore: C:/Users/Alice/Documents/Saved Games/Hades/Profile1.sav
        let prefix_path = "/home/deck/.local/share/Steam/steamapps/compatdata/1145360/pfx";
        let stored = format!(
            "{}/drive_c/users/steamuser/Documents/Saved Games/Hades/Profile1.sav",
            prefix_path
        );

        let sem = wine_semantics(prefix_path);
        let kf = semantic::KnownFolders {
            documents: Some("C:/Users/Alice/Documents".to_string()),
            saved_games: Some("C:/Users/Alice/Saved Games".to_string()),
            ..Default::default()
        };
        let ctx = semantic::Wine {
            detected: true,
            preferred_prefix: None,
            known_folders: Some(kf),
        };
        let result = game_file_target(
            &StrictPath::new(&stored),
            &[],
            false,
            ScanKind::Restore,
            Some(&sem),
            Some(&ctx),
        );
        assert!(result.is_some(), "Hades Wine→Windows should produce a redirect");
        let path = result.unwrap();
        // The file is under "Documents/Saved Games/Hades/" so it maps to WinDocuments.
        assert_eq!(
            path.raw(),
            "C:/Users/Alice/Documents/Saved Games/Hades/Profile1.sav",
            "Hades: should map to Windows Documents path"
        );
    }

    #[test]
    fn real_path_cuphead_appdata_roaming_wine_to_windows() {
        // Real Cuphead backup: AppData/Roaming path.
        let prefix_path = "/home/deck/.local/share/Steam/steamapps/compatdata/268910/pfx";
        let stored = format!(
            "{}/drive_c/users/steamuser/AppData/Roaming/Cuphead/cuphead_player_data_v1_slot_0.sav",
            prefix_path
        );

        let sem = wine_semantics(prefix_path);
        let kf = semantic::KnownFolders {
            app_data: Some("C:/Users/Alice/AppData/Roaming".to_string()),
            ..Default::default()
        };
        let ctx = semantic::Wine {
            detected: true,
            preferred_prefix: None,
            known_folders: Some(kf),
        };
        let result = game_file_target(
            &StrictPath::new(&stored),
            &[],
            false,
            ScanKind::Restore,
            Some(&sem),
            Some(&ctx),
        );
        assert!(
            result.is_some(),
            "Cuphead AppData/Roaming Wine→Windows should produce a redirect"
        );
        let path = result.unwrap();
        assert_eq!(
            path.raw(),
            "C:/Users/Alice/AppData/Roaming/Cuphead/cuphead_player_data_v1_slot_0.sav",
            "Cuphead: should map to Windows AppData/Roaming path"
        );
    }

    #[test]
    fn real_path_cuphead_local_appdata_low_wine_to_windows() {
        // Real Cuphead backup: AppData/LocalLow path.
        let prefix_path = "/home/deck/.local/share/Steam/steamapps/compatdata/268910/pfx";
        let stored = format!(
            "{}/drive_c/users/steamuser/AppData/LocalLow/Studio MDHR/Cuphead/output_log.txt",
            prefix_path
        );

        let sem = wine_semantics(prefix_path);
        let kf = semantic::KnownFolders {
            local_low_app_data: Some("C:/Users/Alice/AppData/LocalLow".to_string()),
            ..Default::default()
        };
        let ctx = semantic::Wine {
            detected: true,
            preferred_prefix: None,
            known_folders: Some(kf),
        };
        let result = game_file_target(
            &StrictPath::new(&stored),
            &[],
            false,
            ScanKind::Restore,
            Some(&sem),
            Some(&ctx),
        );
        assert!(
            result.is_some(),
            "Cuphead LocalLow Wine→Windows should produce a redirect"
        );
        let path = result.unwrap();
        assert_eq!(
            path.raw(),
            "C:/Users/Alice/AppData/LocalLow/Studio MDHR/Cuphead/output_log.txt"
        );
    }

    #[test]
    fn real_path_hades_windows_to_wine() {
        // Windows backup → Linux/Wine restore with heuristic detection.
        // Stored: C:/Users/Alice/Documents/Saved Games/Hades/Profile1.sav
        // Target: /home/deck/.local/share/Steam/steamapps/compatdata/1145360/pfx/drive_c/users/steamuser/Documents/Saved Games/Hades/Profile1.sav
        let prefix_path = "/home/deck/.local/share/Steam/steamapps/compatdata/1145360/pfx";
        let prefix = semantic::Prefix {
            path: StrictPath::new(prefix_path.to_string()),
            wine_user: "steamuser".to_string(),
        };
        let ctx = semantic::Wine {
            detected: true,
            preferred_prefix: Some(prefix),
            known_folders: None,
        };
        let sem = BackupSemantics::default(); // No Wine directories — uses heuristic
        let result = game_file_target(
            &StrictPath::new("C:/Users/Alice/Documents/Saved Games/Hades/Profile1.sav"),
            &[],
            false,
            ScanKind::Restore,
            Some(&sem),
            Some(&ctx),
        );
        assert!(result.is_some(), "Hades Windows→Wine should produce a redirect");
        let path = result.unwrap();
        assert_eq!(
            path.raw(),
            format!(
                "{}/drive_c/users/steamuser/Documents/Saved Games/Hades/Profile1.sav",
                prefix_path
            ),
            "Hades: should map to Wine prefix Documents path"
        );
    }

    #[test]
    fn real_path_cuphead_windows_to_wine() {
        // Windows backup → Linux/Wine restore: AppData/Roaming heuristic.
        let prefix_path = "/home/deck/.local/share/Steam/steamapps/compatdata/268910/pfx";
        let prefix = semantic::Prefix {
            path: StrictPath::new(prefix_path.to_string()),
            wine_user: "steamuser".to_string(),
        };
        let ctx = semantic::Wine {
            detected: true,
            preferred_prefix: Some(prefix),
            known_folders: None,
        };
        let sem = BackupSemantics::default();
        let result = game_file_target(
            &StrictPath::new("C:/Users/Alice/AppData/Roaming/Cuphead/cuphead_player_data_v1_slot_0.sav"),
            &[],
            false,
            ScanKind::Restore,
            Some(&sem),
            Some(&ctx),
        );
        assert!(result.is_some(), "Cuphead Windows→Wine should produce a redirect");
        let path = result.unwrap();
        assert_eq!(
            path.raw(),
            format!(
                "{}/drive_c/users/steamuser/AppData/Roaming/Cuphead/cuphead_player_data_v1_slot_0.sav",
                prefix_path
            ),
            "Cuphead: should map to Wine prefix AppData/Roaming path"
        );
    }

    #[test]
    fn real_path_wine_to_wine_different_user() {
        // Wine→Wine with different usernames:
        // Backup from deck's prefix: .../deck_prefix/drive_c/users/deck/Documents/Saved Games/Hades/Profile1.sav
        // Restore to steamuser's prefix: .../steamuser_prefix/drive_c/users/steamuser/Documents/Saved Games/Hades/Profile1.sav
        let old_prefix = "/home/deck/.local/share/Steam/steamapps/compatdata/1145360/pfx";
        let new_prefix = "/home/deck/.local/share/Steam/steamapps/compatdata/1145360/pfx2";
        let stored = format!(
            "{}/drive_c/users/deck/Documents/Saved Games/Hades/Profile1.sav",
            old_prefix
        );

        let sem = wine_semantics(old_prefix);
        let prefix = semantic::Prefix {
            path: StrictPath::new(new_prefix.to_string()),
            wine_user: "steamuser".to_string(),
        };
        let ctx = semantic::Wine {
            detected: true,
            preferred_prefix: Some(prefix),
            known_folders: None,
        };
        let result = game_file_target(
            &StrictPath::new(&stored),
            &[],
            false,
            ScanKind::Restore,
            Some(&sem),
            Some(&ctx),
        );
        assert!(
            result.is_some(),
            "Wine→Wine with different user should produce a redirect"
        );
        let path = result.unwrap();
        // The old username "deck" under drive_c/users/ should be replaced with "steamuser"
        assert!(
            !path.raw().contains("drive_c/users/deck/"),
            "should not contain old username under drive_c/users/: {}",
            path.raw()
        );
        assert!(
            path.raw()
                .contains("drive_c/users/steamuser/Documents/Saved Games/Hades/Profile1.sav"),
            "should map through new prefix with new username: {}",
            path.raw()
        );
    }

    fn parsed_raw(paths: HashSet<(StrictPath, bool)>) -> HashSet<(String, bool)> {
        paths.into_iter().map(|(p, cs)| (p.raw().to_string(), cs)).collect()
    }

    #[test]
    fn parse_paths_deduplicates_store_user_id_wildcards() {
        let root = Root::new("/root", Store::Other);
        let manifest_dir = StrictPath::new("/manifest");
        let game = Game::default();
        let ids = game.all_ids();
        let entry = GameFileEntry::default();

        assert_eq!(
            velcro::hash_set![(s("/root/saves/*/save.dat"), false)],
            parsed_raw(parse_paths(
                "<root>/saves/*<storeUserId>/save.dat",
                &entry,
                &root,
                Some("game"),
                None,
                &ids,
                &manifest_dir,
                None,
                Os::Windows,
            ))
        );
        assert_eq!(
            velcro::hash_set![(s("/root/saves/*/save.dat"), false)],
            parsed_raw(parse_paths(
                "<root>/saves/<storeUserId>*/save.dat",
                &entry,
                &root,
                Some("game"),
                None,
                &ids,
                &manifest_dir,
                None,
                Os::Windows,
            ))
        );
        assert_eq!(
            velcro::hash_set![(s("/root/saves/*/save.dat"), true)],
            parsed_raw(parse_paths(
                "<root>/saves/*<storeUserId>*/save.dat",
                &entry,
                &root,
                Some("game"),
                None,
                &ids,
                &manifest_dir,
                None,
                Os::Linux,
            ))
        );
    }

    #[test]
    fn parse_paths_expands_store_game_id_per_store() {
        let mut game = Game::default();
        game.gog.id = Some(100);
        game.id.gog_extra.insert(101);
        game.id.lutris = Some(s("my-lutris-slug"));
        game.steam.id = Some(200);
        game.id.steam_extra.insert(201);
        let ids = game.all_ids();
        let shortcut = SteamShortcut {
            id: 202,
            start_dir: None,
            exe: None,
        };
        let entry = GameFileEntry::default();
        let manifest_dir = StrictPath::new("/manifest");

        assert_eq!(
            velcro::hash_set![(s("/gog/100/save.dat"), false), (s("/gog/101/save.dat"), false),],
            parsed_raw(parse_paths(
                "<root>/<storeGameId>/save.dat",
                &entry,
                &Root::new("/gog", Store::Gog),
                Some("dir"),
                None,
                &ids,
                &manifest_dir,
                None,
                Os::Windows,
            ))
        );

        assert_eq!(
            velcro::hash_set![
                (s("/gog-galaxy/100/save.dat"), false),
                (s("/gog-galaxy/101/save.dat"), false),
            ],
            parsed_raw(parse_paths(
                "<root>/<storeGameId>/save.dat",
                &entry,
                &Root::new("/gog-galaxy", Store::GogGalaxy),
                Some("dir"),
                None,
                &ids,
                &manifest_dir,
                None,
                Os::Windows,
            ))
        );

        assert_eq!(
            velcro::hash_set![(s("/lutris/my-lutris-slug/save.dat"), false)],
            parsed_raw(parse_paths(
                "<root>/<storeGameId>/save.dat",
                &entry,
                &Root::new("/lutris", Store::Lutris),
                Some("dir"),
                None,
                &ids,
                &manifest_dir,
                None,
                Os::Windows,
            ))
        );

        assert_eq!(
            velcro::hash_set![
                (s("/steam/200/save.dat"), false),
                (s("/steam/201/save.dat"), false),
                (s("/steam/202/save.dat"), false),
            ],
            parsed_raw(parse_paths(
                "<root>/<storeGameId>/save.dat",
                &entry,
                &Root::new("/steam", Store::Steam),
                Some("dir"),
                None,
                &ids,
                &manifest_dir,
                Some(&shortcut),
                Os::Windows,
            ))
        );

        // Unsupported stores drop `<storeGameId>` paths.
        assert_eq!(
            HashSet::new(),
            parsed_raw(parse_paths(
                "<root>/<storeGameId>/save.dat",
                &entry,
                &Root::new("/epic", Store::Epic),
                Some("dir"),
                None,
                &ids,
                &manifest_dir,
                None,
                Os::Windows,
            ))
        );
        assert_eq!(
            HashSet::new(),
            parsed_raw(parse_paths(
                "<root>/<storeGameId>/save.dat",
                &entry,
                &Root::new("/other", Store::Other),
                Some("dir"),
                None,
                &ids,
                &manifest_dir,
                None,
                Os::Windows,
            ))
        );

        // Missing Lutris ID drops `<storeGameId>` path.
        let empty_game = Game::default();
        let empty_ids = empty_game.all_ids();
        assert_eq!(
            HashSet::new(),
            parsed_raw(parse_paths(
                "<root>/<storeGameId>/save.dat",
                &entry,
                &Root::new("/lutris", Store::Lutris),
                Some("dir"),
                None,
                &empty_ids,
                &manifest_dir,
                None,
                Os::Windows,
            ))
        );
    }

    #[test]
    #[cfg(target_os = "windows")]
    fn parse_paths_windows_saved_games_and_virtualstore() {
        let root = Root::new("C:/Games", Store::Other);
        let manifest_dir = StrictPath::new("C:/manifest");
        let game = Game::default();
        let ids = game.all_ids();
        let entry = GameFileEntry::default();

        if let Some(saved_games) = CommonPath::SavedGames.get_globbable() {
            let home = CommonPath::Home.get_globbable().unwrap();

            let forward = parsed_raw(parse_paths(
                "<home>/Saved Games/MyGame/save.dat",
                &entry,
                &root,
                Some("MyGame"),
                None,
                &ids,
                &manifest_dir,
                None,
                Os::Windows,
            ));
            assert!(forward.contains(&(format!("{home}/Saved Games/MyGame/save.dat"), false)));
            assert!(forward.contains(&(format!("{saved_games}/MyGame/save.dat"), false)));

            let backward = parsed_raw(parse_paths(
                "<home>\\Saved Games\\MyGame\\save.dat",
                &entry,
                &root,
                Some("MyGame"),
                None,
                &ids,
                &manifest_dir,
                None,
                Os::Windows,
            ));
            assert!(backward.contains(&(format!("{home}\\Saved Games\\MyGame\\save.dat"), false)));
            assert!(backward.contains(&(format!("{saved_games}/MyGame\\save.dat"), false)));

            let lowercase = parsed_raw(parse_paths(
                "<home>/saved games/MyGame/save.dat",
                &entry,
                &root,
                Some("MyGame"),
                None,
                &ids,
                &manifest_dir,
                None,
                Os::Windows,
            ));
            assert!(lowercase.contains(&(format!("{home}/saved games/MyGame/save.dat"), false)));
            assert!(lowercase.contains(&(format!("{saved_games}/MyGame/save.dat"), false)));

            for (exact, expected_home) in [
                ("<home>/Saved Games", format!("{home}/Saved Games")),
                ("<home>\\Saved Games", format!("{home}\\Saved Games")),
            ] {
                let parsed = parsed_raw(parse_paths(
                    exact,
                    &entry,
                    &root,
                    Some("MyGame"),
                    None,
                    &ids,
                    &manifest_dir,
                    None,
                    Os::Windows,
                ));
                assert!(parsed.contains(&(expected_home, false)));
                assert!(parsed.contains(&(saved_games.to_string(), false)));
            }

            let sibling = parsed_raw(parse_paths(
                "<home>/Saved Games 2/MyGame/save.dat",
                &entry,
                &root,
                Some("MyGame"),
                None,
                &ids,
                &manifest_dir,
                None,
                Os::Windows,
            ));
            assert!(!sibling.iter().any(|(p, _)| p.starts_with(&format!("{saved_games}/"))));
        }

        let data_local = CommonPath::DataLocal.get_globbable().unwrap();

        let pf = parsed_raw(parse_paths(
            "C:/Program Files/MyGame/save.dat",
            &entry,
            &root,
            Some("MyGame"),
            None,
            &ids,
            &manifest_dir,
            None,
            Os::Windows,
        ));
        assert!(pf.contains(&(s("C:/Program Files/MyGame/save.dat"), false)));
        assert!(pf.contains(&(
            format!("{data_local}/VirtualStore/Program Files/MyGame/save.dat"),
            false
        )));

        let pf86 = parsed_raw(parse_paths(
            "C:\\Program Files (x86)\\MyGame\\save.dat",
            &entry,
            &root,
            Some("MyGame"),
            None,
            &ids,
            &manifest_dir,
            None,
            Os::Windows,
        ));
        assert!(pf86.contains(&(
            format!("{data_local}/VirtualStore/Program Files (x86)/MyGame\\save.dat"),
            false
        )));

        let prog_data = parsed_raw(parse_paths(
            "<winProgramData>/MyGame/save.dat",
            &entry,
            &root,
            Some("MyGame"),
            None,
            &ids,
            &manifest_dir,
            None,
            Os::Windows,
        ));
        assert!(prog_data.contains(&(s("C:/ProgramData/MyGame/save.dat"), false)));
        assert!(prog_data.contains(&(format!("{data_local}/VirtualStore/ProgramData/MyGame/save.dat"), false)));

        let win_dir = parsed_raw(parse_paths(
            "<winDir>/MyGame/save.dat",
            &entry,
            &root,
            Some("MyGame"),
            None,
            &ids,
            &manifest_dir,
            None,
            Os::Windows,
        ));
        assert!(win_dir.contains(&(s("C:/Windows/MyGame/save.dat"), false)));
        assert!(win_dir.contains(&(format!("{data_local}/VirtualStore/Windows/MyGame/save.dat"), false)));

        // Non-C drive and non-virtualized C directories do not expand to VirtualStore.
        let other_drive = parsed_raw(parse_paths(
            "D:/Program Files/MyGame/save.dat",
            &entry,
            &root,
            Some("MyGame"),
            None,
            &ids,
            &manifest_dir,
            None,
            Os::Windows,
        ));
        assert!(!other_drive.iter().any(|(p, _)| p.contains("VirtualStore")));

        let non_virtualized = parsed_raw(parse_paths(
            "C:/Games/MyGame/save.dat",
            &entry,
            &root,
            Some("MyGame"),
            None,
            &ids,
            &manifest_dir,
            None,
            Os::Windows,
        ));
        assert!(!non_virtualized.iter().any(|(p, _)| p.contains("VirtualStore")));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn parse_paths_linux_flatpak_expansions() {
        let home = CommonPath::Home.get_globbable().unwrap();
        let entry = GameFileEntry::default();
        let manifest_dir = StrictPath::new("/manifest");
        let mut game = Game::default();
        game.id.flatpak = Some(s("org.example.Game"));
        let ids = game.all_ids();

        for (suffix, store) in [
            (root::Epic::FLATPAK_SUFFIX, Store::Epic),
            (root::Faugus::FLATPAK_SUFFIX, Store::Faugus),
            (root::Heroic::FLATPAK_SUFFIX, Store::Heroic),
            (root::Lutris::FLATPAK_SUFFIX_DATA, Store::Lutris),
            (root::Lutris::FLATPAK_SUFFIX_CONFIG, Store::Lutris),
        ] {
            let root = Root::new(format!("/home/user/{suffix}"), store);
            let root_glob = root.path().globbable();

            let data_paths = parsed_raw(parse_paths(
                "<xdgData>/game/save.dat",
                &entry,
                &root,
                Some("game"),
                None,
                &ids,
                &manifest_dir,
                None,
                Os::Linux,
            ));
            assert!(data_paths.contains(&(format!("{root_glob}/../../data/game/save.dat"), true)));

            let config_paths = parsed_raw(parse_paths(
                "<xdgConfig>/game/cfg.ini",
                &entry,
                &root,
                Some("game"),
                None,
                &ids,
                &manifest_dir,
                None,
                Os::Linux,
            ));
            assert!(config_paths.contains(&(format!("{root_glob}/../../config/game/cfg.ini"), true)));
        }

        // Steam Flatpak root expansion.
        let steam_root = Root::new(format!("/home/user/{}", root::Steam::FLATPAK_SUFFIX), Store::Steam);
        let steam_glob = steam_root.path().globbable();
        let steam_data_parsed = parse_paths(
            "<xdgData>/game/save.dat",
            &entry,
            &steam_root,
            Some("game"),
            None,
            &ids,
            &manifest_dir,
            None,
            Os::Linux,
        );
        let steam_data = parsed_raw(steam_data_parsed.clone());
        assert!(steam_data.contains(&(format!("{steam_glob}/../../.local/share/game/save.dat"), true)));
        assert!(
            steam_data_parsed
                .iter()
                .any(|(path, _)| path.render()
                    == "/home/user/.var/app/com.valvesoftware.Steam/.local/share/game/save.dat")
        );
        let steam_config_parsed = parse_paths(
            "<xdgConfig>/game/cfg.ini",
            &entry,
            &steam_root,
            Some("game"),
            None,
            &ids,
            &manifest_dir,
            None,
            Os::Linux,
        );
        let steam_config = parsed_raw(steam_config_parsed.clone());
        assert!(steam_config.contains(&(format!("{steam_glob}/../../.config/game/cfg.ini"), true)));
        assert!(
            steam_config_parsed
                .iter()
                .any(|(path, _)| path.render() == "/home/user/.var/app/com.valvesoftware.Steam/.config/game/cfg.ini")
        );

        // Default XDG fallback + game Flatpak ID under host home and Store::OtherHome.
        let other_home = Root::new("/alt-home", Store::OtherHome);
        let xdg_data = parsed_raw(parse_paths(
            "<xdgData>/game/save.dat",
            &entry,
            &other_home,
            Some("game"),
            None,
            &ids,
            &manifest_dir,
            None,
            Os::Linux,
        ));
        assert!(xdg_data.contains(&(format!("{home}/.local/share/game/save.dat"), true)));
        assert!(xdg_data.contains(&(format!("{home}/.var/app/org.example.Game/data/game/save.dat"), true)));
        assert!(xdg_data.contains(&(s("/alt-home/.var/app/org.example.Game/data/game/save.dat"), true)));

        let xdg_config = parsed_raw(parse_paths(
            "<xdgConfig>/game/cfg.ini",
            &entry,
            &other_home,
            Some("game"),
            None,
            &ids,
            &manifest_dir,
            None,
            Os::Linux,
        ));
        assert!(xdg_config.contains(&(format!("{home}/.config/game/cfg.ini"), true)));
        assert!(xdg_config.contains(&(format!("{home}/.var/app/org.example.Game/config/game/cfg.ini"), true)));
        assert!(xdg_config.contains(&(s("/alt-home/.var/app/org.example.Game/config/game/cfg.ini"), true)));
    }

    #[test]
    fn parse_paths_steam_shortcut_start_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let bracketed_dir = tmp.path().join("Game [1]");
        std::fs::create_dir_all(&bracketed_dir).unwrap();
        let start_dir = StrictPath::from(bracketed_dir.as_path());
        let expected_glob = start_dir.globbable();
        let shortcut = SteamShortcut {
            id: 999,
            start_dir: Some(start_dir),
            exe: None,
        };
        let root = Root::new("/steam", Store::Steam);
        let manifest_dir = StrictPath::new("/manifest");
        let game = Game::default();
        let ids = game.all_ids();
        let entry = GameFileEntry::default();

        let with_shortcut = parsed_raw(parse_paths(
            "<base>/save.dat",
            &entry,
            &root,
            Some("game"),
            None,
            &ids,
            &manifest_dir,
            Some(&shortcut),
            Os::Windows,
        ));
        assert!(with_shortcut.contains(&(format!("{expected_glob}/save.dat"), false)));
        assert!(expected_glob.contains("[[]1[]]"));

        let without_shortcut = parsed_raw(parse_paths(
            "<base>/save.dat",
            &entry,
            &root,
            Some("game"),
            None,
            &ids,
            &manifest_dir,
            None,
            Os::Windows,
        ));
        assert_eq!(HashSet::new(), without_shortcut);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn parse_paths_steam_proton_compatdata_and_uplay() {
        use crate::resource::manifest::GameFileConstraint;

        let mut game = Game::default();
        game.steam.id = Some(100);
        game.id.steam_extra.insert(200);
        let ids = game.all_ids();
        let shortcut = SteamShortcut {
            id: 300,
            start_dir: None,
            exe: None,
        };
        let root = Root::new("/steam", Store::Steam);
        let manifest_dir = StrictPath::new("/manifest");

        let appdata = parsed_raw(parse_paths(
            "<winAppData>/MyGame/save.dat",
            &GameFileEntry::default(),
            &root,
            Some("MyGame"),
            None,
            &ids,
            &manifest_dir,
            Some(&shortcut),
            Os::Linux,
        ));
        for id in [100, 200, 300] {
            let prefix = format!("/steam/steamapps/compatdata/{id}/pfx/drive_c");
            assert!(appdata.contains(&(
                format!("{prefix}/users/steamuser/AppData/Roaming/MyGame/save.dat"),
                false
            )));
            assert!(appdata.contains(&(
                format!("{prefix}/users/steamuser/Application Data/MyGame/save.dat"),
                false
            )));
        }

        let uplay_entry = GameFileEntry {
            when: BTreeSet::from([GameFileConstraint {
                os: None,
                store: Some(Store::Uplay),
            }]),
            ..Default::default()
        };
        let expected_uplay = s(
            "/steam/steamapps/compatdata/100/pfx/drive_c/Program Files (x86)/Ubisoft/Ubisoft Game Launcher/savegames/*/42",
        );

        let with_uplay = parsed_raw(parse_paths(
            "<root>/savegames/<storeUserId>/42",
            &uplay_entry,
            &root,
            Some("MyGame"),
            None,
            &ids,
            &manifest_dir,
            None,
            Os::Linux,
        ));
        assert!(with_uplay.contains(&(expected_uplay.clone(), true)));

        let without_uplay = parsed_raw(parse_paths(
            "<root>/savegames/<storeUserId>/42",
            &GameFileEntry::default(),
            &root,
            Some("MyGame"),
            None,
            &ids,
            &manifest_dir,
            None,
            Os::Linux,
        ));
        assert!(!without_uplay.contains(&(expected_uplay, true)));
    }

    #[test]
    fn parse_paths_other_wine_includes_winxp_aliases() {
        let root = Root::new("/wine", Store::OtherWine);
        let manifest_dir = StrictPath::new("/manifest");
        let game = Game::default();
        let ids = game.all_ids();
        let entry = GameFileEntry::default();

        let docs = parsed_raw(parse_paths(
            "<winDocuments>/MyGame/save.dat",
            &entry,
            &root,
            Some("MyGame"),
            None,
            &ids,
            &manifest_dir,
            None,
            Os::Linux,
        ));
        assert!(docs.contains(&(s("/wine/drive_*/users/*/Documents/MyGame/save.dat"), false)));
        assert!(docs.contains(&(s("/wine/drive_*/users/*/My Documents/MyGame/save.dat"), false)));

        let appdata = parsed_raw(parse_paths(
            "<winAppData>/MyGame/save.dat",
            &entry,
            &root,
            Some("MyGame"),
            None,
            &ids,
            &manifest_dir,
            None,
            Os::Linux,
        ));
        assert!(appdata.contains(&(s("/wine/drive_*/users/*/AppData/Roaming/MyGame/save.dat"), false)));
        assert!(appdata.contains(&(s("/wine/drive_*/users/*/Application Data/MyGame/save.dat"), false)));

        let local_appdata = parsed_raw(parse_paths(
            "<winLocalAppData>/MyGame/save.dat",
            &entry,
            &root,
            Some("MyGame"),
            None,
            &ids,
            &manifest_dir,
            None,
            Os::Linux,
        ));
        assert!(local_appdata.contains(&(s("/wine/drive_*/users/*/AppData/Local/MyGame/save.dat"), false)));
        assert!(local_appdata.contains(&(
            s("/wine/drive_*/users/*/Local Settings/Application Data/MyGame/save.dat"),
            false
        )));

        let local_low = parsed_raw(parse_paths(
            "<winLocalAppDataLow>/MyGame/save.dat",
            &entry,
            &root,
            Some("MyGame"),
            None,
            &ids,
            &manifest_dir,
            None,
            Os::Linux,
        ));
        assert!(local_low.contains(&(s("/wine/drive_*/users/*/AppData/LocalLow/MyGame/save.dat"), false)));

        // Leading C: maps to drive_c without corrupting colons in root or install paths.
        let colon_root = Root::new("/games/PC:Edition", Store::OtherWine);
        let drive_c_path = parsed_raw(parse_paths(
            "C:/Games/save.dat",
            &entry,
            &colon_root,
            Some("AC: Valhalla"),
            None,
            &ids,
            &manifest_dir,
            None,
            Os::Linux,
        ));
        assert!(drive_c_path.contains(&(s("/games/PC:Edition/drive_c/Games/save.dat"), false)));

        let colon_base = parsed_raw(parse_paths(
            "<base>/DLC:1/save.dat",
            &entry,
            &colon_root,
            Some("AC: Valhalla"),
            None,
            &ids,
            &manifest_dir,
            None,
            Os::Linux,
        ));
        assert!(colon_base.contains(&(s("/games/PC:Edition/AC: Valhalla/DLC:1/save.dat"), false)));
    }

    #[test]
    fn parse_paths_filters_unmatched_placeholders() {
        let root = Root::new("/root", Store::Other);
        let manifest_dir = StrictPath::new("/manifest");
        let game = Game::default();
        let ids = game.all_ids();
        let entry = GameFileEntry::default();

        assert_eq!(
            HashSet::new(),
            parsed_raw(parse_paths(
                "<root>/<unknownPlaceholder>/save.dat",
                &entry,
                &root,
                Some("game"),
                None,
                &ids,
                &manifest_dir,
                None,
                Os::Windows,
            ))
        );
        assert_eq!(
            HashSet::new(),
            parsed_raw(parse_paths(
                "<base>/save.dat",
                &entry,
                &root,
                Some("game"),
                None,
                &ids,
                &manifest_dir,
                None,
                Os::Windows,
            ))
        );
        assert_eq!(
            HashSet::new(),
            parsed_raw(parse_paths(
                "<root>/<game>/save.dat",
                &entry,
                &root,
                None::<&str>,
                None,
                &ids,
                &manifest_dir,
                None,
                Os::Windows,
            ))
        );
    }

    #[test]
    fn parse_paths_other_os_and_home_roots() {
        let manifest_dir = StrictPath::new("/manifest");
        let game = Game::default();
        let ids = game.all_ids();
        let entry = GameFileEntry::default();

        let other_home = Root::new("/alt-home", Store::OtherHome);
        assert!(
            parsed_raw(parse_paths(
                "<home>/save.dat",
                &entry,
                &other_home,
                Some("MyGame"),
                None,
                &ids,
                &manifest_dir,
                None,
                Os::Linux,
            ))
            .contains(&(s("/alt-home/save.dat"), true))
        );
        assert!(
            parsed_raw(parse_paths(
                "<base>/save.dat",
                &entry,
                &other_home,
                Some("MyGame"),
                None,
                &ids,
                &manifest_dir,
                None,
                Os::Linux,
            ))
            .contains(&(s("/alt-home/MyGame/save.dat"), true))
        );
        if Os::HOST == Os::Windows {
            assert!(
                parsed_raw(parse_paths(
                    "<winAppData>/save.dat",
                    &entry,
                    &other_home,
                    Some("MyGame"),
                    None,
                    &ids,
                    &manifest_dir,
                    None,
                    Os::Windows,
                ))
                .contains(&(s("/alt-home/AppData/Roaming/save.dat"), false))
            );
        } else {
            assert!(
                parsed_raw(parse_paths(
                    "<xdgData>/save.dat",
                    &entry,
                    &other_home,
                    Some("MyGame"),
                    None,
                    &ids,
                    &manifest_dir,
                    None,
                    Os::Linux,
                ))
                .contains(&(s("/alt-home/.local/share/save.dat"), true))
            );
        }

        let cases = [
            (
                Store::OtherWindows,
                "/win",
                "<winProgramData>/save.dat",
                "/win/ProgramData/save.dat",
                Os::Windows,
                false,
            ),
            (
                Store::OtherLinux,
                "/linux",
                "<xdgData>/save.dat",
                "/linux/home/*/.local/share/save.dat",
                Os::Linux,
                true,
            ),
            (
                Store::OtherMac,
                "/mac",
                "<xdgConfig>/save.dat",
                "/mac/Users/*/Library/Preferences/save.dat",
                Os::Mac,
                false,
            ),
        ];

        for (store, root_raw, pattern, expected, platform, case_sensitive) in cases {
            let root = Root::new(root_raw, store);
            let out = parsed_raw(parse_paths(
                pattern,
                &entry,
                &root,
                Some("MyGame"),
                None,
                &ids,
                &manifest_dir,
                None,
                platform,
            ));
            assert!(
                out.contains(&(s(expected), case_sensitive)),
                "{store:?} {pattern} expected ({expected}, {case_sensitive}), got {out:?}"
            );
        }
    }

    #[test]
    fn parse_paths_raw_matches_parse_paths() {
        let manifest_dir = StrictPath::new("/manifest");
        let manifest_dir_globbable = manifest_dir.globbable();
        let mut game = Game::default();
        game.steam.id = Some(100);
        game.id.steam_extra.insert(200);
        let ids = game.all_ids();
        let entry = GameFileEntry::default();

        let steam_root = Root::new("/steam", Store::Steam);
        let steam_root_globbable = steam_root.path().globbable();
        let wine_root = Root::new("/wine", Store::OtherWine);
        let wine_root_globbable = wine_root.path().globbable();
        let game_specific_root = Root::new("/games/<game>", Store::Other);

        let cases = [
            (
                &steam_root,
                Some(steam_root_globbable.as_str()),
                "<root>/<game>/save.dat",
            ),
            (&steam_root, Some(steam_root_globbable.as_str()), "C:/Saves/save.dat"),
            (
                &steam_root,
                Some(steam_root_globbable.as_str()),
                "<storeGameId>/slot.dat",
            ),
            (
                &steam_root,
                Some(steam_root_globbable.as_str()),
                "*<storeUserId>*/save.dat",
            ),
            (&wine_root, Some(wine_root_globbable.as_str()), "<root>/<game>/save.dat"),
            (
                &wine_root,
                Some(wine_root_globbable.as_str()),
                "<winDocuments>/save.dat",
            ),
            (&game_specific_root, None, "<root>/save.dat"),
        ];

        for (root, root_globbable, pattern) in cases {
            let expected = parse_paths(
                pattern,
                &entry,
                root,
                Some("MyGame"),
                None,
                &ids,
                &manifest_dir,
                None,
                Os::Linux,
            );
            let raw = parse_paths_raw(
                pattern,
                &entry,
                root,
                Some("MyGame"),
                None,
                &ids,
                root_globbable,
                None,
                Os::Linux,
            );
            let actual: HashSet<_> = raw
                .iter()
                .map(|(p, c)| {
                    (
                        StrictPath::relative(p.clone(), Some(manifest_dir_globbable.clone())),
                        *c,
                    )
                })
                .collect();
            assert_eq!(raw.len(), actual.len(), "{root:?} {pattern} had duplicates: {raw:?}");
            assert_eq!(expected, actual, "{root:?} {pattern}");
        }
    }

    #[test]
    fn can_scan_game_for_backup_with_steam_cloud_screenshots_and_proton_reg() {
        let tmp = tempfile::tempdir().unwrap();
        let steam_root = tmp.path();

        let cloud = steam_root.join("userdata/123/4200/remote/cloud.sav");
        let screenshot = steam_root.join("userdata/123/760/remote/4200/screenshots/shot.jpg");
        let proton_reg = steam_root.join("steamapps/compatdata/4200/pfx/user.reg");

        std::fs::create_dir_all(cloud.parent().unwrap()).unwrap();
        std::fs::create_dir_all(screenshot.parent().unwrap()).unwrap();
        std::fs::create_dir_all(proton_reg.parent().unwrap()).unwrap();
        std::fs::write(&cloud, "cloud").unwrap();
        std::fs::write(&screenshot, "shot").unwrap();
        std::fs::write(&proton_reg, "reg").unwrap();

        let cloud_key = StrictPath::from(cloud).interpreted().unwrap().rendered();
        let shot_key = StrictPath::from(screenshot).interpreted().unwrap().rendered();
        let reg_key = StrictPath::from(proton_reg).interpreted().unwrap().rendered();

        let manifest = Manifest::load_from_string(
            r#"
            steam-game:
              steam:
                id: 4200
              registry:
                HKEY_CURRENT_USER/Software/Ludusavi/fake: {}
            steam-game-no-reg:
              steam:
                id: 4200
            "#,
        )
        .unwrap();

        let roots = &[Root::new(StrictPath::from(steam_root), Store::Steam)];

        // Screenshots included + registry present -> finds cloud save, screenshot, and Proton .reg.
        let scan_all = scan_game_for_backup(
            &manifest.0["steam-game"],
            "steam-game",
            roots,
            &StrictPath::from(steam_root),
            &Launchers::default(),
            &BackupFilter {
                exclude_store_screenshots: false,
                ..Default::default()
            },
            None,
            &ToggledPaths::default(),
            &ToggledRegistry::default(),
            None,
            &[],
            false,
            &Default::default(),
            ONLY_CONSTRUCTIVE,
            &Default::default(),
        );
        assert_eq!(
            velcro::hash_set![cloud_key.clone(), shot_key.clone(), reg_key.clone()],
            scan_all.found_files.keys().cloned().collect()
        );

        // Screenshots excluded -> omits screenshot while keeping cloud save and Proton .reg.
        let scan_no_shots = scan_game_for_backup(
            &manifest.0["steam-game"],
            "steam-game",
            roots,
            &StrictPath::from(steam_root),
            &Launchers::default(),
            &BackupFilter {
                exclude_store_screenshots: true,
                ..Default::default()
            },
            None,
            &ToggledPaths::default(),
            &ToggledRegistry::default(),
            None,
            &[],
            false,
            &Default::default(),
            ONLY_CONSTRUCTIVE,
            &Default::default(),
        );
        assert_eq!(
            velcro::hash_set![cloud_key.clone(), reg_key],
            scan_no_shots.found_files.keys().cloned().collect()
        );

        // Without manifest registry entries -> skips Proton .reg.
        let scan_no_reg = scan_game_for_backup(
            &manifest.0["steam-game-no-reg"],
            "steam-game-no-reg",
            roots,
            &StrictPath::from(steam_root),
            &Launchers::default(),
            &BackupFilter::default(),
            None,
            &ToggledPaths::default(),
            &ToggledRegistry::default(),
            None,
            &[],
            false,
            &Default::default(),
            ONLY_CONSTRUCTIVE,
            &Default::default(),
        );
        assert_eq!(
            velcro::hash_set![cloud_key, shot_key],
            scan_no_reg.found_files.keys().cloned().collect()
        );
    }

    #[test]
    fn steam_userdata_index_matches_unindexed_scan() {
        let tmp = tempfile::tempdir().unwrap();
        let steam_root = tmp.path().join("steam");
        let userdata = steam_root.join("userdata");

        let cloud = userdata.join("123/4200/remote/cloud.sav");
        let shot = userdata.join("456/760/remote/7777/screenshots/shot.jpg");
        let mixed_case_shot = userdata.join("456/760/Remote/8888/screenshots/shot.jpg");
        let shortcut_save = userdata.join("456/4444/remote/shortcut.sav");
        for path in [&cloud, &shot, &mixed_case_shot, &shortcut_save] {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "data").unwrap();
        }

        #[cfg(unix)]
        let symlink_save = {
            let real_user = tmp.path().join("real-user");
            let path = real_user.join("9999/remote/symlink.sav");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "data").unwrap();
            std::os::unix::fs::symlink(&real_user, userdata.join("789")).unwrap();
            Some(path)
        };
        #[cfg(not(unix))]
        let symlink_save: Option<std::path::PathBuf> = None;

        let manifest = Manifest::load_from_string(
            r#"
            cloud-game:
              steam:
                id: 4200
            shot-game:
              steam:
                id: 7777
            mixed-case-shot-game:
              steam:
                id: 8888
            empty-game:
              steam:
                id: 5555
            symlink-game:
              steam:
                id: 9999
            shortcut-game: {}
            "#,
        )
        .unwrap();
        let shortcuts = SteamShortcuts::with(
            "shortcut-game",
            SteamShortcut {
                id: 4444,
                start_dir: None,
                exe: None,
            },
        );
        let roots = &[Root::new(StrictPath::from(steam_root.clone()), Store::Steam)];
        let manifest_dir = StrictPath::from(steam_root);
        let index = SteamIndex::new(roots, &manifest_dir);
        let unindexed = SteamIndex::default();
        let run = |name: &str, exclude_store_screenshots: bool, index: &SteamIndex| {
            scan_game_for_backup(
                &manifest.0[name],
                name,
                roots,
                &manifest_dir,
                &Launchers::default(),
                &BackupFilter {
                    exclude_store_screenshots,
                    ..Default::default()
                },
                None,
                &ToggledPaths::default(),
                &ToggledRegistry::default(),
                None,
                &[],
                false,
                &shortcuts,
                ONLY_CONSTRUCTIVE,
                index,
            )
        };

        let games = [
            "cloud-game",
            "shot-game",
            "mixed-case-shot-game",
            "empty-game",
            "symlink-game",
            "shortcut-game",
        ];
        for exclude_store_screenshots in [false, true] {
            for name in games {
                assert_eq!(
                    run(name, exclude_store_screenshots, &unindexed).found_files,
                    run(name, exclude_store_screenshots, &index).found_files,
                    "{name} screenshots={exclude_store_screenshots}"
                );
            }
        }

        let cloud_key = StrictPath::from(cloud).interpreted().unwrap().rendered();
        let shot_key = StrictPath::from(shot).interpreted().unwrap().rendered();
        let mixed_case_shot_key = StrictPath::from(mixed_case_shot).interpreted().unwrap().rendered();
        let shortcut_key = StrictPath::from(shortcut_save).interpreted().unwrap().rendered();
        let root_globbable = roots[0].path().globbable();
        assert!(index.may_have_screenshots(&root_globbable, 8888));
        assert!(run("cloud-game", false, &index).found_files.contains_key(&cloud_key));
        assert!(run("shot-game", false, &index).found_files.contains_key(&shot_key));
        if !Os::HOST.is_case_sensitive() {
            assert!(
                run("mixed-case-shot-game", false, &index)
                    .found_files
                    .contains_key(&mixed_case_shot_key)
            );
        }
        assert!(!run("shot-game", true, &index).found_files.contains_key(&shot_key));
        assert!(run("empty-game", false, &index).found_files.is_empty());
        assert!(
            run("shortcut-game", false, &index)
                .found_files
                .contains_key(&shortcut_key)
        );
        if let Some(path) = symlink_save {
            let key = StrictPath::from(path).interpreted().unwrap().rendered();
            assert!(run("symlink-game", false, &index).found_files.contains_key(&key));
        }
    }

    #[cfg(unix)]
    #[test]
    fn steam_userdata_index_falls_back_when_userdata_is_unreadable() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let steam_root = tmp.path().join("steam");
        let userdata = steam_root.join("userdata");
        let cloud = userdata.join("123/4200/remote/cloud.sav");
        std::fs::create_dir_all(cloud.parent().unwrap()).unwrap();
        std::fs::write(&cloud, "cloud").unwrap();

        let manifest = Manifest::load_from_string(
            r#"
            steam-game:
              steam:
                id: 4200
            "#,
        )
        .unwrap();
        let roots = &[Root::new(StrictPath::from(steam_root.clone()), Store::Steam)];
        let manifest_dir = StrictPath::from(steam_root);

        let original = std::fs::metadata(&userdata).unwrap().permissions();
        std::fs::set_permissions(&userdata, std::fs::Permissions::from_mode(0o000)).unwrap();
        let readable = std::fs::read_dir(&userdata).is_ok();
        let index = SteamIndex::new(roots, &manifest_dir);
        std::fs::set_permissions(&userdata, original).unwrap();
        if readable {
            // Running as root or with elevated privileges.
            return;
        }

        let scan = scan_game_for_backup(
            &manifest.0["steam-game"],
            "steam-game",
            roots,
            &manifest_dir,
            &Launchers::default(),
            &BackupFilter::default(),
            None,
            &ToggledPaths::default(),
            &ToggledRegistry::default(),
            None,
            &[],
            false,
            &Default::default(),
            ONLY_CONSTRUCTIVE,
            &index,
        );
        let cloud_key = StrictPath::from(cloud).interpreted().unwrap().rendered();
        assert!(scan.found_files.contains_key(&cloud_key));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn steam_compatdata_index_matches_unindexed_scan() {
        let tmp = tempfile::tempdir().unwrap();
        let steam_root = tmp.path().join("steam");
        let save =
            steam_root.join("steamapps/compatdata/4200/pfx/drive_c/users/steamuser/AppData/Roaming/MyGame/save.dat");
        std::fs::create_dir_all(save.parent().unwrap()).unwrap();
        std::fs::write(&save, "save").unwrap();

        let case_root = tmp.path().join("steam-case");
        let case_variant_save =
            case_root.join("SteamApps/compatdata/4300/pfx/drive_c/users/steamuser/AppData/Roaming/MyGame/save.dat");
        let case_sensitive = !steam_root.join("SteamApps").exists();
        if case_sensitive {
            std::fs::create_dir_all(case_variant_save.parent().unwrap()).unwrap();
            std::fs::write(&case_variant_save, "save").unwrap();
        }

        let manifest = Manifest::load_from_string(
            r#"
            indexed-game:
              steam:
                id: 4200
              files:
                <winAppData>/MyGame/save.dat: {}
            case-game:
              steam:
                id: 4300
              files:
                <winAppData>/MyGame/save.dat: {}
            missing-game:
              steam:
                id: 4400
              files:
                <winAppData>/MyGame/save.dat: {}
            "#,
        )
        .unwrap();

        let roots = &[
            Root::new(StrictPath::from(steam_root), Store::Steam),
            Root::new(StrictPath::from(case_root), Store::Steam),
        ];
        let manifest_dir = StrictPath::from(tmp.path());
        let index = SteamIndex::new(roots, &manifest_dir);
        let unindexed = SteamIndex::default();
        let run = |name: &str, index: &SteamIndex| {
            scan_game_for_backup(
                &manifest.0[name],
                name,
                roots,
                &manifest_dir,
                &Launchers::default(),
                &BackupFilter::default(),
                None,
                &ToggledPaths::default(),
                &ToggledRegistry::default(),
                None,
                &[],
                false,
                &Default::default(),
                ONLY_CONSTRUCTIVE,
                index,
            )
        };

        for name in ["indexed-game", "case-game", "missing-game"] {
            assert_eq!(
                run(name, &unindexed).found_files,
                run(name, &index).found_files,
                "{name}"
            );
        }

        let save_key = StrictPath::from(save.as_path()).interpreted().unwrap().rendered();
        assert!(run("indexed-game", &index).found_files.contains_key(&save_key));
        if case_sensitive {
            let found = run("case-game", &index).found_files;
            assert_eq!(1, found.len());
            assert!(
                found.keys().next().unwrap().raw().to_lowercase().ends_with(
                    "/steamapps/compatdata/4300/pfx/drive_c/users/steamuser/appdata/roaming/mygame/save.dat"
                )
            );
        }
        assert!(run("missing-game", &index).found_files.is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn steam_compatdata_index_falls_back_when_compatdata_is_unreadable() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let steam_root = tmp.path().join("steam");
        let save =
            steam_root.join("steamapps/compatdata/4200/pfx/drive_c/users/steamuser/AppData/Roaming/MyGame/save.dat");
        std::fs::create_dir_all(save.parent().unwrap()).unwrap();
        std::fs::write(&save, "save").unwrap();
        let compatdata = steam_root.join("steamapps/compatdata");

        let manifest = Manifest::load_from_string(
            r#"
            steam-game:
              steam:
                id: 4200
              files:
                <winAppData>/MyGame/save.dat: {}
            "#,
        )
        .unwrap();
        let roots = &[Root::new(StrictPath::from(steam_root.clone()), Store::Steam)];
        let manifest_dir = StrictPath::from(steam_root);

        let original = std::fs::metadata(&compatdata).unwrap().permissions();
        std::fs::set_permissions(&compatdata, std::fs::Permissions::from_mode(0o000)).unwrap();
        let readable = std::fs::read_dir(&compatdata).is_ok();
        let index = SteamIndex::new(roots, &manifest_dir);
        std::fs::set_permissions(&compatdata, original).unwrap();
        if readable {
            // Running as root or with elevated privileges.
            return;
        }

        let scan = |index: &SteamIndex| {
            scan_game_for_backup(
                &manifest.0["steam-game"],
                "steam-game",
                roots,
                &manifest_dir,
                &Launchers::default(),
                &BackupFilter::default(),
                None,
                &ToggledPaths::default(),
                &ToggledRegistry::default(),
                None,
                &[],
                false,
                &Default::default(),
                ONLY_CONSTRUCTIVE,
                index,
            )
        };

        let indexed = scan(&index);
        let unindexed = scan(&SteamIndex::default());
        assert_eq!(indexed.found_files, unindexed.found_files);
        let save_key = StrictPath::from(save.as_path()).interpreted().unwrap().rendered();
        assert!(indexed.found_files.contains_key(&save_key));
    }

    #[test]
    fn steam_compatdata_index_matches_proton_registry_scan() {
        let tmp = tempfile::tempdir().unwrap();
        let steam_root = tmp.path().join("steam[1]");
        let reg = steam_root.join("steamapps/compatdata/4200/pfx/user.reg");
        std::fs::create_dir_all(reg.parent().unwrap()).unwrap();
        std::fs::write(&reg, "WINE REGISTRY Version 2\n").unwrap();

        let manifest = Manifest::load_from_string(
            r#"
            present-game:
              steam:
                id: 4200
              registry:
                HKEY_CURRENT_USER/Software/MyGame: {}
            missing-game:
              steam:
                id: 4400
              registry:
                HKEY_CURRENT_USER/Software/MissingGame: {}
            "#,
        )
        .unwrap();

        let roots = &[Root::new(StrictPath::from(steam_root.clone()), Store::Steam)];
        let manifest_dir = StrictPath::from(tmp.path());
        let index = SteamIndex::new(roots, &manifest_dir);
        let unindexed = SteamIndex::default();
        let root_globbable = roots[0].path().globbable();
        assert!(index.may_have_compatdata(&root_globbable, 4200));
        assert!(!index.may_have_compatdata(&root_globbable, 4400));

        let run = |name: &str, index: &SteamIndex| {
            scan_game_for_backup(
                &manifest.0[name],
                name,
                roots,
                &manifest_dir,
                &Launchers::default(),
                &BackupFilter::default(),
                None,
                &ToggledPaths::default(),
                &ToggledRegistry::default(),
                None,
                &[],
                false,
                &Default::default(),
                ONLY_CONSTRUCTIVE,
                index,
            )
        };

        for name in ["present-game", "missing-game"] {
            assert_eq!(
                run(name, &unindexed).found_files,
                run(name, &index).found_files,
                "{name}"
            );
        }

        let reg_key = StrictPath::from(reg).interpreted().unwrap().rendered();
        assert!(run("present-game", &index).found_files.contains_key(&reg_key));
        assert!(run("missing-game", &index).found_files.is_empty());
    }

    #[test]
    fn can_scan_game_for_backup_merges_tags_across_overlapping_entries() {
        let tmp = tempfile::tempdir().unwrap();
        let save_path = tmp.path().join("mygame/save.txt");
        std::fs::create_dir_all(save_path.parent().unwrap()).unwrap();
        std::fs::write(&save_path, "hello").unwrap();

        let expected_key = StrictPath::from(save_path).interpreted().unwrap().rendered();
        let manifest = Manifest::load_from_string(
            r#"
            mygame:
              files:
                <root>/<game>/save.txt:
                  tags:
                    - config
                <root>/<game>:
                  tags:
                    - save
            "#,
        )
        .unwrap();

        let roots = &[Root::new(StrictPath::from(tmp.path()), Store::Other)];
        let scan = scan_game_for_backup(
            &manifest.0["mygame"],
            "mygame",
            roots,
            &StrictPath::from(tmp.path()),
            &Launchers::default(),
            &BackupFilter::default(),
            None,
            &ToggledPaths::default(),
            &ToggledRegistry::default(),
            None,
            &[],
            false,
            &Default::default(),
            ONLY_CONSTRUCTIVE,
            &Default::default(),
        );

        assert_eq!(
            Some(&BTreeSet::from([Tag::Save, Tag::Config])),
            scan.found_files.get(&expected_key).map(|f| &f.tags)
        );
    }

    #[test]
    fn can_scan_game_for_backup_marks_removed_and_suppresses_redirected_removal() {
        let tmp = tempfile::tempdir().unwrap();
        let live_path = tmp.path().join("mygame/present.txt");
        std::fs::create_dir_all(live_path.parent().unwrap()).unwrap();
        std::fs::write(&live_path, "a").unwrap();

        let live_key = StrictPath::from(live_path).interpreted().unwrap().rendered();
        let live_hash = live_key.sha1();
        let missing_key = StrictPath::from(tmp.path())
            .interpreted()
            .unwrap()
            .rendered()
            .joined("mygame/gone.txt")
            .rendered();
        let redirected_target = StrictPath::from(tmp.path())
            .interpreted()
            .unwrap()
            .rendered()
            .joined("redirected/present.txt")
            .rendered();

        let manifest = Manifest::load_from_string(
            r#"
            mygame:
              files:
                <root>/<game>: {}
            "#,
        )
        .unwrap();
        let roots = &[Root::new(StrictPath::from(tmp.path()), Store::Other)];

        let previous = LatestBackup {
            scan: ScanInfo {
                found_files: hash_map! {
                    StrictPath::new("/backup/mygame/present.txt"): ScannedFile {
                        size: 1,
                        hash: live_hash,
                        original_path: Some(live_key.clone()),
                        ..Default::default()
                    },
                    StrictPath::new("/backup/mygame/gone.txt"): ScannedFile {
                        size: 5,
                        hash: s("deadbeef"),
                        original_path: Some(missing_key.clone()),
                        ..Default::default()
                    },
                },
                ..Default::default()
            },
            when: chrono::Utc::now(),
            registry_content: None,
        };

        // Without redirect: present file is Same, missing file is marked Removed.
        let scan = scan_game_for_backup(
            &manifest.0["mygame"],
            "mygame",
            roots,
            &StrictPath::from(tmp.path()),
            &Launchers::default(),
            &BackupFilter::default(),
            None,
            &ToggledPaths::default(),
            &ToggledRegistry::default(),
            Some(&previous),
            &[],
            false,
            &Default::default(),
            ONLY_CONSTRUCTIVE,
            &Default::default(),
        );
        assert_eq!(
            Some(ScanChange::Same),
            scan.found_files.get(&live_key).map(|f| f.change)
        );
        assert_eq!(
            Some(&ScannedFile {
                change: ScanChange::Removed,
                size: 0,
                hash: s(""),
                redirected: None,
                original_path: None,
                ignored: false,
                container: None,
                tags: Default::default(),
            }),
            scan.found_files.get(&missing_key)
        );

        // With backup redirect on live_key: live_key is New with redirect and NOT falsely marked Removed.
        let scan_redirected = scan_game_for_backup(
            &manifest.0["mygame"],
            "mygame",
            roots,
            &StrictPath::from(tmp.path()),
            &Launchers::default(),
            &BackupFilter::default(),
            None,
            &ToggledPaths::default(),
            &ToggledRegistry::default(),
            Some(&previous),
            &[RedirectConfig {
                kind: RedirectKind::Backup,
                source: live_key.clone(),
                target: redirected_target.clone(),
            }],
            false,
            &Default::default(),
            ONLY_CONSTRUCTIVE,
            &Default::default(),
        );
        assert_eq!(
            Some(ScanChange::New),
            scan_redirected.found_files.get(&live_key).map(|f| f.change)
        );
        assert_eq!(
            Some(Some(redirected_target)),
            scan_redirected.found_files.get(&live_key).map(|f| f.redirected.clone())
        );
        assert_eq!(
            Some(ScanChange::Removed),
            scan_redirected.found_files.get(&missing_key).map(|f| f.change)
        );

        // When a previous backup has a restore/Wine redirect (original_path -> redirected),
        // keeping the file at original_path does NOT produce a phantom Removed entry for the redirected path.
        let restore_redirect_target = StrictPath::from(tmp.path().join("other-prefix/present.txt"));
        let previous_with_restore_redirect = LatestBackup {
            scan: ScanInfo {
                found_files: hash_map! {
                    StrictPath::new("/backup/mygame/present.txt"): ScannedFile {
                        size: 1,
                        hash: live_key.sha1(),
                        original_path: Some(live_key.clone()),
                        redirected: Some(restore_redirect_target.clone()),
                        ..Default::default()
                    },
                },
                ..Default::default()
            },
            when: chrono::Utc::now(),
            registry_content: None,
        };
        let scan_restore_redirected = scan_game_for_backup(
            &manifest.0["mygame"],
            "mygame",
            roots,
            &StrictPath::from(tmp.path()),
            &Launchers::default(),
            &BackupFilter::default(),
            None,
            &ToggledPaths::default(),
            &ToggledRegistry::default(),
            Some(&previous_with_restore_redirect),
            &[],
            false,
            &Default::default(),
            ONLY_CONSTRUCTIVE,
            &Default::default(),
        );
        assert_eq!(
            Some(ScanChange::Same),
            scan_restore_redirected.found_files.get(&live_key).map(|f| f.change)
        );
        assert!(
            !scan_restore_redirected
                .found_files
                .contains_key(&restore_redirect_target)
        );
        assert_eq!(ScanChange::Same, scan_restore_redirected.overall_change());
    }

    #[test]
    fn prepare_backup_target_creates_dirs_and_rejects_regular_file() {
        let tmp = tempfile::tempdir().unwrap();

        let nested_dir = StrictPath::from(tmp.path().join("nested/backup"));
        assert_eq!(Ok(()), prepare_backup_target(&nested_dir));
        assert!(nested_dir.is_dir());
        assert_eq!(Ok(()), prepare_backup_target(&nested_dir));

        let regular_file = StrictPath::from(tmp.path().join("regular.txt"));
        std::fs::write(regular_file.as_std_path_buf().unwrap(), "data").unwrap();
        assert_eq!(
            Err(Error::CannotPrepareBackupTarget {
                path: regular_file.clone(),
            }),
            prepare_backup_target(&regular_file)
        );

        let child_of_file = regular_file.joined("child");
        assert_eq!(
            Err(Error::CannotPrepareBackupTarget {
                path: child_of_file.clone(),
            }),
            prepare_backup_target(&child_of_file)
        );
    }

    #[test]
    fn compare_games_by_name_size_and_status() {
        use std::cmp::Ordering;

        use crate::scan::layout::{Backup, FullBackup};

        let mut config = Config::default();
        config.disable_game_for_backup("disabled-new");
        config.disable_game_for_backup("disabled-unknown");
        config.disable_game_for_restore("disabled-restore-new");

        let empty = ScanInfo::default();

        // SortKey::Name: case-insensitive, then case-sensitive tie-break, using display titles.
        assert_eq!(
            Ordering::Less,
            compare_games(SortKey::Name, &config, "alpha", &empty, None, "Beta", &empty, None)
        );
        assert_eq!(
            Ordering::Greater,
            compare_games(SortKey::Name, &config, "Bravo", &empty, None, "alpha", &empty, None)
        );
        assert_eq!(
            Ordering::Less,
            compare_games(SortKey::Name, &config, "Alpha", &empty, None, "alpha", &empty, None)
        );
        assert_eq!(
            Ordering::Equal,
            compare_games(SortKey::Name, &config, "alpha", &empty, None, "alpha", &empty, None)
        );

        // SortKey::Size: accounts for BackupInfo failures and discarded backups, then tie-breaks by game_name.
        let f1 = StrictPath::new("/f1");
        let f2 = StrictPath::new("/f2");
        let f3 = StrictPath::new("/f3");
        let size_b = ScanInfo {
            game_name: s("game-b"),
            found_files: hash_map! {
                f1.clone(): ScannedFile::with_change(60, "h1", ScanChange::New),
                f2: ScannedFile::with_change(40, "h2", ScanChange::New),
            },
            ..Default::default()
        };
        let size_a = ScanInfo {
            game_name: s("game-a"),
            found_files: hash_map! {
                f3: ScannedFile::with_change(70, "h3", ScanChange::New),
            },
            ..Default::default()
        };
        assert_eq!(
            Ordering::Greater,
            compare_games(SortKey::Size, &config, "x", &size_b, None, "y", &size_a, None)
        );

        let fail_60 = BackupInfo {
            failed_files: hash_map! { f1: BackupError::Test },
            ..Default::default()
        };
        assert_eq!(
            Ordering::Less,
            compare_games(SortKey::Size, &config, "x", &size_b, Some(&fail_60), "y", &size_a, None)
        );

        let equal_size_b = ScanInfo {
            game_name: s("game-b"),
            found_files: hash_map! {
                StrictPath::new("/eq"): ScannedFile::with_change(70, "h4", ScanChange::New),
            },
            ..Default::default()
        };
        assert_eq!(
            Ordering::Greater,
            compare_games(SortKey::Size, &config, "a", &equal_size_b, None, "z", &size_a, None)
        );

        let discarded = BackupInfo {
            discarded: true,
            ..Default::default()
        };
        assert_eq!(
            Ordering::Less,
            compare_games(
                SortKey::Size,
                &config,
                "x",
                &size_b,
                Some(&discarded),
                "y",
                &size_a,
                None
            )
        );

        // SortKey::Status: disabled games demote to Same, while Unknown stays Unknown.
        let enabled_new = ScanInfo {
            game_name: s("enabled-new"),
            found_files: hash_map! {
                "a".into(): ScannedFile::with_change(1, "h1", ScanChange::New),
            },
            ..Default::default()
        };
        let enabled_diff = ScanInfo {
            game_name: s("enabled-diff"),
            found_files: hash_map! {
                "a".into(): ScannedFile::with_change(1, "h1", ScanChange::Different),
            },
            ..Default::default()
        };
        let enabled_same = ScanInfo {
            game_name: s("enabled-same"),
            found_files: hash_map! {
                "a".into(): ScannedFile::with_change(1, "h1", ScanChange::Same),
            },
            ..Default::default()
        };
        let disabled_new = ScanInfo {
            game_name: s("disabled-new"),
            found_files: hash_map! {
                "a".into(): ScannedFile::with_change(1, "h1", ScanChange::New),
            },
            ..Default::default()
        };
        let disabled_unknown = ScanInfo {
            game_name: s("disabled-unknown"),
            ..Default::default()
        };
        let disabled_restore_new = ScanInfo {
            game_name: s("disabled-restore-new"),
            found_files: hash_map! {
                "a".into(): ScannedFile::with_change(1, "h1", ScanChange::New),
            },
            backup: Some(Backup::Full(FullBackup::default())),
            ..Default::default()
        };
        let enabled_restore_diff = ScanInfo {
            game_name: s("enabled-restore-diff"),
            found_files: hash_map! {
                "a".into(): ScannedFile::with_change(1, "h1", ScanChange::Different),
            },
            backup: Some(Backup::Full(FullBackup::default())),
            ..Default::default()
        };

        assert_eq!(
            Ordering::Less,
            compare_games(
                SortKey::Status,
                &config,
                "x",
                &enabled_new,
                None,
                "y",
                &enabled_diff,
                None
            )
        );
        // disabled-new (demoted to Same) sorts after enabled-diff (Different).
        assert_eq!(
            Ordering::Greater,
            compare_games(
                SortKey::Status,
                &config,
                "x",
                &disabled_new,
                None,
                "y",
                &enabled_diff,
                None
            )
        );
        // disabled-new (demoted to Same) ties with enabled-same (Same) and breaks by game_name.
        assert_eq!(
            Ordering::Less,
            compare_games(
                SortKey::Status,
                &config,
                "z",
                &disabled_new,
                None,
                "a",
                &enabled_same,
                None
            )
        );
        // disabled-unknown remains Unknown and sorts after enabled-same (Same).
        assert_eq!(
            Ordering::Greater,
            compare_games(
                SortKey::Status,
                &config,
                "a",
                &disabled_unknown,
                None,
                "z",
                &enabled_same,
                None
            )
        );
        // Restore-mode disabled game demotes to Same based on restore ignored_games.
        assert_eq!(
            Ordering::Greater,
            compare_games(
                SortKey::Status,
                &config,
                "x",
                &disabled_restore_new,
                None,
                "y",
                &enabled_restore_diff,
                None
            )
        );
    }

    #[test]
    fn game_file_target_ignores_redirect_producing_relative_path() {
        let original = StrictPath::new("/saves/game/slot1.dat");
        let redirects = vec![RedirectConfig {
            kind: RedirectKind::Backup,
            source: StrictPath::new("/saves"),
            target: StrictPath::new("relative/saves"),
        }];

        assert_eq!(
            None,
            game_file_target(&original, &redirects, false, ScanKind::Backup, None, None),
        );
    }

    #[test]
    fn scan_game_for_backup_detects_removed_file_with_cross_os_redirect() {
        let tmp = tempfile::tempdir().unwrap();
        let save_dir = StrictPath::from(tmp.path().join("saves"));
        let keep_file = save_dir.joined("keep.dat");
        keep_file.create_parent_dir().unwrap();
        keep_file.write_with_content("keep").unwrap();

        let cross_os_target = if Os::HOST == Os::Windows {
            StrictPath::new("/home/deck/saves")
        } else {
            StrictPath::new("C:/Users/Deck/saves")
        };
        let redirects = vec![RedirectConfig {
            kind: RedirectKind::Backup,
            source: save_dir.clone(),
            target: cross_os_target.clone(),
        }];

        let previous = LatestBackup {
            scan: ScanInfo {
                game_name: s("game"),
                found_files: hash_map! {
                    StrictPath::new("/backup/keep.dat"): ScannedFile {
                        size: 4,
                        hash: keep_file.sha1(),
                        original_path: Some(cross_os_target.joined("keep.dat")),
                        ..Default::default()
                    },
                    StrictPath::new("/backup/deleted.dat"): ScannedFile {
                        size: 7,
                        hash: s("deleted-hash"),
                        original_path: Some(cross_os_target.joined("deleted.dat")),
                        ..Default::default()
                    },
                },
                ..Default::default()
            },
            when: chrono::Utc::now(),
            registry_content: None,
        };

        let game = Game {
            files: btree_map! {
                save_dir.joined("*").render(): GameFileEntry::default(),
            },
            ..Default::default()
        };

        let scan = scan_game_for_backup(
            &game,
            "game",
            &[],
            &StrictPath::from(tmp.path()),
            &Launchers::default(),
            &BackupFilter::default(),
            None,
            &ToggledPaths::default(),
            &ToggledRegistry::default(),
            Some(&previous),
            &redirects,
            false,
            &SteamShortcuts::default(),
            false,
            &SteamIndex::default(),
        );

        let removed = scan.found_files.get(&cross_os_target.joined("deleted.dat"));
        assert!(removed.is_some_and(|file| file.change == ScanChange::Removed));
        assert_eq!(ScanChange::Different, scan.overall_change());
    }
}
