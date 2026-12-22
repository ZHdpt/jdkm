//! Windows-only primitives. Never pass alias paths to a command interpreter.
use super::{Id, Kind, Registry, Value};
use std::fs::{self, OpenOptions};
use std::io;
use std::os::windows::{
    ffi::OsStrExt,
    fs::{MetadataExt, OpenOptionsExt, symlink_dir},
    io::AsRawHandle,
};
use std::path::Path;
use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, GetFileInformationByHandle, MoveFileW,
    },
    System::{
        IO::DeviceIoControl,
        Ioctl::{FSCTL_GET_REPARSE_POINT, FSCTL_SET_REPARSE_POINT},
        SystemServices::{IO_REPARSE_TAG_MOUNT_POINT, IO_REPARSE_TAG_SYMLINK},
    },
    UI::WindowsAndMessaging::{
        HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
    },
};
use winreg::{
    RegKey, RegValue,
    enums::{HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_EXPAND_SZ, REG_SZ},
};

pub(super) fn reparse(metadata: &fs::Metadata) -> bool {
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

fn directory(path: &Path, write: bool) -> io::Result<fs::File> {
    // Opening the final component itself is critical, particularly for dangling junctions.
    OpenOptions::new()
        .access_mode(if write { 0x40000000 } else { 0 })
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

pub(super) fn id(path: &Path) -> io::Result<Id> {
    let file = directory(path, false)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: file stays live and info is writable for the entire call.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((
        info.dwVolumeSerialNumber.into(),
        (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
    ))
}

pub(super) fn kind(path: &Path) -> io::Result<Kind> {
    if path.symlink_metadata()?.file_attributes()
        & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY
        == 0
    {
        return Err(io::Error::other("Expected a directory reparse point"));
    }
    let file = directory(path, false)?;
    let mut data = [0u8; 16 * 1024];
    let mut size = 0;
    // SAFETY: the opened reparse point and this fixed output buffer are valid
    // throughout the synchronous request. The kernel supplies the tag.
    if unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            FSCTL_GET_REPARSE_POINT,
            null(),
            0,
            data.as_mut_ptr().cast(),
            data.len() as u32,
            &mut size,
            null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    if size < 8 {
        return Err(io::Error::other("Truncated reparse point"));
    }
    match u32::from_le_bytes(data[..4].try_into().unwrap()) {
        IO_REPARSE_TAG_MOUNT_POINT => Ok(Kind::Junction),
        IO_REPARSE_TAG_SYMLINK => Ok(Kind::Symbolic),
        _ => Err(io::Error::other("Unexpected reparse tag")),
    }
}

fn wide(path: &Path) -> io::Result<Vec<u16>> {
    let mut result: Vec<_> = path.as_os_str().encode_wide().collect();
    if result.contains(&0) {
        return Err(io::Error::other("Invalid path component"));
    }
    result.push(0);
    Ok(result)
}

pub(super) fn rename(from: &Path, to: &Path) -> io::Result<()> {
    let (from, to) = (wide(from)?, wide(to)?);
    // SAFETY: both strings are NUL-terminated. MoveFileW refuses to replace
    // a destination created by another process.
    if unsafe { MoveFileW(from.as_ptr(), to.as_ptr()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub(super) fn create(path: &Path, kind: Kind, raw: &Path) -> io::Result<()> {
    if kind == Kind::Symbolic {
        return symlink_dir(raw, path);
    }
    let print = raw
        .to_str()
        .ok_or_else(|| io::Error::other("Invalid Unicode in junction target"))?;
    let print = print
        .strip_prefix(r"\\?\")
        .unwrap_or(print)
        .replace('/', r"\");
    let substitute = format!(r"\??\{print}");
    let sub: Vec<_> = substitute.encode_utf16().collect();
    let name: Vec<_> = print.encode_utf16().collect();
    // REPARSE_DATA_BUFFER for a mount point. Offsets and lengths are in
    // bytes relative to PathBuffer and string lengths exclude their NUL.
    let size = 16 + 2 * (sub.len() + name.len() + 2);
    if size > 16 * 1024 || print.contains('\0') || !Path::new(&print).is_absolute() {
        return Err(io::Error::other("Invalid junction target"));
    }
    let mut bytes = Vec::with_capacity(size);
    bytes.extend(IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes());
    for n in [
        size - 8,
        0,
        0,
        2 * sub.len(),
        2 * (sub.len() + 1),
        2 * name.len(),
    ] {
        bytes.extend((n as u16).to_le_bytes());
    }
    for c in sub.into_iter().chain([0]).chain(name).chain([0]) {
        bytes.extend(c.to_le_bytes());
    }
    fs::create_dir(path)?;
    let result = directory(path, true).and_then(|file| {
        let mut n = 0;
        // SAFETY: file names a newly created staging directory. The buffer
        // has been bounded to MAXIMUM_REPARSE_DATA_BUFFER_SIZE above.
        if unsafe {
            DeviceIoControl(
                file.as_raw_handle(),
                FSCTL_SET_REPARSE_POINT,
                bytes.as_ptr().cast(),
                bytes.len() as u32,
                null_mut(),
                0,
                &mut n,
                null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    });
    if result.is_err() {
        let _ = fs::remove_dir(path);
    }
    result
}

pub(super) fn unlink(path: &Path) -> io::Result<()> {
    fs::remove_dir(path)
}

const ENV: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment";

pub(super) struct Machine;
impl Registry for Machine {
    fn read(&self, name: &str) -> Result<Option<Value>, String> {
        let key = RegKey::predef(HKEY_LOCAL_MACHINE)
            .open_subkey_with_flags(ENV, KEY_QUERY_VALUE)
            .map_err(|e| e.to_string())?;
        let raw = match key.get_raw_value(name) {
            Ok(v) => v,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.to_string()),
        };
        if !matches!(raw.vtype, REG_SZ | REG_EXPAND_SZ) || raw.bytes.len() % 2 != 0 {
            return Err(format!("Invalid registry type or length for {name}"));
        }
        let mut units: Vec<u16> = raw
            .bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|p| u16::from_le_bytes([p[0], p[1]]))
            .collect();
        if units.pop() != Some(0) || units.contains(&0) {
            return Err(format!("Malformed registry string for {name}"));
        }
        let text = String::from_utf16(&units).map_err(|_| format!("Invalid UTF-16 for {name}"))?;
        Ok(Some(Value {
            text,
            expand: raw.vtype == REG_EXPAND_SZ,
        }))
    }

    fn set(&mut self, name: &str, value: Option<&Value>) -> Result<(), String> {
        let key = RegKey::predef(HKEY_LOCAL_MACHINE)
            .open_subkey_with_flags(ENV, KEY_SET_VALUE)
            .map_err(|e| e.to_string())?;
        match value {
            Some(v) => key.set_raw_value(
                name,
                &RegValue {
                    bytes: v
                        .text
                        .encode_utf16()
                        .chain([0])
                        .flat_map(u16::to_le_bytes)
                        .collect(),
                    vtype: if v.expand { REG_EXPAND_SZ } else { REG_SZ },
                },
            ),
            None => key.delete_value(name),
        }
        .map_err(|e| e.to_string())
    }

    fn notify(&self) {
        // SAFETY: Environment is static UTF-16 and remains valid even when
        // a hung window causes the synchronous broadcast to time out.
        unsafe {
            SendMessageTimeoutW(
                HWND_BROADCAST,
                WM_SETTINGCHANGE,
                0,
                windows_sys::core::w!("Environment") as isize,
                SMTO_ABORTIFHUNG,
                1000,
                null_mut(),
            );
        }
    }
}

/// Reconstruct a new user's environment without inheriting this shell's PATH.
/// Only inspect executable locations. Never run any discovered Java binary.
pub(super) fn user_path() -> Result<std::ffi::OsString, String> {
    user_environment().map(|(path, _)| path)
}

pub(super) fn user_environment() -> Result<(std::ffi::OsString, Option<std::path::PathBuf>), String>
{
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        Security::{TOKEN_DUPLICATE, TOKEN_QUERY},
        System::{
            Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock},
            Threading::{GetCurrentProcess, OpenProcessToken},
        },
    };
    let mut token = null_mut();
    let mut block = null_mut();
    // SAFETY: the current process token handle is accepted by userenv.
    // The resulting UTF-16 strings are NUL terminated with a final empty
    // string. Copy PATH and JAVA_HOME before freeing the allocated block.
    unsafe {
        if OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_QUERY | TOKEN_DUPLICATE,
            &mut token,
        ) == 0
        {
            return Err(io::Error::last_os_error().to_string());
        }
        let ok = CreateEnvironmentBlock(&mut block, token, 0);
        let error = io::Error::last_os_error();
        CloseHandle(token);
        if ok == 0 {
            return Err(error.to_string());
        }
        let mut item = block.cast::<u16>();
        let mut result = None;
        let mut home = None;
        while *item != 0 {
            let mut count = 0;
            while *item.add(count) != 0 {
                count += 1;
            }
            let row = std::slice::from_raw_parts(item, count);
            if row.get(..5).is_some_and(|prefix| {
                String::from_utf16_lossy(prefix).eq_ignore_ascii_case("path=")
            }) {
                result = Some(std::ffi::OsString::from_wide(&row[5..]));
            } else if row.get(..10).is_some_and(|prefix| {
                String::from_utf16_lossy(prefix).eq_ignore_ascii_case("java_home=")
            }) {
                home = Some(std::ffi::OsString::from_wide(&row[10..]).into());
            }
            item = item.add(count + 1);
        }
        DestroyEnvironmentBlock(block);
        Ok((
            result.ok_or("Missing PATH in fresh user environment")?,
            home,
        ))
    }
}
