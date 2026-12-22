//! Project a same-major migration without granting ownership of an installer.
//! The caller plans again after independently verifying the destination.
use super::{Checked, Config, Key, Records};
use crate::{
    config::{DefaultSelection, DefaultStrategy},
    plan::seed_vendor,
    profile::Edit,
};

#[cfg(test)]
#[path = "migration_tests.rs"]
mod tests;

pub(super) struct Migration {
    pub next: Records,
    pub edits: Vec<Edit>,
    pub approval: bool,
    pub details: Vec<String>,
}

fn fixed(rule: &DefaultSelection, from: &Key) -> bool {
    rule.strategy == DefaultStrategy::Fixed
        && rule.major == Some(from.major)
        && rule.vendor.as_ref() == Some(&from.vendor)
}

pub(super) fn policy(c: &Config, records: &Records, from: &Key, to: &Key) -> Checked<Migration> {
    from.id()?;
    to.id()?;
    if from.major != to.major
        || from.vendor == to.vendor
        || ![from, to]
            .iter()
            .all(|k| c.distribution.allowed.contains(&k.vendor))
    {
        return Err("Replacement requires two different allowed vendors of the same major".into());
    }
    let n = from.major;
    if c.retention.protected_majors.contains(&n) || c.retention.pinned_majors.contains(&n) {
        return Err("Cannot replace a protected or pinned major".into());
    }
    let old = &records.machine;
    if old.active.as_ref() == Some(from)
        && old.selection.as_ref().unwrap_or(&c.default).strategy == DefaultStrategy::Manual
    {
        return Err("Resolve the manual global default before replacing this JDK".into());
    }
    let seed_changes =
        c.policy.feature_major == Some(n) && seed_vendor(c, n) == Some(from.vendor.as_str());
    let involved = |k: &Key| k == from || k == to;
    if old.transitions.iter().any(|t| {
        involved(&t.predecessor)
            || involved(&t.successor)
            || (seed_changes && t.predecessor.vendor == from.vendor)
    }) {
        return Err("Resolve the dependent retention overlap before vendor replacement".into());
    }

    let mut next = records.clone();
    next.release(from)?;
    let mut details = vec![];
    if old.track.as_ref() == Some(from) {
        // An advanced track still has to match its earlier seed. A migration
        // of this major cannot authorize edits to a different major.
        if let Some(seed) = c.policy.feature_major
            && seed != n
            && seed_vendor(c, seed).is_some_and(|v| v != to.vendor)
        {
            return Err(format!(
                "Review the vendor for feature seed {seed} before moving its active track"
            ));
        }
        next.machine.track = Some(to.clone());
        details.push(format!("Move feature tracking to {} {n}.", to.vendor));
    } else if seed_changes && old.track.as_ref().is_some_and(|k| k.vendor != to.vendor) {
        return Err(
            "Changing the seed vendor would conflict with the enrolled feature track".into(),
        );
    }
    if old.retained_lts.contains(from) {
        if !next.machine.retained_lts.contains(to) {
            next.machine.retained_lts.push(to.clone());
            next.machine.retained_lts.sort();
        }
        details.push(format!("Keep {} {n} as a retained LTS.", to.vendor));
    }

    let mut fields = vec![];
    if c.distribution.overrides.get(&n.to_string()) == Some(&from.vendor) {
        fields.push(format!("distribution.overrides.'{n}'"));
    }
    if fixed(&c.default, from) {
        fields.push("default.vendor".into());
    }
    if c.policy.feature_major == Some(n) && c.policy.feature_vendor.as_ref() == Some(&from.vendor) {
        fields.push("policy.feature_vendor".into());
    }
    let mut edits = vec![];
    if !fields.is_empty() {
        edits.push(Edit::Migrate {
            from: from.clone(),
            to: to.clone(),
        });
    }
    if let Some(rule) = &mut next.machine.selection
        && fixed(rule, from)
    {
        rule.vendor = Some(to.vendor.clone());
        fields.push("saved fixed default vendor".into());
    }
    let approval = !fields.is_empty();
    for name in fields {
        details.push(format!(
            "Change {name} from {} to {}.",
            from.vendor, to.vendor
        ));
    }
    Ok(Migration {
        next,
        edits,
        approval,
        details,
    })
}
