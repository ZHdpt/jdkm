//! The registered account must be logged on. All subprocess arguments are
//! separate OS strings. No credentials, shell text or network options appear.
use super::{
    Checked, Enrollment, binary, bind,
    definition::{self, LocalDate},
    identity,
};
use crate::{config::Config, paths::same_path, platform, store};
use std::{
    ffi::{OsStr, OsString},
    fs,
    io::Read,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    ptr::null_mut,
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::SYSTEMTIME,
    Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom},
    System::SystemInformation::{GetLocalTime, GetSystemDirectoryW},
};

fn now() -> LocalDate {
    let mut local = SYSTEMTIME::default();
    // SAFETY: the OS fills a single SYSTEMTIME on the stack.
    unsafe {
        GetLocalTime(&mut local);
    }
    LocalDate {
        year: local.wYear,
        month: local.wMonth,
        day: local.wDay,
        weekday: local.wDayOfWeek,
        hour: local.wHour,
        minute: local.wMinute,
    }
}
fn nonce() -> Checked<String> {
    let mut bytes = [0u8; 16];
    // SAFETY: the destination is a live fixed-size buffer. No RNG handle is
    // required with BCRYPT_USE_SYSTEM_PREFERRED_RNG.
    let status = unsafe {
        BCryptGenRandom(
            null_mut(),
            bytes.as_mut_ptr(),
            bytes.len() as u32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if status < 0 {
        return Err("Cannot allocate a schedule generation".into());
    }
    Ok(bytes.iter().map(|v| format!("{v:02x}")).collect())
}

pub fn next_run(e: &Enrollment) -> Checked<String> {
    identity(e)?;
    Ok(now()
        .next(&e.frequency, &e.day, &e.time)?
        .max(e.start.clone()))
}

fn verified_exe(path: &Path) -> Checked<()> {
    let current = std::env::current_exe().map_err(|_| "Cannot locate jdkm.exe")?;
    if !same_path(path, &current) || !path.is_file() {
        return Err("Scheduling requires the current jdkm.exe".into());
    }
    platform::machine_target(path)
}

pub(super) fn caller(e: &Enrollment) -> Checked<()> {
    identity(e)?;
    if platform::locations()?.2 != e.sid {
        return Err("Wrong Windows account for this task".into());
    }
    verified_exe(&e.exe)?;
    if binary(&e.exe)? != e.exe_hash {
        return Err("The scheduled executable has changed".into());
    }
    Ok(())
}

pub fn enroll(
    mode: &str,
    sid: &str,
    c: &Config,
    exe: &Path,
    profile_bytes: &[u8],
) -> Checked<Enrollment> {
    if platform::locations()?.2 != sid {
        return Err("The enrolled account must match the caller".into());
    }
    verified_exe(exe)?;
    let s = &c.schedule;
    let start = now().next(&s.frequency, &s.day, &s.time)?;
    bind(mode, sid, c, exe, profile_bytes, nonce()?, start)
}

fn utility() -> Checked<PathBuf> {
    let mut buffer = [0u16; 32768];
    // SAFETY: the buffer is sized in UTF-16 units. A greater return value
    // means insufficient space and is never used as a slice length.
    let n = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    if n == 0 || n >= buffer.len() {
        return Err("Cannot locate the Windows system directory".into());
    }
    let exe = PathBuf::from(OsString::from_wide(&buffer[..n])).join("schtasks.exe");
    platform::guard(&exe)?;
    if !exe.is_file() {
        return Err("Windows Task Scheduler CLI unavailable".into());
    }
    Ok(exe)
}

fn run(args: &[&OsStr]) -> Checked<Vec<u8>> {
    let exe = utility()?;
    let mut child = Command::new(&exe)
        .current_dir(exe.parent().ok_or("Invalid Task Scheduler path")?)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "Cannot start Windows Task Scheduler CLI")?;
    let reader = child.stdout.take().ok_or("Missing task query output")?;
    let output = thread::spawn(move || -> Checked<Vec<u8>> {
        let mut data = Vec::new();
        reader
            .take(1024 * 1024 + 1)
            .read_to_end(&mut data)
            .map_err(|_| "Task query read failed")?;
        if data.len() > 1024 * 1024 {
            return Err("Oversized Task Scheduler response".into());
        }
        Ok(data)
    });
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if output.is_finished() => {
                if !status.success() {
                    return Err(format!(
                        "Task Scheduler command failed (exit {}). Verify registration and account permissions.",
                        status.code().unwrap_or(-1)
                    ));
                }
                return output
                    .join()
                    .map_err(|_| "Cannot read Task Scheduler response")?;
            }
            Ok(_) if start.elapsed() < Duration::from_secs(20) => {
                thread::sleep(Duration::from_millis(20))
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("Task Scheduler did not complete. Verify task status.".into());
            }
        }
    }
}

pub fn registered(e: &Enrollment) -> Checked<bool> {
    identity(e)?;
    let data = run(&[
        "/Query".as_ref(),
        "/TN".as_ref(),
        e.name.as_ref(),
        "/XML".as_ref(),
    ])?;
    definition::inspect(e, &definition::decode(&data)?)
}

pub fn register(e: &Enrollment) -> Checked<()> {
    platform::check_operator()?;
    caller(e)?;
    let (machine, _, _) = platform::locations()?;
    let private = machine.join("private");
    platform::guard(&private)?;
    if !private.is_dir() {
        return Err("Missing protected schedule staging directory".into());
    }
    let path = private.join(format!("{}.xml", e.name));
    if path.try_exists().map_err(|e| e.to_string())? {
        return Err("Existing task staging file requires review".into());
    }
    let bytes = definition::encode(&definition::xml(e)?);
    store::write_atomic(&path, &bytes)?;
    // A generation-specific name and no /F prevent unrelated replacement.
    let result = run(&[
        "/Create".as_ref(),
        "/TN".as_ref(),
        e.name.as_ref(),
        "/XML".as_ref(),
        path.as_os_str(),
    ]);
    let cleanup = fs::remove_file(&path);
    result.map_err(|reason| {
        format!(
            "{reason} No grant issued. Inspect task {} if it exists.",
            e.name
        )
    })?;
    if cleanup.is_err() {
        let removed = unregister(e).is_ok();
        return Err(format!(
            "Task staging cleanup failed for {}. No grant issued. Task removed = {removed}.",
            e.name
        ));
    }
    // The caller verifies the actual registration before publication. On
    // failure it removes only a task matching this exact generation.
    Ok(())
}

/// The caller must durably revoke the grant first. Confirm the old definition
/// before deleting it. A profile or executable change cannot impede revocation.
pub fn unregister(e: &Enrollment) -> Checked<()> {
    platform::check_operator()?;
    identity(e)?;
    if platform::locations()?.2 != e.sid {
        return Err("Only the enrolled account may remove this task".into());
    }
    let _enabled = registered(e)?;
    run(&[
        "/Delete".as_ref(),
        "/TN".as_ref(),
        e.name.as_ref(),
        "/F".as_ref(),
    ])?;
    Ok(())
}
