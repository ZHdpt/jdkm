//! Retire one qualified product. Preserve the evidence needed to distinguish
//! a rejected launch, a verified failure and an unknown installer outcome.
use super::{maintenance::Run, *};
use crate::{
    config::DefaultStrategy,
    integrations::AliasRetirement,
    plan::Action,
    retention::{self, Transition},
    toolchains::{self, RetirementXml},
};

pub enum Retirement<'a> {
    Disabled,
    Interactive(&'a dyn Fn(&str) -> Checked<bool>),
    Full,
}

impl Retirement<'_> {
    fn approve(&self, description: &str) -> Checked<()> {
        match self {
            Self::Full => Ok(()),
            Self::Interactive(review) if review(description)? => Ok(()),
            _ => Err("Retirement was not approved".into()),
        }
    }
}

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
    phase: Phase,
}
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Phase {
    Staging,
    Launching,
    Removed,
    Rejected,
    Failed,
    Restart(u64),
    Restored,
}

fn path(store: &Store) -> PathBuf {
    store.machine.join("private/retirement.json")
}
pub(super) fn pending(store: &Store) -> Checked<bool> {
    path(store).try_exists().map_err(|e| e.to_string())
}

fn xml_access<T>(
    store: &Store,
    installation: bool,
    f: impl FnOnce(&std::path::Path) -> Checked<T>,
) -> Checked<T> {
    if installation {
        f(&store.machine.join("private/backups"))
    } else {
        platform::as_user(|| f(&store.user.join("backups")))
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
    let data = serde_json::to_vec(&(keep, &s.current.aliases))
        .map_err(|_| "Cannot record the surviving installation identities")?;
    store::fingerprint(&data)
}

fn verify_default(c: &Config, r: &Records, s: &Snapshot, old: Option<&Jdk>) -> Checked<()> {
    let mut expected = None;
    if c.default.strategy != DefaultStrategy::Manual {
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

fn refreshed(t: &Transition, support: &Support) -> Checked<()> {
    let Some(&end) = support.ended.get(&t.predecessor) else {
        return Err("Missing fresh EOL confirmation".into());
    };
    // A later Oracle end date can extend the overlap. Have the next run
    // persist that date before considering removal. Temurin supplies only
    // the time of observation, so keep the first confirmed observation.
    if t.predecessor.vendor == "oracle" && t.eol_at.is_none_or(|saved| end > saved)
        || !support.lines.contains_key(&t.successor)
    {
        return Err("Vendor evidence changed before retirement. Refresh maintenance.".into());
    }
    Ok(())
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

fn ready(run: &Run<'_>, t: &Transition, r: &Records, h: &Host, s: &Snapshot) -> Checked<()> {
    let m = &r.machine;
    if m.retained_lts.contains(&t.predecessor)
        || m.track.as_ref() == Some(&t.predecessor)
        || m.vendor_defaults.contains(&t.predecessor)
        || run.store.has_other_users()?
    {
        return Err("Retained, selected or shared product".into());
    }
    let active = m.track.as_ref().ok_or("Missing feature track")?;
    if active.vendor != t.successor.vendor
        || active.major < t.successor.major
        || !target(s, active)?.is_some_and(|j| j.managed && j.alias_valid)
    {
        return Err("Active feature enrollment needs reconciliation".into());
    }
    retention::evaluate(
        t,
        &m.transitions,
        run.c,
        s,
        m.active.as_ref(),
        now(),
        run.catalog.get(&t.successor, now()).is_ok(),
    )?;
    if !run.catalog.is_ended(&t.predecessor, now()) {
        return Err("No current vendor confirmation of EOL".into());
    }
    let j = target(s, &t.predecessor)?.ok_or("Missing predecessor")?;
    references(run.c, s, r, j, true)?;
    check_aliases(run.c, r, j)?;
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
    verify_default(run.c, r, s, Some(j))?;
    platform::managed_home(&j.home)?;
    in_use::ensure_idle(&j.home)
}

pub(super) fn attempt(run: &Run<'_>, t: &Transition, result: &mut Report) -> Checked<()> {
    let store = run.store;
    let view = store.read()?;
    let records = Records::decode(&view)?;
    let c = run.c;
    let h = host::capture()?;
    let s = records.observe(c, &h);
    ready(run, t, &records, &h, &s)?;
    let j = target(&s, &t.predecessor)?.ok_or("Missing predecessor")?;
    let reg = j.registration.as_ref().ok_or("Missing registration")?;
    let winget = Winget::probe(&c.network)?;
    winget
        .qualified_removal(&t.predecessor, &reg.product_code, &reg.version)
        .map_err(|e| format!("{} at {}. {e}", reg.version, j.home.display()))?;
    let check_alias = integrations::guard_retirement(j)?;
    let baseline = survivors(&s, &t.predecessor)?;
    let environment = integrations::capture_environment()?;
    let mut next = records.clone();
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
        let edit = toolchains::retire(c, &s, records.entries(c), j)?;
        next.replace_entries(c, edit.records.clone());
        Some(edit)
    } else {
        None
    };
    next.forget_retired(j)?;
    let mut description = format!(
        "{} {} v{} ({}) at {}. Major alias {}",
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
    run.authority.retirement.approve(&description)?;
    // Do network requests before staging XML. The WinGet adapter repeats the
    // product and pin checks before the final, local-only launch guard.
    let refreshed_at = now();
    refreshed(t, &Support::fetch(c, &s, refreshed_at))?;
    let check = |current: &Records| -> Checked<()> {
        (run.authority.check)()?;
        if store.read()? != view {
            return Err("Ownership changed after review".into());
        }
        let h = host::capture()?;
        let s = current.observe(c, &h);
        ready(run, t, current, &h, &s)?;
        check_alias()?;
        if survivors(&s, &t.predecessor)? != baseline
            || integrations::capture_environment()? != environment
        {
            return Err(
                "Another installation, alias or machine setting changed after review".into(),
            );
        }
        let at = now();
        if at < refreshed_at || run.catalog.get(&t.successor, at).is_err() {
            return Err("Clock changed or successor evidence expired".into());
        }
        Ok(())
    };
    check(&records)?;
    let mut op = Journal {
        sid: store.sid.clone(),
        base: view.revision.clone(),
        next,
        key: t.predecessor.clone(),
        code: t.product_code.clone(),
        home: j.home.clone(),
        major_alias: j.alias.clone(),
        survivors: baseline.clone(),
        alias,
        xml: edit.as_ref().map(RetirementXml::capture).transpose()?,
        installation,
        environment: environment.clone(),
        phase: Phase::Staging,
    };
    let journal = path(store);
    store::save(&journal, &op)?;
    result.plan.actions.push(Action {
        kind: "retire",
        target: op.key.clone(),
        reason: "Verified successor and completed retention period".into(),
        policy: "policy.retirement",
        from: Some(reg.version.clone()),
        to: None,
        outcome: "unverified",
        depends_on: vec![],
        path: Some(j.home.display().to_string()),
    });
    let row = result.plan.actions.last_mut().unwrap();
    if let Some(edit) = &edit {
        if installation {
            platform::machine_target(&edit.file)?
        }
        xml_access(store, installation, |dir| toolchains::apply(edit, dir))?;
    }
    let action = PackageOperation::Remove {
        key: op.key.clone(),
        product_code: op.code.clone(),
        installed: reg.version.clone(),
    };
    // Keep the original package binding for the last eligibility check.
    // Only the staged entry should have disappeared from Maven.
    let mut staged = records.clone();
    staged.replace_entries(c, op.next.entries(c).to_vec());
    op.phase = Phase::Launching;
    let before_launch = || {
        check(&staged)?;
        if let Some(xml) = &op.xml {
            xml.verify_removed()?
        }
        store::save(&journal, &op)?;
        (run.authority.check)()
    };
    let outcome = winget.change_authorized(&action, &before_launch);
    op.phase = phase_after(&outcome, now());
    store::save(&journal, &op)?;
    match outcome {
        Ok(Outcome::Success) => {
            recover(store, run.writer, c)?;
            row.outcome = "retired";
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
            recover(store, run.writer, c).map_err(|e| format!("{reason}. {e}"))?;
            Err(format!(
                "{reason}. Original product verified and staged references restored."
            ))
        }
        Err(reason) => {
            recover(store, run.writer, c)?;
            row.outcome = "deferred";
            Err(reason)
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

fn verify_cleanup(s: &Snapshot, home: &std::path::Path, alias: &std::path::Path) -> Checked<()> {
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
    fn verify_survivors(&self, s: &Snapshot) -> Checked<()> {
        if survivors(s, &self.key)? != self.survivors
            || s.diagnostics
                .iter()
                .any(|d| d.code == "maven.ownership_conflict")
        {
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
            || h.registrations
                .iter()
                .any(|p| p.product_code.eq_ignore_ascii_case(&self.code))
            || !matches!(self.home.symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
        {
            return Err("Removal was not verified. Review the remaining product.".into());
        }
        #[cfg(windows)]
        platform::verify_key_absent(&self.code)?;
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
    if op.sid != store.sid {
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
        Phase::Staging | Phase::Rejected | Phase::Failed => {
            let original = Records::decode(&view)?;
            let s = original.observe(c, &host::capture()?);
            intact(&s, &op.key, &op.code, &op.home)?;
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
            if op.phase == Phase::Failed {
                integrations::restore_environment(&op.environment)?;
                let verified = original.observe(c, &host::capture()?);
                intact(&verified, &op.key, &op.code, &op.home)?;
                op.verify_survivors(&verified)?;
                verify_default(c, &original, &verified, None)?;
            }
        }
        Phase::Restart(at) if !restarted_since(at) => {
            return Err("Restart before completing retirement".into());
        }
        Phase::Removed | Phase::Restart(_) | Phase::Restored => {
            if op.phase != Phase::Restored {
                op.removed(c)?;
                integrations::restore_environment(&op.environment)?;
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
            if view.revision == op.base {
                op.next.publish(writer, &view)?;
            }
        }
    }
    fs::remove_file(journal).map_err(|e| e.to_string())
}

#[cfg(test)]
#[path = "retire_tests.rs"]
mod tests;
