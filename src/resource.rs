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

    fn save_atomically(&self) -> Result<(), AnyError> {
        let path = Self::path();
        let content = serde_yaml::to_string(self)?;
        if Self::load_raw(&path).is_ok_and(|old| old == content) {
            return Ok(());
        }

        // Replacing a file can succeed even when writing to it directly would fail.
        match std::fs::File::options().write(true).open(path.as_std_path_buf()?) {
            Ok(_) => {}
            // With no previous file to protect, write it like `save()`, which also follows a dangling symlink.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                path.create_parent_dir()?;
                if let Err(e) = path.write_with_content(&content) {
                    // Don't leave a partial file where there was none. Resolve the path, so that a symlink stays.
                    if let Ok(created) = std::fs::canonicalize(path.as_std_path_buf()?) {
                        let _ = std::fs::remove_file(created);
                    }
                    return Err(e.into());
                }
                return Ok(());
            }
            Err(e) => return Err(e.into()),
        }

        let staged = path.stage()?;
        staged.path().write_with_content(&content)?;
        staged.commit()?;
        Ok(())
    }
}

#[cfg(test)]
pub(crate) use crate::testing::with_temp_config_dir;

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::{config::Config, *};

    #[test]
    fn atomic_save_leaves_readonly_config_intact() {
        with_temp_config_dir(|_| {
            let path = Config::path();
            let original = "# original config\r\n{}\r\n";
            path.write_with_content(original).unwrap();
            let mut permissions = path.metadata().unwrap().permissions();
            permissions.set_readonly(true);
            std::fs::set_permissions(path.as_std_path_buf().unwrap(), permissions).unwrap();

            assert!(Config::default().save_atomically().is_err());
            assert_eq!(original, path.try_read().unwrap());
        });
    }

    #[test]
    fn atomic_save_skips_unchanged_config() {
        with_temp_config_dir(|_| {
            let config = Config::default();
            let path = Config::path();
            config.save_atomically().unwrap();
            path.set_mtime(std::time::UNIX_EPOCH).unwrap();
            let before = path.get_mtime().unwrap();

            config.save_atomically().unwrap();
            assert_eq!(before, path.get_mtime().unwrap());
        });
    }

    #[cfg(unix)]
    #[test]
    fn atomic_save_preserves_symlink_and_target_mode() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        with_temp_config_dir(|dir| {
            let target = dir.joined("target.yaml");
            target.write_with_content("{}").unwrap();
            let file = target.as_std_path_buf().unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o640)).unwrap();
            symlink(&file, Config::path().as_std_path_buf().unwrap()).unwrap();

            let config = Config::default();
            config.save_atomically().unwrap();
            assert!(Config::path().is_symlink());
            assert_eq!(serde_yaml::to_string(&config).unwrap(), target.try_read().unwrap());
            assert_eq!(0o640, target.metadata().unwrap().permissions().mode() & 0o777);
        });
    }

    #[cfg(unix)]
    #[test]
    fn atomic_save_follows_dangling_symlink() {
        with_temp_config_dir(|dir| {
            let target = dir.joined("target.yaml");
            std::os::unix::fs::symlink(
                target.as_std_path_buf().unwrap(),
                Config::path().as_std_path_buf().unwrap(),
            )
            .unwrap();

            let config = Config::default();
            config.save_atomically().unwrap();
            assert!(Config::path().is_symlink());
            assert_eq!(serde_yaml::to_string(&config).unwrap(), target.try_read().unwrap());
        });
    }

    /// A write that fails part-way, here at a file-size limit, leaves no new file behind.
    #[cfg(unix)]
    #[test]
    fn atomic_save_leaves_no_partial_new_config() {
        const TEST: &str = "resource::tests::atomic_save_leaves_no_partial_new_config";
        if std::env::var_os("LUDUSAVI_PARTIAL_SAVE").is_some() {
            with_temp_config_dir(|dir| {
                let mut config = Config::default();
                config.apps.rclone.arguments = "x".repeat(8192);
                assert!(config.save_atomically().is_err());
                assert!(!Config::path().exists());

                let target = dir.joined("target.yaml");
                std::os::unix::fs::symlink(
                    target.as_std_path_buf().unwrap(),
                    Config::path().as_std_path_buf().unwrap(),
                )
                .unwrap();
                assert!(config.save_atomically().is_err());
                assert!(Config::path().is_symlink());
                assert!(!target.exists());
            });
            return;
        }
        let output = std::process::Command::new("/bin/sh")
            .args(["-c", r#"ulimit -f 2 && trap "" XFSZ && exec "$0" --exact "$1""#])
            .arg(std::env::current_exe().unwrap())
            .arg(TEST)
            .env("LUDUSAVI_PARTIAL_SAVE", "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "{output:?}"
        );
    }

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
