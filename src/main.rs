mod cli;
mod gui;
mod notification;

#[cfg(test)]
mod testing;

pub(crate) const APP_ICON_BYTES: &[u8] = include_bytes!("../assets/icon.png");

/// Opt out of RivaTuner Statistics Server (RTSS) hooking and overlay injection on Windows.
/// Users can still override this with `ForceHooking=1` in an RTSS profile.
#[cfg(target_os = "windows")]
#[used]
#[unsafe(no_mangle)]
#[allow(non_upper_case_globals)]
pub static RTSSHooksCompatibility: u32 = 0;

use self::gui::Flags;
use ludusavi::{
    cloud,
    lang::{self, TRANSLATOR},
    metadata, path,
    prelude::{self, CONFIG_DIR, VERSION, app_dir},
    report, resource, scan, watch, wrap,
};

/// The logger handle must be retained until the application closes.
/// https://docs.rs/flexi_logger/0.23.1/flexi_logger/error_info/index.html#write
fn prepare_logging(debug: bool) -> Result<flexi_logger::LoggerHandle, flexi_logger::FlexiLoggerError> {
    let log_dir = app_dir().as_std_path_buf()?;
    if debug {
        flexi_logger::Logger::try_with_str("ludusavi=trace")?
            .log_to_file(
                flexi_logger::FileSpec::default()
                    .directory(log_dir)
                    .basename("ludusavi_debug")
                    .suppress_timestamp(),
            )
            .write_mode(flexi_logger::WriteMode::BufferAndFlush)
            .use_utc()
            .format_for_files(|w, now, record| {
                write!(
                    w,
                    "[{}] {} [{}] {}",
                    now.format("%Y-%m-%dT%H:%M:%S%.3fZ"),
                    record.level(),
                    record.module_path().unwrap_or("<unnamed>"),
                    record.args(),
                )
            })
            .start()
    } else {
        flexi_logger::Logger::try_with_env_or_str("ludusavi=warn")
            .or_else(|_| flexi_logger::Logger::try_with_str("ludusavi=warn"))?
            .log_to_file(flexi_logger::FileSpec::default().directory(log_dir))
            .write_mode(flexi_logger::WriteMode::BufferAndFlush)
            .rotate(
                flexi_logger::Criterion::Size(1024 * 1024 * 10),
                flexi_logger::Naming::Timestamps,
                flexi_logger::Cleanup::KeepLogFiles(4),
            )
            .use_utc()
            .format_for_files(|w, now, record| {
                write!(
                    w,
                    "[{}] {} [{}] {}",
                    now.format("%Y-%m-%dT%H:%M:%S%.3fZ"),
                    record.level(),
                    record.module_path().unwrap_or("<unnamed>"),
                    record.args(),
                )
            })
            .start()
    }
}

/// Based on: https://github.com/Traverse-Research/panic-log/blob/874a61b24a8bc8f9b07f9c26dc10b13cbc2622f9/src/lib.rs#L26
/// Modified to flush a provided log handle.
fn panic_message(payload: &(dyn std::any::Any + Send)) -> &str {
    if let Some(msg) = payload.downcast_ref::<&str>() {
        msg
    } else if let Some(msg) = payload.downcast_ref::<String>() {
        msg.as_str()
    } else {
        ""
    }
}

fn prepare_panic_hook(handle: Option<flexi_logger::LoggerHandle>) {
    let original_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread_name = std::thread::current().name().unwrap_or("<unnamed thread>").to_owned();

        let location = if let Some(panic_location) = info.location() {
            format!(
                "{}:{}:{}",
                panic_location.file(),
                panic_location.line(),
                panic_location.column()
            )
        } else {
            "<unknown location>".to_owned()
        };
        let message = panic_message(info.payload());

        let backtrace = std::backtrace::Backtrace::force_capture();

        log::error!("thread '{thread_name}' panicked at {location}:\n{message}\nstack backtrace:\n{backtrace}");

        if let Some(handle) = handle.clone() {
            handle.flush();
        }

        original_hook(info);
    }));
}

fn prepare_winit() {
    if std::env::var("WGPU_POWER_PREF").is_err() {
        unsafe {
            std::env::set_var("WGPU_POWER_PREF", "high");
        }
    }
}

/// Detach the current process from its console on Windows.
///
/// ## Testing
/// This has several edge cases and has been the source of multiple bugs.
/// If you change this, be careful and make sure to test this matrix:
///
/// * Arguments:
///   * None (double click in Windows Explorer)
///   * None (from console)
///   * `--help` (has output, but before this function is called)
///   * `backup --preview` (has output, after this function is called)
/// * Consoles:
///   * Command Prompt
///   * PowerShell
///   * Git Bash
/// * Console host for double clicking in Windows Explorer:
///   * Windows Console Host
///   * Windows Terminal
///
/// ## Alternatives
/// We have tried `#![windows_subsystem = "windows"]` plus `AttachConsole`/`AllocConsole`,
/// but that messes up the console output in Command Prompt and PowerShell
/// (a new prompt line is shown, and then the output bleeds into that line).
///
/// We have tried relaunching the program with a special environment variable,
/// but that eventually raised a false positive from Windows Defender (`Win32/Wacapew.C!ml`).
///
/// ## Considerations
/// In `assets/windows/manifest.xml`, we set `<consoleAllocationPolicy>detached</consoleAllocationPolicy>`
/// so that Windows 11 24H2+ skips allocating a console window entirely when launched outside an
/// existing terminal (e.g., double-clicking in Explorer), while still inheriting a parent console
/// and preserving CUI shell-blocking behavior when run from a terminal:
/// https://github.com/microsoft/terminal/blob/5383cb3a1bb8095e214f7d4da085ea4646db8868/doc/specs/%237335%20-%20Console%20Allocation%20Policy.md
///
/// Older Windows versions ignore `<consoleAllocationPolicy>`, and launching GUI mode from an
/// existing terminal still inherits that terminal's console, so we still call `FreeConsole`
/// as early as possible (before logging/UI setup).
/// Previously, Windows Terminal wouldn't remove the console in that case,
/// but that has been fixed: https://github.com/microsoft/terminal/issues/16174
///
/// There was also an issue where asynchronous Rclone commands would fail to spawn
/// ("The request is not supported (os error 50)"),
/// which is solved by resetting any standard device handles that pointed to the freed console
/// (https://github.com/rust-lang/rust/issues/113277).
/// We check `GetConsoleMode` beforehand so redirected file/pipe handles are preserved.
///
/// Watch out for non-obvious code paths that may defeat detachment.
/// flexi_logger's `colors` feature would cause the console to stick around
/// if logging were enabled before detaching.
#[cfg(target_os = "windows")]
unsafe fn detach_console() -> Vec<&'static str> {
    unsafe {
        use windows::Win32::{
            Foundation::HANDLE,
            System::Console::{
                CONSOLE_MODE, FreeConsole, GetConsoleMode, GetStdHandle, STD_ERROR_HANDLE, STD_HANDLE,
                STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle,
            },
        };

        let is_console_handle = |std_handle: STD_HANDLE| -> bool {
            let Ok(handle) = GetStdHandle(std_handle) else {
                return false;
            };
            if handle.is_invalid() {
                return false;
            }
            let mut mode = CONSOLE_MODE::default();
            GetConsoleMode(handle, &mut mode).is_ok()
        };

        let reset_stdin = is_console_handle(STD_INPUT_HANDLE);
        let reset_stdout = is_console_handle(STD_OUTPUT_HANDLE);
        let reset_stderr = is_console_handle(STD_ERROR_HANDLE);

        if FreeConsole().is_err() {
            return vec!["Unable to detach the console"];
        }

        let mut errors = Vec::new();
        if reset_stdin && SetStdHandle(STD_INPUT_HANDLE, HANDLE::default()).is_err() {
            errors.push("Unable to reset stdin handle");
        }
        if reset_stdout && SetStdHandle(STD_OUTPUT_HANDLE, HANDLE::default()).is_err() {
            errors.push("Unable to reset stdout handle");
        }
        if reset_stderr && SetStdHandle(STD_ERROR_HANDLE, HANDLE::default()).is_err() {
            errors.push("Unable to reset stderr handle");
        }

        errors
    }
}

#[cfg(any(target_os = "windows", test))]
fn should_detach_console(sub: Option<&cli::parse::Subcommand>, env_debug: bool) -> bool {
    if env_debug {
        return false;
    }
    match sub {
        None | Some(cli::parse::Subcommand::Gui { .. }) => true,
        Some(cli::parse::Subcommand::Wrap { gui, .. }) => *gui,
        Some(_) => false,
    }
}

#[cfg(target_os = "windows")]
fn maybe_detach_console(args: &Result<cli::parse::Cli, clap::Error>) -> Vec<&'static str> {
    let env_debug = std::env::var_os(crate::prelude::ENV_DEBUG).is_some();
    if args
        .as_ref()
        .is_ok_and(|x| should_detach_console(x.sub.as_ref(), env_debug))
    {
        unsafe { detach_console() }
    } else {
        Vec::new()
    }
}

/// Load the config, offering to reset it to defaults if it is invalid.
/// Returns `Ok(Some((config, was_reset)))` on success, `Ok(None)` if the user chose to exit,
/// or `Err(error)` if the config is invalid and we couldn't or shouldn't prompt.
fn load_config(gui: bool, force: bool) -> Result<Option<(resource::config::Config, bool)>, prelude::Error> {
    use resource::{ResourceFile, SaveableResourceFile, config::Config};

    let error = match Config::load() {
        Ok(config) => return Ok(Some((config, false))),
        Err(e) => e,
    };
    if force {
        return Err(error);
    }

    let msg = TRANSLATOR.confirm_reset_config(&error);
    match cli::ui::confirm_reset_config(gui, &msg) {
        Ok(true) => {}
        Ok(false) => return Ok(None),
        Err(_) => return Err(error),
    }

    Config::archive_invalid().map_err(|e| prelude::Error::ConfigInvalid { why: e.to_string() })?;
    let config = Config::default().initialize();
    config.save();
    Ok(Some((config, true)))
}

fn main() {
    let mut failed = false;
    let args = cli::parse();
    #[cfg(target_os = "windows")]
    let detach_errors = maybe_detach_console(&args);

    if let Some(config_dir) = args.as_ref().ok().and_then(|args| args.config.as_ref()) {
        *CONFIG_DIR.lock().unwrap() = Some(config_dir.clone());
    }
    let debug = args.as_ref().map(|x| x.debug).unwrap_or_default();

    prepare_winit();
    let logger = prepare_logging(debug);
    #[allow(clippy::useless_asref)]
    prepare_panic_hook(logger.as_ref().map(|x| x.clone()).ok());
    let flush_logger = || {
        if let Ok(logger) = &logger {
            logger.flush();
        }
    };

    log::debug!("Version: {}", *VERSION);
    log::debug!("Invocation: {:?}", std::env::args());
    #[cfg(target_os = "windows")]
    for msg in detach_errors {
        log::error!("{msg}");
    }

    let args = match args {
        Ok(x) => x,
        Err(e) => {
            match e.kind() {
                clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion => {}
                _ => {
                    log::error!("CLI failed to parse: {e}");
                }
            }
            flush_logger();
            debug_on_exit(debug);
            e.exit()
        }
    };

    let sub = args.sub.unwrap_or(cli::parse::Subcommand::Gui {
        custom_game: None,
        tray: false,
    });
    let gui = sub.gui();
    let force = sub.force();
    cli::ui::set_interactive(!args.no_interactive && !matches!(sub, cli::parse::Subcommand::Api { .. }));

    match sub {
        cli::parse::Subcommand::Gui { custom_game, tray } => {
            let flags = Flags {
                update_manifest: !args.no_manifest_update,
                custom_game,
                start_in_tray: tray,
            };

            match load_config(true, false) {
                Ok(Some((config, _))) => gui::run(flags, config),
                Ok(None) => failed = true,
                Err(e) => {
                    failed = true;
                    cli::show_error(&[], &e, true, false);
                }
            }
        }
        sub => match load_config(gui, force) {
            Ok(Some((config, false))) => {
                if let Err(e) = cli::run(sub, args.no_manifest_update, args.try_manifest_update, config) {
                    failed = true;
                    cli::show_error(&[], &e, gui, force);
                }
            }
            Ok(Some((_, true))) => {
                failed = true;
                let _ = cli::ui::alert(&[], gui, true, &TRANSLATOR.config_reset());
            }
            Ok(None) => failed = true,
            Err(e) => {
                failed = true;
                cli::show_error(&[], &e, gui, force);
            }
        },
    };

    flush_logger();
    debug_on_exit(debug);

    if failed {
        std::process::exit(1);
    }
}

fn debug_on_exit(debug: bool) {
    if debug {
        let path = app_dir();
        if let Err(e) = opener::open(path.raw()) {
            eprintln!("{}", TRANSLATOR.unable_to_open_dir(&path));
            log::error!("Unable to open directory: `{:?}` - {:?}", path, e);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::parse::{Subcommand, WrapSubcommand};

    fn wrap_subcommand(gui: bool) -> Subcommand {
        Subcommand::Wrap {
            name_source: WrapSubcommand {
                infer: None,
                name: Some("game".to_string()),
            },
            force: false,
            force_backup: false,
            force_restore: false,
            no_backup: false,
            no_restore: false,
            no_force_cloud_conflict: false,
            gui,
            path: None,
            format: None,
            compression: None,
            compression_level: None,
            full_limit: None,
            differential_limit: None,
            cloud_sync: false,
            no_cloud_sync: false,
            ask_downgrade: false,
            commands: vec!["game.exe".to_string()],
        }
    }

    #[test]
    fn should_detach_console_respects_subcommand_and_env_debug() {
        assert!(should_detach_console(None, false));
        assert!(!should_detach_console(None, true));

        let gui = Subcommand::Gui {
            custom_game: None,
            tray: false,
        };
        assert!(should_detach_console(Some(&gui), false));
        assert!(!should_detach_console(Some(&gui), true));

        let wrap_gui = wrap_subcommand(true);
        assert!(should_detach_console(Some(&wrap_gui), false));
        assert!(!should_detach_console(Some(&wrap_gui), true));

        let wrap_cli = wrap_subcommand(false);
        assert!(!should_detach_console(Some(&wrap_cli), false));

        let backup_gui = Subcommand::Backup {
            preview: false,
            path: None,
            force: false,
            no_force_cloud_conflict: false,
            wine_prefix: None,
            api: false,
            gui: true,
            sort: None,
            format: None,
            compression: None,
            compression_level: None,
            full_limit: None,
            differential_limit: None,
            self_contained: false,
            cloud_sync: false,
            no_cloud_sync: false,
            dump_registry: false,
            include_disabled: false,
            ask_downgrade: false,
            games: vec![],
        };
        assert!(!should_detach_console(Some(&backup_gui), false));

        let restore_gui = Subcommand::Restore {
            preview: false,
            path: None,
            force: false,
            no_force_cloud_conflict: false,
            api: false,
            gui: true,
            sort: None,
            backup: None,
            cloud_sync: false,
            no_cloud_sync: false,
            dump_registry: false,
            include_disabled: false,
            ask_downgrade: false,
            games: vec![],
        };
        assert!(!should_detach_console(Some(&restore_gui), false));

        let find = Subcommand::Find {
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
        };
        assert!(!should_detach_console(Some(&find), false));
    }

    #[test]
    fn panic_message_handles_str_string_and_unknown_payloads() {
        let static_msg: Box<dyn std::any::Any + Send> = Box::new("static boom");
        let owned_msg: Box<dyn std::any::Any + Send> = Box::new(format!("formatted {}", 42));
        let other: Box<dyn std::any::Any + Send> = Box::new(123u32);

        assert_eq!("static boom", panic_message(&*static_msg));
        assert_eq!("formatted 42", panic_message(&*owned_msg));
        assert_eq!("", panic_message(&*other));
    }
}
