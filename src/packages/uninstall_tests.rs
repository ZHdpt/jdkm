use super::*;

fn fixture(majors: &[u32]) -> (Config, Records, Snapshot, Key, Options) {
    let (_, s) = crate::retention::tests::sample(majors);
    let mut r = Records::decode(&Default::default()).unwrap();
    for j in &s.jdks {
        r.record_installation(j, None).unwrap();
    }
    let k = key(&s.jdks[0]);
    r.machine.active = Some(k.clone());
    let options = Options {
        requirement: Requirement::Ask,
        clear_default: false,
        stop_track: false,
    };
    (Config::default(), r, s, k, options)
}

#[test]
fn automatic_fallback_keeps_automatic_rule_and_only_last_requires_clear() {
    let (c, r, s, k, mut o) = fixture(&[21, 17]);
    let (next, edits, _) = policy(&c, &r, &s, &k, &o).unwrap();
    assert!(edits.is_empty());
    assert!(next.machine.selection.is_none());
    assert_eq!(next.machine.packages.len(), 1);
    assert_eq!(next.machine.packages[0].key.major, 17);
    o.clear_default = true;
    assert!(policy(&c, &r, &s, &k, &o).is_err());
    let (mut c, r, s, k, mut o) = fixture(&[21]);
    assert!(policy(&c, &r, &s, &k, &o).is_err());
    o.clear_default = true;
    assert!(policy(&c, &r, &s, &k, &o).is_ok());
    c.default.strategy = DefaultStrategy::Manual;
    assert!(policy(&c, &r, &s, &k, &o).is_err());
}

#[test]
fn surviving_vendor_keeps_neutral_fixed_default_and_requirement() {
    let (mut c, mut r, mut s, k, mut o) = fixture(&[21, 17]);
    c.distribution.uniqueness = crate::config::Uniqueness::VendorMajor;
    c.policy.ensure_lts.push(21);
    c.default.strategy = DefaultStrategy::Fixed;
    c.default.major = Some(21);
    s.jdks[1].major = 21;
    s.jdks[1].vendor = "oracle".into();
    r.machine.packages[1].key = key(&s.jdks[1]);
    let (next, edits, _) = policy(&c, &r, &s, &k, &o).unwrap();
    assert!(edits.is_empty());
    assert_eq!(next.effective(&c).default, c.default);
    o.requirement = Requirement::Remove;
    assert!(policy(&c, &r, &s, &k, &o).is_err());
}

#[test]
fn explicit_clear_resolves_saved_and_configured_fixed_defaults() {
    for majors in [&[21, 17][..], &[21][..]] {
        let (mut c, mut r, s, k, mut o) = fixture(majors);
        c.default = DefaultSelection {
            strategy: DefaultStrategy::Fixed,
            major: Some(21),
            vendor: Some("temurin".into()),
        };
        r.machine.selection = Some(c.default.clone());
        assert!(policy(&c, &r, &s, &k, &o).is_err());
        o.clear_default = true;
        let (next, edits, _) = policy(&c, &r, &s, &k, &o).unwrap();
        assert_eq!(edits, [Edit::ClearDefault]);
        let expected = if majors.len() == 1 {
            DefaultStrategy::Manual
        } else {
            DefaultStrategy::Highest
        };
        assert_eq!(next.machine.selection.unwrap().strategy, expected);
    }
}

#[test]
fn requirements_tracking_and_protections_are_independent() {
    let (mut c, mut r, mut s, k, mut o) = fixture(&[21, 17]);
    c.policy.ensure_lts.push(21);
    c.policy.feature_major = Some(21);
    r.machine.track = Some(k.clone());
    r.machine.retained_lts.push(k.clone());
    assert!(policy(&c, &r, &s, &k, &o).is_err());
    o.requirement = Requirement::Keep;
    assert!(policy(&c, &r, &s, &k, &o).is_err());
    o.stop_track = true;
    let (next, edits, notes) = policy(&c, &r, &s, &k, &o).unwrap();
    assert!(notes.iter().any(|n| n.contains("reinstall")));
    assert_eq!(edits, [Edit::StopTrack]);
    assert!(next.machine.track.is_none() && next.machine.retained_lts.is_empty());
    o.requirement = Requirement::Remove;
    assert_eq!(
        policy(&c, &r, &s, &k, &o).unwrap().1,
        [Edit::Withdraw(21), Edit::StopTrack]
    );
    c.retention.pinned_majors.push(21);
    assert!(policy(&c, &r, &s, &k, &o).is_err());
    c.retention.pinned_majors.clear();
    c.retention.protected_majors.push(21);
    assert!(policy(&c, &r, &s, &k, &o).is_err());
    c.retention.protected_majors.clear();
    s.jdks[1].managed = false;
    assert!(policy(&c, &r, &s, &k, &o).is_err());
}

#[test]
fn only_predecessor_may_shorten_a_verified_overlap() {
    let (c, mut r, s, k, o) = fixture(&[26, 27]);
    crate::retention::record(
        &mut r.machine.transitions,
        &s.jdks[0],
        &s.jdks[1],
        false,
        1_800_000_000,
    )
    .unwrap();
    assert!(policy(&c, &r, &s, &key(&s.jdks[1]), &o).is_err());
    let (next, _, details) = policy(&c, &r, &s, &k, &o).unwrap();
    assert!(next.machine.transitions.is_empty());
    assert!(details.iter().any(|line| line.contains("overlap")));
}
