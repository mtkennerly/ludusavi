//! Smart cloud sync: a per-game, two-way sync between the local backup folder
//! and the cloud folder.
//!
//! Each game folder is one unit. The newest `when` in its `mapping.yaml`
//! (across full and differential backups) is that game's version.
//!
//! | Situation                                         | Action                 |
//! |---------------------------------------------------|------------------------|
//! | Game only on this PC                              | upload                 |
//! | Game only in the cloud                            | download               |
//! | Same version on both sides                        | nothing                |
//! | Only this PC's version changed since last sync    | upload                 |
//! | Only the cloud's version changed since last sync  | download               |
//! | Both changed, or they differ and there's no history | conflict: user picks (default: newer) |
//!
//! A game missing on one side is never deleted from the other side,
//! and only the chosen game's folder is replaced.
//! The last synced version of each game is kept in `smart-sync.yaml` in the app folder.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};

use crate::{
    cloud::validate_cloud_config,
    lang::TRANSLATOR,
    prelude::{CommandError, Privacy, StrictPath, SyncDirection, app_dir, run_command},
    resource::config::Config,
    scan::layout::IndividualMapping,
};

pub type When = DateTime<Utc>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    Upload,
    Download,
    InSync,
    Conflict,
    Skip,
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    /// Folder name inside the backup folder (and the cloud folder).
    pub folder: String,
    /// Game title from `mapping.yaml`.
    pub name: String,
    pub local: Option<When>,
    pub cloud: Option<When>,
    pub reason: Reason,
    /// The planned action. Stays `Conflict` for conflicts; see `choice`.
    pub planned: Action,
    /// For conflicts: what the user picked (defaults to the newer side).
    pub choice: Option<Choice>,
    pub status: Status,
}

impl Item {
    /// What will actually be done.
    pub fn action(&self) -> Action {
        match (self.planned, self.choice) {
            (Action::Conflict, Some(choice)) => choice.action(),
            (planned, _) => planned,
        }
    }

    pub fn newer(&self) -> Choice {
        match (self.local, self.cloud) {
            (Some(l), Some(c)) if c > l => Choice::Cloud,
            (None, Some(_)) => Choice::Cloud,
            _ => Choice::Local,
        }
    }

    pub fn transfers(&self) -> bool {
        matches!(self.action(), Action::Upload | Action::Download)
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
struct GameInfo {
    name: String,
    when: Option<When>,
}

fn read_mapping(file: &StrictPath, folder: &str) -> Option<GameInfo> {
    // Read it raw (no fallback to file times) so both sides are judged the same way.
    let content = file.try_read().ok()?;
    let mapping = IndividualMapping::load_from_string(&content).ok()?;
    Some(GameInfo {
        name: if mapping.name.is_empty() {
            folder.to_string()
        } else {
            mapping.name.clone()
        },
        when: latest_when(&mapping),
    })
}

fn scan_folder(base: &StrictPath) -> BTreeMap<String, GameInfo> {
    let mut out = BTreeMap::new();
    let Ok(entries) = base.read_dir() else { return out };
    for entry in entries.flatten() {
        if !entry.path().is_dir() {
            continue;
        }
        let folder = entry.file_name().to_string_lossy().to_string();
        let mapping = base.joined(&folder).joined("mapping.yaml");
        if let Some(info) = read_mapping(&mapping, &folder) {
            out.insert(folder, info);
        }
    }
    out
}

// ---------------------------------------------------------------- state

/// Last synced version per game, per (backup folder, cloud folder) pair.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
struct StateFile {
    #[serde(default)]
    pairs: BTreeMap<String, BTreeMap<String, When>>,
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub local: StrictPath,
    pub cloud_path: String,
    pub remote_id: String,
}

impl Target {
    pub fn from_config(config: &Config) -> Result<Self, String> {
        let remote = validate_cloud_config(config, &config.cloud.path).map_err(|e| TRANSLATOR.handle_error(&e))?;
        Ok(Self {
            local: config.backup.path.clone(),
            cloud_path: config.cloud.path.clone(),
            remote_id: remote.id().to_string(),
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

    pub fn cloud_label(&self) -> String {
        format!("{}:{}", self.remote_id, self.cloud_path)
    }

    fn load_state(&self) -> BTreeMap<String, When> {
        load_state_file().pairs.remove(&self.key()).unwrap_or_default()
    }

    fn record(&self, folder: &str, when: Option<When>) {
        let Some(when) = when else { return };
        let mut file = load_state_file();
        file.pairs
            .entry(self.key())
            .or_default()
            .insert(folder.to_string(), when);
        let path = state_path();
        _ = path.create_parent_dir();
        if let Ok(content) = serde_yaml::to_string(&file)
            && let Err(e) = path.write_with_content(&content)
        {
            log::error!("Smart sync: unable to save state: {e:?}");
        }
    }
}

// ---------------------------------------------------------------- rclone

fn remote_path(remote_id: &str, path: &str) -> String {
    // Rclone doesn't allow backslashes in non-local paths.
    format!("{}:{}", remote_id, path.replace('\\', "/"))
}

/// Run Rclone with the user's custom arguments, like the other cloud operations do.
fn rclone(config: &Config, args: &[String]) -> Result<(), CommandError> {
    let mut all = vec![];
    if !config.apps.rclone.arguments.is_empty()
        && let Some(parts) = shlex::split(&config.apps.rclone.arguments)
    {
        all.extend(parts);
    }
    all.extend(args.iter().cloned());
    let all: Vec<_> = all.iter().map(|x| x.as_str()).collect();
    run_command(config.apps.rclone.path.raw(), &all, &[0], Privacy::Public).map(|_| ())
}

/// Copy every game's `mapping.yaml` from the cloud folder into `dest`.
/// A cloud folder that does not exist yet counts as empty.
fn download_mappings(config: &Config, target: &Target, dest: &StrictPath) -> Result<(), CommandError> {
    let args = [
        "copy".to_string(),
        remote_path(&target.remote_id, &target.cloud_path),
        dest.render(),
        "--include=/*/mapping.yaml".to_string(),
    ];
    match rclone(config, &args) {
        Err(CommandError::Exited {
            stderr: Some(stderr), ..
        }) if stderr.contains("directory not found") => Ok(()),
        x => x,
    }
}

/// Make one game's folder on the other side identical to this side.
/// The game's files go first and its `mapping.yaml` last, so an interrupted
/// transfer leaves the old `mapping.yaml` in place and is retried next time.
fn sync_game_folder(
    config: &Config,
    target: &Target,
    folder: &str,
    direction: SyncDirection,
) -> Result<(), CommandError> {
    let local = target.local.joined(folder);
    let cloud = remote_path(&target.remote_id, &target.remote_game_path(folder));
    let (src, dst) = match direction {
        SyncDirection::Upload => (local.render(), cloud),
        SyncDirection::Download => {
            _ = local.create_dirs();
            (cloud, local.render())
        }
    };
    rclone(
        config,
        &[
            "sync".to_string(),
            src.clone(),
            dst.clone(),
            "--exclude=/mapping.yaml".to_string(),
        ],
    )?;
    rclone(
        config,
        &[
            "copyto".to_string(),
            format!("{src}/mapping.yaml"),
            format!("{dst}/mapping.yaml"),
            // Always copy: it is tiny, and its size and time can match the old one.
            "--ignore-times".to_string(),
        ],
    )
}

// ---------------------------------------------------------------- plan

pub fn decide(
    local: Option<When>,
    cloud: Option<When>,
    last: Option<When>,
    both_exist: (bool, bool),
) -> (Action, Reason) {
    match both_exist {
        (true, false) => (Action::Upload, Reason::OnlyLocal),
        (false, true) => (Action::Download, Reason::OnlyCloud),
        _ if local == cloud => (Action::InSync, Reason::Same),
        _ => match last {
            Some(last) if Some(last) == cloud => (Action::Upload, Reason::LocalChanged),
            Some(last) if Some(last) == local => (Action::Download, Reason::CloudChanged),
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
    let target = Target::from_config(config)?;

    let tmp = temp_dir();
    tmp.create_dirs().map_err(|e| format!("{tmp:?}: {e}"))?;
    let fetched = download_mappings(config, &target, &tmp);
    let cloud = scan_folder(&tmp);
    _ = tmp.remove();
    fetched.map_err(|e| format!("{}\n{}", target.cloud_label(), describe_error(&e)))?;

    let local = scan_folder(&target.local);
    let state = target.load_state();

    let folders: BTreeSet<_> = local.keys().chain(cloud.keys()).cloned().collect();
    let mut items: Vec<Item> = folders
        .into_iter()
        .map(|folder| {
            let l = local.get(&folder);
            let c = cloud.get(&folder);
            let lw = l.and_then(|x| x.when);
            let cw = c.and_then(|x| x.when);
            let (planned, reason) = decide(lw, cw, state.get(&folder).copied(), (l.is_some(), c.is_some()));
            let mut item = Item {
                name: l.or(c).map(|x| x.name.clone()).unwrap_or_else(|| folder.clone()),
                folder,
                local: lw,
                cloud: cw,
                reason,
                planned,
                choice: None,
                status: Status::Pending,
            };
            if planned == Action::Conflict {
                item.choice = Some(item.newer());
            }
            item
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

/// Transfer one game and remember its version. Blocking: runs rclone.
pub fn transfer(config: &Config, target: &Target, item: &Item) -> Result<(), String> {
    let direction = match item.action() {
        Action::Upload => SyncDirection::Upload,
        Action::Download => SyncDirection::Download,
        _ => return Ok(()),
    };
    if Target::from_config(config).as_ref() != Ok(target) {
        return Err(TRANSLATOR.smart_sync_settings_changed());
    }
    sync_game_folder(config, target, &item.folder, direction).map_err(|e| describe_error(&e))?;
    target.record(
        &item.folder,
        match direction {
            SyncDirection::Upload => item.local,
            SyncDirection::Download => item.cloud,
        },
    );
    Ok(())
}

/// Remember games that are already the same on both sides.
pub fn record_in_sync(target: &Target, items: &[Item]) {
    let mut file = load_state_file();
    let pair = file.pairs.entry(target.key()).or_default();
    let mut changed = false;
    for item in items.iter().filter(|x| x.planned == Action::InSync) {
        if let Some(when) = item.local
            && pair.get(&item.folder) != Some(&when)
        {
            pair.insert(item.folder.clone(), when);
            changed = true;
        }
    }
    if changed {
        let path = state_path();
        _ = path.create_parent_dir();
        if let Ok(content) = serde_yaml::to_string(&file) {
            _ = path.write_with_content(&content);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn t(day: u32) -> Option<When> {
        Some(Utc.with_ymd_and_hms(2026, 1, day, 0, 0, 0).unwrap())
    }

    #[test]
    fn decisions() {
        assert_eq!(
            decide(t(1), None, None, (true, false)),
            (Action::Upload, Reason::OnlyLocal)
        );
        assert_eq!(
            decide(None, t(1), None, (false, true)),
            (Action::Download, Reason::OnlyCloud)
        );
        assert_eq!(decide(t(1), t(1), None, (true, true)), (Action::InSync, Reason::Same));
        assert_eq!(
            decide(t(2), t(1), t(1), (true, true)),
            (Action::Upload, Reason::LocalChanged)
        );
        assert_eq!(
            decide(t(1), t(2), t(1), (true, true)),
            (Action::Download, Reason::CloudChanged)
        );
        // An older local backup made after the last sync is still a local change.
        assert_eq!(
            decide(t(3), t(1), t(1), (true, true)),
            (Action::Upload, Reason::LocalChanged)
        );
        assert_eq!(
            decide(t(2), t(3), t(1), (true, true)),
            (Action::Conflict, Reason::BothChanged)
        );
        assert_eq!(
            decide(t(2), t(3), None, (true, true)),
            (Action::Conflict, Reason::NoHistory)
        );
    }

    #[test]
    fn conflict_defaults_to_newer() {
        let mut item = Item {
            folder: "x".into(),
            name: "x".into(),
            local: t(2),
            cloud: t(3),
            reason: Reason::NoHistory,
            planned: Action::Conflict,
            choice: None,
            status: Status::Pending,
        };
        item.choice = Some(item.newer());
        assert_eq!(item.action(), Action::Download);
        item.local = t(4);
        assert_eq!(item.newer(), Choice::Local);
    }

    /// End-to-end through real rclone. Run with:
    /// `cargo test --release --lib smart_sync::tests::end_to_end -- --ignored --nocapture`
    /// Env: SMART_SYNC_TEST_REMOTE (default `:local`), SMART_SYNC_TEST_CLOUD (default: a temp folder),
    /// SMART_SYNC_TEST_RCLONE (default `rclone`). The cloud folder is purged at the end.
    #[test]
    #[ignore]
    fn end_to_end() {
        use crate::cloud::Remote;
        use std::process::Command;

        let base = std::env::temp_dir().join(format!("smart-sync-e2e-{}", std::process::id()));
        let local = base.join("local");
        let seed = base.join("seed");
        std::fs::create_dir_all(&local).unwrap();
        std::fs::create_dir_all(&seed).unwrap();
        *crate::prelude::CONFIG_DIR.lock().unwrap() = Some(base.join("app"));

        let remote_id = std::env::var("SMART_SYNC_TEST_REMOTE").unwrap_or(":local".to_string());
        let cloud_path =
            std::env::var("SMART_SYNC_TEST_CLOUD").unwrap_or(base.join("cloud").to_string_lossy().to_string());
        let rclone_bin = std::env::var("SMART_SYNC_TEST_RCLONE").unwrap_or("rclone".to_string());
        let cloud_url = format!("{remote_id}:{cloud_path}");
        let rclone = |args: &[&str]| {
            let out = Command::new(&rclone_bin).args(args).output().unwrap();
            assert!(
                out.status.success(),
                "rclone {args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).to_string()
        };

        // Each side's files get their own modification time, as backups made on different PCs would.
        let game = |root: &std::path::Path, name: &str, day: u32, content: &str| {
            let mtime = std::time::UNIX_EPOCH
                + std::time::Duration::from_secs(1_767_225_600 + day as u64 * 86_400 + root.as_os_str().len() as u64);
            let dir = root.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("mapping.yaml"),
                format!(
                    "---\nname: {name}\ndrives:\n  drive-0: \"\"\nbackups:\n  - name: \".\"\n    when: \"2026-01-{day:02}T00:00:00Z\"\n    os: linux\n    files:\n      /saves/{name}.sav:\n        hash: x\n        size: 1\n"
                ),
            )
            .unwrap();
            std::fs::write(dir.join("save.dat"), content).unwrap();
            for file in ["mapping.yaml", "save.dat"] {
                std::fs::File::options()
                    .write(true)
                    .open(dir.join(file))
                    .unwrap()
                    .set_modified(mtime)
                    .unwrap();
            }
        };

        // This PC.
        game(&local, "A", 1, "A-local");
        game(&local, "C", 1, "C-same");
        game(&local, "D", 2, "D-local-v2");
        game(&local, "E", 1, "E-local-v1");
        game(&local, "F", 2, "F-local");
        game(&local, "G", 3, "G-local");
        // Cloud.
        game(&seed, "B", 1, "B-cloud");
        game(&seed, "C", 1, "C-same");
        game(&seed, "D", 1, "D-cloud-v1");
        std::fs::write(seed.join("D").join("stale.dat"), "old").unwrap();
        game(&seed, "E", 2, "E-cloud-v2");
        game(&seed, "F", 3, "F-cloud");
        game(&seed, "G", 2, "G-cloud");
        rclone(&["copy", seed.to_str().unwrap(), &cloud_url]);

        let mut config = Config::default();
        config.apps.rclone.path = StrictPath::new(rclone_bin.clone());
        config.cloud.remote = Some(Remote::Custom { id: remote_id.clone() });
        config.cloud.path = cloud_path.clone();
        config.backup.path = StrictPath::from(local.clone());

        // History: D, E and G were last synced at day 1.
        let target = Target::from_config(&config).unwrap();
        for f in ["D", "E", "G"] {
            target.record(f, t(1));
        }

        let (target, mut items) = plan(&config).unwrap();
        let get = |items: &[Item], f: &str| items.iter().find(|x| x.folder == f).unwrap().clone();
        let expect = [
            ("A", Action::Upload, Reason::OnlyLocal),
            ("B", Action::Download, Reason::OnlyCloud),
            ("C", Action::InSync, Reason::Same),
            ("D", Action::Upload, Reason::LocalChanged),
            ("E", Action::Download, Reason::CloudChanged),
            ("F", Action::Download, Reason::NoHistory),
            ("G", Action::Upload, Reason::BothChanged),
        ];
        for (f, action, reason) in expect {
            let item = get(&items, f);
            assert_eq!((item.action(), item.reason), (action, reason), "{f}");
        }
        // The user keeps the cloud's (older) copy of G.
        items.iter_mut().find(|x| x.folder == "G").unwrap().choice = Some(Choice::Cloud);

        record_in_sync(&target, &items);
        for item in items.iter().filter(|x| x.transfers()) {
            transfer(&config, &target, item).unwrap();
        }

        let cloud_file = |f: &str, file: &str| rclone(&["cat", &format!("{cloud_url}/{f}/{file}")]);
        let local_file = |f: &str| std::fs::read_to_string(local.join(f).join("save.dat")).unwrap();
        assert_eq!(cloud_file("A", "save.dat"), "A-local");
        assert_eq!(local_file("B"), "B-cloud");
        assert_eq!(cloud_file("D", "save.dat"), "D-local-v2");
        let d_listing = rclone(&["lsf", &format!("{cloud_url}/D")]);
        assert!(
            !d_listing.contains("stale.dat"),
            "D in the cloud should match this PC: {d_listing}"
        );
        assert_eq!(local_file("E"), "E-cloud-v2");
        assert_eq!(local_file("F"), "F-cloud");
        assert_eq!(local_file("G"), "G-cloud");
        println!("transfers ok");

        // A second run finds nothing to do.
        let (_, again) = plan(&config).unwrap();
        for item in &again {
            assert_eq!(item.action(), Action::InSync, "{} second run", item.folder);
        }
        println!("second run in sync ok");

        // Deleting a game on this PC never deletes it from the cloud: it's offered for download.
        std::fs::remove_dir_all(local.join("A")).unwrap();
        let (_, after_delete) = plan(&config).unwrap();
        assert_eq!(get(&after_delete, "A").action(), Action::Download);
        assert_eq!(cloud_file("A", "save.dat"), "A-local");
        println!("local delete keeps cloud copy ok");

        // Back up a game again on this PC: only that game is uploaded.
        game(&local, "C", 5, "C-local-v5");
        let (_, after_backup) = plan(&config).unwrap();
        assert_eq!(get(&after_backup, "C").action(), Action::Upload);
        assert_eq!(
            after_backup.iter().filter(|x| x.transfers()).count(),
            2,
            "only A (missing here) and C should transfer"
        );
        println!("single-game change ok");

        rclone(&["purge", &cloud_url]);
        _ = std::fs::remove_dir_all(&base);
    }
}
