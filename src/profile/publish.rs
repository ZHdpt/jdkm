//! Conditional profile replacement under the machine writer lock. Preserve the
//! reviewed bytes in private storage and capture the actual replaced file to
//! detect an editor racing the last check.
use super::{Config, LIMIT};
use crate::{
    store::{self, Store, Writer},
    toolchains::publish::replace,
};
use std::{
    fs,
    io::{self, Read},
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

const CHANGED: &str = "Configuration changed during review. Refresh the preview.";

pub(crate) fn read(path: &Path) -> Result<Option<Vec<u8>>, String> {
    store::check_path(path)?;
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    let mut data = vec![];
    if !file.metadata().map_err(|e| e.to_string())?.is_file()
        || file
            .take((LIMIT + 1) as u64)
            .read_to_end(&mut data)
            .map_err(|e| e.to_string())?
            > LIMIT
    {
        return Err("Expected a regular profile of at most 1 MiB".into());
    }
    Ok(Some(data))
}

fn protect(store: &Store, path: &Path) -> Result<(), String> {
    #[cfg(test)]
    if !store.sid.starts_with("S-1-") {
        return store::check_path(path);
    }
    crate::platform::check_live_store(&store.machine)?;
    crate::platform::machine_target(path)
}

pub fn publish(
    store: &Store,
    writer: &Writer<'_>,
    expected: &[u8],
    desired: &str,
) -> Result<(), String> {
    if !writer.protects(store) {
        return Err("Wrong machine writer for profile change".into());
    }
    if desired.len() > LIMIT {
        return Err("Configuration exceeds 1 MiB".into());
    }
    Config::parse(desired)?;
    let path = store.machine.join("config.toml");
    protect(store, &path)?;
    let old = read(&path)?;
    if old.as_deref().unwrap_or_default() != expected {
        return Err(CHANGED.into());
    }
    let after = desired.as_bytes();
    if after == expected {
        return Ok(());
    }
    let token = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let id = format!("profile-{}-{token}", std::process::id());
    if old.is_some() {
        let backup = store
            .machine
            .join("private/backups")
            .join(format!("{id}.toml"));
        protect(store, &backup)?;
        if read(&backup)?.is_some() {
            return Err("Profile backup path occupied".into());
        }
        store::write_atomic(&backup, expected)?;
        if read(&backup)?.as_deref() != Some(expected) {
            return Err("Profile backup verification failed".into());
        }
    }
    let stage = store.machine.join(format!(".{id}.new"));
    let captured = store.machine.join(format!(".{id}.previous"));
    if read(&stage)?.is_some() || read(&captured)?.is_some() {
        return Err("Profile staging path occupied".into());
    }
    store::write_atomic(&stage, after)?;
    let result = (|| {
        protect(store, &path)?;
        if read(&path)? != old || read(&stage)?.as_deref() != Some(after) {
            return Err(CHANGED.into());
        }
        if old.is_none() {
            fs::hard_link(&stage, &path).map_err(|e| format!("Cannot create profile: {e}"))?;
        } else {
            if let Err(e) = replace(&path, &stage, &captured) {
                if captured.is_file() && matches!(path.try_exists(), Ok(false)) {
                    fs::hard_link(&captured, &path).map_err(|_| {
                        format!("Recover original profile from {}", captured.display())
                    })?;
                }
                return Err(format!("Cannot replace profile: {e}"));
            }
            if read(&captured)? != old {
                if read(&path)?.as_deref() == Some(after) {
                    replace(&path, &captured, &stage)
                        .map_err(|_| format!("Concurrent edit. Inspect {}", captured.display()))?;
                }
                return Err(CHANGED.into());
            }
            fs::remove_file(&captured).map_err(|e| e.to_string())?;
        }
        if read(&path)?.as_deref() != Some(after) {
            return Err(CHANGED.into());
        }
        Ok(())
    })();
    if matches!(read(&stage),Ok(Some(v)) if v==after) {
        let _ = fs::remove_file(stage);
    }
    result
}
