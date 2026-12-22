use std::collections::{BTreeMap, BTreeSet};

use crate::{
    lang::Language,
    prelude::{CANONICAL_VERSION, app_dir},
    resource::{
        ResourceFile, SaveableResourceFile,
        config::{self, Config, Root},
        manifest::ManifestUpdate,
    },
};

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Cache {
    pub version: Option<(u32, u32, u32)>,
    pub release: Release,
    pub migrations: Migrations,
    pub manifests: Manifests,
    pub roots: BTreeSet<Root>,
    pub backup: Backup,
    pub restore: Restore,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Release {
    pub checked: chrono::DateTime<chrono::Utc>,
    pub latest: Option<semver::Version>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Migrations {
    pub adopted_cache: bool,
    pub fixed_spanish_config: bool,
    pub set_default_manifest_url_to_null: bool,
}

pub type Manifests = BTreeMap<String, Manifest>;

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Manifest {
    pub etag: Option<String>,
    pub checked: Option<chrono::DateTime<chrono::Utc>>,
    pub updated: Option<chrono::DateTime<chrono::Utc>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Backup {
    pub recent_games: BTreeSet<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Restore {
    pub recent_games: BTreeSet<String>,
}

impl ResourceFile for Cache {
    const FILE_NAME: &'static str = "cache.yaml";
}

impl SaveableResourceFile for Cache {}

impl Cache {
    pub fn migrate_config(mut self, config: &mut Config) -> Self {
        let mut updated = false;

        if !self.migrations.adopted_cache {
            let _ = app_dir().joined(".flag_migrated_legacy_config").remove();
            self.migrations.adopted_cache = true;
            updated = true;
        }

        if !self.migrations.fixed_spanish_config && self.version.is_none() {
            if config.language == Language::Russian {
                config.language = Language::Spanish;
            }
            self.migrations.fixed_spanish_config = true;
            updated = true;
        }

        if !self.migrations.set_default_manifest_url_to_null {
            if config
                .manifest
                .url
                .as_ref()
                .is_some_and(|url| url == config::LEGACY_MANIFEST_URL)
            {
                config.manifest.url = None;
            }
            self.migrations.set_default_manifest_url_to_null = true;
            updated = true;
        }

        if self.roots.is_empty() && !config.roots.is_empty() {
            self.add_roots(&config.roots);
            updated = true;
        }

        if self.version != Some(*CANONICAL_VERSION) {
            self.version = Some(*CANONICAL_VERSION);
            updated = true;
        }

        if updated {
            self.save();
            config.save();
        }

        self
    }

    pub fn update_manifest(&mut self, update: ManifestUpdate) {
        let cached = self.manifests.entry(update.url).or_default();
        cached.etag = update.etag;
        cached.checked = Some(update.timestamp);
        if update.modified {
            cached.updated = Some(update.timestamp);
        }
    }

    pub fn add_roots(&mut self, roots: &Vec<Root>) {
        for root in roots {
            if !self.has_root(root) {
                self.roots.insert(root.clone());
            }
        }
    }

    pub fn has_root(&self, candidate: &Root) -> bool {
        self.roots.iter().any(|root| {
            let primary = root.path().equivalent(candidate.path()) && root.store() == candidate.store();
            match (root, candidate) {
                (Root::Lutris(root), Root::Lutris(candidate)) => {
                    primary && (root.database.is_some() || candidate.database.is_none())
                }
                _ => primary,
            }
        })
    }

    pub fn should_check_app_update(&self) -> bool {
        let now = chrono::offset::Utc::now();
        now.signed_duration_since(self.release.checked).num_hours() >= 24
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use velcro::btree_set;

    use super::*;
    use crate::{
        resource::{config::root, manifest::Store, with_temp_config_dir},
        testing::absolute_path,
    };

    #[test]
    fn migrate_config_applies_initial_migrations_and_saves() {
        with_temp_config_dir(|dir| {
            let legacy_flag = dir.joined(".flag_migrated_legacy_config");
            legacy_flag.write_with_content("").unwrap();
            assert!(legacy_flag.exists());

            let steam_root = Root::new(absolute_path("/games/steam"), Store::Steam);
            let mut config = Config {
                language: Language::Russian,
                manifest: config::ManifestConfig {
                    url: Some(config::LEGACY_MANIFEST_URL.to_string()),
                    ..Default::default()
                },
                roots: vec![steam_root.clone()],
                ..Default::default()
            };

            let cache = Cache::default().migrate_config(&mut config);

            assert!(!legacy_flag.exists());
            assert!(cache.migrations.adopted_cache);
            assert!(cache.migrations.fixed_spanish_config);
            assert!(cache.migrations.set_default_manifest_url_to_null);
            assert_eq!(Language::Spanish, config.language);
            assert_eq!(None, config.manifest.url);
            assert_eq!(btree_set![steam_root], cache.roots);
            assert_eq!(Some(*CANONICAL_VERSION), cache.version);
            assert!(dir.joined(Cache::FILE_NAME).exists());
            assert!(dir.joined(Config::FILE_NAME).exists());
        });
    }

    #[test]
    fn migrate_config_respects_existing_version_custom_url_and_existing_roots() {
        with_temp_config_dir(|_dir| {
            let existing_root = Root::new(absolute_path("/games/existing"), Store::Steam);
            let other_root = Root::new(absolute_path("/games/other"), Store::Epic);
            let custom_url = "https://example.com/custom-manifest.yaml".to_string();

            let mut config = Config {
                language: Language::Russian,
                manifest: config::ManifestConfig {
                    url: Some(custom_url.clone()),
                    ..Default::default()
                },
                roots: vec![other_root],
                ..Default::default()
            };

            let cache = Cache {
                version: Some((0, 1, 0)),
                roots: btree_set![existing_root.clone()],
                ..Default::default()
            }
            .migrate_config(&mut config);

            // Because `version.is_some()`, `fixed_spanish_config` should not run.
            assert!(!cache.migrations.fixed_spanish_config);
            assert_eq!(Language::Russian, config.language);

            // Custom manifest URL must be kept even when the default-URL migration runs.
            assert!(cache.migrations.set_default_manifest_url_to_null);
            assert_eq!(Some(custom_url), config.manifest.url);

            // Non-empty `cache.roots` must not be backfilled from `config.roots`.
            assert_eq!(btree_set![existing_root], cache.roots);

            // Version is updated to the current canonical version.
            assert_eq!(Some(*CANONICAL_VERSION), cache.version);
        });

        // Already-migrated cache at the current version performs no migrations and does not save.
        with_temp_config_dir(|dir| {
            let mut config = Config {
                language: Language::Russian,
                manifest: config::ManifestConfig {
                    url: Some(config::LEGACY_MANIFEST_URL.to_string()),
                    ..Default::default()
                },
                ..Default::default()
            };

            let cache = Cache {
                version: Some(*CANONICAL_VERSION),
                migrations: Migrations {
                    adopted_cache: true,
                    fixed_spanish_config: true,
                    set_default_manifest_url_to_null: true,
                },
                ..Default::default()
            }
            .migrate_config(&mut config);

            assert_eq!(Language::Russian, config.language);
            assert_eq!(Some(config::LEGACY_MANIFEST_URL.to_string()), config.manifest.url);
            assert_eq!(Some(*CANONICAL_VERSION), cache.version);
            assert!(!dir.joined(Cache::FILE_NAME).exists());
            assert!(!dir.joined(Config::FILE_NAME).exists());
        });
    }

    #[test]
    fn has_root_and_add_roots_deduplicate_including_lutris_database() {
        let mut cache = Cache::default();
        let steam = Root::new(absolute_path("/games/steam"), Store::Steam);
        let steam_trailing = Root::new(absolute_path("/games/steam/"), Store::Steam);
        let epic_same_path = Root::new(absolute_path("/games/steam"), Store::Epic);

        assert!(!cache.has_root(&steam));
        cache.add_roots(&vec![steam.clone(), steam_trailing.clone(), epic_same_path.clone()]);
        assert!(cache.has_root(&steam));
        assert!(cache.has_root(&steam_trailing));
        assert!(cache.has_root(&epic_same_path));
        assert_eq!(btree_set![steam, epic_same_path], cache.roots);

        // Lutris root without database does NOT satisfy a candidate that has a database.
        let lutris_no_db = Root::Lutris(root::Lutris {
            path: absolute_path("/games/lutris"),
            database: None,
        });
        let lutris_with_db = Root::Lutris(root::Lutris {
            path: absolute_path("/games/lutris"),
            database: Some(absolute_path("/games/lutris/pga.db")),
        });
        let lutris_other_db = Root::Lutris(root::Lutris {
            path: absolute_path("/games/lutris"),
            database: Some(absolute_path("/other/pga.db")),
        });

        let mut cache_no_db = Cache::default();
        cache_no_db.add_roots(&vec![lutris_no_db.clone()]);
        assert!(cache_no_db.has_root(&lutris_no_db));
        assert!(!cache_no_db.has_root(&lutris_with_db));

        cache_no_db.add_roots(&vec![lutris_with_db.clone()]);
        assert!(cache_no_db.has_root(&lutris_with_db));
        assert_eq!(2, cache_no_db.roots.len());

        // Lutris root WITH a database satisfies candidates with or without a database.
        let mut cache_with_db = Cache::default();
        cache_with_db.add_roots(&vec![lutris_with_db.clone()]);
        assert!(cache_with_db.has_root(&lutris_no_db));
        assert!(cache_with_db.has_root(&lutris_other_db));

        cache_with_db.add_roots(&vec![lutris_no_db, lutris_other_db]);
        assert_eq!(btree_set![lutris_with_db], cache_with_db.roots);
    }

    #[test]
    fn update_manifest_preserves_updated_when_unmodified() {
        let mut cache = Cache::default();
        let url = "https://example.com/manifest.yaml".to_string();
        let t1 = chrono::DateTime::parse_from_rfc3339("2025-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        let t2 = chrono::DateTime::parse_from_rfc3339("2025-01-02T00:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);

        cache.update_manifest(ManifestUpdate {
            url: url.clone(),
            etag: Some("etag-1".to_string()),
            timestamp: t1,
            modified: true,
        });
        assert_eq!(
            Manifest {
                etag: Some("etag-1".to_string()),
                checked: Some(t1),
                updated: Some(t1),
            },
            cache.manifests[&url],
        );

        cache.update_manifest(ManifestUpdate {
            url: url.clone(),
            etag: Some("etag-2".to_string()),
            timestamp: t2,
            modified: false,
        });
        assert_eq!(
            Manifest {
                etag: Some("etag-2".to_string()),
                checked: Some(t2),
                updated: Some(t1),
            },
            cache.manifests[&url],
        );

        let url2 = "https://example.com/other.yaml".to_string();
        cache.update_manifest(ManifestUpdate {
            url: url2.clone(),
            etag: None,
            timestamp: t1,
            modified: false,
        });
        assert_eq!(
            Manifest {
                etag: None,
                checked: Some(t1),
                updated: None,
            },
            cache.manifests[&url2],
        );
    }

    #[test]
    fn should_check_app_update_uses_24_hour_threshold() {
        assert!(Cache::default().should_check_app_update());

        let now = chrono::offset::Utc::now();

        let recent = Cache {
            release: Release {
                checked: now - chrono::TimeDelta::hours(23) - chrono::TimeDelta::minutes(59),
                latest: None,
            },
            ..Default::default()
        };
        assert!(!recent.should_check_app_update());

        let exact = Cache {
            release: Release {
                checked: now - chrono::TimeDelta::hours(24),
                latest: None,
            },
            ..Default::default()
        };
        assert!(exact.should_check_app_update());

        let stale = Cache {
            release: Release {
                checked: now - chrono::TimeDelta::hours(48),
                latest: None,
            },
            ..Default::default()
        };
        assert!(stale.should_check_app_update());
    }
}
