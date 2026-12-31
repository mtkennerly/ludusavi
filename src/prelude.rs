use std::{
    io::{self, Read},
    num::NonZeroUsize,
    path::PathBuf,
    process::{Child, Command, Output},
    sync::{
        LazyLock, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

#[cfg(feature = "app")]
use std::sync::Arc;

use itertools::Itertools;

pub use crate::path::StrictPath;
use crate::{path::CommonPath, resource::manifest::Os};

pub static VERSION: LazyLock<&'static str> =
    LazyLock::new(|| option_env!("LUDUSAVI_VERSION").unwrap_or(env!("CARGO_PKG_VERSION")));
pub static USER_AGENT: LazyLock<String> = LazyLock::new(|| format!("ludusavi/{}", *VERSION));
pub static VARIANT: Option<&'static str> = option_env!("LUDUSAVI_VARIANT");
pub static CANONICAL_VERSION: LazyLock<(u32, u32, u32)> = LazyLock::new(|| {
    let version_parts: Vec<u32> = env!("CARGO_PKG_VERSION")
        .split('.')
        .map(|x| x.parse().unwrap_or(0))
        .collect();
    if version_parts.len() != 3 {
        (0, 0, 0)
    } else {
        (version_parts[0], version_parts[1], version_parts[2])
    }
});

pub type AnyError = Box<dyn std::error::Error>;

pub const SKIP: &str = "<skip>";
pub const APP_DIR_NAME: &str = "ludusavi";
pub const LINUX_APP_ID: &str = "com.mtkennerly.ludusavi";
const PORTABLE_FLAG_FILE_NAME: &str = "ludusavi.portable";
pub const INVALID_FILE_CHARS: &[char] = &['\\', '/', ':', '*', '?', '"', '<', '>', '|', '\0'];

pub static STEAM_DECK: LazyLock<bool> =
    LazyLock::new(|| Os::HOST == Os::Linux && StrictPath::new("/home/deck".to_string()).exists());
pub static FLATPAK_ID: LazyLock<Option<String>> = LazyLock::new(|| {
    (Os::HOST == Os::Linux)
        .then(|| std::env::var("FLATPAK_ID").ok())
        .flatten()
        .filter(|id| !id.trim().is_empty())
});
pub static FLATPAK: LazyLock<bool> = LazyLock::new(|| {
    Os::HOST == Os::Linux && (FLATPAK_ID.is_some() || StrictPath::new("/.flatpak-info".to_string()).exists())
});
pub static OS_USERNAME: LazyLock<String> = LazyLock::new(whoami::username);

pub static AVAILABLE_PARALELLISM: LazyLock<Option<NonZeroUsize>> =
    LazyLock::new(|| std::thread::available_parallelism().ok());

pub static CONFIG_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

#[cfg(feature = "app")]
static HANDLER_SIGINT: Mutex<Option<signal_hook::SigId>> = Mutex::new(None);

pub const ENV_DEBUG: &str = "LUDUSAVI_DEBUG";
const ENV_THREADS: &str = "LUDUSAVI_THREADS";
pub const ENV_LINUX_APP_ID: &str = "LUDUSAVI_LINUX_APP_ID";

pub fn linux_app_id() -> String {
    std::env::var(ENV_LINUX_APP_ID)
        .ok()
        .filter(|id| !id.trim().is_empty())
        .or_else(|| FLATPAK_ID.clone())
        .unwrap_or_else(|| LINUX_APP_ID.to_string())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Finality {
    #[default]
    Preview,
    Final,
}

impl Finality {
    pub fn preview(&self) -> bool {
        *self == Self::Preview
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Privacy {
    Public,
    Private,
}

impl Privacy {
    pub fn sensitive(&self) -> bool {
        *self == Self::Private
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncDirection {
    Upload,
    Download,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    ManifestInvalid {
        why: String,
        identifier: Option<String>,
    },
    ManifestCannotBeUpdated {
        identifier: Option<String>,
    },
    ConfigInvalid {
        why: String,
    },
    CliUnrecognizedGames {
        games: Vec<String>,
    },
    CliUnableToRequestConfirmation,
    CliBackupIdWithMultipleGames,
    CliInvalidBackupId,
    NoSaveDataFound,
    GameIsUnrecognized,
    SomeEntriesFailed,
    CannotPrepareBackupTarget {
        path: StrictPath,
    },
    UnreadableBackupMapping {
        path: StrictPath,
        why: String,
    },
    UnableToSaveBackupMapping {
        path: StrictPath,
        why: String,
    },
    BackupEditFailed {
        game: String,
        source: Box<Error>,
    },
    MissingBackupMapping {
        path: StrictPath,
    },
    RestorationSourceInvalid {
        path: StrictPath,
    },
    #[cfg_attr(not(target_os = "windows"), allow(unused))]
    RegistryIssue,
    UnableToOpenDir(StrictPath),
    UnableToOpenUrl(String),
    RcloneUnavailable,
    CloudNotConfigured,
    CloudPathInvalid,
    UnableToConfigureCloud(CommandError),
    UnableToSaveCloudConfig {
        path: StrictPath,
        why: String,
    },
    /// Remotes that Rclone listed before setup were gone afterwards, so the setup wasn't rolled back.
    CloudRollbackSkipped {
        missing: Vec<String>,
    },
    UnableToSynchronizeCloud(CommandError),
    CloudConflict,
    GameDidNotLaunch {
        why: String,
    },
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandError {
    Launched {
        program: String,
        args: Vec<String>,
        raw: String,
    },
    Terminated {
        program: String,
        args: Vec<String>,
    },
    Exited {
        program: String,
        args: Vec<String>,
        code: i32,
        stdout: Option<String>,
        stderr: Option<String>,
    },
    /// The command could not be stopped, so it may still be running.
    Unstopped {
        program: String,
        args: Vec<String>,
        raw: String,
    },
}

impl CommandError {
    pub fn command(&self) -> String {
        let (program, args) = match self {
            Self::Launched { program, args, .. } => (program, args),
            Self::Terminated { program, args } => (program, args),
            Self::Exited { program, args, .. } => (program, args),
            Self::Unstopped { program, args, .. } => (program, args),
        };

        let program = quote(program);
        let args = args.iter().map(quote).join(" ");

        format!("{program} {args}")
    }
}

fn macos_app_bundle_parent(exe_dir: &StrictPath) -> Option<StrictPath> {
    let rendered = exe_dir.render().to_ascii_lowercase();
    let prefix = rendered.strip_suffix(".app/contents/macos")?;
    if prefix.is_empty() || prefix.ends_with('/') {
        return None;
    }

    exe_dir.parent()?.parent()?.parent()
}

fn portable_app_dir_direct(exe: &StrictPath, check_macos_bundle: bool) -> Option<StrictPath> {
    let exe_dir = exe.parent()?;
    if exe_dir.joined(PORTABLE_FLAG_FILE_NAME).exists() {
        return Some(exe_dir);
    }

    if check_macos_bundle
        && let Some(bundle_parent) = macos_app_bundle_parent(&exe_dir)
        && bundle_parent.joined(PORTABLE_FLAG_FILE_NAME).exists()
    {
        return Some(bundle_parent);
    }

    None
}

fn portable_app_dir(exe: &StrictPath, check_macos_bundle: bool) -> Option<StrictPath> {
    if let Some(dir) = portable_app_dir_direct(exe, check_macos_bundle) {
        return Some(dir);
    }

    let resolved = StrictPath::new(exe.interpret().ok()?);
    if resolved == *exe {
        return None;
    }

    portable_app_dir_direct(&resolved, check_macos_bundle)
}

fn resolve_config_dir(dir: &std::path::Path) -> StrictPath {
    if dir.is_absolute() {
        StrictPath::from(dir)
    } else {
        StrictPath::relative(
            dir.to_string_lossy().into_owned(),
            StrictPath::cwd().ok().map(|x| x.render()),
        )
    }
}

pub fn app_dir() -> StrictPath {
    if let Some(dir) = CONFIG_DIR.lock().unwrap().as_ref() {
        return resolve_config_dir(dir);
    }

    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = portable_app_dir(&StrictPath::from(exe), cfg!(target_os = "macos"))
    {
        return dir;
    }

    if let Some(config) = CommonPath::Config.get() {
        StrictPath::new(format!("{config}/{APP_DIR_NAME}"))
    } else {
        StrictPath::relative(APP_DIR_NAME.to_string(), StrictPath::cwd().ok().map(|x| x.render()))
    }
}

pub fn filter_map_walkdir(context: &str, e: Result<walkdir::DirEntry, walkdir::Error>) -> Option<walkdir::DirEntry> {
    if let Err(e) = &e {
        log::warn!("[{context}] failed to walk: {:?} | {e:?}", e.path());
    }
    e.ok()
}

pub fn sha1(content: String) -> String {
    use sha1::Digest;
    let mut hasher = sha1::Sha1::new();
    hasher.update(content);
    format!("{:x}", hasher.finalize())
}

fn parse_threads(raw: &str) -> Option<NonZeroUsize> {
    if let Ok(threads) = raw.parse::<NonZeroUsize>() {
        log::debug!("Using threads '{}' from {} environment variable", raw, ENV_THREADS);
        Some(threads)
    } else {
        log::warn!(
            "Ignoring invalid threads '{}' from {} environment variable",
            raw,
            ENV_THREADS
        );
        None
    }
}

pub fn get_threads_from_env() -> Option<NonZeroUsize> {
    std::env::var(ENV_THREADS).ok().and_then(|raw| parse_threads(&raw))
}

pub fn initialize_rayon(threads: NonZeroUsize) {
    let _ = rayon::ThreadPoolBuilder::new()
        .num_threads(threads.get())
        .build_global();
}

fn quote(text: impl AsRef<str>) -> String {
    let text = text.as_ref();

    if text.contains(' ') {
        format!("\"{text}\"")
    } else {
        text.to_owned()
    }
}

pub struct CommandOutput {
    #[allow(unused)]
    pub code: i32,
    pub stdout: String,
    #[allow(unused)]
    pub stderr: String,
}

/// Rclone normally exits immediately when killed, but don't wait forever if it can't.
const KILL_TIMEOUT: Duration = Duration::from_secs(5);

pub fn stop_child(child: &mut Child) -> io::Result<()> {
    match child.try_wait() {
        Ok(Some(_)) => Ok(()),
        Ok(None) => match child.kill() {
            Ok(()) => wait_for_exit(child, KILL_TIMEOUT),
            // The child may have exited between `try_wait` and `kill`.
            Err(_) if matches!(child.try_wait(), Ok(Some(_))) => Ok(()),
            Err(e) => Err(e),
        },
        Err(e) => Err(e),
    }
}

pub(crate) fn wait_for_exit(child: &mut std::process::Child, timeout: Duration) -> Result<(), std::io::Error> {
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

fn drain(mut pipe: impl Read + Send + 'static) -> std::thread::JoinHandle<io::Result<Vec<u8>>> {
    std::thread::spawn(move || {
        let mut bytes = vec![];
        pipe.read_to_end(&mut bytes)?;
        Ok(bytes)
    })
}

/// Like `Command::output`, but stop the child once `cancel` is set.
/// `Err(None)` means it was stopped, and `Err(Some(_))` that stopping it failed.
fn output_unless_cancelled(
    command: &mut Command,
    cancel: &AtomicBool,
) -> Result<io::Result<Output>, Option<io::Error>> {
    if cancel.load(Ordering::Relaxed) {
        return Err(None);
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(e) => return Ok(Err(e)),
    };
    let stdout = drain(child.stdout.take().unwrap());
    let stderr = drain(child.stderr.take().unwrap());
    loop {
        if cancel.load(Ordering::Relaxed) {
            // Don't wait for the readers when stopping the child.
            return Err(stop_child(&mut child).err());
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                let read = |reader: std::thread::JoinHandle<io::Result<Vec<u8>>>| reader.join().unwrap();
                return Ok(read(stdout).and_then(|stdout| {
                    Ok(Output {
                        status,
                        stdout,
                        stderr: read(stderr)?,
                    })
                }));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => {
                let _ = stop_child(&mut child);
                return Ok(Err(e));
            }
        }
    }
}

pub fn run_command(
    executable: &str,
    args: &[&str],
    success: &[i32],
    privacy: Privacy,
    cancel: Option<&AtomicBool>,
) -> Result<CommandOutput, CommandError> {
    let mut command = std::process::Command::new(executable);
    command.stdin(std::process::Stdio::null());
    command.stdout(std::process::Stdio::piped());
    command.stderr(std::process::Stdio::piped());
    command.args(args);

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(windows::Win32::System::Threading::CREATE_NO_WINDOW.0);
    }

    let collect_args = || {
        if privacy.sensitive() {
            vec!["**REDACTED**".to_string()]
        } else {
            args.iter().map(|x| x.to_string()).collect()
        }
    };
    let format_args = || {
        if privacy.sensitive() {
            "**REDACTED**".to_string()
        } else {
            args.iter().map(|x| x.to_string()).join(" ")
        }
    };
    log::debug!("Running command: {} {:?}", executable, collect_args());

    let output = match cancel {
        None => command.output(),
        Some(cancel) => match output_unless_cancelled(&mut command, cancel) {
            Ok(output) => output,
            Err(None) => {
                log::warn!("Command terminated: {} {}", executable, format_args());
                return Err(CommandError::Terminated {
                    program: executable.to_string(),
                    args: collect_args(),
                });
            }
            Err(Some(error)) => {
                log::warn!("Command could not be stopped: {} {}", executable, format_args());
                return Err(CommandError::Unstopped {
                    program: executable.to_string(),
                    args: collect_args(),
                    raw: error.to_string(),
                });
            }
        },
    };

    match output {
        Ok(output) => match output.status.code() {
            Some(code) if success.contains(&code) => {
                log::debug!("Command succeeded with {}: {} {}", code, executable, format_args());

                let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
                let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();

                Ok(CommandOutput { code, stdout, stderr })
            }
            Some(code) => {
                log::error!("Command failed with {}: {} {}", code, executable, format_args());

                let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
                let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
                log::error!("Command stdout: {}", stdout);
                log::error!("Command stderr: {}", stderr);

                Err(CommandError::Exited {
                    program: executable.to_string(),
                    args: collect_args(),
                    code,
                    stdout: (!stdout.is_empty()).then_some(stdout),
                    stderr: (!stderr.is_empty()).then_some(stderr),
                })
            }
            None => {
                log::warn!("Command terminated: {} {}", executable, format_args());
                Err(CommandError::Terminated {
                    program: executable.to_string(),
                    args: collect_args(),
                })
            }
        },
        Err(error) => {
            log::warn!("Command did not launch: {} {}", executable, format_args());
            Err(CommandError::Launched {
                program: executable.to_string(),
                args: collect_args(),
                raw: error.to_string(),
            })
        }
    }
}

#[cfg(feature = "app")]
pub fn register_sigint() -> Arc<AtomicBool> {
    let flag = Arc::new(AtomicBool::new(false));

    let guard = HANDLER_SIGINT.lock();
    if let Ok(mut guard) = guard {
        // Add the new handler before removing the old one, so that Ctrl-C is never ignored in between.
        let res = signal_hook::flag::register(signal_hook::consts::SIGINT, flag.clone());
        if let Some(id) = guard.take() {
            signal_hook::low_level::unregister(id);
        }
        if let Ok(id) = res {
            *guard = Some(id);
        }
    }

    flag
}

#[cfg(feature = "app")]
pub fn unregister_sigint() {
    let guard = HANDLER_SIGINT.lock();
    if let Ok(mut guard) = guard {
        // Add the default handler before removing the old one, so that Ctrl-C is never ignored in between.
        let res = signal_hook::flag::register_conditional_default(
            signal_hook::consts::SIGINT,
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
        );
        if let Some(id) = guard.take() {
            signal_hook::low_level::unregister(id);
        }
        if let Ok(id) = res {
            *guard = Some(id);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditDirection {
    Up,
    Down,
}

impl EditDirection {
    pub fn shift(&self, index: usize) -> usize {
        match self {
            Self::Up => index - 1,
            Self::Down => index + 1,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditAction {
    Add,
    Change(usize, String),
    Remove(usize),
    Move(usize, EditDirection),
}

impl EditAction {
    pub fn move_up(index: usize) -> Self {
        Self::Move(index, EditDirection::Up)
    }

    pub fn move_down(index: usize) -> Self {
        Self::Move(index, EditDirection::Down)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RedirectEditActionField {
    Source,
    Target,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Security {
    /// Enable certificate and hostname validation when performing downloads.
    #[default]
    Safe,
    /// Disable certificate and hostname validation when performing downloads.
    Unsafe,
}

pub fn get_reqwest_client(security: Security) -> reqwest::Client {
    match security {
        Security::Safe => reqwest::Client::new(),
        Security::Unsafe => reqwest::ClientBuilder::new()
            .danger_accept_invalid_certs(true)
            .danger_accept_invalid_hostnames(true)
            .build()
            .unwrap(),
    }
}

pub fn get_reqwest_blocking_client(security: Security) -> reqwest::blocking::Client {
    match security {
        Security::Safe => reqwest::blocking::Client::new(),
        Security::Unsafe => reqwest::blocking::ClientBuilder::new()
            .danger_accept_invalid_certs(true)
            .danger_accept_invalid_hostnames(true)
            .build()
            .unwrap(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root() -> (tempfile::TempDir, StrictPath) {
        let tmp = tempfile::tempdir().unwrap();
        let root = StrictPath::new(StrictPath::from(tmp.path()).render());
        (tmp, root)
    }

    #[test]
    fn portable_app_dir_detects_flag_next_to_exe() {
        let (_tmp, root) = temp_root();
        let exe = root.joined("ludusavi");
        root.joined(PORTABLE_FLAG_FILE_NAME).write_with_content("").unwrap();

        assert_eq!(portable_app_dir(&exe, false), Some(root));
    }

    #[test]
    fn portable_app_dir_detects_flag_next_to_macos_app_bundle() {
        let (_tmp, root) = temp_root();
        let macos_dir = root.joined("Ludusavi.app/Contents/MacOS");
        macos_dir.create_dirs().unwrap();
        let exe = macos_dir.joined("Ludusavi");
        root.joined(PORTABLE_FLAG_FILE_NAME).write_with_content("").unwrap();

        assert_eq!(portable_app_dir(&exe, true), Some(root));
        assert_eq!(portable_app_dir(&exe, false), None);
    }

    #[test]
    fn portable_app_dir_prefers_exe_dir_over_macos_bundle_parent() {
        let (_tmp, root) = temp_root();
        let macos_dir = root.joined("Ludusavi.app/Contents/MacOS");
        macos_dir.create_dirs().unwrap();
        let exe = macos_dir.joined("Ludusavi");
        root.joined(PORTABLE_FLAG_FILE_NAME).write_with_content("").unwrap();
        macos_dir
            .joined(PORTABLE_FLAG_FILE_NAME)
            .write_with_content("")
            .unwrap();

        assert_eq!(portable_app_dir(&exe, true), Some(macos_dir));
    }

    #[test]
    fn portable_app_dir_ignores_non_bundle_ancestors() {
        let (_tmp, root) = temp_root();
        let nested_dir = root.joined("not-a-bundle/Contents/MacOS");
        nested_dir.create_dirs().unwrap();
        let exe = nested_dir.joined("Ludusavi");
        root.joined(PORTABLE_FLAG_FILE_NAME).write_with_content("").unwrap();

        assert_eq!(portable_app_dir(&exe, true), None);
    }

    #[cfg(unix)]
    #[test]
    fn portable_app_dir_follows_symlink_to_macos_app_bundle() {
        let (_tmp, root) = temp_root();
        let portable_root = root.joined("portable");
        let macos_dir = portable_root.joined("Ludusavi.app/Contents/MacOS");
        macos_dir.create_dirs().unwrap();
        let real_exe = macos_dir.joined("Ludusavi");
        real_exe.write_with_content("").unwrap();
        portable_root
            .joined(PORTABLE_FLAG_FILE_NAME)
            .write_with_content("")
            .unwrap();

        let bin_dir = root.joined("bin");
        bin_dir.create_dirs().unwrap();
        let link_exe = bin_dir.joined("ludusavi");
        std::os::unix::fs::symlink(real_exe.as_std_path_buf().unwrap(), link_exe.as_std_path_buf().unwrap()).unwrap();

        let expected = StrictPath::new(portable_root.interpret().unwrap());
        assert_eq!(portable_app_dir(&link_exe, true), Some(expected));
        assert_eq!(portable_app_dir(&link_exe, false), None);

        // A portable flag next to the symlink itself takes precedence over the target.
        bin_dir.joined(PORTABLE_FLAG_FILE_NAME).write_with_content("").unwrap();
        assert_eq!(portable_app_dir(&link_exe, true), Some(bin_dir));
    }

    #[test]
    fn macos_app_bundle_parent_handles_case_insensitivity_and_nameless_bundle() {
        let (_tmp, root) = temp_root();
        let mixed = root.joined("Ludusavi.APP/CONTENTS/MACOS");
        assert_eq!(macos_app_bundle_parent(&mixed), Some(root.clone()));

        let nameless = root.joined(".app/Contents/MacOS");
        assert_eq!(macos_app_bundle_parent(&nameless), None);

        let bare = StrictPath::new(".app/Contents/MacOS".to_string());
        assert_eq!(macos_app_bundle_parent(&bare), None);
    }

    #[test]
    fn command_error_formats_and_quotes_commands() {
        let launched = CommandError::Launched {
            program: "/path with spaces/tool".to_string(),
            args: vec!["--flag".to_string(), "value with spaces".to_string()],
            raw: "not found".to_string(),
        };
        assert_eq!(
            "\"/path with spaces/tool\" --flag \"value with spaces\"",
            launched.command(),
        );

        let terminated = CommandError::Terminated {
            program: "rclone".to_string(),
            args: vec!["sync".to_string(), "a b".to_string()],
        };
        assert_eq!("rclone sync \"a b\"", terminated.command());

        let exited = CommandError::Exited {
            program: "rclone".to_string(),
            args: vec!["--verbose".to_string()],
            code: 2,
            stdout: None,
            stderr: None,
        };
        assert_eq!("rclone --verbose", exited.command());
    }

    #[test]
    fn run_command_handles_success_exit_error_launch_error_and_privacy_redaction() {
        #[cfg(target_os = "windows")]
        let (shell, flag) = ("cmd", "/C");
        #[cfg(not(target_os = "windows"))]
        let (shell, flag) = ("sh", "-c");

        // Success with trimmed stdout.
        let ok = run_command(shell, &[flag, "echo hello world"], &[0], Privacy::Public, None).unwrap();
        assert_eq!(0, ok.code);
        assert_eq!("hello world", ok.stdout);
        assert_eq!("", ok.stderr);

        // Non-zero exit with Privacy::Public preserves args and separates non-empty vs empty streams.
        let err_public = run_command(shell, &[flag, "echo oops 1>&2 && exit 7"], &[0], Privacy::Public, None)
            .err()
            .unwrap();
        match err_public {
            CommandError::Exited {
                program,
                args,
                code,
                stdout,
                stderr,
            } => {
                assert_eq!(shell, program);
                assert_eq!(vec![flag.to_string(), "echo oops 1>&2 && exit 7".to_string()], args);
                assert_eq!(7, code);
                assert_eq!(None, stdout);
                assert_eq!(Some("oops".to_string()), stderr);
            }
            other => panic!("expected Exited, got {other:?}"),
        }

        // Non-zero exit with Privacy::Private redacts args.
        let err_private = run_command(shell, &[flag, "exit 3"], &[0], Privacy::Private, None)
            .err()
            .unwrap();
        match err_private {
            CommandError::Exited {
                args,
                code,
                stdout,
                stderr,
                ..
            } => {
                assert_eq!(vec!["**REDACTED**".to_string()], args);
                assert_eq!(3, code);
                assert_eq!(None, stdout);
                assert_eq!(None, stderr);
            }
            other => panic!("expected Exited, got {other:?}"),
        }

        // Nonexistent executable returns Launched and respects Privacy.
        let missing = "ludusavi-definitely-nonexistent-binary-xyz";
        let launch_public = run_command(missing, &["secret-arg"], &[0], Privacy::Public, None)
            .err()
            .unwrap();
        assert!(matches!(
            launch_public,
            CommandError::Launched { ref args, .. } if args == &vec!["secret-arg".to_string()]
        ));

        let launch_private = run_command(missing, &["secret-arg"], &[0], Privacy::Private, None)
            .err()
            .unwrap();
        assert!(matches!(
            launch_private,
            CommandError::Launched { ref args, .. } if args == &vec!["**REDACTED**".to_string()]
        ));
    }

    #[test]
    fn parse_threads_handles_valid_and_invalid_values() {
        assert_eq!(NonZeroUsize::new(1), parse_threads("1"));
        assert_eq!(NonZeroUsize::new(8), parse_threads("8"));
        assert_eq!(None, parse_threads("0"));
        assert_eq!(None, parse_threads("-2"));
        assert_eq!(None, parse_threads("abc"));
        assert_eq!(None, parse_threads(""));
    }

    #[test]
    fn sha1_matches_known_vectors() {
        assert_eq!("da39a3ee5e6b4b0d3255bfef95601890afd80709", sha1(String::new()));
        assert_eq!("a9993e364706816aba3e25717850c26c9cd0d89d", sha1("abc".to_string()));
    }

    #[test]
    fn security_serde_round_trips() {
        assert_eq!("\"safe\"", serde_json::to_string(&Security::Safe).unwrap());
        assert_eq!("\"unsafe\"", serde_json::to_string(&Security::Unsafe).unwrap());
        assert_eq!(Security::Safe, serde_json::from_str("\"safe\"").unwrap());
        assert_eq!(Security::Unsafe, serde_json::from_str("\"unsafe\"").unwrap());
    }

    #[test]
    fn resolve_config_dir_handles_relative_paths() {
        let resolved = resolve_config_dir(std::path::Path::new("./my-config"));
        let expected = StrictPath::cwd().unwrap().joined("my-config");
        assert_eq!(expected.interpret(), resolved.interpret());
    }
}
