mod epic;
mod faugus;
mod generic;
pub mod heroic;
mod legendary;
mod lutris;

use std::collections::{BTreeSet, HashMap};

use crate::{
    prelude::StrictPath,
    resource::{
        config::Root,
        manifest::{Manifest, Os},
    },
    scan::TitleFinder,
};

#[derive(Clone, Default, Debug)]
pub struct Launchers {
    games: HashMap<Root, HashMap<String, BTreeSet<LauncherGame>>>,
    empty: BTreeSet<LauncherGame>,
}

#[derive(Debug, Clone, Eq, PartialEq, PartialOrd, Ord, Hash)]
pub struct LauncherGame {
    pub install_dir: Option<StrictPath>,
    pub prefix: Option<StrictPath>,
    pub platform: Option<Os>,
}

impl LauncherGame {
    pub fn is_empty(&self) -> bool {
        self.install_dir.is_none() && self.prefix.is_none() && self.platform.is_none()
    }

    pub fn replace_in_paths(&self, old: &StrictPath, new: &StrictPath) -> Self {
        Self {
            install_dir: self.install_dir.as_ref().map(|x| x.replace(old, new)),
            prefix: self.prefix.as_ref().map(|x| x.replace(old, new)),
            platform: self.platform,
        }
    }

    /// A launcher's prefix may hold the real prefix in `pfx`, so that comes first.
    /// But if `pfx` is a broken symlink or links back to the prefix (e.g., with umu),
    /// then only the prefix itself is a candidate.
    pub fn prefix_candidates(&self) -> Vec<StrictPath> {
        let Some(prefix) = &self.prefix else {
            return vec![];
        };
        let mut candidates = vec![];
        let pfx = prefix.joined("pfx");
        if !(pfx.is_symlink() && (!pfx.exists() || pfx.equivalent(prefix))) {
            candidates.push(pfx);
        }
        candidates.push(prefix.clone());
        candidates
    }
}

impl Launchers {
    pub fn get_game(&self, root: &Root, game: &str) -> impl Iterator<Item = &LauncherGame> {
        self.games
            .get(root)
            .and_then(|root| root.get(game))
            .unwrap_or(&self.empty)
            .iter()
    }

    pub fn all_games(&self) -> impl Iterator<Item = (&str, &LauncherGame)> {
        self.games.values().flat_map(|by_game| {
            by_game
                .iter()
                .flat_map(|(name, entries)| entries.iter().map(move |entry| (name.as_str(), entry)))
        })
    }

    pub fn scan(
        roots: &[Root],
        manifest: &Manifest,
        subjects: &[String],
        title_finder: &TitleFinder,
        legendary: Option<StrictPath>,
    ) -> Self {
        let mut instance = Self::default();

        for root in roots {
            if root.is_game_specific() {
                log::trace!("Skipping launcher info for game-specific root: {:?}", root);
                continue;
            }

            log::debug!("Scanning launcher info: {:?}", root);
            let mut found = match root {
                Root::Epic(root) if epic::is_v2(root) => epic::scan(root, title_finder),
                Root::Faugus(root) => faugus::scan(root, title_finder),
                Root::Heroic(root) => heroic::scan(root, title_finder, legendary.as_ref()),
                Root::Legendary(root) => legendary::scan(root, title_finder),
                Root::Lutris(root) => lutris::scan(root, title_finder),
                _ => generic::scan(root, manifest, subjects),
            };
            found.retain(|_k, v| {
                v.retain(|x| !x.is_empty());
                !v.is_empty()
            });
            log::debug!("launcher games found ({:?}): {:#?}", root, found);
            if !found.is_empty() {
                let root_games = instance.games.entry(root.clone()).or_default();
                for (game, entries) in found {
                    root_games.entry(game).or_default().extend(entries);
                }
            }
        }

        instance
    }

    #[cfg(test)]
    pub fn scan_dirs(roots: &[Root], manifest: &Manifest, subjects: &[String]) -> Self {
        Self::scan(roots, manifest, subjects, &TitleFinder::default(), None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game_with_prefix(prefix: StrictPath) -> LauncherGame {
        LauncherGame {
            install_dir: None,
            prefix: Some(prefix),
            platform: None,
        }
    }

    #[test]
    fn launcher_prefix_tries_pfx_first() {
        let tmp = tempfile::tempdir().unwrap();
        let prefix = StrictPath::from(tmp.path());

        assert_eq!(
            vec![prefix.joined("pfx"), prefix.clone()],
            game_with_prefix(prefix).prefix_candidates()
        );
    }

    #[cfg(unix)]
    #[test]
    fn launcher_prefix_skips_pfx_that_links_back() {
        let tmp = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(tmp.path(), tmp.path().join("pfx")).unwrap();
        let prefix = StrictPath::from(tmp.path());

        assert_eq!(vec![prefix.clone()], game_with_prefix(prefix).prefix_candidates());
    }

    #[cfg(unix)]
    #[test]
    fn launcher_prefix_keeps_pfx_symlink_to_different_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let prefix_dir = tmp.path().join("prefix");
        let external_pfx = tmp.path().join("external_pfx");
        std::fs::create_dir(&prefix_dir).unwrap();
        std::fs::create_dir(&external_pfx).unwrap();
        std::os::unix::fs::symlink(&external_pfx, prefix_dir.join("pfx")).unwrap();
        let prefix = StrictPath::from(prefix_dir.as_path());

        assert_eq!(
            vec![prefix.joined("pfx"), prefix.clone()],
            game_with_prefix(prefix).prefix_candidates()
        );
    }
}
