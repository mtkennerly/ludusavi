use std::sync::LazyLock;

use regex::Regex;

use crate::path::StrictPath;

pub(super) const SYSTEM_USERS: &[&str] = &["public", "default", "default user", "all users"];

#[derive(Clone, Debug)]
pub struct Prefix {
    pub path: StrictPath,
    pub wine_user: String,
}

impl Prefix {
    fn users_dir(candidate: &StrictPath) -> Option<StrictPath> {
        let drive_c = candidate.joined("drive_c");
        if !drive_c.is_dir() {
            return None;
        }

        let has_marker = candidate.joined("system.reg").exists()
            || candidate.joined("user.reg").exists()
            || candidate.joined("dosdevices").is_dir();
        if !has_marker {
            return None;
        }

        let users = drive_c.joined("users");
        users.is_dir().then_some(users)
    }

    /// Validate a candidate Wine prefix path.
    ///
    /// `candidate/drive_c` must exist as a directory.
    /// At least one of `candidate/system.reg`, `candidate/user.reg`, or
    /// `candidate/dosdevices` must exist.
    /// `candidate/drive_c/users` must exist as a directory.
    pub fn validated(candidate: &StrictPath) -> Option<Self> {
        let users = Self::users_dir(candidate)?;
        let wine_user = detect_wine_user_from_live_path(&users)?;
        Some(Prefix {
            path: candidate.clone(),
            wine_user,
        })
    }

    /// Check whether `candidate` is a valid existing Wine prefix directory
    /// that still contains `wine_user` (if specified).
    pub fn has_valid_layout_for_user(candidate: &StrictPath, wine_user: Option<&str>) -> bool {
        let Some(users) = Self::users_dir(candidate) else {
            return false;
        };
        match wine_user {
            None => true,
            Some(user) => users.joined(user).is_dir(),
        }
    }
}

fn detect_wine_user_from_live_path(users_path: &StrictPath) -> Option<String> {
    let mut candidates = vec![];
    for entry in users_path.read_dir().ok()?.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let lower = name.to_ascii_lowercase();
        if !SYSTEM_USERS.contains(&lower.as_str()) && entry.path().is_dir() {
            candidates.push(name);
        }
    }

    if candidates.len() == 1 {
        return candidates.into_iter().next();
    }

    if let Some(user) = candidates.iter().find(|c| c.eq_ignore_ascii_case("steamuser")) {
        return Some(user.clone());
    }

    None
}

/// Detect the Wine user from a path under a Wine prefix.
/// Looks for `drive_c/users/<username>/` pattern.
pub fn detect_wine_user_from_raw_path(path: &str, prefix: &str) -> Option<String> {
    static PATTERN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^drive_c/users/([^/]+)(?:/|$)").unwrap());

    let relative = StrictPath::new(path)
        .case_insensitive_tail_for(&StrictPath::new(prefix))?
        .join("/");
    PATTERN
        .captures(&relative)
        .and_then(|captures| captures.get(1))
        .map(|user| user.as_str().to_string())
        .filter(|user| !SYSTEM_USERS.contains(&user.to_ascii_lowercase().as_str()))
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;
    use std::fs;

    fn create_test_prefix(base: &str) -> String {
        let prefix = format!("{}/test_prefix", base);
        let _ = fs::create_dir_all(format!("{}/drive_c/users/steamuser", prefix));
        let _ = fs::create_dir_all(format!("{}/drive_c/users/Public", prefix));
        let _ = fs::create_dir_all(format!("{}/dosdevices", prefix));
        let _ = fs::File::create(format!("{}/system.reg", prefix));
        prefix
    }

    #[test]
    fn valid_prefix_with_system_reg() {
        let tmp = tempfile::tempdir().unwrap();
        let prefix = create_test_prefix(tmp.path().to_str().unwrap());
        let result = Prefix::validated(&StrictPath::new(&prefix)).unwrap();
        assert_eq!(result.wine_user, "steamuser");
    }

    #[test]
    fn fails_without_drive_c() {
        let tmp = tempfile::tempdir().unwrap();
        let prefix = format!("{}/no_drive_c", tmp.path().to_str().unwrap());
        let _ = fs::create_dir_all(&prefix);
        let _ = fs::File::create(format!("{}/system.reg", prefix));
        assert!(Prefix::validated(&StrictPath::new(&prefix)).is_none());
    }

    #[test]
    fn fails_without_markers() {
        let tmp = tempfile::tempdir().unwrap();
        let prefix = format!("{}/no_markers", tmp.path().to_str().unwrap());
        let _ = fs::create_dir_all(format!("{}/drive_c/users/testuser", prefix));
        assert!(Prefix::validated(&StrictPath::new(&prefix)).is_none());
    }

    #[test]
    fn fails_without_users_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let prefix = format!("{}/no_users", tmp.path().to_str().unwrap());
        let _ = fs::create_dir_all(format!("{}/drive_c", prefix));
        let _ = fs::File::create(format!("{}/system.reg", prefix));
        assert!(Prefix::validated(&StrictPath::new(&prefix)).is_none());
    }

    #[test]
    fn detects_single_wine_user() {
        let tmp = tempfile::tempdir().unwrap();
        let prefix = format!("{}/single_user", tmp.path().to_str().unwrap());
        let _ = fs::create_dir_all(format!("{}/drive_c/users/myuser", prefix));
        let _ = fs::create_dir_all(format!("{}/drive_c/users/Public", prefix));
        let _ = fs::create_dir_all(format!("{}/drive_c/users/Default", prefix));
        let _ = fs::create_dir_all(format!("{}/dosdevices", prefix));
        let _ = fs::File::create(format!("{}/system.reg", prefix));

        let result = Prefix::validated(&StrictPath::new(&prefix)).unwrap();
        assert_eq!(result.wine_user, "myuser");
    }

    #[test]
    fn prefers_steamuser_among_multiple() {
        let tmp = tempfile::tempdir().unwrap();
        let prefix = format!("{}/multi_user", tmp.path().to_str().unwrap());
        let _ = fs::create_dir_all(format!("{}/drive_c/users/steamuser", prefix));
        let _ = fs::create_dir_all(format!("{}/drive_c/users/deck", prefix));
        let _ = fs::create_dir_all(format!("{}/drive_c/users/Public", prefix));
        let _ = fs::create_dir_all(format!("{}/dosdevices", prefix));
        let _ = fs::File::create(format!("{}/system.reg", prefix));

        let result = Prefix::validated(&StrictPath::new(&prefix)).unwrap();
        assert_eq!(result.wine_user, "steamuser");
    }

    #[test]
    fn preserves_steamuser_capitalization() {
        let tmp = tempfile::tempdir().unwrap();
        let prefix = format!("{}/multi_user", tmp.path().to_str().unwrap());
        let _ = fs::create_dir_all(format!("{}/drive_c/users/SteamUser", prefix));
        let _ = fs::create_dir_all(format!("{}/drive_c/users/deck", prefix));
        let _ = fs::create_dir_all(format!("{}/drive_c/users/Public", prefix));
        let _ = fs::create_dir_all(format!("{}/dosdevices", prefix));
        let _ = fs::File::create(format!("{}/system.reg", prefix));

        let result = Prefix::validated(&StrictPath::new(&prefix)).unwrap();
        assert_eq!(result.wine_user, "SteamUser");
    }

    #[test]
    fn rejects_ambiguous_wine_users_without_steamuser() {
        let tmp = tempfile::tempdir().unwrap();
        let prefix = format!("{}/multi_user", tmp.path().to_str().unwrap());
        let _ = fs::create_dir_all(format!("{}/drive_c/users/alice", prefix));
        let _ = fs::create_dir_all(format!("{}/drive_c/users/bob", prefix));
        let _ = fs::create_dir_all(format!("{}/drive_c/users/Public", prefix));
        let _ = fs::create_dir_all(format!("{}/dosdevices", prefix));
        let _ = fs::File::create(format!("{}/system.reg", prefix));

        assert!(Prefix::validated(&StrictPath::new(&prefix)).is_none());
    }

    #[test]
    fn detect_wine_user_from_raw_path_ignores_system_users() {
        let prefix = "/home/deck/prefix";
        assert_eq!(
            Some("steamuser".to_string()),
            detect_wine_user_from_raw_path("/home/deck/prefix/drive_c/users/steamuser/Documents/save.dat", prefix)
        );
        assert_eq!(
            None,
            detect_wine_user_from_raw_path("/home/deck/prefix/drive_c/users/Public/Documents/save.dat", prefix)
        );
        assert_eq!(
            None,
            detect_wine_user_from_raw_path(
                "/home/deck/prefix/drive_c/users/Default/AppData/Roaming/save.dat",
                prefix
            )
        );
    }

    #[test]
    fn valid_prefix_with_user_reg_only() {
        let tmp = tempfile::tempdir().unwrap();
        let prefix = tmp.path().join("user_reg_only");
        fs::create_dir_all(prefix.join("drive_c/users/myuser")).unwrap();
        fs::File::create(prefix.join("user.reg")).unwrap();

        let result = Prefix::validated(&StrictPath::from(prefix.as_path())).unwrap();
        assert_eq!("myuser", result.wine_user);
    }

    #[test]
    fn valid_prefix_with_dosdevices_only() {
        let tmp = tempfile::tempdir().unwrap();
        let prefix = tmp.path().join("dosdevices_only");
        fs::create_dir_all(prefix.join("drive_c/users/myuser")).unwrap();
        fs::create_dir_all(prefix.join("dosdevices")).unwrap();

        let result = Prefix::validated(&StrictPath::from(prefix.as_path())).unwrap();
        assert_eq!("myuser", result.wine_user);

        // A file named `dosdevices` (not a directory) is not a valid marker.
        let bad_prefix = tmp.path().join("dosdevices_file");
        fs::create_dir_all(bad_prefix.join("drive_c/users/myuser")).unwrap();
        fs::File::create(bad_prefix.join("dosdevices")).unwrap();
        assert!(Prefix::validated(&StrictPath::from(bad_prefix.as_path())).is_none());
    }

    #[test]
    fn fails_with_empty_or_system_only_users_dir() {
        let tmp = tempfile::tempdir().unwrap();

        let empty_users = tmp.path().join("empty_users");
        fs::create_dir_all(empty_users.join("drive_c/users")).unwrap();
        fs::File::create(empty_users.join("system.reg")).unwrap();
        assert!(Prefix::validated(&StrictPath::from(empty_users.as_path())).is_none());

        let system_only = tmp.path().join("system_only");
        for sys_user in ["Public", "Default", "Default User", "All Users"] {
            fs::create_dir_all(system_only.join("drive_c/users").join(sys_user)).unwrap();
        }
        fs::File::create(system_only.join("drive_c/users/not_a_dir")).unwrap();
        fs::File::create(system_only.join("system.reg")).unwrap();
        assert!(Prefix::validated(&StrictPath::from(system_only.as_path())).is_none());
    }
}
