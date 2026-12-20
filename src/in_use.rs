//! Refuse to replace a physical JDK while it has running clients or open files.
//! Call under the writer lock, immediately before upgrade or retirement.
#[cfg(any(windows, test))]
use std::fs;
use std::path::Path;
#[cfg(any(windows, test))]
use std::path::PathBuf;

/// No attempt to close applications or schedule a reboot is permitted.
#[cfg(windows)]
pub fn ensure_idle(home: &Path) -> Result<(), String> {
    let paths = resources(home)?;
    windows::check(&paths)
}

#[cfg(not(windows))]
pub fn ensure_idle(_: &Path) -> Result<(), String> {
    Err("Checking a live JDK for active clients requires Windows".into())
}

#[cfg(any(windows, test))]
fn resources(home: &Path) -> Result<Vec<PathBuf>, String> {
    use crate::paths::{is_local, same_path};
    // Probe the entire distribution. javaw.exe, compiler tools, embedded JVMs
    // loading jvm.dll and applications holding JARs can all block replacement.
    // Reject unexpected reparse points instead of traversing them.
    let mut todo = vec![home.to_owned()];
    let mut files = Vec::new();
    let mut seen = 0;
    while let Some(dir) = todo.pop() {
        if !is_local(&dir) {
            return Err("In-use check requires a local JDK home".into());
        }
        let meta = dir.symlink_metadata().map_err(unreadable)?;
        if !meta.is_dir() || redirected(&meta) {
            return Err("In-use check requires a physical directory".into());
        }
        for entry in fs::read_dir(dir).map_err(unreadable)? {
            seen += 1;
            if seen > 32_768 {
                return Err("JDK resource scan exceeded its limit. Defer package change.".into());
            }
            let entry = entry.map_err(unreadable)?;
            let meta = entry.metadata().map_err(unreadable)?;
            if redirected(&meta) || !(meta.is_dir() || meta.is_file()) {
                return Err(
                    "Unexpected link or file type in the JDK. Defer package change.".into(),
                );
            }
            if meta.is_dir() {
                todo.push(entry.path());
            } else {
                files.push(entry.path());
            }
        }
    }
    for required in ["release", "bin/java.exe", "bin/javac.exe"] {
        let expected = home.join(required);
        if !files.iter().any(|p| same_path(p, &expected)) {
            return Err("JDK changed before the in-use check. Refresh inventory.".into());
        }
    }
    Ok(files)
}

#[cfg(any(windows, test))]
fn unreadable(e: std::io::Error) -> String {
    format!("Cannot check all JDK resources ({e}). Defer package change.")
}

#[cfg(windows)]
fn redirected(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(all(not(windows), test))]
fn redirected(meta: &fs::Metadata) -> bool {
    meta.is_symlink()
}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::os::windows::{ffi::OsStrExt, fs::OpenOptionsExt};
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::{
        Foundation::{ERROR_MORE_DATA, ERROR_SHARING_VIOLATION, ERROR_SUCCESS},
        Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT,
        System::RestartManager::{
            CCH_RM_SESSION_KEY, RmEndSession, RmGetList, RmRegisterResources, RmStartSession,
        },
    };

    struct Session(u32);
    impl Drop for Session {
        fn drop(&mut self) {
            // SAFETY: a session is constructed only after a successful start.
            unsafe {
                RmEndSession(self.0);
            }
        }
    }

    fn checked(code: u32) -> Result<(), String> {
        if code == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(format!(
                "Incomplete Windows Restart Manager check ({code}). Defer package change."
            ))
        }
    }

    const BUSY: &str = "JDK in use. Close affected applications before retrying.";

    pub(super) fn check(paths: &[PathBuf]) -> Result<(), String> {
        for path in paths {
            // A short-lived nonsharing read catches unrelated file locks too.
            // Do not request write access, read file contents or retain handles.
            fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(path)
                .map_err(|e| {
                    if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32) {
                        BUSY.into()
                    } else {
                        unreadable(e)
                    }
                })?;
        }
        let mut id = 0;
        let mut key = [0u16; CCH_RM_SESSION_KEY as usize + 1];
        // SAFETY: writable output pointers and a full key buffer including NUL.
        checked(unsafe { RmStartSession(&mut id, 0, key.as_mut_ptr()) })?;
        let session = Session(id);
        for batch in paths.chunks(256) {
            let names: Vec<Vec<_>> = batch
                .iter()
                .map(|path| path.as_os_str().encode_wide().chain([0]).collect())
                .collect();
            let pointers: Vec<_> = names.iter().map(|s| s.as_ptr()).collect();
            // SAFETY: the filenames and pointer table remain alive until the
            // synchronous request returns. No process/service handles supplied.
            checked(unsafe {
                RmRegisterResources(
                    session.0,
                    pointers.len() as u32,
                    pointers.as_ptr(),
                    0,
                    null(),
                    0,
                    null(),
                )
            })?;
        }
        let (mut needed, mut count, mut reasons) = (0, 0, 0);
        // SAFETY: a zero-capacity query accepts a null process list. Any
        // nonempty result already proves that the operation must be deferred.
        let status =
            unsafe { RmGetList(session.0, &mut needed, &mut count, null_mut(), &mut reasons) };
        if status == ERROR_MORE_DATA || needed != 0 || count != 0 || reasons != 0 {
            return Err(BUSY.into());
        }
        checked(status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        for file in [
            "release",
            "bin/java.exe",
            "bin/javaw.exe",
            "bin/javac.exe",
            "jre/bin/server/jvm.dll",
            "lib/modules",
        ] {
            let path = tmp.path().join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"fixture").unwrap();
        }
        tmp
    }

    #[test]
    fn all_clients_and_libraries_are_in_scope_and_missing_evidence_blocks() {
        let temp = fixture();
        let home = temp.path();
        let files = resources(home).unwrap();
        assert_eq!(files.len(), 6);
        assert!(files.contains(&home.join("jre/bin/server/jvm.dll")));
        assert!(files.contains(&home.join("bin/javaw.exe")));
        assert!(resources(Path::new("relative")).is_err());
        fs::remove_file(home.join("bin/javac.exe")).unwrap();
        assert!(resources(home).is_err());
        assert!(ensure_idle(home).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn unexpected_links_are_not_traversed() {
        let temp = fixture();
        std::os::unix::fs::symlink(temp.path(), temp.path().join("cycle")).unwrap();
        assert!(resources(temp.path()).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn an_open_library_defers_a_change_without_disturbing_the_owner() {
        use std::os::windows::fs::OpenOptionsExt;
        let temp = fixture();
        let path = temp.path().join("jre/bin/server/jvm.dll");
        let lock = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        assert!(ensure_idle(temp.path()).unwrap_err().contains("in use"));
        assert!(lock.metadata().unwrap().is_file());
        drop(lock);
        assert_eq!(fs::read(&path).unwrap(), b"fixture");
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires Windows Restart Manager for the current session"]
    fn restart_manager_distinguishes_idle_files_from_a_running_image() {
        let temp = fixture();
        ensure_idle(temp.path()).unwrap();
        // Use our own test image rather than relying on a real active JVM.
        let running = std::env::current_exe().unwrap();
        assert!(windows::check(&[running]).unwrap_err().contains("in use"));
    }
}
