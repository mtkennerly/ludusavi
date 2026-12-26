use std::{
    sync::{Mutex, OnceLock},
    time::Duration,
};

use iced::{Subscription, futures::stream};
use tokio::sync::{mpsc, oneshot};

use crate::{prelude::StrictPath, resource::manifest::Os};

const MAX_MESSAGE_BYTES: u64 = 64 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Activation {
    pub custom_game: Option<String>,
    pub show_window: bool,
}

impl Activation {
    pub fn has_actions(&self) -> bool {
        let Self {
            custom_game,
            show_window: _,
        } = self;

        custom_game.is_some()
    }
}

impl Default for Activation {
    fn default() -> Self {
        Self {
            custom_game: None,
            show_window: true,
        }
    }
}

pub enum Acquire {
    Primary(Instance),
    HandedOff,
}

pub struct Instance {
    receiver: Option<mpsc::UnboundedReceiver<Activation>>,
    shutdown: Option<oneshot::Sender<()>>,
    #[cfg(unix)]
    socket_path: Option<std::path::PathBuf>,
}

impl Instance {
    fn disabled() -> Self {
        Self {
            receiver: None,
            shutdown: None,
            #[cfg(unix)]
            socket_path: None,
        }
    }

    pub fn take_receiver(&mut self) -> Option<mpsc::UnboundedReceiver<Activation>> {
        self.receiver.take()
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        #[cfg(unix)]
        if let Some(path) = self.socket_path.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

static INSTANCE: OnceLock<Mutex<Option<Instance>>> = OnceLock::new();

fn global_instance() -> &'static Mutex<Option<Instance>> {
    INSTANCE.get_or_init(|| Mutex::new(None))
}

/// Claim single-instance ownership for the GUI, or forward `activation` to an
/// already-running GUI instance for the same config directory.
///
/// Returns `true` if this process should proceed with launching the GUI,
/// or `false` if the request was handed off to an existing instance.
pub fn acquire(activation: &Activation) -> bool {
    match acquire_for(&crate::prelude::app_dir(), activation) {
        Acquire::Primary(instance) => {
            if let Ok(mut guard) = global_instance().lock() {
                *guard = Some(instance);
            }
            true
        }
        Acquire::HandedOff => false,
    }
}

/// Release single-instance resources explicitly before `std::process::exit`.
pub fn cleanup() {
    if let Ok(mut guard) = global_instance().lock() {
        *guard = None;
    }
}

pub fn subscription() -> Subscription<Activation> {
    fn listen() -> impl iced::futures::Stream<Item = Activation> {
        let receiver = global_instance()
            .lock()
            .ok()
            .and_then(|mut guard| guard.as_mut().and_then(Instance::take_receiver));

        stream::unfold(receiver, |mut rx| async move {
            let item = rx.as_mut()?.recv().await?;
            Some((item, rx))
        })
    }

    Subscription::run(listen)
}

fn instance_id(app_dir: &StrictPath) -> String {
    let canonical = app_dir.interpret().unwrap_or_else(|_| app_dir.render());
    let normalized = if Os::HOST.is_case_sensitive() {
        canonical
    } else {
        canonical.to_ascii_lowercase()
    };
    let digest = crate::prelude::sha1(normalized);
    // Truncate to 16 hex chars (64 bits) so Unix socket paths under macOS's
    // `/var/folders/.../T/` temp dir stay well within the 104-byte `sun_path` limit.
    digest.chars().take(16).collect()
}

fn encode_activation(activation: &Activation) -> Option<Vec<u8>> {
    let mut bytes = serde_json::to_vec(activation).ok()?;
    bytes.push(b'\n');
    Some(bytes)
}

fn decode_activation(bytes: &[u8]) -> Option<Activation> {
    let text = std::str::from_utf8(bytes).ok()?;
    let line = text.lines().next()?.trim();
    if line.is_empty() {
        return None;
    }
    serde_json::from_str(line).ok()
}

pub fn acquire_for(app_dir: &StrictPath, activation: &Activation) -> Acquire {
    let Some(payload) = encode_activation(activation) else {
        log::warn!("Unable to serialize single-instance activation payload");
        return Acquire::Primary(Instance::disabled());
    };

    match platform::try_send(app_dir, &payload) {
        Ok(true) => {
            log::info!("Handed off GUI launch to existing Ludusavi instance");
            return Acquire::HandedOff;
        }
        Ok(false) => {}
        Err(e) => {
            log::debug!("Single-instance probe failed: {e}");
        }
    }

    match platform::start_server(app_dir) {
        Ok(instance) => Acquire::Primary(instance),
        Err(err) => {
            // Another instance may have won the startup race; retry sending once.
            if matches!(platform::try_send(app_dir, &payload), Ok(true)) {
                log::info!("Handed off GUI launch to existing Ludusavi instance after race");
                return Acquire::HandedOff;
            }
            log::warn!("Unable to start single-instance listener (continuing anyway): {err}");
            Acquire::Primary(Instance::disabled())
        }
    }
}

#[cfg(any(unix, test))]
fn unix_socket_dir(
    xdg_runtime_dir: Option<std::path::PathBuf>,
    flatpak_id: Option<&str>,
    temp_dir: std::path::PathBuf,
) -> std::path::PathBuf {
    let Some(runtime_dir) = xdg_runtime_dir.filter(|p| p.is_dir()) else {
        return temp_dir;
    };

    if let Some(flatpak_id) = flatpak_id.filter(|id| !id.trim().is_empty()) {
        // Inside Flatpak, `$XDG_RUNTIME_DIR` is private per sandbox instance,
        // whereas `$XDG_RUNTIME_DIR/app/$FLATPAK_ID` is shared across instances.
        let flatpak_dir = runtime_dir.join("app").join(flatpak_id);
        if flatpak_dir.is_dir() {
            return flatpak_dir;
        }
    }

    runtime_dir
}

#[cfg(windows)]
mod platform {
    use std::{io::Write, time::Duration};

    use tokio::{
        io::AsyncReadExt,
        net::windows::named_pipe::ServerOptions,
        sync::{mpsc, oneshot},
    };

    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY};

    use super::{Activation, IO_TIMEOUT, Instance, MAX_MESSAGE_BYTES, decode_activation, instance_id};
    use crate::prelude::StrictPath;

    fn pipe_name(app_dir: &StrictPath) -> String {
        format!(r"\\.\pipe\ludusavi-gui-{}", instance_id(app_dir))
    }

    pub fn try_send(app_dir: &StrictPath, payload: &[u8]) -> std::io::Result<bool> {
        let name = pipe_name(app_dir);

        for attempt in 0..10 {
            match std::fs::OpenOptions::new().write(true).open(&name) {
                Ok(mut pipe) => {
                    unsafe {
                        let _ = windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(
                            windows::Win32::UI::WindowsAndMessaging::ASFW_ANY,
                        );
                    }
                    pipe.write_all(payload)?;
                    pipe.flush()?;
                    return Ok(true);
                }
                Err(e) if e.raw_os_error() == Some(ERROR_FILE_NOT_FOUND.0 as i32) => return Ok(false),
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY.0 as i32) && attempt < 9 => {
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(e) => return Err(e),
            }
        }

        Ok(false)
    }

    pub fn start_server(app_dir: &StrictPath) -> std::io::Result<Instance> {
        let name = pipe_name(app_dir);
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let (shutdown_tx, mut shutdown_rx) = oneshot::channel();
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<std::io::Result<()>>(1);

        std::thread::Builder::new()
            .name("single-instance".to_string())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_current_thread()
                    .enable_io()
                    .enable_time()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };

                runtime.block_on(async move {
                    let mut server = match ServerOptions::new().first_pipe_instance(true).create(&name) {
                        Ok(server) => {
                            let _ = ready_tx.send(Ok(()));
                            server
                        }
                        Err(e) => {
                            let _ = ready_tx.send(Err(e));
                            return;
                        }
                    };

                    loop {
                        let connected = tokio::select! {
                            _ = &mut shutdown_rx => break,
                            res = server.connect() => res,
                        };

                        if let Err(e) = connected {
                            log::debug!("Single-instance pipe connect failed: {e}");
                            break;
                        }

                        let connected_pipe = server;
                        server = match ServerOptions::new().create(&name) {
                            Ok(next) => next,
                            Err(e) => {
                                log::warn!("Unable to recreate single-instance pipe: {e}");
                                let _ = handle_client(connected_pipe, &event_tx).await;
                                break;
                            }
                        };

                        handle_client(connected_pipe, &event_tx).await;
                    }
                });
            })?;

        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Instance {
                receiver: Some(event_rx),
                shutdown: Some(shutdown_tx),
            }),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(std::io::Error::other("single-instance thread terminated unexpectedly")),
        }
    }

    async fn handle_client(
        pipe: tokio::net::windows::named_pipe::NamedPipeServer,
        tx: &mpsc::UnboundedSender<Activation>,
    ) {
        let mut buf = Vec::new();
        let mut limited = pipe.take(MAX_MESSAGE_BYTES);
        match tokio::time::timeout(IO_TIMEOUT, limited.read_to_end(&mut buf)).await {
            Ok(Ok(_)) => {
                if let Some(activation) = decode_activation(&buf) {
                    let _ = tx.send(activation);
                }
            }
            Ok(Err(e)) => log::debug!("Single-instance pipe read error: {e}"),
            Err(_) => log::debug!("Single-instance pipe read timed out"),
        }
    }
}

#[cfg(unix)]
mod platform {
    use std::{
        io::{ErrorKind, Write},
        os::unix::net::UnixStream,
        path::PathBuf,
    };

    use tokio::{
        io::AsyncReadExt,
        net::UnixListener,
        sync::{mpsc, oneshot},
    };

    use super::{Activation, IO_TIMEOUT, Instance, MAX_MESSAGE_BYTES, decode_activation, instance_id};
    use crate::prelude::StrictPath;

    fn socket_path(app_dir: &StrictPath) -> PathBuf {
        let base = super::unix_socket_dir(
            std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from),
            crate::prelude::FLATPAK_ID.as_deref(),
            std::env::temp_dir(),
        );
        base.join(format!("ludusavi-gui-{}.sock", instance_id(app_dir)))
    }

    pub fn try_send(app_dir: &StrictPath, payload: &[u8]) -> std::io::Result<bool> {
        let path = socket_path(app_dir);

        match UnixStream::connect(&path) {
            Ok(mut stream) => {
                let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
                stream.write_all(payload)?;
                stream.flush()?;
                Ok(true)
            }
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
            Err(e) if e.kind() == ErrorKind::ConnectionRefused => {
                // Stale socket left behind after a crash.
                let _ = std::fs::remove_file(&path);
                Ok(false)
            }
            Err(e) => Err(e),
        }
    }

    pub fn start_server(app_dir: &StrictPath) -> std::io::Result<Instance> {
        let path = socket_path(app_dir);
        let thread_path = path.clone();
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let (shutdown_tx, mut shutdown_rx) = oneshot::channel();
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<std::io::Result<()>>(1);

        std::thread::Builder::new()
            .name("single-instance".to_string())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_current_thread()
                    .enable_io()
                    .enable_time()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };

                runtime.block_on(async move {
                    let listener = match UnixListener::bind(&thread_path) {
                        Ok(listener) => {
                            let _ = ready_tx.send(Ok(()));
                            listener
                        }
                        Err(e) => {
                            let _ = ready_tx.send(Err(e));
                            return;
                        }
                    };

                    loop {
                        let accepted = tokio::select! {
                            _ = &mut shutdown_rx => break,
                            res = listener.accept() => res,
                        };

                        match accepted {
                            Ok((stream, _)) => {
                                handle_client(stream, &event_tx).await;
                            }
                            Err(e) => {
                                log::debug!("Single-instance socket accept failed: {e}");
                            }
                        }
                    }
                });
            })?;

        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Instance {
                receiver: Some(event_rx),
                shutdown: Some(shutdown_tx),
                socket_path: Some(path),
            }),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(std::io::Error::other("single-instance thread terminated unexpectedly")),
        }
    }

    async fn handle_client(stream: tokio::net::UnixStream, tx: &mpsc::UnboundedSender<Activation>) {
        let mut buf = Vec::new();
        let mut limited = stream.take(MAX_MESSAGE_BYTES);
        match tokio::time::timeout(IO_TIMEOUT, limited.read_to_end(&mut buf)).await {
            Ok(Ok(_)) => {
                if let Some(activation) = decode_activation(&buf) {
                    let _ = tx.send(activation);
                }
            }
            Ok(Err(e)) => log::debug!("Single-instance socket read error: {e}"),
            Err(_) => log::debug!("Single-instance socket read timed out"),
        }
    }
}

#[cfg(not(any(windows, unix)))]
mod platform {
    use super::Instance;
    use crate::prelude::StrictPath;

    pub fn try_send(_app_dir: &StrictPath, _payload: &[u8]) -> std::io::Result<bool> {
        Ok(false)
    }

    pub fn start_server(_app_dir: &StrictPath) -> std::io::Result<Instance> {
        Ok(Instance::disabled())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_instance_hands_off_activation_to_primary() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = StrictPath::from(tmp.path());

        let mut primary = match acquire_for(&dir, &Activation::default()) {
            Acquire::Primary(instance) => instance,
            Acquire::HandedOff => panic!("expected first instance to be primary"),
        };
        let mut rx = primary.take_receiver().unwrap();

        let second_activation = Activation {
            custom_game: Some("My Custom Game".to_string()),
            show_window: true,
        };
        assert!(matches!(acquire_for(&dir, &second_activation), Acquire::HandedOff));

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let received = rt
            .block_on(async { tokio::time::timeout(Duration::from_secs(2), rx.recv()).await })
            .unwrap()
            .unwrap();
        assert_eq!(received, second_activation);

        // A third launch (without custom_game) also hands off cleanly.
        assert!(matches!(acquire_for(&dir, &Activation::default()), Acquire::HandedOff));
        let received2 = rt
            .block_on(async { tokio::time::timeout(Duration::from_secs(2), rx.recv()).await })
            .unwrap()
            .unwrap();
        assert_eq!(received2, Activation::default());

        // Different config directories remain independent.
        let other_tmp = tempfile::tempdir().unwrap();
        let other_dir = StrictPath::from(other_tmp.path());
        assert!(matches!(
            acquire_for(&other_dir, &Activation::default()),
            Acquire::Primary(_)
        ));

        // Dropping primary frees the endpoint for a future instance.
        drop(primary);
        std::thread::sleep(Duration::from_millis(50));
        assert!(matches!(acquire_for(&dir, &Activation::default()), Acquire::Primary(_)));
    }

    #[test]
    fn encode_and_decode_activation_handles_valid_partial_and_invalid_inputs() {
        let full = Activation {
            custom_game: Some("My Game".to_string()),
            show_window: false,
        };
        let encoded = encode_activation(&full).expect("activation should encode");
        assert!(encoded.ends_with(b"\n"));
        assert_eq!(decode_activation(&encoded), Some(full));

        let default_encoded = encode_activation(&Activation::default()).unwrap();
        assert_eq!(decode_activation(&default_encoded), Some(Activation::default()));

        // Only the first line is parsed, with surrounding whitespace trimmed.
        let multiline = b"  {\"custom_game\":\"First\",\"show_window\":true}  \n{\"show_window\":false}\n";
        assert_eq!(
            decode_activation(multiline),
            Some(Activation {
                custom_game: Some("First".to_string()),
                show_window: true,
            })
        );

        // Partial JSON relies on #[serde(default)] (show_window defaults to true, custom_game to None).
        assert_eq!(
            decode_activation(b"{}"),
            Some(Activation {
                custom_game: None,
                show_window: true,
            })
        );
        assert_eq!(
            decode_activation(br#"{"custom_game":"Partial"}"#),
            Some(Activation {
                custom_game: Some("Partial".to_string()),
                show_window: true,
            })
        );
        assert_eq!(
            decode_activation(br#"{"show_window":false}"#),
            Some(Activation {
                custom_game: None,
                show_window: false,
            })
        );

        // Empty, whitespace-only, malformed JSON, and invalid UTF-8 all return None.
        assert_eq!(decode_activation(b""), None);
        assert_eq!(decode_activation(b"   \n"), None);
        assert_eq!(decode_activation(b"{not-json"), None);
        assert_eq!(decode_activation(&[0xff, 0xfe]), None);
    }

    #[test]
    fn instance_id_is_16_char_hex_and_respects_os_case_sensitivity() {
        let tmp = tempfile::tempdir().unwrap();
        let dir_a = StrictPath::from(tmp.path().join("ProfileA"));
        let dir_b = StrictPath::from(tmp.path().join("ProfileB"));
        let dir_a_lower = StrictPath::from(tmp.path().join("profilea"));

        let id_a = instance_id(&dir_a);
        let id_b = instance_id(&dir_b);
        let id_a_lower = instance_id(&dir_a_lower);

        assert_eq!(id_a.len(), 16);
        assert!(id_a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(id_a, instance_id(&dir_a));
        assert_ne!(id_a, id_b);

        if Os::HOST.is_case_sensitive() {
            assert_ne!(id_a, id_a_lower);
        } else {
            assert_eq!(id_a, id_a_lower);
        }
    }

    #[test]
    fn instance_take_receiver_returns_once_and_none_when_disabled() {
        let mut disabled = Instance::disabled();
        assert!(disabled.take_receiver().is_none());

        let (_tx, rx) = mpsc::unbounded_channel();
        let mut instance = Instance {
            receiver: Some(rx),
            shutdown: None,
            #[cfg(unix)]
            socket_path: None,
        };
        assert!(instance.take_receiver().is_some());
        assert!(instance.take_receiver().is_none());
    }

    #[test]
    fn unix_socket_dir_prefers_shared_flatpak_runtime_dir_when_present() {
        let tmp = tempfile::tempdir().unwrap();
        let runtime_dir = tmp.path().join("runtime");
        let temp_dir = tmp.path().join("temp");
        let flatpak_id = "com.github.mtkennerly.ludusavi";
        let flatpak_dir = runtime_dir.join("app").join(flatpak_id);
        std::fs::create_dir_all(&runtime_dir).unwrap();
        std::fs::create_dir_all(&temp_dir).unwrap();

        // Non-Flatpak uses XDG_RUNTIME_DIR directly.
        assert_eq!(
            runtime_dir,
            unix_socket_dir(Some(runtime_dir.clone()), None, temp_dir.clone()),
        );

        // Missing Flatpak app subdir falls back to XDG_RUNTIME_DIR.
        assert_eq!(
            runtime_dir,
            unix_socket_dir(Some(runtime_dir.clone()), Some(flatpak_id), temp_dir.clone()),
        );

        // Existing `$XDG_RUNTIME_DIR/app/$FLATPAK_ID` is used for Flatpak IPC.
        std::fs::create_dir_all(&flatpak_dir).unwrap();
        assert_eq!(
            flatpak_dir,
            unix_socket_dir(Some(runtime_dir.clone()), Some(flatpak_id), temp_dir.clone()),
        );

        // Empty FLATPAK_ID ignores the Flatpak branch.
        assert_eq!(
            runtime_dir,
            unix_socket_dir(Some(runtime_dir.clone()), Some(""), temp_dir.clone()),
        );

        // Missing or nonexistent XDG_RUNTIME_DIR falls back to temp_dir.
        assert_eq!(temp_dir, unix_socket_dir(None, Some(flatpak_id), temp_dir.clone()),);
        assert_eq!(
            temp_dir,
            unix_socket_dir(Some(tmp.path().join("nonexistent")), Some(flatpak_id), temp_dir.clone(),),
        );
    }
}
