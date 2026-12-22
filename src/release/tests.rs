use super::*;
use crate::ownership::Recorded;

mod fixtures {
    include!("../../tests/support/mod.rs");
}

fn records(root: &std::path::Path, key: &Key) -> Records {
    let mut r = Records::decode(&Default::default()).unwrap();
    r.machine.packages.push(Recorded {
        key: key.clone(),
        code: "{00000000-0000-0000-0000-000000000021}".into(),
        version: "21.0.12.0".into(),
        home: root.join("Java/jdk-21.0.12"),
        runtime: Some("21.0.12+7-LTS-205".into()),
    });
    r
}

#[test]
fn release_requires_an_exact_match_or_confirmed_absence() {
    let temp = tempfile::tempdir().unwrap();
    let mut tools = fixtures::StandIns::default();
    let mut h = fixtures::six_jdks(temp.path(), &mut tools);
    let k = Key::new(21, "oracle");
    let c = Config::default();
    let r = records(&h.program_files, &k);
    let old = &r.machine.packages[0];
    assert!(verify(&r, &c, &k, &h).unwrap());
    h.registrations.retain(|row| row.product_code != old.code);
    assert!(verify(&r, &c, &k, &h).is_err());
    let removed = temp.path().join("removed");
    fs::rename(&old.home, &removed).unwrap();
    assert!(!verify(&r, &c, &k, &h).unwrap());
    h.diagnostics
        .push(Diagnostic::warning("registry.partial", "incomplete"));
    assert!(verify(&r, &c, &k, &h).is_err());
    fs::rename(removed, &old.home).unwrap();
}

#[test]
fn overrides_only_choose_a_vendor_and_a_surviving_vendor_can_satisfy_a_requirement() {
    let k = Key::new(21, "oracle");
    let mut r = records(std::path::Path::new("fixture"), &k);
    let mut c = Config::parse("distribution.overrides.'21'='oracle'").unwrap();
    assert!(!needs_requirement(&c, &r, &k));
    assert!(edits(&c, &r, &k, Requirement::Remove, false, false).is_err());
    c.policy.ensure_lts = vec![21];
    assert!(needs_requirement(&c, &r, &k));
    assert!(edits(&c, &r, &k, Requirement::Ask, false, false).is_err());
    assert_eq!(
        edits(&c, &r, &k, Requirement::Remove, false, false).unwrap(),
        [Edit::Withdraw(21)]
    );
    assert!(
        edits(&c, &r, &k, Requirement::Keep, false, false)
            .unwrap()
            .is_empty()
    );
    let mut other = r.machine.packages[0].clone();
    other.key.vendor = "temurin".into();
    r.machine.packages.push(other);
    assert!(needs_requirement(&c, &r, &k));
    c.distribution.overrides.clear();
    assert!(!needs_requirement(&c, &r, &k));
    assert!(edits(&c, &r, &k, Requirement::Remove, false, false).is_err());
    assert!(
        edits(&c, &r, &k, Requirement::Ask, false, false)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn track_and_fixed_rule_each_require_their_own_approval() {
    let k = Key::new(21, "oracle");
    let mut r = records(std::path::Path::new("fixture"), &k);
    let c = Config::parse("default.strategy='fixed'\ndefault.major=21\npolicy.feature_major=21")
        .unwrap();
    assert!(edits(&c, &r, &k, Requirement::Ask, false, true).is_err());
    assert!(edits(&c, &r, &k, Requirement::Ask, true, false).is_err());
    assert_eq!(
        edits(&c, &r, &k, Requirement::Ask, true, true).unwrap(),
        [Edit::StopTrack, Edit::ClearDefault]
    );
    r.machine.track = Some(Key::new(27, "oracle"));
    assert_eq!(
        edits(&c, &r, &k, Requirement::Ask, false, true).unwrap(),
        [Edit::ClearDefault]
    );
    r.machine.selection = Some(c.default);
    let plain = Config::default();
    assert!(edits(&plain, &r, &k, Requirement::Ask, false, false).is_err());
    assert!(
        edits(&plain, &r, &k, Requirement::Ask, false, true)
            .unwrap()
            .is_empty()
    );
}

fn fixture(root: &std::path::Path) -> (Store, Records, Key) {
    let store = Store {
        machine: root.join("machine"),
        user: root.join("user"),
        sid: "fixture".into(),
    };
    fs::create_dir_all(store.machine.join("private/backups")).unwrap();
    let k = Key::new(21, "oracle");
    let r = records(root, &k);
    let lock = store.lock().unwrap();
    r.publish(&lock, &store.read().unwrap()).unwrap();
    drop(lock);
    (store, r, k)
}

#[test]
fn release_keeps_physical_resources_and_edits_only_the_lts_requirement() {
    let temp = tempfile::tempdir().unwrap();
    let (store, mut next, k) = fixture(temp.path());
    let path = store.machine.join("config.toml");
    let raw = "[policy]\nensure_lts=[17, 21] # my note\n[distribution.overrides]\n'21'='oracle'\n";
    fs::write(&path, raw).unwrap();
    let c = Config::parse(raw).unwrap();
    let changes = edits(&c, &next, &k, Requirement::Remove, false, false).unwrap();
    let desired = profile::edit(raw, &changes).unwrap();
    let lock = store.lock().unwrap();
    let home = next.machine.packages[0].home.clone();
    fs::create_dir_all(&home).unwrap();
    fs::write(home.join("release"), "fixture").unwrap();
    let view = store.read().unwrap();
    next.release(&k).unwrap();
    commit(
        &store,
        &lock,
        &view,
        &next,
        raw.as_bytes(),
        &desired,
        &changes,
    )
    .unwrap();
    assert_eq!(Records::decode(&store.read().unwrap()).unwrap(), next);
    assert!(!pending(&store).unwrap());
    assert_eq!(fs::read_to_string(home.join("release")).unwrap(), "fixture");
    assert_eq!(fs::read_to_string(&path).unwrap(), desired);
    assert!(desired.contains("# my note"));
    assert!(desired.contains("'21'='oracle'"));
    assert_eq!(Config::parse(&desired).unwrap().policy.ensure_lts, [17]);
}

#[test]
fn interrupted_release_replays_only_approved_profile_edit_and_holds_external_changes() {
    let temp = tempfile::tempdir().unwrap();
    let (store, mut next, k) = fixture(temp.path());
    let lock = store.lock().unwrap();
    let base = store.read().unwrap();
    next.release(&k).unwrap();
    let path = store.machine.join("config.toml");
    let before = "[policy]\nensure_lts=[21]\n";
    let desired = profile::edit(before, &[Edit::Withdraw(21)]).unwrap();
    fs::write(&path, before).unwrap();
    let j = Journal {
        sid: store.sid.clone(),
        base: base.revision.clone(),
        next: digest(&next).unwrap(),
        before: store::fingerprint(before.as_bytes()).unwrap(),
        after: store::fingerprint(desired.as_bytes()).unwrap(),
        withdraw: Some(21),
        stop_track: false,
        clear_default: false,
    };
    store::save(&journal(&store), &j).unwrap();
    recover(&store, &lock).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), before);
    assert!(!pending(&store).unwrap());
    store::save(&journal(&store), &j).unwrap();
    next.publish(&lock, &base).unwrap();
    fs::write(&path, "# another editor").unwrap();
    assert!(recover(&store, &lock).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "# another editor");
    assert!(pending(&store).unwrap());
    fs::write(&path, before).unwrap();
    recover(&store, &lock).unwrap();
    recover(&store, &lock).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), desired);
    assert!(!pending(&store).unwrap());
}
