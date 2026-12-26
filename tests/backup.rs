#![cfg(feature = "app")]

use std::{fs, process::Command};

#[cfg(unix)]
#[test]
fn backs_up_and_restores_literal_backslashes() {
    for format in ["simple", "zip"] {
        for glob in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let saves = temp.path().join("saves");
            let backups = temp.path().join("backups");
            let ordinary = saves.join("ordinary.dat");
            let literal = saves.join(r"slot\special.dat");
            let nested = saves.join("slot/special.dat");
            let literal_directory = saves.join(r"Sub\Dir");
            let child = literal_directory.join("inner.dat");
            fs::create_dir_all(nested.parent().unwrap()).unwrap();
            fs::create_dir(&literal_directory).unwrap();
            fs::write(&literal, b"\x00literal\xff").unwrap();
            fs::write(&ordinary, b"ordinary").unwrap();
            fs::write(&nested, b"\x01nested\xfe").unwrap();
            fs::write(&child, b"\x02child\xfd").unwrap();
            let pattern = if glob {
                // Portable configuration still accepts backslash separators.
                format!(r"{}\*.dat", saves.display())
            } else {
                saves.display().to_string()
            };
            fs::write(temp.path().join("manifest.yaml"), "{}").unwrap();
            fs::write(
                temp.path().join("config.yaml"),
                serde_json::json!({ "customGames": [{ "name": "Synthetic", "files": [pattern] }] }).to_string(),
            )
            .unwrap();

            let run = |action, args: &[&str]| {
                let result = Command::new(env!("CARGO_BIN_EXE_ludusavi"))
                    .env("HOME", temp.path())
                    .arg("--config")
                    .arg(temp.path())
                    .args(["--no-manifest-update", action, "--api", "--path"])
                    .arg(&backups)
                    .args(args)
                    .arg("Synthetic")
                    .output()
                    .unwrap();
                assert!(
                    result.status.success(),
                    "{format}, glob={glob}, {action}: {}\n{}",
                    String::from_utf8_lossy(&result.stdout),
                    String::from_utf8_lossy(&result.stderr),
                );
            };
            run("backup", &["--force", "--no-cloud-sync", "--format", format]);
            let mapping = fs::read_to_string(backups.join("Synthetic/mapping.yaml")).unwrap();
            assert!(!mapping.contains("storedPath"));
            assert!(
                !walkdir::WalkDir::new(&backups)
                    .into_iter()
                    .filter_map(Result::ok)
                    .any(|entry| entry.file_name().to_string_lossy().contains('\\'))
            );
            fs::remove_file(&ordinary).unwrap();
            fs::remove_file(&literal).unwrap();
            fs::remove_file(&nested).unwrap();
            fs::remove_file(&child).unwrap();
            fs::remove_dir(&literal_directory).unwrap();
            run("validate", &[]);
            run("restore", &["--force", "--no-cloud-sync"]);
            assert_eq!(b"\x00literal\xff", fs::read(&literal).unwrap().as_slice());
            assert_eq!(b"ordinary", fs::read(&ordinary).unwrap().as_slice());
            if glob {
                assert!(!nested.exists());
                assert!(!child.exists());
            } else {
                assert_eq!(b"\x01nested\xfe", fs::read(&nested).unwrap().as_slice());
                assert_eq!(b"\x02child\xfd", fs::read(&child).unwrap().as_slice());
            }
            fs::write(&literal, b"changed").unwrap();
            run(
                "backup",
                &[
                    "--force",
                    "--no-cloud-sync",
                    "--format",
                    format,
                    "--full-limit",
                    "2",
                    "--differential-limit",
                    "2",
                ],
            );
            run("validate", &[]);
            fs::remove_file(&literal).unwrap();
            run("restore", &["--force", "--no-cloud-sync"]);
            assert_eq!(b"changed", fs::read(&literal).unwrap().as_slice());
            fs::remove_file(&literal).unwrap();
            run(
                "backup",
                &[
                    "--force",
                    "--no-cloud-sync",
                    "--format",
                    format,
                    "--full-limit",
                    "2",
                    "--differential-limit",
                    "2",
                ],
            );
            run("validate", &[]);
            run("restore", &["--force", "--no-cloud-sync"]);
            assert!(!literal.exists());
        }
    }
}

#[cfg(unix)]
fn configure_synthetic(root: &std::path::Path, pattern: &str) {
    fs::write(root.join("manifest.yaml"), "{}").unwrap();
    fs::write(
        root.join("config.yaml"),
        serde_json::json!({
            "customGames": [{ "name": "Synthetic", "files": [pattern] }]
        })
        .to_string(),
    )
    .unwrap();
}

#[cfg(unix)]
fn run_synthetic(root: &std::path::Path, action: &str, args: &[&str]) {
    let result = Command::new(env!("CARGO_BIN_EXE_ludusavi"))
        .env("HOME", root)
        .arg("--config")
        .arg(root)
        .args(["--no-manifest-update", action, "--api", "--path"])
        .arg(root.join("backups"))
        .args(args)
        .arg("Synthetic")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{action}: {}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
}

#[cfg(unix)]
#[test]
fn simple_solo_removes_obsolete_literal_payloads_and_empty_folders() {
    let temp = tempfile::tempdir().unwrap();
    let root = &temp.path().canonicalize().unwrap();
    let saves = root.join("saves");
    let literal = saves.join(r"slot\special.dat");
    let child = saves.join(r"Sub\Dir/inner.dat");
    let nested = saves.join("slot/special.dat");
    fs::create_dir_all(child.parent().unwrap()).unwrap();
    fs::create_dir_all(nested.parent().unwrap()).unwrap();
    fs::write(&literal, b"literal").unwrap();
    fs::write(&child, b"child").unwrap();
    fs::write(&nested, b"nested").unwrap();
    configure_synthetic(root, saves.to_str().unwrap());
    let backup = || {
        run_synthetic(
            root,
            "backup",
            &[
                "--force",
                "--no-cloud-sync",
                "--format",
                "simple",
                "--full-limit",
                "1",
                "--differential-limit",
                "0",
            ],
        )
    };
    backup();
    let game = root.join("backups/Synthetic");
    let plain = saves.strip_prefix("/").unwrap().to_str().unwrap();
    let escaped = game.join("literal/drive-0").join(plain);
    assert_eq!(
        b"literal",
        fs::read(escaped.join("slot%5Cspecial.dat")).unwrap().as_slice()
    );
    assert_eq!(
        b"child",
        fs::read(escaped.join("Sub%5CDir/inner.dat")).unwrap().as_slice()
    );
    let nested_payload = game.join("drive-0").join(plain).join("slot/special.dat");
    let before = fs::metadata(&nested_payload).unwrap().modified().unwrap();
    fs::remove_file(&literal).unwrap();
    fs::remove_file(&child).unwrap();
    backup();
    assert!(
        !game.join("literal").exists(),
        "obsolete payloads and empty ancestors must be removed"
    );
    assert_eq!(b"nested", fs::read(&nested_payload).unwrap().as_slice());
    assert_eq!(before, fs::metadata(&nested_payload).unwrap().modified().unwrap());
    run_synthetic(root, "validate", &[]);
}

#[cfg(unix)]
#[test]
fn custom_pattern_backslashes_are_separators() {
    let temp = tempfile::tempdir().unwrap();
    let root = &temp.path().canonicalize().unwrap();
    fs::create_dir(root.join("saves")).unwrap();
    fs::write(root.join("saves/x.dat"), b"nested").unwrap();
    fs::write(root.join(r"saves\x.dat"), b"literal decoy").unwrap();
    configure_synthetic(root, &format!(r"{}/saves\*.dat", root.display()));
    run_synthetic(root, "backup", &["--force", "--no-cloud-sync", "--format", "simple"]);
    let game = root.join("backups/Synthetic");
    assert!(!game.join("literal").exists());
    fs::remove_file(root.join("saves/x.dat")).unwrap();
    fs::remove_file(root.join(r"saves\x.dat")).unwrap();
    run_synthetic(root, "restore", &["--force", "--no-cloud-sync"]);
    assert_eq!(b"nested", fs::read(root.join("saves/x.dat")).unwrap().as_slice());
    assert!(!root.join(r"saves\x.dat").exists());
}

#[cfg(unix)]
#[test]
fn ordinary_backups_keep_legacy_layout() {
    for format in ["simple", "zip"] {
        let temp = tempfile::tempdir().unwrap();
        let root = &temp.path().canonicalize().unwrap();
        let live = root.join("saves/x.dat");
        fs::create_dir(live.parent().unwrap()).unwrap();
        fs::write(&live, b"ordinary").unwrap();
        configure_synthetic(root, live.to_str().unwrap());
        run_synthetic(root, "backup", &["--force", "--no-cloud-sync", "--format", format]);
        let game = root.join("backups/Synthetic");
        assert!(!game.join("literal").exists());
        assert!(
            !fs::read_to_string(game.join("mapping.yaml"))
                .unwrap()
                .contains("storedPath")
        );
        let member = format!("drive-0/{}", live.strip_prefix("/").unwrap().display());
        if format == "simple" {
            assert_eq!(b"ordinary", fs::read(game.join(&member)).unwrap().as_slice());
        } else {
            let archive = fs::read_dir(&game)
                .unwrap()
                .map(Result::unwrap)
                .find(|entry| entry.path().extension().is_some_and(|ext| ext == "zip"))
                .unwrap();
            let mut zip = zip::ZipArchive::new(fs::File::open(archive.path()).unwrap()).unwrap();
            assert!(zip.file_names().all(|name| !name.unwrap().starts_with("literal/")));
            assert!(zip.by_name(&member).is_ok());
        }
    }
}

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
