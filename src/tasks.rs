//! A schedule is a bounded delegation for one Windows account, executable and
//! machine profile. A task name or TOML setting alone never grants authority.
//! Pass the raw profile and its unmodified parsed configuration to enrollment
//! and execution. Use empty bytes when no profile exists. The caller defaults
//! to patch on each enable. An explicit mode in the profile caps that choice
//! and an explicit enabled=false prevents scheduling. No TOML is written here.
//!
//! Under the writer lock, revoke the old grant before unregistering it. Publish
//! a new grant only after registration succeeds. Re-read the published grant
//! and profile, then call authorize before each unattended mutation.
use crate::{config::Config, paths::same_path, store::fingerprint};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};

#[cfg(any(windows, test))]
mod definition;
#[cfg(test)]
mod tests;
#[cfg(windows)]
mod windows;

type Checked<T> = Result<T, String>;

#[derive(Clone, Debug, Serialize, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Enrollment {
    pub name: String,
    pub nonce: String,
    pub sid: String,
    pub mode: String,
    pub exe: PathBuf,
    pub frequency: String,
    pub day: String,
    pub time: String,
    pub run_if_missed: bool,
    pub start: String,
    exe_hash: String,
    profile_hash: String,
}

const MODES: [&str; 4] = ["check", "patch", "maintain", "full"];

fn level(mode: &str) -> Checked<usize> {
    MODES
        .iter()
        .position(|m| *m == mode)
        .ok_or_else(|| "Unsupported schedule mode".into())
}

// Distinguish an absent automation policy from an explicit opt-out. The CLI
// can enable an absent policy, but can never override restrictive file settings.
fn approved(mode: &str, config: &Config, profile: &[u8]) -> Checked<String> {
    let text = std::str::from_utf8(profile).map_err(|_| "Invalid UTF-8 machine profile")?;
    let actual = Config::parse(text)?;
    if actual != *config {
        return Err("Use the unmodified machine profile for scheduling".into());
    }
    let raw: toml::Table = toml::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|_| "Invalid machine profile")?;
    let automation = raw.get("automation");
    if automation.and_then(|a| a.get("enabled")).is_some() && !config.automation.enabled {
        return Err("Scheduling is disabled in the machine profile".into());
    }
    let mut ceiling = level(mode)?;
    if automation.and_then(|a| a.get("mode")).is_some() {
        ceiling = ceiling.min(level(&config.automation.mode)?);
    }
    Ok(MODES[ceiling].into())
}

fn task_name(nonce: &str) -> String {
    format!("zhdpt-jdkm-{nonce}")
}

fn identity(e: &Enrollment) -> Checked<()> {
    if e.nonce.len() != 32
        || !e.nonce.bytes().all(|b| b.is_ascii_hexdigit())
        || e.name != task_name(&e.nonce)
    {
        return Err("Invalid schedule identity".into());
    }
    level(&e.mode)?;
    // The actual identity is additionally checked against the OS. Never
    // accept LocalSystem, LocalService, NetworkService or a service SID.
    if !(e.sid.starts_with("S-1-5-21-") || e.sid.starts_with("S-1-12-1-"))
        || e.sid[2..].split('-').any(|v| v.parse::<u32>().is_err())
    {
        return Err("A schedule requires a signed-in Windows user SID".into());
    }
    if !e.exe.is_absolute()
        || !e
            .exe
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("jdkm.exe"))
        || e.exe
            .to_str()
            .is_none_or(|p| p.contains(['%', '"']) || p.chars().any(char::is_control))
    {
        return Err("Expected a literal absolute path to jdkm.exe".into());
    }
    Ok(())
}

fn binary(path: &Path) -> Checked<String> {
    let mut data = vec![];
    fs::File::open(path)
        .and_then(|f| f.take(128 * 1024 * 1024 + 1).read_to_end(&mut data))
        .map_err(|_| "Cannot read the enrolled executable")?;
    if data.is_empty() || data.len() > 128 * 1024 * 1024 {
        return Err("Unexpected executable size".into());
    }
    fingerprint(&data)
}

/// The supplied configuration and byte slice must come from one read of the
/// default machine profile. An absent profile is represented by an empty slice.
#[cfg(any(windows, test))]
fn bind(
    mode: &str,
    sid: &str,
    c: &Config,
    exe: &Path,
    profile: &[u8],
    nonce: String,
    start: String,
) -> Checked<Enrollment> {
    let e = Enrollment {
        name: task_name(&nonce),
        nonce,
        sid: sid.into(),
        mode: approved(mode, c, profile)?,
        exe: exe.to_owned(),
        exe_hash: binary(exe)?,
        profile_hash: fingerprint(profile)?,
        frequency: c.schedule.frequency.clone(),
        day: c.schedule.day.clone(),
        time: c.schedule.time.clone(),
        run_if_missed: c.schedule.run_if_missed,
        start,
    };
    identity(&e)?;
    Ok(e)
}

fn check_run(
    e: &Enrollment,
    sid: &str,
    c: &Config,
    exe: &Path,
    profile: &[u8],
    nonce: &str,
) -> Checked<()> {
    identity(e)?;
    if e.nonce != nonce || e.sid != sid {
        return Err("The queued schedule or account is no longer authorized".into());
    }
    if !same_path(&e.exe, exe) || binary(exe)? != e.exe_hash {
        return Err("The scheduled executable changed. Re-enroll after review.".into());
    }
    effective_mode(e, c, profile)?;
    Ok(())
}

/// A profile edit invalidates the recorded grant. Both unattended execution
/// and status use this check so an edited profile cannot silently raise a cap.
pub fn effective_mode(e: &Enrollment, c: &Config, profile: &[u8]) -> Checked<String> {
    let mode = approved(&e.mode, c, profile)?;
    if fingerprint(profile)? != e.profile_hash
        || c.schedule.frequency != e.frequency
        || c.schedule.day != e.day
        || c.schedule.time != e.time
        || c.schedule.run_if_missed != e.run_if_missed
    {
        return Err("The machine profile changed. Review and re-enable scheduling.".into());
    }
    Ok(mode)
}

#[cfg(windows)]
pub use windows::{enroll, next_run, register, registered, unregister};

pub fn authorize(
    e: &Enrollment,
    sid: &str,
    c: &Config,
    exe: &Path,
    profile_bytes: &[u8],
    nonce: &str,
) -> Checked<()> {
    check_run(e, sid, c, exe, profile_bytes, nonce)?;
    #[cfg(windows)]
    windows::caller(e)?;
    if !registered(e)? {
        return Err("The scheduled task is disabled, missing or changed".into());
    }
    Ok(())
}

#[cfg(not(windows))]
mod unsupported {
    use super::*;
    const ERROR: &str = "Task scheduling requires Windows";
    pub fn enroll(_: &str, _: &str, _: &Config, _: &Path, _: &[u8]) -> Checked<Enrollment> {
        Err(ERROR.into())
    }
    pub fn register(_: &Enrollment) -> Checked<()> {
        Err(ERROR.into())
    }
    pub fn unregister(_: &Enrollment) -> Checked<()> {
        Err(ERROR.into())
    }
    pub fn registered(_: &Enrollment) -> Checked<bool> {
        Err(ERROR.into())
    }
    pub fn next_run(_: &Enrollment) -> Checked<String> {
        Err(ERROR.into())
    }
}
#[cfg(not(windows))]
pub use unsupported::*;
