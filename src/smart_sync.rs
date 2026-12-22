//! Smart cloud sync: a per-game, two-way sync between the local backup folder
//! and the cloud folder.
//!
//! Each game folder is one unit. Its version is a hash of its `mapping.yaml`,
//! which lists every backup with the hash and size of each file,
//! so two copies only count as the same when their backups are the same.
//!
//! | Situation                                         | Action                 |
//! |---------------------------------------------------|------------------------|
//! | Game only on this PC                              | upload                 |
//! | Game only in the cloud                            | download               |
//! | Same version on both sides                        | nothing                |
//! | Only this PC's version changed since last sync    | upload                 |
//! | Only the cloud's version changed since last sync  | download               |
//! | Both changed, or they differ and there's no history | conflict: user picks (default: skip) |
//! | A side's `mapping.yaml` can't be read             | nothing, with an error |
//! | An upload into the cloud's copy didn't finish     | finish it, or user picks |
//!
//! A game missing on one side is never deleted from the other side,
//! and only the chosen game's folder is replaced.
//! The last synced version of each game is kept in `smart-sync.yaml` in the app folder.
//!
//! What keeps a transfer from replacing a copy that should stay:
//!
//! * Both sides are read again right before each transfer.
//!   If either one differs from the plan, that game is not transferred.
//! * The latest backup of the copy being sent must pass Ludusavi's own validation.
//! * Files are compared by checksum. If the cloud has no checksums, every file of the game is sent again.
//! * A download is prepared in a separate folder and verified there.
//!   It replaces the game's folder in one step, so this PC's previous copy stays whole until then.
//! * An upload puts a marker file in the game's cloud folder first and removes it after verification.
//!   While the marker is there, no PC treats that copy as complete.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};

use crate::{
    cloud::validate_cloud_config,
    lang::TRANSLATOR,
    prelude::{CommandError, CommandOutput, Privacy, StrictPath, app_dir, run_command, sha1},
    resource::config::Config,
    scan::{
        BackupId,
        layout::{GameLayout, IndividualMapping},
    },
};

pub type When = DateTime<Utc>;

const MAPPING: &str = "mapping.yaml";
/// In a game's cloud folder while an upload into it is not finished and verified.
const MARKER: &str = "smart-sync-incomplete.yaml";
/// Inside the backup folder: where a download is prepared before it replaces the game's folder.
const STAGING: &str = ".ludusavi-smart-sync";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    Upload,
    Download,
    InSync,
    Conflict,
    Skip,
    /// Can't be synced until the user fixes something. See `Reason`.
    Blocked,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Reason {
    OnlyLocal,
    OnlyCloud,
    Same,
    LocalChanged,
    CloudChanged,
    BothChanged,
    NoHistory,
    /// This PC started the upload that the cloud's copy is waiting for.
    ResumeUpload,
    /// Another upload into the cloud's copy didn't finish.
    CloudInterrupted,
    /// This PC's copy came from a cloud copy that was not finished.
    LocalInterrupted,
    LocalUnreadable,
    /// This PC's folder has files, but no `mapping.yaml`.
    LocalNoMapping,
    CloudUnreadable,
}

impl Reason {
    pub fn describe(&self) -> String {
        TRANSLATOR.smart_sync_reason(*self)
    }
}

/// What the user picked for a conflict.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Choice {
    Local,
    Cloud,
    Skip,
}

impl Choice {
    pub const ALL: &'static [Self] = &[Self::Local, Self::Cloud, Self::Skip];

    pub fn action(&self) -> Action {
        match self {
            Self::Local => Action::Upload,
            Self::Cloud => Action::Download,
            Self::Skip => Action::Skip,
        }
    }
}

impl std::fmt::Display for Choice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&TRANSLATOR.smart_sync_choice(*self))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Pending,
    Running,
    Done,
    Failed(String),
}

/// One side's version of a game, from its `mapping.yaml`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    /// Hash of the whole mapping, so it changes with any backup, file hash, size, comment or lock.
    pub id: String,
    /// Time of the newest backup. Only shown to the user: two versions can share it.
    pub when: Option<When>,
}

impl Version {
    fn of(mapping: &IndividualMapping) -> Self {
        Self {
            id: sha1(mapping.serialize()),
            when: latest_when(mapping),
        }
    }
}

/// Content of the marker file: which upload the cloud's copy is waiting for.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Marker {
    /// Version being uploaded.
    pub incoming: String,
    /// Version that the cloud held when the upload started.
    pub replacing: Option<String>,
}

/// What one side holds for a game.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Side {
    Missing,
    Complete(Version),
    /// The marker file is there, so the files may not match `mapping.yaml`.
    Interrupted {
        mapping: Option<Version>,
        marker: Marker,
    },
    /// The folder has files, but no `mapping.yaml`.
    NoMapping,
    /// `mapping.yaml` is there, but can't be read. Holds the error.
    Unreadable(String),
}

impl Side {
    fn version(&self) -> Option<&Version> {
        match self {
            Self::Complete(version) => Some(version),
            Self::Interrupted { mapping, .. } => mapping.as_ref(),
            Self::Missing | Self::NoMapping | Self::Unreadable(_) => None,
        }
    }

    /// Time of this side's newest backup.
    pub fn when(&self) -> Option<When> {
        self.version().and_then(|x| x.when)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    /// Folder name inside the backup folder (and the cloud folder).
    pub folder: String,
    /// Game title from `mapping.yaml`.
    pub name: String,
    /// What each side held when the plan was made. A transfer only runs if that still holds.
    pub local: Side,
    pub cloud: Side,
    pub reason: Reason,
    /// The planned action. Stays `Conflict` for conflicts; see `choice`.
    pub planned: Action,
    /// For conflicts: what the user picked. Starts as `Skip`, so nothing is replaced without a choice.
    pub choice: Option<Choice>,
    pub status: Status,
}

impl Item {
    fn new(folder: String, name: String, local: Side, cloud: Side, last: Option<&str>) -> Self {
        let (planned, reason) = decide(&local, &cloud, last);
        Self {
            folder,
            name,
            local,
            cloud,
            reason,
            planned,
            choice: (planned == Action::Conflict).then_some(Choice::Skip),
            status: Status::Pending,
        }
    }

    /// What will actually be done.
    pub fn action(&self) -> Action {
        match (self.planned, self.choice) {
            (Action::Conflict, Some(choice)) => choice.action(),
            (planned, _) => planned,
        }
    }

    /// What the user can pick for a conflict. An unfinished copy can only be replaced.
    pub fn choices(&self) -> &'static [Choice] {
        match self.reason {
            Reason::LocalInterrupted => &[Choice::Cloud, Choice::Skip],
            Reason::CloudInterrupted => &[Choice::Local, Choice::Skip],
            _ => Choice::ALL,
        }
    }

    pub fn transfers(&self) -> bool {
        matches!(self.action(), Action::Upload | Action::Download)
    }

    /// Why a side's `mapping.yaml` can't be read.
    pub fn problem(&self) -> Option<&str> {
        match (&self.local, &self.cloud) {
            (Side::Unreadable(why), _) | (_, Side::Unreadable(why)) => Some(why),
            _ => None,
        }
    }
}

pub fn latest_when(mapping: &IndividualMapping) -> Option<When> {
    mapping
        .backups
        .iter()
        .flat_map(|full| std::iter::once(full.when).chain(full.children.iter().map(|diff| diff.when)))
        .max()
}

#[derive(Clone, Debug)]
struct Found {
    side: Side,
    name: Option<String>,
}

fn has_files(dir: &StrictPath) -> bool {
    let Ok(dir) = dir.as_std_path_buf() else { return false };
    walkdir::WalkDir::new(dir)
        .into_iter()
        .flatten()
        .any(|x| x.file_type().is_file())
}

/// Read what a game's folder holds. For the cloud, `dir` holds just the files from `fetch_cloud`.
fn read_side(dir: &StrictPath) -> Found {
    let marker = dir.joined(MARKER);
    let marker = marker.is_file().then(|| {
        marker
            .try_read()
            .ok()
            .and_then(|x| serde_yaml::from_str::<Marker>(&x).ok())
            .unwrap_or_default()
    });

    let file = dir.joined(MAPPING);
    let mapping = if file.is_file() {
        // Read it raw (no fallback to file times) so both sides are judged the same way.
        let loaded = file
            .try_read()
            .and_then(|x| IndividualMapping::load_from_string(&x))
            .map_err(|e| e.to_string())
            // Unrelated YAML can still parse, since every field has a default.
            .and_then(|x| (!x.name.is_empty()).then_some(x).ok_or("no game name".to_string()));
        match loaded {
            Ok(mapping) => Some(mapping),
            Err(why) => {
                return Found {
                    side: Side::Unreadable(format!("{MAPPING}: {why}")),
                    name: None,
                };
            }
        }
    } else {
        None
    };

    let name = mapping.as_ref().map(|x| x.name.clone());
    let side = match (marker, mapping.as_ref().map(Version::of)) {
        (Some(marker), mapping) => Side::Interrupted { mapping, marker },
        (None, Some(version)) => Side::Complete(version),
        (None, None) if has_files(dir) => Side::NoMapping,
        (None, None) => Side::Missing,
    };
    Found { side, name }
}

fn scan_folder(base: &StrictPath) -> BTreeMap<String, Found> {
    let mut out = BTreeMap::new();
    let Ok(entries) = base.read_dir() else { return out };
    for entry in entries.flatten() {
        let folder = entry.file_name().to_string_lossy().to_string();
        if folder == STAGING || !entry.path().is_dir() {
            continue;
        }
        let found = read_side(&base.joined(&folder));
        if found.side != Side::Missing {
            out.insert(folder, found);
        }
    }
    out
}

// ---------------------------------------------------------------- state

/// Version of each game at its last sync, per (backup folder, cloud folder) pair.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
struct StateFile {
    #[serde(default)]
    versions: BTreeMap<String, BTreeMap<String, String>>,
}

fn state_path() -> StrictPath {
    app_dir().joined("smart-sync.yaml")
}

fn load_state_file() -> StateFile {
    state_path()
        .try_read()
        .ok()
        .and_then(|x| serde_yaml::from_str(&x).ok())
        .unwrap_or_default()
}

fn save_state_file(file: &StateFile) {
    let path = state_path();
    _ = path.create_parent_dir();
    if let Ok(content) = serde_yaml::to_string(file)
        && let Err(e) = path.write_with_content(&content)
    {
        log::error!("Smart sync: unable to save state: {e:?}");
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub local: StrictPath,
    pub cloud_path: String,
    pub remote_id: String,
    /// Whether the remote has checksums to compare files by. Set by `plan`.
    pub checksums: bool,
}

impl Target {
    pub fn from_config(config: &Config) -> Result<Self, String> {
        let remote = validate_cloud_config(config, &config.cloud.path).map_err(|e| TRANSLATOR.handle_error(&e))?;
        Ok(Self {
            local: config.backup.path.clone(),
            cloud_path: config.cloud.path.clone(),
            remote_id: remote.id().to_string(),
            checksums: false,
        })
    }

    fn key(&self) -> String {
        format!(
            "{} | {}:{}",
            self.local.render(),
            self.remote_id,
            self.cloud_path.trim_end_matches('/')
        )
    }

    fn remote_game_path(&self, folder: &str) -> String {
        format!("{}/{}", self.cloud_path.trim_end_matches('/'), folder)
    }

    fn cloud_game(&self, folder: &str) -> String {
        remote_path(&self.remote_id, &self.remote_game_path(folder))
    }

    pub fn cloud_label(&self) -> String {
        format!("{}:{}", self.remote_id, self.cloud_path)
    }

    fn load_state(&self) -> BTreeMap<String, String> {
        load_state_file().versions.remove(&self.key()).unwrap_or_default()
    }

    fn record(&self, folder: &str, version: &Version) {
        let mut file = load_state_file();
        file.versions
            .entry(self.key())
            .or_default()
            .insert(folder.to_string(), version.id.clone());
        save_state_file(&file);
    }

    /// How to tell whether a file needs to be copied.
    /// Rclone's default (size and modification time) would keep a stale file that matches on both.
    fn compare_flag(&self) -> String {
        if self.checksums {
            "--checksum".to_string()
        } else {
            // Without checksums, `--checksum` would only compare sizes.
            "--ignore-times".to_string()
        }
    }
}

// ---------------------------------------------------------------- rclone

fn remote_path(remote_id: &str, path: &str) -> String {
    // Rclone doesn't allow backslashes in non-local paths.
    format!("{}:{}", remote_id, path.replace('\\', "/"))
}

/// Run Rclone with the user's custom arguments, like the other cloud operations do.
fn rclone(config: &Config, args: &[&str]) -> Result<CommandOutput, CommandError> {
    let mut all = vec![];
    if !config.apps.rclone.arguments.is_empty()
        && let Some(parts) = shlex::split(&config.apps.rclone.arguments)
    {
        all.extend(parts);
    }
    all.extend(args.iter().map(|x| x.to_string()));
    let all: Vec<_> = all.iter().map(|x| x.as_str()).collect();
    run_command(config.apps.rclone.path.raw(), &all, &[0], Privacy::Public)
}

/// A cloud folder that does not exist yet counts as empty.
fn ignore_missing_folder(result: Result<CommandOutput, CommandError>) -> Result<(), CommandError> {
    match result {
        Err(CommandError::Exited {
            stderr: Some(stderr), ..
        }) if stderr.contains("directory not found") => Ok(()),
        x => x.map(|_| ()),
    }
}

/// Copy the files that say what the cloud holds (`mapping.yaml` and the marker) into `dest`:
/// those of one game, or of every game (then `dest` gets one folder per game).
fn fetch_cloud(config: &Config, target: &Target, folder: Option<&str>, dest: &StrictPath) -> Result<(), CommandError> {
    let (source, depth) = match folder {
        Some(folder) => (target.cloud_game(folder), ""),
        None => (remote_path(&target.remote_id, &target.cloud_path), "/*"),
    };
    ignore_missing_folder(rclone(
        config,
        &[
            "copy",
            &source,
            &dest.render(),
            &format!("--include={depth}/{MAPPING}"),
            &format!("--include={depth}/{MARKER}"),
        ],
    ))
}

fn read_cloud_side(config: &Config, target: &Target, folder: &str) -> Result<Side, CommandError> {
    let tmp = temp_dir();
    let fetched = fetch_cloud(config, target, Some(folder), &tmp);
    let found = read_side(&tmp);
    _ = tmp.remove();
    fetched.map(|_| found.side)
}

fn remote_has_checksums(config: &Config, target: &Target) -> bool {
    rclone(
        config,
        &[
            "backend",
            "features",
            &remote_path(&target.remote_id, &target.cloud_path),
        ],
    )
    .ok()
    .and_then(|out| serde_json::from_str::<serde_json::Value>(&out.stdout).ok())
    .is_some_and(|features| features["Hashes"].as_array().is_some_and(|x| !x.is_empty()))
}

/// Make `dst` identical to `src`, apart from the files named in `keep`.
fn sync_files(config: &Config, target: &Target, src: &str, dst: &str, keep: &[&str]) -> Result<(), CommandError> {
    let mut args = vec![
        "sync".to_string(),
        src.to_string(),
        dst.to_string(),
        target.compare_flag(),
        // The user's own arguments must not make this delete the files that it leaves out.
        "--delete-excluded=false".to_string(),
    ];
    args.extend(keep.iter().map(|x| format!("--exclude=/{x}")));
    let args: Vec<_> = args.iter().map(|x| x.as_str()).collect();
    rclone(config, &args).map(|_| ())
}

/// Fail unless both folders hold the same files, apart from the marker.
/// Compares checksums if the remote has them, and sizes otherwise.
fn verify_files(config: &Config, src: &str, dst: &str) -> Result<(), String> {
    rclone(config, &["check", src, dst, &format!("--exclude=/{MARKER}")])
        .map(|_| ())
        .map_err(|e| {
            format!(
                "{}\n{}",
                TRANSLATOR.smart_sync_verification_failed(),
                describe_error(&e)
            )
        })
}

/// Ludusavi's own check: every file that the latest backup lists must be there.
fn latest_backup_is_valid(dir: &StrictPath) -> bool {
    let Ok(mut layout) = GameLayout::load(dir.clone()) else {
        return false;
    };
    layout.migrate_backups(false).is_ok()
        && (layout.find_by_id(&BackupId::Latest).is_none() || layout.validate(BackupId::Latest))
}

// ---------------------------------------------------------------- plan

pub fn decide(local: &Side, cloud: &Side, last: Option<&str>) -> (Action, Reason) {
    use Side::{Complete, Interrupted, Missing, NoMapping, Unreadable};

    match (local, cloud) {
        (Unreadable(_), _) => (Action::Blocked, Reason::LocalUnreadable),
        (NoMapping, _) => (Action::Blocked, Reason::LocalNoMapping),
        (_, Unreadable(_) | NoMapping) => (Action::Blocked, Reason::CloudUnreadable),
        (Interrupted { .. }, Complete(_)) => (Action::Conflict, Reason::LocalInterrupted),
        (Interrupted { .. }, _) => (Action::Blocked, Reason::LocalInterrupted),
        (Complete(l), Interrupted { mapping, marker }) => {
            // Only finish the upload if nothing else has touched either side since it started.
            let held = mapping.as_ref().map(|x| &x.id);
            if marker.incoming == l.id && (held == marker.replacing.as_ref() || held == Some(&marker.incoming)) {
                (Action::Upload, Reason::ResumeUpload)
            } else {
                (Action::Conflict, Reason::CloudInterrupted)
            }
        }
        (Missing, Interrupted { .. }) => (Action::Blocked, Reason::CloudInterrupted),
        (Complete(_), Missing) => (Action::Upload, Reason::OnlyLocal),
        (Missing, Complete(_)) => (Action::Download, Reason::OnlyCloud),
        (Missing, Missing) => (Action::InSync, Reason::Same),
        (Complete(l), Complete(c)) if l.id == c.id => (Action::InSync, Reason::Same),
        (Complete(l), Complete(c)) => match last {
            Some(last) if last == c.id => (Action::Upload, Reason::LocalChanged),
            Some(last) if last == l.id => (Action::Download, Reason::CloudChanged),
            Some(_) => (Action::Conflict, Reason::BothChanged),
            None => (Action::Conflict, Reason::NoHistory),
        },
    }
}

fn temp_dir() -> StrictPath {
    let dir = std::env::temp_dir().join(format!(
        "ludusavi-smart-sync-{}-{}",
        std::process::id(),
        Utc::now().timestamp_nanos_opt().unwrap_or_default()
    ));
    StrictPath::from(dir)
}

/// Compare the local backup folder with the cloud folder. Blocking: runs rclone.
pub fn plan(config: &Config) -> Result<(Target, Vec<Item>), String> {
    let mut target = Target::from_config(config)?;
    restore_displaced(&target.local);

    let tmp = temp_dir();
    tmp.create_dirs().map_err(|e| format!("{tmp:?}: {e}"))?;
    let fetched = fetch_cloud(config, &target, None, &tmp);
    let mut cloud = scan_folder(&tmp);
    _ = tmp.remove();
    fetched.map_err(|e| format!("{}\n{}", target.cloud_label(), describe_error(&e)))?;
    target.checksums = remote_has_checksums(config, &target);

    let mut local = scan_folder(&target.local);
    let state = target.load_state();

    let folders: BTreeSet<_> = local.keys().chain(cloud.keys()).cloned().collect();
    let mut items: Vec<Item> = folders
        .into_iter()
        .filter_map(|folder| {
            let l = local.remove(&folder);
            let c = cloud.remove(&folder);
            if c.is_none() && l.as_ref().is_some_and(|x| x.side == Side::NoMapping) {
                // Not a game's folder, and nothing in the cloud would go into it.
                return None;
            }
            let name = [&l, &c].into_iter().flatten().find_map(|x| x.name.clone());
            Some(Item::new(
                folder.clone(),
                name.unwrap_or_else(|| folder.clone()),
                l.map_or(Side::Missing, |x| x.side),
                c.map_or(Side::Missing, |x| x.side),
                state.get(&folder).map(|x| x.as_str()),
            ))
        })
        .collect();
    items.sort_by_key(|x| x.name.to_lowercase());
    Ok((target, items))
}

fn describe_error(e: &CommandError) -> String {
    match e {
        CommandError::Exited { code, stderr, .. } => {
            let detail = stderr
                .as_deref()
                .map(|s| {
                    s.lines()
                        .filter(|l| l.contains("ERROR") || l.contains("CRITICAL") || l.contains("Failed"))
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .filter(|s| !s.is_empty())
                .or_else(|| stderr.clone())
                .unwrap_or_default();
            format!("Rclone: {code}\n{detail}")
        }
        other => format!("{other:?}"),
    }
}

// ---------------------------------------------------------------- transfer

/// The plan says what each side held when the user saw it.
/// Fail if either side holds something else now, so that nothing newer is replaced.
fn ensure_unchanged(config: &Config, target: &Target, item: &Item) -> Result<(), String> {
    if read_side(&target.local.joined(&item.folder)).side != item.local {
        return Err(TRANSLATOR.smart_sync_changed_local());
    }
    let cloud = read_cloud_side(config, target, &item.folder).map_err(|e| describe_error(&e))?;
    if cloud != item.cloud {
        return Err(TRANSLATOR.smart_sync_changed_cloud());
    }
    Ok(())
}

/// First half of an upload: mark the cloud's copy as unfinished, then send every file except `mapping.yaml`.
fn upload_files(config: &Config, target: &Target, item: &Item, version: &Version) -> Result<(), String> {
    let local = target.local.joined(&item.folder);
    let cloud = target.cloud_game(&item.folder);

    let marker = Marker {
        incoming: version.id.clone(),
        replacing: item.cloud.version().map(|x| x.id.clone()),
    };
    let tmp = temp_dir();
    let staged = tmp.joined(MARKER);
    let marked = tmp
        .create_dirs()
        .and_then(|_| staged.write_with_content(&serde_yaml::to_string(&marker).unwrap_or_default()))
        .map_err(|e| format!("{tmp:?}: {e}"))
        .and_then(|_| {
            rclone(
                config,
                &[
                    "copyto",
                    &staged.render(),
                    &format!("{cloud}/{MARKER}"),
                    "--ignore-times",
                ],
            )
            .map_err(|e| describe_error(&e))
        });
    _ = tmp.remove();
    marked?;

    sync_files(config, target, &local.render(), &cloud, &[MAPPING, MARKER]).map_err(|e| describe_error(&e))
}

/// Second half of an upload: send `mapping.yaml`, verify the cloud's copy, then remove the marker.
fn upload_mapping(config: &Config, target: &Target, item: &Item) -> Result<(), String> {
    let local = target.local.joined(&item.folder);
    let cloud = target.cloud_game(&item.folder);

    // A backup made during the upload would leave the cloud with a mix of two versions.
    if read_side(&local).side != item.local {
        return Err(TRANSLATOR.smart_sync_changed_local());
    }
    rclone(
        config,
        &[
            "copyto",
            &local.joined(MAPPING).render(),
            &format!("{cloud}/{MAPPING}"),
            // Always copy: it is tiny, and its size and time can match the old one.
            "--ignore-times",
        ],
    )
    .map_err(|e| describe_error(&e))?;
    verify_files(config, &local.render(), &cloud)?;
    rclone(config, &["deletefile", &format!("{cloud}/{MARKER}")])
        .map(|_| ())
        .map_err(|e| describe_error(&e))
}

fn upload(config: &Config, target: &Target, item: &Item, version: &Version) -> Result<(), String> {
    if !latest_backup_is_valid(&target.local.joined(&item.folder)) {
        return Err(TRANSLATOR.smart_sync_invalid_local());
    }
    upload_files(config, target, item, version)?;
    upload_mapping(config, target, item)
}

/// `new` holds the download being prepared, and `old` the folder that it is replacing.
fn staging(local: &StrictPath, kind: &str) -> StrictPath {
    local.joined(STAGING).joined(kind)
}

/// Put `staged` where `folder` is. The previous folder is only deleted once the new one is in place.
fn replace_folder(staged: &StrictPath, folder: &StrictPath, displaced: &StrictPath) -> std::io::Result<()> {
    displaced.create_parent_dir()?;
    let (staged, folder, displaced) = (
        staged.as_std_path_buf()?,
        folder.as_std_path_buf()?,
        displaced.as_std_path_buf()?,
    );
    if displaced.exists() {
        // An earlier previous copy that could not be put back. Keep it.
        return Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            displaced.display().to_string(),
        ));
    }
    let had = folder.exists();
    if had {
        std::fs::rename(&folder, &displaced)?;
    }
    if let Err(e) = std::fs::rename(&staged, &folder) {
        if had {
            _ = std::fs::rename(&displaced, &folder);
        }
        return Err(e);
    }
    if had {
        _ = std::fs::remove_dir_all(&displaced);
    }
    Ok(())
}

/// Remove the staging folders that have nothing left in them.
fn remove_empty_staging(local: &StrictPath) {
    for dir in [staging(local, "new"), staging(local, "old"), local.joined(STAGING)] {
        if let Ok(dir) = dir.as_std_path_buf() {
            _ = std::fs::remove_dir(dir);
        }
    }
}

/// Clear what an unfinished download left. If Ludusavi was stopped while it replaced a game's folder,
/// put the previous one back.
fn restore_displaced(local: &StrictPath) {
    _ = staging(local, "new").remove();
    if let Ok(entries) = staging(local, "old").read_dir() {
        for entry in entries.flatten() {
            let home = local.joined(entry.file_name().to_string_lossy());
            if home.exists() {
                // The new folder got into place, so this one was about to be deleted.
                _ = std::fs::remove_dir_all(entry.path());
            } else if let Ok(home) = home.as_std_path_buf() {
                _ = std::fs::rename(entry.path(), home);
            }
        }
    }
    remove_empty_staging(local);
}

fn download(config: &Config, target: &Target, item: &Item) -> Result<(), String> {
    let local = target.local.joined(&item.folder);
    let cloud = target.cloud_game(&item.folder);
    let staged = staging(&target.local, "new").joined(&item.folder);

    let result = (|| {
        _ = staged.remove();
        staged.create_dirs().map_err(|e| format!("{staged:?}: {e}"))?;
        if target.checksums && local.is_dir() {
            // Start from this PC's copy, so that files with the same checksum are not downloaded again.
            rclone(
                config,
                &[
                    "copy",
                    &local.render(),
                    &staged.render(),
                    &format!("--exclude=/{MARKER}"),
                ],
            )
            .map_err(|e| describe_error(&e))?;
        }
        sync_files(config, target, &cloud, &staged.render(), &[MARKER]).map_err(|e| describe_error(&e))?;
        verify_files(config, &cloud, &staged.render())?;
        if read_side(&staged).side != item.cloud {
            return Err(TRANSLATOR.smart_sync_changed_cloud());
        }
        if !latest_backup_is_valid(&staged) {
            return Err(TRANSLATOR.smart_sync_invalid_cloud());
        }
        // The download took a while, and the swap below replaces this PC's copy.
        ensure_unchanged(config, target, item)?;
        replace_folder(&staged, &local, &staging(&target.local, "old").joined(&item.folder))
            .map_err(|e| format!("{}: {e}", local.render()))
    })();

    _ = staged.remove();
    remove_empty_staging(&target.local);
    result
}

/// Transfer one game and remember its version. Blocking: runs rclone.
pub fn transfer(config: &Config, target: &Target, item: &Item) -> Result<(), String> {
    let (source, upload_it) = match item.action() {
        Action::Upload => (&item.local, true),
        Action::Download => (&item.cloud, false),
        _ => return Ok(()),
    };
    // An unfinished or unreadable copy is never the one that gets copied.
    let Side::Complete(version) = source else {
        return Err(item.reason.describe());
    };
    if Target::from_config(config).map(|x| x.key()) != Ok(target.key()) {
        return Err(TRANSLATOR.smart_sync_settings_changed());
    }
    ensure_unchanged(config, target, item)?;
    if upload_it {
        upload(config, target, item, version)?;
    } else {
        download(config, target, item)?;
    }
    target.record(&item.folder, version);
    Ok(())
}

/// Remember games that are already the same on both sides.
pub fn record_in_sync(target: &Target, items: &[Item]) {
    let mut file = load_state_file();
    let pair = file.versions.entry(target.key()).or_default();
    let mut changed = false;
    for item in items.iter().filter(|x| x.planned == Action::InSync) {
        if let Some(version) = item.local.version()
            && pair.get(&item.folder) != Some(&version.id)
        {
            pair.insert(item.folder.clone(), version.id.clone());
            changed = true;
        }
    }
    if changed {
        save_state_file(&file);
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;

    /// One full backup holding one save file with this content.
    fn mapping_yaml(name: &str, day: u32, content: &str) -> String {
        format!(
            "---\nname: {name}\ndrives:\n  drive-0: \"\"\nbackups:\n  - name: \".\"\n    when: \"2026-01-{day:02}T00:00:00Z\"\n    os: linux\n    files:\n      /saves/{name}.sav:\n        hash: {}\n        size: {}\n",
            sha1(content.to_string()),
            content.len(),
        )
    }

    fn save_file(root: &Path, name: &str) -> PathBuf {
        root.join(name).join("drive-0/saves").join(format!("{name}.sav"))
    }

    fn set_time(file: &Path, seconds: u64) {
        let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_767_225_600 + seconds);
        std::fs::File::options()
            .write(true)
            .open(file)
            .unwrap()
            .set_modified(time)
            .unwrap();
    }

    /// Write a game's backup folder, laid out as Ludusavi does.
    /// Each side's files get their own modification time, as backups made on different PCs would.
    fn game(root: &Path, name: &str, day: u32, content: &str) {
        let save = save_file(root, name);
        let mapping = root.join(name).join(MAPPING);
        std::fs::create_dir_all(save.parent().unwrap()).unwrap();
        std::fs::write(&mapping, mapping_yaml(name, day, content)).unwrap();
        std::fs::write(&save, content).unwrap();
        for file in [&mapping, &save] {
            set_time(file, day as u64 * 86_400 + root.as_os_str().len() as u64);
        }
    }

    fn side(root: &Path, name: &str) -> Side {
        read_side(&StrictPath::from(root.join(name))).side
    }

    fn version(root: &Path, name: &str) -> Version {
        side(root, name).version().unwrap().clone()
    }

    /// A version that only exists in this test.
    fn complete(id: &str) -> Side {
        Side::Complete(Version {
            id: id.to_string(),
            when: None,
        })
    }

    fn interrupted(mapping: Option<&str>, incoming: &str, replacing: Option<&str>) -> Side {
        Side::Interrupted {
            mapping: mapping.map(|id| Version {
                id: id.to_string(),
                when: None,
            }),
            marker: Marker {
                incoming: incoming.to_string(),
                replacing: replacing.map(|x| x.to_string()),
            },
        }
    }

    #[test]
    fn decisions() {
        let (one, two, three) = (complete("1"), complete("2"), complete("3"));
        let cases = [
            (&one, &Side::Missing, None, Action::Upload, Reason::OnlyLocal),
            (&Side::Missing, &one, None, Action::Download, Reason::OnlyCloud),
            (&one, &one, None, Action::InSync, Reason::Same),
            (&two, &one, Some("1"), Action::Upload, Reason::LocalChanged),
            (&one, &two, Some("1"), Action::Download, Reason::CloudChanged),
            (&two, &three, Some("1"), Action::Conflict, Reason::BothChanged),
            (&two, &three, None, Action::Conflict, Reason::NoHistory),
        ];
        for (local, cloud, last, action, reason) in cases {
            assert_eq!(decide(local, cloud, last), (action, reason), "{local:?} | {cloud:?}");
        }
    }

    #[test]
    fn unreadable_copies_are_never_replaced_or_copied() {
        let broken = Side::Unreadable("mapping.yaml: bad".to_string());
        for other in [Side::Missing, complete("1"), interrupted(None, "1", None)] {
            assert_eq!(
                decide(&broken, &other, Some("1")),
                (Action::Blocked, Reason::LocalUnreadable)
            );
            assert_eq!(
                decide(&Side::NoMapping, &other, Some("1")),
                (Action::Blocked, Reason::LocalNoMapping)
            );
        }
        for other in [Side::Missing, complete("1")] {
            assert_eq!(
                decide(&other, &broken, Some("1")),
                (Action::Blocked, Reason::CloudUnreadable)
            );
        }

        let item = Item::new("x".into(), "x".into(), broken, complete("1"), None);
        assert!(!item.transfers());
        assert_eq!(item.problem(), Some("mapping.yaml: bad"));
    }

    #[test]
    fn interrupted_upload_is_only_finished_by_the_same_upload() {
        let resume = (Action::Upload, Reason::ResumeUpload);
        let ask = (Action::Conflict, Reason::CloudInterrupted);

        // The PC that was uploading version 2 over version 1.
        assert_eq!(
            decide(&complete("2"), &interrupted(Some("1"), "2", Some("1")), None),
            resume
        );
        // Same, but `mapping.yaml` had already been sent.
        assert_eq!(
            decide(&complete("2"), &interrupted(Some("2"), "2", Some("1")), None),
            resume
        );
        // Same, for a game that was not in the cloud before.
        assert_eq!(decide(&complete("2"), &interrupted(None, "2", None), None), resume);
        // A PC that still has version 1, which matches the cloud's `mapping.yaml`.
        assert_eq!(
            decide(&complete("1"), &interrupted(Some("1"), "2", Some("1")), Some("1")),
            ask
        );
        // The uploading PC made another backup since.
        assert_eq!(
            decide(&complete("3"), &interrupted(Some("1"), "2", Some("1")), None),
            ask
        );
        // Something else changed the cloud's `mapping.yaml` since.
        assert_eq!(
            decide(&complete("2"), &interrupted(Some("9"), "2", Some("1")), None),
            ask
        );
        // A PC without the game can't download an unfinished copy.
        assert_eq!(
            decide(&Side::Missing, &interrupted(Some("1"), "2", Some("1")), None),
            (Action::Blocked, Reason::CloudInterrupted)
        );

        // The unfinished copy can be replaced, but never downloaded.
        let item = Item::new(
            "x".into(),
            "x".into(),
            complete("1"),
            interrupted(Some("1"), "2", Some("1")),
            Some("1"),
        );
        assert_eq!(item.choices(), &[Choice::Local, Choice::Skip]);
        assert!(!item.transfers());

        // A copy that a full download took from an unfinished cloud copy.
        let local = interrupted(Some("1"), "2", Some("1"));
        assert_eq!(
            decide(&local, &complete("2"), None),
            (Action::Conflict, Reason::LocalInterrupted)
        );
        assert_eq!(
            decide(&local, &Side::Missing, None),
            (Action::Blocked, Reason::LocalInterrupted)
        );
        let item = Item::new("x".into(), "x".into(), local, complete("2"), None);
        assert_eq!(item.choices(), &[Choice::Cloud, Choice::Skip]);
    }

    #[test]
    fn conflicts_default_to_skip() {
        let mut item = Item::new("x".into(), "x".into(), complete("2"), complete("3"), None);
        assert_eq!(item.planned, Action::Conflict);
        assert_eq!(item.choice, Some(Choice::Skip));
        assert_eq!(item.action(), Action::Skip);
        assert!(!item.transfers());
        assert_eq!(item.choices(), Choice::ALL);

        item.choice = Some(Choice::Cloud);
        assert_eq!(item.action(), Action::Download);
        item.choice = Some(Choice::Local);
        assert_eq!(item.action(), Action::Upload);
    }

    #[test]
    fn same_backup_time_with_different_files_is_a_different_version() {
        let dir = tempfile::tempdir().unwrap();
        let (local, cloud) = (dir.path().join("local"), dir.path().join("cloud"));
        game(&local, "A", 1, "one");
        game(&cloud, "A", 1, "two");

        let (l, c) = (version(&local, "A"), version(&cloud, "A"));
        assert_eq!(l.when, c.when);
        assert_ne!(l.id, c.id);
        assert_eq!(
            decide(&side(&local, "A"), &side(&cloud, "A"), None),
            (Action::Conflict, Reason::NoHistory)
        );

        // The same backup is the same version, whatever the file's own time is.
        game(&cloud, "A", 1, "one");
        assert_eq!(
            decide(&side(&local, "A"), &side(&cloud, "A"), None),
            (Action::InSync, Reason::Same)
        );
    }

    #[test]
    fn folders_are_read_as_what_they_hold() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();

        game(root, "ok", 1, "x");
        assert!(matches!(side(root, "ok"), Side::Complete(_)));

        // Invalid YAML.
        game(root, "broken", 1, "x");
        std::fs::write(root.join("broken").join(MAPPING), "bad: [").unwrap();
        assert!(matches!(side(root, "broken"), Side::Unreadable(_)));

        // Valid YAML that is not a mapping, and a file cut short.
        for content in ["bad: 1", ""] {
            std::fs::write(root.join("broken").join(MAPPING), content).unwrap();
            assert!(matches!(side(root, "broken"), Side::Unreadable(_)), "{content:?}");
        }

        game(root, "no-mapping", 1, "x");
        std::fs::remove_file(root.join("no-mapping").join(MAPPING)).unwrap();
        assert_eq!(side(root, "no-mapping"), Side::NoMapping);

        std::fs::create_dir_all(root.join("empty/drive-0")).unwrap();
        assert_eq!(side(root, "empty"), Side::Missing);
        assert_eq!(side(root, "absent"), Side::Missing);

        game(root, "marked", 1, "x");
        std::fs::write(root.join("marked").join(MARKER), "incoming: abc\nreplacing: def\n").unwrap();
        let Side::Interrupted { mapping, marker } = side(root, "marked") else {
            panic!("the marker should make the copy unfinished");
        };
        assert_eq!(mapping.map(|x| x.when), Some(version(root, "ok").when));
        assert_eq!(
            marker,
            Marker {
                incoming: "abc".to_string(),
                replacing: Some("def".to_string()),
            }
        );

        let found = scan_folder(&StrictPath::from(root.to_path_buf()));
        assert_eq!(
            found.keys().map(|x| x.as_str()).collect::<Vec<_>>(),
            vec!["broken", "marked", "no-mapping", "ok"]
        );
    }

    #[test]
    fn replacing_a_folder_keeps_the_previous_one_until_the_new_one_is_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let local = StrictPath::from(dir.path().to_path_buf());
        let read = |path: &str| std::fs::read_to_string(dir.path().join(path)).ok();
        let (staged, folder, displaced) = (
            staging(&local, "new").joined("A"),
            local.joined("A"),
            staging(&local, "old").joined("A"),
        );

        game(dir.path(), "A", 1, "previous");

        // Nothing was prepared: the previous folder is put back.
        assert!(replace_folder(&staged, &folder, &displaced).is_err());
        assert_eq!(read("A/drive-0/saves/A.sav").as_deref(), Some("previous"));

        game(&dir.path().join(STAGING).join("new"), "A", 2, "new");
        replace_folder(&staged, &folder, &displaced).unwrap();
        assert_eq!(read("A/drive-0/saves/A.sav").as_deref(), Some("new"));
        remove_empty_staging(&local);
        assert!(!dir.path().join(STAGING).exists());

        // Stopped between moving the previous folder away and moving the new one in.
        game(&dir.path().join(STAGING).join("new"), "A", 3, "newer");
        std::fs::create_dir_all(dir.path().join(STAGING).join("old")).unwrap();
        std::fs::rename(dir.path().join("A"), dir.path().join(STAGING).join("old/A")).unwrap();
        restore_displaced(&local);
        assert_eq!(read("A/drive-0/saves/A.sav").as_deref(), Some("new"));
        assert!(!dir.path().join(STAGING).exists());
    }

    // ------------------------------------------------------------ with real Rclone
    //
    // Run with: `cargo test --lib smart_sync -- --ignored`
    // Env: SMART_SYNC_TEST_REMOTE (default `:local`), SMART_SYNC_TEST_CLOUD (default: a temp folder),
    // SMART_SYNC_TEST_RCLONE (default `rclone`). Each test purges its cloud folder at the end.

    static LAB: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// A cloud folder and any number of PCs that sync with it.
    struct Lab {
        base: PathBuf,
        rclone: String,
        remote: String,
        cloud: String,
        seeds: std::cell::Cell<u32>,
        // The app folder (where the last synced versions are kept) is global.
        _guard: std::sync::MutexGuard<'static, ()>,
    }

    impl Lab {
        fn new(name: &str) -> Self {
            let guard = LAB.lock().unwrap_or_else(|e| e.into_inner());
            let base = std::env::temp_dir().join(format!("smart-sync-{name}-{}", std::process::id()));
            _ = std::fs::remove_dir_all(&base);
            std::fs::create_dir_all(&base).unwrap();
            *crate::prelude::CONFIG_DIR.lock().unwrap() = Some(base.join("app"));
            Self {
                rclone: std::env::var("SMART_SYNC_TEST_RCLONE").unwrap_or("rclone".to_string()),
                remote: std::env::var("SMART_SYNC_TEST_REMOTE").unwrap_or(":local".to_string()),
                cloud: std::env::var("SMART_SYNC_TEST_CLOUD")
                    .map(|x| format!("{x}/{name}"))
                    .unwrap_or(base.join("cloud").to_string_lossy().to_string()),
                seeds: Default::default(),
                base,
                _guard: guard,
            }
        }

        fn cloud_url(&self) -> String {
            format!("{}:{}", self.remote, self.cloud)
        }

        fn try_rclone(&self, args: &[&str]) -> Result<String, String> {
            let out = std::process::Command::new(&self.rclone).args(args).output().unwrap();
            if out.status.success() {
                Ok(String::from_utf8_lossy(&out.stdout).to_string())
            } else {
                Err(String::from_utf8_lossy(&out.stderr).to_string())
            }
        }

        fn rclone(&self, args: &[&str]) -> String {
            self.try_rclone(args).unwrap_or_else(|e| panic!("rclone {args:?}: {e}"))
        }

        /// A PC's backup folder and its settings.
        fn pc(&self, name: &str) -> (PathBuf, Config) {
            use crate::cloud::Remote;

            let local = self.base.join(name);
            std::fs::create_dir_all(&local).unwrap();
            let mut config = Config::default();
            config.apps.rclone.path = StrictPath::new(self.rclone.clone());
            config.cloud.remote = Some(Remote::Custom {
                id: self.remote.clone(),
            });
            config.cloud.path = self.cloud.clone();
            config.backup.path = StrictPath::from(local.clone());
            (local, config)
        }

        /// Add or replace files in the cloud, as some other PC or program would.
        fn put_in_cloud(&self, write: impl FnOnce(&Path)) {
            self.seeds.set(self.seeds.get() + 1);
            let seed = self.base.join(format!("seed-{}", self.seeds.get()));
            std::fs::create_dir_all(&seed).unwrap();
            write(&seed);
            self.rclone(&["copy", seed.to_str().unwrap(), &self.cloud_url(), "--ignore-times"]);
        }

        fn cloud_file(&self, path: &str) -> String {
            self.rclone(&["cat", &format!("{}/{path}", self.cloud_url())])
        }

        fn cloud_save(&self, name: &str) -> String {
            self.cloud_file(&format!("{name}/drive-0/saves/{name}.sav"))
        }

        fn cloud_listing(&self, folder: &str) -> String {
            self.rclone(&["lsf", "-R", &format!("{}/{folder}", self.cloud_url())])
        }
    }

    impl Drop for Lab {
        fn drop(&mut self) {
            _ = self.try_rclone(&["purge", &self.cloud_url()]);
            _ = std::fs::remove_dir_all(&self.base);
        }
    }

    fn local_save(local: &Path, name: &str) -> String {
        std::fs::read_to_string(save_file(local, name)).unwrap()
    }

    fn get(items: &[Item], folder: &str) -> Item {
        items.iter().find(|x| x.folder == folder).unwrap().clone()
    }

    fn planned(config: &Config, folder: &str) -> (Target, Item) {
        let (target, items) = plan(config).unwrap();
        record_in_sync(&target, &items);
        let item = get(&items, folder);
        (target, item)
    }

    /// Plan and transfer, as pressing Start without changing anything does.
    fn sync(config: &Config) -> Vec<Item> {
        let (target, items) = plan(config).unwrap();
        record_in_sync(&target, &items);
        for item in items.iter().filter(|x| x.transfers()) {
            transfer(config, &target, item).unwrap_or_else(|e| panic!("{}: {e}", item.folder));
        }
        items
    }

    fn remember(config: &Config, folder: &str, version: &Version) {
        Target::from_config(config).unwrap().record(folder, version);
    }

    #[test]
    #[ignore]
    fn end_to_end() {
        let lab = Lab::new("e2e");
        let (local, config) = lab.pc("pc");
        let scratch = lab.base.join("scratch");

        // This PC.
        game(&local, "A", 1, "A-local");
        game(&local, "C", 1, "C-same");
        game(&local, "D", 2, "D-local-v2");
        game(&local, "E", 1, "E-local-v1");
        game(&local, "F", 2, "F-local");
        game(&local, "G", 3, "G-local");
        // Cloud.
        lab.put_in_cloud(|seed| {
            game(seed, "B", 1, "B-cloud");
            game(seed, "C", 1, "C-same");
            game(seed, "D", 1, "D-cloud-v1");
            std::fs::write(seed.join("D").join("stale.dat"), "old").unwrap();
            game(seed, "E", 2, "E-cloud-v2");
            game(seed, "F", 3, "F-cloud");
            game(seed, "G", 2, "G-cloud");
        });

        // History: D, E and G were last synced when both sides had the backup from day 1.
        game(&scratch, "D", 1, "D-cloud-v1");
        game(&scratch, "G", 1, "G-v1");
        remember(&config, "D", &version(&scratch, "D"));
        remember(&config, "E", &version(&local, "E"));
        remember(&config, "G", &version(&scratch, "G"));

        let (target, mut items) = plan(&config).unwrap();
        let expect = [
            ("A", Action::Upload, Reason::OnlyLocal),
            ("B", Action::Download, Reason::OnlyCloud),
            ("C", Action::InSync, Reason::Same),
            ("D", Action::Upload, Reason::LocalChanged),
            ("E", Action::Download, Reason::CloudChanged),
            // Conflicts are skipped until the user picks a copy.
            ("F", Action::Skip, Reason::NoHistory),
            ("G", Action::Skip, Reason::BothChanged),
        ];
        for (f, action, reason) in expect {
            let item = get(&items, f);
            assert_eq!((item.action(), item.reason), (action, reason), "{f}");
        }
        // The user keeps the cloud's copy of both, which for G is the older one.
        for f in ["F", "G"] {
            items.iter_mut().find(|x| x.folder == f).unwrap().choice = Some(Choice::Cloud);
        }

        record_in_sync(&target, &items);
        for item in items.iter().filter(|x| x.transfers()) {
            transfer(&config, &target, item).unwrap_or_else(|e| panic!("{}: {e}", item.folder));
        }

        assert_eq!(lab.cloud_save("A"), "A-local");
        assert_eq!(local_save(&local, "B"), "B-cloud");
        assert_eq!(lab.cloud_save("D"), "D-local-v2");
        let d_listing = lab.cloud_listing("D");
        assert!(
            !d_listing.contains("stale.dat") && !d_listing.contains(MARKER),
            "D in the cloud should match this PC: {d_listing}"
        );
        assert_eq!(local_save(&local, "E"), "E-cloud-v2");
        assert_eq!(local_save(&local, "F"), "F-cloud");
        assert_eq!(local_save(&local, "G"), "G-cloud");
        assert!(!local.join(STAGING).exists(), "nothing should be left of the downloads");

        // A second run finds nothing to do.
        for item in sync(&config) {
            assert_eq!(item.action(), Action::InSync, "{} second run", item.folder);
        }

        // Deleting a game on this PC never deletes it from the cloud: it's offered for download.
        std::fs::remove_dir_all(local.join("A")).unwrap();
        assert_eq!(planned(&config, "A").1.action(), Action::Download);
        assert_eq!(lab.cloud_save("A"), "A-local");

        // Back up a game again on this PC: only that game is uploaded.
        game(&local, "C", 5, "C-local-v5");
        let (_, after_backup) = plan(&config).unwrap();
        assert_eq!(get(&after_backup, "C").action(), Action::Upload);
        assert_eq!(
            after_backup.iter().filter(|x| x.transfers()).count(),
            2,
            "only A (missing here) and C should transfer"
        );
    }

    /// The plan is only carried out for a game if both sides are still what the user saw.
    #[test]
    #[ignore]
    fn game_changed_after_the_comparison_is_not_replaced() {
        let lab = Lab::new("changed");
        let (local, config) = lab.pc("pc");

        game(&local, "A", 1, "A-here");
        game(&local, "B", 1, "B-v1");
        remember(&config, "B", &version(&local, "B"));
        lab.put_in_cloud(|seed| game(seed, "B", 2, "B-cloud-v2"));

        let (target, items) = plan(&config).unwrap();
        let (a, b) = (get(&items, "A"), get(&items, "B"));
        assert_eq!((a.action(), a.reason), (Action::Upload, Reason::OnlyLocal));
        assert_eq!((b.action(), b.reason), (Action::Download, Reason::CloudChanged));

        // Before the user presses Start, another PC uploads a newer backup of A,
        // and this PC makes a new backup of B.
        lab.put_in_cloud(|seed| game(seed, "A", 9, "A-other-pc"));
        game(&local, "B", 3, "B-here-v3");

        assert_eq!(
            transfer(&config, &target, &a),
            Err(TRANSLATOR.smart_sync_changed_cloud())
        );
        assert_eq!(
            transfer(&config, &target, &b),
            Err(TRANSLATOR.smart_sync_changed_local())
        );
        assert_eq!(lab.cloud_save("A"), "A-other-pc");
        assert_eq!(local_save(&local, "A"), "A-here");
        assert_eq!(lab.cloud_save("B"), "B-cloud-v2");
        assert_eq!(local_save(&local, "B"), "B-here-v3");

        // The next comparison asks about both.
        let (_, items) = plan(&config).unwrap();
        assert_eq!(get(&items, "A").reason, Reason::NoHistory);
        assert_eq!(get(&items, "B").reason, Reason::BothChanged);
        assert!(items.iter().all(|x| !x.transfers()));
    }

    /// A folder whose `mapping.yaml` can't be read is not taken for a missing game.
    #[test]
    #[ignore]
    fn game_with_unreadable_mapping_is_not_replaced() {
        let lab = Lab::new("unreadable");
        let (local, config) = lab.pc("pc");

        // Unique data here, with a damaged `mapping.yaml` or none at all.
        game(&local, "A", 2, "A-unique");
        std::fs::write(local.join("A").join(MAPPING), "bad: [").unwrap();
        game(&local, "B", 2, "B-unique");
        std::fs::remove_file(local.join("B").join(MAPPING)).unwrap();
        // A folder that is not a game's and has no counterpart in the cloud is none of our business.
        std::fs::create_dir_all(local.join("notes")).unwrap();
        std::fs::write(local.join("notes/todo.txt"), "x").unwrap();
        // A good copy here, with a damaged `mapping.yaml` in the cloud.
        game(&local, "C", 2, "C-here");
        lab.put_in_cloud(|seed| {
            game(seed, "A", 1, "A-old");
            game(seed, "B", 1, "B-old");
            game(seed, "C", 1, "C-cloud");
            std::fs::write(seed.join("C").join(MAPPING), "bad: [").unwrap();
        });

        let (target, items) = plan(&config).unwrap();
        assert_eq!(items.len(), 3);
        for (f, reason) in [
            ("A", Reason::LocalUnreadable),
            ("B", Reason::LocalNoMapping),
            ("C", Reason::CloudUnreadable),
        ] {
            let item = get(&items, f);
            assert_eq!((item.action(), item.reason), (Action::Blocked, reason), "{f}");
            assert!(!item.transfers());
            assert_eq!(transfer(&config, &target, &item), Ok(()));
        }
        assert!(get(&items, "A").problem().is_some());
        assert!(get(&items, "C").problem().is_some());

        assert_eq!(local_save(&local, "A"), "A-unique");
        assert_eq!(local_save(&local, "B"), "B-unique");
        assert_eq!(lab.cloud_save("A"), "A-old");
        assert_eq!(lab.cloud_save("C"), "C-cloud");
    }

    /// Backups made at the same time with different files are not the same backup.
    #[test]
    #[ignore]
    fn same_backup_time_with_different_files_is_not_in_sync() {
        let lab = Lab::new("same-time");
        let (local, config) = lab.pc("pc");

        game(&local, "A", 1, "one");
        lab.put_in_cloud(|seed| game(seed, "A", 1, "two"));

        let (_, item) = planned(&config, "A");
        assert_eq!(item.local.when(), item.cloud.when());
        assert_eq!((item.planned, item.reason), (Action::Conflict, Reason::NoHistory));
        assert!(!item.transfers());
    }

    /// A file that has the same size and time on both sides, but other content, is still copied.
    #[test]
    #[ignore]
    fn stale_file_with_same_size_and_time_is_replaced() {
        let lab = Lab::new("stale");
        let (local, config) = lab.pc("pc");
        let scratch = lab.base.join("scratch");

        // A is newer here, and B is newer in the cloud.
        game(&local, "A", 2, "new");
        game(&local, "B", 1, "old");
        game(&scratch, "A", 1, "old");
        game(&scratch, "B", 2, "new");
        for root in [&local, &scratch] {
            for name in ["A", "B"] {
                set_time(&save_file(root, name), 0);
            }
        }
        lab.put_in_cloud(|seed| {
            for name in ["A", "B"] {
                std::fs::create_dir_all(save_file(seed, name).parent().unwrap()).unwrap();
                std::fs::copy(scratch.join(name).join(MAPPING), seed.join(name).join(MAPPING)).unwrap();
                std::fs::copy(save_file(&scratch, name), save_file(seed, name)).unwrap();
                set_time(&save_file(seed, name), 0);
            }
        });
        remember(&config, "A", &version(&scratch, "A"));
        remember(&config, "B", &version(&local, "B"));

        let items = sync(&config);
        assert_eq!(get(&items, "A").action(), Action::Upload);
        assert_eq!(get(&items, "B").action(), Action::Download);
        assert_eq!(lab.cloud_save("A"), "new");
        assert_eq!(local_save(&local, "B"), "new");

        for item in sync(&config) {
            assert_eq!(item.action(), Action::InSync, "{} second run", item.folder);
        }
    }

    /// While an upload is unfinished, no PC takes the cloud's copy for a complete one.
    #[test]
    #[ignore]
    fn interrupted_upload_is_not_in_sync_on_other_pcs() {
        let lab = Lab::new("interrupted");
        let (a, config_a) = lab.pc("a");
        let (c, config_c) = lab.pc("c");
        let (_, config_d) = lab.pc("d");

        // PCs A and C and the cloud all have the first backup.
        game(&a, "X", 1, "v1");
        sync(&config_a);
        assert_eq!(get(&sync(&config_c), "X").reason, Reason::OnlyCloud);
        assert_eq!(planned(&config_c, "X").1.action(), Action::InSync);

        // PC A makes a second backup and uploads it,
        // but is cut off after the files and before `mapping.yaml`.
        game(&a, "X", 2, "v2 is longer");
        let (target_a, item) = planned(&config_a, "X");
        assert_eq!((item.action(), item.reason), (Action::Upload, Reason::LocalChanged));
        upload_files(&config_a, &target_a, &item, &version(&a, "X")).unwrap();
        assert_eq!(lab.cloud_save("X"), "v2 is longer");
        assert_eq!(lab.cloud_file("X/mapping.yaml"), mapping_yaml("X", 1, "v1"));

        // PC C still has the first backup, like the cloud's `mapping.yaml` says.
        let (target_c, item) = planned(&config_c, "X");
        assert_eq!(
            (item.planned, item.reason),
            (Action::Conflict, Reason::CloudInterrupted)
        );
        assert_eq!(item.choices(), &[Choice::Local, Choice::Skip]);
        assert!(!item.transfers());
        assert_eq!(transfer(&config_c, &target_c, &item), Ok(()));
        assert_eq!(local_save(&c, "X"), "v1");

        // PC D has nothing, and can't take the unfinished copy.
        let (_, item) = planned(&config_d, "X");
        assert_eq!(
            (item.action(), item.reason),
            (Action::Blocked, Reason::CloudInterrupted)
        );

        // PC A finishes its upload the next time.
        let items = sync(&config_a);
        assert_eq!(get(&items, "X").reason, Reason::ResumeUpload);
        assert_eq!(lab.cloud_file("X/mapping.yaml"), mapping_yaml("X", 2, "v2 is longer"));
        assert!(!lab.cloud_listing("X").contains(MARKER));

        // Now the others get it.
        assert_eq!(get(&sync(&config_c), "X").reason, Reason::CloudChanged);
        assert_eq!(local_save(&c, "X"), "v2 is longer");
        assert_eq!(get(&sync(&config_d), "X").reason, Reason::OnlyCloud);
    }

    /// If PC A never comes back, a PC with a complete copy can replace the unfinished one.
    #[test]
    #[ignore]
    fn interrupted_upload_can_be_replaced_from_another_pc() {
        let lab = Lab::new("replaced");
        let (a, config_a) = lab.pc("a");
        let (_, config_c) = lab.pc("c");

        game(&a, "X", 1, "v1");
        sync(&config_a);
        sync(&config_c);
        game(&a, "X", 2, "v2 is longer");
        let (target_a, item) = planned(&config_a, "X");
        upload_files(&config_a, &target_a, &item, &version(&a, "X")).unwrap();

        let (target_c, mut item) = planned(&config_c, "X");
        item.choice = Some(Choice::Local);
        transfer(&config_c, &target_c, &item).unwrap();
        assert_eq!(lab.cloud_save("X"), "v1");
        assert!(!lab.cloud_listing("X").contains(MARKER));
        assert_eq!(planned(&config_c, "X").1.action(), Action::InSync);

        // PC A's newer backup is still there, and is uploaded the next time.
        let items = sync(&config_a);
        assert_eq!(get(&items, "X").reason, Reason::LocalChanged);
        assert_eq!(lab.cloud_save("X"), "v2 is longer");
    }

    /// A copy whose latest backup is missing files does not replace a good one.
    #[test]
    #[ignore]
    fn copy_with_missing_files_does_not_replace_the_other_side() {
        let lab = Lab::new("invalid");
        let (local, config) = lab.pc("pc");

        // A is newer in the cloud and B is newer here, but both newer copies lack their save file.
        game(&local, "A", 1, "A-here");
        remember(&config, "A", &version(&local, "A"));
        game(&local, "B", 1, "B-v1");
        lab.put_in_cloud(|seed| {
            game(seed, "A", 2, "A-cloud");
            std::fs::remove_file(save_file(seed, "A")).unwrap();
            game(seed, "B", 1, "B-v1");
        });
        remember(&config, "B", &version(&local, "B"));
        game(&local, "B", 2, "B-v2");
        std::fs::remove_file(save_file(&local, "B")).unwrap();

        let (target, items) = plan(&config).unwrap();
        let (a, b) = (get(&items, "A"), get(&items, "B"));
        assert_eq!((a.action(), a.reason), (Action::Download, Reason::CloudChanged));
        assert_eq!((b.action(), b.reason), (Action::Upload, Reason::LocalChanged));

        assert_eq!(
            transfer(&config, &target, &a),
            Err(TRANSLATOR.smart_sync_invalid_cloud())
        );
        assert_eq!(local_save(&local, "A"), "A-here");
        assert_eq!(version(&local, "A"), a.local.version().unwrap().clone());
        assert!(!local.join(STAGING).exists());

        assert_eq!(
            transfer(&config, &target, &b),
            Err(TRANSLATOR.smart_sync_invalid_local())
        );
        assert_eq!(lab.cloud_save("B"), "B-v1");
        assert!(!lab.cloud_listing("B").contains(MARKER));
    }
}
