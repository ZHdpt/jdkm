//! Single-writer, two-scope state publication. The protected machine manifest
//! is the commit point. User files hold at most two generations so a reader
//! can select the committed one even while the next is being staged.
use crate::paths::{is_local, same_path};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(test)]
mod tests;

const STATE: &str = "state.json";
const USER: &str = "maven-state.json";
const JOURNAL: &str = "state-journal.json";
const LIMIT: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct Store {
    pub machine: PathBuf,
    pub user: PathBuf,
    pub sid: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct View {
    pub machine: Option<Value>,
    pub user: Option<Value>,
    pub revision: Option<String>,
}

#[derive(Debug)]
pub struct Writer<'a> {
    store: &'a Store,
    _lock: File,
}

#[derive(Serialize, Deserialize, PartialEq, Eq, Clone)]
#[serde(deny_unknown_fields)]
struct Stamp {
    revision: String,
    digest: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    revision: String,
    machine: Value,
    users: BTreeMap<String, Stamp>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Generation {
    revision: String,
    data: Value,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct User {
    sid: String,
    latest: Generation,
    previous: Option<Generation>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Journal {
    sid: String,
    base: Option<Stamp>,
    target: Stamp,
    user: Stamp,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope<T> {
    schema: u32,
    checksum: String,
    record: T,
}

fn bytes<T: Serialize>(record: &T) -> Result<Vec<u8>, String> {
    serde_json::to_vec(record).map_err(|_| "Cannot encode state record".to_owned())
}

fn stamp<T: Serialize>(revision: &str, record: &T) -> Result<Stamp, String> {
    Ok(Stamp {
        revision: revision.into(),
        digest: fingerprint(&bytes(record)?)?,
    })
}

fn head(state: Option<&Manifest>) -> Result<Option<Stamp>, String> {
    state.map(|m| stamp(&m.revision, m)).transpose()
}

impl User {
    fn selected(&self, reference: Option<&Stamp>) -> Result<Option<Value>, String> {
        let Some(expected) = reference else {
            return Ok(None);
        };
        for generation in std::iter::once(&self.latest).chain(self.previous.iter()) {
            if generation.revision == expected.revision
                && stamp(&generation.revision, generation)? == *expected
            {
                return Ok(Some(generation.data.clone()));
            }
        }
        Err("User records disagree with published ownership. Recovery required".into())
    }
}

impl Store {
    fn schedules(&self) -> Result<BTreeMap<String, crate::tasks::Enrollment>, String> {
        self.validate()?;
        let grants: BTreeMap<String, crate::tasks::Enrollment> =
            load(&self.machine.join("schedules.json"))?.unwrap_or_default();
        if grants.iter().any(|(sid, e)| sid != &e.sid) {
            return Err("Schedule belongs to a different account".into());
        }
        Ok(grants)
    }
    pub fn enrollment(&self) -> Result<Option<crate::tasks::Enrollment>, String> {
        Ok(self.schedules()?.remove(&self.sid))
    }

    /// Until references can be released per user, refuse a path-invalidating
    /// operation if another enrolled account might depend on the old home.
    pub fn has_other_users(&self) -> Result<bool, String> {
        Ok(self
            .manifest()?
            .is_some_and(|m| m.users.keys().any(|u| u != &self.sid)))
    }
    fn validate(&self) -> Result<(), String> {
        if self.sid.is_empty() || same_path(&self.machine, &self.user) {
            return Err("Missing user identity or overlapping state scopes".into());
        }
        check_path(&self.machine)?;
        check_path(&self.user)
    }

    fn user_file(&self) -> Result<Option<User>, String> {
        let file: Option<User> = self.as_user(|| load(&self.user.join(USER)))?;
        if file.as_ref().is_some_and(|u| u.sid != self.sid) {
            return Err("Maven ownership belongs to a different account".into());
        }
        Ok(file)
    }

    fn manifest(&self) -> Result<Option<Manifest>, String> {
        let m: Option<Manifest> = load(&self.machine.join(STATE))?;
        if m.as_ref().is_some_and(|m| {
            m.revision.is_empty() || !m.users.values().any(|s| s.revision == m.revision)
        }) {
            return Err("Machine manifest lacks a published user revision".into());
        }
        Ok(m)
    }

    fn select(&self, machine: Option<&Manifest>) -> Result<Option<Value>, String> {
        let reference = machine.and_then(|m| m.users.get(&self.sid));
        let Some(user) = self.user_file()? else {
            return if reference.is_some() {
                Err("Published Maven ownership is missing".into())
            } else {
                Ok(None)
            };
        };
        // An uncommitted first setup is distinguishable from lost machine
        // state only by an exact matching journal in protected storage.
        if reference.is_none_or(|s| s.revision != user.latest.revision) {
            let journal: Journal = load(&self.machine.join(JOURNAL))?
                .ok_or("Missing machine ownership or orphaned user state")?;
            if journal.sid != self.sid
                || journal.base != head(machine)?
                || journal.user != stamp(&user.latest.revision, &user.latest)?
            {
                return Err("Unrecognized unpublished user state. Recovery required".into());
            }
        }
        user.selected(reference)
    }

    /// A fresh machine has no revision. A new user of an initialized machine
    /// sees the committed machine record and no user record.
    pub fn read(&self) -> Result<View, String> {
        self.validate()?;
        for _ in 0..3 {
            let manifest = self.manifest()?;
            let selected = self.select(manifest.as_ref());
            if head(manifest.as_ref())? != head(self.manifest()?.as_ref())? {
                continue;
            }
            return Ok(View {
                revision: manifest.as_ref().map(|m| m.revision.clone()),
                machine: manifest.map(|m| m.machine),
                user: selected?,
            });
        }
        Err("Ownership changed during inspection. Retry".into())
    }

    /// Callers check privileges and secure the machine root before locking.
    pub fn lock(&self) -> Result<Writer<'_>, String> {
        self.validate()?;
        fs::create_dir_all(&self.machine).map_err(io_error)?;
        let path = self.machine.join(".writer.lock");
        check_path(&path)?;
        let mut options = OpenOptions::new();
        options.create(true).read(true).write(true).truncate(false);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(0);
        }
        let file = open_state_file(&path, &options, true)
            .map_err(|e| format!("Cannot acquire machine writer lock: {e}"))?;
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            unsafe extern "C" {
                fn flock(fd: i32, operation: i32) -> i32;
            }
            // SAFETY: file owns this descriptor until the writer is dropped.
            // LOCK_EX | LOCK_NB for portable Linux fixtures on Rust 1.88.
            if unsafe { flock(file.as_raw_fd(), 2 | 4) } != 0 {
                return Err("Another writer holds the machine lock".into());
            }
        }
        Ok(Writer {
            store: self,
            _lock: file,
        })
    }

    /// Live stores use the SID from the calling Windows token. Synthetic
    /// stores use fixture names and do not depend on a desktop session.
    pub(crate) fn as_user<T>(&self, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        #[cfg(windows)]
        if self.sid.starts_with("S-1-") {
            return crate::platform::as_user(f);
        }
        f()
    }
}

impl Writer<'_> {
    pub(crate) fn protects(&self, store: &Store) -> bool {
        std::ptr::eq(self.store, store)
    }

    /// Revocation must not depend on committing a new ownership revision.
    /// An unrelated interrupted installer can require the existing revision.
    pub fn set_enrollment(&self, grant: Option<&crate::tasks::Enrollment>) -> Result<(), String> {
        let mut grants = self.store.schedules()?;
        let sid = &self.store.sid;
        match grant {
            Some(e) if &e.sid == sid => {
                grants.insert(sid.clone(), e.clone());
            }
            Some(_) => return Err("Cannot enroll a different account".into()),
            None => {
                grants.remove(sid);
            }
        }
        save(&self.store.machine.join("schedules.json"), &grants)
    }

    /// Never replay external operations. Published records are verified;
    /// unpublished records are discarded only for the initiating account.
    pub fn recover(&self) -> Result<(), String> {
        let s = self.store;
        let path = s.machine.join(JOURNAL);
        let Some(journal) = load::<Journal>(&path)? else {
            s.read()?;
            return Ok(());
        };
        if journal.sid != s.sid {
            return Err("State recovery requires the original account".into());
        }
        let machine = s.manifest()?;
        let current = head(machine.as_ref())?;
        if current.as_ref() == Some(&journal.target) {
            if machine.as_ref().and_then(|m| m.users.get(&s.sid)) != Some(&journal.user) {
                return Err("Published transaction disagrees with its journal".into());
            }
            s.read()?;
        } else if current == journal.base {
            let previous = s.read()?;
            if let Some(user) = s.user_file()?
                && user.latest.revision == journal.target.revision
            {
                let path = s.user.join(USER);
                if stamp(&user.latest.revision, &user.latest)? != journal.user {
                    return Err("Staged user ownership disagrees with its journal".into());
                }
                s.as_user(|| match user.previous {
                    Some(generation) if previous.user.as_ref() == Some(&generation.data) => save(
                        &path,
                        &User {
                            sid: s.sid.clone(),
                            latest: generation,
                            previous: None,
                        },
                    ),
                    None if previous.user.is_none() => remove(&path),
                    _ => Err("Missing pre-transaction ownership".into()),
                })?;
            }
            if s.read()? != previous {
                return Err("Could not verify restored ownership".into());
            }
        } else {
            return Err("Unknown machine revision during state recovery".into());
        }
        remove(&path)
    }

    pub fn commit(&self, expected: &View, machine: &Value, user: &Value) -> Result<(), String> {
        self.publish(expected, machine, user, |_| Ok(()))
    }

    // Checkpoints allow deterministic interruption tests without terminating
    // a process or injecting failures into the production filesystem.
    fn publish(
        &self,
        expected: &View,
        machine: &Value,
        user: &Value,
        checkpoint: impl Fn(&str) -> Result<(), String>,
    ) -> Result<(), String> {
        let s = self.store;
        self.recover()?;
        let previous = s.manifest()?;
        if &s.read()? != expected {
            return Err("State changed since review. Refresh the selection".into());
        }
        if expected.machine.as_ref() == Some(machine) && expected.user.as_ref() == Some(user) {
            return Ok(());
        }
        let revision = unique();
        let base = head(previous.as_ref())?;
        let mut users = previous.map(|m| m.users).unwrap_or_default();
        let prior = users
            .get(&s.sid)
            .zip(expected.user.as_ref())
            .map(|(r, data)| Generation {
                revision: r.revision.clone(),
                data: data.clone(),
            });
        let staged = User {
            sid: s.sid.clone(),
            previous: prior,
            latest: Generation {
                revision: revision.clone(),
                data: user.clone(),
            },
        };
        let reference = stamp(&revision, &staged.latest)?;
        users.insert(s.sid.clone(), reference.clone());
        let target = Manifest {
            revision: revision.clone(),
            machine: machine.clone(),
            users,
        };
        let journal = Journal {
            sid: s.sid.clone(),
            base,
            target: stamp(&revision, &target)?,
            user: reference,
        };
        let path = s.machine.join(JOURNAL);
        save(&path, &journal)?;
        checkpoint("journal")?;
        s.as_user(|| save(&s.user.join(USER), &staged))?;
        checkpoint("staged")?;
        let prepared = s.user_file()?.ok_or("Missing staged user state")?;
        if stamp(&prepared.latest.revision, &prepared.latest)? != journal.user
            || head(s.manifest()?.as_ref())? != journal.base
            || &s.read()? != expected
        {
            return Err("Staged records changed. Publication stopped".into());
        }
        save(&s.machine.join(STATE), &target)?;
        checkpoint("published")?;
        // A successful manifest publication remains committed if removing
        // the completed journal is interrupted. recover() verifies it again.
        let actual = s.read()?;
        if actual.revision.as_ref() != Some(&revision)
            || actual.machine.as_ref() != Some(machine)
            || actual.user.as_ref() != Some(user)
        {
            return Err("Published ownership failed verification. Recovery required".into());
        }
        let _ = remove(&path);
        Ok(())
    }
}

fn io_error(e: io::Error) -> String {
    format!("State storage: {e}")
}

pub(crate) fn load<T: DeserializeOwned + Serialize>(path: &Path) -> Result<Option<T>, String> {
    check_path(path)?;
    let file = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io_error(e)),
    };
    let mut input = Vec::new();
    file.take(LIMIT + 1)
        .read_to_end(&mut input)
        .map_err(io_error)?;
    if input.len() as u64 > LIMIT {
        return Err("State record exceeds 16 MiB".into());
    }
    let data: Envelope<T> =
        serde_json::from_slice(&input).map_err(|_| "Invalid state record. Recovery required")?;
    if data.schema != 1 || data.checksum != fingerprint(&bytes(&data.record)?)? {
        return Err("Unsupported or damaged state record. Recovery required".into());
    }
    Ok(Some(data.record))
}

pub(crate) fn save(path: &Path, value: &impl Serialize) -> Result<(), String> {
    let data = bytes(&Envelope {
        schema: 1,
        checksum: fingerprint(&bytes(value)?)?,
        record: value,
    })?;
    if data.len() as u64 > LIMIT {
        return Err("State record exceeds 16 MiB".into());
    }
    write_atomic(path, &data)
}

fn unique() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!(
        "{now:x}-{:x}-{:x}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

#[cfg(windows)]
pub fn fingerprint(bytes: &[u8]) -> Result<String, String> {
    use windows_sys::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};
    let mut hash = [0u8; 32];
    let len = u32::try_from(bytes.len()).map_err(|_| "Oversized fingerprint input")?;
    // SAFETY: built-in SHA256 algorithm handle, no secret, live input and
    // output buffers sized as passed. No mutable aliasing across the call.
    let status = unsafe {
        BCryptHash(
            BCRYPT_SHA256_ALG_HANDLE,
            std::ptr::null(),
            0,
            bytes.as_ptr(),
            len,
            hash.as_mut_ptr(),
            32,
        )
    };
    if status < 0 {
        return Err(format!("State fingerprint failed (NTSTATUS {status:#x})"));
    }
    Ok(hash.iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(not(windows))]
pub fn fingerprint(bytes: &[u8]) -> Result<String, String> {
    // Portable fixtures only. Production state always uses Windows CNG.
    let sum = bytes.iter().fold(0xcbf29ce484222325u64, |n, b| {
        (n ^ u64::from(*b)).wrapping_mul(0x100000001b3)
    });
    Ok(format!("fixture-{sum:016x}"))
}

pub(crate) fn check_path(path: &Path) -> Result<(), String> {
    if !is_local(path)
        || path
            .components()
            .any(|part| part == std::path::Component::ParentDir)
    {
        return Err("Local absolute state path required".into());
    }
    for p in path.ancestors() {
        let meta = match p.symlink_metadata() {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(io_error(e)),
        };
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes()
                & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
                != 0
            {
                return Err("State path contains a reparse point".into());
            }
        }
        if meta.is_symlink() {
            return Err("State path contains a link".into());
        }
    }
    Ok(())
}

fn remove(path: &Path) -> Result<(), String> {
    check_path(path)?;
    fs::remove_file(path).map_err(io_error)?;
    flush_parent(path)
}

fn flush_parent(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    File::open(path.parent().ok_or("Invalid state path")?)
        .and_then(|dir| dir.sync_all())
        .map_err(io_error)?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

#[cfg(windows)]
fn replace(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };
    let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    let from = wide(from);
    let to = wide(to);
    // SAFETY: both strings are NUL-terminated and remain alive during this call.
    if unsafe {
        MoveFileExW(
            from.as_ptr(),
            to.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(windows))]
fn replace(from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from, to)
}

fn open_state_file(path: &Path, options: &OpenOptions, lock: bool) -> Result<File, String> {
    #[cfg(windows)]
    if let Some(file) = crate::platform::state_file(path, lock)? {
        return Ok(file);
    }
    #[cfg(not(windows))]
    let _ = lock;
    options.open(path).map_err(io_error)
}

/// Publish flushed bytes from a fresh sibling. The caller owns the writer
/// lock and must authorize the destination before invoking this operation.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    check_path(path)?;
    let parent = path.parent().ok_or("Missing parent for state file")?;
    fs::create_dir_all(parent).map_err(io_error)?;
    check_path(parent)?;
    let temp = parent.join(format!(".jdkm-{}.tmp", unique()));
    let mut f = open_state_file(
        &temp,
        OpenOptions::new().create_new(true).write(true),
        false,
    )?;
    let written = f.write_all(bytes).and_then(|()| f.sync_all());
    drop(f);
    if let Err(e) = written.and_then(|()| replace(&temp, path)) {
        let _ = fs::remove_file(&temp);
        return Err(io_error(e));
    }
    flush_parent(path)
}
