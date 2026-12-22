//! Compare recorded identities with a complete observation. Confirming absence
//! confers no permission to reinstall, release, or bypass pending recovery.
use super::{Checked, Config, Host, Key, Record, Recorded, Records, Snapshot, same_path};
use crate::{catalog::package_version, config::Uniqueness, inventory, paths::is_local};
use std::io::ErrorKind;

fn absent(p: &Recorded, c: &Config, h: &Host, s: &Snapshot) -> bool {
    let k = &p.key;
    if !c.distribution.allowed.contains(&k.vendor)
        || s.jdks.iter().any(|j| {
            same_path(&j.home, &p.home)
                || j.major == k.major
                    && (j.vendor == k.vendor || c.distribution.uniqueness == Uniqueness::Major)
        })
        || h.registrations.iter().any(|r| {
            r.product_code.eq_ignore_ascii_case(&p.code) || same_path(&r.location, &p.home)
        })
        || !inventory::is_product_code(&p.code)
        || package_version(&p.version, k.major).is_none()
    {
        return false;
    }
    // A different Program Files root, an inaccessible drive, or a dangling
    // reparse point at the old home cannot establish removal.
    let Some(parent) = p.home.parent() else {
        return false;
    };
    if !inventory::roots(&h.program_files)
        .iter()
        .any(|(vendor, root)| *vendor == k.vendor && same_path(root, parent))
        || !is_local(&p.home)
        || !h.program_files.is_dir()
        || !p
            .home
            .symlink_metadata()
            .is_err_and(|e| e.kind() == ErrorKind::NotFound)
    {
        return false;
    }
    // Discovery can skip incomplete uninstall keys. Probe both registry
    // views, including keys that lack a display name or installation path.
    #[cfg(windows)]
    if crate::platform::guard(&p.home).is_err()
        || crate::platform::verify_key_absent(&p.code).is_err()
    {
        return false;
    }
    true
}

impl Records {
    /// The caller must supply a snapshot of this host and separately check
    /// for pending package and integration operations before acting.
    pub fn missing(&self, c: &Config, h: &Host, s: &Snapshot) -> Vec<Recorded> {
        if h.diagnostics.iter().chain(&s.diagnostics).any(|d| {
            d.code.starts_with("registry.")
                || matches!(
                    d.code.as_str(),
                    "inventory.discovery"
                        | "inventory.registration"
                        | "inventory.unmatched_product"
                )
        }) || h.registrations.iter().any(|row| {
            !s.jdks
                .iter()
                .filter_map(|j| j.registration.as_ref())
                .any(|r| {
                    r.product_code.eq_ignore_ascii_case(&row.product_code)
                        && same_path(&r.location, &row.location)
                })
        }) {
            return vec![];
        }
        self.machine
            .packages
            .iter()
            .filter(|p| absent(p, c, h, s))
            .cloned()
            .collect()
    }

    /// Relinquish ownership in a proposed revision only. Never remove a link,
    /// installation or XML element. The caller resolves fixed selection rules,
    /// account obligations and profile policy before publishing the revision.
    pub fn release(&mut self, k: &Key) -> Checked<()> {
        let m = &mut self.machine;
        if m.transitions.iter().any(|t| t.successor == *k) {
            return Err("This release still protects an older predecessor".into());
        }
        let i = m
            .packages
            .iter()
            .position(|p| p.key == *k)
            .ok_or("No managed product for this vendor and major")?;
        let product = m.packages.remove(i);
        m.links
            .retain(|link| !same_path(&link.target, &product.home));
        let unrelated = |row: &Record| row.major != k.major || row.vendor != k.vendor;
        m.installation.retain(unrelated);
        self.user.entries.retain(unrelated);
        if m.active.as_ref() == Some(k) {
            m.active = None;
        }
        if m.track.as_ref() == Some(k) {
            m.track = None;
        }
        m.vendor_defaults.retain(|key| key != k);
        m.retained_lts.retain(|key| key != k);
        m.transitions.retain(|t| t.predecessor != *k);
        Ok(())
    }
}

#[cfg(test)]
#[path = "reconcile_tests.rs"]
mod tests;
