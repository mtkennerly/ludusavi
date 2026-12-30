pub mod root;

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    num::{NonZeroU8, NonZeroU64, NonZeroUsize},
    sync::{Arc, Mutex},
};

use crate::{
    cloud::Remote,
    lang::{Language, TRANSLATOR},
    path::CommonPath,
    prelude::{AVAILABLE_PARALELLISM, EditAction, Error, RedirectEditActionField, Security, StrictPath, app_dir},
    resource::{
        ResourceFile, SaveableResourceFile,
        manifest::{self, CloudMetadata, Manifest, Store},
    },
    scan::{ScanKind, registry::RegistryItem},
};

pub const MANIFEST_URL: &str =
    "https://raw.githubusercontent.com/mtkennerly/ludusavi-manifest/refs/heads/data/data/manifest.yaml";
pub const LEGACY_MANIFEST_URL: &str =
    "https://raw.githubusercontent.com/mtkennerly/ludusavi-manifest/master/data/manifest.yaml";

fn default_backup_dir() -> StrictPath {
    if let Some(home) = CommonPath::Home.get() {
        StrictPath::new(format!("{home}/ludusavi-backup")).rendered()
    } else {
        StrictPath::relative(
            "ludusavi-backup".to_string(),
            StrictPath::cwd().ok().map(|x| x.render()),
        )
        .rendered()
    }
}

#[derive(Debug, Clone)]
pub enum Event {
    Theme(Theme),
    Language(Language),
    CheckRelease(bool),
    CloseToTray(bool),
    BackupTarget(String),
    RestoreSource(String),
    Root(EditAction),
    RootLutrisDatabase(usize, String),
    SecondaryManifest(EditAction),
    RootStore(usize, Store),
    RedirectKind(usize, RedirectKind),
    SecondaryManifestKind(usize, SecondaryManifestConfigKind),
    SecondaryManifestIntegration(usize, Integration),
    CustomGameKind(usize, CustomGameKind),
    CustomGameIntegration(usize, Integration),
    Redirect(EditAction, Option<RedirectEditActionField>),
    ReverseRedirectsOnRestore(bool),
    RedirectWine(bool),
    CustomGame(EditAction),
    CustomGameAlias(usize, String),
    CustomGaleAliasDisplay(usize, bool),
    CustomGameFile(usize, EditAction),
    CustomGameRegistry(usize, EditAction),
    CustomGameInstallDir(usize, EditAction),
    CustomGameWinePrefix(usize, EditAction),
    CustomGameExecutable(usize, EditAction),
    CustomGameRetentionEnabled {
        index: usize,
        enabled: bool,
    },
    CustomGameFullRetention(usize, u8),
    CustomGameDiffRetention(usize, u8),
    ExcludeStoreScreenshots(bool),
    CloudFilter(CloudFilter),
    BackupFilterIgnoredPath(EditAction),
    BackupFilterIgnoredRegistry(EditAction),
    GameListEntryEnabled {
        name: String,
        enabled: bool,
        scan_kind: ScanKind,
    },
    ToggleSpecificGamePathIgnored {
        name: String,
        path: StrictPath,
        scan_kind: ScanKind,
    },
    ToggleSpecificGameRegistryIgnored {
        name: String,
        path: RegistryItem,
        value: Option<String>,
        scan_kind: ScanKind,
    },
    CustomGameEnabled {
        index: usize,
        enabled: bool,
    },
    PrimaryManifestEnabled {
        enabled: bool,
    },
    SecondaryManifestEnabled {
        index: usize,
        enabled: bool,
    },
    SortKey(SortKey),
    SortReversed(bool),
    FullRetention(u8),
    DiffRetention(u8),
    BackupFormat(BackupFormat),
    BackupCompression(ZipCompression),
    CompressionLevel(i32),
    ToggleCloudSynchronize,
    ShowDeselectedGames(bool),
    ShowUnchangedGames(bool),
    ShowUnscannedGames(bool),
    OverrideMaxThreads(bool),
    MaxThreads(usize),
    RcloneExecutable(String),
    RcloneArguments(String),
    CloudRemoteId(String),
    CloudPath(String),
    SortCustomGames,
    OnlyConstructiveBackups(bool),
    WatchEnabled(bool),
    WatchPollInterval(u64),
    WatchExitDelay(u64),
    WatchNotifications(bool),
}

impl Event {
    pub fn invalidates_watch(&self) -> bool {
        match self {
            Self::GameListEntryEnabled { scan_kind, .. } => match scan_kind {
                ScanKind::Backup => true,
                ScanKind::Restore => false,
            },
            Self::BackupTarget(_)
            | Self::Root(_)
            | Self::RootStore(_, _)
            | Self::RootLutrisDatabase(_, _)
            | Self::SecondaryManifest(_)
            | Self::SecondaryManifestKind(_, _)
            | Self::SecondaryManifestIntegration(_, _)
            | Self::SecondaryManifestEnabled { .. }
            | Self::PrimaryManifestEnabled { .. }
            | Self::CustomGame(_)
            | Self::CustomGameKind(_, _)
            | Self::CustomGameIntegration(_, _)
            | Self::CustomGameAlias(_, _)
            | Self::CustomGameFile(_, _)
            | Self::CustomGameRegistry(_, _)
            | Self::CustomGameInstallDir(_, _)
            | Self::CustomGameWinePrefix(_, _)
            | Self::CustomGameExecutable(_, _)
            | Self::CustomGameEnabled { .. }
            | Self::CloudFilter(_) => true,
            Self::Theme(_)
            | Self::Language(_)
            | Self::CheckRelease(_)
            | Self::CloseToTray(_)
            | Self::RestoreSource(_)
            | Self::RedirectKind(_, _)
            | Self::Redirect(_, _)
            | Self::ReverseRedirectsOnRestore(_)
            | Self::RedirectWine(_)
            | Self::CustomGaleAliasDisplay(_, _)
            | Self::CustomGameRetentionEnabled { .. }
            | Self::CustomGameFullRetention(_, _)
            | Self::CustomGameDiffRetention(_, _)
            | Self::ExcludeStoreScreenshots(_)
            | Self::BackupFilterIgnoredPath(_)
            | Self::BackupFilterIgnoredRegistry(_)
            | Self::ToggleSpecificGamePathIgnored { .. }
            | Self::ToggleSpecificGameRegistryIgnored { .. }
            | Self::SortKey(_)
            | Self::SortReversed(_)
            | Self::FullRetention(_)
            | Self::DiffRetention(_)
            | Self::BackupFormat(_)
            | Self::BackupCompression(_)
            | Self::CompressionLevel(_)
            | Self::ToggleCloudSynchronize
            | Self::ShowDeselectedGames(_)
            | Self::ShowUnchangedGames(_)
            | Self::ShowUnscannedGames(_)
            | Self::OverrideMaxThreads(_)
            | Self::MaxThreads(_)
            | Self::RcloneExecutable(_)
            | Self::RcloneArguments(_)
            | Self::CloudRemoteId(_)
            | Self::CloudPath(_)
            | Self::SortCustomGames
            | Self::OnlyConstructiveBackups(_)
            | Self::WatchEnabled(_)
            | Self::WatchPollInterval(_)
            | Self::WatchExitDelay(_)
            | Self::WatchNotifications(_) => false,
        }
    }
}

/// Settings for `config.yaml`
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(default, rename_all = "camelCase")]
pub struct Config {
    pub runtime: Runtime,
    pub release: Release,
    pub manifest: ManifestConfig,
    pub language: Language,
    pub theme: Theme,
    pub roots: Vec<Root>,
    pub redirects: Vec<RedirectConfig>,
    pub backup: BackupConfig,
    pub restore: RestoreConfig,
    pub scan: Scan,
    pub cloud: Cloud,
    pub apps: Apps,
    pub custom_games: Vec<CustomGame>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(default, rename_all = "camelCase")]
pub struct Runtime {
    /// How many threads to use for parallel scanning.
    pub threads: Option<NonZeroUsize>,
    /// Control certificate and hostname validation when performing downloads.
    pub network_security: Security,
    /// Keep running in the system tray when the window is closed.
    pub close_to_tray: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(default, rename_all = "camelCase")]
pub struct Release {
    /// Whether to check for new releases.
    /// If enabled, Ludusavi will check at most once every 24 hours.
    pub check: bool,
}

impl Default for Release {
    fn default() -> Self {
        Self { check: true }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(default, rename_all = "camelCase")]
pub struct ManifestConfig {
    /// Where to download the primary manifest.
    /// Default: https://raw.githubusercontent.com/mtkennerly/ludusavi-manifest/refs/heads/data/data/manifest.yaml
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    pub enable: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub secondary: Vec<SecondaryManifestConfig>,
}

impl ManifestConfig {
    pub fn url(&self) -> &str {
        self.url.as_deref().unwrap_or(MANIFEST_URL)
    }

    pub fn secondary_manifest_urls(&self, force: bool) -> Vec<&str> {
        self.secondary
            .iter()
            .filter_map(|x| match x {
                SecondaryManifestConfig::Local { .. } => None,
                SecondaryManifestConfig::Remote { url, enable, .. } => (*enable || force).then_some(url.as_str()),
            })
            .collect()
    }

    pub fn load_secondary_manifests(&self) -> Vec<manifest::Secondary> {
        self.secondary
            .iter()
            .filter_map(|x| match x {
                SecondaryManifestConfig::Local {
                    path,
                    enable,
                    integration,
                } => {
                    if !enable {
                        return None;
                    }

                    let manifest = Manifest::load_from_existing(path);
                    if let Err(e) = &manifest {
                        log::error!("Cannot load secondary manifest: {:?} | {}", path, e);
                    }
                    Some(manifest::Secondary {
                        id: path.render(),
                        path: path.clone(),
                        integration: *integration,
                        data: manifest.ok()?,
                    })
                }
                SecondaryManifestConfig::Remote {
                    url,
                    enable,
                    integration,
                } => {
                    if !enable {
                        return None;
                    }

                    let path = Manifest::path_for(url, false);
                    let manifest = Manifest::load_from(&path);
                    if let Err(e) = &manifest {
                        log::error!("Cannot load manifest: {:?} | {}", path, e);
                    }
                    Some(manifest::Secondary {
                        id: url.to_string(),
                        path: path.clone(),
                        integration: *integration,
                        data: manifest.ok()?,
                    })
                }
            })
            .collect()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SecondaryManifestConfigKind {
    Local,
    #[default]
    Remote,
}

impl SecondaryManifestConfigKind {
    pub const ALL: &'static [Self] = &[Self::Local, Self::Remote];
}

impl ToString for SecondaryManifestConfigKind {
    fn to_string(&self) -> String {
        match self {
            Self::Local => TRANSLATOR.file_label(),
            Self::Remote => TRANSLATOR.url_label(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum SecondaryManifestConfig {
    Local {
        path: StrictPath,
        #[serde(default = "crate::serialization::default_true")]
        enable: bool,
        #[serde(default = "Integration::extend")]
        integration: Integration,
    },
    Remote {
        url: String,
        #[serde(default = "crate::serialization::default_true")]
        enable: bool,
        #[serde(default = "Integration::extend")]
        integration: Integration,
    },
}

impl SecondaryManifestConfig {
    pub fn url(&self) -> Option<&str> {
        match self {
            Self::Local { .. } => None,
            Self::Remote { url, .. } => Some(url.as_str()),
        }
    }

    pub fn path(&self) -> Option<&StrictPath> {
        match self {
            Self::Local { path, .. } => Some(path),
            Self::Remote { .. } => None,
        }
    }

    pub fn value(&self) -> String {
        match self {
            Self::Local { path, .. } => path.raw().into(),
            Self::Remote { url, .. } => url.to_string(),
        }
    }

    pub fn enabled(&self) -> bool {
        match self {
            Self::Local { enable, .. } => *enable,
            Self::Remote { enable, .. } => *enable,
        }
    }

    pub fn integration(&self) -> Integration {
        match self {
            Self::Local { integration, .. } => *integration,
            Self::Remote { integration, .. } => *integration,
        }
    }

    pub fn set(&mut self, value: String) {
        match self {
            Self::Local { path, .. } => *path = StrictPath::new(value),
            Self::Remote { url, .. } => *url = value,
        }
    }

    pub fn enable(&mut self, enabled: bool) {
        match self {
            Self::Local { enable, .. } => *enable = enabled,
            Self::Remote { enable, .. } => *enable = enabled,
        }
    }

    pub fn set_integration(&mut self, value: Integration) {
        match self {
            Self::Local { integration, .. } => *integration = value,
            Self::Remote { integration, .. } => *integration = value,
        }
    }

    pub fn kind(&self) -> SecondaryManifestConfigKind {
        match self {
            Self::Local { .. } => SecondaryManifestConfigKind::Local,
            Self::Remote { .. } => SecondaryManifestConfigKind::Remote,
        }
    }

    pub fn convert(&mut self, kind: SecondaryManifestConfigKind) {
        match (&self, kind) {
            (
                Self::Local {
                    path,
                    enable,
                    integration,
                },
                SecondaryManifestConfigKind::Remote,
            ) => {
                *self = Self::Remote {
                    url: path.raw().into(),
                    enable: *enable,
                    integration: *integration,
                };
            }
            (
                Self::Remote {
                    url,
                    enable,
                    integration,
                },
                SecondaryManifestConfigKind::Local,
            ) => {
                *self = Self::Local {
                    path: StrictPath::new(url.clone()),
                    enable: *enable,
                    integration: *integration,
                };
            }
            _ => {}
        }
    }
}

impl Default for SecondaryManifestConfig {
    fn default() -> Self {
        Self::Remote {
            url: "".to_string(),
            enable: true,
            integration: Integration::Extend,
        }
    }
}

/// Visual theme.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Theme {
    /// Follow the system's light/dark setting.
    #[default]
    System,
    Light,
    Dark,
}

impl Theme {
    pub const ALL: &'static [Self] = &[Self::System, Self::Light, Self::Dark];
}

impl ToString for Theme {
    fn to_string(&self) -> String {
        TRANSLATOR.theme_name(self)
    }
}

#[derive(
    Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(tag = "store", rename_all = "camelCase")]
pub enum Root {
    Ea(root::Ea),
    Epic(root::Epic),
    Faugus(root::Faugus),
    Gog(root::Gog),
    GogGalaxy(root::GogGalaxy),
    Heroic(root::Heroic),
    Legendary(root::Legendary),
    Lutris(root::Lutris),
    Microsoft(root::Microsoft),
    Origin(root::Origin),
    Prime(root::Prime),
    Steam(root::Steam),
    Uplay(root::Uplay),
    OtherHome(root::OtherHome),
    OtherWine(root::OtherWine),
    OtherWindows(root::OtherWindows),
    OtherLinux(root::OtherLinux),
    OtherMac(root::OtherMac),
    Other(root::Other),
}

impl Default for Root {
    fn default() -> Self {
        Self::Other(Default::default())
    }
}

impl Root {
    pub fn new(path: impl Into<StrictPath>, store: Store) -> Self {
        match store {
            Store::Ea => Self::Ea(root::Ea { path: path.into() }),
            Store::Epic => Self::Epic(root::Epic { path: path.into() }),
            Store::Faugus => Self::Faugus(root::Faugus { path: path.into() }),
            Store::Gog => Self::Gog(root::Gog { path: path.into() }),
            Store::GogGalaxy => Self::GogGalaxy(root::GogGalaxy { path: path.into() }),
            Store::Heroic => Self::Heroic(root::Heroic { path: path.into() }),
            Store::Legendary => Self::Legendary(root::Legendary { path: path.into() }),
            Store::Lutris => Self::Lutris(root::Lutris {
                path: path.into(),
                database: None,
            }),
            Store::Microsoft => Self::Microsoft(root::Microsoft { path: path.into() }),
            Store::Origin => Self::Origin(root::Origin { path: path.into() }),
            Store::Prime => Self::Prime(root::Prime { path: path.into() }),
            Store::Steam => Self::Steam(root::Steam { path: path.into() }),
            Store::Uplay => Self::Uplay(root::Uplay { path: path.into() }),
            Store::OtherHome => Self::OtherHome(root::OtherHome { path: path.into() }),
            Store::OtherWine => Self::OtherWine(root::OtherWine { path: path.into() }),
            Store::OtherWindows => Self::OtherWindows(root::OtherWindows { path: path.into() }),
            Store::OtherLinux => Self::OtherLinux(root::OtherLinux { path: path.into() }),
            Store::OtherMac => Self::OtherMac(root::OtherMac { path: path.into() }),
            Store::Other => Self::Other(root::Other { path: path.into() }),
        }
    }

    pub fn store(&self) -> Store {
        match self {
            Self::Ea(_) => Store::Ea,
            Self::Epic(_) => Store::Epic,
            Self::Faugus(_) => Store::Faugus,
            Self::Gog(_) => Store::Gog,
            Self::GogGalaxy(_) => Store::GogGalaxy,
            Self::Heroic(_) => Store::Heroic,
            Self::Legendary(_) => Store::Legendary,
            Self::Lutris(_) => Store::Lutris,
            Self::Microsoft(_) => Store::Microsoft,
            Self::Origin(_) => Store::Origin,
            Self::Prime(_) => Store::Prime,
            Self::Steam(_) => Store::Steam,
            Self::Uplay(_) => Store::Uplay,
            Self::OtherHome(_) => Store::OtherHome,
            Self::OtherWine(_) => Store::OtherWine,
            Self::OtherWindows(_) => Store::OtherWindows,
            Self::OtherLinux(_) => Store::OtherLinux,
            Self::OtherMac(_) => Store::OtherMac,
            Self::Other(_) => Store::Other,
        }
    }

    pub fn path(&self) -> &StrictPath {
        match self {
            Self::Ea(root::Ea { path }) => path,
            Self::Epic(root::Epic { path }) => path,
            Self::Faugus(root::Faugus { path }) => path,
            Self::Gog(root::Gog { path }) => path,
            Self::GogGalaxy(root::GogGalaxy { path }) => path,
            Self::Heroic(root::Heroic { path }) => path,
            Self::Legendary(root::Legendary { path }) => path,
            Self::Lutris(root::Lutris { path, .. }) => path,
            Self::Microsoft(root::Microsoft { path }) => path,
            Self::Origin(root::Origin { path }) => path,
            Self::Prime(root::Prime { path }) => path,
            Self::Steam(root::Steam { path }) => path,
            Self::Uplay(root::Uplay { path }) => path,
            Self::OtherHome(root::OtherHome { path }) => path,
            Self::OtherWine(root::OtherWine { path }) => path,
            Self::OtherWindows(root::OtherWindows { path }) => path,
            Self::OtherLinux(root::OtherLinux { path }) => path,
            Self::OtherMac(root::OtherMac { path }) => path,
            Self::Other(root::Other { path }) => path,
        }
    }

    pub fn path_mut(&mut self) -> &mut StrictPath {
        match self {
            Self::Ea(root::Ea { path }) => path,
            Self::Epic(root::Epic { path }) => path,
            Self::Faugus(root::Faugus { path }) => path,
            Self::Gog(root::Gog { path }) => path,
            Self::GogGalaxy(root::GogGalaxy { path }) => path,
            Self::Heroic(root::Heroic { path }) => path,
            Self::Legendary(root::Legendary { path }) => path,
            Self::Lutris(root::Lutris { path, .. }) => path,
            Self::Microsoft(root::Microsoft { path }) => path,
            Self::Origin(root::Origin { path }) => path,
            Self::Prime(root::Prime { path }) => path,
            Self::Steam(root::Steam { path }) => path,
            Self::Uplay(root::Uplay { path }) => path,
            Self::OtherHome(root::OtherHome { path }) => path,
            Self::OtherWine(root::OtherWine { path }) => path,
            Self::OtherWindows(root::OtherWindows { path }) => path,
            Self::OtherLinux(root::OtherLinux { path }) => path,
            Self::OtherMac(root::OtherMac { path }) => path,
            Self::Other(root::Other { path }) => path,
        }
    }

    pub fn with_path(&self, path: StrictPath) -> Self {
        match self {
            Self::Lutris(root::Lutris { database, .. }) => Self::Lutris(root::Lutris {
                path,
                database: database.clone(),
            }),
            _ => Self::new(path, self.store()),
        }
    }

    pub fn games_path(&self) -> StrictPath {
        match self.store() {
            Store::Steam => self.path().joined("steamapps/common"),
            _ => self.path().clone(),
        }
    }

    pub fn lutris_database(&self) -> Option<&StrictPath> {
        match self {
            Self::Lutris(root) => root.database.as_ref(),
            _ => None,
        }
    }

    pub fn set_store(&mut self, store: Store) {
        if self.store() != store {
            *self = Self::new(self.path().clone(), store);
        }
    }

    pub fn glob(&self) -> Vec<Self> {
        self.path()
            .glob()
            .into_iter()
            .map(|path| self.with_path(path))
            .collect()
    }

    pub fn find_secondary_manifests(&self) -> HashMap<StrictPath, Manifest> {
        self.path()
            .joined(match self.store() {
                Store::Steam => "steamapps/common/*/.ludusavi.yaml",
                _ => "*/.ludusavi.yaml",
            })
            .glob()
            .into_iter()
            .filter_map(|path| match Manifest::load_from(&path) {
                Ok(manifest) => {
                    log::info!("Loaded secondary manifest: {}", path.render());
                    log::trace!("Secondary manifest content: {:?}", manifest);
                    Some((path, manifest))
                }
                Err(e) => {
                    log::error!("Failed to load secondary manifest: {} | {e}", path.render());
                    None
                }
            })
            .collect()
    }

    pub fn is_game_specific(&self) -> bool {
        self.path().raw().contains(manifest::placeholder::GAME)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(default, rename_all = "camelCase")]
pub struct RedirectConfig {
    /// When and how to apply the redirect.
    pub kind: RedirectKind,
    /// The original location when the backup was performed.
    pub source: StrictPath,
    /// The new location.
    pub target: StrictPath,
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum RedirectKind {
    Backup,
    #[default]
    Restore,
    Bidirectional,
}

impl RedirectKind {
    pub const ALL: &'static [Self] = &[Self::Backup, Self::Restore, Self::Bidirectional];
}

impl ToString for RedirectKind {
    fn to_string(&self) -> String {
        TRANSLATOR.redirect_kind(self)
    }
}

#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(default, rename_all = "camelCase")]
pub struct CloudFilter {
    /// If true, don't back up games with cloud support
    /// on the stores indicated in the other options here.
    pub exclude: bool,
    /// If this and `exclude` are true, don't back up games with cloud support on Epic.
    pub epic: bool,
    /// If this and `exclude` are true, don't back up games with cloud support on GOG.
    pub gog: bool,
    /// If this and `exclude` are true, don't back up games with cloud support on Origin / EA App.
    pub origin: bool,
    /// If this and `exclude` are true, don't back up games with cloud support on Steam.
    pub steam: bool,
    /// If this and `exclude` are true, don't back up games with cloud support on Uplay / Ubisoft Connect.
    pub uplay: bool,
}

impl CloudFilter {
    pub fn excludes(&self, info: &CloudMetadata) -> bool {
        let CloudFilter {
            exclude,
            epic,
            gog,
            origin,
            steam,
            uplay,
        } = self;

        if !exclude {
            return false;
        }

        (*epic && info.epic)
            || (*gog && info.gog)
            || (*origin && info.origin)
            || (*steam && info.steam)
            || (*uplay && info.uplay)
    }
}

#[derive(Clone, Default, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(default, rename_all = "camelCase")]
pub struct BackupFilter {
    /// If true, then the backup should exclude screenshots from stores like Steam.
    pub exclude_store_screenshots: bool,
    pub cloud: CloudFilter,
    /// Globally ignored paths.
    pub ignored_paths: Vec<StrictPath>,
    /// Globally ignored registry keys.
    pub ignored_registry: Vec<RegistryItem>,
    #[serde(skip)]
    pub path_globs: Arc<Mutex<Option<globset::GlobSet>>>,
}

impl std::fmt::Debug for BackupFilter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BackupFilter")
            .field("exclude_store_screenshots", &self.exclude_store_screenshots)
            .field("cloud", &self.cloud)
            .field("ignored_paths", &self.ignored_paths)
            .field("ignored_registry", &self.ignored_registry)
            .finish()
    }
}

impl Eq for BackupFilter {}

impl PartialEq for BackupFilter {
    fn eq(&self, other: &Self) -> bool {
        self.exclude_store_screenshots == other.exclude_store_screenshots
            && self.ignored_paths == other.ignored_paths
            && self.ignored_registry == other.ignored_registry
    }
}

impl BackupFilter {
    pub fn build_globs(&mut self) {
        let mut path_globs = self.path_globs.lock().unwrap();
        if self.ignored_paths.is_empty() {
            *path_globs = None;
            return;
        }

        let mut builder = globset::GlobSetBuilder::new();
        for item in &self.ignored_paths {
            let normalized = item.render();
            if normalized.trim().is_empty() {
                continue;
            }

            let variants = vec![
                normalized.to_string(),
                // If the user has specified a plain folder, we also want to include its children.
                format!("{}/**", &normalized),
            ];

            for variant in variants {
                if let Ok(glob) = globset::GlobBuilder::new(&variant)
                    .literal_separator(true)
                    .backslash_escape(false)
                    .case_insensitive(true)
                    .build()
                {
                    builder.add(glob);
                }
            }
        }

        *path_globs = builder.build().ok();
    }

    pub fn is_path_ignored(&self, item: &StrictPath) -> bool {
        if self.ignored_paths.is_empty() {
            return false;
        }

        let path_globs = self.path_globs.lock().unwrap();
        path_globs
            .as_ref()
            .map(|set| set.is_match(item.render()))
            .unwrap_or(false)
    }

    #[cfg_attr(not(target_os = "windows"), allow(unused))]
    pub fn is_registry_ignored(&self, item: &RegistryItem) -> bool {
        if self.ignored_registry.is_empty() {
            return false;
        }
        let interpreted = item.interpret();
        self.ignored_registry
            .iter()
            .any(|x| x.is_prefix_of(item) || x.interpret() == interpreted)
    }

    pub fn excludes(&self, explicit: bool, has_backup: bool, info: &CloudMetadata) -> bool {
        !explicit && self.cloud.excludes(info) && !has_backup
    }
}

/// Allows including/excluding specific file paths.
/// Each outer key is a game name,
/// and each nested key is a file path.
/// Boolean true means that a file should be included.
/// Settings on child paths override settings on parent paths.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
pub struct ToggledPaths(BTreeMap<String, BTreeMap<StrictPath, bool>>);

/// Allows including/excluding specific registry keys.
/// Each outer key is a game name,
/// and each nested key is a registry key path.
/// Settings on child paths override settings on parent paths.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
pub struct ToggledRegistry(BTreeMap<String, BTreeMap<RegistryItem, ToggledRegistryEntry>>);

/// Whether an individual registry key and its values should be included/excluded.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum ToggledRegistryEntry {
    /// Follow default behavior.
    Unset,
    /// Control inclusion of a key and all of its values.
    Key(bool),
    /// Control inclusion of specific values.
    Complex {
        #[serde(skip_serializing_if = "Option::is_none")]
        key: Option<bool>,
        #[serde(skip_serializing_if = "BTreeMap::is_empty")]
        values: BTreeMap<String, bool>,
    },
}

impl ToggledRegistryEntry {
    fn prune(&mut self) {
        if let Self::Complex { key, values } = self {
            if let Some(key) = key {
                let mut unnecessary = vec![];
                for (value_name, value) in values.iter() {
                    if value == key {
                        unnecessary.push(value_name.clone());
                    }
                }
                for item in unnecessary {
                    values.remove(&item);
                }
                if values.is_empty() {
                    *self = Self::Key(*key);
                }
            } else if values.is_empty() {
                *self = Self::Unset;
            }
        }
    }

    pub fn enable(&mut self, value: Option<&str>, enabled: bool) {
        match value {
            Some(value) => self.enable_value(value, enabled),
            None => self.enable_key(enabled),
        }
        self.prune();
    }

    fn enable_key(&mut self, enabled: bool) {
        match self {
            Self::Unset => *self = Self::Key(enabled),
            Self::Key(key) => *key = enabled,
            Self::Complex { key, .. } => *key = Some(enabled),
        }
    }

    fn enable_value(&mut self, value: &str, enabled: bool) {
        match self {
            Self::Unset => {
                let mut values = BTreeMap::<String, bool>::new();
                values.insert(value.to_string(), enabled);
                *self = Self::Complex { key: None, values };
            }
            Self::Key(key) => {
                let mut values = BTreeMap::<String, bool>::new();
                values.insert(value.to_string(), enabled);
                *self = Self::Complex {
                    key: Some(*key),
                    values,
                };
            }
            Self::Complex { values, .. } => {
                values.insert(value.to_string(), enabled);
            }
        }
    }

    pub fn key_enabled(&self) -> Option<bool> {
        match self {
            Self::Unset => None,
            Self::Key(enabled) => Some(*enabled),
            Self::Complex { key, .. } => *key,
        }
    }

    pub fn value_enabled(&self, name: &str) -> Option<bool> {
        match self {
            Self::Unset => None,
            Self::Key(_) => None,
            Self::Complex { values, .. } => values.get(name).copied(),
        }
    }

    pub fn fully_enabled(&self) -> bool {
        match self {
            Self::Unset => true,
            Self::Key(enabled) => *enabled,
            Self::Complex { key, values } => key.unwrap_or(true) && values.values().all(|x| *x),
        }
    }

    pub fn remove_value(&mut self, value: &str) {
        if let Self::Complex { key, values } = self {
            values.remove(value);
            if key.is_none() && values.is_empty() {
                *self = Self::Unset;
            }
        }
        self.prune();
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum SortKey {
    Name,
    Size,
    #[default]
    Status,
}

impl SortKey {
    pub const ALL: &'static [Self] = &[Self::Name, Self::Size, Self::Status];
}

impl ToString for SortKey {
    fn to_string(&self) -> String {
        TRANSLATOR.sort_key(self)
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(default, rename_all = "camelCase")]
pub struct Sort {
    /// Main sorting criteria.
    pub key: SortKey,
    /// If true, sort reverse alphabetical or from the largest size.
    pub reversed: bool,
}

#[derive(Clone, Debug, Copy, Eq, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(default, rename_all = "camelCase")]
pub struct Retention {
    /// Full backups to keep. Range: 1-255.
    pub full: NonZeroU8,
    /// Differential backups to keep. Range: 0-255.
    pub differential: u8,
    #[serde(skip)]
    pub force_new_full: bool,
}

impl Retention {
    #[cfg(test)]
    pub fn new(full: u8, differential: u8) -> Self {
        Self {
            full: NonZeroU8::new(full).unwrap(),
            differential,
            ..Default::default()
        }
    }

    pub fn with_limits(self, full: Option<NonZeroU8>, differential: Option<u8>) -> Self {
        Self {
            full: full.unwrap_or(self.full),
            differential: differential.unwrap_or(self.differential),
            ..self
        }
    }

    pub fn with_force_new_full(self, force: bool) -> Self {
        Self {
            force_new_full: force,
            ..self
        }
    }
}

impl Default for Retention {
    fn default() -> Self {
        Self {
            full: NonZeroU8::MIN,
            differential: 0,
            force_new_full: false,
        }
    }
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum BackupFormat {
    #[default]
    Simple,
    Zip,
}

impl BackupFormat {
    pub const ALL: &'static [Self] = &[Self::Simple, Self::Zip];
    pub const ALL_NAMES: &'static [&'static str] = &["simple", "zip"];
}

impl std::str::FromStr for BackupFormat {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "simple" => Ok(Self::Simple),
            "zip" => Ok(Self::Zip),
            _ => Err(format!("invalid backup format: {s}")),
        }
    }
}

impl ToString for BackupFormat {
    fn to_string(&self) -> String {
        TRANSLATOR.backup_format(self)
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(default, rename_all = "camelCase")]
pub struct BackupFormats {
    /// Active format.
    pub chosen: BackupFormat,
    /// Settings for the zip format.
    pub zip: ZipConfig,
    /// Settings for specific compression methods.
    /// In compression levels, higher numbers are slower, but save more space.
    pub compression: Compression,
}

impl BackupFormats {
    pub fn level(&self) -> Option<i32> {
        match self.chosen {
            BackupFormat::Simple => None,
            BackupFormat::Zip => match self.zip.compression {
                ZipCompression::None => None,
                ZipCompression::Deflate => Some(self.compression.deflate.level),
                ZipCompression::Bzip2 => Some(self.compression.bzip2.level),
                ZipCompression::Zstd => Some(self.compression.zstd.level),
            },
        }
    }

    pub fn set_level(&mut self, value: i32) {
        match self.chosen {
            BackupFormat::Simple => {}
            BackupFormat::Zip => match self.zip.compression {
                ZipCompression::None => {}
                ZipCompression::Deflate => {
                    self.compression.deflate.level = value;
                }
                ZipCompression::Bzip2 => {
                    self.compression.bzip2.level = value;
                }
                ZipCompression::Zstd => {
                    self.compression.zstd.level = value;
                }
            },
        }
    }

    pub fn range(&self) -> Option<std::ops::RangeInclusive<i32>> {
        match self.chosen {
            BackupFormat::Simple => None,
            BackupFormat::Zip => match self.zip.compression {
                ZipCompression::None => None,
                ZipCompression::Deflate => Some(DeflateCompression::RANGE),
                ZipCompression::Bzip2 => Some(Bzip2Compression::RANGE),
                ZipCompression::Zstd => Some(ZstdCompression::RANGE),
            },
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(default, rename_all = "camelCase")]
pub struct ZipConfig {
    /// Preferred compression method.
    pub compression: ZipCompression,
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ZipCompression {
    None,
    #[default]
    Deflate,
    Bzip2,
    Zstd,
}

impl ZipCompression {
    pub const ALL: &'static [Self] = &[Self::None, Self::Deflate, Self::Bzip2, Self::Zstd];
    pub const ALL_NAMES: &'static [&'static str] = &["none", "deflate", "bzip2", "zstd"];
}

impl std::str::FromStr for ZipCompression {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "none" => Ok(Self::None),
            "deflate" => Ok(Self::Deflate),
            "bzip2" => Ok(Self::Bzip2),
            "zstd" => Ok(Self::Zstd),
            _ => Err(format!("invalid compression method: {s}")),
        }
    }
}

impl ToString for ZipCompression {
    fn to_string(&self) -> String {
        TRANSLATOR.backup_compression(self)
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(default, rename_all = "camelCase")]
pub struct Compression {
    /// Preferences when using deflate compression.
    deflate: DeflateCompression,
    /// Preferences when using bzip2 compression.
    bzip2: Bzip2Compression,
    /// Preferences when using zstd compression.
    zstd: ZstdCompression,
}

impl Compression {
    pub fn set_level(&mut self, method: &ZipCompression, level: i32) {
        match method {
            ZipCompression::None => {}
            ZipCompression::Deflate => {
                self.deflate.level = level.clamp(*DeflateCompression::RANGE.start(), *DeflateCompression::RANGE.end());
            }
            ZipCompression::Bzip2 => {
                self.bzip2.level = level.clamp(*Bzip2Compression::RANGE.start(), *Bzip2Compression::RANGE.end());
            }
            ZipCompression::Zstd => {
                self.zstd.level = level.clamp(*ZstdCompression::RANGE.start(), *ZstdCompression::RANGE.end());
            }
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(default, rename_all = "camelCase")]
pub struct DeflateCompression {
    /// Range: 1 to 9.
    level: i32,
}

impl Default for DeflateCompression {
    fn default() -> Self {
        Self { level: 6 }
    }
}

impl DeflateCompression {
    pub const RANGE: std::ops::RangeInclusive<i32> = 1..=9;
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(default, rename_all = "camelCase")]
pub struct Bzip2Compression {
    /// Range: 1 to 9.
    level: i32,
}

impl Default for Bzip2Compression {
    fn default() -> Self {
        Self { level: 6 }
    }
}

impl Bzip2Compression {
    pub const RANGE: std::ops::RangeInclusive<i32> = 1..=9;
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(default, rename_all = "camelCase")]
pub struct ZstdCompression {
    /// Range: -7 to 22.
    level: i32,
}

impl Default for ZstdCompression {
    fn default() -> Self {
        Self { level: 10 }
    }
}

impl ZstdCompression {
    pub const RANGE: std::ops::RangeInclusive<i32> = -7..=22;
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(default, rename_all = "camelCase")]
pub struct BackupConfig {
    /// Full path to a directory in which to save backups.
    pub path: StrictPath,
    /// Names of games to skip when backing up.
    pub ignored_games: BTreeSet<String>,
    pub filter: BackupFilter,
    pub toggled_paths: ToggledPaths,
    pub toggled_registry: ToggledRegistry,
    pub sort: Sort,
    pub retention: Retention,
    pub format: BackupFormats,
    /// Don't create a new backup if there are only removed saves and no new/edited ones.
    pub only_constructive: bool,
    /// Settings for automatic backups when games exit.
    pub watch: Watch,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(default, rename_all = "camelCase")]
pub struct Watch {
    /// Back up enabled games automatically when they close while Ludusavi is running.
    pub enable: bool,
    /// How often to check for running games, in seconds.
    pub poll_interval: NonZeroU64,
    /// How long to wait after a game exits before backing it up, in seconds.
    pub exit_delay: u64,
    /// Show desktop notifications when automatic backups finish.
    pub notifications: bool,
}

impl Default for Watch {
    fn default() -> Self {
        Self {
            enable: false,
            poll_interval: Self::DEFAULT_POLL_INTERVAL,
            exit_delay: Self::DEFAULT_EXIT_DELAY,
            notifications: false,
        }
    }
}

impl Watch {
    pub const DEFAULT_POLL_INTERVAL: NonZeroU64 = match NonZeroU64::new(2) {
        Some(value) => value,
        None => NonZeroU64::MIN,
    };
    pub const MIN_POLL_INTERVAL: NonZeroU64 = NonZeroU64::MIN;
    pub const MAX_POLL_INTERVAL: u64 = 600;
    pub const POLL_INTERVAL_RANGE: std::ops::RangeInclusive<i32> =
        (Self::MIN_POLL_INTERVAL.get() as i32)..=(Self::MAX_POLL_INTERVAL as i32);

    pub const DEFAULT_EXIT_DELAY: u64 = 4;
    pub const MIN_EXIT_DELAY: u64 = 0;
    pub const MAX_EXIT_DELAY: u64 = 600;
    pub const EXIT_DELAY_RANGE: std::ops::RangeInclusive<i32> =
        (Self::MIN_EXIT_DELAY as i32)..=(Self::MAX_EXIT_DELAY as i32);

    pub fn poll_interval_duration(&self) -> std::time::Duration {
        std::time::Duration::from_secs(self.poll_interval.get())
    }

    pub fn exit_delay_duration(&self) -> std::time::Duration {
        std::time::Duration::from_secs(self.exit_delay)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(default, rename_all = "camelCase")]
pub struct RestoreConfig {
    /// Full path to a directory from which to restore data.
    pub path: StrictPath,
    /// Names of games to skip when restoring.
    pub ignored_games: BTreeSet<String>,
    pub toggled_paths: ToggledPaths,
    pub toggled_registry: ToggledRegistry,
    pub sort: Sort,
    pub reverse_redirects: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(default, rename_all = "camelCase")]
pub struct Scan {
    /// In the GUI, show games that have been deselected.
    pub show_deselected_games: bool,
    /// In the GUI, show games that have been scanned, but do not have any changed saves.
    pub show_unchanged_games: bool,
    /// In the GUI, show recent games that have not been scanned yet.
    pub show_unscanned_games: bool,
    /// Generate best-effort Windows/Wine redirects during scans.
    pub redirect_wine: bool,
}

impl Default for Scan {
    fn default() -> Self {
        Self {
            show_deselected_games: true,
            show_unchanged_games: true,
            show_unscanned_games: true,
            redirect_wine: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(default, rename_all = "camelCase")]
pub struct Cloud {
    /// Rclone remote.
    /// You should use the GUI or the `cloud set` command to modify this,
    /// since any changes need to be synchronized with Rclone to take effect.
    pub remote: Option<Remote>,
    /// Cloud folder to use for backups.
    pub path: String,
    /// If true, upload changes automatically after backing up,
    /// as long as there aren't any conflicts.
    pub synchronize: bool,
}

impl Default for Cloud {
    fn default() -> Self {
        Self {
            remote: Default::default(),
            path: "ludusavi-backup".to_string(),
            synchronize: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(default, rename_all = "camelCase")]
pub struct Apps {
    /// Settings for  Rclone.
    pub rclone: App,
}

impl Default for Apps {
    fn default() -> Self {
        Self {
            rclone: App::default_rclone(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(default, rename_all = "camelCase")]
pub struct App {
    /// Path to `rclone.exe`.
    pub path: StrictPath,
    /// Any global flags (space-separated) to include in Rclone commands.
    pub arguments: String,
}

impl App {
    pub fn is_valid(&self) -> bool {
        !self.path.raw().is_empty() && (self.path.is_file() || which::which(self.path.raw()).is_ok())
    }

    fn default_rclone() -> Self {
        Self {
            path: which::which("rclone")
                .map(|x| StrictPath::from(x).rendered())
                .unwrap_or_default(),
            arguments: "--fast-list --ignore-checksum".to_string(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(default, rename_all = "camelCase")]
pub struct CustomGame {
    /// Name of the game.
    pub name: String,
    /// Whether to disable this game.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub ignore: bool,
    pub integration: Integration,
    /// If set to the title of another game,
    /// then when Ludusavi displays that other game,
    /// Ludusavi will display this custom game's `name` instead.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub prefer_alias: bool,
    /// Any files or directories you want to back up.
    pub files: Vec<String>,
    /// Any registry keys you want to back up.
    pub registry: Vec<String>,
    /// Bare folder names where the game has been installed.
    pub install_dir: Vec<String>,
    /// Any Wine prefixes that Ludusavi wouldn't be able to determine from your roots.
    pub wine_prefix: Vec<String>,
    /// Executable paths (or `<base>/...` relative paths) used to detect when this game is running.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub executables: Vec<String>,
    /// Custom backup retention limits for this game.
    /// If not set, the global retention limits are used.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retention: Option<Retention>,
    #[serde(skip)]
    pub expanded: bool,
}

impl CustomGame {
    pub fn kind(&self) -> CustomGameKind {
        if self.alias.is_some() {
            CustomGameKind::Alias
        } else {
            CustomGameKind::Game
        }
    }

    pub fn convert(&mut self, kind: CustomGameKind) {
        match kind {
            CustomGameKind::Game => {
                self.alias = None;
            }
            CustomGameKind::Alias => {
                self.alias = Some("".to_string());
            }
        }
    }

    pub fn effective_integration(&self) -> Integration {
        if self.alias.is_some() {
            Integration::Override
        } else {
            self.integration
        }
    }

    pub fn is_empty(&self) -> bool {
        let Self {
            name,
            ignore: _,
            integration: _,
            alias,
            prefer_alias: _,
            files,
            registry,
            install_dir,
            wine_prefix,
            executables,
            retention,
            expanded: _,
        } = self;

        name.trim().is_empty()
            && alias.is_none()
            && files.is_empty()
            && registry.is_empty()
            && install_dir.is_empty()
            && wine_prefix.is_empty()
            && executables.is_empty()
            && retention.is_none()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CustomGameKind {
    Game,
    Alias,
}

impl CustomGameKind {
    pub const ALL: &'static [Self] = &[Self::Game, Self::Alias];
}

impl ToString for CustomGameKind {
    fn to_string(&self) -> String {
        TRANSLATOR.custom_game_kind(self)
    }
}

#[derive(Clone, Debug, Default, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Integration {
    #[default]
    Override,
    Extend,
}

impl Integration {
    pub const ALL: &'static [Self] = &[Self::Override, Self::Extend];

    pub const fn extend() -> Self {
        Self::Extend
    }
}

impl ToString for Integration {
    fn to_string(&self) -> String {
        match self {
            Self::Override => TRANSLATOR.override_manifest_button(),
            Self::Extend => TRANSLATOR.extend_manifest_button(),
        }
    }
}

impl Default for ManifestConfig {
    fn default() -> Self {
        Self {
            url: None,
            enable: true,
            secondary: vec![],
        }
    }
}

impl Default for BackupConfig {
    fn default() -> Self {
        Self {
            path: default_backup_dir(),
            ignored_games: BTreeSet::new(),
            filter: BackupFilter::default(),
            toggled_paths: Default::default(),
            toggled_registry: Default::default(),
            sort: Default::default(),
            retention: Retention::default(),
            format: Default::default(),
            only_constructive: Default::default(),
            watch: Default::default(),
        }
    }
}

impl Default for RestoreConfig {
    fn default() -> Self {
        Self {
            path: default_backup_dir(),
            ignored_games: BTreeSet::new(),
            toggled_paths: Default::default(),
            toggled_registry: Default::default(),
            sort: Default::default(),
            reverse_redirects: false,
        }
    }
}

impl ResourceFile for Config {
    const FILE_NAME: &'static str = "config.yaml";

    fn initialize(mut self) -> Self {
        self.add_common_roots();
        self.rebase_paths();
        self
    }

    fn migrate(mut self) -> Self {
        self.roots.retain(|x| !x.path().raw().trim().is_empty());
        self.manifest.secondary.retain(|x| !x.value().trim().is_empty());
        self.redirects
            .retain(|x| !x.source.raw().trim().is_empty() && !x.target.raw().trim().is_empty());
        self.backup.filter.ignored_paths.retain(|x| !x.raw().trim().is_empty());
        self.backup
            .filter
            .ignored_registry
            .retain(|x| !x.raw().trim().is_empty());
        for item in &mut self.custom_games {
            item.files.retain(|x| !x.trim().is_empty());
            item.registry.retain(|x| !x.trim().is_empty());
            item.install_dir.retain(|x| !x.trim().is_empty());
            item.wine_prefix.retain(|x| !x.trim().is_empty());
            item.executables.retain(|x| !x.trim().is_empty());
        }
        self.custom_games.retain(|x| !x.is_empty());

        if self.apps.rclone.path.raw().is_empty() {
            self.apps.rclone.path = App::default_rclone().path;
        }

        self.backup.filter.build_globs();
        self.rebase_paths();

        self
    }
}

impl SaveableResourceFile for Config {}

impl Config {
    pub const INVALID_FILE: &str = "config.invalid.yaml";

    fn file_archived_invalid() -> StrictPath {
        app_dir().joined(Self::INVALID_FILE)
    }

    pub fn load() -> Result<Self, Error> {
        ResourceFile::load().map_err(|e| Error::ConfigInvalid {
            why: format!("{}\n{e}", Self::path().render()),
        })
    }

    pub fn archive_invalid() -> Result<(), Box<dyn std::error::Error>> {
        Self::path().move_to(&Self::file_archived_invalid())?;
        Ok(())
    }

    fn program_files_dirs(pf32_env: Option<&str>, pf_env: Option<&str>, pf64_env: Option<&str>) -> (String, String) {
        let mut pf32 = "C:/Program Files (x86)".to_string();
        let mut pf64 = "C:/Program Files".to_string();
        if let Some(x) = pf32_env {
            pf32 = x.trim_end_matches(['\\', '/']).to_string();
        } else if let Some(x) = pf_env {
            pf32 = x.trim_end_matches(['\\', '/']).to_string();
        }
        if let Some(x) = pf64_env {
            pf64 = x.trim_end_matches(['\\', '/']).to_string();
        }
        (pf32, pf64)
    }

    pub fn find_missing_roots(&self) -> Vec<Root> {
        let (pf32, pf64) = Self::program_files_dirs(
            std::env::var("ProgramFiles(x86)").ok().as_deref(),
            std::env::var("PROGRAMFILES").ok().as_deref(),
            std::env::var("ProgramW6432").ok().as_deref(),
        );

        let mut candidates = vec![
            // Steam:
            (format!("{pf32}/Steam"), Store::Steam),
            (format!("{pf64}/Steam"), Store::Steam),
            ("~/.steam/steam".to_string(), Store::Steam),
            (
                "~/.var/app/com.valvesoftware.Steam/.steam/steam".to_string(),
                Store::Steam,
            ),
            ("~/Library/Application Support/Steam".to_string(), Store::Steam),
            // Epic:
            (format!("{pf32}/Epic Games"), Store::Epic),
            (format!("{pf64}/Epic Games"), Store::Epic),
            // Epic v2
            ("~/AppData/Local/com.epicgames.eglv2".to_string(), Store::Epic),
            ("~/.local/share/com.epicgames.eglv2".to_string(), Store::Epic),
            (
                "~/.var/app/com.epicgames.eglv2/data/com.epicgames.eglv2".to_string(),
                Store::Epic,
            ),
            // GOG:
            ("C:/GOG Games".to_string(), Store::Gog),
            ("~/GOG Games".to_string(), Store::Gog),
            // GOG Galaxy:
            (format!("{pf32}/GOG Galaxy/Games"), Store::GogGalaxy),
            (format!("{pf64}/GOG Galaxy/Games"), Store::GogGalaxy),
            // Heroic:
            ("~/.config/heroic".to_string(), Store::Heroic),
            (
                "~/.var/app/com.heroicgameslauncher.hgl/config/heroic".to_string(),
                Store::Heroic,
            ),
            // Uplay:
            (format!("{pf32}/Ubisoft/Ubisoft Game Launcher"), Store::Uplay),
            (format!("{pf64}/Ubisoft/Ubisoft Game Launcher"), Store::Uplay),
            // Origin:
            (format!("{pf32}/Origin Games"), Store::Origin),
            (format!("{pf64}/Origin Games"), Store::Origin),
            // Microsoft:
            (format!("{pf32}/WindowsApps"), Store::Microsoft),
            (format!("{pf64}/WindowsApps"), Store::Microsoft),
            // Prime Gaming:
            ("C:/Amazon Games/Library".to_string(), Store::Prime),
            // EA app:
            (format!("{pf32}/EA Games"), Store::Ea),
            (format!("{pf64}/EA Games"), Store::Ea),
            // Faugus
            ("~/.config/faugus-launcher".to_string(), Store::Faugus),
            (
                "~/.var/app/io.github.Faugus.faugus-launcher/config/faugus-launcher".to_string(),
                Store::Faugus,
            ),
        ];

        if let Some(data_dir) = CommonPath::Data.get() {
            candidates.push((format!("{data_dir}/heroic"), Store::Heroic));
        }

        let detected_steam = match steamlocate::SteamDir::locate() {
            Ok(steam_dir) => match steam_dir.library_paths() {
                Ok(libraries) => libraries
                    .into_iter()
                    .map(|pb| (pb.as_os_str().to_string_lossy().to_string(), Store::Steam))
                    .collect(),
                Err(e) => {
                    log::warn!("Unable to load Steam libraries: {:?}", e);
                    vec![]
                }
            },
            Err(e) => {
                log::info!("Unable to locate Steam directory: {:?}", e);
                vec![]
            }
        };

        #[cfg(target_os = "windows")]
        let detected_epic: Vec<(String, Store)> = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
            .open_subkey(r"SOFTWARE\Epic Games\EOS")
            .and_then(|subkey| subkey.get_value::<String, &str>("ModSdkMetadataDir"))
            .map(|manifest_dir| detect_epic_roots_in(std::path::Path::new(&manifest_dir)))
            .unwrap_or_default();
        #[cfg(not(target_os = "windows"))]
        let detected_epic = vec![];

        #[cfg(target_os = "windows")]
        let detected_windows_stores: Vec<(String, Store)> = {
            let home = CommonPath::Home.get().map(str::to_owned);
            let mut excluded: Vec<&str> = vec![pf32.as_str(), pf64.as_str()];
            if let Some(home) = home.as_deref() {
                excluded.push(home);
            }

            let mut roots = vec![];
            let hklm = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE);

            // Ubisoft Connect / Uplay:
            let mut uplay_launcher_dirs = vec![];
            for key_path in [r"SOFTWARE\WOW6432Node\Ubisoft\Launcher", r"SOFTWARE\Ubisoft\Launcher"] {
                if let Ok(key) = hklm.open_subkey(key_path)
                    && let Ok(dir) = key.get_value::<String, &str>("InstallDir")
                {
                    uplay_launcher_dirs.push(dir);
                }
            }
            let mut uplay_game_paths = vec![];
            for key_path in [
                r"SOFTWARE\WOW6432Node\Ubisoft\Launcher\Installs",
                r"SOFTWARE\Ubisoft\Launcher\Installs",
            ] {
                if let Ok(installs) = hklm.open_subkey(key_path) {
                    for subkey_name in installs.enum_keys().flatten() {
                        if let Ok(game_key) = installs.open_subkey(&subkey_name)
                            && let Ok(dir) = game_key.get_value::<String, &str>("InstallDir")
                        {
                            uplay_game_paths.push(dir);
                        }
                    }
                }
            }
            roots.extend(detect_uplay_roots(&uplay_launcher_dirs, &uplay_game_paths, &excluded));

            // EA App:
            if let Some(local_app_data) = CommonPath::DataLocal.get() {
                let ea_desktop_dir = std::path::Path::new(local_app_data)
                    .join("Electronic Arts")
                    .join("EA Desktop");
                roots.extend(detect_ea_app_roots_in(&ea_desktop_dir, &excluded));
            }
            let mut ea_game_paths = vec![];
            for key_path in [r"SOFTWARE\WOW6432Node\EA Games", r"SOFTWARE\EA Games"] {
                if let Ok(games_key) = hklm.open_subkey(key_path) {
                    for subkey_name in games_key.enum_keys().flatten() {
                        if let Ok(game_key) = games_key.open_subkey(&subkey_name)
                            && let Ok(dir) = game_key.get_value::<String, &str>("Install Dir")
                        {
                            ea_game_paths.push(dir);
                        }
                    }
                }
            }
            roots.extend(detect_parent_roots_from_install_paths(
                &ea_game_paths,
                Store::Ea,
                &excluded,
            ));

            // Origin:
            let program_data = std::env::var("PROGRAMDATA").unwrap_or_else(|_| "C:/ProgramData".to_string());
            let origin_xml = std::path::Path::new(program_data.trim_end_matches(['\\', '/']))
                .join("Origin")
                .join("local.xml");
            if let Some(origin_root) = detect_origin_root_in(&origin_xml, &excluded) {
                roots.push(origin_root);
            }

            // Microsoft Store / Xbox:
            const DRIVE_FIXED: u32 = 3;
            let mask = unsafe { windows::Win32::Storage::FileSystem::GetLogicalDrives() };
            for i in 0..26u8 {
                if (mask & (1 << i)) == 0 {
                    continue;
                }
                let drive = (b'A' + i) as char;
                let root_w: Vec<u16> = format!("{drive}:\\\0").encode_utf16().collect();
                let drive_type = unsafe {
                    windows::Win32::Storage::FileSystem::GetDriveTypeW(windows::core::PCWSTR(root_w.as_ptr()))
                };
                if drive_type != DRIVE_FIXED {
                    continue;
                }
                let marker = format!("{drive}:\\.GamingRoot");
                if let Ok(bytes) = std::fs::read(&marker)
                    && let Some(xbox_root) = parse_gaming_root_bytes(drive, &bytes, &excluded)
                {
                    roots.push(xbox_root);
                }
            }

            roots
        };
        #[cfg(not(target_os = "windows"))]
        let detected_windows_stores: Vec<(String, Store)> = vec![];

        let mut checked = HashSet::<StrictPath>::new();
        let mut roots = vec![];
        for (path, store) in [candidates, detected_steam, detected_epic, detected_windows_stores].concat() {
            let Ok(sp) = StrictPath::new(path).interpreted() else {
                continue;
            };
            if self.roots.iter().any(|root| root.path().equivalent(&sp)) || checked.contains(&sp) {
                continue;
            }
            if sp.is_dir() {
                roots.push(Root::new(sp.rendered(), store));
            }
            checked.insert(sp);
        }

        let lutris = vec![
            ("~/.config/lutris", "~/.local/share/lutris"),
            (
                "~/.var/app/net.lutris.Lutris/config/lutris",
                "~/.var/app/net.lutris.Lutris/data/lutris",
            ),
        ];
        'lutris: for (config_dir, data_dir) in lutris {
            let config_dir = StrictPath::new(config_dir.to_string());
            let data_dir = StrictPath::new(data_dir.to_string());

            let (path, db_candidate) = 'inner: {
                for (candidate, db_candidate) in [(&config_dir, Some(&data_dir)), (&data_dir, None)] {
                    if !candidate.joined("games/*.y*ml").glob().is_empty() {
                        break 'inner (candidate.rendered(), db_candidate);
                    }
                }
                continue 'lutris;
            };

            let database = db_candidate.and_then(|candidate| {
                let candidate = candidate.joined("pga.db");
                candidate.is_file().then(|| candidate.rendered())
            });

            for root in &self.roots {
                if let Root::Lutris(stored) = root
                    && stored.path.equivalent(&path)
                    && (stored.database.is_some() || database.is_none())
                {
                    continue 'lutris;
                }
            }

            roots.push(Root::Lutris(root::Lutris {
                path: path.clone(),
                database,
            }));
            checked.insert(path);
        }

        roots
    }

    pub fn add_common_roots(&mut self) {
        self.roots.extend(self.find_missing_roots());
    }

    pub fn has_root(&self, candidate: &Root) -> bool {
        self.roots.iter().any(|stored| match (stored, candidate) {
            (Root::Lutris(stored), Root::Lutris(candidate)) => {
                stored.path.equivalent(&candidate.path) && (stored.database.is_some() || candidate.database.is_none())
            }
            (_, Root::Lutris(_)) => false,
            _ => stored.path().equivalent(candidate.path()),
        })
    }

    pub fn merge_root(&mut self, candidate: &Root) -> Option<usize> {
        for (i, root) in self.roots.iter_mut().enumerate() {
            match (root, candidate) {
                (Root::Lutris(root), Root::Lutris(candidate)) => {
                    if root.path.equivalent(&candidate.path) && root.database.is_none() && candidate.database.is_some()
                    {
                        root.database.clone_from(&candidate.database);
                        return Some(i);
                    }
                }
                _ => continue,
            }
        }

        None
    }

    pub fn is_game_enabled_for_operation(&self, name: &str, scan_kind: ScanKind) -> bool {
        match scan_kind {
            ScanKind::Backup => self.is_game_enabled_for_backup(name),
            ScanKind::Restore => self.is_game_enabled_for_restore(name),
        }
    }

    pub fn is_game_enabled_for_backup(&self, name: &str) -> bool {
        !self.backup.ignored_games.contains(name)
    }

    pub fn enable_game_for_backup(&mut self, name: &str) {
        self.backup.ignored_games.remove(name);
    }

    pub fn disable_game_for_backup(&mut self, name: &str) {
        self.backup.ignored_games.insert(name.to_owned());
    }

    pub fn is_game_enabled_for_restore(&self, name: &str) -> bool {
        !self.restore.ignored_games.contains(name)
    }

    pub fn enable_game_for_restore(&mut self, name: &str) {
        self.restore.ignored_games.remove(name);
    }

    pub fn disable_game_for_restore(&mut self, name: &str) {
        self.restore.ignored_games.insert(name.to_owned());
    }

    pub fn any_saves_ignored(&self, name: &str, scan_kind: ScanKind) -> bool {
        match scan_kind {
            ScanKind::Backup => {
                self.backup
                    .toggled_paths
                    .0
                    .get(name)
                    .map(|x| x.values().any(|x| !x))
                    .unwrap_or(false)
                    || self
                        .backup
                        .toggled_registry
                        .0
                        .get(name)
                        .map(|x| x.values().any(|x| !x.fully_enabled()))
                        .unwrap_or(false)
            }
            ScanKind::Restore => {
                self.restore
                    .toggled_paths
                    .0
                    .get(name)
                    .map(|x| x.values().any(|x| !x))
                    .unwrap_or(false)
                    || self
                        .restore
                        .toggled_registry
                        .0
                        .get(name)
                        .map(|x| x.values().any(|x| !x.fully_enabled()))
                        .unwrap_or(false)
            }
        }
    }

    pub fn add_redirect(&mut self, source: &StrictPath, target: &StrictPath) {
        let redirect = RedirectConfig {
            kind: Default::default(),
            source: source.clone(),
            target: target.clone(),
        };
        self.redirects.push(redirect);
    }

    pub fn get_redirects(&self) -> Vec<RedirectConfig> {
        self.redirects.to_vec()
    }

    pub fn add_custom_game(&mut self) {
        self.custom_games.push(CustomGame {
            expanded: true,
            ..Default::default()
        });
    }

    pub fn is_game_customized(&self, name: &str) -> bool {
        self.custom_games.iter().any(|x| x.name == name)
    }

    pub fn enable_custom_game(&mut self, index: usize) {
        self.custom_games[index].ignore = false;
    }

    pub fn disable_custom_game(&mut self, index: usize) {
        self.custom_games[index].ignore = true;
    }

    pub fn is_custom_game_enabled(&self, index: usize) -> bool {
        !self.custom_games[index].ignore
    }

    pub fn is_custom_game_individually_scannable(&self, index: usize) -> bool {
        self.is_custom_game_enabled(index)
            && self.custom_games[index].kind() == CustomGameKind::Game
            && !self.custom_games[index].name.trim().is_empty()
    }

    pub fn backup_retention_for_game(&self, name: &str) -> Retention {
        let mut custom_retention = None;
        for custom in &self.custom_games {
            if custom.ignore || custom.kind() != CustomGameKind::Game || custom.name != name {
                continue;
            }
            match custom.integration {
                Integration::Override => {
                    custom_retention = custom.retention;
                }
                Integration::Extend => {
                    if custom.retention.is_some() {
                        custom_retention = custom.retention;
                    }
                }
            }
        }
        custom_retention.unwrap_or(self.backup.retention)
    }

    pub fn expanded_roots(&self) -> Vec<Root> {
        for root in &self.roots {
            log::trace!(
                "Configured root: {:?} | interpreted: {:?} | exists: {} | is dir: {}",
                root,
                root.path().interpret(),
                root.path().exists(),
                root.path().is_dir()
            );
        }

        let expanded: Vec<Root> = self
            .roots
            .iter()
            .flat_map(|x| {
                if x.is_game_specific() {
                    vec![x.clone()]
                } else {
                    x.glob()
                }
            })
            .collect();

        for root in &expanded {
            log::trace!(
                "Expanded root: {:?} | interpreted: {:?} | exists: {} | is dir: {}",
                root,
                root.path().interpret(),
                root.path().exists(),
                root.path().is_dir()
            );
        }

        expanded
    }

    pub fn should_show_game(&self, name: &str, scan_kind: ScanKind, changed: bool, scanned: bool) -> bool {
        (self.scan.show_deselected_games || self.is_game_enabled_for_operation(name, scan_kind))
            && (self.scan.show_unchanged_games || changed || !scanned)
            && (self.scan.show_unscanned_games || scanned)
    }

    pub fn override_threads(&mut self, overridden: bool) {
        if overridden {
            self.runtime.threads = *AVAILABLE_PARALELLISM;
        } else {
            self.runtime.threads = None;
        }
    }

    pub fn set_threads(&mut self, threads: usize) {
        self.runtime.threads = NonZeroUsize::new(threads);
    }

    pub fn display_name<'a>(&'a self, official: &'a str) -> &'a str {
        let aliases: HashMap<_, _> = self
            .custom_games
            .iter()
            .filter_map(|game| {
                let alias = game.name.as_str();
                let target = game.alias.as_ref()?.as_str();
                if game.ignore || !game.prefer_alias || alias.is_empty() || target.is_empty() {
                    return None;
                }
                Some((target, alias))
            })
            .collect();

        let mut query = official;
        for _ in 0..10 {
            match aliases.get(query) {
                Some(mapped) => query = mapped,
                None => break,
            }
        }

        query
    }

    fn rebase_paths(&mut self) {
        if let Ok(cwd) = StrictPath::cwd() {
            self.backup.path.rebase(&cwd);
            self.restore.path.rebase(&cwd);
        }
    }
}

impl ToggledPaths {
    #[cfg(test)]
    pub fn new(data: BTreeMap<String, BTreeMap<StrictPath, bool>>) -> Self {
        Self(data)
    }

    pub fn invalidate_path_caches(&self) {
        for inner in self.0.values() {
            for key in inner.keys() {
                key.invalidate_cache();
            }
        }
    }

    pub fn is_ignored(&self, game: &str, path: &StrictPath) -> bool {
        let transitive = self.is_enabled_transitively(game, path);
        let specific = self.is_enabled_specifically(game, path);
        match (transitive, specific) {
            (_, Some(x)) => !x,
            (Some(x), _) => !x,
            _ => false,
        }
    }

    fn is_enabled_transitively(&self, game: &str, path: &StrictPath) -> Option<bool> {
        self.0.get(game).and_then(|x| {
            path.nearest_prefix(x.keys().cloned().collect())
                .as_ref()
                .map(|prefix| x[prefix])
        })
    }

    fn is_enabled_specifically(&self, game: &str, path: &StrictPath) -> Option<bool> {
        self.0.get(game).and_then(|x| match x.get(path) {
            Some(enabled) => Some(*enabled),
            None => x
                .iter()
                .find(|(k, _)| path.interpret() == k.interpret())
                .map(|(_, v)| *v),
        })
    }

    fn set_enabled(&mut self, game: &str, path: &StrictPath, enabled: bool) {
        self.remove_with_children(game, path);
        self.0
            .entry(game.to_string())
            .or_default()
            .insert(path.clone(), enabled);
    }

    fn remove(&mut self, game: &str, path: &StrictPath) {
        self.remove_with_children(game, path);
        if self.0[game].is_empty() {
            self.0.remove(game);
        }
    }

    fn remove_with_children(&mut self, game: &str, path: &StrictPath) {
        let keys: Vec<_> = self
            .0
            .get(game)
            .map(|x| x.keys().cloned().collect())
            .unwrap_or_default();
        for key in keys {
            if path.is_prefix_of(&key) || key.interpret() == path.interpret() {
                self.0.get_mut(game).map(|entry| entry.remove(&key));
            }
        }
    }

    pub fn toggle(&mut self, game: &str, path: &StrictPath) {
        let transitive = self.is_enabled_transitively(game, path);
        let specific = self.is_enabled_specifically(game, path);
        match (transitive, specific) {
            (None, None | Some(true)) => {
                self.set_enabled(game, path, false);
            }
            (None, Some(false)) => {
                self.remove(game, path);
            }
            (Some(x), None) => {
                self.set_enabled(game, path, !x);
            }
            (Some(x), Some(y)) if x == y => {
                self.set_enabled(game, path, !x);
            }
            (Some(_), Some(_)) => {
                self.remove(game, path);
            }
        }
    }
}

impl ToggledRegistry {
    #[cfg_attr(not(target_os = "windows"), allow(unused))]
    #[cfg(test)]
    pub fn new(data: BTreeMap<String, BTreeMap<RegistryItem, ToggledRegistryEntry>>) -> Self {
        Self(data)
    }

    fn resolve_key(&self, game: &str, path: &RegistryItem) -> RegistryItem {
        let Some(entries) = self.0.get(game) else {
            return path.clone();
        };
        if entries.contains_key(path) {
            return path.clone();
        }
        let target = path.interpret();
        entries
            .keys()
            .find(|k| k.interpret() == target)
            .cloned()
            .unwrap_or_else(|| path.clone())
    }

    fn prune(&mut self, game: &str, path: &RegistryItem) {
        if !self.0.contains_key(game) {
            return;
        }
        let key = self.resolve_key(game, path);
        if let Some(entry) = self.0.get_mut(game)
            && entry.get(&key) == Some(&ToggledRegistryEntry::Unset)
        {
            entry.remove(&key);
        }
        if self.0.get(game).is_some_and(BTreeMap::is_empty) {
            self.0.remove(game);
        }
    }

    pub fn is_ignored(&self, game: &str, path: &RegistryItem, value: Option<&str>) -> bool {
        let transitive = self.is_enabled_transitively(game, path);
        let specific = self.is_key_enabled_specifically(game, path);
        let by_value = value.and_then(|value| self.is_value_enabled_specifically(game, path, value));
        match (transitive, specific, by_value) {
            (_, _, Some(x)) => !x,
            (_, Some(x), _) => !x,
            (Some(x), _, _) => !x,
            _ => false,
        }
    }

    fn is_enabled_transitively(&self, game: &str, path: &RegistryItem) -> Option<bool> {
        self.0.get(game).and_then(|x| {
            path.nearest_prefix(x.keys().cloned().collect())
                .as_ref()
                .and_then(|prefix| x[prefix].key_enabled())
        })
    }

    fn is_key_enabled_specifically(&self, game: &str, path: &RegistryItem) -> Option<bool> {
        self.0.get(game).and_then(|x| match x.get(path) {
            Some(entry) => entry.key_enabled(),
            None => x
                .iter()
                .find(|(k, _)| path.interpret() == k.interpret())
                .and_then(|(_, v)| v.key_enabled()),
        })
    }

    fn is_value_enabled_specifically(&self, game: &str, path: &RegistryItem, value: &str) -> Option<bool> {
        self.0.get(game).and_then(|x| match x.get(path) {
            Some(entry) => entry.value_enabled(value),
            None => x
                .iter()
                .find(|(k, _)| path.interpret() == k.interpret())
                .and_then(|(_, v)| v.value_enabled(value)),
        })
    }

    fn set_enabled(&mut self, game: &str, path: &RegistryItem, value: Option<&str>, enabled: bool) {
        if value.is_none() {
            self.remove_children(game, path);
        }

        let key = self.resolve_key(game, path);
        self.0
            .entry(game.to_string())
            .or_default()
            .entry(key)
            .or_insert(ToggledRegistryEntry::Unset)
            .enable(value, enabled);
    }

    fn remove(&mut self, game: &str, path: &RegistryItem, value: Option<&str>) {
        let key = self.resolve_key(game, path);
        match value {
            Some(value) => {
                self.0
                    .get_mut(game)
                    .map(|entry| entry.get_mut(&key).map(|entry| entry.remove_value(value)));
            }
            None => {
                self.remove_children(game, path);
                self.0.get_mut(game).map(|entry| entry.remove(&key));
            }
        }
        if let Some(entry) = self.0.get_mut(game)
            && entry.get(&key) == Some(&ToggledRegistryEntry::Unset)
        {
            entry.remove(&key);
        }
        if self.0.get(game).is_some_and(BTreeMap::is_empty) {
            self.0.remove(game);
        }
    }

    fn remove_children(&mut self, game: &str, path: &RegistryItem) {
        let keys: Vec<_> = self
            .0
            .get(game)
            .map(|x| x.keys().cloned().collect())
            .unwrap_or_default();
        for key in keys {
            if path.is_prefix_of(&key) {
                self.0.get_mut(game).map(|entry| entry.remove(&key));
            }
        }
    }

    pub fn toggle_owned(&mut self, game: &str, path: &RegistryItem, value: Option<String>) {
        match value {
            Some(value) => self.toggle(game, path, Some(value.as_str())),
            None => self.toggle(game, path, None),
        }
    }

    pub fn toggle(&mut self, game: &str, path: &RegistryItem, value: Option<&str>) {
        let transitive = self.is_enabled_transitively(game, path);
        let specific = self.is_key_enabled_specifically(game, path);

        if value.is_some() {
            let by_value = value.and_then(|value| self.is_value_enabled_specifically(game, path, value));
            match (transitive, specific) {
                (None, None) => {
                    if by_value == Some(false) {
                        self.remove(game, path, value);
                    } else {
                        self.set_enabled(game, path, value, false);
                    }
                }
                (_, Some(inherited)) | (Some(inherited), None) => match by_value {
                    Some(own) if own != inherited => {
                        self.remove(game, path, value);
                    }
                    _ => {
                        self.set_enabled(game, path, value, !inherited);
                    }
                },
            }
            self.prune(game, path);
            return;
        }

        match (transitive, specific) {
            (None, None | Some(true)) => {
                self.set_enabled(game, path, value, false);
            }
            (None, Some(false)) => {
                self.remove(game, path, value);
            }
            (Some(x), None) => {
                self.set_enabled(game, path, value, !x);
            }
            (Some(x), Some(y)) if x == y => {
                self.set_enabled(game, path, value, !x);
            }
            (Some(_), Some(_)) => {
                self.remove(game, path, value);
            }
        }

        self.prune(game, path);
    }
}

#[cfg(any(target_os = "windows", test))]
fn detect_epic_roots_in(manifest_dir: &std::path::Path) -> Vec<(String, Store)> {
    #[derive(serde::Deserialize)]
    struct EpicManifest {
        #[serde(rename = "InstallLocation")]
        install_location: String,
    }

    let Ok(entries) = std::fs::read_dir(manifest_dir) else {
        return vec![];
    };

    let mut install_dirs = vec![];
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_file() {
            continue;
        }
        let Ok(content) = std::fs::read_to_string(entry.path()) else {
            continue;
        };
        let Ok(manifest) = serde_json::from_str::<EpicManifest>(&content) else {
            continue;
        };
        let normalized = manifest.install_location.replace('\\', "/");
        if let Some((prefix, _)) = normalized.rsplit_once('/') {
            let prefix = prefix.trim();
            if crate::path::is_raw_path_relative(prefix) {
                continue;
            }
            install_dirs.push(prefix.to_string());
        }
    }

    install_dirs.into_iter().map(|x| (x, Store::Epic)).collect()
}

#[cfg(any(target_os = "windows", test))]
fn normalize_windows_root_path(raw: &str, excluded_dirs: &[&str]) -> Option<String> {
    use typed_path::{Utf8WindowsComponent, Utf8WindowsPath, Utf8WindowsPrefix};

    let trimmed = raw.trim().trim_end_matches(['\\', '/']);
    if trimmed.is_empty() {
        return None;
    }

    let win_path = trimmed.replace('/', "\\");
    let mut has_supported_prefix = false;
    let mut has_root_dir = false;
    let mut has_normal = false;

    for component in Utf8WindowsPath::new(&win_path).components() {
        match component {
            Utf8WindowsComponent::Prefix(prefix) => {
                has_supported_prefix =
                    matches!(prefix.kind(), Utf8WindowsPrefix::Disk(_) | Utf8WindowsPrefix::UNC(_, _));
            }
            Utf8WindowsComponent::RootDir => has_root_dir = true,
            Utf8WindowsComponent::Normal(_) => has_normal = true,
            Utf8WindowsComponent::CurDir | Utf8WindowsComponent::ParentDir => return None,
        }
    }

    if !(has_supported_prefix && has_root_dir && has_normal) {
        return None;
    }

    let normalized = win_path.replace('\\', "/");
    let normalized_lower = normalized.to_ascii_lowercase();
    for excluded in excluded_dirs {
        let excluded_normalized = excluded
            .trim()
            .replace('\\', "/")
            .trim_end_matches('/')
            .to_ascii_lowercase();
        if !excluded_normalized.is_empty() && normalized_lower == excluded_normalized {
            return None;
        }
    }

    Some(normalized)
}

#[cfg(any(target_os = "windows", test))]
fn detect_parent_roots_from_install_paths(
    install_paths: &[String],
    store: Store,
    excluded_dirs: &[&str],
) -> Vec<(String, Store)> {
    let mut seen = HashSet::new();
    let mut roots = vec![];

    for raw in install_paths {
        let normalized = raw.trim().replace('\\', "/").trim_end_matches('/').to_string();
        let Some((parent, leaf)) = normalized.rsplit_once('/') else {
            continue;
        };
        if leaf.is_empty() || leaf == "." || leaf == ".." {
            continue;
        }
        let Some(root) = normalize_windows_root_path(parent, excluded_dirs) else {
            continue;
        };
        if seen.insert(root.to_ascii_lowercase()) {
            roots.push((root, store));
        }
    }

    roots.sort_by(|(a, _), (b, _)| a.to_ascii_lowercase().cmp(&b.to_ascii_lowercase()));
    roots
}

#[cfg(any(target_os = "windows", test))]
fn detect_uplay_roots(
    launcher_dirs: &[String],
    install_paths: &[String],
    excluded_dirs: &[&str],
) -> Vec<(String, Store)> {
    let mut seen = HashSet::new();
    let mut roots = vec![];

    for raw in launcher_dirs {
        if let Some(root) = normalize_windows_root_path(raw, excluded_dirs)
            && seen.insert(root.to_ascii_lowercase())
        {
            roots.push((root, Store::Uplay));
        }
    }

    for (root, store) in detect_parent_roots_from_install_paths(install_paths, Store::Uplay, excluded_dirs) {
        if seen.insert(root.to_ascii_lowercase()) {
            roots.push((root, store));
        }
    }

    roots
}

#[cfg(any(target_os = "windows", test))]
fn detect_ea_app_roots_in(ea_desktop_dir: &std::path::Path, excluded_dirs: &[&str]) -> Vec<(String, Store)> {
    let Ok(entries) = std::fs::read_dir(ea_desktop_dir) else {
        return vec![];
    };

    let mut ini_paths: Vec<(String, std::path::PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let file_type = entry.file_type().ok()?;
            if !file_type.is_file() {
                return None;
            }
            let file_name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if !(file_name.starts_with("user_") && file_name.ends_with(".ini")) {
                return None;
            }
            Some((file_name, entry.path()))
        })
        .collect();
    ini_paths.sort_by(|(a, _), (b, _)| a.cmp(b));

    let mut seen = HashSet::new();
    let mut roots = vec![];

    for (_, path) in ini_paths {
        let Ok(content) = std::fs::read_to_string(path) else {
            continue;
        };
        for line in content.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            if !key.trim().eq_ignore_ascii_case("user.downloadinplacedir") {
                continue;
            }
            if let Some(root) = normalize_windows_root_path(value, excluded_dirs)
                && seen.insert(root.to_ascii_lowercase())
            {
                roots.push((root, Store::Ea));
            }
        }
    }

    roots.sort_by(|(a, _), (b, _)| a.to_ascii_lowercase().cmp(&b.to_ascii_lowercase()));
    roots
}

#[cfg(any(target_os = "windows", test))]
fn detect_origin_root_in(local_xml_path: &std::path::Path, excluded_dirs: &[&str]) -> Option<(String, Store)> {
    use std::sync::LazyLock;

    static RE_SETTING: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?i)<Setting\b[^>]*>").unwrap());
    static RE_KEY: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r#"(?i)\bkey\s*=\s*(?:"([^"]*)"|'([^']*)')"#).unwrap());
    static RE_VALUE: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r#"(?i)\bvalue\s*=\s*(?:"([^"]*)"|'([^']*)')"#).unwrap());

    let content = std::fs::read_to_string(local_xml_path).ok()?;
    for tag in RE_SETTING.find_iter(&content) {
        let raw_tag = tag.as_str();
        let Some(key_caps) = RE_KEY.captures(raw_tag) else {
            continue;
        };
        let key = key_caps.get(1).or_else(|| key_caps.get(2))?.as_str();
        if !key.eq_ignore_ascii_case("DownloadInPlaceDir") {
            continue;
        }
        let Some(val_caps) = RE_VALUE.captures(raw_tag) else {
            continue;
        };
        let value = val_caps.get(1).or_else(|| val_caps.get(2))?.as_str();
        let unescaped = value
            .replace("&amp;", "&")
            .replace("&apos;", "'")
            .replace("&quot;", "\"");
        let root = normalize_windows_root_path(&unescaped, excluded_dirs)?;
        return Some((root, Store::Origin));
    }

    None
}

#[cfg(any(target_os = "windows", test))]
fn parse_gaming_root_bytes(drive_letter: char, bytes: &[u8], excluded_dirs: &[&str]) -> Option<(String, Store)> {
    if !drive_letter.is_ascii_alphabetic() || bytes.len() < 10 || &bytes[0..4] != b"RGBX" {
        return None;
    }

    let mut units = Vec::new();
    for chunk in bytes[8..].chunks_exact(2) {
        let unit = u16::from_le_bytes([chunk[0], chunk[1]]);
        if unit == 0 {
            break;
        }
        units.push(unit);
    }

    let rel = String::from_utf16(&units).ok()?;
    let rel = rel.replace('\\', "/");
    let rel = rel.trim().trim_matches('/');
    if rel.is_empty() || rel.contains(':') {
        return None;
    }

    let full = format!("{}:/{rel}", drive_letter.to_ascii_uppercase());
    let root = normalize_windows_root_path(&full, excluded_dirs)?;
    Some((root, Store::Microsoft))
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use velcro::{btree_map, btree_set};

    use super::*;
    use crate::testing::s;

    #[test]
    fn full_retention_must_be_nonzero_but_differential_can_be_zero() {
        for full in ["0", "-1", "256"] {
            let yaml = format!("backup:\n  retention:\n    full: {full}");
            assert!(Config::load_from_string(&yaml).is_err());
        }

        for full in [1, 255] {
            let yaml = format!("backup:\n  retention: {{ full: {full}, differential: 0 }}");
            let config = Config::load_from_string(&yaml).unwrap();
            assert_eq!(Retention::new(full, 0), config.backup.retention);
            let saved = serde_yaml::to_string(&config).unwrap();
            let reloaded = Config::load_from_string(&saved).unwrap();
            assert_eq!(config.backup.retention, reloaded.backup.retention);
        }
    }

    #[test]
    fn can_parse_minimal_config() {
        let config = Config::load_from_string(
            r#"
            manifest:
              url: example.com
              etag: null
            roots: []
            backup:
              path: ~/backup
            restore:
              path: ~/restore
            apps:
              rclone:
                path: "rclone"
            "#,
        )
        .unwrap();

        assert_eq!(
            Config {
                runtime: Default::default(),
                manifest: ManifestConfig {
                    url: Some(s("example.com")),
                    enable: true,
                    secondary: vec![]
                },
                language: Language::English,
                theme: Theme::System,
                roots: vec![],
                redirects: vec![],
                backup: BackupConfig {
                    path: StrictPath::relative(s("~/backup"), Some(StrictPath::cwd().unwrap().render())),
                    ignored_games: BTreeSet::new(),
                    filter: BackupFilter {
                        exclude_store_screenshots: false,
                        ..Default::default()
                    },
                    toggled_paths: Default::default(),
                    toggled_registry: Default::default(),
                    sort: Default::default(),
                    retention: Retention::default(),
                    format: Default::default(),
                    only_constructive: false,
                    watch: Default::default(),
                },
                restore: RestoreConfig {
                    path: StrictPath::relative(s("~/restore"), Some(StrictPath::cwd().unwrap().render())),
                    ignored_games: BTreeSet::new(),
                    toggled_paths: Default::default(),
                    toggled_registry: Default::default(),
                    sort: Default::default(),
                    reverse_redirects: false,
                },
                scan: Default::default(),
                apps: Apps {
                    rclone: App {
                        path: StrictPath::new("rclone".to_string()),
                        ..Default::default()
                    }
                },
                custom_games: vec![],
                ..Default::default()
            },
            config,
        );
    }

    #[test]
    fn can_parse_optional_fields_when_present_in_config() {
        let config = Config::load_from_string(
            r#"
            release:
              check: true
            manifest:
              url: example.com
              etag: "foo"
              secondary:
                - url: example.com/2
            roots:
              - path: ~/steam
                store: steam
              - path: ~/other
                store: other
            redirects:
              - kind: restore
                source: ~/old
                target: ~/new
            backup:
              path: ~/backup
              ignoredGames:
                - Backup Game 1
                - Backup Game 2
                - Backup Game 2
              filter:
                excludeStoreScreenshots: true
              onlyConstructive: true
              watch:
                enable: true
                pollInterval: 5
                exitDelay: 10
                notifications: true
            restore:
              path: ~/restore
              ignoredGames:
                - Restore Game 1
                - Restore Game 2
                - Restore Game 2
            scan:
              showDeselectedGames: false
              showUnchangedGames: false
              showUnscannedGames: false
            cloud:
              remote:
                GoogleDrive:
                  id: remote-id
              path: ludusavi-backup
              synchronize: false
            apps:
              rclone:
                path: rclone.exe
                arguments: ""
            customGames:
              - name: Custom Game 1
              - name: Custom Game 2
                files:
                  - Custom File 1
                  - Custom File 2
                  - Custom File 2
                registry:
                  - Custom Registry 1
                  - Custom Registry 2
                  - Custom Registry 2
                installDir:
                  - Custom Install Dir 1
                  - Custom Install Dir 2
                  - Custom Install Dir 2
                winePrefix:
                  - Wine Prefix 1
                  - Wine Prefix 2
                  - Wine Prefix 2
                executables:
                  - Executable 1
                  - Executable 2
            "#,
        )
        .unwrap();

        assert_eq!(
            Config {
                runtime: Default::default(),
                release: Release { check: true },
                manifest: ManifestConfig {
                    url: Some(s("example.com")),
                    enable: true,
                    secondary: vec![SecondaryManifestConfig::Remote {
                        url: s("example.com/2"),
                        enable: true,
                        integration: Integration::Extend,
                    }]
                },
                language: Language::English,
                theme: Theme::System,
                roots: vec![Root::new("~/steam", Store::Steam), Root::new("~/other", Store::Other),],
                redirects: vec![RedirectConfig {
                    kind: RedirectKind::Restore,
                    source: StrictPath::new(s("~/old")),
                    target: StrictPath::new(s("~/new")),
                }],
                backup: BackupConfig {
                    path: StrictPath::relative(s("~/backup"), Some(StrictPath::cwd().unwrap().render())),
                    ignored_games: btree_set! {
                        s("Backup Game 1"),
                        s("Backup Game 2"),
                    },
                    filter: BackupFilter {
                        exclude_store_screenshots: true,
                        ..Default::default()
                    },
                    toggled_paths: Default::default(),
                    toggled_registry: Default::default(),
                    sort: Default::default(),
                    retention: Retention::default(),
                    format: Default::default(),
                    only_constructive: true,
                    watch: Watch {
                        enable: true,
                        poll_interval: NonZeroU64::new(5).unwrap(),
                        exit_delay: 10,
                        notifications: true,
                    },
                },
                restore: RestoreConfig {
                    path: StrictPath::relative(s("~/restore"), Some(StrictPath::cwd().unwrap().render())),
                    ignored_games: btree_set! {
                        s("Restore Game 1"),
                        s("Restore Game 2"),
                    },
                    toggled_paths: Default::default(),
                    toggled_registry: Default::default(),
                    sort: Default::default(),
                    reverse_redirects: false,
                },
                scan: Scan {
                    show_deselected_games: false,
                    show_unchanged_games: false,
                    show_unscanned_games: false,
                    redirect_wine: false,
                },
                cloud: Cloud {
                    remote: Some(Remote::GoogleDrive {
                        id: "remote-id".to_string()
                    }),
                    path: "ludusavi-backup".to_string(),
                    synchronize: false,
                },
                apps: Apps {
                    rclone: App {
                        path: StrictPath::new("rclone.exe".to_string()),
                        arguments: "".to_string(),
                    },
                },
                custom_games: vec![
                    CustomGame {
                        name: s("Custom Game 1"),
                        ignore: false,
                        integration: Integration::Override,
                        alias: None,
                        prefer_alias: false,
                        files: vec![],
                        registry: vec![],
                        install_dir: vec![],
                        wine_prefix: vec![],
                        executables: vec![],
                        retention: None,
                        expanded: false,
                    },
                    CustomGame {
                        name: s("Custom Game 2"),
                        ignore: false,
                        integration: Integration::Override,
                        alias: None,
                        prefer_alias: false,
                        files: vec![s("Custom File 1"), s("Custom File 2"), s("Custom File 2")],
                        registry: vec![s("Custom Registry 1"), s("Custom Registry 2"), s("Custom Registry 2")],
                        install_dir: vec![
                            s("Custom Install Dir 1"),
                            s("Custom Install Dir 2"),
                            s("Custom Install Dir 2")
                        ],
                        wine_prefix: vec![s("Wine Prefix 1"), s("Wine Prefix 2"), s("Wine Prefix 2")],
                        executables: vec![s("Executable 1"), s("Executable 2")],
                        retention: None,
                        expanded: false,
                    },
                ],
            },
            config,
        );
    }

    #[test]
    fn can_be_serialized() {
        assert_eq!(
            r#"
---
runtime:
  threads: ~
  networkSecurity: safe
  closeToTray: false
release:
  check: true
manifest:
  url: example.com
  enable: true
language: en-US
theme: light
roots:
  - store: steam
    path: ~/steam
  - store: other
    path: ~/other
redirects:
  - kind: restore
    source: ~/old
    target: ~/new
backup:
  path: ~/backup
  ignoredGames:
    - Backup Game 1
    - Backup Game 2
    - Backup Game 3
  filter:
    excludeStoreScreenshots: true
    cloud:
      exclude: false
      epic: false
      gog: false
      origin: false
      steam: false
      uplay: false
    ignoredPaths: []
    ignoredRegistry: []
  toggledPaths: {}
  toggledRegistry: {}
  sort:
    key: status
    reversed: false
  retention:
    full: 1
    differential: 0
  format:
    chosen: simple
    zip:
      compression: deflate
    compression:
      deflate:
        level: 6
      bzip2:
        level: 6
      zstd:
        level: 10
  onlyConstructive: false
  watch:
    enable: false
    pollInterval: 2
    exitDelay: 4
    notifications: false
restore:
  path: ~/restore
  ignoredGames:
    - Restore Game 1
    - Restore Game 2
    - Restore Game 3
  toggledPaths: {}
  toggledRegistry: {}
  sort:
    key: status
    reversed: false
  reverseRedirects: false
scan:
  showDeselectedGames: false
  showUnchangedGames: false
  showUnscannedGames: false
  redirectWine: false
cloud:
  remote:
    GoogleDrive:
      id: remote-id
  path: ludusavi-backup
  synchronize: true
apps:
  rclone:
    path: rclone.exe
    arguments: ""
customGames:
  - name: Custom Game 1
    integration: override
    files: []
    registry: []
    installDir: []
    winePrefix: []
  - name: Custom Game 2
    integration: extend
    files:
      - Custom File 1
      - Custom File 2
      - Custom File 2
    registry:
      - Custom Registry 1
      - Custom Registry 2
      - Custom Registry 2
    installDir:
      - Custom Install Dir 1
      - Custom Install Dir 2
      - Custom Install Dir 2
    winePrefix:
      - Wine Prefix 1
      - Wine Prefix 2
      - Wine Prefix 2
    executables:
      - Executable 1
      - Executable 2
  - name: Alias
    integration: override
    alias: Other
    files: []
    registry: []
    installDir: []
    winePrefix: []
"#
            .trim(),
            serde_yaml::to_string(&Config {
                runtime: Default::default(),
                release: Default::default(),
                manifest: ManifestConfig {
                    url: Some(s("example.com")),
                    enable: true,
                    secondary: vec![]
                },
                language: Language::English,
                theme: Theme::Light,
                roots: vec![Root::new("~/steam", Store::Steam), Root::new("~/other", Store::Other),],
                redirects: vec![RedirectConfig {
                    kind: RedirectKind::Restore,
                    source: StrictPath::new(s("~/old")),
                    target: StrictPath::new(s("~/new")),
                }],
                backup: BackupConfig {
                    path: StrictPath::new(s("~/backup")),
                    ignored_games: btree_set! {
                        s("Backup Game 3"),
                        s("Backup Game 1"),
                        s("Backup Game 2"),
                    },
                    filter: BackupFilter {
                        exclude_store_screenshots: true,
                        ..Default::default()
                    },
                    toggled_paths: Default::default(),
                    toggled_registry: Default::default(),
                    sort: Default::default(),
                    retention: Retention::default(),
                    format: Default::default(),
                    only_constructive: false,
                    watch: Default::default(),
                },
                restore: RestoreConfig {
                    path: StrictPath::new(s("~/restore")),
                    ignored_games: btree_set! {
                        s("Restore Game 3"),
                        s("Restore Game 1"),
                        s("Restore Game 2"),
                    },
                    toggled_paths: Default::default(),
                    toggled_registry: Default::default(),
                    sort: Default::default(),
                    reverse_redirects: false,
                },
                scan: Scan {
                    show_deselected_games: false,
                    show_unchanged_games: false,
                    show_unscanned_games: false,
                    redirect_wine: false,
                },
                cloud: Cloud {
                    remote: Some(Remote::GoogleDrive {
                        id: "remote-id".to_string()
                    }),
                    path: "ludusavi-backup".to_string(),
                    synchronize: true,
                },
                apps: Apps {
                    rclone: App {
                        path: StrictPath::new("rclone.exe".to_string()),
                        arguments: "".to_string(),
                    }
                },
                custom_games: vec![
                    CustomGame {
                        name: s("Custom Game 1"),
                        ignore: false,
                        integration: Integration::Override,
                        alias: None,
                        prefer_alias: false,
                        files: vec![],
                        registry: vec![],
                        install_dir: vec![],
                        wine_prefix: vec![],
                        executables: vec![],
                        retention: None,
                        expanded: false,
                    },
                    CustomGame {
                        name: s("Custom Game 2"),
                        ignore: false,
                        integration: Integration::Extend,
                        alias: None,
                        prefer_alias: false,
                        files: vec![s("Custom File 1"), s("Custom File 2"), s("Custom File 2")],
                        registry: vec![s("Custom Registry 1"), s("Custom Registry 2"), s("Custom Registry 2")],
                        install_dir: vec![
                            s("Custom Install Dir 1"),
                            s("Custom Install Dir 2"),
                            s("Custom Install Dir 2")
                        ],
                        wine_prefix: vec![s("Wine Prefix 1"), s("Wine Prefix 2"), s("Wine Prefix 2")],
                        executables: vec![s("Executable 1"), s("Executable 2")],
                        retention: None,
                        expanded: false,
                    },
                    CustomGame {
                        name: s("Alias"),
                        ignore: false,
                        integration: Integration::Override,
                        alias: Some("Other".to_string()),
                        prefer_alias: false,
                        files: vec![],
                        registry: vec![],
                        install_dir: vec![],
                        wine_prefix: vec![],
                        executables: vec![],
                        retention: None,
                        expanded: false,
                    },
                ],
            })
            .unwrap()
            .trim(),
        );
    }

    mod ignored_paths {
        use pretty_assertions::assert_eq;

        use super::*;
        use crate::testing::repo;

        fn repo_path(path: &str) -> String {
            format!("{}/{}", repo(), path)
        }

        fn verify_toggle_registry_bouncing(mut toggled: ToggledPaths, path: &str, initial: bool, after: ToggledPaths) {
            let untoggled = toggled.clone();

            let path = StrictPath::new(path.to_string());
            assert_eq!(initial, !toggled.is_ignored("game", &path));

            toggled.toggle("game", &path);
            assert_eq!(!initial, !toggled.is_ignored("game", &path));
            assert_eq!(after, toggled);

            toggled.toggle("game", &path);
            assert_eq!(initial, !toggled.is_ignored("game", &path));
            assert_eq!(untoggled, toggled);
        }

        fn verify_toggle_registry_sequential(
            mut toggled: ToggledPaths,
            path: &str,
            initial: bool,
            states: Vec<ToggledPaths>,
        ) {
            let path = StrictPath::new(path.to_string());
            assert_eq!(initial, !toggled.is_ignored("game", &path));

            let mut enabled = initial;
            for state in states {
                enabled = !enabled;
                toggled.toggle("game", &path);
                assert_eq!(enabled, !toggled.is_ignored("game", &path));
                assert_eq!(state, toggled);
            }
        }

        #[test]
        fn transitively_unset_and_specifically_unset_or_disabled() {
            verify_toggle_registry_bouncing(
                ToggledPaths::default(),
                &repo_path("tests/root1/game1/subdir/file2.txt"),
                true,
                ToggledPaths(btree_map! {
                    s("game"): btree_map! {
                        StrictPath::new(repo_path("tests/root1/game1/subdir/file2.txt")): false,
                    }
                }),
            );
        }

        #[test]
        fn transitively_unset_and_specifically_enabled() {
            verify_toggle_registry_sequential(
                ToggledPaths(btree_map! {
                    s("game"): btree_map! {
                        StrictPath::new(repo_path("tests/root1/game1/subdir/file2.txt")): true,
                    }
                }),
                &repo_path("tests/root1/game1/subdir/file2.txt"),
                true,
                vec![
                    ToggledPaths(btree_map! {
                        s("game"): btree_map! {
                            StrictPath::new(repo_path("tests/root1/game1/subdir/file2.txt")): false,
                        }
                    }),
                    ToggledPaths::default(),
                ],
            );
        }

        #[test]
        fn transitively_disabled_and_specifically_unset_or_enabled() {
            verify_toggle_registry_bouncing(
                ToggledPaths(btree_map! {
                    s("game"): btree_map! {
                        StrictPath::new(repo_path("tests/root1/game1/subdir")): false,
                    }
                }),
                &repo_path("tests/root1/game1/subdir/file2.txt"),
                false,
                ToggledPaths(btree_map! {
                    s("game"): btree_map! {
                        StrictPath::new(repo_path("tests/root1/game1/subdir")): false,
                        StrictPath::new(repo_path("tests/root1/game1/subdir/file2.txt")): true,
                    }
                }),
            );
        }

        #[test]
        fn transitively_disabled_and_specifically_disabled() {
            verify_toggle_registry_sequential(
                ToggledPaths(btree_map! {
                    s("game"): btree_map! {
                        StrictPath::new(repo_path("tests/root1/game1/subdir")): false,
                        StrictPath::new(repo_path("tests/root1/game1/subdir/file2.txt")): false,
                    }
                }),
                &repo_path("tests/root1/game1/subdir/file2.txt"),
                false,
                vec![
                    ToggledPaths(btree_map! {
                        s("game"): btree_map! {
                            StrictPath::new(repo_path("tests/root1/game1/subdir")): false,
                            StrictPath::new(repo_path("tests/root1/game1/subdir/file2.txt")): true,
                        }
                    }),
                    ToggledPaths(btree_map! {
                        s("game"): btree_map! {
                            StrictPath::new(repo_path("tests/root1/game1/subdir")): false,
                        }
                    }),
                ],
            );
        }
    }

    mod ignored_registry {
        use pretty_assertions::assert_eq;

        use super::*;

        fn verify_toggle_registry_bouncing(
            mut toggled: ToggledRegistry,
            path: &str,
            value: Option<&str>,
            initial: bool,
            after: ToggledRegistry,
        ) {
            let untoggled = toggled.clone();

            let path = RegistryItem::new(path.to_string());
            assert_eq!(initial, !toggled.is_ignored("game", &path, value));

            toggled.toggle("game", &path, value);
            assert_eq!(!initial, !toggled.is_ignored("game", &path, value));
            assert_eq!(after, toggled);

            toggled.toggle("game", &path, value);
            assert_eq!(initial, !toggled.is_ignored("game", &path, value));
            assert_eq!(untoggled, toggled);
        }

        fn verify_toggle_registry_sequential(
            mut toggled: ToggledRegistry,
            path: &str,
            value: Option<&str>,
            initial: bool,
            states: Vec<ToggledRegistry>,
        ) {
            let path = RegistryItem::new(path.to_string());
            assert_eq!(initial, !toggled.is_ignored("game", &path, value));

            let mut enabled = initial;
            for state in states {
                enabled = !enabled;
                toggled.toggle("game", &path, value);
                assert_eq!(enabled, !toggled.is_ignored("game", &path, value));
                assert_eq!(state, toggled);
            }
        }

        #[test]
        fn transitively_unset_and_specifically_unset_or_disabled() {
            verify_toggle_registry_bouncing(
                ToggledRegistry::default(),
                "HKEY_CURRENT_USER/Software/Ludusavi",
                None,
                true,
                ToggledRegistry(btree_map! {
                    s("game"): btree_map! {
                        RegistryItem::new(s("HKEY_CURRENT_USER/Software/Ludusavi")): ToggledRegistryEntry::Key(false),
                    }
                }),
            );
        }

        #[test]
        fn transitively_unset_and_specifically_enabled() {
            verify_toggle_registry_sequential(
                ToggledRegistry(btree_map! {
                    s("game"): btree_map! {
                        RegistryItem::new(s("HKEY_CURRENT_USER/Software/Ludusavi")): ToggledRegistryEntry::Key(true),
                    }
                }),
                "HKEY_CURRENT_USER/Software/Ludusavi",
                None,
                true,
                vec![
                    ToggledRegistry(btree_map! {
                        s("game"): btree_map! {
                            RegistryItem::new(s("HKEY_CURRENT_USER/Software/Ludusavi")): ToggledRegistryEntry::Key(false),
                        }
                    }),
                    ToggledRegistry::default(),
                ],
            );
        }

        #[test]
        fn transitively_disabled_and_specifically_unset_or_enabled() {
            verify_toggle_registry_bouncing(
                ToggledRegistry(btree_map! {
                    s("game"): btree_map! {
                        RegistryItem::new(s("HKEY_CURRENT_USER/Software")): ToggledRegistryEntry::Key(false),
                    }
                }),
                "HKEY_CURRENT_USER/Software/Ludusavi",
                None,
                false,
                ToggledRegistry(btree_map! {
                    s("game"): btree_map! {
                        RegistryItem::new(s("HKEY_CURRENT_USER/Software")): ToggledRegistryEntry::Key(false),
                        RegistryItem::new(s("HKEY_CURRENT_USER/Software/Ludusavi")): ToggledRegistryEntry::Key(true),
                    }
                }),
            );
        }

        #[test]
        fn transitively_disabled_and_specifically_disabled() {
            verify_toggle_registry_sequential(
                ToggledRegistry(btree_map! {
                    s("game"): btree_map! {
                        RegistryItem::new(s("HKEY_CURRENT_USER/Software")): ToggledRegistryEntry::Key(false),
                        RegistryItem::new(s("HKEY_CURRENT_USER/Software/Ludusavi")): ToggledRegistryEntry::Key(false),
                    }
                }),
                "HKEY_CURRENT_USER/Software/Ludusavi",
                None,
                false,
                vec![
                    ToggledRegistry(btree_map! {
                        s("game"): btree_map! {
                            RegistryItem::new(s("HKEY_CURRENT_USER/Software")): ToggledRegistryEntry::Key(false),
                            RegistryItem::new(s("HKEY_CURRENT_USER/Software/Ludusavi")): ToggledRegistryEntry::Key(true),
                        }
                    }),
                    ToggledRegistry(btree_map! {
                        s("game"): btree_map! {
                            RegistryItem::new(s("HKEY_CURRENT_USER/Software")): ToggledRegistryEntry::Key(false),
                        }
                    }),
                ],
            );
        }

        #[test]
        fn value_is_unset_and_without_inheritance() {
            verify_toggle_registry_bouncing(
                ToggledRegistry::default(),
                "HKEY_CURRENT_USER/Software/Ludusavi",
                Some("qword"),
                true,
                ToggledRegistry(btree_map! {
                    s("game"): btree_map! {
                        RegistryItem::new(s("HKEY_CURRENT_USER/Software/Ludusavi")): ToggledRegistryEntry::Complex {
                            key: None,
                            values: btree_map! {
                                s("qword"): false,
                            },
                        },
                    }
                }),
            );
        }

        #[test]
        fn value_is_unset_and_inherits_specifically() {
            verify_toggle_registry_bouncing(
                ToggledRegistry(btree_map! {
                    s("game"): btree_map! {
                        RegistryItem::new(s("HKEY_CURRENT_USER/Software/Ludusavi")): ToggledRegistryEntry::Key(false)
                    }
                }),
                "HKEY_CURRENT_USER/Software/Ludusavi",
                Some("qword"),
                false,
                ToggledRegistry(btree_map! {
                    s("game"): btree_map! {
                        RegistryItem::new(s("HKEY_CURRENT_USER/Software/Ludusavi")): ToggledRegistryEntry::Complex {
                            key: Some(false),
                            values: btree_map! {
                                s("qword"): true,
                            },
                        },
                    }
                }),
            );
            verify_toggle_registry_bouncing(
                ToggledRegistry(btree_map! {
                    s("game"): btree_map! {
                        RegistryItem::new(s("HKEY_CURRENT_USER/Software/Ludusavi")): ToggledRegistryEntry::Key(true)
                    }
                }),
                "HKEY_CURRENT_USER/Software/Ludusavi",
                Some("qword"),
                true,
                ToggledRegistry(btree_map! {
                    s("game"): btree_map! {
                        RegistryItem::new(s("HKEY_CURRENT_USER/Software/Ludusavi")): ToggledRegistryEntry::Complex {
                            key: Some(true),
                            values: btree_map! {
                                s("qword"): false,
                            },
                        },
                    }
                }),
            );
        }

        #[test]
        fn value_is_unset_and_inherits_transitively() {
            verify_toggle_registry_bouncing(
                ToggledRegistry(btree_map! {
                    s("game"): btree_map! {
                        RegistryItem::new(s("HKEY_CURRENT_USER/Software/Ludusavi")): ToggledRegistryEntry::Key(false)
                    }
                }),
                "HKEY_CURRENT_USER/Software/Ludusavi/other",
                Some("qword"),
                false,
                ToggledRegistry(btree_map! {
                    s("game"): btree_map! {
                        RegistryItem::new(s("HKEY_CURRENT_USER/Software/Ludusavi")): ToggledRegistryEntry::Key(false),
                        RegistryItem::new(s("HKEY_CURRENT_USER/Software/Ludusavi/other")): ToggledRegistryEntry::Complex {
                            key: None,
                            values: btree_map! {
                                s("qword"): true,
                            },
                        },
                    }
                }),
            );
            verify_toggle_registry_bouncing(
                ToggledRegistry(btree_map! {
                    s("game"): btree_map! {
                        RegistryItem::new(s("HKEY_CURRENT_USER/Software/Ludusavi")): ToggledRegistryEntry::Key(true)
                    }
                }),
                "HKEY_CURRENT_USER/Software/Ludusavi/other",
                Some("qword"),
                true,
                ToggledRegistry(btree_map! {
                    s("game"): btree_map! {
                        RegistryItem::new(s("HKEY_CURRENT_USER/Software/Ludusavi")): ToggledRegistryEntry::Key(true),
                        RegistryItem::new(s("HKEY_CURRENT_USER/Software/Ludusavi/other")): ToggledRegistryEntry::Complex {
                            key: None,
                            values: btree_map! {
                                s("qword"): false,
                            },
                        },
                    }
                }),
            );
        }

        #[test]
        fn value_is_set() {
            verify_toggle_registry_bouncing(
                ToggledRegistry(btree_map! {
                    s("game"): btree_map! {
                        RegistryItem::new(s("HKEY_CURRENT_USER/Software/Ludusavi/other")): ToggledRegistryEntry::Complex {
                            key: None,
                            values: btree_map! {
                                s("qword"): false,
                            },
                        }
                    }
                }),
                "HKEY_CURRENT_USER/Software/Ludusavi/other",
                Some("qword"),
                false,
                ToggledRegistry::default(),
            );

            verify_toggle_registry_sequential(
                ToggledRegistry(btree_map! {
                    s("game"): btree_map! {
                        RegistryItem::new(s("HKEY_CURRENT_USER/Software/Ludusavi/other")): ToggledRegistryEntry::Complex {
                            key: None,
                            values: btree_map! {
                                s("qword"): true,
                            },
                        }
                    }
                }),
                "HKEY_CURRENT_USER/Software/Ludusavi/other",
                Some("qword"),
                true,
                vec![
                    ToggledRegistry(btree_map! {
                        s("game"): btree_map! {
                            RegistryItem::new(s("HKEY_CURRENT_USER/Software/Ludusavi/other")): ToggledRegistryEntry::Complex {
                                key: None,
                                values: btree_map! {
                                    s("qword"): false,
                                },
                            },
                        }
                    }),
                    ToggledRegistry::default(),
                ],
            );
        }
    }

    #[test]
    fn scan_redirect_wine_defaults_to_false() {
        let scan = Scan::default();
        assert!(!scan.redirect_wine);
    }

    #[test]
    fn scan_redirect_wine_can_be_enabled_via_config() {
        let config = Config::load_from_string(
            r#"
            scan:
              redirectWine: true
            "#,
        )
        .unwrap();
        assert!(config.scan.redirect_wine);
    }

    #[test]
    fn scan_redirect_wine_round_trips_through_serde() {
        let config = Config::load_from_string(
            r#"
            scan:
              redirectWine: true
            "#,
        )
        .unwrap();
        let serialized = serde_yaml::to_string(&config).unwrap();
        let deserialized: Config = serde_yaml::from_str(&serialized).unwrap();
        assert!(deserialized.scan.redirect_wine);
    }

    #[test]
    fn secondary_manifest_integration_defaults_to_extend_and_round_trips() {
        let config = Config::load_from_string(
            r#"
            manifest:
              secondary:
                - url: https://example.com/default.yaml
                - path: /tmp/default.yaml
                - url: https://example.com/override.yaml
                  integration: override
                - path: /tmp/extend.yaml
                  enable: false
                  integration: extend
            "#,
        )
        .unwrap();

        assert_eq!(
            vec![
                SecondaryManifestConfig::Remote {
                    url: s("https://example.com/default.yaml"),
                    enable: true,
                    integration: Integration::Extend,
                },
                SecondaryManifestConfig::Local {
                    path: StrictPath::new(s("/tmp/default.yaml")),
                    enable: true,
                    integration: Integration::Extend,
                },
                SecondaryManifestConfig::Remote {
                    url: s("https://example.com/override.yaml"),
                    enable: true,
                    integration: Integration::Override,
                },
                SecondaryManifestConfig::Local {
                    path: StrictPath::new(s("/tmp/extend.yaml")),
                    enable: false,
                    integration: Integration::Extend,
                },
            ],
            config.manifest.secondary,
        );

        let serialized = serde_yaml::to_string(&config).unwrap();
        let deserialized: Config = serde_yaml::from_str(&serialized).unwrap();
        assert_eq!(config.manifest.secondary, deserialized.manifest.secondary);
    }

    #[test]
    fn secondary_manifest_convert_preserves_integration() {
        let mut entry = SecondaryManifestConfig::Remote {
            url: s("https://example.com/manifest.yaml"),
            enable: false,
            integration: Integration::Override,
        };

        entry.convert(SecondaryManifestConfigKind::Local);
        assert_eq!(
            SecondaryManifestConfig::Local {
                path: StrictPath::new(s("https://example.com/manifest.yaml")),
                enable: false,
                integration: Integration::Override,
            },
            entry,
        );

        entry.set_integration(Integration::Extend);
        entry.convert(SecondaryManifestConfigKind::Remote);
        assert_eq!(
            SecondaryManifestConfig::Remote {
                url: s("https://example.com/manifest.yaml"),
                enable: false,
                integration: Integration::Extend,
            },
            entry,
        );
    }

    #[test]
    fn migrate_strips_blank_entries_and_drops_empty_custom_games() {
        let mut config = Config::default();
        config.apps.rclone.path = StrictPath::new("rclone");
        config.roots = vec![
            Root::new("   ", Store::Steam),
            Root::new("/games/steam", Store::Steam),
            Root::new("", Store::Other),
        ];
        config.manifest.secondary = vec![
            SecondaryManifestConfig::Local {
                path: StrictPath::new("  "),
                enable: true,
                integration: Integration::Extend,
            },
            SecondaryManifestConfig::Remote {
                url: s(""),
                enable: true,
                integration: Integration::Extend,
            },
            SecondaryManifestConfig::Remote {
                url: s("https://example.com/extra.yaml"),
                enable: true,
                integration: Integration::Extend,
            },
        ];
        config.redirects = vec![
            RedirectConfig {
                kind: RedirectKind::Restore,
                source: StrictPath::new(""),
                target: StrictPath::new("/dst"),
            },
            RedirectConfig {
                kind: RedirectKind::Restore,
                source: StrictPath::new("/src"),
                target: StrictPath::new("   "),
            },
            RedirectConfig {
                kind: RedirectKind::Bidirectional,
                source: StrictPath::new("/src"),
                target: StrictPath::new("/dst"),
            },
        ];
        config.backup.filter.ignored_paths = vec![StrictPath::new("   "), StrictPath::new("/ignored/dir")];
        config.backup.filter.ignored_registry = vec![
            RegistryItem::from("  "),
            RegistryItem::from("HKEY_CURRENT_USER/Software/Ignored"),
        ];
        config.custom_games = vec![
            CustomGame {
                name: s("   "),
                files: vec![s(""), s("   ")],
                registry: vec![s(" ")],
                install_dir: vec![s("\t")],
                wine_prefix: vec![s(" ")],
                executables: vec![s("  "), s("\t")],
                ..Default::default()
            },
            CustomGame {
                name: s("Kept Game"),
                files: vec![s("  "), s("/save.dat")],
                registry: vec![s(""), s("HKEY_CURRENT_USER/Software/Kept")],
                install_dir: vec![s(" "), s("KeptDir")],
                wine_prefix: vec![s(""), s("/pfx")],
                executables: vec![s(" "), s("<base>/game.exe")],
                ..Default::default()
            },
        ];

        let migrated = ResourceFile::migrate(config);

        assert_eq!(vec![Root::new("/games/steam", Store::Steam)], migrated.roots);
        assert_eq!(
            vec![SecondaryManifestConfig::Remote {
                url: s("https://example.com/extra.yaml"),
                enable: true,
                integration: Integration::Extend,
            }],
            migrated.manifest.secondary,
        );
        assert_eq!(
            vec![RedirectConfig {
                kind: RedirectKind::Bidirectional,
                source: StrictPath::new("/src"),
                target: StrictPath::new("/dst"),
            }],
            migrated.redirects,
        );
        assert_eq!(
            vec![StrictPath::new("/ignored/dir")],
            migrated.backup.filter.ignored_paths,
        );
        assert!(
            migrated
                .backup
                .filter
                .is_path_ignored(&StrictPath::new("/ignored/dir/a.sav"))
        );
        assert_eq!(
            vec![RegistryItem::from("HKEY_CURRENT_USER/Software/Ignored")],
            migrated.backup.filter.ignored_registry,
        );
        assert_eq!(
            vec![CustomGame {
                name: s("Kept Game"),
                files: vec![s("/save.dat")],
                registry: vec![s("HKEY_CURRENT_USER/Software/Kept")],
                install_dir: vec![s("KeptDir")],
                wine_prefix: vec![s("/pfx")],
                executables: vec![s("<base>/game.exe")],
                ..Default::default()
            }],
            migrated.custom_games,
        );
    }

    #[test]
    fn display_name_follows_chains_ignores_inactive_and_breaks_cycles() {
        let config = Config {
            custom_games: vec![
                CustomGame {
                    name: s("Alias 1"),
                    alias: Some(s("Official")),
                    prefer_alias: true,
                    ..Default::default()
                },
                CustomGame {
                    name: s("Alias 2"),
                    alias: Some(s("Alias 1")),
                    prefer_alias: true,
                    ..Default::default()
                },
                CustomGame {
                    name: s("Disabled Alias"),
                    alias: Some(s("Disabled Target")),
                    prefer_alias: true,
                    ignore: true,
                    ..Default::default()
                },
                CustomGame {
                    name: s("Unpreferred Alias"),
                    alias: Some(s("Unpreferred Target")),
                    prefer_alias: false,
                    ..Default::default()
                },
                CustomGame {
                    name: s(""),
                    alias: Some(s("Empty Name Target")),
                    prefer_alias: true,
                    ..Default::default()
                },
                CustomGame {
                    name: s("Empty Alias Target"),
                    alias: Some(s("")),
                    prefer_alias: true,
                    ..Default::default()
                },
                // 2-cycle: 10 hops from "CycleA" lands back on "CycleA".
                CustomGame {
                    name: s("CycleB"),
                    alias: Some(s("CycleA")),
                    prefer_alias: true,
                    ..Default::default()
                },
                CustomGame {
                    name: s("CycleA"),
                    alias: Some(s("CycleB")),
                    prefer_alias: true,
                    ..Default::default()
                },
                // 3-cycle: 10 hops from "TriA" (10 % 3 == 1) lands on "TriB".
                CustomGame {
                    name: s("TriB"),
                    alias: Some(s("TriA")),
                    prefer_alias: true,
                    ..Default::default()
                },
                CustomGame {
                    name: s("TriC"),
                    alias: Some(s("TriB")),
                    prefer_alias: true,
                    ..Default::default()
                },
                CustomGame {
                    name: s("TriA"),
                    alias: Some(s("TriC")),
                    prefer_alias: true,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        assert_eq!("Unmapped", config.display_name("Unmapped"));
        assert_eq!("Alias 2", config.display_name("Official"));
        assert_eq!("Disabled Target", config.display_name("Disabled Target"));
        assert_eq!("Unpreferred Target", config.display_name("Unpreferred Target"));
        assert_eq!("Empty Name Target", config.display_name("Empty Name Target"));
        assert_eq!("", config.display_name(""));
        assert_eq!("CycleA", config.display_name("CycleA"));
        assert_eq!("TriB", config.display_name("TriA"));
    }

    #[test]
    fn has_root_matches_equivalent_paths_and_lutris_database() {
        use crate::testing::absolute_path;

        let steam = Root::new(absolute_path("/games/steam"), Store::Steam);
        let steam_trailing = Root::new(absolute_path("/games/steam/"), Store::Steam);
        let epic = Root::new(absolute_path("/games/epic"), Store::Epic);
        let lutris_no_db = Root::Lutris(root::Lutris {
            path: absolute_path("/games/lutris"),
            database: None,
        });
        let lutris_with_db = Root::Lutris(root::Lutris {
            path: absolute_path("/games/lutris"),
            database: Some(absolute_path("/games/lutris/pga.db")),
        });

        let config = Config {
            roots: vec![steam.clone(), lutris_no_db.clone()],
            ..Default::default()
        };

        assert!(config.has_root(&steam));
        assert!(config.has_root(&steam_trailing));
        assert!(!config.has_root(&epic));
        assert!(config.has_root(&lutris_no_db));
        assert!(!config.has_root(&lutris_with_db));

        let config_with_db = Config {
            roots: vec![lutris_with_db.clone()],
            ..Default::default()
        };
        assert!(config_with_db.has_root(&lutris_no_db));
        assert!(config_with_db.has_root(&lutris_with_db));
    }

    #[test]
    fn merge_root_populates_missing_lutris_database_only() {
        use crate::testing::absolute_path;

        let steam = Root::new(absolute_path("/games/steam"), Store::Steam);
        let lutris_no_db = Root::Lutris(root::Lutris {
            path: absolute_path("/games/lutris"),
            database: None,
        });
        let db1 = absolute_path("/games/lutris/pga.db");
        let db2 = absolute_path("/other/pga.db");

        let mut config = Config {
            roots: vec![steam.clone(), lutris_no_db.clone()],
            ..Default::default()
        };

        // Non-Lutris root never merges.
        assert_eq!(None, config.merge_root(&steam));
        // Lutris candidate with no database does not merge.
        assert_eq!(None, config.merge_root(&lutris_no_db));
        // Lutris candidate with a different path does not merge.
        assert_eq!(
            None,
            config.merge_root(&Root::Lutris(root::Lutris {
                path: absolute_path("/games/other-lutris"),
                database: Some(db1.clone()),
            })),
        );

        // Matching Lutris root with missing database merges and returns its index.
        let candidate = Root::Lutris(root::Lutris {
            path: absolute_path("/games/lutris/"),
            database: Some(db1.clone()),
        });
        assert_eq!(Some(1), config.merge_root(&candidate));
        assert_eq!(Some(&db1), config.roots[1].lutris_database());

        // Once a database is set, a subsequent candidate does not overwrite it.
        assert_eq!(
            None,
            config.merge_root(&Root::Lutris(root::Lutris {
                path: absolute_path("/games/lutris"),
                database: Some(db2),
            })),
        );
        assert_eq!(Some(&db1), config.roots[1].lutris_database());
    }

    #[test]
    fn any_saves_ignored_checks_paths_and_registry_per_scan_kind() {
        let mut config = Config::default();
        assert!(!config.any_saves_ignored("game", ScanKind::Backup));
        assert!(!config.any_saves_ignored("game", ScanKind::Restore));

        // Enabled-only path entry does not count as ignored.
        config.backup.toggled_paths = ToggledPaths::new(btree_map! {
            s("game"): btree_map! { StrictPath::new("/a"): true },
        });
        assert!(!config.any_saves_ignored("game", ScanKind::Backup));

        // Disabled backup path triggers Backup only.
        config.backup.toggled_paths = ToggledPaths::new(btree_map! {
            s("game"): btree_map! { StrictPath::new("/a"): false },
        });
        assert!(config.any_saves_ignored("game", ScanKind::Backup));
        assert!(!config.any_saves_ignored("game", ScanKind::Restore));

        // Disabled backup registry value triggers Backup even when toggled_paths is empty.
        config.backup.toggled_paths = ToggledPaths::default();
        config.backup.toggled_registry = ToggledRegistry::new(btree_map! {
            s("game"): btree_map! {
                RegistryItem::from("HKEY_CURRENT_USER/Key"): ToggledRegistryEntry::Complex {
                    key: Some(true),
                    values: btree_map! { s("v"): false },
                },
            },
        });
        assert!(config.any_saves_ignored("game", ScanKind::Backup));
        assert!(!config.any_saves_ignored("game", ScanKind::Restore));

        // Restore toggled path & registry trigger Restore only.
        config.backup.toggled_registry = ToggledRegistry::default();
        config.restore.toggled_paths = ToggledPaths::new(btree_map! {
            s("game"): btree_map! { StrictPath::new("/b"): false },
        });
        assert!(!config.any_saves_ignored("game", ScanKind::Backup));
        assert!(config.any_saves_ignored("game", ScanKind::Restore));

        config.restore.toggled_paths = ToggledPaths::default();
        config.restore.toggled_registry = ToggledRegistry::new(btree_map! {
            s("game"): btree_map! {
                RegistryItem::from("HKEY_CURRENT_USER/Key"): ToggledRegistryEntry::Key(false),
            },
        });
        assert!(!config.any_saves_ignored("game", ScanKind::Backup));
        assert!(config.any_saves_ignored("game", ScanKind::Restore));
    }

    #[test]
    fn should_show_game_respects_all_visibility_flags() {
        let mut config = Config::default();
        config.disable_game_for_backup("disabled-backup");
        config.disable_game_for_restore("disabled-restore");

        // Defaults show everything.
        assert!(config.should_show_game("disabled-backup", ScanKind::Backup, false, false));

        // show_deselected_games = false filters per ScanKind.
        config.scan.show_deselected_games = false;
        assert!(!config.should_show_game("disabled-backup", ScanKind::Backup, true, true));
        assert!(config.should_show_game("disabled-backup", ScanKind::Restore, true, true));
        assert!(!config.should_show_game("disabled-restore", ScanKind::Restore, true, true));
        assert!(config.should_show_game("enabled", ScanKind::Backup, true, true));

        // show_unchanged_games = false hides scanned+unchanged, but keeps unscanned.
        config.scan.show_deselected_games = true;
        config.scan.show_unchanged_games = false;
        assert!(!config.should_show_game("enabled", ScanKind::Backup, false, true));
        assert!(config.should_show_game("enabled", ScanKind::Backup, true, true));
        assert!(config.should_show_game("enabled", ScanKind::Backup, false, false));

        // show_unscanned_games = false hides unscanned games.
        config.scan.show_unchanged_games = true;
        config.scan.show_unscanned_games = false;
        assert!(!config.should_show_game("enabled", ScanKind::Backup, false, false));
        assert!(config.should_show_game("enabled", ScanKind::Backup, false, true));
    }

    #[test]
    fn expanded_roots_preserves_game_specific_and_globs_others() {
        let tmp = tempfile::tempdir().unwrap();
        let base = StrictPath::from(tmp.path()).interpreted().unwrap().rendered();
        let dir1 = base.joined("dir1");
        let dir2 = base.joined("dir2");
        dir1.create_dirs().unwrap();
        dir2.create_dirs().unwrap();

        let glob_root = Root::new(format!("{}/dir*", base.render()), Store::Other);
        let game_specific = Root::new(format!("{}/<game>/saves", base.render()), Store::Other);

        let config = Config {
            roots: vec![glob_root, game_specific.clone()],
            ..Default::default()
        };

        let expanded = config.expanded_roots();
        assert_eq!(3, expanded.len());
        assert!(
            expanded
                .iter()
                .any(|r| r.store() == Store::Other && r.path().equivalent(&dir1))
        );
        assert!(
            expanded
                .iter()
                .any(|r| r.store() == Store::Other && r.path().equivalent(&dir2))
        );
        assert!(expanded.contains(&game_specific));
    }

    #[test]
    fn cloud_filter_and_backup_filter_exclude_rules() {
        let all_cloud = CloudMetadata {
            epic: true,
            gog: true,
            origin: true,
            steam: true,
            uplay: true,
        };

        // When `exclude` is false, nothing is excluded even if all store flags are true.
        let inactive = CloudFilter {
            exclude: false,
            epic: true,
            gog: true,
            origin: true,
            steam: true,
            uplay: true,
        };
        assert!(!inactive.excludes(&all_cloud));

        // Individual store flags match only their own store.
        let cases = [
            (
                CloudFilter {
                    exclude: true,
                    epic: true,
                    ..Default::default()
                },
                CloudMetadata {
                    epic: true,
                    ..Default::default()
                },
                CloudMetadata {
                    steam: true,
                    ..Default::default()
                },
            ),
            (
                CloudFilter {
                    exclude: true,
                    gog: true,
                    ..Default::default()
                },
                CloudMetadata {
                    gog: true,
                    ..Default::default()
                },
                CloudMetadata {
                    epic: true,
                    ..Default::default()
                },
            ),
            (
                CloudFilter {
                    exclude: true,
                    origin: true,
                    ..Default::default()
                },
                CloudMetadata {
                    origin: true,
                    ..Default::default()
                },
                CloudMetadata {
                    gog: true,
                    ..Default::default()
                },
            ),
            (
                CloudFilter {
                    exclude: true,
                    steam: true,
                    ..Default::default()
                },
                CloudMetadata {
                    steam: true,
                    ..Default::default()
                },
                CloudMetadata {
                    uplay: true,
                    ..Default::default()
                },
            ),
            (
                CloudFilter {
                    exclude: true,
                    uplay: true,
                    ..Default::default()
                },
                CloudMetadata {
                    uplay: true,
                    ..Default::default()
                },
                CloudMetadata {
                    origin: true,
                    ..Default::default()
                },
            ),
        ];
        for (filter, matching, non_matching) in cases {
            assert!(filter.excludes(&matching));
            assert!(!filter.excludes(&non_matching));
            assert!(!filter.excludes(&CloudMetadata::default()));
        }

        // BackupFilter::excludes honors `explicit` and `has_backup` overrides.
        let backup_filter = BackupFilter {
            cloud: CloudFilter {
                exclude: true,
                steam: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let steam_cloud = CloudMetadata {
            steam: true,
            ..Default::default()
        };
        assert!(backup_filter.excludes(false, false, &steam_cloud));
        assert!(!backup_filter.excludes(true, false, &steam_cloud));
        assert!(!backup_filter.excludes(false, true, &steam_cloud));
        assert!(!backup_filter.excludes(false, false, &CloudMetadata::default()));
    }

    #[test]
    fn backup_filter_globs_expand_folders_and_tolerate_invalid_patterns() {
        let mut filter = BackupFilter::default();
        assert!(!filter.is_path_ignored(&StrictPath::new("/games/save.dat")));

        filter.ignored_paths = vec![StrictPath::new("/bad/[unclosed"), StrictPath::new("/games/cache")];
        filter.build_globs();

        // Exact folder, direct child, nested child, and case-insensitive variants match.
        assert!(filter.is_path_ignored(&StrictPath::new("/games/cache")));
        assert!(filter.is_path_ignored(&StrictPath::new("/games/cache/file.tmp")));
        assert!(filter.is_path_ignored(&StrictPath::new("/GAMES/CACHE/sub/deep.tmp")));
        // Sibling with shared string prefix does not match.
        assert!(!filter.is_path_ignored(&StrictPath::new("/games/cache2/file.tmp")));
        assert!(!filter.is_path_ignored(&StrictPath::new("/games/other/file.tmp")));

        // Emptying ignored_paths and rebuilding clears compiled globs.
        filter.ignored_paths.clear();
        filter.build_globs();
        assert!(!filter.is_path_ignored(&StrictPath::new("/games/cache/file.tmp")));
    }

    #[test]
    fn backup_filter_is_registry_ignored_matches_exact_and_prefix() {
        let mut filter = BackupFilter::default();
        assert!(!filter.is_registry_ignored(&RegistryItem::from("HKEY_CURRENT_USER/Software/Vendor")));

        filter.ignored_registry = vec![RegistryItem::from("HKEY_CURRENT_USER/Software/Vendor")];

        assert!(filter.is_registry_ignored(&RegistryItem::from("HKEY_CURRENT_USER/Software/Vendor")));
        assert!(filter.is_registry_ignored(&RegistryItem::from(r"HKEY_CURRENT_USER\Software\Vendor")));
        assert!(filter.is_registry_ignored(&RegistryItem::from("HKEY_CURRENT_USER/Software/Vendor/Game/Sub")));
        assert!(!filter.is_registry_ignored(&RegistryItem::from("HKEY_CURRENT_USER/Software/Vendor2")));
        assert!(!filter.is_registry_ignored(&RegistryItem::from("HKEY_CURRENT_USER/Software")));
    }

    #[test]
    fn backup_formats_and_compression_level_clamping() {
        let mut formats = BackupFormats::default();
        assert_eq!(BackupFormat::Simple, formats.chosen);
        assert_eq!(None, formats.level());
        assert_eq!(None, formats.range());
        formats.set_level(3);
        assert_eq!(None, formats.level());

        formats.chosen = BackupFormat::Zip;
        formats.zip.compression = ZipCompression::None;
        assert_eq!(None, formats.level());
        assert_eq!(None, formats.range());
        formats.set_level(3);
        assert_eq!(None, formats.level());

        formats.zip.compression = ZipCompression::Deflate;
        assert_eq!(Some(6), formats.level());
        assert_eq!(Some(1..=9), formats.range());
        formats.set_level(3);
        assert_eq!(Some(3), formats.level());

        formats.zip.compression = ZipCompression::Bzip2;
        assert_eq!(Some(6), formats.level());
        assert_eq!(Some(1..=9), formats.range());
        formats.set_level(9);
        assert_eq!(Some(9), formats.level());

        formats.zip.compression = ZipCompression::Zstd;
        assert_eq!(Some(10), formats.level());
        assert_eq!(Some(-7..=22), formats.range());
        formats.set_level(-5);
        assert_eq!(Some(-5), formats.level());

        // Compression::set_level clamps to each method's valid range.
        let mut compression = Compression::default();
        compression.set_level(&ZipCompression::None, 99);

        compression.set_level(&ZipCompression::Deflate, 0);
        assert_eq!(1, compression.deflate.level);
        compression.set_level(&ZipCompression::Deflate, 50);
        assert_eq!(9, compression.deflate.level);
        compression.set_level(&ZipCompression::Deflate, 5);
        assert_eq!(5, compression.deflate.level);

        compression.set_level(&ZipCompression::Bzip2, -3);
        assert_eq!(1, compression.bzip2.level);
        compression.set_level(&ZipCompression::Bzip2, 99);
        assert_eq!(9, compression.bzip2.level);
        compression.set_level(&ZipCompression::Bzip2, 4);
        assert_eq!(4, compression.bzip2.level);

        compression.set_level(&ZipCompression::Zstd, -100);
        assert_eq!(-7, compression.zstd.level);
        compression.set_level(&ZipCompression::Zstd, 100);
        assert_eq!(22, compression.zstd.level);
        compression.set_level(&ZipCompression::Zstd, 0);
        assert_eq!(0, compression.zstd.level);
    }

    #[test]
    fn backup_format_and_zip_compression_from_str() {
        use std::str::FromStr;

        assert_eq!(Ok(BackupFormat::Simple), BackupFormat::from_str("simple"));
        assert_eq!(Ok(BackupFormat::Zip), BackupFormat::from_str("zip"));
        assert!(BackupFormat::from_str("tar").is_err());

        assert_eq!(Ok(ZipCompression::None), ZipCompression::from_str("none"));
        assert_eq!(Ok(ZipCompression::Deflate), ZipCompression::from_str("deflate"));
        assert_eq!(Ok(ZipCompression::Bzip2), ZipCompression::from_str("bzip2"));
        assert_eq!(Ok(ZipCompression::Zstd), ZipCompression::from_str("zstd"));
        assert!(ZipCompression::from_str("lz4").is_err());
    }

    #[test]
    fn watch_converts_durations_and_rejects_zero_poll_interval() {
        let mut watch = Watch::default();
        assert_eq!(
            std::time::Duration::from_secs(Watch::DEFAULT_POLL_INTERVAL.get()),
            watch.poll_interval_duration(),
        );
        assert_eq!(
            std::time::Duration::from_secs(Watch::DEFAULT_EXIT_DELAY),
            watch.exit_delay_duration(),
        );

        watch.poll_interval = NonZeroU64::new(15).unwrap();
        assert_eq!(std::time::Duration::from_secs(15), watch.poll_interval_duration());

        watch.exit_delay = 0;
        assert_eq!(std::time::Duration::ZERO, watch.exit_delay_duration());

        assert!(
            Config::load_from_string(
                r#"
                backup:
                  watch:
                    pollInterval: 0
                "#
            )
            .is_err()
        );
    }

    #[test]
    fn manifest_config_secondary_manifest_urls_respects_enable_and_force() {
        let config = ManifestConfig {
            url: None,
            enable: true,
            secondary: vec![
                SecondaryManifestConfig::Local {
                    path: StrictPath::new("/local/enabled.yaml"),
                    enable: true,
                    integration: Integration::Extend,
                },
                SecondaryManifestConfig::Local {
                    path: StrictPath::new("/local/disabled.yaml"),
                    enable: false,
                    integration: Integration::Extend,
                },
                SecondaryManifestConfig::Remote {
                    url: s("https://example.com/enabled.yaml"),
                    enable: true,
                    integration: Integration::Extend,
                },
                SecondaryManifestConfig::Remote {
                    url: s("https://example.com/disabled.yaml"),
                    enable: false,
                    integration: Integration::Override,
                },
            ],
        };

        assert_eq!(
            vec!["https://example.com/enabled.yaml"],
            config.secondary_manifest_urls(false),
        );
        assert_eq!(
            vec!["https://example.com/enabled.yaml", "https://example.com/disabled.yaml",],
            config.secondary_manifest_urls(true),
        );
    }

    #[test]
    fn event_invalidates_watch_categorizes_events() {
        let invalidating = [
            Event::GameListEntryEnabled {
                name: s("game"),
                enabled: false,
                scan_kind: ScanKind::Backup,
            },
            Event::BackupTarget(s("/backup")),
            Event::Root(EditAction::Add),
            Event::RootStore(0, Store::Steam),
            Event::RootLutrisDatabase(0, s("/pga.db")),
            Event::SecondaryManifest(EditAction::Add),
            Event::SecondaryManifestKind(0, SecondaryManifestConfigKind::Local),
            Event::SecondaryManifestIntegration(0, Integration::Override),
            Event::SecondaryManifestEnabled {
                index: 0,
                enabled: false,
            },
            Event::PrimaryManifestEnabled { enabled: false },
            Event::CustomGame(EditAction::Add),
            Event::CustomGameKind(0, CustomGameKind::Alias),
            Event::CustomGameIntegration(0, Integration::Extend),
            Event::CustomGameAlias(0, s("other")),
            Event::CustomGameFile(0, EditAction::Add),
            Event::CustomGameRegistry(0, EditAction::Add),
            Event::CustomGameInstallDir(0, EditAction::Add),
            Event::CustomGameWinePrefix(0, EditAction::Add),
            Event::CustomGameExecutable(0, EditAction::Add),
            Event::CustomGameEnabled {
                index: 0,
                enabled: false,
            },
            Event::CloudFilter(CloudFilter::default()),
        ];
        for event in &invalidating {
            assert!(event.invalidates_watch(), "expected invalidation for {event:?}");
        }

        let non_invalidating = [
            Event::GameListEntryEnabled {
                name: s("game"),
                enabled: false,
                scan_kind: ScanKind::Restore,
            },
            Event::Theme(Theme::Dark),
            Event::Language(Language::Spanish),
            Event::CustomGaleAliasDisplay(0, true),
            Event::CustomGameRetentionEnabled {
                index: 0,
                enabled: true,
            },
            Event::CustomGameFullRetention(0, 3),
            Event::CustomGameDiffRetention(0, 2),
            Event::WatchEnabled(true),
            Event::WatchPollInterval(5),
            Event::WatchExitDelay(2),
            Event::SortCustomGames,
            Event::ToggleCloudSynchronize,
        ];
        for event in &non_invalidating {
            assert!(!event.invalidates_watch(), "unexpected invalidation for {event:?}");
        }
    }

    #[test]
    fn program_files_dirs_trims_trailing_slashes_and_backslashes() {
        assert_eq!(
            (s("C:/Program Files (x86)"), s("C:/Program Files")),
            Config::program_files_dirs(None, None, None),
        );
        assert_eq!(
            (s(r"D:\Program Files (x86)"), s("D:/Program Files")),
            Config::program_files_dirs(
                Some(r"D:\Program Files (x86)\\"),
                Some("ignored/"),
                Some("D:/Program Files///"),
            ),
        );
        assert_eq!(
            (s("E:/PF"), s("C:/Program Files")),
            Config::program_files_dirs(None, Some(r"E:/PF\/"), None),
        );
    }

    #[test]
    fn custom_game_retention_serialization_and_resolution() {
        let yaml = r#"
backup:
  retention:
    full: 2
    differential: 1
customGames:
  - name: Inherited
  - name: Overridden
    retention:
      full: 5
      differential: 3
  - name: Ignored
    ignore: true
    retention:
      full: 9
      differential: 4
  - name: Alias Game
    alias: Inherited
    retention:
      full: 8
      differential: 2
"#;
        let config = Config::load_from_string(yaml).unwrap();
        assert_eq!(None, config.custom_games[0].retention);
        assert_eq!(Some(Retention::new(5, 3)), config.custom_games[1].retention);

        // `None` retention is omitted on serialization, `Some` is serialized.
        let serialized = serde_yaml::to_string(&config).unwrap();
        assert!(serialized.contains("full: 5"));
        assert!(serialized.contains("differential: 3"));
        assert!(!serialized.contains("retention: null"));

        // `is_empty` treats a custom game with only retention as non-empty.
        assert!(
            !CustomGame {
                retention: Some(Retention::new(2, 0)),
                ..Default::default()
            }
            .is_empty()
        );

        // Resolution:
        assert_eq!(Retention::new(2, 1), config.backup_retention_for_game("Unknown"));
        assert_eq!(Retention::new(2, 1), config.backup_retention_for_game("Inherited"));
        assert_eq!(Retention::new(5, 3), config.backup_retention_for_game("Overridden"));
        assert_eq!(Retention::new(2, 1), config.backup_retention_for_game("Ignored"));
        assert_eq!(Retention::new(2, 1), config.backup_retention_for_game("Alias Game"));

        // Multiple entries with the same name respect Override vs Extend:
        let mut multi = Config::default();
        multi.backup.retention = Retention::new(2, 1);
        multi.custom_games = vec![
            CustomGame {
                name: s("ExtendPreserves"),
                integration: Integration::Override,
                retention: Some(Retention::new(4, 2)),
                ..Default::default()
            },
            CustomGame {
                name: s("ExtendPreserves"),
                integration: Integration::Extend,
                retention: None,
                ..Default::default()
            },
            CustomGame {
                name: s("ExtendReplaces"),
                integration: Integration::Override,
                retention: Some(Retention::new(4, 2)),
                ..Default::default()
            },
            CustomGame {
                name: s("ExtendReplaces"),
                integration: Integration::Extend,
                retention: Some(Retention::new(6, 0)),
                ..Default::default()
            },
            CustomGame {
                name: s("OverrideClears"),
                integration: Integration::Override,
                retention: Some(Retention::new(4, 2)),
                ..Default::default()
            },
            CustomGame {
                name: s("OverrideClears"),
                integration: Integration::Override,
                retention: None,
                ..Default::default()
            },
        ];
        assert_eq!(Retention::new(4, 2), multi.backup_retention_for_game("ExtendPreserves"));
        assert_eq!(Retention::new(6, 0), multi.backup_retention_for_game("ExtendReplaces"));
        assert_eq!(Retention::new(2, 1), multi.backup_retention_for_game("OverrideClears"));

        // Invalid `full: 0` in custom game retention is rejected.
        let invalid = r#"
customGames:
  - name: Bad
    retention:
      full: 0
"#;
        assert!(Config::load_from_string(invalid).is_err());
    }

    #[test]
    fn empty_ignored_paths_do_not_exclude_all_files() {
        let mut filter = BackupFilter {
            ignored_paths: vec![StrictPath::new(""), StrictPath::new("   ")],
            ..Default::default()
        };
        filter.build_globs();

        assert!(!filter.is_path_ignored(&StrictPath::new("/home/user/save.dat")));
        assert!(!filter.is_path_ignored(&StrictPath::new("C:/Users/Alice/save.dat")));
    }

    #[test]
    fn detect_epic_roots_skips_non_manifest_and_malformed_files() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("desktop.ini"), "[.ShellClassInfo]").unwrap();
        std::fs::write(tmp.path().join("broken.item"), "{not json").unwrap();
        std::fs::write(tmp.path().join("dlc.item"), r#"{"DisplayName":"DLC"}"#).unwrap();
        std::fs::write(
            tmp.path().join("game.item"),
            r#"{"InstallLocation":"C:\\Program Files\\Epic Games\\MyGame"}"#,
        )
        .unwrap();

        assert_eq!(
            vec![("C:/Program Files/Epic Games".to_string(), Store::Epic)],
            detect_epic_roots_in(tmp.path()),
        );
    }

    #[test]
    fn toggled_registry_fully_enabled_and_backslash_key_toggle() {
        assert!(
            !ToggledRegistryEntry::Complex {
                key: Some(false),
                values: btree_map! { s("v1"): true },
            }
            .fully_enabled()
        );
        assert!(
            ToggledRegistryEntry::Complex {
                key: Some(true),
                values: btree_map! { s("v1"): true },
            }
            .fully_enabled()
        );

        let mut toggled = ToggledRegistry::new(btree_map! {
            s("game"): btree_map! {
                RegistryItem::new(r"HKEY_CURRENT_USER\Software\Foo".to_string()): ToggledRegistryEntry::Key(false),
            }
        });
        let forward = RegistryItem::new("HKEY_CURRENT_USER/Software/Foo".to_string());
        assert!(toggled.is_ignored("game", &forward, None));

        // Toggling a value updates the existing backslash key instead of creating a duplicate entry.
        toggled.toggle("game", &forward, Some("v1"));
        assert_eq!(1, toggled.0["game"].len());
        assert!(!toggled.is_ignored("game", &forward, Some("v1")));
        assert!(toggled.is_ignored("game", &forward, Some("v2")));

        // Toggling the key back on removes the entry completely.
        toggled.toggle("game", &forward, None);
        assert!(!toggled.is_ignored("game", &forward, None));
        assert!(toggled.0.is_empty());
    }

    #[test]
    fn detect_uplay_roots_includes_launcher_and_filtered_game_parents() {
        let excluded = ["C:/Program Files (x86)", "C:/Program Files", "C:/Users/Alice"];
        let launcher_dirs: Vec<String> = [
            r"D:\Ubisoft\Ubisoft Game Launcher\",
            r"C:\Program Files (x86)",
            r"D:\",
            r"d:\ubisoft\ubisoft game launcher",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let game_paths: Vec<String> = [
            r"E:\Games\Ubisoft\AC Odyssey\",
            r"e:\games\ubisoft\Far Cry 6",
            r"D:\Ubisoft\Ubisoft Game Launcher\SubGame",
            r"D:\DirectOnDrive",
            r"C:\Program Files (x86)\DirectGame",
            r"Relative\Game",
        ]
        .into_iter()
        .map(String::from)
        .collect();

        assert_eq!(
            vec![
                ("D:/Ubisoft/Ubisoft Game Launcher".to_string(), Store::Uplay),
                ("E:/Games/Ubisoft".to_string(), Store::Uplay),
            ],
            detect_uplay_roots(&launcher_dirs, &game_paths, &excluded),
        );
    }

    #[test]
    fn detect_ea_app_roots_parses_user_inis_and_skips_unrelated_and_invalid() {
        let tmp = tempfile::tempdir().unwrap();
        let excluded = ["C:/Program Files (x86)", "C:/Program Files", "C:/Users/Alice"];

        std::fs::write(tmp.path().join("other.ini"), "user.downloadinplacedir=D:\\Ignored\\\n").unwrap();
        std::fs::write(
            tmp.path().join("user_111.ini"),
            "# comment\nuser.other=1\nuser.downloadinplacedir=D:\\Games\\EA Games\\\n",
        )
        .unwrap();
        std::fs::write(
            tmp.path().join("user_222.ini"),
            "USER.DOWNLOADINPLACEDIR = d:/games/ea games\nuser.downloadinplacedir=E:\\EA Library\n",
        )
        .unwrap();
        std::fs::write(
            tmp.path().join("user_333.ini"),
            "user.downloadinplacedir=D:\\\nuser.downloadinplacedir=C:\\Users\\Alice\n",
        )
        .unwrap();

        assert_eq!(
            vec![
                ("D:/Games/EA Games".to_string(), Store::Ea),
                ("E:/EA Library".to_string(), Store::Ea),
            ],
            detect_ea_app_roots_in(tmp.path(), &excluded),
        );

        let install_paths: Vec<String> = [
            r"F:\EA Custom\Game 1\",
            r"f:\ea custom\Game 2",
            r"D:\DirectGame",
            r"C:\Program Files\DirectGame",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        assert_eq!(
            vec![("F:/EA Custom".to_string(), Store::Ea)],
            detect_parent_roots_from_install_paths(&install_paths, Store::Ea, &excluded),
        );
    }

    #[test]
    fn detect_origin_root_parses_local_xml_in_any_attribute_order() {
        let tmp = tempfile::tempdir().unwrap();
        let xml_path = tmp.path().join("local.xml");
        let excluded = ["C:/Program Files (x86)", "C:/Program Files", "C:/Users/Alice"];

        // Missing file.
        assert_eq!(None, detect_origin_root_in(&xml_path, &excluded));

        // `value` before `key` with XML entity escaping.
        std::fs::write(
            &xml_path,
            r#"<Settings><Setting value="D:\Games\Origin &amp; EA\" key="DownloadInPlaceDir" type="10"/></Settings>"#,
        )
        .unwrap();
        assert_eq!(
            Some(("D:/Games/Origin & EA".to_string(), Store::Origin)),
            detect_origin_root_in(&xml_path, &excluded),
        );

        // `key` before `value` with single quotes.
        std::fs::write(
            &xml_path,
            r#"<Settings><Setting key='DownloadInPlaceDir' value='E:\Origin Games'/></Settings>"#,
        )
        .unwrap();
        assert_eq!(
            Some(("E:/Origin Games".to_string(), Store::Origin)),
            detect_origin_root_in(&xml_path, &excluded),
        );

        // Invalid / unrelated XML entries.
        for content in [
            r#"<Settings><Setting key="DownloadInPlaceDir" value="D:\"/></Settings>"#,
            r#"<Settings><Setting key="DownloadInPlaceDir" value="C:\Program Files"/></Settings>"#,
            r#"<Settings><Setting key="OtherSetting" value="E:\Ignored"/></Settings>"#,
        ] {
            std::fs::write(&xml_path, content).unwrap();
            assert_eq!(
                None,
                detect_origin_root_in(&xml_path, &excluded),
                "expected None for {content}"
            );
        }
    }

    #[test]
    fn parse_gaming_root_bytes_validates_magic_utf16le_and_relative_paths() {
        let excluded = ["C:/Program Files (x86)", "C:/Program Files", "C:/Users/Alice"];
        let encode = |magic: &[u8; 4], path: &str| -> Vec<u8> {
            let mut bytes = Vec::new();
            bytes.extend_from_slice(magic);
            bytes.extend_from_slice(&1u32.to_le_bytes());
            for unit in path.encode_utf16() {
                bytes.extend_from_slice(&unit.to_le_bytes());
            }
            bytes.extend_from_slice(&0u16.to_le_bytes());
            bytes
        };

        assert_eq!(
            Some(("D:/XboxGames".to_string(), Store::Microsoft)),
            parse_gaming_root_bytes('d', &encode(b"RGBX", "XboxGames"), &excluded),
        );
        assert_eq!(
            Some(("E:/Games/XboxGames".to_string(), Store::Microsoft)),
            parse_gaming_root_bytes('E', &encode(b"RGBX", r"Games\XboxGames\"), &excluded),
        );

        assert_eq!(
            None,
            parse_gaming_root_bytes('D', &encode(b"NOPE", "XboxGames"), &excluded)
        );
        assert_eq!(None, parse_gaming_root_bytes('D', b"RGBX\x01\x00\x00\x00", &excluded));
        assert_eq!(None, parse_gaming_root_bytes('D', &encode(b"RGBX", ""), &excluded));
        assert_eq!(
            None,
            parse_gaming_root_bytes('D', &encode(b"RGBX", r"..\Other"), &excluded)
        );
        assert_eq!(
            None,
            parse_gaming_root_bytes('D', &encode(b"RGBX", r"C:\XboxGames"), &excluded)
        );
        assert_eq!(
            None,
            parse_gaming_root_bytes('1', &encode(b"RGBX", "XboxGames"), &excluded)
        );
        assert_eq!(
            None,
            parse_gaming_root_bytes('C', &encode(b"RGBX", "Program Files"), &excluded)
        );
    }
}
