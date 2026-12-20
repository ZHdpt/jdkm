//! One mutation per approved operation. The caller owns the writer lock,
//! lifecycle and retention decisions, journal, and post-install rescan.
use super::{Winget, supports};
use crate::{
    catalog::{Evidence, Key, package_version},
    config::{Config, Uniqueness},
    host::{self, Host},
    inventory,
};
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(test)]
#[path = "execute_tests.rs"]
mod tests;

#[derive(Clone, Debug)]
pub enum PackageOperation {
    Install(Evidence),
    Upgrade(Evidence),
    Remove {
        key: Key,
        product_code: String,
        installed: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Success,
    Restart,
    Failed(String),
    Indeterminate(String),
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

// A WinGet package ID and a product code identify different objects. Resolve
// the unique current x64 machine registration before targeting any product.
fn removal_identity(host: &Host, key: &Key, product: &str, version: &str) -> Result<(), String> {
    if host
        .diagnostics
        .iter()
        .any(|d| d.code.starts_with("registry."))
    {
        return Err("Incomplete machine registration scan".into());
    }
    if host
        .registrations
        .iter()
        .filter(|r| r.product_code.eq_ignore_ascii_case(product))
        .count()
        != 1
    {
        return Err("Missing or ambiguous MSI product code".into());
    }
    let mut config = Config::default();
    config.distribution.uniqueness = Uniqueness::VendorMajor;
    let mut warnings = vec![];
    let jdks = inventory::inspect(&config, host, &mut warnings);
    if warnings
        .iter()
        .any(|d| d.code == "inventory.unmatched_product")
    {
        return Err("Unmatched JDK registration during removal".into());
    }
    let mut matches = jdks
        .iter()
        .filter(|j| j.major == key.major && j.vendor == key.vendor);
    if let Some(jdk) = matches.next()
        && matches.next().is_none()
        && jdk.status == "candidate"
        && let Some(r) = &jdk.registration
        && r.product_code == product
        && r.version == version
    {
        return Ok(());
    }
    Err("Expected an unchanged, unambiguous installed MSI product".into())
}

impl Winget {
    #[cfg(test)]
    fn change(&self, operation: &PackageOperation) -> Result<Outcome, String> {
        self.change_checked(operation, host::capture)
    }

    /// Err signals preflight rejection. A started command is never retried.
    /// Success still requires verification against the resulting inventory.
    pub(crate) fn change_authorized(
        &self,
        operation: &PackageOperation,
        check: &dyn Fn() -> Result<(), String>,
    ) -> Result<Outcome, String> {
        self.dispatch(operation, host::capture, check)
    }

    #[cfg(test)]
    fn change_checked(
        &self,
        operation: &PackageOperation,
        observe: impl FnOnce() -> Result<Host, String>,
    ) -> Result<Outcome, String> {
        self.dispatch(operation, observe, &|| Ok(()))
    }

    fn dispatch(
        &self,
        operation: &PackageOperation,
        observe: impl FnOnce() -> Result<Host, String>,
        check: &dyn Fn() -> Result<(), String>,
    ) -> Result<Outcome, String> {
        use PackageOperation::*;
        self.network.validate()?;
        let cmd = match operation {
            Install(_) => "install",
            Upgrade(_) => "upgrade",
            Remove { .. } => "uninstall",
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
        match operation {
            Install(e) | Upgrade(e) => {
                if e.key.id()? != e.id || !matches!(e.installer_type.as_str(), "wix" | "msi") {
                    return Err("Unsupported installer or package ID".into());
                }
                let next =
                    package_version(&e.available, e.key.major).ok_or("Invalid package version")?;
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
            }
            Remove {
                key,
                product_code,
                installed,
            } => {
                package_version(installed, key.major).ok_or("Invalid installed package version")?;
                args.extend(["--product-code", product_code, "--version", installed]);
            }
        }
        self.route(&mut args)?;
        // Capabilities for queries are checked by probe(). Some older clients
        // expose a flag on show but omit it on upgrade or uninstall.
        for flag in args.iter().filter(|a| a.starts_with("--")) {
            if !supports(&help, flag) {
                return Err(format!("WinGet {cmd} lacks a required option"));
            }
        }
        match operation {
            Install(e) | Upgrade(e) => {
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
            }
            Remove {
                key,
                product_code,
                installed,
            } => {
                self.qualified_removal(key, product_code, installed)?;
                removal_identity(&observe()?, key, product_code, installed)?;
            }
        }
        check()?;
        (self.mutate)(&args)
    }
}
