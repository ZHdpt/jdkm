use super::*;
use fixtures::{StandIns, six_jdks};

#[test]
fn retirement_checks_vendor_links_even_with_management_off() {
    let tmp = tempfile::tempdir().unwrap();
    let mut tools = StandIns::default();
    let host = six_jdks(tmp.path(), &mut tools);
    let mut c = Config::default();
    c.links.root = tmp.path().join("global");
    c.links.manage_vendor_current = false;
    c.links.vendor_current = "custom".into();
    let r = Records::decode(&Default::default()).unwrap();
    let mut s = r.observe(&c, &host);
    let k = Key::new(27, "oracle");
    let j = target(&s, &k).unwrap().unwrap();
    assert!(
        check_aliases(&c, &r, j)
            .unwrap_err()
            .contains("jdk-current")
    );
    let j = s.jdks.iter_mut().find(|j| j.major == 25).unwrap();
    check_aliases(&c, &r, j).unwrap();
    j.alias.set_file_name("custom-25");
    assert!(check_aliases(&c, &r, j).unwrap_err().contains("standard"));
}

#[test]
fn only_absent_aliases_are_ignored_when_their_scope_disappears() {
    let tmp = tempfile::tempdir().unwrap();
    let h = six_jdks(tmp.path(), &mut StandIns::default());
    let mut c = Config::default();
    c.links.root = tmp.path().join("global");
    let mut s = crate::inspect(&c, &h);
    let k = Key::new(21, "oracle");
    s.jdks.retain(|j| key(j) == k);
    let still_linked = survivors(&s, &k).unwrap();
    for a in &mut s.current.aliases {
        a.home = None;
    }
    let cleared = survivors(&s, &k).unwrap();
    assert_ne!(still_linked, cleared);
    s.jdks.clear();
    s.current.aliases.clear();
    assert_eq!(survivors(&s, &k).unwrap(), cleared);
}

#[test]
fn survivor_check_includes_unmanaged_products_and_current_aliases() {
    let tmp = tempfile::tempdir().unwrap();
    let mut tools = StandIns::default();
    let mut h = six_jdks(tmp.path(), &mut tools);
    let mut c = Config::default();
    c.links.root = tmp.path().join("global");
    let original = crate::inspect(&c, &h);
    let k = Key::new(17, "temurin");
    let j = target(&original, &k).unwrap().unwrap();
    let baseline = survivors(&original, &k).unwrap();
    let link = integrations::adopt(&j.alias, &j.home).unwrap();
    let alias = AliasRetirement::capture(&link).unwrap();
    // Simulate the MSI moving out of inventory. A dangling link, or a row
    // recreated after staging, must not be mistaken for completed cleanup.
    fs::rename(&j.home, tmp.path().join("removed")).unwrap();
    h.registrations.retain(|r| r.location != j.home);
    let mut s = crate::inspect(&c, &h);
    assert_eq!(survivors(&s, &k).unwrap(), baseline);
    assert!(verify_cleanup(&s, &j.home, &j.alias).is_err());
    alias.remove().unwrap();
    assert!(verify_cleanup(&s, &j.home, &j.alias).is_err());
    s.maven.entries.retain(|row| row.home != j.alias);
    verify_cleanup(&s, &j.home, &j.alias).unwrap();
    // No owned XML journal may exist for the target. Unreadable scopes or
    // stale JAVA_HOME references still prevent declaring recovery complete.
    for code in [
        "maven.invalid_xml",
        "maven.read",
        "maven.scope_unavailable",
        "maven.ownership_conflict",
    ] {
        s.diagnostics
            .push(crate::Diagnostic::warning(code, "fixture"));
        assert!(verify_cleanup(&s, &j.home, &j.alias).is_err());
        s.diagnostics.pop();
    }
    s.current.user_java_home = Some(j.alias.clone());
    assert!(verify_cleanup(&s, &j.home, &j.alias).is_err());
    s.current.user_java_home = None;
    s.current.machine_java_home = Some(j.home.clone());
    assert!(verify_cleanup(&s, &j.home, &j.alias).is_err());
    s.current.machine_java_home = None;
    assert_eq!(survivors(&s, &k).unwrap(), baseline);
    let oracle = s
        .current
        .aliases
        .iter()
        .position(|a| a.scope == "oracle")
        .unwrap();
    let active = s.current.aliases[oracle].home.take().unwrap();
    assert_ne!(survivors(&s, &k).unwrap(), baseline);
    s.current.aliases[oracle].home = Some(active);
    let keep = s.jdks.remove(0);
    assert!(!keep.managed);
    assert_ne!(survivors(&s, &k).unwrap(), baseline);
    s.jdks.insert(0, keep);
    assert_eq!(survivors(&s, &k).unwrap(), baseline);
    s.jdks[0]
        .registration
        .as_mut()
        .unwrap()
        .product_code
        .push('A');
    assert_ne!(survivors(&s, &k).unwrap(), baseline);
    s.diagnostics.push(crate::Diagnostic::warning(
        "inventory.discovery",
        "incomplete",
    ));
    assert!(survivors(&s, &k).is_err());
}

#[test]
fn rollback_needs_the_original_home_and_version_even_if_the_guid_is_unchanged() {
    let tmp = tempfile::tempdir().unwrap();
    let mut tools = StandIns::default();
    let mut h = six_jdks(tmp.path(), &mut tools);
    let mut c = Config::default();
    c.links.root = tmp.path().join("global");
    let empty = Records::decode(&Default::default()).unwrap();
    let scan = empty.observe(&c, &h);
    let k = Key::new(27, "oracle");
    let proposal = empty.adoption(
        &c,
        &scan,
        &Intent::Adopt {
            major: Some(k.major),
            vendor: None,
            links: false,
            maven: true,
        },
    );
    let r = empty.selection(&c, &scan, &proposal.actions).unwrap();
    let original = r.observe(&c, &h);
    let j = target(&original, &k).unwrap().unwrap();
    let guid = &j.registration.as_ref().unwrap().product_code;
    let check = integrations::guard_retirement(j).unwrap();
    check().unwrap();
    intact(&original, &k, guid, &j.home).unwrap();
    assert!(intact(&original, &k, guid, tmp.path()).is_err());
    let edit = toolchains::retire(&c, &original, r.entries(&c), j).unwrap();
    let xml = RetirementXml::capture(&edit).unwrap();
    let backup = tmp.path().join("backup");
    toolchains::apply(&edit, &backup).unwrap();
    // Staging necessarily leaves a temporary ownership conflict for this
    // Maven entry. It still permits rollback to the original, verified JDK.
    let staged = r.observe(&c, &h);
    assert!(
        staged
            .diagnostics
            .iter()
            .any(|d| d.code == "maven.ownership_conflict")
    );
    intact(&staged, &k, guid, &j.home).unwrap();
    xml.undo(&backup).unwrap();
    assert_eq!(fs::read(&edit.file).unwrap(), edit.before.unwrap());
    let reg = h
        .registrations
        .iter_mut()
        .find(|p| p.product_code == *guid)
        .unwrap();
    reg.version = "27.0.1.0".into();
    reg.display_name = "Java(TM) SE Development Kit 27.0.1 (64-bit)".into();
    fs::write(
        j.home.join("release"),
        "IMPLEMENTOR=Oracle Corporation\nJAVA_VERSION=27.0.1\nOS_ARCH=x64",
    )
    .unwrap();
    let changed = r.observe(&c, &h);
    assert_eq!(target(&changed, &k).unwrap().unwrap().status, "candidate");
    assert!(intact(&changed, &k, guid, &j.home).is_err());
}

fn recorded(temp: &tempfile::TempDir, phase: Phase) -> (Store, Journal) {
    let store = Store {
        machine: temp.path().join("machine"),
        user: temp.path().join("user"),
        sid: "fixture".into(),
    };
    let op = Journal {
        sid: store.sid.clone(),
        base: None,
        next: Records::decode(&Default::default()).unwrap(),
        key: Key::new(26, "oracle"),
        code: "fixture".into(),
        home: temp.path().join("old"),
        major_alias: temp.path().join("latest/jdk-26"),
        survivors: "fixture".into(),
        staged: None,
        alias: None,
        xml: None,
        installation: false,
        environment: serde_json::from_str(r#"{"path":null,"home":null}"#).unwrap(),
        phase,
    };
    (store, op)
}

#[test]
fn failure_rollback_never_reapplies_staged_defaults_after_interruption() {
    let temp = tempfile::tempdir().unwrap();
    let (store, mut op) = recorded(&temp, Phase::Failed);
    let _writer = store.lock().unwrap();
    let journal = path(&store);
    store::save(&journal, &op).unwrap();
    assert!(
        op.recover_environment(&journal, |_| Err("Concurrent setting edit".into()))
            .is_err()
    );
    let load = || store::load::<Journal>(&journal).unwrap().unwrap();
    assert_eq!(load().phase, Phase::Failed);
    op.recover_environment(&journal, |_| Ok(())).unwrap();
    let mut resumed = load();
    assert_eq!(resumed.phase, Phase::RollingBack);
    for phase in [Phase::RollingBack, Phase::Rejected, Phase::Staging] {
        resumed.phase = phase;
        resumed
            .recover_environment(&journal, |_| panic!("must preserve the original default"))
            .unwrap();
    }
}

#[test]
fn a_lost_result_stays_pending_across_repeated_recovery_attempts() {
    assert_eq!(phase_after(&Err("refused".into()), 70), Phase::Rejected);
    assert_eq!(
        phase_after(&Ok(Outcome::Failed("error".into())), 70),
        Phase::Failed
    );
    assert_eq!(phase_after(&Ok(Outcome::Restart), 70), Phase::Restart(70));
    assert_eq!(phase_after(&Ok(Outcome::Success), 70), Phase::Removed);
    let temp = tempfile::tempdir().unwrap();
    let (store, op) = recorded(
        &temp,
        phase_after(&Ok(Outcome::Indeterminate("timeout".into())), 70),
    );
    let writer = store.lock().unwrap();
    assert_eq!(op.phase, Phase::Launching);
    let file = path(&store);
    store::save(&file, &op).unwrap();
    let bytes = fs::read(&file).unwrap();
    for _ in 0..2 {
        let reason = recover(&store, &writer, &Config::default()).unwrap_err();
        assert!(reason.contains("No action replayed"));
        assert!(pending(&store).unwrap());
        assert_eq!(fs::read(&file).unwrap(), bytes);
        assert_eq!(store.read().unwrap(), Default::default());
    }
    let other = Store {
        sid: "other".into(),
        ..store.clone()
    };
    assert!(
        recover(&other, &writer, &Config::default())
            .unwrap_err()
            .contains("original account")
    );
    assert_eq!(fs::read(&file).unwrap(), bytes);
}
