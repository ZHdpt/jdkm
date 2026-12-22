//! Shared exact-product removal. Policy must be checked again on the last
//! observation before launch. Recovery only inspects a recorded operation.
use super::*;
use crate::{
    config::DefaultStrategy,
    integrations::AliasRetirement,
    plan::Action,
    toolchains::{self, RetirementXml},
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Journal {
    sid: String,
    base: Option<String>,
    next: Records,
    key: Key,
    code: String,
    home: PathBuf,
    major_alias: PathBuf,
    survivors: String,
    alias: Option<AliasRetirement>,
    xml: Option<RetirementXml>,
    installation: bool,
    environment: OriginalEnvironment,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    staged: Option<Staging>,
    phase: Phase,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Staging {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    replacement: Option<Key>,
    profile: crate::profile::Change,
    defaults: integrations::Departure,
    original: String,
}
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Phase {
    Staging,
    Launching,
    Removed,
    Rejected,
    Failed,
    RollingBack,
    Restart(u64),
    Restored,
}

fn path(store: &Store) -> PathBuf {
    store.machine.join("private/retirement.json")
}
pub(super) fn pending(store: &Store) -> Checked<bool> {
    path(store).try_exists().map_err(|e| e.to_string())
}

pub(super) fn requires_machine_profile(store: &Store) -> Checked<bool> {
    Ok(store::load::<Journal>(&path(store))?.is_some_and(|op| op.staged.is_some()))
}

fn xml_access<T>(
    store: &Store,
    installation: bool,
    f: impl FnOnce(&std::path::Path) -> Checked<T>,
) -> Checked<T> {
    if installation {
        f(&store.machine.join("private/backups"))
    } else {
        store.as_user(|| f(&store.user.join("backups")))
    }
}

/// The inventory is sorted by major, vendor and physical path. Include
/// unrelated and unmanaged installations as well as the current aliases.
/// The predecessor's own registration and links are checked separately.
fn survivors(s: &Snapshot, predecessor: &Key) -> Checked<String> {
    if incomplete(s)
        || s.diagnostics.iter().any(|d| {
            matches!(
                d.code.as_str(),
                "inventory.discovery" | "environment.unavailable" | "environment.user_unavailable"
            )
        })
        || s.jdks.iter().any(|j| j.managed && !j.alias_valid)
    {
        return Err("Cannot verify installed products and their aliases".into());
    }
    let keep: Vec<_> = s.jdks.iter().filter(|j| key(j) != *predecessor).collect();
    // Inventory stops reporting an absent current alias when the last JDK
    // in its scope disappears. Still fingerprint an unexpected live alias.
    let aliases: Vec<_> = s
        .current
        .aliases
        .iter()
        .filter(|a| {
            a.home.is_some()
                || keep
                    .iter()
                    .any(|j| a.scope == "system" || j.vendor == a.scope)
        })
        .collect();
    let data = serde_json::to_vec(&(keep, aliases))
        .map_err(|_| "Cannot record the surviving installation identities")?;
    store::fingerprint(&data)
}

fn verify_default(c: &Config, r: &Records, s: &Snapshot, old: Option<&Jdk>) -> Checked<()> {
    let mut expected = None;
    let remaining = s
        .jdks
        .iter()
        .any(|j| j.managed && old.is_none_or(|removed| key(j) != key(removed)));
    if c.default.strategy != DefaultStrategy::Manual && (remaining || r.machine.active.is_some()) {
        let active = r
            .machine
            .active
            .as_ref()
            .ok_or("Missing verified default")?;
        let j = target(s, active)?
            .filter(|j| j.managed && j.alias_valid)
            .ok_or("The selected default is no longer verified")?;
        if !s
            .current
            .aliases
            .iter()
            .any(|a| a.scope == "system" && a.home.as_ref() == Some(&j.home))
            || c.environment.manage_java_home
                && !s
                    .current
                    .machine_java_home
                    .as_ref()
                    .is_some_and(|path| same_home(path, &j.home))
        {
            return Err("The current alias or machine JAVA_HOME changed".into());
        }
        if c.environment.manage_path {
            expected = Some(j.home.as_path());
        }
    }
    integrations::verify_retirement_path(expected, old.map(|j| j.home.as_path()))
}

fn check_aliases(c: &Config, r: &Records, j: &Jdk) -> Checked<()> {
    let root = j.home.parent().ok_or("Missing vendor root")?;
    let latest = root.join("latest");
    let standard = latest.join(format!("jdk-{}", j.major));
    if j.vendor == "oracle" && !same_path(&standard, &j.alias) {
        return Err("Oracle removal requires the vendor's standard major junction".into());
    }
    // Disabled link management does not release an existing reference.
    // Check both configured and conventional names, plus past ownership.
    let candidates = [
        standard,
        latest.join("jdk-current"),
        root.join(&c.links.vendor_directory)
            .join(&c.links.vendor_current),
        c.links.root.join(&c.links.current),
    ];
    for path in candidates
        .iter()
        .chain(r.machine.links.iter().map(|l| &l.path))
    {
        if !same_path(path, &j.alias) && same_home(path, &j.home) {
            return Err(format!(
                "Another alias references the product: {}",
                path.display()
            ));
        }
    }
    if r.machine
        .links
        .iter()
        .any(|l| !same_path(&l.path, &j.alias) && same_path(&l.target, &j.home))
    {
        return Err("Reconcile previously managed links before retiring this product".into());
    }
    Ok(())
}

fn safe(c: &Config, r: &Records, h: &Host, s: &Snapshot, k: &Key) -> Checked<()> {
    let j = target(s, k)?.ok_or("Missing removal target")?;
    references(c, s, r, j, true)?;
    check_aliases(c, r, j)?;
    if s.current.check_patch_path(j).is_err()
        || h.machine_path
            .iter()
            .chain(&h.process_path)
            .any(|p| same_home(p, &j.home.join("bin")))
        || h.process_java_home
            .as_ref()
            .is_some_and(|p| same_home(p, &j.home))
    {
        return Err("PATH or the running shell references the old release".into());
    }
    verify_default(c, r, s, Some(j))?;
    platform::managed_home(&j.home)?;
    in_use::ensure_idle(&j.home)
}

/// A reviewed change to defaults and ownership. Absent during D2 retirement.
pub(super) struct Adjustment {
    pub replacement: Option<Key>,
    pub view: store::View,
    pub next: Records,
    pub profile: crate::profile::Change,
    pub defaults: integrations::Departure,
}

pub(super) struct Request<'a> {
    pub adjustment: Option<Adjustment>,
    pub store: &'a Store,
    pub writer: &'a Writer<'a>,
    pub c: &'a Config,
    pub key: &'a Key,
    pub authorize: &'a dyn Fn() -> Checked<()>,
    pub approve: &'a dyn Fn(&str, &Snapshot) -> Checked<()>,
    pub eligible: &'a dyn Fn(&Records, &Snapshot) -> Checked<()>,
    pub kind: &'static str,
    pub policy: &'static str,
    pub reason: &'a str,
}

pub(super) fn check_pins(
    network: &crate::config::Network,
    source: &Key,
    replacement: Option<&Key>,
) -> Checked<()> {
    match replacement {
        Some(to) => Winget::check_pins(network, &[source, to]),
        None => Winget::check_pins(network, &[source]),
    }
}

impl Request<'_> {
    fn ready(&self, r: &Records, h: &Host, s: &Snapshot, staged: bool) -> Checked<()> {
        if self.store.has_other_users()?
            || self.c.retention.pinned_majors.contains(&self.key.major)
            || self.c.retention.protected_majors.contains(&self.key.major)
        {
            return Err("A pinned or shared product cannot be removed".into());
        }
        (self.eligible)(r, s)?;
        if !staged && let Some(a) = &self.adjustment {
            a.profile.check(self.store)?;
            let j = target(s, self.key)?.ok_or("Missing removal target")?;
            references(self.c, s, r, j, false)?;
            platform::managed_home(&j.home)?;
            return in_use::ensure_idle(&j.home);
        }
        safe(self.c, r, h, s, self.key)
    }
    pub(super) fn execute(&self, result: &mut Report) -> Checked<()> {
        if !self.writer.protects(self.store)
            || super::pending(self.store)?
            || repair::pending(self.store)?
        {
            return Err("Settle pending work with the original writer first".into());
        }
        let k = self.key;
        let store = self.store;
        let view = store.read()?;
        let records = Records::decode(&view)?;
        let c = self.c;
        let h = host::capture()?;
        let s = records.observe(c, &h);
        if self.adjustment.as_ref().is_some_and(|a| a.view != view) {
            return Err("Ownership changed during review".into());
        }
        self.ready(&records, &h, &s, false)?;
        let j = target(&s, k)?.ok_or("Missing predecessor")?;
        let reg = j.registration.as_ref().ok_or("Missing registration")?;
        let product = msi::Product::resolve(&s, k)?;
        let pins = || {
            check_pins(
                &c.network,
                k,
                self.adjustment
                    .as_ref()
                    .and_then(|a| a.replacement.as_ref()),
            )
        };
        product.verify(true)?;
        pins()?;
        let check_alias = integrations::guard_retirement(j)?;
        let baseline = survivors(&s, k)?;
        let environment = integrations::capture_environment()?;
        let mut next = self
            .adjustment
            .as_ref()
            .map_or_else(|| records.clone(), |a| a.next.clone());
        let alias = if j.vendor == "temurin" {
            let link = records
                .machine
                .links
                .iter()
                .find(|l| same_path(&l.path, &j.alias))
                .ok_or("Alias not owned")?;
            Some(AliasRetirement::capture(link)?)
        } else {
            None
        };
        let installation = c.maven.target == "installation";
        let edit = if records
            .entries(c)
            .iter()
            .any(|r| r.major == j.major && r.vendor == j.vendor)
        {
            if !c.maven.enabled || !c.maven.auto_sync {
                return Err("Maven integration suspended".into());
            }
            let edit = if let Some(to) = self
                .adjustment
                .as_ref()
                .and_then(|a| a.replacement.as_ref())
            {
                let destination = target(&s, to)?.ok_or("Replacement target disappeared")?;
                toolchains::migrate(c, &s, records.entries(c), j, destination)?
            } else {
                toolchains::retire(c, &s, records.entries(c), j)?
            };
            next.replace_entries(c, edit.records.clone());
            Some(edit)
        } else {
            None
        };
        if self.adjustment.is_none() {
            next.forget_retired(j)?;
        } else if next.machine.packages.iter().any(|p| p.key == *k) {
            return Err("The proposed ownership still contains the removed product".into());
        }
        let mut description = format!(
            "{} {} v{} (Windows Installer {}) at {}. Major alias {}",
            j.vendor,
            j.major,
            reg.version,
            reg.product_code,
            j.home.display(),
            j.alias.display()
        );
        if let Some(e) = &edit {
            description.push_str(&format!(
                ". Maven entry in {}. {}",
                e.file.display(),
                e.warnings.join(" ")
            ));
        }

        // A prompt or a vendor lookup can outlive the initial observation.
        // Recheck both policies before staging and at the launch boundary.
        let refreshed_at = now();
        (self.approve)(&description, &s)?;
        let check = |current: &Records, staged: Option<&Journal>| -> Checked<()> {
            (self.authorize)()?;
            if store.read()? != view {
                return Err("Ownership changed after review".into());
            }
            let h = host::capture()?;
            let s = current.observe(c, &h);
            self.ready(current, &h, &s, staged.is_some())?;
            if msi::Product::resolve(&s, k)? != product {
                return Err("MSI product changed during review".into());
            }
            if let Some(state) = staged.and_then(|op| op.staged.as_ref()) {
                state.defaults.verify()?;
                state.profile.check(store)?;
            }
            check_alias()?;
            if &survivors(&s, k)? != staged.map_or(&baseline, |op| &op.survivors)
                || &integrations::capture_environment()?
                    != staged.map_or(&environment, |op| &op.environment)
            {
                return Err(
                    "Another installation, alias or machine setting changed after review".into(),
                );
            }
            let at = now();
            if at < refreshed_at {
                return Err("Clock changed or successor evidence expired".into());
            }
            Ok(())
        };
        pins()?;
        check(&records, None)?;
        product.verify(true)?;
        let mut op = Journal {
            sid: store.sid.clone(),
            base: view.revision.clone(),
            next,
            key: k.clone(),
            code: reg.product_code.clone(),
            home: j.home.clone(),
            major_alias: j.alias.clone(),
            survivors: baseline.clone(),
            alias,
            xml: edit
                .as_ref()
                .map(|edit| {
                    if self
                        .adjustment
                        .as_ref()
                        .is_some_and(|a| a.replacement.is_some())
                    {
                        let row = records
                            .entries(c)
                            .iter()
                            .find(|r| r.major == k.major && r.vendor == k.vendor)
                            .ok_or("Missing original Maven binding")?;
                        RetirementXml::capture_migration(edit, row)
                    } else {
                        RetirementXml::capture(edit)
                    }
                })
                .transpose()?,
            installation,
            environment: environment.clone(),
            staged: self.adjustment.as_ref().map(|a| Staging {
                replacement: a.replacement.clone(),
                defaults: a.defaults.clone(),
                profile: a.profile.clone(),
                original: baseline.clone(),
            }),
            phase: Phase::Staging,
        };
        let journal = path(store);
        store::save(&journal, &op)?;
        if self.adjustment.is_none() {
            result.plan.actions.push(Action {
                kind: self.kind,
                target: op.key.clone(),
                reason: self.reason.into(),
                policy: self.policy,
                from: Some(reg.version.clone()),
                to: None,
                outcome: "unverified",
                depends_on: vec![],
                path: Some(j.home.display().to_string()),
            });
        }
        let row = result.plan.actions.last_mut().unwrap();
        row.outcome = "unverified";
        // Keep the original package binding for the last eligibility check.
        // Only the staged entry should have disappeared from Maven.
        let mut staged = records.clone();
        staged.replace_entries(c, op.next.entries(c).to_vec());
        let mut stage = || -> Checked<()> {
            if let Some(state) = &mut op.staged {
                state.defaults.stage()?;
                state.defaults.verify()?;
                staged.machine.active = op.next.machine.active.clone();
                staged.machine.vendor_defaults = op.next.machine.vendor_defaults.clone();
                staged.machine.links = op.next.machine.links.clone();
                staged.machine.links.extend(
                    records
                        .machine
                        .links
                        .iter()
                        .filter(|l| same_path(&l.path, &j.alias))
                        .cloned(),
                );
                let fresh = staged.observe(c, &host::capture()?);
                let identities = |s: &Snapshot| {
                    serde_json::to_vec(&s.jdks).map_err(|_| "Cannot compare inventory")
                };
                if identities(&fresh)? != identities(&s)? {
                    return Err("Inventory changed during default selection".into());
                }
                op.survivors = survivors(&fresh, k)?;
                op.environment = integrations::capture_environment()?;
                store::save(&journal, &op)?;
            }
            if let Some(edit) = &edit {
                if installation {
                    platform::machine_target(&edit.file)?
                }
                xml_access(store, installation, |dir| toolchains::apply(edit, dir))?;
            }
            Ok(())
        };
        if let Err(reason) = stage() {
            recover(store, self.writer, c).map_err(|e| format!("{reason}. {e}"))?;
            return Err(reason);
        }
        op.phase = Phase::Launching;
        let revalidate = || {
            check(&staged, Some(&op))?;
            if let Some(xml) = &op.xml {
                xml.verify_removed()?
            }
            Ok(())
        };
        let authorize_launch = || {
            store::save(&journal, &op)?;
            (self.authorize)()
        };
        let outcome = product.remove(pins, revalidate, authorize_launch);
        op.phase = phase_after(&outcome, now());
        store::save(&journal, &op)?;
        match outcome {
            Ok(Outcome::Success) => {
                recover(store, self.writer, c)?;
                row.outcome = if self.adjustment.is_some() {
                    "verified"
                } else {
                    "retired"
                };
                Ok(())
            }
            Ok(Outcome::Restart) => {
                result.exit_code = 5;
                Err("Restart required. Restart Windows, then run repair --apply.".into())
            }
            Ok(Outcome::Indeterminate(reason)) => {
                result.exit_code = 4;
                Err(format!(
                    "{reason}. Unconfirmed uninstall. Inspect products before repair."
                ))
            }
            Ok(Outcome::Failed(reason)) => {
                result.exit_code = 4;
                recover(store, self.writer, c).map_err(|e| format!("{reason}. {e}"))?;
                Err(format!(
                    "{reason}. Original product verified and staged references restored."
                ))
            }
            Err(reason) => {
                recover(store, self.writer, c)?;
                row.outcome = "deferred";
                Err(reason)
            }
        }
    }
}

fn phase_after(outcome: &Checked<Outcome>, at: u64) -> Phase {
    match outcome {
        Ok(Outcome::Success) => Phase::Removed,
        Ok(Outcome::Restart) => Phase::Restart(at),
        Ok(Outcome::Indeterminate(_)) => Phase::Launching,
        Ok(Outcome::Failed(_)) => Phase::Failed,
        Err(_) => Phase::Rejected,
    }
}

fn intact(s: &Snapshot, k: &Key, code: &str, home: &std::path::Path) -> Checked<()> {
    // Observe against the original ownership record. Matching the GUID alone
    // would accept a different MSI version, runtime or installation directory.
    if !target(s, k)?.is_some_and(|j| {
        j.managed
            && j.alias_valid
            && same_path(&j.home, home)
            && j.registration
                .as_ref()
                .is_some_and(|p| p.product_code == code)
    }) {
        return Err(
            "Retirement target changed. Inspect the original product and XML backup.".into(),
        );
    }
    Ok(())
}

fn verify_maven(s: &Snapshot) -> Checked<()> {
    if s.diagnostics.iter().any(|d| {
        matches!(
            d.code.as_str(),
            "maven.ownership_conflict"
                | "maven.read"
                | "maven.invalid_xml"
                | "maven.nonlocal"
                | "maven.scope_unavailable"
                | "maven.ambiguous_home"
                | "maven.target_unknown"
        )
    }) {
        return Err(
            "Resolve unreadable or conflicting Maven references before completing recovery".into(),
        );
    }
    Ok(())
}

fn verify_cleanup(s: &Snapshot, home: &std::path::Path, alias: &std::path::Path) -> Checked<()> {
    verify_maven(s)?;
    if [&s.current.machine_java_home, &s.current.user_java_home]
        .into_iter()
        .flatten()
        .any(|p| same_path(p, home) || same_path(p, alias))
    {
        return Err("JAVA_HOME still references the removed installation".into());
    }
    // Oracle owns its junction. Never try to remove a surviving link
    // ourselves or replay removal of an alias recreated after a crash.
    if !matches!(alias.symlink_metadata(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound)
        || s.maven
            .entries
            .iter()
            .any(|row| same_path(&row.home, home) || same_path(&row.home, alias))
    {
        return Err(
            "Inspect a remaining major alias or Maven reference to the retired product".into(),
        );
    }
    Ok(())
}

impl Journal {
    /// A failed installer can have changed the staged environment. Restore it
    /// once before rolling back defaults. A retry must never write those staged
    /// settings over a partially or completely restored original default.
    fn recover_environment(
        &mut self,
        journal: &std::path::Path,
        restore: impl FnOnce(&OriginalEnvironment) -> Checked<()>,
    ) -> Checked<()> {
        if self.phase == Phase::Failed {
            restore(&self.environment)?;
            self.phase = Phase::RollingBack;
            store::save(journal, self)?;
        }
        Ok(())
    }

    fn verify_survivors(&self, s: &Snapshot) -> Checked<()> {
        verify_maven(s)?;
        if survivors(s, &self.key)? != self.survivors {
            return Err(
                "Inspect changed surviving installations, aliases and Maven entries".into(),
            );
        }
        Ok(())
    }

    fn removed(&self, c: &Config) -> Checked<Snapshot> {
        let h = host::capture()?;
        let s = self.next.observe(c, &h);
        if target(&s, &self.key)?.is_some()
            || h.registrations.iter().any(|p| {
                p.product_code.eq_ignore_ascii_case(&self.code)
                    || same_path(&p.location, &self.home)
            })
            || !matches!(self.home.symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
        {
            return Err("Removal was not verified. Review the remaining product.".into());
        }
        #[cfg(windows)]
        platform::verify_key_absent(&self.code)?;
        msi::absent(&self.code)?;
        self.verify_survivors(&s)?;
        Ok(s)
    }
}

/// Never launch a process from recovery. Retain ambiguous outcomes for review.
pub(super) fn recover(store: &Store, writer: &Writer<'_>, c: &Config) -> Checked<()> {
    let journal = path(store);
    let Some(mut op): Option<Journal> = store::load(&journal)? else {
        return Ok(());
    };
    if op.sid != store.sid || !writer.protects(store) {
        return Err("Retirement requires its original account".into());
    }
    let view = store.read()?;
    if view.revision != op.base
        && (!matches!(op.phase, Phase::Restored) || Records::decode(&view)? != op.next)
    {
        return Err("Ownership changed during retirement".into());
    }
    match op.phase {
        Phase::Launching => {
            return Err("Unconfirmed uninstall. Inspect installer status and retained backups. No action replayed.".into());
        }
        Phase::Staging | Phase::Rejected | Phase::Failed | Phase::RollingBack => {
            let mut recovery = c.clone();
            if op.staged.as_ref().is_some_and(|s| s.replacement.is_some()) {
                recovery.distribution.uniqueness = crate::config::Uniqueness::VendorMajor;
            }
            let c = &recovery;
            let original = Records::decode(&view)?;
            let s = original.observe(c, &host::capture()?);
            intact(&s, &op.key, &op.code, &op.home)?;
            if matches!(op.phase, Phase::Failed | Phase::RollingBack) {
                msi::Product::resolve(&s, &op.key)?.verify(true)?;
            }
            platform::managed_home(&op.home)?;
            let key = op.key.clone();
            let home = op.home.clone();
            op.recover_environment(&journal, |env| {
                integrations::restore_environment(env, &key, Some(&home), None)
            })?;
            if let Some(staged) = &op.staged {
                staged.defaults.rollback()?;
            }
            if let Some(xml) = &op.xml {
                if op.installation {
                    let file = original
                        .machine
                        .installation
                        .iter()
                        .find(|r| r.major == op.key.major && r.vendor == op.key.vendor)
                        .ok_or("Missing original installation Maven record")?;
                    platform::machine_target(&file.file)?;
                }
                xml_access(store, op.installation, |dir| xml.undo(dir))?;
            }
            let verified = original.observe(c, &host::capture()?);
            intact(&verified, &op.key, &op.code, &op.home)?;
            verify_maven(&verified)?;
            let baseline = op
                .staged
                .as_ref()
                .map_or(&op.survivors, |staged| &staged.original);
            if &survivors(&verified, &op.key)? != baseline {
                return Err("Inspect surviving installations after rollback".into());
            }
            if original.machine.active.is_some() {
                verify_default(c, &original, &verified, None)?;
            }
        }
        Phase::Restart(at) if !restarted_since(at) => {
            return Err("Restart before completing retirement".into());
        }
        Phase::Removed | Phase::Restart(_) | Phase::Restored => {
            let effective = op
                .staged
                .as_ref()
                .map(|a| {
                    a.profile
                        .proposed(store)
                        .map(|profile| op.next.effective(&profile))
                })
                .transpose()?;
            let c = effective.as_ref().unwrap_or(c);
            if op.phase != Phase::Restored {
                op.removed(c)?;
                integrations::restore_environment(&op.environment, &op.key, Some(&op.home), None)?;
                if let Some(a) = &op.alias {
                    a.remove()?;
                }
                op.phase = Phase::Restored;
                store::save(&journal, &op)?;
            }
            if let Some(xml) = &op.xml {
                xml.verify_removed()?;
            }
            let verified = op.removed(c)?;
            verify_cleanup(&verified, &op.home, &op.major_alias)?;
            if integrations::capture_environment()? != op.environment {
                return Err("Machine settings changed during retirement recovery".into());
            }
            verify_default(c, &op.next, &verified, None)?;
            if let Some(staged) = &op.staged {
                staged.defaults.finish()?;
            }
            if view.revision == op.base {
                op.next.publish(writer, &view)?;
            }
            if let Some(staged) = &op.staged {
                staged.profile.publish(store, writer)?;
            }
        }
    }
    fs::remove_file(journal).map_err(|e| e.to_string())
}

#[cfg(test)]
#[path = "removal_tests.rs"]
mod tests;
