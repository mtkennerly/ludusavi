pub mod cache;
pub mod config;
pub mod manifest;

use crate::prelude::{AnyError, StrictPath, app_dir};

pub trait ResourceFile
where
    Self: Default + serde::de::DeserializeOwned,
{
    const FILE_NAME: &'static str;

    fn path() -> StrictPath {
        app_dir().joined(Self::FILE_NAME)
    }

    /// If the resource file does not exist, use default data and apply these modifications.
    fn initialize(self) -> Self {
        self
    }

    /// Update any legacy settings on load.
    fn migrate(self) -> Self {
        self
    }

    fn load() -> Result<Self, AnyError> {
        Self::load_from(&Self::path())
    }

    fn load_from(path: &StrictPath) -> Result<Self, AnyError> {
        if !path.exists() {
            return Ok(Self::default().initialize());
        }
        let content = Self::load_raw(path)?;
        Self::load_from_string(&content)
    }

    fn load_from_existing(path: &StrictPath) -> Result<Self, AnyError> {
        let content = Self::load_raw(path)?;
        Self::load_from_string(&content)
    }

    fn load_raw(path: &StrictPath) -> Result<String, AnyError> {
        path.try_read()
    }

    fn load_from_string(content: &str) -> Result<Self, AnyError> {
        Ok(ResourceFile::migrate(serde_yaml::from_str(content)?))
    }
}

pub trait SaveableResourceFile
where
    Self: ResourceFile + serde::Serialize,
{
    fn save(&self) {
        let new_content = serde_yaml::to_string(&self).unwrap();

        if let Ok(old_content) = Self::load_raw(&Self::path())
            && old_content == new_content
        {
            return;
        }

        if Self::path().create_parent_dir().is_ok() {
            let _ = Self::path().write_with_content(&new_content);
        }
    }
}

#[cfg(test)]
pub(crate) fn with_temp_config_dir<T>(f: impl FnOnce(&StrictPath) -> T) -> T {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let dir = StrictPath::from(tmp.path());

    struct Reset(Option<std::path::PathBuf>);
    impl Drop for Reset {
        fn drop(&mut self) {
            *crate::prelude::CONFIG_DIR.lock().unwrap_or_else(|e| e.into_inner()) = self.0.take();
        }
    }

    let prev = crate::prelude::CONFIG_DIR
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .replace(tmp.path().to_path_buf());
    let _reset = Reset(prev);
    f(&dir)
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
    #[serde(default)]
    struct DummyResource {
        value: String,
        initialized: bool,
        migrated: bool,
    }

    impl ResourceFile for DummyResource {
        const FILE_NAME: &'static str = "dummy.yaml";

        fn initialize(mut self) -> Self {
            self.initialized = true;
            self
        }

        fn migrate(mut self) -> Self {
            self.migrated = true;
            self.value = self.value.trim().to_string();
            self
        }
    }

    #[test]
    fn load_from_nonexistent_returns_default_initialized() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = StrictPath::from(tmp.path());

        let missing = dir.joined("missing.yaml");
        assert_eq!(
            DummyResource {
                value: String::new(),
                initialized: true,
                migrated: false,
            },
            DummyResource::load_from(&missing).unwrap(),
        );

        let existing = dir.joined("existing.yaml");
        existing.write_with_content("value: '  hello  '\n").unwrap();
        assert_eq!(
            DummyResource {
                value: "hello".to_string(),
                initialized: false,
                migrated: true,
            },
            DummyResource::load_from(&existing).unwrap(),
        );
    }

    #[test]
    fn load_from_existing_errors_when_missing_and_loads_when_present() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = StrictPath::from(tmp.path());

        let missing = dir.joined("missing.yaml");
        assert!(DummyResource::load_from_existing(&missing).is_err());

        let existing = dir.joined("existing.yaml");
        existing.write_with_content("value: '  present  '\n").unwrap();
        assert_eq!(
            DummyResource {
                value: "present".to_string(),
                initialized: false,
                migrated: true,
            },
            DummyResource::load_from_existing(&existing).unwrap(),
        );
    }

    #[test]
    fn load_from_string_calls_migrate_and_rejects_invalid_yaml() {
        assert_eq!(
            DummyResource {
                value: "trimmed".to_string(),
                initialized: false,
                migrated: true,
            },
            DummyResource::load_from_string("value: '  trimmed  '\n").unwrap(),
        );

        assert!(DummyResource::load_from_string(":::not: [valid").is_err());
    }
}
