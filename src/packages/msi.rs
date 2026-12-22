//! Removal is bound to an owned Windows Installer product, independently
//! of the version currently in the WinGet catalog. Only this module calls
//! the native uninstaller. Recovery has a separate observation-only path.
use super::{Checked, Jdk, Key, Outcome, PathBuf, Snapshot, incomplete, same_path, target};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows::Native;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Details {
    version: String,
    display_name: String,
    publisher: String,
    location: PathBuf,
}

trait Backend {
    /// None means proven absent. A per-user collision or an unreadable
    /// registration is never absence.
    fn inspect(&self, code: &str, all_users: bool) -> Checked<Option<Details>>;
    /// Err is reserved for a rejection before calling Windows Installer.
    fn configure(&self, code: &str) -> Checked<u32>;
}

#[cfg(not(windows))]
struct Native;
#[cfg(not(windows))]
impl Backend for Native {
    fn inspect(&self, _: &str, _: bool) -> Checked<Option<Details>> {
        Err("Windows Installer evidence requires Windows".into())
    }
    fn configure(&self, _: &str) -> Checked<u32> {
        Err("Native MSI removal requires Windows".into())
    }
}

fn product_code(code: &str) -> Checked<String> {
    if !crate::inventory::is_product_code(code) {
        return Err("Invalid MSI product code".into());
    }
    Ok(code.to_ascii_uppercase())
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Product {
    code: String,
    runtime: String,
    expected: Details,
}

impl Product {
    // Inventory has already checked both executables, architecture, package
    // version mapping, vendor naming and the release file. Never infer
    // ownership from these checks or an MSI registration alone.
    pub(super) fn resolve(s: &Snapshot, k: &Key) -> Checked<Self> {
        k.id()?;
        if incomplete(s)
            || s.diagnostics
                .iter()
                .any(|d| d.code == "inventory.discovery" || d.code.starts_with("registry."))
        {
            return Err("Cannot verify the complete machine MSI inventory".into());
        }
        let j = target(s, k)?.ok_or("Missing MSI removal target")?;
        let product = Self::from_jdk(j)?;
        if s.jdks
            .iter()
            .filter_map(|item| item.registration.as_ref())
            .filter(|r| r.product_code.eq_ignore_ascii_case(&product.code))
            .count()
            != 1
        {
            return Err("Ambiguous MSI product code across installed JDKs".into());
        }
        Ok(product)
    }

    fn from_jdk(j: &Jdk) -> Checked<Self> {
        let r = j.registration.as_ref().ok_or("Missing MSI registration")?;
        if !j.managed
            || !j.alias_valid
            || j.architecture != "x64"
            || j.status != "candidate"
            || !same_path(&r.location, &j.home)
            || crate::catalog::package_version(&r.version, j.major).is_none()
        {
            return Err("An owned x64 JDK with verified home, version and alias is required for MSI removal".into());
        }
        Ok(Self {
            code: product_code(&r.product_code)?,
            runtime: j
                .runtime_version
                .as_ref()
                .filter(|v| !v.trim().is_empty())
                .ok_or("Cannot bind native removal without a recorded JDK runtime version")?
                .clone(),
            expected: Details {
                version: r.version.clone(),
                display_name: r.display_name.clone(),
                publisher: r.publisher.clone(),
                location: j.home.clone(),
            },
        })
    }

    fn verify_with(&self, backend: &dyn Backend, all_users: bool) -> Checked<()> {
        let info = backend
            .inspect(&self.code, all_users)?
            .ok_or_else(|| format!("No installed machine MSI for {}", self.code))?;
        let original = &self.expected;
        for (field, agrees) in [
            ("version", info.version == original.version),
            ("name", info.display_name == original.display_name),
            ("publisher", info.publisher == original.publisher),
            (
                "installation directory",
                same_path(&info.location, &original.location),
            ),
        ] {
            if !agrees {
                return Err(format!(
                    "Windows Installer {field} disagrees with the managed JDK for {}",
                    self.code
                ));
            }
        }
        Ok(())
    }

    pub(super) fn verify(&self, all_users: bool) -> Checked<()> {
        self.verify_with(&Native, all_users)
    }

    pub(super) fn remove(
        &self,
        pins: impl FnOnce() -> Checked<()>,
        revalidate: impl FnOnce() -> Checked<()>,
        authorize_launch: impl FnOnce() -> Checked<()>,
    ) -> Checked<Outcome> {
        self.dispatch(&Native, pins, revalidate, authorize_launch)
    }

    fn dispatch(
        &self,
        backend: &dyn Backend,
        pins: impl FnOnce() -> Checked<()>,
        revalidate: impl FnOnce() -> Checked<()>,
        authorize_launch: impl FnOnce() -> Checked<()>,
    ) -> Checked<Outcome> {
        // No network lookups between the local identity check and dispatch.
        pins()?;
        revalidate()?;
        self.verify_with(backend, true)?;
        authorize_launch()?;
        backend.configure(&self.code).map(outcome)
    }
}

fn outcome(status: u32) -> Outcome {
    // Never interpret "unknown product" as a successful uninstall. Keep
    // unexpected statuses in the durable, non-replayable launch phase.
    match status {
        0 => Outcome::Success,
        3010 | 1641 => Outcome::Restart,
        1601 | 1602 | 1603 | 1610 | 1612 | 1618 | 1619 | 1620 | 1625 | 1632 | 1640 => {
            let reason = match status {
                1601 => "Windows Installer service is unavailable",
                1602 => "Windows Installer operation cancelled",
                1618 => "Another installation is running",
                1625 => "Removal is prohibited by system policy",
                1612 => "The installation source is unavailable",
                _ => "Windows Installer could not remove the product",
            };
            Outcome::Failed(format!("{reason} (MSI {status})"))
        }
        _ => Outcome::Indeterminate(format!(
            "Unconfirmed Windows Installer result (MSI {status})"
        )),
    }
}

fn absent_with(backend: &dyn Backend, code: &str) -> Checked<()> {
    if backend.inspect(&product_code(code)?, true)?.is_some() {
        return Err("Windows Installer still reports the removed product".into());
    }
    Ok(())
}

pub(super) fn absent(code: &str) -> Checked<()> {
    absent_with(&Native, code)
}

#[cfg(test)]
mod tests;
