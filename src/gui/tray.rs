use std::sync::{Mutex, OnceLock};

use iced::{Subscription, Task, futures::stream};
use tokio::sync::mpsc;

use crate::lang::TRANSLATOR;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Show,
    Exit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InitResult {
    Ready,
    Unavailable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Labels {
    pub tooltip: String,
    pub show: String,
    pub exit: String,
}

impl Labels {
    pub fn current() -> Self {
        Self {
            tooltip: TRANSLATOR.app_name(),
            show: TRANSLATOR.show_button(),
            exit: TRANSLATOR.exit_button(),
        }
    }
}

struct EventChannel {
    sender: mpsc::UnboundedSender<Event>,
    receiver: Mutex<Option<mpsc::UnboundedReceiver<Event>>>,
}

static EVENT_CHANNEL: OnceLock<EventChannel> = OnceLock::new();

fn event_channel() -> &'static EventChannel {
    EVENT_CHANNEL.get_or_init(|| {
        let (sender, receiver) = mpsc::unbounded_channel();
        EventChannel {
            sender,
            receiver: Mutex::new(Some(receiver)),
        }
    })
}

#[cfg_attr(
    not(any(target_os = "windows", target_os = "macos", target_os = "linux")),
    allow(dead_code)
)]
fn push_event(event: Event) {
    let _ = event_channel().sender.send(event);
}

pub fn subscription() -> Subscription<Event> {
    fn listen() -> impl iced::futures::Stream<Item = Event> {
        let receiver = event_channel().receiver.lock().ok().and_then(|mut guard| guard.take());

        stream::unfold(receiver, |mut rx| async move {
            let item = rx.as_mut()?.recv().await?;
            Some((item, rx))
        })
    }

    Subscription::run(listen)
}

#[cfg_attr(not(any(target_os = "windows", target_os = "macos")), allow(dead_code))]
fn escape_mnemonic_ampersand(label: &str) -> String {
    label.replace('&', "&&")
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn escape_mnemonic_underscore(label: &str) -> String {
    label.replace('_', "__")
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn rgba_to_argb(mut rgba: Vec<u8>) -> Vec<u8> {
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel.rotate_right(1);
    }
    rgba
}

#[derive(Default)]
pub struct Tray {
    inner: platform::PlatformTray,
}

impl Tray {
    pub fn is_active(&self) -> bool {
        self.inner.is_active()
    }

    /// Initialize or update the system tray icon.
    ///
    /// Must be called from `App::update` (on the main thread after the event loop has started)
    /// so macOS and Windows tray APIs attach to the running event loop.
    pub fn start(&mut self, labels: Labels) -> Task<InitResult> {
        self.inner.start(labels)
    }

    pub fn update_labels(&mut self, labels: Labels) -> Task<()> {
        self.inner.update_labels(labels)
    }

    fn shutdown(&mut self) {
        self.inner.shutdown();
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
mod platform {
    use std::sync::Once;

    use iced::Task;
    use tray_icon::{
        Icon, TrayIcon, TrayIconBuilder,
        menu::{Menu, MenuEvent, MenuItem},
    };

    use super::{Event, InitResult, Labels, escape_mnemonic_ampersand, push_event};

    const MENU_ID_SHOW: &str = "show";
    const MENU_ID_EXIT: &str = "exit";

    static INIT_HANDLERS: Once = Once::new();

    fn ensure_event_handlers() {
        INIT_HANDLERS.call_once(|| {
            MenuEvent::set_event_handler(Some(|event: MenuEvent| match event.id().as_ref() {
                MENU_ID_SHOW => push_event(Event::Show),
                MENU_ID_EXIT => push_event(Event::Exit),
                _ => {}
            }));

            #[cfg(target_os = "windows")]
            tray_icon::TrayIconEvent::set_event_handler(Some(|event| {
                if let tray_icon::TrayIconEvent::Click {
                    button: tray_icon::MouseButton::Left,
                    button_state: tray_icon::MouseButtonState::Up,
                    ..
                } = event
                {
                    push_event(Event::Show);
                }
            }));
        });
    }

    fn load_icon() -> Option<Icon> {
        let (rgba, width, height) = crate::gui::load_app_icon_rgba()?;
        match Icon::from_rgba(rgba, width, height) {
            Ok(icon) => Some(icon),
            Err(e) => {
                log::warn!("Unable to construct tray icon image: {e}");
                None
            }
        }
    }

    struct NativeTray {
        tray_icon: TrayIcon,
        show_item: MenuItem,
        exit_item: MenuItem,
    }

    #[derive(Default)]
    pub struct PlatformTray {
        native: Option<NativeTray>,
    }

    impl PlatformTray {
        pub fn is_active(&self) -> bool {
            self.native.is_some()
        }

        pub fn start(&mut self, labels: Labels) -> Task<InitResult> {
            if self.native.is_some() {
                let _ = self.update_labels(labels);
                return Task::done(InitResult::Ready);
            }

            ensure_event_handlers();

            let show_item = MenuItem::with_id(MENU_ID_SHOW, escape_mnemonic_ampersand(&labels.show), true, None);
            let exit_item = MenuItem::with_id(MENU_ID_EXIT, escape_mnemonic_ampersand(&labels.exit), true, None);
            let menu = Menu::new();
            if let Err(e) = menu.append(&show_item).and_then(|()| menu.append(&exit_item)) {
                log::warn!("Unable to build system tray menu: {e}");
                return Task::done(InitResult::Unavailable);
            }

            let mut builder = TrayIconBuilder::new()
                .with_tooltip(&labels.tooltip)
                .with_menu(Box::new(menu))
                .with_menu_on_left_click(cfg!(target_os = "macos"));

            if let Some(icon) = load_icon() {
                builder = builder.with_icon(icon);
            }

            match builder.build() {
                Ok(tray_icon) => {
                    log::info!("System tray icon initialized");
                    self.native = Some(NativeTray {
                        tray_icon,
                        show_item,
                        exit_item,
                    });
                    Task::done(InitResult::Ready)
                }
                Err(e) => {
                    log::warn!("Unable to initialize system tray icon: {e}");
                    Task::done(InitResult::Unavailable)
                }
            }
        }

        pub fn update_labels(&mut self, labels: Labels) -> Task<()> {
            if let Some(native) = &self.native {
                native.show_item.set_text(escape_mnemonic_ampersand(&labels.show));
                native.exit_item.set_text(escape_mnemonic_ampersand(&labels.exit));
                if let Err(e) = native.tray_icon.set_tooltip(Some(&labels.tooltip)) {
                    log::debug!("Unable to update system tray tooltip: {e}");
                }
            }
            Task::none()
        }

        pub fn shutdown(&mut self) {
            self.native = None;
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };

    use iced::Task;
    use ksni::TrayMethods;

    use super::{Event, InitResult, Labels, escape_mnemonic_underscore, push_event, rgba_to_argb};

    struct LinuxTray {
        labels: Labels,
        icon: Vec<ksni::Icon>,
        online: Arc<AtomicBool>,
    }

    impl LinuxTray {
        fn new(labels: Labels, online: Arc<AtomicBool>) -> Self {
            let icon = crate::gui::load_app_icon_rgba()
                .map(|(rgba, width, height)| {
                    vec![ksni::Icon {
                        width: width as i32,
                        height: height as i32,
                        data: rgba_to_argb(rgba),
                    }]
                })
                .unwrap_or_default();

            Self { labels, icon, online }
        }
    }

    impl ksni::Tray for LinuxTray {
        fn id(&self) -> String {
            crate::prelude::linux_app_id()
        }

        fn title(&self) -> String {
            self.labels.tooltip.clone()
        }

        fn tool_tip(&self) -> ksni::ToolTip {
            ksni::ToolTip {
                title: self.labels.tooltip.clone(),
                ..Default::default()
            }
        }

        fn icon_pixmap(&self) -> Vec<ksni::Icon> {
            self.icon.clone()
        }

        fn activate(&mut self, _x: i32, _y: i32) {
            push_event(Event::Show);
        }

        fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
            use ksni::menu::StandardItem;

            vec![
                StandardItem {
                    label: escape_mnemonic_underscore(&self.labels.show),
                    activate: Box::new(|_| push_event(Event::Show)),
                    ..Default::default()
                }
                .into(),
                StandardItem {
                    label: escape_mnemonic_underscore(&self.labels.exit),
                    activate: Box::new(|_| push_event(Event::Exit)),
                    ..Default::default()
                }
                .into(),
            ]
        }

        fn watcher_online(&self) {
            self.online.store(true, Ordering::Relaxed);
            log::info!("System tray watcher is back online");
        }

        fn watcher_offline(&self, reason: ksni::OfflineReason) -> bool {
            self.online.store(false, Ordering::Relaxed);
            log::warn!("System tray watcher went offline: {reason:?}");
            true
        }
    }

    struct ActiveState {
        handle: ksni::Handle<LinuxTray>,
        online: Arc<AtomicBool>,
    }

    #[derive(Default)]
    struct SharedState {
        generation: u64,
        active: Option<ActiveState>,
    }

    #[derive(Default)]
    pub struct PlatformTray {
        shared: Arc<Mutex<SharedState>>,
    }

    impl PlatformTray {
        pub fn is_active(&self) -> bool {
            self.shared
                .lock()
                .ok()
                .and_then(|guard| {
                    guard
                        .active
                        .as_ref()
                        .map(|active| !active.handle.is_closed() && active.online.load(Ordering::Relaxed))
                })
                .unwrap_or(false)
        }

        pub fn start(&mut self, labels: Labels) -> Task<InitResult> {
            let existing = self.shared.lock().ok().and_then(|guard| {
                guard
                    .active
                    .as_ref()
                    .filter(|active| !active.handle.is_closed())
                    .map(|active| active.handle.clone())
            });

            if let Some(handle) = existing {
                return Task::future(async move {
                    let _ = handle.update(|tray| tray.labels = labels).await;
                    InitResult::Ready
                });
            }

            let generation = match self.shared.lock() {
                Ok(mut guard) => {
                    guard.generation = guard.generation.wrapping_add(1);
                    guard.generation
                }
                Err(_) => return Task::done(InitResult::Unavailable),
            };

            let shared = self.shared.clone();
            Task::future(async move {
                let online = Arc::new(AtomicBool::new(true));
                let tray = LinuxTray::new(labels, online.clone());
                match tray.disable_dbus_name(*crate::prelude::FLATPAK).spawn().await {
                    Ok(handle) => {
                        let accepted = shared
                            .lock()
                            .map(|mut guard| {
                                if guard.generation == generation {
                                    guard.active = Some(ActiveState {
                                        handle: handle.clone(),
                                        online,
                                    });
                                    true
                                } else {
                                    false
                                }
                            })
                            .unwrap_or(false);

                        if accepted {
                            log::info!("System tray icon initialized");
                            InitResult::Ready
                        } else {
                            let _ = handle.shutdown();
                            InitResult::Unavailable
                        }
                    }
                    Err(e) => {
                        log::warn!("System tray is unavailable: {e}");
                        InitResult::Unavailable
                    }
                }
            })
        }

        pub fn update_labels(&mut self, labels: Labels) -> Task<()> {
            let handle = self
                .shared
                .lock()
                .ok()
                .and_then(|guard| guard.active.as_ref().map(|active| active.handle.clone()));

            let Some(handle) = handle else {
                return Task::none();
            };

            Task::future(async move {
                let _ = handle.update(|tray| tray.labels = labels).await;
            })
        }

        pub fn shutdown(&mut self) {
            if let Ok(mut guard) = self.shared.lock() {
                guard.generation = guard.generation.wrapping_add(1);
                if let Some(active) = guard.active.take() {
                    let _ = active.handle.shutdown();
                }
            }
        }
    }
}

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
mod platform {
    use iced::Task;

    use super::{InitResult, Labels};

    #[derive(Default)]
    pub struct PlatformTray;

    impl PlatformTray {
        pub fn is_active(&self) -> bool {
            false
        }

        pub fn start(&mut self, _labels: Labels) -> Task<InitResult> {
            Task::done(InitResult::Unavailable)
        }

        pub fn update_labels(&mut self, _labels: Labels) -> Task<()> {
            Task::none()
        }

        pub fn shutdown(&mut self) {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_mnemonic_characters() {
        assert_eq!(escape_mnemonic_ampersand("Show & Tell"), "Show && Tell");
        assert_eq!(escape_mnemonic_ampersand("Exit"), "Exit");
        assert_eq!(escape_mnemonic_underscore("Show_Window"), "Show__Window");
        assert_eq!(escape_mnemonic_underscore("Exit"), "Exit");
    }

    #[test]
    fn converts_rgba_to_argb_big_endian() {
        assert_eq!(
            rgba_to_argb(vec![0x11, 0x22, 0x33, 0x44, 0xAA, 0xBB, 0xCC, 0xDD]),
            vec![0x44, 0x11, 0x22, 0x33, 0xDD, 0xAA, 0xBB, 0xCC]
        );
    }
}
