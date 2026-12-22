#![cfg(feature = "app")]

use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    time::SystemTime,
};

use serde_json::{Value, json};

fn validate(config: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ludusavi"));
    command.arg("--config").arg(config).arg("validate");
    command
}

fn assert_report(output: Output, success: bool, expected: Value) {
    assert_eq!(success, output.status.success(), "{output:?}");
    assert_eq!(expected, serde_json::from_slice::<Value>(&output.stdout).unwrap());
}

fn backup(source: &Path, name: &str) -> PathBuf {
    let folder = source.join(name);
    fs::create_dir_all(folder.join("drive")).unwrap();
    let drive = if cfg!(windows) { "C:" } else { "" };
    let mapping = json!({
        "name": name,
        "drives": {"drive": drive},
        "backups": [
            {"name": "older.zip"},
            {"name": ".", "files": {format!("{drive}/save.txt"): {"size": 4}}}
        ]
    });
    fs::write(folder.join("mapping.yaml"), serde_yaml::to_string(&mapping).unwrap()).unwrap();
    folder.join("drive/save.txt")
}

fn snapshot(path: &Path) -> BTreeMap<PathBuf, (SystemTime, Option<Vec<u8>>)> {
    walkdir::WalkDir::new(path)
        .into_iter()
        .map(|entry| {
            let path = entry.unwrap().into_path();
            let contents = path.is_file().then(|| fs::read(&path).unwrap());
            let modified = fs::metadata(&path).unwrap().modified().unwrap();
            (path, (modified, contents))
        })
        .collect()
}

#[test]
fn reports_invalid_backups_and_respects_game_selection() {
    let config = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    fs::write(backup(source.path(), "Game 1"), b"save").unwrap();
    backup(source.path(), "Game 2");
    let before = snapshot(source.path());

    let output = validate(config.path())
        .args(["--api", "--path"])
        .arg(source.path())
        .args(["Game 1", "Game 2"])
        .output()
        .unwrap();
    assert_report(
        output,
        false,
        json!({
            "errors": {"someGamesFailed": true},
            "games": {"Game 1": {"valid": true}, "Game 2": {"valid": false}}
        }),
    );

    let settings = json!({"restore": {"path": source.path()}});
    fs::write(
        config.path().join("config.yaml"),
        serde_yaml::to_string(&settings).unwrap(),
    )
    .unwrap();
    let mut child = validate(config.path())
        .arg("--api")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"Game 1\n").unwrap();
    assert_report(
        child.wait_with_output().unwrap(),
        true,
        json!({"games": {"Game 1": {"valid": true}}}),
    );

    let output = validate(config.path()).output().unwrap();
    assert!(!output.status.success());
    assert_eq!(
        "Game 1\nGame 2 [FAILED]",
        String::from_utf8(output.stdout).unwrap().trim()
    );
    assert_eq!(before, snapshot(source.path()));
}

fn alias_fixture() -> (tempfile::TempDir, tempfile::TempDir) {
    let config = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    fs::write(
        config.path().join("manifest.yaml"),
        "Former Name:\n  alias: Current Name\nCurrent Name: {}\n",
    )
    .unwrap();
    (config, source)
}

fn validate_aliases(config: &Path, source: &Path, names: &[&str]) -> [Output; 2] {
    let mut command = validate(config);
    command.args(["--api", "--path"]).arg(source);
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(child.stdin.take().unwrap(), "{}", names.join("\n")).unwrap();
    let stdin = child.wait_with_output().unwrap();
    let args = command.args(names).stdin(Stdio::null()).output().unwrap();
    [args, stdin]
}

#[test]
fn prefers_discovered_backup_names_over_manifest_aliases() {
    let (config, source) = alias_fixture();
    fs::write(backup(source.path(), "Current Name"), b"save").unwrap();
    backup(source.path(), "Former Name");

    for output in validate_aliases(config.path(), source.path(), &["Former Name", "Current Name"]) {
        assert_eq!(Some(1), output.status.code(), "{output:?}");
        assert_report(
            output,
            false,
            json!({
                "errors": {"someGamesFailed": true},
                "games": {"Former Name": {"valid": false}, "Current Name": {"valid": true}}
            }),
        );
    }
}

#[test]
fn falls_back_to_an_alias_only_for_a_discovered_target() {
    let (config, source) = alias_fixture();

    for output in validate_aliases(config.path(), source.path(), &["Former Name"]) {
        assert_report(
            output,
            false,
            json!({"errors": {"unknownGames": ["Former Name"]}, "games": {}}),
        );
    }

    fs::write(backup(source.path(), "Current Name"), b"save").unwrap();
    for output in validate_aliases(config.path(), source.path(), &["Former Name"]) {
        assert_report(output, true, json!({"games": {"Current Name": {"valid": true}}}));
    }

    let output = validate(config.path())
        .arg("--path")
        .arg(source.path())
        .args(["Former Name", "Current Name"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!("Current Name", String::from_utf8(output.stdout).unwrap().trim());
}

#[test]
fn empty_and_unrelated_dirs_are_ignored_while_broken_mappings_fail_validation() {
    let config = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    let mut command = validate(config.path());
    command.args(["--api", "--path"]).arg(source.path());
    assert_report(command.output().unwrap(), true, json!({"games": {}}));

    let unrelated = source.path().join("Unrelated");
    fs::create_dir(&unrelated).unwrap();
    fs::write(unrelated.join("notes.txt"), "hi").unwrap();
    assert_report(command.output().unwrap(), true, json!({"games": {}}));

    let corrupt = source.path().join("Corrupt");
    fs::create_dir(&corrupt).unwrap();
    fs::write(corrupt.join("mapping.yaml"), "[").unwrap();

    let missing_mapping = source.path().join("Missing Mapping");
    fs::create_dir_all(missing_mapping.join("drive-C")).unwrap();
    fs::write(missing_mapping.join("drive-C/save.txt"), "save").unwrap();

    let escaped = source.path().join("Foo_ Bar");
    fs::create_dir(&escaped).unwrap();
    fs::write(escaped.join("mapping.yaml"), "[").unwrap();

    let before = snapshot(source.path());
    assert_report(
        command.output().unwrap(),
        false,
        json!({
            "errors": {"someGamesFailed": true},
            "games": {
                "Corrupt": {"valid": false},
                "Foo_ Bar": {"valid": false},
                "Missing Mapping": {"valid": false},
            }
        }),
    );
    assert_report(
        validate(config.path())
            .args(["--api", "--path"])
            .arg(source.path())
            .args(["Corrupt", "Foo: Bar"])
            .output()
            .unwrap(),
        false,
        json!({
            "errors": {"someGamesFailed": true},
            "games": {
                "Corrupt": {"valid": false},
                "Foo_ Bar": {"valid": false},
            }
        }),
    );
    assert_report(
        validate(config.path())
            .args(["--api", "--path"])
            .arg(source.path())
            .arg("Unrelated")
            .output()
            .unwrap(),
        false,
        json!({
            "errors": {"unknownGames": ["Unrelated"]},
            "games": {}
        }),
    );
    assert_eq!(before, snapshot(source.path()));
}

#[test]
fn rejects_missing_or_non_directory_source_paths() {
    let config = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let missing = scratch.path().join("does-not-exist");
    let regular_file = scratch.path().join("not-a-dir.txt");
    fs::write(&regular_file, b"file").unwrap();

    for invalid in [&missing, &regular_file] {
        let output = validate(config.path())
            .args(["--api", "--path"])
            .arg(invalid)
            .output()
            .unwrap();
        assert_eq!(Some(1), output.status.code(), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        assert!(!output.stderr.is_empty(), "{output:?}");
    }

    let settings = json!({"restore": {"path": missing}});
    fs::write(
        config.path().join("config.yaml"),
        serde_yaml::to_string(&settings).unwrap(),
    )
    .unwrap();
    let output = validate(config.path()).arg("--api").output().unwrap();
    assert_eq!(Some(1), output.status.code(), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    assert!(!output.stderr.is_empty(), "{output:?}");
}

#[test]
fn uses_preferred_display_name_in_standard_output_only() {
    let config = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    fs::write(backup(source.path(), "Official Game"), b"save").unwrap();
    let settings = json!({
        "restore": {"path": source.path()},
        "customGames": [{
            "name": "Preferred Alias",
            "alias": "Official Game",
            "preferAlias": true
        }]
    });
    fs::write(
        config.path().join("config.yaml"),
        serde_yaml::to_string(&settings).unwrap(),
    )
    .unwrap();

    let standard = validate(config.path()).output().unwrap();
    assert!(standard.status.success(), "{standard:?}");
    assert_eq!("Preferred Alias", String::from_utf8(standard.stdout).unwrap().trim());

    let api = validate(config.path()).arg("--api").output().unwrap();
    assert_report(api, true, json!({"games": {"Official Game": {"valid": true}}}));
}
