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
        assert!(error.contains("1–255"), "{error}");
        assert!(!config.path().join("cache.yaml").exists());
        assert_eq!(invalid, fs::read_to_string(&path).unwrap());
        assert!(!target.exists());
    }

    fs::write(&path, "backup:\n  retention: { full: 1, differential: 0 }\n").unwrap();
    assert!(backup(&["--full-limit", "2"]).status.success());
    assert!(target.is_dir());
}

#[test]
fn piped_input_cannot_authorize_config_recovery() {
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
