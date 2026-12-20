//! Retire one specific product. No package family is enabled until exact
//! removal and survival of other majors have been demonstrated in a guest.
use super::{maintenance::Run, *};
use crate::{
    integrations::AliasRetirement,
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

fn qualified(k: &Key) -> Checked<()> {
    // No CLI switch or profile may bypass missing provider qualification.
    const VERIFIED_FAMILIES: &[&str] = &[];
    if VERIFIED_FAMILIES.contains(&k.vendor.as_str()) {
        Ok(())
    } else {
        Err(format!(
            "Manual cleanup only. Exact WinGet removal has not been qualified for {}.",
            k.vendor
        ))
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
    alias: Option<AliasRetirement>,
    xml: Option<RetirementXml>,
    installation: bool,
    environment: OriginalEnvironment,
    phase: Phase,
}
#[derive(Serialize, Deserialize)]
enum Phase {
    Staging,
    Launching,
    Removed,
    Rejected,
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
    if h.machine_path
        .iter()
        .chain(&h.process_path)
        .any(|p| same_home(p, &j.home.join("bin")))
        || h.process_java_home
            .as_ref()
            .is_some_and(|p| same_home(p, &j.home))
    {
        return Err("PATH or the running shell references the old release".into());
    }
    platform::managed_home(&j.home)?;
    in_use::ensure_idle(&j.home)
}

pub(super) fn attempt(run: &Run<'_>, t: &Transition) -> Checked<()> {
    let store = run.store;
    let view = store.read()?;
    let records = Records::decode(&view)?;
    let c = run.c;
    let h = host::capture()?;
    let s = records.observe(c, &h);
    ready(run, t, &records, &h, &s)?;
    let j = target(&s, &t.predecessor)?.ok_or("Missing predecessor")?;
    let reg = j.registration.as_ref().ok_or("Missing registration")?;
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
    qualified(&t.predecessor).map_err(|e| format!("{description}. {e}"))?;
    let winget = Winget::probe(&c.network)?;
    run.authority.retirement.approve(&description)?;
    let check = || {
        (run.authority.check)()?;
        if store.read()? != view {
            return Err("Ownership changed after review".into());
        }
        let h = host::capture()?;
        let s = records.observe(c, &h);
        ready(run, t, &records, &h, &s)
    };
    check()?;
    let mut op = Journal {
        sid: store.sid.clone(),
        base: view.revision.clone(),
        next,
        key: t.predecessor.clone(),
        code: t.product_code.clone(),
        alias,
        xml: edit.as_ref().map(RetirementXml::capture).transpose()?,
        installation,
        environment: integrations::capture_environment()?,
        phase: Phase::Staging,
    };
    let journal = path(store);
    store::save(&journal, &op)?;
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
    let before_launch = || {
        (run.authority.check)()?;
        if store.read()? != view {
            return Err("State changed during retirement".into());
        }
        let host = host::capture()?;
        let s = op.next.observe(c, &host);
        if incomplete(&s)
            || !target(&s, &t.successor)?.is_some_and(|j| j.managed && j.alias_valid)
            || s.maven
                .entries
                .iter()
                .any(|row| same_home(&row.home, &j.home))
        {
            return Err("Product or Maven references changed after staging".into());
        }
        let mut fresh = records.clone();
        fresh.replace_entries(c, op.next.entries(c).to_vec());
        ready(run, t, &fresh, &host, &fresh.observe(c, &host))?;
        if let Some(xml) = &op.xml {
            xml.verify_removed()?
        }
        let support = Support::fetch(c, &fresh.observe(c, &host), now());
        if !support.ended.contains_key(&t.predecessor) || !support.lines.contains_key(&t.successor)
        {
            return Err("Vendor evidence changed before retirement".into());
        }
        (run.authority.check)()
    };
    op.phase = Phase::Launching;
    store::save(&journal, &op)?;
    let outcome = winget.change_authorized(&action, &before_launch);
    op.phase = match outcome {
        Ok(Outcome::Success) => Phase::Removed,
        Ok(Outcome::Restart) => Phase::Restart(now()),
        Ok(Outcome::Failed(_) | Outcome::Indeterminate(_)) => {
            return Err("Uncertain uninstall result. Inspect products before repair.".into());
        }
        Err(reason) => {
            op.phase = Phase::Rejected;
            store::save(&journal, &op)?;
            recover(store, run.writer, c)?;
            return Err(reason);
        }
    };
    store::save(&journal, &op)?;
    recover(store, run.writer, c)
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
    let h = host::capture()?;
    let s = crate::inspect(c, &h);
    if incomplete(&s) {
        return Err("Incomplete inventory during retirement recovery".into());
    }
    match op.phase {
        Phase::Launching=>return Err("Unconfirmed uninstall. Inspect installer status and retained backups. No action replayed.".into()),
        Phase::Staging|Phase::Rejected=>{
            if !target(&s,&op.key)?.and_then(|j|j.registration.as_ref()).is_some_and(|p|p.product_code==op.code){
                return Err("Retirement target changed. Check the XML backup.".into())
            }
            if let Some(xml)=&op.xml {xml_access(store,op.installation,|dir|xml.undo(dir))?}
        }
        Phase::Restart(at) if !restarted_since(at)=>return Err("Restart before completing retirement".into()),
        _=>{
            if target(&s,&op.key)?.is_some() || h.registrations.iter().any(|p|p.product_code==op.code){
                return Err("Removal was not verified. Review the remaining product.".into())
            }
            if !matches!(op.phase,Phase::Restored){
                integrations::restore_environment(&op.environment)?;
                if let Some(a)=&op.alias{a.remove()?}
                op.phase=Phase::Restored;
                store::save(&journal,&op)?;
            }
            if let Some(xml)=&op.xml{xml.verify_removed()?}
            let verified=op.next.observe(c,&host::capture()?);
            if incomplete(&verified) || verified.jdks.iter().any(|j|j.managed && !j.alias_valid)
                || verified.diagnostics.iter().any(|d|d.code=="maven.ownership_conflict"){
                return Err("Inspect surviving managed installations and integrations".into())
            }
            if view.revision==op.base{op.next.publish(writer,&view)?}
        }
    }
    fs::remove_file(journal).map_err(|e| e.to_string())
}

#[test]
fn retirement_needs_both_provider_evidence_and_separate_authority() {
    for vendor in ["oracle", "temurin"] {
        assert!(qualified(&Key::new(26, vendor)).is_err());
    }
    assert!(Retirement::Disabled.approve("product").is_err());
    assert!(
        Retirement::Interactive(&|_| Ok(false))
            .approve("product")
            .is_err()
    );
    assert!(
        Retirement::Interactive(&|s| Ok(s == "specific"))
            .approve("specific")
            .is_ok()
    );
    assert!(Retirement::Full.approve("product").is_ok());
}
