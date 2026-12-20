//! M3 ownership tests. All installation, state and XML paths belong to the
//! temporary fixture. No test calls live_store, a registry writer or WinGet.
mod support;

use std::{fs, path::PathBuf};
use support::{StandIns, six_jdks};
use zhdpt_jdkm::{
    Snapshot,
    catalog::Key,
    config::Config,
    host::Host,
    ownership::Records,
    plan::Intent,
    store::{Store, View},
};

struct Desktop {
    host: Host,
    config: Config,
    store: Store,
    // Restore the stand-ins' permissions before the temporary root is dropped.
    _tools: StandIns,
    root: tempfile::TempDir,
}

impl Desktop {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let mut tools = StandIns::default();
        let host = six_jdks(root.path(), &mut tools);
        let mut config = Config::default();
        config.links.root = host.program_files.join("zhdpt/jdkm");
        let store = Store {
            machine: root.path().join("machine-state"),
            user: root.path().join("first-user-state"),
            sid: "first".into(),
        };
        Self {
            host,
            config,
            store,
            _tools: tools,
            root,
        }
    }

    fn xml(&self) -> PathBuf {
        self.host
            .user_home
            .as_ref()
            .unwrap()
            .join(".m2/toolchains.xml")
    }

    fn read(&self) -> (View, Records, Snapshot) {
        let view = self.store.read().unwrap();
        let records = Records::decode(&view).unwrap();
        let s = records.observe(&self.config, &self.host);
        (view, records, s)
    }

    fn adopt(&self, intent: Intent) -> (Records, Snapshot) {
        let (base, records, s) = self.read();
        let plan = records.adoption(&self.config, &s, &intent);
        assert!(plan.blockers.is_empty(), "{:?}", plan.blockers);
        let next = records.selection(&self.config, &s, &plan.actions).unwrap();
        next.publish(&self.store.lock().unwrap(), &base).unwrap();
        let (_, reloaded, s) = self.read();
        assert_eq!(reloaded, next);
        (reloaded, s)
    }
}

fn temurin17(links: bool, maven: bool) -> Intent {
    Intent::Adopt {
        major: Some(17),
        vendor: Some("temurin".into()),
        links,
        maven,
    }
}

#[test]
fn empty_initialization_survives_restart_and_does_not_adopt_discoveries() {
    let d = Desktop::new();
    let (base, records, s) = d.read();
    assert_eq!(base, View::default());
    assert_eq!(s.jdks.len(), 6);
    assert!(!d.store.machine.exists() && !d.store.user.exists());
    let empty = records.selection(&d.config, &s, &[]).unwrap();
    empty.publish(&d.store.lock().unwrap(), &base).unwrap();
    let (committed, records, s) = d.read();
    assert!(
        committed.revision.is_some() && committed.machine.is_some() && committed.user.is_some()
    );
    assert!(s.jdks.iter().all(|j| !j.managed));
    assert_eq!(s.maven.managed_count, 0);
    assert!(records.machine.links.is_empty() && records.entries(&d.config).is_empty());
    assert_eq!(d.store.read().unwrap(), committed);
}

#[test]
fn stale_empty_review_and_ambiguous_machine_records_are_rejected() {
    let d = Desktop::new();
    let (empty, records, _) = d.read();
    records.publish(&d.store.lock().unwrap(), &empty).unwrap();
    let initial = d.store.read().unwrap();
    d.adopt(temurin17(false, false));
    let current = d.store.read().unwrap();
    assert!(records.publish(&d.store.lock().unwrap(), &initial).is_err());
    assert_eq!(d.store.read().unwrap(), current);

    let mut damaged = current.clone();
    let packages = damaged.machine.as_mut().unwrap()["packages"]
        .as_array_mut()
        .unwrap();
    packages.push(packages[0].clone());
    assert!(Records::decode(&damaged).is_err());
    let mut unsupported = current;
    unsupported.user.as_mut().unwrap()["schema"] = 99.into();
    assert!(Records::decode(&unsupported).is_err());
}

#[test]
fn temurin17_package_xml_and_link_each_need_approval() {
    let d = Desktop::new();
    let original = fs::read(d.xml()).unwrap();
    let (_, records, s) = d.read();
    let plan = records.adoption(&d.config, &s, &temurin17(true, true));
    assert_eq!(plan.actions.len(), 3);
    for row in plan.actions.iter().filter(|a| a.kind != "adopt") {
        assert!(
            records
                .selection(&d.config, &s, std::slice::from_ref(row))
                .is_err()
        );
    }
    let (packages, first) = d.adopt(temurin17(false, false));
    assert_eq!(
        first
            .jdks
            .iter()
            .filter(|j| j.managed)
            .map(|j| j.major)
            .collect::<Vec<_>>(),
        [17]
    );
    assert!(packages.machine.links.is_empty());
    assert!(packages.entries(&d.config).is_empty());
    assert_eq!(first.maven.managed_count, 0);
    assert_eq!(fs::read(d.xml()).unwrap(), original);

    let (with_xml, second) = d.adopt(temurin17(false, true));
    assert_eq!(with_xml.entries(&d.config).len(), 1);
    assert_eq!(second.maven.entries.len(), 6);
    assert_eq!(second.maven.managed_count, 1);
    assert_eq!(
        second
            .maven
            .entries
            .iter()
            .filter(|e| e.status == "managed")
            .map(|e| e.version.as_str())
            .collect::<Vec<_>>(),
        ["17"]
    );
    assert!(with_xml.machine.links.is_empty());
    assert_eq!(fs::read(d.xml()).unwrap(), original);

    let (with_link, third) = d.adopt(temurin17(true, false));
    assert_eq!(with_link.machine.links.len(), 1);
    assert!(with_link.machine.links[0].path.ends_with("latest/jdk-17"));
    assert_eq!(third.maven.managed_count, 1);
    assert!(
        with_link
            .adoption(&d.config, &third, &temurin17(true, true))
            .actions
            .is_empty()
    );
    assert_eq!(fs::read(d.xml()).unwrap(), original);
}

#[test]
fn six_jdk_setup_preserves_oracle_major_links_and_never_rewrites_xml() {
    let mut d = Desktop::new();
    d.config.policy.feature_major = Some(27);
    let original = fs::read(d.xml()).unwrap();
    let (records, s) = d.adopt(Intent::Adopt {
        major: None,
        vendor: None,
        links: true,
        maven: true,
    });
    assert_eq!(s.jdks.iter().filter(|j| j.managed).count(), 6);
    assert_eq!(s.maven.managed_count, 6);
    assert_eq!(records.machine.track, Some(Key::new(27, "oracle")));
    assert_eq!(records.machine.links.len(), 4);
    assert!(records.machine.links.iter().all(|l| {
        l.path
            .starts_with(d.host.program_files.join("Eclipse Adoptium"))
            || l.path.ends_with("Java/latest/jdk-current")
    }));
    assert_eq!(fs::read(d.xml()).unwrap(), original);
    assert!(!d.config.links.root.exists());
}

#[test]
fn new_account_inherits_machine_products_but_no_user_xml_records() {
    let mut d = Desktop::new();
    let (first, _) = d.adopt(temurin17(true, true));
    let original_store = d.store.clone();
    let original = original_store.read().unwrap();
    let xml = fs::read(d.xml()).unwrap();
    d.host.user_home = Some(d.root.path().join("second-home"));
    fs::create_dir_all(d.xml().parent().unwrap()).unwrap();
    fs::write(d.xml(), &xml).unwrap();
    d.store.sid = "second".into();
    d.store.user = d.root.path().join("second-state");
    let (base, second, s) = d.read();
    assert!(base.user.is_none());
    assert_eq!(second.machine, first.machine);
    assert!(s.jdks.iter().any(|j| j.major == 17 && j.managed));
    assert_eq!(s.maven.managed_count, 0);
    assert!(second.entries(&d.config).is_empty());
    second.publish(&d.store.lock().unwrap(), &base).unwrap();
    assert!(d.store.read().unwrap().user.is_some());
    assert_eq!(original_store.read().unwrap().user, original.user);
    assert_eq!(fs::read(d.xml()).unwrap(), xml);
}

#[test]
fn changed_registration_invalidates_review_and_existing_ownership() {
    let mut d = Desktop::new();
    let (base, initial, s) = d.read();
    let plan = initial.adoption(&d.config, &s, &temurin17(false, false));
    let reviewed = initial.selection(&d.config, &s, &plan.actions).unwrap();
    let replacement = "{11111111-1111-1111-1111-111111111111}".to_string();
    let orig = std::mem::replace(
        &mut d.host.registrations[2].product_code,
        replacement.clone(),
    );
    let current = initial.observe(&d.config, &d.host);
    // Identical paths and display labels cannot stand in for product identity.
    let checked = initial.selection(&d.config, &current, &plan.actions);
    assert!(checked.is_err() || checked.unwrap() != reviewed);
    assert_eq!(d.store.read().unwrap(), base);
    d.host.registrations[2].product_code = orig;
    d.adopt(temurin17(false, true));
    d.host.registrations[2].product_code = replacement;
    let (_, persisted, changed) = d.read();
    assert!(changed.jdks.iter().all(|j| !j.managed));
    assert_eq!(changed.maven.managed_count, 0);
    assert!(
        changed
            .diagnostics
            .iter()
            .any(|w| w.code == "ownership.package_conflict")
    );
    assert!(
        !persisted
            .adoption(&d.config, &changed, &temurin17(false, false))
            .blockers
            .is_empty()
    );
}

#[test]
fn changed_or_relocated_maven_entry_does_not_keep_write_authority() {
    let mut d = Desktop::new();
    d.adopt(temurin17(false, true));
    let original = fs::read_to_string(d.xml()).unwrap();
    let edited = original.replace("17.0.20.1+1", "17.0.20.1+2");
    assert_ne!(original, edited);
    fs::write(d.xml(), &edited).unwrap();
    let (_, records, s) = d.read();
    assert_eq!(s.maven.managed_count, 0);
    assert!(
        s.diagnostics
            .iter()
            .any(|w| w.code == "maven.ownership_conflict")
    );
    assert_eq!(fs::read_to_string(d.xml()).unwrap(), edited);
    d.config.maven.enabled = false;
    assert_eq!(d.read().1.entries(&d.config), records.entries(&d.config));
    d.config.maven.enabled = true;
    let other = d.root.path().join("other.xml");
    fs::rename(d.xml(), &other).unwrap();
    fs::write(&other, &original).unwrap();
    d.config.maven.target = "file".into();
    d.config.maven.path = Some(other);
    let (_, persisted, changed) = d.read();
    assert_eq!(changed.maven.managed_count, 0);
    assert!(
        changed
            .diagnostics
            .iter()
            .any(|w| w.code == "maven.ownership_conflict")
    );
    assert_eq!(persisted, records);
}

#[test]
fn projected_selections_keep_vendor_aliases_independent_of_global_choice() {
    use zhdpt_jdkm::{
        config::{DefaultSelection, DefaultStrategy},
        repair::{Job, Support, propose},
    };
    let d = Desktop::new();
    let (old, s) = d.adopt(Intent::Adopt {
        major: None,
        vendor: None,
        links: true,
        maven: true,
    });
    let mut c = d.config.clone();
    // No registry writes or actual environment reads in this policy test.
    c.environment.manage_path = false;
    c.environment.manage_java_home = false;
    let mut support = Support::default();
    for j in &s.jdks {
        support
            .lines
            .insert(Key::new(j.major, &j.vendor), j.major != 27);
    }
    for (strategy, major, expected) in [
        (DefaultStrategy::Highest, None, Some(27)),
        (DefaultStrategy::HighestLts, None, Some(25)),
        (DefaultStrategy::Fixed, Some(11), Some(11)),
        (DefaultStrategy::Manual, None, None),
    ] {
        c.default = DefaultSelection {
            strategy,
            major,
            vendor: None,
        };
        let job = Job::Default(Some(c.default.clone()));
        let p = propose(&c, &s, &old, &job, &support, ("", None)).unwrap();
        assert_eq!(p.selected.map(|k| k.major), expected);
        assert_eq!(
            p.next.machine.vendor_defaults,
            [Key::new(17, "temurin"), Key::new(27, "oracle")]
        );
        assert!(p.actions.iter().all(|a| !a.contains("machine Path")));
        assert_eq!(p.next.effective(&Config::default()).default, c.default);
        assert!(!c.links.root.exists());
    }
    c.default = DefaultSelection {
        strategy: DefaultStrategy::Fixed,
        major: Some(21),
        vendor: Some("temurin".into()),
    };
    let missing = Job::Default(Some(c.default.clone()));
    assert!(propose(&c, &s, &old, &missing, &support, ("", None)).is_err());
    assert!(old.machine.selection.is_none());
    c.default = DefaultSelection::default();
    assert!(
        propose(
            &c,
            &s,
            &old,
            &Job::Default(None),
            &Support::default(),
            ("", None)
        )
        .is_err()
    );
    let plan = propose(&c, &s, &old, &Job::Repair, &Support::default(), ("", None)).unwrap();
    assert!(plan.selected.is_none());
    assert!(plan.actions.is_empty());
}

#[test]
fn repair_preserves_an_ended_track_only_until_a_verified_successor_is_present() {
    use zhdpt_jdkm::{
        config::DefaultStrategy,
        host::Registration,
        repair::{Job, Support, propose},
    };
    let mut d = Desktop::new();
    let ended = Key::new(27, "oracle");
    let successor = Key::new(28, "oracle");
    let (mut old, s) = d.adopt(Intent::Adopt {
        major: None,
        vendor: None,
        links: true,
        maven: true,
    });
    old.machine.active = Some(ended.clone());
    old.machine.track = Some(ended.clone());
    old.machine.vendor_defaults = vec![ended.clone()];
    let mut c = d.config.clone();
    c.environment.manage_path = false;
    c.environment.manage_java_home = false;
    c.policy.feature_major = Some(27);
    let mut support = Support::default();
    for j in s.jdks.iter().filter(|j| j.major < 27) {
        support.lines.insert(Key::new(j.major, &j.vendor), true);
    }
    support.ended.insert(ended.clone(), 100);
    let kept = propose(&c, &s, &old, &Job::Repair, &support, ("", None)).unwrap();
    assert_eq!(kept.selected.as_ref(), Some(&ended));
    assert!(kept.next.machine.vendor_defaults.contains(&ended));
    assert!(kept.warnings.iter().any(|w| w.contains("unsupported")));
    let mut fixed = c.clone();
    fixed.default.strategy = DefaultStrategy::Fixed;
    fixed.default.major = Some(27);
    assert!(
        propose(
            &fixed,
            &s,
            &old,
            &Job::Default(Some(fixed.default.clone())),
            &support,
            ("", None)
        )
        .is_err()
    );

    // The offer alone is insufficient. New ownership must be verified first.
    support.lines.insert(successor.clone(), false);
    let offer = propose(&c, &s, &old, &Job::Repair, &support, ("", None)).unwrap();
    assert_eq!(offer.selected.as_ref(), Some(&ended));
    let home = d.host.program_files.join("Java/jdk-28");
    d._tools.create(&home.join("bin"));
    fs::write(home.join("release"), "IMPLEMENTOR=\"Oracle Corporation\"\nJAVA_VERSION=\"28\"\nOS_NAME=\"Windows\"\nOS_ARCH=\"x86_64\"\nJAVA_RUNTIME_VERSION=\"28+1\"\n").unwrap();
    support::directory_link(&d.host.program_files.join("Java/latest"), "jdk-28", &home);
    d.host.registrations.push(Registration {
        product_code: "{00000000-0000-0000-0000-000000000028}".into(),
        display_name: "Java(TM) SE Development Kit 28 (64-bit)".into(),
        publisher: "Oracle Corporation".into(),
        version: "28.0.0.0".into(),
        location: home,
    });
    let (mut next, verified) = d.adopt(Intent::Adopt {
        major: Some(28),
        vendor: None,
        links: false,
        maven: false,
    });
    next.machine.active = old.machine.active;
    next.machine.track = old.machine.track;
    next.machine.vendor_defaults = old.machine.vendor_defaults;
    let switched = propose(&c, &verified, &next, &Job::Repair, &support, ("", None)).unwrap();
    assert_eq!(switched.selected.as_ref(), Some(&successor));
    assert!(switched.next.machine.vendor_defaults.contains(&successor));
    assert!(!switched.next.machine.vendor_defaults.contains(&ended));
}

#[test]
fn offline_repair_restores_only_the_previously_approved_default() {
    use zhdpt_jdkm::repair::{Job, Support, propose};
    let d = Desktop::new();
    let (mut old, s) = d.adopt(Intent::Adopt {
        major: None,
        vendor: None,
        links: true,
        maven: true,
    });
    old.machine.active = Some(Key::new(11, "temurin"));
    let mut c = d.config.clone();
    c.environment.manage_path = false;
    c.environment.manage_java_home = false;
    let p = propose(&c, &s, &old, &Job::Repair, &Support::default(), ("", None)).unwrap();
    assert_eq!(p.selected, Some(Key::new(11, "temurin")));
    assert_eq!(p.next.machine.active, old.machine.active);
    assert!(!c.links.root.exists());
}
