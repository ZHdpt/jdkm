//! Deterministic default selection over a caller-supplied set of candidates.
//! Production maintenance must filter on ownership and vendor support first.
use crate::catalog::Key;
use crate::config::{Config, DefaultStrategy};
use crate::inventory::Jdk;

pub fn select_default<'a>(
    config: &Config,
    candidates: impl IntoIterator<Item = &'a Jdk>,
    is_lts: impl Fn(&Jdk) -> bool,
) -> Option<&'a Jdk> {
    let candidates: Vec<_> = candidates.into_iter().collect();
    let keys: Vec<_> = candidates
        .iter()
        .map(|j| (Key::new(j.major, &j.vendor), is_lts(j)))
        .collect();
    let selected = rank(config, &keys)?;
    Some(candidates[selected])
}

/// Projected installations can participate without inventing a JDK home.
pub(crate) fn rank(config: &Config, keys: &[(Key, bool)]) -> Option<usize> {
    let default = &config.default;
    let dist = &config.distribution;
    let mut ranked = keys
        .iter()
        .enumerate()
        .filter(|(_, (j, lts))| {
            dist.allowed.contains(&j.vendor)
                && match default.strategy {
                    DefaultStrategy::Manual => false,
                    DefaultStrategy::Highest => true,
                    DefaultStrategy::HighestLts => *lts,
                    DefaultStrategy::Fixed => {
                        Some(j.major) == default.major
                            && default.vendor.as_ref().is_none_or(|v| v == &j.vendor)
                    }
                }
        })
        .collect::<Vec<_>>();

    let major = ranked.iter().map(|(_, (j, _))| j.major).max()?;
    ranked.retain(|(_, (j, _))| j.major == major);
    // A preference resolves a tie only. It cannot make an absent vendor appear.
    if ranked.len() > 1 {
        let vendor = dist.overrides.get(&major.to_string()).or_else(|| {
            dist.preference
                .iter()
                .find(|v| ranked.iter().any(|(_, (j, _))| &j.vendor == *v))
        })?;
        ranked.retain(|(_, (j, _))| &j.vendor == vendor);
    }
    match ranked.as_slice() {
        [(index, _)] => Some(*index),
        _ => None,
    }
}

/// A designation is independent of whether a particular vendor still services a build.
pub(crate) fn known_lts(major: u32) -> bool {
    matches!(major, 8 | 11 | 17 | 21 | 25)
}

pub fn designated_lts(jdk: &Jdk) -> bool {
    known_lts(jdk.major)
        || jdk
            .runtime_version
            .as_deref()
            .is_some_and(|r| r.split('-').any(|t| t == "LTS"))
}

/// A diagnostic projection for an uninitialized machine.
pub(crate) fn local_candidate<'a>(config: &Config, jdks: &'a [Jdk]) -> Option<&'a Jdk> {
    // Rank the whole inventory first. Discarding a broken registration before
    // ranking could silently select a lower major or another vendor.
    select_default(config, jdks, designated_lts).filter(|jdk| jdk.status == "candidate")
}
