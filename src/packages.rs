//! One exact product change under a caller-held machine lock. The journal
//! records intent before launch. Recovery observes the product, never reruns it.
use crate::{
    Snapshot,
    catalog::{Catalog, Evidence, Key},
    config::Config,
    host::{self, Host},
    in_use,
    integrations::{self, OriginalEnvironment},
    inventory::Jdk,
    ownership::{Records, key},
    paths::{same_home, same_path},
    plan::{Intent, Plan},
    platform,
    repair::{self, Job, Support},
    store::{self, Store, Writer},
    winget::{PackageOperation, Winget},
};
use serde::{Deserialize, Serialize};
mod explicit;
mod maintenance;
mod migration;
mod msi;
mod successor;
mod uninstall;
pub use explicit::Explicit;
pub use uninstall::Options as Uninstall;
mod removal;
mod restore;
mod retire;
pub use restore::restore;
pub use retire::Retirement;

/// A return from a package provider. Success always requires a rescan.
/// A launch rejected before the provider was invoked is a separate error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Success,
    Restart,
    Failed(String),
    Indeterminate(String),
}

/// Recheck the original approval immediately before each new mutation.
/// Reconciliation of an already started installer must still be allowed.
pub struct Authority<'a> {
    pub check: &'a dyn Fn() -> Checked<()>,
    pub retirement: Retirement<'a>,
}
use std::{fs, path::PathBuf};

pub type Checked<T> = Result<T, String>;
use crate::now;

#[derive(Clone, Debug, Serialize, Deserialize)]
enum Stage {
    Launching,
    Installed,
    Restart,
    Rejected,
    Integrating,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pending {
    sid: String,
    base: Option<String>,
    stage: Stage,
    started_at: u64,
    offer: Evidence,
    prior: Option<String>,
    environment: OriginalEnvironment,
    observed_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    successor: Option<successor::Binding>,
}

#[derive(Default, Serialize)]
pub struct Report {
    #[serde(flatten)]
    pub plan: Plan,
    pub products: Vec<Change>,
    pub exit_code: u8,
}

impl Report {
    /// A later hold cannot obscure completed changes or a restart request.
    fn finish(&mut self) {
        if self.exit_code == 3
            && (!self.products.is_empty()
                || self.plan.actions.iter().any(|a| a.outcome == "retired"))
        {
            self.exit_code = 4;
        }
    }
}
#[derive(Serialize)]
pub struct Change {
    pub key: Key,
    pub previous_code: Option<String>,
    pub product_code: String,
    pub home: PathBuf,
}

fn journal(store: &Store) -> PathBuf {
    store.machine.join("private/package.json")
}
fn clear(store: &Store) -> Checked<()> {
    fs::remove_file(journal(store)).map_err(|e| e.to_string())
}

fn incomplete(s: &Snapshot) -> bool {
    s.diagnostics.iter().any(|d| {
        matches!(
            d.code.as_str(),
            "registry.unavailable"
                | "registry.partial"
                | "inventory.unmatched_product"
                | "ownership.package_conflict"
        )
    })
}

fn target<'a>(s: &'a Snapshot, k: &Key) -> Checked<Option<&'a Jdk>> {
    let mut rows = s.jdks.iter().filter(|j| key(j) == *k);
    let item = rows.next();
    if rows.next().is_some()
        || item.is_some_and(|j| j.status != "candidate" || j.registration.is_none())
    {
        return Err(format!(
            "Ambiguous or unregistered {} {}",
            k.vendor, k.major
        ));
    }
    Ok(item)
}

pub(crate) fn references(
    c: &Config,
    s: &Snapshot,
    records: &Records,
    j: &Jdk,
    removing: bool,
) -> Checked<()> {
    if incomplete(s) || !j.managed || j.status != "candidate" {
        return Err("A unique managed product is required".into());
    }
    if !j.alias_valid {
        return Err("Repair the major alias before a package change".into());
    }
    if records.has_inactive_entry(c, j) {
        return Err(
            "A previously managed Maven file outside the current scope still references this JDK"
                .into(),
        );
    }
    let owned = |p: &std::path::Path| records.machine.links.iter().any(|l| same_path(&l.path, p));
    if j.vendor == "temurin" && !owned(&j.alias) {
        return Err(format!(
            "Adopt the unowned alias before changing its home: {}",
            j.alias.display()
        ));
    }
    for a in &s.current.aliases {
        if a.home.as_ref() == Some(&j.home) && (!owned(&a.path) || removing) {
            return Err(format!(
                "Alias still references the product: {}",
                a.path.display()
            ));
        }
    }
    if s.diagnostics.iter().any(|d| {
        matches!(
            d.code.as_str(),
            "maven.read"
                | "maven.invalid_xml"
                | "maven.nonlocal"
                | "maven.scope_unavailable"
                | "maven.ambiguous_home"
                | "maven.ownership_conflict"
        )
    }) {
        return Err("Maven references cannot be verified".into());
    }
    for t in &s.maven.entries {
        if (same_path(&t.home, &j.home)
            || (!same_path(&t.home, &j.alias) && same_home(&t.home, &j.home)))
            || (same_path(&t.home, &j.alias)
                && (t.status != "managed" || !c.maven.enabled || !c.maven.auto_sync))
        {
            return Err(format!(
                "Resolve the Maven reference before this operation: {}",
                t.home.display()
            ));
        }
    }
    for path in [&s.current.machine_java_home, &s.current.user_java_home]
        .into_iter()
        .flatten()
    {
        if removing && path.as_os_str().to_string_lossy().contains('%') {
            return Err("Resolve variables in JAVA_HOME before retirement".into());
        }
        if same_path(path, &j.home) || (removing && same_home(path, &j.home)) {
            return Err("JAVA_HOME still references this physical installation".into());
        }
    }
    Ok(())
}

/// A fresh install needs explicit pin evidence. Older completed launches
/// can lack it, so recovery verifies the product without calling this gate.
fn require_install_offer(offer: &Evidence) -> Checked<()> {
    if offer.installed.is_some() {
        return Err("Unexpected target registration. Refresh the inventory.".into());
    }
    match offer.pinned {
        Some(false) => Ok(()),
        Some(true) => Err(format!("{} is pinned in WinGet", offer.id)),
        None => Err(format!("WinGet pin status is unknown for {}", offer.id)),
    }
}

fn precondition(
    c: &Config,
    records: &Records,
    s: &Snapshot,
    e: &Evidence,
    other_users: bool,
) -> Checked<Option<String>> {
    if incomplete(s) {
        return Err("Incomplete product evidence. Refresh the inventory.".into());
    }
    let current = target(s, &e.key)?;
    match (&e.installed, current) {
        (None, None) => {
            require_install_offer(e)?;
            if c.distribution.uniqueness == crate::config::Uniqueness::Major
                && s.jdks.iter().any(|j| j.major == e.key.major)
            {
                return Err("Another distribution already occupies this major".into());
            }
            Ok(None)
        }
        (Some(_), Some(j)) => {
            if !c.policy.patch
                || c.retention.pinned_majors.contains(&j.major)
                || e.pinned != Some(false)
                || !e.patch_for(j)?
            {
                return Err("Pin, version or policy prevents an upgrade".into());
            }
            if other_users {
                return Err(
                    "Other enrolled users may depend on this home. Verify their references first."
                        .into(),
                );
            }
            references(c, s, records, j, false)?;
            Ok(Some(j.registration.as_ref().unwrap().product_code.clone()))
        }
        _ => Err("Installed product changed after planning".into()),
    }
}

/// A registration can change both home and product code. Only an exact,
/// independently inspected build can take the place of the old record.
fn reconcile(
    c: &Config,
    old: &Records,
    h: &Host,
    e: &Evidence,
    prior: Option<&str>,
) -> Checked<(Records, Change)> {
    let s = crate::inspect(c, h);
    if incomplete(&s) {
        return Err("Product discovery is incomplete after installation".into());
    }
    let j = target(&s, &e.key)?.ok_or("Installer did not produce the expected JDK")?;
    let reg = j
        .registration
        .as_ref()
        .ok_or("Missing installed product code")?;
    if !e.verifies(j)? {
        return Err("Installed MSI or runtime does not match the approved offer".into());
    }
    if let (Some(code), None) = (prior, &e.installed) {
        restore::verify_result(old, h, e, code, j)?;
    }
    let change = Change {
        key: e.key.clone(),
        previous_code: prior.map(str::to_owned),
        product_code: reg.product_code.clone(),
        home: j.home.clone(),
    };
    let mut next = old.clone();
    next.record_installation(j, prior)?;
    if c.policy.feature_major == Some(j.major)
        && next.machine.track.is_none()
        && c.distribution
            .overrides
            .get(&j.major.to_string())
            .or(c.policy.feature_vendor.as_ref())
            .is_none_or(|v| v == &j.vendor)
    {
        next.machine.enroll(&e.key, e.lts);
    }
    if incomplete(&next.observe(c, h)) {
        return Err("An unrelated installation changed during setup".into());
    }
    Ok((next, change))
}

/// Only an upgrade had a live previous home. A restore also has an old
/// product code, but its missing directory cannot justify registry changes.
fn previous_home<'a>(op: &Pending, old: &'a Records) -> Checked<Option<&'a std::path::Path>> {
    let Some(installed) = &op.offer.installed else {
        return Ok(None);
    };
    let recorded = old
        .machine
        .packages
        .iter()
        .find(|p| {
            p.key == op.offer.key && Some(&p.code) == op.prior.as_ref() && &p.version == installed
        })
        .ok_or("Cannot verify the original home for installer recovery")?;
    Ok(Some(&recorded.home))
}

fn post_install(
    store: &Store,
    writer: &Writer<'_>,
    c: &Config,
    op: &mut Pending,
    support: &Support,
) -> Checked<Change> {
    let view = store.read()?;
    let old = Records::decode(&view)?;
    let h = host::capture()?;
    if let Some(binding) = &op.successor {
        binding.verify(store, c, &old, &h, &op.offer)?;
    }
    if view.revision != op.base {
        let s = old.observe(c, &h);
        if matches!(op.stage, Stage::Integrating)
            && let Some(j) = target(&s, &op.offer.key)?
            && j.managed
            && let Some(reg) = &j.registration
            && Some(&reg.product_code) == op.observed_code.as_ref()
            && op.offer.verifies(j)?
        {
            if let Some(binding) = &op.successor {
                binding.completed(store, c, &old, &h, &op.offer, &op.environment)?;
            }
            let result = Change {
                key: key(j),
                previous_code: op.prior.clone(),
                product_code: reg.product_code.clone(),
                home: j.home.clone(),
            };
            clear(store)?;
            return Ok(result);
        }
        return Err("Ownership revision changed while a package operation was pending".into());
    }
    let (mut next, result) = reconcile(c, &old, &h, &op.offer, op.prior.as_deref())?;
    if op.successor.is_some() {
        next.machine.track.clone_from(&old.machine.track);
        next.machine
            .retained_lts
            .clone_from(&old.machine.retained_lts);
    }
    platform::managed_home(&result.home)?;
    if op
        .observed_code
        .as_ref()
        .is_some_and(|code| code != &result.product_code)
    {
        return Err("Newly installed product changed during recovery".into());
    }
    if !matches!(op.stage, Stage::Integrating) {
        integrations::restore_environment(
            &op.environment,
            &op.offer.key,
            previous_home(op, &old)?,
            Some(&result.home),
        )?;
    }
    op.observed_code = Some(result.product_code.clone());
    op.stage = Stage::Integrating;
    store::save(&journal(store), op)?;
    let scan = || -> Checked<Snapshot> { Ok(next.observe(c, &host::capture()?)) };
    let mut fresh = scan()?;
    if op.successor.is_some() {
        // Repair only this installation. Do not touch source links, global
        // selection, feature enrollment, or unrelated vendor defaults.
        for j in &mut fresh.jdks {
            j.managed &= key(j) == op.offer.key;
        }
    }
    let (path, home) = integrations::environment()?;
    let proposal = repair::propose(
        c,
        &fresh,
        &next,
        &Job::Repair,
        support,
        (&path, home.as_deref()),
    )?;
    if op.successor.is_some()
        && op.offer.key.vendor == "temurin"
        && !proposal
            .next
            .machine
            .links
            .iter()
            .any(|l| same_path(&l.target, &result.home))
    {
        return Err("A foreign successor alias appeared. Inspect it before recovery.".into());
    }
    repair::execute(store, writer, &view, c, &proposal, support, scan)?;
    let published = Records::decode(&store.read()?)?;
    let host = host::capture()?;
    if let Some(binding) = &op.successor {
        binding.completed(store, c, &published, &host, &op.offer, &op.environment)?;
    }
    let verified = published.observe(c, &host);
    if !target(&verified, &op.offer.key)?.is_some_and(|j| j.managed && j.alias_valid) {
        return Err("Post-install alias verification failed. Inspect ownership and repair.".into());
    }
    clear(store)?;
    Ok(result)
}

pub fn requires_machine_profile(store: &Store) -> Checked<bool> {
    Ok(removal::requires_machine_profile(store)?
        || store::load::<Pending>(&journal(store))?.is_some_and(|op| op.successor.is_some()))
}

pub fn pending(store: &Store) -> Checked<bool> {
    Ok(journal(store).try_exists().map_err(|e| e.to_string())?
        || removal::pending(store)?
        || crate::release::pending(store)?)
}

/// After interruption, settle a verified product or retain an explicit hold.
/// Never adopt a package merely because a process might have run.
pub fn recover(store: &Store, writer: &Writer<'_>, c: &Config) -> Checked<()> {
    if removal::pending(store)? {
        return removal::recover(store, writer, c);
    }
    let Some(mut op): Option<Pending> = store::load(&journal(store))? else {
        return Ok(());
    };
    if op.sid != store.sid {
        return Err("Package recovery requires the initiating account".into());
    }
    let h = host::capture()?;
    let config;
    let c = if let Some(binding) = &op.successor {
        let records = Records::decode(&store.read()?)?;
        config = binding.config(store, &records)?;
        binding.verify(store, &config, &records, &h, &op.offer)?;
        &config
    } else {
        c
    };
    let scan = crate::inspect(c, &h);
    if incomplete(&scan) {
        return Err("Recovery requires a complete local inventory".into());
    }
    if matches!(op.stage, Stage::Restart) && !restarted_since(op.started_at) {
        return Err("Restart Windows before completing this pending operation".into());
    }
    match op.stage {
        Stage::Launching => return Err(
            "No final WinGet outcome recorded. Inspect installer activity and products before manual reconciliation. No action replayed.".into()
        ),
        Stage::Rejected => {
            let view = store.read()?;
            if view.revision != op.base {
                return Err("Ownership changed during failed installer recovery".into());
            }
            let r = Records::decode(&view)?;
            let observed = r.observe(c, &h);
            let prior_home = previous_home(&op, &r)?;
            let current = target(&observed, &op.offer.key)?;
            let registration = current.and_then(|j| j.registration.as_ref());
            if let (Some(prior), None) = (&op.prior, &op.offer.installed) {
                // A restore starts from an absent product with a retained
                // ownership binding. A rejected attempt must leave it absent.
                if registration.is_some()
                    || !r.missing(c, &h, &observed).iter().any(|p| p.key == op.offer.key && p.code == *prior) {
                    return Err("Failed restoration changed product evidence. Inspect the installation before repair.".into());
                }
            } else if op.prior.as_deref() != registration.map(|p| p.product_code.as_str())
                || op.offer.installed.as_deref() != registration.map(|p| p.version.as_str())
            {
                return Err(
                    "Failed installer changed product identity. Manual reconciliation required.".into()
                );
            }
            if let Some(home) = prior_home {
                if !current.is_some_and(|j| j.managed && same_path(&j.home, home)) {
                    return Err("Failed installer changed the original managed home".into());
                }
                platform::managed_home(home)?;
            }
            integrations::restore_environment(&op.environment, &op.offer.key, prior_home, None)?;
            return clear(store);
        }
        _ => {}
    }
    post_install(store, writer, c, &mut op, &Support::default())?;
    if let Some(binding) = op.successor {
        return Err(binding.retry(&op.offer.key));
    }
    Ok(())
}

fn installation_alias(c: &Config, h: &Host, k: &Key) -> Checked<PathBuf> {
    let root = crate::inventory::roots(&h.program_files)
        .into_iter()
        .find(|(v, _)| *v == k.vendor)
        .ok_or("Unknown vendor root")?
        .1;
    let parent = root.join(&c.links.vendor_directory);
    #[cfg(windows)]
    platform::guard(&parent)?;
    let alias = parent.join(
        c.links
            .major_pattern
            .replace("{major}", &k.major.to_string()),
    );
    if k.vendor == "oracle"
        && !same_path(
            &alias,
            &root.join("latest").join(format!("jdk-{}", k.major)),
        )
    {
        return Err("Oracle requires the standard installer junction".into());
    }
    Ok(alias)
}

fn apply_one(
    store: &Store,
    writer: &Writer<'_>,
    c: &Config,
    winget: &Winget,
    e: &Evidence,
    support: &Support,
    authority: &Authority<'_>,
) -> Result<Change, (u8, String)> {
    let hold = |reason: String| (3, reason);
    let view = store.read().map_err(hold)?;
    let records = Records::decode(&view).map_err(hold)?;
    let h = host::capture().map_err(hold)?;
    let s = records.observe(c, &h);
    let prior =
        precondition(c, &records, &s, e, store.has_other_users().map_err(hold)?).map_err(hold)?;
    if let Some(j) = target(&s, &e.key).map_err(hold)? {
        platform::managed_home(&j.home).map_err(hold)?;
        s.current.check_patch_path(j).map_err(hold)?;
        in_use::ensure_idle(&j.home).map_err(hold)?;
    }
    if prior.is_none() {
        let alias = installation_alias(c, &h, &e.key).map_err(hold)?;
        if !matches!(alias.symlink_metadata(),Err(err) if err.kind()==std::io::ErrorKind::NotFound)
        {
            return Err(hold(format!(
                "A pre-existing or inaccessible alias blocks installation: {}",
                alias.display()
            )));
        }
    }
    let op = Pending {
        started_at: now(),
        sid: store.sid.clone(),
        base: view.revision,
        stage: Stage::Launching,
        offer: e.clone(),
        prior,
        environment: integrations::capture_environment().map_err(hold)?,
        observed_code: None,
        successor: None,
    };
    launch(store, writer, c, winget, op, support, authority.check)
}

/// An absent product can still have prior ownership during restoration.
/// Dispatch by the verified installation evidence, preserving the previous
/// code separately for journal recovery and exact ownership rebinding.
fn operation(offer: &Evidence) -> PackageOperation {
    if offer.installed.is_some() {
        PackageOperation::Upgrade(offer.clone())
    } else {
        PackageOperation::Install(offer.clone())
    }
}

fn launch(
    store: &Store,
    writer: &Writer<'_>,
    c: &Config,
    winget: &Winget,
    mut op: Pending,
    support: &Support,
    check: &dyn Fn() -> Checked<()>,
) -> Result<Change, (u8, String)> {
    let hold = |reason: String| (3, reason);
    let failed = |reason: String| (4, reason);
    let action = operation(&op.offer);
    check().map_err(hold)?;
    store::save(&journal(store), &op).map_err(failed)?;
    let outcome = match winget.change_authorized(&action, check) {
        Ok(outcome) => outcome,
        Err(reason) => {
            clear(store).map_err(failed)?;
            return Err(hold(reason));
        }
    };
    op.stage = match &outcome {
        Outcome::Success => Stage::Installed,
        Outcome::Restart => Stage::Restart,
        Outcome::Indeterminate(_) => Stage::Launching,
        Outcome::Failed(_) => Stage::Rejected,
    };
    store::save(&journal(store), &op).map_err(failed)?;
    match outcome {
        Outcome::Restart => Err((
            5,
            "Restart required. Stop until restart, then run repair --apply.".into(),
        )),
        Outcome::Indeterminate(reason) => Err(failed(format!(
            "{reason}. Outcome unknown. The pending record was preserved."
        ))),
        Outcome::Failed(reason) => {
            let state = match recover(store, writer, c) {
                Ok(()) => "Original product still present or installation absent.".into(),
                Err(other) => other,
            };
            Err(failed(format!("{reason}. {state}")))
        }
        Outcome::Success => post_install(store, writer, c, &mut op, support).map_err(|err| {
            failed(format!(
                "{err}. Inspect the pending operation and run repair --apply."
            ))
        }),
    }
}

pub fn apply(
    store: &Store,
    writer: &Writer<'_>,
    profile: &Config,
    intent: &Intent,
    enrolled: Option<&Key>,
    authority: &Authority<'_>,
) -> Checked<Report> {
    apply_with_save(store, writer, profile, intent, enrolled, None, authority)
}

pub fn apply_with_save(
    store: &Store,
    writer: &Writer<'_>,
    profile: &Config,
    intent: &Intent,
    enrolled: Option<&Key>,
    save: Option<Vec<u8>>,
    authority: &Authority<'_>,
) -> Checked<Report> {
    if pending(store)? {
        return Err("A package operation requires repair --apply before further work".into());
    }
    if !matches!(
        intent,
        Intent::Install { .. } | Intent::Update | Intent::Maintain
    ) {
        return Err("Unsupported package action".into());
    }
    let records = Records::decode(&store.read()?)?;
    if enrolled.is_some() && enrolled != records.machine.track.as_ref() {
        return Err("Feature track changed. Review the current inventory.".into());
    }
    let c = records.effective(profile);
    intent.validate(&c)?;
    let s = records.observe(&c, &host::capture()?);
    let prepared = crate::plan::prepare(&c, &s, enrolled, intent, false);
    let catalog = prepared.catalog;
    let plan = prepared.plan;
    let mut result = Report {
        plan,
        ..Report::default()
    };
    if !result.plan.blockers.is_empty() {
        for a in &mut result.plan.actions {
            a.outcome = "not run";
        }
        result.plan.projected_default = None;
        result.exit_code = 3;
        return Ok(result);
    }
    let maintain = matches!(intent, Intent::Maintain);
    let saved = save
        .map(|before| {
            crate::requirement::Change::with_offers(
                intent,
                &s,
                &result.plan.actions,
                &result.plan.offers,
                before,
            )
        })
        .transpose()?;
    let successor = result.plan.successor.clone();
    let support = Support::from_catalog(&catalog, now());
    let mut client = None;
    for action in &mut result.plan.actions {
        action.outcome = "not run";
    }
    for action in &mut result.plan.actions {
        let e = match catalog.get(&action.target, now()) {
            Ok(e) => e,
            Err(reason) => {
                result.plan.projected_default = None;
                result.plan.blockers.push(reason);
                result.exit_code = 3;
                action.outcome = "deferred";
                break;
            }
        };
        let winget = match client.as_ref() {
            Some(w) => w,
            None => client.insert(Winget::probe(&c.network)?),
        };
        match apply_one(store, writer, &c, winget, e, &support, authority) {
            Ok(change) => {
                action.outcome = "verified";
                result.products.push(change);
            }
            Err((code, reason)) => {
                result.plan.projected_default = None;
                result.plan.blockers.push(format!("{}: {reason}", e.id));
                action.outcome = if code == 3 { "deferred" } else { "unverified" };
                result.exit_code = code;
                break;
            }
        }
    }
    if result.exit_code == 0 && maintain {
        let run = maintenance::Run {
            store,
            writer,
            c: &c,
            catalog: &catalog,
            support: &support,
            authority,
        };
        if let Err(reason) = run.finish(enrolled, successor.as_ref(), &mut result) {
            if result.exit_code < 4 {
                result.exit_code = if pending(store)? { 4 } else { 3 };
            }
            result.plan.blockers.push(reason);
        }
    }
    if result.exit_code == 0
        && let Some(change) = saved
    {
        match (authority.check)().and_then(|_| change.commit(store, writer, &c)) {
            Ok(row) => result.plan.actions.push(row),
            Err(reason) => {
                result.plan.blockers.push(reason);
                result.exit_code = 4;
            }
        }
    }
    result.finish();
    Ok(result)
}

fn restarted_since(when: u64) -> bool {
    #[cfg(windows)]
    {
        // SAFETY: the uptime query has no pointer arguments.
        let uptime =
            unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() } / 1000;
        now().saturating_sub(uptime) > when
    }
    #[cfg(not(windows))]
    {
        let _ = when;
        false
    }
}

#[cfg(test)]
#[path = "../tests/support/mod.rs"]
mod fixtures;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{lifecycle::Line, winget::Offer};
    use fixtures::{StandIns, six_jdks};
    fn candidate() -> Evidence {
        Evidence::confirm(Key::new(17,"temurin"),
            Line{lts:true,latest:"17.0.21.1+2".into(),license:None,source:"fixture".into(),review_by:None},
            Offer{version:"17.0.21.102".into(),installer_type:"wix".into(),pinned:Some(false),
            url:"https://github.com/adoptium/temurin17-binaries/releases/download/jdk-17.0.21.1+2/OpenJDK17U-jdk_x64_windows_hotspot_17.0.21.1_2.msi".into(),sha256:"0".repeat(64)},
            Some("17.0.20.101"),1).unwrap()
    }
    fn adopted(c: &Config, h: &Host, links: bool, maven: bool) -> Records {
        let r = Records::decode(&Default::default()).unwrap();
        let s = r.observe(c, h);
        let p = r.adoption(
            c,
            &s,
            &Intent::Adopt {
                major: Some(17),
                vendor: None,
                links,
                maven,
            },
        );
        r.selection(c, &s, &p.actions).unwrap()
    }
    #[test]
    fn unowned_references_pins_and_other_profiles_cannot_be_skipped() {
        let root = tempfile::tempdir().unwrap();
        let mut tools = StandIns::default();
        let host = six_jdks(root.path(), &mut tools);
        let mut c = Config::default();
        c.links.root = root.path().join("global");
        for (links, xml) in [(false, false), (true, false), (false, true), (true, true)] {
            let r = adopted(&c, &host, links, xml);
            let s = r.observe(&c, &host);
            let mut e = candidate();
            assert_eq!(precondition(&c, &r, &s, &e, false).is_ok(), links && xml);
            assert!(precondition(&c, &r, &s, &e, true).is_err());
            e.pinned = None;
            assert!(precondition(&c, &r, &s, &e, false).is_err());
        }
    }
    #[test]
    fn retirement_does_not_assume_an_unexpanded_java_home_is_unrelated() {
        let root = tempfile::tempdir().unwrap();
        let mut tools = StandIns::default();
        let host = six_jdks(root.path(), &mut tools);
        let mut c = Config::default();
        c.links.root = root.path().join("global");
        let r = adopted(&c, &host, true, true);
        let mut s = r.observe(&c, &host);
        let k = candidate().key;
        references(&c, &s, &r, target(&s, &k).unwrap().unwrap(), true).unwrap();
        let raw = PathBuf::from(r"%ProgramFiles%\Eclipse Adoptium\latest\jdk-17");
        for machine in [true, false] {
            s.current.machine_java_home = machine.then(|| raw.clone());
            s.current.user_java_home = (!machine).then(|| raw.clone());
            let j = target(&s, &k).unwrap().unwrap();
            assert!(
                references(&c, &s, &r, j, true)
                    .unwrap_err()
                    .contains("JAVA_HOME")
            );
        }
    }

    #[test]
    fn a_later_hold_is_partial_after_retirement_and_cannot_hide_a_restart() {
        let mut report = Report {
            exit_code: 3,
            ..Report::default()
        };
        report.plan.actions.push(crate::plan::Action {
            kind: "retire",
            target: Key::new(26, "temurin"),
            from: Some("26.0.2.101".into()),
            to: None,
            outcome: "deferred",
            reason: String::new(),
            policy: "policy.retirement",
            depends_on: vec![],
            path: None,
        });
        report.finish();
        assert_eq!(report.exit_code, 3);
        report.plan.actions[0].outcome = "retired";
        report.finish();
        assert_eq!(report.exit_code, 4);
        report.exit_code = 5;
        report.finish();
        assert_eq!(report.exit_code, 5);
    }

    #[test]
    fn changing_maven_scope_cannot_hide_a_previous_owned_entry() {
        let root = tempfile::tempdir().unwrap();
        let mut tools = StandIns::default();
        let host = six_jdks(root.path(), &mut tools);
        let mut c = Config::default();
        c.links.root = root.path().join("global");
        let mut r = adopted(&c, &host, true, true);
        let s = r.observe(&c, &host);
        let j = target(&s, &candidate().key).unwrap().unwrap();
        assert!(!r.has_inactive_entry(&c, j));
        let original = r.entries(&c).to_vec();
        c.maven.target = "installation".into();
        assert!(r.has_inactive_entry(&c, j));
        assert!(
            references(&c, &s, &r, j, true)
                .unwrap_err()
                .contains("outside the current scope")
        );
        r.replace_entries(&c, original);
        c.maven.target = "user".into();
        assert!(r.has_inactive_entry(&c, j));
        assert!(references(&c, &s, &r, j, false).is_err());
    }
    #[test]
    fn upgrade_rebinds_only_the_verified_new_product_and_home() {
        let root = tempfile::tempdir().unwrap();
        let mut tools = StandIns::default();
        let mut c = Config::default();
        c.links.root = root.path().join("global");
        let h = six_jdks(root.path(), &mut tools);
        let records = adopted(&c, &h, true, true);
        let before = records.observe(&c, &h);
        let e = candidate();
        let previous = precondition(&c, &records, &before, &e, false)
            .unwrap()
            .unwrap();
        // A nominally successful installer with the original build cannot commit.
        assert!(reconcile(&c, &records, &h, &e, Some(&previous)).is_err());
        let mut next = six_jdks(&root.path().join("after"), &mut tools);
        let reg = next
            .registrations
            .iter_mut()
            .find(|r| r.version.starts_with("17."))
            .unwrap();
        let dir = reg
            .location
            .parent()
            .unwrap()
            .join("jdk-17.0.21.10002-hotspot");
        tools.create(&dir.join("bin"));
        fs::write(dir.join("release"),"IMPLEMENTOR=Eclipse Adoptium\nOS_ARCH=x86_64\nJAVA_VERSION=17.0.21.1\nJAVA_RUNTIME_VERSION=17.0.21.1+2\n").unwrap();
        fs::remove_file(reg.location.join("release")).unwrap();
        reg.location = dir.clone();
        reg.display_name = "Eclipse Temurin JDK with Hotspot 17.0.21.1+2 (x64)".into();
        reg.product_code = "{00000000-0000-0000-0001-000000000017}".into();
        reg.version = "17.0.21.10002".into();
        let expected = reg.product_code.clone();
        let (rebound, change) = reconcile(&c, &records, &next, &e, Some(&previous)).unwrap();
        assert_eq!(change.home, dir);
        assert_eq!(change.product_code, expected);
        assert_eq!(change.previous_code, Some(previous));
        let verified = rebound.observe(&c, &next);
        let j = target(&verified, &e.key).unwrap().unwrap();
        let mut subsequent = e.clone();
        subsequent.installed = Some("17.0.21.10002".into());
        assert_eq!(subsequent.patch_for(j), Ok(false));
        let mut wrong = verified.jdks.into_iter().find(|j| key(j) == e.key).unwrap();
        wrong.registration.as_mut().unwrap().version = "17.0.21.10003".into();
        assert!(!e.verifies(&wrong).unwrap());
        wrong.registration.as_mut().unwrap().version = "17.0.21.10002".into();
        wrong.runtime_version = Some("17.0.21.1+3".into());
        assert!(!e.verifies(&wrong).unwrap());
        assert!(
            rebound
                .observe(&c, &next)
                .jdks
                .iter()
                .any(|j| j.major == 17 && j.managed)
        );
        assert!(reconcile(&c, &records, &next, &e, Some("wrong prior")).is_err());
        assert!(reconcile(&c, &records, &next, &e, None).is_err());
        let clean = Records::decode(&Default::default()).unwrap();
        let (new, _) = reconcile(&c, &clean, &next, &e, None).unwrap();
        assert_eq!(
            new.observe(&c, &next)
                .jdks
                .iter()
                .filter(|j| j.managed)
                .count(),
            1
        );
    }
}
