use std::{
    num::{NonZeroU8, NonZeroU64},
    path::PathBuf,
};

use crate::{
    cloud::WebDavProvider,
    prelude::StrictPath,
    resource::config::{BackupFormat, Sort, SortKey, ZipCompression},
};

use clap::{ArgGroup, Args, ValueEnum};

macro_rules! possible_values {
    ($t: ty, $options: ident) => {{
        use clap::builder::{PossibleValuesParser, TypedValueParser};
        PossibleValuesParser::new(<$t>::$options).map(|s| s.parse::<$t>().unwrap())
    }};
}

fn parse_machine(label: &str) -> Result<String, String> {
    if crate::resource::config::valid_machine_label(label) {
        Ok(label.to_ascii_lowercase())
    } else {
        Err("Use 1-64 letters (ASCII), digits, underscores or hyphens".into())
    }
}

fn parse_strict_path(path: &str) -> Result<StrictPath, std::io::Error> {
    let cwd = StrictPath::cwd()?;
    Ok(StrictPath::relative(path.to_owned(), Some(cwd.raw())))
}

fn parse_existing_strict_path(path: &str) -> Result<StrictPath, std::io::Error> {
    let cwd = StrictPath::cwd()?;
    let sp = StrictPath::relative(path.to_owned(), Some(cwd.raw()));
    sp.metadata()?;
    Ok(sp)
}

fn styles() -> clap::builder::styling::Styles {
    use clap::builder::styling::{AnsiColor, Effects, Styles};

    Styles::styled()
        .header(AnsiColor::Yellow.on_default() | Effects::BOLD)
        .usage(AnsiColor::Yellow.on_default() | Effects::BOLD)
        .literal(AnsiColor::Green.on_default() | Effects::BOLD)
        .placeholder(AnsiColor::Green.on_default())
}

#[derive(clap::Subcommand, Clone, Debug, PartialEq, Eq)]
pub enum CompletionShell {
    #[clap(about = "Completions for Bash")]
    Bash,
    #[clap(about = "Completions for Fish")]
    Fish,
    #[clap(about = "Completions for Zsh")]
    Zsh,
    #[clap(name = "powershell", about = "Completions for PowerShell")]
    PowerShell,
    #[clap(about = "Completions for Elvish")]
    Elvish,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum CliSort {
    #[default]
    Name,
    NameReversed,
    Size,
    SizeReversed,
    Status,
    StatusReversed,
}

impl CliSort {
    pub const ALL: &'static [&'static str] = &["name", "name-rev", "size", "size-rev", "status", "status-rev"];
}

impl std::str::FromStr for CliSort {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "name" => Ok(Self::Name),
            "name-rev" => Ok(Self::NameReversed),
            "size" => Ok(Self::Size),
            "size-rev" => Ok(Self::SizeReversed),
            "status" => Ok(Self::Status),
            "status-rev" => Ok(Self::StatusReversed),
            _ => Err(format!("invalid sort key: {s}")),
        }
    }
}

impl From<CliSort> for Sort {
    fn from(source: CliSort) -> Self {
        match source {
            CliSort::Name => Self {
                key: SortKey::Name,
                reversed: false,
            },
            CliSort::NameReversed => Self {
                key: SortKey::Name,
                reversed: true,
            },
            CliSort::Size => Self {
                key: SortKey::Size,
                reversed: false,
            },
            CliSort::SizeReversed => Self {
                key: SortKey::Size,
                reversed: true,
            },
            CliSort::Status => Self {
                key: SortKey::Status,
                reversed: false,
            },
            CliSort::StatusReversed => Self {
                key: SortKey::Status,
                reversed: true,
            },
        }
    }
}

/// Supported launchers for wrap --infer command
#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord, ValueEnum)]
pub enum Launcher {
    Heroic,
    Lutris,
    Steam,
}

/// Serialization format
#[derive(Debug, Default, Copy, Clone, PartialEq, Eq, PartialOrd, Ord, ValueEnum)]
pub enum SerializationFormat {
    #[default]
    Json,
    Yaml,
}

#[derive(clap::Subcommand, Clone, Debug, PartialEq, Eq)]
pub enum Subcommand {
    /// Back up data
    ///
    /// This command automatically updates the manifest if necessary.
    Backup {
        /// List out what would be included, but don't actually perform the operation.
        #[clap(long)]
        preview: bool,

        /// Directory in which to store the backup.
        /// It will be created if it does not already exist.
        /// When not specified, this defers to the config file.
        #[clap(long, value_parser = parse_strict_path)]
        path: Option<StrictPath>,
        /// Back up config-only files to config/machine-NAME and other data to saves
        /// under a dedicated --path. Cloud sync applies to saves only.
        #[clap(long, value_name="NAME", requires="path", value_parser=parse_machine, conflicts_with="api")]
        split_config: Option<String>,

        /// Don't ask for confirmation.
        #[clap(long)]
        force: bool,

        /// Even if the `--force` option has been specified,
        /// ask how to resolve any cloud conflict
        /// rather than ignoring it and continuing silently.
        #[clap(long)]
        no_force_cloud_conflict: bool,

        /// Extra Wine/Proton prefix to check for saves. This should be a folder
        /// with an immediate child folder named "drive_c" (or another letter).
        #[clap(long, value_parser = parse_strict_path)]
        wine_prefix: Option<StrictPath>,

        /// Print information to stdout in machine-readable JSON.
        /// This replaces the default, human-readable output.
        #[clap(long)]
        api: bool,

        /// Use GUI dialogs for prompts and some information.
        #[clap(long)]
        gui: bool,

        /// Sort the game list by different criteria.
        /// When not specified, this defers to the config file.
        #[clap(long, value_parser = possible_values!(CliSort, ALL))]
        sort: Option<CliSort>,

        /// Format in which to store new backups.
        /// When not specified, this defers to the config file.
        #[clap(long, value_parser = possible_values!(BackupFormat, ALL_NAMES))]
        format: Option<BackupFormat>,

        /// Compression method to use for new zip backups.
        /// When not specified, this defers to the config file.
        #[clap(long, value_parser = possible_values!(ZipCompression, ALL_NAMES))]
        compression: Option<ZipCompression>,

        /// Compression level to use for new zip backups.
        /// When not specified, this defers to the config file.
        /// Valid ranges: 1 to 9 for deflate/bzip2, -7 to 22 for zstd.
        #[clap(long, allow_hyphen_values(true))]
        compression_level: Option<i32>,

        /// Maximum number of full backups to retain per game.
        /// Must be between 1 and 255 (inclusive).
        /// When not specified, this defers to the config file.
        #[clap(long)]
        full_limit: Option<NonZeroU8>,

        /// Maximum number of differential backups to retain per full backup.
        /// Must be between 0 and 255 (inclusive).
        /// When not specified, this defers to the config file.
        #[clap(long)]
        differential_limit: Option<u8>,

        /// Upload any changes to the cloud when the backup is complete.
        /// If the local and cloud backups are not in sync to begin with,
        /// then nothing will be uploaded.
        /// This has no effect on previews.
        /// When not specified, this defers to the config file.
        #[clap(long)]
        cloud_sync: bool,

        /// Don't perform any cloud checks or synchronization.
        /// When not specified, this defers to the config file.
        #[clap(long, conflicts_with("cloud_sync"))]
        no_cloud_sync: bool,

        /// Include the serialized registry content in the output.
        /// Only includes the native Windows registry, not Wine.
        #[clap(long)]
        dump_registry: bool,

        /// By default, disabled games are skipped unless you name them explicitly.
        /// You can use this option to include all disabled games.
        #[clap(long)]
        include_disabled: bool,

        /// Ask what to do when a game's backup is newer than the live data.
        /// Currently, this only considers file-based saves, not the Windows registry.
        /// This option ignores `--force`.
        ///
        /// You might want to use this if you force a backup on game exit,
        /// but you sometimes restore an older save temporarily to check something,
        /// and you don't want to accidentally back up that old save again.
        /// (If the save file gets updated during play, it will be considered newer.)
        #[clap(long)]
        ask_downgrade: bool,

        /// Only back up these specific games.
        /// Alternatively supports stdin (one value per line).
        #[clap()]
        games: Vec<String>,
    },
    /// Restore data
    Restore {
        /// List out what would be included, but don't actually perform the operation.
        #[clap(long)]
        preview: bool,

        /// Directory containing a Ludusavi backup.
        /// When not specified, this defers to the config file.
        #[clap(long, value_parser = parse_existing_strict_path)]
        path: Option<StrictPath>,

        /// Don't ask for confirmation.
        #[clap(long)]
        force: bool,

        /// Even if the `--force` option has been specified,
        /// ask how to resolve any cloud conflict
        /// rather than ignoring it and continuing silently.
        #[clap(long)]
        no_force_cloud_conflict: bool,

        /// Print information to stdout in machine-readable JSON.
        /// This replaces the default, human-readable output.
        #[clap(long)]
        api: bool,

        /// Use GUI dialogs for prompts and some information.
        #[clap(long)]
        gui: bool,

        /// Sort the game list by different criteria.
        /// When not specified, this defers to Ludusavi's config file.
        #[clap(long, value_parser = possible_values!(CliSort, ALL))]
        sort: Option<CliSort>,

        /// Restore a specific backup, using an ID returned by the `backups` command.
        /// This is only valid when restoring a single game.
        #[clap(long)]
        backup: Option<String>,

        /// Warn if the local and cloud backups are out of sync.
        /// The restore will still proceed regardless.
        /// This has no effect on previews.
        /// When not specified, this defers to the config file.
        #[clap(long)]
        cloud_sync: bool,

        /// Don't perform any cloud checks or synchronization.
        /// When not specified, this defers to the config file.
        #[clap(long, conflicts_with("cloud_sync"))]
        no_cloud_sync: bool,

        /// Include the serialized registry content in the output.
        /// Only includes the native Windows registry, not Wine.
        #[clap(long)]
        dump_registry: bool,

        /// By default, disabled games are skipped unless you name them explicitly.
        /// You can use this option to include all disabled games.
        #[clap(long)]
        include_disabled: bool,

        /// Ask what to do when a game's backup is older than the live data.
        /// Currently, this only considers file-based saves, not the Windows registry.
        /// This option ignores `--force`.
        ///
        /// You might want to use this if you force a restore on game launch,
        /// but you don't always back up on game exit,
        /// so you might end up restoring an outdated backup by accident.
        #[clap(long)]
        ask_downgrade: bool,

        /// Only restore these specific games.
        /// Alternatively supports stdin (one value per line).
        #[clap()]
        games: Vec<String>,
    },
    /// Generate shell completion scripts
    Complete {
        #[clap(subcommand)]
        shell: CompletionShell,
    },
    /// Show backups
    Backups {
        #[clap(subcommand)]
        sub: Option<BackupsSubcommand>,

        /// Directory in which to find backups.
        /// When unset, this defaults to the restore path from the config file.
        #[clap(long, value_parser = parse_strict_path)]
        path: Option<StrictPath>,

        /// Print information to stdout in machine-readable JSON.
        /// This replaces the default, human-readable output.
        #[clap(long)]
        api: bool,

        /// Only report these specific games.
        /// Alternatively supports stdin (one value per line).
        #[clap()]
        games: Vec<String>,
    },
    /// Validate the latest backup for each game
    Validate {
        /// Directory in which to find backups.
        /// When unset, this defaults to the restore path from the config file.
        #[clap(long, value_parser = parse_strict_path)]
        path: Option<StrictPath>,

        /// Print information to stdout in machine-readable JSON.
        /// This replaces the default, human-readable output.
        #[clap(long)]
        api: bool,

        /// Only validate these specific games.
        /// Alternatively supports stdin (one value per line).
        #[clap()]
        games: Vec<String>,
    },
    /// Find game titles
    ///
    /// Precedence: Steam ID -> GOG ID -> Lutris ID -> exact names -> normalized names.
    /// Once a match is found for one of these options,
    /// Ludusavi will stop looking and return that match,
    /// unless you set `--multiple`, in which case,
    /// the results will be sorted by how well they match.
    ///
    /// If there are no matches, Ludusavi will exit with an error.
    /// Depending on the options chosen, there may be multiple matches, but the default is a single match.
    ///
    /// Aliases will be resolved to the target title.
    ///
    /// This command automatically updates the manifest if necessary.
    Find {
        /// Print information to stdout in machine-readable JSON.
        /// This replaces the default, human-readable output.
        #[clap(long)]
        api: bool,

        /// Keep looking for all potential matches,
        /// instead of stopping at the first match.
        #[clap(long)]
        multiple: bool,

        /// Directory in which to find backups.
        /// When unset, this defaults to the restore path from the config file.
        #[clap(long, value_parser = parse_strict_path)]
        path: Option<StrictPath>,

        /// Ensure the game is recognized in a backup context.
        #[clap(long)]
        backup: bool,

        /// Ensure the game is recognized in a restore context.
        #[clap(long)]
        restore: bool,

        /// Look up game by a Steam ID.
        #[clap(long)]
        steam_id: Option<u32>,

        /// Look up game by a GOG ID.
        #[clap(long)]
        gog_id: Option<u64>,

        /// Look up game by a Lutris slug.
        #[clap(long)]
        lutris_id: Option<String>,

        /// Look up game by an approximation of the title.
        /// Ignores capitalization, "edition" suffixes, year suffixes, and some special symbols.
        /// This may find multiple games for a single input.
        #[clap(long)]
        normalized: bool,

        /// Look up games with fuzzy matching.
        /// This may find multiple games for a single input.
        #[clap(long)]
        fuzzy: bool,

        /// Select games that are disabled.
        #[clap(long)]
        disabled: bool,

        /// Select games that have some saves disabled.
        #[clap(long)]
        partial: bool,

        /// Look up game by an exact title.
        /// With multiple values, they will be checked in the order given.
        /// Alternatively supports stdin (one value per line).
        #[clap()]
        names: Vec<String>,
    },
    /// Options for Ludusavi's data set.
    Manifest {
        #[clap(subcommand)]
        sub: ManifestSubcommand,
    },
    /// Options for Ludusavi's configuration.
    Config {
        #[clap(subcommand)]
        sub: ConfigSubcommand,
    },
    /// Cloud sync.
    Cloud {
        #[clap(subcommand)]
        sub: CloudSubcommand,
    },
    /// Wrap restore/backup around game execution
    Wrap {
        #[clap(flatten)]
        name_source: WrapSubcommand,

        /// Don't ask for any confirmation.
        #[clap(long)]
        force: bool,

        /// Don't ask for confirmation when backing up.
        #[clap(long)]
        force_backup: bool,

        /// Don't ask for confirmation when restoring.
        #[clap(long)]
        force_restore: bool,

        /// Don't back up after closing the game.
        #[clap(long)]
        no_backup: bool,

        /// Don't restore before launching the game.
        #[clap(long)]
        no_restore: bool,

        /// Even if another `--force` option has been specified,
        /// ask how to resolve any cloud conflict
        /// rather than ignoring it and continuing silently.
        #[clap(long)]
        no_force_cloud_conflict: bool,

        /// Show a GUI notification during restore/backup
        #[clap(long)]
        gui: bool,

        /// Directory in which to find/store backups.
        /// It will be created if it does not already exist.
        /// When not specified, this defers to the config file.
        #[clap(long, value_parser = parse_strict_path)]
        path: Option<StrictPath>,

        /// Format in which to store new backups.
        /// When not specified, this defers to the config file.
        #[clap(long, value_parser = possible_values!(BackupFormat, ALL_NAMES))]
        format: Option<BackupFormat>,

        /// Compression method to use for new zip backups.
        /// When not specified, this defers to the config file.
        #[clap(long, value_parser = possible_values!(ZipCompression, ALL_NAMES))]
        compression: Option<ZipCompression>,

        /// Compression level to use for new zip backups.
        /// When not specified, this defers to the config file.
        /// Valid ranges: 1 to 9 for deflate/bzip2, -7 to 22 for zstd.
        #[clap(long, allow_hyphen_values(true))]
        compression_level: Option<i32>,

        /// Maximum number of full backups to retain per game.
        /// Must be between 1 and 255 (inclusive).
        /// When not specified, this defers to the config file.
        #[clap(long)]
        full_limit: Option<NonZeroU8>,

        /// Maximum number of differential backups to retain per full backup.
        /// Must be between 0 and 255 (inclusive).
        /// When not specified, this defers to the config file.
        #[clap(long)]
        differential_limit: Option<u8>,

        /// Upload any changes to the cloud when the backup is complete.
        /// If the local and cloud backups are not in sync to begin with,
        /// then nothing will be uploaded.
        /// When not specified, this defers to the config file.
        #[clap(long)]
        cloud_sync: bool,

        /// Don't perform any cloud checks or synchronization.
        /// When not specified, this defers to the config file.
        #[clap(long, conflicts_with("cloud_sync"))]
        no_cloud_sync: bool,

        /// When restoring, ask what to do when a game's backup is older than the live data.
        /// When backing up, ask what to do when a game's backup is newer than the live data.
        /// Currently, this only considers file-based saves, not the Windows registry.
        /// This option ignores `--force`.
        #[clap(long)]
        ask_downgrade: bool,

        /// Commands to launch the game.
        /// Use `--` first to separate these from the `wrap` options;
        /// e.g., `ludusavi wrap --name foo -- foo.exe --windowed`.
        #[clap(required = true)]
        commands: Vec<String>,
    },
    /// Watch for running games and automatically back them up when they exit.
    ///
    /// This command automatically updates the manifest if necessary.
    Watch {
        /// List out what would be backed up, without actually performing backups.
        #[clap(long)]
        preview: bool,

        /// Directory in which to store backups.
        /// When not specified, this defers to the config file.
        #[clap(long, value_parser = parse_strict_path)]
        path: Option<StrictPath>,
        /// Back up config-only files to config/machine-NAME and other data to saves
        /// under a dedicated --path. Cloud sync applies to saves only.
        #[clap(long, value_name="NAME", requires="path", value_parser=parse_machine)]
        split_config: Option<String>,

        /// Format in which to store new backups.
        /// When not specified, this defers to the config file.
        #[clap(long, value_parser = possible_values!(BackupFormat, ALL_NAMES))]
        format: Option<BackupFormat>,

        /// Compression method to use for new zip backups.
        /// When not specified, this defers to the config file.
        #[clap(long, value_parser = possible_values!(ZipCompression, ALL_NAMES))]
        compression: Option<ZipCompression>,

        /// Compression level to use for new zip backups.
        /// When not specified, this defers to the config file.
        /// Valid ranges: 1 to 9 for deflate/bzip2, -7 to 22 for zstd.
        #[clap(long, allow_hyphen_values(true))]
        compression_level: Option<i32>,

        /// Maximum number of full backups to retain per game.
        /// Must be between 1 and 255 (inclusive).
        /// When not specified, this defers to the config file.
        #[clap(long)]
        full_limit: Option<NonZeroU8>,

        /// Maximum number of differential backups to retain per full backup.
        /// Must be between 0 and 255 (inclusive).
        /// When not specified, this defers to the config file.
        #[clap(long)]
        differential_limit: Option<u8>,

        /// Upload any changes to the cloud when a backup is complete.
        /// If the local and cloud backups are not in sync to begin with,
        /// then nothing will be uploaded.
        /// This has no effect on previews.
        /// When not specified, this defers to the config file.
        #[clap(long)]
        cloud_sync: bool,

        /// Don't perform any cloud checks or synchronization.
        /// When not specified, this defers to the config file.
        #[clap(long, conflicts_with("cloud_sync"))]
        no_cloud_sync: bool,

        /// By default, disabled games are skipped unless you name them explicitly.
        /// You can use this option to include all disabled games.
        #[clap(long)]
        include_disabled: bool,

        /// How often to check for running games, in seconds.
        /// When not specified, this defers to the config file.
        #[clap(long)]
        poll_interval: Option<NonZeroU64>,

        /// How long to wait after a game exits before backing it up, in seconds.
        /// When not specified, this defers to the config file.
        #[clap(long)]
        exit_delay: Option<u64>,

        /// Show desktop notifications when automatic backups finish.
        /// This has no effect on previews.
        /// When not specified, this defers to the config file.
        #[clap(long)]
        notifications: bool,

        /// Don't show desktop notifications when automatic backups finish.
        /// When not specified, this defers to the config file.
        #[clap(long, conflicts_with("notifications"))]
        no_notifications: bool,

        /// Only watch these specific games.
        /// Alternatively supports stdin (one value per line).
        #[clap()]
        games: Vec<String>,
    },
    /// Execute bulk requests using JSON input.
    ///
    /// If there is a problem with the entire input
    /// (e.g., malformed JSON or an invalid top-level setting),
    /// then this will return a non-zero exit code.
    /// However, if the problem occurs while processing an individual request,
    /// then the exit code will be zero,
    /// and the request's associated response will indicate its error.
    ///
    /// Some top-level errors, like an invalid CLI invocation,
    /// may result in a non-JSON output.
    /// However, exit code zero will always use JSON output.
    ///
    /// Use the `schema` command to see the input and output format.
    Api {
        /// JSON data - may also be passed via stdin
        #[clap()]
        input: Option<String>,
    },
    /// Display schemas that Ludusavi uses
    Schema {
        #[clap(long, value_enum, value_name = "FORMAT")]
        format: Option<SerializationFormat>,

        #[clap(subcommand)]
        kind: SchemaSubcommand,
    },
    /// Open the GUI.
    Gui {
        /// Open the custom game screen,
        /// then either create a new entry with this name
        /// or scroll to an existing entry.
        #[clap(long)]
        custom_game: Option<String>,

        /// Start in the system tray without opening the window.
        /// Falls back to opening the window if the system tray is unavailable.
        #[clap(long)]
        tray: bool,
    },
}

impl Subcommand {
    pub fn force(&self) -> bool {
        match self {
            Self::Backup { force, .. } => *force,
            Self::Restore { force, .. } => *force,
            Self::Validate { .. } => false,
            Self::Complete { .. } => false,
            Self::Backups { .. } => false,
            Self::Find { .. } => false,
            Self::Manifest { .. } => false,
            Self::Config { .. } => false,
            Self::Cloud { sub } => sub.force(),
            Self::Wrap { force, .. } => *force,
            Self::Watch { .. } => true,
            Self::Api { .. } => false,
            Self::Schema { .. } => false,
            Self::Gui { .. } => false,
        }
    }

    pub fn gui(&self) -> bool {
        match self {
            Self::Backup { gui, .. } => *gui,
            Self::Restore { gui, .. } => *gui,
            Self::Validate { .. } => false,
            Self::Complete { .. } => false,
            Self::Backups { .. } => false,
            Self::Find { .. } => false,
            Self::Manifest { .. } => false,
            Self::Config { .. } => false,
            Self::Cloud { sub } => sub.gui(),
            Self::Wrap { gui, .. } => *gui,
            Self::Watch { .. } => false,
            Self::Api { .. } => false,
            Self::Schema { .. } => false,
            Self::Gui { .. } => true,
        }
    }
}

#[derive(clap::Subcommand, Clone, Debug, PartialEq, Eq)]
pub enum BackupsSubcommand {
    /// Edit a backup.
    ///
    /// These changes are not automatically synced with the cloud,
    /// so you may want to use `cloud upload` afterward.
    Edit {
        /// Directory in which to find backups.
        /// When unset, this defaults to the restore path from the config file.
        #[clap(long, value_parser = parse_strict_path)]
        path: Option<StrictPath>,

        /// Edit a specific backup, using an ID returned by the `backups` command.
        /// When not specified, this defaults to the latest backup.
        #[clap(long)]
        backup: Option<String>,

        #[clap(long, conflicts_with("unlock"))]
        lock: bool,

        #[clap(long, conflicts_with("lock"))]
        unlock: bool,

        #[clap(long)]
        comment: Option<String>,

        /// Which game to edit.
        /// Alternatively supports stdin (one line).
        #[clap()]
        game: Option<String>,
    },
}

#[derive(clap::Subcommand, Clone, Debug, PartialEq, Eq)]
pub enum ManifestSubcommand {
    /// Print the content of the manifest, including any custom entries.
    Show {
        /// Print information to stdout in machine-readable JSON.
        #[clap(long)]
        api: bool,
    },
    /// Check for any manifest updates and download if available.
    /// By default, does nothing if the most recent check was within the last 24 hours.
    Update {
        /// Check again even if the most recent check was within the last 24 hours.
        #[clap(long)]
        force: bool,
    },
}

#[derive(clap::Subcommand, Clone, Debug, PartialEq, Eq)]
pub enum ConfigSubcommand {
    /// Print the path to the config file.
    Path,
    /// Print the active configuration.
    Show {
        /// Print information to stdout in machine-readable JSON.
        #[clap(long)]
        api: bool,

        /// Print the default configuration.
        #[clap(long)]
        default: bool,
    },
}

#[derive(clap::Subcommand, Clone, Debug, PartialEq, Eq)]
pub enum CloudSubcommand {
    /// Configure the cloud system to use.
    Set {
        #[clap(subcommand)]
        sub: CloudSetSubcommand,
    },
    /// Upload your local backups to the cloud, overwriting any existing cloud backups.
    Upload {
        /// Local folder path for backups.
        /// When not specified, this defers to the backup path from the config file.
        #[clap(long, value_parser = parse_strict_path)]
        local: Option<StrictPath>,

        /// Cloud folder path for backups.
        /// When not specified, this defers to the config file.
        #[clap(long)]
        cloud: Option<String>,

        /// Don't ask for confirmation.
        #[clap(long)]
        force: bool,

        /// Check what would change, but don't actually apply the changes.
        #[clap(long)]
        preview: bool,

        /// Print information to stdout in machine-readable JSON.
        /// This replaces the default, human-readable output.
        #[clap(long)]
        api: bool,

        /// Use GUI dialogs for prompts and some information.
        #[clap(long)]
        gui: bool,

        /// Only sync these specific games.
        /// Alternatively supports stdin (one value per line).
        #[clap()]
        games: Vec<String>,
    },
    /// Download your cloud backups, overwriting any existing local backups.
    Download {
        /// Local folder path for backups.
        /// When not specified, this defers to the backup path from the config file.
        #[clap(long, value_parser = parse_strict_path)]
        local: Option<StrictPath>,

        /// Cloud folder path for backups.
        /// When not specified, this defers to the config file.
        #[clap(long)]
        cloud: Option<String>,

        /// Don't ask for confirmation.
        #[clap(long)]
        force: bool,

        /// Check what would change, but don't actually apply the changes.
        #[clap(long)]
        preview: bool,

        /// Print information to stdout in machine-readable JSON.
        /// This replaces the default, human-readable output.
        #[clap(long)]
        api: bool,

        /// Use GUI dialogs for prompts and some information.
        #[clap(long)]
        gui: bool,

        /// Only sync these specific games.
        /// Alternatively supports stdin (one value per line).
        #[clap()]
        games: Vec<String>,
    },
}

impl CloudSubcommand {
    pub fn force(&self) -> bool {
        match self {
            Self::Set { .. } => false,
            Self::Upload { force, .. } => *force,
            Self::Download { force, .. } => *force,
        }
    }

    pub fn gui(&self) -> bool {
        match self {
            Self::Set { .. } => false,
            Self::Upload { gui, .. } => *gui,
            Self::Download { gui, .. } => *gui,
        }
    }
}

#[derive(clap::Subcommand, Clone, Debug, PartialEq, Eq)]
pub enum CloudSetSubcommand {
    /// Disable cloud backups.
    None,
    /// Use a pre-existing Rclone remote.
    Custom {
        #[clap(long)]
        id: String,
    },
    /// Use Box.
    Box,
    /// Use Dropbox.
    Dropbox,
    /// Use Google Drive.
    #[clap(name = "google-drive")]
    GoogleDrive,
    /// Use OneDrive.
    #[clap(name = "onedrive")]
    OneDrive,
    /// Use an FTP server.
    Ftp {
        /// Host URL.
        #[clap(long)]
        host: String,
        /// Port number.
        #[clap(long, default_value_t = 21)]
        port: i32,
        /// Username for authentication.
        #[clap(long)]
        username: String,
        /// Password for authentication.
        #[clap(long, default_value = "")]
        password: String,
    },
    /// Use an SMB server.
    Smb {
        /// Host URL.
        #[clap(long)]
        host: String,
        /// Port number.
        #[clap(long, default_value_t = 445)]
        port: i32,
        /// Username for authentication.
        #[clap(long)]
        username: String,
        /// Password for authentication.
        #[clap(long, default_value = "")]
        password: String,
    },
    /// Use a WebDAV server.
    #[clap(name = "webdav")]
    WebDav {
        /// URL.
        #[clap(long)]
        url: String,
        /// Username for authentication.
        #[clap(long)]
        username: String,
        /// Password for authentication.
        #[clap(long, default_value = "")]
        password: String,
        /// Service provider.
        #[clap(long, default_value = WebDavProvider::OTHER, value_parser = possible_values!(WebDavProvider, ALL_CLI))]
        provider: WebDavProvider,
    },
}

#[derive(Args, Clone, Debug, PartialEq, Eq)]
#[clap(group(ArgGroup::new("name_source_group")
             .required(true)
             .multiple(false)
             .args(&["infer", "name"])))]
pub struct WrapSubcommand {
    /// Infer game name from commands based on launcher type
    #[clap(long, value_enum, value_name = "LAUNCHER")]
    pub infer: Option<Launcher>,

    /// Directly set game name as known to Ludusavi
    #[clap(long)]
    pub name: Option<String>,
}

#[derive(clap::Subcommand, Clone, Debug, PartialEq, Eq)]
pub enum SchemaSubcommand {
    #[clap(about = "Schema for `api` command input")]
    ApiInput,
    #[clap(about = "Schema for `api` command output")]
    ApiOutput,
    #[clap(about = "Schema for config.yaml")]
    Config,
    #[clap(
        about = "Schema for general command output in --api mode (`backup`, `restore`, `validate`, `backups`, `find`, `cloud upload`, `cloud download`)"
    )]
    GeneralOutput,
}

/// Back up and restore PC game saves
#[derive(clap::Parser, Clone, Debug, PartialEq, Eq)]
#[clap(name = "ludusavi", version, max_term_width = 100, next_line_help = true, styles = styles())]
pub struct Cli {
    /// Use configuration found in a specific directory.
    /// It will be created if it does not exist.
    #[clap(long, value_name = "DIRECTORY")]
    pub config: Option<PathBuf>,

    /// Disable automatic/implicit manifest update checks.
    #[clap(long)]
    pub no_manifest_update: bool,

    /// Ignore any errors during automatic/implicit manifest update checks.
    #[clap(long)]
    pub try_manifest_update: bool,

    /// Use max log level and open log folder after running.
    /// This will create a separate `ludusavi_debug.log` file,
    /// without any rotation or maximum size.
    /// Be mindful that the file size may increase rapidly during a full scan.
    #[clap(long)]
    pub debug: bool,

    /// Disable interactive prompts and fail if one would be needed.
    #[clap(long)]
    pub no_interactive: bool,

    #[clap(subcommand)]
    pub sub: Option<Subcommand>,
}

#[cfg(test)]
mod tests {
    use clap::{CommandFactory, Parser};
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::testing::{repo_raw, s};

    fn default_cli(sub: Option<Subcommand>) -> Cli {
        Cli {
            config: None,
            no_manifest_update: false,
            try_manifest_update: false,
            debug: false,
            no_interactive: false,
            sub,
        }
    }

    fn check_args(args: &[&str], expected: Cli) {
        assert_eq!(expected, Cli::parse_from(args));
    }

    fn check_args_err(args: &[&str], error: clap::error::ErrorKind) {
        let result = Cli::try_parse_from(args);
        assert!(result.is_err());
        assert_eq!(error, result.unwrap_err().kind());
    }

    #[test]
    fn accepts_cli_without_arguments() {
        check_args(
            &["ludusavi"],
            Cli {
                config: None,
                no_manifest_update: false,
                try_manifest_update: false,
                debug: false,
                no_interactive: false,
                sub: None,
            },
        );
    }

    #[test]
    fn split_config_uses_a_single_safe_folder_component() {
        for command in ["backup", "watch"] {
            let args = ["ludusavi", command, "--path", "out", "--split-config"];
            let parse = |extra: &[&str]| Cli::try_parse_from(args.iter().chain(extra));
            for label in ["../other", "a/b", r"a\b", "C:", ".", "", "a b"] {
                assert!(parse(&[label]).is_err());
            }
            assert!(Cli::try_parse_from(["ludusavi", command, "--split-config", "deck"]).is_err());
            assert!(parse(&["deck", "--cloud-sync"]).is_ok());
            assert!(parse(&["My_Deck-1"]).is_ok());
        }
    }

    #[test]
    fn accepts_cli_backup_with_minimal_arguments() {
        check_args(
            &["ludusavi", "backup"],
            Cli {
                config: None,
                no_manifest_update: false,
                try_manifest_update: false,
                debug: false,
                no_interactive: false,
                sub: Some(Subcommand::Backup {
                    split_config: None,
                    preview: false,
                    path: None,
                    force: false,
                    no_force_cloud_conflict: false,
                    wine_prefix: None,
                    api: false,
                    gui: false,
                    sort: None,
                    format: None,
                    compression: None,
                    compression_level: None,
                    full_limit: None,
                    differential_limit: None,
                    cloud_sync: false,
                    no_cloud_sync: false,
                    dump_registry: false,
                    include_disabled: false,
                    ask_downgrade: false,
                    games: vec![],
                }),
            },
        );
    }

    #[test]
    fn accepts_cli_backup_with_all_arguments() {
        check_args(
            &[
                "ludusavi",
                "backup",
                "--preview",
                "--path",
                "tests/backup",
                "--force",
                "--no-force-cloud-conflict",
                "--wine-prefix",
                "tests/wine-prefix",
                "--api",
                "--gui",
                "--sort",
                "name",
                "--format",
                "zip",
                "--compression",
                "bzip2",
                "--compression-level",
                "5",
                "--full-limit",
                "1",
                "--differential-limit",
                "2",
                "--cloud-sync",
                "--dump-registry",
                "--include-disabled",
                "--ask-downgrade",
                "game1",
                "game2",
            ],
            Cli {
                config: None,
                no_manifest_update: false,
                try_manifest_update: false,
                debug: false,
                no_interactive: false,
                sub: Some(Subcommand::Backup {
                    split_config: None,
                    preview: true,
                    path: Some(StrictPath::relative(s("tests/backup"), Some(repo_raw()))),
                    force: true,
                    no_force_cloud_conflict: true,
                    wine_prefix: Some(StrictPath::relative(s("tests/wine-prefix"), Some(repo_raw()))),
                    api: true,
                    gui: true,
                    sort: Some(CliSort::Name),
                    format: Some(BackupFormat::Zip),
                    compression: Some(ZipCompression::Bzip2),
                    compression_level: Some(5),
                    full_limit: Some(NonZeroU8::MIN),
                    differential_limit: Some(2),
                    cloud_sync: true,
                    no_cloud_sync: false,
                    dump_registry: true,
                    include_disabled: true,
                    ask_downgrade: true,
                    games: vec![s("game1"), s("game2")],
                }),
            },
        );
    }

    #[test]
    fn accepts_cli_backup_with_nonexistent_path() {
        check_args(
            &["ludusavi", "backup", "--path", "tests/fake"],
            Cli {
                config: None,
                no_manifest_update: false,
                try_manifest_update: false,
                debug: false,
                no_interactive: false,
                sub: Some(Subcommand::Backup {
                    split_config: None,
                    preview: false,
                    path: Some(StrictPath::relative(s("tests/fake"), Some(repo_raw()))),
                    force: false,
                    no_force_cloud_conflict: false,
                    wine_prefix: None,
                    api: false,
                    gui: false,
                    sort: None,
                    format: None,
                    compression: None,
                    compression_level: None,
                    full_limit: None,
                    differential_limit: None,
                    cloud_sync: false,
                    no_cloud_sync: false,
                    dump_registry: false,
                    include_disabled: false,
                    ask_downgrade: false,
                    games: vec![],
                }),
            },
        );
    }

    #[test]
    fn accepts_cli_backup_with_sort_variants() {
        let cases = [
            ("name", CliSort::Name),
            ("name-rev", CliSort::NameReversed),
            ("size", CliSort::Size),
            ("size-rev", CliSort::SizeReversed),
        ];

        for (value, sort) in cases {
            check_args(
                &["ludusavi", "backup", "--sort", value],
                Cli {
                    config: None,
                    no_manifest_update: false,
                    try_manifest_update: false,
                    debug: false,
                    no_interactive: false,
                    sub: Some(Subcommand::Backup {
                        split_config: None,
                        preview: false,
                        path: None,
                        force: false,
                        no_force_cloud_conflict: false,
                        wine_prefix: None,
                        api: false,
                        gui: false,
                        sort: Some(sort),
                        format: None,
                        compression: None,
                        compression_level: None,
                        full_limit: None,
                        differential_limit: None,
                        cloud_sync: false,
                        no_cloud_sync: false,
                        dump_registry: false,
                        include_disabled: false,
                        ask_downgrade: false,
                        games: vec![],
                    }),
                },
            );
        }
    }

    #[test]
    fn accepts_cli_backup_with_negative_compression_level() {
        check_args(
            &["ludusavi", "backup", "--compression-level", "-7"],
            Cli {
                config: None,
                no_manifest_update: false,
                try_manifest_update: false,
                debug: false,
                no_interactive: false,
                sub: Some(Subcommand::Backup {
                    split_config: None,
                    preview: false,
                    path: None,
                    force: false,
                    no_force_cloud_conflict: false,
                    wine_prefix: None,
                    api: false,
                    gui: false,
                    sort: None,
                    format: None,
                    compression: None,
                    compression_level: Some(-7),
                    full_limit: None,
                    differential_limit: None,
                    cloud_sync: false,
                    no_cloud_sync: false,
                    dump_registry: false,
                    include_disabled: false,
                    ask_downgrade: false,
                    games: vec![],
                }),
            },
        );
    }

    #[test]
    fn accepts_cli_restore_with_minimal_arguments() {
        check_args(
            &["ludusavi", "restore"],
            Cli {
                config: None,
                no_manifest_update: false,
                try_manifest_update: false,
                debug: false,
                no_interactive: false,
                sub: Some(Subcommand::Restore {
                    preview: false,
                    path: None,
                    force: false,
                    no_force_cloud_conflict: false,
                    api: false,
                    gui: false,
                    sort: None,
                    backup: None,
                    cloud_sync: false,
                    no_cloud_sync: false,
                    dump_registry: false,
                    include_disabled: false,
                    ask_downgrade: false,
                    games: vec![],
                }),
            },
        );
    }

    #[test]
    fn accepts_cli_restore_with_all_arguments() {
        check_args(
            &[
                "ludusavi",
                "restore",
                "--preview",
                "--path",
                "tests/backup",
                "--force",
                "--no-force-cloud-conflict",
                "--api",
                "--sort",
                "name",
                "--backup",
                ".",
                "--cloud-sync",
                "--dump-registry",
                "--include-disabled",
                "--ask-downgrade",
                "game1",
                "game2",
            ],
            Cli {
                config: None,
                no_manifest_update: false,
                try_manifest_update: false,
                debug: false,
                no_interactive: false,
                sub: Some(Subcommand::Restore {
                    preview: true,
                    path: Some(StrictPath::relative(
                        s("tests/backup"),
                        Some(StrictPath::cwd().unwrap().interpret().unwrap()),
                    )),
                    force: true,
                    no_force_cloud_conflict: true,
                    api: true,
                    gui: false,
                    sort: Some(CliSort::Name),
                    backup: Some(s(".")),
                    cloud_sync: true,
                    no_cloud_sync: false,
                    dump_registry: true,
                    include_disabled: true,
                    ask_downgrade: true,
                    games: vec![s("game1"), s("game2")],
                }),
            },
        );
    }

    #[test]
    fn rejects_cli_restore_with_nonexistent_path() {
        check_args_err(
            &["ludusavi", "restore", "--path", "tests/fake"],
            clap::error::ErrorKind::ValueValidation,
        );
    }

    #[test]
    fn rejects_cli_backup_with_full_limit_of_zero() {
        check_args_err(
            &["ludusavi", "backup", "--full-limit", "0"],
            clap::error::ErrorKind::ValueValidation,
        );
    }

    #[test]
    fn rejects_cli_wrap_with_full_limit_of_zero() {
        check_args_err(
            &["ludusavi", "wrap", "--name", "game1", "--full-limit", "0"],
            clap::error::ErrorKind::ValueValidation,
        );
    }

    #[test]
    fn rejects_cli_watch_with_full_limit_of_zero() {
        check_args_err(
            &["ludusavi", "watch", "--full-limit", "0"],
            clap::error::ErrorKind::ValueValidation,
        );
    }

    #[test]
    fn accepts_cli_restore_with_sort_variants() {
        let cases = [
            ("name", CliSort::Name),
            ("name-rev", CliSort::NameReversed),
            ("size", CliSort::Size),
            ("size-rev", CliSort::SizeReversed),
        ];

        for (value, sort) in cases {
            check_args(
                &["ludusavi", "restore", "--sort", value],
                Cli {
                    config: None,
                    no_manifest_update: false,
                    try_manifest_update: false,
                    debug: false,
                    no_interactive: false,
                    sub: Some(Subcommand::Restore {
                        preview: false,
                        path: None,
                        force: false,
                        no_force_cloud_conflict: false,
                        api: false,
                        gui: false,
                        sort: Some(sort),
                        backup: None,
                        cloud_sync: false,
                        no_cloud_sync: false,
                        dump_registry: false,
                        include_disabled: false,
                        ask_downgrade: false,
                        games: vec![],
                    }),
                },
            );
        }
    }

    #[test]
    fn accepts_cli_validate_with_minimal_arguments() {
        check_args(
            &["ludusavi", "validate"],
            Cli {
                config: None,
                no_manifest_update: false,
                try_manifest_update: false,
                debug: false,
                no_interactive: false,
                sub: Some(Subcommand::Validate {
                    path: None,
                    api: false,
                    games: vec![],
                }),
            },
        );
    }

    #[test]
    fn accepts_cli_validate_with_all_arguments() {
        check_args(
            &[
                "ludusavi",
                "validate",
                "--path",
                "tests/backup",
                "--api",
                "game1",
                "game2",
            ],
            Cli {
                config: None,
                no_manifest_update: false,
                try_manifest_update: false,
                debug: false,
                no_interactive: false,
                sub: Some(Subcommand::Validate {
                    path: Some(StrictPath::relative(s("tests/backup"), Some(repo_raw()))),
                    api: true,
                    games: vec![s("game1"), s("game2")],
                }),
            },
        );
    }

    #[test]
    fn accepts_cli_complete_for_bash() {
        check_args(
            &["ludusavi", "complete", "bash"],
            Cli {
                config: None,
                no_manifest_update: false,
                try_manifest_update: false,
                debug: false,
                no_interactive: false,
                sub: Some(Subcommand::Complete {
                    shell: CompletionShell::Bash,
                }),
            },
        );
    }

    #[test]
    fn accepts_cli_complete_for_fish() {
        check_args(
            &["ludusavi", "complete", "fish"],
            Cli {
                config: None,
                no_manifest_update: false,
                try_manifest_update: false,
                debug: false,
                no_interactive: false,
                sub: Some(Subcommand::Complete {
                    shell: CompletionShell::Fish,
                }),
            },
        );
    }

    #[test]
    fn accepts_cli_complete_for_zsh() {
        check_args(
            &["ludusavi", "complete", "zsh"],
            Cli {
                config: None,
                no_manifest_update: false,
                try_manifest_update: false,
                debug: false,
                no_interactive: false,
                sub: Some(Subcommand::Complete {
                    shell: CompletionShell::Zsh,
                }),
            },
        );
    }

    #[test]
    fn accepts_cli_complete_for_powershell() {
        check_args(
            &["ludusavi", "complete", "powershell"],
            Cli {
                config: None,
                no_manifest_update: false,
                try_manifest_update: false,
                debug: false,
                no_interactive: false,
                sub: Some(Subcommand::Complete {
                    shell: CompletionShell::PowerShell,
                }),
            },
        );
    }

    #[test]
    fn accepts_cli_complete_for_elvish() {
        check_args(
            &["ludusavi", "complete", "elvish"],
            Cli {
                config: None,
                no_manifest_update: false,
                try_manifest_update: false,
                debug: false,
                no_interactive: false,
                sub: Some(Subcommand::Complete {
                    shell: CompletionShell::Elvish,
                }),
            },
        );
    }

    #[test]
    fn accepts_cli_backups_with_minimal_arguments() {
        check_args(
            &["ludusavi", "backups"],
            Cli {
                config: None,
                no_manifest_update: false,
                try_manifest_update: false,
                debug: false,
                no_interactive: false,
                sub: Some(Subcommand::Backups {
                    sub: None,
                    path: None,
                    api: false,
                    games: vec![],
                }),
            },
        );
    }

    #[test]
    fn accepts_cli_backups_with_all_arguments() {
        check_args(
            &[
                "ludusavi",
                "backups",
                "--path",
                "tests/backup",
                "--api",
                "game1",
                "game2",
            ],
            Cli {
                config: None,
                no_manifest_update: false,
                try_manifest_update: false,
                debug: false,
                no_interactive: false,
                sub: Some(Subcommand::Backups {
                    sub: None,
                    path: Some(StrictPath::relative(s("tests/backup"), Some(repo_raw()))),
                    api: true,
                    games: vec![s("game1"), s("game2")],
                }),
            },
        );
    }

    #[test]
    fn accepts_cli_backups_edit_with_minimal_arguments() {
        check_args(
            &["ludusavi", "backups", "edit", "game1"],
            Cli {
                config: None,
                no_manifest_update: false,
                try_manifest_update: false,
                debug: false,
                no_interactive: false,
                sub: Some(Subcommand::Backups {
                    sub: Some(BackupsSubcommand::Edit {
                        path: None,
                        backup: None,
                        lock: false,
                        unlock: false,
                        comment: None,
                        game: Some("game1".to_string()),
                    }),
                    path: None,
                    api: false,
                    games: vec![],
                }),
            },
        );
    }

    #[test]
    fn accepts_cli_backups_edit_with_all_arguments() {
        check_args(
            &[
                "ludusavi",
                "backups",
                "edit",
                "--path",
                "tests/backup",
                "--backup",
                ".",
                "--lock",
                "--comment",
                "foo",
                "game1",
            ],
            Cli {
                config: None,
                no_manifest_update: false,
                try_manifest_update: false,
                debug: false,
                no_interactive: false,
                sub: Some(Subcommand::Backups {
                    sub: Some(BackupsSubcommand::Edit {
                        path: Some(StrictPath::relative(s("tests/backup"), Some(repo_raw()))),
                        backup: Some(".".to_string()),
                        lock: true,
                        unlock: false,
                        comment: Some("foo".to_string()),
                        game: Some("game1".to_string()),
                    }),
                    path: None,
                    api: false,
                    games: vec![],
                }),
            },
        );
    }

    #[test]
    fn accepts_cli_find_with_minimal_arguments() {
        check_args(
            &["ludusavi", "find"],
            Cli {
                config: None,
                no_manifest_update: false,
                try_manifest_update: false,
                debug: false,
                no_interactive: false,
                sub: Some(Subcommand::Find {
                    api: false,
                    multiple: false,
                    path: None,
                    backup: false,
                    restore: false,
                    steam_id: None,
                    gog_id: None,
                    lutris_id: None,
                    normalized: false,
                    fuzzy: false,
                    disabled: false,
                    partial: false,
                    names: vec![],
                }),
            },
        );
    }

    #[test]
    fn accepts_cli_find_with_all_arguments() {
        check_args(
            &[
                "ludusavi",
                "find",
                "--api",
                "--multiple",
                "--path",
                "tests/backup",
                "--backup",
                "--restore",
                "--steam-id",
                "101",
                "--gog-id",
                "102",
                "--lutris-id",
                "slug",
                "--normalized",
                "--fuzzy",
                "--disabled",
                "--partial",
                "game1",
                "game2",
            ],
            Cli {
                config: None,
                no_manifest_update: false,
                try_manifest_update: false,
                debug: false,
                no_interactive: false,
                sub: Some(Subcommand::Find {
                    api: true,
                    multiple: true,
                    path: Some(StrictPath::relative(s("tests/backup"), Some(repo_raw()))),
                    backup: true,
                    restore: true,
                    steam_id: Some(101),
                    gog_id: Some(102),
                    lutris_id: Some("slug".to_string()),
                    normalized: true,
                    fuzzy: true,
                    disabled: true,
                    partial: true,
                    names: vec![s("game1"), s("game2")],
                }),
            },
        );
    }

    #[test]
    fn accepts_cli_gui_with_minimal_arguments() {
        check_args(
            &["ludusavi", "gui"],
            Cli {
                config: None,
                no_manifest_update: false,
                try_manifest_update: false,
                debug: false,
                no_interactive: false,
                sub: Some(Subcommand::Gui {
                    custom_game: None,
                    tray: false,
                }),
            },
        );
    }

    #[test]
    fn accepts_cli_gui_with_all_arguments() {
        check_args(
            &["ludusavi", "gui", "--custom-game", "foo", "--tray"],
            Cli {
                config: None,
                no_manifest_update: false,
                try_manifest_update: false,
                debug: false,
                no_interactive: false,
                sub: Some(Subcommand::Gui {
                    custom_game: Some("foo".to_string()),
                    tray: true,
                }),
            },
        );
    }

    #[test]
    fn accepts_cli_wrap_with_gui() {
        let parsed = Cli::parse_from([
            "ludusavi",
            "wrap",
            "--name",
            "GAME NAME",
            "--gui",
            "--force",
            "--no-restore",
            "--",
            r"C:\path\to\game.exe",
        ]);
        let expected = Cli {
            config: None,
            no_manifest_update: false,
            try_manifest_update: false,
            debug: false,
            no_interactive: false,
            sub: Some(Subcommand::Wrap {
                name_source: WrapSubcommand {
                    infer: None,
                    name: Some(s("GAME NAME")),
                },
                force: true,
                force_backup: false,
                force_restore: false,
                no_backup: false,
                no_restore: true,
                no_force_cloud_conflict: false,
                gui: true,
                path: None,
                format: None,
                compression: None,
                compression_level: None,
                full_limit: None,
                differential_limit: None,
                cloud_sync: false,
                no_cloud_sync: false,
                ask_downgrade: false,
                commands: vec![s(r"C:\path\to\game.exe")],
            }),
        };
        assert_eq!(expected, parsed);
        assert!(parsed.sub.as_ref().unwrap().gui());
    }

    #[test]
    fn accepts_cli_wrap_without_gui() {
        let parsed = Cli::parse_from(["ludusavi", "wrap", "--infer", "steam", "--", "game.exe", "--windowed"]);
        let expected = Cli {
            config: None,
            no_manifest_update: false,
            try_manifest_update: false,
            debug: false,
            no_interactive: false,
            sub: Some(Subcommand::Wrap {
                name_source: WrapSubcommand {
                    infer: Some(Launcher::Steam),
                    name: None,
                },
                force: false,
                force_backup: false,
                force_restore: false,
                no_backup: false,
                no_restore: false,
                no_force_cloud_conflict: false,
                gui: false,
                path: None,
                format: None,
                compression: None,
                compression_level: None,
                full_limit: None,
                differential_limit: None,
                cloud_sync: false,
                no_cloud_sync: false,
                ask_downgrade: false,
                commands: vec![s("game.exe"), s("--windowed")],
            }),
        };
        assert_eq!(expected, parsed);
        assert!(!parsed.sub.as_ref().unwrap().gui());
    }

    #[test]
    fn accepts_cli_watch_with_defaults() {
        let parsed = Cli::parse_from(["ludusavi", "watch"]);
        let expected = Cli {
            config: None,
            no_manifest_update: false,
            try_manifest_update: false,
            debug: false,
            no_interactive: false,
            sub: Some(Subcommand::Watch {
                split_config: None,
                preview: false,
                path: None,
                format: None,
                compression: None,
                compression_level: None,
                full_limit: None,
                differential_limit: None,
                cloud_sync: false,
                no_cloud_sync: false,
                include_disabled: false,
                poll_interval: None,
                exit_delay: None,
                notifications: false,
                no_notifications: false,
                games: vec![],
            }),
        };
        assert_eq!(expected, parsed);
        assert!(parsed.sub.as_ref().unwrap().force());
        assert!(!parsed.sub.as_ref().unwrap().gui());
    }

    #[test]
    fn accepts_cli_watch_with_options() {
        let parsed = Cli::parse_from([
            "ludusavi",
            "watch",
            "--preview",
            "--poll-interval",
            "5",
            "--exit-delay",
            "10",
            "--notifications",
            "--no-cloud-sync",
            "--include-disabled",
            "Game One",
            "Game Two",
        ]);
        let expected = Cli {
            config: None,
            no_manifest_update: false,
            try_manifest_update: false,
            debug: false,
            no_interactive: false,
            sub: Some(Subcommand::Watch {
                split_config: None,
                preview: true,
                path: None,
                format: None,
                compression: None,
                compression_level: None,
                full_limit: None,
                differential_limit: None,
                cloud_sync: false,
                no_cloud_sync: true,
                include_disabled: true,
                poll_interval: Some(NonZeroU64::new(5).unwrap()),
                exit_delay: Some(10),
                notifications: true,
                no_notifications: false,
                games: vec![s("Game One"), s("Game Two")],
            }),
        };
        assert_eq!(expected, parsed);
    }

    #[test]
    fn rejects_cli_watch_with_zero_poll_interval() {
        assert!(Cli::try_parse_from(["ludusavi", "watch", "--poll-interval", "0"]).is_err());
    }

    #[test]
    fn accepts_cli_watch_with_no_notifications_and_rejects_conflict() {
        let parsed = Cli::parse_from(["ludusavi", "watch", "--no-notifications"]);
        assert!(matches!(
            parsed.sub,
            Some(Subcommand::Watch {
                notifications: false,
                no_notifications: true,
                ..
            })
        ));
        assert!(Cli::try_parse_from(["ludusavi", "watch", "--notifications", "--no-notifications"]).is_err());
    }

    #[test]
    fn cli_command_debug_assert() {
        Cli::command().debug_assert();
    }

    #[test]
    fn parses_and_converts_all_cli_sort_variants() {
        let cases = [
            ("name", CliSort::Name, SortKey::Name, false),
            ("name-rev", CliSort::NameReversed, SortKey::Name, true),
            ("size", CliSort::Size, SortKey::Size, false),
            ("size-rev", CliSort::SizeReversed, SortKey::Size, true),
            ("status", CliSort::Status, SortKey::Status, false),
            ("status-rev", CliSort::StatusReversed, SortKey::Status, true),
        ];

        for (raw, expected_cli_sort, key, reversed) in cases {
            assert_eq!(Ok(expected_cli_sort), raw.parse::<CliSort>());
            assert_eq!(Sort { key, reversed }, Sort::from(expected_cli_sort));
        }

        assert_eq!(
            Err("invalid sort key: unknown".to_string()),
            "unknown".parse::<CliSort>()
        );

        for (value, sort) in [("status", CliSort::Status), ("status-rev", CliSort::StatusReversed)] {
            let backup = Cli::parse_from(["ludusavi", "backup", "--sort", value]);
            assert!(matches!(
                backup.sub,
                Some(Subcommand::Backup { sort: Some(parsed), .. }) if parsed == sort
            ));

            let restore = Cli::parse_from(["ludusavi", "restore", "--sort", value]);
            assert!(matches!(
                restore.sub,
                Some(Subcommand::Restore { sort: Some(parsed), .. }) if parsed == sort
            ));
        }

        check_args_err(
            &["ludusavi", "backup", "--sort", "unknown"],
            clap::error::ErrorKind::InvalidValue,
        );
    }

    #[test]
    fn accepts_top_level_flags() {
        check_args(
            &[
                "ludusavi",
                "--config",
                "tests/config",
                "--no-manifest-update",
                "--try-manifest-update",
                "--debug",
                "--no-interactive",
                "config",
                "path",
            ],
            Cli {
                config: Some(PathBuf::from("tests/config")),
                no_manifest_update: true,
                try_manifest_update: true,
                debug: true,
                no_interactive: true,
                sub: Some(Subcommand::Config {
                    sub: ConfigSubcommand::Path,
                }),
            },
        );
    }

    #[test]
    fn accepts_cli_manifest_subcommands() {
        check_args(
            &["ludusavi", "manifest", "show"],
            default_cli(Some(Subcommand::Manifest {
                sub: ManifestSubcommand::Show { api: false },
            })),
        );
        check_args(
            &["ludusavi", "manifest", "show", "--api"],
            default_cli(Some(Subcommand::Manifest {
                sub: ManifestSubcommand::Show { api: true },
            })),
        );
        check_args(
            &["ludusavi", "manifest", "update"],
            default_cli(Some(Subcommand::Manifest {
                sub: ManifestSubcommand::Update { force: false },
            })),
        );
        check_args(
            &["ludusavi", "manifest", "update", "--force"],
            default_cli(Some(Subcommand::Manifest {
                sub: ManifestSubcommand::Update { force: true },
            })),
        );
    }

    #[test]
    fn accepts_cli_config_subcommands() {
        check_args(
            &["ludusavi", "config", "path"],
            default_cli(Some(Subcommand::Config {
                sub: ConfigSubcommand::Path,
            })),
        );
        check_args(
            &["ludusavi", "config", "show"],
            default_cli(Some(Subcommand::Config {
                sub: ConfigSubcommand::Show {
                    api: false,
                    default: false,
                },
            })),
        );
        check_args(
            &["ludusavi", "config", "show", "--api", "--default"],
            default_cli(Some(Subcommand::Config {
                sub: ConfigSubcommand::Show {
                    api: true,
                    default: true,
                },
            })),
        );
    }

    #[test]
    fn accepts_cli_cloud_set_subcommands() {
        check_args(
            &["ludusavi", "cloud", "set", "none"],
            default_cli(Some(Subcommand::Cloud {
                sub: CloudSubcommand::Set {
                    sub: CloudSetSubcommand::None,
                },
            })),
        );
        check_args(
            &["ludusavi", "cloud", "set", "custom", "--id", "my-remote"],
            default_cli(Some(Subcommand::Cloud {
                sub: CloudSubcommand::Set {
                    sub: CloudSetSubcommand::Custom { id: s("my-remote") },
                },
            })),
        );
        check_args(
            &["ludusavi", "cloud", "set", "box"],
            default_cli(Some(Subcommand::Cloud {
                sub: CloudSubcommand::Set {
                    sub: CloudSetSubcommand::Box,
                },
            })),
        );
        check_args(
            &["ludusavi", "cloud", "set", "dropbox"],
            default_cli(Some(Subcommand::Cloud {
                sub: CloudSubcommand::Set {
                    sub: CloudSetSubcommand::Dropbox,
                },
            })),
        );
        check_args(
            &["ludusavi", "cloud", "set", "google-drive"],
            default_cli(Some(Subcommand::Cloud {
                sub: CloudSubcommand::Set {
                    sub: CloudSetSubcommand::GoogleDrive,
                },
            })),
        );
        check_args(
            &["ludusavi", "cloud", "set", "onedrive"],
            default_cli(Some(Subcommand::Cloud {
                sub: CloudSubcommand::Set {
                    sub: CloudSetSubcommand::OneDrive,
                },
            })),
        );
        check_args(
            &[
                "ludusavi",
                "cloud",
                "set",
                "ftp",
                "--host",
                "ftp.example.com",
                "--username",
                "alice",
            ],
            default_cli(Some(Subcommand::Cloud {
                sub: CloudSubcommand::Set {
                    sub: CloudSetSubcommand::Ftp {
                        host: s("ftp.example.com"),
                        port: 21,
                        username: s("alice"),
                        password: s(""),
                    },
                },
            })),
        );
        check_args(
            &[
                "ludusavi",
                "cloud",
                "set",
                "ftp",
                "--host",
                "ftp.example.com",
                "--port",
                "2121",
                "--username",
                "alice",
                "--password",
                "secret",
            ],
            default_cli(Some(Subcommand::Cloud {
                sub: CloudSubcommand::Set {
                    sub: CloudSetSubcommand::Ftp {
                        host: s("ftp.example.com"),
                        port: 2121,
                        username: s("alice"),
                        password: s("secret"),
                    },
                },
            })),
        );
        check_args(
            &[
                "ludusavi",
                "cloud",
                "set",
                "smb",
                "--host",
                "smb.example.com",
                "--username",
                "bob",
            ],
            default_cli(Some(Subcommand::Cloud {
                sub: CloudSubcommand::Set {
                    sub: CloudSetSubcommand::Smb {
                        host: s("smb.example.com"),
                        port: 445,
                        username: s("bob"),
                        password: s(""),
                    },
                },
            })),
        );
        check_args(
            &[
                "ludusavi",
                "cloud",
                "set",
                "smb",
                "--host",
                "smb.example.com",
                "--port",
                "4450",
                "--username",
                "bob",
                "--password",
                "pass",
            ],
            default_cli(Some(Subcommand::Cloud {
                sub: CloudSubcommand::Set {
                    sub: CloudSetSubcommand::Smb {
                        host: s("smb.example.com"),
                        port: 4450,
                        username: s("bob"),
                        password: s("pass"),
                    },
                },
            })),
        );
        check_args(
            &[
                "ludusavi",
                "cloud",
                "set",
                "webdav",
                "--url",
                "https://dav.example.com",
                "--username",
                "carol",
            ],
            default_cli(Some(Subcommand::Cloud {
                sub: CloudSubcommand::Set {
                    sub: CloudSetSubcommand::WebDav {
                        url: s("https://dav.example.com"),
                        username: s("carol"),
                        password: s(""),
                        provider: WebDavProvider::Other,
                    },
                },
            })),
        );

        let providers = [
            ("other", WebDavProvider::Other),
            ("nextcloud", WebDavProvider::Nextcloud),
            ("owncloud", WebDavProvider::Owncloud),
            ("sharepoint", WebDavProvider::Sharepoint),
            ("sharepoint-ntlm", WebDavProvider::SharepointNtlm),
        ];
        for (raw, provider) in providers {
            check_args(
                &[
                    "ludusavi",
                    "cloud",
                    "set",
                    "webdav",
                    "--url",
                    "https://dav.example.com",
                    "--username",
                    "carol",
                    "--password",
                    "pw",
                    "--provider",
                    raw,
                ],
                default_cli(Some(Subcommand::Cloud {
                    sub: CloudSubcommand::Set {
                        sub: CloudSetSubcommand::WebDav {
                            url: s("https://dav.example.com"),
                            username: s("carol"),
                            password: s("pw"),
                            provider,
                        },
                    },
                })),
            );
        }

        check_args_err(
            &[
                "ludusavi",
                "cloud",
                "set",
                "webdav",
                "--url",
                "https://dav.example.com",
                "--username",
                "carol",
                "--provider",
                "invalid",
            ],
            clap::error::ErrorKind::InvalidValue,
        );
    }

    #[test]
    fn accepts_cli_cloud_upload_and_download() {
        check_args(
            &["ludusavi", "cloud", "upload"],
            default_cli(Some(Subcommand::Cloud {
                sub: CloudSubcommand::Upload {
                    local: None,
                    cloud: None,
                    force: false,
                    preview: false,
                    api: false,
                    gui: false,
                    games: vec![],
                },
            })),
        );
        check_args(
            &[
                "ludusavi",
                "cloud",
                "upload",
                "--local",
                "tests/backup",
                "--cloud",
                "remote/path",
                "--force",
                "--preview",
                "--api",
                "--gui",
                "game1",
                "game2",
            ],
            default_cli(Some(Subcommand::Cloud {
                sub: CloudSubcommand::Upload {
                    local: Some(StrictPath::relative(s("tests/backup"), Some(repo_raw()))),
                    cloud: Some(s("remote/path")),
                    force: true,
                    preview: true,
                    api: true,
                    gui: true,
                    games: vec![s("game1"), s("game2")],
                },
            })),
        );
        check_args(
            &["ludusavi", "cloud", "download"],
            default_cli(Some(Subcommand::Cloud {
                sub: CloudSubcommand::Download {
                    local: None,
                    cloud: None,
                    force: false,
                    preview: false,
                    api: false,
                    gui: false,
                    games: vec![],
                },
            })),
        );
        check_args(
            &[
                "ludusavi",
                "cloud",
                "download",
                "--local",
                "tests/backup",
                "--cloud",
                "remote/path",
                "--force",
                "--preview",
                "--api",
                "--gui",
                "game1",
            ],
            default_cli(Some(Subcommand::Cloud {
                sub: CloudSubcommand::Download {
                    local: Some(StrictPath::relative(s("tests/backup"), Some(repo_raw()))),
                    cloud: Some(s("remote/path")),
                    force: true,
                    preview: true,
                    api: true,
                    gui: true,
                    games: vec![s("game1")],
                },
            })),
        );
    }

    #[test]
    fn accepts_cli_api_subcommand() {
        check_args(&["ludusavi", "api"], default_cli(Some(Subcommand::Api { input: None })));
        check_args(
            &["ludusavi", "api", r#"{"requests":[]}"#],
            default_cli(Some(Subcommand::Api {
                input: Some(s(r#"{"requests":[]}"#)),
            })),
        );
    }

    #[test]
    fn accepts_cli_schema_subcommands() {
        let kinds = [
            ("api-input", SchemaSubcommand::ApiInput),
            ("api-output", SchemaSubcommand::ApiOutput),
            ("config", SchemaSubcommand::Config),
            ("general-output", SchemaSubcommand::GeneralOutput),
        ];

        for (raw_kind, kind) in kinds {
            check_args(
                &["ludusavi", "schema", raw_kind],
                default_cli(Some(Subcommand::Schema {
                    format: None,
                    kind: kind.clone(),
                })),
            );
            check_args(
                &["ludusavi", "schema", "--format", "json", raw_kind],
                default_cli(Some(Subcommand::Schema {
                    format: Some(SerializationFormat::Json),
                    kind: kind.clone(),
                })),
            );
            check_args(
                &["ludusavi", "schema", "--format", "yaml", raw_kind],
                default_cli(Some(Subcommand::Schema {
                    format: Some(SerializationFormat::Yaml),
                    kind,
                })),
            );
        }
    }

    #[test]
    fn validates_wrap_name_source_and_commands() {
        check_args_err(
            &["ludusavi", "wrap", "--", "game.exe"],
            clap::error::ErrorKind::MissingRequiredArgument,
        );
        check_args_err(
            &[
                "ludusavi", "wrap", "--name", "foo", "--infer", "steam", "--", "game.exe",
            ],
            clap::error::ErrorKind::ArgumentConflict,
        );
        check_args_err(
            &["ludusavi", "wrap", "--name", "foo"],
            clap::error::ErrorKind::MissingRequiredArgument,
        );

        for (raw, launcher) in [("heroic", Launcher::Heroic), ("lutris", Launcher::Lutris)] {
            let parsed = Cli::parse_from(["ludusavi", "wrap", "--infer", raw, "--", "game.exe"]);
            assert!(matches!(
                parsed.sub,
                Some(Subcommand::Wrap {
                    name_source: WrapSubcommand {
                        infer: Some(found),
                        name: None,
                    },
                    ..
                }) if found == launcher
            ));
        }
    }

    #[test]
    fn rejects_conflicting_and_invalid_subcommand_flags() {
        check_args_err(
            &["ludusavi", "backups", "edit", "--lock", "--unlock", "game1"],
            clap::error::ErrorKind::ArgumentConflict,
        );
        check_args_err(
            &["ludusavi", "backup", "--cloud-sync", "--no-cloud-sync"],
            clap::error::ErrorKind::ArgumentConflict,
        );
        check_args_err(
            &["ludusavi", "restore", "--cloud-sync", "--no-cloud-sync"],
            clap::error::ErrorKind::ArgumentConflict,
        );
        check_args_err(
            &[
                "ludusavi",
                "wrap",
                "--name",
                "game1",
                "--cloud-sync",
                "--no-cloud-sync",
                "--",
                "game.exe",
            ],
            clap::error::ErrorKind::ArgumentConflict,
        );
        check_args_err(
            &["ludusavi", "watch", "--cloud-sync", "--no-cloud-sync"],
            clap::error::ErrorKind::ArgumentConflict,
        );
        check_args_err(
            &["ludusavi", "watch", "--full-limit", "0"],
            clap::error::ErrorKind::ValueValidation,
        );
    }

    #[test]
    fn reports_force_and_gui_for_subcommands() {
        let cases: &[(&[&str], bool, bool)] = &[
            (&["ludusavi", "backup"], false, false),
            (&["ludusavi", "backup", "--force", "--gui"], true, true),
            (&["ludusavi", "restore"], false, false),
            (&["ludusavi", "restore", "--force", "--gui"], true, true),
            (&["ludusavi", "validate"], false, false),
            (&["ludusavi", "complete", "bash"], false, false),
            (&["ludusavi", "backups"], false, false),
            (&["ludusavi", "find"], false, false),
            (&["ludusavi", "manifest", "show"], false, false),
            (&["ludusavi", "config", "path"], false, false),
            (&["ludusavi", "cloud", "set", "none"], false, false),
            (&["ludusavi", "cloud", "upload"], false, false),
            (&["ludusavi", "cloud", "upload", "--force", "--gui"], true, true),
            (&["ludusavi", "cloud", "download"], false, false),
            (&["ludusavi", "cloud", "download", "--force", "--gui"], true, true),
            (&["ludusavi", "wrap", "--name", "game", "--", "game.exe"], false, false),
            (
                &[
                    "ludusavi", "wrap", "--name", "game", "--force", "--gui", "--", "game.exe",
                ],
                true,
                true,
            ),
            (&["ludusavi", "watch"], true, false),
            (&["ludusavi", "api"], false, false),
            (&["ludusavi", "schema", "config"], false, false),
            (&["ludusavi", "gui"], false, true),
        ];

        for (args, expected_force, expected_gui) in cases {
            let sub = Cli::parse_from(*args).sub.unwrap();
            assert_eq!((*expected_force, *expected_gui), (sub.force(), sub.gui()), "{args:?}");
        }

        let cloud_set = CloudSubcommand::Set {
            sub: CloudSetSubcommand::None,
        };
        assert_eq!((false, false), (cloud_set.force(), cloud_set.gui()));

        let cloud_upload = CloudSubcommand::Upload {
            local: None,
            cloud: None,
            force: true,
            preview: false,
            api: false,
            gui: false,
            games: vec![],
        };
        assert_eq!((true, false), (cloud_upload.force(), cloud_upload.gui()));

        let cloud_download = CloudSubcommand::Download {
            local: None,
            cloud: None,
            force: false,
            preview: false,
            api: false,
            gui: true,
            games: vec![],
        };
        assert_eq!((false, true), (cloud_download.force(), cloud_download.gui()));
    }
}
