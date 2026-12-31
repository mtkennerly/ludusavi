use std::{
    borrow::Cow,
    sync::{Arc, LazyLock, Mutex},
};

use filetime::FileTime;
use itertools::Itertools;

use crate::{
    prelude::{AnyError, SKIP},
    resource::manifest::{Os, placeholder},
};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Drive {
    Root,
    Windows(String),
    WindowsRelative(String),
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Canonical {
    Valid(String),
    Unsupported,
    Inaccessible,
}

pub enum CommonPath {
    Config,
    Data,
    DataLocal,
    DataLocalLow,
    Document,
    Home,
    Public,
    SavedGames,
    WindowsProgramData,
    WindowsSystemRoot,
}

impl CommonPath {
    pub fn get(&self) -> Option<&str> {
        fn check_dir(path: Option<std::path::PathBuf>) -> Option<String> {
            Some(path?.to_string_lossy().to_string())
        }

        static CONFIG: LazyLock<Option<String>> = LazyLock::new(|| check_dir(dirs::config_dir()));
        static DATA: LazyLock<Option<String>> = LazyLock::new(|| check_dir(dirs::data_dir()));
        static DATA_LOCAL: LazyLock<Option<String>> = LazyLock::new(|| check_dir(dirs::data_local_dir()));
        static DOCUMENT: LazyLock<Option<String>> = LazyLock::new(|| check_dir(dirs::document_dir()));
        static HOME: LazyLock<Option<String>> = LazyLock::new(|| check_dir(dirs::home_dir()));
        static PUBLIC: LazyLock<Option<String>> = LazyLock::new(|| check_dir(dirs::public_dir()));

        #[cfg(windows)]
        static DATA_LOCAL_LOW: LazyLock<Option<String>> = LazyLock::new(|| {
            known_folders::get_known_folder_path(known_folders::KnownFolder::LocalAppDataLow)
                .map(|x| x.to_string_lossy().trim_end_matches(['/', '\\']).to_string())
        });
        #[cfg(not(windows))]
        static DATA_LOCAL_LOW: Option<String> = None;

        #[cfg(windows)]
        static SAVED_GAMES: LazyLock<Option<String>> = LazyLock::new(|| {
            known_folders::get_known_folder_path(known_folders::KnownFolder::SavedGames)
                .map(|x| x.to_string_lossy().trim_end_matches(['/', '\\']).to_string())
        });
        #[cfg(not(windows))]
        static SAVED_GAMES: Option<String> = None;

        #[cfg(windows)]
        static WINDOWS_PROGRAM_DATA: LazyLock<Option<String>> = LazyLock::new(|| {
            known_folders::get_known_folder_path(known_folders::KnownFolder::ProgramData)
                .map(|x| x.to_string_lossy().trim_end_matches(['/', '\\']).to_string())
        });
        #[cfg(not(windows))]
        static WINDOWS_PROGRAM_DATA: Option<String> = None;

        #[cfg(windows)]
        static WINDOWS_SYSTEM_ROOT: LazyLock<Option<String>> = LazyLock::new(|| {
            known_folders::get_known_folder_path(known_folders::KnownFolder::Windows)
                .map(|x| x.to_string_lossy().trim_end_matches(['/', '\\']).to_string())
        });
        #[cfg(not(windows))]
        static WINDOWS_SYSTEM_ROOT: Option<String> = None;

        match self {
            Self::Config => CONFIG.as_ref(),
            Self::Data => DATA.as_ref(),
            Self::DataLocal => DATA_LOCAL.as_ref(),
            Self::DataLocalLow => DATA_LOCAL_LOW.as_ref(),
            Self::Document => DOCUMENT.as_ref(),
            Self::Home => HOME.as_ref(),
            Self::Public => PUBLIC.as_ref(),
            Self::SavedGames => SAVED_GAMES.as_ref(),
            Self::WindowsProgramData => WINDOWS_PROGRAM_DATA.as_ref(),
            Self::WindowsSystemRoot => WINDOWS_SYSTEM_ROOT.as_ref(),
        }
        .map(|x| x.as_str())
    }

    pub fn get_globbable(&self) -> Option<&str> {
        static CONFIG: LazyLock<Option<String>> =
            LazyLock::new(|| CommonPath::Config.get().map(|x| StrictPath::new(x).globbable()));
        static DATA: LazyLock<Option<String>> =
            LazyLock::new(|| CommonPath::Data.get().map(|x| StrictPath::new(x).globbable()));
        static DATA_LOCAL: LazyLock<Option<String>> =
            LazyLock::new(|| CommonPath::DataLocal.get().map(|x| StrictPath::new(x).globbable()));
        static DATA_LOCAL_LOW: LazyLock<Option<String>> =
            LazyLock::new(|| CommonPath::DataLocalLow.get().map(|x| StrictPath::new(x).globbable()));
        static DOCUMENT: LazyLock<Option<String>> =
            LazyLock::new(|| CommonPath::Document.get().map(|x| StrictPath::new(x).globbable()));
        static HOME: LazyLock<Option<String>> =
            LazyLock::new(|| CommonPath::Home.get().map(|x| StrictPath::new(x).globbable()));
        static PUBLIC: LazyLock<Option<String>> =
            LazyLock::new(|| CommonPath::Public.get().map(|x| StrictPath::new(x).globbable()));
        static SAVED_GAMES: LazyLock<Option<String>> =
            LazyLock::new(|| CommonPath::SavedGames.get().map(|x| StrictPath::new(x).globbable()));
        static WINDOWS_PROGRAM_DATA: LazyLock<Option<String>> = LazyLock::new(|| {
            CommonPath::WindowsProgramData
                .get()
                .map(|x| StrictPath::new(x).globbable())
        });
        static WINDOWS_SYSTEM_ROOT: LazyLock<Option<String>> = LazyLock::new(|| {
            CommonPath::WindowsSystemRoot
                .get()
                .map(|x| StrictPath::new(x).globbable())
        });

        match self {
            Self::Config => CONFIG.as_ref(),
            Self::Data => DATA.as_ref(),
            Self::DataLocal => DATA_LOCAL.as_ref(),
            Self::DataLocalLow => DATA_LOCAL_LOW.as_ref(),
            Self::Document => DOCUMENT.as_ref(),
            Self::Home => HOME.as_ref(),
            Self::Public => PUBLIC.as_ref(),
            Self::SavedGames => SAVED_GAMES.as_ref(),
            Self::WindowsProgramData => WINDOWS_PROGRAM_DATA.as_ref(),
            Self::WindowsSystemRoot => WINDOWS_SYSTEM_ROOT.as_ref(),
        }
        .map(|x| x.as_str())
    }
}

#[derive(Debug)]
pub enum SetFileTimeError {
    Write(std::io::Error),
    InvalidTimestamp,
}

pub fn render_pathbuf(value: &std::path::Path) -> String {
    value.display().to_string()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum StrictPathError {
    Empty,
    Relative,
    Unmappable,
    Unsupported,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Analysis {
    drive: Option<Drive>,
    parts: Vec<String>,
}

impl Analysis {
    #[cfg(test)]
    fn new(drive: Option<Drive>, parts: Vec<String>) -> Self {
        Self { drive, parts }
    }

    fn format_windows_relative(id: &str, rest: &str) -> String {
        if rest.is_empty() {
            format!("{id}.")
        } else {
            format!("{id}{rest}")
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AnalysisMode {
    Normal,
    Glob,
    Lexical,
}

/// This is a wrapper around paths to make it more obvious when we're
/// converting between different representations. This also handles
/// things like `~`.
#[derive(Clone, Default)]
pub struct StrictPath {
    raw: String,
    basis: Option<String>,
    canonical: Arc<Mutex<Option<Canonical>>>,
}

impl Eq for StrictPath {}

impl PartialEq for StrictPath {
    fn eq(&self, other: &Self) -> bool {
        self.raw == other.raw && self.basis == other.basis
    }
}

impl Ord for StrictPath {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        let raw = self.raw.cmp(&other.raw);
        if raw != std::cmp::Ordering::Equal {
            raw
        } else {
            self.basis.cmp(&other.basis)
        }
    }
}

impl PartialOrd for StrictPath {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl std::hash::Hash for StrictPath {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.raw.hash(state);
        self.basis.hash(state);
    }
}

impl std::fmt::Debug for StrictPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "StrictPath {{ raw: {:?}, basis: {:?} }}", self.raw, self.basis)
    }
}

impl StrictPath {
    pub const TEMP_FILE_PREFIX: &'static str = ".ludusavi-tmp-";

    pub fn new(raw: impl Into<String>) -> Self {
        Self {
            raw: raw.into(),
            basis: None,
            canonical: Arc::new(Mutex::new(None)),
        }
    }

    pub fn relative(raw: impl Into<String>, basis: Option<impl Into<String>>) -> Self {
        Self {
            raw: raw.into(),
            basis: basis.map(|x| x.into()),
            canonical: Arc::new(Mutex::new(None)),
        }
    }

    pub fn rebase(&mut self, basis: &StrictPath) {
        self.basis = Some(basis.render());
        self.invalidate_cache();
    }

    pub fn cwd() -> std::io::Result<Self> {
        Ok(Self::from(std::env::current_dir()?))
    }

    pub fn reset(&mut self, raw: String) {
        self.raw = raw;
        self.invalidate_cache();
    }

    pub fn equivalent(&self, other: &Self) -> bool {
        self.interpret() == other.interpret()
    }

    fn from_std_path_buf(path_buf: &std::path::Path) -> Self {
        Self::new(render_pathbuf(path_buf))
    }

    pub fn as_std_path_buf(&self) -> Result<std::path::PathBuf, std::io::Error> {
        Ok(std::path::PathBuf::from(&self.interpret().map_err(|_| {
            std::io::Error::other(format!("Cannot interpret path: {:?}", self))
        })?))
    }

    pub fn raw(&self) -> &str {
        &self.raw
    }

    /// For any paths that we store the entire time the GUI is running, like in the config,
    /// we sometimes want to refresh in case we have stale data.
    pub fn invalidate_cache(&self) {
        let mut cached = self.canonical.lock().unwrap();
        *cached = None;
    }

    fn analyze(&self) -> Analysis {
        self.analyze_with_mode(AnalysisMode::Normal)
    }

    fn analyze_with_mode(&self, mode: AnalysisMode) -> Analysis {
        use typed_path::{
            Utf8TypedComponent as Component, Utf8TypedPath as TypedPath, Utf8UnixComponent as UComponent,
            Utf8WindowsComponent as WComponent, Utf8WindowsPrefix as WindowsPrefix,
        };

        let mut analysis = Analysis::default();

        fn pop_lexical_parent(analysis: &mut Analysis) {
            if matches!(analysis.drive, Some(Drive::Root | Drive::Windows(_)))
                || analysis.parts.last().is_some_and(|p| p != "..")
            {
                analysis.parts.pop();
            } else {
                analysis.parts.push("..".to_string());
            }
        }

        let push_part = |analysis: &mut Analysis, part: &str| match part {
            "" | "." => {}
            ".." if mode == AnalysisMode::Lexical => pop_lexical_parent(analysis),
            ".." => {
                // `analysis.drive` holds the prefix and share name, so popping
                // `analysis.parts` can never remove them.
                analysis.parts.pop();
            }
            _ if !part.trim().is_empty() => analysis.parts.push(part.to_string()),
            _ => {}
        };

        // `\\?\UNC\server\share/foo` will end up with `share/foo` as the share name.
        macro_rules! correct_windows_slashes {
            ($start:expr, $server:expr, $share:expr) => {{
                let mut share_parts = $share.split('/');
                let share = share_parts.next().unwrap_or($share);
                for part in share_parts {
                    match part {
                        "" | "." => {}
                        ".." => {
                            // `share` is placed in `analysis.drive`, so popping
                            // `analysis.parts` can never remove the prefix or share name.
                            analysis.parts.pop();
                        }
                        _ if !part.trim().is_empty() => analysis.parts.push(part.to_string()),
                        _ => {}
                    }
                }
                match $server {
                    Some(server) => format!(r"{}{}\{}", $start, server, share),
                    None => format!(r"{}{}", $start, share),
                }
            }};
        }

        let mut components = TypedPath::derive(self.raw.trim()).components().enumerate().peekable();
        while let Some((i, component)) = components.next() {
            match component {
                Component::Windows(WComponent::Prefix(prefix)) => {
                    if let WindowsPrefix::Disk(id) = prefix.kind()
                        && let Some((_, next)) = components.peek()
                        && !matches!(next, Component::Windows(WComponent::RootDir))
                    {
                        analysis.drive = Some(Drive::WindowsRelative(format!("{}:", id.to_ascii_uppercase())));
                        continue;
                    }

                    let mapped = match prefix.kind() {
                        WindowsPrefix::Verbatim(id) => match mode {
                            AnalysisMode::Normal => correct_windows_slashes!(r"\\?\", None::<&str>, id),
                            AnalysisMode::Glob | AnalysisMode::Lexical => {
                                correct_windows_slashes!(r"\\", None::<&str>, id)
                            }
                        },
                        WindowsPrefix::VerbatimUNC(server, share) => match mode {
                            AnalysisMode::Normal => correct_windows_slashes!(r"\\?\UNC\", Some(server), share),
                            AnalysisMode::Glob | AnalysisMode::Lexical => {
                                correct_windows_slashes!(r"\\", Some(server), share)
                            }
                        },
                        WindowsPrefix::VerbatimDisk(id) => format!("{}:", id.to_ascii_uppercase()),
                        WindowsPrefix::DeviceNS(id) => format!(r"\\.\{id}"),
                        WindowsPrefix::UNC(server, share) => correct_windows_slashes!(r"\\", Some(server), share),
                        WindowsPrefix::Disk(id) => format!("{}:", id.to_ascii_uppercase()),
                    };
                    analysis.drive = Some(Drive::Windows(mapped));
                }
                Component::Unix(UComponent::RootDir) | Component::Windows(WComponent::RootDir) => {
                    if i == 0 {
                        analysis.drive = Some(Drive::Root);
                    }
                }
                Component::Unix(UComponent::CurDir) | Component::Windows(WComponent::CurDir) => {
                    if mode != AnalysisMode::Lexical
                        && i == 0
                        && let Some(basis) = &self.basis
                    {
                        analysis = Self::new(basis.clone()).analyze_with_mode(mode);
                    }
                }
                Component::Unix(UComponent::ParentDir) | Component::Windows(WComponent::ParentDir) => {
                    if mode == AnalysisMode::Lexical {
                        pop_lexical_parent(&mut analysis);
                    } else {
                        if i == 0
                            && let Some(basis) = &self.basis
                        {
                            analysis = Self::new(basis.clone()).analyze_with_mode(mode);
                        }
                        analysis.parts.pop();
                    }
                }
                Component::Unix(UComponent::Normal(part)) | Component::Windows(WComponent::Normal(part)) => {
                    if mode != AnalysisMode::Lexical {
                        if i == 0 {
                            let mapped = match part {
                                "~" | placeholder::HOME => CommonPath::Home.get(),
                                placeholder::XDG_CONFIG => CommonPath::Config.get(),
                                placeholder::XDG_DATA | placeholder::WIN_APP_DATA => CommonPath::Data.get(),
                                placeholder::WIN_LOCAL_APP_DATA => CommonPath::DataLocal.get(),
                                placeholder::WIN_LOCAL_APP_DATA_LOW => CommonPath::DataLocalLow.get(),
                                placeholder::WIN_DOCUMENTS => CommonPath::Document.get(),
                                placeholder::WIN_PUBLIC => CommonPath::Public.get(),
                                placeholder::WIN_PROGRAM_DATA => Some("C:/ProgramData"),
                                placeholder::WIN_DIR => Some("C:/Windows"),
                                _ => None,
                            };

                            if let Some(mapped) = mapped {
                                analysis = Self::new(mapped.to_string()).analyze_with_mode(mode);
                                continue;
                            } else if let Some(basis) = &self.basis {
                                analysis = Self::new(basis.clone()).analyze_with_mode(mode);
                            }
                        }

                        if part == placeholder::OS_USER_NAME {
                            analysis.parts.push(crate::prelude::OS_USERNAME.to_string());
                            continue;
                        }
                    }

                    // On Unix, Unix-style path segments may contain a backslash.
                    // On Windows, verbatim paths can end up with internal forward slashes.
                    if part.contains(['/', '\\']) {
                        for part in part.split(['/', '\\']) {
                            push_part(&mut analysis, part);
                        }
                    } else {
                        push_part(&mut analysis, part);
                    }
                }
            }
        }

        analysis
    }

    fn display(&self) -> String {
        if self.raw.is_empty() {
            return "".to_string();
        }

        match self.analyze() {
            Analysis {
                drive: Some(Drive::Root),
                parts,
            } => format!("/{}", parts.join("/")),
            Analysis {
                drive: Some(Drive::Windows(id)),
                parts,
            } => {
                format!("{}/{}", id, parts.join("/"))
            }
            Analysis {
                drive: Some(Drive::WindowsRelative(id)),
                parts,
            } => Analysis::format_windows_relative(&id, &parts.join("/")),
            Analysis { drive: None, parts } => parts.join("/"),
        }
    }

    fn access(&self) -> Result<String, StrictPathError> {
        self.access_with_mode(AnalysisMode::Normal)
    }

    fn access_with_mode(&self, mode: AnalysisMode) -> Result<String, StrictPathError> {
        if cfg!(target_os = "windows") {
            self.access_windows_with_mode(mode)
        } else {
            self.access_nonwindows_with_mode(mode)
        }
    }

    #[cfg(test)]
    fn access_windows(&self) -> Result<String, StrictPathError> {
        self.access_windows_with_mode(AnalysisMode::Normal)
    }

    fn access_windows_with_mode(&self, mode: AnalysisMode) -> Result<String, StrictPathError> {
        if self.raw.is_empty() {
            return Err(StrictPathError::Empty);
        }

        let analysis = self.analyze_with_mode(mode);
        if analysis.parts.iter().any(|x| x.contains(':')) {
            return Err(StrictPathError::Unsupported);
        }

        match analysis {
            Analysis {
                drive: Some(Drive::Root | Drive::WindowsRelative(_)),
                ..
            } => Err(StrictPathError::Unsupported),
            Analysis {
                drive: Some(Drive::Windows(id)),
                parts,
            } => Ok(format!("{}\\{}", id, parts.join("\\"))),
            Analysis { drive: None, parts } => match &self.basis {
                Some(basis) => Ok(format!("{}\\{}", basis, parts.join("\\"))),
                None => Err(StrictPathError::Relative),
            },
        }
    }

    #[cfg(test)]
    fn access_nonwindows(&self) -> Result<String, StrictPathError> {
        self.access_nonwindows_with_mode(AnalysisMode::Normal)
    }

    fn access_nonwindows_with_mode(&self, mode: AnalysisMode) -> Result<String, StrictPathError> {
        if self.raw.is_empty() {
            return Err(StrictPathError::Empty);
        }

        match self.analyze_with_mode(mode) {
            Analysis {
                drive: Some(Drive::Root),
                parts,
            } => Ok(format!("/{}", parts.join("/"))),
            Analysis {
                drive: Some(Drive::Windows(_) | Drive::WindowsRelative(_)),
                ..
            } => Err(StrictPathError::Unsupported),
            Analysis { drive: None, parts } => match &self.basis {
                Some(basis) => Ok(format!("{}/{}", basis, parts.join("/"))),
                None => Err(StrictPathError::Relative),
            },
        }
    }

    /// Simplify the drive segment to avoid `\\?` in Windows paths,
    /// and glob-escape the remainder of the path.
    pub fn globbable(&self) -> String {
        if self.raw.is_empty() {
            return "".to_string();
        }

        match self.analyze_with_mode(AnalysisMode::Glob) {
            Analysis {
                drive: Some(Drive::Root),
                parts,
            } => format!("/{}", globset::escape(&parts.join("/"))),
            Analysis {
                drive: Some(Drive::Windows(id)),
                parts,
            } => {
                format!("{}/{}", id, globset::escape(&parts.join("/")))
            }
            Analysis {
                drive: Some(Drive::WindowsRelative(id)),
                parts,
            } => Analysis::format_windows_relative(&id, &globset::escape(&parts.join("/"))),
            Analysis { drive: None, parts } => globset::escape(&parts.join("/")),
        }
    }

    /// Decode literal glob escapes (such as `[[]` -> `[`) when the entire path
    /// is an escaped literal, without expanding manually entered glob patterns.
    pub fn unescaped_glob(&self) -> Self {
        static ESCAPE: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"\[(.)\]").unwrap());
        let literal = ESCAPE.replace_all(&self.raw, "$1");
        if globetter::Pattern::escape(&literal) == self.raw || globset::escape(&literal) == self.raw {
            Self::relative(literal, self.basis.clone())
        } else {
            self.clone()
        }
    }

    fn canonical(&self) -> Canonical {
        let mut cached = self.canonical.lock().unwrap();

        match cached.as_ref() {
            Some(canonical) => canonical.clone(),
            None => match self.access() {
                Err(_) => Canonical::Unsupported,
                Ok(path) => match std::fs::canonicalize(path) {
                    Err(_) => Canonical::Inaccessible,
                    Ok(path) => {
                        let path = path.to_string_lossy().to_string();
                        *cached = Some(Canonical::Valid(path.clone()));
                        Canonical::Valid(path)
                    }
                },
            },
        }
    }

    pub fn interpret(&self) -> Result<String, StrictPathError> {
        match self.canonical() {
            Canonical::Valid(path) => match StrictPath::new(path).access() {
                Ok(path) => Ok(path),
                Err(_) => {
                    // This shouldn't be able to fail if we already have a canonical path,
                    // but we have a fallback just in case.
                    Ok(self.display())
                }
            },
            Canonical::Unsupported => Err(StrictPathError::Unsupported),
            Canonical::Inaccessible => self.access(),
        }
    }

    /// Like [`Self::interpret`], except when the path does not exist on disk yet,
    /// this canonicalizes its nearest existing ancestor and re-attaches the
    /// remaining path components.
    pub fn interpret_nearest(&self) -> Result<String, StrictPathError> {
        match self.canonical() {
            Canonical::Valid(path) => match StrictPath::new(path).access() {
                Ok(path) => Ok(path),
                Err(_) => Ok(self.display()),
            },
            Canonical::Unsupported => Err(StrictPathError::Unsupported),
            Canonical::Inaccessible => {
                let resolved = self.access()?;
                let mut cursor = StrictPath::new(&resolved);
                let mut tail = Vec::new();
                while let Some(parent) = cursor.parent() {
                    let Some(leaf) = cursor.leaf_lexical() else {
                        break;
                    };
                    tail.push(leaf);
                    if let Canonical::Valid(canonical_parent) = parent.canonical() {
                        // Trim trailing separators so that a root ancestor like `/`
                        // doesn't produce `//leaf` after joining.
                        let mut joined = StrictPath::new(canonical_parent.trim_end_matches(['/', '\\']));
                        for part in tail.into_iter().rev() {
                            joined = joined.joined(&part);
                        }
                        return Ok(joined.access().unwrap_or_else(|_| joined.display()));
                    }
                    cursor = parent;
                }
                Ok(resolved)
            }
        }
    }

    /// This is for a special case when we're scanning a dummy root.
    pub fn interpret_unless_skip(&self) -> Result<String, StrictPathError> {
        if self.raw == SKIP {
            Ok(SKIP.to_string())
        } else {
            self.interpret()
        }
    }

    pub fn interpreted(&self) -> Result<Self, StrictPathError> {
        Ok(Self {
            raw: self.interpret()?,
            basis: self.basis.clone(),
            canonical: self.canonical.clone(),
        })
    }

    pub fn render(&self) -> String {
        // We don't want to use `interpret` or `canonical` internally here,
        // because we may need to display a symlink path without traversing it.
        self.display()
    }

    pub fn rendered(&self) -> Self {
        Self {
            raw: self.render(),
            basis: self.basis.clone(),
            canonical: self.canonical.clone(),
        }
    }

    pub fn resolve(&self) -> String {
        if let Ok(access) = self.access() {
            access
        } else {
            self.raw().into()
        }
    }

    pub fn try_resolve(&self) -> Result<String, StrictPathError> {
        self.access()
    }

    pub fn is_file(&self) -> bool {
        self.as_std_path_buf().map(|x| x.is_file()).unwrap_or_default()
    }

    pub fn is_dir(&self) -> bool {
        self.as_std_path_buf().map(|x| x.is_dir()).unwrap_or_default()
    }

    pub fn is_symlink(&self) -> bool {
        // Use `access()` instead of `as_std_path_buf()`/`interpret()` because
        // canonicalization resolves symlinks and would return false for valid links.
        self.access()
            .map(|x| std::path::Path::new(&x).is_symlink())
            .unwrap_or_default()
    }

    pub fn exists(&self) -> bool {
        self.is_file() || self.is_dir()
    }

    pub fn metadata(&self) -> std::io::Result<std::fs::Metadata> {
        self.as_std_path_buf()?.metadata()
    }

    pub fn symlink_metadata(&self) -> std::io::Result<std::fs::Metadata> {
        // Use `access()` instead of `as_std_path_buf()`/`interpret()` because
        // canonicalization resolves symlinks instead of inspecting the link itself.
        let path = self
            .access()
            .map_err(|_| std::io::Error::other(format!("Cannot access path: {:?}", self)))?;
        std::fs::symlink_metadata(path)
    }

    pub fn get_mtime(&self) -> std::io::Result<std::time::SystemTime> {
        self.metadata()?.modified()
    }

    /// Zips don't store time zones, so we normalize to/from UTC.
    pub fn get_mtime_zip(&self) -> Result<zip::DateTime, AnyError> {
        use chrono::{Datelike, Timelike};

        let mtime: chrono::DateTime<chrono::Utc> = self.get_mtime()?.into();

        // Zip doesn't support years before 1980,
        // and this is probably just a default Unix timestamp anyway,
        // so we round up.
        if mtime.year() < 1980 {
            return Ok(zip::DateTime::default());
        }

        let converted = zip::DateTime::from_date_and_time(
            mtime.year() as u16,
            mtime.month() as u8,
            mtime.day() as u8,
            mtime.hour() as u8,
            mtime.minute() as u8,
            mtime.second() as u8,
        );

        match converted {
            Ok(x) => Ok(x),
            Err(_) => Err(Box::new(std::io::Error::other("Failed to get mtime in zip format"))),
        }
    }

    pub fn set_mtime(&self, mtime: std::time::SystemTime) -> Result<(), std::io::Error> {
        filetime::set_file_mtime(self.as_std_path_buf()?, FileTime::from_system_time(mtime))
    }

    /// Zips don't store time zones, so we normalize to/from UTC.
    pub fn set_mtime_zip(&self, mtime: zip::DateTime) -> Result<(), SetFileTimeError> {
        let naive_mtime = chrono::NaiveDateTime::new(
            chrono::NaiveDate::from_ymd_opt(mtime.year() as i32, mtime.month() as u32, mtime.day() as u32)
                .ok_or(SetFileTimeError::InvalidTimestamp)?,
            chrono::NaiveTime::from_hms_opt(mtime.hour() as u32, mtime.minute() as u32, mtime.second() as u32)
                .ok_or(SetFileTimeError::InvalidTimestamp)?,
        );
        self.set_mtime(chrono::DateTime::<chrono::Utc>::from_naive_utc_and_offset(naive_mtime, chrono::Utc).into())
            .map_err(SetFileTimeError::Write)
    }

    // Check the file itself without truncating it or clearing its read-only flag.
    pub fn check_writable(&self) -> std::io::Result<()> {
        let file_handle = match std::fs::OpenOptions::new().write(true).open(self.as_std_path_buf()?) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !self.is_symlink() => return Ok(()),
            result => result?,
        };
        let metadata = file_handle.metadata()?;
        if metadata.permissions().readonly() {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
        Ok(())
    }

    pub fn remove(&self) -> Result<(), Box<dyn std::error::Error>> {
        let path = self
            .access()
            .map_err(|_| std::io::Error::other(format!("Cannot access path: {:?}", self)))?;
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
        };

        let file_type = metadata.file_type();
        if file_type.is_symlink() {
            #[cfg(target_os = "windows")]
            {
                use std::os::windows::fs::FileTypeExt;
                if file_type.is_symlink_dir() {
                    std::fs::remove_dir(&path)?;
                } else {
                    std::fs::remove_file(&path)?;
                }
            }
            #[cfg(not(target_os = "windows"))]
            std::fs::remove_file(&path)?;
        } else if metadata.is_dir() {
            #[cfg(target_os = "windows")]
            {
                use std::os::windows::fs::MetadataExt;
                const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
                if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                    std::fs::remove_dir(&path)?;
                } else {
                    std::fs::remove_dir_all(&path)?;
                }
            }
            #[cfg(not(target_os = "windows"))]
            std::fs::remove_dir_all(&path)?;
        } else if metadata.is_file() {
            std::fs::remove_file(&path)?;
        }
        self.invalidate_cache();
        Ok(())
    }

    pub fn joined(&self, other: impl AsRef<str>) -> Self {
        let raw = if self.raw.starts_with(r"\\?\") || self.raw.starts_with(r"\\.\") {
            format!(r"{}\{}", self.raw, other.as_ref().replace('/', r"\"))
        } else {
            format!("{}/{}", self.raw, other.as_ref()).replace('\\', "/")
        };
        Self {
            raw,
            basis: self.basis.clone(),
            canonical: Arc::new(Mutex::new(None)),
        }
    }

    pub fn popped(&self) -> Self {
        let raw = match self.analyze() {
            Analysis {
                drive: Some(Drive::Root),
                mut parts,
            } => {
                parts.pop();
                format!("/{}", parts.join("/"))
            }
            Analysis {
                drive: Some(Drive::Windows(id)),
                mut parts,
            } => {
                parts.pop();
                format!("{}/{}", id, parts.join("/"))
            }
            Analysis {
                drive: Some(Drive::WindowsRelative(id)),
                mut parts,
            } => {
                parts.pop();
                Analysis::format_windows_relative(&id, &parts.join("/"))
            }
            Analysis { drive: None, mut parts } => {
                parts.pop();
                match &self.basis {
                    Some(basis) => format!("{}/{}", basis, parts.join("/")),
                    None => parts.join("/"),
                }
            }
        };

        Self::new(raw)
    }

    pub fn replace(&self, find: &Self, new: &Self) -> Self {
        if find.raw.trim().is_empty() || new.raw.trim().is_empty() {
            return self.clone();
        }

        let us = self.analyze();
        let find = find.analyze();

        if us.drive != find.drive {
            return self.clone();
        }

        let mut tail = vec![];
        for pair in us.parts.into_iter().zip_longest(find.parts) {
            match pair {
                itertools::EitherOrBoth::Both(old, find) => {
                    if old != find {
                        return self.clone();
                    }
                }
                itertools::EitherOrBoth::Left(old) => {
                    tail.push(old);
                }
                itertools::EitherOrBoth::Right(..) => {
                    return self.clone();
                }
            }
        }

        let mut new = new.analyze();
        new.parts.extend(tail);
        new.into()
    }

    pub fn create(&self) -> std::io::Result<std::fs::File> {
        std::fs::File::create(self.as_std_path_buf()?)
    }

    pub fn open(&self) -> std::io::Result<std::fs::File> {
        std::fs::File::open(self.as_std_path_buf()?)
    }

    pub fn write_with_content(&self, content: &str) -> std::io::Result<()> {
        std::fs::write(self.as_std_path_buf()?, content.as_bytes())
    }

    pub fn move_to(&self, new_path: &StrictPath) -> std::io::Result<()> {
        new_path
            .unset_readonly()
            .map_err(|e| std::io::Error::other(format!("Failed to unset read-only: {e}")))?;
        std::fs::rename(self.as_std_path_buf()?, new_path.as_std_path_buf()?)
    }

    /// Creates an empty, uniquely named temporary file in the same directory as `self`.
    ///
    /// Using a short random name via `tempfile` avoids colliding with real save names,
    /// avoids exceeding filename length limits for long target names, and avoids PID
    /// collisions in sandboxed environments like Flatpak.
    pub fn stage(&self) -> std::io::Result<StagedFile> {
        self.create_parent_dir()?;
        let target_path = self.as_std_path_buf()?;
        let parent = target_path
            .parent()
            .ok_or_else(|| std::io::Error::other(format!("Target path has no parent directory: {self:?}")))?;
        const RANDOM_NAME_LEN: usize = 6;
        #[cfg(windows)]
        let template = parent.join(Self::TEMP_FILE_PREFIX);
        #[cfg(windows)]
        let template = windows_staging_path(&template, RANDOM_NAME_LEN)?;
        #[cfg(windows)]
        let parent = template.parent().unwrap_or(parent);
        let mut builder = tempfile::Builder::new();
        builder.prefix(Self::TEMP_FILE_PREFIX).rand_bytes(RANDOM_NAME_LEN);
        #[cfg(unix)]
        let temp = if target_path.metadata().is_ok_and(|metadata| metadata.is_file()) {
            // Keep replacements private while writing; `commit` restores the target's permissions.
            builder.tempfile_in(parent)?.into_temp_path()
        } else {
            // Respect the process umask for newly created files, matching `File::create`.
            builder
                .make_in(parent, |path| {
                    std::fs::OpenOptions::new().write(true).create_new(true).open(path)
                })?
                .into_temp_path()
        };
        #[cfg(not(unix))]
        let temp = builder.tempfile_in(parent)?.into_temp_path();
        Ok(StagedFile {
            temp,
            target: self.clone(),
        })
    }

    #[cfg(not(windows))]
    pub fn copy_to(&self, target: &StrictPath) -> std::io::Result<u64> {
        std::fs::copy(self.as_std_path_buf()?, target.as_std_path_buf()?)
    }

    // Reimplementation of standard library:
    // https://github.com/rust-lang/rust/blob/4d30011f6c616be074ba655a75e5d55441232bbb/library/std/src/sys/fs/windows.rs#L1515
    // but with `COPY_FILE_ALLOW_DECRYPTED_DESTINATION` flag set.
    #[cfg(target_os = "windows")]
    pub fn copy_to(&self, target: &StrictPath) -> std::io::Result<u64> {
        use windows::{
            Win32::{Foundation::HANDLE, Storage::FileSystem::*},
            core::PCWSTR,
        };

        fn prepare_verbatim_path(path: &StrictPath) -> Result<Vec<u16>, std::io::Error> {
            let interpreted = path
                .interpret()
                .map_err(|_| std::io::Error::other(format!("Cannot interpret path: {path:?}")))?;
            let (prefix, rest) = windows_verbatim_parts(&interpreted);
            Ok(prefix
                .encode_utf16()
                .chain(rest.encode_utf16())
                .chain(std::iter::once(0))
                .collect())
        }
        let src = prepare_verbatim_path(self)?;
        let dst = prepare_verbatim_path(target)?;

        unsafe extern "system" fn callback(
            _totalfilesize: i64,
            _totalbytestransferred: i64,
            _streamsize: i64,
            streambytestransferred: i64,
            dwstreamnumber: u32,
            _dwcallbackreason: LPPROGRESS_ROUTINE_CALLBACK_REASON,
            _hsourcefile: HANDLE,
            _hdestinationfile: HANDLE,
            lpdata: *const core::ffi::c_void,
        ) -> COPYPROGRESSROUTINE_PROGRESS {
            if dwstreamnumber == 1 {
                unsafe {
                    *(lpdata as *mut i64) = streambytestransferred;
                }
            }
            PROGRESS_CONTINUE
        }

        let mut size = 0i64;
        unsafe {
            CopyFileExW(
                PCWSTR(src.as_ptr()),
                PCWSTR(dst.as_ptr()),
                Some(callback),
                Some((&raw mut size) as *mut _),
                None,
                COPY_FILE_ALLOW_DECRYPTED_DESTINATION,
            )
            .map(|_| size as u64)
            .map_err(|_| std::io::Error::last_os_error())
        }
    }

    pub fn create_dirs(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(self.as_std_path_buf()?)?;
        Ok(())
    }

    pub fn create_parent_dir(&self) -> std::io::Result<()> {
        let mut pb = self.as_std_path_buf()?;
        pb.pop();
        std::fs::create_dir_all(&pb)?;
        Ok(())
    }

    pub fn read_dir(&self) -> std::io::Result<std::fs::ReadDir> {
        self.as_std_path_buf()?.read_dir()
    }

    pub fn file_stem(&self) -> Option<String> {
        self.as_std_path_buf()
            .ok()?
            .file_stem()
            .map(|x| x.to_string_lossy().to_string())
    }

    pub fn parent(&self) -> Option<Self> {
        let popped = self.popped();
        // Compare by analysis rather than raw string. A bare drive root like
        // "C:" pops to "C:/", a different string that denotes the same location,
        // and should have no parent, matching the Unix root "/".
        (self.analyze() != popped.analyze()).then_some(popped)
    }

    pub fn parent_if_file(&self) -> Result<Self, StrictPathError> {
        if self.is_file() {
            Ok(self.popped())
        } else {
            Ok(self.clone())
        }
    }

    pub fn parent_raw(&self) -> Option<Self> {
        std::path::PathBuf::from(&self.raw).parent().map(Self::from)
    }

    pub fn leaf(&self) -> Option<String> {
        self.as_std_path_buf()
            .ok()?
            .file_name()
            .map(|x| x.to_string_lossy().to_string())
    }

    /// Return the final path component lexically, without accessing the filesystem
    /// or requiring the path to match the host OS format.
    pub fn leaf_lexical(&self) -> Option<String> {
        self.analyze().parts.pop()
    }

    pub fn is_absolute(&self) -> bool {
        use typed_path::{
            Utf8TypedComponent as Component, Utf8TypedPath as TypedPath, Utf8UnixComponent as UComponent,
            Utf8WindowsComponent as WComponent, Utf8WindowsPrefix as WindowsPrefix,
        };

        let mut components = TypedPath::derive(self.raw.trim()).components();
        match components.next() {
            Some(Component::Windows(WComponent::Prefix(prefix))) => match prefix.kind() {
                WindowsPrefix::Disk(_) => {
                    matches!(components.next(), None | Some(Component::Windows(WComponent::RootDir)))
                }
                _ => true,
            },
            Some(Component::Windows(WComponent::RootDir) | Component::Unix(UComponent::RootDir)) => true,
            _ => false,
        }
    }

    pub fn copy_to_path(&self, context: &str, target_file: &StrictPath) -> Result<(), std::io::Error> {
        log::trace!("[{context}] copy {:?} -> {:?}", self, target_file);

        if let Err(e) = target_file.create_parent_dir() {
            log::error!(
                "[{context}] unable to create parent directories: {:?} -> {:?} | {e}",
                self,
                target_file
            );
            return Err(e);
        }

        if let Err(e) = target_file.unset_readonly() {
            log::warn!(
                "[{context}] failed to unset read-only on target: {:?} | {e}",
                target_file
            );
            return Err(std::io::Error::other("Failed to unset read-only"));
        }

        if let Err(e) = self.copy_to(target_file) {
            log::error!("[{context}] unable to copy: {:?} -> {:?} | {e}", self, target_file);
            return Err(e);
        }

        // We do this again in case the source file was also read-only.
        if let Err(e) = target_file.unset_readonly() {
            log::warn!(
                "[{context}] failed to unset read-only on target after copy: {:?} | {e}",
                target_file
            );
            return Err(std::io::Error::other("Failed to unset read-only"));
        }

        let mtime = match self.get_mtime() {
            Ok(x) => x,
            Err(e) => {
                log::error!(
                    "[{context}] unable to get modification time: {:?} -> {:?} | {e}",
                    self,
                    target_file,
                );
                return Err(e);
            }
        };
        if let Err(e) = target_file.set_mtime(mtime) {
            log::error!(
                "[{context}] unable to set modification time: {:?} -> {:?} to {mtime:#?} | {e}",
                self,
                target_file,
            );
            return Err(e);
        }

        Ok(())
    }

    /// This splits a path into a drive (e.g., `C:` or `\\?\D:`) and the remainder,
    /// returning `None` if the path has no drive/root (e.g., a relative path).
    pub fn split_drive(&self) -> Option<(String, String)> {
        match self.analyze() {
            Analysis {
                drive: Some(Drive::Root),
                parts,
            } => Some(("".to_string(), parts.join("/"))),
            Analysis {
                drive: Some(Drive::Windows(id)),
                parts,
            } => Some((id, parts.join("/"))),
            Analysis {
                drive: None | Some(Drive::WindowsRelative(_)),
                ..
            } => None,
        }
    }

    /// Lexically decompose a path into its drive and normalized components,
    /// without expanding placeholders, `~`, or `basis`.
    pub(crate) fn lexical_parts(&self) -> (Option<Drive>, Vec<String>) {
        let analysis = self.analyze_with_mode(AnalysisMode::Lexical);
        (analysis.drive, analysis.parts)
    }

    pub fn unset_readonly(&self) -> Result<(), AnyError> {
        if !self.is_file() {
            return Ok(());
        }

        let subject = self.as_std_path_buf()?;
        let mut perms = std::fs::metadata(&subject)?.permissions();

        if perms.readonly() {
            #[cfg(windows)]
            {
                #[allow(clippy::permissions_set_readonly_false)]
                perms.set_readonly(false);
            }

            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;

                perms.set_mode(perms.mode() | 0b110_000_000);
            }

            std::fs::set_permissions(&subject, perms)?;
        }

        Ok(())
    }

    pub fn is_prefix_of(&self, other: &Self) -> bool {
        let us = self.analyze();
        let them = other.analyze();

        if us.drive != them.drive {
            return false;
        }

        if us.parts.len() >= them.parts.len() {
            return false;
        }

        us.parts.iter().zip(them.parts.iter()).all(|(us, them)| us == them)
    }

    pub fn nearest_prefix(&self, others: Vec<StrictPath>) -> Option<StrictPath> {
        let us = self.analyze();
        let us_count = us.parts.len();

        let mut nearest = None;
        let mut nearest_len = 0;
        for other in others {
            let them = other.analyze();
            let them_len = them.parts.len();

            if us.drive != them.drive || us_count <= them_len {
                continue;
            }
            if us.parts.iter().zip(them.parts.iter()).all(|(us, them)| us == them) && them_len > nearest_len {
                nearest = Some(other);
                nearest_len = them_len;
            }
        }
        nearest
    }

    pub fn suffix_for(&self, other: &Self) -> Option<String> {
        other.tail_for(self).map(|tail| tail.join("/"))
    }

    pub fn tail_for(&self, prefix: &Self) -> Option<Vec<String>> {
        let us = self.analyze();
        let them = prefix.analyze();

        if us.drive != them.drive {
            return None;
        }

        if us.parts.len() < them.parts.len() {
            return None;
        }

        let mut tail = vec![];
        for part in us.parts.iter().zip_longest(&them.parts) {
            match part {
                itertools::EitherOrBoth::Both(us, them) => {
                    if us != them {
                        return None;
                    }
                }
                itertools::EitherOrBoth::Left(part) => {
                    tail.push(part.clone());
                }
                itertools::EitherOrBoth::Right(_) => {
                    return None;
                }
            }
        }

        (!tail.is_empty()).then_some(tail)
    }

    pub fn case_insensitive_tail_for(&self, prefix: &Self) -> Option<Vec<String>> {
        let us = self.analyze();
        let them = prefix.analyze();

        if us.drive != them.drive {
            return None;
        }

        if us.parts.len() < them.parts.len() {
            return None;
        }

        let mut tail = vec![];
        for part in us.parts.iter().zip_longest(&them.parts) {
            match part {
                itertools::EitherOrBoth::Both(us, them) => {
                    if !us.eq_ignore_ascii_case(them) {
                        return None;
                    }
                }
                itertools::EitherOrBoth::Left(part) => {
                    tail.push(part.clone());
                }
                itertools::EitherOrBoth::Right(_) => {
                    return None;
                }
            }
        }

        (!tail.is_empty()).then_some(tail)
    }

    pub fn glob(&self) -> Vec<StrictPath> {
        self.glob_case_sensitive(Os::HOST.is_case_sensitive())
    }

    pub fn glob_case_sensitive(&self, case_sensitive: bool) -> Vec<StrictPath> {
        if self.raw.trim().is_empty() {
            return vec![];
        }
        if matches!(self.analyze().drive, Some(Drive::WindowsRelative(_))) {
            return vec![];
        }

        let options = globetter::MatchOptions {
            case_sensitive,
            require_literal_separator: true,
            require_literal_leading_dot: false,
            follow_links: true,
        };
        let rendered = self.render();
        match globetter::glob_with(&rendered, options) {
            Ok(xs) => xs
                .filter_map(|r| {
                    if let Err(e) = &r {
                        log::trace!("Glob error 2: {rendered} | {e}");
                    }
                    r.ok()
                })
                .map(StrictPath::from)
                .collect(),
            Err(e) => {
                log::trace!("Glob error 1: {rendered} | {e}");
                vec![]
            }
        }
    }

    pub fn same_content(&self, other: &StrictPath) -> bool {
        self.try_same_content(other).unwrap_or(false)
    }

    fn readers_have_same_content(r1: impl std::io::Read, r2: impl std::io::Read) -> Result<bool, std::io::Error> {
        use std::io::BufRead;

        let mut f1r = std::io::BufReader::new(r1);
        let mut f2r = std::io::BufReader::new(r2);

        loop {
            let b1 = f1r.fill_buf()?;
            let b2 = f2r.fill_buf()?;
            if b1.is_empty() && b2.is_empty() {
                return Ok(true);
            }
            if b1.is_empty() || b2.is_empty() {
                return Ok(false);
            }
            let len = b1.len().min(b2.len());
            if b1[..len] != b2[..len] {
                return Ok(false);
            }
            f1r.consume(len);
            f2r.consume(len);
        }
    }

    pub fn try_same_content(&self, other: &StrictPath) -> Result<bool, Box<dyn std::error::Error>> {
        let f1 = self.open()?;
        let f2 = other.open()?;
        Ok(Self::readers_have_same_content(f1, f2)?)
    }

    pub fn read(&self) -> Option<String> {
        self.try_read().ok()
    }

    pub fn try_read(&self) -> Result<String, AnyError> {
        Ok(std::fs::read_to_string(std::path::Path::new(&self.as_std_path_buf()?))?)
    }

    pub fn size(&self) -> u64 {
        match self.metadata() {
            Ok(m) => m.len(),
            _ => 0,
        }
    }

    pub fn sha1(&self) -> String {
        self.try_sha1().unwrap_or_default()
    }

    pub fn try_sha1(&self) -> Result<String, Box<dyn std::error::Error>> {
        use std::io::Read;

        use sha1::Digest;

        let mut hasher = sha1::Sha1::new();

        let file = self.open()?;
        let mut reader = std::io::BufReader::new(file);

        let mut buffer = [0; 1024];
        loop {
            let read = reader.read(&mut buffer[..])?;
            if read == 0 {
                break;
            }
            hasher.update(&buffer[..read]);
        }

        Ok(format!("{:x}", hasher.finalize()))
    }
}

impl From<&str> for StrictPath {
    fn from(source: &str) -> Self {
        StrictPath::new(source.to_string())
    }
}

impl From<String> for StrictPath {
    fn from(source: String) -> Self {
        StrictPath::new(source)
    }
}

impl From<&String> for StrictPath {
    fn from(source: &String) -> Self {
        StrictPath::new(source.clone())
    }
}

impl From<std::path::PathBuf> for StrictPath {
    fn from(source: std::path::PathBuf) -> Self {
        StrictPath::from_std_path_buf(&source)
    }
}

impl From<&std::path::Path> for StrictPath {
    fn from(source: &std::path::Path) -> Self {
        StrictPath::from_std_path_buf(source)
    }
}

impl From<&walkdir::DirEntry> for StrictPath {
    fn from(source: &walkdir::DirEntry) -> Self {
        StrictPath::from_std_path_buf(source.path())
    }
}

impl From<&StrictPath> for StrictPath {
    fn from(source: &StrictPath) -> Self {
        StrictPath::relative(source.raw.clone(), source.basis.clone())
    }
}

impl From<Analysis> for StrictPath {
    fn from(value: Analysis) -> Self {
        let raw = match value {
            Analysis {
                drive: Some(Drive::Root),
                parts,
            } => format!("/{}", parts.join("/")),
            Analysis {
                drive: Some(Drive::Windows(id)),
                parts,
            } => {
                format!("{}/{}", id, parts.join("/"))
            }
            Analysis {
                drive: Some(Drive::WindowsRelative(id)),
                parts,
            } => Analysis::format_windows_relative(&id, &parts.join("/")),
            Analysis { drive: None, parts } => parts.join("/"),
        };

        Self::new(raw)
    }
}

impl serde::Serialize for StrictPath {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        self.raw.serialize(serializer)
    }
}

impl<'de> serde::Deserialize<'de> for StrictPath {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        serde::Deserialize::deserialize(deserializer).map(|raw: String| StrictPath::new(raw))
    }
}

impl schemars::JsonSchema for StrictPath {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("FilePath")
    }

    fn json_schema(generator: &mut schemars::generate::SchemaGenerator) -> schemars::Schema {
        String::json_schema(generator)
    }
}

#[cfg_attr(not(target_os = "windows"), allow(unused))]
pub fn is_raw_path_relative(path: &str) -> bool {
    let path = path.replace('\\', "/");
    path.is_empty() || path == "." || path == ".." || path.starts_with("./") || path.starts_with("../")
}

#[cfg(windows)]
fn windows_verbatim_parts(path: &str) -> (&'static str, &str) {
    use typed_path::Utf8WindowsPrefix::*;

    let (trim, prefix) = match typed_path::Utf8WindowsPath::new(path).components().prefix_kind() {
        Some(DeviceNS(_)) => (r"\\.\".len(), r"\\?\"),
        Some(UNC(_, _)) => (r"\\".len(), r"\\?\UNC\"),
        Some(Disk(_)) => (0, r"\\?\"),
        _ => (0, ""),
    };
    (prefix, &path[trim..])
}

#[cfg(windows)]
fn windows_staging_path(path: &std::path::Path, appended_len: usize) -> std::io::Result<Cow<'_, std::path::Path>> {
    // tempfile persists with Win32 calls that use the path as supplied. The
    // legacy limit of 260 UTF-16 code units includes the terminating NUL.
    use std::os::windows::ffi::OsStrExt;

    let resolved = if path.is_absolute() {
        Cow::Borrowed(path)
    } else {
        Cow::Owned(std::path::absolute(path)?)
    };
    if resolved.as_os_str().encode_wide().count() + appended_len < 260 {
        return Ok(resolved);
    }

    // Normalize DOS aliases before the verbatim prefix disables normalization.
    let absolute = match resolved {
        Cow::Borrowed(path) => std::path::absolute(path)?,
        Cow::Owned(path) => path,
    };
    if let Some(raw) = absolute.to_str() {
        let (prefix, rest) = windows_verbatim_parts(raw);
        if !prefix.is_empty() {
            return Ok(Cow::Owned([prefix, rest].concat().into()));
        }
    }
    Ok(Cow::Owned(absolute))
}

/// A temporary file created alongside a target path, which replaces the target
/// atomically on [`Self::commit`] and is automatically removed on drop otherwise.
pub struct StagedFile {
    temp: tempfile::TempPath,
    target: StrictPath,
}

impl StagedFile {
    pub fn path(&self) -> StrictPath {
        StrictPath::from(&*self.temp)
    }

    pub fn target(&self) -> &StrictPath {
        &self.target
    }

    #[cfg(unix)]
    fn preserve_permissions(&self, target: &std::path::Path) -> std::io::Result<()> {
        use std::os::unix::fs::{MetadataExt, PermissionsExt, chown};

        let existing = match target.metadata() {
            Ok(metadata) if metadata.is_file() => metadata,
            Ok(_) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => {
                log::warn!("Unable to read permissions for {:?}: {e}", self.target);
                return Ok(());
            }
        };

        let mode = existing.mode() & 0o777;
        let set_mode = |mode| std::fs::set_permissions(&self.temp, std::fs::Permissions::from_mode(mode));
        let check_group = || {
            if self.temp.metadata()?.gid() != existing.gid() {
                chown(&self.temp, None, Some(existing.gid()))?;
                if self.temp.metadata()?.gid() != existing.gid() {
                    return Err(std::io::Error::other("Staged file still has a different group"));
                }
            }
            Ok(())
        };
        if (mode >> 3) & 0o7 != mode & 0o7
            && let Err(e) = check_group()
        {
            log::warn!("Unable to preserve the group for {:?}: {e}", self.target);
            // A staged copy can inherit more permissive bits from the source.
            let owner_mode = mode & 0o700;
            let is_restricted = |metadata: &std::fs::Metadata| {
                metadata.uid() == existing.uid() && metadata.mode() & 0o7777 & !owner_mode == 0
            };
            if !is_restricted(&self.temp.metadata()?) {
                if let Err(e) = set_mode(owner_mode) {
                    log::warn!("Unable to restrict staged permissions for {:?}: {e}", self.target);
                }
                if !is_restricted(&self.temp.metadata()?) {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        format!("Cannot safely replace {:?} without its original group", self.target),
                    ));
                }
            }
        } else if let Err(e) = set_mode(mode) {
            log::warn!("Unable to preserve permissions when replacing {:?}: {e}", self.target);
        }
        Ok(())
    }

    pub fn commit(self) -> std::io::Result<StrictPath> {
        let target_path = self.target.as_std_path_buf()?;
        // On Unix, replacing a read-only file requires write access to the directory.
        #[cfg(unix)]
        self.preserve_permissions(&target_path)?;
        #[cfg(not(unix))]
        self.target
            .unset_readonly()
            .map_err(|e| std::io::Error::other(format!("Failed to unset read-only: {e}")))?;
        #[cfg(windows)]
        let target_path = windows_staging_path(&target_path, 0)?;
        self.temp.persist(&target_path).map_err(|e| e.error)?;
        Ok(self.target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{repo, s};

    fn home() -> String {
        CommonPath::Home.get().unwrap().to_string()
    }

    mod strict_path {
        use pretty_assertions::assert_eq;

        use super::*;

        #[test]
        fn can_check_if_it_is_a_file() {
            assert!(StrictPath::new(format!("{}/README.md", repo())).is_file());
            assert!(!StrictPath::new(repo()).is_file());
        }

        #[test]
        fn can_check_if_it_is_a_directory() {
            assert!(StrictPath::new(repo()).is_dir());
            assert!(!StrictPath::new(format!("{}/README.md", repo())).is_dir());
        }

        #[test]
        fn can_check_if_it_exists() {
            assert!(StrictPath::new(repo()).exists());
            assert!(StrictPath::new(format!("{}/README.md", repo())).exists());
            assert!(!StrictPath::new(format!("{}/fake", repo())).exists());
        }

        #[test]
        fn can_check_if_it_is_a_symlink() {
            let tmp = tempfile::tempdir().unwrap();
            let dir = StrictPath::from(tmp.path());
            let file = dir.joined("file.txt");
            std::fs::File::create(tmp.path().join("file.txt")).unwrap();
            let missing = dir.joined("missing");

            assert!(!dir.is_symlink());
            assert!(!file.is_symlink());
            assert!(!missing.is_symlink());

            #[cfg(unix)]
            {
                let target_dir = tmp.path().join("target");
                std::fs::create_dir(&target_dir).unwrap();

                let valid_link = tmp.path().join("pfx");
                std::os::unix::fs::symlink(&target_dir, &valid_link).unwrap();

                let broken_link = tmp.path().join("broken");
                std::os::unix::fs::symlink(tmp.path().join("nonexistent"), &broken_link).unwrap();

                assert!(StrictPath::from(valid_link.as_path()).is_symlink());
                assert!(StrictPath::from(broken_link.as_path()).is_symlink());
            }
        }

        #[test]
        fn interpret_nearest_resolves_existing_ancestors_and_stops_at_root() {
            let tmp = tempfile::tempdir().unwrap();
            let existing_dir = StrictPath::from(tmp.path());
            let canonical_dir = existing_dir.interpret().unwrap();

            // Existing path matches `interpret()`.
            assert_eq!(Ok(canonical_dir.clone()), existing_dir.interpret_nearest());

            // Non-existent nested path under an existing directory inherits the canonical ancestor.
            let nested = existing_dir.joined("missing").joined("file.dat");
            let expected_nested = StrictPath::new(&canonical_dir)
                .joined("missing")
                .joined("file.dat")
                .try_resolve()
                .unwrap();
            assert_eq!(Ok(expected_nested), nested.interpret_nearest());

            // Relative path without basis returns the same error as `interpret()`.
            let relative = StrictPath::new("relative/path");
            assert_eq!(Err(StrictPathError::Unsupported), relative.interpret_nearest());
            assert_eq!(relative.interpret(), relative.interpret_nearest());

            // Bare roots and non-existent paths reaching root terminate cleanly.
            #[cfg(windows)]
            {
                assert_eq!(Ok(r"C:\".to_string()), StrictPath::new("C:/").interpret_nearest());
                // Unmounted drive letter has no existing ancestor and falls back to resolved path.
                let unmounted = StrictPath::new("Q:/nonexistent/deep/file.dat");
                if !StrictPath::new("Q:/").exists() {
                    assert_eq!(unmounted.try_resolve(), unmounted.interpret_nearest());
                }
            }
            #[cfg(unix)]
            {
                assert_eq!(Ok("/".to_string()), StrictPath::new("/").interpret_nearest());

                // Non-existent path whose nearest existing ancestor is the root isn't double-slashed.
                assert_eq!(
                    Ok("/ludusavi-nonexistent/deep/file.dat".to_string()),
                    StrictPath::new("/ludusavi-nonexistent/deep/file.dat").interpret_nearest()
                );

                // Non-existent path under a symlinked ancestor resolves through the symlink.
                let real_dir = tmp.path().join("real");
                std::fs::create_dir(&real_dir).unwrap();
                let link_dir = tmp.path().join("link");
                std::os::unix::fs::symlink(&real_dir, &link_dir).unwrap();

                let through_link = StrictPath::from(link_dir.join("missing").join("game.bin"));
                let through_real = StrictPath::from(real_dir.join("missing").join("game.bin"));
                assert_eq!(through_real.interpret_nearest(), through_link.interpret_nearest());
            }
        }

        #[test]
        fn can_split_drive_for_windows_path() {
            assert_eq!(
                Some((s("C:"), s("foo/bar"))),
                StrictPath::new(s("C:/foo/bar")).split_drive()
            );
        }

        #[test]
        fn can_split_drive_for_nonwindows_path() {
            assert_eq!(
                Some((s(""), s("foo/bar"))),
                StrictPath::new(s("/foo/bar")).split_drive()
            );
        }

        #[test]
        fn split_drive_returns_none_for_relative_path() {
            assert_eq!(None, StrictPath::new(s("foo/bar")).split_drive());
            assert_eq!(None, StrictPath::new(s("")).split_drive());
        }

        #[test]
        fn is_prefix_of() {
            assert!(StrictPath::new(s("/")).is_prefix_of(&StrictPath::new(s("/foo"))));
            assert!(StrictPath::new(s("/foo")).is_prefix_of(&StrictPath::new(s("/foo/bar"))));
            assert!(!StrictPath::new(s("/foo")).is_prefix_of(&StrictPath::new(s("/f"))));
            assert!(!StrictPath::new(s("/foo")).is_prefix_of(&StrictPath::new(s("/foo"))));
            assert!(!StrictPath::new(s("/foo")).is_prefix_of(&StrictPath::new(s("/bar"))));
            assert!(!StrictPath::new(s("")).is_prefix_of(&StrictPath::new(s("/foo"))));
        }

        #[test]
        fn is_prefix_of_with_windows_drive_letters() {
            assert!(StrictPath::new(s(r#"C:"#)).is_prefix_of(&StrictPath::new(s("C:/foo"))));
            assert!(StrictPath::new(s(r#"C:/"#)).is_prefix_of(&StrictPath::new(s("C:/foo"))));
            assert!(StrictPath::new(s(r#"C:\"#)).is_prefix_of(&StrictPath::new(s("C:/foo"))));
        }

        #[test]
        fn is_prefix_of_with_unc_drives() {
            assert!(!StrictPath::new(s(r#"\\?\C:\foo"#)).is_prefix_of(&StrictPath::new(s("C:/foo"))));
            assert!(StrictPath::new(s(r#"\\?\C:\foo"#)).is_prefix_of(&StrictPath::new(s("C:/foo/bar"))));
            assert!(!StrictPath::new(s(r#"\\remote\foo"#)).is_prefix_of(&StrictPath::new(s("C:/foo"))));
            assert!(StrictPath::new(s(r#"C:\"#)).is_prefix_of(&StrictPath::new(s("C:/foo"))));
        }

        #[test]
        fn nearest_prefix() {
            assert_eq!(
                Some(StrictPath::new(s(r#"/foo/bar"#))),
                StrictPath::new(s(r#"/foo/bar/baz"#)).nearest_prefix(vec![
                    StrictPath::new(s(r#"/foo"#)),
                    StrictPath::new(s(r#"/foo/bar"#)),
                    StrictPath::new(s(r#"/foo/bar/baz"#)),
                ])
            );
            assert_eq!(
                None,
                StrictPath::new(s(r#"/foo/bar/baz"#)).nearest_prefix(vec![
                    StrictPath::new(s(r#"/fo"#)),
                    StrictPath::new(s(r#"/fooo"#)),
                    StrictPath::new(s(r#"/foo/bar/baz"#)),
                ])
            );
        }

        #[test]
        fn checks_if_files_are_identical() {
            assert!(
                StrictPath::new(format!("{}/tests/root2/game1/file1.txt", repo()))
                    .same_content(&StrictPath::new(format!("{}/tests/root2/game2/file1.txt", repo())))
            );
            assert!(
                !StrictPath::new(format!("{}/tests/root1/game1/subdir/file2.txt", repo()))
                    .same_content(&StrictPath::new(format!("{}/tests/root2/game1/file1.txt", repo())))
            );
            assert!(
                !StrictPath::new(format!("{}/tests/root1/game1/file1.txt", repo()))
                    .same_content(&StrictPath::new(format!("{}/nonexistent.txt", repo())))
            );
        }

        #[test]
        fn tries_to_check_if_files_are_identical() {
            assert!(
                StrictPath::new(format!("{}/tests/root2/game1/file1.txt", repo()))
                    .try_same_content(&StrictPath::new(format!("{}/tests/root2/game2/file1.txt", repo())))
                    .unwrap()
            );
            assert!(
                !StrictPath::new(format!("{}/tests/root1/game1/subdir/file2.txt", repo()))
                    .try_same_content(&StrictPath::new(format!("{}/tests/root2/game1/file1.txt", repo())))
                    .unwrap()
            );
            assert!(
                StrictPath::new(format!("{}/tests/root1/game1/file1.txt", repo()))
                    .try_same_content(&StrictPath::new(format!("{}/nonexistent.txt", repo())))
                    .is_err()
            );
        }

        #[test]
        fn can_replace() {
            // Identical
            assert_eq!(
                StrictPath::new("/foo"),
                StrictPath::new("/foo").replace(&StrictPath::new("/foo"), &StrictPath::new("/foo")),
            );

            // Match
            assert_eq!(
                StrictPath::new("/baz/bar"),
                StrictPath::new("/foo/bar").replace(&StrictPath::new("/foo"), &StrictPath::new("/baz")),
            );

            // Mismatch
            assert_eq!(
                StrictPath::new("/a"),
                StrictPath::new("/a").replace(&StrictPath::new("/ab"), &StrictPath::new("/ac")),
            );

            // Linux to Windows
            assert_eq!(
                StrictPath::new("C:/foo"),
                StrictPath::new("/foo").replace(&StrictPath::new("/"), &StrictPath::new("C:")),
            );

            // Windows to Linux
            assert_eq!(
                StrictPath::new("/foo"),
                StrictPath::new("C:/foo").replace(&StrictPath::new("C:/"), &StrictPath::new("/")),
            );

            // Empty - original
            assert_eq!(
                StrictPath::new(""),
                StrictPath::new("").replace(&StrictPath::new("/foo"), &StrictPath::new("/bar")),
            );

            // Empty - find
            assert_eq!(
                StrictPath::new("/foo"),
                StrictPath::new("/foo").replace(&StrictPath::new(""), &StrictPath::new("/bar")),
            );

            // Empty - new
            assert_eq!(
                StrictPath::new("/foo"),
                StrictPath::new("/foo").replace(&StrictPath::new("/foo"), &StrictPath::new("")),
            );
        }

        #[test]
        fn can_determine_tail_for() {
            let base = StrictPath::new("/foo/bar/baz");

            assert_eq!(
                Some(vec!["baz".to_string()]),
                base.tail_for(&StrictPath::new("/foo/bar")),
            );
            assert_eq!(
                Some(vec!["bar".to_string(), "baz".to_string()]),
                base.tail_for(&StrictPath::new("/foo")),
            );
            assert_eq!(
                Some(vec!["foo".to_string(), "bar".to_string(), "baz".to_string()]),
                base.tail_for(&StrictPath::new("/")),
            );

            assert_eq!(None, base.tail_for(&StrictPath::new("C:/foo")));
            assert_eq!(None, base.tail_for(&StrictPath::new("/quux")));
            assert_eq!(None, base.tail_for(&StrictPath::new("")));
        }

        #[test]
        fn can_determine_case_insensitive_tail_for() {
            let base = StrictPath::new("C:/Users/Alice/Documents/Game/save.dat");

            assert_eq!(
                Some(vec!["Game".to_string(), "save.dat".to_string()]),
                base.case_insensitive_tail_for(&StrictPath::new("c:/users/alice/documents")),
            );
            assert_eq!(None, base.case_insensitive_tail_for(&StrictPath::new("D:/Users/Alice")));
            assert_eq!(None, base.case_insensitive_tail_for(&StrictPath::new("C:/Users/Bob")));
        }

        #[test]
        fn get_and_set_mtime_zip() {
            let tmp = tempfile::tempdir().unwrap();
            let file = StrictPath::from(tmp.path().join("save.dat"));
            file.write_with_content("data").unwrap();

            // Pre-1980 timestamps clamp to zip::DateTime::default() (1980-01-01 00:00:00).
            let pre_1980 = chrono::DateTime::<chrono::Utc>::from_naive_utc_and_offset(
                chrono::NaiveDate::from_ymd_opt(1975, 6, 15)
                    .unwrap()
                    .and_hms_opt(12, 0, 0)
                    .unwrap(),
                chrono::Utc,
            );
            file.set_mtime(pre_1980.into()).unwrap();
            assert_eq!(zip::DateTime::default(), file.get_mtime_zip().unwrap());

            // UTC round-trip (even second for 2-second DOS precision).
            let expected_zip = zip::DateTime::from_date_and_time(2024, 6, 15, 14, 30, 22).unwrap();
            file.set_mtime_zip(expected_zip).unwrap();
            assert_eq!(expected_zip, file.get_mtime_zip().unwrap());

            let expected_utc = chrono::DateTime::<chrono::Utc>::from_naive_utc_and_offset(
                chrono::NaiveDate::from_ymd_opt(2024, 6, 15)
                    .unwrap()
                    .and_hms_opt(14, 30, 22)
                    .unwrap(),
                chrono::Utc,
            );
            assert_eq!(std::time::SystemTime::from(expected_utc), file.get_mtime().unwrap(),);

            // Invalid zip::DateTime returns InvalidTimestamp (bad date and bad time).
            let invalid_date = unsafe { zip::DateTime::from_msdos_unchecked(0, 0) };
            assert!(matches!(
                file.set_mtime_zip(invalid_date),
                Err(SetFileTimeError::InvalidTimestamp)
            ));
            let invalid_time = unsafe { zip::DateTime::from_msdos_unchecked((1 << 5) | 1, 25 << 11) };
            assert!(matches!(
                file.set_mtime_zip(invalid_time),
                Err(SetFileTimeError::InvalidTimestamp)
            ));

            // Missing file returns Write error.
            let missing = StrictPath::from(tmp.path().join("missing.dat"));
            assert!(matches!(
                missing.set_mtime_zip(expected_zip),
                Err(SetFileTimeError::Write(_))
            ));
        }

        #[test]
        fn copy_to_and_copy_to_path_handle_parent_dirs_readonly_and_mtime() {
            let tmp = tempfile::tempdir().unwrap();
            let source = StrictPath::from(tmp.path().join("source.txt"));
            source.write_with_content("hello world").unwrap();

            // Direct copy_to returns byte count and copies content.
            let direct_target = StrictPath::from(tmp.path().join("direct.txt"));
            assert_eq!(11, source.copy_to(&direct_target).unwrap());
            assert_eq!(Some("hello world".to_string()), direct_target.read());
            assert!(
                StrictPath::from(tmp.path().join("missing.txt"))
                    .copy_to(&direct_target)
                    .is_err()
            );

            // Set a distinct historical mtime on source.
            let mtime = zip::DateTime::from_date_and_time(2022, 3, 4, 5, 6, 8).unwrap();
            source.set_mtime_zip(mtime).unwrap();

            // copy_to_path creates missing parent directories and preserves mtime.
            let nested_target = StrictPath::from(tmp.path().join("nested/sub/target.txt"));
            source.copy_to_path("test", &nested_target).unwrap();
            assert_eq!(Some("hello world".to_string()), nested_target.read());
            assert_eq!(mtime, nested_target.get_mtime_zip().unwrap());

            // copy_to_path overwrites a read-only target and leaves it writable even when source is read-only.
            let ro_target = StrictPath::from(tmp.path().join("readonly-target.txt"));
            ro_target.write_with_content("old").unwrap();
            let mut target_perms = ro_target.metadata().unwrap().permissions();
            target_perms.set_readonly(true);
            std::fs::set_permissions(ro_target.as_std_path_buf().unwrap(), target_perms).unwrap();

            let mut source_perms = source.metadata().unwrap().permissions();
            source_perms.set_readonly(true);
            std::fs::set_permissions(source.as_std_path_buf().unwrap(), source_perms).unwrap();

            source.copy_to_path("test", &ro_target).unwrap();
            assert_eq!(Some("hello world".to_string()), ro_target.read());
            assert!(!ro_target.metadata().unwrap().permissions().readonly());
            assert_eq!(mtime, ro_target.get_mtime_zip().unwrap());

            // Restore write permission on source so TempDir cleanup succeeds on Windows.
            source.unset_readonly().unwrap();
        }

        #[test]
        fn globbable_escapes_metacharacters_and_simplifies_drives() {
            assert_eq!("", StrictPath::new("").globbable());
            assert_eq!(
                "/foo/[[]bar[]]/a[*]b[?][{]c[}]",
                StrictPath::new("/foo/[bar]/a*b?{c}").globbable(),
            );
            assert_eq!(
                "C:/games/[[]1[]]/a[*]b",
                StrictPath::new(r"C:\games\[1]\a*b").globbable(),
            );
            assert_eq!("C:/foo/[[]bar[]]", StrictPath::new(r"\\?\C:\foo\[bar]").globbable(),);
            assert_eq!(
                r"\\server\share/foo/[[]bar[]]",
                StrictPath::new(r"\\?\UNC\server\share\foo\[bar]").globbable(),
            );
            assert_eq!("foo/[[]bar[]]", StrictPath::new("foo/[bar]").globbable(),);
        }

        #[test]
        fn unescaped_glob_only_decodes_literal_escapes() {
            for path in [
                r"C:\Games\[Demo]\save [1].ini",
                "/saves/[slot]/a*?.ini",
                "/saves/[[]",
                "/saves/[slot]/{a}.ini",
            ] {
                let escaped_globetter = globetter::Pattern::escape(path);
                assert_eq!(path, StrictPath::new(&escaped_globetter).unescaped_glob().raw());

                let escaped_globset = globset::escape(path);
                assert_eq!(path, StrictPath::new(&escaped_globset).unescaped_glob().raw());
            }
            for pattern in [
                "saves/[ab].ini",
                "saves/[1].ini",
                "saves/[[]slot[]]/*.ini",
                "saves/[{]a,b[}]/*.ini",
            ] {
                assert_eq!(pattern, StrictPath::new(pattern).unescaped_glob().raw());
            }
        }

        #[test]
        fn glob_case_sensitive_handles_empty_invalid_metacharacters_and_case() {
            assert_eq!(Vec::<StrictPath>::new(), StrictPath::new("").glob_case_sensitive(true));
            assert_eq!(
                Vec::<StrictPath>::new(),
                StrictPath::new("   ").glob_case_sensitive(false)
            );

            let tmp = tempfile::tempdir().unwrap();
            let dir = StrictPath::from(tmp.path()).interpreted().unwrap();
            dir.joined("Alpha.txt").write_with_content("a").unwrap();
            dir.joined("beta.txt").write_with_content("b").unwrap();

            // Invalid glob pattern returns empty vec instead of panicking.
            assert_eq!(
                Vec::<StrictPath>::new(),
                dir.joined("[unclosed").glob_case_sensitive(true)
            );

            // Wildcard matching finds both files.
            let mut all_txt: Vec<_> = dir
                .joined("*.txt")
                .glob_case_sensitive(true)
                .into_iter()
                .filter_map(|p| p.leaf())
                .collect();
            all_txt.sort();
            assert_eq!(vec!["Alpha.txt".to_string(), "beta.txt".to_string()], all_txt);

            // Case-sensitive wildcard excludes mismatched case; case-insensitive includes it.
            assert_eq!(Vec::<StrictPath>::new(), dir.joined("a*.txt").glob_case_sensitive(true));
            assert_eq!(
                vec!["Alpha.txt".to_string()],
                dir.joined("a*.txt")
                    .glob_case_sensitive(false)
                    .into_iter()
                    .filter_map(|p| p.leaf())
                    .collect::<Vec<_>>(),
            );
            assert_eq!(
                vec!["Alpha.txt".to_string()],
                dir.joined("A*.txt")
                    .glob_case_sensitive(true)
                    .into_iter()
                    .filter_map(|p| p.leaf())
                    .collect::<Vec<_>>(),
            );

            // Escaped metacharacters via globbable() match literal bracketed directory names.
            let special_dir = dir.joined("[special]");
            special_dir.create_dirs().unwrap();
            special_dir.joined("save.txt").write_with_content("ok").unwrap();
            let matched: Vec<_> = StrictPath::new(special_dir.globbable())
                .joined("*.txt")
                .glob_case_sensitive(false)
                .into_iter()
                .filter_map(|p| p.leaf())
                .collect();
            assert_eq!(vec!["save.txt".to_string()], matched);
        }

        #[test]
        fn try_same_content_and_try_sha1_handle_empty_and_multichunk_files() {
            use sha1::Digest;

            let tmp = tempfile::tempdir().unwrap();
            let empty_a = StrictPath::from(tmp.path().join("empty_a.bin"));
            let empty_b = StrictPath::from(tmp.path().join("empty_b.bin"));
            empty_a.write_with_content("").unwrap();
            empty_b.write_with_content("").unwrap();

            assert!(empty_a.try_same_content(&empty_b).unwrap());
            assert_eq!("da39a3ee5e6b4b0d3255bfef95601890afd80709", empty_a.try_sha1().unwrap());

            let missing = StrictPath::from(tmp.path().join("missing.bin"));
            assert!(missing.try_sha1().is_err());
            assert_eq!("", missing.sha1());

            // Multi-chunk (> 2048 B) files exercise multiple 1024-byte buffer reads.
            let data = vec![b'x'; 3000];
            let mut modified = data.clone();
            modified[2500] = b'y';

            let big_a = StrictPath::from(tmp.path().join("big_a.bin"));
            let big_b = StrictPath::from(tmp.path().join("big_b.bin"));
            let big_diff = StrictPath::from(tmp.path().join("big_diff.bin"));
            let big_short = StrictPath::from(tmp.path().join("big_short.bin"));

            std::fs::write(big_a.as_std_path_buf().unwrap(), &data).unwrap();
            std::fs::write(big_b.as_std_path_buf().unwrap(), &data).unwrap();
            std::fs::write(big_diff.as_std_path_buf().unwrap(), &modified).unwrap();
            std::fs::write(big_short.as_std_path_buf().unwrap(), &data[..2500]).unwrap();

            assert!(big_a.try_same_content(&big_b).unwrap());
            assert!(!big_a.try_same_content(&big_diff).unwrap());
            assert!(!big_a.try_same_content(&big_short).unwrap());
            assert!(!empty_a.try_same_content(&big_a).unwrap());

            let expected_sha1 = format!("{:x}", sha1::Sha1::digest(&data));
            assert_eq!(expected_sha1, big_a.try_sha1().unwrap());
        }

        #[test]
        fn rebase_updates_basis_and_invalidates_cache() {
            let tmp = tempfile::tempdir().unwrap();
            let dir1 = StrictPath::from(tmp.path().join("dir1"));
            let dir2 = StrictPath::from(tmp.path().join("dir2"));
            dir1.create_dirs().unwrap();
            dir2.create_dirs().unwrap();
            dir1.joined("file.txt").write_with_content("one").unwrap();
            dir2.joined("file.txt").write_with_content("two").unwrap();

            let mut path = StrictPath::relative("file.txt", Some(dir1.render()));
            assert_eq!(dir1.joined("file.txt").interpret().unwrap(), path.interpret().unwrap());
            assert_eq!(Some("one".to_string()), path.read());

            path.rebase(&dir2);
            assert_eq!(dir2.joined("file.txt").render(), path.render());
            assert_eq!(dir2.joined("file.txt").interpret().unwrap(), path.interpret().unwrap());
            assert_eq!(Some("two".to_string()), path.read());

            let mut unbased = StrictPath::new("file.txt");
            unbased.rebase(&dir1);
            assert_eq!(Some("one".to_string()), unbased.read());
        }

        #[test]
        fn move_to_overwrites_readonly_target() {
            let tmp = tempfile::tempdir().unwrap();
            let src = StrictPath::from(tmp.path().join("src.txt"));
            let dst = StrictPath::from(tmp.path().join("dst.txt"));
            src.write_with_content("new").unwrap();
            dst.write_with_content("old").unwrap();

            let mut perms = dst.metadata().unwrap().permissions();
            perms.set_readonly(true);
            std::fs::set_permissions(dst.as_std_path_buf().unwrap(), perms).unwrap();

            src.move_to(&dst).unwrap();
            assert!(!src.exists());
            assert_eq!(Some("new".to_string()), dst.read());
        }

        #[test]
        fn remove_handles_file_dir_and_missing() {
            let tmp = tempfile::tempdir().unwrap();

            let file = StrictPath::from(tmp.path().join("file.txt"));
            file.write_with_content("hello").unwrap();
            assert!(file.is_file());
            file.remove().unwrap();
            assert!(!file.exists());

            let dir = StrictPath::from(tmp.path().join("dir"));
            dir.joined("nested").create_dirs().unwrap();
            dir.joined("nested/file.txt").write_with_content("hello").unwrap();
            assert!(dir.is_dir());
            dir.remove().unwrap();
            assert!(!dir.exists());

            let missing = StrictPath::from(tmp.path().join("does-not-exist"));
            missing.remove().unwrap();

            #[cfg(unix)]
            {
                let target_file = tmp.path().join("target.txt");
                std::fs::write(&target_file, b"keep-file").unwrap();
                let link_file = tmp.path().join("link-to-file");
                std::os::unix::fs::symlink(&target_file, &link_file).unwrap();
                StrictPath::from(link_file.as_path()).remove().unwrap();
                assert!(std::fs::symlink_metadata(&link_file).is_err());
                assert_eq!(b"keep-file", std::fs::read(&target_file).unwrap().as_slice());

                let target_dir = tmp.path().join("target-dir");
                std::fs::create_dir_all(&target_dir).unwrap();
                std::fs::write(target_dir.join("inside.txt"), b"keep-dir").unwrap();
                let link_dir = tmp.path().join("link-to-dir");
                std::os::unix::fs::symlink(&target_dir, &link_dir).unwrap();
                StrictPath::from(link_dir.as_path()).remove().unwrap();
                assert!(std::fs::symlink_metadata(&link_dir).is_err());
                assert_eq!(
                    b"keep-dir",
                    std::fs::read(target_dir.join("inside.txt")).unwrap().as_slice()
                );

                let broken_link = tmp.path().join("broken-link");
                std::os::unix::fs::symlink(tmp.path().join("nonexistent"), &broken_link).unwrap();
                StrictPath::from(broken_link.as_path()).remove().unwrap();
                assert!(std::fs::symlink_metadata(&broken_link).is_err());
            }

            #[cfg(target_os = "windows")]
            {
                let target_dir = tmp.path().join("target-dir");
                std::fs::create_dir_all(&target_dir).unwrap();
                std::fs::write(target_dir.join("inside.txt"), b"keep-dir").unwrap();
                let junction = tmp.path().join("junction-dir");
                let status = std::process::Command::new("cmd")
                    .args(["/C", "mklink", "/J"])
                    .arg(&junction)
                    .arg(&target_dir)
                    .status()
                    .unwrap();
                assert!(status.success());
                StrictPath::from(junction.as_path()).remove().unwrap();
                assert!(std::fs::symlink_metadata(&junction).is_err());
                assert_eq!(
                    b"keep-dir",
                    std::fs::read(target_dir.join("inside.txt")).unwrap().as_slice()
                );
            }
        }

        #[test]
        fn suffix_for() {
            assert_eq!(
                Some("bar/baz".to_string()),
                StrictPath::new("/foo").suffix_for(&StrictPath::new("/foo/bar/baz")),
            );
            assert_eq!(
                Some("foo/bar".to_string()),
                StrictPath::new("/").suffix_for(&StrictPath::new("/foo/bar")),
            );
            assert_eq!(
                Some("bar/baz".to_string()),
                StrictPath::new("C:/foo").suffix_for(&StrictPath::new(r"C:\foo\bar\baz")),
            );
            assert_eq!(None, StrictPath::new("/foo").suffix_for(&StrictPath::new("/foo")));
            assert_eq!(
                None,
                StrictPath::new("/foo").suffix_for(&StrictPath::new("/foobar/baz")),
            );
            assert_eq!(
                None,
                StrictPath::new("C:/foo").suffix_for(&StrictPath::new("D:/foo/bar")),
            );
        }

        #[test]
        fn unset_readonly_clears_file_and_ignores_dir_or_missing() {
            let tmp = tempfile::tempdir().unwrap();

            let file = StrictPath::from(tmp.path().join("ro.txt"));
            file.write_with_content("hello").unwrap();
            let mut perms = file.metadata().unwrap().permissions();
            perms.set_readonly(true);
            std::fs::set_permissions(file.as_std_path_buf().unwrap(), perms).unwrap();
            assert!(file.metadata().unwrap().permissions().readonly());

            file.unset_readonly().unwrap();
            assert!(!file.metadata().unwrap().permissions().readonly());

            // Calling again on an already-writable file is a no-op.
            file.unset_readonly().unwrap();
            assert!(!file.metadata().unwrap().permissions().readonly());

            // Directory and missing paths succeed as no-ops.
            let dir = StrictPath::from(tmp.path().join("subdir"));
            dir.create_dirs().unwrap();
            dir.unset_readonly().unwrap();

            let missing = StrictPath::from(tmp.path().join("missing.txt"));
            missing.unset_readonly().unwrap();
        }

        #[test]
        fn checks_if_raw_path_is_relative() {
            for relative in ["", ".", "..", "./foo", "../foo", r".\foo", r"..\foo", "./", "../"] {
                assert!(is_raw_path_relative(relative), "expected relative: {relative:?}");
            }
            for non_relative in ["foo", "foo/bar", "/foo", "C:/foo", r"C:\foo", ".hidden", "..hidden"] {
                assert!(
                    !is_raw_path_relative(non_relative),
                    "expected non-relative: {non_relative:?}"
                );
            }
        }
    }

    mod strict_path_display_and_access {
        use super::*;

        use pretty_assertions::assert_eq;

        fn analysis(drive: Drive) -> Analysis {
            Analysis {
                drive: Some(drive),
                parts: vec!["foo".to_string(), "bar".to_string()],
            }
        }

        fn analysis_3(drive: Drive) -> Analysis {
            Analysis {
                drive: Some(drive),
                parts: vec!["foo".to_string(), "bar".to_string(), "baz".to_string()],
            }
        }

        #[test]
        fn linux_style() {
            let path = StrictPath::from("/foo/bar");

            assert_eq!(analysis(Drive::Root), path.analyze());
            assert_eq!("/foo/bar", path.display());
            assert_eq!(Err(StrictPathError::Unsupported), path.access_windows());
            assert_eq!(Ok("/foo/bar".to_string()), path.access_nonwindows());
        }

        #[test]
        fn windows_style_verbatim() {
            let path = StrictPath::from(r"\\?\share\foo\bar");

            assert_eq!(analysis(Drive::Windows(r"\\?\share".to_string())), path.analyze());
            assert_eq!(r"\\?\share/foo/bar", path.display());
            assert_eq!(Ok(r"\\?\share\foo\bar".to_string()), path.access_windows());
            assert_eq!(Err(StrictPathError::Unsupported), path.access_nonwindows());
        }

        #[test]
        fn windows_style_verbatim_with_forward_slash() {
            let path = StrictPath::from(r"\\?\share/foo\bar/baz");

            assert_eq!(analysis_3(Drive::Windows(r"\\?\share".to_string())), path.analyze());
            assert_eq!(r"\\?\share/foo/bar/baz", path.display());
            assert_eq!(Ok(r"\\?\share\foo\bar\baz".to_string()), path.access_windows());
            assert_eq!(Err(StrictPathError::Unsupported), path.access_nonwindows());
        }

        #[test]
        fn windows_style_verbatim_unc() {
            let path = StrictPath::from(r"\\?\UNC\server\share\foo\bar");

            assert_eq!(
                analysis(Drive::Windows(r"\\?\UNC\server\share".to_string())),
                path.analyze()
            );
            assert_eq!(r"\\?\UNC\server\share/foo/bar", path.display());
            assert_eq!(Ok(r"\\?\UNC\server\share\foo\bar".to_string()), path.access_windows());
            assert_eq!(Err(StrictPathError::Unsupported), path.access_nonwindows());
        }

        #[test]
        fn windows_style_verbatim_unc_with_forward_slash() {
            let path = StrictPath::from(r"\\?\UNC\server\share/foo\bar/baz");

            assert_eq!(
                analysis_3(Drive::Windows(r"\\?\UNC\server\share".to_string())),
                path.analyze()
            );
            assert_eq!(r"\\?\UNC\server\share/foo/bar/baz", path.display());
            assert_eq!(
                Ok(r"\\?\UNC\server\share\foo\bar\baz".to_string()),
                path.access_windows()
            );
            assert_eq!(Err(StrictPathError::Unsupported), path.access_nonwindows());

            let joined = StrictPath::from(r"\\?\UNC\server\share")
                .joined("foo")
                .joined(r"bar\baz");
            assert_eq!(
                analysis_3(Drive::Windows(r"\\?\UNC\server\share".to_string())),
                joined.analyze()
            );
            assert_eq!(
                Some((r"\\?\UNC\server\share".to_string(), "foo/bar/baz".to_string())),
                joined.split_drive()
            );
            assert_eq!(r"\\server\share/foo/bar/baz", joined.globbable());
        }

        #[test]
        fn windows_style_verbatim_unc_dot_segments() {
            let joined = StrictPath::from(r"\\?\UNC\server\share\dir").joined(".");
            assert_eq!(r"\\?\UNC\server\share\dir\.", joined.raw());
            assert_eq!(Ok(r"\\?\UNC\server\share\dir".to_string()), joined.access_windows());
            #[cfg(windows)]
            assert_eq!(Ok(r"\\?\UNC\server\share\dir".to_string()), joined.interpret());

            let mixed = StrictPath::from(r"\\?\UNC\server\share/dir/./sub/../other/.");
            assert_eq!(
                Ok(r"\\?\UNC\server\share\dir\other".to_string()),
                mixed.access_windows()
            );

            let above_root = StrictPath::from(r"\\?\UNC\server\share/dir/../../..");
            assert_eq!(
                Analysis {
                    drive: Some(Drive::Windows(r"\\?\UNC\server\share".to_string())),
                    parts: vec![],
                },
                above_root.analyze()
            );
            assert_eq!(Ok(r"\\?\UNC\server\share\".to_string()), above_root.access_windows());
        }

        #[test]
        fn windows_style_verbatim_disk() {
            let path = StrictPath::from(r"\\?\C:\foo\bar");

            assert_eq!(analysis(Drive::Windows(r"C:".to_string())), path.analyze());
            assert_eq!(r"C:/foo/bar", path.display());
            assert_eq!(Ok(r"C:\foo\bar".to_string()), path.access_windows());
            assert_eq!(Err(StrictPathError::Unsupported), path.access_nonwindows());
        }

        #[test]
        fn windows_style_verbatim_disk_with_forward_slash() {
            let path = StrictPath::from(r"\\?\C:/foo\bar/baz");

            assert_eq!(analysis_3(Drive::Windows(r"C:".to_string())), path.analyze());
            assert_eq!(r"C:/foo/bar/baz", path.display());
            assert_eq!(Ok(r"C:\foo\bar\baz".to_string()), path.access_windows());
            assert_eq!(Err(StrictPathError::Unsupported), path.access_nonwindows());
        }

        #[test]
        fn windows_style_device_ns() {
            let path = StrictPath::from(r"\\.\COM42\foo\bar");

            assert_eq!(analysis(Drive::Windows(r"\\.\COM42".to_string())), path.analyze());
            assert_eq!(r"\\.\COM42/foo/bar", path.display());
            assert_eq!(Ok(r"\\.\COM42\foo\bar".to_string()), path.access_windows());
            assert_eq!(Err(StrictPathError::Unsupported), path.access_nonwindows());
        }

        #[test]
        fn windows_style_device_ns_with_forward_slash() {
            let path = StrictPath::from(r"\\.\COM42/foo\bar/baz");

            assert_eq!(analysis_3(Drive::Windows(r"\\.\COM42".to_string())), path.analyze());
            assert_eq!(r"\\.\COM42/foo/bar/baz", path.display());
            assert_eq!(Ok(r"\\.\COM42\foo\bar\baz".to_string()), path.access_windows());
            assert_eq!(Err(StrictPathError::Unsupported), path.access_nonwindows());
        }

        #[test]
        fn windows_style_unc() {
            let path = StrictPath::from(r"\\server\share\foo\bar");

            assert_eq!(analysis(Drive::Windows(r"\\server\share".to_string())), path.analyze());
            assert_eq!(r"\\server\share/foo/bar", path.display());
            assert_eq!(Ok(r"\\server\share\foo\bar".to_string()), path.access_windows());
            assert_eq!(Err(StrictPathError::Unsupported), path.access_nonwindows());
        }

        #[test]
        fn windows_style_unc_with_forward_slash() {
            let path = StrictPath::from(r"\\server\share/foo\bar/baz");

            assert_eq!(
                analysis_3(Drive::Windows(r"\\server\share".to_string())),
                path.analyze()
            );
            assert_eq!(r"\\server\share/foo/bar/baz", path.display());
            assert_eq!(Ok(r"\\server\share\foo\bar\baz".to_string()), path.access_windows());
            assert_eq!(Err(StrictPathError::Unsupported), path.access_nonwindows());
        }

        #[test]
        fn windows_style_disk() {
            let path = StrictPath::from(r"C:\foo\bar");

            assert_eq!(analysis(Drive::Windows(r"C:".to_string())), path.analyze());
            assert_eq!(r"C:/foo/bar", path.display());
            assert_eq!(Ok(r"C:\foo\bar".to_string()), path.access_windows());
            assert_eq!(Err(StrictPathError::Unsupported), path.access_nonwindows());
        }

        #[test]
        fn windows_style_disk_with_forward_slash() {
            let path = StrictPath::from(r"C:/foo\bar/baz");

            assert_eq!(analysis_3(Drive::Windows(r"C:".to_string())), path.analyze());
            assert_eq!(r"C:/foo/bar/baz", path.display());
            assert_eq!(Ok(r"C:\foo\bar\baz".to_string()), path.access_windows());
            assert_eq!(Err(StrictPathError::Unsupported), path.access_nonwindows());
        }

        #[test]
        fn relative_plain() {
            let path = StrictPath::from("foo");
            assert_eq!(Analysis::new(None, vec!["foo".to_string()]), path.analyze());
            assert_eq!("foo".to_string(), path.display());
            assert_eq!(Err(StrictPathError::Relative), path.access_windows());
            assert_eq!(Err(StrictPathError::Relative), path.access_nonwindows());

            let path = StrictPath::relative("foo".to_string(), Some("/tmp".to_string()));
            assert_eq!(
                Analysis::new(Some(Drive::Root), vec!["tmp".to_string(), "foo".to_string()]),
                path.analyze()
            );
            assert_eq!("/tmp/foo".to_string(), path.display());
            assert_eq!(Err(StrictPathError::Unsupported), path.access_windows());
            assert_eq!(Ok("/tmp/foo".to_string()), path.access_nonwindows());

            let path = StrictPath::relative("foo".to_string(), Some("C:/tmp".to_string()));
            assert_eq!(
                Analysis::new(
                    Some(Drive::Windows("C:".to_string())),
                    vec!["tmp".to_string(), "foo".to_string()]
                ),
                path.analyze()
            );
            assert_eq!("C:/tmp/foo".to_string(), path.display());
            assert_eq!(Ok(r"C:\tmp\foo".to_string()), path.access_windows());
            assert_eq!(Err(StrictPathError::Unsupported), path.access_nonwindows());
        }

        #[test]
        fn relative_single_dot() {
            let path = StrictPath::from("./foo");
            assert_eq!(Analysis::new(None, vec!["foo".to_string()]), path.analyze());
            assert_eq!("foo".to_string(), path.display());
            assert_eq!(Err(StrictPathError::Relative), path.access_windows());
            assert_eq!(Err(StrictPathError::Relative), path.access_nonwindows());

            let path = StrictPath::relative("./foo".to_string(), Some("/tmp".to_string()));
            assert_eq!(
                Analysis::new(Some(Drive::Root), vec!["tmp".to_string(), "foo".to_string()]),
                path.analyze()
            );
            assert_eq!("/tmp/foo".to_string(), path.display());
            assert_eq!(Err(StrictPathError::Unsupported), path.access_windows());
            assert_eq!(Ok("/tmp/foo".to_string()), path.access_nonwindows());

            let path = StrictPath::relative("./foo".to_string(), Some("C:/tmp".to_string()));
            assert_eq!(
                Analysis::new(
                    Some(Drive::Windows("C:".to_string())),
                    vec!["tmp".to_string(), "foo".to_string()]
                ),
                path.analyze()
            );
            assert_eq!("C:/tmp/foo".to_string(), path.display());
            assert_eq!(Ok(r"C:\tmp\foo".to_string()), path.access_windows());
            assert_eq!(Err(StrictPathError::Unsupported), path.access_nonwindows());
        }

        #[test]
        fn relative_double_dot() {
            let path = StrictPath::from("../foo");
            assert_eq!(Analysis::new(None, vec!["foo".to_string()]), path.analyze());
            assert_eq!("foo".to_string(), path.display());
            assert_eq!(Err(StrictPathError::Relative), path.access_windows());
            assert_eq!(Err(StrictPathError::Relative), path.access_nonwindows());

            let path = StrictPath::relative("../foo".to_string(), Some("/tmp/bar".to_string()));
            assert_eq!(
                Analysis::new(Some(Drive::Root), vec!["tmp".to_string(), "foo".to_string()]),
                path.analyze()
            );
            assert_eq!("/tmp/foo".to_string(), path.display());
            assert_eq!(Err(StrictPathError::Unsupported), path.access_windows());
            assert_eq!(Ok("/tmp/foo".to_string()), path.access_nonwindows());

            let path = StrictPath::relative("../foo".to_string(), Some("C:/tmp/bar".to_string()));
            assert_eq!(
                Analysis::new(
                    Some(Drive::Windows("C:".to_string())),
                    vec!["tmp".to_string(), "foo".to_string()]
                ),
                path.analyze()
            );
            assert_eq!("C:/tmp/foo".to_string(), path.display());
            assert_eq!(Ok(r"C:\tmp\foo".to_string()), path.access_windows());
            assert_eq!(Err(StrictPathError::Unsupported), path.access_nonwindows());
        }

        #[test]
        fn is_absolute_ignores_surrounding_whitespace() {
            // Every other method derives its typed path from the trimmed raw
            // string, so is_absolute must trim too. A leading space should not
            // make an otherwise absolute path report as relative.
            assert!(StrictPath::new("/foo/bar").is_absolute());
            assert!(StrictPath::new(" /foo/bar").is_absolute());
            assert!(StrictPath::new("C:/foo").is_absolute());
            assert!(StrictPath::new(" C:/foo").is_absolute());
            assert!(!StrictPath::new("foo/bar").is_absolute());
            assert!(!StrictPath::new(" foo/bar").is_absolute());

            // The leading-space path is treated as absolute everywhere else, so
            // is_absolute has to agree.
            assert_eq!(
                Analysis::new(Some(Drive::Root), vec!["foo".to_string(), "bar".to_string()]),
                StrictPath::new(" /foo/bar").analyze()
            );
        }

        #[test]
        fn windows_drive_relative_paths_are_not_rooted() {
            let path = StrictPath::new(r"d:foo\bar");
            assert!(!path.is_absolute());
            assert_eq!(
                Analysis::new(
                    Some(Drive::WindowsRelative("D:".to_string())),
                    vec!["foo".to_string(), "bar".to_string()]
                ),
                path.analyze()
            );
            assert_eq!("D:foo/bar", path.display());
            assert_eq!("D:foo/[[]bar[]]", StrictPath::new(r"d:foo\[bar]").globbable());
            assert_eq!(None, path.split_drive());
            assert_eq!(Some(StrictPath::new("D:foo")), path.parent());
            assert_eq!(Err(StrictPathError::Unsupported), path.access_windows());
            assert_eq!(Err(StrictPathError::Unsupported), path.access_nonwindows());
            assert!(!StrictPath::new("D:/").is_prefix_of(&path));
            assert!(StrictPath::new("D:foo").is_prefix_of(&path));
            assert_eq!(Some("bar".to_string()), StrictPath::new("D:foo").suffix_for(&path));
            assert_eq!(Some("foo/bar".to_string()), StrictPath::new("D:.").suffix_for(&path));

            let with_basis = StrictPath::relative(r"D:foo\bar", Some("C:/tmp"));
            assert_eq!(Err(StrictPathError::Unsupported), with_basis.access_windows());

            let popped_empty = StrictPath::new(r"D:foo\..");
            assert!(!popped_empty.is_absolute());
            assert_eq!(
                Analysis::new(Some(Drive::WindowsRelative("D:".to_string())), vec![]),
                popped_empty.analyze()
            );
            assert_eq!("D:.", popped_empty.display());
            assert_eq!("D:.", popped_empty.globbable());
            assert_eq!(None, popped_empty.split_drive());
            assert_eq!(None, popped_empty.parent());
            assert_eq!(Err(StrictPathError::Unsupported), popped_empty.access_windows());
            assert_eq!(
                Err(StrictPathError::Unsupported),
                StrictPath::relative(r"D:foo\..", Some("C:/tmp")).access_windows()
            );

            let dot = StrictPath::new(r"D:.\foo");
            assert!(!dot.is_absolute());
            assert_eq!("D:foo", dot.display());
            assert_eq!(None, dot.split_drive());
            assert_eq!(Err(StrictPathError::Unsupported), dot.access_windows());

            let dotdot = StrictPath::new(r"D:..\foo");
            assert!(!dotdot.is_absolute());
            assert_eq!("D:foo", dotdot.display());
            assert_eq!(None, dotdot.split_drive());
            assert_eq!(Err(StrictPathError::Unsupported), dotdot.access_windows());

            if let Ok(cwd) = StrictPath::cwd()
                && let Some((drive, _)) = cwd.split_drive()
                && !drive.is_empty()
            {
                assert_eq!(
                    Vec::<StrictPath>::new(),
                    StrictPath::new(format!("{drive}Cargo.toml")).glob_case_sensitive(false)
                );
            }

            assert!(StrictPath::new("D:").is_absolute());
            assert!(StrictPath::new("D:/").is_absolute());
            assert!(StrictPath::new(r"D:\").is_absolute());
            assert!(StrictPath::new(r"\\server\share").is_absolute());
            assert!(StrictPath::new(r"\\?\C:\foo").is_absolute());
            assert!(StrictPath::new(r"\\?\C:/foo").is_absolute());
        }

        #[test]
        fn tilde() {
            let path = StrictPath::new("~".to_owned());
            assert_eq!(Ok(home()), path.access());
        }

        #[test]
        fn empty() {
            let path = StrictPath::from("");
            assert_eq!(Analysis::new(None, vec![]), path.analyze());
            assert_eq!("".to_string(), path.display());
            assert_eq!(Err(StrictPathError::Empty), path.access_windows());
            assert_eq!(Err(StrictPathError::Empty), path.access_nonwindows());
        }

        #[test]
        fn extra_slashes() {
            let path = StrictPath::from(r"///foo\\bar/\baz");
            assert_eq!(
                Analysis::new(
                    Some(Drive::Root),
                    vec!["foo".to_string(), "bar".to_string(), "baz".to_string()]
                ),
                path.analyze()
            );
        }

        #[test]
        fn mixed_style() {
            let path = StrictPath::from(r"/foo\bar");
            assert_eq!(
                Analysis::new(Some(Drive::Root), vec!["foo".to_string(), "bar".to_string()]),
                path.analyze()
            );
        }

        #[test]
        fn linux_root_variations() {
            let path = StrictPath::from("/");

            assert_eq!(Analysis::new(Some(Drive::Root), vec![]), path.analyze());
            assert_eq!("/", path.display());
            assert_eq!(Err(StrictPathError::Unsupported), path.access_windows());
            assert_eq!(Ok("/".to_string()), path.access_nonwindows());

            let path = StrictPath::from(r"\");

            assert_eq!(Analysis::new(Some(Drive::Root), vec![]), path.analyze());
            assert_eq!("/", path.display());
            assert_eq!(Err(StrictPathError::Unsupported), path.access_windows());
            assert_eq!(Ok("/".to_string()), path.access_nonwindows());
        }

        #[test]
        fn windows_root_variations() {
            macro_rules! check {
                ($input:expr, $output:expr) => {
                    let path = StrictPath::from($input);
                    assert_eq!(
                        Analysis::new(Some(Drive::Windows($output.to_string())), vec![]),
                        path.analyze()
                    );
                };
            }

            // Verbatim
            check!(r"\\?\share", r"\\?\share");
            check!(r"//?/share", r"\\?\share");

            // Verbatim UNC
            check!(r"\\?\UNC\server\share", r"\\?\UNC\server\share");
            // TODO: Fix or remove this case?
            // check!(r"//?/UNC/server/share", r"\\?\UNC\server\share");

            // Verbatim disk
            check!(r"\\?\C:", r"C:");
            check!(r"\\?\C:\", r"C:");
            check!(r"//?/C:", r"C:");
            check!(r"//?/C:/", r"C:");

            // Device NS
            check!(r"\\.\COM42", r"\\.\COM42");
            check!(r"//./COM42", r"\\.\COM42");

            // UNC
            check!(r"\\server\share", r"\\server\share");
            check!(r"//server/share", r"\\server\share");

            // Disk
            check!(r"C:", r"C:");
            check!(r"C:\", r"C:");
            check!(r"C:/", r"C:");
        }

        #[test]
        fn parent_of_a_root_is_none() {
            // A Unix root has no parent, and a bare Windows drive root should
            // behave the same instead of reporting itself (as "C:/") as its parent.
            assert_eq!(None, StrictPath::new("/".to_string()).parent());
            assert_eq!(None, StrictPath::new("C:".to_string()).parent());
            assert_eq!(None, StrictPath::new("C:/".to_string()).parent());

            // A non-root path still has the expected parent.
            assert_eq!(
                Some(StrictPath::new("C:/foo".to_string())),
                StrictPath::new("C:/foo/bar".to_string()).parent()
            );
        }

        #[test]
        fn leaf_lexical_returns_final_component_cross_platform() {
            assert_eq!(Some(s("pfx")), StrictPath::new("/home/deck/prefix/pfx").leaf_lexical());
            assert_eq!(Some(s("pfx")), StrictPath::new("/home/deck/prefix/pfx/").leaf_lexical());
            assert_eq!(
                Some(s("pfx")),
                StrictPath::new("/home/deck/prefix/other/../pfx").leaf_lexical()
            );
            assert_eq!(
                Some(s("save.dat")),
                StrictPath::new(r"C:\Users\Alice\save.dat").leaf_lexical()
            );
            assert_eq!(None, StrictPath::new("/").leaf_lexical());
            assert_eq!(None, StrictPath::new("C:").leaf_lexical());
            assert_eq!(None, StrictPath::new("C:/").leaf_lexical());
            assert_eq!(None, StrictPath::new("").leaf_lexical());
        }

        #[test]
        fn handles_windows_classic_path_with_extra_colon() {
            // https://github.com/mtkennerly/ludusavi/issues/36
            // Test for: <winDocuments>/<home>

            let path = StrictPath::relative(
                r"C:\Users\Foo\Documents/C:\Users\Bar".to_string(),
                Some(r"\\?\C:\Users\Foo\.config\ludusavi".to_string()),
            );
            assert_eq!(Err(StrictPathError::Unsupported), path.access_windows());
            assert_eq!(Err(StrictPathError::Unsupported), path.access_nonwindows());
            assert_eq!("C:/Users/Foo/Documents/C:/Users/Bar", path.display());
        }

        #[test]
        fn handles_windows_unc_path_with_extra_colon() {
            // https://github.com/mtkennerly/ludusavi/issues/36
            // Test for: <winDocuments>/<home>

            let path = StrictPath::relative(
                r"\\?\C:\Users\Foo\Documents\C:\Users\Bar".to_string(),
                Some(r"\\?\C:\Users\Foo\.config\ludusavi".to_string()),
            );
            assert_eq!(Err(StrictPathError::Unsupported), path.access_windows());
            assert_eq!(Err(StrictPathError::Unsupported), path.access_nonwindows());
            assert_eq!("C:/Users/Foo/Documents/C:/Users/Bar", path.display());
        }

        #[test]
        fn handles_nonwindows_path_with_extra_colon() {
            // https://github.com/mtkennerly/ludusavi/issues/351

            let path = StrictPath::new(r"/tmp/foo: bar.baz".to_string());
            assert_eq!(Err(StrictPathError::Unsupported), path.access_windows());
            assert_eq!("/tmp/foo: bar.baz", path.access_nonwindows().unwrap());
            assert_eq!("/tmp/foo: bar.baz", path.display());
        }
    }

    mod staged_file {
        use pretty_assertions::assert_eq;

        use super::*;

        #[test]
        fn uses_short_name_and_cleans_up_on_drop() {
            let tmp = tempfile::tempdir().unwrap();
            let target = StrictPath::from(tmp.path().join(format!("{}.sav", "a".repeat(120))));
            let staged = target.stage().unwrap();
            let temp = staged.path();
            let temp_pb = temp.as_std_path_buf().unwrap();
            let name = temp_pb.file_name().unwrap().to_string_lossy();

            assert!(name.starts_with(StrictPath::TEMP_FILE_PREFIX));
            assert!(
                name.len() < 32,
                "expected short staging filename, got {name} ({} bytes)",
                name.len()
            );
            assert_eq!(
                temp.parent().unwrap().interpret().unwrap(),
                target.parent().unwrap().interpret().unwrap(),
            );
            assert!(temp.exists());

            drop(staged);
            assert!(!temp.exists());
            assert!(!target.exists());
        }

        #[test]
        fn commits_short_filenames_in_deep_directories() {
            let tmp = tempfile::tempdir().unwrap();
            // At 248 characters only the staging path exceeds the legacy Windows
            // limit. At 268 characters both paths exceed it.
            let cases = [(248, "saves"), (268, "saves")];
            #[cfg(windows)]
            let cases = cases.into_iter().chain([(248, "saves."), (268, "saves.")]);
            for (target_len, folder) in cases {
                let root = StrictPath::from(tmp.path()).joined(folder);
                let root_len = root.render().encode_utf16().count();
                let target = root
                    .joined("d".repeat(target_len - root_len - "/a.sav".len() - 1))
                    .joined("a.sav");
                assert_eq!(target_len, target.render().encode_utf16().count());

                for content in ["initial", "replacement"] {
                    let before = target.read();
                    let staged = target.stage().unwrap();
                    let temp = staged.path();
                    temp.write_with_content(content).unwrap();
                    assert_eq!(before, target.read());
                    staged.commit().unwrap();
                    assert_eq!(Some(content.to_string()), target.read());
                    assert!(!temp.exists());
                }

                let staged = target.stage().unwrap();
                let temp = staged.path();
                temp.write_with_content("discarded").unwrap();
                drop(staged);
                assert_eq!(Some("replacement".to_string()), target.read());
                assert!(!temp.exists());
            }
        }

        #[cfg(windows)]
        #[test]
        fn windows_staging_path_uses_verbatim_at_legacy_limit() {
            use std::os::windows::ffi::OsStrExt;

            let make_path = |prefix: &str, suffix: &str, total_len: usize| {
                let pad = total_len - prefix.encode_utf16().count() - suffix.encode_utf16().count();
                std::path::PathBuf::from(format!("{prefix}{}{suffix}", "d".repeat(pad)))
            };

            let short = make_path(r"C:\", r"\a.sav", 259);
            assert_eq!(short.as_path(), windows_staging_path(&short, 0).unwrap().as_ref());

            let at_limit = make_path(r"C:\", r"\a.sav", 260);
            assert_eq!(
                std::path::PathBuf::from(format!(r"\\?\{}", at_limit.display())),
                windows_staging_path(&at_limit, 0).unwrap().as_ref(),
            );

            let template_short = make_path(r"C:\", r"\.ludusavi-tmp-", 253);
            assert_eq!(
                template_short.as_path(),
                windows_staging_path(&template_short, 6).unwrap().as_ref(),
            );

            let template_at_limit = make_path(r"C:\", r"\.ludusavi-tmp-", 254);
            assert_eq!(
                std::path::PathBuf::from(format!(r"\\?\{}", template_at_limit.display())),
                windows_staging_path(&template_at_limit, 6).unwrap().as_ref(),
            );

            let trailing_dot = make_path(r"C:\saves.\", r"\a.sav", 260);
            let normalized = trailing_dot.to_string_lossy().replacen(r"\saves.\", r"\saves\", 1);
            assert_eq!(
                std::path::PathBuf::from(format!(r"\\?\{normalized}")),
                windows_staging_path(&trailing_dot, 0).unwrap().as_ref(),
            );

            let unc = make_path(r"\\server\share\", r"\a.sav", 260);
            assert_eq!(
                std::path::PathBuf::from(format!(r"\\?\UNC\{}", &unc.to_string_lossy()[2..])),
                windows_staging_path(&unc, 0).unwrap().as_ref(),
            );

            let already_verbatim = make_path(r"\\?\C:\", r"\a.sav", 264);
            assert_eq!(
                already_verbatim.as_path(),
                windows_staging_path(&already_verbatim, 0).unwrap().as_ref(),
            );

            let already_verbatim_unc = make_path(r"\\?\UNC\server\share\", r"\a.sav", 268);
            assert_eq!(
                already_verbatim_unc.as_path(),
                windows_staging_path(&already_verbatim_unc, 0).unwrap().as_ref(),
            );

            let cwd = std::env::current_dir().unwrap();
            let base_len = cwd.join(r"x\a.sav").as_os_str().encode_wide().count() - 1;
            if let Some(pad) = 260usize.checked_sub(base_len)
                && pad > 0
            {
                let relative = std::path::PathBuf::from(format!(r"{}\a.sav", "d".repeat(pad)));
                assert!(relative.as_os_str().encode_wide().count() < 260);
                let expected = std::path::PathBuf::from(format!(r"\\?\{}", cwd.join(&relative).display()));
                assert_eq!(expected, windows_staging_path(&relative, 0).unwrap().as_ref());
            }
        }

        #[test]
        fn commit_overwrites_readonly_target() {
            let tmp = tempfile::tempdir().unwrap();
            let target = StrictPath::from(tmp.path().join("save.dat"));
            target.write_with_content("old").unwrap();

            let target_pb = target.as_std_path_buf().unwrap();
            let mut perms = std::fs::metadata(&target_pb).unwrap().permissions();
            perms.set_readonly(true);
            std::fs::set_permissions(&target_pb, perms).unwrap();

            let staged = target.stage().unwrap();
            staged.path().write_with_content("new").unwrap();
            let committed = staged.commit().unwrap();

            assert_eq!(target, committed);
            assert_eq!(Some("new".to_string()), target.read());
            assert_eq!(cfg!(unix), target.metadata().unwrap().permissions().readonly());
        }

        #[cfg(unix)]
        #[test]
        fn commit_preserves_unix_access_bits_through_symlinks() {
            use std::os::unix::fs::{PermissionsExt, symlink};

            let tmp = tempfile::tempdir().unwrap();
            let target = tmp.path().join("save.dat");
            let link = tmp.path().join("link.dat");
            symlink(&target, &link).unwrap();

            let reference = tmp.path().join("reference.dat");
            std::fs::File::create(&reference).unwrap();
            let default_mode = reference.metadata().unwrap().permissions().mode() & 0o777;

            let staged = StrictPath::from(target.as_path()).stage().unwrap();
            staged.path().write_with_content("original").unwrap();
            staged.commit().unwrap();
            assert_eq!(default_mode, target.metadata().unwrap().permissions().mode() & 0o777);

            for (file, content) in [(&target, "regular"), (&link, "symlink")] {
                std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o4640)).unwrap();
                let staged = StrictPath::from(file.as_path()).stage().unwrap();
                assert_eq!(0, staged.path().metadata().unwrap().permissions().mode() & 0o077);
                staged.path().write_with_content(content).unwrap();
                staged.commit().unwrap();
                assert_eq!(0o640, target.metadata().unwrap().permissions().mode() & 0o7777);
                assert_eq!(content, std::fs::read_to_string(&target).unwrap());
                assert!(link.is_symlink());
            }
        }
    }

    #[test]
    fn readers_have_same_content_handles_unequal_short_reads() {
        struct ChunkedReader<'a> {
            data: &'a [u8],
            chunk_size: usize,
        }

        impl std::io::Read for ChunkedReader<'_> {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let n = self.data.len().min(buf.len()).min(self.chunk_size);
                buf[..n].copy_from_slice(&self.data[..n]);
                self.data = &self.data[n..];
                Ok(n)
            }
        }

        let payload = b"The quick brown fox jumps over the lazy dog!".repeat(40);
        let r1 = ChunkedReader {
            data: &payload,
            chunk_size: 3,
        };
        let r2 = ChunkedReader {
            data: &payload,
            chunk_size: 11,
        };
        assert!(StrictPath::readers_have_same_content(r1, r2).unwrap());

        let mut different = payload.clone();
        different[500] ^= 0xff;
        let r1 = ChunkedReader {
            data: &payload,
            chunk_size: 5,
        };
        let r2 = ChunkedReader {
            data: &different,
            chunk_size: 13,
        };
        assert!(!StrictPath::readers_have_same_content(r1, r2).unwrap());

        let r1 = ChunkedReader {
            data: &payload,
            chunk_size: 7,
        };
        let r2 = ChunkedReader {
            data: &payload[..payload.len() - 1],
            chunk_size: 19,
        };
        assert!(!StrictPath::readers_have_same_content(r1, r2).unwrap());
    }

    #[test]
    fn lexical_parts_normalizes_without_expanding_placeholders_or_basis() {
        // Absolute paths pop `..` at root and strip `.`.
        assert_eq!(
            (Some(Drive::Root), vec![s("foo"), s("bar")]),
            StrictPath::new("/../foo/./baz/../bar").lexical_parts(),
        );
        assert_eq!(
            (Some(Drive::Windows(s("C:"))), vec![s("Users"), s("Alice")]),
            StrictPath::new(r"\\?\C:\Users\Bob\..\Alice").lexical_parts(),
        );

        // Relative and drive-relative paths preserve leading `..` instead of dropping it.
        assert_eq!(
            (None, vec![s(".."), s("foo")]),
            StrictPath::new("../foo").lexical_parts(),
        );
        assert_eq!(
            (None, vec![s(".."), s(".."), s("foo")]),
            StrictPath::new("a/../../../foo").lexical_parts(),
        );
        assert_eq!((None, vec![s("bar")]), StrictPath::new("foo/../bar").lexical_parts());
        assert_eq!(
            (Some(Drive::WindowsRelative(s("C:"))), vec![s(".."), s("foo")]),
            StrictPath::new("C:../foo").lexical_parts(),
        );

        // Does not expand `basis`, `~`, or manifest placeholders.
        assert_eq!(
            (None, vec![s(".."), s("foo")]),
            StrictPath::relative("../foo", Some("/basis")).lexical_parts(),
        );
        assert_eq!(
            (None, vec![s("foo")]),
            StrictPath::relative("./foo", Some("/basis")).lexical_parts(),
        );
        assert_eq!(
            (None, vec![s("~"), s("saves")]),
            StrictPath::new("~/saves").lexical_parts(),
        );
        assert_eq!(
            (None, vec![s("<home>"), s("saves")]),
            StrictPath::new("<home>/saves").lexical_parts(),
        );
        assert_eq!(
            (Some(Drive::Windows(s("C:"))), vec![s("Users"), s("<osUserName>")]),
            StrictPath::new("C:/Users/<osUserName>").lexical_parts(),
        );
    }
}
