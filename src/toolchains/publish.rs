//! Publish an already reviewed edit. A durable backup belongs in the caller's
//! protected store. A second, same-volume capture catches a writer racing the
//! final check and ReplaceFileW even if the protected store is on another disk.
use super::{Edit, maven, valid_alias};
use crate::paths::is_local;
use std::{
    fs,
    io::{self, Write},
    path::{Component, Path},
    time::{SystemTime, UNIX_EPOCH},
};

fn redirected(m: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        m.is_symlink()
    }
}

pub(super) fn validate(path: &Path) -> Result<(), String> {
    if !is_local(path) || path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err("Maven writes require an absolute local path without traversal".into());
    }
    let mut current = std::path::PathBuf::new();
    for component in path.components() {
        current.push(component);
        if let Component::Normal(name) = component {
            if name.to_string_lossy().contains(':') {
                return Err("Unsupported Maven path component".into());
            }
            match current.symlink_metadata() {
                Ok(m) if redirected(&m) => {
                    return Err("Maven file and backup paths cannot traverse links".into());
                }
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.to_string()),
            }
        }
    }
    Ok(())
}

pub(super) fn read(path: &Path) -> Result<Option<String>, String> {
    validate(path)?;
    match maven::read_xml(path) {
        Ok(v) => Ok(Some(v)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    if fs::read(path)? != bytes {
        return Err(io::Error::other("Maven staging verification failed"));
    }
    Ok(())
}

#[cfg(windows)]
pub(crate) fn replace(path: &Path, new: &Path, capture: &Path) -> io::Result<()> {
    use std::{os::windows::ffi::OsStrExt, ptr};
    use windows_sys::Win32::Storage::FileSystem::ReplaceFileW;
    let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    let (target, new, old) = (wide(path), wide(new), wide(capture));
    // SAFETY: all three paths are NUL-terminated and live throughout the call.
    // No ACL merge errors are ignored and the capture is on the same volume.
    if unsafe {
        ReplaceFileW(
            target.as_ptr(),
            new.as_ptr(),
            old.as_ptr(),
            0,
            ptr::null(),
            ptr::null(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

// Portable fixture implementation. Only Windows provides live integration.
#[cfg(not(windows))]
pub(crate) fn replace(path: &Path, new: &Path, capture: &Path) -> io::Result<()> {
    fs::hard_link(path, capture)?;
    fs::rename(new, path)
}

fn check_original(edit: &Edit) -> Result<(), String> {
    check_scopes(&edit.other_inputs)?;
    if read(&edit.file)?.as_deref().map(str::as_bytes) != edit.before.as_deref() {
        return Err("Maven file changed during review. Refresh the preview.".into());
    }
    if edit
        .targets
        .iter()
        .any(|(alias, home)| !valid_alias(alias, home))
    {
        return Err("A Maven JDK alias changed during review".into());
    }
    Ok(())
}

pub(super) fn check_scopes(
    inputs: &std::collections::BTreeMap<std::path::PathBuf, Option<String>>,
) -> Result<(), String> {
    for (file, expected) in inputs {
        let current = read(file)?
            .map(|text| crate::store::fingerprint(text.as_bytes()))
            .transpose()?;
        if &current != expected {
            return Err("A different Maven scope changed. Recheck overlapping toolchains.".into());
        }
    }
    Ok(())
}

fn ensure_dir(path: &Path) -> Result<(), String> {
    validate(path)?;
    fs::create_dir_all(path).map_err(|e| e.to_string())?;
    validate(path)
}

pub fn apply(edit: &Edit, backup_dir: &Path) -> Result<(), String> {
    check_original(edit)?;
    if !edit.changed() {
        return Ok(());
    }
    let text = std::str::from_utf8(&edit.after).map_err(|e| e.to_string())?;
    maven::document(text)?;
    let target = &edit.file;
    let parent = target.parent().ok_or("Invalid Maven file location")?;
    ensure_dir(parent)?;
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?;
    let token = format!("jdkm-{}-{}", std::process::id(), time.as_nanos());
    if let Some(old) = &edit.before {
        ensure_dir(backup_dir)?;
        let backup = backup_dir.join(format!("{token}.xml"));
        write_new(&backup, old).map_err(|e| format!("Maven backup failed: {e}"))?;
    }
    let stage = parent.join(format!(".{token}"));
    fs::create_dir(&stage).map_err(|e| e.to_string())?;
    let staged = stage.join("after.xml");
    let captured = stage.join("before.xml");
    let result = (|| -> Result<(), String> {
        validate(&stage)?;
        write_new(&staged, &edit.after).map_err(|e| e.to_string())?;
        check_original(edit)?;
        if let Some(expected) = &edit.before {
            if let Err(e) = replace(target, &staged, &captured) {
                // ERROR_UNABLE_TO_MOVE_REPLACEMENT_2 can leave the original
                // at the backup name. Restore only if the destination is clear.
                if captured.is_file() && matches!(target.try_exists(), Ok(false)) {
                    fs::hard_link(&captured, target).map_err(|r| {
                        format!("Maven recovery needed at {}: {r}", stage.display())
                    })?;
                }
                return Err(format!("Maven replacement failed: {e}"));
            }
            let verified_original = read(&captured)
                .is_ok_and(|v| v.as_deref().map(str::as_bytes) == Some(expected.as_slice()));
            if !verified_original || edit.targets.iter().any(|(a, h)| !valid_alias(a, h)) {
                if read(target)?.as_deref() == Some(text) {
                    let rejected = stage.join("rejected.xml");
                    replace(target, &captured, &rejected).map_err(|e| {
                        format!("Maven rollback failed at {}: {e}", stage.display())
                    })?;
                    if read(&rejected)?.as_deref() == Some(text) {
                        let _ = fs::remove_file(rejected);
                    }
                }
                return Err(
                    "Concurrent edit or link change during Maven replacement. Check recovery."
                        .into(),
                );
            }
        } else {
            // Publishing a hard link to a fully flushed file never overwrites
            // a file created by a concurrent writer.
            fs::hard_link(&staged, target).map_err(|e| format!("Maven creation failed: {e}"))?;
        }
        if read(target)?.as_deref() != Some(text) {
            return Err(
                "Final Maven content changed. Resolve the pending operation before retrying."
                    .into(),
            );
        }
        if edit.before.is_some() {
            fs::remove_file(&captured).map_err(|e| e.to_string())?;
        }
        Ok(())
    })();
    // Never recursively remove a staging directory. On failure an original
    // captured file can be the only remaining copy of a concurrent edit.
    let _ = fs::remove_file(&staged);
    let _ = fs::remove_dir(&stage);
    result
}
