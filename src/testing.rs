// This module is included in both the lib and bin, but not all code is used in both.
#![allow(unused)]

use velcro::btree_map;

use crate::{
    cloud::Remote,
    path::StrictPath,
    resource::{ResourceFile, SaveableResourceFile, config::Config},
};
use std::{
    collections::BTreeMap,
    fs,
    path::PathBuf,
    time::{Duration, Instant},
};

pub const EMPTY_HASH: &str = "da39a3ee5e6b4b0d3255bfef95601890afd80709";

pub fn repo() -> String {
    repo_raw().replace('\\', "/")
}

pub fn repo_raw() -> String {
    env!("CARGO_MANIFEST_DIR").to_string()
}

pub fn repo_file(path: &str) -> String {
    repo_file_raw(path).replace('\\', "/")
}

pub fn repo_file_raw(path: &str) -> String {
    if cfg!(target_os = "windows") {
        format!("{}\\{}", repo_raw(), path.replace('/', "\\"))
    } else {
        format!("{}/{}", repo_raw(), path)
    }
}

pub fn repo_path(path: &str) -> StrictPath {
    StrictPath::new(repo_file(path))
}

pub fn repo_path_raw(path: &str) -> StrictPath {
    StrictPath::new(repo_file_raw(path))
}

pub fn absolute_path(file: &str) -> StrictPath {
    if cfg!(target_os = "windows") {
        StrictPath::new(format!("X:{file}"))
    } else {
        StrictPath::new(file.to_string())
    }
}

pub fn mapping_file_key(file: &str) -> String {
    if cfg!(target_os = "windows") {
        format!("X:{file}")
    } else {
        file.to_string()
    }
}

pub fn drives_x() -> BTreeMap<String, String> {
    if cfg!(target_os = "windows") {
        btree_map! { "drive-X".into(): "X:".into() }
    } else {
        btree_map! { "drive-0".into(): "".into() }
    }
}

pub fn drives_x_always() -> BTreeMap<String, String> {
    if cfg!(target_os = "windows") {
        btree_map! { "drive-X".into(): "X:".into() }
    } else {
        btree_map! { "drive-X".into(): "".into() }
    }
}

pub fn drives_x_static() -> BTreeMap<String, String> {
    btree_map! { "drive-X".into(): "X:".into() }
}

pub fn make_original_path(file: &str) -> StrictPath {
    StrictPath::new(format!("{}{file}", if cfg!(target_os = "windows") { "X:" } else { "" }))
}

pub fn s(text: &str) -> String {
    text.to_string()
}

pub(crate) fn with_temp_config_dir<T>(f: impl FnOnce(&StrictPath) -> T) -> T {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let dir = StrictPath::from(tmp.path());

    struct Reset(Option<std::path::PathBuf>);
    impl Drop for Reset {
        fn drop(&mut self) {
            *crate::prelude::CONFIG_DIR.lock().unwrap_or_else(|e| e.into_inner()) = self.0.take();
        }
    }

    let prev = crate::prelude::CONFIG_DIR
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .replace(tmp.path().to_path_buf());
    let _reset = Reset(prev);
    f(&dir)
}

/// Stand-in for Rclone in tests that need a real child process.
/// Only runs when given a fake-rclone mode.
#[test]
fn fake_rclone() {
    use std::io::Write;

    let Some(mode) = std::env::args().find_map(|x| x.strip_prefix("fake-rclone=").map(str::to_string)) else {
        return;
    };

    // The test harness only captures the print macros, so this goes straight to stderr.
    let mut stderr = std::io::stderr();
    match mode.as_str() {
        "setup" => return fake_setup(),
        "silent" => {
            if std::env::var("LUDUSAVI_SETUP_CASE").as_deref() == Ok("command") {
                fs::write(fake_config().with_extension("ready"), "").unwrap();
            }
        }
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

const PERSONAL: &str = "[personal]\r\ntype = local\r\n# keep this exactly\r\n";
const COLLISION: &str = "[ludusavi-2]\r\ntype = webdav\r\nurl = https://example.org\r\n";
pub const SUFFIXED: &str = "[ludusavi-2-2]\ntype = dropbox\n";
pub const OLD: &str = "[ludusavi-1]\ntype = box\n";
pub const NEW: &str = "[ludusavi-2]\ntype = dropbox\n";

pub fn replacement() -> Remote {
    Remote::Dropbox {
        id: "ludusavi-2".into(),
    }
}

fn fake_config() -> PathBuf {
    let path = PathBuf::from(std::env::var_os("RCLONE_CONFIG").unwrap());
    assert_eq!(Some("fake-setup.conf"), path.file_name().and_then(|x| x.to_str()));
    path
}

pub fn wait_for_fake_file(extension: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !fake_config().with_extension(extension).exists() {
        assert!(
            Instant::now() < deadline,
            "fake Rclone timed out waiting for {extension}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn fake_setup() {
    use std::io::Write;

    let path = fake_config();
    let case = std::env::var("LUDUSAVI_SETUP_CASE").unwrap();
    let mut args = std::env::args().skip_while(|x| x != "fake-rclone=setup").skip(1);
    // Like Rclone, treat a missing config as an empty one.
    let contents = fs::read_to_string(&path).unwrap_or_default();
    let command = args.next().unwrap();
    match (command.as_str(), case.as_str()) {
        ("listremotes", "list-interrupt") | ("obscure", "obscure-interrupt") => {
            fs::write(path.with_extension("ready"), "").unwrap();
            std::thread::sleep(Duration::from_secs(30));
            return;
        }
        ("listremotes", _) => {
            if case == "list-failure"
                || (case == "verify-failure" && path.with_extension("port").exists())
                || (case == "cleanup-list" && path.with_extension("deleted").exists())
            {
                writeln!(std::io::stderr(), "Listing failed").unwrap();
                std::process::exit(2);
            }
            let mut stdout = std::io::stdout();
            for line in contents.lines() {
                if let Some(name) = line.strip_prefix('[').and_then(|x| x.strip_suffix(']')) {
                    writeln!(stdout, "{name}:").unwrap();
                }
            }
            return;
        }
        ("config", _) => {}
        _ => panic!("Unexpected fake command"),
    }
    let action = args.next().unwrap();
    let id = args.next().unwrap();
    let mut contents = contents
        .split_inclusive('\n')
        .scan(true, |keep, line| {
            if line.starts_with('[') {
                *keep = line.trim_end() != format!("[{id}]");
            }
            Some(if *keep { line } else { "" })
        })
        .collect::<String>();
    match action.as_str() {
        "create" => {
            // A file lock models Rclone's exclusive auth port and is released on process exit.
            let port = fs::File::options()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(path.with_extension("port"))
                .unwrap();
            if port.try_lock().is_err() {
                writeln!(std::io::stderr(), "address already in use").unwrap();
                std::process::exit(2);
            }
            if case == "create-unsaved" {
                writeln!(std::io::stderr(), "Failed to save config").unwrap();
                return;
            }
            if case.starts_with("vanished") || case == "replaced" {
                // Rclone's save renames the config away before moving the new one in. Pause in between,
                // or, for "replaced", act as if Rclone had then started from an empty config.
                fs::rename(&path, path.with_extension("conf.old")).unwrap();
                if case == "replaced" {
                    fs::write(&path, format!("[{id}]\ntype = {}\n", args.next().unwrap())).unwrap();
                }
                fs::write(path.with_extension("ready"), "").unwrap();
                std::thread::sleep(Duration::from_secs(30));
            }
            contents.push_str(&format!("[{id}]\ntype = {}\n", args.next().unwrap()));
            fs::write(&path, contents).unwrap();
            match case.as_str() {
                "refused" | "collision-refused" | "equal-refused" => {
                    writeln!(std::io::stderr(), "Auth Error").unwrap();
                    std::process::exit(2);
                }
                "interrupt" | "collision-interrupt" | "exit" | "concurrent" => {
                    fs::write(path.with_extension("ready"), "").unwrap();
                    std::thread::sleep(Duration::from_secs(30));
                }
                _ => {}
            }
        }
        "delete" => {
            // Record the saved selection at deletion time, including failed deletions.
            let saved = Config::load_from_existing(&StrictPath::from(path.with_file_name("config.yaml")))
                .ok()
                .and_then(|c| c.cloud.remote);
            let mut deleted = fs::File::options()
                .create(true)
                .append(true)
                .open(path.with_extension("deleted"))
                .unwrap();
            writeln!(deleted, "{}@{}", id, saved.as_ref().map_or("-", Remote::id)).unwrap();
            if case == "after-interrupt" {
                wait_for_fake_file("interrupted");
            }
            if case == "cleanup" {
                std::process::exit(2);
            }
            if !matches!(case.as_str(), "cleanup-unsaved" | "rollback-unsaved") {
                fs::write(&path, contents).unwrap();
            }
        }
        _ => panic!("Unexpected fake command"),
    }
}

/// Run in a separate process to isolate SIGINT, process::exit and RCLONE_CONFIG.
pub fn cloud_case(test: &str, case: &str, saved: &str, sections: &str, deleted: &str, code: i32) {
    with_temp_config_dir(|dir| {
        let path = dir.joined("fake-setup.conf").as_std_path_buf().unwrap();
        let collision = if case.starts_with("collision") { COLLISION } else { "" };
        fs::write(&path, format!("{PERSONAL}{collision}{OLD}")).unwrap();
        let mut config = Config::default();
        config.apps.rclone.path = StrictPath::from(std::env::current_exe().unwrap());
        config.apps.rclone.arguments = "--exact testing::fake_rclone fake-rclone=setup".into();
        config.cloud.remote = match case {
            "initial" => None,
            "from-custom" => Some(Remote::Custom { id: "personal".into() }),
            _ => Some(Remote::Box {
                id: "ludusavi-1".into(),
            }),
        };
        config.save();
        let original = Config::path().try_read().unwrap();
        if matches!(case, "readonly" | "rollback-unsaved") {
            let mut permissions = Config::path().metadata().unwrap().permissions();
            permissions.set_readonly(true);
            fs::set_permissions(Config::path().as_std_path_buf().unwrap(), permissions).unwrap();
        }
        let start = Instant::now();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env("RCLONE_CONFIG", &path)
            .env("LUDUSAVI_SETUP_CASE", case)
            .output()
            .unwrap();
        let actual = if case.starts_with("vanished") || case == "replaced" {
            // Ludusavi must leave Rclone's config as it found it, because the remotes are only in the renamed copy.
            let left = fs::read_to_string(&path).ok();
            assert_eq!((case == "replaced").then_some(NEW), left.as_deref(), "{case}");
            fs::read_to_string(path.with_extension("conf.old")).unwrap()
        } else {
            fs::read_to_string(&path).unwrap()
        };
        assert!(
            actual.starts_with(&format!("{PERSONAL}{collision}")),
            "{case}: {actual:?}"
        );
        assert_eq!(Some(code), output.status.code(), "{case}: {output:?}");
        if matches!(case, "list-failure" | "list-interrupt" | "obscure-interrupt") {
            assert!(!path.with_extension("port").exists(), "{case}: create was invoked");
        }
        if saved == "ludusavi-1" {
            assert_eq!(original, Config::path().try_read().unwrap(), "{case}");
        }
        if case.ends_with("interrupt")
            || case.starts_with("vanished")
            || matches!(case, "exit" | "concurrent" | "replaced")
        {
            // The fake command waits 30 seconds unless it is stopped.
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "{case}: {:?}",
                start.elapsed()
            );
        }
        if case.starts_with("cleanup") || case == "rollback-unsaved" {
            assert!(String::from_utf8_lossy(&output.stderr).contains("Unable to remove Rclone remote"));
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        if test.starts_with("cli::") {
            if matches!(case, "vanished" | "replaced" | "verify-failure") {
                assert!(stderr.contains("Not removing Rclone remote"), "{case}: {stderr}");
            }
            // Only a skipped rollback is reported; an ordinary cancellation stays silent.
            let reported = stderr.contains("Ludusavi did not attempt to roll back the new remote");
            assert_eq!(matches!(case, "vanished" | "replaced"), reported, "{case}: {stderr}");
        }
        // The child must reach the end of the test, unless it exits on purpose.
        if code == 0 && case != "exit" {
            assert!(
                String::from_utf8_lossy(&output.stdout).contains("1 passed"),
                "{case}: {output:?}"
            );
        }
        if case == "after-interrupt" {
            assert!(path.with_extension("interrupted").exists());
        }
        assert_eq!(format!("{PERSONAL}{collision}{sections}"), actual, "{case}");
        assert_eq!(
            Some(saved),
            Config::load().unwrap().cloud.remote.as_ref().map(Remote::id),
            "{case}"
        );
        assert_eq!(
            deleted,
            fs::read_to_string(path.with_extension("deleted"))
                .unwrap_or_default()
                .trim_end(),
            "{case}"
        );
        if path.with_extension("port").exists() {
            fs::File::options()
                .read(true)
                .write(true)
                .open(path.with_extension("port"))
                .unwrap()
                .try_lock()
                .unwrap();
        }
    });
}

pub fn setup_child() -> Option<(String, Config)> {
    let case = std::env::var("LUDUSAVI_SETUP_CASE").ok()?;
    *crate::prelude::CONFIG_DIR.lock().unwrap() = Some(fake_config().parent().unwrap().to_owned());
    Some((case, Config::load().unwrap()))
}
