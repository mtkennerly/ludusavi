//! Self-contained backup records (<https://github.com/mtkennerly/ludusavi/issues/335>).
//!
//! A record is a folder inside of a game's backup folder:
//!
//! ```text
//! <game>/
//!   mapping.yaml       legacy history, which never mentions records
//!   gen-<...>/
//!     record.yaml      format version, ID, game, lock, comment, and a fingerprint of mapping.yaml
//!     mapping.yaml     the usual schema, with exactly one full backup
//!     drive-<...>/...  or a ZIP file, as named by the mapping
//! ```
//!
//! A record can be copied between computers without updating any shared file.
//! Except for its lock and comment, it never changes after being published.
//! Records are only restored when requested by ID.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use sha1::Digest;

use super::{
    Backup, FullBackup, GameLayout, IndividualMapping, IndividualMappingFile, MappingState, PlannedRegistry, SOLO,
};
use crate::{
    path::StrictPath,
    prelude::{AnyError, Error},
    resource::config::{BackupFormat, BackupFormats, Retention},
    scan::{BackupError, BackupId, BackupInfo, ScanInfo, prepare_backup_target, registry},
};

/// This must not start with `backup-` or `drive-`,
/// because legacy cleanup deletes any such entries that it doesn't recognize.
pub(super) const PREFIX: &str = "gen-";
const FORMAT_VERSION: u32 = 1;
const MANIFEST: &str = "record.yaml";
const ARCHIVE: &str = "backup.zip";

/// Another computer or process may still be working on newer ones.
const STALE_STAGING_AGE: std::time::Duration = std::time::Duration::from_secs(60 * 60 * 24);

/// Read on its own first, since other versions may have different fields.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecordVersion {
    format_version: u32,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecordManifest {
    format_version: u32,
    id: String,
    game: String,
    /// This and the comment can be edited later, so they are stored here instead of in the mapping.
    /// That way, the rest of the record never changes, and copies with different edits still match.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    locked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    comment: Option<String>,
    /// Fingerprint of the record's `mapping.yaml`.
    /// Truncated YAML can still be valid YAML, so parsing it does not prove that it's complete.
    /// This is required and comes last, so that a truncated manifest is rejected.
    mapping: RecordFingerprint,
}

/// Unlike [`IndividualMappingFile`], this doesn't have default values.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
struct RecordFingerprint {
    size: u64,
    hash: String,
}

impl RecordFingerprint {
    fn new(content: &str) -> Self {
        Self {
            size: content.len() as u64,
            hash: crate::prelude::sha1(content.to_string()),
        }
    }
}

impl RecordManifest {
    fn load(folder: &StrictPath) -> Result<Self, AnyError> {
        check_no_symlinks(folder, MANIFEST)?;
        let content = folder
            .joined(MANIFEST)
            .try_read()
            .map_err(|e| format!("{MANIFEST}: {e}"))?;
        let RecordVersion { format_version } =
            serde_yaml::from_str(&content).map_err(|e| format!("{MANIFEST}: {e}"))?;
        if format_version != FORMAT_VERSION {
            return Err(format!("{MANIFEST}: unsupported format version {format_version}").into());
        }
        Ok(serde_yaml::from_str(&content).map_err(|e| format!("{MANIFEST}: {e}"))?)
    }

    fn save(&self, folder: &StrictPath) -> Result<(), AnyError> {
        write_staged(&folder.joined(MANIFEST), &serde_yaml::to_string(self)?)
    }

    /// Whether these are the same backup, regardless of any later edits.
    fn is_same_backup(&self, other: &Self) -> bool {
        self.id == other.id && self.game == other.game && self.mapping == other.mapping
    }

    /// Combine edits from another copy without losing either side.
    fn merge_edits(&mut self, other: &Self) {
        self.locked |= other.locked;
        match (&mut self.comment, &other.comment) {
            (Some(ours), Some(theirs)) if ours != theirs => *ours += &format!(" / {theirs}"),
            (None, Some(theirs)) => self.comment = Some(theirs.clone()),
            _ => {}
        }
    }
}

/// Whether this can be a file/folder name directly inside of the record.
fn is_plain_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && !name.contains(['/', '\\', ':'])
}

/// A record must hold its own data, so that a copy of its folder is complete.
/// The path is relative to the record.
fn check_no_symlinks(folder: &StrictPath, path: &str) -> Result<(), AnyError> {
    let mut current = folder.as_std_path_buf()?;
    for part in path.split(['/', '\\']).filter(|x| !matches!(*x, "" | ".")) {
        current.push(part);
        if std::fs::symlink_metadata(&current).is_ok_and(|x| x.is_symlink()) {
            return Err(format!("{path}: symbolic links are not allowed").into());
        }
    }
    Ok(())
}

fn check_fingerprint(
    what: &str,
    expected: &IndividualMappingFile,
    actual: &IndividualMappingFile,
) -> Result<(), AnyError> {
    if expected.size != actual.size {
        return Err(format!("{what}: expected {} bytes, but found {}", expected.size, actual.size).into());
    }
    if expected.hash != actual.hash {
        return Err(format!("{what}: checksum mismatch").into());
    }
    Ok(())
}

fn write_staged(file: &StrictPath, content: &str) -> Result<(), AnyError> {
    let staged = file.stage()?;
    staged.path().write_with_content(content)?;
    flush(&staged.path().as_std_path_buf()?)?;
    staged.commit()?;
    Ok(())
}

/// Make sure that a file or folder has been written to the disk, in case of a power failure.
fn flush(path: &Path) -> std::io::Result<()> {
    if path.is_dir() {
        // Not every platform and file system supports this.
        #[cfg(unix)]
        if let Err(e) = std::fs::File::open(path).and_then(|x| x.sync_all()) {
            log::warn!("Unable to flush folder: {path:?} | {e}");
        }
        return Ok(());
    }

    #[cfg(windows)]
    {
        // This needs write access, which we don't have for read-only files.
        match std::fs::OpenOptions::new().write(true).open(path) {
            Ok(file) => file.sync_all(),
            Err(e) => {
                log::warn!("Unable to flush file: {path:?} | {e}");
                Ok(())
            }
        }
    }
    #[cfg(not(windows))]
    std::fs::File::open(path)?.sync_all()
}

fn flush_all(folder: &Path) -> Result<(), AnyError> {
    for entry in walkdir::WalkDir::new(folder).follow_links(false).contents_first(true) {
        flush(entry?.path())?;
    }
    Ok(())
}

/// If Ludusavi was killed while creating a record, then its staging folder is left behind.
fn remove_stale_staging_folders(game_folder: &Path) {
    let Ok(entries) = std::fs::read_dir(game_folder) else {
        return;
    };
    for entry in entries.flatten() {
        let ours = entry
            .file_name()
            .to_string_lossy()
            .starts_with(StrictPath::TEMP_FILE_PREFIX);
        let stale = entry.metadata().is_ok_and(|x| {
            x.is_dir()
                && x.modified()
                    .is_ok_and(|x| x.elapsed().is_ok_and(|x| x > STALE_STAGING_AGE))
        });
        if ours && stale {
            log::debug!("Removing stale staging folder: {:?}", entry.path());
            if let Err(e) = std::fs::remove_dir_all(entry.path()) {
                log::warn!("Unable to remove stale staging folder: {:?} | {e}", entry.path());
            }
        }
    }
}

/// Find every folder that looks like a record within a game's backup folder.
fn find_all(game_folder: &StrictPath) -> Vec<(String, Result<RecordManifest, AnyError>)> {
    let Ok(entries) = game_folder.read_dir() else {
        return vec![];
    };

    let mut names: Vec<_> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|x| x.is_dir()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| name.starts_with(PREFIX))
        .collect();
    names.sort();

    names
        .into_iter()
        .map(|name| {
            let manifest = RecordManifest::load(&game_folder.joined(&name));
            (name, manifest)
        })
        .collect()
}

/// A game folder can have records without any legacy history.
pub(super) fn find_game_name(game_folder: &StrictPath) -> Option<String> {
    find_all(game_folder)
        .into_iter()
        .find_map(|(_, manifest)| manifest.ok().map(|x| x.game))
}

/// Find the folders for a specific record ID.
/// This includes copies under another folder name (such as from a file sync conflict)
/// and folders with the right name but an unreadable manifest.
fn find(game_folder: &StrictPath, id: &str) -> Vec<(StrictPath, Result<RecordManifest, AnyError>)> {
    find_all(game_folder)
        .into_iter()
        .filter(|(name, manifest)| match manifest {
            Ok(manifest) => manifest.id == id,
            Err(_) => name == id,
        })
        .map(|(name, manifest)| (game_folder.joined(&name), manifest))
        .collect()
}

impl GameLayout {
    pub(super) fn is_record_id(id: &str) -> bool {
        id.starts_with(PREFIX)
    }

    pub fn is_record(&self) -> bool {
        matches!(self.mapping_state, MappingState::Record { .. })
    }

    /// Get the layout that owns a backup: either this one or a separate, read-only one for a record.
    /// A record's layout is only returned if all of its content is intact.
    pub fn select(self, id: &BackupId) -> Result<Self, Error> {
        match self.record_id(id) {
            Some(id) => self.load_record(id, true),
            None => Ok(self),
        }
    }

    /// Summarize the usable records, named by their IDs.
    /// To keep this fast, it checks their metadata, but doesn't read all of their files.
    pub fn list_records(&self) -> Vec<Backup> {
        let ids: BTreeSet<_> = find_all(&self.path)
            .into_iter()
            .filter_map(|(name, manifest)| match manifest {
                Ok(manifest) => Some(manifest.id),
                Err(e) => {
                    log::warn!("[{}] ignoring backup record: {name} | {e}", self.mapping.name);
                    None
                }
            })
            .collect();

        let mut records: Vec<_> = ids
            .into_iter()
            .filter(|id| self.record_id(&BackupId::Named(id.clone())).is_some())
            .filter_map(|id| {
                let mut full = self.load_record(&id, false).ok()?.mapping.backups.pop_front()?;
                full.name = id;
                Some(Backup::Full(full))
            })
            .collect();
        records.sort_by_key(|x| *x.when());
        records
    }

    /// Whether there are any records and all of them can be restored.
    pub(super) fn has_only_intact_records(&self) -> bool {
        let records = find_all(&self.path);
        !records.is_empty()
            && records
                .into_iter()
                .all(|(_, manifest)| manifest.is_ok_and(|x| self.load_record(&x.id, true).is_ok()))
    }

    /// Edit a record's lock and/or comment.
    /// Returns false if the ID doesn't belong to a record.
    pub fn edit_record(&self, id: &BackupId, locked: Option<bool>, comment: Option<&str>) -> Result<bool, Error> {
        let Some(id) = self.record_id(id) else {
            return Ok(false);
        };
        let copies = find(&self.path, id);
        if copies.is_empty() {
            return Ok(false);
        }

        // Don't edit anything if it's unclear which backup this is.
        self.load_record(id, false)?;

        // Update every copy, so that they agree.
        for (folder, manifest) in copies {
            let failed = |e: AnyError| Error::UnableToSaveBackupMapping {
                path: folder.joined(MANIFEST),
                why: e.to_string(),
            };
            let mut manifest = manifest.map_err(failed)?;
            let original = manifest.clone();
            if let Some(locked) = locked {
                manifest.locked = locked;
            }
            if let Some(comment) = comment {
                manifest.comment = (!comment.is_empty()).then(|| comment.to_string());
            }
            if manifest != original {
                manifest.save(&folder).map_err(failed)?;
            }
        }
        Ok(true)
    }

    /// Make a new backup as a record instead of adding to the legacy history.
    /// The scan should be relative to [`super::BackupLayout::latest_record`].
    /// This never changes or removes any other backup.
    pub fn create_record(
        &self,
        scan: &ScanInfo,
        now: &chrono::DateTime<chrono::Utc>,
        format: &BackupFormats,
        only_constructive: bool,
    ) -> Option<BackupInfo> {
        if !scan.can_report_game()
            || scan.all_ignored()
            || !scan.found_anything_processable()
            || (only_constructive && !scan.found_constructive())
        {
            log::info!("[{}] no need for new backup record", scan.game_name);
            return None;
        }

        self.try_create_record(scan, now, format).unwrap_or_else(|e| {
            log::error!("[{}] failed to create backup record: {e}", scan.game_name);
            Some(BackupInfo {
                discarded: true,
                ..BackupInfo::total_failure(scan, BackupError::Raw(e.to_string()))
            })
        })
    }

    fn try_create_record(
        &self,
        scan: &ScanInfo,
        now: &chrono::DateTime<chrono::Utc>,
        format: &BackupFormats,
    ) -> Result<Option<BackupInfo>, AnyError> {
        if self.is_record() {
            return Err("cannot nest backup records".into());
        }
        prepare_backup_target(&self.path)
            .map_err(|_| format!("unable to prepare backup target: {}", self.path.render()))?;

        let registry = PlannedRegistry::read(scan);
        if registry.is_failed() {
            return Ok(Some(BackupInfo {
                discarded: true,
                failed_registry: registry.failed,
                ..Default::default()
            }));
        }

        // Work in a folder that isn't recognized as a record, and rename it once it's complete.
        // Until then, it's deleted automatically if anything goes wrong.
        let parent = self.path.as_std_path_buf()?;
        remove_stale_staging_folders(&parent);
        let mut builder = tempfile::Builder::new();
        builder.prefix(StrictPath::TEMP_FILE_PREFIX).rand_bytes(16);
        #[cfg(unix)]
        {
            // The default is private to the current user, unlike other backups. The umask still applies.
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(std::fs::Permissions::from_mode(0o777));
        }
        let staging = builder.tempdir_in(&parent)?;
        let random = staging
            .path()
            .file_name()
            .and_then(|x| x.to_str())
            .and_then(|x| x.strip_prefix(StrictPath::TEMP_FILE_PREFIX))
            .ok_or("unable to generate ID")?
            .to_lowercase();

        // The timestamp is only for readability.
        // The random part keeps backups from different computers separate.
        let id = format!("{PREFIX}{}-{random}", Self::generate_file_friendly_timestamp(now));

        let mut layout = Self {
            path: StrictPath::from(staging.path()),
            mapping: IndividualMapping::new(self.mapping.name.clone()),
            mapping_state: MappingState::Ok,
        };
        let full = FullBackup {
            name: match format.chosen {
                BackupFormat::Simple => SOLO.to_string(),
                BackupFormat::Zip => ARCHIVE.to_string(),
            },
            ..layout.plan_full_backup(scan, now, format, Retention::default(), &registry)
        };
        let backup = Backup::Full(full.clone());
        if !backup.needed() {
            return Ok(None);
        }

        let (info, _) = layout.execute_backup(&backup, scan, format, &registry);
        if !info.successful() {
            return Ok(Some(BackupInfo {
                discarded: true,
                ..info
            }));
        }
        layout.mapping.backups.push_back(full);

        // A file can change between the scan and the copy, so describe what was really stored.
        let (files, registry) = layout.digest_record_content()?;
        layout.mapping.backups[0].files = files;
        layout.mapping.backups[0].registry.hash = registry;

        let mapping = layout.mapping.serialize();
        write_staged(&Self::mapping_file(&layout.path), &mapping)?;
        let manifest = RecordManifest {
            format_version: FORMAT_VERSION,
            id: id.clone(),
            game: self.mapping.name.clone(),
            locked: false,
            comment: None,
            mapping: RecordFingerprint::new(&mapping),
        };
        manifest.save(&layout.path)?;
        Self::load_record_from(&layout.path, manifest, &self.mapping.name)?;

        let target = parent.join(&id);
        if target.symlink_metadata().is_ok() {
            return Err(format!("already exists: {}", target.display()).into());
        }
        flush_all(staging.path())?;
        std::fs::rename(staging.path(), &target)?;
        let _ = staging.keep();
        // The game's folder and its parent may be new as well.
        for folder in parent.ancestors().take(3) {
            let _ = flush(folder);
        }
        log::info!("[{}] created backup record: {id}", self.mapping.name);
        Ok(Some(info))
    }

    /// The legacy history has priority in case it somehow used such a name already.
    fn record_id<'a>(&self, id: &'a BackupId) -> Option<&'a str> {
        match id {
            BackupId::Named(id) if Self::is_record_id(id) && !self.mapping.has_backup(id) => Some(id),
            _ => None,
        }
    }

    fn load_record(&self, id: &str, check_content: bool) -> Result<Self, Error> {
        let invalid = |folder: &StrictPath, why: AnyError| {
            log::error!("[{}] invalid backup record: {folder:?} | {why}", self.mapping.name);
            Error::InvalidBackupRecord {
                path: folder.clone(),
                why: why.to_string(),
            }
        };

        let mut candidates: Vec<(StrictPath, RecordManifest)> = vec![];
        for (folder, manifest) in find(&self.path, id) {
            let manifest = manifest.map_err(|e| invalid(&folder, e))?;
            if let Some((other, first)) = candidates.first()
                && !first.is_same_backup(&manifest)
            {
                let why = format!("same ID as {}, but different contents", other.render());
                return Err(invalid(&folder, why.into()));
            }
            candidates.push((folder, manifest));
        }

        // Any others are copies of the same record, so one intact copy is enough.
        let mut edits = None::<RecordManifest>;
        for (_, manifest) in &candidates {
            match &mut edits {
                None => edits = Some(manifest.clone()),
                Some(edits) => edits.merge_edits(manifest),
            }
        }
        let mut error = None;
        for (folder, _) in candidates {
            let Some(manifest) = edits.clone() else { break };
            let loaded = Self::load_record_from(&folder, manifest, &self.mapping.name).and_then(|layout| {
                if check_content {
                    layout.check_record_content()?;
                }
                Ok(layout)
            });
            match loaded {
                Ok(layout) => return Ok(layout),
                Err(e) => {
                    let e = invalid(&folder, e);
                    error.get_or_insert(e);
                }
            }
        }
        Err(error.unwrap_or(Error::CliInvalidBackupId))
    }

    fn load_record_from(folder: &StrictPath, manifest: RecordManifest, game: &str) -> Result<Self, AnyError> {
        if manifest.game != game {
            return Err(format!("belongs to another game: {}", manifest.game).into());
        }

        check_no_symlinks(folder, "mapping.yaml")?;

        // Parse the same bytes that we check.
        let content = Self::mapping_file(folder)
            .try_read()
            .map_err(|e| format!("mapping.yaml: {e}"))?;
        if manifest.mapping != RecordFingerprint::new(&content) {
            return Err("mapping.yaml: incomplete or modified".into());
        }
        let mut mapping = IndividualMapping::load_from_string(&content).map_err(|e| format!("mapping.yaml: {e}"))?;
        for full in &mut mapping.backups {
            full.locked = manifest.locked;
            full.comment = manifest.comment.clone();
        }

        let layout = Self {
            path: folder.clone(),
            mapping,
            mapping_state: MappingState::Record { id: manifest.id },
        };
        layout.check_record_mapping(game)?;
        Ok(layout)
    }

    /// Check that the mapping describes one full backup and doesn't refer to anything outside of the record.
    fn check_record_mapping(&self, game: &str) -> Result<(), AnyError> {
        if self.mapping.name != game {
            return Err(format!("mapping.yaml: belongs to another game: {}", self.mapping.name).into());
        }

        let (1, Some(full)) = (self.mapping.backups.len(), self.mapping.backups.front()) else {
            return Err("mapping.yaml: must have exactly one full backup".into());
        };
        if !full.children.is_empty() {
            return Err("mapping.yaml: must not have differential backups".into());
        }
        if full.files.is_empty() && full.registry.hash.is_none() {
            return Err("mapping.yaml: backup is empty".into());
        }
        if full.name != SOLO && !is_plain_name(&full.name) {
            return Err(format!("mapping.yaml: invalid backup name: {}", full.name).into());
        }

        // The mapping is looked up by drive, so each one needs a single folder.
        if self.mapping.reversed_drives().len() != self.mapping.drives.len() {
            return Err("mapping.yaml: multiple folders for the same drive".into());
        }
        if let Some(folder) = self.mapping.drives.keys().find(|x| !is_plain_name(x)) {
            return Err(format!("mapping.yaml: invalid drive folder: {folder}").into());
        }

        for file in full.files.keys() {
            let path = StrictPath::new(file);
            if !path.is_absolute() || file.split(['/', '\\']).any(|x| x == "..") {
                return Err(format!("mapping.yaml: invalid file path: {file}").into());
            }
            let drive = path.split_drive().map(|(drive, _)| drive);
            if !self.mapping.drives.values().any(|x| Some(x) == drive.as_ref()) {
                return Err(format!("mapping.yaml: no folder for drive of file: {file}").into());
            }
        }

        Ok(())
    }

    /// Check the size and hash of everything stored in the record.
    pub(super) fn check_record_content(&self) -> Result<(), AnyError> {
        let full = self.mapping.backups.front().ok_or("Backup is missing")?;
        let (files, registry) = self.digest_record_content()?;
        for (file, expected) in &full.files {
            let actual = files.get(file).ok_or("Backup is missing")?;
            check_fingerprint(file, expected, actual)?;
        }
        if registry != full.registry.hash {
            return Err("registry backup: checksum mismatch".into());
        }
        Ok(())
    }

    /// Get the actual size and hash of everything that the record's mapping lists.
    fn digest_record_content(&self) -> Result<(BTreeMap<String, IndividualMappingFile>, Option<String>), AnyError> {
        let full = self.mapping.backups.front().ok_or("Backup is missing")?;
        let folder = self.path.joined(&full.name);
        check_no_symlinks(&self.path, &full.name)?;
        let mut archive = match full.format() {
            BackupFormat::Simple => None,
            BackupFormat::Zip => {
                let context = |e: AnyError| format!("{}: {e}", full.name);
                let handle = folder.open().map_err(|e| context(e.into()))?;
                Some(zip::ZipArchive::new(handle).map_err(|e| context(e.into()))?)
            }
        };

        let mut files = BTreeMap::new();
        for file in full.files.keys() {
            let original = StrictPath::new(file);
            let no_drive = || format!("{file}: unable to determine drive");
            let stored = match &mut archive {
                None => {
                    let stored = self
                        .mapping
                        .game_file_immutable(&self.path, &original, &full.name)
                        .ok_or_else(no_drive)?;
                    check_no_symlinks(&self.path, stored.raw())?;
                    Self::digest_file(&stored)
                }
                Some(archive) => {
                    let stored = self
                        .mapping
                        .game_file_for_zip_immutable(&original)
                        .ok_or_else(no_drive)?;
                    Self::digest_zip_member(archive, &stored)
                }
            }
            .map_err(|e| format!("{file}: {e}"))?;
            files.insert(file.clone(), stored);
        }

        if full.registry.hash.is_none() {
            return Ok((files, None));
        }
        // Use the same precedence as when restoring.
        for format in registry::Format::ALL {
            let name = format.filename();
            let stored = match &mut archive {
                None => {
                    let file = folder.joined(name);
                    if !file.exists() {
                        continue;
                    }
                    check_no_symlinks(&folder, name)?;
                    Self::digest_file(&file)
                }
                Some(archive) => {
                    if archive.index_for_name(name).is_none() {
                        continue;
                    }
                    Self::digest_zip_member(archive, name)
                }
            }
            .map_err(|e| format!("{name}: {e}"))?;
            return Ok((files, Some(stored.hash)));
        }
        Err("registry backup is missing".into())
    }

    fn digest_file(file: &StrictPath) -> Result<IndividualMappingFile, AnyError> {
        if !file.is_file() {
            return Err("not found or not a regular file".into());
        }
        let mut digest = sha1::Sha1::new();
        let size = std::io::copy(&mut file.open()?, &mut digest)?;
        Ok(IndividualMappingFile {
            hash: format!("{:x}", digest.finalize()),
            size,
        })
    }

    fn digest_zip_member(
        archive: &mut zip::ZipArchive<std::fs::File>,
        name: &str,
    ) -> Result<IndividualMappingFile, AnyError> {
        let member = archive.by_name(name)?;
        let size = member.size();
        let mut digest = sha1::Sha1::new();
        Self::read_zip_member(member, &mut digest)?;
        Ok(IndividualMappingFile {
            hash: format!("{:x}", digest.finalize()),
            size,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::{BTreeMap, HashMap, VecDeque},
        io::Write,
    };

    use pretty_assertions::assert_eq;
    use velcro::btree_map;

    use super::*;
    use crate::{
        prelude::sha1,
        resource::config::{BackupFormats, RedirectConfig, RedirectKind, Retention},
        scan::{
            ScanChange, ScanInfo, ScannedFile,
            layout::{BackupLayout, FullBackup, IndividualMappingRegistry},
        },
        testing::s,
    };

    const GAME: &str = "game";
    const FORMATS: [BackupFormat; 2] = [BackupFormat::Simple, BackupFormat::Zip];

    fn id(id: &str) -> BackupId {
        BackupId::Named(s(id))
    }

    fn when(day: u32) -> chrono::DateTime<chrono::Utc> {
        chrono::TimeZone::with_ymd_and_hms(&chrono::Utc, 2026, 1, day, 0, 0, 0).unwrap()
    }

    fn formats(chosen: BackupFormat) -> BackupFormats {
        BackupFormats {
            chosen,
            ..Default::default()
        }
    }

    fn write(file: &StrictPath, content: &str) {
        file.create_parent_dir().unwrap();
        file.write_with_content(content).unwrap();
    }

    fn snapshot(path: &StrictPath) -> BTreeMap<std::path::PathBuf, Option<Vec<u8>>> {
        walkdir::WalkDir::new(path.as_std_path_buf().unwrap())
            .into_iter()
            .map(|entry| {
                let path = entry.unwrap().into_path();
                let content = path.is_file().then(|| std::fs::read(&path).unwrap());
                (path, content)
            })
            .collect()
    }

    struct Fixture {
        _tmp: tempfile::TempDir,
        root: StrictPath,
        /// Live save file.
        save: StrictPath,
        /// The game's backup folder.
        folder: StrictPath,
    }

    impl Fixture {
        fn new() -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let root = StrictPath::from(tmp.path());
            Self {
                _tmp: tmp,
                save: root.joined("saves/save.dat"),
                folder: root.joined("backups").joined(GAME),
                root,
            }
        }

        fn drives(&self) -> BTreeMap<String, String> {
            btree_map! { s("drive-0"): self.save.split_drive().unwrap().0 }
        }

        fn layout(&self) -> GameLayout {
            BackupLayout::new(self.root.joined("backups")).game_layout(GAME)
        }

        /// Add to the legacy history.
        fn back_up(&self, content: &str, day: u32, chosen: BackupFormat, retention: Retention) {
            write(&self.save, content);
            let info = self
                .layout()
                .back_up(&self.scan(), &when(day), &formats(chosen), retention, false)
                .unwrap();
            assert!(info.successful(), "{info:?}");
        }

        /// Make a new record at a fixed time.
        fn create(&self, content: &str, chosen: BackupFormat) -> Option<BackupInfo> {
            write(&self.save, content);
            self.layout()
                .create_record(&self.scan(), &when(3), &formats(chosen), false)
        }

        fn scan(&self) -> ScanInfo {
            ScanInfo {
                game_name: s(GAME),
                found_files: HashMap::from([(
                    self.save.clone(),
                    ScannedFile {
                        size: self.save.size(),
                        hash: self.save.sha1(),
                        change: ScanChange::Different,
                        ..Default::default()
                    },
                )]),
                ..Default::default()
            }
        }

        /// Write a valid record containing the save file.
        fn record(&self, id: &str, content: &str, format: BackupFormat) -> StrictPath {
            let folder = self.folder.joined(id);
            self.record_in(&folder, id, &[(self.save.render(), content)], self.drives(), format);
            folder
        }

        fn record_in(
            &self,
            folder: &StrictPath,
            id: &str,
            files: &[(String, &str)],
            drives: BTreeMap<String, String>,
            format: BackupFormat,
        ) {
            let mapping = IndividualMapping {
                name: s(GAME),
                drives,
                backups: VecDeque::from([FullBackup {
                    name: match format {
                        BackupFormat::Simple => s(SOLO),
                        BackupFormat::Zip => s("backup-20260101T000000Z.zip"),
                    },
                    when: when(1),
                    files: files
                        .iter()
                        .map(|(file, content)| {
                            let info = IndividualMappingFile {
                                hash: sha1(s(content)),
                                size: content.len() as u64,
                            };
                            (file.clone(), info)
                        })
                        .collect(),
                    ..Default::default()
                }]),
            };
            let name = &mapping.backups[0].name;

            folder.create_dirs().unwrap();
            match format {
                BackupFormat::Simple => {
                    for (file, content) in files {
                        write(
                            &mapping
                                .game_file_immutable(folder, &StrictPath::new(file), name)
                                .unwrap(),
                            content,
                        );
                    }
                }
                BackupFormat::Zip => {
                    let mut zip = zip::ZipWriter::new(folder.joined(name).create().unwrap());
                    for (file, content) in files {
                        // Uncompressed, so that tests can find and change the content.
                        let options =
                            zip::write::FileOptions::<()>::default().compression_method(zip::CompressionMethod::Stored);
                        zip.start_file(
                            mapping.game_file_for_zip_immutable(&StrictPath::new(file)).unwrap(),
                            options,
                        )
                        .unwrap();
                        zip.write_all(content.as_bytes()).unwrap();
                    }
                    zip.finish().unwrap();
                }
            }
            publish(folder, id, &mapping);
        }

        /// Why the record can't be used.
        fn rejection(&self, id: &str) -> String {
            assert!(!BackupLayout::new(self.root.joined("backups")).validate_game(GAME, super::tests::id(id)));
            match self.layout().select(&super::tests::id(id)) {
                Err(Error::InvalidBackupRecord { why, .. }) => why,
                other => panic!("unexpected: {other:?}"),
            }
        }

        fn restore(&self, id: &BackupId, redirects: &[RedirectConfig]) -> ScanInfo {
            let mut layout = self.layout().select(id).unwrap();
            assert!(layout.validate(id.clone()));
            let scan = scan(&mut layout, id, redirects);
            let info = layout.restore(&scan, &Default::default());
            assert!(info.successful(), "{info:?}");
            scan
        }

        fn assert_restores(&self, id: &BackupId, content: &str) {
            write(&self.save, "live");
            assert_eq!(1, self.restore(id, &[]).found_files.len());
            assert_eq!(Some(s(content)), self.save.read());
        }
    }

    fn scan(layout: &mut GameLayout, id: &BackupId, redirects: &[RedirectConfig]) -> ScanInfo {
        layout.scan_for_restoration(
            GAME,
            id,
            redirects,
            false,
            &Default::default(),
            &Default::default(),
            None,
        )
    }

    fn publish(folder: &StrictPath, id: &str, mapping: &IndividualMapping) {
        let content = mapping.serialize();
        write(&folder.joined("mapping.yaml"), &content);
        write(
            &folder.joined(MANIFEST),
            &format!(
                "formatVersion: 1\nid: {id}\ngame: {}\nmapping:\n  size: {}\n  hash: {}\n",
                mapping.name,
                content.len(),
                sha1(content.clone()),
            ),
        );
    }

    #[test]
    fn restores_only_by_id_without_touching_anything_in_the_backup_folder() {
        for format in FORMATS {
            let fx = Fixture::new();
            fx.back_up("legacy", 2, format, Retention::new(2, 0));
            fx.record("gen-a", "record", format);
            let before = snapshot(&fx.folder);

            fx.assert_restores(&id("gen-a"), "record");
            fx.assert_restores(&BackupId::Latest, "legacy");
            assert_eq!(1, fx.layout().get_backups().len());
            assert_eq!(
                Err(Error::CliInvalidBackupId),
                fx.layout().select(&id("gen-b")).map(|_| ())
            );

            // A record's own layout has no notion of a latest backup or a fallback.
            let mut layout = fx.layout().select(&id("gen-a")).unwrap();
            for other in [BackupId::Latest, id("gen-b"), id(SOLO)] {
                assert!(!layout.validate(other.clone()));
                let scan = scan(&mut layout, &other, &[]);
                assert_eq!((None, 0), (scan.backup, scan.found_files.len()));
            }

            assert_eq!(before, snapshot(&fx.folder), "{format:?}");
        }
    }

    #[test]
    fn works_without_legacy_history() {
        let fx = Fixture::new();
        fx.record("gen-a", "record", BackupFormat::Simple);
        fx.assert_restores(&id("gen-a"), "record");
        assert_eq!(None, fx.layout().find_by_id(&BackupId::Latest));
        assert!(!fx.folder.joined("mapping.yaml").exists());
    }

    #[test]
    fn records_with_the_same_timestamp_and_inner_name_are_independent() {
        for format in FORMATS {
            let fx = Fixture::new();
            fx.record("gen-a", "from a", format);
            fx.record("gen-b", "from b", format);
            fx.assert_restores(&id("gen-a"), "from a");
            fx.assert_restores(&id("gen-b"), "from b");
        }
    }

    #[test]
    fn records_can_use_conflicting_drive_mappings() {
        for format in FORMATS {
            let fx = Fixture::new();
            let target = fx.root.joined("target");
            // The same folder name stands for a different drive in each record.
            for (id, drive) in [("gen-a", "Q:"), ("gen-b", "R:")] {
                fx.record_in(
                    &fx.folder.joined(id),
                    id,
                    &[(format!("{drive}/save.dat"), id)],
                    btree_map! { s("drive-0"): s(drive) },
                    format,
                );
            }
            let redirects = ["Q", "R"].map(|drive| RedirectConfig {
                kind: RedirectKind::Restore,
                source: StrictPath::new(format!("{drive}:/")),
                target: target.joined(drive),
            });

            for name in ["gen-a", "gen-b"] {
                fx.restore(&id(name), &redirects);
            }
            assert_eq!(Some(s("gen-a")), target.joined("Q/save.dat").read());
            assert_eq!(Some(s("gen-b")), target.joined("R/save.dat").read());
        }
    }

    #[test]
    fn rejects_truncated_records_at_every_length() {
        let fx = Fixture::new();
        let folder = fx.folder.joined("gen-a");
        let other = fx.root.joined("saves/z.dat");
        let files = [(fx.save.render(), "one"), (other.render(), "two")];
        fx.record_in(&folder, "gen-a", &files, fx.drives(), BackupFormat::Simple);

        for name in ["mapping.yaml", MANIFEST] {
            let file = folder.joined(name);
            let content = file.read().unwrap();
            // Without the final newline, a manifest still has all of its data.
            for length in 0..content.trim_end().len() {
                write(&file, &content[..length]);
                fx.rejection("gen-a");
            }
            file.remove().unwrap();
            fx.rejection("gen-a");
            write(&file, &content);
        }
        assert_eq!(2, fx.restore(&id("gen-a"), &[]).found_files.len());

        // For reference: this is why it's not enough to parse the mapping.
        let content = folder.joined("mapping.yaml").read().unwrap();
        let truncated = &content[..content.find(&other.render()).unwrap()];
        let parsed = IndividualMapping::load_from_string(truncated.trim_end_matches([' ', '"', '?'])).unwrap();
        assert_eq!(1, parsed.backups[0].files.len());
    }

    #[test]
    fn rejects_damaged_content() {
        for format in FORMATS {
            let fx = Fixture::new();
            let folder = fx.record("gen-a", "content", format);
            let stored = match format {
                BackupFormat::Simple => fx
                    .layout()
                    .select(&id("gen-a"))
                    .unwrap()
                    .mapping
                    .game_file_immutable(&folder, &fx.save, SOLO)
                    .unwrap(),
                BackupFormat::Zip => folder.joined("backup-20260101T000000Z.zip"),
            }
            .as_std_path_buf()
            .unwrap();
            let good = std::fs::read(&stored).unwrap();

            let position = good.windows(7).position(|x| x == b"content").unwrap();
            let mut same_size = good.clone();
            same_size[position] ^= 1;

            // Selected before the damage occurs.
            let mut layout = fx.layout().select(&id("gen-a")).unwrap();
            write(&fx.save, "live");
            let scan = scan(&mut layout, &id("gen-a"), &[]);

            for bad in [&same_size, &good[..good.len() - 1].to_vec()] {
                std::fs::write(&stored, bad).unwrap();
                fx.rejection("gen-a");
                assert!(!layout.validate(id("gen-a")));
                assert!(layout.restore(&scan, &Default::default()).discarded);
                assert_eq!(Some(s("live")), fx.save.read());
            }

            std::fs::remove_file(&stored).unwrap();
            fx.rejection("gen-a");
            std::fs::write(&stored, &good).unwrap();
            fx.assert_restores(&id("gen-a"), "content");
        }
    }

    #[test]
    fn rejects_zip_with_consistent_metadata_but_different_content() {
        let fx = Fixture::new();
        let folder = fx.record("gen-a", "content", BackupFormat::Zip);
        let other = fx.record("gen-b", "CONTENT", BackupFormat::Zip);
        // Unlike flipping a byte, this has a correct CRC.
        let name = "backup-20260101T000000Z.zip";
        std::fs::copy(
            other.joined(name).as_std_path_buf().unwrap(),
            folder.joined(name).as_std_path_buf().unwrap(),
        )
        .unwrap();
        assert!(fx.rejection("gen-a").contains("checksum mismatch"));
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinks_even_if_the_content_matches() {
        for (format, links) in [
            (
                BackupFormat::Simple,
                vec![MANIFEST, "mapping.yaml", "drive-0", "<save>"],
            ),
            (
                BackupFormat::Zip,
                vec![MANIFEST, "mapping.yaml", "backup-20260101T000000Z.zip"],
            ),
        ] {
            for link in links {
                let fx = Fixture::new();
                let folder = fx.record("gen-a", "content", format);
                fx.record("gen-b", "sibling", format);
                let path = match link {
                    "<save>" => format!("drive-0/{}", fx.save.split_drive().unwrap().1),
                    link => s(link),
                };
                let inside = folder.as_std_path_buf().unwrap().join(path);
                let outside = fx.root.as_std_path_buf().unwrap().join("outside");
                std::fs::rename(&inside, &outside).unwrap();
                std::os::unix::fs::symlink(&outside, &inside).unwrap();

                let why = fx.rejection("gen-a");
                assert!(why.contains("symbolic links"), "{link}: {why}");
                // An unusable record doesn't affect others.
                fx.assert_restores(&id("gen-b"), "sibling");
            }
        }
    }

    #[test]
    fn lists_usable_records_separately_from_legacy_history() {
        for format in FORMATS {
            let fx = Fixture::new();
            fx.back_up("legacy", 2, format, Retention::new(2, 0));
            assert!(fx.layout().list_records().is_empty());

            fx.record("gen-b", "b", format);
            fx.record("gen-a", "a", format);
            // An identical copy isn't another backup.
            let files = [(fx.save.render(), "a")];
            fx.record_in(&fx.folder.joined("gen-a copy"), "gen-a", &files, fx.drives(), format);
            // Neither incomplete nor ambiguous records can be restored.
            write(&fx.record("gen-c", "c", format).joined("mapping.yaml"), "");
            write(&fx.record("gen-d", "d", format).joined(MANIFEST), "");
            fx.record("gen-e", "e", format);
            let files = [(fx.save.render(), "E")];
            fx.record_in(&fx.folder.joined("gen-e copy"), "gen-e", &files, fx.drives(), format);
            let before = snapshot(&fx.folder);

            let records = fx.layout().list_records();
            assert_eq!(
                vec![(id("gen-a"), when(1)), (id("gen-b"), when(1))],
                records.iter().map(|x| (x.id(), *x.when())).collect::<Vec<_>>()
            );
            for record in records {
                assert!(fx.layout().select(&record.id()).unwrap().is_record());
            }
            assert_eq!(1, fx.layout().get_backups().len());
            assert_eq!(before, snapshot(&fx.folder));
        }
    }

    #[test]
    fn checks_registry_content() {
        let fx = Fixture::new();
        let folder = fx.folder.joined("gen-a");
        let content = "Windows Registry Editor Version 5.00\n";
        let mapping = IndividualMapping {
            name: s(GAME),
            backups: VecDeque::from([FullBackup {
                name: s(SOLO),
                registry: IndividualMappingRegistry {
                    hash: Some(sha1(s(content))),
                },
                ..Default::default()
            }]),
            ..Default::default()
        };
        publish(&folder, "gen-a", &mapping);
        fx.rejection("gen-a");
        write(&folder.joined("registry.reg"), &content.replace('5', "6"));
        fx.rejection("gen-a");
        write(&folder.joined("registry.reg"), content);
        assert!(fx.layout().select(&id("gen-a")).is_ok());
    }

    #[test]
    fn duplicate_ids_must_have_the_same_content() {
        let fx = Fixture::new();
        let original = fx.record("gen-a", "content", BackupFormat::Simple);
        let copy = fx.folder.joined("gen-a (conflicted copy)");
        let record = |content| {
            let files = [(fx.save.render(), content)];
            fx.record_in(&copy, "gen-a", &files, fx.drives(), BackupFormat::Simple);
        };

        record("another");
        assert!(fx.rejection("gen-a").contains("different contents"));

        // Identical copies are fine, even if only one of them is intact.
        record("content");
        fx.assert_restores(&id("gen-a"), "content");
        original.joined("drive-0").remove().unwrap();
        fx.assert_restores(&id("gen-a"), "content");

        // We can't tell whether an unreadable record had the same content.
        write(&original.joined(MANIFEST), "");
        fx.rejection("gen-a");
    }

    #[test]
    fn rejects_unsupported_manifests() {
        let fx = Fixture::new();
        let manifest = fx.record("gen-a", "content", BackupFormat::Simple).joined(MANIFEST);
        let good = manifest.read().unwrap();

        for (old, new, expected) in [
            ("formatVersion: 1", "formatVersion: 2", "unsupported format version 2"),
            ("formatVersion: 1\n", "", "formatVersion"),
            ("id: gen-a\n", "", "id"),
            ("game: game", "game: Another", "belongs to another game"),
        ] {
            assert!(good.contains(old));
            write(&manifest, &good.replace(old, new));
            let why = fx.rejection("gen-a");
            assert!(why.contains(expected), "{why}");
        }

        // The folder name alone doesn't identify a record.
        write(&manifest, &good.replace("id: gen-a", "id: gen-b"));
        assert_eq!(
            Err(Error::CliInvalidBackupId),
            fx.layout().select(&id("gen-a")).map(|_| ())
        );
    }

    #[test]
    fn rejects_mappings_that_are_not_one_self_contained_full_backup() {
        type Change = fn(&mut IndividualMapping);
        let changes: &[(&str, Change)] = &[
            ("another game", |x| x.name = s("Another")),
            ("exactly one", |x| x.backups.clear()),
            ("exactly one", |x| x.backups.push_back(x.backups[0].clone())),
            ("differential", |x| x.backups[0].children.push_back(Default::default())),
            ("empty", |x| x.backups[0].files.clear()),
            ("invalid backup name", |x| x.backups[0].name = s("../gen-b")),
            ("same drive", |x| {
                let drive = x.drives["drive-0"].clone();
                x.drives.insert(s("drive-1"), drive);
            }),
            ("invalid drive folder", |x| {
                x.drives.insert(s("../drive-1"), s("Q:"));
            }),
            ("no folder for drive", |x| x.drives.clear()),
            ("invalid file path", |x| {
                x.backups[0].files.insert(s("relative"), Default::default());
            }),
            ("invalid file path", |x| {
                x.backups[0].files.insert(s("/a/../../b"), Default::default());
            }),
        ];

        let fx = Fixture::new();
        let folder = fx.record("gen-a", "content", BackupFormat::Simple);
        let good = IndividualMapping::load(&folder.joined("mapping.yaml")).unwrap();
        for (expected, change) in changes {
            let mut mapping = good.clone();
            change(&mut mapping);
            publish(&folder, "gen-a", &mapping);
            // Keep the manifest valid to isolate the mapping's own problems.
            let manifest = folder.joined(MANIFEST);
            write(
                &manifest,
                &manifest.read().unwrap().replace("game: Another", "game: game"),
            );
            let why = fx.rejection("gen-a");
            assert!(why.contains(expected), "{expected}: {why}");
        }
    }

    #[test]
    fn a_selected_record_cannot_be_changed_like_legacy_history() {
        let fx = Fixture::new();
        fx.record("gen-a", "record", BackupFormat::Simple);
        let before = snapshot(&fx.folder);
        let refused = Err(Error::BackupRecordIsReadOnly { id: s("gen-a") });

        let mut record = fx.layout().select(&id("gen-a")).unwrap();
        assert_eq!(
            refused,
            record.save_backup_edit(&id("gen-a"), Some(true), Some("comment"))
        );
        record.set_backup_locked(&id("gen-a"), true);
        record.set_backup_comment(&BackupId::Latest, "comment");
        assert!(!record.mapping.backups[0].locked);
        assert_eq!(None, record.mapping.backups[0].comment);
        assert_eq!(refused, record.save());
        assert_eq!(Ok(()), record.migrate_backups(true));
        assert!(matches!(
            record.mapping_error_before_backup(),
            Some(Error::BackupRecordIsReadOnly { .. })
        ));

        assert_eq!(before, snapshot(&fx.folder));
    }

    #[test]
    fn can_edit_lock_and_comment_without_changing_the_backup() {
        for format in FORMATS {
            let fx = Fixture::new();
            fx.back_up("legacy", 2, format, Retention::new(2, 0));
            let folder = fx.record("gen-a", "record", format);
            let mut before = snapshot(&fx.folder);
            let edited = || {
                let record = fx.layout().list_records().remove(0);
                (record.locked(), record.comment().cloned())
            };

            // This also goes through the method used by the GUI.
            let comment = "multi\nline: # comment";
            fx.layout()
                .save_backup_edit(&id("gen-a"), Some(true), Some(comment))
                .unwrap();
            assert_eq!((true, Some(s(comment))), edited());
            assert_eq!(Ok(true), fx.layout().edit_record(&id("gen-a"), None, Some("")));
            assert_eq!((true, None), edited());
            fx.assert_restores(&id("gen-a"), "record");

            for other in [BackupId::Latest, id("gen-b"), id("backup-1")] {
                assert_eq!(Ok(false), fx.layout().edit_record(&other, Some(true), None));
            }

            // Only the manifest changed.
            let mut after = snapshot(&fx.folder);
            let manifest = folder.joined(MANIFEST).as_std_path_buf().unwrap();
            assert_ne!(before.remove(&manifest), after.remove(&manifest));
            assert_eq!(before, after);
        }
    }

    #[test]
    fn copies_with_different_edits_are_merged() {
        let fx = Fixture::new();
        let original = fx.record("gen-a", "content", BackupFormat::Simple);
        let copy = fx.folder.joined("gen-a copy");
        let files = [(fx.save.render(), "content")];
        fx.record_in(&copy, "gen-a", &files, fx.drives(), BackupFormat::Simple);
        let edit = |folder: &StrictPath, locked, comment: Option<&str>| {
            let mut manifest = RecordManifest::load(folder).unwrap();
            manifest.locked = locked;
            manifest.comment = comment.map(s);
            manifest.save(folder).unwrap();
        };
        let edits = || {
            let records = fx.layout().list_records();
            assert_eq!(1, records.len());
            (records[0].locked(), records[0].comment().cloned())
        };

        edit(&original, false, Some("ours"));
        edit(&copy, true, Some("theirs"));
        assert_eq!((true, Some(s("ours / theirs"))), edits());
        fx.assert_restores(&id("gen-a"), "content");

        edit(&original, false, None);
        assert_eq!((true, Some(s("theirs"))), edits());

        // An edit applies to every copy.
        fx.layout()
            .edit_record(&id("gen-a"), Some(false), Some("resolved"))
            .unwrap();
        assert_eq!((false, Some(s("resolved"))), edits());
        assert_eq!(
            RecordManifest::load(&original).unwrap(),
            RecordManifest::load(&copy).unwrap()
        );
    }

    #[test]
    fn creates_independent_records_at_the_same_time() {
        for format in FORMATS {
            let fx = Fixture::new();
            fx.back_up("legacy", 2, format, Retention::new(1, 0));
            let before = snapshot(&fx.folder);

            let ids = ["level 15", "level 12"].map(|content| {
                let known = fx.layout().list_records();
                assert!(fx.create(content, format).unwrap().successful());
                let records = fx.layout().list_records();
                let new = records.into_iter().find(|x| !known.contains(x)).unwrap();
                assert_eq!(&when(3), new.when());
                new.id()
            });
            assert_ne!(ids[0], ids[1]);
            fx.assert_restores(&ids[0], "level 15");
            fx.assert_restores(&ids[1], "level 12");
            fx.assert_restores(&BackupId::Latest, "legacy");

            // Nothing else changed, and there are no leftovers.
            let mut after = snapshot(&fx.folder);
            after.retain(|path, _| !path.to_string_lossy().contains(PREFIX));
            assert_eq!(before, after);
        }
    }

    #[test]
    fn a_created_record_can_be_copied_to_another_computer() {
        for format in FORMATS {
            let (desktop, laptop) = (Fixture::new(), Fixture::new());
            desktop.create("desktop", format).unwrap();
            laptop.back_up("laptop", 2, format, Retention::new(1, 0));
            let mapping = laptop.folder.joined("mapping.yaml").read();

            let record = desktop.layout().list_records().remove(0);
            for (path, content) in snapshot(&desktop.folder.joined(record.name())) {
                let relative = path.strip_prefix(desktop.folder.as_std_path_buf().unwrap()).unwrap();
                let target = laptop.folder.as_std_path_buf().unwrap().join(relative);
                match content {
                    None => std::fs::create_dir_all(target).unwrap(),
                    Some(content) => std::fs::write(target, content).unwrap(),
                }
            }

            let redirect = RedirectConfig {
                kind: RedirectKind::Restore,
                source: desktop.root.clone(),
                target: laptop.root.clone(),
            };
            laptop.restore(&record.id(), &[redirect]);
            assert_eq!(Some(s("desktop")), laptop.save.read());
            assert_eq!(mapping, laptop.folder.joined("mapping.yaml").read());
        }
    }

    #[test]
    fn records_describe_what_was_stored_rather_than_what_was_scanned() {
        for format in FORMATS {
            let fx = Fixture::new();
            write(&fx.save, "scanned");
            let scan = fx.scan();
            write(&fx.save, "changed afterward");
            fx.layout()
                .create_record(&scan, &when(3), &formats(format), false)
                .unwrap();
            let record = fx.layout().list_records().remove(0);
            fx.assert_restores(&record.id(), "changed afterward");
        }
    }

    #[test]
    fn does_not_publish_an_incomplete_record() {
        for format in FORMATS {
            let fx = Fixture::new();
            fx.record("gen-a", "record", format);
            let before = snapshot(&fx.folder);

            write(&fx.save, "content");
            let scan = fx.scan();
            fx.save.remove().unwrap();
            let info = fx
                .layout()
                .create_record(&scan, &when(3), &formats(format), false)
                .unwrap();
            assert!(info.discarded && !info.successful());
            assert_eq!(before, snapshot(&fx.folder));
        }
    }

    #[test]
    fn removes_only_stale_staging_folders() {
        let fx = Fixture::new();
        fx.record("gen-a", "record", BackupFormat::Simple);
        let folder = fx.folder.as_std_path_buf().unwrap();
        let stale = std::time::SystemTime::now() - STALE_STAGING_AGE * 2;
        for (name, old) in [
            (".ludusavi-tmp-old", true),
            (".ludusavi-tmp-new", false),
            ("unrelated", true),
            ("gen-a", true),
        ] {
            write(&fx.folder.joined(name).joined("file"), "content");
            if old {
                filetime::set_file_mtime(folder.join(name), stale.into()).unwrap();
            }
        }

        fx.create("content", BackupFormat::Simple).unwrap();
        assert!(!folder.join(".ludusavi-tmp-old").exists());
        assert!(folder.join(".ludusavi-tmp-new").exists());
        assert!(folder.join("unrelated").exists());
        assert!(folder.join("gen-a").exists());
    }

    #[test]
    fn compares_new_records_to_the_newest_intact_one() {
        let fx = Fixture::new();
        let layout = || BackupLayout::new(fx.root.joined("backups"));
        let latest = || {
            layout()
                .latest_record(GAME, &[], false, &Default::default(), false, None)
                .map(|x| x.scan.found_files.into_values().next().unwrap().hash)
        };

        fx.back_up("legacy", 2, BackupFormat::Simple, Retention::default());
        assert_eq!(None, latest());
        let record = fx.record("gen-a", "record", BackupFormat::Zip);
        assert_eq!(Some(sha1(s("record"))), latest());
        write(&record.joined("backup-20260101T000000Z.zip"), "damaged");
        assert_eq!(None, latest());
    }

    #[test]
    fn recognizes_and_validates_games_that_only_have_records() {
        let fx = Fixture::new();
        // The folder name isn't necessarily the game's name.
        let folder = fx.root.joined("backups/renamed");
        let record = folder.joined("gen-a");
        let files = [(fx.save.render(), "content")];
        fx.record_in(&record, "gen-a", &files, fx.drives(), BackupFormat::Simple);

        let layout = || BackupLayout::new(fx.root.joined("backups"));
        assert_eq!(vec![s(GAME)], layout().restorable_games());
        assert_eq!(1, layout().game_layout(GAME).list_records().len());
        assert!(layout().validate_game(GAME, BackupId::Latest));
        record.joined("drive-0").remove().unwrap();
        assert!(!layout().validate_game(GAME, BackupId::Latest));
    }

    #[test]
    fn a_broken_legacy_history_does_not_hide_records() {
        for content in [None, Some("invalid: [")] {
            let fx = Fixture::new();
            fx.back_up("legacy", 1, BackupFormat::Simple, Retention::default());
            fx.record("gen-a", "record", BackupFormat::Simple);
            let mapping = fx.folder.joined("mapping.yaml");
            mapping.remove().unwrap();
            if let Some(content) = content {
                write(&mapping, content);
            }

            let layout = BackupLayout::new(fx.root.joined("backups"));
            assert!(layout.restorable_game_set().contains(GAME));
            assert!(layout.validate_game(GAME, BackupId::Named(s("gen-a"))));
            assert!(!layout.validate_game(GAME, BackupId::Latest));
            assert_eq!(1, fx.layout().list_records().len());
            assert!(fx.layout().select(&BackupId::Named(s("gen-a"))).is_ok());
        }
    }

    #[test]
    fn records_survive_later_legacy_backups() {
        for format in FORMATS {
            // The first limit reuses the special `.` backup in the simple format.
            for limit in [1, 2] {
                let fx = Fixture::new();
                fx.record("gen-a", "record", format);
                let before = snapshot(&fx.folder.joined("gen-a"));
                for (day, content) in [(2, "v2"), (3, "v3"), (4, "v4")] {
                    fx.back_up(content, day, format, Retention::new(limit, 0));
                }

                assert_eq!(before, snapshot(&fx.folder.joined("gen-a")));
                let mapping = fx.folder.joined("mapping.yaml").read().unwrap();
                assert!(!mapping.contains(PREFIX), "{mapping}");
                assert_eq!(limit as usize, fx.layout().get_backups().len());
                fx.assert_restores(&BackupId::Latest, "v4");
                fx.assert_restores(&id("gen-a"), "record");
            }
        }
    }
}
