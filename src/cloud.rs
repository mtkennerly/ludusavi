use std::{
    collections::VecDeque,
    io::{BufRead, BufReader},
    sync::mpsc,
    time::Duration,
};

use crate::{
    lang::TRANSLATOR,
    prelude::{CommandError, CommandOutput, Error, Finality, Privacy, StrictPath, SyncDirection, run_command},
    resource::config::{App, Config},
    scan::{BackupId, BackupInfo, OperationStepDecision, ScanChange, ScanInfo, layout::BackupLayout},
};

pub fn validate_cloud_config(config: &Config, cloud_path: &str) -> Result<Remote, Error> {
    if !config.apps.rclone.is_valid() {
        return Err(Error::RcloneUnavailable);
    }
    let Some(remote) = config.cloud.remote.clone() else {
        return Err(Error::CloudNotConfigured);
    };
    validate_cloud_path(cloud_path)?;
    Ok(remote)
}

pub fn validate_cloud_path(path: &str) -> Result<(), Error> {
    if path.is_empty() || path == "/" {
        Err(Error::CloudPathInvalid)
    } else {
        Ok(())
    }
}

pub fn should_upload_after_backup(
    layout: &BackupLayout,
    scan_info: &ScanInfo,
    backup_info: Option<&BackupInfo>,
    decision: &OperationStepDecision,
    even_if_unchanged: bool,
) -> bool {
    match backup_info {
        Some(backup_info) => scan_info.needs_cloud_sync(backup_info),
        None => {
            even_if_unchanged
                && *decision == OperationStepDecision::Processed
                && !scan_info.all_ignored()
                && scan_info.overall_change() == ScanChange::Same
                && layout.validate_game(&scan_info.game_name, BackupId::Latest)
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct CloudChange {
    pub path: String,
    pub change: ScanChange,
}

impl CloudChange {
    /// Self-contained backups are only ever added to the other side,
    /// so it's not a conflict if one side doesn't have them yet.
    pub fn can_conflict(&self) -> bool {
        !self
            .path
            .split('/')
            .nth(1)
            .is_some_and(|x| x.starts_with(BackupLayout::RECORD_PREFIX))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum RcloneProcessEvent {
    Progress { current: f32, max: f32 },
    Change(CloudChange),
}

/// Failed syncs can repeat errors for each file and retry, so only keep the latest lines.
const MAX_DIAGNOSTICS: usize = 20;

/// Handle a limited number of events at a time, so that the GUI stays responsive.
const MAX_EVENTS_PER_CHECK: usize = 10;

/// Rclone normally exits immediately when killed, but don't wait forever if it can't.
const KILL_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SyncPass {
    Everything,
    ExceptRecords,
    OnlyRecords,
}

#[derive(Debug)]
pub struct RcloneProcess {
    program: String,
    args: Vec<String>,
    /// Arguments for another command to run after this one succeeds.
    next: Option<Vec<String>>,
    child: std::process::Child,
    /// Rclone's output is read on another thread, so waiting for it never delays cancellation.
    events: mpsc::Receiver<RcloneProcessEvent>,
    /// Drains stdout concurrently so large stdout output cannot deadlock the child process.
    stdout_reader: Option<std::thread::JoinHandle<VecDeque<String>>>,
    /// Returns the retained warnings and errors once Rclone closes its output.
    reader: Option<std::thread::JoinHandle<VecDeque<String>>>,
    output_closed: bool,
    kill_attempted: bool,
}

impl RcloneProcess {
    pub fn launch(program: String, args: Vec<String>) -> Result<Self, CommandError> {
        let mut command = std::process::Command::new(&program);
        command
            .args(&args)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());

        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(windows::Win32::System::Threading::CREATE_NO_WINDOW.0);
        }

        log::debug!("Running command: {} {:?}", program, args);

        let mut child = command.spawn().map_err(|e| {
            let e = CommandError::Launched {
                program: program.clone(),
                args: args.clone(),
                raw: e.to_string(),
            };
            log::error!("Rclone failed: {e:?}");
            e
        })?;

        let (sender, events) = mpsc::channel();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let mut process = Self {
            program,
            args,
            next: None,
            child,
            events,
            stdout_reader: None,
            reader: None,
            output_closed: false,
            kill_attempted: false,
        };
        // If either thread can't start, dropping the process stops Rclone.
        process.stdout_reader =
            stdout.map(|stdout| std::thread::spawn(move || Self::read_stdout(BufReader::new(stdout))));
        process.reader =
            stderr.map(|stderr| std::thread::spawn(move || Self::read_events(BufReader::new(stderr), &sender)));
        Ok(process)
    }

    /// Get new events, waiting up to `timeout` for the first one.
    pub fn events(&mut self, timeout: Duration) -> Vec<RcloneProcessEvent> {
        if self.output_closed {
            // Rclone is about to exit, so avoid checking again immediately.
            if !timeout.is_zero() {
                std::thread::sleep(timeout);
            }
            return vec![];
        }

        let mut events = vec![];
        let first = if timeout.is_zero() {
            self.events.try_recv().map_err(|e| match e {
                mpsc::TryRecvError::Empty => mpsc::RecvTimeoutError::Timeout,
                mpsc::TryRecvError::Disconnected => mpsc::RecvTimeoutError::Disconnected,
            })
        } else {
            self.events.recv_timeout(timeout)
        };
        match first {
            Ok(event) => events.push(event),
            Err(mpsc::RecvTimeoutError::Timeout) => return events,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                self.output_closed = true;
                return events;
            }
        }
        while events.len() < MAX_EVENTS_PER_CHECK {
            match self.events.try_recv() {
                Ok(event) => events.push(event),
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.output_closed = true;
                    break;
                }
            }
        }

        if !events.is_empty() {
            log::trace!("New Rclone events: {events:?}");
        }
        events
    }

    /// Parse Rclone's output until it closes, sending events as they arrive.
    fn read_events<R: BufRead>(reader: R, sender: &mpsc::Sender<RcloneProcessEvent>) -> VecDeque<String> {
        let mut events = vec![];
        let mut diagnostics = VecDeque::new();

        for line in reader.lines() {
            match line {
                Ok(line) => Self::parse_line(&line, &mut events, &mut diagnostics),
                Err(e) if e.kind() == std::io::ErrorKind::InvalidData => continue,
                Err(_) => break,
            }
            for event in events.drain(..) {
                // This only fails once the process has been dropped.
                // Keep reading anyway so that Rclone can still write its output.
                let _ = sender.send(event);
            }
        }

        diagnostics
    }

    fn parse_line(line: &str, events: &mut Vec<RcloneProcessEvent>, diagnostics: &mut VecDeque<String>) {
        #[derive(Debug, serde::Deserialize)]
        #[serde(rename_all = "camelCase", untagged)]
        enum Log {
            Skip { skipped: String, object: String },
            Change { msg: String, object: String },
            Stats { stats: Stats },
        }

        #[derive(Debug, serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Stats {
            bytes: f32,
            total_bytes: f32,
        }

        match serde_json::from_str::<Log>(line) {
            Ok(Log::Skip { skipped, object }) => match skipped.as_str() {
                "copy" => events.push(RcloneProcessEvent::Change(CloudChange {
                    path: object,
                    change: ScanChange::Different,
                })),
                "delete" => events.push(RcloneProcessEvent::Change(CloudChange {
                    path: object,
                    change: ScanChange::Removed,
                })),
                raw => {
                    log::trace!("Unhandled Rclone 'skipped': {raw}");
                }
            },
            Ok(Log::Change { msg, object }) => {
                // Rclone appends ` to: <dst>` when the destination path differs
                // (e.g., case differences or backend character encoding).
                let action = msg.split_once(" to: ").map_or(msg.as_str(), |(action, _)| action);
                match action {
                    "Copied (new)" | "Multi-thread Copied (new)" | "Copied (Rcat, new)" => {
                        events.push(RcloneProcessEvent::Change(CloudChange {
                            path: object,
                            change: ScanChange::New,
                        }))
                    }
                    "Copied (replaced existing)"
                    | "Multi-thread Copied (replaced existing)"
                    | "Copied (Rcat, replaced existing)"
                    | "Copied (server-side copy)" => events.push(RcloneProcessEvent::Change(CloudChange {
                        path: object,
                        change: ScanChange::Different,
                    })),
                    "Deleted" => events.push(RcloneProcessEvent::Change(CloudChange {
                        path: object,
                        change: ScanChange::Removed,
                    })),
                    _ => {
                        log::trace!("Unhandled Rclone 'msg': {msg}");
                        Self::retain_diagnostic(line, diagnostics);
                    }
                }
            }
            Ok(Log::Stats {
                stats: Stats { bytes, total_bytes },
            }) => {
                if total_bytes > 0.0 {
                    events.push(RcloneProcessEvent::Progress {
                        current: bytes,
                        max: total_bytes,
                    });
                }
            }
            Err(_) => {
                log::trace!("Unhandled Rclone message: {line}");
                Self::retain_diagnostic(line, diagnostics);
            }
        }
    }

    /// Keep warnings and errors to explain a failure.
    /// Lower levels and non-JSON output are ignored, since they may include arguments or configuration.
    fn retain_diagnostic(line: &str, diagnostics: &mut VecDeque<String>) {
        #[derive(serde::Deserialize)]
        struct Log {
            level: String,
            msg: String,
            object: Option<String>,
        }

        let Ok(Log { level, msg, object }) = serde_json::from_str::<Log>(line) else {
            return;
        };
        // Newer Rclone versions use `critical`, `alert`, and `emergency`; older ones use `fatal` and `panic`.
        if !matches!(
            level.as_str(),
            "warning" | "error" | "critical" | "alert" | "emergency" | "fatal" | "panic"
        ) {
            return;
        }

        let diagnostic = match object.filter(|x| !x.is_empty()) {
            Some(object) => format!("{}: {object}: {msg}", level.to_uppercase()),
            None => format!("{}: {msg}", level.to_uppercase()),
        };
        if diagnostics.len() >= MAX_DIAGNOSTICS {
            diagnostics.pop_front();
        }
        diagnostics.push_back(diagnostic);
    }

    fn read_stdout(stdout: impl BufRead) -> VecDeque<String> {
        let mut lines = VecDeque::new();
        for line in stdout.lines().map_while(Result::ok) {
            if lines.len() >= MAX_DIAGNOSTICS {
                lines.pop_front();
            }
            lines.push_back(line);
        }
        lines
    }

    pub fn succeeded(&mut self) -> Option<Result<(), CommandError>> {
        // Rclone can exit before all of its output has been received.
        if !self.output_closed {
            return None;
        }

        let res = match self.child.try_wait() {
            Ok(Some(status)) => match status.code() {
                Some(0) => Some(Ok(())),
                Some(code) => {
                    let mut stdout_lines = self
                        .stdout_reader
                        .take()
                        .and_then(|x| x.join().ok())
                        .unwrap_or_default();
                    let stdout = (!stdout_lines.is_empty()).then(|| stdout_lines.make_contiguous().join("\n"));
                    let mut diagnostics = self.reader.take().and_then(|x| x.join().ok()).unwrap_or_default();
                    let stderr = (!diagnostics.is_empty()).then(|| diagnostics.make_contiguous().join("\n"));

                    Some(Err(CommandError::Exited {
                        program: self.program.clone(),
                        args: self.args.clone(),
                        code,
                        stdout,
                        stderr,
                    }))
                }
                None => Some(Err(CommandError::Terminated {
                    program: self.program.clone(),
                    args: self.args.clone(),
                })),
            },
            Ok(None) => None,
            Err(_) => Some(Err(CommandError::Terminated {
                program: self.program.clone(),
                args: self.args.clone(),
            })),
        };

        if let Some(Ok(_)) = &res {
            log::debug!("Rclone succeeded");
            if !self.kill_attempted
                && let Some(next) = self.next.take()
            {
                match Self::launch(self.program.clone(), next) {
                    Ok(process) => {
                        *self = process;
                        return None;
                    }
                    Err(e) => return Some(Err(e)),
                }
            }
        }
        if let Some(Err(e)) = &res {
            log::error!("Rclone failed: {e:?}");
        }

        res
    }

    /// Stop Rclone if it is still running, and wait for it to exit so that it is cleaned up.
    pub fn kill(&mut self) -> Result<(), std::io::Error> {
        self.kill_attempted = true;
        let res = match self.child.try_wait() {
            Ok(Some(_)) => Ok(()),
            Ok(None) => match self.child.kill() {
                Ok(()) => Self::wait_for_exit(&mut self.child, KILL_TIMEOUT),
                // The child may have exited between `try_wait` and `kill`.
                Err(_) if matches!(self.child.try_wait(), Ok(Some(_))) => Ok(()),
                Err(e) => Err(e),
            },
            Err(e) => Err(e),
        };
        if let Err(e) = &res {
            log::error!("Unable to kill child process for Rclone: {e:?}");
        }
        res
    }

    /// Like `kill`, but with an error that can be shown to the user.
    pub fn stop(&mut self) -> Result<(), CommandError> {
        self.kill().map_err(|e| CommandError::Unstopped {
            program: self.program.clone(),
            args: self.args.clone(),
            raw: e.to_string(),
        })
    }

    fn wait_for_exit(child: &mut std::process::Child, timeout: Duration) -> Result<(), std::io::Error> {
        let deadline = std::time::Instant::now() + timeout;
        while child.try_wait()?.is_none() {
            if std::time::Instant::now() >= deadline {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "Rclone did not exit after being killed",
                ));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(())
    }
}

impl Drop for RcloneProcess {
    fn drop(&mut self) {
        if !self.kill_attempted {
            // Don't leave Rclone running when a sync is cancelled or abandoned.
            let _ = self.kill();
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteChoice {
    None,
    Custom,
    Box,
    Dropbox,
    Ftp,
    GoogleDrive,
    OneDrive,
    Smb,
    WebDav,
}

impl RemoteChoice {
    pub const ALL: &'static [Self] = &[
        Self::None,
        Self::Box,
        Self::Dropbox,
        Self::GoogleDrive,
        Self::OneDrive,
        Self::Ftp,
        Self::Smb,
        Self::WebDav,
        Self::Custom,
    ];
}

impl ToString for RemoteChoice {
    fn to_string(&self) -> String {
        match self {
            Self::None => TRANSLATOR.none_label(),
            Self::Custom => TRANSLATOR.custom_label(),
            Self::Box => "Box".to_string(),
            Self::Dropbox => "Dropbox".to_string(),
            Self::Ftp => "FTP".to_string(),
            Self::GoogleDrive => "Google Drive".to_string(),
            Self::OneDrive => "OneDrive".to_string(),
            Self::Smb => "SMB".to_string(),
            Self::WebDav => "WebDAV".to_string(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename = "camelCase")] // Legacy: Should have been `rename_all`
pub enum Remote {
    Custom {
        id: String,
    },
    Box {
        id: String,
    },
    Dropbox {
        id: String,
    },
    GoogleDrive {
        id: String,
    },
    OneDrive {
        id: String,
    },
    Ftp {
        id: String,
        host: String,
        port: i32,
        username: String,
        #[serde(skip, default)]
        password: String,
    },
    Smb {
        id: String,
        host: String,
        port: i32,
        username: String,
        #[serde(skip, default)]
        password: String,
    },
    WebDav {
        id: String,
        url: String,
        username: String,
        #[serde(skip, default)]
        password: String,
        provider: WebDavProvider,
    },
}

impl Remote {
    pub fn id(&self) -> &str {
        match self {
            Remote::Box { id } => id,
            Remote::Custom { id } => id,
            Remote::Dropbox { id } => id,
            Remote::GoogleDrive { id } => id,
            Remote::OneDrive { id } => id,
            Remote::Ftp { id, .. } => id,
            Remote::Smb { id, .. } => id,
            Remote::WebDav { id, .. } => id,
        }
    }

    pub fn slug(&self) -> &str {
        match self {
            Self::Custom { .. } => "",
            Self::Box { .. } => "box",
            Self::Dropbox { .. } => "dropbox",
            Self::Ftp { .. } => "ftp",
            Self::GoogleDrive { .. } => "drive",
            Self::OneDrive { .. } => "onedrive",
            Self::Smb { .. } => "smb",
            Self::WebDav { .. } => "webdav",
        }
    }

    pub fn config_args(&self) -> Option<Vec<String>> {
        match self {
            Self::Custom { .. } => None,
            Self::Box { .. } => None,
            Self::Dropbox { .. } => None,
            Self::GoogleDrive { .. } => Some(vec!["scope=drive".to_string()]),
            Self::Ftp {
                id: _,
                host,
                port,
                username,
                password,
            } => Some(vec![
                format!("host={host}"),
                format!("port={port}"),
                format!("user={username}"),
                format!("pass={password}"),
            ]),
            Self::OneDrive { .. } => Some(vec![
                "drive_type=personal".to_string(),
                "access_scopes=Files.ReadWrite,offline_access".to_string(),
            ]),
            Self::Smb {
                id: _,
                host,
                port,
                username,
                password,
                ..
            } => Some(vec![
                format!("host={host}"),
                format!("port={port}"),
                format!("user={username}"),
                format!("pass={password}"),
            ]),
            Self::WebDav {
                id: _,
                url,
                username,
                password,
                provider,
            } => Some(vec![
                format!("url={url}"),
                format!("user={username}"),
                format!("pass={password}"),
                format!("vendor={}", provider.slug()),
            ]),
        }
    }

    pub fn needs_configuration(&self) -> bool {
        match self {
            Self::Custom { .. } => false,
            Self::Box { .. }
            | Self::Dropbox { .. }
            | Self::Ftp { .. }
            | Self::GoogleDrive { .. }
            | Self::OneDrive { .. }
            | Self::Smb { .. }
            | Self::WebDav { .. } => true,
        }
    }

    pub fn description(&self) -> Option<String> {
        match self {
            Remote::Ftp {
                host, port, username, ..
            } => Some(format!("{username}@{host}:{port}")),
            Remote::Smb {
                host, port, username, ..
            } => Some(format!("{username}@{host}:{port}")),
            Remote::WebDav { url, provider, .. } => Some(format!("{} - {}", provider.to_string(), url)),
            _ => None,
        }
    }

    pub fn generate_id() -> String {
        format!("ludusavi-{}", chrono::Utc::now().timestamp())
    }
}

impl From<Option<&Remote>> for RemoteChoice {
    fn from(value: Option<&Remote>) -> Self {
        if let Some(value) = value {
            match value {
                Remote::Custom { .. } => RemoteChoice::Custom,
                Remote::Box { .. } => RemoteChoice::Box,
                Remote::Dropbox { .. } => RemoteChoice::Dropbox,
                Remote::Ftp { .. } => RemoteChoice::Ftp,
                Remote::GoogleDrive { .. } => RemoteChoice::GoogleDrive,
                Remote::OneDrive { .. } => RemoteChoice::OneDrive,
                Remote::Smb { .. } => RemoteChoice::Smb,
                Remote::WebDav { .. } => RemoteChoice::WebDav,
            }
        } else {
            RemoteChoice::None
        }
    }
}

impl TryFrom<RemoteChoice> for Remote {
    type Error = ();

    fn try_from(value: RemoteChoice) -> Result<Self, Self::Error> {
        match value {
            RemoteChoice::None => Err(()),
            RemoteChoice::Custom => Ok(Remote::Custom {
                id: "ludusavi".to_string(),
            }),
            RemoteChoice::Box => Ok(Remote::Box {
                id: Remote::generate_id(),
            }),
            RemoteChoice::Dropbox => Ok(Remote::Dropbox {
                id: Remote::generate_id(),
            }),
            RemoteChoice::Ftp => Ok(Remote::Ftp {
                id: Remote::generate_id(),
                host: String::new(),
                port: 21,
                username: String::new(),
                password: String::new(),
            }),
            RemoteChoice::GoogleDrive => Ok(Remote::GoogleDrive {
                id: Remote::generate_id(),
            }),
            RemoteChoice::OneDrive => Ok(Remote::OneDrive {
                id: Remote::generate_id(),
            }),
            RemoteChoice::Smb => Ok(Remote::Smb {
                id: Remote::generate_id(),
                host: String::new(),
                port: 445,
                username: String::new(),
                password: String::new(),
            }),
            RemoteChoice::WebDav => Ok(Remote::WebDav {
                id: Remote::generate_id(),
                url: String::new(),
                username: String::new(),
                password: String::new(),
                provider: WebDavProvider::Other,
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
pub enum WebDavProvider {
    #[default]
    Other,
    Nextcloud,
    Owncloud,
    Sharepoint,
    SharepointNtlm,
}

impl WebDavProvider {
    pub const ALL: &'static [Self] = &[
        Self::Other,
        Self::Nextcloud,
        Self::Owncloud,
        Self::Sharepoint,
        Self::SharepointNtlm,
    ];

    pub const ALL_CLI: &'static [&'static str] = &[
        Self::OTHER,
        Self::NEXTCLOUD,
        Self::OWNCLOUD,
        Self::SHAREPOINT,
        Self::SHAREPOINT_NTLM,
    ];
    pub const OTHER: &'static str = "other";
    const NEXTCLOUD: &'static str = "nextcloud";
    const OWNCLOUD: &'static str = "owncloud";
    const SHAREPOINT: &'static str = "sharepoint";
    const SHAREPOINT_NTLM: &'static str = "sharepoint-ntlm";
}

impl WebDavProvider {
    pub fn slug(&self) -> &str {
        match self {
            WebDavProvider::Other => Self::OTHER,
            WebDavProvider::Nextcloud => Self::NEXTCLOUD,
            WebDavProvider::Owncloud => Self::OWNCLOUD,
            WebDavProvider::Sharepoint => Self::SHAREPOINT,
            WebDavProvider::SharepointNtlm => Self::SHAREPOINT_NTLM,
        }
    }
}

impl ToString for WebDavProvider {
    fn to_string(&self) -> String {
        match self {
            Self::Other => crate::resource::manifest::Store::Other.to_string(),
            Self::Nextcloud => "Nextcloud".to_string(),
            Self::Owncloud => "Owncloud".to_string(),
            Self::Sharepoint => "Sharepoint".to_string(),
            Self::SharepointNtlm => "Sharepoint (NTLM)".to_string(),
        }
    }
}

impl std::str::FromStr for WebDavProvider {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            Self::OTHER => Ok(Self::Other),
            Self::NEXTCLOUD => Ok(Self::Nextcloud),
            Self::OWNCLOUD => Ok(Self::Owncloud),
            Self::SHAREPOINT => Ok(Self::Sharepoint),
            Self::SHAREPOINT_NTLM => Ok(Self::SharepointNtlm),
            _ => Err(format!("invalid provider: {s}")),
        }
    }
}

pub struct Rclone {
    app: App,
    remote: Remote,
}

impl Rclone {
    pub fn new(app: App, remote: Remote) -> Self {
        Self { app, remote }
    }

    fn path(&self, path: &str) -> String {
        // Rclone doesn't allow backslashes in non-local paths:
        // https://rclone.org/docs/#syntax-of-remote-paths
        format!("{}:{}", self.remote.id(), path.replace('\\', "/"))
    }

    fn args(&self, args: &[String]) -> Vec<String> {
        let mut collected = vec![];
        if !self.app.arguments.is_empty()
            && let Some(parts) = shlex::split(&self.app.arguments)
        {
            collected.extend(parts);
        }
        for arg in args {
            collected.push(arg.to_string());
        }
        collected
    }

    fn run(&self, args: &[String], success: &[i32], privacy: Privacy) -> Result<CommandOutput, CommandError> {
        let args = self.args(args);
        let args: Vec<_> = args.iter().map(|x| x.as_str()).collect();
        run_command(self.app.path.raw(), &args, success, privacy)
    }

    fn obscure(&self, credential: &str) -> Result<String, CommandError> {
        let out = self.run(
            &["obscure".to_string(), "--".to_string(), credential.to_string()],
            &[0],
            Privacy::Private,
        )?;
        Ok(out.stdout)
    }

    pub fn configure_remote(&self) -> Result<(), CommandError> {
        if !self.remote.needs_configuration() {
            return Ok(());
        }

        let mut privacy = Privacy::Public;

        let mut remote = self.remote.clone();
        match &mut remote {
            Remote::Custom { .. }
            | Remote::Box { .. }
            | Remote::Dropbox { .. }
            | Remote::GoogleDrive { .. }
            | Remote::OneDrive { .. } => {}
            Remote::Ftp { password, .. } => {
                privacy = Privacy::Private;
                *password = self.obscure(password)?;
            }
            Remote::Smb { password, .. } => {
                privacy = Privacy::Private;
                *password = self.obscure(password)?;
            }
            Remote::WebDav { password, .. } => {
                privacy = Privacy::Private;
                *password = self.obscure(password)?;
            }
        }

        let mut args = vec![
            "config".to_string(),
            "create".to_string(),
            remote.id().to_string(),
            remote.slug().to_string(),
        ];

        if let Some(config_args) = remote.config_args() {
            args.extend(config_args);
        }

        self.run(&args, &[0], privacy)?;
        Ok(())
    }

    pub fn unconfigure_remote(&self) -> Result<(), CommandError> {
        if !self.remote.needs_configuration() {
            return Ok(());
        }

        let args = vec!["config".to_string(), "delete".to_string(), self.remote.id().to_string()];

        self.run(&args, &[0], Privacy::Public)?;
        Ok(())
    }

    // Rclone combines include rules and lets filter rules reset earlier ones.
    // File lists override ordinary filters. Reject conflicts to preserve user exclusions.
    fn conflicting_filter(args: &[String], env_var: impl Fn(&str) -> Option<std::ffi::OsString>) -> Option<&str> {
        let mut iter = args.iter();
        while let Some(arg) = iter.next() {
            if arg == "--" {
                break;
            }
            let (flag, inline_value) = arg.split_once('=').map_or((arg.as_str(), None), |(k, v)| (k, Some(v)));
            match flag {
                "--include" | "--include-from" | "--filter-from" | "--files-from" | "--files-from-raw"
                | "--files-from0" => return Some(flag),
                "--filter" => {
                    let rule = inline_value.or_else(|| iter.next().map(String::as_str));
                    if !rule.is_some_and(|r| r.starts_with("- ")) {
                        return Some(flag);
                    }
                }
                // Consume the value of allowed filter flags so `--exclude -f` isn't mistaken for `-f`.
                "--exclude" | "--exclude-from" | "--exclude-if-present" if inline_value.is_none() => {
                    let _ = iter.next();
                }
                // Short options can be grouped, e.g. -vf, -vvf'+ /Beta/**', or -f='- *.tmp'.
                _ if arg.starts_with('-') && !arg.starts_with("--") => {
                    if let Some((before_f, after_f)) = arg[1..].split_once('f')
                        && before_f.bytes().all(|b| b.is_ascii_alphabetic())
                    {
                        let rule = if let Some(value) = after_f.strip_prefix('=') {
                            Some(value)
                        } else if after_f.is_empty() {
                            iter.next().map(String::as_str)
                        } else {
                            let trimmed = after_f.trim_start();
                            if trimmed.starts_with("+ ") || trimmed.starts_with("- ") || trimmed.starts_with('!') {
                                Some(after_f)
                            } else {
                                // Not a valid Rclone filter rule (e.g. a value like `-final` after `--suffix`).
                                continue;
                            }
                        };
                        if !rule.is_some_and(|r| r.starts_with("- ")) {
                            return Some("-f");
                        }
                    }
                }
                _ => {}
            }
        }
        [
            "RCLONE_INCLUDE",
            "RCLONE_INCLUDE_FROM",
            "RCLONE_FILTER",
            "RCLONE_FILTER_FROM",
            "RCLONE_FILES_FROM",
            "RCLONE_FILES_FROM_RAW",
            "RCLONE_FILES_FROM0",
        ]
        .into_iter()
        .find(|key| env_var(key).is_some_and(|value| !value.is_empty()))
    }

    /// Rclone's sync mode deletes anything that's missing from the source.
    /// That would be wrong for self-contained backups, because different computers can each add their own.
    /// Therefore, we exclude them and then copy them separately without deleting any.
    fn sync_passes(
        &self,
        local: &StrictPath,
        remote_path: &str,
        direction: SyncDirection,
        finality: Finality,
        game_dirs: &[String],
    ) -> Result<Vec<Vec<String>>, CommandError> {
        let has_records = BackupLayout::has_records(local, game_dirs);
        let mut passes = match (direction, has_records) {
            (_, true) => vec![SyncPass::ExceptRecords, SyncPass::OnlyRecords],
            // There may still be some in the cloud.
            (SyncDirection::Upload, false) => vec![SyncPass::ExceptRecords],
            // There's nothing to protect, so we can avoid checking the cloud twice.
            (SyncDirection::Download, false) => vec![SyncPass::Everything],
        };

        let env_var = |key: &str| std::env::var_os(key);
        let custom = self.args(&[]);
        if game_dirs.is_empty()
            && let Some(flag) = Self::conflicting_filter(&custom, env_var)
        {
            if has_records {
                return Err(CommandError::Launched {
                    program: self.app.path.raw().into(),
                    args: vec![],
                    raw: format!("Custom Rclone filter {flag} is incompatible with syncing self-contained backups."),
                });
            }
            log::warn!("Custom Rclone filter {flag} prevents protecting self-contained backups in the cloud");
            passes = vec![SyncPass::Everything];
        }

        passes
            .into_iter()
            .map(|pass| self.sync_args_with_env(local, remote_path, direction, finality, game_dirs, pass, env_var))
            .collect()
    }

    #[allow(clippy::too_many_arguments)]
    fn sync_args_with_env(
        &self,
        local: &StrictPath,
        remote_path: &str,
        direction: SyncDirection,
        finality: Finality,
        game_dirs: &[String],
        pass: SyncPass,
        env_var: impl Fn(&str) -> Option<std::ffi::OsString>,
    ) -> Result<Vec<String>, CommandError> {
        let mut args = self.args(&[
            match pass {
                SyncPass::Everything | SyncPass::ExceptRecords => "sync",
                SyncPass::OnlyRecords => "copy",
            }
            .to_string(),
            "-v".to_string(),
            "--use-json-log".to_string(),
            "--stats=100ms".to_string(),
            // Terminal progress output is incompatible with the JSON log parser.
            // A command-line value also overrides RCLONE_PROGRESS.
            "--progress=false".to_string(),
        ]);

        if finality.preview() {
            args.push("--dry-run".to_string());
        }

        if !game_dirs.is_empty() {
            if let Some(flag) = Self::conflicting_filter(&args, env_var) {
                return Err(CommandError::Launched {
                    program: self.app.path.raw().into(),
                    args: vec![],
                    raw: format!("Custom Rclone filter {flag} is incompatible with syncing selected games."),
                });
            }

            // Override custom arguments and environment variables so excluded games
            // aren't deleted and case variants don't match the selected folders.
            args.push("--delete-excluded=false".to_string());
            args.push("--ignore-case=false".to_string());
        }

        // Rclone translates globs to regexes. Only the suffix should be a wildcard.
        let games: Vec<_> = game_dirs.iter().map(|x| regex::escape(x)).collect();
        let records = BackupLayout::RECORD_PREFIX;
        match pass {
            SyncPass::Everything => {
                // Inclusion rules are file-based, so we have to add `**`.
                args.extend(games.iter().map(|game| format!("--include=/{game}/**")));
            }
            // Rclone uses the first matching filter.
            SyncPass::ExceptRecords => {
                if game_dirs.is_empty() {
                    args.push("--delete-excluded=false".to_string());
                }
                args.push(format!("--filter=- /*/{records}*/**"));
                if !games.is_empty() {
                    args.extend(games.iter().map(|game| format!("--filter=+ /{game}/**")));
                    args.push("--filter=- /**".to_string());
                }
            }
            SyncPass::OnlyRecords => {
                // A lock or comment may have been edited on the other side.
                args.push("--update".to_string());
                if games.is_empty() {
                    args.push(format!("--filter=+ /*/{records}*/**"));
                }
                args.extend(games.iter().map(|game| format!("--filter=+ /{game}/{records}*/**")));
                args.push("--filter=- /**".to_string());
            }
        }

        match direction {
            SyncDirection::Upload => {
                args.push(local.render());
                args.push(self.path(remote_path));
            }
            SyncDirection::Download => {
                args.push(self.path(remote_path));
                args.push(local.render());
            }
        }

        Ok(args)
    }

    pub fn sync(
        &self,
        local: &StrictPath,
        remote_path: &str,
        direction: SyncDirection,
        finality: Finality,
        game_dirs: &[String],
    ) -> Result<RcloneProcess, CommandError> {
        let mut passes = self
            .sync_passes(local, remote_path, direction, finality, game_dirs)?
            .into_iter();
        let first = passes.next().unwrap_or_default();
        if direction == SyncDirection::Upload && !local.exists() {
            // Rclone will fail with exit code 3 if the local folder does not exist.
            _ = local.create_dirs();
        }

        let mut process = RcloneProcess::launch(self.app.path.raw().into(), first)?;
        process.next = passes.next();
        Ok(process)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_disables_terminal_progress_after_custom_arguments() {
        let rclone = Rclone::new(
            App {
                path: StrictPath::new("rclone".to_string()),
                arguments: "--progress".to_string(),
            },
            Remote::Custom {
                id: "cloud".to_string(),
            },
        );

        let args = rclone
            .sync_args_with_env(
                &StrictPath::new("local".to_string()),
                "backups",
                SyncDirection::Upload,
                Finality::Final,
                &[],
                SyncPass::Everything,
                |_| None,
            )
            .unwrap();

        assert!(args.contains(&"--use-json-log".to_string()));
        assert!(args.contains(&"--stats=100ms".to_string()));
        let progress = args.iter().position(|x| x == "--progress").unwrap();
        let no_progress = args.iter().position(|x| x == "--progress=false").unwrap();
        assert!(progress < no_progress);
    }

    #[test]
    fn self_contained_backups_cannot_conflict() {
        for (path, expected) in [
            ("Game/gen-20260101T000000Z-abc/record.yaml", false),
            ("Game/gen-20260101T000000Z-abc/drive-0/gen-1/save", false),
            ("Game/mapping.yaml", true),
            ("Game/drive-0/gen-1/save", true),
            ("gen-game/mapping.yaml", true),
            ("file", true),
        ] {
            let change = CloudChange {
                path: path.to_string(),
                change: ScanChange::New,
            };
            assert_eq!(expected, change.can_conflict(), "{path}");
        }
    }

    #[test]
    fn sync_never_deletes_self_contained_backups() {
        let tmp = tempfile::tempdir().unwrap();
        let local = StrictPath::from(tmp.path());
        let commands = |arguments: &str, direction, games: &[&str]| {
            let rclone = Rclone::new(
                App {
                    path: StrictPath::new("rclone"),
                    arguments: arguments.to_string(),
                },
                Remote::Custom {
                    id: "cloud".to_string(),
                },
            );
            let games: Vec<_> = games.iter().map(|x| x.to_string()).collect();
            rclone
                .sync_passes(&local, "backups", direction, Finality::Final, &games)
                .map(|passes| {
                    passes
                        .into_iter()
                        .map(|args| {
                            args.into_iter()
                                .filter(|x| {
                                    ["sync", "copy", "--update", "--delete-excluded=false"].contains(&x.as_str())
                                        || x.starts_with("--filter")
                                        || x.starts_with("--include")
                                })
                                .collect::<Vec<_>>()
                                .join(" ")
                        })
                        .collect::<Vec<_>>()
                })
        };

        // Without any locally, there may still be some in the cloud when uploading.
        std::fs::create_dir_all(tmp.path().join("A/drive-0")).unwrap();
        assert_eq!(
            vec!["sync --delete-excluded=false --filter=- /*/gen-*/**"],
            commands("", SyncDirection::Upload, &[]).unwrap()
        );
        assert_eq!(vec!["sync"], commands("", SyncDirection::Download, &[]).unwrap());
        assert!(commands("--include *.sav", SyncDirection::Upload, &[]).is_ok());

        std::fs::create_dir_all(tmp.path().join("A/gen-1")).unwrap();
        for direction in [SyncDirection::Upload, SyncDirection::Download] {
            assert_eq!(
                vec![
                    "sync --delete-excluded=false --filter=- /*/gen-*/**",
                    "copy --update --filter=+ /*/gen-*/** --filter=- /**",
                ],
                commands("", direction, &[]).unwrap()
            );
            assert_eq!(
                vec![
                    "sync --delete-excluded=false --filter=- /*/gen-*/** --filter=+ /A/** --filter=- /**",
                    "copy --delete-excluded=false --update --filter=+ /A/gen-*/** --filter=- /**",
                ],
                commands("", direction, &["A"]).unwrap()
            );
            assert!(commands("--include *.sav", direction, &[]).is_err());
        }
        assert_eq!(1, commands("", SyncDirection::Download, &["B"]).unwrap().len());
    }

    #[test]
    fn scoped_sync_overrides_custom_filter_flags() {
        let custom = "--delete-excluded=false --ignore-case=false --delete-excluded --ignore-case=true";
        let rclone = Rclone::new(
            App {
                path: StrictPath::new("rclone"),
                arguments: custom.to_string(),
            },
            Remote::Custom {
                id: "cloud".to_string(),
            },
        );

        for direction in [SyncDirection::Upload, SyncDirection::Download] {
            for finality in [Finality::Preview, Finality::Final] {
                let filter_flags = |game_dirs: &[String]| {
                    rclone
                        .sync_args_with_env(
                            &StrictPath::new("local"),
                            "backups",
                            direction,
                            finality,
                            game_dirs,
                            SyncPass::Everything,
                            |_| None,
                        )
                        .unwrap()
                        .into_iter()
                        .filter(|arg| arg.starts_with("--delete-excluded") || arg.starts_with("--ignore-case"))
                        .collect::<Vec<_>>()
                        .join(" ")
                };
                assert_eq!(custom, filter_flags(&[]));
                assert_eq!(
                    format!("{custom} --delete-excluded=false --ignore-case=false"),
                    filter_flags(&["Alpha".to_string()]),
                );
            }
        }
    }

    #[test]
    fn scoped_sync_rejects_custom_rules_that_can_add_games() {
        for custom in [
            "--include=/Beta/**",
            "--include-from rules",
            "--ignore-case --filter '- /beta/**' --filter '+ /Beta/**'",
            "--filter-from=rules",
            "--files-from list",
            "--files-from-raw=list",
            "--files-from0 list",
            "-f '+ /Beta/**'",
            "-vvf'+ /Beta/**'",
            "--filter '! '",
            "--filter",
            "-f",
        ] {
            let rclone = Rclone::new(
                App {
                    path: StrictPath::new("nonexistent-rclone-binary"),
                    arguments: custom.to_string(),
                },
                Remote::Custom {
                    id: "cloud".to_string(),
                },
            );
            let args = |dirs: &[String]| {
                rclone.sync_args_with_env(
                    &StrictPath::new("local"),
                    "backups",
                    SyncDirection::Download,
                    Finality::Final,
                    dirs,
                    SyncPass::Everything,
                    |_| None,
                )
            };
            assert!(
                matches!(args(&["Alpha".to_string()]), Err(CommandError::Launched { raw, .. }) if raw.contains("filter")),
                "{custom}",
            );
            assert!(
                args(&[]).unwrap().starts_with(&shlex::split(custom).unwrap()),
                "{custom}",
            );
        }
    }

    #[test]
    fn scoped_sync_allows_exclude_only_custom_rules_and_rejects_env_filters() {
        for custom in [
            "--exclude -foo",
            "--exclude-from -filters.txt",
            "--exclude-if-present -flag",
            "--suffix -final",
            "--backup-dir -foo",
            "--filter '- *.tmp'",
            "--filter='- *.tmp'",
            "-f '- *.tmp'",
            "-f='- *.tmp'",
            "-vf='- *.tmp'",
            "-vvf'- *.tmp'",
            "-f'- foo=bar'",
            "-v=false",
        ] {
            let rclone = Rclone::new(
                App {
                    path: StrictPath::new("rclone"),
                    arguments: custom.to_string(),
                },
                Remote::Custom {
                    id: "cloud".to_string(),
                },
            );
            assert!(
                rclone
                    .sync_args_with_env(
                        &StrictPath::new("local"),
                        "backups",
                        SyncDirection::Upload,
                        Finality::Final,
                        &["Alpha".to_string()],
                        SyncPass::Everything,
                        |_| None,
                    )
                    .unwrap()
                    .starts_with(&shlex::split(custom).unwrap()),
                "{custom}",
            );
        }

        let rclone = Rclone::new(
            App {
                path: StrictPath::new("rclone"),
                arguments: String::new(),
            },
            Remote::Custom {
                id: "cloud".to_string(),
            },
        );
        assert!(matches!(
            rclone.sync_args_with_env(
                &StrictPath::new("local"),
                "backups",
                SyncDirection::Upload,
                Finality::Final,
                &["Alpha".to_string()],
                SyncPass::Everything,
                |key| (key == "RCLONE_FILTER").then(|| std::ffi::OsString::from("+ /Beta/**")),
            ),
            Err(CommandError::Launched { raw, .. }) if raw.contains("RCLONE_FILTER"),
        ));

        // `-f="+ /Beta/**"` must not consume a following argument as its rule.
        let inline_include = Rclone::new(
            App {
                path: StrictPath::new("rclone"),
                arguments: "-f='+ /Beta/**' '- *.tmp'".to_string(),
            },
            Remote::Custom {
                id: "cloud".to_string(),
            },
        );
        assert!(matches!(
            inline_include.sync_args_with_env(
                &StrictPath::new("local"),
                "backups",
                SyncDirection::Upload,
                Finality::Final,
                &["Alpha".to_string()],
                SyncPass::Everything,
                |_| None,
            ),
            Err(CommandError::Launched { raw, .. }) if raw.contains("-f"),
        ));
    }

    #[test]
    fn should_upload_after_backup_filters_eligible_games() {
        use velcro::hash_map;

        use crate::{
            scan::{BackupError, ScannedFile},
            testing::s,
        };

        let tmp = tempfile::tempdir().unwrap();
        let base = StrictPath::from(tmp.path());
        let drive = if cfg!(windows) { "C:" } else { "" };

        let write_file = |path: &StrictPath, content: &[u8]| {
            path.create_parent_dir().unwrap();
            std::fs::write(path.as_std_path_buf().unwrap(), content).unwrap();
        };

        let write_backup = |name: &str, with_payload: bool| {
            let game_dir = base.joined(name);
            if with_payload {
                write_file(&game_dir.joined("drive/save.txt"), b"save");
            }
            write_file(
                &game_dir.joined("mapping.yaml"),
                format!(
                    r#"---
name: {name}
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
        };

        write_backup("Alpha", true);
        write_backup("Beta", true);
        write_backup("MissingPayload", false);
        write_file(&base.joined("Gamma/mapping.yaml"), b"invalid: [");

        let layout = BackupLayout::new(base);
        let make_scan = |name: &str, change: ScanChange, ignored: bool| ScanInfo {
            game_name: s(name),
            found_files: hash_map! {
                StrictPath::new(format!("{drive}/save.txt")): ScannedFile {
                    size: 4,
                    hash: s("abc"),
                    change,
                    ignored,
                    ..Default::default()
                }
            },
            ..Default::default()
        };

        // Unchanged game with valid backup: uploaded only when conflict resolution requests it
        // and the game was processed and not ignored.
        let alpha = make_scan("Alpha", ScanChange::Same, false);
        assert!(!should_upload_after_backup(
            &layout,
            &alpha,
            None,
            &OperationStepDecision::Processed,
            false
        ));
        assert!(should_upload_after_backup(
            &layout,
            &alpha,
            None,
            &OperationStepDecision::Processed,
            true
        ));
        assert!(!should_upload_after_backup(
            &layout,
            &alpha,
            None,
            &OperationStepDecision::Ignored,
            true
        ));

        let alpha_ignored = make_scan("Alpha", ScanChange::Same, true);
        assert!(!should_upload_after_backup(
            &layout,
            &alpha_ignored,
            None,
            &OperationStepDecision::Processed,
            true
        ));

        // Unchanged game whose backup is missing a recorded file is not uploaded.
        let missing_payload = make_scan("MissingPayload", ScanChange::Same, false);
        assert!(!should_upload_after_backup(
            &layout,
            &missing_payload,
            None,
            &OperationStepDecision::Processed,
            true
        ));

        // Changed game with succeeded backup is uploaded regardless of `even_if_unchanged`.
        let beta = make_scan("Beta", ScanChange::Different, false);
        let ok_backup = BackupInfo::default();
        assert!(should_upload_after_backup(
            &layout,
            &beta,
            Some(&ok_backup),
            &OperationStepDecision::Processed,
            false
        ));
        assert!(should_upload_after_backup(
            &layout,
            &beta,
            Some(&ok_backup),
            &OperationStepDecision::Processed,
            true
        ));

        // Discarded or totally failed backups are never uploaded, even on conflict resolution.
        let discarded = BackupInfo {
            discarded: true,
            ..Default::default()
        };
        assert!(!should_upload_after_backup(
            &layout,
            &beta,
            Some(&discarded),
            &OperationStepDecision::Processed,
            true
        ));

        let gamma = make_scan("Gamma", ScanChange::New, false);
        let failed = BackupInfo::total_failure(&gamma, BackupError::Raw(s("corrupt mapping")));
        assert!(!should_upload_after_backup(
            &layout,
            &gamma,
            Some(&failed),
            &OperationStepDecision::Processed,
            true
        ));
    }

    /// Read output as if it came from Rclone.
    fn read_output(output: &[u8]) -> (Vec<RcloneProcessEvent>, VecDeque<String>) {
        let (sender, receiver) = mpsc::channel();
        let diagnostics = RcloneProcess::read_events(output, &sender);
        drop(sender);
        (receiver.into_iter().collect(), diagnostics)
    }

    #[test]
    fn read_events_handles_skip_change_stats_and_malformed() {
        use pretty_assertions::assert_eq;

        let lines = [
            r#"{"skipped":"copy","object":"game1/a.txt"}"#,
            r#"{"skipped":"delete","object":"game1/b.txt"}"#,
            r#"{"skipped":"update","object":"game1/ignored.txt"}"#,
            r#"{"msg":"Copied (new)","object":"game2/new.txt"}"#,
            r#"{"msg":"Copied (replaced existing)","object":"game2/mod.txt"}"#,
            r#"{"msg":"Multi-thread Copied (new)","object":"game2/big-new.zip"}"#,
            r#"{"msg":"Multi-thread Copied (replaced existing)","object":"game2/big-mod.zip"}"#,
            r#"{"msg":"Copied (Rcat, new)","object":"game2/rcat-new.txt"}"#,
            r#"{"msg":"Copied (Rcat, replaced existing)","object":"game2/rcat-mod.txt"}"#,
            r#"{"msg":"Copied (server-side copy)","object":"game2/server-copy.txt"}"#,
            r#"{"msg":"Copied (new) to: game2/ENCODED.txt","object":"game2/encoded.txt"}"#,
            r#"{"msg":"Multi-thread Copied (replaced existing) to: game2/Big-Renamed.zip","object":"game2/big-renamed.zip"}"#,
            r#"{"msg":"Deleted","object":"game2/del.txt"}"#,
            r#"{"msg":"Unchanged skipping","object":"game2/same.txt"}"#,
            r#"{"stats":{"bytes":50.0,"totalBytes":200.0}}"#,
            r#"{"stats":{"bytes":0.0,"totalBytes":0.0}}"#,
            "not json at all",
            r#"{"msg":"Copied (new)","object":"batch2/file1.txt"}"#,
            r#"{"stats":{"bytes":10.0,"totalBytes":10.0}}"#,
        ]
        .join("\n");

        let (events, _) = read_output(lines.as_bytes());
        assert_eq!(
            vec![
                RcloneProcessEvent::Change(CloudChange {
                    path: "game1/a.txt".to_string(),
                    change: ScanChange::Different,
                }),
                RcloneProcessEvent::Change(CloudChange {
                    path: "game1/b.txt".to_string(),
                    change: ScanChange::Removed,
                }),
                RcloneProcessEvent::Change(CloudChange {
                    path: "game2/new.txt".to_string(),
                    change: ScanChange::New,
                }),
                RcloneProcessEvent::Change(CloudChange {
                    path: "game2/mod.txt".to_string(),
                    change: ScanChange::Different,
                }),
                RcloneProcessEvent::Change(CloudChange {
                    path: "game2/big-new.zip".to_string(),
                    change: ScanChange::New,
                }),
                RcloneProcessEvent::Change(CloudChange {
                    path: "game2/big-mod.zip".to_string(),
                    change: ScanChange::Different,
                }),
                RcloneProcessEvent::Change(CloudChange {
                    path: "game2/rcat-new.txt".to_string(),
                    change: ScanChange::New,
                }),
                RcloneProcessEvent::Change(CloudChange {
                    path: "game2/rcat-mod.txt".to_string(),
                    change: ScanChange::Different,
                }),
                RcloneProcessEvent::Change(CloudChange {
                    path: "game2/server-copy.txt".to_string(),
                    change: ScanChange::Different,
                }),
                RcloneProcessEvent::Change(CloudChange {
                    path: "game2/encoded.txt".to_string(),
                    change: ScanChange::New,
                }),
                RcloneProcessEvent::Change(CloudChange {
                    path: "game2/big-renamed.zip".to_string(),
                    change: ScanChange::Different,
                }),
                RcloneProcessEvent::Change(CloudChange {
                    path: "game2/del.txt".to_string(),
                    change: ScanChange::Removed,
                }),
                RcloneProcessEvent::Progress {
                    current: 50.0,
                    max: 200.0,
                },
                RcloneProcessEvent::Change(CloudChange {
                    path: "batch2/file1.txt".to_string(),
                    change: ScanChange::New,
                }),
                RcloneProcessEvent::Progress {
                    current: 10.0,
                    max: 10.0,
                },
            ],
            events,
        );
    }

    #[test]
    fn read_events_retains_warning_and_error_diagnostics() {
        use pretty_assertions::assert_eq;

        // Abbreviated from Rclone 1.76.1 output, plus the `warning` and `fatal` levels of older versions.
        let lines = [
            r#"{"level":"debug","msg":"Version \"v1.76.1\" starting with parameters [\"rclone\" \"--webdav-pass\" \"secret\"]"}"#,
            r#"{"level":"notice","msg":"Skipped copy as --dry-run is set (size 5)","skipped":"copy","object":"game/a.txt"}"#,
            r#"{"level":"warning","msg":"Skipped set directory modification time as --dry-run is set","skipped":"set directory modification time","object":"game"}"#,
            r#"{"level":"info","msg":"Copied (new)","object":"game/b.txt"}"#,
            r#"{"level":"error","msg":"\nTransferred: 5 B / 10 B\n","stats":{"bytes":5,"totalBytes":10}}"#,
            r#"{"level":"error","msg":"\nTransferred: 0 B / 0 B\n","stats":{"bytes":0,"totalBytes":0}}"#,
            r#"{"level":"info","msg":"Set directory modification time (using DirSetModTime)","object":"game"}"#,
            r#"{"level":"error","msg":"Failed to copy: permission denied","object":"game/c.txt"}"#,
            r#"{"level":"notice","msg":"Failed to sync: permission denied"}"#,
            r#"{"level":"warning","msg":"Duplicate object found in source - ignoring","object":"game/d.txt"}"#,
            r#"{"level":"critical","msg":"Failed to create file system for \"cloud:backups\": didn't find section in config file (\"cloud\")"}"#,
            r#"{"level":"fatal","msg":"Failed to create file system for \"cloud:backups\": connection refused"}"#,
            r#"{"level":"error","msg":"Failed with empty object","object":""}"#,
            r#"{"msg":"No level","object":"game/e.txt"}"#,
            "",
            r#"Error: unknown command "/home/user/backups" for "rclone""#,
            "2026/12/12 00:02:53 NOTICE: Fatal error: unknown flag: --bogus-flag",
        ]
        .join("\n");

        let (events, diagnostics) = read_output(lines.as_bytes());

        // Progress is reported as events, even at warning or error level.
        assert_eq!(
            vec![
                RcloneProcessEvent::Change(CloudChange {
                    path: "game/a.txt".to_string(),
                    change: ScanChange::Different,
                }),
                RcloneProcessEvent::Change(CloudChange {
                    path: "game/b.txt".to_string(),
                    change: ScanChange::New,
                }),
                RcloneProcessEvent::Progress {
                    current: 5.0,
                    max: 10.0
                },
            ],
            events,
        );
        assert_eq!(
            vec![
                "ERROR: game/c.txt: Failed to copy: permission denied",
                "WARNING: game/d.txt: Duplicate object found in source - ignoring",
                r#"CRITICAL: Failed to create file system for "cloud:backups": didn't find section in config file ("cloud")"#,
                r#"FATAL: Failed to create file system for "cloud:backups": connection refused"#,
                "ERROR: Failed with empty object",
            ],
            Vec::from(diagnostics),
        );
    }

    #[test]
    fn read_events_keeps_diagnostics_after_progress() {
        use pretty_assertions::assert_eq;

        let progress = (1..=12)
            .map(|i| format!(r#"{{"level":"info","msg":"stats","stats":{{"bytes":{i},"totalBytes":12}}}}"#))
            .collect::<Vec<_>>()
            .join("\n");
        let errors = [
            r#"{"level":"error","msg":"Failed to copy: permission denied","object":"game/a.txt"}"#,
            r#"{"level":"critical","msg":"Failed to create file system: connection refused"}"#,
            r#"{"level":"notice","msg":"Failed to sync: connection refused"}"#,
            "Usage: rclone sync source:path dest:path [flags]",
        ]
        .join("\n");
        // Invalid UTF-8 is skipped without ending the output.
        let output = [progress.as_bytes(), b"\n\xff\n", errors.as_bytes()].concat();

        let (events, diagnostics) = read_output(&output);
        assert_eq!(
            12,
            events
                .iter()
                .filter(|x| matches!(x, RcloneProcessEvent::Progress { .. }))
                .count()
        );
        assert_eq!(
            vec![
                "ERROR: game/a.txt: Failed to copy: permission denied",
                "CRITICAL: Failed to create file system: connection refused",
            ],
            Vec::from(diagnostics)
        );
    }

    #[test]
    fn read_events_keeps_latest_failure_diagnostics() {
        let lines = (0..MAX_DIAGNOSTICS + 5)
            .map(|i| format!(r#"{{"level":"error","msg":"error {i}"}}"#))
            .collect::<Vec<_>>()
            .join("\n");
        let (_, diagnostics) = read_output(lines.as_bytes());

        assert_eq!(MAX_DIAGNOSTICS, diagnostics.len());
        assert_eq!(Some(&"ERROR: error 5".to_string()), diagnostics.front());
        assert_eq!(
            Some(&format!("ERROR: error {}", MAX_DIAGNOSTICS + 4)),
            diagnostics.back()
        );
    }

    /// Run this test binary as a stand-in for Rclone, using `fake_rclone`.
    pub(super) fn launch_fake_rclone(mode: &str) -> RcloneProcess {
        RcloneProcess::launch(
            std::env::current_exe().unwrap().to_string_lossy().to_string(),
            vec![
                "--exact".to_string(),
                "cloud::tests::fake_rclone".to_string(),
                format!("fake-rclone={mode}"),
            ],
        )
        .unwrap()
    }

    /// Wait for the process to finish, like the CLI does.
    fn wait_for_fake_rclone(process: &mut RcloneProcess) -> (Vec<RcloneProcessEvent>, Result<(), CommandError>) {
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        let mut events = vec![];
        loop {
            assert!(std::time::Instant::now() < deadline, "Rclone stand-in did not finish");
            let batch = process.events(Duration::from_millis(100));
            assert!(batch.len() <= MAX_EVENTS_PER_CHECK);
            events.extend(batch);
            if let Some(outcome) = process.succeeded() {
                return (events, outcome);
            }
        }
    }

    /// Stand-in for Rclone in tests that need a real child process.
    /// This does nothing unless `launch_fake_rclone` runs it.
    #[test]
    fn fake_rclone() {
        use std::io::Write;

        let Some(mode) = std::env::args().find_map(|x| x.strip_prefix("fake-rclone=").map(str::to_string)) else {
            return;
        };

        // The test harness only captures the print macros, so this goes straight to stderr.
        let mut stderr = std::io::stderr();
        match mode.as_str() {
            "silent" => {}
            "partial" => {
                let _ = write!(stderr, r#"{{"msg":"Copied (new)","#);
            }
            "success" => {
                // Write everything at once and exit before it can all be read.
                let output: String = (0..1000)
                    .map(|i| format!("{{\"msg\":\"Copied (new)\",\"object\":\"{i}.txt\"}}\n"))
                    .collect();
                let _ = stderr.write_all(output.as_bytes());
                std::process::exit(0);
            }
            "failure" => {
                let _ = writeln!(
                    stderr,
                    r#"{{"level":"error","msg":"Failed to copy: permission denied","object":"a.txt"}}"#
                );
                std::process::exit(1);
            }
            "loud-stdout" => {
                let mut stdout = std::io::stdout();
                for i in 0..2048 {
                    let _ = writeln!(stdout, "stdout-line-{i:04}-{}", "x".repeat(120));
                }
                let _ = stdout.flush();
                std::process::exit(1);
            }
            _ => panic!("Unknown mode: {mode}"),
        }
        std::thread::sleep(Duration::from_secs(60));
    }

    #[test]
    fn rclone_process_can_be_killed_while_waiting_for_output() {
        // Rclone may not finish a line for a long time, such as when it logs to a file instead.
        for mode in ["silent", "partial"] {
            let start = std::time::Instant::now();
            let mut process = launch_fake_rclone(mode);

            assert_eq!(
                Vec::<RcloneProcessEvent>::new(),
                process.events(Duration::from_millis(100))
            );
            assert!(process.succeeded().is_none());
            assert!(!process.kill_attempted);
            process.kill().unwrap();
            assert!(process.kill_attempted);
            assert!(start.elapsed() < Duration::from_secs(30), "{mode}");

            // Killing waits for the process, so it has already exited and been cleaned up.
            let status = process.child.try_wait().unwrap();
            assert!(status.is_some_and(|x| !x.success()), "{mode}");
        }
    }

    #[test]
    fn rclone_process_drains_large_stdout_without_deadlocking() {
        let mut process = launch_fake_rclone("loud-stdout");
        let (events, outcome) = wait_for_fake_rclone(&mut process);
        assert!(events.is_empty());
        match outcome {
            Err(CommandError::Exited { code: 1, stdout, .. }) => {
                let stdout = stdout.expect("expected retained stdout lines");
                let lines: Vec<_> = stdout.lines().collect();
                assert_eq!(MAX_DIAGNOSTICS, lines.len());
                assert!(lines.first().unwrap().starts_with("stdout-line-2028-"));
                assert!(lines.last().unwrap().starts_with("stdout-line-2047-"));
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
    }

    #[test]
    fn rclone_process_kill_succeeds_after_exit_and_zero_timeout_polls_without_blocking() {
        let mut process = launch_fake_rclone("success");
        process.child.wait().unwrap();
        // Calling kill/stop after the child has already exited should succeed cleanly.
        assert!(process.stop().is_ok());
        assert!(process.kill_attempted);

        // Drain all buffered events with zero timeout until output closes.
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        let mut total = 0;
        while !process.output_closed {
            assert!(std::time::Instant::now() < deadline, "Rclone output did not close");
            total += process.events(Duration::ZERO).len();
        }
        assert_eq!(1000, total);
        assert!(process.events(Duration::ZERO).is_empty());
        assert!(matches!(process.succeeded(), Some(Ok(()))));
    }

    #[test]
    fn rclone_process_does_not_wait_forever_for_exit() {
        // Stand in for a process that doesn't exit after being killed.
        let mut process = launch_fake_rclone("silent");
        let start = std::time::Instant::now();
        let error = RcloneProcess::wait_for_exit(&mut process.child, Duration::from_millis(200)).unwrap_err();
        assert_eq!(std::io::ErrorKind::TimedOut, error.kind());
        assert!(start.elapsed() < Duration::from_secs(10));

        process.kill().unwrap();
    }

    #[test]
    fn rclone_process_reports_all_output_before_finishing() {
        use pretty_assertions::assert_eq;

        // Rclone may exit before its output has been read.
        let mut process = launch_fake_rclone("success");
        process.child.wait().unwrap();
        assert!(process.succeeded().is_none());
        let (events, outcome) = wait_for_fake_rclone(&mut process);
        assert!(outcome.is_ok());
        assert_eq!(
            (0..1000)
                .map(|i| RcloneProcessEvent::Change(CloudChange {
                    path: format!("{i}.txt"),
                    change: ScanChange::New,
                }))
                .collect::<Vec<_>>(),
            events,
        );

        let mut process = launch_fake_rclone("failure");
        process.child.wait().unwrap();
        assert!(process.succeeded().is_none());
        match wait_for_fake_rclone(&mut process) {
            (_, Err(CommandError::Exited { code, stderr, .. })) => {
                assert_eq!(1, code);
                assert_eq!(
                    Some("ERROR: a.txt: Failed to copy: permission denied".to_string()),
                    stderr
                );
            }
            other => panic!("Unexpected outcome: {other:?}"),
        }
    }

    #[test]
    fn validate_cloud_path_and_config_precedence() {
        use pretty_assertions::assert_eq;

        assert_eq!(Err(Error::CloudPathInvalid), validate_cloud_path(""));
        assert_eq!(Err(Error::CloudPathInvalid), validate_cloud_path("/"));
        assert_eq!(Ok(()), validate_cloud_path("ludusavi-backup"));
        assert_eq!(Ok(()), validate_cloud_path("/ludusavi-backup"));

        let tmp = tempfile::tempdir().unwrap();
        let fake_rclone = StrictPath::from(tmp.path()).joined("rclone-bin");
        fake_rclone.write_with_content("").unwrap();
        let missing_rclone = StrictPath::from(tmp.path()).joined("does-not-exist");

        let mut config = Config::default();
        config.apps.rclone.path = missing_rclone;
        config.cloud.remote = None;
        // RcloneUnavailable takes precedence over CloudNotConfigured and CloudPathInvalid.
        assert_eq!(Err(Error::RcloneUnavailable), validate_cloud_config(&config, ""));

        config.apps.rclone.path = fake_rclone;
        // CloudNotConfigured takes precedence over CloudPathInvalid.
        assert_eq!(Err(Error::CloudNotConfigured), validate_cloud_config(&config, ""));

        let remote = Remote::Custom {
            id: "my-remote".to_string(),
        };
        config.cloud.remote = Some(remote.clone());
        assert_eq!(Err(Error::CloudPathInvalid), validate_cloud_config(&config, "/"));
        assert_eq!(Ok(remote), validate_cloud_config(&config, "backups"));
    }

    #[test]
    fn rclone_path_args_sync_args_and_custom_remote_noop() {
        use pretty_assertions::assert_eq;

        let rclone = Rclone::new(
            App {
                path: StrictPath::new("nonexistent-rclone-binary".to_string()),
                arguments: r#"--config "/path with spaces/rclone.conf" --transfers 4"#.to_string(),
            },
            Remote::Custom {
                id: "my-cloud".to_string(),
            },
        );

        assert_eq!("my-cloud:foo/bar/baz", rclone.path(r#"foo\bar/baz"#));
        assert_eq!(
            vec![
                "--config".to_string(),
                "/path with spaces/rclone.conf".to_string(),
                "--transfers".to_string(),
                "4".to_string(),
                "sync".to_string(),
            ],
            rclone.args(&["sync".to_string()]),
        );

        // Unbalanced quotes in custom arguments are ignored gracefully instead of panicking.
        let unbalanced = Rclone::new(
            App {
                path: StrictPath::new("rclone".to_string()),
                arguments: "--config \"unterminated".to_string(),
            },
            Remote::Custom {
                id: "my-cloud".to_string(),
            },
        );
        assert_eq!(vec!["sync".to_string()], unbalanced.args(&["sync".to_string()]));

        // Upload preview with game filters.
        let upload_preview = rclone
            .sync_args_with_env(
                &StrictPath::new("/tmp/local".to_string()),
                r#"folder\sub"#,
                SyncDirection::Upload,
                Finality::Preview,
                &["Game A".to_string(), "Game [AB] {1,2}".to_string()],
                SyncPass::Everything,
                |_| None,
            )
            .unwrap();
        assert_eq!(
            vec![
                "--config".to_string(),
                "/path with spaces/rclone.conf".to_string(),
                "--transfers".to_string(),
                "4".to_string(),
                "sync".to_string(),
                "-v".to_string(),
                "--use-json-log".to_string(),
                "--stats=100ms".to_string(),
                "--progress=false".to_string(),
                "--dry-run".to_string(),
                "--delete-excluded=false".to_string(),
                "--ignore-case=false".to_string(),
                "--include=/Game A/**".to_string(),
                r"--include=/Game \[AB\] \{1,2\}/**".to_string(),
                StrictPath::new("/tmp/local".to_string()).render(),
                "my-cloud:folder/sub".to_string(),
            ],
            upload_preview,
        );

        // Download final swaps source/destination and omits --dry-run.
        let download_final = rclone
            .sync_args_with_env(
                &StrictPath::new("/tmp/local".to_string()),
                "backups",
                SyncDirection::Download,
                Finality::Final,
                &[],
                SyncPass::Everything,
                |_| None,
            )
            .unwrap();
        assert!(!download_final.contains(&"--dry-run".to_string()));
        assert_eq!(
            vec![
                "my-cloud:backups".to_string(),
                StrictPath::new("/tmp/local".to_string()).render(),
            ],
            download_final[download_final.len() - 2..].to_vec(),
        );

        // Custom remote needs_configuration() == false, so configure/unconfigure are no-ops.
        assert!(rclone.configure_remote().is_ok());
        assert!(rclone.unconfigure_remote().is_ok());
    }

    #[test]
    fn remote_serde_skips_passwords_and_exposes_metadata_and_conversions() {
        use pretty_assertions::assert_eq;

        let secret = "super-secret-password-123";
        let ftp = Remote::Ftp {
            id: "r-ftp".to_string(),
            host: "ftp.example.com".to_string(),
            port: 2121,
            username: "alice".to_string(),
            password: secret.to_string(),
        };
        let smb = Remote::Smb {
            id: "r-smb".to_string(),
            host: "nas.local".to_string(),
            port: 445,
            username: "bob".to_string(),
            password: secret.to_string(),
        };
        let webdav = Remote::WebDav {
            id: "r-dav".to_string(),
            url: "https://dav.example.com".to_string(),
            username: "carol".to_string(),
            password: secret.to_string(),
            provider: WebDavProvider::SharepointNtlm,
        };

        // Passwords must never appear in YAML or JSON output and must default to "" on load.
        for remote in [&ftp, &smb, &webdav] {
            let yaml = serde_yaml::to_string(remote).unwrap();
            let json = serde_json::to_string(remote).unwrap();
            assert!(!yaml.contains(secret), "password leaked into YAML: {yaml}");
            assert!(!json.contains(secret), "password leaked into JSON: {json}");

            let from_yaml: Remote = serde_yaml::from_str(&yaml).unwrap();
            let from_json: Remote = serde_json::from_str(&json).unwrap();
            for loaded in [from_yaml, from_json] {
                match loaded {
                    Remote::Ftp { password, .. } | Remote::Smb { password, .. } | Remote::WebDav { password, .. } => {
                        assert_eq!("", password)
                    }
                    other => panic!("unexpected variant: {other:?}"),
                }
            }
        }

        // config_args, slug, needs_configuration, description across variants.
        assert_eq!(None, Remote::Custom { id: "c".to_string() }.config_args());
        assert!(!Remote::Custom { id: "c".to_string() }.needs_configuration());
        assert_eq!("", Remote::Custom { id: "c".to_string() }.slug());
        assert_eq!(None, Remote::Custom { id: "c".to_string() }.description());

        assert_eq!(None, Remote::Box { id: "b".to_string() }.config_args());
        assert_eq!("box", Remote::Box { id: "b".to_string() }.slug());
        assert_eq!(None, Remote::Dropbox { id: "d".to_string() }.config_args());
        assert_eq!("dropbox", Remote::Dropbox { id: "d".to_string() }.slug());
        assert_eq!(
            Some(vec!["scope=drive".to_string()]),
            Remote::GoogleDrive { id: "g".to_string() }.config_args(),
        );
        assert_eq!("drive", Remote::GoogleDrive { id: "g".to_string() }.slug());
        assert_eq!(
            Some(vec![
                "drive_type=personal".to_string(),
                "access_scopes=Files.ReadWrite,offline_access".to_string(),
            ]),
            Remote::OneDrive { id: "o".to_string() }.config_args(),
        );
        assert_eq!(
            Some(vec![
                "host=ftp.example.com".to_string(),
                "port=2121".to_string(),
                "user=alice".to_string(),
                format!("pass={secret}"),
            ]),
            ftp.config_args(),
        );
        assert_eq!(Some("alice@ftp.example.com:2121".to_string()), ftp.description());
        assert_eq!(
            Some(vec![
                "host=nas.local".to_string(),
                "port=445".to_string(),
                "user=bob".to_string(),
                format!("pass={secret}"),
            ]),
            smb.config_args(),
        );
        assert_eq!(Some("bob@nas.local:445".to_string()), smb.description());
        assert_eq!(
            Some(vec![
                "url=https://dav.example.com".to_string(),
                "user=carol".to_string(),
                format!("pass={secret}"),
                "vendor=sharepoint-ntlm".to_string(),
            ]),
            webdav.config_args(),
        );
        assert_eq!(
            Some("Sharepoint (NTLM) - https://dav.example.com".to_string()),
            webdav.description(),
        );

        // RemoteChoice <-> Remote conversions.
        assert_eq!(RemoteChoice::None, RemoteChoice::from(None));
        assert_eq!(Err(()), Remote::try_from(RemoteChoice::None));
        for &choice in RemoteChoice::ALL {
            if choice == RemoteChoice::None {
                continue;
            }
            let remote = Remote::try_from(choice).unwrap();
            assert_eq!(choice, RemoteChoice::from(Some(&remote)));
            match &remote {
                Remote::Custom { id } => assert_eq!("ludusavi", id),
                Remote::Ftp { port, .. } => assert_eq!(21, *port),
                Remote::Smb { port, .. } => assert_eq!(445, *port),
                Remote::WebDav { provider, .. } => assert_eq!(WebDavProvider::Other, *provider),
                _ => assert!(remote.id().starts_with("ludusavi-")),
            }
        }
    }

    #[test]
    fn webdav_provider_round_trips_and_rejects_invalid() {
        use std::str::FromStr;

        use pretty_assertions::assert_eq;

        assert_eq!(WebDavProvider::ALL.len(), WebDavProvider::ALL_CLI.len());
        for (&provider, &cli_slug) in WebDavProvider::ALL.iter().zip(WebDavProvider::ALL_CLI.iter()) {
            assert_eq!(cli_slug, provider.slug());
            assert_eq!(Ok(provider), WebDavProvider::from_str(provider.slug()));
            assert!(!provider.to_string().is_empty());
        }
        assert!(WebDavProvider::from_str("not-a-provider").is_err());
    }
}

#[cfg(feature = "app")]
pub mod rclone_monitor {
    use iced::{
        Subscription,
        futures::{StreamExt, channel::mpsc, stream},
    };

    use crate::{
        cloud::{RcloneProcess, RcloneProcessEvent},
        prelude::CommandError,
    };

    #[derive(Debug, Clone)]
    pub enum Event {
        Ready(mpsc::Sender<Input>),
        Data(u64, Vec<RcloneProcessEvent>),
        Succeeded(u64),
        Failed(u64, CommandError),
        /// Includes an error if Rclone could not be stopped.
        Cancelled(u64, Option<CommandError>),
    }

    #[derive(Debug)]
    pub enum Input {
        Process(u64, RcloneProcess),
        Tick,
        Cancel(u64),
    }

    struct ActiveProcess {
        id: u64,
        process: RcloneProcess,
        interval: tokio::time::Interval,
    }

    enum State {
        Starting,
        Ready {
            receiver: mpsc::Receiver<Input>,
            process: Option<ActiveProcess>,
        },
    }

    fn event_stream() -> impl iced::futures::Stream<Item = Event> {
        stream::unfold(State::Starting, |state| async move {
            match state {
                State::Starting => {
                    let (sender, receiver) = mpsc::channel(10_000);

                    Some((
                        Event::Ready(sender),
                        State::Ready {
                            receiver,
                            process: None,
                        },
                    ))
                }
                State::Ready {
                    mut receiver,
                    mut process,
                } => loop {
                    let input = match process.as_mut() {
                        Some(active) => tokio::select!(
                            // Handle cancellation before checking for more output.
                            biased;
                            input = receiver.next() => match input {
                                Some(input) => input,
                                None => return None,
                            },
                            _ = active.interval.tick() => Input::Tick,
                        ),
                        None => match receiver.next().await {
                            Some(input) => input,
                            None => return None,
                        },
                    };

                    match input {
                        Input::Process(id, new_process) => {
                            let mut interval = tokio::time::interval(std::time::Duration::from_millis(1));
                            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                            if let Some(old) = process.replace(ActiveProcess {
                                id,
                                process: new_process,
                                interval,
                            }) {
                                // Dropping the process stops Rclone and waits for it to exit.
                                let _ = tokio::task::spawn_blocking(move || drop(old.process)).await;
                            }
                        }
                        Input::Tick => {
                            if let Some(active) = process.as_mut() {
                                let id = active.id;
                                let events = active.process.events(std::time::Duration::ZERO);
                                if !events.is_empty() {
                                    return Some((Event::Data(id, events), State::Ready { receiver, process }));
                                }
                                if let Some(outcome) = active.process.succeeded() {
                                    match outcome {
                                        Ok(_) => {
                                            return Some((
                                                Event::Succeeded(id),
                                                State::Ready {
                                                    receiver,
                                                    process: None,
                                                },
                                            ));
                                        }
                                        Err(e) => {
                                            return Some((
                                                Event::Failed(id, e),
                                                State::Ready {
                                                    receiver,
                                                    process: None,
                                                },
                                            ));
                                        }
                                    }
                                }
                            }
                        }
                        Input::Cancel(cancel_id) => {
                            let error = match process.take_if(|active| active.id == cancel_id) {
                                // Stopping Rclone waits for it to exit, which can block.
                                Some(mut active) => tokio::task::spawn_blocking(move || active.process.stop().err())
                                    .await
                                    .ok()
                                    .flatten(),
                                None => None,
                            };
                            return Some((Event::Cancelled(cancel_id, error), State::Ready { receiver, process }));
                        }
                    }
                },
            }
        })
    }

    pub fn run() -> Subscription<Event> {
        Subscription::run(event_stream)
    }

    #[cfg(test)]
    mod tests {
        use std::time::Duration;

        use iced::futures::{SinkExt, StreamExt};

        use super::*;

        #[test]
        fn monitor_stays_idle_without_process_and_streams_active_process_events() {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();

            rt.block_on(async {
                let mut stream = std::pin::pin!(event_stream());
                let mut sender = match stream.next().await {
                    Some(Event::Ready(sender)) => sender,
                    other => panic!("expected Ready event, got {other:?}"),
                };

                // Idle with no process: stream stays pending without waking on a timer.
                assert!(
                    tokio::time::timeout(Duration::from_millis(20), stream.next())
                        .await
                        .is_err()
                );

                // Send a real child process and verify it streams Data and finishes with Succeeded.
                let proc = crate::cloud::tests::launch_fake_rclone("success");
                sender.send(Input::Process(42, proc)).await.unwrap();

                let mut seen_events = 0;
                loop {
                    match tokio::time::timeout(Duration::from_secs(30), stream.next())
                        .await
                        .expect("monitor timed out")
                    {
                        Some(Event::Data(42, batch)) => seen_events += batch.len(),
                        Some(Event::Succeeded(42)) => break,
                        other => panic!("unexpected event: {other:?}"),
                    }
                }
                assert_eq!(1000, seen_events);

                // Dropping the sender closes the monitor stream cleanly.
                drop(sender);
                assert!(stream.next().await.is_none());
            });
        }
    }
}
