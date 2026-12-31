#![cfg(feature = "app")]

use std::{fs, process::Command};

#[test]
fn zero_full_retention_in_config_stops_backup_until_repaired() {
    let config = tempfile::tempdir().unwrap();
    let target = config.path().join("backups");
    let path = config.path().join("config.yaml");
    let invalid = "backup:\n  retention: { full: 0, differential: 0 }\n";
    fs::write(&path, invalid).unwrap();
    let backup = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ludusavi"))
            .env("HOME", config.path())
            .arg("--config")
            .arg(config.path())
            .args(["--no-manifest-update", "backup", "--force", "--api", "--path"])
            .arg(&target)
            .args(args)
            .output()
            .unwrap()
    };

    for args in [&[][..], &["--full-limit", "1"]] {
        let result = backup(args);
        assert_eq!(Some(1), result.status.code());
        assert!(result.stdout.is_empty());
        let error = String::from_utf8_lossy(&result.stderr);
        assert!(error.contains("config.yaml"), "{error}");
        assert!(error.contains("backup.retention.full"), "{error}");
        assert!(!config.path().join("cache.yaml").exists());
        assert_eq!(invalid, fs::read_to_string(&path).unwrap());
        assert!(!target.exists());
    }

    fs::write(&path, "backup:\n  retention: { full: 1, differential: 0 }\n").unwrap();
    assert!(backup(&["--full-limit", "2"]).status.success());
    assert!(target.is_dir());
}

#[test]
fn invalid_config_is_not_reset_without_confirmation() {
    let config = tempfile::tempdir().unwrap();
    let path = config.path().join("config.yaml");
    let invalid = "backup: [";
    fs::write(&path, invalid).unwrap();
    let input = config.path().join("games.txt");
    fs::write(&input, "yes\n").unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_ludusavi"))
        .env("HOME", config.path())
        .arg("--config")
        .arg(config.path())
        .args(["--no-manifest-update", "backup"])
        .stdin(fs::File::open(input).unwrap())
        .output()
        .unwrap();

    assert_eq!(Some(1), result.status.code());
    assert!(result.stdout.is_empty());
    assert!(String::from_utf8_lossy(&result.stderr).contains("config.yaml"));
    assert_eq!(invalid, fs::read_to_string(path).unwrap());
    assert!(!config.path().join("cache.yaml").exists());
}

#[test]
fn split_config_keeps_machine_settings_out_of_shared_backups() {
    use serde_json::json;
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let slot = dir.join("slot");
    let prefs = dir.join("graphics.ini");
    let mixed = dir.join("mixed");
    let other = dir.join("untagged");
    fs::write(dir.join("config.yaml"), "roots: []").unwrap();
    let file = |p: &std::path::Path| p.to_string_lossy().replace('\\', "/");
    fs::write(
        dir.join("manifest.yaml"),
        json!({"Test": {"files": {
            (file(&slot)): {"tags":["save"]}, (file(&prefs)): {"tags":["config"]},
            (file(&mixed)): {"tags":["save","config"]}, (file(&other)): {}
        }}})
        .to_string(),
    )
    .unwrap();
    fs::write(&slot, "level1").unwrap();
    fs::write(&prefs, "1080p").unwrap();
    fs::write(&mixed, "both").unwrap();
    fs::write(&other, "unknown").unwrap();
    let root = dir.join("split");
    let invoke = |action: &str, path: &std::path::Path, args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_ludusavi"))
            .env("HOME", dir)
            .arg("--config")
            .arg(dir)
            .args(["--no-manifest-update", action, "--force", "--path"])
            .arg(path)
            .args(args)
            .arg("Test")
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    };
    invoke("backup", &root, &["--split-config", "Desktop", "--preview"]);
    assert!(!root.exists());
    invoke("backup", &root, &["--split-config", "Desktop"]);
    let saves = root.join("saves");
    let mapping = || fs::read_to_string(saves.join("Test/mapping.yaml")).unwrap();
    let old = mapping();
    for name in ["slot", "mixed", "untagged"] {
        assert!(old.contains(name), "{old}");
    }
    assert!(!old.contains("graphics.ini"));
    fs::write(&prefs, "800p").unwrap();
    invoke("backup", &root, &["--split-config", "deck"]);
    assert_eq!(old, mapping());
    for (machine, resolution) in [("desktop", "1080p"), ("deck", "800p")] {
        let path = root.join(format!("config/machine-{machine}"));
        fs::write(&slot, "progress").unwrap();
        invoke("restore", &path, &["--no-cloud-sync"]);
        assert_eq!(fs::read_to_string(&slot).unwrap(), "progress");
        assert_eq!(fs::read_to_string(&prefs).unwrap(), resolution);
    }
    invoke("restore", &saves, &["--no-cloud-sync"]);
    assert_eq!(fs::read_to_string(&slot).unwrap(), "level1");
    assert_eq!(fs::read_to_string(&prefs).unwrap(), "800p");
}

#[test]
fn split_config_backs_up_settings_even_if_saves_fail() {
    use serde_json::json;
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let slot = dir.join("slot");
    let prefs = dir.join("graphics.ini");
    fs::write(&slot, "level1").unwrap();
    fs::write(&prefs, "1080p").unwrap();
    fs::write(dir.join("config.yaml"), "roots: []").unwrap();
    let file = |p: &std::path::Path| p.to_string_lossy().replace('\\', "/");
    fs::write(
        dir.join("manifest.yaml"),
        json!({"Test": {"files": {
            (file(&slot)): {"tags":["save"]}, (file(&prefs)): {"tags":["config"]}
        }}})
        .to_string(),
    )
    .unwrap();

    // An unreadable history makes Ludusavi refuse to back up the saves.
    let root = dir.join("split");
    let mapping = root.join("saves/Test/mapping.yaml");
    fs::create_dir_all(mapping.parent().unwrap()).unwrap();
    fs::write(&mapping, "invalid: [").unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_ludusavi"))
        .env("HOME", dir)
        .arg("--config")
        .arg(dir)
        .args(["--no-manifest-update", "backup", "--force", "--path"])
        .arg(&root)
        .args(["--split-config", "pc", "Test"])
        .output()
        .unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert_eq!("invalid: [", fs::read_to_string(&mapping).unwrap());
    let settings = fs::read_to_string(root.join("config/machine-pc/Test/mapping.yaml")).unwrap();
    assert!(settings.contains("graphics.ini"), "{settings}");
}
