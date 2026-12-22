//! Ownership is always explicit and bound to a corroborated product. A new
//! Windows account can reuse packages without inheriting another user's XML.
use crate::{
    Diagnostic, Snapshot,
    catalog::Key,
    config::{Config, DefaultSelection, DefaultStrategy},
    host::Host,
    inspect,
    integrations::{self, OwnedLink},
    inventory::Jdk,
    paths::same_path,
    plan::{Action, Intent, Plan, Planner},
    store::{Store, View, Writer},
    toolchains::{self, Record},
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

mod reconcile;

type Checked<T> = Result<T, String>;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Recorded {
    pub key: Key,
    pub code: String,
    pub version: String,
    pub home: PathBuf,
    pub runtime: Option<String>,
}

pub fn key(j: &Jdk) -> Key {
    Key::new(j.major, &j.vendor)
}

impl Recorded {
    fn identify(j: &Jdk) -> Option<Self> {
        let reg = j.registration.as_ref()?;
        (j.status == "candidate").then(|| Self {
            key: key(j),
            code: reg.product_code.clone(),
            version: reg.version.clone(),
            home: j.home.clone(),
            runtime: j.runtime_version.clone(),
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(deny_unknown_fields)]
pub struct Machine {
    schema: u32,
    pub packages: Vec<Recorded>,
    pub links: Vec<OwnedLink>,
    pub selection: Option<DefaultSelection>,
    pub active: Option<Key>,
    pub vendor_defaults: Vec<Key>,
    pub track: Option<Key>,
    #[serde(default)]
    pub transitions: Vec<crate::retention::Transition>,
    #[serde(default)]
    pub retained_lts: Vec<Key>,
    pub installation: Vec<Record>,
}

impl Machine {
    pub(crate) fn retain_lts(&mut self, k: &Key) {
        if !self.retained_lts.contains(k) {
            self.retained_lts.push(k.clone());
            self.retained_lts.sort();
        }
    }

    /// A verified LTS holds its retention role from the first enrollment.
    pub(crate) fn enroll(&mut self, k: &Key, lts: bool) {
        self.track = Some(k.clone());
        if lts {
            self.retain_lts(k);
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct User {
    schema: u32,
    entries: Vec<Record>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Records {
    pub machine: Machine,
    pub user: User,
}

pub fn live_store() -> Checked<Store> {
    let (machine, user, sid) = crate::platform::locations()?;
    crate::platform::check_live_store(&machine)?;
    Ok(Store { machine, user, sid })
}

impl Records {
    pub(crate) fn forget_retired(&mut self, j: &Jdk) -> Checked<()> {
        let identity = Recorded::identify(j).ok_or("Missing retirement product")?;
        let index = self
            .machine
            .packages
            .iter()
            .position(|p| *p == identity)
            .ok_or("Retirement product no longer managed")?;
        self.machine.packages.remove(index);
        self.machine.links.retain(|l| !same_path(&l.path, &j.alias));
        self.machine.transitions.retain(|t| t.predecessor != key(j));
        Ok(())
    }

    /// Called only with an installation verified against a specific operation.
    pub(crate) fn record_installation(&mut self, j: &Jdk, prior: Option<&str>) -> Checked<()> {
        let observed = Recorded::identify(j).ok_or("Cannot identify the installed product")?;
        if self.machine.packages.iter().any(|p| {
            p.key != observed.key && (p.code == observed.code || same_path(&p.home, &observed.home))
        }) {
            return Err("Product conflicts with a different managed installation".into());
        }
        match (
            self.machine
                .packages
                .iter_mut()
                .find(|p| p.key == observed.key),
            prior,
        ) {
            (Some(p), Some(code)) if p.code == code => *p = observed,
            (None, None) => self.machine.packages.push(observed),
            _ => return Err("The prior product code no longer matches ownership".into()),
        }
        Ok(())
    }
    pub fn decode(view: &View) -> Checked<Self> {
        let machine: Machine = match view.machine.as_ref() {
            Some(m) => {
                serde_json::from_value(m.clone()).map_err(|_| "Invalid machine ownership record")?
            }
            None => Machine {
                schema: 1,
                ..Default::default()
            },
        };
        let user: User = match view.user.as_ref() {
            Some(u) => {
                serde_json::from_value(u.clone()).map_err(|_| "Invalid Maven ownership record")?
            }
            None => User {
                schema: 1,
                entries: vec![],
            },
        };
        if machine.schema != 1 || user.schema != 1 {
            return Err("Unsupported ownership schema".into());
        }
        for (i, p) in machine.packages.iter().enumerate() {
            if p.code.is_empty()
                || !p.home.is_absolute()
                || machine.packages[..i]
                    .iter()
                    .any(|o| o.key == p.key || o.code == p.code || same_path(&o.home, &p.home))
            {
                return Err("Ambiguous machine ownership".into());
            }
        }
        Ok(Self { machine, user })
    }

    pub fn effective(&self, profile: &Config) -> Config {
        let mut c = profile.clone();
        if let Some(saved) = &self.machine.selection {
            c.default = saved.clone();
        }
        c
    }

    pub fn entries(&self, c: &Config) -> &[Record] {
        if c.maven.target == "installation" {
            &self.machine.installation
        } else {
            &self.user.entries
        }
    }

    /// A change of Maven target does not release a previous file's references.
    pub(crate) fn has_inactive_entry(&self, c: &Config, j: &Jdk) -> bool {
        let inactive = if c.maven.target == "installation" {
            &self.user.entries
        } else {
            &self.machine.installation
        };
        inactive.iter().any(|row| {
            (row.vendor == j.vendor && row.major == j.major) || same_path(&row.alias, &j.alias)
        })
    }

    pub fn replace_entries(&mut self, c: &Config, entries: Vec<Record>) {
        if c.maven.target == "installation" {
            self.machine.installation = entries;
        } else {
            self.user.entries = entries;
        }
    }

    pub fn observe(&self, c: &Config, host: &Host) -> Snapshot {
        let mut s = inspect(c, host);
        let partial = s
            .diagnostics
            .iter()
            .any(|d| matches!(d.code.as_str(), "registry.partial" | "registry.unavailable"));
        for product in &self.machine.packages {
            let matching = s
                .jdks
                .iter_mut()
                .find(|j| Recorded::identify(j).as_ref() == Some(product));
            if !partial && let Some(j) = matching {
                j.managed = true;
            } else {
                s.diagnostics.push(Diagnostic::warning(
                    "ownership.package_conflict",
                    format!(
                        "Cannot verify the recorded {} {}. Review registration and ownership.",
                        product.key.vendor, product.key.major
                    ),
                ));
            }
        }
        for product in self.missing(c, host, &s) {
            s.diagnostics.push(Diagnostic::warning(
                "ownership.missing",
                format!(
                    "{} {} (MSI {}) is missing. Review restore or release before maintenance.",
                    product.key.vendor, product.key.major, product.version
                ),
            ));
        }
        if c.maven.enabled {
            for r in self.entries(c) {
                let matching = s
                    .jdks
                    .iter()
                    .find(|j| j.managed && j.vendor == r.vendor && j.major == r.major);
                let valid = matching
                    .ok_or_else(|| "Managed installation is missing".to_string())
                    .and_then(|j| toolchains::verify(r, c, &s, j));
                let row = s
                    .maven
                    .entries
                    .iter_mut()
                    .find(|t| t.scope == r.scope && same_path(&t.home, &r.alias));
                match valid {
                    Ok(()) => {
                        if let Some(t) = row {
                            t.status = "managed".into();
                            s.maven.managed_count += 1;
                        }
                    }
                    Err(e) => {
                        if let Some(t) = row {
                            t.status = "conflict".into();
                        }
                        s.diagnostics.push(Diagnostic::warning(
                            "maven.ownership_conflict",
                            format!("{} {}: {e}", r.vendor, r.major),
                        ));
                    }
                }
            }
        }
        s
    }

    pub fn publish(&self, writer: &Writer<'_>, base: &View) -> Checked<()> {
        let machine = serde_json::to_value(&self.machine).map_err(|e| e.to_string())?;
        let user = serde_json::to_value(&self.user).map_err(|e| e.to_string())?;
        writer.commit(base, &machine, &user)
    }

    pub fn adoption(&self, c: &Config, s: &Snapshot, intent: &Intent) -> Plan {
        let mut p = Planner {
            config: c,
            snapshot: s,
            catalog: &Default::default(),
            now: 0,
            enrolled: None,
        }
        .preview(intent);
        p.actions.retain(|a| {
            if a.kind == "adopt-link"
                && let Some(path) = &a.path
            {
                return !self
                    .machine
                    .links
                    .iter()
                    .any(|l| same_path(&l.path, std::path::Path::new(path)));
            }
            true
        });
        if s.diagnostics
            .iter()
            .any(|d| d.code == "ownership.package_conflict")
        {
            p.blockers
                .push("Resolve changed product identities before enrollment".into());
        }
        p
    }

    /// Apply only the reviewed rows. Link and XML rows are independent
    /// permissions, each conditional on an owned product.
    pub fn selection(&self, c: &Config, s: &Snapshot, selected: &[Action]) -> Checked<Self> {
        let mut next = self.clone();
        for a in selected {
            let j = s
                .jdks
                .iter()
                .find(|j| key(j) == a.target && j.status == "candidate")
                .ok_or("Selected JDK has changed")?;
            let id = Recorded::identify(j).ok_or("Unverified JDK registration")?;
            let owned = next.machine.packages.contains(&id);
            match a.kind {
                "adopt" if !owned => {
                    if a.path.as_deref() != j.home.to_str()
                        || next
                            .machine
                            .packages
                            .iter()
                            .any(|p| p.key == id.key || p.code == id.code)
                    {
                        return Err("Product changed since review".into());
                    }
                    let requested = c
                        .distribution
                        .overrides
                        .get(&j.major.to_string())
                        .or(c.policy.feature_vendor.as_ref());
                    if c.policy.feature_major == Some(j.major)
                        && next.machine.track.is_none()
                        && requested.is_none_or(|v| v == &j.vendor)
                        && (requested.is_some()
                            || s.jdks.iter().filter(|o| o.major == j.major).count() == 1)
                    {
                        next.machine
                            .enroll(&id.key, crate::policy::designated_lts(j));
                    }
                    next.machine.packages.push(id);
                }
                "adopt-link" if owned => {
                    let path = PathBuf::from(a.path.as_deref().ok_or("Missing link")?);
                    let major =
                        j.vendor == "temurin" && j.alias_valid && same_path(&path, &j.alias);
                    let vendor = s.current.aliases.iter().any(|alias| {
                        alias.scope == j.vendor
                            && same_path(&alias.path, &path)
                            && alias.home.as_ref() == Some(&j.home)
                    });
                    if !(major || vendor)
                        || next.machine.links.iter().any(|l| same_path(&l.path, &path))
                    {
                        return Err("Unapproved or conflicting link".into());
                    }
                    next.machine
                        .links
                        .push(integrations::adopt(&path, &j.home)?);
                }
                "adopt-maven" if owned => {
                    let record = toolchains::adopt(c, s, j)?;
                    if a.path.as_deref() != record.file.to_str()
                        || next.entries(c).iter().any(|r| {
                            r.major == record.major && r.vendor == record.vendor
                                || !same_path(&record.file, &r.file)
                        })
                    {
                        return Err(
                            "Maven ownership already exists or the target file changed".into()
                        );
                    }
                    let mut entries = next.entries(c).to_vec();
                    entries.push(record);
                    next.replace_entries(c, entries);
                }
                _ => return Err("Select the package before its links or toolchains".into()),
            }
        }
        Ok(next)
    }
}

/// Returns an unowned inventory with a visible diagnostic on damaged state.
/// A write always loads state strictly and cannot fall back to this view.
pub fn inventory(c: &mut Config, host: &Host) -> (Snapshot, Option<Key>, bool) {
    let loaded = live_store()
        .and_then(|store| store.read())
        .and_then(|v| Records::decode(&v));
    match loaded {
        Ok(records) => {
            *c = records.effective(c);
            let mut s = records.observe(c, host);
            for t in &records.machine.transitions {
                s.diagnostics.push(t.notice(c));
            }
            (
                s,
                records.machine.track,
                records.machine.selection.is_some(),
            )
        }
        Err(message) => {
            let mut s = inspect(c, host);
            s.diagnostics
                .push(Diagnostic::warning("ownership.unavailable", message));
            (s, None, false)
        }
    }
}

pub fn default_rule(
    n: Option<u32>,
    vendor: Option<String>,
    strategy: DefaultStrategy,
    c: &Config,
) -> Checked<DefaultSelection> {
    if strategy == DefaultStrategy::Fixed && !n.is_some_and(|n| n > 0)
        || vendor.as_ref().is_some_and(|v| {
            strategy != DefaultStrategy::Fixed || !c.distribution.allowed.contains(v)
        })
    {
        return Err("Choose a positive major and an allowed vendor".into());
    }
    Ok(DefaultSelection {
        major: n,
        vendor,
        strategy,
    })
}

#[cfg(all(windows, test))]
mod qualification {
    #[test]
    #[ignore = "reads Windows known folders, product registrations and installation ACLs"]
    fn check_live_installation_permissions_without_writes() {
        let host = crate::host::capture().unwrap();
        let store = super::live_store().unwrap();
        let existing = store.read().unwrap();
        let records = super::Records::decode(&existing).unwrap();
        let config = crate::config::Config::default();
        let snapshot = records.observe(&config, &host);
        let valid = snapshot
            .jdks
            .iter()
            .filter(|j| j.status == "candidate")
            .collect::<Vec<_>>();
        assert!(!valid.is_empty());
        for j in valid {
            crate::platform::managed_home(&j.home).unwrap();
        }
        assert_eq!(existing, store.read().unwrap());
    }
}
