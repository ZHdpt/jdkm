//! Helpers for local inspection. Never execute or search the current directory for a command.
use std::path::{Path, PathBuf};

#[cfg(not(windows))]
pub fn is_local(path: &Path) -> bool {
    path.is_absolute()
}

#[cfg(windows)]
pub fn is_local(path: &Path) -> bool {
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
    local_path(path, 32, |letter| {
        let root = [u16::from(letter), b':' as u16, b'\\' as u16, 0];
        // SAFETY: root contains a NUL-terminated drive root valid for this call.
        let kind = unsafe { GetDriveTypeW(root.as_ptr()) };
        // Removable, fixed, CD-ROM or RAM disk. Exclude remote and unknown drives.
        matches!(kind, 2 | 3 | 5 | 6)
    })
}

/// Check each ancestor without following its final link. Calling canonicalize
/// on the entire path first could already contact a share behind a local link.
#[cfg(windows)]
fn local_path(path: &Path, links_left: u8, local_drive: fn(u8) -> bool) -> bool {
    use std::os::windows::fs::MetadataExt;
    use std::path::{Component, Prefix};
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

    if !path.is_absolute() {
        return false;
    }
    let Ok(path) = std::path::absolute(path) else {
        return false;
    };
    let mut parts = path.components();
    let Some(Component::Prefix(prefix)) = parts.next() else {
        return false;
    };
    let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
        return false;
    };
    if !local_drive(letter) || parts.next() != Some(Component::RootDir) {
        return false;
    }
    let mut current = PathBuf::from(prefix.as_os_str());
    current.as_mut_os_string().push(r"\");
    while let Some(part) = parts.next() {
        let Component::Normal(name) = part else {
            return false;
        };
        current.push(name);
        let metadata = match current.symlink_metadata() {
            Ok(m) => m,
            Err(e) => return e.kind() == std::io::ErrorKind::NotFound,
        };
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            if links_left == 0 {
                return false;
            }
            let Ok(raw) = std::fs::read_link(&current) else {
                return false;
            };
            current.pop();
            let redirected = current.join(raw).join(parts.as_path());
            return local_path(&redirected, links_left - 1, local_drive);
        }
    }
    true
}

pub fn same_path(a: &Path, b: &Path) -> bool {
    #[cfg(windows)]
    {
        fn normalized(path: &Path) -> String {
            let path = path.to_string_lossy().replace('/', "\\");
            path.strip_prefix(r"\\?\")
                .unwrap_or(&path)
                .trim_end_matches('\\')
                .to_lowercase()
        }
        normalized(a) == normalized(b)
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

pub fn same_home(a: &Path, b: &Path) -> bool {
    if !is_local(a) || !is_local(b) {
        return false;
    }
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => same_path(&a, &b),
        _ => false,
    }
}

/// Reject non-local link destinations before asking the OS to resolve the link.
pub fn link_target(alias: &Path) -> Option<PathBuf> {
    if !is_local(alias) {
        return None;
    }
    let raw = std::fs::read_link(alias).ok()?;
    let target = alias.parent()?.join(raw);
    if !is_local(&target) {
        return None;
    }
    let resolved = target.canonicalize().ok()?;
    if is_local(&resolved) && resolved.is_dir() {
        Some(resolved)
    } else {
        None
    }
}

#[derive(Default)]
pub(crate) struct PathMatch {
    pub local: Option<PathBuf>,
    // An earlier entry we cannot check offline might shadow this local match.
    pub partial: bool,
}

pub(crate) fn first_on_path(dirs: &[PathBuf], name: &str) -> PathMatch {
    let mut found = PathMatch::default();
    for dir in dirs {
        let path = dir.join(name);
        if !is_local(&path) {
            found.partial = true;
            continue;
        }
        match path.metadata() {
            Ok(m) if m.is_file() => {
                found.local = Some(path);
                break;
            }
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => found.partial = true,
            _ => {}
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_paths_are_skipped() {
        assert!(!is_local(Path::new("../bin")));
        let found = first_on_path(&[PathBuf::from(".")], "Cargo.toml");
        assert!(found.local.is_none());
        assert!(found.partial);
    }

    #[cfg(windows)]
    #[test]
    fn windows_path_forms() {
        assert!(same_path(
            Path::new(r"\\?\C:\Java\JDK-21"),
            Path::new("c:/java/jdk-21/")
        ));
        assert!(!is_local(Path::new(r"\\server\share\jdk")));
        assert!(!is_local(Path::new(r"\\?\UNC\server\share")));
        assert!(is_local(Path::new(r"\\?\C:\Program Files")));
    }

    #[cfg(windows)]
    #[test]
    fn local_paths_can_be_missing_but_mapped_drives_are_skipped() {
        let dir = tempfile::tempdir().unwrap();
        assert!(is_local(&dir.path().join("missing").join("java.exe")));
        assert!(!local_path(Path::new(r"Q:\jdk\bin\java.exe"), 32, |_| {
            false
        }));
        assert!(!local_path(Path::new(r"\\?\Q:\bin"), 32, |_| false));
        assert!(!is_local(Path::new(r"C:relative")));
    }
}
