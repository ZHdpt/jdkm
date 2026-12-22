//! Explicit release transfers responsibility for a JDK back to the operator.
//! Never run a package process or modify the referenced JDK, links or XML.
use crate::{
    Diagnostic,
    catalog::Key,
    config::{Config, DefaultSelection, DefaultStrategy},
    host::{self, Host},
    ownership::{self, Records},
    packages::{self, Report},
    plan::Action,
    profile::{self, Edit},
    repair,
    store::{self, Store, Writer},
};
use serde::{Deserialize, Serialize};
use std::{fs, path::PathBuf};

#[cfg(test)]
mod tests;

type Checked<T> = Result<T, String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Requirement {
    Ask,
    Keep,
    Remove,
}

fn affected(r: &Records, k: &Key, vendor: Option<&str>) -> bool {
    vendor.map_or_else(
        || {
            !r.machine
                .packages
                .iter()
                .any(|p| p.key != *k && p.key.major == k.major)
        },
        |v| v == k.vendor,
    )
}

/// A vendor-neutral requirement stays satisfied if another verified managed
/// installation of the same major survives. An override alone requests nothing.
pub fn needs_requirement(c: &Config, r: &Records, k: &Key) -> bool {
    c.policy.ensure_lts.contains(&k.major)
        && affected(
            r,
            k,
            c.distribution
                .overrides
                .get(&k.major.to_string())
                .map(String::as_str),
        )
}

fn fixed(rule: &DefaultSelection, r: &Records, k: &Key) -> bool {
    rule.strategy == DefaultStrategy::Fixed
        && rule.major == Some(k.major)
        && affected(r, k, rule.vendor.as_deref())
}

fn on_track(c: &Config, r: &Records, k: &Key) -> bool {
    match &r.machine.track {
        Some(active) => active == k,
        None => {
            c.policy.feature_major == Some(k.major)
                && affected(r, k, crate::plan::seed_vendor(c, k.major))
        }
    }
}

/// Shared by release and explicit uninstall. Pass the unmodified machine
/// profile so both the user's saved rule and the underlying policy are reviewed.
pub fn edits(
    c: &Config,
    r: &Records,
    k: &Key,
    requirement: Requirement,
    stop_track: bool,
    clear_default: bool,
) -> Checked<Vec<Edit>> {
    let mut changes = vec![];
    match (needs_requirement(c, r, k), requirement) {
        (true, Requirement::Ask) => {
            return Err("This major is required by policy.ensure_lts. Choose \
                        --remove-requirement or --keep-requirement."
                .into());
        }
        (true, Requirement::Remove) => changes.push(Edit::Withdraw(k.major)),
        (false, Requirement::Remove | Requirement::Keep) => {
            return Err("No affected LTS requirement. Omit --remove-requirement \
                        and --keep-requirement."
                .into());
        }
        (true, Requirement::Keep) | (false, Requirement::Ask) => {}
    }
    let track = on_track(c, r, k);
    if track != stop_track {
        return Err(if track {
            "The selected product is the feature target. Use --stop-track or review replacement."
        } else {
            "The selected product is outside the current track. Omit --stop-track."
        }
        .into());
    }
    if track && c.policy.feature_major.is_some() {
        changes.push(Edit::StopTrack);
    }
    let configured = fixed(&c.default, r, k);
    let selected = r
        .machine
        .selection
        .as_ref()
        .is_some_and(|rule| fixed(rule, r, k));
    let must_clear = configured || selected || r.machine.active.as_ref() == Some(k);
    if must_clear != clear_default {
        let message = if must_clear {
            "Choose another default first or approve --clear-default."
        } else {
            "The default does not depend on this product. Omit --clear-default."
        };
        return Err(message.into());
    }
    if configured {
        changes.push(Edit::ClearDefault);
    }
    Ok(changes)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Journal {
    sid: String,
    base: Option<String>,
    next: String,
    before: String,
    after: String,
    withdraw: Option<u32>,
    stop_track: bool,
    clear_default: bool,
}

fn journal(store: &Store) -> PathBuf {
    store.machine.join("private/release.json")
}

pub fn pending(store: &Store) -> Checked<bool> {
    journal(store).try_exists().map_err(|e| e.to_string())
}

fn read_profile(store: &Store) -> Checked<Vec<u8>> {
    Ok(profile::read(&store.machine.join("config.toml"))?.unwrap_or_default())
}

fn digest(r: &Records) -> Checked<String> {
    store::fingerprint(&serde_json::to_vec(r).map_err(|_| "Cannot encode ownership")?)
}

fn utf8(input: &[u8]) -> Checked<&str> {
    std::str::from_utf8(input).map_err(|_| "Expected a UTF-8 profile".into())
}

/// The durable ownership commit is the decision point. If it did not happen,
/// leave the profile untouched. Otherwise finish exactly the approved edit.
/// Persist only hashes and narrowly scoped edit decisions in the private file.
pub fn recover(store: &Store, writer: &Writer<'_>) -> Checked<()> {
    if !writer.protects(store) {
        return Err("Wrong writer for release recovery".into());
    }
    let path = journal(store);
    let Some(j): Option<Journal> = store::load(&path)? else {
        return Ok(());
    };
    if j.sid != store.sid {
        return Err("Release recovery requires its original account".into());
    }
    writer.recover()?;
    let view = store.read()?;
    if view.revision != j.base {
        if digest(&Records::decode(&view)?)? != j.next {
            return Err("Ownership changed during release recovery".into());
        }
        let raw = read_profile(store)?;
        let hash = store::fingerprint(&raw)?;
        if hash != j.after {
            if hash != j.before {
                return Err("The profile changed during release. Restore the reviewed profile before recovery.".into());
            }
            let mut ops = vec![];
            if let Some(n) = j.withdraw {
                ops.push(Edit::Withdraw(n));
            }
            if j.stop_track {
                ops.push(Edit::StopTrack);
            }
            if j.clear_default {
                ops.push(Edit::ClearDefault);
            }
            let desired = profile::edit(utf8(&raw)?, &ops)?;
            if store::fingerprint(desired.as_bytes())? != j.after {
                return Err("Release recovery cannot reproduce the approved edit".into());
            }
            profile::publish(store, writer, &raw, &desired)?;
        }
    }
    fs::remove_file(path).map_err(|e| e.to_string())
}

fn verify(r: &Records, c: &Config, k: &Key, h: &Host) -> Checked<bool> {
    let snapshot = r.observe(c, h);
    let managed = |key: &Key| {
        snapshot
            .jdks
            .iter()
            .any(|j| j.managed && ownership::key(j) == *key)
    };
    if snapshot
        .diagnostics
        .iter()
        .any(|d| d.code.starts_with("registry.") || d.code == "inventory.discovery")
    {
        return Err("Release requires a complete local inventory".into());
    }
    if r.machine
        .packages
        .iter()
        .any(|p| p.key.major == k.major && p.key != *k && !managed(&p.key))
    {
        return Err("Cannot verify the other managed vendor for this major".into());
    }
    if managed(k) {
        return Ok(true);
    }
    if r.missing(c, h, &snapshot).iter().any(|p| p.key == *k) {
        return Ok(false);
    }
    Err("Release requires a verified managed product or confirmed absence. Review doctor --offline.".into())
}

fn commit(
    store: &Store,
    writer: &Writer<'_>,
    base: &store::View,
    next: &Records,
    before: &[u8],
    after: &str,
    changes: &[Edit],
) -> Checked<()> {
    if !writer.protects(store)
        || store.read()? != *base
        || read_profile(store)? != before
        || store.has_other_users()?
    {
        return Err("State or profile changed before release. Review again.".into());
    }
    if before == after.as_bytes() {
        return next.publish(writer, base);
    }
    let j = Journal {
        sid: store.sid.clone(),
        base: base.revision.clone(),
        next: digest(next)?,
        before: store::fingerprint(before)?,
        after: store::fingerprint(after.as_bytes())?,
        withdraw: changes.iter().find_map(|e| {
            if let Edit::Withdraw(n) = e {
                Some(*n)
            } else {
                None
            }
        }),
        stop_track: changes.contains(&Edit::StopTrack),
        clear_default: changes.contains(&Edit::ClearDefault),
    };
    store::save(&journal(store), &j)?;
    next.publish(writer, base)?;
    recover(store, writer)
}

/// Release affects only the protected ownership records and approved profile
/// fields. Links and toolchains (including any custom XML) remain on disk.
#[allow(clippy::too_many_arguments)]
pub fn release(
    store: &Store,
    writer: Option<&Writer<'_>>,
    c: &Config,
    k: &Key,
    requirement: Requirement,
    stop_track: bool,
    clear_default: bool,
    before: &[u8],
) -> Checked<Report> {
    if packages::pending(store)? || repair::pending(store)? {
        return Err("Resolve pending operations before release".into());
    }
    if Config::parse(utf8(before)?)? != *c || read_profile(store)? != before {
        return Err("Release requires the unchanged machine profile".into());
    }
    let base = store.read()?;
    if base.machine.is_none() || base.user.is_none() || store.has_other_users()? {
        return Err(
            "Release requires one initialized account. Review shared ownership first.".into(),
        );
    }
    let records = Records::decode(&base)?;
    let p = records
        .machine
        .packages
        .iter()
        .find(|p| p.key == *k)
        .ok_or("No managed JDK for this request")?;
    let live = verify(&records, c, k, &host::capture()?)?;
    let changes = edits(c, &records, k, requirement, stop_track, clear_default)?;
    let after = profile::edit(utf8(before)?, &changes)?;
    let mut next = records.clone();
    next.release(k)?;
    let saved = records.machine.selection.as_ref();
    let manual = clear_default
        && (saved.is_some_and(|rule| fixed(rule, &records, k))
            || records.machine.active.as_ref() == Some(k)
                && saved.unwrap_or(&c.default).strategy != DefaultStrategy::Fixed);
    if manual {
        next.machine.selection = Some(DefaultSelection {
            strategy: DefaultStrategy::Manual,
            major: None,
            vendor: None,
        });
    }
    let mut report = Report::default();
    let mut detail = format!(
        "Release {} {} (MSI {} {}) at {}. Preserve installations, links, environment and Maven XML.",
        k.vendor,
        k.major,
        p.version,
        p.code,
        p.home.display()
    );
    if stop_track {
        detail.push_str(" Stop feature tracking.");
    }
    if manual {
        detail.push_str(" Save manual default selection.");
    }
    if requirement == Requirement::Keep {
        report.plan.warnings.push(Diagnostic::warning(
            "release.required",
            "The LTS requirement remains. Maintenance can request reinstallation if absent. \
             A present unmanaged match needs adoption.",
        ));
    }
    if !live {
        report.plan.warnings.push(Diagnostic::warning(
            "release.absent",
            "Confirmed missing product. Review any dangling links and Maven references separately.",
        ));
    }
    let action = |kind, policy, reason| Action {
        kind,
        policy,
        reason,
        target: k.clone(),
        from: Some(p.version.clone()),
        to: None,
        path: None,
        depends_on: vec![],
        outcome: "preview",
    };
    report
        .plan
        .actions
        .push(action("release", "ownership", detail));
    for edit in &changes {
        let change = match edit {
            Edit::Withdraw(n) => {
                format!("Remove {n} from policy.ensure_lts. Keep the vendor preference.")
            }
            Edit::ClearDefault => "Change the profile fixed default to manual.".into(),
            Edit::StopTrack => "Remove policy.feature_major and policy.feature_vendor.".into(),
            _ => return Err("Unsupported profile change during release".into()),
        };
        report.plan.actions.push(action("save", "profile", change));
    }
    if !changes.is_empty() {
        report.plan.warnings.push(Diagnostic::warning(
            "profile.changed",
            "Profile changes require re-enrollment of any schedule.",
        ));
    }
    if let Some(writer) = writer {
        if verify(&records, c, k, &host::capture()?)? != live {
            return Err("Target changed before release. Review again.".into());
        }
        let outcome = match commit(store, writer, &base, &next, before, &after, &changes) {
            Ok(()) => "verified",
            Err(reason) => {
                report.exit_code = 4;
                report.plan.blockers.push(format!(
                    "{reason}. Check ownership and profile before retrying. \
                     Review repair --apply for pending release."
                ));
                "unverified"
            }
        };
        for item in &mut report.plan.actions {
            item.outcome = outcome;
        }
    }
    Ok(report)
}
