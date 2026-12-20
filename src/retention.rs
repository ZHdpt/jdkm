//! Retention depends on two independently established facts: successful
//! successor verification and affirmative end-of-support evidence.
//! Eligibility here grants no permission to uninstall a product.
use crate::{
    Snapshot,
    catalog::Key,
    config::{Config, DefaultStrategy, Network},
    inventory::Jdk,
    lifecycle::Feed,
    ownership::key,
    paths::same_path,
    plan::seed_vendor,
    policy::designated_lts,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize, Debug, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Transition {
    pub predecessor: Key,
    /// The successor follows the owned vendor/major across verified patches.
    /// The removal target remains bound to its original MSI identity.
    pub successor: Key,
    pub product_code: String,
    pub verified_at: u64,
    pub eol_at: Option<u64>,
}

impl Transition {
    pub fn notice(&self, c: &Config) -> crate::Diagnostic {
        let overlap = match self.deadline(c) {
            Ok(d) => format!("Retain until at least Unix time {d} UTC"),
            Err(e) => e,
        };
        crate::Diagnostic::warning(
            "retention.pending",
            format!(
                "{} {} retained alongside {}. {overlap}. Cleanup requires a fresh eligibility check.",
                self.predecessor.vendor, self.predecessor.major, self.successor.major
            ),
        )
    }

    /// Pure calculation for previews. Never initialize a timer here.
    pub fn deadline(&self, c: &Config) -> Result<u64, String> {
        let end = self.eol_at.ok_or("End of support has not been confirmed")?;
        let days = u64::from(c.retention.eol_non_lts_days);
        self.verified_at
            .max(end)
            .checked_add(days * 86_400)
            .ok_or_else(|| "Retention deadline exceeds the supported clock range".into())
    }
}

/// A caller must refresh this evidence before removal, even if it previously
/// recorded a date. Preserve the first positive observation for Temurin.
pub fn confirmed_eol_at(k: &Key, network: &Network, now: u64) -> Result<Option<u64>, String> {
    Feed::fetch(&k.vendor, network, now)?.confirmed_eol(k.major)
}

fn product(j: &Jdk) -> Result<&str, String> {
    if !j.managed || j.status != "candidate" || !j.alias_valid {
        return Err(format!(
            "{} {} needs verified ownership and a working alias",
            j.vendor, j.major
        ));
    }
    j.registration
        .as_ref()
        .map(|r| r.product_code.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Missing product identity".into())
}

fn verified_predecessor<'a>(prior: &'a Jdk, next: &Jdk) -> Result<&'a str, String> {
    if prior.major >= next.major || prior.vendor != next.vendor {
        return Err("A successor must be a higher major of the same vendor".into());
    }
    let code = product(prior)?;
    if code.eq_ignore_ascii_case(product(next)?) || same_path(&prior.home, &next.home) {
        return Err("Predecessor and successor must be distinct products".into());
    }
    Ok(code)
}

/// Call only after package and integration verification. An LTS can be a
/// successor but never acquires a retirement window when the track advances.
pub fn record(
    transitions: &mut Vec<Transition>,
    prior: &Jdk,
    next: &Jdk,
    prior_lts: bool,
    now: u64,
) -> Result<(), String> {
    let code = verified_predecessor(prior, next)?;
    let predecessor = key(prior);
    let successor = key(next);
    let mut existing = transitions
        .iter_mut()
        .filter(|t| t.predecessor == predecessor);
    let pending = existing.next();
    if existing.next().is_some() {
        return Err("Duplicate predecessor in retirement history".into());
    }
    if prior_lts || designated_lts(prior) {
        return if pending.is_some() {
            Err("An LTS release has conflicting retirement history".into())
        } else {
            Ok(())
        };
    }
    if let Some(t) = pending {
        if t.product_code != code
            || t.successor.vendor != successor.vendor
            || successor.major < t.successor.major
        {
            return Err("Retirement product changed or successor regressed".into());
        }
        if t.verified_at > now || t.eol_at.is_some_and(|end| end > now) {
            return Err("Clock precedes the recorded transition".into());
        }
        if t.successor != successor {
            t.successor = successor;
            t.verified_at = now;
        }
    } else {
        transitions.push(Transition {
            predecessor,
            successor,
            product_code: code.to_owned(),
            verified_at: now,
            eol_at: None,
        });
        transitions.sort_by_key(|t| t.predecessor.major);
    }
    Ok(())
}

fn installation<'a>(s: &'a Snapshot, k: &Key) -> Result<&'a Jdk, String> {
    let mut matches = s
        .jdks
        .iter()
        .filter(|j| j.major == k.major && j.vendor == k.vendor);
    match (matches.next(), matches.next()) {
        (Some(j), None) => Ok(j),
        _ => Err(format!(
            "Missing or ambiguous {} {} installation",
            k.vendor, k.major
        )),
    }
}

/// Evaluate a freshly observed pair. The caller checks current vendor evidence,
/// WinGet pins, retained ownership, external references and authority separately.
pub fn evaluate(
    t: &Transition,
    all: &[Transition],
    c: &Config,
    s: &Snapshot,
    active: Option<&Key>,
    now: u64,
    successor_eligible: bool,
) -> Result<u64, String> {
    let k = &t.predecessor;
    let mut matching = all.iter().filter(|item| item.predecessor == *k);
    if matching.next() != Some(t) || matching.next().is_some() {
        return Err("Missing, changed or ambiguous retirement history".into());
    }
    if all.iter().any(|other| other.successor == *k) {
        return Err("This release still protects an older predecessor".into());
    }
    let seed = c
        .policy
        .feature_major
        .ok_or("Feature tracking is disabled")?;
    if c.policy.retirement != "explicit" {
        return Err("Retirement is disabled by policy".into());
    }
    if !c.distribution.allowed.contains(&k.vendor)
        || seed_vendor(c, seed).is_some_and(|v| v != k.vendor)
        || [k.major, t.successor.major].iter().any(|n| {
            c.distribution
                .overrides
                .get(&n.to_string())
                .is_some_and(|v| v != &k.vendor)
        })
    {
        return Err("The configured vendor no longer matches this transition".into());
    }
    if !successor_eligible {
        return Err("The successor needs current support and successful verification".into());
    }
    let prior = installation(s, k)?;
    let next = installation(s, &t.successor)?;
    if verified_predecessor(prior, next)? != t.product_code {
        return Err("The original product identity changed".into());
    }
    if designated_lts(prior)
        || c.policy.ensure_lts.contains(&k.major)
        || c.retention.protected_majors.contains(&k.major)
        || c.retention.pinned_majors.contains(&k.major)
    {
        return Err("An LTS, protected or pinned major cannot be retired".into());
    }
    if active == Some(k)
        || (c.default.strategy == DefaultStrategy::Fixed
            && c.default.major == Some(k.major)
            && c.default.vendor.as_ref().is_none_or(|v| v == &k.vendor))
        || s.current
            .effective_home
            .as_ref()
            .is_some_and(|home| same_path(home, &prior.home))
    {
        return Err("The product is still an active or fixed default".into());
    }
    let deadline = t.deadline(c)?;
    if t.verified_at > now || t.eol_at.is_some_and(|end| end > now) {
        return Err("Clock precedes the recorded transition".into());
    }
    if now < deadline {
        return Err(format!("Overlap continues until Unix time {deadline} UTC"));
    }
    Ok(deadline)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::host::{Host, Registration};

    const DAY: u64 = 86_400;
    const GA: u64 = 1_800_000_000;

    fn jdk(n: u32) -> Jdk {
        let home = std::path::PathBuf::from(format!("jdk-{n}"));
        Jdk {
            major: n,
            vendor: "temurin".into(),
            architecture: "x64".into(),
            version: n.to_string(),
            runtime_version: Some(format!("{n}+7")),
            status: "candidate".into(),
            managed: true,
            alias_valid: true,
            alias: std::path::Path::new("latest").join(&home),
            registration: Some(Registration {
                product_code: format!("{{00000000-0000-0000-0000-{n:012}}}"),
                version: format!("{n}.0.0.7"),
                location: home.clone(),
                display_name: format!("Eclipse Temurin JDK with Hotspot {n}+7 (x64)"),
                publisher: "Eclipse Adoptium".into(),
            }),
            home,
        }
    }

    pub(crate) fn sample(majors: &[u32]) -> (Config, Snapshot) {
        let mut c = Config::default();
        c.policy.feature_major = Some(majors[0]);
        let temp = tempfile::tempdir().unwrap();
        let mut s = crate::inspect(
            &c,
            &Host {
                program_files: temp.path().into(),
                ..Host::default()
            },
        );
        s.jdks = majors.iter().copied().map(jdk).collect();
        (c, s)
    }

    fn overlap(s: &Snapshot) -> Vec<Transition> {
        let mut history = Vec::new();
        record(&mut history, &s.jdks[0], &s.jdks[1], false, GA).unwrap();
        history[0].eol_at = Some(GA);
        history
    }

    #[test]
    fn late_installation_gets_the_entire_week_and_restarts_preserve_the_deadline() {
        let (mut c, mut s) = sample(&[26, 27]);
        let mut history = Vec::new();
        let verified = GA + 3 * DAY;
        record(&mut history, &s.jdks[0], &s.jdks[1], false, verified).unwrap();
        assert!(history[0].deadline(&c).is_err());
        history[0].eol_at = Some(GA);
        let mut history: Vec<Transition> =
            serde_json::from_str(&serde_json::to_string(&history).unwrap()).unwrap();
        s.jdks[1].registration.as_mut().unwrap().product_code =
            "{00000000-0000-0000-0000-000000000127}".into();
        record(&mut history, &s.jdks[0], &s.jdks[1], false, verified + DAY).unwrap();
        let due = verified + 168 * 3_600;
        let t = &history[0];
        assert_eq!(t.deadline(&c), Ok(due));
        assert!(evaluate(t, &history, &c, &s, None, due - 1, true).is_err());
        assert_eq!(evaluate(t, &history, &c, &s, None, due, true), Ok(due));
        assert!(evaluate(t, &history, &c, &s, None, due + DAY, false).is_err());
        c.retention.eol_non_lts_days = 11;
        assert_eq!(t.deadline(&c), Ok(verified + 11 * DAY));
    }

    #[test]
    fn late_eol_clock_reversal_and_overflow_fail_closed_even_when_overlap_is_zero() {
        let (mut c, s) = sample(&[26, 27]);
        let mut history = overlap(&s);
        history[0].eol_at = Some(GA + DAY);
        assert_eq!(history[0].deadline(&c), Ok(GA + 8 * DAY));
        c.retention.eol_non_lts_days = 0;
        let t = &history[0];
        assert!(evaluate(t, &history, &c, &s, None, GA, true).is_err());
        assert_eq!(
            evaluate(t, &history, &c, &s, None, GA + DAY, true),
            Ok(GA + DAY)
        );
        assert!(record(&mut history, &s.jdks[0], &s.jdks[1], false, GA - 1).is_err());
        history[0].eol_at = None;
        assert!(evaluate(&history[0], &history, &c, &s, None, GA + DAY, true).is_err());
        history[0].eol_at = Some(u64::MAX);
        c.retention.eol_non_lts_days = 1;
        assert!(history[0].deadline(&c).is_err());
    }

    #[test]
    fn twenty_five_is_kept_when_the_track_moves_to_twenty_six() {
        let (c, s) = sample(&[24, 25, 26]);
        assert!(c.policy.ensure_lts.is_empty());
        let mut history = overlap(&s);
        record(&mut history, &s.jdks[1], &s.jdks[2], true, GA + DAY).unwrap();
        record(&mut history, &s.jdks[1], &s.jdks[2], false, GA + DAY).unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].predecessor.major, 24);
        assert_eq!(history[0].successor.major, 25);
        assert!(evaluate(&history[0], &history, &c, &s, None, GA + 7 * DAY, true).is_ok());
    }

    #[test]
    fn pending_intermediate_is_protected_until_a_new_successor_restarts_the_window() {
        let (c, s) = sample(&[26, 27, 28]);
        let mut history = overlap(&s);
        record(&mut history, &s.jdks[1], &s.jdks[2], false, GA + DAY).unwrap();
        history[1].eol_at = Some(GA + DAY);
        let later = GA + 10 * DAY;
        assert!(
            evaluate(&history[1], &history, &c, &s, None, later, true)
                .unwrap_err()
                .contains("older")
        );
        record(&mut history, &s.jdks[0], &s.jdks[2], false, later).unwrap();
        assert_eq!(history.len(), 2);
        assert_eq!(history[0].deadline(&c), Ok(later + 7 * DAY));
        assert!(evaluate(&history[0], &history, &c, &s, None, later, true).is_err());
        assert!(evaluate(&history[1], &history, &c, &s, None, later, true).is_ok());
        assert!(record(&mut history, &s.jdks[0], &s.jdks[1], false, later).is_err());
    }

    #[test]
    fn due_does_not_override_protections_configuration_or_active_selection() {
        let (c, s) = sample(&[26, 27]);
        let history = overlap(&s);
        let t = &history[0];
        let due = GA + 7 * DAY;
        assert!(evaluate(t, &history, &c, &s, Some(&t.predecessor), due, true).is_err());
        let changes: [fn(&mut Config); 9] = [
            |c| c.policy.retirement = "never".into(),
            |c| c.policy.feature_major = None,
            |c| c.policy.feature_vendor = Some("oracle".into()),
            |c| c.distribution.allowed = vec!["oracle".into()],
            |c| {
                c.distribution
                    .overrides
                    .insert("27".into(), "oracle".into());
            },
            |c| c.policy.ensure_lts.push(26),
            |c| c.retention.pinned_majors.push(26),
            |c| c.retention.protected_majors.push(26),
            |c| {
                c.default.strategy = DefaultStrategy::Fixed;
                c.default.major = Some(26);
            },
        ];
        for change in changes {
            let mut changed = c.clone();
            change(&mut changed);
            assert!(evaluate(t, &history, &changed, &s, None, due, true).is_err());
        }
    }

    #[test]
    fn missing_ownership_failed_alias_or_changed_registration_prevents_retirement() {
        let (c, mut s) = sample(&[26, 27]);
        let history = overlap(&s);
        let held = |s: &Snapshot| {
            evaluate(&history[0], &history, &c, s, None, GA + 7 * DAY, true).is_err()
        };
        s.jdks[1].alias_valid = false;
        assert!(held(&s));
        let mut empty = vec![];
        assert!(record(&mut empty, &s.jdks[0], &s.jdks[1], false, GA).is_err());
        assert!(empty.is_empty());
        s.jdks[1] = jdk(27);
        s.jdks[0].managed = false;
        assert!(held(&s));
        s.jdks[0] = jdk(26);
        s.jdks[0]
            .registration
            .as_mut()
            .unwrap()
            .product_code
            .push('A');
        assert!(held(&s));
        s.jdks[0] = jdk(26);
        s.jdks.push(jdk(26));
        assert!(held(&s));
        s.jdks.truncate(1);
        assert!(held(&s));
    }

    #[test]
    fn detached_history_vendor_changes_and_hidden_lts_designations_are_not_authority() {
        let (c, mut s) = sample(&[26, 27]);
        let history = overlap(&s);
        let t = &history[0];
        let due = GA + 7 * DAY;
        let duplicate = [t.clone(), t.clone()];
        for invalid in [&[][..], &duplicate[..]] {
            assert!(evaluate(t, invalid, &c, &s, None, due, true).is_err());
        }
        let mut transitions = vec![];
        s.jdks[1].vendor = "oracle".into();
        assert!(record(&mut transitions, &s.jdks[0], &s.jdks[1], false, GA).is_err());
        s.jdks[1] = jdk(27);
        s.jdks[0].runtime_version = Some("26+7-LTS".into());
        record(&mut transitions, &s.jdks[0], &s.jdks[1], false, GA).unwrap();
        assert!(transitions.is_empty());
        assert!(evaluate(t, &history, &c, &s, None, due, true).is_err());
    }
}
