// Other platforms do not restore the registry.
#![cfg(all(feature = "app", target_os = "windows"))]

use std::{fs, process::Command};

#[test]
fn invalid_registry_only_restore_reports_a_failed_game_even_without_scanned_keys() {
    let tmp = tempfile::tempdir().unwrap();
    let backup = tmp.path().join("backups");
    let game = backup.join("Game");
    fs::create_dir_all(&game).unwrap();
    fs::write(tmp.path().join("manifest.yaml"), "{}").unwrap();
    fs::write(
        game.join("mapping.yaml"),
        "name: Game\nbackups:\n  - name: missing.zip\n    registry: { hash: expected }\n",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_ludusavi"))
        .arg("--config")
        .arg(tmp.path())
        .args([
            "--no-manifest-update",
            "restore",
            "--api",
            "--force",
            "--no-cloud-sync",
            "--path",
        ])
        .arg(backup)
        .arg("Game")
        .output()
        .unwrap();
    assert_eq!(Some(1), output.status.code(), "{output:?}");
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(true, json["errors"]["someGamesFailed"]);
    assert_eq!(serde_json::json!({}), json["games"]["Game"]["registry"]);
    assert_eq!("Processed", json["games"]["Game"]["decision"]);
}
