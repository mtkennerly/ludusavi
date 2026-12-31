use std::sync::LazyLock;

use crate::{
    path::{CommonPath, Drive, StrictPath},
    resource::manifest::Os,
};

pub const ROOT: &str = "<root>";
pub const GAME: &str = "<game>";
pub const BASE: &str = "<base>";
pub const HOME: &str = "<home>";
pub const STORE_GAME_ID: &str = "<storeGameId>";
pub const STORE_USER_ID: &str = "<storeUserId>";
pub(crate) const STORE_USER_ID_WILDCARD_PREFIX: &str = "*<storeUserId>";
pub(crate) const STORE_USER_ID_WILDCARD_SUFFIX: &str = "<storeUserId>*";
pub const OS_USER_NAME: &str = "<osUserName>";
pub const WIN_APP_DATA: &str = "<winAppData>";
pub const WIN_LOCAL_APP_DATA: &str = "<winLocalAppData>";
pub const WIN_LOCAL_APP_DATA_LOW: &str = "<winLocalAppDataLow>";
pub const WIN_DOCUMENTS: &str = "<winDocuments>";
pub const WIN_PUBLIC: &str = "<winPublic>";
pub const WIN_PROGRAM_DATA: &str = "<winProgramData>";
pub const WIN_DIR: &str = "<winDir>";
pub const XDG_DATA: &str = "<xdgData>";
pub const XDG_CONFIG: &str = "<xdgConfig>";

pub const ALL: &[&str] = &[
    ROOT,
    GAME,
    BASE,
    HOME,
    STORE_GAME_ID,
    STORE_USER_ID,
    OS_USER_NAME,
    WIN_APP_DATA,
    WIN_LOCAL_APP_DATA,
    WIN_LOCAL_APP_DATA_LOW,
    WIN_DOCUMENTS,
    WIN_PUBLIC,
    WIN_PROGRAM_DATA,
    WIN_DIR,
    XDG_DATA,
    XDG_CONFIG,
];

#[derive(Debug, Clone, PartialEq, Eq)]
struct Candidate {
    drive: Drive,
    parts: Vec<String>,
    token: &'static str,
}

#[derive(Debug, Default)]
struct Paths<'a> {
    home: Option<&'a str>,
    data: Option<&'a str>,
    data_local: Option<&'a str>,
    data_local_low: Option<&'a str>,
    config: Option<&'a str>,
    document: Option<&'a str>,
    public: Option<&'a str>,
    saved_games: Option<&'a str>,
}

fn lexical_parts_for_placeholder(path: &str) -> Option<(Drive, Vec<String>)> {
    let (drive, parts) = StrictPath::new(path).lexical_parts();
    match drive {
        Some(drive @ (Drive::Root | Drive::Windows(_))) => Some((drive, parts)),
        None | Some(Drive::WindowsRelative(_)) => None,
    }
}

fn segments_match(a: &str, b: &str, case_sensitive: bool) -> bool {
    if case_sensitive {
        a == b
    } else if a.is_ascii() && b.is_ascii() {
        a.eq_ignore_ascii_case(b)
    } else {
        a.to_lowercase() == b.to_lowercase()
    }
}

fn drives_match(a: &Drive, b: &Drive, case_sensitive: bool) -> bool {
    match (a, b) {
        (Drive::Root, Drive::Root) => true,
        (Drive::Windows(a), Drive::Windows(b)) => segments_match(a, b, case_sensitive),
        _ => false,
    }
}

fn is_unc(drive: &Drive) -> bool {
    matches!(drive, Drive::Windows(id) if id.starts_with(r"\\"))
}

fn push_prefix(candidates: &mut Vec<Candidate>, prefix: &str, token: &'static str) {
    let Some((drive, raw_parts)) = lexical_parts_for_placeholder(prefix) else {
        return;
    };
    if raw_parts.is_empty() && !is_unc(&drive) {
        return;
    }

    let globetter_parts: Vec<String> = raw_parts.iter().map(|p| globetter::Pattern::escape(p)).collect();
    let globset_parts: Vec<String> = raw_parts.iter().map(|p| globset::escape(p)).collect();

    for parts in [raw_parts, globetter_parts, globset_parts] {
        if !candidates
            .iter()
            .any(|existing| existing.drive == drive && existing.parts == parts)
        {
            candidates.push(Candidate {
                drive: drive.clone(),
                parts,
                token,
            });
        }
    }
}

fn build_candidates(os: Os, paths: Paths<'_>) -> Vec<Candidate> {
    let mut candidates = Vec::new();

    if os == Os::Windows {
        if let Some(path) = paths.data_local_low {
            push_prefix(&mut candidates, path, WIN_LOCAL_APP_DATA_LOW);
        }
        if let Some(path) = paths.data_local {
            push_prefix(&mut candidates, path, WIN_LOCAL_APP_DATA);
        }
        if let Some(path) = paths.data {
            push_prefix(&mut candidates, path, WIN_APP_DATA);
        }
        if let Some(path) = paths.document {
            push_prefix(&mut candidates, path, WIN_DOCUMENTS);
        }
        if let Some(path) = paths.saved_games {
            push_prefix(&mut candidates, path, "<home>/Saved Games");
        }
        if let Some(path) = paths.public {
            push_prefix(&mut candidates, path, WIN_PUBLIC);
        }
        push_prefix(&mut candidates, "C:/ProgramData", WIN_PROGRAM_DATA);
        push_prefix(&mut candidates, "C:/Windows", WIN_DIR);
        if let Some(path) = paths.home {
            push_prefix(&mut candidates, path, HOME);
        }
    } else {
        if let Some(path) = paths.data {
            push_prefix(&mut candidates, path, XDG_DATA);
        }
        if let Some(path) = paths.config {
            push_prefix(&mut candidates, path, XDG_CONFIG);
        }
        if os == Os::Linux
            && let Some(home) = paths.home
        {
            let home_trimmed = home.trim_end_matches(['/', '\\']);
            if !home_trimmed.is_empty() {
                push_prefix(&mut candidates, &format!("{home_trimmed}/.local/share"), XDG_DATA);
                push_prefix(&mut candidates, &format!("{home_trimmed}/.config"), XDG_CONFIG);
            }
        }
        if let Some(path) = paths.home {
            push_prefix(&mut candidates, path, HOME);
        }
    }

    candidates
}

fn host_candidates() -> &'static [Candidate] {
    static CANDIDATES: LazyLock<Vec<Candidate>> = LazyLock::new(|| {
        build_candidates(
            Os::HOST,
            Paths {
                home: CommonPath::Home.get(),
                data: CommonPath::Data.get(),
                data_local: CommonPath::DataLocal.get(),
                data_local_low: CommonPath::DataLocalLow.get(),
                config: CommonPath::Config.get(),
                document: CommonPath::Document.get(),
                public: CommonPath::Public.get(),
                saved_games: CommonPath::SavedGames.get(),
            },
        )
    });
    &CANDIDATES
}

fn from_parts_with(drive: &Drive, parts: &[String], candidates: &[Candidate], case_sensitive: bool) -> Option<String> {
    if parts.is_empty() && !is_unc(drive) {
        return None;
    }

    let mut best: Option<(usize, &str)> = None;
    for candidate in candidates {
        if candidate.parts.len() > parts.len() || !drives_match(drive, &candidate.drive, case_sensitive) {
            continue;
        }
        let matches = parts
            .iter()
            .zip(&candidate.parts)
            .all(|(a, b)| segments_match(a, b, case_sensitive));
        if matches && best.is_none_or(|(best_len, _)| candidate.parts.len() > best_len) {
            best = Some((candidate.parts.len(), candidate.token));
        }
    }

    let (prefix_len, placeholder) = best?;
    let tail = &parts[prefix_len..];
    if tail.is_empty() {
        Some(placeholder.to_string())
    } else {
        Some(format!("{placeholder}/{}", tail.join("/")))
    }
}

#[cfg(test)]
fn from_path_with(path: &str, candidates: &[Candidate], case_sensitive: bool) -> Option<String> {
    let (drive, parts) = lexical_parts_for_placeholder(path)?;
    from_parts_with(&drive, &parts, candidates, case_sensitive)
}

pub fn from_path(path: &str) -> Option<String> {
    let (drive, parts) = lexical_parts_for_placeholder(path)?;
    from_parts_with(&drive, &parts, host_candidates(), Os::HOST.is_case_sensitive())
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn from_path_matches_longest_prefix_and_handles_edge_cases() {
        let win_candidates = build_candidates(
            Os::Windows,
            Paths {
                home: Some("C:/Users/Alice"),
                data: Some("C:/Users/Alice/AppData/Roaming"),
                data_local: Some("C:/Users/Alice/AppData/Local"),
                data_local_low: Some("C:/Users/Alice/AppData/LocalLow"),
                document: Some("C:/Users/Alice/Documents"),
                public: Some("C:/Users/Public"),
                saved_games: Some("D:/Saved Games"),
                ..Default::default()
            },
        );

        // Longest prefix wins, preserving tail casing.
        assert_eq!(
            Some("<winLocalAppDataLow>/Dev/MyGame/save.dat".to_string()),
            from_path_with(
                "c:/users/alice/appdata/locallow/Dev/MyGame/save.dat",
                &win_candidates,
                false,
            ),
        );
        assert_eq!(
            Some("<winLocalAppData>/MyGame".to_string()),
            from_path_with("C:/Users/Alice/AppData/Local/MyGame", &win_candidates, false),
        );

        // Exact folder match omits trailing slash; mixed/trailing slashes and verbatim prefixes are normalized.
        assert_eq!(
            Some("<winDocuments>".to_string()),
            from_path_with(r"C:\Users\Alice\Documents\", &win_candidates, false),
        );
        assert_eq!(
            Some("<winDocuments>/My Game/saves".to_string()),
            from_path_with(r"C:\Users\Alice\Documents\My Game\saves\", &win_candidates, false),
        );
        assert_eq!(
            Some("<winDocuments>/MyGame".to_string()),
            from_path_with(r"\\?\C:\Users\Alice\Documents\MyGame", &win_candidates, false),
        );

        // Moved Windows Saved Games (with and without tail).
        assert_eq!(
            Some("<home>/Saved Games/MyGame".to_string()),
            from_path_with("D:/Saved Games/MyGame", &win_candidates, false),
        );
        assert_eq!(
            Some("<home>/Saved Games".to_string()),
            from_path_with("D:/Saved Games", &win_candidates, false),
        );

        // Parent/current directory segments are normalized before prefix matching.
        assert_eq!(
            Some("<home>/Downloads/MyGame".to_string()),
            from_path_with("C:/Users/Alice/Documents/../Downloads/MyGame", &win_candidates, false),
        );
        assert_eq!(
            Some("<winAppData>/MyGame".to_string()),
            from_path_with(
                "C:/Users/Alice/AppData/Local/../Roaming/./MyGame",
                &win_candidates,
                false
            ),
        );

        // Placeholders in the tail (such as <osUserName>) are preserved verbatim.
        assert_eq!(
            Some("<winDocuments>/<osUserName>/save.dat".to_string()),
            from_path_with("C:/Users/Alice/Documents/<osUserName>/save.dat", &win_candidates, false),
        );

        // Glob-escaped prefixes match raw, globetter-escaped, and globset-escaped inputs.
        let escaped_candidates = build_candidates(
            Os::Windows,
            Paths {
                data_local: Some(r"C:\Users\Alice [1]{2}\AppData\Local"),
                ..Default::default()
            },
        );
        for prefix in [
            r"C:\Users\Alice [1]{2}\AppData\Local",
            r"C:\Users\Alice [[]1[]]{2}\AppData\Local",
            r"C:/Users/Alice [[]1[]][{]2[}]/AppData/Local",
        ] {
            assert_eq!(
                Some("<winLocalAppData>/Game/save [[]2[]].dat".to_string()),
                from_path_with(&format!("{prefix}/Game/save [[]2[]].dat"), &escaped_candidates, false),
            );
        }

        // Non-ASCII case-insensitive matching on Windows.
        let unicode_candidates = build_candidates(
            Os::Windows,
            Paths {
                document: Some(r"C:\Users\Élodie\Documents"),
                ..Default::default()
            },
        );
        assert_eq!(
            Some("<winDocuments>/MyGame".to_string()),
            from_path_with("c:/users/élodie/documents/MyGame", &unicode_candidates, false),
        );

        // UNC Documents match UNC paths (both `\\` and `//`), including UNC share roots,
        // and not Unix-style root paths.
        let unc_candidates = build_candidates(
            Os::Windows,
            Paths {
                document: Some(r"\\fileserver\users\Alice\Documents"),
                saved_games: Some(r"\\nas\SavedGames"),
                ..Default::default()
            },
        );
        assert_eq!(
            Some("<winDocuments>/MyGame".to_string()),
            from_path_with(r"\\fileserver\users\Alice\Documents\MyGame", &unc_candidates, false),
        );
        assert_eq!(
            Some("<winDocuments>/MyGame".to_string()),
            from_path_with("//fileserver/users/Alice/Documents/MyGame", &unc_candidates, false),
        );
        assert_eq!(
            Some("<home>/Saved Games".to_string()),
            from_path_with(r"\\nas\SavedGames", &unc_candidates, false),
        );
        assert_eq!(
            Some("<home>/Saved Games/MyGame".to_string()),
            from_path_with(r"\\nas\SavedGames\MyGame", &unc_candidates, false),
        );
        assert_eq!(
            None,
            from_path_with("/fileserver/users/Alice/Documents/MyGame", &unc_candidates, false),
        );

        // Verbatim prefix in a candidate does not produce bogus escaped-`?` candidates.
        let mut verbatim_candidates = Vec::new();
        push_prefix(&mut verbatim_candidates, r"\\?\C:\Users\Alice\Documents", WIN_DOCUMENTS);
        assert_eq!(1, verbatim_candidates.len());
        assert_eq!(
            Some("<winDocuments>/MyGame".to_string()),
            from_path_with(r"C:\Users\Alice\Documents\MyGame", &verbatim_candidates, false),
        );

        // Linux case-sensitive matching, component boundaries, and Flatpak default XDG paths.
        let linux_flatpak_candidates = build_candidates(
            Os::Linux,
            Paths {
                home: Some("/home/deck"),
                data: Some("/home/deck/.var/app/com.github.mtkennerly.ludusavi/data"),
                config: Some("/home/deck/.var/app/com.github.mtkennerly.ludusavi/config"),
                ..Default::default()
            },
        );
        assert_eq!(
            Some("<xdgData>/MyGame".to_string()),
            from_path_with("/home/deck/.local/share/MyGame", &linux_flatpak_candidates, true),
        );
        assert_eq!(
            Some("<xdgConfig>/MyGame".to_string()),
            from_path_with("/home/deck/.config/MyGame", &linux_flatpak_candidates, true),
        );
        assert_eq!(
            Some("<home>/Games/MyGame".to_string()),
            from_path_with("/home/deck/Games/MyGame", &linux_flatpak_candidates, true),
        );
        assert_eq!(
            None,
            from_path_with("/home/Deck/.local/share/MyGame", &linux_flatpak_candidates, true),
        );
        assert_eq!(
            None,
            from_path_with("/home/deck2/saves", &linux_flatpak_candidates, true),
        );
        assert_eq!(
            None,
            from_path_with("//home/deck/saves", &linux_flatpak_candidates, true),
        );

        // Bare `/` candidate is ignored so unrelated paths are not rewritten.
        let mut bare_root_candidates = Vec::new();
        push_prefix(&mut bare_root_candidates, "/", "<root>");
        assert!(bare_root_candidates.is_empty());

        // Empty, relative, drive-relative, tilde, and already-placeholder paths return None.
        for raw in [
            "",
            "   ",
            "saves/save.dat",
            "C:Users/Alice/Documents/MyGame",
            "~",
            "~/saves",
            "<home>/saves",
            "<winAppData>/game",
        ] {
            assert_eq!(None, from_path_with(raw, &win_candidates, false));
        }
    }
}
