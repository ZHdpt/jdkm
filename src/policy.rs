//! Deterministic default selection over a caller-supplied set of candidates.
//! Production maintenance must filter on ownership and vendor support first.
use crate::config::{Config, DefaultStrategy};
use crate::inventory::Jdk;

pub fn select_default<'a>(
    config: &Config,
    candidates: impl IntoIterator<Item = &'a Jdk>,
    is_lts: impl Fn(&Jdk) -> bool,
) -> Option<&'a Jdk> {
    let default = &config.default;
    let dist = &config.distribution;
    let mut ranked = candidates
        .into_iter()
        .filter(|j| {
            dist.allowed.contains(&j.vendor)
                && match default.strategy {
                    DefaultStrategy::Manual => false,
                    DefaultStrategy::Highest => true,
                    DefaultStrategy::HighestLts => is_lts(j),
                    DefaultStrategy::Fixed => {
                        Some(j.major) == default.major
                            && default.vendor.as_ref().is_none_or(|v| v == &j.vendor)
                    }
                }
        })
        .collect::<Vec<_>>();

    let major = ranked.iter().map(|j| j.major).max()?;
    ranked.retain(|j| j.major == major);
    // A preference resolves a tie only. It cannot make an absent vendor appear.
    if ranked.len() > 1 {
        let vendor = dist.overrides.get(&major.to_string()).or_else(|| {
            dist.preference
                .iter()
                .find(|v| ranked.iter().any(|j| &j.vendor == *v))
        })?;
        ranked.retain(|j| &j.vendor == vendor);
    }
    match ranked.as_slice() {
        [only] => Some(only),
        _ => None,
    }
}

/// A diagnostic projection for an uninitialized machine. A designation is
/// independent of whether a particular vendor still services a build.
pub(crate) fn local_candidate<'a>(config: &Config, jdks: &'a [Jdk]) -> Option<&'a Jdk> {
    // Rank the whole inventory first. Discarding a broken registration before
    // ranking could silently select a lower major or another vendor.
    select_default(config, jdks, |jdk| {
        matches!(jdk.major, 8 | 11 | 17 | 21 | 25)
            || jdk
                .runtime_version
                .as_deref()
                .is_some_and(|r| r.split('-').any(|t| t == "LTS"))
    })
    .filter(|jdk| jdk.status == "candidate")
}
