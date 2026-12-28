use std::collections::{BTreeMap, HashMap};

use iced::{Alignment, padding};
use itertools::Itertools;

use crate::{
    gui::{
        badge::Badge,
        button,
        common::{Message, TreeNodeKey},
        icon::Icon,
        style,
        widget::{Button, Column, Container, IcedParentExt, Row, checkbox, text},
    },
    lang::TRANSLATOR,
    path::StrictPath,
    resource::{
        config::{self, Config},
        manifest::Os,
    },
    scan::{
        BackupError, BackupInfo, DuplicateDetector, Duplication, ScanChange, ScanInfo, ScanKind, ScannedFile,
        ScannedRegistryValues, registry::RegistryItem,
    },
};

fn check_ignored(game: &str, path: &FileTreeNodePath, config: &Config, scan_kind: ScanKind) -> bool {
    let (paths, registries) = match scan_kind {
        ScanKind::Backup => (&config.backup.toggled_paths, &config.backup.toggled_registry),
        ScanKind::Restore => (&config.restore.toggled_paths, &config.restore.toggled_registry),
    };

    match path {
        FileTreeNodePath::File(path) => paths.is_ignored(game, path),
        FileTreeNodePath::RegistryKey(path) => registries.is_ignored(game, path, None),
        FileTreeNodePath::RegistryValue(path, name) => registries.is_ignored(game, path, Some(name)),
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
enum FileTreeNodeType {
    #[default]
    File,
    RegistryKey,
    RegistryValue(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum FileTreeNodePath {
    File(StrictPath),
    RegistryKey(RegistryItem),
    RegistryValue(RegistryItem, String),
}

#[derive(Clone, Debug)]
struct FileTreeNode {
    keys: Vec<TreeNodeKey>,
    path: FileTreeNodePath,
    nodes: BTreeMap<TreeNodeKey, FileTreeNode>,
    error: Option<String>,
    ignored: bool,
    duplicated: Duplication,
    change: ScanChange,
    scanned_file: Option<(StrictPath, ScannedFile)>,
    node_type: FileTreeNodeType,
}

impl FileTreeNode {
    pub fn new(
        game: &str,
        keys: Vec<TreeNodeKey>,
        path: FileTreeNodePath,
        node_type: FileTreeNodeType,
        config: &Config,
        scan_kind: ScanKind,
    ) -> Self {
        let ignored = check_ignored(game, &path, config, scan_kind);
        Self {
            keys,
            path,
            nodes: Default::default(),
            error: None,
            ignored,
            duplicated: Default::default(),
            change: Default::default(),
            scanned_file: None,
            node_type,
        }
    }

    pub fn anything_showable(&self) -> bool {
        if self.nodes.is_empty() {
            return true;
        }
        for node in self.nodes.values() {
            if node.anything_showable() {
                return true;
            }
        }
        false
    }

    pub fn view(
        &self,
        level: u32,
        label: String,
        game_name: &str,
        _config: &Config,
        scan_kind: ScanKind,
        expansion: &Expansion,
    ) -> Container {
        let expanded = expansion.expanded(&self.keys);

        let make_enabler = || {
            if matches!(&self.path, FileTreeNodePath::File(path) if !path.can_toggle()) {
                return None;
            }
            let game_name = game_name.to_string();
            let path = self.path.clone();
            Some(
                Container::new(
                    checkbox(
                        "",
                        !self.ignored,
                        Message::config(move |_| match &path {
                            FileTreeNodePath::File(path) => config::Event::ToggleSpecificGamePathIgnored {
                                name: game_name.clone(),
                                path: path.clone(),
                                scan_kind,
                            },
                            FileTreeNodePath::RegistryKey(path) => config::Event::ToggleSpecificGameRegistryIgnored {
                                name: game_name.clone(),
                                path: path.clone(),
                                value: None,
                                scan_kind,
                            },
                            FileTreeNodePath::RegistryValue(path, name) => {
                                config::Event::ToggleSpecificGameRegistryIgnored {
                                    name: game_name.clone(),
                                    path: path.clone(),
                                    value: Some(name.clone()),
                                    scan_kind,
                                }
                            }
                        }),
                    )
                    .spacing(5)
                    .class(style::Checkbox),
                )
                .align_x(iced::alignment::Horizontal::Center)
                .align_y(iced::alignment::Vertical::Center),
            )
        };

        if self.nodes.is_empty() {
            return Container::new(
                Row::new()
                    .align_y(Alignment::Center)
                    .padding(padding::left(35 * level).right(10))
                    .spacing(10)
                    .push(match self.node_type {
                        FileTreeNodeType::File | FileTreeNodeType::RegistryValue(_) => {
                            Container::new(Icon::SubdirectoryArrowRight.text().height(25).width(25).size(25))
                        }
                        FileTreeNodeType::RegistryKey => Container::new(
                            Button::new(Icon::KeyboardArrowDown.text_small())
                                .class(style::Button::Primary)
                                .padding(5)
                                .height(25)
                                .width(25),
                        ),
                    })
                    .push(make_enabler())
                    .push(text(label))
                    .push({
                        match self.change {
                            ScanChange::Same | ScanChange::Unknown => None,
                            ScanChange::New => Some(Badge::new_entry().view()),
                            ScanChange::Different => Some(Badge::changed_entry().view()),
                            ScanChange::Removed => Some(Badge::removed_entry().view()),
                        }
                    })
                    .push_if(!self.duplicated.unique(), || {
                        Badge::new(&TRANSLATOR.badge_duplicated())
                            .faded(self.duplicated.resolved())
                            .view()
                    })
                    .push(
                        self.error
                            .as_ref()
                            .map(|x| Badge::new(&TRANSLATOR.badge_failed()).tooltip(x.clone()).view()),
                    )
                    .push({
                        self.scanned_file.as_ref().and_then(|(scan_key, scanned)| {
                            let scan_kind = scanned.scan_kind();
                            scanned.alt(scan_key, scan_kind).as_ref().map(|alt| {
                                let msg = match scan_kind {
                                    ScanKind::Backup => TRANSLATOR.badge_redirecting_to(alt),
                                    ScanKind::Restore => TRANSLATOR.badge_redirected_from(alt),
                                };
                                Badge::new(&msg).view()
                            })
                        })
                    })
                    .push({
                        self.scanned_file.as_ref().map(|(_, f)| {
                            let size = TRANSLATOR.adjusted_size(f.size);
                            Badge::new(&size).faded(f.ignored).view()
                        })
                    }),
            );
        } else if self.nodes.len() == 1 {
            let keys: Vec<_> = self.nodes.keys().cloned().collect();
            let key = &keys[0];
            if !self.nodes.get(key).unwrap().nodes.is_empty() {
                return Container::new(self.nodes.get(key).unwrap().view(
                    level,
                    format!("{}/{}", label, key.raw()),
                    game_name,
                    _config,
                    scan_kind,
                    expansion,
                ));
            }
        }

        Container::new(
            self.nodes.iter().filter(|(_, v)| v.anything_showable()).fold(
                Column::new().push(
                    Row::new()
                        .align_y(Alignment::Center)
                        .padding(padding::left(35 * level).right(10))
                        .spacing(10)
                        .push(button::expand(
                            expanded,
                            Message::ToggleGameListEntryTreeExpanded {
                                name: game_name.to_string(),
                                keys: self.keys.clone(),
                            },
                        ))
                        .push(make_enabler())
                        .push(
                            Row::new()
                                .align_y(Alignment::Center)
                                .spacing(10)
                                .push(text(if label.is_empty() && self.node_type == FileTreeNodeType::File {
                                    "/".to_string()
                                } else {
                                    label
                                }))
                                .push(
                                    self.error
                                        .as_ref()
                                        .map(|x| Badge::new(&TRANSLATOR.badge_failed()).tooltip(x.clone()).view()),
                                )
                                .push(match &self.path {
                                    FileTreeNodePath::File(path) => Some(
                                        Button::new(Icon::OpenInNew.text_small())
                                            .on_press(Message::OpenDir { path: path.clone() })
                                            .class(style::Button::Primary)
                                            .padding(5)
                                            .height(25),
                                    ),
                                    _ => None,
                                })
                                .push(match &self.path {
                                    FileTreeNodePath::RegistryKey(item) if Os::HOST == Os::Windows => Some(
                                        Button::new(Icon::OpenInNew.text_small())
                                            .on_press(Message::OpenRegistry(item.clone()))
                                            .class(style::Button::Primary)
                                            .padding(5)
                                            .height(25),
                                    ),
                                    _ => None,
                                })
                                .push(match &self.path {
                                    FileTreeNodePath::RegistryKey(item) => Some(
                                        Button::new(Icon::Copy.text_small())
                                            .on_press(Message::CopyText(item.interpret()))
                                            .class(style::Button::Primary)
                                            .padding(5)
                                            .height(25),
                                    ),
                                    _ => None,
                                })
                                .push({
                                    let total_bytes = self.calculate_directory_size(true);
                                    let total_size = total_bytes.map(|bytes| TRANSLATOR.adjusted_size(bytes));

                                    let included_bytes = self.calculate_directory_size(false);
                                    let included_size = included_bytes.map(|bytes| TRANSLATOR.adjusted_size(bytes));

                                    let text = match (included_size, total_size) {
                                        (Some(included), Some(total)) => {
                                            if included_bytes == total_bytes {
                                                Some(included)
                                            } else {
                                                Some(format!("{included} / {total}"))
                                            }
                                        }
                                        (Some(included), None) => Some(format!("{included} / ?")),
                                        (None, Some(total)) => Some(total.to_string()),
                                        (None, None) => None,
                                    };

                                    text.map(|text| Badge::new(&text).faded(included_bytes.is_none()).view())
                                })
                                .wrap(),
                        ),
                ),
                |parent, (k, v)| {
                    parent.push_if(expanded, || {
                        v.view(level + 1, k.raw().to_string(), game_name, _config, scan_kind, expansion)
                    })
                },
            ),
        )
    }

    fn insert_keys(
        &mut self,
        game: &str,
        keys: &[TreeNodeKey],
        prefix_keys: &[TreeNodeKey],
        error: Option<&BackupError>,
        duplicated: Duplication,
        change: ScanChange,
        scanned_file: Option<(StrictPath, ScannedFile)>,
        registry_values: Option<&ScannedRegistryValues>,
        duplicate_detector: &DuplicateDetector,
        config: &Config,
        scan_kind: ScanKind,
    ) -> &mut Self {
        let node_type = self.node_type.clone();
        let mut node = self;
        let mut inserted_keys = vec![];
        for key in prefix_keys.iter() {
            inserted_keys.push(key.clone());
        }
        let mut full_keys: Vec<_> = prefix_keys.to_vec();
        for key in keys.iter() {
            inserted_keys.push(key.clone());
            full_keys.push(key.clone());
            let raw_path = inserted_keys.iter().map(|x| x.raw()).join("/");
            node = node.nodes.entry(key.clone()).or_insert_with(|| {
                FileTreeNode::new(
                    game,
                    full_keys.clone(),
                    match &node_type {
                        FileTreeNodeType::File => FileTreeNodePath::File(StrictPath::new(raw_path)),
                        FileTreeNodeType::RegistryKey => FileTreeNodePath::RegistryKey(RegistryItem::new(raw_path)),
                        FileTreeNodeType::RegistryValue(name) => {
                            FileTreeNodePath::RegistryValue(RegistryItem::new(raw_path), name.clone())
                        }
                    },
                    node_type.clone(),
                    config,
                    scan_kind,
                )
            });
        }

        node.error = error.map(|x| x.message());
        node.duplicated = duplicated;
        node.change = change;
        node.scanned_file = scanned_file;

        if let Some(registry_values) = registry_values {
            let raw_key_path = inserted_keys.iter().map(|x| x.raw()).join("/");
            for (value_name, value) in registry_values {
                let mut full_keys = full_keys.clone();
                full_keys.push(TreeNodeKey::RegistryValue(value_name.clone()));
                let node = node
                    .nodes
                    .entry(TreeNodeKey::RegistryValue(value_name.clone()))
                    .or_insert_with(|| {
                        FileTreeNode::new(
                            game,
                            full_keys,
                            FileTreeNodePath::RegistryValue(
                                RegistryItem::new(raw_key_path.clone()),
                                value_name.clone(),
                            ),
                            FileTreeNodeType::RegistryValue(value_name.clone()),
                            config,
                            scan_kind,
                        )
                    });
                node.error = None;
                node.duplicated = duplicate_detector
                    .is_registry_value_duplicated(&RegistryItem::new(raw_key_path.clone()), value_name);
                node.change = value.change(scan_kind);
            }
        }

        node
    }

    fn calculate_directory_size(&self, include_ignored: bool) -> Option<u64> {
        let mut size = 0;
        for child_node in self.nodes.values() {
            if child_node.nodes.is_empty() {
                if let Some((_, scanned_file)) = &child_node.scanned_file
                    && (include_ignored || !scanned_file.ignored)
                {
                    size += scanned_file.size;
                }
            } else {
                let child_size = child_node.calculate_directory_size(include_ignored).unwrap_or(0);
                size += child_size;
            }
        }

        if size == 0 { None } else { Some(size) }
    }
}

#[derive(Debug)]
struct FileTreeStateNode {
    expanded: bool,
    nodes: HashMap<TreeNodeKey, FileTreeStateNode>,
}

#[derive(Debug, Default)]
struct Expansion(HashMap<TreeNodeKey, FileTreeStateNode>);

impl Expansion {
    pub fn new(nodes: &BTreeMap<TreeNodeKey, FileTreeNode>) -> Self {
        Self(Self::recurse_nodes(nodes))
    }

    pub fn sync(&mut self, nodes: &BTreeMap<TreeNodeKey, FileTreeNode>) {
        Self::sync_nodes(&mut self.0, nodes);
    }

    fn sync_nodes(
        expansion: &mut HashMap<TreeNodeKey, FileTreeStateNode>,
        nodes: &BTreeMap<TreeNodeKey, FileTreeNode>,
    ) {
        for (key, node) in nodes {
            let state = expansion.entry(key.clone()).or_insert_with(|| FileTreeStateNode {
                expanded: !node.ignored && node.nodes.len() < 30,
                nodes: HashMap::new(),
            });
            Self::sync_nodes(&mut state.nodes, &node.nodes);
        }
    }

    fn recurse_nodes(nodes: &BTreeMap<TreeNodeKey, FileTreeNode>) -> HashMap<TreeNodeKey, FileTreeStateNode> {
        let mut expansion = HashMap::<TreeNodeKey, FileTreeStateNode>::new();

        for (key, node) in nodes {
            expansion.insert(
                key.clone(),
                FileTreeStateNode {
                    expanded: !node.ignored && node.nodes.len() < 30,
                    nodes: Self::recurse_nodes(&node.nodes),
                },
            );
        }

        expansion
    }

    pub fn expanded(&self, keys: &[TreeNodeKey]) -> bool {
        if keys.is_empty() {
            return false;
        }

        let mut node = self.0.get(&keys[0]);
        for key in &keys[1..] {
            match node {
                Some(state) => {
                    node = state.nodes.get(key);
                }
                None => break,
            }
        }

        node.map(|x| x.expanded).unwrap_or(true)
    }
}

#[derive(Debug, Default)]
pub struct FileTree {
    nodes: BTreeMap<TreeNodeKey, FileTreeNode>,
    expansion: Expansion,
}

impl FileTree {
    pub fn new(
        scan_info: ScanInfo,
        backup_info: Option<&BackupInfo>,
        duplicate_detector: &DuplicateDetector,
        config: &Config,
        scan_kind: ScanKind,
    ) -> Self {
        let nodes = Self::initialize_nodes(scan_info, backup_info, duplicate_detector, config, scan_kind);
        let expansion = Expansion::new(&nodes);
        Self { nodes, expansion }
    }

    pub fn clear_nodes(&mut self) {
        self.nodes.clear();
    }

    pub fn reset_nodes(
        &mut self,
        scan_info: ScanInfo,
        backup_info: Option<&BackupInfo>,
        duplicate_detector: &DuplicateDetector,
        config: &Config,
        scan_kind: ScanKind,
    ) {
        self.nodes = Self::initialize_nodes(scan_info, backup_info, duplicate_detector, config, scan_kind);
        self.expansion.sync(&self.nodes);
    }

    fn initialize_nodes(
        scan_info: ScanInfo,
        backup_info: Option<&BackupInfo>,
        duplicate_detector: &DuplicateDetector,
        config: &Config,
        scan_kind: ScanKind,
    ) -> BTreeMap<TreeNodeKey, FileTreeNode> {
        let mut nodes = BTreeMap::<TreeNodeKey, FileTreeNode>::new();

        for (scan_key, item) in &scan_info.found_files {
            let rendered = item.readable(scan_key, scan_info.scan_kind());
            let components: Vec<_> = rendered.split('/').map(|x| TreeNodeKey::File(x.to_string())).collect();

            nodes
                .entry(components[0].clone())
                .or_insert_with(|| {
                    FileTreeNode::new(
                        &scan_info.game_name,
                        vec![components[0].clone()],
                        FileTreeNodePath::File(StrictPath::new({
                            let tip = components[0].raw().to_string();
                            if tip.is_empty() { "/".to_string() } else { tip }
                        })),
                        FileTreeNodeType::File,
                        config,
                        scan_kind,
                    )
                })
                .insert_keys(
                    &scan_info.game_name,
                    &components[1..],
                    &[components[0].clone()],
                    backup_info.as_ref().and_then(|x| x.failed_files.get(scan_key)),
                    duplicate_detector.is_file_duplicated(scan_key, item),
                    item.change(),
                    Some((scan_key.clone(), item.clone())),
                    None,
                    duplicate_detector,
                    config,
                    scan_kind,
                );
        }
        for (scan_key, item) in &scan_info.found_registry_keys {
            let components: Vec<_> = scan_key
                .split()
                .iter()
                .map(|x| TreeNodeKey::RegistryKey(x.to_string()))
                .collect();

            nodes
                .entry(components[0].clone())
                .or_insert_with(|| {
                    FileTreeNode::new(
                        &scan_info.game_name,
                        vec![components[0].clone()],
                        FileTreeNodePath::RegistryKey(RegistryItem::new(components[0].raw().to_string())),
                        FileTreeNodeType::RegistryKey,
                        config,
                        scan_kind,
                    )
                })
                .insert_keys(
                    &scan_info.game_name,
                    &components[1..],
                    &components[0..1],
                    backup_info.as_ref().and_then(|x| x.failed_registry.get(scan_key)),
                    duplicate_detector.is_registry_duplicated(scan_key),
                    item.change(scan_kind),
                    None,
                    Some(&item.values),
                    duplicate_detector,
                    config,
                    scan_kind,
                );
        }

        nodes
    }

    pub fn view(&self, game_name: &str, config: &Config, scan_kind: ScanKind) -> Container {
        Container::new(
            self.nodes.iter().filter(|(_, v)| v.anything_showable()).fold(
                Column::new().spacing(4),
                |parent, (k, v)| {
                    parent.push(v.view(0, k.raw().to_string(), game_name, config, scan_kind, &self.expansion))
                },
            ),
        )
    }

    pub fn expand_or_collapse_keys(&mut self, keys: &[TreeNodeKey]) {
        if keys.is_empty() {
            return;
        }

        let mut node = self.expansion.0.get_mut(&keys[0]);
        for key in &keys[1..] {
            match node {
                Some(state) => {
                    node = state.nodes.get_mut(key);
                }
                None => break,
            }
        }

        if let Some(state) = node {
            state.expanded = !state.expanded
        }
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use velcro::{btree_map, hash_map};

    use super::*;
    use crate::{
        scan::{ScannedRegistry, ScannedRegistryValue},
        testing::absolute_path,
    };

    fn make_file(size: u64, change: ScanChange, ignored: bool) -> ScannedFile {
        ScannedFile {
            size,
            hash: "h1".to_string(),
            ignored,
            change,
            ..Default::default()
        }
    }

    fn root_file_key() -> TreeNodeKey {
        TreeNodeKey::File(if cfg!(target_os = "windows") { "X:" } else { "" }.to_string())
    }

    #[test]
    fn check_ignored_distinguishes_backup_restore_and_node_paths() {
        let mut config = Config::default();
        let file_a = absolute_path("/games/a.sav");
        let file_b = absolute_path("/games/b.sav");
        let reg_a = RegistryItem::new("HKEY_CURRENT_USER/Software/GameA".to_string());
        let reg_b = RegistryItem::new("HKEY_CURRENT_USER/Software/GameB".to_string());

        config.backup.toggled_paths.toggle("Game", &file_a);
        config.restore.toggled_paths.toggle("Game", &file_b);
        config.backup.toggled_registry.toggle("Game", &reg_a, None);
        config.restore.toggled_registry.toggle("Game", &reg_b, Some("val1"));

        assert!(check_ignored(
            "Game",
            &FileTreeNodePath::File(file_a.clone()),
            &config,
            ScanKind::Backup
        ));
        assert!(!check_ignored(
            "Game",
            &FileTreeNodePath::File(file_a),
            &config,
            ScanKind::Restore
        ));
        assert!(!check_ignored(
            "Game",
            &FileTreeNodePath::File(file_b.clone()),
            &config,
            ScanKind::Backup
        ));
        assert!(check_ignored(
            "Game",
            &FileTreeNodePath::File(file_b),
            &config,
            ScanKind::Restore
        ));

        assert!(check_ignored(
            "Game",
            &FileTreeNodePath::RegistryKey(reg_a.clone()),
            &config,
            ScanKind::Backup
        ));
        assert!(!check_ignored(
            "Game",
            &FileTreeNodePath::RegistryKey(reg_a.clone()),
            &config,
            ScanKind::Restore
        ));
        assert!(check_ignored(
            "Game",
            &FileTreeNodePath::RegistryValue(reg_a.clone(), "any".to_string()),
            &config,
            ScanKind::Backup
        ));
        assert!(!check_ignored(
            "Game",
            &FileTreeNodePath::RegistryValue(reg_a, "any".to_string()),
            &config,
            ScanKind::Restore
        ));

        assert!(!check_ignored(
            "Game",
            &FileTreeNodePath::RegistryKey(reg_b.clone()),
            &config,
            ScanKind::Restore
        ));
        assert!(check_ignored(
            "Game",
            &FileTreeNodePath::RegistryValue(reg_b.clone(), "val1".to_string()),
            &config,
            ScanKind::Restore
        ));
        assert!(!check_ignored(
            "Game",
            &FileTreeNodePath::RegistryValue(reg_b.clone(), "val1".to_string()),
            &config,
            ScanKind::Backup
        ));
        assert!(!check_ignored(
            "Game",
            &FileTreeNodePath::RegistryValue(reg_b, "val2".to_string()),
            &config,
            ScanKind::Restore
        ));
    }

    #[test]
    fn initialize_nodes_builds_unix_root_and_propagates_file_metadata() {
        let save_path = StrictPath::new("/home/user/save.dat");
        let other_path = StrictPath::new("/home/user/other.dat");
        let save_file = make_file(42, ScanChange::Different, false);
        let other_file = make_file(10, ScanChange::New, false);

        let scan_info = ScanInfo {
            game_name: "Game 1".to_string(),
            found_files: hash_map! {
                save_path.clone(): save_file.clone(),
                other_path.clone(): other_file.clone(),
            },
            ..Default::default()
        };
        let other_game = ScanInfo {
            game_name: "Game 2".to_string(),
            found_files: hash_map! {
                save_path.clone(): make_file(42, ScanChange::Same, false),
            },
            ..Default::default()
        };

        let mut detector = DuplicateDetector::default();
        detector.add_game(&scan_info, true);
        detector.add_game(&other_game, true);

        let backup_info = BackupInfo {
            failed_files: hash_map! {
                other_path.clone(): BackupError::Raw("permission denied".to_string()),
            },
            ..Default::default()
        };

        let tree = FileTree::new(
            scan_info,
            Some(&backup_info),
            &detector,
            &Config::default(),
            ScanKind::Backup,
        );

        let root = &tree.nodes[&TreeNodeKey::File("".to_string())];
        assert_eq!(root.path, FileTreeNodePath::File(StrictPath::new("/")));
        assert_eq!(root.keys, vec![TreeNodeKey::File("".to_string())]);
        assert_eq!(root.node_type, FileTreeNodeType::File);

        let home = &root.nodes[&TreeNodeKey::File("home".to_string())];
        assert_eq!(home.path, FileTreeNodePath::File(StrictPath::new("/home")));

        let user = &home.nodes[&TreeNodeKey::File("user".to_string())];
        assert_eq!(user.path, FileTreeNodePath::File(StrictPath::new("/home/user")));

        let save_node = &user.nodes[&TreeNodeKey::File("save.dat".to_string())];
        assert_eq!(
            save_node.path,
            FileTreeNodePath::File(StrictPath::new("/home/user/save.dat"))
        );
        assert_eq!(save_node.error, None);
        assert_eq!(save_node.duplicated, Duplication::Duplicate);
        assert_eq!(save_node.change, ScanChange::Different);
        assert_eq!(save_node.scanned_file, Some((save_path, save_file)));

        let other_node = &user.nodes[&TreeNodeKey::File("other.dat".to_string())];
        assert_eq!(
            other_node.path,
            FileTreeNodePath::File(StrictPath::new("/home/user/other.dat"))
        );
        assert_eq!(other_node.error, Some("permission denied".to_string()));
        assert_eq!(other_node.duplicated, Duplication::Unique);
        assert_eq!(other_node.change, ScanChange::New);
        assert_eq!(other_node.scanned_file, Some((other_path, other_file)));
    }

    #[test]
    fn initialize_nodes_builds_windows_drive_and_registry_tree_with_propagation() {
        let win_file = StrictPath::new("C:/Games/save.dat");
        let reg_key = RegistryItem::new("HKEY_CURRENT_USER/Software/MyGame".to_string());

        let scan_info = ScanInfo {
            game_name: "Game 1".to_string(),
            found_files: hash_map! {
                win_file.clone(): make_file(100, ScanChange::New, false),
            },
            found_registry_keys: hash_map! {
                reg_key.clone(): ScannedRegistry {
                    ignored: false,
                    change: ScanChange::Different,
                    values: btree_map! {
                        "v1".to_string(): ScannedRegistryValue {
                            ignored: false,
                            change: ScanChange::New,
                        },
                        "v2".to_string(): ScannedRegistryValue {
                            ignored: false,
                            change: ScanChange::Same,
                        },
                    },
                },
            },
            ..Default::default()
        };
        let other_game = ScanInfo {
            game_name: "Game 2".to_string(),
            found_registry_keys: hash_map! {
                reg_key.clone(): ScannedRegistry {
                    ignored: false,
                    change: ScanChange::Same,
                    values: btree_map! {
                        "v1".to_string(): ScannedRegistryValue {
                            ignored: false,
                            change: ScanChange::Same,
                        },
                    },
                },
            },
            ..Default::default()
        };

        let mut detector = DuplicateDetector::default();
        detector.add_game(&scan_info, true);
        detector.add_game(&other_game, true);

        let backup_info = BackupInfo {
            failed_registry: hash_map! {
                reg_key.clone(): BackupError::Raw("access denied".to_string()),
            },
            ..Default::default()
        };

        let tree = FileTree::new(
            scan_info,
            Some(&backup_info),
            &detector,
            &Config::default(),
            ScanKind::Backup,
        );

        let drive = &tree.nodes[&TreeNodeKey::File("C:".to_string())];
        assert_eq!(drive.path, FileTreeNodePath::File(StrictPath::new("C:")));
        let games = &drive.nodes[&TreeNodeKey::File("Games".to_string())];
        assert_eq!(games.path, FileTreeNodePath::File(StrictPath::new("C:/Games")));
        let leaf = &games.nodes[&TreeNodeKey::File("save.dat".to_string())];
        assert_eq!(leaf.path, FileTreeNodePath::File(StrictPath::new("C:/Games/save.dat")));

        let hive = &tree.nodes[&TreeNodeKey::RegistryKey("HKEY_CURRENT_USER".to_string())];
        let software = &hive.nodes[&TreeNodeKey::RegistryKey("Software".to_string())];
        let my_game = &software.nodes[&TreeNodeKey::RegistryKey("MyGame".to_string())];
        assert_eq!(my_game.path, FileTreeNodePath::RegistryKey(reg_key.clone()));
        assert_eq!(my_game.node_type, FileTreeNodeType::RegistryKey);
        assert_eq!(my_game.error, Some("access denied".to_string()));
        assert_eq!(my_game.duplicated, Duplication::Duplicate);
        assert_eq!(my_game.change, ScanChange::Different);

        let v1 = &my_game.nodes[&TreeNodeKey::RegistryValue("v1".to_string())];
        assert_eq!(
            v1.keys,
            vec![
                TreeNodeKey::RegistryKey("HKEY_CURRENT_USER".to_string()),
                TreeNodeKey::RegistryKey("Software".to_string()),
                TreeNodeKey::RegistryKey("MyGame".to_string()),
                TreeNodeKey::RegistryValue("v1".to_string()),
            ]
        );
        assert_eq!(
            v1.path,
            FileTreeNodePath::RegistryValue(reg_key.clone(), "v1".to_string())
        );
        assert_eq!(v1.node_type, FileTreeNodeType::RegistryValue("v1".to_string()));
        assert_eq!(v1.error, None);
        assert_eq!(v1.duplicated, Duplication::Duplicate);
        assert_eq!(v1.change, ScanChange::New);

        let v2 = &my_game.nodes[&TreeNodeKey::RegistryValue("v2".to_string())];
        assert_eq!(v2.path, FileTreeNodePath::RegistryValue(reg_key, "v2".to_string()));
        assert_eq!(v2.node_type, FileTreeNodeType::RegistryValue("v2".to_string()));
        assert_eq!(v2.error, None);
        assert_eq!(v2.duplicated, Duplication::Unique);
        assert_eq!(v2.change, ScanChange::Same);
    }

    #[test]
    fn calculate_directory_size_handles_ignored_nested_and_zero() {
        let scan_info = ScanInfo {
            game_name: "Game".to_string(),
            found_files: hash_map! {
                StrictPath::new("/root/a.dat"): make_file(100, ScanChange::New, false),
                StrictPath::new("/root/sub/b.dat"): make_file(250, ScanChange::New, true),
                StrictPath::new("/root/sub/c.dat"): make_file(50, ScanChange::New, false),
                StrictPath::new("/only_ignored/d.dat"): make_file(75, ScanChange::New, true),
                StrictPath::new("/zero/e.dat"): make_file(0, ScanChange::New, false),
            },
            found_registry_keys: hash_map! {
                RegistryItem::new("HKEY_CURRENT_USER/Software/G".to_string()): ScannedRegistry {
                    ignored: false,
                    change: ScanChange::New,
                    values: btree_map! {
                        "v".to_string(): ScannedRegistryValue {
                            ignored: false,
                            change: ScanChange::New,
                        },
                    },
                },
            },
            ..Default::default()
        };

        let tree = FileTree::new(
            scan_info,
            None,
            &DuplicateDetector::default(),
            &Config::default(),
            ScanKind::Backup,
        );

        let fs_root = &tree.nodes[&TreeNodeKey::File("".to_string())];
        let root_dir = &fs_root.nodes[&TreeNodeKey::File("root".to_string())];
        assert_eq!(root_dir.calculate_directory_size(true), Some(400));
        assert_eq!(root_dir.calculate_directory_size(false), Some(150));

        let sub_dir = &root_dir.nodes[&TreeNodeKey::File("sub".to_string())];
        assert_eq!(sub_dir.calculate_directory_size(true), Some(300));
        assert_eq!(sub_dir.calculate_directory_size(false), Some(50));

        let only_ignored = &fs_root.nodes[&TreeNodeKey::File("only_ignored".to_string())];
        assert_eq!(only_ignored.calculate_directory_size(true), Some(75));
        assert_eq!(only_ignored.calculate_directory_size(false), None);

        let zero_dir = &fs_root.nodes[&TreeNodeKey::File("zero".to_string())];
        assert_eq!(zero_dir.calculate_directory_size(true), None);
        assert_eq!(zero_dir.calculate_directory_size(false), None);

        let reg_root = &tree.nodes[&TreeNodeKey::RegistryKey("HKEY_CURRENT_USER".to_string())];
        assert_eq!(reg_root.calculate_directory_size(true), None);
        assert_eq!(reg_root.calculate_directory_size(false), None);
    }

    #[test]
    fn expansion_rules_toggle_reset_and_clear() {
        let mut config = Config::default();
        let ignored_dir = absolute_path("/ignored_dir");
        config.backup.toggled_paths.toggle("Game", &ignored_dir);

        let mut found_files = HashMap::new();
        for i in 0..29 {
            found_files.insert(
                absolute_path(&format!("/small/file_{i}.dat")),
                make_file(1, ScanChange::New, false),
            );
        }
        for i in 0..30 {
            found_files.insert(
                absolute_path(&format!("/large/file_{i}.dat")),
                make_file(1, ScanChange::New, false),
            );
        }
        found_files.insert(
            absolute_path("/ignored_dir/file.dat"),
            make_file(1, ScanChange::New, true),
        );

        let scan_info = ScanInfo {
            game_name: "Game".to_string(),
            found_files,
            ..Default::default()
        };

        let mut tree = FileTree::new(
            scan_info,
            None,
            &DuplicateDetector::default(),
            &config,
            ScanKind::Backup,
        );

        let root_key = root_file_key();
        let small_keys = vec![root_key.clone(), TreeNodeKey::File("small".to_string())];
        let large_keys = vec![root_key.clone(), TreeNodeKey::File("large".to_string())];
        let ignored_keys = vec![root_key.clone(), TreeNodeKey::File("ignored_dir".to_string())];

        // Empty key -> false; missing key -> true.
        assert!(!tree.expansion.expanded(&[]));
        assert!(tree.expansion.expanded(&[TreeNodeKey::File("missing".to_string())]));
        assert!(
            tree.expansion
                .expanded(&[root_key.clone(), TreeNodeKey::File("missing".to_string())])
        );

        // !ignored && len < 30 -> true; len >= 30 -> false; ignored -> false.
        assert!(tree.expansion.expanded(&small_keys));
        assert!(!tree.expansion.expanded(&large_keys));
        assert!(!tree.expansion.expanded(&ignored_keys));

        // expand_or_collapse_keys toggles existing keys and ignores empty/missing keys.
        tree.expand_or_collapse_keys(&small_keys);
        assert!(!tree.expansion.expanded(&small_keys));
        tree.expand_or_collapse_keys(&large_keys);
        assert!(tree.expansion.expanded(&large_keys));
        tree.expand_or_collapse_keys(&[]);
        tree.expand_or_collapse_keys(&[TreeNodeKey::File("missing".to_string())]);
        assert!(!tree.expansion.expanded(&small_keys));
        assert!(tree.expansion.expanded(&large_keys));

        // reset_nodes rebuilds nodes while preserving prior expansion state.
        let replacement_scan = ScanInfo {
            game_name: "Game".to_string(),
            found_files: hash_map! {
                absolute_path("/small/only.dat"): make_file(5, ScanChange::Same, false),
                absolute_path("/newly_added/sub/file.dat"): make_file(8, ScanChange::New, false),
            },
            ..Default::default()
        };
        tree.reset_nodes(
            replacement_scan,
            None,
            &DuplicateDetector::default(),
            &config,
            ScanKind::Backup,
        );
        assert!(!tree.nodes.is_empty());
        assert!(!tree.expansion.expanded(&small_keys));
        assert!(tree.expansion.expanded(&large_keys));

        // Newly appearing directories from reset_nodes can be collapsed and re-expanded.
        let new_dir_keys = vec![root_key.clone(), TreeNodeKey::File("newly_added".to_string())];
        assert!(tree.expansion.expanded(&new_dir_keys));
        tree.expand_or_collapse_keys(&new_dir_keys);
        assert!(!tree.expansion.expanded(&new_dir_keys));
        tree.expand_or_collapse_keys(&new_dir_keys);
        assert!(tree.expansion.expanded(&new_dir_keys));

        // clear_nodes clears nodes without discarding expansion state.
        tree.clear_nodes();
        assert!(tree.nodes.is_empty());
        assert!(!tree.expansion.expanded(&small_keys));
        assert!(tree.expansion.expanded(&large_keys));
    }

    #[test]
    fn anything_showable_for_leaves_and_branches() {
        let leaf = FileTreeNode::new(
            "Game",
            vec![TreeNodeKey::File("a.sav".to_string())],
            FileTreeNodePath::File(StrictPath::new("/a.sav")),
            FileTreeNodeType::File,
            &Config::default(),
            ScanKind::Backup,
        );
        assert!(leaf.anything_showable());

        let scan_info = ScanInfo {
            game_name: "Game".to_string(),
            found_files: hash_map! {
                StrictPath::new("/dir/sub/a.sav"): make_file(1, ScanChange::New, false),
            },
            ..Default::default()
        };
        let tree = FileTree::new(
            scan_info,
            None,
            &DuplicateDetector::default(),
            &Config::default(),
            ScanKind::Backup,
        );
        let root = &tree.nodes[&TreeNodeKey::File("".to_string())];
        assert!(root.anything_showable());
    }
}
