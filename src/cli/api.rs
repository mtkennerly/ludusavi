use std::{io::Read, sync::Arc};

use itertools::Itertools;

use crate::{
    lang::TRANSLATOR,
    path::StrictPath,
    prelude::Error,
    resource::{config::Config, manifest::Manifest},
    scan::{BackupId, TitleFinder, TitleQuery, compare_ranked_titles, layout::BackupLayout},
};

/// The full input to the `api` command.
#[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Input {
    /// Override configuration.
    #[serde(default)]
    pub config: ConfigOverride,
    /// The order of the requests here will match the order of responses in the output.
    pub requests: Vec<Request>,
}

/// Overridden configuration.
#[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConfigOverride {
    /// Directory where Ludusavi stores backups.
    pub backup_path: Option<StrictPath>,
}

/// The full output of the `api` command.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(untagged, rename_all = "camelCase")]
pub enum Output {
    Success {
        /// Responses to each request, in the same order as the request input.
        responses: Vec<Response>,
    },
    Failure {
        /// A top-level error not tied to any particular request.
        error: response::Error,
    },
}

/// An individual request.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Request {
    FindTitle(request::FindTitle),
    CheckAppUpdate(request::CheckAppUpdate),
    EditBackup(request::EditBackup),
}

/// A response to an individual request.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Response {
    Error(response::Error),
    FindTitle(response::FindTitle),
    CheckAppUpdate(response::CheckAppUpdate),
    EditBackup(response::EditBackup),
}

pub mod request {
    /// Find game titles
    ///
    /// Precedence: Steam ID -> GOG ID -> Lutris ID -> exact names -> normalized names.
    /// Once a match is found for one of these options,
    /// Ludusavi will stop looking and return that match,
    /// unless you set `multiple: true`, in which case,
    /// the results will be sorted by how well they match.
    ///
    /// Depending on the options chosen, there may be multiple matches, but the default is a single match.
    ///
    /// Aliases will be resolved to the target title.
    #[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
    #[serde(default, rename_all = "camelCase")]
    pub struct FindTitle {
        /// Keep looking for all potential matches,
        /// instead of stopping at the first match.
        pub multiple: bool,
        /// Ensure the game is recognized in a backup context.
        pub backup: bool,
        /// Ensure the game is recognized in a restore context.
        pub restore: bool,
        /// Look up game by a Steam ID.
        pub steam_id: Option<u32>,
        /// Look up game by a GOG ID.
        pub gog_id: Option<u64>,
        /// Look up game by a Lutris slug.
        pub lutris_id: Option<String>,
        /// Look up game by an approximation of the title.
        /// Ignores capitalization, "edition" suffixes, year suffixes, and some special symbols.
        /// This may find multiple games for a single input.
        pub normalized: bool,
        /// Look up games with fuzzy matching.
        /// This may find multiple games for a single input.
        pub fuzzy: bool,
        /// Select games that are disabled.
        pub disabled: bool,
        /// Select games that have some saves disabled.
        pub partial: bool,
        /// Look up game by an exact title.
        /// With multiple values, they will be checked in the order given.
        pub names: Vec<String>,
    }

    /// Check whether an application update is available.
    #[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
    #[serde(default, rename_all = "camelCase")]
    pub struct CheckAppUpdate {}

    /// Edit a backup's metadata.
    #[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
    #[serde(default, rename_all = "camelCase")]
    pub struct EditBackup {
        /// Which game to edit.
        pub game: String,
        /// Edit a specific backup, using an ID returned by the `backups` command.
        /// When not specified, this defaults to the latest backup.
        pub backup: Option<String>,
        /// If set, indicates whether the backup should be locked.
        pub locked: Option<bool>,
        /// If set, update the backup's comment.
        /// To delete an existing comment, set this to an empty string.
        pub comment: Option<String>,
    }
}

pub mod response {
    #[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
    #[serde(default, rename_all = "camelCase")]
    pub struct Error {
        /// Human-readable error message.
        pub message: String,
    }

    #[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
    #[serde(default, rename_all = "camelCase")]
    pub struct FindTitle {
        /// Any matching titles found.
        pub titles: Vec<String>,
    }

    #[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
    #[serde(default, rename_all = "camelCase")]
    pub struct CheckAppUpdate {
        /// An available update.
        pub update: Option<AppUpdate>,
    }

    #[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
    #[serde(default, rename_all = "camelCase")]
    pub struct AppUpdate {
        /// New version number.
        pub version: String,
        /// Release URL to open in browser.
        pub url: String,
    }

    #[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
    #[serde(default, rename_all = "camelCase")]
    pub struct EditBackup {}
}

fn parse_input(input: Option<String>) -> Result<Input, String> {
    if let Some(input) = input {
        let input = serde_json::from_str::<Input>(&input).map_err(|e| e.to_string())?;
        Ok(input)
    } else {
        use std::io::IsTerminal;

        let mut stdin = std::io::stdin();
        if stdin.is_terminal() {
            Ok(Input::default())
        } else {
            let mut bytes = vec![];
            let _ = stdin.read_to_end(&mut bytes);
            let raw = String::from_utf8_lossy(&bytes);
            let input = serde_json::from_str::<Input>(&raw).map_err(|e| e.to_string())?;
            Ok(input)
        }
    }
}

pub fn abort_error(error: Error) -> ! {
    let output = Output::Failure {
        error: response::Error {
            message: TRANSLATOR.handle_error(&error),
        },
    };
    println!("{}", serde_json::to_string_pretty(&output).unwrap());
    std::process::exit(1);
}

pub fn abort_message(message: String) -> ! {
    let output = Output::Failure {
        error: response::Error { message },
    };
    println!("{}", serde_json::to_string_pretty(&output).unwrap());
    std::process::exit(1);
}

pub fn process(input: Option<String>, config: &Config, manifest: Arc<Manifest>) -> Result<Output, String> {
    let input = parse_input(input)?;
    log::debug!("API input: {input:?}");
    let mut responses = vec![];

    let backup_path = input.config.backup_path.unwrap_or_else(|| config.restore.path.clone());
    let layout = BackupLayout::new(backup_path);

    let title_finder = TitleFinder::new(config, manifest, layout.restorable_game_set());

    for request in input.requests {
        match request {
            Request::FindTitle(request::FindTitle {
                multiple,
                backup,
                restore,
                steam_id,
                gog_id,
                lutris_id,
                normalized,
                fuzzy,
                disabled,
                partial,
                names,
            }) => {
                let titles = title_finder.find(TitleQuery {
                    multiple,
                    names,
                    steam_id,
                    gog_id,
                    lutris_id,
                    normalized,
                    fuzzy,
                    backup,
                    restore,
                    disabled,
                    partial,
                });

                let titles: Vec<_> = titles
                    .into_iter()
                    .sorted_by(compare_ranked_titles)
                    .map(|(name, _info)| name)
                    .collect();

                responses.push(Response::FindTitle(response::FindTitle { titles }));
            }
            Request::CheckAppUpdate(request::CheckAppUpdate {}) => {
                match crate::metadata::Release::fetch_sync(config.runtime.network_security) {
                    Ok(release) => {
                        let update = release.is_update().then(|| response::AppUpdate {
                            version: release.version.to_string(),
                            url: release.url,
                        });

                        responses.push(Response::CheckAppUpdate(response::CheckAppUpdate { update }));
                    }
                    Err(e) => {
                        responses.push(Response::Error(response::Error { message: e.to_string() }));
                    }
                }
            }
            Request::EditBackup(request::EditBackup {
                game,
                backup,
                locked,
                comment,
            }) => {
                let backup = backup.map(BackupId::Named).unwrap_or(BackupId::Latest);
                let Some(game) = title_finder.find_one_by_name(&game) else {
                    responses.push(Response::Error(response::Error {
                        message: TRANSLATOR.game_is_unrecognized(),
                    }));
                    continue;
                };

                let mut layout = layout.game_layout(&game);
                match layout.edit_record(&backup, locked, comment.as_deref()) {
                    Ok(false) => {}
                    Ok(true) => {
                        responses.push(Response::EditBackup(response::EditBackup {}));
                        continue;
                    }
                    Err(error) => {
                        responses.push(Response::Error(response::Error {
                            message: TRANSLATOR.handle_error(&error),
                        }));
                        continue;
                    }
                }
                if let Err(error) = layout.validate_id(&backup) {
                    responses.push(Response::Error(response::Error {
                        message: TRANSLATOR.handle_error(&error),
                    }));
                    continue;
                }

                if let Some(locked) = locked {
                    layout.set_backup_locked(&backup, locked);
                }
                if let Some(comment) = comment {
                    layout.set_backup_comment(&backup, &comment);
                }
                responses.push(match layout.save() {
                    Ok(()) => Response::EditBackup(response::EditBackup {}),
                    Err(error) => Response::Error(response::Error {
                        message: TRANSLATOR.handle_error(&error),
                    }),
                });
            }
        }
    }

    Ok(Output::Success { responses })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    pub fn deserialize_input() {
        let serialized = r#"
        {
          "config": {
            "backupPath": "/tmp"
          },
          "requests": [
            {
              "findTitle": {
                "steamId": 10
              }
            }
          ]
        }
                "#
        .trim();
        let deserialized = serde_json::from_str::<Input>(serialized).unwrap();

        let expected = Input {
            config: ConfigOverride {
                backup_path: Some(StrictPath::new("/tmp".to_string())),
            },
            requests: vec![Request::FindTitle(request::FindTitle {
                steam_id: Some(10),
                ..Default::default()
            })],
        };
        assert_eq!(expected, deserialized);
    }

    #[test]
    pub fn serialize_output() {
        let output = Output::Success {
            responses: vec![Response::FindTitle(response::FindTitle {
                titles: vec!["foo".to_string()],
            })],
        };
        let serialized = serde_json::to_string_pretty(&output).unwrap();

        let expected = r#"
{
  "responses": [
    {
      "findTitle": {
        "titles": [
          "foo"
        ]
      }
    }
  ]
}
        "#
        .trim();
        assert_eq!(expected, serialized);
    }

    #[test]
    fn serde_round_trips_for_omitted_config_requests_and_responses() {
        let input_json = r#"
        {
          "requests": [
            {
              "editBackup": {
                "game": "Game 1",
                "backup": "backup-1",
                "locked": true,
                "comment": "keep me"
              }
            },
            {
              "checkAppUpdate": {}
            }
          ]
        }
        "#;
        let parsed: Input = serde_json::from_str(input_json).unwrap();
        assert_eq!(
            Input {
                config: ConfigOverride { backup_path: None },
                requests: vec![
                    Request::EditBackup(request::EditBackup {
                        game: "Game 1".to_string(),
                        backup: Some("backup-1".to_string()),
                        locked: Some(true),
                        comment: Some("keep me".to_string()),
                    }),
                    Request::CheckAppUpdate(request::CheckAppUpdate {}),
                ],
            },
            parsed,
        );

        let failure = Output::Failure {
            error: response::Error {
                message: "top-level failure".to_string(),
            },
        };
        let failure_json = serde_json::to_string(&failure).unwrap();
        assert_eq!(failure, serde_json::from_str::<Output>(&failure_json).unwrap());

        let success = Output::Success {
            responses: vec![
                Response::Error(response::Error {
                    message: "bad request".to_string(),
                }),
                Response::EditBackup(response::EditBackup {}),
                Response::CheckAppUpdate(response::CheckAppUpdate { update: None }),
                Response::CheckAppUpdate(response::CheckAppUpdate {
                    update: Some(response::AppUpdate {
                        version: "9.9.9".to_string(),
                        url: "https://example.com/release".to_string(),
                    }),
                }),
            ],
        };
        let success_json = serde_json::to_string(&success).unwrap();
        assert_eq!(success, serde_json::from_str::<Output>(&success_json).unwrap());
    }

    #[test]
    fn process_returns_err_on_malformed_json() {
        let result = process(Some("{ not valid json".to_string()), &Config::default(), Arc::default());
        assert!(result.is_err());
    }

    #[test]
    fn process_find_title_handles_ranking_aliases_contexts_and_backup_path_override() {
        use std::collections::VecDeque;

        use velcro::btree_map;

        use crate::{
            resource::manifest::{Game, GameFileEntry},
            scan::layout::{FullBackup, IndividualMapping},
        };

        let tmp = tempfile::tempdir().unwrap();
        let root = StrictPath::from(tmp.path());
        let default_restore_dir = root.joined("default-restore");
        let override_backup_dir = root.joined("override-backup");

        // Back up a game in default_restore_dir and another in override_backup_dir.
        let default_game_dir = default_restore_dir.joined("Default Only");
        default_game_dir.create_dirs().unwrap();
        IndividualMapping {
            name: "Default Only".to_string(),
            backups: VecDeque::from([FullBackup {
                name: ".".to_string(),
                ..Default::default()
            }]),
            ..Default::default()
        }
        .save(&default_game_dir.joined("mapping.yaml"))
        .unwrap();

        let override_game_dir = override_backup_dir.joined("Override Only");
        override_game_dir.create_dirs().unwrap();
        IndividualMapping {
            name: "Override Only".to_string(),
            backups: VecDeque::from([FullBackup {
                name: ".".to_string(),
                ..Default::default()
            }]),
            ..Default::default()
        }
        .save(&override_game_dir.joined("mapping.yaml"))
        .unwrap();

        let manifest = Arc::new(Manifest(btree_map! {
            "Star".to_string(): Game {
                files: btree_map! { "/tmp/a".to_string(): GameFileEntry::default() },
                ..Default::default()
            },
            "Starbound".to_string(): Game {
                files: btree_map! { "/tmp/b".to_string(): GameFileEntry::default() },
                ..Default::default()
            },
            "Celestial".to_string(): Game {
                alias: Some("Star".to_string()),
                ..Default::default()
            },
        }));

        let mut config = Config::default();
        config.restore.path = default_restore_dir;

        // Without config.backupPath override, falls back to config.restore.path.
        let input_default = serde_json::to_string(&Input {
            config: ConfigOverride { backup_path: None },
            requests: vec![
                // Ranked fuzzy match: exact/better match first.
                Request::FindTitle(request::FindTitle {
                    multiple: true,
                    fuzzy: true,
                    names: vec!["Star".to_string()],
                    ..Default::default()
                }),
                // Alias resolves to primary title.
                Request::FindTitle(request::FindTitle {
                    names: vec!["Celestial".to_string()],
                    ..Default::default()
                }),
                // Restore context finds game in default_restore_dir.
                Request::FindTitle(request::FindTitle {
                    restore: true,
                    names: vec!["Default Only".to_string()],
                    ..Default::default()
                }),
                // Unmatched query returns empty titles, not an error.
                Request::FindTitle(request::FindTitle {
                    names: vec!["Totally Unknown Game".to_string()],
                    ..Default::default()
                }),
            ],
        })
        .unwrap();

        let out_default = process(Some(input_default), &config, Arc::clone(&manifest)).unwrap();
        assert_eq!(
            Output::Success {
                responses: vec![
                    Response::FindTitle(response::FindTitle {
                        titles: vec!["Star".to_string(), "Starbound".to_string()],
                    }),
                    Response::FindTitle(response::FindTitle {
                        titles: vec!["Star".to_string()],
                    }),
                    Response::FindTitle(response::FindTitle {
                        titles: vec!["Default Only".to_string()],
                    }),
                    Response::FindTitle(response::FindTitle { titles: vec![] }),
                ],
            },
            out_default,
        );

        // With config.backupPath override, uses override_backup_dir instead of config.restore.path.
        let input_override = serde_json::to_string(&Input {
            config: ConfigOverride {
                backup_path: Some(override_backup_dir),
            },
            requests: vec![
                Request::FindTitle(request::FindTitle {
                    restore: true,
                    names: vec!["Override Only".to_string()],
                    ..Default::default()
                }),
                Request::FindTitle(request::FindTitle {
                    restore: true,
                    names: vec!["Default Only".to_string()],
                    ..Default::default()
                }),
            ],
        })
        .unwrap();

        let out_override = process(Some(input_override), &config, manifest).unwrap();
        assert_eq!(
            Output::Success {
                responses: vec![
                    Response::FindTitle(response::FindTitle {
                        titles: vec!["Override Only".to_string()],
                    }),
                    Response::FindTitle(response::FindTitle { titles: vec![] }),
                ],
            },
            out_override,
        );
    }

    #[test]
    fn process_edit_backup_persists_changes_and_isolates_batch_errors() {
        use std::collections::VecDeque;

        use velcro::btree_map;

        use crate::scan::layout::{DifferentialBackup, FullBackup, IndividualMapping, IndividualMappingFile};

        let tmp = tempfile::tempdir().unwrap();
        let backup_dir = StrictPath::from(tmp.path()).joined("backups");
        let game_dir = backup_dir.joined("Game 1");
        game_dir.create_dirs().unwrap();
        IndividualMapping {
            name: "Game 1".to_string(),
            backups: VecDeque::from([FullBackup {
                name: "backup-full".to_string(),
                files: btree_map! {
                    "/tmp/save.txt".to_string(): IndividualMappingFile {
                        hash: "abc".to_string(),
                        size: 3,
                    },
                },
                children: VecDeque::from([DifferentialBackup {
                    name: "backup-diff".to_string(),
                    ..Default::default()
                }]),
                ..Default::default()
            }]),
            ..Default::default()
        }
        .save(&game_dir.joined("mapping.yaml"))
        .unwrap();

        let input = serde_json::to_string(&Input {
            config: ConfigOverride {
                backup_path: Some(backup_dir.clone()),
            },
            requests: vec![
                // 0: unrecognized game -> Response::Error (batch continues)
                Request::EditBackup(request::EditBackup {
                    game: "No Such Game".to_string(),
                    ..Default::default()
                }),
                // 1: invalid backup ID -> Response::Error (batch continues)
                Request::EditBackup(request::EditBackup {
                    game: "Game 1".to_string(),
                    backup: Some("nonexistent-id".to_string()),
                    locked: Some(true),
                    comment: None,
                }),
                // 2: edit latest (backup-diff)
                Request::EditBackup(request::EditBackup {
                    game: "Game 1".to_string(),
                    backup: None,
                    locked: Some(true),
                    comment: Some("latest comment".to_string()),
                }),
                // 3: edit named full backup
                Request::EditBackup(request::EditBackup {
                    game: "Game 1".to_string(),
                    backup: Some("backup-full".to_string()),
                    locked: Some(true),
                    comment: Some("full comment".to_string()),
                }),
                // 4: clear comment on latest with empty string
                Request::EditBackup(request::EditBackup {
                    game: "Game 1".to_string(),
                    backup: None,
                    locked: None,
                    comment: Some(String::new()),
                }),
                // 5: trailing FindTitle confirms batch kept going
                Request::FindTitle(request::FindTitle {
                    restore: true,
                    names: vec!["Game 1".to_string()],
                    ..Default::default()
                }),
            ],
        })
        .unwrap();

        // A failed edit should leave the rest of the batch usable.
        let mapping = game_dir.joined("mapping.yaml");
        let mut permissions = mapping.metadata().unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(mapping.as_std_path_buf().unwrap(), permissions).unwrap();
        let output = process(Some(input.clone()), &Config::default(), Arc::default()).unwrap();
        let Output::Success { responses } = output else {
            panic!("expected per-request errors, got {output:?}");
        };
        assert!(matches!(&responses[2], Response::Error(error) if error.message.contains("mapping.yaml")));
        assert!(matches!(&responses[3], Response::Error(error) if error.message.contains("mapping.yaml")));
        assert!(matches!(responses[5], Response::FindTitle(_)));
        mapping.unset_readonly().unwrap();

        let output = process(Some(input), &Config::default(), Arc::default()).unwrap();
        let Output::Success { responses } = output else {
            panic!("expected Output::Success, got {output:?}");
        };
        assert_eq!(6, responses.len());
        assert_eq!(
            Response::Error(response::Error {
                message: TRANSLATOR.game_is_unrecognized(),
            }),
            responses[0],
        );
        assert_eq!(
            Response::Error(response::Error {
                message: TRANSLATOR.handle_error(&Error::CliInvalidBackupId),
            }),
            responses[1],
        );
        assert_eq!(Response::EditBackup(response::EditBackup {}), responses[2]);
        assert_eq!(Response::EditBackup(response::EditBackup {}), responses[3]);
        assert_eq!(Response::EditBackup(response::EditBackup {}), responses[4]);
        assert_eq!(
            Response::FindTitle(response::FindTitle {
                titles: vec!["Game 1".to_string()],
            }),
            responses[5],
        );

        // Reload from disk and verify edits persisted.
        let mut reloaded = BackupLayout::new(backup_dir).game_layout("Game 1");
        let backups = reloaded.get_backups();
        assert_eq!(2, backups.len());
        assert_eq!("backup-full", backups[0].name());
        assert!(backups[0].locked());
        assert_eq!(Some("full comment"), backups[0].comment().map(String::as_str));
        assert_eq!("backup-diff", backups[1].name());
        assert!(backups[1].locked());
        assert_eq!(None, backups[1].comment());
    }
}
