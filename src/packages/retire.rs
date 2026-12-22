//! D2 retirement is the only policy that may authorize automatic removal.
use super::{maintenance::Run, removal, *};
use crate::retention::{self, Transition};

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

fn ready(run: &Run<'_>, t: &Transition, r: &Records, s: &Snapshot) -> Checked<()> {
    let m = &r.machine;
    if m.retained_lts.contains(&t.predecessor)
        || m.track.as_ref() == Some(&t.predecessor)
        || m.vendor_defaults.contains(&t.predecessor)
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
    Ok(())
}

pub(super) fn attempt(run: &Run<'_>, t: &Transition, result: &mut Report) -> Checked<()> {
    removal::Request {
        store: run.store,
        writer: run.writer,
        c: run.c,
        key: &t.predecessor,
        adjustment: None,
        authorize: run.authority.check,
        approve: &|description, s| {
            run.authority.retirement.approve(description)?;
            refreshed(t, &Support::fetch(run.c, s, now()))
        },
        eligible: &|r, s| ready(run, t, r, s),
        kind: "retire",
        policy: "policy.retirement",
        reason: "Verified successor and completed retention period. Remove the predecessor via Windows Installer.",
    }
    .execute(result)
}

#[cfg(test)]
#[path = "retire_tests.rs"]
mod tests;
