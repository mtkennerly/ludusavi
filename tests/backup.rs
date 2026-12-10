#![cfg(feature = "app")]

use std::{fs, process::Command};

#[test]
fn zero_full_retention_in_config_can_be_overridden_but_is_not_reset() {
    let config = tempfile::tempdir().unwrap();
    let target = config.path().join("backups");
    fs::write(
        config.path().join("config.yaml"),
        "backup:\n  retention: { full: 0, differential: 0 }\n",
    )
    .unwrap();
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

    let result = backup(&[]);
    assert_eq!(Some(1), result.status.code());
    assert!(result.stdout.is_empty());
    assert!(String::from_utf8_lossy(&result.stderr).contains("backup.retention.full"));
    assert!(!target.exists());

    assert!(backup(&["--full-limit", "1"]).status.success());
    assert!(target.is_dir());
    assert_eq!(Some(1), backup(&[]).status.code());
}
