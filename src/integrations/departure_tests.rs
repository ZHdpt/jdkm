use super::super::tests::{Fake, fixture, sample};
use super::*;

fn setup(root: &Path) -> (Config, Snapshot, Records, Fake, Support) {
    let (c, mut s) = fixture(root);
    let mut r = Fake::default();
    r.0.insert(
        "Path".into(),
        Value {
            text: r#""a;b";%SystemRoot%;;"#.into(),
            expand: true,
        },
    );
    let initial = sample(&c, &s, &[], 1, &r).unwrap();
    execute(&initial, &mut r).unwrap();
    let mut old = Records::decode(&Default::default()).unwrap();
    old.machine.links = initial.links;
    old.machine.active = Some(key(&s.jdks[1]));
    old.machine.vendor_defaults.push(key(&s.jdks[1]));
    let mut support = Support::default();
    for j in &mut s.jdks {
        j.alias_valid = true;
        support.lines.insert(key(j), true);
    }
    (c, s, old, r, support)
}

#[test]
fn switch_both_defaults_then_undo_without_touching_major_aliases() {
    let tmp = tempfile::tempdir().unwrap();
    let (c, s, old, mut r, support) = setup(tmp.path());
    let j = &s.jdks[1];
    let mut next = old.clone();
    next.machine.links.retain(|l| l.target != j.home);
    let mut plan = Departure::prepare(&c, &s, (&old, &mut next), j, &support, false, &r).unwrap();
    let survivor = &s.jdks[0];
    assert_eq!(next.machine.active, Some(key(survivor)));
    assert_eq!(next.machine.vendor_defaults, vec![key(survivor)]);
    let global = c.links.root.join("current");
    let vendor = j.alias.parent().unwrap().join("jdk-current");
    assert!(same_home(&global, &j.home));
    plan.apply_to(&mut r).unwrap();
    assert!(same_home(&global, &survivor.home) && same_home(&vendor, &survivor.home));
    assert!(same_home(&j.alias, &j.home));
    let journal: Departure = serde_json::from_slice(&serde_json::to_vec(&plan).unwrap()).unwrap();
    journal.undo(&mut r).unwrap();
    assert!(same_home(&global, &j.home) && same_home(&vendor, &j.home));
}

#[test]
fn last_default_clear_preserves_raw_path_and_replays_staged_aliases() {
    let tmp = tempfile::tempdir().unwrap();
    let (c, mut s, old, mut r, support) = setup(tmp.path());
    s.jdks.remove(0);
    let j = &s.jdks[0];
    let global = c.links.root.join("current");
    let vendor = j.alias.parent().unwrap().join("jdk-current");
    let original = r.0.clone();
    let prepare =
        |clear| Departure::prepare(&c, &s, (&old, &mut old.clone()), j, &support, clear, &r);
    assert!(prepare(false).is_err());
    let mut plan = prepare(true).unwrap();
    let bin = global.join("bin");
    assert!(plan.before_path(&[bin.clone(), bin]).is_err());
    plan.apply_to(&mut r).unwrap();
    assert_eq!(r.0["Path"].text, r#""a;b";%SystemRoot%;;"#);
    assert!(r.0["Path"].expand && !r.0.contains_key("JAVA_HOME"));
    assert!(!global.exists() && !vendor.exists());
    assert!(same_home(&j.alias, &j.home));
    plan.undo(&mut r).unwrap();
    assert_eq!(r.0, original);
    assert!(same_home(&global, &j.home) && same_home(&vendor, &j.home));
    plan.apply_to(&mut r).unwrap();
    for alias in &plan.obsolete {
        alias.finish().unwrap();
        alias.finish().unwrap();
    }
    assert!(j.home.is_dir() && !global.exists() && !vendor.exists());
}

#[test]
fn unsupported_candidate_unowned_or_manual_references_block_removal() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut c, s, mut old, r, support) = setup(tmp.path());
    let j = &s.jdks[1];
    let prepare = |c: &Config, old: &Records, support: &Support| {
        Departure::prepare(c, &s, (old, &mut old.clone()), j, support, true, &r)
    };
    assert!(prepare(&c, &old, &Support::default()).is_err());
    c.default.strategy = DefaultStrategy::Manual;
    assert!(prepare(&c, &old, &support).is_err());
    c.default.strategy = DefaultStrategy::Highest;
    old.machine
        .links
        .retain(|l| l.path != c.links.root.join("current"));
    assert!(prepare(&c, &old, &support).is_err());
}

#[test]
fn manual_transition_requires_approval_for_the_last_matching_fixed_default() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut c, mut s, mut old, r, support) = setup(tmp.path());
    c.default.strategy = DefaultStrategy::Manual;
    s.current.strategy = DefaultStrategy::Fixed;
    s.current.fixed_major = Some(s.jdks[1].major);
    let prepare = |s: &Snapshot, old: &Records, clear| {
        let j = s.jdks.last().unwrap();
        Departure::prepare(&c, s, (old, &mut old.clone()), j, &support, clear, &r)
    };
    assert!(prepare(&s, &old, true).is_err());
    s.jdks.remove(0);
    assert!(prepare(&s, &old, false).is_err());
    s.current.fixed_vendor = Some("oracle".into());
    assert!(prepare(&s, &old, true).is_err());
    s.current.fixed_vendor = Some(s.jdks[0].vendor.clone());
    assert!(prepare(&s, &old, true).is_ok());
    s.current.strategy = DefaultStrategy::Manual;
    assert!(prepare(&s, &old, true).is_err());
    s.current.strategy = DefaultStrategy::Fixed;
    old.machine.active = None;
    assert!(prepare(&s, &old, true).is_err());
}

#[test]
fn verify_protects_recreated_values_and_disappearing_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let (c, mut s, old, mut r, support) = setup(tmp.path());
    s.jdks.remove(0);
    let j = &s.jdks[0];
    let global = c.links.root.join("current");
    let mut plan =
        Departure::prepare(&c, &s, (&old, &mut old.clone()), j, &support, true, &r).unwrap();
    plan.apply_to(&mut r).unwrap();
    assert!(plan.after_environment(&[], None).is_ok());
    for p in [&global, &j.alias, &j.home] {
        assert!(plan.after_environment(&[], Some(p)).is_err());
        assert!(plan.after_environment(&[p.join("bin")], None).is_err());
    }
    assert!(
        plan.after_environment(&[PathBuf::from("%JAVA_HOME%/bin")], None)
            .is_err()
    );
    let path = r.0.remove("Path").unwrap();
    assert!(plan.check(&r, true).is_err());
    r.0.insert("Path".into(), path);
    let foreign = Value {
        text: "another java".into(),
        expand: false,
    };
    r.0.insert("JAVA_HOME".into(), foreign.clone());
    assert!(plan.check(&r, false).is_err());
    assert!(plan.check(&r, true).is_err());
    assert!(plan.undo(&mut r).is_err());
    assert_eq!(r.0["JAVA_HOME"], foreign);
}

#[test]
fn destination_vendor_switch_undo_preserves_the_unrelated_global_alias() {
    let tmp = tempfile::tempdir().unwrap();
    let (c, mut s, mut next, mut reg, mut support) = setup(tmp.path());
    let active = next.machine.active.clone();
    let global = c.links.root.join(&c.links.current);
    let before = reg.0.clone();
    // The fixture major aliases already exist. Model the newly verified
    // destination as the higher major for its vendor.
    s.jdks[0].major = 21;
    let higher = &s.jdks[0];
    let previous = &s.jdks[1];
    let to = key(higher);
    let vendor = higher.alias.parent().unwrap().join(&c.links.vendor_current);
    support.lines.insert(to.clone(), true);
    let mut plan = Departure {
        actions: vec![],
        changes: Changes::default(),
        obsolete: vec![],
        source: tmp.path().join("Java/old"),
        removed: vec![],
    };
    plan.destination(&c, &s, &mut next, &to, &support).unwrap();
    assert_eq!(next.machine.active, active);
    assert_eq!(next.machine.vendor_defaults, vec![to]);
    assert!(same_home(&vendor, &previous.home));
    plan.apply_to(&mut reg).unwrap();
    assert!(same_home(&vendor, &higher.home));
    assert!(same_home(&global, &previous.home));
    let recovered: Departure = serde_json::from_slice(&serde_json::to_vec(&plan).unwrap()).unwrap();
    recovered.undo(&mut reg).unwrap();
    assert!(same_home(&vendor, &previous.home));
    assert!(same_home(&global, &previous.home));
    assert_eq!(reg.0, before);
}

#[test]
fn replacement_link_with_identical_destination_is_not_ours_to_remove() {
    let tmp = tempfile::tempdir().unwrap();
    let (c, s, old, mut r, support) = setup(tmp.path());
    let mut plan = Departure::prepare(
        &c,
        &s,
        (&old, &mut old.clone()),
        &s.jdks[1],
        &support,
        false,
        &r,
    )
    .unwrap();
    plan.apply_to(&mut r).unwrap();
    let journal: Departure = serde_json::from_slice(&serde_json::to_vec(&plan).unwrap()).unwrap();
    let link = &journal.changes.links[0];
    platform::rename(&link.path, &link.path.with_file_name("separate")).unwrap();
    platform::create(&link.path, link.kind, &link.raw).unwrap();
    assert!(journal.check(&r, false).is_err());
    assert!(journal.check(&r, true).is_err());
    assert!(journal.undo(&mut r).is_err());
    assert!(same_home(&link.path, &s.jdks[0].home));
}
