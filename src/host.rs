//! The only live Windows inputs to a scan. Tests supply these observations directly.
use crate::Diagnostic;
use std::path::PathBuf;

#[derive(Debug, Clone, serde::Serialize)]
pub struct Registration {
    pub product_code: String,
    pub display_name: String,
    pub publisher: String,
    pub version: String,
    pub location: PathBuf,
}

#[derive(Default, Debug)]
pub struct Host {
    pub program_files: PathBuf,
    pub user_home: Option<PathBuf>,
    pub maven_homes: Vec<PathBuf>,
    pub machine_java_home: Option<PathBuf>,
    pub user_java_home: Option<PathBuf>,
    pub process_java_home: Option<PathBuf>,
    pub oracle_registered_home: Option<PathBuf>,
    pub machine_path: Vec<PathBuf>,
    pub process_path: Vec<PathBuf>,
    pub registrations: Vec<Registration>,
    pub diagnostics: Vec<Diagnostic>,
}

#[cfg(windows)]
mod windows {
    use super::*;
    use crate::paths::is_local;
    use std::{env, ffi::OsString, io};
    use winreg::{
        RegKey,
        enums::{
            HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_READ, KEY_WOW64_64KEY,
        },
    };

    fn value(key: &RegKey, name: &str) -> Option<OsString> {
        key.get_value::<OsString, _>(name)
            .ok()
            .filter(|s| !s.is_empty())
    }

    fn registrations(warnings: &mut Vec<Diagnostic>) -> io::Result<Vec<Registration>> {
        let uninstall = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
            KEY_READ | KEY_WOW64_64KEY,
        )?;
        let mut items = Vec::new();
        let mut unreadable = 0;
        for name in uninstall.enum_keys() {
            let Ok(product_code) = name else {
                unreadable += 1;
                continue;
            };
            let Ok(key) =
                uninstall.open_subkey_with_flags(&product_code, KEY_QUERY_VALUE | KEY_WOW64_64KEY)
            else {
                unreadable += 1;
                continue;
            };
            let Some(location) = value(&key, "InstallLocation").map(PathBuf::from) else {
                continue;
            };
            let text = |key_name: &str| key.get_value::<String, _>(key_name).unwrap_or_default();
            let display_name = text("DisplayName");
            if !(display_name.starts_with("Java(TM) SE Development Kit ")
                || display_name.starts_with("Eclipse Temurin JDK "))
            {
                continue;
            }
            items.push(Registration {
                product_code,
                display_name,
                location,
                version: text("DisplayVersion"),
                publisher: text("Publisher"),
            });
        }
        if unreadable > 0 {
            warnings.push(Diagnostic::warning("registry.partial",format!("{unreadable} uninstall keys could not be inspected. Registration evidence is incomplete.")));
        }
        Ok(items)
    }

    fn env_dir(name: &str) -> Option<PathBuf> {
        env::var_os(name)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
    }

    // A javapath shim is a launcher. This registry hint is separate from the
    // verified executable identity and does not establish what it actually runs.
    fn oracle_registered_home() -> Option<PathBuf> {
        let key = RegKey::predef(HKEY_LOCAL_MACHINE)
            .open_subkey_with_flags(r"SOFTWARE\JavaSoft\JDK", KEY_READ | KEY_WOW64_64KEY)
            .ok()?;
        let version: String = key.get_value("CurrentVersion").ok()?;
        if version.is_empty() || !version.bytes().all(|c| c.is_ascii_digit() || c == b'.') {
            return None;
        }
        let current = key.open_subkey(version).ok()?;
        value(&current, "JavaHome")
            .map(PathBuf::from)
            .filter(|p| is_local(p))
    }

    pub fn capture() -> Result<Host, String> {
        let program_files = env_dir("ProgramW6432")
            .or_else(|| env_dir("ProgramFiles"))
            .filter(|p| is_local(p))
            .ok_or("Missing local Program Files directory")?;
        let mut diagnostics = Vec::new();
        let registrations = registrations(&mut diagnostics).unwrap_or_else(|e| {
            diagnostics.push(Diagnostic::warning(
                "registry.unavailable",
                format!("Cannot read machine registrations: {e}"),
            ));
            Vec::new()
        });

        let machine = RegKey::predef(HKEY_LOCAL_MACHINE)
            .open_subkey(r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment");
        let user = RegKey::predef(HKEY_CURRENT_USER).open_subkey("Environment");
        if let Err(e) = &machine {
            diagnostics.push(Diagnostic::warning(
                "environment.unavailable",
                format!("Cannot read machine environment: {e}"),
            ));
        }
        if let Err(e) = &user
            && e.kind() != io::ErrorKind::NotFound
        {
            diagnostics.push(Diagnostic::warning(
                "environment.user_unavailable",
                format!("Cannot read user environment: {e}"),
            ));
        }
        let machine_var = |name| machine.as_ref().ok().and_then(|key| value(key, name));
        let machine_java_home = machine_var("JAVA_HOME").map(PathBuf::from);
        let user_java_home = user
            .ok()
            .and_then(|key| value(&key, "JAVA_HOME"))
            .map(PathBuf::from);
        let machine_path = env::split_paths(&machine_var("Path").unwrap_or_default()).collect();
        let process_path: Vec<_> =
            env::split_paths(&env::var_os("PATH").unwrap_or_default()).collect();
        let maven_bins = process_path.iter().filter_map(|bin| {
            if !bin.file_name()?.eq_ignore_ascii_case("bin") {
                return None;
            }
            let launcher = bin.join("mvn.cmd");
            let home = bin.parent()?;
            (is_local(&launcher) && launcher.is_file()).then(|| home.to_owned())
        });
        let maven_homes = ["MAVEN_HOME", "M2_HOME"]
            .into_iter()
            .filter_map(env_dir)
            .chain(maven_bins)
            .collect();
        Ok(Host {
            program_files,
            user_home: env_dir("USERPROFILE"),
            maven_homes,
            machine_java_home,
            oracle_registered_home: oracle_registered_home(),
            user_java_home,
            process_java_home: env_dir("JAVA_HOME"),
            machine_path,
            process_path,
            registrations,
            diagnostics,
        })
    }
}

#[cfg(windows)]
pub use windows::capture;

#[cfg(not(windows))]
pub fn capture() -> Result<Host, String> {
    Err("Live JDK inventory requires Windows x64. Portable tests use recorded inputs.".into())
}
