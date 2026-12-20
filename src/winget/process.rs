//! Launch only the current user's OS-registered Microsoft App Installer package.
use std::{
    ffi::OsString,
    io::Read,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    ptr, thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS},
    Storage::Packaging::Appx::{
        FindPackagesByPackageFamily, GetPackagePathByFullName, PACKAGE_FILTER_HEAD,
    },
};

pub(super) fn executable() -> Result<PathBuf, String> {
    // Require a unique registered main package. Never search the current directory,
    // the user's PATH or a user-writable copy of an app execution alias.
    let family = windows_sys::core::w!("Microsoft.DesktopAppInstaller_8wekyb3d8bbwe");
    let mut name = ptr::null_mut();
    let mut count = 1;
    let mut buffer = [0u16; 256];
    let mut size = buffer.len() as u32;
    // SAFETY: family is terminated. Exactly one pointer slot and size UTF-16
    // units are available. The package name is borrowed from buffer until use.
    let result = unsafe {
        FindPackagesByPackageFamily(
            family,
            PACKAGE_FILTER_HEAD,
            &mut count,
            &mut name,
            &mut size,
            buffer.as_mut_ptr(),
            ptr::null_mut(),
        )
    };
    if result == ERROR_INSUFFICIENT_BUFFER || count > 1 {
        return Err("WinGet registration is ambiguous".into());
    }
    if result != ERROR_SUCCESS {
        return Err(format!(
            "Cannot read App Installer registration (Windows error {result})"
        ));
    }
    if count == 0 || name.is_null() {
        return Err(
            "WinGet is not registered for this account. Check Microsoft App Installer.".into(),
        );
    }
    let mut path = vec![0u16; 32768];
    let mut length = path.len() as u32;
    // SAFETY: the successful lookup returned a NUL-terminated name backed by
    // the live buffer. The destination holds length UTF-16 code units.
    let result = unsafe { GetPackagePathByFullName(name, &mut length, path.as_mut_ptr()) };
    if result != ERROR_SUCCESS || length <= 1 || length as usize > path.len() {
        return Err(format!(
            "Cannot locate the registered App Installer (Windows error {result})"
        ));
    }
    let root = PathBuf::from(OsString::from_wide(&path[..length as usize - 1]));
    let exe = root.join("winget.exe");
    if !root.is_absolute()
        || !exe
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && !m.is_symlink())
    {
        return Err("The registered App Installer has no WinGet executable".into());
    }
    Ok(exe)
}

fn capture(stream: impl Read + Send + 'static) -> thread::JoinHandle<Result<String, String>> {
    thread::spawn(move || {
        const LIMIT: u64 = 1024 * 1024;
        let mut bytes = Vec::new();
        let n = stream
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| "WinGet output read failed")?;
        if n as u64 > LIMIT {
            return Err("WinGet output exceeds 1 MiB".into());
        }
        String::from_utf8(bytes).map_err(|_| "WinGet output is not UTF-8".into())
    })
}

pub(super) fn run(exe: &Path, args: &[&str]) -> Result<String, String> {
    let mut child = Command::new(exe)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(
            |_| "Could not launch registered WinGet. Check account registration and policy.",
        )?;
    // Drain both pipes concurrently. Never repeat provider text, arguments or
    // proxy endpoints in errors, including on policy and agreement failures.
    let out = capture(child.stdout.take().unwrap());
    let err = capture(child.stderr.take().unwrap());
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if out.is_finished() && err.is_finished() => {
                let code = status.code().ok_or("WinGet terminated unexpectedly")? as u32;
                if code != 0 {
                    return Err(super::failure(code));
                }
                let stderr = err.join().map_err(|_| "Cannot read WinGet stderr")??;
                if !stderr.trim().is_empty() {
                    return Err("WinGet reported diagnostics. Incomplete results ignored.".into());
                }
                return out.join().map_err(|_| "Cannot read WinGet stdout")?;
            }
            Ok(_) if start.elapsed() < Duration::from_secs(25) => {
                thread::sleep(Duration::from_millis(15))
            }
            other => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(if other.is_err() {
                    "Cannot wait for WinGet"
                } else {
                    "WinGet query timed out"
                }
                .into());
            }
        }
    }
}

/// Package work can outlast the query deadline. Never inherit stdin or relay
/// installer text (it can contain sensitive command-line or network data).
pub(super) fn change(exe: &Path, args: &[&str]) -> Result<super::Outcome, String> {
    use super::Outcome;
    if executable()? != exe {
        return Err("App Installer changed during review. Refresh the plan.".into());
    }
    let mut child = Command::new(exe)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "Cannot launch registered WinGet")?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return Ok(match status.code() {
                    Some(code) => Outcome::from_exit(code as u32),
                    None => Outcome::Indeterminate(
                        "Unknown installer outcome. Reconcile the product before retrying.".into(),
                    ),
                });
            }
            Ok(None) if start.elapsed() < Duration::from_secs(30 * 60) => {
                thread::sleep(Duration::from_millis(200))
            }
            // Killing the CLI cannot reliably stop an MSI transaction and
            // could leave an installer running. Hold all subsequent work.
            _ => {
                return Ok(Outcome::Indeterminate(
                    "WinGet timed out or stopped reporting. Installation may still be running. Reconcile before retrying.".into()
                ));
            }
        }
    }
}
