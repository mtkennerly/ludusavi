use std::sync::atomic::{AtomicBool, Ordering};

use crate::{
    lang::TRANSLATOR,
    prelude::{Error, SyncDirection},
};

static INTERACTIVE: AtomicBool = AtomicBool::new(true);

pub fn set_interactive(value: bool) {
    INTERACTIVE.store(value, Ordering::Relaxed);
}

pub fn is_interactive() -> bool {
    INTERACTIVE.load(Ordering::Relaxed)
}

fn ensure_interactive(gui: bool) -> Result<(), Error> {
    if !is_interactive() {
        return Err(Error::CliUnableToRequestConfirmation);
    }

    if !gui {
        use std::io::IsTerminal;

        if !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
            return Err(Error::CliUnableToRequestConfirmation);
        }
    }

    Ok(())
}

/// GUI looks nicer with an extra empty line as separator, but for terminals a single
/// newline is sufficient
fn get_separator(gui: bool) -> &'static str {
    match gui {
        true => "\n\n",
        false => "\n",
    }
}

fn title(games: &[String]) -> String {
    match games.len() {
        0 => TRANSLATOR.app_name(),
        1 => format!("{} - {}", TRANSLATOR.app_name(), games[0]),
        total => format!("{} - {}: {}", TRANSLATOR.app_name(), TRANSLATOR.total_games(), total),
    }
}

fn pause() -> Result<(), Error> {
    use std::io::prelude::{Read, Write};

    let mut stdin = std::io::stdin();
    let mut stdout = std::io::stdout();

    // TODO: Must be a string literal. Can we support translation?
    write!(stdout, "Press any key to continue...").map_err(|_| Error::CliUnableToRequestConfirmation)?;
    stdout.flush().map_err(|_| Error::CliUnableToRequestConfirmation)?;

    stdin
        .read(&mut [0u8])
        .map_err(|_| Error::CliUnableToRequestConfirmation)?;

    Ok(())
}

pub fn alert_with_raw_error(games: &[String], gui: bool, force: bool, msg: &str, error: &str) -> Result<(), Error> {
    alert(
        games,
        gui,
        force,
        &format!("{}{}{}", msg, get_separator(gui), TRANSLATOR.prefix_error(error)),
    )
}

pub fn alert_with_error(games: &[String], gui: bool, force: bool, msg: &str, error: &Error) -> Result<(), Error> {
    alert(
        games,
        gui,
        force,
        &format!("{}{}{}", msg, get_separator(gui), TRANSLATOR.handle_error(error)),
    )
}

fn confirm_reset_config_buttons(exit: String, defaults: String) -> rfd::MessageButtons {
    if cfg!(any(target_os = "windows", target_os = "macos")) {
        // Windows TaskDialog and macOS NSAlert treat the first button as the default (Enter),
        // while Escape/close maps to Cancel rather than the second custom button.
        rfd::MessageButtons::OkCancelCustom(exit, defaults)
    } else {
        // rfd's GTK3 backend assigns GTK_RESPONSE_CANCEL to the second button,
        // which GTK triggers on Escape; keep the safe Exit action on Cancel.
        rfd::MessageButtons::OkCancelCustom(defaults, exit)
    }
}

pub fn confirm_reset_config(gui: bool, msg: &str) -> Result<bool, Error> {
    ensure_interactive(gui)?;

    let defaults = TRANSLATOR.reset_all_settings_button();
    let exit = TRANSLATOR.exit_button();

    if gui {
        let choice = matches!(
            rfd::MessageDialog::new()
                .set_title(TRANSLATOR.app_name())
                .set_description(msg)
                .set_level(rfd::MessageLevel::Warning)
                .set_buttons(confirm_reset_config_buttons(exit, defaults.clone()))
                .show(),
            rfd::MessageDialogResult::Custom(raw) if raw == defaults
        );
        log::debug!("User responded: {}", choice);
        Ok(choice)
    } else {
        let options = [&exit, &defaults];
        match dialoguer::Select::new()
            .with_prompt(msg)
            .items(&options)
            .default(0)
            .interact()
        {
            Ok(index) => {
                let choice = index == 1;
                log::debug!("User responded: {} -> {}", index, choice);
                Ok(choice)
            }
            Err(err) => {
                log::error!("Unable to request confirmation: {:?}", err);
                Err(Error::CliUnableToRequestConfirmation)
            }
        }
    }
}

pub fn alert(games: &[String], gui: bool, force: bool, msg: &str) -> Result<(), Error> {
    log::debug!("Showing alert to user (GUI={}, force={}): {}", gui, force, msg);
    if gui && is_interactive() {
        rfd::MessageDialog::new()
            .set_title(title(games))
            .set_description(msg)
            .set_level(rfd::MessageLevel::Error)
            .set_buttons(rfd::MessageButtons::Ok)
            .show();
        Ok(())
    } else if gui {
        eprintln!("{msg}");
        Ok(())
    } else if !force {
        // TODO: Dialoguer doesn't have an alert type.
        // https://github.com/console-rs/dialoguer/issues/287
        println!("{msg}");
        ensure_interactive(false)?;
        pause()
    } else {
        println!("{msg}");
        Ok(())
    }
}

pub fn confirm_with_question(
    games: &[String],
    gui: bool,
    force: bool,
    preview: bool,
    msg: &str,
    question: &str,
) -> Result<bool, Error> {
    if force || preview {
        _ = alert(games, gui, true, msg);
        return Ok(true);
    }

    confirm(
        games,
        gui,
        force,
        preview,
        &format!("{}{}{}", msg, get_separator(gui), question),
    )
}

pub fn confirm(games: &[String], gui: bool, force: bool, preview: bool, msg: &str) -> Result<bool, Error> {
    log::debug!(
        "Showing confirmation to user (GUI={}, force={}, preview={}): {}",
        gui,
        force,
        preview,
        msg
    );

    if force || preview {
        return Ok(true);
    }

    ensure_interactive(gui)?;

    if gui {
        let choice = match rfd::MessageDialog::new()
            .set_title(title(games))
            .set_description(msg)
            .set_level(rfd::MessageLevel::Info)
            .set_buttons(rfd::MessageButtons::YesNo)
            .show()
        {
            rfd::MessageDialogResult::Yes => true,
            rfd::MessageDialogResult::No => false,
            rfd::MessageDialogResult::Ok => true,
            rfd::MessageDialogResult::Cancel => false,
            rfd::MessageDialogResult::Custom(_) => false,
        };
        log::debug!("User responded: {}", choice);
        Ok(choice)
    } else {
        match dialoguer::Confirm::new().with_prompt(msg).interact() {
            Ok(value) => {
                log::debug!("User responded: {}", value);
                Ok(value)
            }
            Err(err) => {
                log::error!("Unable to request confirmation: {:?}", err);
                Err(Error::CliUnableToRequestConfirmation)
            }
        }
    }
}

fn parse_response(raw: &str) -> Option<SyncDirection> {
    if raw == TRANSLATOR.download_button() {
        Some(SyncDirection::Download)
    } else if raw == TRANSLATOR.upload_button() {
        Some(SyncDirection::Upload)
    } else {
        None
    }
}

pub fn ask_cloud_conflict(
    games: &[String],
    gui: bool,
    force: bool,
    preview: bool,
) -> Result<Option<SyncDirection>, Error> {
    let msg = TRANSLATOR.cloud_synchronize_conflict();

    log::debug!(
        "Asking user about cloud conflict (GUI={}, force={}, preview={}): {}",
        gui,
        force,
        preview,
        msg,
    );

    if force || preview {
        return Ok(None);
    }

    ensure_interactive(gui)?;

    if gui {
        let choice = match rfd::MessageDialog::new()
            .set_title(title(games))
            .set_description(msg)
            .set_level(rfd::MessageLevel::Info)
            .set_buttons(rfd::MessageButtons::YesNoCancelCustom(
                TRANSLATOR.ignore_button(),
                TRANSLATOR.download_button(),
                TRANSLATOR.upload_button(),
            ))
            .show()
        {
            rfd::MessageDialogResult::Yes => None,
            rfd::MessageDialogResult::No => None,
            rfd::MessageDialogResult::Ok => None,
            rfd::MessageDialogResult::Cancel => None,
            rfd::MessageDialogResult::Custom(raw) => parse_response(&raw),
        };
        log::debug!("User responded: {:?}", choice);
        Ok(choice)
    } else {
        let options = vec![
            TRANSLATOR.ignore_button(),
            TRANSLATOR.download_button(),
            TRANSLATOR.upload_button(),
        ];

        let dialog = dialoguer::Select::new().with_prompt(msg).items(&options);

        match dialog.interact() {
            Ok(index) => {
                let choice = parse_response(&options[index]);
                log::debug!("User responded: {} -> {:?}", index, choice);
                Ok(choice)
            }
            Err(err) => {
                log::error!("Unable to request confirmation: {:?}", err);
                Err(Error::CliUnableToRequestConfirmation)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn get_separator_matches_gui_mode() {
        assert_eq!("\n\n", get_separator(true));
        assert_eq!("\n", get_separator(false));
    }

    #[test]
    fn title_formats_for_zero_one_and_multiple_games() {
        assert_eq!(TRANSLATOR.app_name(), title(&[]));
        assert_eq!(
            format!("{} - Game A", TRANSLATOR.app_name()),
            title(&["Game A".to_string()]),
        );
        assert_eq!(
            format!("{} - {}: 2", TRANSLATOR.app_name(), TRANSLATOR.total_games()),
            title(&["Game A".to_string(), "Game B".to_string()]),
        );
        assert_eq!(
            format!("{} - {}: 3", TRANSLATOR.app_name(), TRANSLATOR.total_games()),
            title(&["Game A".to_string(), "Game B".to_string(), "Game C".to_string()]),
        );
    }

    #[test]
    fn confirm_short_circuits_when_force_or_preview() {
        assert_eq!(Ok(true), confirm(&[], false, true, false, "Proceed?"));
        assert_eq!(Ok(true), confirm(&[], true, true, false, "Proceed?"));
        assert_eq!(Ok(true), confirm(&[], false, false, true, "Proceed?"));
        assert_eq!(Ok(true), confirm(&[], true, false, true, "Proceed?"));
        assert_eq!(Ok(true), confirm(&[], true, true, true, "Proceed?"));
        assert_eq!(
            Ok(true),
            confirm_with_question(&[], false, true, false, "Notice", "Proceed?"),
        );
        assert_eq!(
            Ok(true),
            confirm_with_question(&[], false, false, true, "Notice", "Proceed?"),
        );
    }

    #[test]
    fn ask_cloud_conflict_short_circuits_when_force_or_preview() {
        assert_eq!(Ok(None), ask_cloud_conflict(&[], false, true, false));
        assert_eq!(Ok(None), ask_cloud_conflict(&[], true, true, false));
        assert_eq!(Ok(None), ask_cloud_conflict(&[], false, false, true));
        assert_eq!(Ok(None), ask_cloud_conflict(&[], true, false, true));
        assert_eq!(Ok(None), ask_cloud_conflict(&[], true, true, true));
    }

    #[test]
    fn alert_non_interactive_paths_succeed_when_forced() {
        assert_eq!(Ok(()), alert(&[], false, true, "Test alert"));
        assert_eq!(Ok(()), alert_with_raw_error(&[], false, true, "Failed", "raw details"));
        assert_eq!(
            Ok(()),
            alert_with_error(&[], false, true, "Failed", &Error::CloudConflict),
        );
    }

    #[test]
    fn parse_response_recognizes_localized_buttons_and_ignores_unknown() {
        assert_eq!(
            Some(SyncDirection::Download),
            parse_response(&TRANSLATOR.download_button())
        );
        assert_eq!(Some(SyncDirection::Upload), parse_response(&TRANSLATOR.upload_button()));
        assert_eq!(None, parse_response(&TRANSLATOR.ignore_button()));
        assert_eq!(None, parse_response("Something else"));
        assert_eq!(None, parse_response(""));
    }

    #[test]
    fn no_interactive_blocks_prompts_and_suppresses_gui_alerts() {
        struct ResetGuard;
        impl Drop for ResetGuard {
            fn drop(&mut self) {
                set_interactive(true);
            }
        }

        set_interactive(false);
        let _guard = ResetGuard;

        assert_eq!(
            Err(Error::CliUnableToRequestConfirmation),
            confirm_reset_config(false, "Reset?")
        );
        assert_eq!(
            Err(Error::CliUnableToRequestConfirmation),
            confirm_reset_config(true, "Reset?")
        );
        assert_eq!(
            Err(Error::CliUnableToRequestConfirmation),
            confirm(&[], false, false, false, "Proceed?")
        );
        assert_eq!(
            Err(Error::CliUnableToRequestConfirmation),
            confirm(&[], true, false, false, "Proceed?")
        );
        assert_eq!(
            Err(Error::CliUnableToRequestConfirmation),
            ask_cloud_conflict(&[], false, false, false)
        );
        assert_eq!(
            Err(Error::CliUnableToRequestConfirmation),
            ask_cloud_conflict(&[], true, false, false)
        );
        assert_eq!(
            Err(Error::CliUnableToRequestConfirmation),
            alert(&[], false, false, "Pause?")
        );
        assert_eq!(Ok(()), alert(&[], true, false, "Fallback to stderr"));
        assert_eq!(Ok(true), confirm(&[], true, true, false, "Forced"));
        assert_eq!(Ok(None), ask_cloud_conflict(&[], true, false, true));
    }

    #[test]
    fn confirm_reset_config_buttons_keep_safe_exit_on_platform_default_or_cancel() {
        let buttons = confirm_reset_config_buttons("Exit".to_string(), "Reset".to_string());
        if cfg!(any(target_os = "windows", target_os = "macos")) {
            assert!(matches!(
                buttons,
                rfd::MessageButtons::OkCancelCustom(ok, cancel) if ok == "Exit" && cancel == "Reset"
            ));
        } else {
            assert!(matches!(
                buttons,
                rfd::MessageButtons::OkCancelCustom(ok, cancel) if ok == "Reset" && cancel == "Exit"
            ));
        }
    }
}
