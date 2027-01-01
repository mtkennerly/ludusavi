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
fn cloud_filter_checks_which_store_a_game_is_installed_from() {
    let tmp = tempfile::tempdir().unwrap();
    let path = |tail: &str| tmp.path().join(tail).to_string_lossy().replace('\\', "/");

    // Steam and GOG each have one installed game.
    // The other game only has leftover saves outside of any root.
    for file in [
        "steam/steamapps/common/Installed From Steam/save.dat",
        "gog/Installed From GOG/save.dat",
        "saves/Not Installed/save.dat",
    ] {
        let file = tmp.path().join(file);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "save").unwrap();
    }
    fs::write(
        tmp.path().join("manifest.yaml"),
        serde_json::json!({
            "Installed From Steam": { "files": { "<base>/save.dat": {} }, "cloud": { "gog": true } },
            "Installed From GOG": { "files": { "<base>/save.dat": {} }, "cloud": { "gog": true } },
            "Not Installed": { "files": { path("saves/Not Installed/save.dat"): {} }, "cloud": { "gog": true } },
        })
        .to_string(),
    )
    .unwrap();

    let preview = |exclude: bool| {
        fs::write(
            tmp.path().join("config.yaml"),
            serde_json::json!({
                "roots": [
                    { "store": "steam", "path": path("steam") },
                    { "store": "gog", "path": path("gog") },
                ],
                "backup": { "filter": { "cloud": { "exclude": exclude, "gog": true } } },
            })
            .to_string(),
        )
        .unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_ludusavi"))
            .env("HOME", tmp.path())
            .arg("--config")
            .arg(tmp.path())
            .args(["--no-manifest-update", "backup", "--preview", "--api", "--path"])
            .arg(tmp.path().join("backups"))
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let mut games: Vec<_> = json["games"].as_object().unwrap().keys().cloned().collect();
        games.sort();
        games
    };

    assert_eq!(
        vec!["Installed From GOG", "Installed From Steam", "Not Installed"],
        preview(false)
    );
    assert_eq!(vec!["Installed From Steam"], preview(true));
}
