mod app;
mod badge;
mod button;
mod common;
mod editor;
mod file_tree;
mod font;
mod game_list;
mod icon;
mod modal;
mod notification;
mod number_input;
mod popup_menu;
mod screen;
mod search;
mod shortcuts;
mod single_instance;
mod style;
mod tray;
mod undoable;
mod widget;

use iced::Size;

use crate::resource::config::Config;

use self::app::App;
pub use self::common::Flags;

pub(crate) fn load_app_icon_rgba() -> Option<(Vec<u8>, u32, u32)> {
    let buffer = image::load_from_memory(crate::APP_ICON_BYTES).ok()?.to_rgba8();
    let width = buffer.width();
    let height = buffer.height();
    Some((buffer.into_raw(), width, height))
}

pub(crate) fn window_settings(size: Option<Size>) -> iced::window::Settings {
    let mut settings = iced::window::Settings {
        min_size: Some(Size::new(800.0, 600.0)),
        exit_on_close_request: false,
        #[cfg(target_os = "linux")]
        platform_specific: iced::window::settings::PlatformSpecific {
            application_id: crate::prelude::linux_app_id(),
            ..Default::default()
        },
        icon: load_app_icon_rgba()
            .and_then(|(rgba, width, height)| iced::window::icon::from_rgba(rgba, width, height).ok()),
        ..Default::default()
    };
    if let Some(size) = size {
        settings.size = size;
    }
    settings
}

pub fn run(flags: Flags) -> Result<(), ()> {
    let activation = flags.to_activation();
    if !single_instance::acquire(&activation) {
        return Ok(());
    }

    let result = crate::load_config(None).map(|config| run_app(flags, config));
    single_instance::cleanup();
    result
}

fn run_app(flags: Flags, config: Config) {
    let app = iced::daemon(move || App::new(flags.clone(), config.clone()), App::update, App::view)
        .subscription(App::subscription)
        .theme(App::theme)
        .title(App::title)
        .executor::<app::Executor>()
        .settings(iced::Settings {
            default_font: font::TEXT,
            fonts: vec![font::TEXT_DATA.into(), font::ICONS_DATA.into()],
            ..Default::default()
        });

    if let Err(e) = app.run() {
        log::error!("Failed to initialize GUI: {e:?}");
        eprintln!("Failed to initialize GUI: {e:?}");

        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_description(e.to_string())
            .set_buttons(rfd::MessageButtons::Ok)
            .show();
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn load_app_icon_rgba_decodes_valid_dimensions_and_pixel_buffer() {
        let (rgba, width, height) = load_app_icon_rgba().expect("bundled app icon should decode");
        assert!(width > 0);
        assert!(height > 0);
        assert_eq!(rgba.len(), (width * height * 4) as usize);
    }

    #[test]
    fn window_settings_applies_defaults_and_optional_size() {
        let default_settings = window_settings(None);
        assert_eq!(default_settings.min_size, Some(Size::new(800.0, 600.0)));
        assert!(!default_settings.exit_on_close_request);
        assert!(default_settings.icon.is_some());
        assert_eq!(default_settings.size, iced::window::Settings::default().size);

        #[cfg(target_os = "linux")]
        assert_eq!(
            default_settings.platform_specific.application_id,
            crate::prelude::linux_app_id()
        );

        let custom_size = Size::new(1280.0, 720.0);
        let sized_settings = window_settings(Some(custom_size));
        assert_eq!(sized_settings.size, custom_size);
        assert_eq!(sized_settings.min_size, Some(Size::new(800.0, 600.0)));
        assert!(!sized_settings.exit_on_close_request);
        assert!(sized_settings.icon.is_some());
    }
}
