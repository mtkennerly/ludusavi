use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, hash_map::Entry},
    sync::{Arc, LazyLock, OnceLock},
};

use itertools::Itertools;
use regex::Regex;

use crate::{
    resource::{config::Config, manifest::Manifest},
    scan::ScanKind,
};

/// This covers any edition that is clearly separated by punctuation.
static RE_EDITION_PUNCTUATED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"[™®©:-] .+ edition$"#).unwrap());
/// This covers specific, known editions that are not separated by punctuation.
static RE_EDITION_KNOWN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#" (game of the year) edition$"#).unwrap());
/// This covers any single-word editions that are not separated by punctuation.
/// We can't assume more than one word because it may be part of the main title.
static RE_EDITION_SHORT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#" [^ ]+ edition$"#).unwrap());
static RE_YEAR_SUFFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r" \(\d+\)$").unwrap());
static RE_SYMBOLS_GAP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"[™®©:-]"#).unwrap());
static RE_SYMBOLS_NO_GAP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"['"‘’“”]"#).unwrap());
static RE_SPACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#" {2,}"#).unwrap());

pub fn normalize_title(title: &str) -> String {
    let normalized = title.to_lowercase();
    let normalized = RE_YEAR_SUFFIX.replace_all(&normalized, "");
    let normalized = RE_EDITION_PUNCTUATED.replace_all(&normalized, "");
    let normalized = RE_EDITION_KNOWN.replace_all(&normalized, "");
    let normalized = RE_EDITION_SHORT.replace_all(&normalized, "");
    let normalized = RE_SYMBOLS_GAP.replace_all(&normalized, " ");
    let normalized = RE_SYMBOLS_NO_GAP.replace_all(&normalized, "");
    let normalized = RE_SPACES.replace_all(&normalized, " ");
    normalized.trim().replace(" & ", " and ")
}

#[derive(Clone, Debug, Default)]
struct TitleGameInfo {
    backup: TitleGameOperationInfo,
    restore: TitleGameOperationInfo,
}

#[derive(Clone, Debug, Default)]
struct TitleGameOperationInfo {
    known: bool,
    enabled: bool,
    complete: bool,
}

#[derive(Clone, Debug, Default)]
pub struct TitleFinder {
    manifest: Arc<Manifest>,
    config: Option<Config>,
    restorables: BTreeSet<String>,
    games: OnceLock<HashMap<String, TitleGameInfo>>,
    steam_ids: OnceLock<HashMap<u32, String>>,
    gog_ids: OnceLock<HashMap<u64, String>>,
    lutris_ids: OnceLock<HashMap<String, String>>,
    normalized: OnceLock<HashMap<String, String>>,
    aliases: OnceLock<HashMap<String, String>>,
    subjects: Option<Vec<String>>,
    subject_keys: OnceLock<HashSet<String>>,
}

impl TitleFinder {
    pub fn new(config: &Config, manifest: &Manifest, restorables: BTreeSet<String>) -> Self {
        let games = Self::build_games(config, manifest, &restorables);
        Self {
            manifest: Arc::default(),
            config: None,
            restorables: BTreeSet::new(),
            games: OnceLock::from(games),
            steam_ids: OnceLock::from(manifest.map_steam_ids_to_names()),
            gog_ids: OnceLock::from(manifest.map_gog_ids_to_names()),
            lutris_ids: OnceLock::from(manifest.map_lutris_ids_to_names()),
            normalized: OnceLock::new(),
            aliases: OnceLock::from(manifest.aliases()),
            subjects: None,
            subject_keys: OnceLock::new(),
        }
    }

    pub fn lazy(config: &Config, manifest: Arc<Manifest>, restorables: BTreeSet<String>) -> Self {
        Self {
            manifest,
            config: Some(config.clone()),
            restorables,
            ..Default::default()
        }
    }

    /// Allow skipping normalized matches that cannot resolve to one of these primary titles.
    /// This avoids normalizing every known title when only a few games matter.
    /// Matches for the subjects themselves are unaffected.
    pub fn for_subjects(self, subjects: &[String]) -> Self {
        Self {
            subjects: Some(subjects.to_vec()),
            subject_keys: OnceLock::new(),
            ..self
        }
    }

    fn may_normalize_to_subject(&self, names: &[String]) -> bool {
        let Some(subjects) = &self.subjects else {
            return true;
        };
        if self.normalized.get().is_some() {
            return true;
        }
        let keys = self.subject_keys.get_or_init(|| {
            let mut keys: HashSet<String> = subjects.iter().map(|x| normalize_title(x)).collect();
            if let Some(aliases) = self.aliases.get() {
                for (name, target) in aliases {
                    if subjects.contains(target) {
                        keys.insert(normalize_title(name));
                    }
                }
            } else {
                for (name, game) in &self.manifest.0 {
                    if game.alias.is_some() && self.manifest.resolve_alias(name).is_some_and(|x| subjects.contains(&x))
                    {
                        keys.insert(normalize_title(name));
                    }
                }
            }
            keys
        });
        // An unrelated earlier name can take precedence over a subject, so this must consider all names together.
        names.iter().any(|name| keys.contains(&normalize_title(name)))
    }

    /// Whether any title matches, even if it is not one of the subjects.
    pub fn recognizes_normalized_name(&self, name: &str) -> bool {
        self.is_known(name) || self.normalized_titles().contains_key(&normalize_title(name))
    }

    fn build_games(
        config: &Config,
        manifest: &Manifest,
        restorables: &BTreeSet<String>,
    ) -> HashMap<String, TitleGameInfo> {
        let mut games: HashMap<String, TitleGameInfo> = HashMap::new();
        for name in manifest.0.keys() {
            let info = games.entry(name.clone()).or_default();
            info.backup = TitleGameOperationInfo {
                known: true,
                enabled: config.is_game_enabled_for_backup(name),
                complete: !config.any_saves_ignored(name, ScanKind::Backup),
            };
        }
        for name in restorables {
            let info = games.entry(name.clone()).or_default();
            info.restore = TitleGameOperationInfo {
                known: true,
                enabled: config.is_game_enabled_for_restore(name),
                complete: !config.any_saves_ignored(name, ScanKind::Restore),
            };
        }
        games
    }

    fn all_games(&self) -> &HashMap<String, TitleGameInfo> {
        // `None` is only for `Default`, whose manifest and restorables are empty.
        self.games.get_or_init(|| {
            let Some(config) = &self.config else {
                return HashMap::new();
            };
            Self::build_games(config, &self.manifest, &self.restorables)
        })
    }

    fn is_known(&self, name: &str) -> bool {
        match self.games.get() {
            Some(games) => games.contains_key(name),
            None => self.manifest.0.contains_key(name) || self.restorables.contains(name),
        }
    }

    fn resolve_alias(&self, game: &str) -> Option<String> {
        match self.aliases.get() {
            Some(aliases) => aliases.get(game).cloned(),
            None => self.manifest.resolve_alias(game),
        }
    }

    fn build_normalized<'a>(titles: impl Iterator<Item = &'a String>, capacity: usize) -> HashMap<String, String> {
        let mut normalized: HashMap<String, String> = HashMap::with_capacity(capacity);
        for title in titles {
            match normalized.entry(normalize_title(title)) {
                Entry::Vacant(entry) => {
                    entry.insert(title.clone());
                }
                Entry::Occupied(mut entry) => {
                    let key = entry.key();
                    if strsim::jaro_winkler(title, key) > strsim::jaro_winkler(entry.get(), key) {
                        entry.get_mut().clone_from(title);
                    }
                }
            }
        }
        normalized
    }

    fn normalized_titles(&self) -> &HashMap<String, String> {
        self.normalized.get_or_init(|| match self.games.get() {
            Some(games) => Self::build_normalized(games.keys(), games.len()),
            None => Self::build_normalized(
                self.manifest.0.keys().chain(self.restorables.iter()),
                self.manifest.0.len() + self.restorables.len(),
            ),
        })
    }

    fn eligible(&self, game: &str, backup: bool, restore: bool) -> bool {
        let resolved = self.resolve_alias(game);
        let target = resolved.as_deref().unwrap_or(game);
        let (can_backup, can_restore) = match self.games.get() {
            Some(games) => games
                .get(target)
                .map(|x| (x.backup.known, x.restore.known))
                .unwrap_or_default(),
            None => (self.manifest.0.contains_key(target), self.restorables.contains(target)),
        };

        if backup && restore {
            can_backup && can_restore
        } else if backup {
            can_backup
        } else if restore {
            can_restore
        } else {
            true
        }
    }

    pub fn find_one(&self, query: TitleQuery) -> Option<String> {
        self.find(query)
            .into_iter()
            .sorted_by(compare_ranked_titles)
            .map(|(name, _info)| name)
            .next()
    }

    pub fn find_one_by_name(&self, name: &str) -> Option<String> {
        self.find_one(TitleQuery {
            names: vec![name.to_string()],
            ..Default::default()
        })
    }

    pub fn find_one_by_name_for_backup(&self, name: &str) -> Option<String> {
        self.find_one(TitleQuery {
            names: vec![name.to_string()],
            backup: true,
            ..Default::default()
        })
    }

    pub fn find_one_by_normalized_name(&self, name: &str) -> Option<String> {
        self.find_one(TitleQuery {
            names: vec![name.to_string()],
            normalized: true,
            ..Default::default()
        })
    }

    pub fn evaluate_games(
        &self,
        default: impl FnOnce() -> BTreeSet<String>,
        requested: Vec<String>,
    ) -> Result<Vec<String>, Vec<String>> {
        self.evaluate_games_with(default, requested, false)
    }

    pub fn evaluate_backup_games(
        &self,
        default: impl FnOnce() -> BTreeSet<String>,
        requested: Vec<String>,
    ) -> Result<Vec<String>, Vec<String>> {
        self.evaluate_games_with(default, requested, true)
    }

    fn evaluate_games_with(
        &self,
        default: impl FnOnce() -> BTreeSet<String>,
        requested: Vec<String>,
        backup_only: bool,
    ) -> Result<Vec<String>, Vec<String>> {
        if requested.is_empty() {
            return Ok(default().into_iter().collect());
        }

        let mut valid = BTreeSet::new();
        let mut invalid = BTreeSet::new();

        for game in requested {
            let found = if backup_only {
                self.find_one_by_name_for_backup(&game)
            } else {
                self.find_one_by_name(&game)
            };
            match found {
                Some(found) => {
                    valid.insert(found);
                }
                None => {
                    invalid.insert(game);
                }
            }
        }

        if !invalid.is_empty() {
            return Err(invalid.into_iter().collect());
        }

        Ok(valid.into_iter().collect())
    }

    /// Look up games based on certain criteria.
    /// Returns a set of matching game names.
    ///
    /// Only returns one result when querying for exact titles or store IDs.
    /// Precedence: Steam ID -> GOG ID -> exact title -> normalized title.
    ///
    /// Otherwise, returns all results that match the query.
    pub fn find(&self, query: TitleQuery) -> BTreeMap<String, TitleMatch> {
        let TitleQuery {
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
        } = query;

        let mut output: BTreeMap<String, TitleMatch> = BTreeMap::new();
        let mut update = |title: String, info: TitleMatch| {
            output
                .entry(title)
                .and_modify(|entry| {
                    if entry.score.is_none() || entry.score.is_some_and(|old| info.score.is_some_and(|new| new > old)) {
                        entry.score = info.score;
                    }
                })
                .or_insert(info);
        };

        let singular = !names.is_empty() || steam_id.is_some() || gog_id.is_some() || lutris_id.is_some();

        'outer: {
            if singular {
                if let Some(steam_id) = steam_id
                    && let Some(found) = self
                        .steam_ids
                        .get_or_init(|| self.manifest.map_steam_ids_to_names())
                        .get(&steam_id)
                    && self.eligible(found, backup, restore)
                {
                    update(found.to_owned(), TitleMatch::perfect());
                    if !multiple {
                        break 'outer;
                    }
                }

                if let Some(gog_id) = gog_id
                    && let Some(found) = self
                        .gog_ids
                        .get_or_init(|| self.manifest.map_gog_ids_to_names())
                        .get(&gog_id)
                    && self.eligible(found, backup, restore)
                {
                    update(found.to_owned(), TitleMatch::perfect());
                    if !multiple {
                        break 'outer;
                    }
                }

                if let Some(lutris_id) = lutris_id
                    && let Some(found) = self
                        .lutris_ids
                        .get_or_init(|| self.manifest.map_lutris_ids_to_names())
                        .get(&lutris_id)
                    && self.eligible(found, backup, restore)
                {
                    update(found.to_owned(), TitleMatch::perfect());
                    if !multiple {
                        break 'outer;
                    }
                }

                for name in &names {
                    if self.is_known(name) && self.eligible(name, backup, restore) {
                        update(name.to_owned(), TitleMatch::perfect());
                        if !multiple {
                            break 'outer;
                        }
                    }
                }

                if normalized && !names.is_empty() && self.may_normalize_to_subject(&names) {
                    let normalized_titles = self.normalized_titles();
                    for name in &names {
                        let key = normalize_title(name);
                        if let Some(found) = normalized_titles.get(&key)
                            && self.eligible(found, backup, restore)
                        {
                            let score = strsim::jaro_winkler(found, &key);
                            update(found.to_owned(), TitleMatch { score: Some(score) });
                            if !multiple {
                                break 'outer;
                            }
                        }
                    }
                }

                if fuzzy {
                    let mut matches = BTreeMap::new();

                    for name in &names {
                        for known in self.all_games().keys() {
                            let score = if normalized {
                                strsim::jaro_winkler(&normalize_title(known), &normalize_title(name))
                            } else {
                                strsim::jaro_winkler(known, name)
                            };

                            if score < 0.75 {
                                continue;
                            }

                            if self.eligible(known, backup, restore) {
                                matches.insert(known.to_string(), score);
                            }
                        }
                    }

                    let sorted: Vec<_> = matches
                        .into_iter()
                        .map(|(name, score)| (name, TitleMatch { score: Some(score) }))
                        .sorted_by(compare_ranked_titles)
                        .collect();

                    if multiple {
                        for (name, info) in sorted {
                            update(name, info);
                        }
                    } else if let Some((name, info)) = sorted.first() {
                        update(name.clone(), info.clone());
                        break 'outer;
                    }
                }
            } else {
                for (game, info) in self.all_games() {
                    if (backup && !info.backup.known) || (restore && !info.restore.known) {
                        continue;
                    }

                    if disabled {
                        let skip = match (backup, restore) {
                            (true, true) => info.backup.enabled || info.restore.enabled,
                            (true, false) => info.backup.enabled,
                            (false, true) => info.restore.enabled,
                            (false, false) => info.backup.enabled && info.restore.enabled,
                        };
                        if skip {
                            continue;
                        }
                    }

                    if partial {
                        let skip = match (backup, restore) {
                            (true, true) => info.backup.complete || info.restore.complete,
                            (true, false) => info.backup.complete,
                            (false, true) => info.restore.complete,
                            (false, false) => info.backup.complete && info.restore.complete,
                        };
                        if skip {
                            continue;
                        }
                    }

                    output.insert(game.to_owned(), TitleMatch::default());
                }
            }
        }

        // Resolve aliases to primary name, keeping the highest score when both an alias
        // and its target (or multiple aliases for the same target) match.
        let mut resolved: BTreeMap<String, TitleMatch> = BTreeMap::new();
        for (name, info) in output {
            let target = self.resolve_alias(&name).unwrap_or(name);
            resolved
                .entry(target)
                .and_modify(|entry| {
                    if entry.score.is_none() || entry.score.is_some_and(|old| info.score.is_some_and(|new| new > old)) {
                        entry.score = info.score;
                    }
                })
                .or_insert(info);
        }

        resolved
    }
}

#[derive(Clone, Debug, Default)]
pub struct TitleQuery {
    /// Keep looking for all potential matches,
    /// instead of stopping at the first match.
    pub multiple: bool,
    /// Search for exact titles or aliases.
    /// This will cause only one result to be returned.
    pub names: Vec<String>,
    /// Search for a Steam ID.
    /// This will cause only one result to be returned.
    pub steam_id: Option<u32>,
    /// Search for a GOG ID.
    /// This will cause only one result to be returned.
    pub gog_id: Option<u64>,
    /// Search for a Lutris slug.
    /// This will cause only one result to be returned.
    pub lutris_id: Option<String>,
    /// Search by normalizing the `names`.
    pub normalized: bool,
    /// Search with fuzzy matching.
    pub fuzzy: bool,
    /// Only return games that are possible to back up.
    pub backup: bool,
    /// Only return games that are possible to restore.
    pub restore: bool,
    /// Only return games that are disabled for processing.
    pub disabled: bool,
    /// Only return games that have some saves deselected.
    pub partial: bool,
}

#[derive(Debug, Default, Clone, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
pub struct TitleMatch {
    /// How well the title matches the query.
    /// Range: 0.0 to 1.0 (higher is better).
    pub score: Option<f64>,
}

impl TitleMatch {
    pub fn perfect() -> Self {
        Self { score: Some(1.0) }
    }
}

pub fn compare_ranked_titles(x: &(String, TitleMatch), y: &(String, TitleMatch)) -> std::cmp::Ordering {
    compare_ranked_titles_ref(&(&x.0, &x.1), &(&y.0, &y.1))
}

pub fn compare_ranked_titles_ref(x: &(&String, &TitleMatch), y: &(&String, &TitleMatch)) -> std::cmp::Ordering {
    y.1.score
        .partial_cmp(&x.1.score)
        .unwrap_or(std::cmp::Ordering::Equal)
        .then_with(|| x.0.to_lowercase().cmp(&y.0.to_lowercase()))
        .then_with(|| x.0.cmp(y.0))
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use velcro::{btree_map, btree_set};

    use crate::resource::ResourceFile;

    use super::*;

    #[test]
    fn can_normalize_title() {
        // capitalization
        assert_eq!("foo bar", normalize_title("foo bar"));
        assert_eq!("foo bar", normalize_title("Foo Bar"));

        // punctuated editions
        assert_eq!("foo bar", normalize_title("Foo Bar: Any Arbitrary Edition"));
        assert_eq!("foo bar", normalize_title("Foo Bar - Any Arbitrary Edition"));
        assert_eq!("foo bar", normalize_title("Foo Bar™ Any Arbitrary Edition"));
        assert_eq!("foo bar", normalize_title("Foo Bar® - Any Arbitrary Edition"));

        // special cased editions
        assert_eq!("foo bar", normalize_title("Foo Bar Game of the Year Edition"));

        // short editions
        assert_eq!("foo bar", normalize_title("Foo Bar Special Edition"));

        // year suffixes
        assert_eq!("foo bar", normalize_title("Foo Bar (2000)"));

        // symbols
        assert_eq!("foo bar", normalize_title("Foo:Bar"));
        assert_eq!("foo bar", normalize_title("Foo: Bar"));
        assert_eq!("foo bar", normalize_title("Fo'o Bar"));
        assert_eq!("foo bar", normalize_title("Foo \"Bar\""));

        // spaces
        assert_eq!("foo bar", normalize_title("  Foo  Bar  "));

        // ampersand
        assert_eq!("foo and bar", normalize_title("Foo & Bar"));
        assert_eq!("foo and bar and baz", normalize_title("Foo & Bar & Baz"));
        assert_eq!("foo and bar", normalize_title("Foo  &  Bar"));
        assert_eq!("foo&bar", normalize_title("Foo&Bar"));
        assert_eq!("& foo", normalize_title("& Foo"));
        assert_eq!("& foo", normalize_title(" & Foo"));
        assert_eq!("foo &", normalize_title("Foo &"));
        assert_eq!("foo &", normalize_title("Foo & "));
    }

    #[test]
    fn can_find_one_title() {
        let manifest = Manifest::load_from_string(
            r#"
            by-name: {}
            by-name-alias:
                alias: by-name
            by-steam:
                steam:
                    id: 1
            by-gog:
                gog:
                    id: 2
            by-steam-extra:
                id:
                    steamExtra: [3]
            by-gog-extra:
                id:
                    gogExtra: [4]
            by-lutris:
                id:
                    lutris: slug
            "#,
        )
        .unwrap();

        let finder = TitleFinder::new(&Default::default(), &manifest, Default::default());

        assert_eq!(
            btree_map! { "by-name".to_string(): TitleMatch::perfect() },
            finder.find(TitleQuery {
                names: vec!["by-name".to_string()],
                ..Default::default()
            }),
        );
        assert_eq!(
            btree_map! {"by-name".to_string(): TitleMatch::perfect() },
            finder.find(TitleQuery {
                names: vec!["by-name-alias".to_string()],
                ..Default::default()
            }),
        );
        assert_eq!(
            btree_map! {"by-name".to_string(): TitleMatch { score: Some(0.9428571428571428) } },
            finder.find(TitleQuery {
                names: vec!["By Na".to_string()],
                normalized: true,
                fuzzy: true,
                ..Default::default()
            }),
        );
        assert_eq!(
            btree_map! {"by-steam".to_string(): TitleMatch::perfect() },
            finder.find(TitleQuery {
                steam_id: Some(1),
                ..Default::default()
            }),
        );
        assert_eq!(
            btree_map! {"by-gog".to_string(): TitleMatch::perfect() },
            finder.find(TitleQuery {
                gog_id: Some(2),
                ..Default::default()
            }),
        );
        assert_eq!(
            btree_map! {"by-steam-extra".to_string(): TitleMatch::perfect() },
            finder.find(TitleQuery {
                steam_id: Some(3),
                ..Default::default()
            }),
        );
        assert_eq!(
            btree_map! {"by-gog-extra".to_string(): TitleMatch::perfect() },
            finder.find(TitleQuery {
                gog_id: Some(4),
                ..Default::default()
            }),
        );
        assert_eq!(
            btree_map! {"by-lutris".to_string(): TitleMatch::perfect() },
            finder.find(TitleQuery {
                lutris_id: Some("slug".to_string()),
                ..Default::default()
            }),
        );
    }

    #[test]
    fn can_find_multiple_titles() {
        let config = Config::load_from_string(
            r#"
            manifest:
                url: foo
            roots: []
            backup:
                path: /backup
                ignoredGames:
                    - backup-disabled
                toggledPaths:
                    backup-partial:
                        /foo: false
            restore:
                path: /backup
                ignoredGames:
                    - restore-disabled
                toggledPaths:
                    restore-partial:
                        /foo: false
            "#,
        )
        .unwrap();

        let manifest = Manifest::load_from_string(
            r#"
            both: {}
            backup: {}
            backup-disabled: {}
            backup-partial: {}
            "#,
        )
        .unwrap();

        let restorables = btree_set![
            "both".to_string(),
            "restore".to_string(),
            "restore-disabled".to_string(),
            "restore-partial".to_string()
        ];

        let finder = TitleFinder::new(&config, &manifest, restorables);

        assert_eq!(
            btree_map! {
                "both".to_string(): TitleMatch::default(),
                "backup".to_string(): TitleMatch::default(),
                "backup-disabled".to_string(): TitleMatch::default(),
                "backup-partial".to_string(): TitleMatch::default(),
                "restore".to_string(): TitleMatch::default(),
                "restore-disabled".to_string(): TitleMatch::default(),
                "restore-partial".to_string(): TitleMatch::default(),
            },
            finder.find(TitleQuery::default()),
        );

        assert_eq!(
            btree_map! {
                "both".to_string(): TitleMatch::default(),
                "backup".to_string(): TitleMatch::default(),
                "backup-disabled".to_string(): TitleMatch::default(),
                "backup-partial".to_string(): TitleMatch::default(),
            },
            finder.find(TitleQuery {
                backup: true,
                ..Default::default()
            }),
        );
        assert_eq!(
            btree_map! {
                "both".to_string(): TitleMatch::default(),
                "restore".to_string(): TitleMatch::default(),
                "restore-disabled".to_string(): TitleMatch::default(),
                "restore-partial".to_string(): TitleMatch::default(),
            },
            finder.find(TitleQuery {
                restore: true,
                ..Default::default()
            }),
        );
        assert_eq!(
            btree_map! {"both".to_string(): TitleMatch::default() },
            finder.find(TitleQuery {
                backup: true,
                restore: true,
                ..Default::default()
            }),
        );

        assert_eq!(
            btree_map! {
                "backup".to_string(): TitleMatch::default(),
                "backup-disabled".to_string(): TitleMatch::default(),
                "backup-partial".to_string(): TitleMatch::default(),
                "restore".to_string(): TitleMatch::default(),
                "restore-disabled".to_string(): TitleMatch::default(),
                "restore-partial".to_string(): TitleMatch::default(),
            },
            finder.find(TitleQuery {
                disabled: true,
                ..Default::default()
            }),
        );
        assert_eq!(
            btree_map! {"backup-disabled".to_string(): TitleMatch::default() },
            finder.find(TitleQuery {
                backup: true,
                disabled: true,
                ..Default::default()
            }),
        );

        assert_eq!(
            btree_map! {
                "backup".to_string(): TitleMatch::default(),
                "backup-disabled".to_string(): TitleMatch::default(),
                "backup-partial".to_string(): TitleMatch::default(),
                "restore".to_string(): TitleMatch::default(),
                "restore-disabled".to_string(): TitleMatch::default(),
                "restore-partial".to_string(): TitleMatch::default(),
            },
            finder.find(TitleQuery {
                partial: true,
                ..Default::default()
            }),
        );
        assert_eq!(
            btree_map! {"restore-partial".to_string(): TitleMatch::default() },
            finder.find(TitleQuery {
                restore: true,
                partial: true,
                ..Default::default()
            }),
        );

        assert_eq!(
            btree_map! {
                "backup".to_string(): TitleMatch { score: Some(0.8888888888888888) },
                "backup-disabled".to_string(): TitleMatch { score: Some(0.7555555555555555) },
                "backup-partial".to_string(): TitleMatch { score: Some(0.7619047619047619) },
            },
            finder.find(TitleQuery {
                names: vec!["acku".to_string()],
                multiple: true,
                normalized: true,
                fuzzy: true,
                ..Default::default()
            }),
        );
    }

    #[test]
    fn canonical_tie_break_prefers_closer_normalized_title() {
        let manifest = Manifest::load_from_string(
            r#"
            "Foo Bar": {}
            "Foo Bar: Definitive Edition": {}
            "#,
        )
        .unwrap();
        let finder = TitleFinder::new(&Default::default(), &manifest, Default::default());

        let expected_score = strsim::jaro_winkler("Foo Bar", "foo bar");
        assert!(expected_score > strsim::jaro_winkler("Foo Bar: Definitive Edition", "foo bar"));
        assert_eq!(
            Some("Foo Bar".to_string()),
            finder.find_one_by_normalized_name("Foo Bar (2020)")
        );
        assert_eq!(
            btree_map! {
                "Foo Bar".to_string(): TitleMatch { score: Some(expected_score) },
            },
            finder.find(TitleQuery {
                names: vec!["Foo Bar (2020)".to_string()],
                normalized: true,
                ..Default::default()
            })
        );

        let manifest_with_exact_lower = Manifest::load_from_string(
            r#"
            "foo bar": {}
            "Foo Bar": {}
            "#,
        )
        .unwrap();
        let finder_exact = TitleFinder::new(&Default::default(), &manifest_with_exact_lower, Default::default());
        assert_eq!(
            btree_map! {
                "foo bar".to_string(): TitleMatch::perfect(),
            },
            finder_exact.find(TitleQuery {
                names: vec!["FOO BAR (2024)".to_string()],
                normalized: true,
                ..Default::default()
            })
        );
    }

    #[test]
    fn normalized_collision_can_favor_a_longer_title() {
        let manifest = Manifest::load_from_string("FOO BAR: {}\nfoo bar (2020): {}\n").unwrap();
        let finder = TitleFinder::new(&Default::default(), &manifest, Default::default());

        let score = strsim::jaro_winkler("foo bar (2020)", "foo bar");
        assert!(score > strsim::jaro_winkler("FOO BAR", "foo bar"));
        assert_eq!(
            btree_map! { "foo bar (2020)".to_string(): TitleMatch { score: Some(score) } },
            finder.find(TitleQuery {
                names: vec!["FOO BAR (2021)".to_string()],
                normalized: true,
                ..Default::default()
            })
        );
    }

    #[test]
    fn normalized_index_is_built_lazily() {
        let manifest = Manifest::load_from_string(
            r#"
            "Foo Bar":
                steam:
                    id: 100
            "#,
        )
        .unwrap();
        let finder = TitleFinder::new(&Default::default(), &manifest, Default::default());
        assert!(finder.normalized.get().is_none());

        assert_eq!(Some("Foo Bar".to_string()), finder.find_one_by_name("Foo Bar"));
        assert!(finder.normalized.get().is_none());

        assert_eq!(
            Some("Foo Bar".to_string()),
            finder.find_one_by_normalized_name("Foo Bar")
        );
        assert!(finder.normalized.get().is_none());

        assert_eq!(
            btree_map! { "Foo Bar".to_string(): TitleMatch::perfect() },
            finder.find(TitleQuery {
                steam_id: Some(100),
                normalized: true,
                multiple: true,
                ..Default::default()
            })
        );
        assert!(finder.normalized.get().is_none());

        assert_eq!(
            Some("Foo Bar".to_string()),
            finder.find_one_by_normalized_name("Foo Bar (2020)")
        );
        assert!(finder.normalized.get().is_some());
    }

    #[test]
    fn evaluate_games_handles_defaults_aliases_and_unrecognized() {
        let manifest = Manifest::load_from_string(
            r#"
            Game A: {}
            Game B: {}
            Alias A:
              alias: Game A
            "#,
        )
        .unwrap();
        let finder = TitleFinder::new(&Config::default(), &manifest, BTreeSet::new());
        let defaults = BTreeSet::from(["Game B".to_string(), "Game A".to_string()]);
        let unused = || -> BTreeSet<String> { panic!("named requests should not build the default set") };

        // Empty request falls back to sorted defaults.
        assert_eq!(
            Ok(vec!["Game A".to_string(), "Game B".to_string()]),
            finder.evaluate_games(|| defaults, vec![]),
        );

        // Aliases resolve to primary titles, deduplicate, and sort.
        assert_eq!(
            Ok(vec!["Game A".to_string(), "Game B".to_string()]),
            finder.evaluate_games(
                unused,
                vec!["Game B".to_string(), "Alias A".to_string(), "Game A".to_string()],
            ),
        );
        assert_eq!(
            Ok(vec!["Game A".to_string()]),
            finder.evaluate_games(unused, vec!["Alias A".to_string()]),
        );

        // Unrecognized games return a sorted, deduplicated error list.
        assert_eq!(
            Err(vec!["Unknown A".to_string(), "Unknown Z".to_string()]),
            finder.evaluate_games(
                unused,
                vec![
                    "Game A".to_string(),
                    "Unknown Z".to_string(),
                    "Unknown A".to_string(),
                    "Unknown Z".to_string(),
                ],
            ),
        );

        // Restore-only titles are accepted by evaluate_games, but rejected by evaluate_backup_games.
        let finder_with_restore_only =
            TitleFinder::new(&Config::default(), &manifest, BTreeSet::from(["Old Name".to_string()]));
        assert_eq!(
            Ok(vec!["Old Name".to_string()]),
            finder_with_restore_only.evaluate_games(unused, vec!["Old Name".to_string()]),
        );
        assert_eq!(
            Err(vec!["Old Name".to_string()]),
            finder_with_restore_only.evaluate_backup_games(unused, vec!["Old Name".to_string()]),
        );
        assert_eq!(
            Ok(vec!["Game A".to_string()]),
            finder_with_restore_only.evaluate_backup_games(unused, vec!["Alias A".to_string()]),
        );
    }

    #[test]
    fn find_precedence_and_multiple_mode_with_score_updates() {
        let manifest = Manifest::load_from_string(
            r#"
            alpha-one:
                steam:
                    id: 100
            bravo-two:
                gog:
                    id: 200
            charlie-six:
                id:
                    lutris: lutris-slug
            delta-four: {}
            "Echo Nine": {}
            foxtrot-ten: {}
            "#,
        )
        .unwrap();
        let finder = TitleFinder::new(&Default::default(), &manifest, Default::default());

        // Steam ID beats GOG ID, Lutris ID, exact, normalized, and fuzzy.
        assert_eq!(
            btree_map! { "alpha-one".to_string(): TitleMatch::perfect() },
            finder.find(TitleQuery {
                steam_id: Some(100),
                gog_id: Some(200),
                lutris_id: Some("lutris-slug".to_string()),
                names: vec![
                    "delta-four".to_string(),
                    "echo nine: special edition".to_string(),
                    "foxtrot-te".to_string(),
                ],
                normalized: true,
                fuzzy: true,
                ..Default::default()
            })
        );

        // GOG ID beats Lutris ID, exact, normalized, and fuzzy.
        assert_eq!(
            btree_map! { "bravo-two".to_string(): TitleMatch::perfect() },
            finder.find(TitleQuery {
                gog_id: Some(200),
                lutris_id: Some("lutris-slug".to_string()),
                names: vec![
                    "delta-four".to_string(),
                    "echo nine: special edition".to_string(),
                    "foxtrot-te".to_string(),
                ],
                normalized: true,
                fuzzy: true,
                ..Default::default()
            })
        );

        // Lutris ID beats exact, normalized, and fuzzy.
        assert_eq!(
            btree_map! { "charlie-six".to_string(): TitleMatch::perfect() },
            finder.find(TitleQuery {
                lutris_id: Some("lutris-slug".to_string()),
                names: vec![
                    "delta-four".to_string(),
                    "echo nine: special edition".to_string(),
                    "foxtrot-te".to_string(),
                ],
                normalized: true,
                fuzzy: true,
                ..Default::default()
            })
        );

        // Exact title beats normalized and fuzzy.
        assert_eq!(
            btree_map! { "delta-four".to_string(): TitleMatch::perfect() },
            finder.find(TitleQuery {
                names: vec![
                    "delta-four".to_string(),
                    "echo nine: special edition".to_string(),
                    "foxtrot-te".to_string(),
                ],
                normalized: true,
                fuzzy: true,
                ..Default::default()
            })
        );

        // Normalized beats fuzzy when multiple=false.
        let norm_score = strsim::jaro_winkler("Echo Nine", "echo nine");
        assert!(norm_score < 1.0);
        assert_eq!(
            btree_map! { "Echo Nine".to_string(): TitleMatch { score: Some(norm_score) } },
            finder.find(TitleQuery {
                names: vec!["echo nine: special edition".to_string(), "foxtrot-te".to_string(),],
                normalized: true,
                fuzzy: true,
                ..Default::default()
            })
        );

        // Fuzzy is reached when no higher-precedence match succeeds.
        let fuzzy_score = strsim::jaro_winkler("foxtrot-ten", "foxtrot-te");
        assert_eq!(
            btree_map! { "foxtrot-ten".to_string(): TitleMatch { score: Some(fuzzy_score) } },
            finder.find(TitleQuery {
                names: vec!["foxtrot-te".to_string()],
                normalized: true,
                fuzzy: true,
                ..Default::default()
            })
        );

        // With multiple=true, all stages accumulate and higher scores upgrade earlier ones
        // (normalized matched "Echo Nine" with < 1.0, then normalized fuzzy upgrades it to 1.0).
        assert_eq!(
            btree_map! {
                "alpha-one".to_string(): TitleMatch::perfect(),
                "bravo-two".to_string(): TitleMatch::perfect(),
                "charlie-six".to_string(): TitleMatch::perfect(),
                "delta-four".to_string(): TitleMatch::perfect(),
                "Echo Nine".to_string(): TitleMatch::perfect(),
                "foxtrot-ten".to_string(): TitleMatch { score: Some(fuzzy_score) },
            },
            finder.find(TitleQuery {
                multiple: true,
                steam_id: Some(100),
                gog_id: Some(200),
                lutris_id: Some("lutris-slug".to_string()),
                names: vec![
                    "delta-four".to_string(),
                    "echo nine: special edition".to_string(),
                    "foxtrot-te".to_string(),
                ],
                normalized: true,
                fuzzy: true,
                ..Default::default()
            })
        );

        // A later lower score does not downgrade an existing higher score.
        assert_eq!(
            btree_map! { "Echo Nine".to_string(): TitleMatch::perfect() },
            finder.find(TitleQuery {
                multiple: true,
                names: vec!["Echo Nine".to_string()],
                normalized: true,
                fuzzy: false,
                ..Default::default()
            })
        );
    }

    #[test]
    fn eligible_checks_backup_and_restore_combinations() {
        let manifest = Manifest::load_from_string(
            r#"
            both:
                gog:
                    id: 20
            backup-only:
                steam:
                    id: 10
            "#,
        )
        .unwrap();
        let restorables = btree_set!["both".to_string(), "restore-only".to_string()];
        let finder = TitleFinder::new(&Default::default(), &manifest, restorables);

        let cases = [
            // (game, backup, restore, expected)
            ("both", false, false, true),
            ("both", true, false, true),
            ("both", false, true, true),
            ("both", true, true, true),
            ("backup-only", false, false, true),
            ("backup-only", true, false, true),
            ("backup-only", false, true, false),
            ("backup-only", true, true, false),
            ("restore-only", false, false, true),
            ("restore-only", true, false, false),
            ("restore-only", false, true, true),
            ("restore-only", true, true, false),
            ("unknown", false, false, true),
            ("unknown", true, false, false),
            ("unknown", false, true, false),
            ("unknown", true, true, false),
        ];
        for (game, backup, restore, expected) in cases {
            assert_eq!(
                expected,
                finder.eligible(game, backup, restore),
                "eligible({game:?}, backup={backup}, restore={restore})"
            );
        }

        // Ineligible Steam ID match falls through to eligible GOG ID match.
        assert_eq!(
            btree_map! { "both".to_string(): TitleMatch::perfect() },
            finder.find(TitleQuery {
                steam_id: Some(10),
                gog_id: Some(20),
                restore: true,
                ..Default::default()
            })
        );
    }

    #[test]
    fn fuzzy_matching_respects_normalized_flag_and_cutoff() {
        let manifest = Manifest::load_from_string(
            r#"
            "ZYXWV: Special Edition": {}
            abcde: {}
            abcdef: {}
            "#,
        )
        .unwrap();
        let finder = TitleFinder::new(&Default::default(), &manifest, Default::default());

        // Without normalization, case/edition mismatch scores 0.0 (< 0.75).
        assert_eq!(
            btree_map! {},
            finder.find(TitleQuery {
                names: vec!["zyxw".to_string()],
                normalized: false,
                fuzzy: true,
                ..Default::default()
            })
        );

        // With normalization enabled, normalized fuzzy score passes the 0.75 cutoff.
        let norm_fuzzy_score = strsim::jaro_winkler("zyxwv", "zyxw");
        assert!(norm_fuzzy_score >= 0.75);
        assert_eq!(
            btree_map! {
                "ZYXWV: Special Edition".to_string(): TitleMatch { score: Some(norm_fuzzy_score) },
            },
            finder.find(TitleQuery {
                names: vec!["zyxw".to_string()],
                normalized: true,
                fuzzy: true,
                ..Default::default()
            })
        );

        // Below 0.75 cutoff: jaro_winkler("abcde", "xxcde") == 0.7333...
        let below_cutoff = strsim::jaro_winkler("abcde", "xxcde");
        assert!(below_cutoff < 0.75);
        assert_eq!(
            btree_map! {},
            finder.find(TitleQuery {
                names: vec!["xxcde".to_string()],
                normalized: false,
                fuzzy: true,
                ..Default::default()
            })
        );

        // Above 0.75 cutoff: jaro_winkler("abcdef", "xxcdef") == 0.7777...
        let above_cutoff = strsim::jaro_winkler("abcdef", "xxcdef");
        assert!(above_cutoff >= 0.75);
        assert_eq!(
            btree_map! {
                "abcdef".to_string(): TitleMatch { score: Some(above_cutoff) },
            },
            finder.find(TitleQuery {
                names: vec!["xxcdef".to_string()],
                normalized: false,
                fuzzy: true,
                ..Default::default()
            })
        );
    }

    #[test]
    fn compare_ranked_titles_orders_by_score_then_title() {
        use std::cmp::Ordering;

        let alpha = "alpha".to_string();
        let cap_alpha = "Alpha".to_string();
        let beta = "Beta".to_string();

        let high = TitleMatch { score: Some(0.9) };
        let low = TitleMatch { score: Some(0.5) };
        let none = TitleMatch { score: None };

        // Descending score order.
        assert_eq!(
            Ordering::Less,
            compare_ranked_titles_ref(&(&beta, &high), &(&alpha, &low))
        );
        assert_eq!(
            Ordering::Greater,
            compare_ranked_titles_ref(&(&alpha, &low), &(&beta, &high))
        );

        // Some precedes None.
        assert_eq!(
            Ordering::Less,
            compare_ranked_titles_ref(&(&beta, &low), &(&alpha, &none))
        );
        assert_eq!(
            Ordering::Greater,
            compare_ranked_titles_ref(&(&alpha, &none), &(&beta, &low))
        );

        // Equal scores tie-break case-insensitively, then case-sensitively.
        assert_eq!(
            Ordering::Less,
            compare_ranked_titles_ref(&(&alpha, &high), &(&beta, &high))
        );
        assert_eq!(
            Ordering::Less,
            compare_ranked_titles_ref(&(&cap_alpha, &high), &(&alpha, &high))
        );
        assert_eq!(
            Ordering::Greater,
            compare_ranked_titles_ref(&(&alpha, &none), &(&cap_alpha, &none))
        );
        assert_eq!(
            Ordering::Equal,
            compare_ranked_titles_ref(&(&alpha, &high), &(&alpha, &high))
        );

        let mut ranked = vec![
            (alpha.clone(), none.clone()),
            (beta.clone(), high.clone()),
            (alpha.clone(), high.clone()),
            (cap_alpha.clone(), high.clone()),
            (cap_alpha.clone(), none.clone()),
            (alpha.clone(), low.clone()),
        ];
        ranked.sort_by(compare_ranked_titles);
        assert_eq!(
            vec![
                (cap_alpha.clone(), high.clone()),
                (alpha.clone(), high.clone()),
                (beta, high),
                (alpha.clone(), low),
                (cap_alpha, none.clone()),
                (alpha, none),
            ],
            ranked
        );
    }

    #[test]
    fn alias_resolution_keeps_highest_score_between_primary_and_alias() {
        let manifest = Manifest::load_from_string(
            r#"
            Star:
              files:
                <base>/a: {}
            Star Alias:
              alias: Star
            Starbound:
              files:
                <base>/b: {}
            "#,
        )
        .unwrap();
        let finder = TitleFinder::new(&Config::default(), &manifest, Default::default());

        let matches = finder.find(TitleQuery {
            multiple: true,
            fuzzy: true,
            names: vec!["Star".to_string()],
            ..Default::default()
        });

        // "Star" exact/perfect match (1.0) must not be overwritten by the lower-scoring "Star Alias".
        assert_eq!(Some(&TitleMatch::perfect()), matches.get("Star"));
        let mut ranked: Vec<_> = matches.into_iter().collect();
        ranked.sort_by(compare_ranked_titles);
        assert_eq!(
            vec!["Star".to_string(), "Starbound".to_string()],
            ranked.into_iter().map(|(name, _)| name).collect::<Vec<_>>(),
        );
    }

    #[test]
    fn find_by_alias_with_restore_filter_matches_restorable_target() {
        let manifest = Manifest::load_from_string(
            r#"
            Game A:
              files:
                <base>/a: {}
            Old Name:
              alias: Game A
            "#,
        )
        .unwrap();
        let finder = TitleFinder::new(&Config::default(), &manifest, BTreeSet::from(["Game A".to_string()]));

        // Exact alias query with restore: true resolves to restorable target.
        assert_eq!(
            Some("Game A".to_string()),
            finder.find_one(TitleQuery {
                names: vec!["Old Name".to_string()],
                restore: true,
                ..Default::default()
            }),
        );

        // Normalized alias query with restore: true resolves to restorable target.
        assert_eq!(
            Some("Game A".to_string()),
            finder.find_one(TitleQuery {
                names: vec!["old name".to_string()],
                normalized: true,
                restore: true,
                ..Default::default()
            }),
        );

        // Fuzzy alias query with restore: true resolves to restorable target.
        assert_eq!(
            Some("Game A".to_string()),
            finder.find_one(TitleQuery {
                names: vec!["Old Nam".to_string()],
                fuzzy: true,
                restore: true,
                ..Default::default()
            }),
        );

        // Lazy finder matches eager behavior for alias restore filtering without building unused indexes.
        let lazy = TitleFinder::lazy(
            &Config::default(),
            Arc::new(manifest),
            BTreeSet::from(["Game A".to_string()]),
        );
        assert_eq!(
            Some("Game A".to_string()),
            lazy.find_one(TitleQuery {
                names: vec!["Old Name".to_string()],
                restore: true,
                ..Default::default()
            }),
        );
        assert!(lazy.games.get().is_none());
        assert!(lazy.steam_ids.get().is_none());
        assert!(lazy.gog_ids.get().is_none());
        assert!(lazy.lutris_ids.get().is_none());
        assert!(lazy.normalized.get().is_none());
        assert!(lazy.aliases.get().is_none());
    }

    #[test]
    fn lazy_matches_eager_and_skips_unused_indexes() {
        let manifest = Arc::new(
            Manifest::load_from_string(
                r#"
                Alpha Game:
                  files:
                    <base>/a: {}
                  steam:
                    id: 101
                  gog:
                    id: 202
                  id:
                    lutris: alpha-slug
                Beta:
                  files:
                    <base>/b: {}
                Alpha Alias:
                  alias: Alpha Game
                "#,
            )
            .unwrap(),
        );
        let config = Config::default();
        let restorables = BTreeSet::from(["Alpha Game".to_string(), "Backup Only".to_string()]);

        let eager = TitleFinder::new(&config, &manifest, restorables.clone());
        let lazy_exact = TitleFinder::lazy(&config, Arc::clone(&manifest), restorables.clone());
        assert_eq!(
            eager.find_one_by_name("Alpha Game"),
            lazy_exact.find_one_by_name("Alpha Game")
        );
        assert!(lazy_exact.games.get().is_none());
        assert!(lazy_exact.steam_ids.get().is_none());
        assert!(lazy_exact.gog_ids.get().is_none());
        assert!(lazy_exact.lutris_ids.get().is_none());
        assert!(lazy_exact.normalized.get().is_none());
        assert!(lazy_exact.aliases.get().is_none());

        let queries = vec![
            TitleQuery {
                names: vec!["Alpha Game".to_string()],
                ..Default::default()
            },
            TitleQuery {
                names: vec!["Alpha Alias".to_string()],
                restore: true,
                ..Default::default()
            },
            TitleQuery {
                names: vec!["alpha game".to_string()],
                normalized: true,
                ..Default::default()
            },
            TitleQuery {
                names: vec!["alpha g".to_string()],
                fuzzy: true,
                ..Default::default()
            },
            TitleQuery {
                steam_id: Some(101),
                ..Default::default()
            },
            TitleQuery {
                gog_id: Some(202),
                ..Default::default()
            },
            TitleQuery {
                lutris_id: Some("alpha-slug".to_string()),
                ..Default::default()
            },
            TitleQuery {
                names: vec!["Backup Only".to_string()],
                restore: true,
                ..Default::default()
            },
            TitleQuery {
                names: vec!["Backup Only".to_string()],
                backup: true,
                ..Default::default()
            },
            TitleQuery {
                multiple: true,
                restore: true,
                ..Default::default()
            },
        ];

        let shared_lazy = TitleFinder::lazy(&config, Arc::clone(&manifest), restorables.clone());
        for query in queries {
            let fresh_lazy = TitleFinder::lazy(&config, Arc::clone(&manifest), restorables.clone());
            assert_eq!(eager.find(query.clone()), fresh_lazy.find(query.clone()));
            assert_eq!(eager.find(query.clone()), shared_lazy.find(query));
        }
    }

    #[test]
    fn subject_finder_keeps_every_match_for_the_subject() {
        let manifest = Manifest::load_from_string(
            r#"
            "Foo Bar": {}
            "Foo Bar: Definitive Edition": {}
            "FOO BAR": {}
            Star: {}
            "Star Alias":
              alias: Star
            "Chain A":
              alias: "Chain B"
            "Chain B":
              alias: Star
            "Cycle A":
              alias: "Cycle B"
            "Cycle B":
              alias: "Cycle A"
            Other: {}
            "#,
        )
        .unwrap();
        let restorables = btree_set!["Restore Only".to_string(), "foo bar (2020)".to_string()];
        let config = Config::default();
        let manifest = Arc::new(manifest);
        let lazy = || TitleFinder::lazy(&config, manifest.clone(), restorables.clone());
        let eager = || TitleFinder::new(&config, &manifest, restorables.clone());
        let full = lazy();

        let raw: Vec<String> = [
            "foo bar",
            "Foo Bar (1999)",
            "FOO BAR: Game of the Year Edition",
            "star (2020)",
            "STAR ALIAS",
            "chain a",
            "chain b",
            "cycle a",
            "restore only",
            "other",
            "Unknown",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let queries: Vec<Vec<String>> = raw
            .iter()
            .map(|x| vec![x.clone()])
            .chain(
                raw.iter()
                    .cartesian_product(&raw)
                    .map(|(a, b)| vec![a.clone(), b.clone()]),
            )
            .collect();

        for subject in manifest.primary_titles().into_iter().chain(restorables.clone()) {
            for names in &queries {
                let query = TitleQuery {
                    names: names.clone(),
                    normalized: true,
                    ..Default::default()
                };
                let expected = full.find_one(query.clone()).filter(|x| *x == subject);
                let actual_lazy = lazy()
                    .for_subjects(std::slice::from_ref(&subject))
                    .find_one(query.clone())
                    .filter(|x| *x == subject);
                let actual_eager = eager()
                    .for_subjects(std::slice::from_ref(&subject))
                    .find_one(query)
                    .filter(|x| *x == subject);
                assert_eq!(expected, actual_lazy, "lazy subject: {subject}, names: {names:?}");
                assert_eq!(expected, actual_eager, "eager subject: {subject}, names: {names:?}");
            }
        }
    }

    #[test]
    fn subject_finder_only_normalizes_all_titles_for_relevant_names() {
        let manifest = Manifest::load_from_string(
            r#"
            Star: {}
            "Star Alias":
              alias: Star
            Other: {}
            "#,
        )
        .unwrap();
        let finder = TitleFinder::lazy(&Config::default(), Arc::new(manifest), Default::default())
            .for_subjects(&["Star".to_string()]);

        assert_eq!(None, finder.find_one_by_normalized_name("other (2020)"));
        assert_eq!(None, finder.find_one_by_normalized_name("Unknown"));
        assert!(finder.normalized.get().is_none());

        assert_eq!(
            Some("Star".to_string()),
            finder.find_one_by_normalized_name("star alias (2020)")
        );
        assert!(finder.normalized.get().is_some());
    }
}
