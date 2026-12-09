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

#[test]
fn empty_source_and_unloadable_mappings_have_no_discovered_games() {
    let config = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    let mut command = validate(config.path());
    command.args(["--api", "--path"]).arg(source.path());
    assert_report(command.output().unwrap(), true, json!({"games": {}}));

    let folder = source.path().join("Unrecognized");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("mapping.yaml"), "[").unwrap();
    let before = snapshot(source.path());
    assert_report(command.output().unwrap(), true, json!({"games": {}}));
    assert_report(
        command.arg("Unrecognized").output().unwrap(),
        false,
        json!({
            "errors": {"unknownGames": ["Unrecognized"]}, "games": {}
        }),
    );
    assert_eq!(before, snapshot(source.path()));
}

#[test]
fn mapping_that_becomes_unreadable_after_discovery_fails_validation() {
    use ludusavi::scan::{BackupId, layout::BackupLayout};

    let source = tempfile::tempdir().unwrap();
    fs::write(backup(source.path(), "Game"), b"save").unwrap();
    let layout = BackupLayout::new(source.path().into());
    assert_eq!(layout.restorable_games(), ["Game"]);
    fs::write(source.path().join("Game/mapping.yaml"), "[").unwrap();
    assert!(!layout.validate_game("Game", BackupId::Latest));
}
