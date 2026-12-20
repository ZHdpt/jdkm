//! Plan from one observation. The caller chooses a tolerant read or a strict
//! locked observation. No saved preview can be submitted to package execution.
use super::*;
use crate::now;

pub struct Prepared {
    pub plan: Plan,
    pub online: bool,
    pub(crate) catalog: Catalog,
}

pub fn prepare(
    c: &Config,
    s: &Snapshot,
    track: Option<&Key>,
    intent: &Intent,
    offline: bool,
) -> Prepared {
    collect(c, s, track, intent, offline, now, |(keys, discover), at| {
        Catalog::query(c, &s.jdks, keys.clone(), discover, at)
    })
}

fn collect(
    c: &Config,
    s: &Snapshot,
    track: Option<&Key>,
    intent: &Intent,
    offline: bool,
    clock: impl Fn() -> u64,
    query: impl FnOnce(&Scope, u64) -> Catalog,
) -> Prepared {
    let scope = intent.queries(c, s, track);
    let online =
        !offline && intent.validate(c).is_ok() && !(scope.0.is_empty() && scope.1.is_empty());
    let catalog = if online {
        query(&scope, clock())
    } else {
        Catalog::default()
    };
    // Check freshness after all provider calls, including slow proxy queries.
    let planner = Planner {
        config: c,
        snapshot: s,
        catalog: &catalog,
        now: clock(),
        enrolled: track,
    };
    let mut plan = planner.evaluate(intent, &scope);
    if !matches!(intent, Intent::Search { .. }) {
        plan.warnings.extend(
            s.diagnostics
                .iter()
                .filter(|d| {
                    ["registry.", "inventory.", "ownership.", "retention."]
                        .iter()
                        .any(|p| d.code.starts_with(p))
                        || matches!(intent, Intent::Repair | Intent::Adopt { maven: true, .. })
                            && d.code.starts_with("maven.")
                })
                .cloned(),
        );
    }
    Prepared {
        plan,
        catalog,
        online,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_and_unenrolled_requests_cannot_discover_unrequested_versions() {
        let (c, s) = crate::retention::tests::sample(&[26]);
        for (intent, offline) in [(Intent::Repair, false), (Intent::Maintain, true)] {
            let p = collect(
                &c,
                &s,
                None,
                &intent,
                offline,
                || 100,
                |_, _| panic!("unexpected query"),
            );
            assert!(!p.online);
        }
        let seed = collect(
            &c,
            &s,
            None,
            &Intent::Maintain,
            false,
            || 100,
            |(keys, discover), at| {
                assert_eq!(at, 100);
                assert!(discover.is_empty());
                assert!(keys.iter().all(|k| k.major == 26));
                Catalog::default()
            },
        );
        assert!(seed.online && seed.plan.successor.is_none());
        let active = Key::new(26, "temurin");
        let p = collect(
            &c,
            &s,
            Some(&active),
            &Intent::Maintain,
            false,
            || 101,
            |(_, discover), _| {
                assert_eq!(*discover, BTreeSet::from(["temurin".into()]));
                Catalog::default()
            },
        );
        assert!(!p.plan.blockers.is_empty());
    }
}
