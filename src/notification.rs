#[cfg(any(target_os = "windows", target_os = "macos"))]
const APP_ID: &str = crate::prelude::LINUX_APP_ID;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopNotification {
    pub summary: String,
    pub body: String,
}

impl DesktopNotification {
    pub fn new(summary: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            summary: summary.into(),
            body: body.into(),
        }
    }

    pub fn send(&self) {
        #[cfg(any(target_os = "windows", unix))]
        {
            let mut notification = notify_rust::Notification::new();
            notification.summary(&self.summary).body(&self.body);
            platform::configure(&mut notification);
            if let Err(e) = notification.show() {
                log::warn!("Unable to show desktop notification: {e}");
            }
        }
    }
}

/// We add a dark background to prevent Windows from inverting the icon colors in light mode.
#[cfg(any(target_os = "windows", test))]
fn build_windows_notification_icon(source_png: &[u8]) -> Option<Vec<u8>> {
    use std::io::Cursor;

    use image::{DynamicImage, ImageFormat, Rgba, RgbaImage, imageops::FilterType};

    const CANVAS_SIZE: u32 = 64;
    const ICON_SIZE: u32 = 52;
    const ICON_OFFSET: u32 = (CANVAS_SIZE - ICON_SIZE) / 2;
    const CORNER_RADIUS: f32 = 12.0;
    const BADGE_BG: [u8; 3] = [0x23, 0x23, 0x23];

    let source = image::load_from_memory(source_png).ok()?.to_rgba8();
    let resized = image::imageops::resize(&source, ICON_SIZE, ICON_SIZE, FilterType::Triangle);

    let half = CANVAS_SIZE as f32 / 2.0;
    let inner = half - CORNER_RADIUS;
    let mut canvas = RgbaImage::from_fn(CANVAS_SIZE, CANVAS_SIZE, |x, y| {
        let px = (x as f32 + 0.5 - half).abs() - inner;
        let py = (y as f32 + 0.5 - half).abs() - inner;
        let dist = px.max(0.0).hypot(py.max(0.0)) + px.max(py).min(0.0) - CORNER_RADIUS;
        let alpha = ((0.5 - dist).clamp(0.0, 1.0) * 255.0).round() as u8;
        Rgba([BADGE_BG[0], BADGE_BG[1], BADGE_BG[2], alpha])
    });

    for (x, y, src) in resized.enumerate_pixels() {
        if src[3] == 0 {
            continue;
        }
        let dst = canvas.get_pixel_mut(x + ICON_OFFSET, y + ICON_OFFSET);
        let sa = src[3] as f32 / 255.0;
        let da = dst[3] as f32 / 255.0;
        let out_a = sa + da * (1.0 - sa);
        if out_a > 0.0 {
            for channel in 0..3 {
                let value = (src[channel] as f32 * sa + dst[channel] as f32 * da * (1.0 - sa)) / out_a;
                dst[channel] = value.round().clamp(0.0, 255.0) as u8;
            }
            dst[3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }

    let mut out = Vec::new();
    DynamicImage::ImageRgba8(canvas)
        .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
        .ok()?;
    Some(out)
}

#[cfg(any(target_os = "windows", all(unix, not(target_os = "macos")), test))]
fn write_cached_icon(dir: &std::path::Path, file_name: &str, icon_bytes: &[u8]) -> std::io::Result<std::path::PathBuf> {
    let path = dir.join(file_name);
    let up_to_date = std::fs::read(&path).map(|bytes| bytes == icon_bytes).unwrap_or(false);
    if !up_to_date {
        std::fs::create_dir_all(dir)?;
        std::fs::write(&path, icon_bytes)?;
    }
    Ok(path)
}

#[cfg(any(target_os = "windows", all(unix, not(target_os = "macos"))))]
fn cached_icon_path() -> Option<std::path::PathBuf> {
    #[cfg(target_os = "windows")]
    let composited = build_windows_notification_icon(crate::APP_ICON_BYTES);
    #[cfg(target_os = "windows")]
    let (file_name, icon_bytes) = (
        "notification-icon.png",
        composited.as_deref().unwrap_or(crate::APP_ICON_BYTES),
    );
    #[cfg(not(target_os = "windows"))]
    let (file_name, icon_bytes) = ("icon.png", crate::APP_ICON_BYTES);

    let dir = dirs::cache_dir()?.join(crate::prelude::APP_DIR_NAME);
    match write_cached_icon(&dir, file_name, icon_bytes) {
        Ok(path) => Some(path),
        Err(e) => {
            log::debug!("Unable to cache desktop notification icon: {e}");
            None
        }
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use std::sync::OnceLock;

    use winreg::{RegKey, enums::HKEY_CURRENT_USER};

    use super::{APP_ID, cached_icon_path};
    use crate::lang::TRANSLATOR;

    const AUMID_SUBKEY: &str = "Software\\Classes\\AppUserModelId";

    static WINDOWS_APP_ID: OnceLock<Option<String>> = OnceLock::new();

    fn register_aumid(app_id: &str, display_name: &str, icon_path: Option<&str>) -> std::io::Result<()> {
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let (key, _) = hkcu.create_subkey(format!("{AUMID_SUBKEY}\\{app_id}"))?;
        key.set_value("DisplayName", &display_name)?;
        if let Some(icon_path) = icon_path {
            key.set_value("IconUri", &icon_path)?;
        }
        Ok(())
    }

    fn ensure_registered_app_id() -> Option<&'static str> {
        WINDOWS_APP_ID
            .get_or_init(|| {
                let icon_path = cached_icon_path().map(|path| path.to_string_lossy().into_owned());
                match register_aumid(APP_ID, &TRANSLATOR.app_name(), icon_path.as_deref()) {
                    Ok(()) => Some(APP_ID.to_string()),
                    Err(e) => {
                        log::warn!("Unable to register Windows notification AppUserModelId: {e}");
                        None
                    }
                }
            })
            .as_deref()
    }

    pub fn configure(notification: &mut notify_rust::Notification) {
        if let Some(app_id) = ensure_registered_app_id() {
            notification.app_id(app_id);
        }
    }
}

#[cfg(any(all(unix, not(target_os = "macos")), test))]
fn linux_notification_icon(
    app_id: &str,
    flatpak: bool,
    cached_icon: impl FnOnce() -> Option<std::path::PathBuf>,
) -> String {
    if !flatpak && let Some(icon_path) = cached_icon() {
        return icon_path.to_string_lossy().into_owned();
    }
    app_id.to_string()
}

#[cfg(all(unix, not(target_os = "macos")))]
mod platform {
    use super::{cached_icon_path, linux_notification_icon};
    use crate::lang::TRANSLATOR;

    pub fn configure(notification: &mut notify_rust::Notification) {
        let app_id = crate::prelude::linux_app_id();
        let icon = linux_notification_icon(&app_id, *crate::prelude::FLATPAK, cached_icon_path);
        notification
            .appname(&TRANSLATOR.app_name())
            .hint(notify_rust::Hint::DesktopEntry(app_id))
            .icon(&icon);
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::sync::Once;

    use super::APP_ID;

    static INIT_APP: Once = Once::new();

    pub fn configure(_notification: &mut notify_rust::Notification) {
        INIT_APP.call_once(|| {
            if let Err(e) = notify_rust::set_application(APP_ID) {
                log::debug!("Unable to set macOS notification bundle identifier: {e}");
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn caches_app_icon_and_refreshes_stale_content() {
        let dir = tempfile::tempdir().unwrap();
        let subdir = dir.path().join("ludusavi");

        let icon_path = write_cached_icon(&subdir, "icon.png", crate::APP_ICON_BYTES).unwrap();
        assert_eq!(icon_path, subdir.join("icon.png"));
        assert_eq!(std::fs::read(&icon_path).unwrap(), crate::APP_ICON_BYTES);

        std::fs::write(&icon_path, b"stale").unwrap();
        let refreshed_path = write_cached_icon(&subdir, "icon.png", crate::APP_ICON_BYTES).unwrap();
        assert_eq!(refreshed_path, icon_path);
        assert_eq!(std::fs::read(&refreshed_path).unwrap(), crate::APP_ICON_BYTES);
    }

    #[test]
    fn write_cached_icon_skips_rewrite_when_up_to_date() {
        let dir = tempfile::tempdir().unwrap();
        let subdir = dir.path().join("ludusavi");
        let bytes = b"icon-bytes";

        let icon_path = write_cached_icon(&subdir, "icon.png", bytes).unwrap();
        let older = filetime::FileTime::from_unix_time(1_000_000_000, 0);
        filetime::set_file_mtime(&icon_path, older).unwrap();
        let mtime_before = std::fs::metadata(&icon_path).unwrap().modified().unwrap();

        let cached_path = write_cached_icon(&subdir, "icon.png", bytes).unwrap();
        assert_eq!(cached_path, icon_path);
        let mtime_after = std::fs::metadata(&icon_path).unwrap().modified().unwrap();
        assert_eq!(mtime_before, mtime_after);

        let updated_path = write_cached_icon(&subdir, "icon.png", b"updated-bytes").unwrap();
        assert_eq!(updated_path, icon_path);
        assert_eq!(b"updated-bytes", std::fs::read(&icon_path).unwrap().as_slice());
        assert!(std::fs::metadata(&icon_path).unwrap().modified().unwrap() > mtime_before);
    }

    #[test]
    fn builds_composited_windows_notification_icon() {
        let png = build_windows_notification_icon(crate::APP_ICON_BYTES).expect("composited PNG");
        let img = image::load_from_memory(&png).expect("valid PNG").to_rgba8();
        assert_eq!(img.dimensions(), (64, 64));
        // Rounded corner is transparent; badge margin is opaque dark charcoal.
        assert_eq!(img.get_pixel(0, 0)[3], 0);
        assert_eq!(*img.get_pixel(4, 32), image::Rgba([0x23, 0x23, 0x23, 0xff]));
        // Preserves pink foreground pixels.
        assert!(
            img.pixels()
                .any(|p| p[0] > 200 && p[1] < 140 && p[2] > 140 && p[3] == 255)
        );
    }

    #[test]
    fn build_windows_notification_icon_returns_none_for_invalid_png() {
        assert_eq!(None, build_windows_notification_icon(b""));
        assert_eq!(None, build_windows_notification_icon(b"not a valid png"));
    }

    #[test]
    fn build_windows_notification_icon_composites_transparent_semi_transparent_and_opaque_pixels() {
        let source = image::RgbaImage::from_fn(12, 12, |_x, y| {
            if y < 4 {
                image::Rgba([255, 255, 255, 0])
            } else if y < 8 {
                image::Rgba([255, 0, 0, 128])
            } else {
                image::Rgba([0, 255, 0, 255])
            }
        });
        let mut source_png = Vec::new();
        image::DynamicImage::ImageRgba8(source)
            .write_to(&mut std::io::Cursor::new(&mut source_png), image::ImageFormat::Png)
            .unwrap();

        let png = build_windows_notification_icon(&source_png).expect("composited PNG");
        let img = image::load_from_memory(&png).expect("valid PNG").to_rgba8();

        assert_eq!((64, 64), img.dimensions());
        // Rounded corner is transparent; badge margin outside the icon is opaque dark charcoal.
        assert_eq!(0, img.get_pixel(0, 0)[3]);
        assert_eq!(image::Rgba([0x23, 0x23, 0x23, 0xff]), *img.get_pixel(3, 32));
        // Transparent band leaves the dark badge background intact.
        assert_eq!(image::Rgba([0x23, 0x23, 0x23, 0xff]), *img.get_pixel(32, 14));
        // Semi-transparent red ([255, 0, 0, 128]) composites over [0x23, 0x23, 0x23, 0xff].
        assert_eq!(image::Rgba([145, 17, 17, 255]), *img.get_pixel(32, 32));
        // Opaque green replaces the badge background completely.
        assert_eq!(image::Rgba([0, 255, 0, 255]), *img.get_pixel(32, 50));
    }

    #[test]
    fn linux_notification_icon_uses_app_id_in_flatpak_and_cached_path_otherwise() {
        let cached = std::path::PathBuf::from("/tmp/ludusavi/icon.png");

        assert_eq!(
            "com.github.mtkennerly.ludusavi",
            linux_notification_icon("com.github.mtkennerly.ludusavi", true, || {
                panic!("Flatpak should not compute a sandbox-private cached icon path");
            })
        );
        assert_eq!(
            cached.to_string_lossy(),
            linux_notification_icon("com.mtkennerly.ludusavi", false, || Some(cached.clone()))
        );
        assert_eq!(
            "com.mtkennerly.ludusavi",
            linux_notification_icon("com.mtkennerly.ludusavi", false, || None)
        );
    }
}
