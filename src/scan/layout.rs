mod record;

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    io::Write,
};

use chrono::{Datelike, Timelike};

use crate::{
    path::{StagedFile, StrictPath},
    prelude::{AnyError, Error, INVALID_FILE_CHARS},
    resource::{
        config::{
            BackupFormat, BackupFormats, RedirectConfig, Retention, ToggledPaths, ToggledRegistry, ZipCompression,
        },
        manifest::Os,
    },
    scan::{
        BackupError, BackupId, BackupInfo, ScanChange, ScanInfo, ScanKind, ScannedFile, game_file_target,
        prepare_backup_target, registry, semantic,
    },
};

#[cfg_attr(not(target_os = "windows"), allow(unused))]
use crate::scan::ScannedRegistry;

const SAFE: &str = "_";
const SOLO: &str = ".";

fn fail_active_registry(scan: &ScanInfo, backup_info: &mut BackupInfo, error: &str) {
    for (key, scanned) in &scan.found_registry_keys {
        if !scanned.all_ignored()
            && matches!(
                scanned.change,
                ScanChange::New | ScanChange::Different | ScanChange::Same
            )
        {
            backup_info
                .failed_registry
                .insert(key.clone(), BackupError::Raw(error.to_string()));
        }
    }
}

#[derive(Default)]
struct PlannedRegistry {
    serialized: Option<String>,
    failed: HashMap<registry::RegistryItem, BackupError>,
}

impl PlannedRegistry {
    fn read(#[cfg_attr(not(target_os = "windows"), allow(unused))] scan: &ScanInfo) -> Self {
        #[cfg(target_os = "windows")]
        {
            let mut hives = registry::Hives::default();
            let failed = hives
                .back_up(&scan.game_name, &scan.found_registry_keys)
                .err()
                .unwrap_or_default();
            let serialized = (failed.is_empty() && !hives.is_empty()).then(|| hives.serialize(registry::Format::Reg));
            Self { serialized, failed }
        }
        #[cfg(not(target_os = "windows"))]
        {
            Self::default()
        }
    }

    fn sha1(&self) -> Option<String> {
        self.serialized.clone().map(crate::prelude::sha1)
    }

    fn is_failed(&self) -> bool {
        !self.failed.is_empty()
    }
}

enum BackupPlan {
    None,
    Ready { backup: Backup, registry: PlannedRegistry },
    Failed(BackupInfo),
}

macro_rules! some_or_continue {
    ($maybe:expr) => {
        match $maybe {
            None => continue,
            Some(x) => x,
        }
    };
}

fn encode_base64_for_folder(name: &str) -> String {
    use base64::prelude::*;

    BASE64_STANDARD.encode(name).replace('/', SAFE)
}

pub fn escape_folder_name(name: &str) -> String {
    let mut escaped = String::from(name);

    // Technically, dots should be fine as long as the folder name isn't
    // exactly `.` or `..`. However, leading dots will often cause items
    // to be hidden by default, which could be confusing for users, so we
    // escape those. And Windows Explorer has a fun bug where, if you try
    // to open a folder whose name ends with a dot, then it will say that
    // the folder no longer exists at that location, so we also escape dots
    // at the end of the name. The combination of these two rules also
    // happens to cover the `.` and `..` cases.
    if escaped.starts_with('.') {
        escaped.replace_range(..1, SAFE);
    }
    if escaped.ends_with('.') {
        escaped.replace_range(escaped.len() - 1.., SAFE);
    }

    escaped.replace(INVALID_FILE_CHARS, SAFE)
}

pub struct LatestBackup {
    pub scan: ScanInfo,
    pub when: chrono::DateTime<chrono::Utc>,
    #[cfg_attr(not(target_os = "windows"), allow(unused))]
    pub registry_content: Option<registry::Hives>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Backup {
    Full(FullBackup),
    Differential(DifferentialBackup),
}

impl Backup {
    pub fn name(&self) -> &str {
        match self {
            Self::Full(x) => &x.name,
            Self::Differential(x) => &x.name,
        }
    }

    pub fn when(&self) -> &chrono::DateTime<chrono::Utc> {
        match self {
            Self::Full(x) => &x.when,
            Self::Differential(x) => &x.when,
        }
    }

    pub fn when_local(&self) -> chrono::DateTime<chrono::Local> {
        chrono::DateTime::<chrono::Local>::from(*self.when())
    }

    pub fn os(&self) -> Option<Os> {
        match self {
            Self::Full(x) => x.os,
            Self::Differential(x) => x.os,
        }
    }

    pub fn comment(&self) -> Option<&String> {
        match self {
            Self::Full(x) => x.comment.as_ref(),
            Self::Differential(x) => x.comment.as_ref(),
        }
    }

    pub fn set_comment(&mut self, comment: String) {
        let comment = if comment.is_empty() { None } else { Some(comment) };

        match self {
            Self::Full(x) => x.comment = comment,
            Self::Differential(x) => x.comment = comment,
        }
    }

    pub fn locked(&self) -> bool {
        match self {
            Self::Full(x) => x.locked,
            Self::Differential(x) => x.locked,
        }
    }

    pub fn set_locked(&mut self, locked: bool) {
        match self {
            Self::Full(x) => x.locked = locked,
            Self::Differential(x) => x.locked = locked,
        }
    }

    pub fn label(&self) -> String {
        match self {
            Self::Full(x) => x.label(),
            Self::Differential(x) => x.label(),
        }
    }

    pub fn id(&self) -> BackupId {
        match self {
            Self::Full(x) => BackupId::Named(x.name.clone()),
            Self::Differential(x) => BackupId::Named(x.name.clone()),
        }
    }

    pub fn kind(&self) -> BackupKind {
        match self {
            Self::Full(_) => BackupKind::Full,
            Self::Differential(_) => BackupKind::Differential,
        }
    }

    pub fn full(&self) -> bool {
        self.kind() == BackupKind::Full
    }

    /// File path must be in rendered form.
    pub fn includes_file(&self, file: String) -> bool {
        match self {
            Self::Full(backup) => backup.files.contains_key(&file),
            Self::Differential(backup) => backup.files.get(&file).map(|x| x.is_some()).unwrap_or_default(),
        }
    }

    pub fn includes_registry(&self) -> bool {
        match self {
            Self::Full(backup) => backup.registry.hash.is_some(),
            Self::Differential(backup) => backup.registry.as_ref().map(|x| x.hash.is_some()).unwrap_or_default(),
        }
    }

    /// In this case, we just need to update the mapping file,
    /// but we don't want to end up creating an empty folder/archive.
    pub fn only_inherits_and_overrides(&self) -> bool {
        match self {
            Self::Full(_) => false,
            Self::Differential(backup) => backup.only_inherits_and_overrides(),
        }
    }

    pub fn prune_failures(&mut self, backup_info: &BackupInfo, scan: &ScanInfo) {
        let failed_keys: HashSet<String> = backup_info
            .failed_files
            .keys()
            .flat_map(|scan_key| {
                let mut keys = vec![scan_key.render(), scan_key.raw().to_string()];
                if let Some(file) = scan.found_files.get(scan_key) {
                    keys.push(file.mapping_key(scan_key));
                }
                keys
            })
            .collect();

        match self {
            Self::Full(backup) => {
                backup.files.retain(|file, _| !failed_keys.contains(file));

                if !backup_info.failed_registry.is_empty() {
                    backup.registry.hash = None;
                }
            }
            Self::Differential(backup) => {
                backup.files.retain(|file, _| !failed_keys.contains(file));

                if !backup_info.failed_registry.is_empty() {
                    backup.registry = None;
                }
            }
        }
    }

    /// Use this after pruning failures to check if the backup is still useful.
    pub fn needed(&self) -> bool {
        match self {
            Backup::Full(backup) => !backup.files.is_empty() || backup.registry.hash.is_some(),
            Backup::Differential(backup) => !backup.files.is_empty() || backup.registry.is_some(),
        }
    }
}

impl ToString for Backup {
    fn to_string(&self) -> String {
        self.label()
    }
}

/// Source environment metadata for generating cross-platform redirects.
/// Only populated when the backup contains files from Wine prefixes.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BackupSemantics {
    pub directories: BTreeMap<String, DirectorySemantics>,
}

impl BackupSemantics {
    pub fn is_empty(&self) -> bool {
        self.directories.is_empty()
    }
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectorySemantics {
    pub kind: SemanticDirKind,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SemanticDirKind {
    /// A Wine/Proton prefix. Redirect logic uses heuristics to find
    /// the wine user and drive mappings at restore time.
    Wine,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct FullBackup {
    pub name: String,
    pub when: chrono::DateTime<chrono::Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub os: Option<Os>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    /// Locked backups do not count toward retention limits and are never deleted.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub locked: bool,
    /// Source environment metadata for generating cross-platform redirects.
    #[serde(skip_serializing_if = "BackupSemantics::is_empty")]
    pub semantics: BackupSemantics,
    pub files: BTreeMap<String, IndividualMappingFile>,
    pub registry: IndividualMappingRegistry,
    pub children: VecDeque<DifferentialBackup>,
}

impl FullBackup {
    // A locked differential may still inherit files from this full backup.
    fn is_protected(&self) -> bool {
        self.locked || self.children.iter().any(|diff| diff.locked)
    }

    pub fn label(&self) -> String {
        chrono::DateTime::<chrono::Local>::from(self.when)
            .format("%Y-%m-%dT%H:%M:%S")
            .to_string()
    }

    pub fn format(&self) -> BackupFormat {
        if self.name.ends_with(".zip") {
            BackupFormat::Zip
        } else {
            BackupFormat::Simple
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackupInclusion {
    Included,
    Inherited,
    Excluded,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DifferentialBackup {
    pub name: String,
    pub when: chrono::DateTime<chrono::Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub os: Option<Os>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    /// Locked backups do not count toward retention limits and are never deleted.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub locked: bool,
    /// Source environment metadata for generating cross-platform redirects.
    #[serde(skip_serializing_if = "BackupSemantics::is_empty")]
    pub semantics: BackupSemantics,
    pub files: BTreeMap<String, Option<IndividualMappingFile>>,
    pub registry: Option<IndividualMappingRegistry>,
}

impl DifferentialBackup {
    /// File path must be in rendered form.
    pub fn file(&self, file: String) -> BackupInclusion {
        match self.files.get(&file) {
            None => BackupInclusion::Inherited,
            Some(info) => match info {
                None => BackupInclusion::Excluded,
                Some(_) => BackupInclusion::Included,
            },
        }
    }

    pub fn omits_registry(&self) -> bool {
        self.registry.as_ref().map(|x| x.hash.is_none()).unwrap_or_default()
    }

    pub fn only_inherits_and_overrides(&self) -> bool {
        self.files.values().all(|x| x.is_none()) && self.registry.as_ref().is_none_or(|x| x.hash.is_none())
    }

    pub fn label(&self) -> String {
        chrono::DateTime::<chrono::Local>::from(self.when)
            .format("%Y-%m-%dT%H:%M:%S")
            .to_string()
    }

    pub fn format(&self) -> BackupFormat {
        if self.name.ends_with(".zip") {
            BackupFormat::Zip
        } else {
            BackupFormat::Simple
        }
    }
}

#[derive(Clone, Default, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, serde::Serialize, serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct IndividualMappingFile {
    pub hash: String,
    pub size: u64,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct IndividualMappingRegistry {
    pub hash: Option<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct IndividualMapping {
    pub name: String,
    pub drives: BTreeMap<String, String>,
    pub backups: VecDeque<FullBackup>,
}

impl IndividualMapping {
    pub fn new(name: String) -> Self {
        Self {
            name,
            ..Default::default()
        }
    }

    fn reversed_drives(&self) -> HashMap<String, String> {
        self.drives.iter().map(|(k, v)| (v.to_owned(), k.to_owned())).collect()
    }

    fn new_drive_folder_name(drive: &str) -> String {
        if drive.is_empty() {
            "drive-0".to_string()
        } else {
            // Simplify "C:" to "drive-C" instead of "drive-C_" for the common case.
            format!("drive-{}", escape_folder_name(&drive.replace(':', "")))
        }
    }

    pub fn drive_folder_name(&mut self, drive: &str) -> String {
        let reversed = self.reversed_drives();
        match reversed.get::<str>(drive) {
            Some(mapped) => mapped.to_string(),
            None => {
                // The escaped folder name is not injective (e.g. distinct UNC
                // shares like \\a_b\c and \\a\b_c both escape to the same
                // string), and folder names differing only in case collide on
                // case-insensitive filesystems (e.g. \\Server\Share vs
                // \\server\share), so disambiguate case-insensitively on
                // collision. Otherwise two drives share one backup folder and
                // saves from one silently overwrite the other.
                let base = Self::new_drive_folder_name(drive);
                let mut key = base.clone();
                let mut suffix = 2;
                while self.drives.iter().any(|(existing_key, existing_drive)| {
                    existing_drive != drive && existing_key.to_lowercase() == key.to_lowercase()
                }) {
                    key = format!("{base}-{suffix}");
                    suffix += 1;
                }
                self.drives.insert(key.to_string(), drive.to_string());
                key
            }
        }
    }

    pub fn drive_folder_name_immutable(&self, drive: &str) -> String {
        let reversed = self.reversed_drives();
        match reversed.get::<str>(drive) {
            Some(mapped) => mapped.to_string(),
            None => Self::new_drive_folder_name(drive),
        }
    }

    pub fn game_file(&mut self, base: &StrictPath, original_file: &StrictPath, backup: &str) -> Option<StrictPath> {
        let (drive, plain_path) = original_file.split_drive()?;
        let drive_folder = self.drive_folder_name(&drive);
        Some(StrictPath::relative(
            format!("{backup}/{drive_folder}/{plain_path}"),
            base.interpret().ok(),
        ))
    }

    pub fn game_file_immutable(
        &self,
        base: &StrictPath,
        original_file: &StrictPath,
        backup: &str,
    ) -> Option<StrictPath> {
        let (drive, plain_path) = original_file.split_drive()?;
        let drive_folder = self.drive_folder_name_immutable(&drive);
        Some(StrictPath::relative(
            format!("{backup}/{drive_folder}/{plain_path}"),
            base.interpret().ok(),
        ))
    }

    fn game_file_for_zip(&mut self, original_file: &StrictPath) -> Option<String> {
        let (drive, plain_path) = original_file.split_drive()?;
        let drive_folder = self.drive_folder_name(&drive);
        Some(format!("{drive_folder}/{plain_path}").replace('\\', "/"))
    }

    fn game_file_for_zip_immutable(&self, original_file: &StrictPath) -> Option<String> {
        let (drive, plain_path) = original_file.split_drive()?;
        let drive_folder = self.drive_folder_name_immutable(&drive);
        Some(format!("{drive_folder}/{plain_path}").replace('\\', "/"))
    }

    fn latest_backup(&self) -> Option<(&FullBackup, Option<&DifferentialBackup>)> {
        let full = self.backups.back();
        full.map(|x| (x, x.children.back()))
    }

    pub fn save(&self, file: &StrictPath) -> std::io::Result<()> {
        let content = serde_yaml::to_string(self).map_err(std::io::Error::other)?;
        if Self::load_raw(file).is_ok_and(|old| old == content) {
            return Ok(());
        }

        file.check_writable()?;
        let staged = file.stage()?;
        staged.path().write_with_content(&content)?;
        staged.commit()?;
        Ok(())
    }

    pub fn serialize(&self) -> String {
        serde_yaml::to_string(&self).unwrap()
    }

    fn try_load(file: &StrictPath) -> Result<Option<Self>, AnyError> {
        if file.try_resolve().is_err() {
            return Ok(None);
        }
        if let Err(e) = file.symlink_metadata() {
            if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) {
                return Ok(None);
            }
            log::error!("Unable to inspect mapping: {:?} | {:?}", file, e);
            return Err(Box::new(e));
        }
        let content = Self::load_raw(file).map_err(|e| {
            log::error!("Unable to read mapping: {:?} | {:?}", file, e);
            e
        })?;
        let mut parsed = Self::load_from_string(&content).map_err(|e| {
            log::error!("Unable to parse mapping: {:?} | {:?}", file, e);
            e
        })?;

        // Handle legacy files without backup timestamps.
        for full in parsed.backups.iter_mut() {
            if full.name == SOLO && full.when == chrono::DateTime::<chrono::Utc>::default() {
                full.when = file
                    .metadata()
                    .ok()
                    .and_then(|metadata| metadata.modified().ok().map(chrono::DateTime::<chrono::Utc>::from))
                    .unwrap_or_default();
            }
        }

        Ok(Some(parsed))
    }

    pub fn load(file: &StrictPath) -> Result<Self, AnyError> {
        Self::try_load(file)?.ok_or_else(|| "File does not exist".into())
    }

    fn load_raw(file: &StrictPath) -> Result<String, AnyError> {
        file.try_read()
    }

    pub fn load_from_string(content: &str) -> Result<Self, AnyError> {
        match serde_yaml::from_str(content) {
            Ok(x) => Ok(x),
            Err(e) => Err(Box::new(e)),
        }
    }

    pub fn has_backup(&self, name: &str) -> bool {
        self.backups
            .iter()
            .any(|full| full.name == name || full.children.iter().any(|diff| diff.name == name))
    }

    pub fn irrelevant_parents(&self, base: &StrictPath) -> Vec<StrictPath> {
        let mut irrelevant = vec![];
        let relevant = self.backups.iter().map(|x| x.name.clone()).chain(
            self.backups
                .iter()
                .flat_map(|x| x.children.iter().map(|y| y.name.clone())),
        );

        if !self.has_backup(SOLO) {
            for format in registry::Format::ALL {
                irrelevant.push(base.joined(format.filename()));
            }
        }

        let Ok(base) = base.interpret() else {
            return vec![];
        };

        for child in walkdir::WalkDir::new(base)
            .min_depth(1)
            .max_depth(1)
            .follow_links(false)
            .into_iter()
            .filter_map(|x| crate::scan::filter_map_walkdir(&self.name, x))
        {
            let name = child.file_name().to_string_lossy();

            if name.starts_with("drive-") && !self.has_backup(SOLO) {
                irrelevant.push(StrictPath::from(&child));
            }
            if name.starts_with("backup-") && !relevant.clone().any(|x| x == name) {
                irrelevant.push(StrictPath::from(&child));
            }
        }

        irrelevant
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
enum MappingState {
    #[default]
    Ok,
    Missing,
    Unreadable(String),
    /// This is a self-contained record rather than the game's main history.
    /// It is read-only and can only be looked up by its ID.
    Record {
        id: String,
    },
}

#[derive(Clone, Debug, Default)]
pub struct GameLayout {
    pub path: StrictPath,
    mapping: IndividualMapping,
    mapping_state: MappingState,
}

fn restore_target_key(path: &StrictPath, case_sensitive: bool) -> String {
    let rendered = path.render();
    if case_sensitive {
        rendered
    } else {
        rendered.to_lowercase()
    }
}

/// When several backed up files would be restored to the same place,
/// keep only one of them, preferring files that were not redirected
/// and then files from a Proton prefix (`pfx`).
fn drop_restore_collisions(
    files: &mut HashMap<StrictPath, ScannedFile>,
    semantics: &[&BackupSemantics],
    case_sensitive: bool,
) {
    let mut by_target = HashMap::<String, Vec<StrictPath>>::new();
    for (scan_key, file) in files.iter() {
        by_target
            .entry(restore_target_key(file.effective(scan_key), case_sensitive))
            .or_default()
            .push(scan_key.clone());
    }

    for mut scan_keys in by_target.into_values() {
        if scan_keys.len() < 2 {
            continue;
        }
        scan_keys.sort_by_key(|scan_key| {
            let file = &files[scan_key];
            let original = file.original_path(scan_key);
            (
                file.redirected.is_some(),
                !semantic::is_proton_prefix_path(original, semantics),
                original.render(),
            )
        });
        let winner = files[&scan_keys[0]].original_path(&scan_keys[0]).clone();
        let winner_target = files[&scan_keys[0]].effective(&scan_keys[0]).render();
        for scan_key in &scan_keys[1..] {
            if let Some(removed) = files.remove(scan_key) {
                log::warn!(
                    "Skipping {:?} because {:?} will also be restored to {:?}",
                    removed.original_path(scan_key),
                    winner,
                    winner_target
                );
            }
        }
    }
}

impl GameLayout {
    #[cfg(test)]
    pub fn new(path: StrictPath, mapping: IndividualMapping) -> Self {
        Self {
            path,
            mapping,
            mapping_state: MappingState::Ok,
        }
    }

    pub fn load(path: StrictPath) -> Result<Self, AnyError> {
        let mapping = Self::mapping_file(&path);
        Ok(Self {
            path,
            mapping: IndividualMapping::load(&mapping)?,
            mapping_state: MappingState::Ok,
        })
    }

    pub fn save(&mut self) -> Result<(), Error> {
        let path = Self::mapping_file(&self.path);
        if let MappingState::Unreadable(why) = &self.mapping_state {
            return Err(Error::UnreadableBackupMapping { path, why: why.clone() });
        }
        if let MappingState::Record { id } = &self.mapping_state {
            return Err(Error::BackupRecordIsReadOnly { id: id.clone() });
        }

        if let Err(e) = self.mapping.save(&path) {
            // A failed rename can still have taken effect. Neither the previous
            // mapping nor our pending edits are safe to use without reloading.
            match Self::load(self.path.clone()) {
                Ok(layout) => *self = layout,
                Err(why) => {
                    self.mapping = IndividualMapping::new(self.mapping.name.clone());
                    self.mapping_state = MappingState::Unreadable(why.to_string());
                }
            }
            return Err(Error::UnableToSaveBackupMapping {
                path,
                why: e.to_string(),
            });
        }
        self.mapping_state = MappingState::Ok;
        Ok(())
    }

    pub fn save_backup_edit(
        &mut self,
        id: &BackupId,
        locked: Option<bool>,
        comment: Option<&str>,
    ) -> Result<(), Error> {
        if let MappingState::Record { id } = &self.mapping_state {
            return Err(Error::BackupRecordIsReadOnly { id: id.clone() });
        }
        if self.edit_record(id, locked, comment)? {
            return Ok(());
        }

        // Another title can have backed up to this directory since the restore scan.
        let mut current = Self::load(self.path.clone()).map_err(|why| Error::UnreadableBackupMapping {
            path: Self::mapping_file(&self.path),
            why: why.to_string(),
        })?;
        current.migrate_backups(false)?;
        // Retention can reuse a name. Differentials also depend on their parent's files.
        let (shown, shown_child) = self.find_by_id(id).ok_or(Error::CliInvalidBackupId)?;
        let (full, child) = current.find_by_id(id).ok_or(Error::CliInvalidBackupId)?;
        // A migrated legacy full can still have the default timestamp in the GUI.
        let same_full = (shown.when == full.when || (shown.name == SOLO && shown.when == chrono::DateTime::UNIX_EPOCH))
            && shown.files == full.files
            && shown.registry == full.registry;
        let same_child = match (shown_child, child) {
            (None, None) => true,
            (Some(shown), Some(child)) => {
                shown.when == child.when && shown.files == child.files && shown.registry == child.registry
            }
            _ => false,
        };
        if !same_full || !same_child {
            return Err(Error::CliInvalidBackupId);
        }
        if let Some(locked) = locked {
            current.set_backup_locked(id, locked);
        }
        if let Some(comment) = comment {
            current.set_backup_comment(id, comment);
        }
        current.save()?;
        *self = current;
        Ok(())
    }

    pub fn verify_id(&self, id: &BackupId) -> BackupId {
        if self.is_record() {
            // No fallback, so that a mismatched ID finds nothing.
            return id.clone();
        }

        match id {
            BackupId::Latest => id.clone(),
            BackupId::Named(name) => {
                for full in &self.mapping.backups {
                    for diff in &full.children {
                        if diff.name == *name {
                            return id.clone();
                        }
                    }
                    if full.name == *name {
                        return id.clone();
                    }
                }
                BackupId::Latest
            }
        }
    }

    pub fn validate_id(&self, id: &BackupId) -> Result<(), Error> {
        match self.find_by_id(id) {
            Some(_) => Ok(()),
            None => match id {
                BackupId::Latest => Err(Error::NoSaveDataFound),
                BackupId::Named(_) => Err(Error::CliInvalidBackupId),
            },
        }
    }

    pub fn find_by_id(&self, id: &BackupId) -> Option<(&FullBackup, Option<&DifferentialBackup>)> {
        if let MappingState::Record { id: record } = &self.mapping_state {
            return match id {
                BackupId::Named(id) if id == record => self.mapping.backups.front().map(|full| (full, None)),
                _ => None,
            };
        }

        match id {
            BackupId::Latest => self.mapping.latest_backup(),
            BackupId::Named(id) => {
                let mut full = None;
                let mut diff = None;

                'outer: for full_candidate in &self.mapping.backups {
                    if full_candidate.name == *id {
                        full = Some(full_candidate);
                        break 'outer;
                    }
                    for diff_candidate in &full_candidate.children {
                        if diff_candidate.name == *id {
                            full = Some(full_candidate);
                            diff = Some(diff_candidate);
                            break 'outer;
                        }
                    }
                }

                match (full, diff) {
                    (None, _) => None,
                    (Some(full), None) => Some((full, None)),
                    (Some(full), Some(diff)) => Some((full, Some(diff))),
                }
            }
        }
    }

    pub fn find_by_id_flattened(&self, id: &BackupId) -> Option<Backup> {
        match self.find_by_id(id) {
            None => None,
            Some((full, None)) => Some(Backup::Full(full.clone())),
            Some((_, Some(diff))) => Some(Backup::Differential(diff.clone())),
        }
    }

    /// When `restoring` is false, we don't check for entries' ScanChange,
    /// because the backup scan will do that separately.
    pub fn latest_backup(
        &self,
        scan_kind: ScanKind,
        redirects: &[RedirectConfig],
        reverse_redirects_on_restore: bool,
        toggled_paths: &ToggledPaths,
        only_constructive_backups: bool,
        wine_redirect: Option<&semantic::Wine>,
    ) -> Option<ScanInfo> {
        let id = match &self.mapping_state {
            MappingState::Record { id } => BackupId::Named(id.clone()),
            _ => BackupId::Latest,
        };

        if self.mapping.backups.is_empty() {
            None
        } else {
            Some(ScanInfo {
                game_name: self.mapping.name.clone(),
                found_files: self.restorable_files(
                    &id,
                    scan_kind,
                    redirects,
                    reverse_redirects_on_restore,
                    toggled_paths,
                    wine_redirect,
                ),
                // Registry is handled separately.
                found_registry_keys: Default::default(),
                available_backups: vec![],
                backup: None,
                has_backups: true,
                // Registry is handled separately.
                dumped_registry: None,
                only_constructive_backups,
                semantics: BackupSemantics::default(),
            })
        }
    }

    pub fn restorable_backups_flattened(&self) -> Vec<Backup> {
        let mut backups = vec![];

        for full in &self.mapping.backups {
            backups.push(Backup::Full(full.clone()));
            for diff in &full.children {
                backups.push(Backup::Differential(diff.clone()));
            }
        }

        backups
    }

    pub fn restorable_files(
        &self,
        id: &BackupId,
        scan_kind: ScanKind,
        redirects: &[RedirectConfig],
        reverse_redirects_on_restore: bool,
        toggled_paths: &ToggledPaths,
        wine_redirect: Option<&semantic::Wine>,
    ) -> HashMap<StrictPath, ScannedFile> {
        let mut files = HashMap::new();
        let mut semantics = vec![];

        match self.find_by_id(id) {
            None => {}
            Some((full, None)) => {
                semantics.push(&full.semantics);
                files.extend(self.restorable_files_from_full_backup(
                    full,
                    scan_kind,
                    redirects,
                    reverse_redirects_on_restore,
                    toggled_paths,
                    wine_redirect,
                ));
            }
            Some((full, Some(diff))) => {
                semantics.push(&diff.semantics);
                semantics.push(&full.semantics);
                let diff_files = self.restorable_files_from_diff_backup(
                    diff,
                    scan_kind,
                    redirects,
                    reverse_redirects_on_restore,
                    toggled_paths,
                    wine_redirect,
                );
                // If an inherited file would be restored to the same place as a newer one, skip it.
                let case_sensitive = Os::HOST.is_case_sensitive();
                let diff_targets: HashSet<_> = diff_files
                    .iter()
                    .map(|(k, v)| restore_target_key(v.effective(k), case_sensitive))
                    .collect();
                files.extend(diff_files);

                for (scan_key, full_file) in self.restorable_files_from_full_backup(
                    full,
                    scan_kind,
                    redirects,
                    reverse_redirects_on_restore,
                    toggled_paths,
                    wine_redirect,
                ) {
                    let original_path = full_file.original_path.as_ref().unwrap().render();
                    if diff.file(original_path) == BackupInclusion::Inherited
                        && !diff_targets.contains(&restore_target_key(full_file.effective(&scan_key), case_sensitive))
                    {
                        files.insert(scan_key, full_file);
                    }
                }
            }
        }

        if scan_kind.is_restore() {
            drop_restore_collisions(&mut files, &semantics, Os::HOST.is_case_sensitive());
        }

        files
    }

    fn restorable_files_from_full_backup(
        &self,
        backup: &FullBackup,
        scan_kind: ScanKind,
        redirects: &[RedirectConfig],
        reverse_redirects_on_restore: bool,
        toggled_paths: &ToggledPaths,
        wine_redirect: Option<&semantic::Wine>,
    ) -> HashMap<StrictPath, ScannedFile> {
        let mut restorables = HashMap::new();

        for (mapping_key, v) in &backup.files {
            let original_path = StrictPath::new(mapping_key.clone());

            let redirected = game_file_target(
                &original_path,
                redirects,
                reverse_redirects_on_restore,
                ScanKind::Restore,
                Some(&backup.semantics),
                wine_redirect,
            );
            let ignorable_path = redirected.as_ref().unwrap_or(&original_path);
            match backup.format() {
                BackupFormat::Simple => {
                    let Some(scan_key) = self
                        .mapping
                        .game_file_immutable(&self.path, &original_path, &backup.name)
                    else {
                        log::warn!(
                            "[{}] skipping relative mapping key in backup '{}': {}",
                            self.mapping.name,
                            backup.name,
                            mapping_key
                        );
                        continue;
                    };

                    restorables.insert(
                        scan_key,
                        ScannedFile {
                            change: match scan_kind {
                                ScanKind::Backup => ScanChange::Unknown,
                                ScanKind::Restore => {
                                    ScanChange::evaluate_restore(redirected.as_ref().unwrap_or(&original_path), &v.hash)
                                }
                            },
                            size: v.size,
                            hash: v.hash.clone(),
                            ignored: toggled_paths.is_ignored(&self.mapping.name, ignorable_path),
                            redirected,
                            original_path: Some(original_path),
                            tags: Default::default(),
                            container: None,
                        },
                    );
                }
                BackupFormat::Zip => {
                    let Some(zip_key) = self.mapping.game_file_for_zip_immutable(&original_path) else {
                        log::warn!(
                            "[{}] skipping relative mapping key in zip backup '{}': {}",
                            self.mapping.name,
                            backup.name,
                            mapping_key
                        );
                        continue;
                    };
                    let scan_key = StrictPath::new(zip_key);

                    restorables.insert(
                        scan_key,
                        ScannedFile {
                            change: match scan_kind {
                                ScanKind::Backup => ScanChange::Unknown,
                                ScanKind::Restore => {
                                    ScanChange::evaluate_restore(redirected.as_ref().unwrap_or(&original_path), &v.hash)
                                }
                            },
                            size: v.size,
                            hash: v.hash.clone(),
                            ignored: toggled_paths.is_ignored(&self.mapping.name, ignorable_path),
                            redirected,
                            original_path: Some(original_path),
                            tags: Default::default(),
                            container: Some(self.path.joined(&backup.name)),
                        },
                    );
                }
            }
        }

        restorables
    }

    fn restorable_files_from_diff_backup(
        &self,
        backup: &DifferentialBackup,
        scan_kind: ScanKind,
        redirects: &[RedirectConfig],
        reverse_redirects_on_restore: bool,
        toggled_paths: &ToggledPaths,
        wine_redirect: Option<&semantic::Wine>,
    ) -> HashMap<StrictPath, ScannedFile> {
        let mut restorables = HashMap::new();

        for (mapping_key, v) in &backup.files {
            let v = some_or_continue!(v);
            let original_path = StrictPath::new(mapping_key.clone());

            let redirected = game_file_target(
                &original_path,
                redirects,
                reverse_redirects_on_restore,
                ScanKind::Restore,
                Some(&backup.semantics),
                wine_redirect,
            );
            let ignorable_path = redirected.as_ref().unwrap_or(&original_path);
            match backup.format() {
                BackupFormat::Simple => {
                    let Some(scan_key) = self
                        .mapping
                        .game_file_immutable(&self.path, &original_path, &backup.name)
                    else {
                        log::warn!(
                            "[{}] skipping relative mapping key in backup '{}': {}",
                            self.mapping.name,
                            backup.name,
                            mapping_key
                        );
                        continue;
                    };

                    restorables.insert(
                        scan_key,
                        ScannedFile {
                            change: match scan_kind {
                                ScanKind::Backup => ScanChange::Unknown,
                                ScanKind::Restore => {
                                    ScanChange::evaluate_restore(redirected.as_ref().unwrap_or(&original_path), &v.hash)
                                }
                            },
                            size: v.size,
                            hash: v.hash.clone(),
                            ignored: toggled_paths.is_ignored(&self.mapping.name, ignorable_path),
                            redirected,
                            original_path: Some(original_path),
                            tags: Default::default(),
                            container: None,
                        },
                    );
                }
                BackupFormat::Zip => {
                    let Some(zip_key) = self.mapping.game_file_for_zip_immutable(&original_path) else {
                        log::warn!(
                            "[{}] skipping relative mapping key in zip backup '{}': {}",
                            self.mapping.name,
                            backup.name,
                            mapping_key
                        );
                        continue;
                    };
                    let scan_key = StrictPath::new(zip_key);

                    restorables.insert(
                        scan_key,
                        ScannedFile {
                            change: match scan_kind {
                                ScanKind::Backup => ScanChange::Unknown,
                                ScanKind::Restore => {
                                    ScanChange::evaluate_restore(redirected.as_ref().unwrap_or(&original_path), &v.hash)
                                }
                            },
                            size: v.size,
                            hash: v.hash.clone(),
                            ignored: toggled_paths.is_ignored(&self.mapping.name, ignorable_path),
                            redirected,
                            original_path: Some(original_path),
                            tags: Default::default(),
                            container: Some(self.path.joined(&backup.name)),
                        },
                    );
                }
            }
        }

        restorables
    }

    // Since this is only used for a specific migration use case,
    // we don't need to fill out all of the `ScannedFile` info.
    fn restorable_files_in_simple(&self, backup: &str) -> HashMap<StrictPath, ScannedFile> {
        let Ok(path) = self.path.joined(backup).interpret() else {
            return HashMap::new();
        };

        let mut files = HashMap::new();
        for drive_dir in walkdir::WalkDir::new(path)
            .max_depth(1)
            .follow_links(false)
            .into_iter()
            .filter_map(|x| crate::scan::filter_map_walkdir(&self.mapping.name, x))
        {
            let raw_drive_dir = drive_dir.path().display().to_string();
            let drive_mapping =
                some_or_continue!(self.mapping.drives.get::<str>(&drive_dir.file_name().to_string_lossy()));

            for file in walkdir::WalkDir::new(drive_dir.path())
                .max_depth(100)
                .follow_links(false)
                .into_iter()
                .filter_map(|x| crate::scan::filter_map_walkdir(&self.mapping.name, x))
                .filter(|x| x.file_type().is_file())
            {
                let raw_file = file.path().display().to_string();
                let original_path = Some(StrictPath::new(raw_file.replace(&raw_drive_dir, drive_mapping)));
                let scan_key = StrictPath::new(raw_file);
                let size = scan_key.size();
                let hash = scan_key.sha1();
                files.insert(
                    scan_key,
                    ScannedFile {
                        change: crate::scan::ScanChange::Unknown,
                        size,
                        hash,
                        original_path,
                        ignored: false,
                        container: None,
                        redirected: None,
                        tags: Default::default(),
                    },
                );
            }
        }
        files
    }

    #[cfg_attr(not(target_os = "windows"), allow(unused))]
    pub fn registry_content(&self, id: &BackupId) -> Option<registry::Hives> {
        match self.find_by_id(id) {
            None => None,
            Some((full, None)) => self.registry_content_in(&full.name, &full.format()),
            Some((full, Some(diff))) => {
                let diff_reg = self.registry_content_in(&diff.name, &diff.format());
                if diff_reg.is_some() {
                    diff_reg
                } else if diff.registry.is_some() {
                    // Either the differential explicitly omitted the registry or declared its own
                    // (which is missing/unreadable); don't fall back to older data from the full backup.
                    None
                } else {
                    self.registry_content_in(&full.name, &full.format())
                }
            }
        }
    }

    fn registry_content_in(&self, backup: &str, format: &BackupFormat) -> Option<registry::Hives> {
        match format {
            BackupFormat::Simple => {
                for format in registry::Format::ALL {
                    let candidate = self.path.joined(backup).joined(format.filename());
                    let hives = registry::Hives::load(&candidate);
                    if hives.is_some() {
                        return hives;
                    }
                }

                None
            }
            BackupFormat::Zip => {
                let handle = self.path.joined(backup).open().ok()?;
                let mut archive = zip::ZipArchive::new(handle).ok()?;

                for format in registry::Format::ALL {
                    if let Ok(file) = archive.by_name(format.filename()) {
                        let mut buffer = vec![];
                        Self::read_zip_member(file, &mut buffer).ok()?;
                        let content = String::from_utf8(buffer).ok()?;

                        return registry::Hives::deserialize(&content, *format);
                    }
                }

                None
            }
        }
    }

    fn generate_file_friendly_timestamp(now: &chrono::DateTime<chrono::Utc>) -> String {
        format!(
            "{}{:02}{:02}T{:02}{:02}{:02}Z",
            now.year(),
            now.month(),
            now.day(),
            now.hour(),
            now.minute(),
            now.second(),
        )
    }

    fn generate_backup_name(
        &self,
        kind: &BackupKind,
        now: &chrono::DateTime<chrono::Utc>,
        format: &BackupFormats,
        retention: Retention,
    ) -> String {
        if *kind == BackupKind::Full
            && retention.full.get() == 1
            && format.chosen == BackupFormat::Simple
            && self.mapping.backups.iter().all(|full| !full.is_protected())
        {
            SOLO.to_string()
        } else {
            let timestamp = Self::generate_file_friendly_timestamp(now);
            let suffix = match *kind {
                BackupKind::Full => "",
                BackupKind::Differential => "-diff",
            };
            let extension = match format.chosen {
                BackupFormat::Simple => "",
                BackupFormat::Zip => ".zip",
            };

            // A name identifies a backup even when it has no files of its own.
            let mut name = format!("backup-{timestamp}{suffix}{extension}");
            let mut index = 2;
            while self.mapping.has_backup(&name) {
                name = format!("backup-{timestamp}-{index}{suffix}{extension}");
                index += 1;
            }
            name
        }
    }

    fn backup_needed(&self, backup: &Backup) -> bool {
        match backup {
            Backup::Full(_) => backup.needed(),
            Backup::Differential(diff) => {
                backup.needed()
                    || self
                        .mapping
                        .latest_backup()
                        .and_then(|(_, latest_diff)| latest_diff)
                        .is_some_and(|prev| prev.files != diff.files || prev.registry != diff.registry)
            }
        }
    }

    fn plan_backup(
        &self,
        scan: &ScanInfo,
        now: &chrono::DateTime<chrono::Utc>,
        format: &BackupFormats,
        retention: Retention,
    ) -> BackupPlan {
        if !scan.found_anything_processable() && !retention.force_new_full {
            return BackupPlan::None;
        }

        let kind = self.plan_backup_kind(retention);
        let registry = PlannedRegistry::read(scan);

        let backup = match kind {
            BackupKind::Full => Backup::Full(self.plan_full_backup(scan, now, format, retention, &registry)),
            BackupKind::Differential => {
                Backup::Differential(self.plan_differential_backup(scan, now, format, retention, &registry))
            }
        };

        if self.backup_needed(&backup) {
            BackupPlan::Ready { backup, registry }
        } else if registry.is_failed() {
            BackupPlan::Failed(BackupInfo {
                discarded: true,
                failed_registry: registry.failed,
                ..Default::default()
            })
        } else {
            BackupPlan::None
        }
    }

    fn plan_backup_kind(&self, retention: Retention) -> BackupKind {
        if retention.force_new_full {
            return BackupKind::Full;
        }

        let fulls = self.mapping.backups.iter().filter(|full| !full.locked).count() as u8;
        let diffs = self
            .mapping
            .backups
            .back()
            .map(|x| x.children.iter().filter(|diff| !diff.locked).count())
            .unwrap_or(0) as u8;

        if fulls > 0 && (diffs < retention.differential || (retention.full.get() == 1 && retention.differential > 0)) {
            BackupKind::Differential
        } else {
            BackupKind::Full
        }
    }

    fn plan_full_backup(
        &self,
        scan: &ScanInfo,
        now: &chrono::DateTime<chrono::Utc>,
        format: &BackupFormats,
        retention: Retention,
        planned_registry: &PlannedRegistry,
    ) -> FullBackup {
        let mut files = BTreeMap::new();

        for (scan_key, file) in scan.found_files.iter().filter(|(_, x)| !x.ignored) {
            match file.change() {
                ScanChange::New | ScanChange::Different | ScanChange::Same => {
                    files.insert(
                        file.mapping_key(scan_key),
                        IndividualMappingFile {
                            hash: file.hash.clone(),
                            size: file.size,
                        },
                    );
                }
                ScanChange::Removed | ScanChange::Unknown => (),
            }
        }

        FullBackup {
            name: self.generate_backup_name(&BackupKind::Full, now, format, retention),
            when: *now,
            os: Some(Os::HOST),
            comment: None,
            locked: false,
            semantics: scan.semantics.clone(),
            files,
            registry: IndividualMappingRegistry {
                hash: planned_registry.sha1(),
            },
            children: VecDeque::new(),
        }
    }

    fn plan_differential_backup(
        &self,
        scan: &ScanInfo,
        now: &chrono::DateTime<chrono::Utc>,
        format: &BackupFormats,
        retention: Retention,
        planned_registry: &PlannedRegistry,
    ) -> DifferentialBackup {
        let mut files = BTreeMap::new();
        let mut registry = Some(IndividualMappingRegistry {
            hash: planned_registry.sha1(),
        });

        for (scan_key, file) in &scan.found_files {
            match file.change() {
                ScanChange::New | ScanChange::Different | ScanChange::Same => {
                    files.insert(
                        file.mapping_key(scan_key),
                        (!file.ignored).then(|| IndividualMappingFile {
                            hash: file.hash.clone(),
                            size: file.size,
                        }),
                    );
                }
                ScanChange::Removed => {
                    files.insert(file.mapping_key(scan_key), None);
                }
                ScanChange::Unknown => (),
            };
        }

        // Individual saves' ScanChange are relative to the latest full + differential composite.
        // If the latest full backup has file 1 version 1, the latest diff has file 1 version 2,
        // and our new scan is back to version 1, then we don't want to duplicate the file content.
        if let Some((full, _)) = self.mapping.latest_backup() {
            for (file, prior) in &full.files {
                if let Some(current) = files.get(file) {
                    if Some(&prior.hash) == current.as_ref().map(|x| &x.hash) {
                        files.remove(file);
                    }
                } else {
                    files.insert(file.clone(), None);
                }
            }
            if let Some(current_registry) = &registry
                && &full.registry == current_registry
            {
                registry = None;
            }
        }

        DifferentialBackup {
            name: self.generate_backup_name(&BackupKind::Differential, now, format, retention),
            when: *now,
            os: Some(Os::HOST),
            comment: None,
            locked: false,
            semantics: scan.semantics.clone(),
            files,
            registry,
        }
    }

    fn execute_backup_as_simple(
        &mut self,
        backup: &Backup,
        scan: &ScanInfo,
        planned_registry: &PlannedRegistry,
    ) -> (BackupInfo, Option<Vec<StrictPath>>) {
        let mut backup_info = BackupInfo {
            failed_registry: planned_registry.failed.clone(),
            ..Default::default()
        };

        // Stage every copy beside its target and only move them into place once
        // all reads finished. If anything fails while a previous backup exists,
        // the whole staging set is discarded, so the existing backup's bytes and
        // mapping stay consistent instead of becoming a mix of old and new files
        // (#666).
        let mut relevant_files = vec![];
        let mut staged: Vec<(StagedFile, StrictPath)> = vec![];
        for (scan_key, file) in &scan.found_files {
            if !backup.includes_file(file.mapping_key(scan_key)) {
                log::debug!("[{}] skipped: {}", self.mapping.name, scan_key.raw());
                continue;
            }

            let Some(target_file) = self
                .mapping
                .game_file(&self.path, file.effective(scan_key), backup.name())
            else {
                let effective = file.effective(scan_key);
                log::error!(
                    "[{}] unable to determine drive for path: {:?}",
                    self.mapping.name,
                    effective
                );
                backup_info.failed_files.insert(
                    scan_key.clone(),
                    BackupError::Raw(format!("Unable to determine drive for path: {}", effective.raw())),
                );
                continue;
            };
            if scan_key.same_content(&target_file) {
                log::info!(
                    "[{}] already matches: {:?} -> {:?}",
                    self.mapping.name,
                    scan_key,
                    target_file
                );
                relevant_files.push(target_file);
                continue;
            }
            let staged_file = target_file.stage().and_then(|staged| {
                scan_key
                    .copy_to_path(&self.mapping.name, &staged.path())
                    .map(|()| staged)
            });
            match staged_file {
                Ok(staged_file) => staged.push((staged_file, scan_key.clone())),
                Err(e) => {
                    backup_info
                        .failed_files
                        .insert(scan_key.clone(), BackupError::Raw(e.to_string()));
                }
            }
        }

        let mut staged_registry: Option<StagedFile> = None;
        if backup.includes_registry()
            && let Some(serialized) = &planned_registry.serialized
        {
            let target_registry_file = self.path.joined(backup.name()).joined(registry::Format::Reg.filename());
            let result = target_registry_file.stage().and_then(|staged| {
                staged.path().write_with_content(serialized)?;
                Ok(staged)
            });
            match result {
                Ok(staged) => staged_registry = Some(staged),
                Err(e) => fail_active_registry(scan, &mut backup_info, &e.to_string()),
            }
        }

        if !backup_info.successful() && !self.mapping.backups.is_empty() {
            drop(staged);
            drop(staged_registry);
            log::error!(
                "[{}] backup failed; keeping the previous backup untouched",
                self.mapping.name
            );
            return (backup_info, None);
        }

        for (staged_file, scan_key) in staged {
            // Rename is atomic per entry: a failure leaves this target's
            // previous copy in place, and the run is still reported as failed.
            match staged_file.commit() {
                Ok(target_file) => {
                    log::info!("[{}] backed up: {:?} -> {:?}", self.mapping.name, scan_key, target_file);
                    relevant_files.push(target_file);
                }
                Err(e) => {
                    backup_info
                        .failed_files
                        .insert(scan_key, BackupError::Raw(e.to_string()));
                }
            }
        }

        if let Some(staged_registry_file) = staged_registry {
            let target_registry_file = staged_registry_file.target().clone();
            match staged_registry_file.commit() {
                Ok(target) => relevant_files.push(target),
                Err(e) => {
                    log::error!(
                        "[{}] unable to commit registry backup: {:?} | {e}",
                        self.mapping.name,
                        target_registry_file
                    );
                    fail_active_registry(scan, &mut backup_info, &e.to_string());
                }
            }
        }

        // Leave cleanup of obsolete files and empty directories until after publication.
        let solo_files = (backup.full() && backup.name() == SOLO && backup_info.successful()).then_some(relevant_files);
        (backup_info, solo_files)
    }

    fn execute_backup_as_zip(
        &mut self,
        backup: &Backup,
        scan: &ScanInfo,
        format: &BackupFormats,
        planned_registry: &PlannedRegistry,
    ) -> BackupInfo {
        let mut backup_info = BackupInfo {
            failed_registry: planned_registry.failed.clone(),
            ..Default::default()
        };

        let fail_file = |file: &StrictPath, backup_info: &mut BackupInfo, error: String| {
            backup_info.failed_files.insert(file.clone(), BackupError::Raw(error))
        };
        let fail_all = |backup_info: &mut BackupInfo, error: String| {
            for (scan_key, file) in &scan.found_files {
                if !file.ignored && backup.includes_file(file.mapping_key(scan_key)) {
                    backup_info
                        .failed_files
                        .insert(scan_key.clone(), BackupError::Raw(error.clone()));
                }
            }
            if backup.includes_registry() {
                fail_active_registry(scan, backup_info, &error);
            }
        };

        let archive_path = self.path.joined(backup.name());
        let (staged_zip, archive_file) = match archive_path
            .stage()
            .and_then(|staged| staged.path().create().map(|file| (staged, file)))
        {
            Ok(x) => x,
            Err(e) => {
                log::error!(
                    "[{}] unable to create zip file: {:?} | {e}",
                    self.mapping.name,
                    archive_path
                );
                fail_all(&mut backup_info, e.to_string());
                return backup_info;
            }
        };
        let mut zip = zip::ZipWriter::new(archive_file);
        let options = zip::write::FileOptions::<()>::default()
            .compression_method(match format.zip.compression {
                ZipCompression::None => zip::CompressionMethod::Stored,
                ZipCompression::Deflate => zip::CompressionMethod::Deflated,
                ZipCompression::Bzip2 => zip::CompressionMethod::Bzip2,
                ZipCompression::Zstd => zip::CompressionMethod::Zstd,
            })
            .compression_level(format.level().map(Into::into))
            .large_file(true);

        'item: for (scan_key, file) in &scan.found_files {
            if !backup.includes_file(file.mapping_key(scan_key)) {
                log::debug!("[{}] skipped: {:?}", self.mapping.name, scan_key);
                continue;
            }

            let Some(target_file_id) = self.mapping.game_file_for_zip(file.effective(scan_key)) else {
                let effective = file.effective(scan_key);
                log::error!(
                    "[{}] unable to determine drive for path: {:?}",
                    self.mapping.name,
                    effective
                );
                fail_file(
                    scan_key,
                    &mut backup_info,
                    format!("Unable to determine drive for path: {}", effective.raw()),
                );
                continue;
            };

            let mtime = match scan_key.get_mtime_zip() {
                Ok(x) => x,
                Err(e) => {
                    log::error!(
                        "[{}] unable to get mtime: {:?} -> {} | {e}",
                        self.mapping.name,
                        scan_key,
                        target_file_id
                    );
                    fail_file(scan_key, &mut backup_info, e.to_string());
                    continue;
                }
            };

            #[cfg(target_os = "windows")]
            let mode: Option<u32> = None;
            #[cfg(not(target_os = "windows"))]
            let mode = {
                use std::os::unix::fs::PermissionsExt;
                scan_key.metadata().map(|metadata| metadata.permissions().mode()).ok()
            };

            let local_options = match mode {
                Some(mode) => options.last_modified_time(mtime).unix_permissions(mode),
                None => options.last_modified_time(mtime),
            };

            if let Err(e) = zip.start_file(&target_file_id, local_options) {
                log::error!(
                    "[{}] unable to start zip file record: {:?} -> {} | {e}",
                    self.mapping.name,
                    scan_key,
                    target_file_id
                );
                fail_file(scan_key, &mut backup_info, e.to_string());
                continue;
            }

            use std::io::Read;
            let handle = match scan_key.open() {
                Ok(x) => x,
                Err(e) => {
                    log::error!("[{}] unable to open source: {:?} | {e}", self.mapping.name, scan_key);
                    fail_file(scan_key, &mut backup_info, e.to_string());
                    continue;
                }
            };
            let mut reader = std::io::BufReader::new(handle);
            let mut buffer = [0; 1024];

            loop {
                let read = match reader.read(&mut buffer[..]) {
                    Ok(x) => x,
                    Err(e) => {
                        log::error!("[{}] unable to read source: {:?} | {e}", self.mapping.name, scan_key);
                        fail_file(scan_key, &mut backup_info, e.to_string());
                        continue 'item;
                    }
                };
                if read == 0 {
                    log::info!(
                        "[{}] backed up: {:?} -> {}",
                        self.mapping.name,
                        scan_key,
                        target_file_id
                    );
                    break;
                }
                if let Err(e) = zip.write_all(&buffer[0..read]) {
                    log::error!(
                        "[{}] unable to write target: {:?} -> {} | {e}",
                        self.mapping.name,
                        scan_key,
                        target_file_id
                    );
                    fail_file(scan_key, &mut backup_info, e.to_string());
                    continue 'item;
                }
            }
        }

        if backup.includes_registry()
            && let Some(serialized) = &planned_registry.serialized
        {
            let format = registry::Format::Reg;
            let result = zip
                .start_file(format.filename(), options)
                .map_err(std::io::Error::from)
                .and_then(|()| zip.write_all(serialized.as_bytes()));
            if let Err(e) = result {
                log::error!(
                    "[{}] unable to write registry backup to zip: {:?} | {e}",
                    self.mapping.name,
                    archive_path
                );
                fail_active_registry(scan, &mut backup_info, &e.to_string());
            }
        }

        if let Err(e) = zip.finish() {
            fail_all(&mut backup_info, e.to_string());
        }

        if !backup_info.successful() && !self.mapping.backups.is_empty() {
            drop(staged_zip);
            log::error!(
                "[{}] backup failed; keeping the previous backup untouched",
                self.mapping.name
            );
            return backup_info;
        }

        if let Err(e) = staged_zip.commit() {
            fail_all(&mut backup_info, e.to_string());
        }

        backup_info
    }

    fn insert_backup(&mut self, backup: Backup) {
        match backup {
            Backup::Full(backup) => {
                self.mapping.backups.push_back(backup);
            }
            Backup::Differential(backup) => {
                if let Some(parent) = self.mapping.backups.back_mut() {
                    parent.children.push_back(backup);
                }
            }
        }
    }

    fn forget_excess_backups(&mut self, retention: Retention) {
        // We need to track by index rather than by ID.
        // If we're merging into a single existing backup (like the special ID `.`),
        // then we may have two of them before pruning the older one.
        let mut excess = vec![];

        let unlocked_fulls = self.mapping.backups.iter().filter(|full| !full.is_protected()).count();
        let mut excess_fulls = unlocked_fulls.saturating_sub(retention.full.get() as usize);

        for (i, full) in self.mapping.backups.iter_mut().enumerate() {
            if excess_fulls > 0 && !full.is_protected() {
                excess.push((i, None));
                excess_fulls -= 1;
            }

            let unlocked_diffs = full.children.iter().filter(|diff| !diff.locked).count();
            let mut excess_diffs = unlocked_diffs.saturating_sub(retention.differential as usize);

            for (j, diff) in full.children.iter_mut().enumerate() {
                let locked = diff.locked;
                if !locked && excess_diffs > 0 {
                    excess.push((i, Some(j)));
                    excess_diffs -= 1;
                }
            }
        }

        log::debug!("[{}] Excess backups: {:?}", self.mapping.name, excess);

        if !excess.is_empty() {
            // Remove indices from biggest to smallest so that the order is stable.
            excess.sort();
            excess.reverse();

            for (full, diff) in excess {
                if let Some(diff) = diff {
                    self.mapping.backups[full].children.remove(diff);
                } else {
                    self.mapping.backups.remove(full);
                }
            }
        }
    }

    fn execute_backup(
        &mut self,
        backup: &Backup,
        scan: &ScanInfo,
        format: &BackupFormats,
        planned_registry: &PlannedRegistry,
    ) -> (BackupInfo, Option<Vec<StrictPath>>) {
        if backup.only_inherits_and_overrides() {
            (
                BackupInfo {
                    failed_registry: planned_registry.failed.clone(),
                    ..Default::default()
                },
                None,
            )
        } else {
            match format.chosen {
                BackupFormat::Simple => self.execute_backup_as_simple(backup, scan, planned_registry),
                BackupFormat::Zip => (self.execute_backup_as_zip(backup, scan, format, planned_registry), None),
            }
        }
    }

    fn prune_irrelevant_parents(&self) {
        for irrelevant_parent in self.mapping.irrelevant_parents(&self.path) {
            log::debug!(
                "[{}] Removing irrelevant parent: {:?}",
                self.mapping.name,
                irrelevant_parent
            );
            let _ = irrelevant_parent.remove();
        }
        if let Ok(entries) = self.path.read_dir() {
            for entry in entries.flatten() {
                if entry.file_type().is_ok_and(|t| t.is_file())
                    && entry
                        .file_name()
                        .to_string_lossy()
                        .starts_with(StrictPath::TEMP_FILE_PREFIX)
                {
                    let stale = StrictPath::from(entry.path());
                    log::debug!("[{}] Removing stale staging file: {:?}", self.mapping.name, stale);
                    let _ = stale.remove();
                }
            }
        }
    }

    /// Handle legacy/irregular backups.
    pub fn migrate_backups(&mut self, save: bool) -> Result<(), Error> {
        if self.is_record() {
            return Ok(());
        }
        self.migrate_legacy_backup(save)?;
        if self.migrate_initial_empty_backup().is_some() && save {
            self.save()?;
        }
        Ok(())
    }

    fn migrate_for_restore(&mut self) {
        if let Err(e) = self.migrate_backups(true) {
            log::warn!("[{}] Unable to save migrated backup history: {e:?}", self.mapping.name);
            // Saving reloaded the mapping. A read-only backup can still be restored.
            let _ = self.migrate_backups(false);
        }
    }

    /// Handle legacy backups from before multi-backup support.
    pub fn migrate_legacy_backup(&mut self, save: bool) -> Result<(), Error> {
        if !self.mapping.backups.is_empty() || self.mapping.drives.is_empty() {
            // If `backups` are not empty, then we've already migrated and have backups.
            // If `drives` is empty, then this is a brand new mapping and there are no backups yet.
            return Ok(());
        }

        let mut backup = FullBackup {
            name: SOLO.to_string(),
            ..Default::default()
        };

        log::info!("[{}] migrating legacy backup", self.mapping.name);

        for (scan_key, file) in self.restorable_files_in_simple(&backup.name) {
            backup.files.insert(
                file.mapping_key(&scan_key),
                IndividualMappingFile {
                    hash: scan_key.sha1(),
                    size: scan_key.size(),
                },
            );
        }
        #[cfg(target_os = "windows")]
        {
            if let Some(hives) = self.registry_content_in(&backup.name, &BackupFormat::Simple) {
                backup.registry = IndividualMappingRegistry {
                    hash: hives.sha1(registry::Format::Yaml),
                };
            }
        }

        if !backup.files.is_empty() || backup.registry.hash.is_some() {
            self.mapping.backups.push_back(backup);
            if save {
                self.save()?;
            }
        }
        Ok(())
    }

    /// See: https://github.com/mtkennerly/ludusavi/issues/360
    fn migrate_initial_empty_backup(&mut self) -> Option<()> {
        let initial = self.mapping.backups.front_mut()?;
        if !initial.files.is_empty() || initial.registry.hash.is_some() {
            // Initial backup is not empty.
            return None;
        }

        if initial.children.is_empty() {
            self.mapping.backups.pop_front();
            return Some(());
        }

        let DifferentialBackup {
            name,
            when,
            os,
            comment,
            locked,
            semantics,
            files,
            registry,
        } = initial.children.pop_front()?;

        initial.name = name;
        initial.when = when;
        initial.os = os;
        initial.comment = comment;
        initial.locked = initial.locked || locked;
        initial.semantics = semantics;
        initial.files = files.into_iter().filter_map(|(k, v)| Some((k, v?))).collect();
        if let Some(registry) = registry {
            initial.registry = registry;
        }

        Some(())
    }

    pub fn back_up(
        &mut self,
        scan: &ScanInfo,
        now: &chrono::DateTime<chrono::Utc>,
        format: &BackupFormats,
        retention: Retention,
        only_constructive: bool,
    ) -> Option<BackupInfo> {
        if !scan.can_report_game() || scan.all_ignored() {
            log::trace!("[{}] nothing to back up", scan.game_name);
            return None;
        }

        if only_constructive && !scan.found_constructive() {
            log::info!("[{}] nothing constructive to back up", scan.game_name);
            return None;
        }

        let discarded_failure = |error| {
            Some(BackupInfo {
                discarded: true,
                ..BackupInfo::total_failure(scan, BackupError::App(error))
            })
        };

        log::trace!("[{}] preparing for backup", scan.game_name);
        if let Some(error) = self.mapping_error_before_backup() {
            log::error!(
                "[{}] refusing to back up due to mapping issue: {:?}",
                scan.game_name,
                error
            );
            return discarded_failure(error);
        }

        if let Err(e) = prepare_backup_target(&self.path) {
            log::error!(
                "[{}] failed to prepare backup target: {:?} | {e:?}",
                scan.game_name,
                self.path
            );
            return discarded_failure(e);
        }

        let publication_failed = |error| {
            log::error!("[{}] Failed to save backup history: {error:?}", scan.game_name);
            discarded_failure(error)
        };
        if let Err(error) = self.migrate_backups(true) {
            return publication_failed(error);
        }
        match self.plan_backup(scan, now, format, retention) {
            BackupPlan::None => {
                log::info!("[{}] no need for new backup", scan.game_name);
                None
            }
            BackupPlan::Failed(backup_info) => Some(backup_info),
            BackupPlan::Ready { mut backup, registry } => {
                // An untracked container might belong to a backup whose mapping wasn't saved.
                // Simply choosing another name would let cleanup delete it.
                if backup.name() != SOLO {
                    let path = self.path.joined(backup.name());
                    if !matches!(path.symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound) {
                        log::error!("[{}] cannot confirm backup path is unused: {:?}", scan.game_name, path);
                        return discarded_failure(Error::CannotPrepareBackupTarget { path });
                    }
                }

                log::info!(
                    "[{}] creating a {:?} backup: {}",
                    scan.game_name,
                    backup.kind(),
                    backup.name()
                );
                // SOLO replaces files in place, so catch known permission failures
                // before changing them. A later publication failure is still possible.
                if backup.name() == SOLO {
                    let path = Self::mapping_file(&self.path);
                    if let Err(e) = path.check_writable() {
                        return publication_failed(Error::UnableToSaveBackupMapping {
                            path,
                            why: e.to_string(),
                        });
                    }
                }
                let original_drives = self.mapping.drives.clone();
                let (mut backup_info, solo_files) = self.execute_backup(&backup, scan, format, &registry);
                backup.prune_failures(&backup_info, scan);
                let failed = !backup_info.successful();
                // A failed backup is missing the files it could not read, so it must
                // not replace the previous backup: that one may hold the last good
                // copy. The formats leave the previous backup untouched on failure;
                // only the mapping is skipped here. The very first backup is still
                // recorded, so an install with nothing to lose keeps what was readable.
                let keep_previous = failed && !self.mapping.backups.is_empty();
                if !keep_previous && self.backup_needed(&backup) {
                    self.insert_backup(backup.clone());
                    if !failed {
                        self.forget_excess_backups(retention);
                    }
                    if let Err(error) = self.save() {
                        // Either generation may be referenced on disk. Keep both,
                        // including any orphans, until a later successful backup.
                        return publication_failed(error);
                    }
                    if let Some(files) = solo_files {
                        self.remove_irrelevant_backup_files(SOLO, &files);
                    }
                    self.prune_irrelevant_parents();
                } else {
                    self.mapping.drives = original_drives;
                    backup_info.discarded = true;
                    // The timestamped path was unused before this attempt. Other
                    // orphans may be complete backups with an unpublished mapping.
                    if backup.name() != SOLO
                        && let Ok(dir) = self.path.as_std_path_buf()
                    {
                        let path = dir.join(backup.name());
                        match format.chosen {
                            BackupFormat::Simple => {
                                let _ = std::fs::remove_dir_all(path);
                            }
                            BackupFormat::Zip if !keep_previous => {
                                let _ = std::fs::remove_file(path);
                            }
                            BackupFormat::Zip => (), // Its staging file was discarded.
                        }
                    }
                }
                if backup.name() == SOLO {
                    self.remove_empty_backup_subdirs(SOLO);
                }
                Some(backup_info)
            }
        }
    }

    pub fn get_backups(&mut self) -> Vec<Backup> {
        let mut available_backups = vec![];

        if self.path.is_dir() {
            self.migrate_for_restore();
            available_backups = self.restorable_backups_flattened();
        }

        available_backups
    }

    pub fn has_backups(&self) -> bool {
        !self.mapping.backups.is_empty()
    }

    pub fn scan_for_restoration(
        &mut self,
        name: &str,
        id: &BackupId,
        redirects: &[RedirectConfig],
        reverse_redirects_on_restore: bool,
        toggled_paths: &ToggledPaths,
        #[cfg_attr(not(target_os = "windows"), allow(unused))] toggled_registry: &ToggledRegistry,
        wine_redirect: Option<&semantic::Wine>,
    ) -> ScanInfo {
        log::trace!("[{name}] beginning scan for restore");

        let mut found_files = HashMap::new();
        #[cfg_attr(not(target_os = "windows"), allow(unused_mut))]
        let mut found_registry_keys = HashMap::new();
        let mut available_backups = vec![];
        let mut backup = None;
        #[cfg_attr(not(target_os = "windows"), allow(unused_mut))]
        let mut dumped_registry = None;

        let id = self.verify_id(id);

        if self.path.is_dir() {
            self.migrate_for_restore();
            found_files = self.restorable_files(
                &id,
                ScanKind::Restore,
                redirects,
                reverse_redirects_on_restore,
                toggled_paths,
                wine_redirect,
            );
            available_backups = self.restorable_backups_flattened();
            backup = self.find_by_id_flattened(&id);
        }

        #[cfg(target_os = "windows")]
        {
            use crate::scan::{RegistryItem, ScannedRegistryValue, ScannedRegistryValues, registry};

            if let Some(hives) = self.registry_content(&id) {
                for (hive_name, keys) in hives.0.iter() {
                    for (key_name, entries) in keys.0.iter() {
                        let live_entries = registry::win::try_read_registry_key(hive_name, key_name);
                        let mut live_values = ScannedRegistryValues::new();

                        let path = RegistryItem::from_hive_and_key(hive_name, key_name);

                        for (entry_name, entry) in entries.0.iter() {
                            live_values.insert(
                                entry_name.clone(),
                                ScannedRegistryValue {
                                    ignored: toggled_registry.is_ignored(name, &path, Some(entry_name)),
                                    change: live_entries
                                        .as_ref()
                                        .and_then(|x| x.0.get(entry_name))
                                        .map(|live_entry| {
                                            if entry == live_entry {
                                                ScanChange::Same
                                            } else {
                                                ScanChange::Different
                                            }
                                        })
                                        .unwrap_or(ScanChange::New),
                                },
                            );
                        }

                        let ignored = toggled_registry.is_ignored(name, &path, None)
                            && entries
                                .0
                                .keys()
                                .all(|x| toggled_registry.is_ignored(name, &path, Some(x)));

                        found_registry_keys.insert(
                            path,
                            ScannedRegistry {
                                ignored,
                                change: match &live_entries {
                                    None => ScanChange::New,
                                    Some(_) => ScanChange::Same,
                                },
                                values: live_values,
                            },
                        );
                    }
                }

                dumped_registry = Some(hives);
            }
        }

        let has_backups = !available_backups.is_empty();

        log::trace!("[{name}] completed scan for restore");

        ScanInfo {
            game_name: name.to_string(),
            found_files,
            found_registry_keys,
            available_backups,
            backup,
            has_backups,
            dumped_registry,
            only_constructive_backups: false,
            semantics: BackupSemantics::default(),
        }
    }

    pub fn restore(
        &self,
        scan: &ScanInfo,
        #[cfg_attr(not(target_os = "windows"), allow(unused))] toggled: &ToggledRegistry,
    ) -> BackupInfo {
        log::trace!("[{}] beginning restore", scan.game_name);

        // Only Windows restores the registry.
        let hives = if cfg!(target_os = "windows") {
            self.check_restore_registry(scan, toggled)
        } else {
            Ok(None)
        };
        let mut containers = HashMap::new();
        #[cfg_attr(not(target_os = "windows"), allow(unused))]
        let (checked, hives) =
            match hives.and_then(|hives| Ok((self.check_restore_files(scan, &mut containers)?, hives))) {
                Ok(checked) => checked,
                Err(e) => {
                    log::error!("[{}] restore aborted: {e}", scan.game_name);
                    return BackupInfo {
                        discarded: true,
                        ..BackupInfo::total_failure(scan, BackupError::Raw(format!("Restore aborted: {e}")))
                    };
                }
            };

        let mut failed_files = HashMap::new();
        #[cfg_attr(not(target_os = "windows"), allow(unused_mut))]
        let mut failed_registry = HashMap::new();

        for (scan_key, file) in &scan.found_files {
            let target = file.effective(scan_key);

            if !file.change().is_changed() || file.ignored {
                log::info!(
                    "[{}] skipping file; change={:?}, ignored={}: {:?} -> {:?}",
                    self.mapping.name,
                    file.change,
                    file.ignored,
                    scan_key,
                    target
                );
                continue;
            }

            let outcome = match &file.container {
                None => self.restore_file_from_simple(target, scan_key),
                Some(container) => {
                    let Some(archive) = containers.get_mut(container) else {
                        continue;
                    };
                    self.restore_file_from_zip(target, scan_key, archive)
                }
            };

            match outcome {
                Ok(_) => {
                    log::info!("[{}] restored: {:?} -> {:?}", self.mapping.name, scan_key, target);
                }
                Err(e) => {
                    log::error!(
                        "[{}] failed to restore: {:?} -> {:?} | {e}",
                        self.mapping.name,
                        scan_key,
                        target
                    );
                    failed_files.insert(scan_key.clone(), BackupError::Raw(e.to_string()));
                }
            }
        }

        #[cfg(target_os = "windows")]
        {
            if let Some(hives) = hives
                && let Err(failed) = hives.restore(&scan.game_name, toggled)
            {
                failed_registry.extend(failed);
            }
        }

        for file in checked {
            if failed_files.contains_key(file.scan_key) {
                continue;
            }
            match file.target.try_sha1() {
                Ok(hash) if hash == file.expected_hash => {}
                Ok(hash) => {
                    log::error!(
                        "[{}] restored file checksum mismatch: {:?} -> {:?} (expected {}, got {})",
                        self.mapping.name,
                        file.scan_key,
                        file.target,
                        file.expected_hash,
                        hash,
                    );
                    failed_files.insert(
                        file.scan_key.clone(),
                        BackupError::Raw("Restored file checksum mismatch".into()),
                    );
                }
                Err(e) => {
                    log::error!(
                        "[{}] failed to verify restored file: {:?} -> {:?} | {e}",
                        self.mapping.name,
                        file.scan_key,
                        file.target,
                    );
                    failed_files.insert(file.scan_key.clone(), BackupError::Raw(e.to_string()));
                }
            }
        }

        log::trace!("[{}] completed restore", scan.game_name);

        BackupInfo {
            failed_files,
            failed_registry,
            ..Default::default()
        }
    }

    fn restore_file_from_simple(&self, target: &StrictPath, scan_key: &StrictPath) -> Result<(), AnyError> {
        log::trace!(
            "[{}] about to restore (simple): {:?} -> {:?}",
            self.mapping.name,
            scan_key,
            target
        );

        Ok(scan_key.copy_to_path(&self.mapping.name, target)?)
    }

    fn restore_file_from_zip(
        &self,
        target: &StrictPath,
        scan_key: &StrictPath,
        archive: &mut zip::ZipArchive<std::fs::File>,
    ) -> Result<(), AnyError> {
        log::debug!(
            "[{}] about to restore (zip): {:?} -> {:?}",
            self.mapping.name,
            scan_key,
            target
        );

        let mut source_file = archive.by_name(scan_key.raw())?;
        if let Err(e) = target.create_parent_dir() {
            log::error!(
                "[{}] unable to create parent directories: {:?} | {e}",
                self.mapping.name,
                target
            );
            return Err(Box::new(e));
        }
        if let Err(e) = target.unset_readonly() {
            log::warn!(
                "[{}] failed to unset read-only on target: {:?} | {e}",
                self.mapping.name,
                target
            );
            return Err(e);
        }
        let mut target_handle = match target.create() {
            Ok(x) => x,
            Err(e) => {
                log::warn!(
                    "[{}] failed to get handle: {:?} -> {:?} | {e}",
                    self.mapping.name,
                    scan_key,
                    target
                );
                return Err(Box::new(e));
            }
        };
        if let Err(e) = std::io::copy(&mut source_file, &mut target_handle) {
            log::warn!(
                "[{}] failed to copy to target: {:?} -> {:?} | {e}",
                self.mapping.name,
                scan_key,
                target,
            );
            return Err(Box::new(e));
        }

        let mtime = source_file.last_modified().unwrap_or_else(zip::DateTime::default);
        if let Err(e) = target.set_mtime_zip(mtime) {
            log::error!(
                "[{}] unable to set modification time: {:?} -> {:?} to {:#?} | {e:?}",
                self.mapping.name,
                scan_key,
                target,
                mtime
            );
            return Err("unable to set modification time".into());
        }

        Ok(())
    }

    fn mapping_file(path: &StrictPath) -> StrictPath {
        path.joined("mapping.yaml")
    }

    /// If `mapping.yaml` couldn't be loaded (or is missing while untracked backups
    /// already exist in the folder), then `self.mapping` is a blank placeholder
    /// rather than the game's real backup history. Continuing would prune the backups
    /// it doesn't know about or fail to update the mapping, so callers should refuse
    /// the backup instead.
    ///
    /// See: https://github.com/mtkennerly/ludusavi/issues/669
    fn mapping_error_before_backup(&self) -> Option<Error> {
        match &self.mapping_state {
            MappingState::Ok => None,
            MappingState::Record { id } => Some(Error::BackupRecordIsReadOnly { id: id.clone() }),
            MappingState::Unreadable(why) => Some(Error::UnreadableBackupMapping {
                path: Self::mapping_file(&self.path),
                why: why.clone(),
            }),
            MappingState::Missing => {
                let holds_backups = self.path.is_dir()
                    && self
                        .mapping
                        .irrelevant_parents(&self.path)
                        .into_iter()
                        .any(|x| x.is_file() || x.is_dir());

                holds_backups.then(|| Error::MissingBackupMapping {
                    path: Self::mapping_file(&self.path),
                })
            }
        }
    }

    fn find_irrelevant_backup_files(&self, backup: &str, relevant_files: &[StrictPath]) -> Vec<StrictPath> {
        let relevant_files: Vec<_> = relevant_files.iter().filter_map(|x| x.interpret().ok()).collect();
        let mut irrelevant_files = vec![];

        let Ok(walk_path) = self.path.joined(backup).interpret() else {
            return vec![];
        };

        for format in registry::Format::ALL {
            let Ok(path) = self.path.joined(format.filename()).interpreted() else {
                continue;
            };
            if !relevant_files.contains(&path.raw().into()) && path.is_file() {
                irrelevant_files.push(path);
            }
        }

        for drive_dir in walkdir::WalkDir::new(walk_path)
            .max_depth(1)
            .follow_links(false)
            .into_iter()
            .filter_map(|x| crate::scan::filter_map_walkdir(&self.mapping.name, x))
            .filter(|x| x.file_name().to_string_lossy().starts_with("drive-"))
        {
            for file in walkdir::WalkDir::new(drive_dir.path())
                .max_depth(100)
                .follow_links(false)
                .into_iter()
                .filter_map(|x| crate::scan::filter_map_walkdir(&self.mapping.name, x))
                .filter(|x| x.file_type().is_file())
            {
                let backup_file = StrictPath::new(file.path().display().to_string());
                let Ok(backup_path) = backup_file.interpret() else {
                    continue;
                };
                if !relevant_files.contains(&backup_path) {
                    irrelevant_files.push(backup_file);
                }
            }
        }

        irrelevant_files
    }

    fn remove_irrelevant_backup_files(&self, backup: &str, relevant_files: &[StrictPath]) {
        log::trace!(
            "[{}] looking for irrelevant backup files in {}",
            self.mapping.name,
            backup
        );
        for file in self.find_irrelevant_backup_files(backup, relevant_files) {
            log::debug!("[{}] removing irrelevant backup file: {:?}", self.mapping.name, file);
            let _ = file.remove();
        }
        log::trace!("[{}] done removing irrelevant backup files", self.mapping.name);
    }

    fn remove_empty_backup_subdirs(&self, backup: &str) {
        log::trace!("[{}] looking for empty backup subdirs in {}", self.mapping.name, backup);

        let Ok(walk_path) = self.path.joined(backup).interpret() else {
            return;
        };

        for drive_dir in walkdir::WalkDir::new(walk_path)
            .max_depth(1)
            .follow_links(false)
            .into_iter()
            .filter_map(|x| crate::scan::filter_map_walkdir(&self.mapping.name, x))
            .filter(|x| x.file_name().to_string_lossy().starts_with("drive-"))
        {
            for entry in walkdir::WalkDir::new(drive_dir.path())
                .max_depth(100)
                .follow_links(false)
                .contents_first(true)
                .into_iter()
                .filter_map(|x| crate::scan::filter_map_walkdir(&self.mapping.name, x))
                .filter(|x| x.file_type().is_dir())
            {
                let empty = std::fs::read_dir(entry.path()).is_ok_and(|mut xs| xs.next().is_none());
                if empty {
                    let folder = StrictPath::new(entry.path().display().to_string());
                    log::debug!("[{}] removing empty backup subdir: {:?}", self.mapping.name, folder);
                    let _ = folder.remove();
                }
            }
        }

        log::trace!("[{}] done removing empty backup subdirs", self.mapping.name);
    }

    pub fn modify_backup(
        &mut self,
        id: &BackupId,
        on_full: impl FnOnce(&mut FullBackup),
        on_diff: impl FnOnce(&mut DifferentialBackup),
    ) {
        if self.is_record() {
            return;
        }

        match id {
            BackupId::Latest => {
                if let Some(full) = self.mapping.backups.back_mut() {
                    if let Some(diff) = full.children.back_mut() {
                        on_diff(diff);
                    } else {
                        on_full(full);
                    }
                }
            }
            BackupId::Named(id) => {
                for full in &mut self.mapping.backups {
                    if full.name == *id {
                        on_full(full);
                        return;
                    }
                    for diff in &mut full.children {
                        if diff.name == *id {
                            on_diff(diff);
                            return;
                        }
                    }
                }
            }
        }
    }

    pub fn set_backup_comment(&mut self, id: &BackupId, comment: &str) {
        let value = || {
            if comment.is_empty() {
                None
            } else {
                Some(comment.to_string())
            }
        };

        self.modify_backup(id, |x| x.comment = value(), |x| x.comment = value());
    }

    pub fn set_backup_locked(&mut self, id: &BackupId, locked: bool) {
        self.modify_backup(id, |x| x.locked = locked, |x| x.locked = locked);
    }

    /// Read a ZIP member to EOF to check both its CRC and its declared length.
    fn read_zip_member(
        mut member: zip::read::ZipFile<'_, std::fs::File>,
        writer: &mut impl Write,
    ) -> Result<(), AnyError> {
        if std::io::copy(&mut member, writer)? != member.size() {
            return Err("Invalid ZIP member size".into());
        }
        Ok(())
    }

    /// Returns whether the backup is valid.
    pub fn validate(&self, backup_id: BackupId) -> bool {
        let Some((full, diff)) = self.find_by_id(&backup_id) else {
            return false;
        };
        if self.is_record() {
            return self.check_record_content().is_ok();
        }
        self.validate_files(
            &full.name,
            full.format(),
            full.files.keys(),
            full.registry.hash.is_some(),
        ) && diff.is_none_or(|diff| {
            diff.only_inherits_and_overrides()
                || self.validate_files(
                    &diff.name,
                    diff.format(),
                    diff.files.iter().filter_map(|(path, file)| file.as_ref().map(|_| path)),
                    diff.registry.as_ref().is_some_and(|reg| reg.hash.is_some()),
                )
        })
    }

    fn validate_files<'a>(
        &self,
        name: &str,
        format: BackupFormat,
        files: impl Iterator<Item = &'a String>,
        has_registry: bool,
    ) -> bool {
        let folder = self.path.joined(name);
        let mut archive = match format {
            BackupFormat::Simple => None,
            BackupFormat::Zip => match folder.open().ok().and_then(|f| zip::ZipArchive::new(f).ok()) {
                Some(archive) => Some(archive),
                None => return false,
            },
        };
        for file in files {
            let original = StrictPath::new(file);
            if let Some(archive) = &mut archive {
                let Some(stored) = self.mapping.game_file_for_zip_immutable(&original) else {
                    return false;
                };
                let Ok(member) = archive.by_name(&stored) else {
                    return false;
                };
                if Self::read_zip_member(member, &mut std::io::sink()).is_err() {
                    return false;
                }
            } else if !self
                .mapping
                .game_file_immutable(&self.path, &original, name)
                .is_some_and(|stored| stored.is_file())
            {
                return false;
            }
        }
        if !has_registry {
            return true;
        }
        match &mut archive {
            None => registry::Format::ALL
                .iter()
                .any(|f| folder.joined(f.filename()).is_file()),
            Some(archive) => registry::Format::ALL.iter().any(|f| {
                archive
                    .by_name(f.filename())
                    .is_ok_and(|member| Self::read_zip_member(member, &mut std::io::sink()).is_ok())
            }),
        }
    }

    fn open_restore_zip<'a>(
        containers: &'a mut HashMap<StrictPath, zip::ZipArchive<std::fs::File>>,
        path: &StrictPath,
    ) -> Result<&'a mut zip::ZipArchive<std::fs::File>, AnyError> {
        use std::collections::hash_map::Entry;
        Ok(match containers.entry(path.clone()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let handle = path.open().map_err(|e| format!("{}: {e}", path.render()))?;
                entry.insert(zip::ZipArchive::new(handle).map_err(|e| format!("{}: {e}", path.render()))?)
            }
        })
    }

    /// Load the registry data that a restore would apply.
    /// Fails if the mapping says that there should be some, but none can be read.
    fn check_restore_registry(
        &self,
        scan: &ScanInfo,
        toggled: &ToggledRegistry,
    ) -> Result<Option<registry::Hives>, AnyError> {
        if !scan.found_registry_keys.is_empty() {
            let needs_restore = scan.found_registry_keys.iter().any(|(path, entry)| {
                let key_enabled = !entry.ignored && !toggled.is_ignored(&scan.game_name, path, None);
                (key_enabled && entry.change.is_changed())
                    || entry.values.iter().any(|(value_name, value)| {
                        !value.ignored
                            && !toggled.is_ignored(&scan.game_name, path, Some(value_name))
                            && value.change.is_changed()
                    })
            });
            if !needs_restore {
                return Ok(None);
            }
        }

        let (hives, hash) = match &scan.backup {
            None => return Ok(None),
            Some(Backup::Full(full)) => (
                self.registry_content_in(&full.name, &full.format()),
                full.registry.hash.as_ref(),
            ),
            Some(Backup::Differential(diff)) => match &diff.registry {
                // Don't fall back to older data from the full backup.
                Some(registry) => (
                    self.registry_content_in(&diff.name, &diff.format()),
                    registry.hash.as_ref(),
                ),
                None => {
                    // Old backups could share a name. Use the same data as a lookup by name,
                    // but only require it if there's no doubt which backup this is.
                    let id = BackupId::Named(diff.name.clone());
                    let names = self
                        .mapping
                        .backups
                        .iter()
                        .flat_map(|full| std::iter::once(&full.name).chain(full.children.iter().map(|x| &x.name)));
                    let unique = names.filter(|x| **x == diff.name).count() == 1;
                    let full = self.find_by_id(&id).filter(|_| unique).map(|(full, _)| full);
                    (self.registry_content(&id), full.and_then(|x| x.registry.hash.as_ref()))
                }
            },
        };
        if hash.is_some() && hives.is_none() {
            return Err("Unable to read registry backup".into());
        }
        Ok(hives)
    }

    /// Read every file that a restore would write before it changes any live data.
    /// Returns the hash that each restored file should have afterward.
    fn check_restore_files<'a>(
        &self,
        scan: &'a ScanInfo,
        containers: &mut HashMap<StrictPath, zip::ZipArchive<std::fs::File>>,
    ) -> Result<Vec<CheckedRestoreFile<'a>>, AnyError> {
        use sha1::Digest;

        let mut checked = vec![];
        for (key, file) in &scan.found_files {
            if !file.change().is_changed() || file.ignored {
                continue;
            }
            let mut digest = sha1::Sha1::new();
            if let Some(container) = &file.container {
                let archive = Self::open_restore_zip(containers, container)?;
                let context = |e: AnyError| format!("{} ({}): {e}", container.render(), key.raw());
                let member = archive.by_name(key.raw()).map_err(|e| context(e.into()))?;
                Self::read_zip_member(member, &mut digest).map_err(context)?;
            } else {
                if !key.is_file() {
                    return Err(format!("Backup file not found or not a regular file: {}", key.render()).into());
                }
                key.open()
                    .and_then(|mut x| std::io::copy(&mut x, &mut digest))
                    .map_err(|e| format!("{}: {e}", key.render()))?;
            }
            let expected_hash = format!("{:x}", digest.finalize());
            if self.is_record() && expected_hash != file.hash {
                return Err(format!("Backup file does not match its record: {}", key.render()).into());
            }
            if !file.hash.is_empty() && expected_hash != file.hash {
                // The mapping records the hash from the backup's scan. If the file changed
                // before it was copied, then the backup is intact, but the hash is stale.
                log::warn!("[{}] backup file does not match mapping: {key:?}", self.mapping.name);
            }
            checked.push(CheckedRestoreFile {
                scan_key: key,
                target: file.effective(key),
                expected_hash,
            });
        }

        Ok(checked)
    }
}

struct CheckedRestoreFile<'a> {
    scan_key: &'a StrictPath,
    target: &'a StrictPath,
    expected_hash: String,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum BackupKind {
    #[default]
    Full,
    Differential,
}

#[derive(Clone, Debug, Default)]
pub struct BackupLayout {
    pub base: StrictPath,
    games: HashMap<String, StrictPath>,
    games_lowercase: HashMap<String, StrictPath>,
    invalid_games: HashMap<String, StrictPath>,
    invalid_games_lowercase: HashMap<String, StrictPath>,
}

impl BackupLayout {
    pub fn new(base: StrictPath) -> Self {
        let (games, invalid_games) = Self::load_all(&base);
        let games_lowercase = games.iter().map(|(k, v)| (k.to_lowercase(), v.clone())).collect();
        let invalid_games_lowercase = invalid_games
            .iter()
            .map(|(k, v)| (k.to_lowercase(), v.clone()))
            .collect();
        Self {
            base,
            games,
            games_lowercase,
            invalid_games,
            invalid_games_lowercase,
        }
    }

    pub fn load(base: &StrictPath) -> HashMap<String, StrictPath> {
        Self::load_all(base).0
    }

    fn load_all(base: &StrictPath) -> (HashMap<String, StrictPath>, HashMap<String, StrictPath>) {
        let mut games = HashMap::new();
        let mut invalid_games = HashMap::new();

        let Ok(base_interpreted) = base.interpret() else {
            return (games, invalid_games);
        };

        for entry in walkdir::WalkDir::new(base_interpreted)
            .max_depth(1)
            .follow_links(false)
            .into_iter()
            .skip(1) // the base path itself
            .filter_map(|x| crate::scan::filter_map_walkdir("ludusavi::BackupLayout", x))
            .filter(|x| x.file_type().is_dir())
        {
            let folder_name = entry.file_name().to_string_lossy().into_owned();
            let game_dir = StrictPath::from(&entry);
            let mapping_file = GameLayout::mapping_file(&game_dir);
            let mapping = IndividualMapping::try_load(&mapping_file);

            // Self-contained backups don't need the shared mapping, even if it's missing or damaged.
            let mut name = folder_name.clone();
            if !matches!(mapping, Ok(Some(_)))
                && let Some(record_name) = record::find_game_name(&game_dir)
            {
                games.entry(record_name.clone()).or_insert_with(|| game_dir.clone());
                name = record_name;
            }

            match mapping {
                Ok(Some(mapping)) => {
                    games.insert(mapping.name.clone(), game_dir);
                }
                Ok(None) => {
                    let holds_backups = IndividualMapping::new(folder_name)
                        .irrelevant_parents(&game_dir)
                        .into_iter()
                        .any(|x| x.is_file() || x.is_dir());
                    if holds_backups {
                        log::warn!("Found backup directory without mapping: {:?}", game_dir);
                        invalid_games.insert(name, game_dir);
                    }
                }
                Err(e) => {
                    log::warn!("Ignoring unloadable mapping: {:?} | {:?}", mapping_file, e);
                    invalid_games.insert(name, game_dir);
                }
            }
        }

        (games, invalid_games)
    }

    pub fn game_layout(&self, name: &str) -> GameLayout {
        let path = self.game_folder(name);

        match IndividualMapping::try_load(&GameLayout::mapping_file(&path)) {
            Ok(Some(mut mapping)) => {
                if mapping.name != name {
                    // This can happen if the game name changed in the manifest,
                    // but differs only by capitalization when we're on a case-insensitive OS.
                    // If we don't adjust it, it'll always show up as a new game.
                    log::info!("Updating renamed game: {} -> {}", mapping.name, name);
                    mapping.name = name.to_string();
                }
                GameLayout {
                    path,
                    mapping,
                    mapping_state: MappingState::Ok,
                }
            }
            Ok(None) => GameLayout {
                path,
                mapping: IndividualMapping::new(name.to_string()),
                mapping_state: MappingState::Missing,
            },
            Err(e) => GameLayout {
                path,
                mapping: IndividualMapping::new(name.to_string()),
                mapping_state: MappingState::Unreadable(e.to_string()),
            },
        }
    }

    pub fn try_game_layout(&self, name: &str) -> Option<GameLayout> {
        let path = self.game_folder(name);

        GameLayout::load(path).ok().map(|mut x| {
            if x.mapping.name != name {
                // This can happen if the game name changed in the manifest,
                // but differs only by capitalization when we're on a case-insensitive OS.
                // If we don't adjust it, it'll always show up as a new game.
                log::info!("Updating renamed game: {} -> {}", x.mapping.name, name);
                x.mapping.name = name.to_string();
            }
            x
        })
    }

    pub fn validate_game(&self, name: &str, backup_id: BackupId) -> bool {
        if let BackupId::Named(id) = &backup_id
            && GameLayout::is_record_id(id)
        {
            return match self.game_layout(name).select(&backup_id) {
                // Selecting a record already checks all of its content.
                Ok(layout) => layout.is_record() || layout.validate(backup_id),
                Err(_) => false,
            };
        }

        if backup_id == BackupId::Latest {
            let layout = self.game_layout(name);
            if layout.mapping_state == MappingState::Missing && !self.invalid_games.contains_key(name) {
                return layout.has_only_intact_records();
            }
        }

        self.contains_game(name)
            && !self.invalid_games.contains_key(name)
            && self
                .try_game_layout(name)
                .is_some_and(|mut layout| layout.migrate_backups(false).is_ok() && layout.validate(backup_id))
    }

    /// The start of the name of each self-contained backup's folder.
    pub const RECORD_PREFIX: &'static str = record::PREFIX;

    /// Whether any of the game folders have self-contained backups.
    /// An empty list means all games.
    pub fn has_records(base: &StrictPath, game_folders: &[String]) -> bool {
        let folders = |path: StrictPath| {
            path.read_dir()
                .into_iter()
                .flatten()
                .flatten()
                .filter(|x| x.file_type().is_ok_and(|x| x.is_dir()))
                .map(|x| x.file_name().to_string_lossy().to_string())
                .collect::<Vec<_>>()
        };
        let games = if game_folders.is_empty() {
            folders(base.clone())
        } else {
            game_folders.to_vec()
        };
        games.into_iter().any(|game| {
            folders(base.joined(game))
                .iter()
                .any(|x| x.starts_with(Self::RECORD_PREFIX))
        })
    }

    pub fn find_invalid_game(&self, name: &str) -> Option<String> {
        let lookup = |candidate: &str| -> Option<String> {
            if let Some((key, _)) = self.invalid_games.get_key_value(candidate) {
                return Some(key.clone());
            }
            if !Os::HOST.is_case_sensitive()
                && let Some(path) = self.invalid_games_lowercase.get(&candidate.to_lowercase())
                && let Some(leaf) = path.leaf_lexical()
            {
                return Some(leaf);
            }
            None
        };

        lookup(name).or_else(|| self.game_folder(name).leaf_lexical().and_then(|folder| lookup(&folder)))
    }

    /// An empty directory list would tell Rclone to sync everything.
    pub fn cloud_game_folders<'a>(&self, games: impl Iterator<Item = &'a String>) -> Result<Vec<String>, Error> {
        games
            .map(|game| self.game_folder(game).leaf_lexical())
            .collect::<Option<Vec<_>>>()
            .filter(|folders| !folders.is_empty())
            .ok_or(Error::NoSaveDataFound)
    }

    fn contains_game(&self, name: &str) -> bool {
        self.games.contains_key(name)
            || (!Os::HOST.is_case_sensitive() && self.games_lowercase.contains_key(&name.to_lowercase()))
    }

    pub fn latest_backup(
        &self,
        name: &str,
        scan_kind: ScanKind,
        redirects: &[RedirectConfig],
        reverse_redirects_on_restore: bool,
        toggled_paths: &ToggledPaths,
        only_constructive: bool,
        wine_redirect: Option<&semantic::Wine>,
    ) -> Option<LatestBackup> {
        if self.contains_game(name) {
            let game_layout = self.game_layout(name);
            let latest_timestamp = *game_layout.find_by_id_flattened(&BackupId::Latest)?.when();
            let scan = game_layout.latest_backup(
                scan_kind,
                redirects,
                reverse_redirects_on_restore,
                toggled_paths,
                only_constructive,
                wine_redirect,
            );
            scan.map(|scan| LatestBackup {
                scan,
                when: latest_timestamp,
                registry_content: if cfg!(target_os = "windows") {
                    game_layout.registry_content(&BackupId::Latest)
                } else {
                    None
                },
            })
        } else {
            None
        }
    }

    /// Like [`Self::latest_backup`], but for the newest self-contained record.
    /// This is only meant for deciding whether to create another one.
    pub fn latest_record(
        &self,
        name: &str,
        redirects: &[RedirectConfig],
        reverse_redirects_on_restore: bool,
        toggled_paths: &ToggledPaths,
        only_constructive: bool,
        wine_redirect: Option<&semantic::Wine>,
    ) -> Option<LatestBackup> {
        let layout = self.game_layout(name);
        let newest = layout.list_records().pop()?;
        // Check all of its content, so that we replace a damaged record.
        let record = layout.select(&newest.id()).ok()?;
        Some(LatestBackup {
            scan: record.latest_backup(
                ScanKind::Backup,
                redirects,
                reverse_redirects_on_restore,
                toggled_paths,
                only_constructive,
                wine_redirect,
            )?,
            when: *newest.when(),
            registry_content: if cfg!(target_os = "windows") {
                record.registry_content(&newest.id())
            } else {
                None
            },
        })
    }

    fn generate_total_rename(original_name: &str) -> String {
        format!("ludusavi-renamed-{}", encode_base64_for_folder(original_name))
    }

    pub fn game_folder(&self, game_name: &str) -> StrictPath {
        if let Some(game) = self.games.get::<str>(game_name) {
            return game.clone();
        }
        if !Os::HOST.is_case_sensitive()
            && let Some(game) = self.games_lowercase.get(&game_name.to_lowercase())
        {
            return game.clone();
        }

        let mut safe_name = escape_folder_name(game_name);

        if safe_name.matches(SAFE).count() == safe_name.len() {
            // It's unreadable now, so do a total rename.
            safe_name = Self::generate_total_rename(game_name);
        }

        self.base.joined(&safe_name)
    }

    pub fn restorable_games(&self) -> Vec<String> {
        self.games.keys().cloned().collect()
    }

    pub fn restorable_game_set(&self) -> BTreeSet<String> {
        self.games.keys().cloned().collect()
    }

    pub fn validatable_games(&self) -> Vec<String> {
        self.validatable_game_set().into_iter().collect()
    }

    pub fn validatable_game_set(&self) -> BTreeSet<String> {
        self.games.keys().chain(self.invalid_games.keys()).cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use velcro::{btree_map, hash_map};

    use super::*;
    use crate::testing::{drives_x, make_original_path, mapping_file_key, repo, repo_raw, s};

    mod individual_mapping {
        use pretty_assertions::assert_eq;

        use super::*;

        #[test]
        fn can_generate_drive_folder_name() {
            let mut mapping = IndividualMapping::new("foo".to_owned());
            assert_eq!("drive-0", mapping.drive_folder_name(""));
            assert_eq!("drive-C", mapping.drive_folder_name("C:"));
            assert_eq!("drive-D", mapping.drive_folder_name("D:"));
            assert_eq!("drive-____C", mapping.drive_folder_name(r#"\\?\C:"#));
            assert_eq!("drive-__remote", mapping.drive_folder_name(r#"\\remote"#));
        }

        #[test]
        fn distinct_unc_drives_do_not_collide_to_same_folder() {
            let mut mapping = IndividualMapping::new("foo".to_owned());
            // Two valid but distinct Windows UNC shares that escape to the same
            // string: server "a_b" share "c" vs server "a" share "b_c".
            let folder1 = mapping.drive_folder_name(r#"\\a_b\c"#);
            let folder2 = mapping.drive_folder_name(r#"\\a\b_c"#);

            // They must map to different backup folders, otherwise saves from
            // one share silently overwrite saves from the other.
            assert_ne!(folder1, folder2, "distinct UNC drives collided to folder {folder1}");

            // And both shares must be retained in the drives map, not just the last.
            assert_eq!(
                2,
                mapping.drives.len(),
                "drives map lost an entry: {:?}",
                mapping.drives
            );
        }

        #[test]
        fn drives_differing_only_in_case_do_not_collide_to_same_folder() {
            let mut mapping = IndividualMapping::new("foo".to_owned());
            let folder1 = mapping.drive_folder_name(r#"\\Server\Share"#);
            let folder2 = mapping.drive_folder_name(r#"\\server\share"#);

            assert_ne!(folder1.to_lowercase(), folder2.to_lowercase());
            assert_eq!(folder1, mapping.drive_folder_name(r#"\\Server\Share"#));
            assert_eq!(folder2, mapping.drive_folder_name(r#"\\server\share"#));
            assert_eq!(2, mapping.drives.len());
        }
    }

    mod backup_layout {
        use pretty_assertions::assert_eq;

        use crate::testing::{repo_file_raw, repo_path, repo_path_raw};

        use super::*;

        fn layout() -> BackupLayout {
            BackupLayout::new(StrictPath::new(format!("{}/tests/backup", repo_raw())))
        }

        fn game_layout(name: &str, path: &str) -> GameLayout {
            GameLayout {
                path: StrictPath::new(path.to_string()),
                mapping: IndividualMapping::new(name.to_string()),
                ..Default::default()
            }
        }

        fn drives() -> BTreeMap<String, String> {
            let (drive, _) = StrictPath::cwd().unwrap().split_drive().unwrap();
            let folder = IndividualMapping::new_drive_folder_name(&drive);
            btree_map! { folder: drive }
        }

        #[test]
        fn can_find_existing_game_folder_with_matching_name() {
            assert_eq!(repo_path_raw("tests/backup/game1"), layout().game_folder("game1"));
        }

        #[test]
        fn can_find_existing_game_folder_with_rename() {
            assert_eq!(
                repo_path_raw("tests/backup/game3-renamed"),
                layout().game_folder("game3")
            );
        }

        #[test]
        fn can_determine_game_folder_that_does_not_exist_without_rename() {
            assert_eq!(
                repo_path("tests/backup/nonexistent"),
                layout().game_folder("nonexistent")
            );
        }

        #[test]
        fn can_determine_game_folder_that_does_not_exist_with_partial_rename() {
            assert_eq!(repo_path("tests/backup/foo_bar"), layout().game_folder("foo:bar"));
        }

        #[test]
        fn can_determine_game_folder_that_does_not_exist_with_total_rename() {
            assert_eq!(
                repo_path("tests/backup/ludusavi-renamed-Kioq"),
                layout().game_folder("***")
            );
        }

        #[test]
        fn can_determine_game_folder_by_escaping_dots_at_start_and_end() {
            assert_eq!(repo_path("tests/backup/_._"), layout().game_folder("..."));
        }

        #[test]
        fn can_find_irrelevant_backup_files() {
            assert_eq!(
                vec![repo_path_raw("tests/backup/game1/drive-X/file2.txt")],
                game_layout("game1", &repo_file_raw("tests/backup/game1"))
                    .find_irrelevant_backup_files(SOLO, &[repo_path("tests/backup/game1/drive-X/file1.txt")])
            );
            assert_eq!(
                Vec::<StrictPath>::new(),
                game_layout("game1", &repo_file("tests/backup/game1")).find_irrelevant_backup_files(
                    SOLO,
                    &[
                        repo_path("tests/backup/game1/drive-X/file1.txt"),
                        repo_path("tests/backup/game1/drive-X/file2.txt"),
                    ]
                )
            );
        }

        fn past() -> chrono::DateTime<chrono::Utc> {
            chrono::NaiveDate::from_ymd_opt(2000, 1, 2)
                .unwrap()
                .and_hms_opt(3, 4, 1)
                .unwrap()
                .and_local_timezone(chrono::Utc)
                .unwrap()
        }

        fn past2() -> chrono::DateTime<chrono::Utc> {
            chrono::NaiveDate::from_ymd_opt(2000, 1, 2)
                .unwrap()
                .and_hms_opt(3, 4, 2)
                .unwrap()
                .and_local_timezone(chrono::Utc)
                .unwrap()
        }

        fn now() -> chrono::DateTime<chrono::Utc> {
            chrono::NaiveDate::from_ymd_opt(2000, 1, 2)
                .unwrap()
                .and_hms_opt(3, 4, 5)
                .unwrap()
                .and_local_timezone(chrono::Utc)
                .unwrap()
        }

        fn now_str() -> String {
            "20000102T030405Z".to_string()
        }

        fn wine_semantics(prefix: &str) -> BackupSemantics {
            BackupSemantics {
                directories: btree_map! {
                    prefix.to_string(): DirectorySemantics {
                        kind: SemanticDirKind::Wine,
                    },
                },
            }
        }

        fn wine_redirect_context(prefix: &str, wine_user: &str) -> semantic::Wine {
            semantic::Wine {
                detected: true,
                preferred_prefix: Some(semantic::Prefix {
                    path: StrictPath::new(prefix),
                    wine_user: wine_user.to_string(),
                }),
                known_folders: None,
            }
        }

        fn repo_file(path: &str) -> String {
            format!("{}/{}", repo_raw(), path)
        }

        #[test]
        fn can_plan_backup_when_empty() {
            let scan = ScanInfo::default();
            let layout = GameLayout {
                path: StrictPath::new(format!("{}/tests/backup/game1", repo_raw())),
                mapping: IndividualMapping::new("game1".to_string()),
                ..Default::default()
            };
            assert!(matches!(
                layout.plan_backup(&scan, &now(), &BackupFormats::default(), Retention::default()),
                BackupPlan::None
            ));
        }

        #[test]
        fn can_plan_backup_kind_when_first_time() {
            let layout = GameLayout::default();
            assert_eq!(BackupKind::Full, layout.plan_backup_kind(Retention::default()));
        }

        #[test]
        fn can_plan_backup_kind_when_merged_single_full() {
            let layout = GameLayout {
                mapping: IndividualMapping {
                    backups: VecDeque::from_iter(vec![FullBackup::default()]),
                    ..Default::default()
                },
                ..Default::default()
            };
            assert_eq!(BackupKind::Full, layout.plan_backup_kind(Retention::new(1, 0)));
        }

        #[test]
        fn can_plan_backup_kind_when_locked_single_full() {
            let layout = GameLayout {
                mapping: IndividualMapping {
                    backups: VecDeque::from_iter(vec![FullBackup {
                        locked: true,
                        ..Default::default()
                    }]),
                    ..Default::default()
                },
                ..Default::default()
            };
            assert_eq!(BackupKind::Full, layout.plan_backup_kind(Retention::new(1, 0)));
        }

        #[test]
        fn can_plan_backup_kind_when_multiple_full() {
            let layout = GameLayout {
                mapping: IndividualMapping {
                    backups: VecDeque::from_iter(vec![FullBackup::default()]),
                    ..Default::default()
                },
                ..Default::default()
            };
            assert_eq!(BackupKind::Full, layout.plan_backup_kind(Retention::new(2, 0)));
        }

        #[test]
        fn can_plan_backup_kind_when_single_full_with_differential() {
            let layout = GameLayout {
                mapping: IndividualMapping {
                    backups: VecDeque::from_iter(vec![FullBackup::default()]),
                    ..Default::default()
                },
                ..Default::default()
            };
            assert_eq!(BackupKind::Differential, layout.plan_backup_kind(Retention::new(1, 1)));
        }

        #[test]
        fn can_plan_backup_kind_when_single_full_with_differential_rollover() {
            let layout = GameLayout {
                mapping: IndividualMapping {
                    backups: VecDeque::from_iter(vec![FullBackup {
                        children: VecDeque::from(vec![DifferentialBackup::default()]),
                        ..Default::default()
                    }]),
                    ..Default::default()
                },
                ..Default::default()
            };
            assert_eq!(BackupKind::Differential, layout.plan_backup_kind(Retention::new(1, 1)));
        }

        #[test]
        fn can_plan_backup_kind_when_multiple_full_with_differential_room_remaining() {
            let layout = GameLayout {
                mapping: IndividualMapping {
                    backups: VecDeque::from_iter(vec![
                        FullBackup {
                            children: VecDeque::from(vec![
                                DifferentialBackup::default(),
                                DifferentialBackup::default(),
                            ]),
                            ..Default::default()
                        },
                        FullBackup {
                            children: VecDeque::from(vec![DifferentialBackup::default()]),
                            ..Default::default()
                        },
                    ]),
                    ..Default::default()
                },
                ..Default::default()
            };
            assert_eq!(BackupKind::Differential, layout.plan_backup_kind(Retention::new(2, 2)));
        }

        #[test]
        fn can_plan_backup_kind_when_multiple_full_with_differential_at_limit() {
            let layout = GameLayout {
                mapping: IndividualMapping {
                    backups: VecDeque::from_iter(vec![
                        FullBackup {
                            children: VecDeque::from(vec![
                                DifferentialBackup::default(),
                                DifferentialBackup::default(),
                            ]),
                            ..Default::default()
                        },
                        FullBackup {
                            children: VecDeque::from(vec![
                                DifferentialBackup::default(),
                                DifferentialBackup::default(),
                            ]),
                            ..Default::default()
                        },
                    ]),
                    ..Default::default()
                },
                ..Default::default()
            };
            assert_eq!(BackupKind::Full, layout.plan_backup_kind(Retention::new(2, 2)));
        }

        #[test]
        fn can_plan_backup_kind_when_single_full_with_differential_at_limit_but_locked() {
            let layout = GameLayout {
                mapping: IndividualMapping {
                    backups: VecDeque::from_iter(vec![FullBackup {
                        children: VecDeque::from(vec![
                            DifferentialBackup::default(),
                            DifferentialBackup {
                                locked: true,
                                ..Default::default()
                            },
                        ]),
                        ..Default::default()
                    }]),
                    ..Default::default()
                },
                ..Default::default()
            };
            assert_eq!(BackupKind::Differential, layout.plan_backup_kind(Retention::new(1, 2)));
        }

        #[test]
        fn can_generate_backup_name_when_single_full_has_locked_differential() {
            let mut layout = GameLayout::default();
            layout.mapping.backups.push_back(FullBackup {
                name: SOLO.to_string(),
                children: VecDeque::from([DifferentialBackup {
                    locked: true,
                    ..Default::default()
                }]),
                ..Default::default()
            });

            let name = |layout: &GameLayout| {
                layout.generate_backup_name(
                    &BackupKind::Full,
                    &now(),
                    &BackupFormats::default(),
                    Retention::new(1, 0),
                )
            };
            assert_eq!(format!("backup-{}", now_str()), name(&layout));

            layout.mapping.backups[0].children[0].locked = false;
            assert_eq!(SOLO, name(&layout));
        }

        #[test]
        fn can_plan_full_backup_with_files() {
            let scan = ScanInfo {
                found_files: hash_map! {
                    repo_file("new").into(): ScannedFile::with_change(1, "n", ScanChange::New),
                    repo_file("different").into(): ScannedFile::with_change(2, "d", ScanChange::Different),
                    repo_file("removed").into(): ScannedFile::with_change(3, "r", ScanChange::Removed),
                    repo_file("same").into(): ScannedFile::with_change(5, "s", ScanChange::Same),
                    repo_file("unknown").into(): ScannedFile::with_change(6, "u", ScanChange::Unknown),
                },
                ..Default::default()
            };
            let layout = GameLayout::default();
            assert_eq!(
                FullBackup {
                    name: SOLO.to_string(),
                    when: now(),
                    os: Some(Os::HOST),
                    files: btree_map! {
                        StrictPath::new(repo_file("new")).render(): IndividualMappingFile { hash: "n".into(), size: 1 },
                        StrictPath::new(repo_file("different")).render(): IndividualMappingFile { hash: "d".into(), size: 2 },
                        StrictPath::new(repo_file("same")).render(): IndividualMappingFile { hash: "s".into(), size: 5 },
                    },
                    ..Default::default()
                },
                layout.plan_full_backup(
                    &scan,
                    &now(),
                    &BackupFormats::default(),
                    Retention::default(),
                    &PlannedRegistry::read(&scan),
                ),
            );
        }

        #[test]
        #[cfg(target_os = "windows")]
        fn can_plan_full_backup_with_registry() {
            use crate::scan::registry::{Entries, Entry, Hives, Keys};

            // `Hives` only loads values that actually exist.
            // Realistically, if a value is marked as removed`, then it won't exist, so `Hives` won't load it.
            // The removed value here only makes it into the plan because it actually does exist.
            let scan = ScanInfo {
                found_registry_keys: hash_map! {
                    "HKEY_CURRENT_USER/Software/Ludusavi".into(): ScannedRegistry::new().change_as(ScanChange::New).ignored(),
                    "HKEY_CURRENT_USER/Software/Ludusavi/game3".into(): ScannedRegistry::new().change_as(ScanChange::Different)
                        .with_value("binary", ScanChange::New, false)
                        .with_value("dword", ScanChange::Different, false)
                        .with_value("expandSz", ScanChange::Removed, false)
                        .with_value("multiSz", ScanChange::Same, false)
                        .with_value("qword", ScanChange::Same, true)
                        .with_value("sz", ScanChange::Unknown, false),
                    "HKEY_CURRENT_USER/Software/Ludusavi/other".into(): ScannedRegistry::new().change_as(ScanChange::Removed)
                },
                ..Default::default()
            };
            let layout = GameLayout::default();
            let hives = Hives(btree_map! {
                s("HKEY_CURRENT_USER"): Keys(btree_map! {
                    s("Software\\Ludusavi\\game3"): Entries(btree_map! {
                        s("sz"): Entry::Sz("foo".into()),
                        s("multiSz"): Entry::MultiSz("bar".into()),
                        s("expandSz"): Entry::ExpandSz("baz".into()),
                        s("dword"): Entry::Dword(1),
                        s("binary"): Entry::Binary(vec![65]),
                    }),
                })
            });
            assert_eq!(
                FullBackup {
                    name: SOLO.to_string(),
                    when: now(),
                    os: Some(Os::HOST),
                    registry: IndividualMappingRegistry {
                        hash: hives.sha1(registry::Format::Reg),
                    },
                    ..Default::default()
                },
                layout.plan_full_backup(
                    &scan,
                    &now(),
                    &BackupFormats::default(),
                    Retention::default(),
                    &PlannedRegistry::read(&scan),
                ),
            );
        }

        #[test]
        fn can_plan_differential_backup_with_files() {
            let scan = ScanInfo {
                found_files: hash_map! {
                    repo_file("new").into(): ScannedFile::with_change(1, "n", ScanChange::New),
                    repo_file("different").into(): ScannedFile::with_change(2, "d+", ScanChange::Different),
                    repo_file("removed").into(): ScannedFile::with_change(0, "", ScanChange::Removed),
                    repo_file("same").into(): ScannedFile::with_change(5, "s", ScanChange::Same),
                    repo_file("unknown").into(): ScannedFile::with_change(6, "u", ScanChange::Unknown),
                },
                ..Default::default()
            };
            let layout = GameLayout {
                mapping: IndividualMapping {
                    drives: drives(),
                    backups: VecDeque::from_iter(vec![FullBackup {
                        name: SOLO.to_string(),
                        when: past(),
                        files: btree_map! {
                            StrictPath::new(repo_file("different")).render(): IndividualMappingFile { hash: "d".into(), size: 2 },
                            StrictPath::new(repo_file("removed")).render(): IndividualMappingFile { hash: "r".into(), size: 3 },
                            StrictPath::new(repo_file("same")).render(): IndividualMappingFile { hash: "s".into(), size: 5 },
                        },
                        ..Default::default()
                    }]),
                    ..Default::default()
                },
                ..Default::default()
            };
            assert_eq!(
                DifferentialBackup {
                    name: format!("backup-{}-diff", now_str()),
                    when: now(),
                    os: Some(Os::HOST),
                    files: btree_map! {
                        StrictPath::new(repo_file("new")).render(): Some(IndividualMappingFile { hash: "n".into(), size: 1 }),
                        StrictPath::new(repo_file("different")).render(): Some(IndividualMappingFile { hash: "d+".into(), size: 2 }),
                        StrictPath::new(repo_file("removed")).render(): None,
                    },
                    registry: None,
                    ..Default::default()
                },
                layout.plan_differential_backup(
                    &scan,
                    &now(),
                    &BackupFormats::default(),
                    Retention::default(),
                    &PlannedRegistry::read(&scan),
                ),
            );
        }

        #[test]
        fn can_plan_second_differential_backup_with_different_ignored_files() {
            let scan = ScanInfo {
                found_files: hash_map! {
                    // Ignored in first differential backup:
                    repo_file("file1").into(): ScannedFile::with_change(1, "1", ScanChange::New).ignored(),
                    // Newly ignored:
                    repo_file("file2").into(): ScannedFile::with_change(2, "2", ScanChange::Same).ignored(),
                    // Just here to keep the backup from being inert (all ignores):
                    repo_file("file3").into(): ScannedFile::with_change(3, "3", ScanChange::Same),
                },
                ..Default::default()
            };
            let layout = GameLayout {
                mapping: IndividualMapping {
                    drives: drives(),
                    backups: VecDeque::from_iter(vec![FullBackup {
                        name: SOLO.to_string(),
                        when: past(),
                        files: btree_map! {
                            StrictPath::new(repo_file("file1")).render(): IndividualMappingFile { hash: "1".into(), size: 1 },
                            StrictPath::new(repo_file("file2")).render(): IndividualMappingFile { hash: "2".into(), size: 2 },
                            StrictPath::new(repo_file("file3")).render(): IndividualMappingFile { hash: "3".into(), size: 3 },
                        },
                        children: VecDeque::from([DifferentialBackup {
                            name: format!("backup-{}-diff", now_str()),
                            when: now(),
                            os: Some(Os::HOST),
                            files: btree_map! {
                                StrictPath::new(repo_file("file1")).render(): None,
                            },
                            ..Default::default()
                        }]),
                        ..Default::default()
                    }]),
                    ..Default::default()
                },
                ..Default::default()
            };
            assert_eq!(
                DifferentialBackup {
                    name: format!("backup-{}-2-diff", now_str()),
                    when: now(),
                    os: Some(Os::HOST),
                    files: btree_map! {
                        // This matches the latest composite,
                        // but we have to reiterate this in the new differential:
                        StrictPath::new(repo_file("file1")).render(): None,
                        // New ignore:
                        StrictPath::new(repo_file("file2")).render(): None,
                    },
                    registry: None,
                    ..Default::default()
                },
                layout.plan_differential_backup(
                    &scan,
                    &now(),
                    &BackupFormats::default(),
                    Retention::default(),
                    &PlannedRegistry::read(&scan),
                ),
            );
        }

        #[test]
        #[cfg(target_os = "windows")]
        fn can_plan_differential_backup_with_registry_new() {
            use crate::scan::registry::{Entries, Hives, Keys};

            let scan = ScanInfo {
                found_registry_keys: hash_map! {
                    "HKEY_CURRENT_USER/Software/Ludusavi/other".into(): ScannedRegistry::new().change_as(ScanChange::New)
                },
                ..Default::default()
            };
            let layout = GameLayout {
                mapping: IndividualMapping {
                    backups: VecDeque::from_iter(vec![FullBackup {
                        name: SOLO.to_string(),
                        when: past(),
                        registry: IndividualMappingRegistry { hash: None },
                        ..Default::default()
                    }]),
                    ..Default::default()
                },
                ..Default::default()
            };
            let hives = Hives(btree_map! {
                s("HKEY_CURRENT_USER"): Keys(btree_map! {
                    s("Software\\Ludusavi\\other"): Entries::default()
                })
            });
            assert_eq!(
                DifferentialBackup {
                    name: format!("backup-{}-diff", now_str()),
                    when: now(),
                    os: Some(Os::HOST),
                    registry: Some(IndividualMappingRegistry {
                        hash: hives.sha1(registry::Format::Reg),
                    }),
                    ..Default::default()
                },
                layout.plan_differential_backup(
                    &scan,
                    &now(),
                    &BackupFormats::default(),
                    Retention::default(),
                    &PlannedRegistry::read(&scan),
                ),
            );
        }

        #[test]
        #[cfg(target_os = "windows")]
        fn can_plan_differential_backup_with_registry_changed() {
            use crate::scan::registry::{Entries, Hives, Keys};

            let scan = ScanInfo {
                found_registry_keys: hash_map! {
                    "HKEY_CURRENT_USER/Software/Ludusavi/other".into(): ScannedRegistry::new().change_as(ScanChange::Different)
                        .with_value("removed", ScanChange::Removed, false)
                        // Fake registry values are ignored because `Hives` re-reads the actual registry.
                        .with_value("fake", ScanChange::New, false)
                },
                ..Default::default()
            };
            let layout = GameLayout {
                mapping: IndividualMapping {
                    backups: VecDeque::from_iter(vec![FullBackup {
                        name: SOLO.to_string(),
                        when: past(),
                        registry: IndividualMappingRegistry {
                            hash: Some("foo".into()),
                        },
                        ..Default::default()
                    }]),
                    ..Default::default()
                },
                ..Default::default()
            };
            let hives = Hives(btree_map! {
                s("HKEY_CURRENT_USER"): Keys(btree_map! {
                    s("Software\\Ludusavi\\other"): Entries::default()
                })
            });
            assert_eq!(
                DifferentialBackup {
                    name: format!("backup-{}-diff", now_str()),
                    when: now(),
                    os: Some(Os::HOST),
                    registry: Some(IndividualMappingRegistry {
                        hash: hives.sha1(registry::Format::Reg),
                    }),
                    ..Default::default()
                },
                layout.plan_differential_backup(
                    &scan,
                    &now(),
                    &BackupFormats::default(),
                    Retention::default(),
                    &PlannedRegistry::read(&scan),
                ),
            );
        }

        #[test]
        #[cfg(target_os = "windows")]
        fn can_plan_differential_backup_with_registry_unchanged() {
            use crate::scan::registry::{Entries, Hives, Keys};

            let scan = ScanInfo {
                found_registry_keys: hash_map! {
                    "HKEY_CURRENT_USER/Software/Ludusavi/other".into(): ScannedRegistry::new().change_as(ScanChange::Same)
                },
                ..Default::default()
            };
            let hives = Hives(btree_map! {
                s("HKEY_CURRENT_USER"): Keys(btree_map! {
                    s("Software\\Ludusavi\\other"): Entries::default()
                })
            });
            let layout = GameLayout {
                mapping: IndividualMapping {
                    backups: VecDeque::from_iter(vec![FullBackup {
                        name: SOLO.to_string(),
                        when: past(),
                        registry: IndividualMappingRegistry {
                            hash: hives.sha1(registry::Format::Reg),
                        },
                        ..Default::default()
                    }]),
                    ..Default::default()
                },
                ..Default::default()
            };
            assert_eq!(
                DifferentialBackup {
                    name: format!("backup-{}-diff", now_str()),
                    when: now(),
                    os: Some(Os::HOST),
                    registry: None,
                    ..Default::default()
                },
                layout.plan_differential_backup(
                    &scan,
                    &now(),
                    &BackupFormats::default(),
                    Retention::default(),
                    &PlannedRegistry::read(&scan),
                ),
            );
        }

        #[test]
        #[cfg(target_os = "windows")]
        fn can_plan_differential_backup_with_registry_removed() {
            let scan = ScanInfo {
                found_registry_keys: hash_map! {
                    "HKEY_CURRENT_USER/Software/Ludusavi/other".into(): ScannedRegistry::new().change_as(ScanChange::Removed)
                },
                ..Default::default()
            };
            let layout = GameLayout {
                mapping: IndividualMapping {
                    backups: VecDeque::from_iter(vec![FullBackup {
                        name: SOLO.to_string(),
                        when: past(),
                        registry: IndividualMappingRegistry {
                            hash: Some("foo".into()),
                        },
                        ..Default::default()
                    }]),
                    ..Default::default()
                },
                ..Default::default()
            };
            let planned = layout.plan_differential_backup(
                &scan,
                &now(),
                &BackupFormats::default(),
                Retention::default(),
                &PlannedRegistry::read(&scan),
            );
            assert_eq!(
                DifferentialBackup {
                    name: format!("backup-{}-diff", now_str()),
                    when: now(),
                    os: Some(Os::HOST),
                    registry: Some(IndividualMappingRegistry { hash: None }),
                    ..Default::default()
                },
                planned,
            );
            assert!(planned.only_inherits_and_overrides());
            assert!(
                !DifferentialBackup {
                    registry: Some(IndividualMappingRegistry {
                        hash: Some("bar".into()),
                    }),
                    ..planned
                }
                .only_inherits_and_overrides()
            );
        }

        #[test]
        fn can_forget_excess_backups_without_locks() {
            let mut layout = GameLayout {
                mapping: IndividualMapping {
                    backups: VecDeque::from_iter(vec![
                        FullBackup {
                            name: "1".to_string(),
                            children: VecDeque::from_iter(vec![DifferentialBackup {
                                name: "1-a".to_string(),
                                ..Default::default()
                            }]),
                            ..Default::default()
                        },
                        FullBackup {
                            name: "2".to_string(),
                            children: VecDeque::from_iter(vec![
                                DifferentialBackup {
                                    name: "2-a".to_string(),
                                    ..Default::default()
                                },
                                DifferentialBackup {
                                    name: "2-b".to_string(),
                                    ..Default::default()
                                },
                            ]),
                            ..Default::default()
                        },
                    ]),
                    ..Default::default()
                },
                ..Default::default()
            };

            layout.forget_excess_backups(Retention::new(1, 1));
            assert_eq!(
                VecDeque::from_iter(vec![FullBackup {
                    name: "2".to_string(),
                    children: VecDeque::from_iter(vec![DifferentialBackup {
                        name: "2-b".to_string(),
                        ..Default::default()
                    }]),
                    ..Default::default()
                },]),
                layout.mapping.backups,
            );
        }

        #[test]
        fn can_forget_excess_backups_without_locks_using_duplicate_name() {
            let mut layout = GameLayout {
                mapping: IndividualMapping {
                    backups: VecDeque::from_iter(vec![
                        FullBackup {
                            name: SOLO.to_string(),
                            comment: Some("old".to_string()),
                            ..Default::default()
                        },
                        FullBackup {
                            name: SOLO.to_string(),
                            comment: Some("new".to_string()),
                            ..Default::default()
                        },
                    ]),
                    ..Default::default()
                },
                ..Default::default()
            };

            layout.forget_excess_backups(Retention::new(1, 0));
            assert_eq!(
                VecDeque::from_iter(vec![FullBackup {
                    name: SOLO.to_string(),
                    comment: Some("new".to_string()),
                    ..Default::default()
                },]),
                layout.mapping.backups,
            );
        }

        #[test]
        fn can_forget_excess_backups_with_locks() {
            let mut layout = GameLayout {
                mapping: IndividualMapping {
                    backups: VecDeque::from_iter(vec![
                        FullBackup {
                            name: "1".to_string(),
                            locked: true,
                            children: VecDeque::from_iter(vec![
                                DifferentialBackup {
                                    name: "1-a".to_string(),
                                    ..Default::default()
                                },
                                DifferentialBackup {
                                    name: "1-b".to_string(),
                                    ..Default::default()
                                },
                            ]),
                            ..Default::default()
                        },
                        FullBackup {
                            name: "2".to_string(),
                            children: VecDeque::from_iter(vec![
                                DifferentialBackup {
                                    name: "2-a".to_string(),
                                    ..Default::default()
                                },
                                DifferentialBackup {
                                    name: "2-b".to_string(),
                                    locked: true,
                                    ..Default::default()
                                },
                                DifferentialBackup {
                                    name: "2-c".to_string(),
                                    ..Default::default()
                                },
                            ]),
                            ..Default::default()
                        },
                        FullBackup {
                            name: "3".to_string(),
                            ..Default::default()
                        },
                        FullBackup {
                            name: "4".to_string(),
                            ..Default::default()
                        },
                    ]),
                    ..Default::default()
                },
                ..Default::default()
            };

            layout.forget_excess_backups(Retention::new(1, 1));
            assert_eq!(
                VecDeque::from_iter(vec![
                    FullBackup {
                        name: "1".to_string(),
                        locked: true,
                        children: VecDeque::from_iter(vec![DifferentialBackup {
                            name: "1-b".to_string(),
                            ..Default::default()
                        }]),
                        ..Default::default()
                    },
                    FullBackup {
                        name: "2".to_string(),
                        children: VecDeque::from_iter(vec![
                            DifferentialBackup {
                                name: "2-b".to_string(),
                                locked: true,
                                ..Default::default()
                            },
                            DifferentialBackup {
                                name: "2-c".to_string(),
                                ..Default::default()
                            }
                        ]),
                        ..Default::default()
                    },
                    FullBackup {
                        name: "4".to_string(),
                        ..Default::default()
                    },
                ]),
                layout.mapping.backups,
            );
        }

        fn make_path(file: &str) -> StrictPath {
            repo_path(&format!("tests/backup/game1/{file}"))
        }

        fn make_restorable_path(backup: &str, file: &str) -> StrictPath {
            StrictPath::relative(
                format!(
                    "{backup}/drive-{}/{file}",
                    if cfg!(target_os = "windows") { "X" } else { "0" }
                ),
                Some(repo_file_raw("tests/backup/game1")),
            )
        }

        fn make_restorable_path_zip(file: &str) -> StrictPath {
            StrictPath::new(format!(
                "drive-{}/{file}",
                if cfg!(target_os = "windows") { "X" } else { "0" }
            ))
        }

        #[test]
        fn can_report_restorable_files_for_full_backup_in_simple_format() {
            let layout = GameLayout {
                path: StrictPath::new(format!("{}/tests/backup/game1", repo_raw())),
                mapping: IndividualMapping {
                    name: "game1".to_string(),
                    drives: drives_x(),
                    backups: VecDeque::from(vec![FullBackup {
                        name: "backup-1".into(),
                        when: past(),
                        files: btree_map! {
                            mapping_file_key("/file1.txt"): IndividualMappingFile { hash: "old".into(), size: 1 },
                            mapping_file_key("/file2.txt"): IndividualMappingFile { hash: "old".into(), size: 2 },
                        },
                        ..Default::default()
                    }]),
                },
                ..Default::default()
            };
            assert_eq!(
                hash_map! {
                    make_restorable_path("backup-1", "file1.txt"): ScannedFile {
                        size: 1,
                        hash: "old".into(),
                        original_path: Some(make_original_path("/file1.txt")),
                        ignored: false,
                        change: Default::default(),
                        container: None,
                        redirected: None,

                        tags: Default::default(),
                    },
                    make_restorable_path("backup-1", "file2.txt"): ScannedFile {
                        size: 2,
                        hash: "old".into(),
                        original_path: Some(make_original_path("/file2.txt")),
                        ignored: false,
                        change: Default::default(),
                        container: None,
                        redirected: None,

                        tags: Default::default(),
                    },
                },
                layout.restorable_files(
                    &BackupId::Latest,
                    ScanKind::Backup,
                    &[],
                    false,
                    &Default::default(),
                    None,
                ),
            );
        }

        #[test]
        fn can_report_restorable_files_for_full_backup_in_zip_format() {
            let layout = GameLayout {
                path: StrictPath::new(format!("{}/tests/backup/game1", repo_raw())),
                mapping: IndividualMapping {
                    name: "game1".to_string(),
                    drives: drives_x(),
                    backups: VecDeque::from(vec![FullBackup {
                        name: "backup-1.zip".into(),
                        when: past(),
                        files: btree_map! {
                            mapping_file_key("/file1.txt"): IndividualMappingFile { hash: "old".into(), size: 1 },
                            mapping_file_key("/file2.txt"): IndividualMappingFile { hash: "old".into(), size: 2 },
                        },
                        ..Default::default()
                    }]),
                },
                ..Default::default()
            };
            assert_eq!(
                hash_map! {
                    make_restorable_path_zip("file1.txt"): ScannedFile {
                        size: 1,
                        hash: "old".into(),
                        original_path: Some(make_original_path("/file1.txt")),
                        ignored: false,
                        change: Default::default(),
                        container: Some(make_path("backup-1.zip")),
                        redirected: None,

                        tags: Default::default(),
                    },
                    make_restorable_path_zip("file2.txt"): ScannedFile {
                        size: 2,
                        hash: "old".into(),
                        original_path: Some(make_original_path("/file2.txt")),
                        ignored: false,
                        change: Default::default(),
                        container: Some(make_path("backup-1.zip")),
                        redirected: None,

                        tags: Default::default(),
                    },
                },
                layout.restorable_files(
                    &BackupId::Latest,
                    ScanKind::Backup,
                    &[],
                    false,
                    &Default::default(),
                    None,
                ),
            );
        }

        #[test]
        fn can_report_restorable_files_for_differential_backup_in_simple_format() {
            let layout = GameLayout {
                path: StrictPath::new(format!("{}/tests/backup/game1", repo_raw())),
                mapping: IndividualMapping {
                    name: "game1".to_string(),
                    drives: drives_x(),
                    backups: VecDeque::from(vec![FullBackup {
                        name: "backup-1".into(),
                        when: past(),
                        files: btree_map! {
                            mapping_file_key("/unchanged.txt"): IndividualMappingFile { hash: "old".into(), size: 1 },
                            mapping_file_key("/changed.txt"): IndividualMappingFile { hash: "old".into(), size: 2 },
                            mapping_file_key("/delete.txt"): IndividualMappingFile { hash: "old".into(), size: 3 },
                        },
                        children: VecDeque::from([DifferentialBackup {
                            name: "backup-2".into(),
                            when: past2(),
                            files: btree_map! {
                                mapping_file_key("/changed.txt"): Some(IndividualMappingFile { hash: "new".into(), size: 2 }),
                                mapping_file_key("/delete.txt"): None,
                                mapping_file_key("/added.txt"): Some(IndividualMappingFile { hash: "new".into(), size: 5 }),
                            },
                            ..Default::default()
                        }]),
                        ..Default::default()
                    }]),
                },
                ..Default::default()
            };
            assert_eq!(
                hash_map! {
                    make_restorable_path("backup-1", "unchanged.txt"): ScannedFile {
                        size: 1,
                        hash: "old".into(),
                        original_path: Some(make_original_path("/unchanged.txt")),
                        ignored: false,
                        change: Default::default(),
                        container: None,
                        redirected: None,

                        tags: Default::default(),
                    },
                    make_restorable_path("backup-2", "changed.txt"): ScannedFile {
                        size: 2,
                        hash: "new".into(),
                        original_path: Some(make_original_path("/changed.txt")),
                        ignored: false,
                        change: Default::default(),
                        container: None,
                        redirected: None,

                        tags: Default::default(),
                    },
                    make_restorable_path("backup-2", "added.txt"): ScannedFile {
                        size: 5,
                        hash: "new".into(),
                        original_path: Some(make_original_path("/added.txt")),
                        ignored: false,
                        change: Default::default(),
                        container: None,
                        redirected: None,

                        tags: Default::default(),
                    },
                },
                layout.restorable_files(
                    &BackupId::Latest,
                    ScanKind::Backup,
                    &[],
                    false,
                    &Default::default(),
                    None,
                ),
            );
        }

        #[test]
        fn can_report_restorable_files_for_differential_backup_with_wine_redirect() {
            let source_prefix = "/home/deck/.local/share/Steam/steamapps/compatdata/1145360/pfx";
            let diff_source_prefix = "/home/deck/.local/share/Steam/steamapps/compatdata/1145360/pfx-diff";
            let target_prefix = "/home/deck/Games/Hades/pfx";
            let unchanged_source =
                format!("{source_prefix}/drive_c/users/steamuser/Documents/Saved Games/Hades/Profile1.sav");
            let changed_source =
                format!("{diff_source_prefix}/drive_c/users/steamuser/Documents/Saved Games/Hades/Profile2.sav");
            let added_source =
                format!("{diff_source_prefix}/drive_c/users/steamuser/Documents/Saved Games/Hades/Profile3.sav");
            let layout = GameLayout {
                path: StrictPath::new(format!("{}/tests/backup/game1", repo_raw())),
                mapping: IndividualMapping {
                    name: "Hades".to_string(),
                    drives: drives_x(),
                    backups: VecDeque::from(vec![FullBackup {
                        name: "backup-1".into(),
                        when: past(),
                        files: btree_map! {
                            unchanged_source.clone(): IndividualMappingFile { hash: "old".into(), size: 1 },
                            changed_source.clone(): IndividualMappingFile { hash: "old".into(), size: 2 },
                        },
                        children: VecDeque::from([DifferentialBackup {
                            name: "backup-2".into(),
                            when: past2(),
                            semantics: wine_semantics(diff_source_prefix),
                            files: btree_map! {
                                changed_source.clone(): Some(IndividualMappingFile { hash: "new".into(), size: 2 }),
                                added_source.clone(): Some(IndividualMappingFile { hash: "new".into(), size: 5 }),
                            },
                            ..Default::default()
                        }]),
                        semantics: wine_semantics(source_prefix),
                        ..Default::default()
                    }]),
                },
                ..Default::default()
            };
            let wine_ctx = wine_redirect_context(target_prefix, "deck");
            let files = layout.restorable_files(
                &BackupId::Latest,
                ScanKind::Restore,
                &[],
                false,
                &Default::default(),
                Some(&wine_ctx),
            );

            for source in [&unchanged_source, &changed_source, &added_source] {
                let source = source.as_str();
                let source_prefix = if source.starts_with(diff_source_prefix) {
                    diff_source_prefix
                } else {
                    source_prefix
                };
                let file = files
                    .values()
                    .find(|file| file.original_path.as_ref() == Some(&StrictPath::new(source)))
                    .unwrap();
                assert_eq!(
                    Some(StrictPath::new(
                        source
                            .replace(source_prefix, target_prefix)
                            .replace("drive_c/users/steamuser", "drive_c/users/deck",)
                    )),
                    file.redirected
                );
            }
        }

        #[test]
        fn drops_restore_collisions_from_wine_redirect() {
            let stale = "/home/deck/prefix/drive_c/users/deck/AppData/Roaming/game/save.dat";
            let live = "/home/deck/prefix/pfx/drive_c/users/steamuser/AppData/Roaming/game/save.dat";
            let layout = GameLayout {
                path: StrictPath::new(format!("{}/tests/backup/game1", repo_raw())),
                mapping: IndividualMapping {
                    name: "game1".to_string(),
                    drives: drives_x(),
                    backups: VecDeque::from(vec![FullBackup {
                        name: "backup-1".into(),
                        when: past(),
                        files: btree_map! {
                            stale.to_string(): IndividualMappingFile { hash: "stale".into(), size: 1 },
                            live.to_string(): IndividualMappingFile { hash: "live".into(), size: 1 },
                        },
                        semantics: BackupSemantics {
                            directories: btree_map! {
                                "/home/deck/prefix".to_string(): DirectorySemantics { kind: SemanticDirKind::Wine },
                                "/home/deck/prefix/pfx".to_string(): DirectorySemantics { kind: SemanticDirKind::Wine },
                            },
                        },
                        ..Default::default()
                    }]),
                },
                ..Default::default()
            };
            let wine_ctx = semantic::Wine {
                detected: true,
                preferred_prefix: None,
                known_folders: Some(semantic::KnownFolders {
                    app_data: Some("C:/Users/Alice/AppData/Roaming".to_string()),
                    ..Default::default()
                }),
            };
            let files = layout.restorable_files(
                &BackupId::Latest,
                ScanKind::Restore,
                &[],
                false,
                &Default::default(),
                Some(&wine_ctx),
            );

            assert_eq!(1, files.len());
            let file = files.values().next().unwrap();
            assert_eq!(Some(StrictPath::new(live)), file.original_path);
            assert!(!file.ignored);
        }

        #[test]
        fn drops_redirected_collision_in_favor_of_non_redirected_file() {
            let direct = "C:/Users/Alice/AppData/Roaming/TestGame/a.dat";
            let redirected = "C:/Users/Alice/AppData/Roaming/TestGame2/a.dat";
            let layout = GameLayout {
                path: StrictPath::new(format!("{}/tests/backup/game1", repo_raw())),
                mapping: IndividualMapping {
                    name: "game1".to_string(),
                    drives: drives_x(),
                    backups: VecDeque::from(vec![FullBackup {
                        name: "backup-1".into(),
                        when: past(),
                        files: btree_map! {
                            direct.to_string(): IndividualMappingFile { hash: "direct".into(), size: 1 },
                            redirected.to_string(): IndividualMappingFile { hash: "redirected".into(), size: 1 },
                        },
                        ..Default::default()
                    }]),
                },
                ..Default::default()
            };
            let redirects = vec![RedirectConfig {
                kind: crate::resource::config::RedirectKind::Restore,
                source: StrictPath::new("C:/Users/Alice/AppData/Roaming/TestGame2"),
                target: StrictPath::new("C:/Users/Alice/AppData/Roaming/TestGame"),
            }];
            let files = layout.restorable_files(
                &BackupId::Latest,
                ScanKind::Restore,
                &redirects,
                false,
                &Default::default(),
                None,
            );

            assert_eq!(1, files.len());
            let file = files.values().next().unwrap();
            assert_eq!(Some(StrictPath::new(direct)), file.original_path);
            assert_eq!(None, file.redirected);
            assert!(!file.ignored);
        }

        #[test]
        fn prefers_newer_backup_when_inherited_file_has_same_restore_target() {
            let windows = "C:/Users/Alice/AppData/Roaming/game/save.dat";
            let wine = "/home/deck/prefix/pfx/drive_c/users/steamuser/AppData/Roaming/game/save.dat";
            let layout = GameLayout {
                path: StrictPath::new(format!("{}/tests/backup/game1", repo_raw())),
                mapping: IndividualMapping {
                    name: "game1".to_string(),
                    drives: drives_x(),
                    backups: VecDeque::from(vec![FullBackup {
                        name: "backup-1".into(),
                        when: past(),
                        files: btree_map! {
                            windows.to_string(): IndividualMappingFile { hash: "old".into(), size: 1 },
                        },
                        children: VecDeque::from([DifferentialBackup {
                            name: "backup-2".into(),
                            when: past2(),
                            semantics: wine_semantics("/home/deck/prefix/pfx"),
                            files: btree_map! {
                                wine.to_string(): Some(IndividualMappingFile { hash: "new".into(), size: 1 }),
                            },
                            ..Default::default()
                        }]),
                        ..Default::default()
                    }]),
                },
                ..Default::default()
            };
            let wine_ctx = semantic::Wine {
                detected: true,
                preferred_prefix: None,
                known_folders: Some(semantic::KnownFolders {
                    app_data: Some("C:/Users/Alice/AppData/Roaming".to_string()),
                    ..Default::default()
                }),
            };
            let files = layout.restorable_files(
                &BackupId::Latest,
                ScanKind::Restore,
                &[],
                false,
                &Default::default(),
                Some(&wine_ctx),
            );

            assert_eq!(1, files.len());
            let file = files.values().next().unwrap();
            assert_eq!(Some(StrictPath::new(wine)), file.original_path);
            assert!(!file.ignored);
        }

        #[test]
        fn drop_restore_collisions_respects_case_sensitivity() {
            let direct = StrictPath::new("C:/Users/Alice/AppData/Roaming/TestGame/Save.dat");
            let redirected_src = StrictPath::new("C:/Users/Alice/AppData/Roaming/Other/save.dat");
            let redirected_dst = StrictPath::new("C:/Users/Alice/AppData/Roaming/testgame/save.dat");

            let make_files = || {
                hash_map! {
                    StrictPath::new("/backup/direct"): ScannedFile {
                        size: 1,
                        hash: "direct".into(),
                        original_path: Some(direct.clone()),
                        ..Default::default()
                    },
                    StrictPath::new("/backup/redirected"): ScannedFile {
                        size: 1,
                        hash: "redirected".into(),
                        original_path: Some(redirected_src.clone()),
                        redirected: Some(redirected_dst.clone()),
                        ..Default::default()
                    },
                }
            };

            let mut ci_files = make_files();
            drop_restore_collisions(&mut ci_files, &[], false);
            assert_eq!(1, ci_files.len());
            assert_eq!(Some(direct.clone()), ci_files.values().next().unwrap().original_path);

            let mut cs_files = make_files();
            drop_restore_collisions(&mut cs_files, &[], true);
            assert_eq!(2, cs_files.len());
        }

        #[test]
        fn prefers_newer_backup_when_inherited_file_differs_only_in_case_on_case_insensitive_os() {
            let windows = "C:/Users/Alice/AppData/Roaming/Game/Save.dat";
            let wine = "/home/deck/prefix/pfx/drive_c/users/steamuser/AppData/Roaming/game/save.dat";
            let layout = GameLayout {
                path: StrictPath::new(format!("{}/tests/backup/game1", repo_raw())),
                mapping: IndividualMapping {
                    name: "game1".to_string(),
                    drives: drives_x(),
                    backups: VecDeque::from(vec![FullBackup {
                        name: "backup-1".into(),
                        when: past(),
                        files: btree_map! {
                            windows.to_string(): IndividualMappingFile { hash: "old".into(), size: 1 },
                        },
                        children: VecDeque::from([DifferentialBackup {
                            name: "backup-2".into(),
                            when: past2(),
                            semantics: wine_semantics("/home/deck/prefix/pfx"),
                            files: btree_map! {
                                wine.to_string(): Some(IndividualMappingFile { hash: "new".into(), size: 1 }),
                            },
                            ..Default::default()
                        }]),
                        ..Default::default()
                    }]),
                },
                ..Default::default()
            };
            let wine_ctx = semantic::Wine {
                detected: true,
                preferred_prefix: None,
                known_folders: Some(semantic::KnownFolders {
                    app_data: Some("C:/Users/Alice/AppData/Roaming".to_string()),
                    ..Default::default()
                }),
            };
            let files = layout.restorable_files(
                &BackupId::Latest,
                ScanKind::Restore,
                &[],
                false,
                &Default::default(),
                Some(&wine_ctx),
            );

            if Os::HOST.is_case_sensitive() {
                assert_eq!(2, files.len());
            } else {
                assert_eq!(1, files.len());
                assert_eq!(
                    Some(StrictPath::new(wine)),
                    files.values().next().unwrap().original_path
                );
            }
        }

        #[test]
        fn can_report_restorable_files_for_differential_backup_in_zip_format() {
            let layout = GameLayout {
                path: StrictPath::new(format!("{}/tests/backup/game1", repo_raw())),
                mapping: IndividualMapping {
                    name: "game1".to_string(),
                    drives: drives_x(),
                    backups: VecDeque::from(vec![FullBackup {
                        name: "backup-1.zip".into(),
                        when: past(),
                        files: btree_map! {
                            mapping_file_key("/unchanged.txt"): IndividualMappingFile { hash: "old".into(), size: 1 },
                            mapping_file_key("/changed.txt"): IndividualMappingFile { hash: "old".into(), size: 2 },
                            mapping_file_key("/delete.txt"): IndividualMappingFile { hash: "old".into(), size: 3 },
                        },
                        children: VecDeque::from([DifferentialBackup {
                            name: "backup-2.zip".into(),
                            when: past2(),
                            files: btree_map! {
                                mapping_file_key("/changed.txt"): Some(IndividualMappingFile { hash: "new".into(), size: 2 }),
                                mapping_file_key("/delete.txt"): None,
                                mapping_file_key("/added.txt"): Some(IndividualMappingFile { hash: "new".into(), size: 5 }),
                            },
                            ..Default::default()
                        }]),
                        ..Default::default()
                    }]),
                },
                ..Default::default()
            };
            assert_eq!(
                hash_map! {
                    make_restorable_path_zip("unchanged.txt"): ScannedFile {
                        size: 1,
                        hash: "old".into(),
                        original_path: Some(make_original_path("/unchanged.txt")),
                        ignored: false,
                        change: Default::default(),
                        container: Some(make_path("backup-1.zip")),
                        redirected: None,

                        tags: Default::default(),
                    },
                    make_restorable_path_zip("changed.txt"): ScannedFile {
                        size: 2,
                        hash: "new".into(),
                        original_path: Some(make_original_path("/changed.txt")),
                        ignored: false,
                        change: Default::default(),
                        container: Some(make_path("backup-2.zip")),
                        redirected: None,

                        tags: Default::default(),
                    },
                    make_restorable_path_zip("added.txt"): ScannedFile {
                        size: 5,
                        hash: "new".into(),
                        original_path: Some(make_original_path("/added.txt")),
                        ignored: false,
                        change: Default::default(),
                        container: Some(make_path("backup-2.zip")),
                        redirected: None,

                        tags: Default::default(),
                    },
                },
                layout.restorable_files(
                    &BackupId::Latest,
                    ScanKind::Backup,
                    &[],
                    false,
                    &Default::default(),
                    None,
                ),
            );
        }
    }

    mod game_layout {
        use pretty_assertions::assert_eq;

        use crate::testing::{drives_x_always, drives_x_static, repo_file_raw};

        use super::*;

        fn now() -> chrono::DateTime<chrono::Utc> {
            chrono::NaiveDate::from_ymd_opt(2000, 1, 2)
                .unwrap()
                .and_hms_opt(3, 4, 5)
                .unwrap()
                .and_local_timezone(chrono::Utc)
                .unwrap()
        }

        fn restorable_file_simple(backup: &str, file: &str) -> StrictPath {
            StrictPath::relative(
                format!(
                    "{backup}/drive-{}/{file}",
                    if cfg!(target_os = "windows") { "X" } else { "0" }
                ),
                Some(repo_file_raw("tests/backup/game1")),
            )
        }

        #[test]
        fn can_scan_game_for_restoration_with_files() {
            let mut layout = GameLayout::new(
                StrictPath::new(format!("{}/tests/backup/game1", repo())),
                IndividualMapping {
                    name: "game1".to_string(),
                    drives: drives_x(),
                    backups: VecDeque::from(vec![FullBackup {
                        name: SOLO.into(),
                        when: now(),
                        files: btree_map! {
                            mapping_file_key("/file1.txt"): IndividualMappingFile { hash: "3a52ce780950d4d969792a2559cd519d7ee8c727".into(), size: 1 },
                            mapping_file_key("/file2.txt"): IndividualMappingFile { hash: "9d891e731f75deae56884d79e9816736b7488080".into(), size: 2 },
                        },
                        ..Default::default()
                    }]),
                },
            );
            let backups = vec![Backup::Full(FullBackup {
                name: SOLO.to_string(),
                when: now(),
                files: btree_map! {
                    mapping_file_key("/file1.txt"): IndividualMappingFile {
                        hash: "3a52ce780950d4d969792a2559cd519d7ee8c727".into(),
                        size: 1,
                    },
                    mapping_file_key("/file2.txt"): IndividualMappingFile {
                        hash: "9d891e731f75deae56884d79e9816736b7488080".into(),
                        size: 2,
                    },
                },
                ..Default::default()
            })];

            assert_eq!(
                ScanInfo {
                    game_name: s("game1"),
                    found_files: hash_map! {
                        restorable_file_simple(SOLO, "file1.txt"): ScannedFile {
                            size: 1,
                            hash: "3a52ce780950d4d969792a2559cd519d7ee8c727".into(),
                            original_path: Some(make_original_path("/file1.txt")),
                            ignored: false,
                            change: ScanChange::New,
                            container: None,
                            redirected: None,

                        tags: Default::default(),
                    },
                        restorable_file_simple(SOLO, "file2.txt"): ScannedFile {
                            size: 2,
                            hash: "9d891e731f75deae56884d79e9816736b7488080".into(),
                            original_path: Some(make_original_path("/file2.txt")),
                            ignored: false,
                            change: ScanChange::New,
                            container: None,
                            redirected: None,

                        tags: Default::default(),
                    },
                    },
                    found_registry_keys: Default::default(),
                    available_backups: backups.clone(),
                    backup: Some(backups[0].clone()),
                    has_backups: true,
                    dumped_registry: None,
                    only_constructive_backups: false,

                    ..Default::default()
                },
                layout.scan_for_restoration(
                    "game1",
                    &BackupId::Latest,
                    &[],
                    false,
                    &Default::default(),
                    &Default::default(),
                    None,
                ),
            );
        }

        #[test]
        fn can_scan_game_for_restoration_with_registry() {
            let mut layout =
                BackupLayout::new(StrictPath::new(format!("{}/tests/backup", repo()))).game_layout("game3");
            if cfg!(target_os = "windows") {
                assert_eq!(
                    ScanInfo {
                        game_name: s("game3"),
                        found_files: Default::default(),
                        found_registry_keys: hash_map! {
                            "HKEY_CURRENT_USER/Software/Ludusavi/game3".into(): ScannedRegistry::new().change_as(ScanChange::Same)
                                .with_value_same("binary")
                                .with_value_same("dword")
                                .with_value_same("expandSz")
                                .with_value_same("multiSz")
                                .with_value_same("qword")
                                .with_value_same("sz")
                        },
                        available_backups: vec![Backup::Full(FullBackup {
                            name: SOLO.to_string(),
                            when: now(),
                            registry: IndividualMappingRegistry {
                                hash: Some("4e2cab4b4e3ab853e5767fae35f317c26c655c52".into()),
                            },
                            ..Default::default()
                        })],
                        backup: Some(Backup::Full(FullBackup {
                            name: SOLO.to_string(),
                            when: now(),
                            registry: IndividualMappingRegistry {
                                hash: Some("4e2cab4b4e3ab853e5767fae35f317c26c655c52".into()),
                            },
                            ..Default::default()
                        })),
                        has_backups: true,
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
                        only_constructive_backups: false,

                        ..Default::default()
                    },
                    layout.scan_for_restoration(
                        "game3",
                        &BackupId::Latest,
                        &[],
                        false,
                        &Default::default(),
                        &Default::default(),
                        None,
                    ),
                );
            } else {
                assert_eq!(
                    ScanInfo {
                        game_name: s("game3"),
                        found_files: Default::default(),
                        found_registry_keys: Default::default(),
                        available_backups: vec![Backup::Full(FullBackup {
                            name: SOLO.to_string(),
                            when: now(),
                            registry: IndividualMappingRegistry {
                                hash: Some("4e2cab4b4e3ab853e5767fae35f317c26c655c52".into()),
                            },
                            ..Default::default()
                        })],
                        backup: Some(Backup::Full(FullBackup {
                            name: SOLO.to_string(),
                            when: now(),
                            registry: IndividualMappingRegistry {
                                hash: Some("4e2cab4b4e3ab853e5767fae35f317c26c655c52".into())
                            },
                            ..Default::default()
                        })),
                        has_backups: true,
                        dumped_registry: None,
                        only_constructive_backups: false,

                        ..Default::default()
                    },
                    layout.scan_for_restoration(
                        "game3",
                        &BackupId::Latest,
                        &[],
                        false,
                        &Default::default(),
                        &Default::default(),
                        None,
                    ),
                );
            }
        }

        #[test]
        fn can_validate_a_simple_full_backup_when_valid() {
            let layout = GameLayout {
                mapping: IndividualMapping {
                    drives: drives_x_always(),
                    backups: VecDeque::from(vec![FullBackup {
                        name: SOLO.into(),
                        files: btree_map! {
                            mapping_file_key("/file1.txt"): IndividualMappingFile { hash: "3a52ce780950d4d969792a2559cd519d7ee8c727".into(), size: 1 },
                            mapping_file_key("/file2.txt"): IndividualMappingFile { hash: "9d891e731f75deae56884d79e9816736b7488080".into(), size: 2 },
                        },
                        ..Default::default()
                    }]),
                    ..Default::default()
                },
                path: StrictPath::new(format!("{}/tests/backup/game1", repo_raw())),
                ..Default::default()
            };
            assert!(layout.validate(BackupId::Latest));
        }

        #[test]
        fn can_validate_a_simple_full_backup_when_invalid() {
            let layout = GameLayout {
                mapping: IndividualMapping {
                    drives: drives_x_always(),
                    backups: VecDeque::from(vec![FullBackup {
                        name: SOLO.into(),
                        files: btree_map! {
                            mapping_file_key("/fake.txt"): IndividualMappingFile { hash: "9d891e731f75deae56884d79e9816736b7488080".into(), size: 2 },
                        },
                        ..Default::default()
                    }]),
                    ..Default::default()
                },
                path: StrictPath::new(format!("{}/tests/backup/game1", repo_raw())),
                ..Default::default()
            };
            assert!(!layout.validate(BackupId::Latest));
        }

        #[test]
        fn can_validate_a_simple_diff_backup_when_valid() {
            let layout = GameLayout {
                mapping: IndividualMapping {
                    drives: drives_x_always(),
                    backups: VecDeque::from(vec![FullBackup {
                        name: SOLO.into(),
                        files: btree_map! {
                            mapping_file_key("/file1.txt"): IndividualMappingFile { hash: "3a52ce780950d4d969792a2559cd519d7ee8c727".into(), size: 1 },
                            mapping_file_key("/file2.txt"): IndividualMappingFile { hash: "9d891e731f75deae56884d79e9816736b7488080".into(), size: 2 },
                        },
                        children: VecDeque::from(vec![DifferentialBackup {
                            name: SOLO.into(),
                            files: btree_map! {
                                mapping_file_key("/file1.txt"): None,
                                mapping_file_key("/file2.txt"): Some(IndividualMappingFile { hash: "9d891e731f75deae56884d79e9816736b7488080".into(), size: 2 }),
                            },
                            ..Default::default()
                        }]),
                        ..Default::default()
                    }]),
                    ..Default::default()
                },
                path: StrictPath::new(format!("{}/tests/backup/game1", repo_raw())),
                ..Default::default()
            };
            assert!(layout.validate(BackupId::Latest));
        }

        #[test]
        fn can_validate_a_simple_diff_backup_when_invalid() {
            let layout = GameLayout {
                mapping: IndividualMapping {
                    drives: drives_x_always(),
                    backups: VecDeque::from(vec![FullBackup {
                        name: SOLO.into(),
                        files: btree_map! {
                            mapping_file_key("/file1.txt"): IndividualMappingFile { hash: "3a52ce780950d4d969792a2559cd519d7ee8c727".into(), size: 1 },
                            mapping_file_key("/file2.txt"): IndividualMappingFile { hash: "9d891e731f75deae56884d79e9816736b7488080".into(), size: 2 },
                        },
                        children: VecDeque::from(vec![DifferentialBackup {
                            name: SOLO.into(),
                            files: btree_map! {
                                mapping_file_key("/fake.txt"): Some(IndividualMappingFile { hash: "9d891e731f75deae56884d79e9816736b7488080".into(), size: 2 }),
                            },
                            ..Default::default()
                        }]),
                        ..Default::default()
                    }]),
                    ..Default::default()
                },
                path: StrictPath::new(format!("{}/tests/backup/game1", repo_raw())),
                ..Default::default()
            };
            assert!(!layout.validate(BackupId::Latest));
        }

        #[test]
        fn can_validate_a_zip_full_backup_when_valid() {
            let layout = GameLayout {
                mapping: IndividualMapping {
                    drives: drives_x_always(),
                    backups: VecDeque::from(vec![FullBackup {
                        name: "test.zip".into(),
                        files: btree_map! {
                            mapping_file_key("/file1.txt"): IndividualMappingFile { hash: "3a52ce780950d4d969792a2559cd519d7ee8c727".into(), size: 1 },
                            mapping_file_key("/file2.txt"): IndividualMappingFile { hash: "9d891e731f75deae56884d79e9816736b7488080".into(), size: 2 },
                        },
                        ..Default::default()
                    }]),
                    ..Default::default()
                },
                path: StrictPath::new(format!("{}/tests/backup/game1-zipped", repo_raw())),
                ..Default::default()
            };
            assert!(layout.validate(BackupId::Latest));
        }

        #[test]
        fn can_validate_a_zip_full_backup_when_invalid() {
            let layout = GameLayout {
                mapping: IndividualMapping {
                    drives: drives_x_always(),
                    backups: VecDeque::from(vec![FullBackup {
                        name: "test.zip".into(),
                        files: btree_map! {
                            mapping_file_key("/fake.txt"): IndividualMappingFile { hash: "9d891e731f75deae56884d79e9816736b7488080".into(), size: 2 },
                        },
                        ..Default::default()
                    }]),
                    ..Default::default()
                },
                path: StrictPath::new(format!("{}/tests/backup/game1-zipped", repo_raw())),
                ..Default::default()
            };
            assert!(!layout.validate(BackupId::Latest));
        }

        #[test]
        fn can_validate_a_zip_diff_backup_when_valid() {
            let layout = GameLayout {
                mapping: IndividualMapping {
                    drives: drives_x_always(),
                    backups: VecDeque::from(vec![FullBackup {
                        name: "test.zip".into(),
                        files: btree_map! {
                            mapping_file_key("/file1.txt"): IndividualMappingFile { hash: "3a52ce780950d4d969792a2559cd519d7ee8c727".into(), size: 1 },
                            mapping_file_key("/file2.txt"): IndividualMappingFile { hash: "9d891e731f75deae56884d79e9816736b7488080".into(), size: 2 },
                        },
                        children: VecDeque::from(vec![DifferentialBackup {
                            name: "test.zip".into(),
                            files: btree_map! {
                                mapping_file_key("/file1.txt"): None,
                                mapping_file_key("/file2.txt"): Some(IndividualMappingFile { hash: "9d891e731f75deae56884d79e9816736b7488080".into(), size: 2 }),
                            },
                            ..Default::default()
                        }]),
                        ..Default::default()
                    }]),
                    ..Default::default()
                },
                path: StrictPath::new(format!("{}/tests/backup/game1-zipped", repo_raw())),
                ..Default::default()
            };
            assert!(layout.validate(BackupId::Latest));
        }

        #[test]
        fn can_validate_a_zip_diff_backup_when_invalid() {
            let layout = GameLayout {
                mapping: IndividualMapping {
                    drives: drives_x_always(),
                    backups: VecDeque::from(vec![FullBackup {
                        name: "test.zip".into(),
                        files: btree_map! {
                            mapping_file_key("/file1.txt"): IndividualMappingFile { hash: "3a52ce780950d4d969792a2559cd519d7ee8c727".into(), size: 1 },
                            mapping_file_key("/file2.txt"): IndividualMappingFile { hash: "9d891e731f75deae56884d79e9816736b7488080".into(), size: 2 },
                        },
                        children: VecDeque::from(vec![DifferentialBackup {
                            name: "test.zip".into(),
                            files: btree_map! {
                                mapping_file_key("/fake.txt"): Some(IndividualMappingFile { hash: "9d891e731f75deae56884d79e9816736b7488080".into(), size: 2 }),
                            },
                            ..Default::default()
                        }]),
                        ..Default::default()
                    }]),
                    ..Default::default()
                },
                path: StrictPath::new(format!("{}/tests/backup/game1-zipped", repo_raw())),
                ..Default::default()
            };
            assert!(!layout.validate(BackupId::Latest));
        }

        #[test]
        fn can_migrate_legacy_backup() {
            let layout = BackupLayout::new(StrictPath::new(format!("{}/tests/backup", repo_raw())));

            let before = IndividualMapping {
                name: "migrate-legacy-backup".to_string(),
                drives: drives_x_static(),
                ..Default::default()
            };
            let after = IndividualMapping {
                name: "migrate-legacy-backup".to_string(),
                drives: drives_x_static(),
                backups: VecDeque::from(vec![FullBackup {
                    name: SOLO.into(),
                    files: btree_map! {
                        "X:/file1.txt".into(): IndividualMappingFile { hash: "3a52ce780950d4d969792a2559cd519d7ee8c727".into(), size: 1 },
                    },
                    ..Default::default()
                }]),
            };

            let mut game_layout = layout.game_layout("migrate-legacy-backup");
            assert_eq!(before, game_layout.mapping);

            game_layout.migrate_legacy_backup(false).unwrap();
            assert_eq!(after, game_layout.mapping);

            // Idempotent:
            game_layout.migrate_legacy_backup(false).unwrap();
            assert_eq!(after, game_layout.mapping);

            // No-op with default data:
            let mut game_layout = GameLayout::default();
            game_layout.migrate_legacy_backup(false).unwrap();
            assert_eq!(GameLayout::default().mapping, game_layout.mapping);
        }

        #[test]
        fn can_migrate_initial_empty_backup_without_children() {
            let before = IndividualMapping {
                name: "migrate-initial-empty-backup".to_string(),
                drives: drives_x_static(),
                backups: VecDeque::from(vec![
                    FullBackup {
                        name: SOLO.into(),
                        ..Default::default()
                    },
                    FullBackup {
                        name: "backup-20240626T100614Z-diff".into(),
                        when: chrono::DateTime::<chrono::FixedOffset>::parse_from_rfc3339(
                            "2024-06-26T10:06:14.120957700Z",
                        )
                        .unwrap()
                        .to_utc(),
                        os: Some(Os::Windows),
                        files: btree_map! {
                            "X:/file1.txt".into(): IndividualMappingFile { hash: "3a52ce780950d4d969792a2559cd519d7ee8c727".into(), size: 1 },
                        },
                        ..Default::default()
                    },
                ]),
            };
            let after = IndividualMapping {
                name: "migrate-initial-empty-backup".to_string(),
                drives: drives_x_static(),
                backups: VecDeque::from(vec![FullBackup {
                    name: "backup-20240626T100614Z-diff".into(),
                    when: chrono::DateTime::<chrono::FixedOffset>::parse_from_rfc3339("2024-06-26T10:06:14.120957700Z")
                        .unwrap()
                        .to_utc(),
                    os: Some(Os::Windows),
                    files: btree_map! {
                        "X:/file1.txt".into(): IndividualMappingFile { hash: "3a52ce780950d4d969792a2559cd519d7ee8c727".into(), size: 1 },
                    },
                    ..Default::default()
                }]),
            };

            let mut game_layout = GameLayout {
                path: format!("{}/tests/backup/migrate-initial-empty-backup/mapping.yaml", repo_raw()).into(),
                mapping: before.clone(),
                ..Default::default()
            };
            assert_eq!(before, game_layout.mapping);

            game_layout.migrate_initial_empty_backup();
            assert_eq!(after, game_layout.mapping);

            // Idempotent:
            game_layout.migrate_initial_empty_backup();
            assert_eq!(after, game_layout.mapping);

            // No-op with default data:
            let mut game_layout = GameLayout::default();
            game_layout.migrate_initial_empty_backup();
            assert_eq!(GameLayout::default().mapping, game_layout.mapping);
        }

        #[test]
        fn can_migrate_initial_empty_backup_with_children() {
            let before = IndividualMapping {
                name: "migrate-initial-empty-backup".to_string(),
                drives: drives_x_static(),
                backups: VecDeque::from(vec![FullBackup {
                    name: SOLO.into(),
                    children: VecDeque::from(vec![DifferentialBackup {
                        name: "backup-20240626T100614Z-diff".to_string(),
                        when: chrono::DateTime::<chrono::FixedOffset>::parse_from_rfc3339(
                            "2024-06-26T10:06:14.120957700Z",
                        )
                        .unwrap()
                        .to_utc(),
                        os: Some(Os::Windows),
                        files: btree_map! {
                            "X:/file1.txt".into(): Some(IndividualMappingFile { hash: "3a52ce780950d4d969792a2559cd519d7ee8c727".into(), size: 1 }),
                        },
                        ..Default::default()
                    }]),
                    ..Default::default()
                }]),
            };
            let after = IndividualMapping {
                name: "migrate-initial-empty-backup".to_string(),
                drives: drives_x_static(),
                backups: VecDeque::from(vec![FullBackup {
                    name: "backup-20240626T100614Z-diff".into(),
                    when: chrono::DateTime::<chrono::FixedOffset>::parse_from_rfc3339("2024-06-26T10:06:14.120957700Z")
                        .unwrap()
                        .to_utc(),
                    os: Some(Os::Windows),
                    files: btree_map! {
                        "X:/file1.txt".into(): IndividualMappingFile { hash: "3a52ce780950d4d969792a2559cd519d7ee8c727".into(), size: 1 },
                    },
                    ..Default::default()
                }]),
            };

            let mut game_layout = GameLayout {
                path: format!("{}/tests/backup/migrate-initial-empty-backup/mapping.yaml", repo_raw()).into(),
                mapping: before.clone(),
                ..Default::default()
            };
            assert_eq!(before, game_layout.mapping);

            game_layout.migrate_initial_empty_backup();
            assert_eq!(after, game_layout.mapping);

            // Idempotent:
            game_layout.migrate_initial_empty_backup();
            assert_eq!(after, game_layout.mapping);

            // No-op with default data:
            let mut game_layout = GameLayout::default();
            game_layout.migrate_initial_empty_backup();
            assert_eq!(GameLayout::default().mapping, game_layout.mapping);
        }
    }

    mod backup_semantics {
        use super::*;

        #[test]
        fn default_semantics_is_empty() {
            let s = BackupSemantics::default();
            assert!(s.is_empty());
        }

        #[test]
        fn semantics_with_wine_kind_round_trips() {
            let mut dirs = BTreeMap::new();
            dirs.insert(
                "/home/user/Games/prefix".to_string(),
                DirectorySemantics {
                    kind: SemanticDirKind::Wine,
                },
            );
            let sem = BackupSemantics { directories: dirs };

            let json = serde_json::to_string(&sem).unwrap();
            assert_eq!(r#"{"directories":{"/home/user/Games/prefix":{"kind":"wine"}}}"#, json);

            let back: BackupSemantics = serde_json::from_str(&json).unwrap();
            assert_eq!(sem, back);
        }

        #[test]
        fn old_backup_without_semantics_deserializes() {
            let yaml = r#"
name: "."
when: "2024-01-01T00:00:00Z"
os: linux
files: {}
registry: {}
children: []
"#;
            let full: FullBackup = serde_yaml::from_str(yaml).unwrap();
            assert_eq!(full.semantics, BackupSemantics::default());
        }

        #[test]
        fn backup_with_wine_semantics_serializes_and_deserializes() {
            let mut dirs = BTreeMap::new();
            dirs.insert(
                "/home/user/Games/prefix".to_string(),
                DirectorySemantics {
                    kind: SemanticDirKind::Wine,
                },
            );
            let full = FullBackup {
                name: ".".to_string(),
                when: chrono::DateTime::<chrono::Utc>::default(),
                os: Some(Os::Linux),
                semantics: BackupSemantics { directories: dirs },
                ..Default::default()
            };

            let yaml = serde_yaml::to_string(&full).unwrap();
            assert_eq!(
                r#"---
name: "."
when: "1970-01-01T00:00:00Z"
os: linux
semantics:
  directories:
    /home/user/Games/prefix:
      kind: wine
files: {}
registry:
  hash: ~
children: []
"#,
                yaml,
            );

            let back: FullBackup = serde_yaml::from_str(&yaml).unwrap();
            assert_eq!(full.semantics, back.semantics);
        }

        #[test]
        fn default_semantics_is_skipped_in_serialization() {
            let full = FullBackup::default();
            let yaml = serde_yaml::to_string(&full).unwrap();
            assert!(!yaml.contains("semantics"), "default semantics should be skipped");
        }
    }

    mod failing_backup {
        use pretty_assertions::assert_eq;
        use velcro::hash_map;

        use super::*;

        fn source(dir: &std::path::Path, name: &str) -> StrictPath {
            StrictPath::new(dir.join(name).display().to_string())
        }

        fn save_files(dir: &std::path::Path) -> (StrictPath, StrictPath) {
            let saves = dir.join("saves");
            std::fs::create_dir_all(&saves).unwrap();
            std::fs::write(saves.join("good.sav"), b"good").unwrap();
            std::fs::write(saves.join("bad.sav"), b"bad").unwrap();
            (source(&saves, "good.sav"), source(&saves, "bad.sav"))
        }

        /// A directory cannot be copied as a file, so reading this save fails the
        /// way an unreadable file does.
        fn make_bad_unreadable(dir: &std::path::Path) {
            let saves = dir.join("saves");
            std::fs::remove_file(saves.join("bad.sav")).unwrap();
            std::fs::create_dir_all(saves.join("bad.sav")).unwrap();
        }

        fn scan(good: &StrictPath, bad: &StrictPath) -> ScanInfo {
            ScanInfo {
                game_name: "game".to_string(),
                found_files: hash_map! {
                    good.clone(): ScannedFile::with_change(4, "good", ScanChange::New),
                    bad.clone(): ScannedFile::with_change(4, "bad", ScanChange::New),
                },
                ..Default::default()
            }
        }

        fn scan_with_good_content(good: &StrictPath, bad: &StrictPath, content: &str) -> ScanInfo {
            ScanInfo {
                game_name: "game".to_string(),
                found_files: hash_map! {
                    good.clone(): ScannedFile::with_change(content.len() as u64, content, ScanChange::Different),
                    bad.clone(): ScannedFile::with_change(3, "bad", ScanChange::New),
                },
                ..Default::default()
            }
        }

        fn scan_three(good: &StrictPath, bad: &StrictPath, third: &StrictPath) -> ScanInfo {
            ScanInfo {
                game_name: "game".to_string(),
                found_files: hash_map! {
                    good.clone(): ScannedFile::with_change(4, "good", ScanChange::New),
                    bad.clone(): ScannedFile::with_change(4, "bad", ScanChange::New),
                    third.clone(): ScannedFile::with_change(4, "keep", ScanChange::New),
                },
                ..Default::default()
            }
        }

        fn when(offset: i64) -> chrono::DateTime<chrono::Utc> {
            chrono::DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
                .unwrap()
                .with_timezone(&chrono::Utc)
                + chrono::Duration::seconds(offset)
        }

        fn game_layout(dir: &std::path::Path) -> GameLayout {
            GameLayout {
                path: StrictPath::new(dir.join("backups/game").display().to_string()),
                mapping: IndividualMapping::new("game".to_string()),
                mapping_state: MappingState::Ok,
            }
        }

        fn partial_files(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
            let mut found = vec![];
            let mut stack = vec![dir.to_path_buf()];
            while let Some(dir) = stack.pop() {
                for entry in std::fs::read_dir(dir).unwrap() {
                    let path = entry.unwrap().path();
                    if path.is_dir() {
                        stack.push(path);
                    } else if path.to_string_lossy().contains(".ludusavi-") {
                        found.push(path);
                    }
                }
            }
            found
        }

        #[test]
        fn keeps_the_previous_copy_and_mapping_when_a_file_cannot_be_read() {
            let tmp = tempfile::tempdir().unwrap();
            let (good, bad) = save_files(tmp.path());

            let mut layout = game_layout(tmp.path());
            let formats = BackupFormats::default();
            let retention = Retention::new(1, 0);
            layout
                .back_up(&scan(&good, &bad), &when(0), &formats, retention, false)
                .unwrap();
            assert_eq!(1, layout.mapping.backups.len());

            let base = layout.path.clone();
            let target = layout.mapping.game_file(&base, &bad, SOLO).unwrap();
            assert_eq!(b"bad", std::fs::read(target.interpret().unwrap()).unwrap().as_slice());

            make_bad_unreadable(tmp.path());
            let info = layout
                .back_up(&scan(&good, &bad), &when(1), &formats, retention, false)
                .unwrap();

            assert_eq!(1, info.failed_files.len());
            assert!(partial_files(tmp.path()).is_empty(), "staged files were left behind");
            assert_eq!(
                1,
                layout.mapping.backups.len(),
                "the failed backup replaced the previous one"
            );
            assert_eq!(
                b"bad",
                std::fs::read(target.interpret().unwrap()).unwrap().as_slice(),
                "the previous copy was overwritten by the failed backup"
            );
            let reloaded = IndividualMapping::load(&GameLayout::mapping_file(&layout.path)).unwrap();
            assert_eq!(
                1,
                reloaded.backups.len(),
                "the failed backup was persisted in mapping.yaml"
            );

            // Once the file can be read again, the backup replaces the old copy
            // and applies retention as usual.
            std::fs::remove_dir_all(tmp.path().join("saves/bad.sav")).unwrap();
            std::fs::write(tmp.path().join("saves/bad.sav"), b"bad2").unwrap();
            layout
                .back_up(&scan(&good, &bad), &when(2), &formats, retention, false)
                .unwrap();
            assert_eq!(1, layout.mapping.backups.len());
            assert!(
                layout.mapping.backups[0]
                    .files
                    .keys()
                    .any(|file| file.contains("bad.sav")),
                "the recovered file was not recorded in the mapping"
            );
            assert_eq!(
                b"bad2",
                std::fs::read(target.interpret().unwrap()).unwrap().as_slice(),
                "the recovered file was not copied over the previous one"
            );
        }

        // A non-empty directory in place of mapping.yaml blocks both writes and
        // atomic replacement, independently of permissions or the current user.
        fn block_mapping_publication(layout: &GameLayout) -> std::path::PathBuf {
            let path = GameLayout::mapping_file(&layout.path).as_std_path_buf().unwrap();
            if path.is_file() {
                std::fs::remove_file(&path).unwrap();
            }
            std::fs::create_dir_all(path.join("blocker")).unwrap();
            path
        }

        fn assert_publication_failed(scan: &ScanInfo, info: &BackupInfo) {
            assert!(!info.successful());
            assert!(info.discarded);
            assert!(!scan.needs_cloud_sync(info));
            assert_eq!(0, scan.sum_bytes(Some(info)));
            assert_eq!(scan.found_files.len(), info.failed_files.len());
            assert!(
                info.failed_files
                    .values()
                    .all(|e| matches!(e, BackupError::App(Error::UnableToSaveBackupMapping { .. })))
            );
        }

        #[test]
        fn failed_publication_keeps_both_generations_until_retry() {
            for chosen in [BackupFormat::Simple, BackupFormat::Zip] {
                for retention in [Retention::new(2, 0), Retention::new(1, 1)] {
                    let tmp = tempfile::tempdir().unwrap();
                    let (good, bad) = save_files(tmp.path());
                    let mut layout = game_layout(tmp.path());
                    let formats = BackupFormats {
                        chosen,
                        ..Default::default()
                    };
                    let backup = |layout: &mut GameLayout, version: i64| {
                        let content = format!("version {version}");
                        good.write_with_content(&content).unwrap();
                        let scan = scan_with_good_content(&good, &bad, &content);
                        let info = layout
                            .back_up(&scan, &when(version), &formats, retention, false)
                            .unwrap();
                        (scan, info)
                    };
                    assert!(backup(&mut layout, 0).1.successful());
                    let (healthy_scan, healthy_info) = backup(&mut layout, 1);
                    assert!(healthy_info.successful());
                    let mapping = GameLayout::mapping_file(&layout.path);
                    let original = mapping.try_read().unwrap();
                    let previous = layout.mapping.clone();
                    let oldest = if retention.differential == 0 {
                        &previous.backups[0].name
                    } else {
                        &previous.backups[0].children[0].name
                    };
                    let retired = layout.path.joined(oldest);
                    let payload = match chosen {
                        BackupFormat::Simple => previous.game_file_immutable(&layout.path, &good, oldest).unwrap(),
                        BackupFormat::Zip => retired.clone(),
                    };
                    let bytes = std::fs::read(payload.as_std_path_buf().unwrap()).unwrap();
                    let orphan = layout.path.joined("backup-untracked");
                    let stale = layout.path.joined(format!("{}old", StrictPath::TEMP_FILE_PREFIX));
                    orphan.write_with_content("keep").unwrap();
                    stale.write_with_content("keep").unwrap();

                    let blocked = block_mapping_publication(&layout);
                    let (scan, info) = backup(&mut layout, 2);
                    assert_publication_failed(&scan, &info);
                    let cloud_layout = BackupLayout::new(layout.path.popped());
                    for even_if_unchanged in [false, true] {
                        let eligible: Vec<_> = [(&healthy_scan, &healthy_info), (&scan, &info)]
                            .into_iter()
                            .map(|(scan, backup)| {
                                crate::cloud::should_upload_after_backup(
                                    &cloud_layout,
                                    scan,
                                    Some(backup),
                                    &crate::scan::OperationStepDecision::Processed,
                                    even_if_unchanged,
                                )
                            })
                            .collect();
                        assert_eq!(vec![true, false], eligible);
                    }
                    assert_eq!(bytes, std::fs::read(payload.as_std_path_buf().unwrap()).unwrap());
                    assert!(orphan.is_file() && stale.is_file());
                    assert!(blocked.join("blocker").is_dir());
                    let unpublished = previous
                        .irrelevant_parents(&layout.path)
                        .into_iter()
                        .find(|x| x.exists() && x != &orphan)
                        .unwrap();

                    // The old layout could not reload the mapping. It must not
                    // overwrite a repaired file with a guess about what landed.
                    std::fs::remove_dir_all(blocked).unwrap();
                    mapping.write_with_content(&original).unwrap();
                    assert!(layout.save().is_err());
                    assert!(!backup(&mut layout, 3).1.successful());
                    assert_eq!(original, mapping.try_read().unwrap());
                    assert!(unpublished.exists());

                    let mut fresh = GameLayout::load(layout.path).unwrap();
                    assert_eq!(previous, fresh.mapping);
                    assert!(fresh.validate(BackupId::Latest));
                    // A failed payload retry must not sweep the completed,
                    // unpublished generation along with its own partial output.
                    let scan = scan_with_good_content(&good, &bad, "unreadable");
                    std::fs::remove_file(good.as_std_path_buf().unwrap()).unwrap();
                    let retry = fresh.back_up(&scan, &when(4), &formats, retention, false).unwrap();
                    assert!(retry.discarded && retry.failed_files.contains_key(&good));
                    assert!(unpublished.exists() && orphan.is_file() && stale.is_file());
                    assert_eq!(original, mapping.try_read().unwrap());
                    assert_eq!(bytes, std::fs::read(payload.as_std_path_buf().unwrap()).unwrap());

                    assert!(backup(&mut fresh, 5).1.successful());
                    assert!(!retired.exists() && !unpublished.exists());
                    assert!(!orphan.exists() && !stale.exists());
                    assert!(fresh.validate(BackupId::Latest));
                }
            }
        }

        #[test]
        fn failed_first_publication_does_not_let_a_retry_prune_untracked_data() {
            let tmp = tempfile::tempdir().unwrap();
            let (good, bad) = save_files(tmp.path());
            let root = BackupLayout::new(StrictPath::from(tmp.path().join("backups")));
            let mut layout = root.game_layout("game");
            let formats = BackupFormats {
                chosen: BackupFormat::Zip,
                ..Default::default()
            };
            let scan = scan(&good, &bad);
            let retention = Retention::new(1, 0);
            let blocked = block_mapping_publication(&layout);
            let info = layout.back_up(&scan, &when(0), &formats, retention, false).unwrap();
            assert_publication_failed(&scan, &info);
            let zip = layout.path.joined("backup-20260101T000000Z.zip");
            let bytes = std::fs::read(zip.as_std_path_buf().unwrap()).unwrap();
            std::fs::remove_dir_all(blocked).unwrap();

            let mut fresh = root.game_layout("game");
            assert!(matches!(
                fresh.mapping_error_before_backup(),
                Some(Error::MissingBackupMapping { .. })
            ));
            let retry = fresh.back_up(&scan, &when(1), &formats, retention, false).unwrap();
            assert!(!retry.successful());
            assert!(!scan.needs_cloud_sync(&retry));
            assert_eq!(bytes, std::fs::read(zip.as_std_path_buf().unwrap()).unwrap());
        }

        #[test]
        fn copying_a_partial_first_solo_backup_leaves_cleanup_for_publication() {
            let tmp = tempfile::tempdir().unwrap();
            let (good, bad) = save_files(tmp.path());
            let mut layout = game_layout(tmp.path());
            let scan = scan(&good, &bad);
            let BackupPlan::Ready { backup, registry } =
                layout.plan_backup(&scan, &when(0), &BackupFormats::default(), Retention::new(1, 0))
            else {
                panic!("expected ready backup plan");
            };
            let empty = layout.path.joined("drive-0/empty");
            empty.create_dirs().unwrap();
            make_bad_unreadable(tmp.path());

            let (info, _) = layout.execute_backup_as_simple(&backup, &scan, &registry);
            assert!(info.failed_files.contains_key(&bad));
            assert!(empty.is_dir());
        }

        #[test]
        fn wholly_failed_first_backup_does_not_block_retry_with_its_empty_container() {
            for chosen in [BackupFormat::Simple, BackupFormat::Zip] {
                let tmp = tempfile::tempdir().unwrap();
                let (good, bad) = save_files(tmp.path());
                let scan = scan(&good, &bad);
                let mut layout = game_layout(tmp.path());
                let formats = BackupFormats {
                    chosen,
                    ..Default::default()
                };
                let retention = Retention::new(2, 0);

                std::fs::remove_file(good.as_std_path_buf().unwrap()).unwrap();
                std::fs::remove_file(bad.as_std_path_buf().unwrap()).unwrap();
                let info = layout.back_up(&scan, &when(0), &formats, retention, false).unwrap();
                assert!(info.discarded);
                assert_eq!(2, info.failed_files.len());
                assert!(layout.path.read_dir().unwrap().next().is_none());

                save_files(tmp.path());
                let mut fresh = BackupLayout::new(layout.path.popped()).game_layout("game");
                assert!(
                    fresh
                        .back_up(&scan, &when(1), &formats, retention, false)
                        .unwrap()
                        .successful()
                );
            }
        }

        #[test]
        fn readonly_mapping_allows_noop_but_rejects_edits_and_solo_replacement() {
            let tmp = tempfile::tempdir().unwrap();
            let (good, bad) = save_files(tmp.path());
            let mut layout = game_layout(tmp.path());
            let formats = BackupFormats::default();
            let retention = Retention::new(1, 0);
            layout
                .back_up(&scan(&good, &bad), &when(0), &formats, retention, false)
                .unwrap();
            let mapping = GameLayout::mapping_file(&layout.path);
            let previous = layout.mapping.clone();
            let mut permissions = mapping.metadata().unwrap().permissions();
            permissions.set_readonly(true);
            std::fs::set_permissions(mapping.as_std_path_buf().unwrap(), permissions).unwrap();
            layout.save().unwrap();
            layout.set_backup_locked(&BackupId::Latest, true);
            assert!(matches!(layout.save(), Err(Error::UnableToSaveBackupMapping { .. })));
            assert_eq!(previous, layout.mapping);
            assert!(mapping.metadata().unwrap().permissions().readonly());

            good.write_with_content("changed").unwrap();
            let mut scan = scan_with_good_content(&good, &bad, "changed");
            scan.found_files.get_mut(&bad).unwrap().change = ScanChange::Removed;
            let a = previous.game_file_immutable(&layout.path, &good, SOLO).unwrap();
            let b = previous.game_file_immutable(&layout.path, &bad, SOLO).unwrap();
            let info = layout.back_up(&scan, &when(1), &formats, retention, false).unwrap();
            assert_publication_failed(&scan, &info);
            assert_eq!("good", a.try_read().unwrap());
            assert_eq!("bad", b.try_read().unwrap());
            assert_eq!(previous, IndividualMapping::load(&mapping).unwrap());
            assert!(partial_files(tmp.path()).is_empty());

            mapping.unset_readonly().unwrap();
            assert!(
                layout
                    .back_up(&scan, &when(2), &formats, retention, false)
                    .unwrap()
                    .successful()
            );
            assert_eq!("changed", a.try_read().unwrap());
            assert!(!b.exists());
        }

        #[test]
        fn failed_migration_aborts_backup_but_keeps_readonly_history_available() {
            let tmp = tempfile::tempdir().unwrap();
            let (good, bad) = save_files(tmp.path());
            let mut layout = game_layout(tmp.path());
            let file = layout.mapping.game_file(&layout.path, &good, SOLO).unwrap();
            file.create_parent_dir().unwrap();
            file.write_with_content("legacy").unwrap();
            layout.save().unwrap();
            let mapping = GameLayout::mapping_file(&layout.path);
            let before = mapping.try_read().unwrap();
            let mut permissions = mapping.metadata().unwrap().permissions();
            permissions.set_readonly(true);
            std::fs::set_permissions(mapping.as_std_path_buf().unwrap(), permissions).unwrap();

            let scan = scan(&good, &bad);
            let info = layout
                .back_up(&scan, &when(1), &BackupFormats::default(), Retention::new(1, 0), false)
                .unwrap();
            assert_publication_failed(&scan, &info);
            assert_eq!("legacy", file.try_read().unwrap());
            assert_eq!(1, layout.get_backups().len());
            assert_eq!(before, mapping.try_read().unwrap());
            mapping.unset_readonly().unwrap();
            let mut fresh = GameLayout::load(layout.path).unwrap();
            fresh.migrate_backups(true).unwrap();
            assert_eq!(fresh.mapping.serialize(), mapping.try_read().unwrap());
            assert!(fresh.validate(BackupId::Latest));
        }

        #[test]
        fn keeps_the_previous_bytes_of_other_files_when_a_copy_fails() {
            let tmp = tempfile::tempdir().unwrap();
            let (good, bad) = save_files(tmp.path());

            let mut layout = game_layout(tmp.path());
            let formats = BackupFormats::default();
            let retention = Retention::new(1, 0);
            layout
                .back_up(&scan(&good, &bad), &when(0), &formats, retention, false)
                .unwrap();

            let base = layout.path.clone();
            let good_target = layout.mapping.game_file(&base, &good, SOLO).unwrap();
            assert_eq!(
                b"good",
                std::fs::read(good_target.interpret().unwrap()).unwrap().as_slice()
            );

            std::fs::write(tmp.path().join("saves/good.sav"), b"good2").unwrap();
            make_bad_unreadable(tmp.path());
            let info = layout
                .back_up(
                    &scan_with_good_content(&good, &bad, "good2"),
                    &when(1),
                    &formats,
                    retention,
                    false,
                )
                .unwrap();

            assert_eq!(1, info.failed_files.len());
            assert_eq!(
                b"good",
                std::fs::read(good_target.interpret().unwrap()).unwrap().as_slice(),
                "a changed file was committed even though another file failed"
            );
            assert!(partial_files(tmp.path()).is_empty(), "staged files were left behind");
        }

        #[test]
        fn keeps_a_save_named_like_the_staging_suffix() {
            let tmp = tempfile::tempdir().unwrap();
            let (good, bad) = save_files(tmp.path());
            let saves = tmp.path().join("saves");
            std::fs::write(saves.join("bad.sav.partial"), b"keep").unwrap();
            let third = source(&saves, "bad.sav.partial");

            let mut layout = game_layout(tmp.path());
            let formats = BackupFormats::default();
            let retention = Retention::new(1, 0);
            layout
                .back_up(&scan_three(&good, &bad, &third), &when(0), &formats, retention, false)
                .unwrap();

            let base = layout.path.clone();
            let third_target = layout.mapping.game_file(&base, &third, SOLO).unwrap();
            assert_eq!(
                b"keep",
                std::fs::read(third_target.interpret().unwrap()).unwrap().as_slice()
            );

            make_bad_unreadable(tmp.path());
            let info = layout
                .back_up(&scan_three(&good, &bad, &third), &when(1), &formats, retention, false)
                .unwrap();

            assert_eq!(1, info.failed_files.len());
            assert_eq!(
                b"keep",
                std::fs::read(third_target.interpret().unwrap()).unwrap().as_slice(),
                "staging collided with a real save path"
            );
            assert!(partial_files(tmp.path()).is_empty(), "staged files were left behind");
        }

        #[test]
        fn keeps_the_previous_zip_and_mapping_when_a_file_cannot_be_read() {
            let tmp = tempfile::tempdir().unwrap();
            let (good, bad) = save_files(tmp.path());

            let mut layout = game_layout(tmp.path());
            let formats = BackupFormats {
                chosen: BackupFormat::Zip,
                ..Default::default()
            };
            let retention = Retention::new(1, 0);
            let first = layout
                .back_up(&scan(&good, &bad), &when(0), &formats, retention, false)
                .unwrap();
            assert!(first.failed_files.is_empty());
            let previous_zip = layout.path.joined(&layout.mapping.backups[0].name);
            assert!(previous_zip.exists());
            let previous_zip_bytes = std::fs::read(previous_zip.interpret().unwrap()).unwrap();

            make_bad_unreadable(tmp.path());
            let second = layout
                .back_up(&scan(&good, &bad), &when(1), &formats, retention, false)
                .unwrap();

            assert_eq!(1, second.failed_files.len());
            assert!(partial_files(tmp.path()).is_empty(), "staged zip was left behind");
            assert_eq!(
                1,
                layout.mapping.backups.len(),
                "the failed backup replaced the previous zip"
            );
            assert!(previous_zip.exists(), "the previous zip was deleted");
            assert_eq!(
                previous_zip_bytes,
                std::fs::read(previous_zip.interpret().unwrap()).unwrap(),
                "the previous zip was modified"
            );
            let reloaded = IndividualMapping::load(&GameLayout::mapping_file(&layout.path)).unwrap();
            assert_eq!(
                1,
                reloaded.backups.len(),
                "the failed backup was persisted in mapping.yaml"
            );
        }

        #[test]
        fn records_the_first_backup_even_when_a_file_cannot_be_read() {
            let tmp = tempfile::tempdir().unwrap();
            let saves = tmp.path().join("saves");
            std::fs::create_dir_all(&saves).unwrap();
            std::fs::write(saves.join("good.sav"), b"good").unwrap();
            std::fs::create_dir_all(saves.join("bad.sav")).unwrap();
            let good = source(&saves, "good.sav");
            let bad = source(&saves, "bad.sav");

            let mut layout = game_layout(tmp.path());
            let info = layout
                .back_up(
                    &scan(&good, &bad),
                    &when(0),
                    &BackupFormats::default(),
                    Retention::new(1, 0),
                    false,
                )
                .unwrap();

            assert_eq!(1, info.failed_files.len());
            assert!(partial_files(tmp.path()).is_empty(), "staged files were left behind");
            assert_eq!(
                1,
                layout.mapping.backups.len(),
                "the first backup's readable files were not recorded"
            );
            let base = layout.path.clone();
            let good_target = layout.mapping.game_file(&base, &good, SOLO).unwrap();
            assert_eq!(
                b"good",
                std::fs::read(good_target.interpret().unwrap()).unwrap().as_slice(),
                "the readable file was not copied"
            );
            let reloaded = IndividualMapping::load(&GameLayout::mapping_file(&layout.path)).unwrap();
            assert!(
                reloaded.backups[0].files.keys().any(|file| file.contains("good.sav")),
                "the readable file was not persisted in mapping.yaml"
            );
            assert!(
                !reloaded.backups[0].files.keys().any(|file| file.contains("bad.sav")),
                "the unreadable file must not be recorded in mapping.yaml"
            );
            assert!(!info.discarded);
            assert!(scan(&good, &bad).needs_cloud_sync(&info));
        }

        #[test]
        fn discarded_backup_skips_cloud_sync_and_preserves_pending_changes() {
            let tmp = tempfile::tempdir().unwrap();
            let (good, bad) = save_files(tmp.path());

            let mut layout = game_layout(tmp.path());
            let formats = BackupFormats::default();
            let retention = Retention::new(1, 0);
            layout
                .back_up(&scan(&good, &bad), &when(0), &formats, retention, false)
                .unwrap();

            std::fs::write(tmp.path().join("saves/good.sav"), b"good2").unwrap();
            make_bad_unreadable(tmp.path());
            let mut second_scan = scan_with_good_content(&good, &bad, "good2");
            let info = layout
                .back_up(&second_scan, &when(1), &formats, retention, false)
                .unwrap();

            assert!(info.discarded);
            assert!(!info.successful());
            assert!(!second_scan.needs_cloud_sync(&info));
            assert_eq!(0, second_scan.sum_bytes(Some(&info)));

            second_scan.clear_processed_changes(&info, ScanKind::Backup);
            assert_eq!(ScanChange::Different, second_scan.found_files[&good].change);
        }

        #[test]
        fn overwrites_readonly_target_file_on_subsequent_backup() {
            let tmp = tempfile::tempdir().unwrap();
            let (good, bad) = save_files(tmp.path());

            let mut layout = game_layout(tmp.path());
            let formats = BackupFormats::default();
            let retention = Retention::new(1, 0);
            layout
                .back_up(&scan(&good, &bad), &when(0), &formats, retention, false)
                .unwrap();

            let base = layout.path.clone();
            let good_target = layout.mapping.game_file(&base, &good, SOLO).unwrap();
            let target_pb = good_target.as_std_path_buf().unwrap();
            let mut perms = std::fs::metadata(&target_pb).unwrap().permissions();
            perms.set_readonly(true);
            std::fs::set_permissions(&target_pb, perms).unwrap();

            std::fs::write(tmp.path().join("saves/good.sav"), b"good2").unwrap();
            let mut next_scan = scan(&good, &bad);
            next_scan.found_files.insert(
                good.clone(),
                ScannedFile::with_change(5, "good2", ScanChange::Different),
            );
            let info = layout
                .back_up(&next_scan, &when(1), &formats, retention, false)
                .unwrap();

            assert!(info.successful());
            assert_eq!(
                b"good2",
                std::fs::read(good_target.interpret().unwrap()).unwrap().as_slice()
            );
            assert!(partial_files(tmp.path()).is_empty());
        }

        #[test]
        fn cleans_up_new_empty_subdirs_when_solo_backup_fails() {
            let tmp = tempfile::tempdir().unwrap();
            let (good, bad) = save_files(tmp.path());

            let mut layout = game_layout(tmp.path());
            let formats = BackupFormats::default();
            let retention = Retention::new(1, 0);
            layout
                .back_up(&scan(&good, &bad), &when(0), &formats, retention, false)
                .unwrap();

            let nested_dir = tmp.path().join("saves/new_subdir/deeper");
            std::fs::create_dir_all(&nested_dir).unwrap();
            std::fs::write(nested_dir.join("extra.sav"), b"extra").unwrap();
            let extra = source(&nested_dir, "extra.sav");
            make_bad_unreadable(tmp.path());

            let info = layout
                .back_up(&scan_three(&good, &bad, &extra), &when(1), &formats, retention, false)
                .unwrap();

            assert!(info.discarded);
            assert!(partial_files(tmp.path()).is_empty());
            let base = layout.path.clone();
            let extra_target = layout.mapping.game_file(&base, &extra, SOLO).unwrap();
            assert!(
                !extra_target.popped().exists(),
                "newly created empty subdir should be removed on failure"
            );
        }

        #[test]
        fn prunes_redirected_failed_file_on_first_backup() {
            let tmp = tempfile::tempdir().unwrap();
            let saves = tmp.path().join("saves");
            std::fs::create_dir_all(&saves).unwrap();
            std::fs::write(saves.join("good.sav"), b"good").unwrap();
            std::fs::create_dir_all(saves.join("bad.sav")).unwrap();
            let good = source(&saves, "good.sav");
            let bad = source(&saves, "bad.sav");
            let redirected_bad = source(&tmp.path().join("redirected"), "bad.sav");

            let mut first_scan = scan(&good, &bad);
            first_scan.found_files.get_mut(&bad).unwrap().redirected = Some(redirected_bad.clone());

            let mut layout = game_layout(tmp.path());
            let info = layout
                .back_up(
                    &first_scan,
                    &when(0),
                    &BackupFormats::default(),
                    Retention::new(1, 0),
                    false,
                )
                .unwrap();

            assert_eq!(1, info.failed_files.len());
            assert!(!info.discarded);
            let reloaded = IndividualMapping::load(&GameLayout::mapping_file(&layout.path)).unwrap();
            assert!(
                !reloaded.backups[0].files.contains_key(&redirected_bad.render()),
                "redirected unreadable file must not be recorded in mapping.yaml"
            );
        }

        #[test]
        fn cleans_up_stale_staging_file_at_backup_root() {
            let tmp = tempfile::tempdir().unwrap();
            let (good, bad) = save_files(tmp.path());

            let mut layout = game_layout(tmp.path());
            layout.path.create_dirs().unwrap();
            let stale = layout.path.joined(format!("{}crash123", StrictPath::TEMP_FILE_PREFIX));
            stale.write_with_content("leftover").unwrap();

            // A stray staging file alone should not look like a missing mapping.yaml.
            let loaded = BackupLayout::new(StrictPath::from(tmp.path().join("backups"))).game_layout("game");
            assert_eq!(None, loaded.mapping_error_before_backup());

            let info = layout
                .back_up(
                    &scan(&good, &bad),
                    &when(0),
                    &BackupFormats::default(),
                    Retention::new(1, 0),
                    false,
                )
                .unwrap();
            assert!(info.successful());
            assert!(!stale.exists(), "stale root staging file should be removed");
        }
    }

    mod unreadable_mapping {
        use pretty_assertions::assert_eq;

        use super::*;

        fn backup_root(tmp: &tempfile::TempDir) -> StrictPath {
            StrictPath::new(tmp.path().to_string_lossy().to_string())
        }

        fn backup_folder(
            tmp: &tempfile::TempDir,
            game: &str,
            dirs: &[&str],
            files: &[&str],
            mapping: Option<&str>,
        ) -> StrictPath {
            let path = backup_root(tmp).joined(game);
            path.create_dirs().unwrap();
            for dir in dirs {
                path.joined(dir).create_dirs().unwrap();
            }
            for file in files {
                path.joined(file).write_with_content("data").unwrap();
            }
            if let Some(mapping) = mapping {
                path.joined("mapping.yaml").write_with_content(mapping).unwrap();
            }
            path
        }

        fn corrupt_mapping() -> &'static str {
            // Truncated in the middle of a value, like a partial write would leave it:
            "name: game\ndrives:\n  drive-X: 'X:'\nbackups:\n  - name: backup-20260101T000000Z\n    wh"
        }

        fn intact_mapping() -> &'static str {
            "name: game\ndrives:\n  drive-X: 'X:'\nbackups:\n  - name: backup-20260101T000000Z\n    when: 2026-01-01T00:00:00Z\n    files: {}\n    children: []\n"
        }

        fn load_layout(tmp: &tempfile::TempDir, game: &str) -> GameLayout {
            BackupLayout::new(backup_root(tmp)).game_layout(game)
        }

        fn scan() -> ScanInfo {
            ScanInfo {
                game_name: "game".to_string(),
                found_files: hash_map! {
                    StrictPath::new("X:/saves/save.dat"): ScannedFile::with_change(1, "h", ScanChange::New),
                },
                ..Default::default()
            }
        }

        #[test]
        fn refuses_to_back_up_over_an_unreadable_mapping() {
            let tmp = tempfile::tempdir().unwrap();
            let path = backup_folder(&tmp, "game", &["backup-20260101T000000Z"], &[], Some(corrupt_mapping()));

            let scan_info = scan();
            let backup_info = load_layout(&tmp, "game")
                .back_up(
                    &scan_info,
                    &chrono::DateTime::<chrono::Utc>::default(),
                    &BackupFormats::default(),
                    Retention::default(),
                    false,
                )
                .unwrap();

            assert!(backup_info.discarded);
            assert!(!backup_info.successful());
            assert!(!scan_info.needs_cloud_sync(&backup_info));
            let message = backup_info.failed_files.values().next().unwrap().message();
            assert!(
                message.starts_with("Error: Unable to read this game's backup history"),
                "unexpected message: {message}"
            );
            assert!(message.contains("mapping.yaml"), "unexpected message: {message}");
            assert!(
                message.contains('(') && message.ends_with(')'),
                "expected parse/IO reason in message: {message}"
            );

            // Nothing was deleted and no new backup was recorded:
            assert!(path.joined("backup-20260101T000000Z").is_dir());
            assert_eq!(
                Some(corrupt_mapping().to_string()),
                path.joined("mapping.yaml").try_read().ok()
            );
        }

        #[test]
        fn refuses_to_back_up_over_an_unreadable_mapping_without_backups() {
            let tmp = tempfile::tempdir().unwrap();
            let path = backup_folder(&tmp, "game", &[], &[], Some(corrupt_mapping()));

            let backup_info = load_layout(&tmp, "game")
                .back_up(
                    &scan(),
                    &chrono::DateTime::<chrono::Utc>::default(),
                    &BackupFormats::default(),
                    Retention::default(),
                    false,
                )
                .unwrap();

            assert!(backup_info.discarded);
            assert!(!backup_info.successful());
            assert_eq!(
                Some(corrupt_mapping().to_string()),
                path.joined("mapping.yaml").try_read().ok()
            );
        }

        #[test]
        fn refuses_to_back_up_when_mapping_is_a_directory() {
            let tmp = tempfile::tempdir().unwrap();
            let path = backup_folder(&tmp, "game", &["backup-20260101T000000Z", "mapping.yaml"], &[], None);

            let backup_info = load_layout(&tmp, "game")
                .back_up(
                    &scan(),
                    &chrono::DateTime::<chrono::Utc>::default(),
                    &BackupFormats::default(),
                    Retention::default(),
                    false,
                )
                .unwrap();

            assert!(backup_info.discarded);
            assert!(!backup_info.successful());
            assert!(path.joined("backup-20260101T000000Z").is_dir());
            assert!(path.joined("mapping.yaml").is_dir());
        }

        #[test]
        fn refuses_to_back_up_over_a_legacy_backup_with_an_unreadable_mapping() {
            let tmp = tempfile::tempdir().unwrap();
            let path = backup_folder(&tmp, "game", &["drive-X"], &[], Some(corrupt_mapping()));

            let backup_info = load_layout(&tmp, "game")
                .back_up(
                    &scan(),
                    &chrono::DateTime::<chrono::Utc>::default(),
                    &BackupFormats::default(),
                    Retention::default(),
                    false,
                )
                .unwrap();

            assert!(backup_info.discarded);
            assert!(!backup_info.successful());
            assert!(path.joined("drive-X").is_dir());
        }

        #[test]
        fn refuses_to_back_up_over_a_missing_mapping_with_existing_backups() {
            for (dirs, files) in [
                (&["backup-20260101T000000Z"][..], &[][..]),
                (&[][..], &["backup-20260101T000000Z.zip"][..]),
                (&["drive-X"][..], &[][..]),
                (&[][..], &["registry.reg"][..]),
            ] {
                let tmp = tempfile::tempdir().unwrap();
                let path = backup_folder(&tmp, "game", dirs, files, None);

                let backup_info = load_layout(&tmp, "game")
                    .back_up(
                        &scan(),
                        &chrono::DateTime::<chrono::Utc>::default(),
                        &BackupFormats::default(),
                        Retention::default(),
                        false,
                    )
                    .unwrap();

                assert!(backup_info.discarded);
                assert!(!backup_info.successful());
                let message = backup_info.failed_files.values().next().unwrap().message();
                assert!(
                    message.starts_with("Error: This game's backup history file is missing"),
                    "unexpected message: {message}"
                );
                for dir in dirs {
                    assert!(path.joined(dir).is_dir());
                }
                for file in files {
                    assert!(path.joined(file).is_file());
                }
            }
        }

        #[test]
        fn allows_a_missing_mapping_without_any_backups() {
            for game in ["game", "backup-game", "drive-game"] {
                let tmp = tempfile::tempdir().unwrap();
                let _path = backup_folder(&tmp, game, &[], &[".keep"], None);

                assert_eq!(None, load_layout(&tmp, game).mapping_error_before_backup());
            }
        }

        #[test]
        fn allows_an_intact_mapping() {
            let tmp = tempfile::tempdir().unwrap();
            let _path = backup_folder(&tmp, "game", &["backup-20260101T000000Z"], &[], Some(intact_mapping()));

            assert_eq!(None, load_layout(&tmp, "game").mapping_error_before_backup());
        }

        #[test]
        fn skips_all_ignored_scan_with_unreadable_mapping() {
            let tmp = tempfile::tempdir().unwrap();
            let _path = backup_folder(&tmp, "game", &["backup-20260101T000000Z"], &[], Some(corrupt_mapping()));

            let scan = ScanInfo {
                game_name: "game".to_string(),
                found_files: hash_map! {
                    StrictPath::new("X:/saves/save.dat"): ScannedFile {
                        ignored: true,
                        change: ScanChange::New,
                        ..Default::default()
                    },
                },
                ..Default::default()
            };

            let backup_info = load_layout(&tmp, "game").back_up(
                &scan,
                &chrono::DateTime::<chrono::Utc>::default(),
                &BackupFormats::default(),
                Retention::default(),
                false,
            );
            assert!(backup_info.is_none());
        }
    }

    mod registry_backups {
        use pretty_assertions::assert_eq;
        use velcro::{btree_map, hash_map};

        use super::*;
        use crate::scan::registry::{Entries, Entry, Hives, Keys};

        fn sample_hives(key: &str, val: &str) -> Hives {
            Hives(btree_map! {
                s("HKEY_CURRENT_USER"): Keys(btree_map! {
                    key.to_string(): Entries(btree_map! {
                        s("sz"): Entry::Sz(val.to_string()),
                        s("dword"): Entry::Dword(7),
                    }),
                }),
            })
        }

        fn write_zip_with_registry(zip_path: &StrictPath, format: registry::Format, hives: &Hives) {
            let file = zip_path.create().unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let options = zip::write::FileOptions::<()>::default();
            zip.start_file(format.filename(), options).unwrap();
            zip.write_all(hives.serialize(format).as_bytes()).unwrap();
            zip.finish().unwrap();
        }

        #[test]
        fn registry_content_loads_simple_zip_and_differential_backups() {
            let tmp = tempfile::tempdir().unwrap();
            let base = StrictPath::from(tmp.path());

            let full_hives = sample_hives("Software\\Ludusavi\\full", "v1");
            let diff_hives = sample_hives("Software\\Ludusavi\\diff", "v2");
            let yaml_hives = sample_hives("Software\\Ludusavi\\yaml", "legacy");

            // Simple backup: registry.yaml alone, then registry.reg takes precedence when both exist.
            let simple_dir = base.joined("simple");
            yaml_hives
                .save(&simple_dir.joined(registry::Format::Yaml.filename()))
                .unwrap();
            let layout = GameLayout::new(
                simple_dir.clone(),
                IndividualMapping {
                    name: s("game"),
                    backups: VecDeque::from([FullBackup {
                        name: SOLO.to_string(),
                        registry: IndividualMappingRegistry {
                            hash: yaml_hives.sha1(registry::Format::Yaml),
                        },
                        ..Default::default()
                    }]),
                    ..Default::default()
                },
            );
            assert_eq!(Some(yaml_hives.clone()), layout.registry_content(&BackupId::Latest));

            full_hives
                .save(&simple_dir.joined(registry::Format::Reg.filename()))
                .unwrap();
            assert_eq!(Some(full_hives.clone()), layout.registry_content(&BackupId::Latest));

            // Zip backup: both .reg and .yaml formats.
            let zip_dir = base.joined("zip");
            zip_dir.create_dirs().unwrap();
            write_zip_with_registry(&zip_dir.joined("backup-reg.zip"), registry::Format::Reg, &full_hives);
            write_zip_with_registry(&zip_dir.joined("backup-yaml.zip"), registry::Format::Yaml, &yaml_hives);
            let zip_layout = GameLayout::new(
                zip_dir,
                IndividualMapping {
                    name: s("game"),
                    backups: VecDeque::from([
                        FullBackup {
                            name: s("backup-reg.zip"),
                            registry: IndividualMappingRegistry {
                                hash: full_hives.sha1(registry::Format::Reg),
                            },
                            ..Default::default()
                        },
                        FullBackup {
                            name: s("backup-yaml.zip"),
                            registry: IndividualMappingRegistry {
                                hash: yaml_hives.sha1(registry::Format::Yaml),
                            },
                            ..Default::default()
                        },
                    ]),
                    ..Default::default()
                },
            );
            assert_eq!(
                Some(full_hives.clone()),
                zip_layout.registry_content(&BackupId::Named(s("backup-reg.zip"))),
            );
            assert_eq!(
                Some(yaml_hives.clone()),
                zip_layout.registry_content(&BackupId::Named(s("backup-yaml.zip"))),
            );

            // Differential backups: inherit, override, and explicit omission.
            let diff_dir = base.joined("diff");
            full_hives
                .save(&diff_dir.joined("backup-full").joined(registry::Format::Reg.filename()))
                .unwrap();
            diff_hives
                .save(
                    &diff_dir
                        .joined("backup-override-diff")
                        .joined(registry::Format::Reg.filename()),
                )
                .unwrap();
            let diff_layout = GameLayout::new(
                diff_dir,
                IndividualMapping {
                    name: s("game"),
                    backups: VecDeque::from([FullBackup {
                        name: s("backup-full"),
                        registry: IndividualMappingRegistry {
                            hash: full_hives.sha1(registry::Format::Reg),
                        },
                        children: VecDeque::from([
                            DifferentialBackup {
                                name: s("backup-inherit-diff"),
                                registry: None,
                                ..Default::default()
                            },
                            DifferentialBackup {
                                name: s("backup-override-diff"),
                                registry: Some(IndividualMappingRegistry {
                                    hash: diff_hives.sha1(registry::Format::Reg),
                                }),
                                ..Default::default()
                            },
                            DifferentialBackup {
                                name: s("backup-omit-diff"),
                                registry: Some(IndividualMappingRegistry { hash: None }),
                                ..Default::default()
                            },
                            DifferentialBackup {
                                name: s("backup-missing-override-diff"),
                                registry: Some(IndividualMappingRegistry {
                                    hash: diff_hives.sha1(registry::Format::Reg),
                                }),
                                ..Default::default()
                            },
                        ]),
                        ..Default::default()
                    }]),
                    ..Default::default()
                },
            );
            assert_eq!(
                Some(full_hives),
                diff_layout.registry_content(&BackupId::Named(s("backup-inherit-diff"))),
            );
            assert_eq!(
                Some(diff_hives),
                diff_layout.registry_content(&BackupId::Named(s("backup-override-diff"))),
            );
            assert_eq!(
                None,
                diff_layout.registry_content(&BackupId::Named(s("backup-omit-diff"))),
            );
            assert_eq!(
                None,
                diff_layout.registry_content(&BackupId::Named(s("backup-missing-override-diff"))),
            );
        }

        #[test]
        fn check_restore_registry_requires_declared_data_and_keeps_old_fallbacks() {
            let old = sample_hives("Software\\Ludusavi", "old");
            let new = sample_hives("Software\\Ludusavi", "new");
            let empty = registry::Hives::default();
            let reg = registry::Format::Reg.filename();
            let declared = Some(IndividualMappingRegistry { hash: Some(s("hash")) });
            let omitted = Some(IndividualMappingRegistry { hash: None });

            for (context, in_mapping, in_full, in_diff, expected) in [
                ("inherited", None, Some(&old), None, Ok(Some(&old))),
                ("inherited, but missing", None, None, None, Err(())),
                // Some old versions could leave an empty file if the registry data disappeared during a backup.
                // It isn't used, but it doesn't mean that the recorded data is missing either.
                (
                    "inherited, with an unused file",
                    None,
                    Some(&old),
                    Some(&empty),
                    Ok(Some(&empty)),
                ),
                ("declared", declared.clone(), Some(&old), Some(&new), Ok(Some(&new))),
                ("declared, but missing", declared.clone(), Some(&old), None, Err(())),
                ("omitted", omitted.clone(), Some(&old), None, Ok(None)),
                // Some old versions could save registry data without recording it in the mapping.
                ("not recorded", None, Some(&old), Some(&new), Ok(Some(&new))),
                (
                    "omitted, but stored",
                    omitted.clone(),
                    Some(&old),
                    Some(&new),
                    Ok(Some(&new)),
                ),
            ] {
                let tmp = tempfile::tempdir().unwrap();
                let path = StrictPath::from(tmp.path());
                for (name, hives) in [("full", in_full), ("diff", in_diff)] {
                    if let Some(hives) = hives {
                        hives.save(&path.joined(name).joined(reg)).unwrap();
                    }
                }
                let mut mapping = IndividualMapping::new(s("game"));
                mapping.backups.push_back(FullBackup {
                    name: s("full"),
                    registry: IndividualMappingRegistry { hash: Some(s("hash")) },
                    children: VecDeque::from([DifferentialBackup {
                        name: s("diff"),
                        registry: in_mapping,
                        ..Default::default()
                    }]),
                    ..Default::default()
                });
                let layout = GameLayout::new(path, mapping);
                let scan = ScanInfo {
                    backup: layout.find_by_id_flattened(&BackupId::Latest),
                    ..Default::default()
                };
                let actual = layout
                    .check_restore_registry(&scan, &Default::default())
                    .map_err(|_| ());
                assert_eq!(expected.map(|x| x.cloned()), actual, "{context}");
            }

            // Old backups made in the same second could share a name, so a name isn't enough
            // to find the one that was scanned. The stored data comes from the latest one.
            for (first, latest, stored, expected) in [
                (&omitted, &declared, Some(&new), Some(&new)),
                (&declared, &omitted, None, None),
                // The same as a lookup by name, which finds the first one.
                (&omitted, &None, None, None),
            ] {
                let tmp = tempfile::tempdir().unwrap();
                let path = StrictPath::from(tmp.path());
                old.save(&path.joined("full").joined(reg)).unwrap();
                if let Some(stored) = stored {
                    stored.save(&path.joined("diff").joined(reg)).unwrap();
                }
                let mut mapping = IndividualMapping::new(s("game"));
                mapping.backups.push_back(FullBackup {
                    name: s("full"),
                    registry: IndividualMappingRegistry { hash: Some(s("hash")) },
                    children: [first, latest]
                        .map(|registry| DifferentialBackup {
                            name: s("diff"),
                            registry: registry.clone(),
                            ..Default::default()
                        })
                        .into(),
                    ..Default::default()
                });
                let layout = GameLayout::new(path, mapping);
                let scan = ScanInfo {
                    backup: layout.find_by_id_flattened(&BackupId::Latest),
                    ..Default::default()
                };
                assert_eq!(
                    expected,
                    layout
                        .check_restore_registry(&scan, &Default::default())
                        .unwrap()
                        .as_ref()
                );
            }

            // If there are identical differentials under different full backups,
            // then don't use or require any data that a lookup by name wouldn't find.
            let inherited = DifferentialBackup {
                name: s("diff"),
                ..Default::default()
            };
            let omitting = DifferentialBackup {
                registry: omitted,
                ..inherited.clone()
            };
            for (stored_in, first_children) in [
                ("full-2", vec![inherited.clone()]),
                ("full-1", vec![omitting, inherited.clone()]),
            ] {
                let tmp = tempfile::tempdir().unwrap();
                let path = StrictPath::from(tmp.path());
                old.save(&path.joined(stored_in).joined(reg)).unwrap();
                let mut mapping = IndividualMapping::new(s("game"));
                for (name, children) in [("full-1", first_children), ("full-2", vec![inherited.clone()])] {
                    mapping.backups.push_back(FullBackup {
                        name: s(name),
                        registry: IndividualMappingRegistry { hash: Some(s("hash")) },
                        children: children.into(),
                        ..Default::default()
                    });
                }
                let layout = GameLayout::new(path, mapping);
                let scan = ScanInfo {
                    backup: layout.find_by_id_flattened(&BackupId::Latest),
                    ..Default::default()
                };
                assert_eq!(
                    None,
                    layout.check_restore_registry(&scan, &Default::default()).unwrap(),
                    "{stored_in}"
                );
            }
        }

        /// An old version could leave an empty `registry.reg`,
        /// and then an even older one could save `registry.yaml` in the same folder.
        #[test]
        fn restoring_a_legacy_backup_with_an_unused_registry_file_is_not_blocked() {
            let tmp = tempfile::tempdir().unwrap();
            let path = StrictPath::from(tmp.path());
            let empty = registry::Hives::default();
            let hives = sample_hives("Software\\Ludusavi", "old");
            empty.save(&path.joined(registry::Format::Reg.filename())).unwrap();
            hives.save(&path.joined(registry::Format::Yaml.filename())).unwrap();
            let mut mapping = IndividualMapping::new(s("game"));
            mapping.backups.push_back(FullBackup {
                name: s(SOLO),
                registry: IndividualMappingRegistry {
                    hash: hives.sha1(registry::Format::Yaml),
                },
                children: VecDeque::from([DifferentialBackup {
                    name: s("diff"),
                    ..Default::default()
                }]),
                ..Default::default()
            });
            let layout = GameLayout::new(path, mapping);
            for id in [BackupId::Named(s(SOLO)), BackupId::Latest] {
                let scan = ScanInfo {
                    backup: layout.find_by_id_flattened(&id),
                    ..Default::default()
                };
                let loaded = layout.registry_content(&id);
                assert_eq!(Some(&empty), loaded.as_ref());
                assert_eq!(
                    loaded,
                    layout.check_restore_registry(&scan, &Default::default()).unwrap()
                );
            }
        }

        /// Before version 0.23.0, full and differential backups used the same kind of name,
        /// so a lookup could also find a full backup instead of the differential.
        #[test]
        fn restoring_a_legacy_differential_named_like_a_full_backup_is_not_blocked() {
            let tmp = tempfile::tempdir().unwrap();
            let path = StrictPath::from(tmp.path());
            path.joined("backup-1").create_dirs().unwrap();
            let hives = sample_hives("Software\\Ludusavi", "old");
            write_zip_with_registry(&path.joined("backup-1.zip"), registry::Format::Reg, &hives);
            let mut mapping = IndividualMapping::new(s("game"));
            mapping.backups.push_back(FullBackup {
                name: s("backup-1"),
                ..Default::default()
            });
            mapping.backups.push_back(FullBackup {
                name: s("backup-1.zip"),
                registry: IndividualMappingRegistry {
                    hash: hives.sha1(registry::Format::Reg),
                },
                children: VecDeque::from([DifferentialBackup {
                    name: s("backup-1"),
                    ..Default::default()
                }]),
                ..Default::default()
            });
            let layout = GameLayout::new(path, mapping);
            let scan = ScanInfo {
                backup: layout.find_by_id_flattened(&BackupId::Latest),
                ..Default::default()
            };
            assert_eq!(None, layout.check_restore_registry(&scan, &Default::default()).unwrap());
        }

        /// Version 0.31.0 and earlier could reuse a name for backups made in the same second.
        /// This is based on a mapping that 0.31.0 wrote on Windows for four quick backups:
        /// with registry data, after removing it, then two more without it.
        /// The second full backup shares the first one's folder, which still has the old data.
        #[test]
        fn restoring_a_legacy_backup_with_a_reused_name_ignores_old_registry_data() {
            let tmp = tempfile::tempdir().unwrap();
            let path = StrictPath::from(tmp.path());
            let old = sample_hives("Software\\Ludusavi", "old");
            old.save(
                &path
                    .joined("backup-20261216T000819Z")
                    .joined(registry::Format::Reg.filename()),
            )
            .unwrap();
            GameLayout::mapping_file(&path)
                .write_with_content(
                    r#"---
name: game
drives:
  drive-C: "C:"
backups:
  - name: backup-20261216T000819Z
    when: "2026-12-16T00:08:19.499747600Z"
    os: windows
    files:
      "C:/a.sav":
        hash: 356a192b7913b04c54574d18c28d46e6395428ab
        size: 1
    registry:
      hash: 475a1540317fb6239a939d621c262e5bad9dac7f
    children:
      - name: backup-20261216T000819Z-diff
        when: "2026-12-16T00:08:19.613149800Z"
        os: windows
        files:
          "C:/a.sav":
            hash: da4b9237bacccdf19c0760cab7aec4a8359010b0
            size: 1
        registry:
          hash: ~
  - name: backup-20261216T000819Z
    when: "2026-12-16T00:08:19.724875400Z"
    os: windows
    files:
      "C:/a.sav":
        hash: 77de68daecd823babbb58edb1c8e14d7106e83bb
        size: 1
    registry:
      hash: ~
    children:
      - name: backup-20261216T000819Z-diff
        when: "2026-12-16T00:08:19.838755Z"
        os: windows
        files:
          "C:/a.sav":
            hash: 1b6453892473a467d07372d45eb05abc2031647a
            size: 1
        registry: ~
"#,
                )
                .unwrap();

            let layout = GameLayout::load(path).unwrap();
            let backup = layout.find_by_id_flattened(&BackupId::Latest);
            assert_eq!(
                Some(&layout.mapping.backups[1].children[0].when),
                backup.as_ref().map(|x| x.when())
            );
            let scan = ScanInfo {
                backup,
                ..Default::default()
            };
            assert_eq!(None, layout.check_restore_registry(&scan, &Default::default()).unwrap());
        }

        #[test]
        fn check_restore_registry_skips_when_all_discovered_registry_items_are_ignored_or_unchanged() {
            let tmp = tempfile::tempdir().unwrap();
            let path = StrictPath::from(tmp.path());
            // Mapping declares registry data, but the registry file is intentionally missing on disk.
            let mut mapping = IndividualMapping::new(s("game"));
            mapping.backups.push_back(FullBackup {
                name: s("full"),
                registry: IndividualMappingRegistry { hash: Some(s("hash")) },
                ..Default::default()
            });
            let layout = GameLayout::new(path, mapping);
            let backup = layout.find_by_id_flattened(&BackupId::Latest);
            let key: registry::RegistryItem = "HKEY_CURRENT_USER/Software/Ludusavi".into();

            // Empty found_registry_keys still validates and fails when the registry file is missing.
            let empty_scan = ScanInfo {
                game_name: s("game"),
                backup: backup.clone(),
                ..Default::default()
            };
            assert!(layout.check_restore_registry(&empty_scan, &Default::default()).is_err());

            // All discovered keys and values ignored via ScanInfo flags -> skipped.
            let ignored_scan = ScanInfo {
                game_name: s("game"),
                backup: backup.clone(),
                found_registry_keys: hash_map! {
                    key.clone(): ScannedRegistry::new()
                        .change_as(ScanChange::New)
                        .ignored()
                        .with_value("sz", ScanChange::Different, true),
                },
                ..Default::default()
            };
            assert_eq!(
                None,
                layout
                    .check_restore_registry(&ignored_scan, &Default::default())
                    .unwrap()
            );

            // All discovered keys and values ignored via ToggledRegistry -> skipped.
            let unflagged_scan = ScanInfo {
                game_name: s("game"),
                backup: backup.clone(),
                found_registry_keys: hash_map! {
                    key.clone(): ScannedRegistry::new()
                        .change_as(ScanChange::New)
                        .with_value("sz", ScanChange::Different, false),
                },
                ..Default::default()
            };
            let mut toggled = ToggledRegistry::default();
            toggled.toggle("game", &key, None);
            assert_eq!(None, layout.check_restore_registry(&unflagged_scan, &toggled).unwrap());

            // Key unchanged and all non-ignored values unchanged -> skipped.
            let unchanged_scan = ScanInfo {
                game_name: s("game"),
                backup: backup.clone(),
                found_registry_keys: hash_map! {
                    key.clone(): ScannedRegistry::new()
                        .change_as(ScanChange::Same)
                        .with_value("same", ScanChange::Same, false)
                        .with_value("ignored_diff", ScanChange::Different, true),
                },
                ..Default::default()
            };
            assert_eq!(
                None,
                layout
                    .check_restore_registry(&unchanged_scan, &Default::default())
                    .unwrap()
            );

            // An enabled changed value under an ignored parent key still requires the registry backup.
            let enabled_value_scan = ScanInfo {
                game_name: s("game"),
                backup: backup.clone(),
                found_registry_keys: hash_map! {
                    key.clone(): ScannedRegistry::new()
                        .change_as(ScanChange::Same)
                        .ignored()
                        .with_value("sz", ScanChange::Different, false),
                },
                ..Default::default()
            };
            assert!(
                layout
                    .check_restore_registry(&enabled_value_scan, &Default::default())
                    .is_err()
            );

            // An enabled changed empty key still requires the registry backup.
            let enabled_key_scan = ScanInfo {
                game_name: s("game"),
                backup,
                found_registry_keys: hash_map! {
                    key: ScannedRegistry::new().change_as(ScanChange::New),
                },
                ..Default::default()
            };
            assert!(
                layout
                    .check_restore_registry(&enabled_key_scan, &Default::default())
                    .is_err()
            );
        }

        #[test]
        #[cfg(target_os = "windows")]
        fn can_back_up_and_restore_registry_in_simple_and_zip_formats() {
            for chosen in [BackupFormat::Simple, BackupFormat::Zip] {
                let tmp = tempfile::tempdir().unwrap();
                let temp_reg = registry::win::TempRegKey::new(&format!("layout-{chosen:?}"));
                let leaf = temp_reg.child("save");
                let initial = Hives(btree_map! {
                    s("HKEY_CURRENT_USER"): Keys(btree_map! {
                        leaf.clone(): Entries(btree_map! {
                            s(""): Entry::Sz(s("default")),
                            s("sz"): Entry::Sz(s("hero")),
                            s("dword"): Entry::Dword(123),
                            s("binary"): Entry::Binary(vec![0xde, 0xad, 0xbe, 0xef]),
                        }),
                    }),
                });
                initial.restore("game", &ToggledRegistry::default()).unwrap();

                let scan = ScanInfo {
                    game_name: s("game"),
                    found_registry_keys: hash_map! {
                        temp_reg.item(Some("save")): ScannedRegistry::new()
                            .change_as(ScanChange::New)
                            .with_value_new("")
                            .with_value_new("sz")
                            .with_value_new("dword")
                            .with_value_new("binary"),
                    },
                    ..Default::default()
                };

                let formats = BackupFormats {
                    chosen,
                    ..Default::default()
                };
                let backup_root = StrictPath::from(tmp.path());
                let mut layout = BackupLayout::new(backup_root.clone()).game_layout("game");
                let info = layout
                    .back_up(&scan, &chrono::Utc::now(), &formats, Retention::default(), false)
                    .unwrap();
                assert!(info.successful(), "backup failed for {chosen:?}: {info:?}");

                // Reload from disk and verify stored registry content.
                let reloaded_root = BackupLayout::new(backup_root);
                let latest = reloaded_root
                    .latest_backup("game", ScanKind::Backup, &[], false, &Default::default(), false, None)
                    .unwrap();
                assert_eq!(Some(initial.clone()), latest.registry_content);

                let mut reloaded = reloaded_root.game_layout("game");
                assert_eq!(Some(initial.clone()), reloaded.registry_content(&BackupId::Latest));

                // Delete live key, scan for restore, and restore it.
                temp_reg.delete();
                assert_eq!(None, registry::win::try_read_registry_key("HKEY_CURRENT_USER", &leaf));

                let restore_scan = reloaded.scan_for_restoration(
                    "game",
                    &BackupId::Latest,
                    &[],
                    false,
                    &Default::default(),
                    &Default::default(),
                    None,
                );
                assert_eq!(
                    Some(
                        &ScannedRegistry::new()
                            .change_as(ScanChange::New)
                            .with_value_new("")
                            .with_value_new("sz")
                            .with_value_new("dword")
                            .with_value_new("binary")
                    ),
                    restore_scan.found_registry_keys.get(&temp_reg.item(Some("save"))),
                );
                assert_eq!(Some(initial.clone()), restore_scan.dumped_registry);

                let restore_info = reloaded.restore(&restore_scan, &ToggledRegistry::default());
                assert!(
                    restore_info.successful(),
                    "restore failed for {chosen:?}: {restore_info:?}"
                );
                assert_eq!(
                    initial.0["HKEY_CURRENT_USER"].0.get(&leaf).cloned(),
                    registry::win::try_read_registry_key("HKEY_CURRENT_USER", &leaf),
                );
            }
        }

        #[test]
        #[cfg(target_os = "windows")]
        fn can_scan_and_restore_registry_with_changes_and_toggles() {
            use crate::resource::config::ToggledRegistryEntry;

            let tmp = tempfile::tempdir().unwrap();
            let temp_reg = registry::win::TempRegKey::new("restore-diff-toggle");
            let key1 = temp_reg.child("k1");
            let key2 = temp_reg.child("k2");

            let backed_up = Hives(btree_map! {
                s("HKEY_CURRENT_USER"): Keys(btree_map! {
                    key1.clone(): Entries(btree_map! {
                        s("same"): Entry::Dword(1),
                        s("changed"): Entry::Dword(2),
                        s("missing"): Entry::Sz(s("restore-me")),
                    }),
                    key2.clone(): Entries(btree_map! {
                        s("only"): Entry::Dword(9),
                    }),
                }),
            });
            backed_up.restore("game", &ToggledRegistry::default()).unwrap();

            let scan = ScanInfo {
                game_name: s("game"),
                found_registry_keys: hash_map! {
                    temp_reg.item(Some("k1")): ScannedRegistry::new()
                        .change_as(ScanChange::New)
                        .with_value_new("same")
                        .with_value_new("changed")
                        .with_value_new("missing"),
                    temp_reg.item(Some("k2")): ScannedRegistry::new()
                        .change_as(ScanChange::New)
                        .with_value_new("only"),
                },
                ..Default::default()
            };
            let backup_root = StrictPath::from(tmp.path());
            let mut layout = BackupLayout::new(backup_root.clone()).game_layout("game");
            assert!(
                layout
                    .back_up(
                        &scan,
                        &chrono::Utc::now(),
                        &BackupFormats::default(),
                        Retention::default(),
                        false,
                    )
                    .unwrap()
                    .successful()
            );

            // Mutate live state: delete k2, alter `changed`, remove `missing`.
            temp_reg.delete();
            Hives(btree_map! {
                s("HKEY_CURRENT_USER"): Keys(btree_map! {
                    key1.clone(): Entries(btree_map! {
                        s("same"): Entry::Dword(1),
                        s("changed"): Entry::Dword(999),
                    }),
                }),
            })
            .restore("game", &ToggledRegistry::default())
            .unwrap();

            // Toggle k2 off completely; toggle k1 off except `missing` enabled.
            let toggled = ToggledRegistry::new(btree_map! {
                s("game"): btree_map! {
                    temp_reg.item(Some("k1")): ToggledRegistryEntry::Complex {
                        key: Some(false),
                        values: btree_map! {
                            s("missing"): true,
                        },
                    },
                    temp_reg.item(Some("k2")): ToggledRegistryEntry::Key(false),
                },
            });

            let mut reloaded = BackupLayout::new(backup_root).game_layout("game");
            let restore_scan = reloaded.scan_for_restoration(
                "game",
                &BackupId::Latest,
                &[],
                false,
                &Default::default(),
                &toggled,
                None,
            );
            assert_eq!(
                hash_map! {
                    // Key is NOT marked ignored when at least one value (`missing`) is enabled.
                    temp_reg.item(Some("k1")): ScannedRegistry::new()
                        .change_as(ScanChange::Same)
                        .with_value("same", ScanChange::Same, true)
                        .with_value("changed", ScanChange::Different, true)
                        .with_value("missing", ScanChange::New, false),
                    temp_reg.item(Some("k2")): ScannedRegistry::new()
                        .ignored()
                        .change_as(ScanChange::New)
                        .with_value("only", ScanChange::New, true),
                },
                restore_scan.found_registry_keys,
            );

            let restore_info = reloaded.restore(&restore_scan, &toggled);
            assert!(restore_info.successful());

            // k2 was ignored so it stays absent; k1 got `missing` restored while `changed` kept 999.
            assert_eq!(None, registry::win::try_read_registry_key("HKEY_CURRENT_USER", &key2));
            assert_eq!(
                Some(Entries(btree_map! {
                    s("same"): Entry::Dword(1),
                    s("changed"): Entry::Dword(999),
                    s("missing"): Entry::Sz(s("restore-me")),
                })),
                registry::win::try_read_registry_key("HKEY_CURRENT_USER", &key1),
            );
        }

        #[test]
        #[cfg(target_os = "windows")]
        fn keeps_previous_registry_backup_when_registry_backup_fails() {
            for chosen in [BackupFormat::Simple, BackupFormat::Zip] {
                let tmp = tempfile::tempdir().unwrap();
                let temp_reg = registry::win::TempRegKey::new(&format!("fail-{chosen:?}"));
                let kept_leaf = temp_reg.child("kept");
                let gone_leaf = temp_reg.child("gone");
                let initial = Hives(btree_map! {
                    s("HKEY_CURRENT_USER"): Keys(btree_map! {
                        kept_leaf.clone(): Entries(btree_map! {
                            s("sz"): Entry::Sz(s("good")),
                        }),
                        gone_leaf.clone(): Entries(btree_map! {
                            s("sz"): Entry::Sz(s("present")),
                        }),
                    }),
                });
                initial.restore("game", &ToggledRegistry::default()).unwrap();

                let scan = ScanInfo {
                    game_name: s("game"),
                    found_registry_keys: hash_map! {
                        temp_reg.item(Some("kept")): ScannedRegistry::new()
                            .change_as(ScanChange::New)
                            .with_value_new("sz"),
                        temp_reg.item(Some("gone")): ScannedRegistry::new()
                            .change_as(ScanChange::New)
                            .with_value_new("sz"),
                    },
                    ..Default::default()
                };

                let formats = BackupFormats {
                    chosen,
                    ..Default::default()
                };
                let backup_root = StrictPath::from(tmp.path());
                let mut layout = BackupLayout::new(backup_root.clone()).game_layout("game");
                let first = layout
                    .back_up(&scan, &chrono::Utc::now(), &formats, Retention::default(), false)
                    .unwrap();
                assert!(first.successful());
                let mapping_before = GameLayout::mapping_file(&layout.path).read().unwrap();

                // Delete one live key while keeping the other so the plan includes registry,
                // then execution fails when reading the deleted key.
                winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
                    .delete_subkey_all(&gone_leaf)
                    .unwrap();
                let second_scan = ScanInfo {
                    game_name: s("game"),
                    found_registry_keys: hash_map! {
                        temp_reg.item(Some("kept")): ScannedRegistry::new()
                            .change_as(ScanChange::Same)
                            .with_value("sz", ScanChange::Same, false),
                        temp_reg.item(Some("gone")): ScannedRegistry::new()
                            .change_as(ScanChange::Different)
                            .with_value("sz", ScanChange::Different, false),
                    },
                    ..Default::default()
                };
                let second = layout
                    .back_up(
                        &second_scan,
                        &(chrono::Utc::now() + chrono::Duration::seconds(5)),
                        &formats,
                        Retention::new(1, 0).with_force_new_full(true),
                        false,
                    )
                    .unwrap();

                assert!(second.discarded);
                assert!(second.failed_registry.contains_key(&temp_reg.item(Some("gone"))));
                assert_eq!(mapping_before, GameLayout::mapping_file(&layout.path).read().unwrap());
                assert_eq!(Some(initial), layout.registry_content(&BackupId::Latest));

                // No leftover staging files in the game backup directory.
                let stale: Vec<_> = std::fs::read_dir(layout.path.as_std_path_buf().unwrap())
                    .unwrap()
                    .flatten()
                    .filter(|e| {
                        e.file_name()
                            .to_string_lossy()
                            .starts_with(StrictPath::TEMP_FILE_PREFIX)
                    })
                    .collect();
                assert!(stale.is_empty(), "leftover staging files: {stale:?}");
            }
        }

        #[test]
        #[cfg(target_os = "windows")]
        fn keeps_previous_registry_backup_when_all_registry_keys_fail() {
            for chosen in [BackupFormat::Simple, BackupFormat::Zip] {
                for retention in [Retention::new(1, 0), Retention::new(1, 1)] {
                    let tmp = tempfile::tempdir().unwrap();
                    let save_path = StrictPath::from(tmp.path().join("save.dat"));
                    save_path.write_with_content("v1").unwrap();
                    let temp_reg =
                        registry::win::TempRegKey::new(&format!("fail-all-{chosen:?}-diff{}", retention.differential));
                    let gone_leaf = temp_reg.child("gone");
                    let initial = Hives(btree_map! {
                        s("HKEY_CURRENT_USER"): Keys(btree_map! {
                            gone_leaf.clone(): Entries(btree_map! {
                                s("sz"): Entry::Sz(s("present")),
                            }),
                        }),
                    });
                    initial.restore("game", &ToggledRegistry::default()).unwrap();

                    let scan = ScanInfo {
                        game_name: s("game"),
                        found_files: hash_map! {
                            save_path.clone(): ScannedFile {
                                size: save_path.size(),
                                hash: save_path.sha1(),
                                change: ScanChange::New,
                                ..Default::default()
                            },
                        },
                        found_registry_keys: hash_map! {
                            temp_reg.item(Some("gone")): ScannedRegistry::new()
                                .change_as(ScanChange::New)
                                .with_value_new("sz"),
                        },
                        ..Default::default()
                    };

                    let formats = BackupFormats {
                        chosen,
                        ..Default::default()
                    };
                    let backup_root = StrictPath::from(tmp.path().join("backups"));
                    let mut layout = BackupLayout::new(backup_root).game_layout("game");
                    let first = layout
                        .back_up(&scan, &chrono::Utc::now(), &formats, retention, false)
                        .unwrap();
                    assert!(first.successful());
                    let mapping_before = GameLayout::mapping_file(&layout.path).read().unwrap();

                    // Delete the sole registry key so planning reads zero registry keys.
                    winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
                        .delete_subkey_all(&gone_leaf)
                        .unwrap();
                    save_path.write_with_content("v2").unwrap();
                    let second_scan = ScanInfo {
                        game_name: s("game"),
                        found_files: hash_map! {
                            save_path.clone(): ScannedFile {
                                size: save_path.size(),
                                hash: save_path.sha1(),
                                change: ScanChange::Different,
                                ..Default::default()
                            },
                        },
                        found_registry_keys: hash_map! {
                            temp_reg.item(Some("gone")): ScannedRegistry::new()
                                .change_as(ScanChange::Different)
                                .with_value("sz", ScanChange::Different, false),
                        },
                        ..Default::default()
                    };
                    let second = layout
                        .back_up(
                            &second_scan,
                            &(chrono::Utc::now() + chrono::Duration::seconds(5)),
                            &formats,
                            retention,
                            false,
                        )
                        .unwrap();

                    assert!(second.discarded);
                    assert!(second.failed_registry.contains_key(&temp_reg.item(Some("gone"))));
                    assert_eq!(mapping_before, GameLayout::mapping_file(&layout.path).read().unwrap());
                    assert_eq!(Some(initial), layout.registry_content(&BackupId::Latest));
                }
            }
        }

        #[test]
        #[cfg(target_os = "windows")]
        fn reports_failure_when_first_registry_only_backup_fails_to_read() {
            let tmp = tempfile::tempdir().unwrap();
            let temp_reg = registry::win::TempRegKey::new("fail-first-reg-only");
            let scan = ScanInfo {
                game_name: s("game"),
                found_registry_keys: hash_map! {
                    temp_reg.item(Some("missing")): ScannedRegistry::new()
                        .change_as(ScanChange::New)
                        .with_value_new("sz"),
                },
                ..Default::default()
            };
            let mut layout = BackupLayout::new(StrictPath::from(tmp.path().join("backups"))).game_layout("game");
            let info = layout
                .back_up(
                    &scan,
                    &chrono::Utc::now(),
                    &BackupFormats::default(),
                    Retention::default(),
                    false,
                )
                .unwrap();
            assert!(info.discarded);
            assert!(info.failed_registry.contains_key(&temp_reg.item(Some("missing"))));
            assert!(!GameLayout::mapping_file(&layout.path).exists());
        }

        #[test]
        #[cfg(target_os = "windows")]
        fn can_migrate_legacy_backup_with_registry() {
            let tmp = tempfile::tempdir().unwrap();
            let game_dir = StrictPath::from(tmp.path()).joined("legacy-reg");
            let hives = sample_hives("Software\\Ludusavi\\legacy", "old");
            hives.save(&game_dir.joined(registry::Format::Yaml.filename())).unwrap();

            let mut layout = GameLayout::new(
                game_dir,
                IndividualMapping {
                    name: s("legacy-reg"),
                    drives: btree_map! { s("drive-X"): s("X:") },
                    backups: VecDeque::new(),
                },
            );

            layout.migrate_legacy_backup(false).unwrap();
            assert_eq!(1, layout.mapping.backups.len());
            assert_eq!(SOLO, layout.mapping.backups[0].name);
            assert_eq!(
                IndividualMappingRegistry {
                    hash: hives.sha1(registry::Format::Yaml),
                },
                layout.mapping.backups[0].registry,
            );
        }
    }

    mod file_backups_and_restoration {
        use pretty_assertions::assert_eq;
        use velcro::{btree_map, hash_map};

        use super::*;
        use crate::resource::config::RedirectKind;

        fn write_file(path: &StrictPath, content: &[u8]) {
            path.create_parent_dir().unwrap();
            std::fs::write(path.as_std_path_buf().unwrap(), content).unwrap();
        }

        fn read_bytes(path: &StrictPath) -> Vec<u8> {
            std::fs::read(path.as_std_path_buf().unwrap()).unwrap()
        }

        fn scanned_file(path: &StrictPath, change: ScanChange) -> ScannedFile {
            ScannedFile::with_change(path.size(), path.sha1(), change)
        }

        fn timestamp(rfc3339: &str) -> chrono::DateTime<chrono::Utc> {
            chrono::DateTime::parse_from_rfc3339(rfc3339)
                .unwrap()
                .with_timezone(&chrono::Utc)
        }

        #[test]
        fn rejects_a_lock_after_retention_reuses_a_timestamped_backup_name() {
            let tmp = tempfile::tempdir().unwrap();
            let root = StrictPath::from(tmp.path());
            let file = root.joined("save.dat");
            let load = || BackupLayout::new(root.joined("backups")).game_layout("game");
            let now = timestamp("2024-06-15T12:00:00Z");
            let formats = BackupFormats {
                chosen: BackupFormat::Zip,
                ..Default::default()
            };
            let back_up = |content: &[u8], change| {
                write_file(&file, content);
                let scan = ScanInfo {
                    game_name: s("game"),
                    found_files: hash_map! { file.clone(): scanned_file(&file, change) },
                    ..Default::default()
                };
                assert!(
                    load()
                        .back_up(&scan, &now, &formats, Retention::new(1, 0), false)
                        .unwrap()
                        .successful()
                );
            };

            back_up(b"old", ScanChange::New);
            let mut cached = load();
            let selected = cached.find_by_id_flattened(&BackupId::Latest).unwrap();
            back_up(b"second", ScanChange::Different);
            assert!(!cached.path.joined(selected.name()).exists());
            back_up(b"new", ScanChange::Different);
            let replacement = load().find_by_id_flattened(&BackupId::Latest).unwrap();
            assert_eq!(selected.id(), replacement.id());
            assert_eq!(selected.when(), replacement.when());

            assert_eq!(
                Err(Error::CliInvalidBackupId),
                cached.save_backup_edit(&selected.id(), Some(true), None)
            );
            let mut disk = load();
            assert!(!disk.find_by_id_flattened(&selected.id()).unwrap().locked());
            file.remove().unwrap();
            let scan = disk.scan_for_restoration(
                "game",
                &selected.id(),
                &[],
                false,
                &Default::default(),
                &Default::default(),
                None,
            );
            assert!(disk.restore(&scan, &Default::default()).successful());
            assert_eq!(b"new".to_vec(), read_bytes(&file));
        }

        #[test]
        fn same_second_backups_restore_distinct_versions() {
            let now = timestamp("2024-06-15T12:00:00Z");
            for chosen in [BackupFormat::Simple, BackupFormat::Zip] {
                // Either four full backups, or a full (version 0) followed by four differentials.
                for (first, retention) in [(1, Retention::new(2, 0)), (0, Retention::new(1, 2))] {
                    let tmp = tempfile::tempdir().unwrap();
                    let root = StrictPath::from(tmp.path());
                    let backups = root.joined("backups");
                    let file = root.joined("save.txt");
                    let formats = BackupFormats {
                        chosen,
                        ..Default::default()
                    };
                    let mut names = vec![];

                    for version in first..=4 {
                        let mut layout = BackupLayout::new(backups.clone()).game_layout("game");
                        write_file(&file, &[version]);
                        let change = if version == first {
                            ScanChange::New
                        } else {
                            ScanChange::Different
                        };
                        let scan = ScanInfo {
                            game_name: s("game"),
                            found_files: hash_map! { file.clone(): scanned_file(&file, change) },
                            ..Default::default()
                        };
                        assert!(
                            layout
                                .back_up(&scan, &now, &formats, retention, false)
                                .unwrap()
                                .successful()
                        );

                        let backup = layout.find_by_id_flattened(&BackupId::Latest).unwrap();
                        if version == 1 {
                            layout.set_backup_locked(&backup.id(), true);
                            layout.save().unwrap();
                        }
                        if version > 0 {
                            names.push(backup.name().to_string());
                        }
                    }

                    let mut layout = BackupLayout::new(backups.clone()).game_layout("game");
                    // The first version is locked. Only the second should have been pruned.
                    assert!(!layout.mapping.has_backup(&names[1]));
                    assert!(!layout.path.joined(&names[1]).exists());
                    for (id, version) in [
                        (BackupId::Named(names[0].clone()), 1),
                        (BackupId::Named(names[2].clone()), 3),
                        (BackupId::Named(names[3].clone()), 4),
                        (BackupId::Latest, 4),
                    ] {
                        assert!(layout.validate(id.clone()));
                        file.remove().unwrap();
                        let scan = layout.scan_for_restoration(
                            "game",
                            &id,
                            &[],
                            false,
                            &Default::default(),
                            &Default::default(),
                            None,
                        );
                        assert!(layout.restore(&scan, &Default::default()).successful());
                        assert_eq!(vec![version], read_bytes(&file));
                    }
                }
            }
        }

        #[test]
        fn refuses_to_overwrite_an_unmapped_backup_path() {
            for chosen in [BackupFormat::Simple, BackupFormat::Zip] {
                let tmp = tempfile::tempdir().unwrap();
                let root = StrictPath::from(tmp.path());
                let file = root.joined("save.txt");
                write_file(&file, b"save");
                let mut layout = BackupLayout::new(root.joined("backups")).game_layout("game");
                let formats = BackupFormats {
                    chosen,
                    ..Default::default()
                };
                let retention = Retention::new(2, 0);
                let now = timestamp("2024-06-15T12:00:00Z");
                let scan = ScanInfo {
                    game_name: s("game"),
                    found_files: hash_map! { file.clone(): scanned_file(&file, ScanChange::New) },
                    ..Default::default()
                };
                assert!(
                    layout
                        .back_up(&scan, &now, &formats, retention, false)
                        .unwrap()
                        .successful()
                );
                let mapping = GameLayout::mapping_file(&layout.path);
                let before = read_bytes(&mapping);
                let occupied = match chosen {
                    BackupFormat::Simple => layout.path.joined("backup-20240615T120000Z-2/drive-0/other"),
                    BackupFormat::Zip => layout.path.joined("backup-20240615T120000Z-2.zip"),
                };
                write_file(&occupied, b"unmapped");
                let refused = layout.back_up(&scan, &now, &formats, retention, false).unwrap();
                assert!(refused.discarded);
                assert!(!refused.successful());
                assert_eq!(b"unmapped", read_bytes(&occupied).as_slice());
                assert_eq!(before, read_bytes(&mapping));
            }
        }

        #[test]
        fn same_second_full_preserves_both_locked_differentials() {
            let earlier = timestamp("2024-06-15T12:00:00Z");
            let now = timestamp("2024-06-15T13:00:00Z");
            for chosen in [BackupFormat::Simple, BackupFormat::Zip] {
                let tmp = tempfile::tempdir().unwrap();
                let root = StrictPath::from(tmp.path());
                let saves = root.joined("saves");
                let a = saves.joined("a");
                let b = saves.joined("b");
                let formats = BackupFormats {
                    chosen,
                    ..Default::default()
                };
                let load = || BackupLayout::new(root.joined("backups")).game_layout("game");
                let back_up = |when: &_, retention, change_a, change_b| {
                    let scan = ScanInfo {
                        game_name: s("game"),
                        found_files: hash_map! {
                            a.clone(): scanned_file(&a, change_a),
                            b.clone(): scanned_file(&b, change_b),
                        },
                        ..Default::default()
                    };
                    assert!(
                        load()
                            .back_up(&scan, when, &formats, retention, false)
                            .unwrap()
                            .successful()
                    );
                };
                let lock_differential = |when: &_, retention, bytes: &[u8]| {
                    write_file(&a, bytes);
                    back_up(when, retention, ScanChange::Different, ScanChange::Same);
                    let mut layout = load();
                    let parent = layout.mapping.backups.back().unwrap();
                    let id = BackupId::Named(parent.children[0].name.clone());
                    layout.set_backup_locked(&id, true);
                    layout.save().unwrap();
                    id
                };

                // Each differential stores a and inherits b from a different full.
                let one = Retention::new(1, 1);
                write_file(&a, b"a1");
                write_file(&b, b"b1");
                back_up(&earlier, one, ScanChange::New, ScanChange::New);
                let first = lock_differential(&earlier, one, b"a2");

                let two = Retention::new(2, 1);
                write_file(&a, b"a3");
                write_file(&b, b"b3");
                back_up(
                    &now,
                    two.with_force_new_full(true),
                    ScanChange::Different,
                    ScanChange::Different,
                );
                let second = lock_differential(&now, two, b"a4");

                // Reusing either the in-place directory or the second full's timestamp would corrupt b.
                write_file(&a, b"a5");
                write_file(&b, b"b5");
                back_up(&now, Retention::new(1, 0), ScanChange::Different, ScanChange::Different);

                let mut layout = load();
                assert_eq!(3, layout.mapping.backups.len());
                for (id, expected_a, expected_b) in [
                    (first, b"a2", b"b1"),
                    (second, b"a4", b"b3"),
                    (BackupId::Latest, b"a5", b"b5"),
                ] {
                    assert!(layout.validate(id.clone()), "{chosen:?} {id:?}");
                    saves.remove().unwrap();
                    let scan = layout.scan_for_restoration(
                        "game",
                        &id,
                        &[],
                        false,
                        &Default::default(),
                        &Default::default(),
                        None,
                    );
                    assert!(layout.restore(&scan, &Default::default()).successful());
                    assert_eq!(expected_a.as_slice(), read_bytes(&a), "{chosen:?} {id:?}");
                    assert_eq!(expected_b.as_slice(), read_bytes(&b), "{chosen:?} {id:?}");
                }
            }
        }

        #[test]
        fn can_back_up_and_restore_files_in_simple_and_zip_formats() {
            let fixed_mtime: std::time::SystemTime = timestamp("2024-06-15T12:34:56Z").into();

            for chosen in [BackupFormat::Simple, BackupFormat::Zip] {
                let tmp = tempfile::tempdir().unwrap();
                let root = StrictPath::from(tmp.path());
                let save_dir = root.joined("saves");
                let backup_root = root.joined("backups");

                // Large (>1024 B) payload exercises the buffered zip write loop.
                let deleted_file = save_dir.joined("nested/deleted.bin");
                let deleted_bytes: Vec<u8> = (0..2500).map(|i| (i % 251) as u8).collect();
                let readonly_file = save_dir.joined("readonly.txt");
                let same_file = save_dir.joined("same.txt");
                let ignored_file = save_dir.joined("ignored.txt");

                write_file(&deleted_file, &deleted_bytes);
                write_file(&readonly_file, b"original-readonly");
                write_file(&same_file, b"untouched");
                write_file(&ignored_file, b"original-ignored");
                deleted_file.set_mtime(fixed_mtime).unwrap();

                let scan = ScanInfo {
                    game_name: s("game"),
                    found_files: hash_map! {
                        deleted_file.clone(): scanned_file(&deleted_file, ScanChange::New),
                        readonly_file.clone(): scanned_file(&readonly_file, ScanChange::New),
                        same_file.clone(): scanned_file(&same_file, ScanChange::New),
                        ignored_file.clone(): scanned_file(&ignored_file, ScanChange::New),
                    },
                    ..Default::default()
                };

                let formats = BackupFormats {
                    chosen,
                    ..Default::default()
                };
                let mut layout = BackupLayout::new(backup_root.clone()).game_layout("game");
                let backup_info = layout
                    .back_up(
                        &scan,
                        &timestamp("2024-06-15T12:35:00Z"),
                        &formats,
                        Retention::default(),
                        false,
                    )
                    .unwrap();
                assert!(
                    backup_info.successful(),
                    "backup failed for {chosen:?}: {backup_info:?}"
                );
                assert!(layout.validate(BackupId::Latest));

                // Mutate live state:
                // - delete nested/deleted.bin
                // - overwrite readonly.txt and mark it read-only
                // - keep same.txt unchanged (with a distinct mtime so we verify it is skipped)
                // - modify ignored.txt and toggle it off during restore
                deleted_file.remove().unwrap();
                write_file(&readonly_file, b"mutated-readonly");
                let mut perms = readonly_file.metadata().unwrap().permissions();
                perms.set_readonly(true);
                std::fs::set_permissions(readonly_file.as_std_path_buf().unwrap(), perms).unwrap();
                let same_mtime: std::time::SystemTime = timestamp("2023-01-02T03:04:06Z").into();
                same_file.set_mtime(same_mtime).unwrap();
                write_file(&ignored_file, b"keep-modified-ignored");

                let toggled = ToggledPaths::new(btree_map! {
                    s("game"): btree_map! {
                        ignored_file.clone(): false,
                    },
                });
                let mut reloaded = BackupLayout::new(backup_root).game_layout("game");
                let restore_scan = reloaded.scan_for_restoration(
                    "game",
                    &BackupId::Latest,
                    &[],
                    false,
                    &toggled,
                    &Default::default(),
                    None,
                );
                assert_eq!(4, restore_scan.found_files.len());

                let restore_info = reloaded.restore(&restore_scan, &Default::default());
                assert!(
                    restore_info.successful(),
                    "restore failed for {chosen:?}: {restore_info:?}"
                );

                assert_eq!(deleted_bytes, read_bytes(&deleted_file));
                assert_eq!(
                    chrono::DateTime::<chrono::Utc>::from(fixed_mtime).timestamp(),
                    chrono::DateTime::<chrono::Utc>::from(deleted_file.get_mtime().unwrap()).timestamp(),
                );
                assert_eq!(b"original-readonly", read_bytes(&readonly_file).as_slice());
                assert_eq!(b"untouched", read_bytes(&same_file).as_slice());
                assert_eq!(
                    chrono::DateTime::<chrono::Utc>::from(same_mtime).timestamp(),
                    chrono::DateTime::<chrono::Utc>::from(same_file.get_mtime().unwrap()).timestamp(),
                );
                assert_eq!(b"keep-modified-ignored", read_bytes(&ignored_file).as_slice());
            }
        }

        #[test]
        fn can_restore_redirected_files_in_simple_and_zip_formats() {
            for chosen in [BackupFormat::Simple, BackupFormat::Zip] {
                let tmp = tempfile::tempdir().unwrap();
                let root = StrictPath::from(tmp.path());
                let orig_dir = root.joined("orig");
                let redir_dir = root.joined("redir");
                let backup_root = root.joined("backups");

                let orig_file = orig_dir.joined("save.txt");
                let redir_file = redir_dir.joined("save.txt");
                write_file(&orig_file, b"backed-up");

                let scan = ScanInfo {
                    game_name: s("game"),
                    found_files: hash_map! {
                        orig_file.clone(): scanned_file(&orig_file, ScanChange::New),
                    },
                    ..Default::default()
                };
                let formats = BackupFormats {
                    chosen,
                    ..Default::default()
                };
                let mut layout = BackupLayout::new(backup_root.clone()).game_layout("game");
                assert!(
                    layout
                        .back_up(
                            &scan,
                            &timestamp("2024-06-15T12:00:00Z"),
                            &formats,
                            Retention::default(),
                            false,
                        )
                        .unwrap()
                        .successful()
                );

                write_file(&orig_file, b"live-orig-stays");

                let redirects = vec![RedirectConfig {
                    kind: RedirectKind::Restore,
                    source: orig_dir.clone(),
                    target: redir_dir.clone(),
                }];
                let mut reloaded = BackupLayout::new(backup_root).game_layout("game");
                let restore_scan = reloaded.scan_for_restoration(
                    "game",
                    &BackupId::Latest,
                    &redirects,
                    false,
                    &Default::default(),
                    &Default::default(),
                    None,
                );
                let restore_info = reloaded.restore(&restore_scan, &Default::default());
                assert!(restore_info.successful());

                assert_eq!(b"backed-up", read_bytes(&redir_file).as_slice());
                assert_eq!(b"live-orig-stays", read_bytes(&orig_file).as_slice());
            }
        }

        #[test]
        fn can_back_up_and_restore_all_zip_compressions() {
            for compression in [
                ZipCompression::None,
                ZipCompression::Deflate,
                ZipCompression::Bzip2,
                ZipCompression::Zstd,
            ] {
                let tmp = tempfile::tempdir().unwrap();
                let root = StrictPath::from(tmp.path());
                let save_file = root.joined("saves/data.txt");
                let backup_root = root.joined("backups");
                let payload = b"compressible save data ".repeat(200);
                write_file(&save_file, &payload);

                let scan = ScanInfo {
                    game_name: s("game"),
                    found_files: hash_map! {
                        save_file.clone(): scanned_file(&save_file, ScanChange::New),
                    },
                    ..Default::default()
                };
                let mut formats = BackupFormats {
                    chosen: BackupFormat::Zip,
                    ..Default::default()
                };
                formats.zip.compression = compression;

                let mut layout = BackupLayout::new(backup_root.clone()).game_layout("game");
                let info = layout
                    .back_up(
                        &scan,
                        &timestamp("2024-06-15T12:00:00Z"),
                        &formats,
                        Retention::default(),
                        false,
                    )
                    .unwrap();
                assert!(info.successful(), "zip backup failed for {compression:?}: {info:?}");
                assert!(layout.validate(BackupId::Latest));

                save_file.remove().unwrap();
                let mut reloaded = BackupLayout::new(backup_root).game_layout("game");
                let restore_scan = reloaded.scan_for_restoration(
                    "game",
                    &BackupId::Latest,
                    &[],
                    false,
                    &Default::default(),
                    &Default::default(),
                    None,
                );
                let restore_info = reloaded.restore(&restore_scan, &Default::default());
                assert!(
                    restore_info.successful(),
                    "zip restore failed for {compression:?}: {restore_info:?}"
                );
                assert_eq!(payload, read_bytes(&save_file));
            }
        }

        #[test]
        fn can_back_up_and_restore_differential_backups_revert_and_delete_only() {
            for chosen in [BackupFormat::Simple, BackupFormat::Zip] {
                let tmp = tempfile::tempdir().unwrap();
                let root = StrictPath::from(tmp.path());
                let save_dir = root.joined("saves");
                let backup_root = root.joined("backups");

                let a = save_dir.joined("a.txt");
                let b = save_dir.joined("b.txt");
                let c = save_dir.joined("c.txt");

                let formats = BackupFormats {
                    chosen,
                    ..Default::default()
                };
                let retention = Retention::new(1, 3);
                let mut layout = BackupLayout::new(backup_root.clone()).game_layout("game");

                // Full backup: a=v1, b=b1
                write_file(&a, b"v1");
                write_file(&b, b"b1");
                let scan_full = ScanInfo {
                    game_name: s("game"),
                    found_files: hash_map! {
                        a.clone(): scanned_file(&a, ScanChange::New),
                        b.clone(): scanned_file(&b, ScanChange::New),
                    },
                    ..Default::default()
                };
                assert!(
                    layout
                        .back_up(
                            &scan_full,
                            &timestamp("2024-06-15T12:00:00Z"),
                            &formats,
                            retention,
                            false,
                        )
                        .unwrap()
                        .successful()
                );

                // Diff 1: a=v2, b=b1 (same), c=c1 (new)
                write_file(&a, b"v2");
                write_file(&c, b"c1");
                let scan_diff1 = ScanInfo {
                    game_name: s("game"),
                    found_files: hash_map! {
                        a.clone(): scanned_file(&a, ScanChange::Different),
                        b.clone(): scanned_file(&b, ScanChange::Same),
                        c.clone(): scanned_file(&c, ScanChange::New),
                    },
                    ..Default::default()
                };
                assert!(
                    layout
                        .back_up(
                            &scan_diff1,
                            &timestamp("2024-06-15T12:01:00Z"),
                            &formats,
                            retention,
                            false,
                        )
                        .unwrap()
                        .successful()
                );

                // Diff 2: a reverted to v1 (matches full -> inherited, not duplicated),
                // b deleted (marked None), c unchanged (still stored in diff2).
                write_file(&a, b"v1");
                b.remove().unwrap();
                let scan_diff2 = ScanInfo {
                    game_name: s("game"),
                    found_files: hash_map! {
                        a.clone(): scanned_file(&a, ScanChange::Different),
                        b.clone(): ScannedFile::with_change(2, "old-b", ScanChange::Removed),
                        c.clone(): scanned_file(&c, ScanChange::Same),
                    },
                    ..Default::default()
                };
                assert!(
                    layout
                        .back_up(
                            &scan_diff2,
                            &timestamp("2024-06-15T12:02:00Z"),
                            &formats,
                            retention,
                            false,
                        )
                        .unwrap()
                        .successful()
                );

                // Diff 3 (delete-only): c deleted, a=v1 (inherited from full).
                // Should only update mapping without creating a folder/zip on disk.
                c.remove().unwrap();
                let scan_diff3 = ScanInfo {
                    game_name: s("game"),
                    found_files: hash_map! {
                        a.clone(): scanned_file(&a, ScanChange::Same),
                        c.clone(): ScannedFile::with_change(2, "old-c", ScanChange::Removed),
                    },
                    ..Default::default()
                };
                assert!(
                    layout
                        .back_up(
                            &scan_diff3,
                            &timestamp("2024-06-15T12:03:00Z"),
                            &formats,
                            retention,
                            false,
                        )
                        .unwrap()
                        .successful()
                );

                let full = &layout.mapping.backups[0];
                assert_eq!(3, full.children.len());
                let diff1_name = full.children[0].name.clone();
                let diff2 = &full.children[1];
                let diff2_name = diff2.name.clone();
                let diff3 = &full.children[2];
                let diff3_name = diff3.name.clone();

                // Diff 2 dropped `a` because it reverted to the full backup's hash.
                assert!(!diff2.files.contains_key(&a.render()));
                assert_eq!(Some(&None), diff2.files.get(&b.render()));
                assert!(diff2.files.get(&c.render()).and_then(|x| x.as_ref()).is_some());

                // Diff 3 only inherits/overrides, so no container was written on disk.
                assert!(Backup::Differential(diff3.clone()).only_inherits_and_overrides());
                assert!(!layout.path.joined(&diff3_name).exists());

                let mut reloaded = BackupLayout::new(backup_root).game_layout("game");
                assert!(reloaded.validate(BackupId::Named(diff1_name.clone())));
                assert!(reloaded.validate(BackupId::Named(diff2_name.clone())));
                assert!(reloaded.validate(BackupId::Named(diff3_name.clone())));

                // Restore Diff 1 (spans full + diff1 containers): a=v2, b=b1, c=c1.
                save_dir.remove().unwrap();
                let restore1 = reloaded.scan_for_restoration(
                    "game",
                    &BackupId::Named(diff1_name),
                    &[],
                    false,
                    &Default::default(),
                    &Default::default(),
                    None,
                );
                assert!(reloaded.restore(&restore1, &Default::default()).successful());
                assert_eq!(b"v2", read_bytes(&a).as_slice());
                assert_eq!(b"b1", read_bytes(&b).as_slice());
                assert_eq!(b"c1", read_bytes(&c).as_slice());

                // Restore Diff 2: a=v1 (from full), c=c1 (from diff2), b absent.
                save_dir.remove().unwrap();
                let restore2 = reloaded.scan_for_restoration(
                    "game",
                    &BackupId::Named(diff2_name),
                    &[],
                    false,
                    &Default::default(),
                    &Default::default(),
                    None,
                );
                assert!(reloaded.restore(&restore2, &Default::default()).successful());
                assert_eq!(b"v1", read_bytes(&a).as_slice());
                assert!(!b.exists());
                assert_eq!(b"c1", read_bytes(&c).as_slice());

                // Revert completely back to Full (a=v1, b=b1, c absent):
                // Diff 4 has empty files & registry=None, but must still be recorded
                // so Latest overrides Diff 3 and restores Full's exact state.
                write_file(&b, b"b1");
                c.remove().unwrap();
                let scan_revert_all = ScanInfo {
                    game_name: s("game"),
                    found_files: hash_map! {
                        a.clone(): scanned_file(&a, ScanChange::Same),
                        b.clone(): scanned_file(&b, ScanChange::New),
                    },
                    ..Default::default()
                };
                assert!(
                    reloaded
                        .back_up(
                            &scan_revert_all,
                            &timestamp("2024-06-15T12:04:00Z"),
                            &formats,
                            Retention::new(1, 4),
                            false,
                        )
                        .unwrap()
                        .successful()
                );
                let full_after = &reloaded.mapping.backups[0];
                assert_eq!(4, full_after.children.len());
                let diff4 = &full_after.children[3];
                assert!(diff4.files.is_empty());
                assert!(diff4.registry.is_none());
                assert!(!reloaded.path.joined(&diff4.name).exists());
                assert!(reloaded.validate(BackupId::Latest));

                save_dir.remove().unwrap();
                let restore_latest = reloaded.scan_for_restoration(
                    "game",
                    &BackupId::Latest,
                    &[],
                    false,
                    &Default::default(),
                    &Default::default(),
                    None,
                );
                assert!(reloaded.restore(&restore_latest, &Default::default()).successful());
                assert_eq!(b"v1", read_bytes(&a).as_slice());
                assert_eq!(b"b1", read_bytes(&b).as_slice());
                assert!(!c.exists());

                // Restore Diff 3: only a=v1 (from full).
                save_dir.remove().unwrap();
                let restore3 = reloaded.scan_for_restoration(
                    "game",
                    &BackupId::Named(diff3_name),
                    &[],
                    false,
                    &Default::default(),
                    &Default::default(),
                    None,
                );
                assert!(reloaded.restore(&restore3, &Default::default()).successful());
                assert_eq!(b"v1", read_bytes(&a).as_slice());
                assert!(!b.exists());
                assert!(!c.exists());
            }
        }

        fn two_file_zip(root: &StrictPath) -> (GameLayout, StrictPath, StrictPath) {
            let mut layout = BackupLayout::new(root.joined("backups")).game_layout("game");
            let a = root.joined("a.sav");
            let b = root.joined("b.sav");
            write_file(&a, b"alpha payload");
            write_file(&b, b"bravo payload");
            let scan = ScanInfo {
                game_name: s("game"),
                found_files: hash_map! {
                    a.clone(): scanned_file(&a, ScanChange::New),
                    b.clone(): scanned_file(&b, ScanChange::New),
                },
                ..Default::default()
            };
            let mut formats = BackupFormats {
                chosen: BackupFormat::Zip,
                ..Default::default()
            };
            formats.zip.compression = ZipCompression::None;
            assert!(
                layout
                    .back_up(
                        &scan,
                        &timestamp("2024-06-15T12:00:00Z"),
                        &formats,
                        Retention::new(1, 0),
                        false
                    )
                    .unwrap()
                    .successful()
            );
            (layout, a, b)
        }

        #[test]
        fn invalid_zip_aborts_restore_before_touching_any_file() {
            let tmp = tempfile::tempdir().unwrap();
            let (mut layout, a, b) = two_file_zip(&StrictPath::from(tmp.path()));
            let archive = layout.path.joined(&layout.mapping.backups[0].name);
            let mut bytes = read_bytes(&archive);
            let at = bytes.windows(13).position(|w| w == b"bravo payload").unwrap();
            bytes[at] ^= 1;

            write_file(&a, b"live save");
            b.remove().unwrap();
            let scan = layout.scan_for_restoration(
                "game",
                &BackupId::Latest,
                &[],
                false,
                &Default::default(),
                &Default::default(),
                None,
            );
            for damage in ["checksum", "missing member", "truncated", "missing archive"] {
                match damage {
                    "checksum" => write_file(&archive, &bytes),
                    "missing member" => {
                        let mut zip = zip::ZipWriter::new(archive.create().unwrap());
                        zip.start_file(
                            layout.mapping.game_file_for_zip_immutable(&a).unwrap(),
                            zip::write::FileOptions::<()>::default(),
                        )
                        .unwrap();
                        zip.write_all(b"alpha payload").unwrap();
                        zip.finish().unwrap();
                    }
                    "truncated" => write_file(&archive, &bytes[..bytes.len() - 22]),
                    _ => archive.remove().unwrap(),
                }
                assert!(!layout.validate(BackupId::Latest), "{damage}");
                let info = layout.restore(&scan, &Default::default());
                assert!(!info.successful(), "{damage}");
                assert_eq!(2, info.failed_files.len());
                assert_eq!(b"live save", read_bytes(&a).as_slice());
                assert!(!b.exists());
            }
        }

        #[test]
        fn differential_restore_validates_its_inherited_files_before_writing() {
            let tmp = tempfile::tempdir().unwrap();
            let root = StrictPath::from(tmp.path());
            let mut layout = BackupLayout::new(root.joined("backups")).game_layout("game");
            let inherited = root.joined("inherited.sav");
            let changed = root.joined("changed.sav");
            let parent_copy = layout.mapping.game_file(&layout.path, &inherited, "full").unwrap();
            let child_copy = layout.mapping.game_file(&layout.path, &changed, "diff").unwrap();
            write_file(&parent_copy, b"old-a");
            write_file(&child_copy, b"old-b");
            layout.mapping.backups.push_back(FullBackup {
                name: s("full"),
                files: btree_map! {
                    inherited.render(): IndividualMappingFile { hash: parent_copy.sha1(), size: 5 },
                    // The child supersedes this missing parent file.
                    changed.render(): IndividualMappingFile::default(),
                },
                children: VecDeque::from([DifferentialBackup {
                    name: s("diff"),
                    // Legacy mapping without a size or hash.
                    files: btree_map! { changed.render(): Some(IndividualMappingFile::default()) },
                    ..Default::default()
                }]),
                ..Default::default()
            });

            write_file(&changed, b"live-b");
            write_file(&inherited, b"live-a");
            let scan = layout.scan_for_restoration(
                "game",
                &BackupId::Named(s("diff")),
                &[],
                false,
                &Default::default(),
                &Default::default(),
                None,
            );
            parent_copy.remove().unwrap();
            assert!(!layout.restore(&scan, &Default::default()).successful());
            assert_eq!(b"live-a", read_bytes(&inherited).as_slice());
            assert_eq!(b"live-b", read_bytes(&changed).as_slice());

            write_file(&parent_copy, b"old-a");
            assert!(layout.restore(&scan, &Default::default()).successful());
            assert_eq!(b"old-a", read_bytes(&inherited).as_slice());
            assert_eq!(b"old-b", read_bytes(&changed).as_slice());
        }

        fn scan_latest(layout: &mut GameLayout, toggled_paths: &ToggledPaths) -> ScanInfo {
            layout.scan_for_restoration(
                "game",
                &BackupId::Latest,
                &[],
                false,
                toggled_paths,
                &Default::default(),
                None,
            )
        }

        #[test]
        fn can_restore_a_file_that_changed_between_its_scan_and_backup() {
            for chosen in [BackupFormat::Simple, BackupFormat::Zip] {
                let tmp = tempfile::tempdir().unwrap();
                let root = StrictPath::from(tmp.path());
                let mut layout = BackupLayout::new(root.joined("backups")).game_layout("game");
                let save = root.joined("save.dat");
                write_file(&save, b"scanned");
                let scan = ScanInfo {
                    game_name: s("game"),
                    found_files: hash_map! { save.clone(): scanned_file(&save, ScanChange::New) },
                    ..Default::default()
                };
                // The mapping records the scanned hash and size, not those of the copied bytes.
                write_file(&save, b"copied later");
                let formats = BackupFormats {
                    chosen,
                    ..Default::default()
                };
                let when = timestamp("2024-06-15T12:00:00Z");
                let info = layout.back_up(&scan, &when, &formats, Retention::new(1, 0), false);
                assert!(info.unwrap().successful());

                write_file(&save, b"live");
                let scan = scan_latest(&mut layout, &Default::default());
                assert!(layout.restore(&scan, &Default::default()).successful(), "{chosen:?}");
                assert_eq!(b"copied later", read_bytes(&save).as_slice());
            }
        }

        #[test]
        fn restore_only_checks_files_that_it_would_write() {
            let tmp = tempfile::tempdir().unwrap();
            let (mut layout, a, b) = two_file_zip(&StrictPath::from(tmp.path()));
            let archive = layout.path.joined(&layout.mapping.backups[0].name);
            let mut bytes = read_bytes(&archive);
            let at = bytes.windows(13).position(|w| w == b"bravo payload").unwrap();
            bytes[at] ^= 1;
            write_file(&archive, &bytes);

            // The damaged file already matches.
            write_file(&a, b"live a");
            let scan = scan_latest(&mut layout, &Default::default());
            assert!(layout.restore(&scan, &Default::default()).successful());
            assert_eq!(b"alpha payload", read_bytes(&a).as_slice());

            // The damaged file differs, but the user excluded it.
            write_file(&a, b"live a");
            write_file(&b, b"live b");
            let toggled = ToggledPaths::new(btree_map! { s("game"): btree_map! { b.clone(): false } });
            let scan = scan_latest(&mut layout, &toggled);
            assert!(layout.restore(&scan, &Default::default()).successful());
            assert_eq!(b"alpha payload", read_bytes(&a).as_slice());
            assert_eq!(b"live b", read_bytes(&b).as_slice());

            let scan = scan_latest(&mut layout, &Default::default());
            assert!(!layout.restore(&scan, &Default::default()).successful());
            assert_eq!(b"live b", read_bytes(&b).as_slice());
        }

        #[test]
        fn verify_final_contents_after_restoring_to_hard_links() {
            let tmp = tempfile::tempdir().unwrap();
            let (mut layout, a, b) = two_file_zip(&StrictPath::from(tmp.path()));
            write_file(&a, b"live save");
            b.remove().unwrap();
            std::fs::hard_link(a.as_std_path_buf().unwrap(), b.as_std_path_buf().unwrap()).unwrap();
            let scan = layout.scan_for_restoration(
                "game",
                &BackupId::Latest,
                &[],
                false,
                &Default::default(),
                &Default::default(),
                None,
            );
            let info = layout.restore(&scan, &Default::default());
            assert_eq!(1, info.failed_files.len());
            let (key, error) = info.failed_files.iter().next().unwrap();
            assert!(error.message().contains("checksum mismatch"));
            assert_ne!(scan.found_files[key].hash, a.sha1());
            assert_eq!(read_bytes(&a), read_bytes(&b));
        }

        #[test]
        fn validating_a_differential_checks_all_parent_files_while_restore_only_checks_used_ones() {
            let tmp = tempfile::tempdir().unwrap();
            let (mut layout, a, b) = two_file_zip(&StrictPath::from(tmp.path()));
            let archive = layout.path.joined(&layout.mapping.backups[0].name);
            let original = read_bytes(&archive);
            let child_copy = layout.mapping.game_file(&layout.path, &a, "diff").unwrap();
            write_file(&child_copy, b"newer");
            let full = layout.mapping.backups.back_mut().unwrap();
            full.children.push_back(DifferentialBackup {
                name: s("diff"),
                files: btree_map! {
                    a.render(): Some(IndividualMappingFile { hash: child_copy.sha1(), size: 5 }),
                },
                ..Default::default()
            });
            let full = BackupId::Named(full.name.clone());

            for (payload, restore_succeeds) in [(b"alpha payload", true), (b"bravo payload", false)] {
                let mut bytes = original.clone();
                let at = bytes.windows(13).position(|w| w == payload).unwrap();
                bytes[at] ^= 1;
                write_file(&archive, &bytes);
                // Validation checks the full archive because the whole game folder is synced to the cloud.
                assert!(!layout.validate(full.clone()));
                assert!(!layout.validate(BackupId::Latest));

                // Restoring the differential only needs the parent files that it inherits.
                write_file(&a, b"live a");
                write_file(&b, b"live b");
                let scan = scan_latest(&mut layout, &Default::default());
                assert_eq!(
                    restore_succeeds,
                    layout.restore(&scan, &Default::default()).successful()
                );
            }

            // A missing replaced parent file also fails validation.
            let mut zip = zip::ZipWriter::new(archive.create().unwrap());
            let options = zip::write::FileOptions::<()>::default();
            zip.start_file(layout.mapping.game_file_for_zip_immutable(&b).unwrap(), options)
                .unwrap();
            zip.write_all(b"bravo payload").unwrap();
            zip.finish().unwrap();
            assert!(!layout.validate(BackupId::Latest));
        }

        #[test]
        fn unreadable_registry_backup_only_blocks_a_restore_that_would_use_it() {
            let tmp = tempfile::tempdir().unwrap();
            let root = StrictPath::from(tmp.path());
            let mut layout = BackupLayout::new(root.joined("backups")).game_layout("game");
            let save = root.joined("save.dat");
            let stored = layout.mapping.game_file(&layout.path, &save, "full").unwrap();
            write_file(&stored, b"backup");
            let registry = layout.path.joined("full").joined("registry.yaml");
            layout.mapping.backups.push_back(FullBackup {
                name: s("full"),
                files: btree_map! {
                    save.render(): IndividualMappingFile { hash: stored.sha1(), size: 6 },
                },
                registry: IndividualMappingRegistry {
                    hash: Some(s("expected")),
                },
                ..Default::default()
            });

            for malformed in [true, false] {
                if malformed {
                    write_file(&registry, b"- not a registry");
                } else {
                    registry.remove().unwrap();
                }
                write_file(&save, b"live");
                let scan = scan_latest(&mut layout, &Default::default());
                let info = layout.restore(&scan, &Default::default());
                if cfg!(target_os = "windows") {
                    assert!(info.discarded);
                    assert_eq!(b"live", read_bytes(&save).as_slice());
                } else {
                    assert!(info.successful());
                    assert_eq!(b"backup", read_bytes(&save).as_slice());
                }
            }
        }

        #[test]
        fn back_up_edge_cases_constructive_force_full_pruning_and_target_failure() {
            let tmp = tempfile::tempdir().unwrap();
            let root = StrictPath::from(tmp.path());
            let save_dir = root.joined("saves");
            let keep_file = save_dir.joined("keep.txt");
            let obsolete_file = save_dir.joined("obsolete/old.txt");
            write_file(&keep_file, b"keep-v1");
            write_file(&obsolete_file, b"old-v1");

            // 1. only_constructive skips scans that only have Same/Removed items.
            let backup_root = root.joined("backups");
            let mut layout = BackupLayout::new(backup_root.clone()).game_layout("game");
            let removed_only_scan = ScanInfo {
                game_name: s("game"),
                found_files: hash_map! {
                    keep_file.clone(): scanned_file(&keep_file, ScanChange::Same),
                    obsolete_file.clone(): ScannedFile::with_change(6, "old", ScanChange::Removed),
                },
                ..Default::default()
            };
            assert!(
                layout
                    .back_up(
                        &removed_only_scan,
                        &timestamp("2024-06-15T12:00:00Z"),
                        &BackupFormats::default(),
                        Retention::default(),
                        true,
                    )
                    .is_none()
            );
            assert!(!layout.has_backups());

            // 2. Solo `.` simple backup: second backup keeps unchanged file via same_content
            //    and prunes removed file + its empty parent directory.
            let scan1 = ScanInfo {
                game_name: s("game"),
                found_files: hash_map! {
                    keep_file.clone(): scanned_file(&keep_file, ScanChange::New),
                    obsolete_file.clone(): scanned_file(&obsolete_file, ScanChange::New),
                },
                ..Default::default()
            };
            assert!(
                layout
                    .back_up(
                        &scan1,
                        &timestamp("2024-06-15T12:01:00Z"),
                        &BackupFormats::default(),
                        Retention::default(),
                        false,
                    )
                    .unwrap()
                    .successful()
            );
            let stored_keep = layout.mapping.game_file(&layout.path, &keep_file, SOLO).unwrap();
            let stored_obsolete = layout.mapping.game_file(&layout.path, &obsolete_file, SOLO).unwrap();
            assert!(stored_keep.is_file());
            assert!(stored_obsolete.is_file());

            // Set distinct mtime on stored_keep to verify same_content skips recopying it.
            let marker_mtime: std::time::SystemTime = timestamp("2022-02-02T02:02:02Z").into();
            stored_keep.set_mtime(marker_mtime).unwrap();

            obsolete_file.remove().unwrap();
            let scan2 = ScanInfo {
                game_name: s("game"),
                found_files: hash_map! {
                    keep_file.clone(): scanned_file(&keep_file, ScanChange::Same),
                    obsolete_file.clone(): ScannedFile::with_change(6, "old", ScanChange::Removed),
                },
                ..Default::default()
            };
            assert!(
                layout
                    .back_up(
                        &scan2,
                        &timestamp("2024-06-15T12:02:00Z"),
                        &BackupFormats::default(),
                        Retention::default(),
                        false,
                    )
                    .unwrap()
                    .successful()
            );
            assert!(stored_keep.is_file());
            assert_eq!(
                chrono::DateTime::<chrono::Utc>::from(marker_mtime).timestamp(),
                chrono::DateTime::<chrono::Utc>::from(stored_keep.get_mtime().unwrap()).timestamp(),
            );
            assert!(!stored_obsolete.exists());
            assert!(!stored_obsolete.parent().unwrap().exists());

            // 3. force_new_full creates a new full backup even when all files are Same,
            //    and prune_irrelevant_parents removes evicted archives and stale temp files.
            let zip_backup_root = root.joined("zip-backups");
            let mut zip_layout = BackupLayout::new(zip_backup_root).game_layout("game");
            let zip_formats = BackupFormats {
                chosen: BackupFormat::Zip,
                ..Default::default()
            };
            let initial_scan = ScanInfo {
                game_name: s("game"),
                found_files: hash_map! {
                    keep_file.clone(): scanned_file(&keep_file, ScanChange::New),
                },
                ..Default::default()
            };
            assert!(
                zip_layout
                    .back_up(
                        &initial_scan,
                        &timestamp("2024-06-15T12:00:00Z"),
                        &zip_formats,
                        Retention::new(1, 0),
                        false,
                    )
                    .unwrap()
                    .successful()
            );
            let first_archive = zip_layout.path.joined(&zip_layout.mapping.backups[0].name);
            assert!(first_archive.is_file());

            // Drop a stale staging file in the backup directory to ensure it gets pruned too.
            let stale_temp = zip_layout.path.joined(format!("{}stale", StrictPath::TEMP_FILE_PREFIX));
            write_file(&stale_temp, b"stale");
            assert!(stale_temp.is_file());

            let unchanged_scan = ScanInfo {
                game_name: s("game"),
                found_files: hash_map! {
                    keep_file.clone(): scanned_file(&keep_file, ScanChange::Same),
                },
                ..Default::default()
            };
            let forced_info = zip_layout
                .back_up(
                    &unchanged_scan,
                    &timestamp("2024-06-15T12:05:00Z"),
                    &zip_formats,
                    Retention::new(1, 0).with_force_new_full(true),
                    false,
                )
                .unwrap();
            assert!(forced_info.successful());
            assert_eq!(1, zip_layout.mapping.backups.len());
            let second_archive = zip_layout.path.joined(&zip_layout.mapping.backups[0].name);
            assert_ne!(first_archive, second_archive);
            assert!(!first_archive.exists());
            assert!(second_archive.is_file());
            assert!(!stale_temp.exists());

            // 4. prepare_backup_target failure when game backup path is an existing file.
            let blocker = root.joined("blocked-target");
            write_file(&blocker, b"not a directory");
            let mut blocked_layout = GameLayout::new(blocker.clone(), IndividualMapping::new(s("game")));
            let failed = blocked_layout
                .back_up(
                    &initial_scan,
                    &timestamp("2024-06-15T12:06:00Z"),
                    &BackupFormats::default(),
                    Retention::default(),
                    false,
                )
                .unwrap();
            assert!(failed.discarded);
            assert!(!failed.successful());
            assert!(matches!(
                failed.failed_files.get(&keep_file),
                Some(BackupError::App(Error::CannotPrepareBackupTarget { path })) if path == &blocker
            ));
        }

        #[test]
        fn new_full_backup_keeps_parent_of_locked_differential() {
            let steady = Retention::new(1, 1);
            let now = timestamp("2024-06-15T12:00:00Z");
            for chosen in [BackupFormat::Simple, BackupFormat::Zip] {
                // Lowering the differential limit and repairing a backup both start a new full.
                for trigger in [Retention::new(1, 0), steady.with_force_new_full(true)] {
                    let tmp = tempfile::tempdir().unwrap();
                    let root = StrictPath::from(tmp.path());
                    let save_dir = root.joined("saves");
                    let a = save_dir.joined("a.txt");
                    let b = save_dir.joined("b.txt");
                    let c = save_dir.joined("c.txt");
                    let formats = BackupFormats {
                        chosen,
                        ..Default::default()
                    };
                    let context = format!("{chosen:?} {trigger:?}");
                    let load = || BackupLayout::new(root.joined("backups")).game_layout("game");
                    let back_up = |retention, changes: &[(&StrictPath, ScanChange)]| {
                        let scan = ScanInfo {
                            game_name: s("game"),
                            found_files: changes
                                .iter()
                                .map(|(path, change)| {
                                    let file = if *change == ScanChange::Removed {
                                        ScannedFile::with_change(2, "old", ScanChange::Removed)
                                    } else {
                                        scanned_file(path, *change)
                                    };
                                    ((*path).clone(), file)
                                })
                                .collect(),
                            ..Default::default()
                        };
                        let info = load().back_up(&scan, &now, &formats, retention, false);
                        assert!(info.unwrap().successful(), "{context}");
                    };
                    let restore = |id: &BackupId| {
                        save_dir.remove().unwrap();
                        let mut layout = load();
                        assert!(layout.validate(id.clone()), "{context} {id:?}");
                        let scan = layout.scan_for_restoration(
                            "game",
                            id,
                            &[],
                            false,
                            &Default::default(),
                            &Default::default(),
                            None,
                        );
                        assert!(
                            layout.restore(&scan, &Default::default()).successful(),
                            "{context} {id:?}"
                        );
                        [&a, &b, &c].map(|file| file.is_file().then(|| read_bytes(file)))
                    };

                    // The differential stores a2 and inherits b1 and c1 from its parent.
                    write_file(&a, b"a1");
                    write_file(&b, b"b1");
                    write_file(&c, b"c1");
                    back_up(
                        steady,
                        &[(&a, ScanChange::New), (&b, ScanChange::New), (&c, ScanChange::New)],
                    );
                    write_file(&a, b"a2");
                    back_up(
                        steady,
                        &[
                            (&a, ScanChange::Different),
                            (&b, ScanChange::Same),
                            (&c, ScanChange::Same),
                        ],
                    );
                    let mut layout = load();
                    let parent = layout.mapping.backups[0].name.clone();
                    let child = layout.mapping.backups[0].children[0].name.clone();
                    let locked = BackupId::Named(child.clone());
                    layout.set_backup_locked(&locked, true);
                    layout.save().unwrap();

                    // A new full changes b and removes c. Both must still restore from the old full.
                    write_file(&a, b"a3");
                    write_file(&b, b"b3");
                    c.remove().unwrap();
                    let changes = [
                        (&a, ScanChange::Different),
                        (&b, ScanChange::Different),
                        (&c, ScanChange::Removed),
                    ];
                    back_up(trigger, &changes);
                    let historical = [Some(b"a2".to_vec()), Some(b"b1".to_vec()), Some(b"c1".to_vec())];
                    assert_eq!(historical, restore(&locked), "{context}");
                    assert_eq!(
                        [Some(b"a3".to_vec()), Some(b"b3".to_vec()), None],
                        restore(&BackupId::Latest),
                        "{context}"
                    );

                    // Only the unlocked full should be pruned at the next rollover.
                    let evicted = load().mapping.backups[1].name.clone();
                    write_file(&a, b"a4");
                    write_file(&b, b"b4");
                    back_up(trigger, &changes[..2]);
                    let mut layout = load();
                    assert_eq!(2, layout.mapping.backups.len(), "{context}");
                    assert_eq!(parent, layout.mapping.backups[0].name, "{context}");
                    assert!(!layout.path.joined(&evicted).exists(), "{context}");
                    assert_eq!(historical, restore(&locked), "{context}");

                    // Unlocking allows the old chain to be pruned and in-place backups to resume.
                    let previous_full = layout.mapping.backups[1].name.clone();
                    layout.set_backup_locked(&locked, false);
                    layout.save().unwrap();
                    write_file(&a, b"a5");
                    write_file(&b, b"b5");
                    c.remove().unwrap();
                    back_up(trigger, &changes);
                    let layout = load();
                    assert_eq!(1, layout.mapping.backups.len(), "{context}");
                    assert!(!layout.mapping.has_backup(&child), "{context}");
                    assert!(!layout.path.joined(&child).exists(), "{context}");
                    assert!(!layout.mapping.has_backup(&previous_full), "{context}");
                    assert!(!layout.path.joined(&previous_full).exists(), "{context}");
                    if chosen == BackupFormat::Simple {
                        assert_eq!(SOLO, layout.mapping.backups[0].name, "{context}");
                    }
                    assert_eq!(
                        [Some(b"a5".to_vec()), Some(b"b5".to_vec()), None],
                        restore(&BackupId::Latest),
                        "{context}"
                    );
                }
            }
        }
    }

    mod backup_metadata_and_layout {
        use pretty_assertions::assert_eq;
        use velcro::btree_map;

        use super::*;

        fn write_file(path: &StrictPath, content: &[u8]) {
            path.create_parent_dir().unwrap();
            std::fs::write(path.as_std_path_buf().unwrap(), content).unwrap();
        }

        #[test]
        fn backup_id_verification_validation_and_metadata_editing() {
            let tmp = tempfile::tempdir().unwrap();
            let base = StrictPath::from(tmp.path());

            // Empty layout:
            let empty = GameLayout::new(base.joined("empty"), IndividualMapping::new(s("game")));
            assert_eq!(BackupId::Latest, empty.verify_id(&BackupId::Latest));
            assert_eq!(BackupId::Latest, empty.verify_id(&BackupId::Named(s("missing"))));
            assert_eq!(Err(Error::NoSaveDataFound), empty.validate_id(&BackupId::Latest));
            assert_eq!(
                Err(Error::CliInvalidBackupId),
                empty.validate_id(&BackupId::Named(s("missing"))),
            );

            // Layout with one full backup (no diffs yet):
            let mut layout = GameLayout::new(
                base.joined("game"),
                IndividualMapping {
                    name: s("game"),
                    backups: VecDeque::from([FullBackup {
                        name: s("backup-full-1"),
                        ..Default::default()
                    }]),
                    ..Default::default()
                },
            );
            assert_eq!(Ok(()), layout.validate_id(&BackupId::Latest));
            assert_eq!(Ok(()), layout.validate_id(&BackupId::Named(s("backup-full-1"))));
            assert_eq!(
                Err(Error::CliInvalidBackupId),
                layout.validate_id(&BackupId::Named(s("unknown"))),
            );

            // Editing Latest when there are no diffs modifies the full backup.
            layout.set_backup_comment(&BackupId::Latest, "full note");
            layout.set_backup_locked(&BackupId::Latest, true);
            assert_eq!(Some(s("full note")), layout.mapping.backups[0].comment);
            assert!(layout.mapping.backups[0].locked);

            // Empty comment clears to None.
            layout.set_backup_comment(&BackupId::Latest, "");
            assert_eq!(None, layout.mapping.backups[0].comment);

            // Add a differential child: Latest now targets the diff, Named targets either.
            layout.mapping.backups[0].children.push_back(DifferentialBackup {
                name: s("backup-diff-1"),
                ..Default::default()
            });
            assert_eq!(
                BackupId::Named(s("backup-full-1")),
                layout.verify_id(&BackupId::Named(s("backup-full-1"))),
            );
            assert_eq!(
                BackupId::Named(s("backup-diff-1")),
                layout.verify_id(&BackupId::Named(s("backup-diff-1"))),
            );
            assert_eq!(BackupId::Latest, layout.verify_id(&BackupId::Named(s("unknown"))));
            assert_eq!(Ok(()), layout.validate_id(&BackupId::Named(s("backup-diff-1"))));

            layout.set_backup_comment(&BackupId::Latest, "diff note");
            layout.set_backup_locked(&BackupId::Latest, true);
            assert_eq!(Some(s("diff note")), layout.mapping.backups[0].children[0].comment);
            assert!(layout.mapping.backups[0].children[0].locked);
            assert_eq!(None, layout.mapping.backups[0].comment);

            layout.set_backup_comment(&BackupId::Named(s("backup-full-1")), "named full");
            layout.set_backup_locked(&BackupId::Named(s("backup-full-1")), false);
            assert_eq!(Some(s("named full")), layout.mapping.backups[0].comment);
            assert!(!layout.mapping.backups[0].locked);

            layout.set_backup_comment(&BackupId::Named(s("backup-diff-1")), "");
            layout.set_backup_locked(&BackupId::Named(s("backup-diff-1")), false);
            assert_eq!(None, layout.mapping.backups[0].children[0].comment);
            assert!(!layout.mapping.backups[0].children[0].locked);
        }

        #[test]
        fn validate_checks_zip_archives_and_omitted_differential_files() {
            let tmp = tempfile::tempdir().unwrap();
            let game_dir = StrictPath::from(tmp.path()).joined("game");
            game_dir.create_dirs().unwrap();

            let write_zip = |name: &str, entries: &[(&str, &[u8])]| {
                let file = game_dir.joined(name).create().unwrap();
                let mut zip = zip::ZipWriter::new(file);
                for (entry_name, bytes) in entries {
                    zip.start_file(*entry_name, zip::write::FileOptions::<()>::default())
                        .unwrap();
                    zip.write_all(bytes).unwrap();
                }
                zip.finish().unwrap();
            };

            write_zip("full.zip", &[("drive-X/a.txt", b"a"), ("drive-X/b.txt", b"b")]);
            write_zip("diff-ok.zip", &[("drive-X/c.txt", b"c")]);
            write_zip("diff-missing-member.zip", &[("drive-X/other.txt", b"x")]);
            write_file(&game_dir.joined("corrupt.zip"), b"not a zip");

            let layout = GameLayout::new(
                game_dir.clone(),
                IndividualMapping {
                    name: s("game"),
                    drives: btree_map! { s("drive-X"): s("X:") },
                    backups: VecDeque::from([
                        FullBackup {
                            name: s("full.zip"),
                            files: btree_map! {
                                s("X:/a.txt"): IndividualMappingFile { hash: s("h1"), size: 1 },
                                s("X:/b.txt"): IndividualMappingFile { hash: s("h2"), size: 1 },
                            },
                            children: VecDeque::from([
                                DifferentialBackup {
                                    name: s("diff-ok.zip"),
                                    files: btree_map! {
                                        s("X:/b.txt"): None,
                                        s("X:/c.txt"): Some(IndividualMappingFile { hash: s("h3"), size: 1 }),
                                    },
                                    ..Default::default()
                                },
                                DifferentialBackup {
                                    name: s("diff-missing-zip.zip"),
                                    files: btree_map! {
                                        s("X:/c.txt"): Some(IndividualMappingFile { hash: s("h3"), size: 1 }),
                                    },
                                    ..Default::default()
                                },
                                DifferentialBackup {
                                    name: s("corrupt.zip"),
                                    files: btree_map! {
                                        s("X:/c.txt"): Some(IndividualMappingFile { hash: s("h3"), size: 1 }),
                                    },
                                    ..Default::default()
                                },
                                DifferentialBackup {
                                    name: s("diff-missing-member.zip"),
                                    files: btree_map! {
                                        s("X:/c.txt"): Some(IndividualMappingFile { hash: s("h3"), size: 1 }),
                                    },
                                    ..Default::default()
                                },
                            ]),
                            ..Default::default()
                        },
                        FullBackup {
                            name: s("missing-full.zip"),
                            files: btree_map! {
                                s("X:/a.txt"): IndividualMappingFile { hash: s("h1"), size: 1 },
                            },
                            ..Default::default()
                        },
                        FullBackup {
                            name: s("corrupt.zip"),
                            files: btree_map! {
                                s("X:/a.txt"): IndividualMappingFile { hash: s("h1"), size: 1 },
                            },
                            ..Default::default()
                        },
                    ]),
                },
            );

            assert!(layout.validate(BackupId::Named(s("full.zip"))));
            assert!(layout.validate(BackupId::Named(s("diff-ok.zip"))));
            assert!(!layout.validate(BackupId::Named(s("diff-missing-zip.zip"))));
            assert!(!layout.validate(BackupId::Named(s("corrupt.zip"))));
            assert!(!layout.validate(BackupId::Named(s("diff-missing-member.zip"))));
            assert!(!layout.validate(BackupId::Named(s("missing-full.zip"))));
            assert!(!layout.validate(BackupId::Named(s("nonexistent-id"))));
            // Also ensure corrupt diff zip fails even when full is valid:
            let layout_corrupt_diff = GameLayout::new(
                game_dir.clone(),
                IndividualMapping {
                    name: s("game"),
                    drives: btree_map! { s("drive-X"): s("X:") },
                    backups: VecDeque::from([FullBackup {
                        name: s("full.zip"),
                        files: btree_map! {
                            s("X:/a.txt"): IndividualMappingFile { hash: s("h1"), size: 1 },
                        },
                        children: VecDeque::from([DifferentialBackup {
                            name: s("corrupt.zip"),
                            files: btree_map! {
                                s("X:/c.txt"): Some(IndividualMappingFile { hash: s("h3"), size: 1 }),
                            },
                            ..Default::default()
                        }]),
                        ..Default::default()
                    }]),
                },
            );
            assert!(!layout_corrupt_diff.validate(BackupId::Named(s("corrupt.zip"))));

            // Registry-only backups fail validation when the registry file is missing,
            // and pass when either registry.reg or registry.yaml is present (Simple & Zip).
            let reg_simple = GameLayout::new(
                game_dir.joined("reg-simple"),
                IndividualMapping {
                    name: s("game"),
                    backups: VecDeque::from([FullBackup {
                        name: SOLO.to_string(),
                        registry: IndividualMappingRegistry {
                            hash: Some(s("deadbeef")),
                        },
                        ..Default::default()
                    }]),
                    ..Default::default()
                },
            );
            assert!(!reg_simple.validate(BackupId::Latest));
            write_file(&game_dir.joined("reg-simple/registry.reg"), b"Windows Registry Editor");
            assert!(reg_simple.validate(BackupId::Latest));

            write_zip("reg-missing.zip", &[("drive-X/a.txt", b"a")]);
            write_zip("reg-present.zip", &[("registry.reg", b"reg")]);
            let reg_zip = GameLayout::new(
                game_dir,
                IndividualMapping {
                    name: s("game"),
                    backups: VecDeque::from([
                        FullBackup {
                            name: s("reg-missing.zip"),
                            registry: IndividualMappingRegistry {
                                hash: Some(s("deadbeef")),
                            },
                            ..Default::default()
                        },
                        FullBackup {
                            name: s("reg-present.zip"),
                            registry: IndividualMappingRegistry {
                                hash: Some(s("deadbeef")),
                            },
                            ..Default::default()
                        },
                    ]),
                    ..Default::default()
                },
            );
            assert!(!reg_zip.validate(BackupId::Named(s("reg-missing.zip"))));
            assert!(reg_zip.validate(BackupId::Named(s("reg-present.zip"))));
        }

        #[test]
        fn rejects_a_child_lock_if_its_inherited_file_changed() {
            let tmp = tempfile::tempdir().unwrap();
            let path = StrictPath::from(tmp.path());
            let file = GameLayout::mapping_file(&path);
            let mut mapping = IndividualMapping::new(s("game"));
            mapping.backups.push_back(FullBackup {
                name: s("full"),
                files: [(
                    s("inherited.dat"),
                    IndividualMappingFile {
                        hash: s("old"),
                        size: 3,
                    },
                )]
                .into(),
                children: [DifferentialBackup {
                    name: s("child"),
                    ..Default::default()
                }]
                .into(),
                ..Default::default()
            });
            mapping.save(&file).unwrap();
            let mut cached = GameLayout::load(path.clone()).unwrap();
            let selected = cached.find_by_id_flattened(&BackupId::Latest).unwrap();
            assert!(!selected.full());

            mapping.backups[0].files.get_mut("inherited.dat").unwrap().hash = s("new");
            mapping.save(&file).unwrap();
            let before = file.try_read().unwrap();
            assert_eq!(
                Some(selected.clone()),
                GameLayout::load(path).unwrap().find_by_id_flattened(&selected.id())
            );
            assert_eq!(
                Err(Error::CliInvalidBackupId),
                cached.save_backup_edit(&selected.id(), Some(true), None)
            );
            assert_eq!(before, file.try_read().unwrap());
        }

        #[test]
        fn locks_a_legacy_full_after_its_timestamp_is_derived_from_the_mapping() {
            let tmp = tempfile::tempdir().unwrap();
            let path = StrictPath::from(tmp.path());
            let file = GameLayout::mapping_file(&path);
            let payload = path.joined("drive-X/file1.txt");
            write_file(
                &file,
                include_bytes!("../../tests/backup/migrate-legacy-backup/mapping.yaml"),
            );
            write_file(
                &payload,
                include_bytes!("../../tests/backup/migrate-legacy-backup/drive-X/file1.txt"),
            );

            let mut layout = GameLayout::load(path.clone()).unwrap();
            let selected = layout.get_backups().pop().unwrap();
            assert_eq!(SOLO, selected.name());
            assert_eq!(0, selected.when().timestamp());

            // The writable restore scan saved the migrated mapping with an epoch timestamp.
            let when = chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap();
            file.set_mtime(when.into()).unwrap();
            layout.save_backup_edit(&selected.id(), Some(true), None).unwrap();
            let saved = GameLayout::load(path).unwrap();
            let backup = saved.find_by_id_flattened(&selected.id()).unwrap();
            assert!(backup.locked());
            assert_eq!(&when, backup.when());
            assert!(saved.validate(selected.id()));
        }

        #[test]
        fn unlocks_the_promoted_legacy_child_that_inherited_its_parent_lock() {
            let tmp = tempfile::tempdir().unwrap();
            let path = StrictPath::from(tmp.path());
            let mut mapping = IndividualMapping::new(s("Game"));
            mapping.backups.push_back(FullBackup {
                name: s("empty"),
                locked: true,
                children: [
                    DifferentialBackup {
                        name: s("promoted"),
                        files: [(s("save.dat"), Some(IndividualMappingFile::default()))].into(),
                        ..Default::default()
                    },
                    DifferentialBackup {
                        name: s("later"),
                        locked: true,
                        ..Default::default()
                    },
                ]
                .into(),
                ..Default::default()
            });
            mapping.save(&GameLayout::mapping_file(&path)).unwrap();

            let mut layout = GameLayout::load(path.clone()).unwrap();
            // A restore scan can migrate in memory while the original mapping stays on disk.
            layout.migrate_backups(false).unwrap();
            let selected = layout.find_by_id_flattened(&BackupId::Named(s("promoted"))).unwrap();
            assert!(selected.full() && selected.locked());
            layout.save_backup_edit(&selected.id(), Some(false), None).unwrap();

            let saved = GameLayout::load(path).unwrap();
            assert!(!saved.find_by_id_flattened(&selected.id()).unwrap().locked());
            assert!(
                saved
                    .find_by_id_flattened(&BackupId::Named(s("later")))
                    .unwrap()
                    .locked()
            );
        }

        #[test]
        fn backup_layout_handles_latest_backup_renames_and_legacy_mapping_mtime() {
            let tmp = tempfile::tempdir().unwrap();
            let base = StrictPath::from(tmp.path());

            // 1. Legacy `.` mapping without a timestamp gets its timestamp from mapping.yaml's mtime.
            let legacy_dir = base.joined("Legacy Game");
            let legacy_mapping = GameLayout::mapping_file(&legacy_dir);
            write_file(
                &legacy_mapping,
                br#"---
name: Legacy Game
drives:
  drive-X: "X:"
backups:
  - name: "."
    files:
      "X:/save.txt":
        hash: abc
        size: 3
"#,
            );
            let expected_when = chrono::DateTime::parse_from_rfc3339("2023-07-04T10:20:30Z")
                .unwrap()
                .with_timezone(&chrono::Utc);
            legacy_mapping.set_mtime(expected_when.into()).unwrap();

            let loaded_mapping = IndividualMapping::try_load(&legacy_mapping).unwrap().unwrap();
            assert_eq!(1, loaded_mapping.backups.len());
            assert_eq!(expected_when.timestamp(), loaded_mapping.backups[0].when.timestamp());

            // 2. BackupLayout::latest_backup returns None for unknown games and Some with timestamp for known games.
            let backup_layout = BackupLayout::new(base.clone());
            assert!(
                backup_layout
                    .latest_backup(
                        "Nonexistent",
                        ScanKind::Backup,
                        &[],
                        false,
                        &Default::default(),
                        false,
                        None
                    )
                    .is_none()
            );
            let latest = backup_layout
                .latest_backup(
                    "Legacy Game",
                    ScanKind::Backup,
                    &[],
                    false,
                    &Default::default(),
                    false,
                    None,
                )
                .unwrap();
            assert_eq!(expected_when.timestamp(), latest.when.timestamp());
            assert_eq!("Legacy Game", latest.scan.game_name);

            // 3. Case-insensitive rename updates mapping.name in game_layout and try_game_layout.
            if !Os::HOST.is_case_sensitive() {
                let renamed = backup_layout.game_layout("legacy game");
                assert_eq!("legacy game", renamed.mapping.name);
                let try_renamed = backup_layout.try_game_layout("legacy game").unwrap();
                assert_eq!("legacy game", try_renamed.mapping.name);
                assert!(
                    backup_layout
                        .latest_backup(
                            "legacy game",
                            ScanKind::Backup,
                            &[],
                            false,
                            &Default::default(),
                            false,
                            None
                        )
                        .is_some()
                );
            }
        }

        #[test]
        fn validate_game_fails_when_mapping_becomes_unreadable_after_discovery() {
            let tmp = tempfile::tempdir().unwrap();
            let base = StrictPath::from(tmp.path());
            let game_dir = base.joined("Game");
            let drive = if cfg!(windows) { "C:" } else { "" };
            write_file(&game_dir.joined("drive/save.txt"), b"save");
            write_file(
                &GameLayout::mapping_file(&game_dir),
                format!(
                    r#"---
name: Game
drives:
  drive: "{drive}"
backups:
  - name: "."
    files:
      "{drive}/save.txt":
        hash: abc
        size: 4
"#
                )
                .as_bytes(),
            );

            let layout = BackupLayout::new(base);
            assert_eq!(layout.restorable_games(), ["Game"]);
            assert!(layout.validate_game("Game", BackupId::Latest));

            write_file(&GameLayout::mapping_file(&game_dir), b"[");
            assert!(!layout.validate_game("Game", BackupId::Latest));
        }

        #[test]
        fn validate_game_handles_case_mismatch_on_case_insensitive_os() {
            let tmp = tempfile::tempdir().unwrap();
            let base = StrictPath::from(tmp.path());
            let game_dir = base.joined("game");
            let drive = if cfg!(windows) { "C:" } else { "" };
            write_file(&game_dir.joined("drive/save.txt"), b"save");
            write_file(
                &GameLayout::mapping_file(&game_dir),
                format!(
                    r#"---
name: game
drives:
  drive: "{drive}"
backups:
  - name: "."
    files:
      "{drive}/save.txt":
        hash: abc
        size: 4
"#
                )
                .as_bytes(),
            );

            let layout = BackupLayout::new(base);
            assert!(layout.validate_game("game", BackupId::Latest));
            assert_eq!(
                !Os::HOST.is_case_sensitive(),
                layout.validate_game("Game", BackupId::Latest)
            );
            if !Os::HOST.is_case_sensitive() {
                assert_eq!(Some("game".to_string()), layout.game_folder("Game").leaf());
            }
        }

        #[test]
        fn validatable_games_include_corrupt_and_missing_mappings_but_ignore_unrelated_dirs() {
            let tmp = tempfile::tempdir().unwrap();
            let base = StrictPath::from(tmp.path());

            write_file(&base.joined("Corrupt/mapping.yaml"), b"[");
            write_file(&base.joined("Missing/drive-C/save.txt"), b"save");
            write_file(&base.joined("Escaped_ Name/mapping.yaml"), b"[");
            write_file(&base.joined("Unrelated/notes.txt"), b"hello");

            let layout = BackupLayout::new(base);
            assert!(layout.restorable_games().is_empty());
            assert_eq!(
                layout.validatable_game_set(),
                velcro::btree_set![
                    "Corrupt".to_string(),
                    "Escaped_ Name".to_string(),
                    "Missing".to_string(),
                ]
            );
            assert!(!layout.validate_game("Corrupt", BackupId::Latest));
            assert!(!layout.validate_game("Missing", BackupId::Latest));
            assert_eq!(
                Some("Escaped_ Name".to_string()),
                layout.find_invalid_game("Escaped: Name")
            );
            assert_eq!(None, layout.find_invalid_game("Unrelated"));
        }

        #[test]
        fn cloud_game_folders_uses_lexical_folder_name() {
            let tmp = tempfile::tempdir().unwrap();
            let base = StrictPath::from(tmp.path().join("backups"));
            base.create_dirs().unwrap();

            #[cfg(unix)]
            {
                let target = tmp.path().join("external-target-name");
                std::fs::create_dir_all(&target).unwrap();
                std::os::unix::fs::symlink(&target, tmp.path().join("backups/Linked Game")).unwrap();
            }

            let layout = BackupLayout::new(base);
            assert_eq!(
                Err(Error::NoSaveDataFound),
                layout.cloud_game_folders(std::iter::empty())
            );

            let games = [s("Linked Game"), s("Colon: Name")];
            assert_eq!(
                Ok(vec![s("Linked Game"), s("Colon_ Name")]),
                layout.cloud_game_folders(games.iter()),
            );
        }

        #[test]
        fn relative_mapping_file_keys_do_not_panic_during_scan_or_validation() {
            let tmp = tempfile::tempdir().unwrap();
            let base = StrictPath::from(tmp.path());

            write_file(
                &base.joined("Relative Game/mapping.yaml"),
                br#"---
name: Relative Game
drives:
  drive-0: ""
backups:
  - name: "."
    when: "2026-01-01T00:00:00Z"
    files:
      relative/save.dat:
        hash: "abc"
        size: 3
"#,
            );

            let layout = BackupLayout::new(base);
            assert!(!layout.validate_game("Relative Game", BackupId::Latest));

            let mut game_layout = layout.game_layout("Relative Game");
            let scan = game_layout.scan_for_restoration(
                "Relative Game",
                &BackupId::Latest,
                &[],
                false,
                &ToggledPaths::default(),
                &ToggledRegistry::default(),
                None,
            );
            assert!(scan.found_files.is_empty());
        }
    }
}
