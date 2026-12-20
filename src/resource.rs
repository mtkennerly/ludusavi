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
        ensure_replaceable(&path.as_std_path_buf()?, &staged.path().as_std_path_buf()?)?;
        staged.commit()?;
        Ok(())
    }
}

/// Replacing a file gives it the staged file's identity. Refuse, before anything changes,
/// when that would lose something that writing to the file in place would keep.
/// `StagedFile::commit` then carries over the Unix mode and group.
#[cfg(unix)]
fn ensure_replaceable(target: &std::path::Path, staged: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::fs::MetadataExt;

    let existing = std::fs::metadata(target)?;
    if existing.nlink() > 1 {
        return Err(unreplaceable("it has other hard links"));
    }
    let new = std::fs::metadata(staged)?;
    let uid = (new.uid() != existing.uid()).then_some(existing.uid());
    let gid = (new.gid() != existing.gid()).then_some(existing.gid());
    // Changing the owner needs privileges. A group that can't be kept is left to `commit`.
    if (uid.is_some() || gid.is_some()) && std::os::unix::fs::chown(staged, uid, gid).is_err() && uid.is_some() {
        return Err(unreplaceable("its owner can't be kept"));
    }
    if has_acl(target)? {
        return Err(unreplaceable("it has an access control list"));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn has_acl(path: &std::path::Path) -> std::io::Result<bool> {
    use std::os::unix::ffi::OsStrExt;

    unsafe extern "C" {
        fn getxattr(
            path: *const std::ffi::c_char,
            name: *const std::ffi::c_char,
            value: *mut std::ffi::c_void,
            size: usize,
        ) -> isize;
    }
    const ENODATA: i32 = 61;
    const EOPNOTSUPP: i32 = 95;

    let path = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: Both strings are NUL-terminated, and a null buffer with size 0 only queries the size.
    let size = unsafe {
        getxattr(
            path.as_ptr(),
            c"system.posix_acl_access".as_ptr(),
            std::ptr::null_mut(),
            0,
        )
    };
    if size >= 0 {
        return Ok(true);
    }
    let error = std::io::Error::last_os_error();
    match error.raw_os_error() {
        Some(ENODATA | EOPNOTSUPP) => Ok(false),
        _ => Err(error),
    }
}

#[cfg(target_os = "macos")]
fn has_acl(path: &std::path::Path) -> std::io::Result<bool> {
    use std::os::unix::ffi::OsStrExt;

    unsafe extern "C" {
        fn acl_get_file(path: *const std::ffi::c_char, kind: std::ffi::c_int) -> *mut std::ffi::c_void;
        fn acl_free(acl: *mut std::ffi::c_void) -> std::ffi::c_int;
    }
    const ACL_TYPE_EXTENDED: std::ffi::c_int = 0x100;
    const ENOENT: i32 = 2;

    let path = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: The path is NUL-terminated, and a returned ACL is freed exactly once.
    let acl = unsafe { acl_get_file(path.as_ptr(), ACL_TYPE_EXTENDED) };
    if acl.is_null() {
        let error = std::io::Error::last_os_error();
        // The file exists, so ENOENT means that it has no ACL.
        return if error.raw_os_error() == Some(ENOENT) {
            Ok(false)
        } else {
            Err(error)
        };
    }
    unsafe { acl_free(acl) };
    Ok(true)
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn has_acl(_path: &std::path::Path) -> std::io::Result<bool> {
    Ok(false)
}

/// A file that only inherits its permissions matches the staged file next to it.
#[cfg(windows)]
fn ensure_replaceable(target: &std::path::Path, staged: &std::path::Path) -> std::io::Result<()> {
    if security(target)? != security(staged)? {
        return Err(unreplaceable("its owner or permissions differ from a new file's"));
    }
    Ok(())
}

/// The owner and DACL as an SDDL string.
#[cfg(windows)]
fn security(path: &std::path::Path) -> std::io::Result<String> {
    use windows::{
        Win32::{
            Foundation::{HLOCAL, LocalFree},
            Security::{
                Authorization::{
                    ConvertSecurityDescriptorToStringSecurityDescriptorW, GetNamedSecurityInfoW, SDDL_REVISION_1,
                    SE_FILE_OBJECT,
                },
                DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
            },
        },
        core::{HSTRING, PWSTR},
    };

    let info = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    let mut text = PWSTR::null();
    // SAFETY: Windows allocates both outputs, and each is freed once with LocalFree.
    unsafe {
        GetNamedSecurityInfoW(
            &HSTRING::from(path),
            SE_FILE_OBJECT,
            info,
            None,
            None,
            None,
            None,
            &mut descriptor,
        )
        .ok()?;
        let converted =
            ConvertSecurityDescriptorToStringSecurityDescriptorW(descriptor, SDDL_REVISION_1, info, &mut text, None);
        let _ = LocalFree(Some(HLOCAL(descriptor.0)));
        converted?;
        let sddl = text.to_string();
        let _ = LocalFree(Some(HLOCAL(text.0.cast())));
        sddl.map_err(std::io::Error::other)
    }
}

fn unreplaceable(why: &str) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        format!("Not replacing the file because {why}"),
    )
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

    /// An ordinary file, with inherited permissions on Windows, is replaced.
    #[test]
    fn atomic_save_replaces_ordinary_config() {
        with_temp_config_dir(|_| {
            Config::path().write_with_content("# original config\n{}\n").unwrap();
            let config = Config::default();
            config.save_atomically().unwrap();
            assert_eq!(
                serde_yaml::to_string(&config).unwrap(),
                Config::path().try_read().unwrap()
            );
        });
    }

    /// Replacing must not lose what a write in place would keep, so it refuses before changing anything.
    #[test]
    fn atomic_save_refuses_to_lose_file_metadata() {
        let original = "# original config\n{}\n";
        let refuses = |prepare: &dyn Fn(&std::path::Path) -> bool| {
            with_temp_config_dir(|_| {
                let path = Config::path();
                path.write_with_content(original).unwrap();
                if !prepare(&path.as_std_path_buf().unwrap()) {
                    return;
                }
                let error = Config::default().save_atomically().unwrap_err();
                assert!(error.to_string().contains("Not replacing the file"), "{error}");
                assert_eq!(original, path.try_read().unwrap());
            });
        };
        let run = |program: &str, args: &[&std::ffi::OsStr]| {
            std::process::Command::new(program)
                .args(args)
                .output()
                .is_ok_and(|x| x.status.success())
        };

        #[cfg(unix)]
        refuses(&|path| {
            std::fs::hard_link(path, path.with_extension("link")).unwrap();
            true
        });
        #[cfg(target_os = "macos")]
        refuses(&|path| {
            assert!(run(
                "/bin/chmod",
                &["+a".as_ref(), "everyone allow read".as_ref(), path.as_os_str()]
            ));
            true
        });
        // Skipped where `setfacl` or ACL support is missing.
        #[cfg(target_os = "linux")]
        refuses(&|path| run("setfacl", &["-m".as_ref(), "u:nobody:r".as_ref(), path.as_os_str()]));
        #[cfg(windows)]
        refuses(&|path| {
            // An explicit entry for BUILTIN\Guests, which a new file wouldn't inherit.
            assert!(run(
                "icacls",
                &[path.as_os_str(), "/grant".as_ref(), "*S-1-5-32-546:(R)".as_ref()]
            ));
            true
        });
        let _ = &run;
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
