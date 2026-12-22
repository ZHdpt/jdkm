//! One mutation per approved operation. The caller owns the writer lock,
//! lifecycle and retention decisions, journal, and post-install rescan.
use super::{Outcome, Winget, supports};
use crate::catalog::{Evidence, package_version};
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(test)]
#[path = "execute_tests.rs"]
mod tests;

#[derive(Clone, Debug)]
pub enum PackageOperation {
    Install(Evidence),
    Upgrade(Evidence),
}

impl Outcome {
    #[cfg(any(windows, test))]
    pub(super) fn from_exit(code: u32) -> Self {
        match code {
            0 => Self::Success,
            0x8A150109..=0x8A15010B | 3010 | 1641 | 0x80070BC2 | 0x80070669 => Self::Restart,
            _ if super::known_failure(code).is_some() => Self::Failed(super::failure(code)),
            // A crashed or killed client may leave Windows Installer running.
            _ => Self::Indeterminate(super::failure(code)),
        }
    }
}

pub(super) fn unpinned(status: Option<bool>) -> Result<(), String> {
    match status {
        Some(false) => Ok(()),
        Some(true) => Err("WinGet pin prevents this operation".into()),
        None => Err("WinGet pin status is unknown".into()),
    }
}

impl Winget {
    #[cfg(test)]
    fn change(&self, operation: &PackageOperation) -> Result<Outcome, String> {
        self.change_authorized(operation, &|| Ok(()))
    }

    /// Err signals preflight rejection. A started command is never retried.
    /// Success still requires verification against the resulting inventory.
    pub(crate) fn change_authorized(
        &self,
        operation: &PackageOperation,
        check: &dyn Fn() -> Result<(), String>,
    ) -> Result<Outcome, String> {
        use PackageOperation::*;
        self.network.validate()?;
        let (cmd, e) = match operation {
            Install(e) => ("install", e),
            Upgrade(e) => ("upgrade", e),
        };
        let help = (self.run)(&[cmd, "--help"])?;
        let mut args = vec![
            cmd,
            "--source",
            "winget",
            "--exact",
            "--scope",
            "machine",
            "--silent",
            "--disable-interactivity",
        ];
        if e.key.id()? != e.id || !matches!(e.installer_type.as_str(), "wix" | "msi") {
            return Err("Unsupported installer or package ID".into());
        }
        let next = package_version(&e.available, e.key.major).ok_or("Invalid package version")?;
        if matches!(operation, Install(_)) {
            if e.installed.is_some() {
                return Err("Installation requires an absent product".into());
            }
            args.push("--no-upgrade");
        } else {
            let current = e
                .installed
                .as_deref()
                .and_then(|value| package_version(value, e.key.major))
                .ok_or("Upgrade requires an exact installed version")?;
            if current >= next {
                return Err("Only a newer same-major version may be applied".into());
            }
            unpinned(e.pinned)?;
        }
        args.extend([
            "--id",
            &e.id,
            "--version",
            &e.available,
            "--architecture",
            "x64",
            "--installer-type",
            &e.installer_type,
        ]);
        self.route(&mut args)?;
        // Capabilities for queries are checked by probe(). Some older clients
        // expose a flag on show but omit it on upgrade.
        for flag in args.iter().filter(|a| a.starts_with("--")) {
            if !supports(&help, flag) {
                return Err(format!("WinGet {cmd} lacks a required option"));
            }
        }
        let fresh = self.lookup(&e.id, e.key.major, e.installed.as_deref())?;
        if matches!(operation, Upgrade(_)) {
            unpinned(fresh.pinned)?;
        }
        if fresh.version != e.available
            || fresh.url != e.url
            || fresh.installer_type != e.installer_type
            || !fresh.sha256.eq_ignore_ascii_case(&e.sha256)
        {
            return Err("Installer evidence changed since review. Refresh the plan.".into());
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| "Invalid system time")?
            .as_secs();
        if !e.fresh(now) {
            return Err("Vendor evidence expired or clock changed".into());
        }
        check()?;
        (self.mutate)(&args)
    }
}
