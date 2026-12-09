#![cfg(feature = "app")]

use std::{fs, process::Command};

use ludusavi::scan::layout::{Backup, BackupLayout};
use serde_json::json;

#[test]
fn explicit_full_limit_keeps_the_custom_games_differential_override() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let save = root.join("save.dat");
    let target = root.join("backups");
    let config = json!({
        "roots": [],
        "backup": {
            "path": target,
            "retention": {"full": 3, "differential": 0},
            "retentionOverrides": {"Game": {"full": 2, "differential": 1}}
        },
        "customGames": [{"name": "Game", "files": [save]}]
    });
    fs::write(root.join("config.yaml"), serde_yaml::to_string(&config).unwrap()).unwrap();

    for data in ["before", "after"] {
        fs::write(&save, data).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_ludusavi"))
            .arg("--config")
            .arg(root)
            .args(["--no-manifest-update", "backup", "--force", "--full-limit", "1", "Game"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }

    // A single simple full backup uses ".". The second save should be a differential.
    let backups = BackupLayout::new(target.into()).game_layout("Game").get_backups();
    assert!(matches!(backups.as_slice(), [Backup::Full(_), Backup::Differential(_)]));
    assert_eq!(".", backups[0].name());
}
