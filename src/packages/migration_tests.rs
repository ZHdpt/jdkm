use super::*;
use crate::{ownership::key, profile, retention::Transition};

fn fixture(target: bool) -> (Records, Key, Key) {
    let (_, s) = crate::retention::tests::sample(&[21, 25]);
    let mut r = Records::decode(&Default::default()).unwrap();
    for j in &s.jdks {
        r.record_installation(j, None).unwrap();
    }
    r.machine.active = Some(key(&s.jdks[1]));
    let from = key(&s.jdks[0]);
    let to = Key::new(21, "oracle");
    if target {
        let mut installed = r.machine.packages[0].clone();
        installed.key = to.clone();
        installed.code = "{00000000-0000-0000-0000-000000000121}".into();
        installed.home = "other-vendor/jdk-21".into();
        r.machine.packages.push(installed);
    }
    (r, from, to)
}

#[test]
fn neutral_policy_preserves_other_default_and_never_invents_target_ownership() {
    let c = Config::parse("policy.ensure_lts=[21]\ndefault.strategy='fixed'\ndefault.major=21")
        .unwrap();
    for installed in [false, true] {
        let (mut r, from, to) = fixture(installed);
        r.machine.retained_lts.push(from.clone());
        let plan = policy(&c, &r, &from, &to).unwrap();
        assert!(!plan.approval && plan.edits.is_empty());
        assert_eq!(plan.next.machine.active, r.machine.active);
        assert_eq!(plan.next.machine.retained_lts, std::slice::from_ref(&to));
        assert_eq!(
            plan.next.machine.packages.iter().any(|p| p.key == to),
            installed
        );
        assert!(!plan.next.machine.packages.iter().any(|p| p.key == from));
    }
}

#[test]
fn affected_profile_and_saved_rules_require_separate_approval() {
    let raw = "distribution.overrides.'21'='temurin'\npolicy.feature_major=21\npolicy.feature_vendor='temurin'\ndefault.strategy='fixed'\ndefault.major=21\ndefault.vendor='temurin'";
    let c = Config::parse(raw).unwrap();
    let (mut r, from, to) = fixture(true);
    r.machine.selection = Some(c.default.clone());
    r.machine.track = Some(from.clone());
    let plan = policy(&c, &r, &from, &to).unwrap();
    assert!(plan.approval);
    assert_eq!(plan.next.machine.track.as_ref(), Some(&to));
    assert_eq!(
        plan.next.machine.selection.unwrap().vendor.as_deref(),
        Some("oracle")
    );
    for field in [
        "distribution.overrides",
        "policy.feature_vendor",
        "default.vendor",
        "saved fixed",
    ] {
        assert!(plan.details.iter().any(|line| line.contains(field)));
    }
    let updated = Config::parse(&profile::edit(raw, &plan.edits).unwrap()).unwrap();
    assert_eq!(updated.policy.feature_vendor.as_deref(), Some("oracle"));
    assert_eq!(updated.default.vendor.as_deref(), Some("oracle"));
    assert_eq!(updated.distribution.overrides["21"], "oracle");
    assert_eq!(updated.distribution.preference, c.distribution.preference);
    let saved = policy(&Config::default(), &r, &from, &to).unwrap();
    assert!(saved.approval && saved.edits.is_empty());
}

#[test]
fn no_implicit_broadening_of_vendor_policy_or_protection() {
    let (r, from, to) = fixture(false);
    let mut c = Config::default();
    assert!(policy(&c, &r, &from, &from).is_err());
    assert!(policy(&c, &r, &from, &Key::new(25, "oracle")).is_err());
    c.retention.protected_majors.push(21);
    assert!(policy(&c, &r, &from, &to).is_err());
    c.retention.protected_majors.clear();
    c.retention.pinned_majors.push(21);
    assert!(policy(&c, &r, &from, &to).is_err());
    c.retention.pinned_majors.clear();
    c.distribution.allowed = vec![from.vendor.clone()];
    assert!(policy(&c, &r, &from, &to).is_err());
}

#[test]
fn oracle_to_temurin_preserves_existing_target_roles_and_checks_manual_selection() {
    let (mut r, to, from) = fixture(true);
    r.machine.retained_lts = vec![from.clone(), to.clone()];
    r.machine.active = Some(from.clone());
    let mut c = Config::parse("distribution.overrides.'21'='temurin'").unwrap();
    let plan = policy(&c, &r, &from, &to).unwrap();
    assert_eq!(plan.next.machine.retained_lts, std::slice::from_ref(&to));
    assert!(!plan.approval && plan.edits.is_empty());
    c.default.strategy = DefaultStrategy::Manual;
    assert!(policy(&c, &r, &from, &to).is_err());
}

#[test]
fn conflicts_with_advanced_track_or_retirement_block_transfer() {
    let (mut r, from, to) = fixture(true);
    let mut c = Config::parse("policy.feature_major=17\npolicy.feature_vendor='temurin'").unwrap();
    r.machine.track = Some(from.clone());
    assert!(policy(&c, &r, &from, &to).is_err());
    c.policy.feature_vendor = None;
    assert_eq!(
        policy(&c, &r, &from, &to)
            .unwrap()
            .next
            .machine
            .track
            .as_ref(),
        Some(&to)
    );
    c.policy.feature_major = Some(21);
    c.policy.feature_vendor = Some(from.vendor.clone());
    r.machine.track = r.machine.active.clone();
    assert!(policy(&c, &r, &from, &to).is_err());
    r.machine.track = None;
    r.machine.transitions.push(Transition {
        predecessor: from.clone(),
        successor: Key::new(25, "temurin"),
        product_code: r.machine.packages[0].code.clone(),
        verified_at: 1,
        eol_at: None,
    });
    assert!(policy(&c, &r, &from, &to).is_err());
}
