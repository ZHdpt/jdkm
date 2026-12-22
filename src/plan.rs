//! Pure previews. The caller supplies one inventory, one clock reading and
//! validated observations. Planning cannot run installers or create state.
use crate::catalog::{Catalog, Evidence, Key};
use crate::config::{Config, DefaultStrategy, Uniqueness};
use crate::inventory::Jdk;
use crate::{Diagnostic, Snapshot, paths::same_path, policy};
use serde::Serialize;
use std::collections::BTreeSet;
mod prepare;
pub use prepare::prepare;
type Scope = (BTreeSet<Key>, BTreeSet<String>);

#[derive(Debug)]
pub enum Intent {
    Search {
        major: Option<u32>,
        vendor: Option<String>,
        diagnostics: bool,
    },
    Install {
        major: u32,
        vendor: Option<String>,
    },
    Adopt {
        major: Option<u32>,
        vendor: Option<String>,
        links: bool,
        maven: bool,
    },
    Update,
    Maintain,
    Repair,
}

fn key(j: &Jdk) -> Key {
    Key::new(j.major, &j.vendor)
}

// The profile's feature_vendor is a fallback for the seed. A per-major
// override wins on first use, and cannot switch the vendor after enrollment.
pub(crate) fn seed_vendor(c: &Config, seed: u32) -> Option<&str> {
    c.distribution
        .overrides
        .get(&seed.to_string())
        .map(String::as_str)
        .or(c.policy.feature_vendor.as_deref())
}

impl Intent {
    pub fn validate(&self, c: &Config) -> Result<(), String> {
        let (n, v) = match self {
            Self::Search { major, vendor, .. } | Self::Adopt { major, vendor, .. } => {
                (*major, vendor)
            }
            Self::Install { major, vendor } => (Some(*major), vendor),
            _ => return Ok(()),
        };
        if n == Some(0) {
            return Err("Specify a positive major".into());
        }
        if v.as_ref()
            .is_some_and(|v| !c.distribution.allowed.contains(v))
        {
            return Err("The requested vendor is outside distribution.allowed".into());
        }
        Ok(())
    }

    /// The first set contains exact queries. The second contains vendors for
    /// which release discovery is needed. Only an existing enrollment can move.
    pub fn queries(
        &self,
        c: &Config,
        s: &Snapshot,
        enrolled: Option<&Key>,
    ) -> (BTreeSet<Key>, BTreeSet<String>) {
        let mut keys = BTreeSet::new();
        let mut discover = BTreeSet::new();
        let vendors = |v: Option<&str>| match v {
            Some(v) => vec![v.to_owned()],
            None => c.distribution.allowed.clone(),
        };
        let choices = |n: u32, v: Option<&str>| {
            let requested = v.or_else(|| {
                c.distribution
                    .overrides
                    .get(&n.to_string())
                    .map(String::as_str)
            });
            vendors(requested).into_iter().map(move |v| Key::new(n, &v))
        };
        let local = || {
            s.jdks
                .iter()
                .filter(|j| c.distribution.allowed.contains(&j.vendor))
                .map(key)
        };
        match self {
            Self::Search { major, vendor, .. } => {
                for v in vendors(vendor.as_deref()) {
                    if let Some(n) = major {
                        keys.insert(Key::new(*n, &v));
                    } else {
                        discover.insert(v.clone());
                        keys.extend(local().filter(|k| k.vendor == v));
                        keys.extend(
                            c.policy
                                .ensure_lts
                                .iter()
                                .chain(c.policy.feature_major.iter())
                                .map(|n| Key::new(*n, &v)),
                        );
                    }
                }
            }
            Self::Install { major, vendor } => {
                keys.extend(choices(*major, vendor.as_deref()));
                keys.extend(s.jdks.iter().filter(|j| j.managed).map(key));
            }
            Self::Update | Self::Maintain => {
                keys.extend(local());
                if matches!(self, Self::Maintain) {
                    for n in &c.policy.ensure_lts {
                        if enrolled.is_some() || Some(*n) != c.policy.feature_major {
                            keys.extend(choices(*n, None));
                        }
                    }
                    if let Some(n) = c.policy.feature_major {
                        if let Some(active) = enrolled {
                            discover.insert(active.vendor.clone());
                        } else {
                            keys.extend(choices(n, seed_vendor(c, n)));
                        }
                    }
                }
            }
            Self::Repair | Self::Adopt { .. } => {}
        }
        (keys, discover)
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Action {
    pub kind: &'static str,
    pub target: Key,
    pub reason: String,
    pub policy: &'static str,
    pub from: Option<String>,
    pub to: Option<String>,
    pub outcome: &'static str,
    pub depends_on: Vec<String>,
    pub path: Option<String>,
}
impl Action {
    fn new(kind: &'static str, k: &Key, reason: &str, policy: &'static str) -> Self {
        Self {
            kind,
            target: k.clone(),
            reason: reason.into(),
            policy,
            from: None,
            to: None,
            outcome: "preview",
            depends_on: vec![],
            path: None,
        }
    }
}

#[derive(Default, Debug, Serialize)]
pub struct Plan {
    /// Internal execution evidence from this very plan. Apply must recompute it.
    #[serde(skip)]
    pub successor: Option<Key>,
    pub offers: Vec<Evidence>,
    pub actions: Vec<Action>,
    pub warnings: Vec<Diagnostic>,
    pub blockers: Vec<String>,
    pub projected_default: Option<Key>,
}

impl Plan {
    fn warn(&mut self, code: &str, message: impl Into<String>) {
        self.warnings.push(Diagnostic::warning(code, message));
    }
    fn hold(&mut self, k: &Key, reason: &str) {
        let message = format!("{} {}: {reason}", k.vendor, k.major);
        // A single problem may prevent both patching and reusing a product.
        if !self.blockers.contains(&message) {
            self.blockers.push(message);
        }
    }
    fn package(&mut self, e: &Evidence, reason: &str, source: &'static str, c: &Config) {
        let kind = if e.installed.is_some() {
            "update"
        } else {
            "install"
        };
        let mut action = Action::new(kind, &e.key, reason, source);
        action.from = e.installed.clone();
        action.to = Some(e.available.clone());
        action
            .depends_on
            .push("Verify installer, eligibility and agreements before execution".into());
        action
            .depends_on
            .push("Discover and verify the actual home after installation".into());
        action
            .depends_on
            .push("Verify major alias and reconcile authorized environment settings".into());
        if c.maven.enabled && c.maven.auto_sync {
            action
                .depends_on
                .push("Check owned Maven entries and preserve unrelated XML".into());
        }
        self.actions.push(action)
    }
}

/// Enrollment comes from previously verified state at invocation start.
pub struct Planner<'a> {
    pub config: &'a Config,
    pub snapshot: &'a Snapshot,
    pub catalog: &'a Catalog,
    pub now: u64,
    pub enrolled: Option<&'a Key>,
}

impl Planner<'_> {
    pub fn preview(&self, intent: &Intent) -> Plan {
        self.evaluate(
            intent,
            &intent.queries(self.config, self.snapshot, self.enrolled),
        )
    }

    fn evaluate(&self, intent: &Intent, scope: &Scope) -> Plan {
        let mut p = Plan::default();
        if let Err(reason) = intent.validate(self.config) {
            p.blockers.push(reason);
            return p;
        }
        match intent {
            Intent::Adopt {
                major,
                vendor,
                links,
                maven,
            } => {
                self.adoption(&mut p, *major, vendor.as_deref(), *links, *maven);
                return p;
            }
            Intent::Repair => {
                for j in &self.snapshot.jdks {
                    if !j.managed {
                        continue;
                    }
                    if j.status != "candidate" {
                        p.hold(&key(j), "Resolve installation conflicts before repair");
                        continue;
                    }
                    let mut a = Action::new(
                        "verify",
                        &key(j),
                        "Inspect owned integrations without running installers",
                        "repair",
                    );
                    a.path = Some(j.alias.display().to_string());
                    p.actions.push(a);
                }
                if p.actions.is_empty() {
                    p.warn("repair.unmanaged","No verified ownership records. No links, environment or Maven changes are authorized.");
                }
                return p;
            }
            _ => {}
        }
        p.blockers.extend(self.catalog.failures.iter().cloned());
        let search = matches!(intent, Intent::Search { .. });
        let diagnostics = matches!(
            intent,
            Intent::Search {
                diagnostics: true,
                ..
            }
        );
        let (keys, discover) = scope;
        let relevant = |k: &Key| keys.contains(k) || discover.contains(&k.vendor);
        for (k, e) in &self.catalog.entries {
            if !relevant(k) || self.catalog.get(k, self.now).is_err() {
                continue;
            }
            if e.catalog_lag && (!search || diagnostics) {
                p.warn(
                    "catalog.lag",
                    format!(
                        "{} offers {}. Vendor GA is {}. Keep the current vendor.",
                        e.id, e.available, e.vendor_latest
                    ),
                );
            }
            p.offers.push(e.clone());
        }
        if search {
            for k in keys.iter().chain(
                self.catalog
                    .issues
                    .keys()
                    .filter(|k| !keys.contains(*k) && relevant(k)),
            ) {
                if let Err(reason) = self.catalog.get(k, self.now)
                    && (diagnostics || p.offers.is_empty())
                {
                    p.warn(
                        "catalog.unavailable",
                        format!("{} {}: {reason}", k.vendor, k.major),
                    );
                }
            }
            if p.offers.is_empty() && p.blockers.is_empty() {
                p.blockers
                    .push("No verified supported GA and matching WinGet installer".into());
            }
            return p;
        }

        match intent {
            Intent::Install { major, vendor } => {
                self.ensure(&mut p, *major, vendor.as_deref(), false, "install")
            }
            Intent::Update | Intent::Maintain => {
                for j in &self.snapshot.jdks {
                    self.patch(&mut p, j);
                }
                if matches!(intent, Intent::Maintain) {
                    self.maintain(&mut p);
                }
            }
            _ => unreachable!(),
        }
        if !matches!(intent, Intent::Install { .. }) || !p.actions.is_empty() {
            self.project_default(&mut p);
        }
        p
    }

    fn adoption(
        &self,
        p: &mut Plan,
        major: Option<u32>,
        vendor: Option<&str>,
        links: bool,
        maven: bool,
    ) {
        // An unreadable uninstall key could be a second registration for the
        // same home. Do not project ownership based on a partial enumeration.
        if self
            .snapshot
            .diagnostics
            .iter()
            .any(|d| matches!(d.code.as_str(), "registry.partial" | "registry.unavailable"))
        {
            p.blockers.push(
                "Cannot verify unique products until the registration scan is complete".into(),
            );
            return;
        }
        let rows: Vec<_> = self
            .snapshot
            .jdks
            .iter()
            .filter(|j| major.is_none_or(|n| n == j.major) && vendor.is_none_or(|v| v == j.vendor))
            .collect();
        if major.is_some() && rows.len() != 1 {
            p.blockers.push(
                "Select one existing installation. Specify --vendor to resolve a tie.".into(),
            );
            return;
        }
        for j in rows {
            let k = key(j);
            if j.status != "candidate" || j.registration.is_none() {
                if major.is_some() {
                    p.hold(&k, "Installation is excluded, unregistered or ambiguous");
                } else {
                    p.warn(
                        "adopt.excluded",
                        format!("Excluded {} {} ({})", k.vendor, k.major, j.status),
                    );
                }
                continue;
            }
            if !j.managed {
                let mut a = Action::new(
                    "adopt",
                    &k,
                    "Record verified product identity only",
                    "adopt",
                );
                a.path = Some(j.home.display().to_string());
                p.actions.push(a);
            }
            if links {
                if !j.alias_valid {
                    p.warn(
                        "adopt.link_unverified",
                        format!("Skip unverified alias {}", j.alias.display()),
                    );
                } else if j.vendor == "oracle" {
                    p.warn(
                        "adopt.vendor_owned",
                        format!("Reuse installer-owned {}", j.alias.display()),
                    );
                } else {
                    let mut a = Action::new(
                        "adopt-link",
                        &k,
                        "Major alias matches the verified home",
                        "--links",
                    );
                    a.path = Some(j.alias.display().to_string());
                    p.actions.push(a);
                }
                for alias in &self.snapshot.current.aliases {
                    if alias.scope == j.vendor && alias.home.as_ref() == Some(&j.home) {
                        let mut a = Action::new(
                            "adopt-link",
                            &k,
                            "Vendor current alias matches the verified home",
                            "--links",
                        );
                        a.path = Some(alias.path.display().to_string());
                        p.actions.push(a);
                    }
                }
            }
            if maven {
                let mut entries = self
                    .snapshot
                    .maven
                    .entries
                    .iter()
                    .filter(|t| same_path(&t.home, &j.alias));
                if let Some(t) = entries.next()
                    && t.status == "candidate"
                    && entries.next().is_none()
                    && j.alias_valid
                    && self.config.maven.enabled
                {
                    let mut a = Action::new(
                        "adopt-maven",
                        &k,
                        "Record a unique matching toolchain without editing it",
                        "--maven",
                    );
                    a.path = self
                        .snapshot
                        .maven
                        .target
                        .as_ref()
                        .map(|p| p.display().to_string());
                    p.actions.push(a);
                } else {
                    p.warn(
                        "adopt.maven_unverified",
                        format!(
                            "No unique matching Maven entry for {} {}",
                            j.vendor, j.major
                        ),
                    );
                }
            }
        }
        if p.actions.is_empty() && p.blockers.is_empty() {
            p.warn("adopt.empty", "No new unambiguous resources selected");
        }
    }

    fn patch(&self, p: &mut Plan, j: &Jdk) {
        let k = key(j);
        let c = self.config;
        if !j.managed {
            let status = match self.catalog.get(&k, self.now) {
                Ok(e) if j.status == "candidate" => match e.patch_for(j) {
                    Ok(true) => format!("{} available", e.available),
                    Ok(false) => "already at the WinGet version".to_owned(),
                    Err(reason) => reason,
                },
                Ok(_) => format!("local status {}", j.status),
                Err(reason) => reason,
            };
            p.warn(
                "inventory.unmanaged",
                format!(
                    "{} {}: {status}. No upgrade authorized without adoption.",
                    j.vendor, j.major
                ),
            );
            return;
        }
        if j.status != "candidate" || !c.distribution.allowed.contains(&j.vendor) {
            p.hold(&k, "Inventory conflict or excluded distribution");
            return;
        }
        if self.catalog.is_ended(&k, self.now) {
            if policy::designated_lts(j) {
                p.hold(
                    &k,
                    "Vendor end-of-support evidence conflicts with an LTS designation",
                );
            } else {
                p.warn(
                    "policy.eol",
                    format!(
                        "{} {} is unsupported. Keep the installed fallback without patching it.",
                        j.vendor, j.major
                    ),
                );
            }
            return;
        }
        if !c.policy.patch || c.retention.pinned_majors.contains(&j.major) {
            p.warn(
                "policy.frozen",
                format!(
                    "{} {}: patching is disabled or the major is pinned",
                    j.vendor, j.major
                ),
            );
            return;
        }
        let e = match self.catalog.get(&k, self.now) {
            Ok(e) => e,
            Err(reason) => {
                p.hold(&k, &reason);
                return;
            }
        };
        if !e.lts
            && self.catalog.entries.values().any(|other| {
                other.key.vendor == j.vendor && other.key.major > j.major && other.fresh(self.now)
            })
        {
            p.warn(
                "policy.superseded",
                format!(
                    "{} is superseded. Preserve the existing installation without patching it.",
                    e.id
                ),
            );
            return;
        }
        match e.patch_for(j) {
            Err(reason) => p.hold(&k, &reason),
            Ok(false) => {}
            Ok(true) => match e.pinned {
                Some(false) => match self.snapshot.current.check_patch_path(j) {
                    Ok(()) => p.package(e, "Newer verified same-vendor package", "policy.patch", c),
                    Err(reason) => p.hold(&k, &reason),
                },
                Some(true) => p.warn("winget.pinned", format!("{} is pinned in WinGet", e.id)),
                None => p.hold(&k, "WinGet pin status is unknown"),
            },
        }
    }

    fn feature_target(&self, p: &mut Plan) -> Option<(u32, Option<&str>)> {
        let seed = self.config.policy.feature_major?;
        let vendor = seed_vendor(self.config, seed);
        let Some(active) = self.enrolled else {
            return Some((seed, vendor));
        };
        let Some(current) = self.snapshot.jdks.iter().find(|j| {
            j.managed
                && j.status == "candidate"
                && key(j) == *active
                && vendor.is_none_or(|v| v == active.vendor)
                && self.config.distribution.allowed.contains(&active.vendor)
        }) else {
            p.hold(
                active,
                "Feature enrollment no longer matches the vendor or managed installation",
            );
            return None;
        };
        let ended = self.catalog.is_ended(active, self.now);
        if ended && policy::designated_lts(current) {
            p.hold(
                active,
                "Vendor end-of-support evidence conflicts with an LTS designation",
            );
            return None;
        }
        if !ended
            && let Err(reason) = self
                .catalog
                .get(active, self.now)
                .and_then(|e| e.patch_for(current))
        {
            p.hold(active, &reason);
            return None;
        }
        let next = self
            .catalog
            .entries
            .values()
            .filter(|e| e.key.vendor == active.vendor && self.catalog.get(&e.key, self.now).is_ok())
            .map(|e| e.key.major)
            .max()
            .unwrap_or(active.major)
            .max(active.major);
        if [active.major, next].iter().any(|n| {
            self.config
                .distribution
                .overrides
                .get(&n.to_string())
                .is_some_and(|v| *v != active.vendor)
        }) {
            p.hold(active, "A per-major override conflicts with the enrolled vendor. Review the feature track.");
            return None;
        }
        let unavailable = self
            .catalog
            .issues
            .keys()
            .chain(self.catalog.entries.keys())
            .any(|k| k.vendor == active.vendor && k.major > next);
        if ended && (next == active.major || unavailable) {
            p.warn("feature.held", "No verified successor for the unsupported feature track. Keep the working default and block retirement.");
            return None;
        }
        if unavailable {
            p.hold(
                active,
                "A newer feature release lacks an eligible installer. Keep the current track.",
            );
            return None;
        }
        Some((next, Some(active.vendor.as_str())))
    }

    fn maintain(&self, p: &mut Plan) {
        let policy = &self.config.policy;
        let feature = self.feature_target(p);
        for &n in &policy.ensure_lts {
            if !feature.is_some_and(|(m, _)| m == n) {
                self.ensure(p, n, None, true, "policy.ensure_lts");
            }
        }
        if let Some((n, v)) = feature {
            self.ensure(
                p,
                n,
                v,
                policy.ensure_lts.contains(&n),
                "policy.feature_major",
            );
            if let Some(active) = self.enrolled
                && n > active.major
                && p.blockers.is_empty()
            {
                p.successor = Some(Key::new(n, &active.vendor));
            }
        }
    }

    fn ensure(&self, p: &mut Plan, n: u32, v: Option<&str>, lts: bool, source: &'static str) {
        let c = self.config;
        let dist = &c.distribution;
        let explicit = v.or_else(|| dist.overrides.get(&n.to_string()).map(String::as_str));
        let existing: Vec<_> = self.snapshot.jdks.iter().filter(|j| j.major == n).collect();
        if !existing.is_empty() {
            let matches: Vec<_> = existing
                .iter()
                .filter(|j| explicit.is_none_or(|v| j.vendor == v))
                .collect();
            match matches.as_slice() {
                [j] => {
                    if j.status != "candidate" {
                        p.hold(&key(j), "Existing installation is ambiguous or excluded");
                    } else if !j.managed {
                        p.hold(
                            &key(j),
                            "Matching installation is unmanaged. Preview adoption first.",
                        );
                    } else {
                        let k = key(j);
                        match self.catalog.get(&k, self.now) {
                            Err(reason) => p.hold(&k, &reason),
                            Ok(e) if lts && !e.lts => p.hold(&k, "LTS status is unverified"),
                            Ok(e) => match e.patch_for(j) {
                                Err(reason) => p.hold(&k, &reason),
                                Ok(_) => p.warn(
                                    "policy.reuse",
                                    format!("Reuse managed {} {}", j.vendor, n),
                                ),
                            },
                        }
                    }
                    return;
                }
                [] if dist.uniqueness == Uniqueness::VendorMajor && explicit.is_some() => {}
                [] => {
                    let current = existing[0];
                    p.hold(&key(current),"The requested vendor conflicts with the existing major. No replacement is authorized.");
                    if dist.replacement == "suggest"
                        && !c.retention.protected_majors.contains(&n)
                        && !c.retention.pinned_majors.contains(&n)
                        && let Some(requested) = explicit
                        && self.catalog.get(&Key::new(n, requested), self.now).is_ok()
                    {
                        p.warn("policy.migration",format!("Review migration to {requested} {n} separately. Check {} and dependent Maven toolchains.",current.alias.display()));
                    }
                    return;
                }
                _ => {
                    p.blockers.push(format!(
                        "Ambiguous installations for JDK {n}. Select one vendor."
                    ));
                    return;
                }
            }
        }
        if self.snapshot.diagnostics.iter().any(|d| {
            matches!(
                d.code.as_str(),
                "inventory.unmatched_product"
                    | "registry.unavailable"
                    | "registry.partial"
                    | "inventory.discovery"
            )
        }) {
            p.blockers.push(format!("JDK {n}: incomplete local inventory. Resolve the missing product evidence before adding a JDK."));
            return;
        }
        let mut reasons = Vec::new();
        if source != "install" && c.retention.pinned_majors.contains(&n) {
            p.blockers.push(format!(
                "JDK {n} is pinned. Automatic installation is disabled."
            ));
            return;
        }
        for vendor in &dist.preference {
            if explicit.is_some_and(|v| v != vendor) {
                continue;
            }
            let k = Key::new(n, vendor);
            let reason = match self.catalog.get(&k, self.now) {
                Err(e) => e,
                Ok(e) if lts && !e.lts => "Requested ensure_lts target is not LTS".into(),
                Ok(e) if e.installed.is_some() => {
                    "Installed product needs inventory reconciliation".into()
                }
                // A pin holds the selected target. It does not authorize
                // silently installing a lower-preference vendor instead.
                Ok(e) if e.pinned != Some(false) => {
                    p.hold(
                        &k,
                        if e.pinned.is_some() {
                            "WinGet pin prevents installation"
                        } else {
                            "WinGet pin status is unknown"
                        },
                    );
                    return;
                }
                Ok(e) => {
                    p.package(e, "Missing requested major", source, c);
                    return;
                }
            };
            reasons.push(format!("{vendor}: {reason}"));
        }
        p.blockers
            .push(format!("JDK {n} unavailable. {}", reasons.join(". ")));
    }

    fn project_default(&self, p: &mut Plan) {
        let c = self.config;
        if c.default.strategy == DefaultStrategy::Manual {
            return;
        }
        if !p.blockers.is_empty() {
            p.warn(
                "default.held",
                "Resolve blocked targets before changing the working default",
            );
            return;
        }
        let mut choices = vec![];
        for j in self.snapshot.jdks.iter().filter(|j| j.managed) {
            let k = key(j);
            if j.status == "candidate"
                && !policy::designated_lts(j)
                && self.catalog.is_ended(&k, self.now)
            {
                continue;
            }
            if j.status != "candidate"
                || self
                    .catalog
                    .get(&k, self.now)
                    .and_then(|e| e.patch_for(j))
                    .is_err()
            {
                p.warn(
                    "default.held",
                    "Keep the working default while an installed target is unresolved",
                );
                return;
            }
            choices.push((k.clone(), self.catalog.entries[&k].lts));
        }
        for a in &p.actions {
            if a.kind == "install" {
                choices.push((a.target.clone(), self.catalog.entries[&a.target].lts));
            }
        }
        if let Some(track) = self.enrolled
            && self.catalog.is_ended(track, self.now)
            && !choices
                .iter()
                .any(|(k, _)| k.vendor == track.vendor && k.major > track.major)
        {
            p.warn("default.held", "No verified successor for the unsupported feature track. Preserve the working default.");
            return;
        }
        if let Some(i) = policy::rank(c, &choices) {
            p.projected_default = Some(choices[i].0.clone());
        } else if !choices.is_empty() || c.default.strategy == DefaultStrategy::Fixed {
            p.warn(
                "default.held",
                "No unique eligible target. Preserve the working default.",
            );
        }
    }
}
