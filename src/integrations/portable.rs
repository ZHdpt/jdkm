//! Unix fixtures have no live machine registry or junction support.
use super::{Id, Kind, Registry, Value};
use std::{
    fs, io,
    os::unix::fs::{MetadataExt, symlink},
    path::Path,
};

pub(super) fn reparse(m: &fs::Metadata) -> bool {
    m.is_symlink()
}
pub(super) fn id(path: &Path) -> io::Result<Id> {
    let m = path.symlink_metadata()?;
    Ok((m.dev(), m.ino()))
}
pub(super) fn kind(_: &Path) -> io::Result<Kind> {
    Ok(Kind::Symbolic)
}
pub(super) fn rename(from: &Path, to: &Path) -> io::Result<()> {
    if to.symlink_metadata().is_ok() {
        return Err(io::Error::other("Destination exists"));
    }
    fs::rename(from, to)
}
pub(super) fn create(path: &Path, _kind: Kind, raw: &Path) -> io::Result<()> {
    symlink(raw, path)
}
pub(super) fn unlink(path: &Path) -> io::Result<()> {
    fs::remove_file(path)
}

pub(super) struct Machine;
impl Registry for Machine {
    fn read(&self, _: &str) -> Result<Option<Value>, String> {
        Ok(None)
    }
    fn set(&mut self, _: &str, _: Option<&Value>) -> Result<(), String> {
        Err("Live registry requires Windows".into())
    }
    fn notify(&self) {}
}
