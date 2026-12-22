//! Explicit removal policy. Stage no changes here. Departure independently
//! resolves the actual fallback against fresh support and verified aliases.
use super::{Checked, Config, Key, Records, Snapshot, key};
use crate::{
    config::{DefaultSelection, DefaultStrategy},
    profile::Edit,
    release::{self, Requirement},
};

#[cfg(test)]
#[path = "uninstall_tests.rs"]
mod tests;

#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub requirement: Requirement,
    pub clear_default: bool,
    pub stop_track: bool,
}

pub(super) fn policy(
    c: &Config,
    r: &Records,
    s: &Snapshot,
    k: &Key,
    o: &Options,
) -> Checked<(Records, Vec<Edit>, Vec<String>)> {
    if c.retention.pinned_majors.contains(&k.major)
        || c.retention.protected_majors.contains(&k.major)
    {
        return Err("Cannot uninstall a pinned or protected major".into());
    }
    for p in &r.machine.packages {
        if s.jdks
            .iter()
            .filter(|j| j.managed && key(j) == p.key)
            .count()
            != 1
        {
            return Err(format!(
                "Verify the managed {} {} before uninstalling",
                p.key.vendor, p.key.major
            ));
        }
    }
    let active = r.machine.active.as_ref() == Some(k);
    let selected = r.machine.selection.as_ref().unwrap_or(&c.default);
    if active && selected.strategy == DefaultStrategy::Manual {
        return Err("Resolve the manual global default before uninstalling this JDK".into());
    }

    let mut next = r.clone();
    let survivors = r.machine.packages.iter().any(|p| p.key != *k);
    // An automatic selection can move without permission to clear settings.
    // Keep both fixed rules intact until the shared approval check completes.
    if active && survivors {
        next.machine.active = None;
    }
    let edits = release::edits(c, &next, k, o.requirement, o.stop_track, o.clear_default)?;
    next.release(k)?;
    let mut details = vec![];
    if edits.contains(&Edit::Withdraw(k.major)) {
        details.push(format!(
            "Remove {} from policy.ensure_lts. Preserve vendor preferences.",
            k.major
        ));
    }
    if o.requirement == Requirement::Keep {
        details.push(format!(
            "Keep {} in policy.ensure_lts. Maintenance may reinstall this major.",
            k.major
        ));
    }
    if o.stop_track {
        details.push(
            if edits.contains(&Edit::StopTrack) {
                "Stop feature tracking and remove policy.feature_major and policy.feature_vendor."
            } else {
                "End the saved feature track."
            }
            .into(),
        );
    }
    if edits.contains(&Edit::ClearDefault) {
        details.push("Change the fixed machine profile default to manual.".into());
    }
    let fixed = selected.strategy == DefaultStrategy::Fixed
        && selected.major == Some(k.major)
        && selected.vendor.as_ref().map_or_else(
            || !next.machine.packages.iter().any(|p| p.key.major == k.major),
            |v| v == &k.vendor,
        );
    if fixed && survivors {
        next.machine.selection = Some(DefaultSelection::default());
        details.push("Save highest as the active default rule, overriding the profile.".into());
    } else if fixed && r.machine.selection.is_some() {
        next.machine.selection = Some(DefaultSelection {
            strategy: DefaultStrategy::Manual,
            ..DefaultSelection::default()
        });
        details.push("Change the saved fixed default to manual.".into());
    }
    if active && !survivors {
        details.push("Clear the last owned global default and managed environment entries.".into());
    }
    if r.machine.transitions.iter().any(|t| t.predecessor == *k) {
        details.push(
            "End the predecessor overlap now, including any remaining retention time.".into(),
        );
    }
    if r.machine.retained_lts.contains(k) {
        details.push("End retention for this LTS installation.".into());
    }
    Ok((next, edits, details))
}
