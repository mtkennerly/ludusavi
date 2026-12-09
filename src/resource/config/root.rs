use crate::path::StrictPath;

#[derive(
    Clone,
    Debug,
    Default,
    Eq,
    PartialEq,
    Ord,
    PartialOrd,
    Hash,
    serde::Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
)]
#[serde(default, rename_all = "camelCase")]
pub struct Ea {
    /// Where the root is located on your system.
    pub path: StrictPath,
}

#[derive(
    Clone,
    Debug,
    Default,
    Eq,
    PartialEq,
    Ord,
    PartialOrd,
    Hash,
    serde::Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
)]
#[serde(default, rename_all = "camelCase")]
pub struct Epic {
    /// Where the root is located on your system.
    pub path: StrictPath,
}

impl Epic {
    pub const FLATPAK_SUFFIX: &str = ".var/app/com.epicgames.eglv2/data/com.epicgames.eglv2";

    pub fn flatpak_home(&self) -> Option<StrictPath> {
        self.path
            .raw()
            .ends_with(Self::FLATPAK_SUFFIX)
            .then(|| self.path.popped().popped())
    }
}

#[derive(
    Clone,
    Debug,
    Default,
    Eq,
    PartialEq,
    Ord,
    PartialOrd,
    Hash,
    serde::Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
)]
#[serde(default, rename_all = "camelCase")]
pub struct Faugus {
    /// Where the root is located on your system.
    pub path: StrictPath,
}

impl Faugus {
    pub const FLATPAK_SUFFIX: &str = ".var/app/io.github.Faugus.faugus-launcher/config/faugus-launcher";

    pub fn flatpak_home(&self) -> Option<StrictPath> {
        self.path
            .raw()
            .ends_with(Self::FLATPAK_SUFFIX)
            .then(|| self.path.popped().popped())
    }
}

#[derive(
    Clone,
    Debug,
    Default,
    Eq,
    PartialEq,
    Ord,
    PartialOrd,
    Hash,
    serde::Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
)]
#[serde(default, rename_all = "camelCase")]
pub struct Gog {
    /// Where the root is located on your system.
    pub path: StrictPath,
}

#[derive(
    Clone,
    Debug,
    Default,
    Eq,
    PartialEq,
    Ord,
    PartialOrd,
    Hash,
    serde::Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
)]
#[serde(default, rename_all = "camelCase")]
pub struct GogGalaxy {
    /// Where the root is located on your system.
    pub path: StrictPath,
}

#[derive(
    Clone,
    Debug,
    Default,
    Eq,
    PartialEq,
    Ord,
    PartialOrd,
    Hash,
    serde::Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
)]
#[serde(default, rename_all = "camelCase")]
pub struct Heroic {
    /// Where the root is located on your system.
    pub path: StrictPath,
}

impl Heroic {
    pub const FLATPAK_SUFFIX: &str = ".var/app/com.heroicgameslauncher.hgl/config/heroic";

    pub fn flatpak_home(&self) -> Option<StrictPath> {
        self.path
            .raw()
            .ends_with(Self::FLATPAK_SUFFIX)
            .then(|| self.path.popped().popped())
    }
}

#[derive(
    Clone,
    Debug,
    Default,
    Eq,
    PartialEq,
    Ord,
    PartialOrd,
    Hash,
    serde::Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
)]
#[serde(default, rename_all = "camelCase")]
pub struct Legendary {
    /// Where the root is located on your system.
    pub path: StrictPath,
}

#[derive(
    Clone,
    Debug,
    Default,
    Eq,
    PartialEq,
    Ord,
    PartialOrd,
    Hash,
    serde::Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
)]
#[serde(default, rename_all = "camelCase")]
pub struct Lutris {
    /// Where the root is located on your system.
    pub path: StrictPath,
    /// Full path to the Lutris `pga.db` file, if not contained within the main `path`.
    pub database: Option<StrictPath>,
}

impl Lutris {
    pub const FLATPAK_SUFFIX_DATA: &str = ".var/app/net.lutris.Lutris/data/lutris";
    pub const FLATPAK_SUFFIX_CONFIG: &str = ".var/app/net.lutris.Lutris/config/lutris";
}

#[derive(
    Clone,
    Debug,
    Default,
    Eq,
    PartialEq,
    Ord,
    PartialOrd,
    Hash,
    serde::Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
)]
#[serde(default, rename_all = "camelCase")]
pub struct Microsoft {
    /// Where the root is located on your system.
    pub path: StrictPath,
}

#[derive(
    Clone,
    Debug,
    Default,
    Eq,
    PartialEq,
    Ord,
    PartialOrd,
    Hash,
    serde::Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
)]
#[serde(default, rename_all = "camelCase")]
pub struct Origin {
    /// Where the root is located on your system.
    pub path: StrictPath,
}

#[derive(
    Clone,
    Debug,
    Default,
    Eq,
    PartialEq,
    Ord,
    PartialOrd,
    Hash,
    serde::Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
)]
#[serde(default, rename_all = "camelCase")]
pub struct Prime {
    /// Where the root is located on your system.
    pub path: StrictPath,
}

#[derive(
    Clone,
    Debug,
    Default,
    Eq,
    PartialEq,
    Ord,
    PartialOrd,
    Hash,
    serde::Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
)]
#[serde(default, rename_all = "camelCase")]
pub struct Steam {
    /// Where the root is located on your system.
    pub path: StrictPath,
}

impl Steam {
    pub const FLATPAK_SUFFIX: &str = ".var/app/com.valvesoftware.Steam/.steam/steam";
}

#[derive(
    Clone,
    Debug,
    Default,
    Eq,
    PartialEq,
    Ord,
    PartialOrd,
    Hash,
    serde::Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
)]
#[serde(default, rename_all = "camelCase")]
pub struct Uplay {
    /// Where the root is located on your system.
    pub path: StrictPath,
}

#[derive(
    Clone,
    Debug,
    Default,
    Eq,
    PartialEq,
    Ord,
    PartialOrd,
    Hash,
    serde::Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
)]
#[serde(default, rename_all = "camelCase")]
pub struct OtherHome {
    /// Where the root is located on your system.
    pub path: StrictPath,
}

#[derive(
    Clone,
    Debug,
    Default,
    Eq,
    PartialEq,
    Ord,
    PartialOrd,
    Hash,
    serde::Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
)]
#[serde(default, rename_all = "camelCase")]
pub struct OtherWine {
    /// Where the root is located on your system.
    pub path: StrictPath,
}

#[derive(
    Clone,
    Debug,
    Default,
    Eq,
    PartialEq,
    Ord,
    PartialOrd,
    Hash,
    serde::Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
)]
#[serde(default, rename_all = "camelCase")]
pub struct OtherWindows {
    /// Where the root is located on your system.
    pub path: StrictPath,
}

#[derive(
    Clone,
    Debug,
    Default,
    Eq,
    PartialEq,
    Ord,
    PartialOrd,
    Hash,
    serde::Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
)]
#[serde(default, rename_all = "camelCase")]
pub struct OtherLinux {
    /// Where the root is located on your system.
    pub path: StrictPath,
}

#[derive(
    Clone,
    Debug,
    Default,
    Eq,
    PartialEq,
    Ord,
    PartialOrd,
    Hash,
    serde::Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
)]
#[serde(default, rename_all = "camelCase")]
pub struct OtherMac {
    /// Where the root is located on your system.
    pub path: StrictPath,
}

#[derive(
    Clone,
    Debug,
    Default,
    Eq,
    PartialEq,
    Ord,
    PartialOrd,
    Hash,
    serde::Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
)]
#[serde(default, rename_all = "camelCase")]
pub struct Other {
    /// Where the root is located on your system.
    pub path: StrictPath,
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn flatpak_home_matches_suffix_only_without_trailing_slash() {
        // Epic
        let epic_match = Epic {
            path: StrictPath::new(format!("/home/user/{}", Epic::FLATPAK_SUFFIX)),
        };
        assert_eq!(
            Some(StrictPath::new("/home/user/.var/app/com.epicgames.eglv2")),
            epic_match.flatpak_home(),
        );
        let epic_trailing = Epic {
            path: StrictPath::new(format!("/home/user/{}/", Epic::FLATPAK_SUFFIX)),
        };
        assert_eq!(None, epic_trailing.flatpak_home());
        let epic_non_matching = Epic {
            path: StrictPath::new("/home/user/.local/share/com.epicgames.eglv2"),
        };
        assert_eq!(None, epic_non_matching.flatpak_home());

        // Faugus
        let faugus_match = Faugus {
            path: StrictPath::new(format!("/home/user/{}", Faugus::FLATPAK_SUFFIX)),
        };
        assert_eq!(
            Some(StrictPath::new("/home/user/.var/app/io.github.Faugus.faugus-launcher")),
            faugus_match.flatpak_home(),
        );
        let faugus_trailing = Faugus {
            path: StrictPath::new(format!("/home/user/{}/", Faugus::FLATPAK_SUFFIX)),
        };
        assert_eq!(None, faugus_trailing.flatpak_home());
        let faugus_non_matching = Faugus {
            path: StrictPath::new("/home/user/.config/faugus-launcher"),
        };
        assert_eq!(None, faugus_non_matching.flatpak_home());

        // Heroic
        let heroic_match = Heroic {
            path: StrictPath::new(format!("/home/user/{}", Heroic::FLATPAK_SUFFIX)),
        };
        assert_eq!(
            Some(StrictPath::new("/home/user/.var/app/com.heroicgameslauncher.hgl")),
            heroic_match.flatpak_home(),
        );
        let heroic_trailing = Heroic {
            path: StrictPath::new(format!("/home/user/{}/", Heroic::FLATPAK_SUFFIX)),
        };
        assert_eq!(None, heroic_trailing.flatpak_home());
        let heroic_non_matching = Heroic {
            path: StrictPath::new("/home/user/.config/heroic"),
        };
        assert_eq!(None, heroic_non_matching.flatpak_home());
    }
}
