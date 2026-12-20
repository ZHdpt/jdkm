//! Determine live storage and identity from the OS, independent of CLI paths.
//! Setup does not request elevation or change ACLs on existing directories.
#[cfg(any(windows, test))]
fn supported_desktop(kind: &str, major: u32, build: u32, x64: bool) -> bool {
    x64 && kind == "Client" && major == 10 && (build == 19045 || build >= 22000)
}

#[test]
fn writes_target_only_the_selected_desktop_baselines() {
    assert!(supported_desktop("Client", 10, 19045, true));
    assert!(supported_desktop("Client", 10, 22631, true));
    assert!(!supported_desktop("Client", 10, 19044, true));
    assert!(!supported_desktop("Server", 10, 26100, true));
    assert!(!supported_desktop("Client", 10, 26100, false));
}

#[cfg(windows)]
mod windows {
    use crate::{
        config::Config,
        host::Host,
        paths::{is_local, same_path},
    };
    use std::{
        ffi::{OsString, c_void},
        fs::File,
        os::windows::{
            ffi::{OsStrExt, OsStringExt},
            fs::MetadataExt,
            io::FromRawHandle,
        },
        path::{Path, PathBuf},
        ptr::{addr_of_mut, null, null_mut},
    };
    use windows_sys::Win32::{
        Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, LocalFree},
        Security::{Authorization::*, *},
        Storage::FileSystem::{
            CREATE_NEW, CreateDirectoryW, CreateFileW, FILE_ATTRIBUTE_REPARSE_POINT,
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_WRITE, OPEN_ALWAYS,
        },
        System::{Com::CoTaskMemFree, SystemServices::SE_GROUP_INTEGRITY, Threading::*},
        UI::{
            Shell::*,
            WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId},
        },
    };

    use winreg::{
        RegKey,
        enums::{
            HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY,
            REG_DWORD,
        },
    };
    type Checked<T> = Result<T, String>;

    struct Handle(HANDLE);
    impl Drop for Handle {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
    struct Local(*mut c_void);
    impl Drop for Local {
        fn drop(&mut self) {
            unsafe {
                LocalFree(self.0);
            }
        }
    }

    // SAFETY: callers supply Windows-owned, NUL-terminated UTF-16 strings.
    unsafe fn copy_wide(s: *const u16) -> OsString {
        unsafe {
            let mut n = 0;
            while *s.add(n) != 0 {
                n += 1;
            }
            OsString::from_wide(std::slice::from_raw_parts(s, n))
        }
    }
    fn folder(id: &windows_sys::core::GUID) -> Checked<PathBuf> {
        let mut s = null_mut();
        // KF_FLAG_DONT_VERIFY avoids creating or requiring any folder.
        unsafe {
            if SHGetKnownFolderPath(id, KF_FLAG_DONT_VERIFY as u32, null_mut(), &mut s) < 0
                || s.is_null()
            {
                CoTaskMemFree(s.cast());
                return Err("Cannot locate a Windows known folder".into());
            }
            let p = PathBuf::from(copy_wide(s));
            CoTaskMemFree(s.cast());
            if !is_local(&p) {
                return Err("Expected a local Windows known folder".into());
            }
            Ok(p)
        }
    }
    fn token(process: HANDLE) -> Checked<Handle> {
        let mut t = null_mut();
        // SAFETY: caller keeps the process handle alive through the query.
        if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut t) } == 0 {
            return Err("Cannot query the Windows account token".into());
        }
        Ok(Handle(t))
    }
    unsafe fn sid_string(sid: PSID) -> Checked<String> {
        let mut text = null_mut();
        unsafe {
            if sid.is_null() || ConvertSidToStringSidW(sid, &mut text) == 0 {
                return Err("Cannot identify a security principal".into());
            }
            let _allocation = Local(text.cast());
            Ok(copy_wide(text).to_string_lossy().into_owned())
        }
    }
    fn account(h: HANDLE) -> Checked<String> {
        let mut data = [0usize; 128];
        let mut n = 0;
        // TOKEN_USER contains a pointer into this aligned buffer. Copy the SID
        // before the buffer goes out of scope.
        unsafe {
            if GetTokenInformation(
                h,
                TokenUser,
                data.as_mut_ptr().cast(),
                size_of_val(&data) as u32,
                &mut n,
            ) == 0
            {
                return Err("Cannot identify Windows user".into());
            }
            sid_string((*data.as_ptr().cast::<TOKEN_USER>()).User.Sid)
        }
    }
    fn elevated(h: HANDLE) -> Checked<bool> {
        let mut value = TOKEN_ELEVATION::default();
        let mut n = 0;
        if unsafe {
            GetTokenInformation(
                h,
                TokenElevation,
                (&mut value as *mut TOKEN_ELEVATION).cast(),
                size_of_val(&value) as u32,
                &mut n,
            )
        } == 0
        {
            return Err("Cannot determine elevation".into());
        }
        Ok(value.TokenIsElevated != 0)
    }
    fn current() -> Checked<Handle> {
        token(unsafe { GetCurrentProcess() })
    }

    fn unsplit(token: HANDLE) -> Checked<bool> {
        let mut kind: TOKEN_ELEVATION_TYPE = 0;
        let mut used = 0;
        // SAFETY: the elevation type has a fixed-size integer representation.
        if unsafe {
            GetTokenInformation(
                token,
                TokenElevationType,
                (&mut kind as *mut TOKEN_ELEVATION_TYPE).cast(),
                size_of_val(&kind) as u32,
                &mut used,
            )
        } == 0
        {
            return Err("Cannot verify the desktop's token type".into());
        }
        Ok(kind == TokenElevationTypeDefault)
    }

    fn integrity(token: HANDLE) -> Checked<u32> {
        let mut data = [0usize; 32];
        let mut n = 0;
        // SAFETY: read the final RID while the Windows-populated, aligned label
        // and its embedded integrity SID are still backed by this buffer.
        unsafe {
            if GetTokenInformation(
                token,
                TokenIntegrityLevel,
                data.as_mut_ptr().cast(),
                size_of_val(&data) as u32,
                &mut n,
            ) == 0
            {
                return Err("Cannot determine token integrity".into());
            }
            let sid = (*data.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
            if sid.is_null() || IsValidSid(sid) == 0 || *GetSidSubAuthorityCount(sid) != 1 {
                return Err("Invalid token integrity SID".into());
            }
            Ok(*GetSidSubAuthority(sid, 0))
        }
    }
    // A desktop with no split UAC token (including certain sandbox logons)
    // cannot supply the usual filtered Explorer token. Restrict a separate
    // copy for user-file access. Never fall back to the privileged token.
    fn filtered_desktop(token: &Handle) -> Checked<Handle> {
        let err = || {
            format!(
                "Cannot restrict the desktop token: {}",
                std::io::Error::last_os_error()
            )
        };
        let sid = |text| {
            let mut p = null_mut();
            // SAFETY: both arguments below are NUL-terminated SID constants.
            if unsafe { ConvertStringSidToSidW(text, &mut p) } == 0 {
                return Err(err());
            }
            Ok(Local(p))
        };
        let admins = sid(windows_sys::core::w!("S-1-5-32-544"))?;
        let medium = sid(windows_sys::core::w!("S-1-16-8192"))?;
        let disabled = SID_AND_ATTRIBUTES {
            Sid: admins.0,
            Attributes: 0,
        };
        let label = TOKEN_MANDATORY_LABEL {
            Label: SID_AND_ATTRIBUTES {
                Sid: medium.0,
                Attributes: SE_GROUP_INTEGRITY as u32,
            },
        };
        // SAFETY: all SID allocations are live through the final membership
        // test. Only the explicitly duplicated token is modified.
        unsafe {
            let mut reduced = null_mut();
            if CreateRestrictedToken(
                token.0,
                DISABLE_MAX_PRIVILEGE | LUA_TOKEN,
                1,
                &disabled,
                0,
                null(),
                0,
                null(),
                &mut reduced,
            ) == 0
            {
                return Err(err());
            }
            let reduced = Handle(reduced);
            let mut copy = null_mut();
            if DuplicateTokenEx(
                reduced.0,
                TOKEN_QUERY | TOKEN_IMPERSONATE | TOKEN_ADJUST_DEFAULT,
                null(),
                SecurityImpersonation,
                TokenImpersonation,
                &mut copy,
            ) == 0
            {
                return Err(err());
            }
            let copy = Handle(copy);
            if integrity(copy.0)? > 8192
                && SetTokenInformation(
                    copy.0,
                    TokenIntegrityLevel,
                    (&label as *const TOKEN_MANDATORY_LABEL).cast(),
                    size_of_val(&label) as u32 + GetLengthSid(medium.0),
                ) == 0
            {
                return Err(err());
            }
            let mut admin = 1;
            if CheckTokenMembership(copy.0, admins.0, &mut admin) == 0 {
                return Err(err());
            }
            if admin != 0 || integrity(copy.0)? > 8192 || account(copy.0)? != account(token.0)? {
                return Err("Could not verify a restricted same-user desktop token".into());
            }
            Ok(copy)
        }
    }

    fn desktop_user() -> Checked<Handle> {
        let mut pid = 0;
        unsafe {
            if GetWindowThreadProcessId(GetShellWindow(), &mut pid) == 0 || pid == 0 {
                return Err("An interactive Windows session is required".into());
            }
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if process.is_null() {
                return Err("Cannot check the initiating desktop session".into());
            }
            let process = Handle(process);
            let mut t = null_mut();
            if OpenProcessToken(process.0, TOKEN_QUERY | TOKEN_DUPLICATE, &mut t) == 0 {
                return Err("Cannot access the initiating Windows account".into());
            }
            let user = Handle(t);
            let caller = current()?;
            if account(user.0)? != account(caller.0)? {
                return Err("Use an elevated shell under the same account as the desktop".into());
            }
            if elevated(user.0)? {
                if !unsplit(user.0)? || !unsplit(caller.0)? {
                    return Err("Expected a non-elevated desktop under the same account".into());
                }
                return filtered_desktop(&user);
            }
            Ok(user)
        }
    }

    pub fn as_user<T>(action: impl FnOnce() -> Checked<T>) -> Checked<T> {
        if !elevated(current()?.0)? {
            return action();
        }
        let user = desktop_user()?;
        struct Revert;
        impl Drop for Revert {
            fn drop(&mut self) {
                // Do not continue with an unexpected thread token.
                if unsafe { RevertToSelf() } == 0 {
                    std::process::abort();
                }
            }
        }
        if unsafe { ImpersonateLoggedOnUser(user.0) } == 0 {
            return Err("Cannot enter the initiating user's context".into());
        }
        let _revert = Revert;
        action()
    }

    pub fn locations() -> Checked<(PathBuf, PathBuf, String)> {
        Ok((
            folder(&FOLDERID_ProgramData)?.join("zhdpt/jdkm"),
            folder(&FOLDERID_LocalAppData)?.join("zhdpt/jdkm"),
            account(current()?.0)?,
        ))
    }

    fn trusted(s: &str) -> bool {
        matches!(
            s,
            "S-1-5-18"
                | "S-1-5-32-544"
                | "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464"
        )
    }

    // Reject untrusted owners, writable ACLs and unknown allow-ACE forms rather
    // than trying to simulate arbitrary effective-access evaluation.
    fn protected(path: &Path) -> Checked<()> {
        check_acl(path, false)
    }

    fn check_acl(path: &Path, private: bool) -> Checked<()> {
        let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let mut desc = null_mut();
        let mut dacl = null_mut();
        let mut owner = null_mut();
        let blocked = || {
            format!(
                "Expected an administrator-controlled path: {}",
                path.display()
            )
        };
        unsafe {
            if GetNamedSecurityInfoW(
                name.as_ptr(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut owner,
                null_mut(),
                &mut dacl,
                null_mut(),
                &mut desc,
            ) != 0
            {
                return Err(blocked());
            }
            let _allocation = Local(desc);
            if dacl.is_null() || !trusted(&sid_string(owner)?) {
                return Err(blocked());
            }
            for i in 0..(*dacl).AceCount as u32 {
                let mut p = null_mut();
                if GetAce(dacl, i, &mut p) == 0 || p.is_null() {
                    return Err(blocked());
                }
                let h = &*p.cast::<ACE_HEADER>();
                if h.AceType == 1 {
                    continue;
                } // ACCESS_DENIED_ACE_TYPE
                if h.AceType != 0 || usize::from(h.AceSize) < size_of::<ACCESS_ALLOWED_ACE>() {
                    return Err(blocked());
                }
                let ace = p.cast::<ACCESS_ALLOWED_ACE>();
                // Generic all/write, write DAC/owner, delete, write attributes,
                // delete child, append/create and write data.
                // The private area must not grant even read access to
                // ordinary users, including through inherited child ACEs.
                if !private && (*ace).Mask & 0x500D0156 == 0 {
                    continue;
                }
                let sid = sid_string(addr_of_mut!((*ace).SidStart).cast())?;
                if !private && sid == "S-1-3-0" && u32::from(h.AceFlags) & INHERIT_ONLY_ACE != 0 {
                    continue;
                }
                if !trusted(&sid) {
                    return Err(blocked());
                }
            }
        }
        Ok(())
    }

    pub fn guard(path: &Path) -> Checked<()> {
        if !is_local(path)
            || path
                .components()
                .any(|c| c == std::path::Component::ParentDir)
        {
            return Err("Expected a local absolute path without parent traversal".into());
        }
        for p in path.ancestors() {
            if p.parent().is_none() {
                break;
            }
            match p.symlink_metadata() {
                Ok(meta) if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 => {
                    return Err(format!("Unexpected reparse point at {}", p.display()));
                }
                Ok(_) => (),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(e) => return Err(e.to_string()),
            }
        }
        Ok(())
    }

    // Explicit Administrators ownership keeps subsequent checks independent
    // of the creating administrator's token default owner. Never rewrite the
    // ACL of any existing object to make validation pass.
    fn with_acl<T>(
        private: bool,
        directory: bool,
        create: impl FnOnce(&SECURITY_ATTRIBUTES) -> Checked<T>,
    ) -> Checked<T> {
        let acl = match (private, directory) {
            (true, true) => "O:BAG:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)",
            (false, true) => "O:BAG:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FRFX;;;BU)",
            (true, false) => "O:BAG:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)",
            (false, false) => "O:BAG:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;FR;;;BU)",
        };
        let s: Vec<_> = acl.encode_utf16().chain([0]).collect();
        let mut desc = null_mut();
        // SAFETY: all SDDL strings are fixed and NUL-terminated. The descriptor
        // remains live for the synchronous creation call.
        unsafe {
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                s.as_ptr(),
                SDDL_REVISION_1,
                &mut desc,
                null_mut(),
            ) == 0
            {
                return Err("Cannot prepare protected storage".into());
            }
        }
        let _allocation = Local(desc);
        create(&SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: desc,
            bInheritHandle: 0,
        })
    }

    fn create_protected(p: &Path, private: bool) -> Checked<()> {
        guard(p)?;
        if !p.try_exists().map_err(|e| e.to_string())? {
            let path: Vec<_> = p.as_os_str().encode_wide().chain([0]).collect();
            with_acl(private, true, |attrs| {
                if unsafe { CreateDirectoryW(path.as_ptr(), attrs) } == 0 {
                    return Err(std::io::Error::last_os_error().to_string());
                }
                Ok(())
            })?;
        }
        if !check_existing(p, true, private)? {
            return Err("Protected directory disappeared before verification".into());
        }
        Ok(())
    }

    fn check_existing(path: &Path, directory: bool, private: bool) -> Checked<bool> {
        guard(path)?;
        let meta = match path.symlink_metadata() {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e.to_string()),
        };
        if (directory && !meta.is_dir()) || (!directory && !meta.is_file()) {
            return Err(format!("Unexpected storage object: {}", path.display()));
        }
        check_acl(path, private)?;
        Ok(true)
    }

    /// Validate the public side without opening private directories or
    /// creating anything. Ordinary users can inspect initialized state.
    pub fn check_live_store(machine: &Path) -> Checked<()> {
        if !same_path(machine, &folder(&FOLDERID_ProgramData)?.join("zhdpt/jdkm")) {
            return Err("Unexpected machine ownership path".into());
        }
        check_existing(machine.parent().ok_or("Invalid state parent")?, true, false)?;
        check_existing(machine, true, false)?;
        for file in [
            "state.json",
            "state-journal.json",
            "schedules.json",
            "history.json",
        ] {
            check_existing(&machine.join(file), false, false)?;
        }
        Ok(())
    }

    /// Only the live machine state and private journals need a machine ACL.
    /// Per-account files inherit their user directory's ACL under impersonation.
    pub(crate) fn state_file(path: &Path, lock: bool) -> Checked<Option<File>> {
        let parent = path.parent().ok_or("Missing state parent")?;
        if !parent
            .file_name()
            .is_some_and(|p| p.eq_ignore_ascii_case("jdkm") || p.eq_ignore_ascii_case("private"))
        {
            return Ok(None);
        }
        let machine = folder(&FOLDERID_ProgramData)?.join("zhdpt/jdkm");
        let private = same_path(parent, &machine.join("private"));
        if !private && !same_path(parent, &machine) {
            return Ok(None);
        }
        check_live_store(&machine)?;
        if private {
            check_acl(parent, true)?;
        }
        if lock {
            check_existing(path, false, false)?;
        }
        let name: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
        with_acl(private, false, |attrs| {
            // SAFETY: name and attrs remain valid until CreateFileW returns.
            // No sharing grants the writer lock for the handle lifetime.
            let handle = unsafe {
                CreateFileW(
                    name.as_ptr(),
                    FILE_GENERIC_WRITE,
                    0,
                    attrs,
                    if lock { OPEN_ALWAYS } else { CREATE_NEW },
                    FILE_FLAG_OPEN_REPARSE_POINT,
                    null_mut(),
                )
            };
            if handle == INVALID_HANDLE_VALUE {
                return Err(std::io::Error::last_os_error().to_string());
            }
            // SAFETY: this new, owned handle is closed once by File.
            Ok(Some(unsafe { File::from_raw_handle(handle) }))
        })
    }

    /// Check the actual home and both executables before adding any of
    /// them to a machine-wide path. A protected parent alone is insufficient.
    pub fn managed_home(path: &Path) -> Checked<()> {
        let pf = folder(&FOLDERID_ProgramFilesX64)?;
        let vendor = path.parent().ok_or("Invalid JDK home")?;
        if !["Java", "Eclipse Adoptium"]
            .iter()
            .any(|v| same_path(vendor, &pf.join(v)))
        {
            return Err("JDK home must be directly below the vendor root".into());
        }
        for p in [pf, vendor.into(), path.into(), path.join("bin")] {
            if !check_existing(&p, true, false)? {
                return Err("A managed JDK directory disappeared".into());
            }
        }
        for name in ["release", "bin/java.exe", "bin/javac.exe"] {
            if !check_existing(&path.join(name), false, false)? {
                return Err(format!("A managed JDK file disappeared: {name}"));
            }
        }
        Ok(())
    }

    fn desktop_target() -> Checked<(u32, RegKey)> {
        use windows_sys::Win32::System::SystemInformation::{
            IMAGE_FILE_MACHINE_AMD64, IMAGE_FILE_MACHINE_UNKNOWN,
        };
        let mut process = 0;
        let mut native = 0;
        // GetNativeSystemInfo can report emulated x64 on ARM64.
        // SAFETY: both outputs are writable and the process handle is borrowed.
        let x64 = cfg!(target_arch = "x86_64")
            && unsafe { IsWow64Process2(GetCurrentProcess(), &mut process, &mut native) } != 0
            && process == IMAGE_FILE_MACHINE_UNKNOWN
            && native == IMAGE_FILE_MACHINE_AMD64;
        let key = RegKey::predef(HKEY_LOCAL_MACHINE)
            .open_subkey_with_flags(
                r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
                KEY_READ | KEY_WOW64_64KEY,
            )
            .map_err(|_| "Cannot verify Windows edition")?;
        let kind: String = key.get_value("InstallationType").unwrap_or_default();
        let major: u32 = key
            .get_value("CurrentMajorVersionNumber")
            .unwrap_or_default();
        let build: String = key.get_value("CurrentBuildNumber").unwrap_or_default();
        let build = build.parse().unwrap_or_default();
        if !super::supported_desktop(&kind, major, build, x64) {
            return Err(
                "Unsupported system. Writes require Windows 10 22H2 or Windows 11 on x64.".into(),
            );
        }
        Ok((build, key))
    }

    fn uninstall_key(code: &str, view: u32) -> std::io::Result<RegKey> {
        let path = format!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\{code}");
        RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(path, KEY_QUERY_VALUE | view)
    }

    fn absent(code: &str, view: u32) -> bool {
        uninstall_key(code, view).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    }

    /// Discovery skips incomplete registrations. Recovery must verify that
    /// even an empty key has disappeared from both machine views.
    pub(crate) fn verify_key_absent(code: &str) -> Checked<()> {
        if absent(code, KEY_WOW64_64KEY) && absent(code, KEY_WOW64_32KEY) {
            Ok(())
        } else {
            Err("The original MSI registration remains or cannot be inspected".into())
        }
    }

    /// WinGet also searches the 32-bit machine view. A GUID alone doesn't
    /// establish that the selected uninstall entry uses Windows Installer.
    pub(crate) fn msi_removal_build(code: &str) -> Checked<(u32, u32)> {
        let (build, os) = desktop_target()?;
        let revision = os
            .get_value("UBR")
            .map_err(|_| "Cannot verify Windows update revision")?;
        let msi = uninstall_key(code, KEY_WOW64_64KEY)
            .and_then(|key| key.get_raw_value("WindowsInstaller"))
            .is_ok_and(|v| v.vtype == REG_DWORD && v.bytes.as_ref() == 1u32.to_le_bytes());
        if !msi || !absent(code, KEY_WOW64_32KEY) {
            return Err("Cannot verify a unique x64 machine Windows Installer registration".into());
        }
        Ok((build, revision))
    }

    pub fn check_operator() -> Checked<()> {
        desktop_target()?;
        if !elevated(current()?.0)? {
            return Err(
                "Machine writes require an elevated terminal under the same signed-in account"
                    .into(),
            );
        }
        desktop_user()?;
        Ok(())
    }

    pub fn preflight(c: &Config, h: &Host, profile: Option<&Path>) -> Checked<()> {
        check_operator()?;
        let pf = folder(&FOLDERID_ProgramFilesX64)?;
        if !same_path(&pf, &h.program_files)
            || !h
                .user_home
                .as_ref()
                .is_some_and(|p| folder(&FOLDERID_Profile).is_ok_and(|v| same_path(p, &v)))
        {
            return Err(
                "Program Files or the user profile differs from the Windows account".into(),
            );
        }
        let (machine, user, _) = locations()?;
        if !std::env::var_os("ProgramData")
            .is_some_and(|d| same_path(&PathBuf::from(d).join("zhdpt/jdkm"), &machine))
        {
            return Err("Unexpected ProgramData root".into());
        }
        if let Some(p) = profile {
            let p = std::path::absolute(p).map_err(|e| e.to_string())?;
            machine_target(&p)?;
            protected(&p)?;
        }
        if !c.links.root.ancestors().any(|a| same_path(a, &pf)) {
            return Err(
                "Live global junctions require a protected parent under Program Files".into(),
            );
        }
        guard(&c.links.root)?;
        for path in [
            c.links.root.clone(),
            pf.join("Java").join(&c.links.vendor_directory),
            pf.join("Eclipse Adoptium").join(&c.links.vendor_directory),
        ] {
            guard(&path)?;
            for ancestor in path.ancestors() {
                if ancestor.try_exists().map_err(|e| e.to_string())? {
                    protected(ancestor)?;
                }
                if same_path(ancestor, &pf) {
                    break;
                }
            }
        }
        guard(&user)?;
        check_live_store(&machine)?;
        create_protected(machine.parent().ok_or("Invalid machine directory")?, false)?;
        create_protected(&machine, false)?;
        check_existing(&machine.join("config.toml"), false, false)?;
        create_protected(&machine.join("private"), true)?;
        create_protected(&machine.join("private/backups"), true)?;
        check_existing(&machine.join("private/repair.json"), false, true)?;
        check_existing(&machine.join("private/package.json"), false, true)?;
        check_existing(&machine.join("private/retirement.json"), false, true)?;
        for entry in std::fs::read_dir(&machine).map_err(|e| e.to_string())? {
            let path = entry.map_err(|e| e.to_string())?.path();
            guard(&path)?;
            protected(&path)?;
        }
        Ok(())
    }

    pub fn machine_target(file: &Path) -> Checked<()> {
        guard(file)?;
        let parent = file.parent().ok_or("Invalid installation path")?;
        let program_data = folder(&FOLDERID_ProgramData)?;
        for p in parent.ancestors() {
            if p.parent().is_none() || same_path(p, &program_data) {
                break;
            }
            protected(p)?;
        }
        if parent.parent().is_none() || same_path(parent, &program_data) {
            return Err("Machine files require a protected application directory".into());
        }
        if file.try_exists().map_err(|e| e.to_string())? {
            protected(file)?;
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn restricted_user_token_keeps_its_owner_and_leaves_the_process_unchanged() {
            let mut token = null_mut();
            // SAFETY: open an inspection/duplication handle only to this test
            // process. No impersonation, elevation or filesystem writes.
            assert_ne!(
                unsafe {
                    OpenProcessToken(
                        GetCurrentProcess(),
                        TOKEN_QUERY | TOKEN_DUPLICATE,
                        &mut token,
                    )
                },
                0
            );
            let source = Handle(token);
            let original = elevated(source.0).unwrap();
            let reduced = filtered_desktop(&source).unwrap();
            assert_eq!(account(reduced.0).unwrap(), account(source.0).unwrap());
            assert_eq!(original, elevated(current().unwrap().0).unwrap());
        }
    }
}
#[cfg(windows)]
pub use windows::*;

#[cfg(not(windows))]
mod unsupported {
    use crate::{config::Config, host::Host};
    use std::path::{Path, PathBuf};
    #[cfg(test)]
    pub(crate) fn msi_removal_build(_: &str) -> Result<(u32, u32), String> {
        Err("Windows required".into())
    }
    pub fn locations() -> Result<(PathBuf, PathBuf, String), String> {
        Err("Live ownership requires Windows".into())
    }
    pub fn guard(_: &Path) -> Result<(), String> {
        Err("Windows required".into())
    }
    pub fn preflight(_: &Config, _: &Host, _: Option<&Path>) -> Result<(), String> {
        Err("Windows required".into())
    }
    pub fn check_operator() -> Result<(), String> {
        Err("Windows required".into())
    }
    pub fn machine_target(_: &Path) -> Result<(), String> {
        Err("Windows required".into())
    }
    pub fn managed_home(_: &Path) -> Result<(), String> {
        Err("Windows required".into())
    }
    pub fn check_live_store(_: &Path) -> Result<(), String> {
        Err("Windows required".into())
    }
    pub fn as_user<T>(action: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        action()
    }
}
#[cfg(not(windows))]
pub use unsupported::*;
