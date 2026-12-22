use super::*;
use crate::packages::fixtures::{StandIns, six_jdks};

#[test]
fn oracle_21_preview_preserves_27_and_does_not_install_or_edit_on_hold() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let store = Store {
        machine: root.join("machine"),
        user: root.join("user"),
        sid: "fixture".into(),
    };
    fs::create_dir_all(&store.machine).unwrap();
    let mut tools = StandIns::default();
    let h = six_jdks(root, &mut tools);
    let from = Key::new(21, "oracle");
    let to = Key::new(21, "temurin");
    let active = Key::new(27, "oracle");
    let xml = h.user_home.as_ref().unwrap().join(".m2/toolchains.xml");
    let original = fs::read(&xml).unwrap();
    for raw in [
        "",
        "policy.ensure_lts=[21]\n",
        "distribution.overrides.'21'='oracle'\n",
    ] {
        let c = Config::parse(raw).unwrap();
        let profile = store.machine.join("config.toml");
        if !raw.is_empty() {
            fs::write(&profile, raw).unwrap();
        }
        let r = Records::decode(&Default::default()).unwrap();
        let scan = r.observe(&c, &h);
        let plan = r.adoption(
            &c,
            &scan,
            &Intent::Adopt {
                major: None,
                vendor: None,
                links: true,
                maven: true,
            },
        );
        let mut records = r.selection(&c, &scan, &plan.actions).unwrap();
        records.machine.active = Some(active.clone());
        let scan = records.observe(&c, &h);
        let req = Explicit {
            store: &store,
            writer: None,
            before: raw.as_bytes(),
            profile: &c,
            network: &c.network,
            offline: true,
            key: &from,
            review: &|_| panic!("preview must not prompt"),
        };
        let source = Source {
            view: Default::default(),
            records,
            scan,
        };
        pair(&c, &source.scan, &from, &to).unwrap();
        let mut report = Report::default();
        let err = req
            .replace_from(source, &to, false, &mut report)
            .unwrap_err();
        assert!(err.contains("Offline preview"), "{err}");
        assert_eq!(report.plan.projected_default.as_ref(), Some(&active));
        let reason = &report.plan.actions[0].reason;
        for detail in [
            "Preserve global oracle 27",
            "Migrate the owned Maven vendor",
            "EclipseAdoptium.Temurin.21.JDK",
            "candidate 21",
        ] {
            assert!(reason.contains(detail), "{reason}");
        }
        assert_eq!(
            report
                .plan
                .blockers
                .iter()
                .any(|b| b.contains("--sync-config")),
            raw.contains("overrides")
        );
        assert!(report.products.is_empty() && !pending(&store).unwrap());
        assert_eq!(fs::read_to_string(&profile).unwrap_or_default(), raw);
        assert_eq!(profile.exists(), !raw.is_empty());
        assert_eq!(fs::read(&xml).unwrap(), original);
    }
}

#[test]
fn temporary_pair_rejects_unmanaged_targets_and_other_duplicate_majors() {
    let (mut c, mut s) = crate::retention::tests::sample(&[21, 27, 21, 27]);
    let from = Key::new(21, "oracle");
    let to = Key::new(21, "temurin");
    for (i, j) in s.jdks.iter_mut().enumerate() {
        j.major = if i % 2 == 0 { 21 } else { 27 };
        j.vendor = if i < 2 { "oracle" } else { "temurin" }.into();
        j.status = "candidate".into();
        j.managed = true;
        j.alias_valid = true;
    }
    c.distribution.allowed = vec!["oracle".into(), "temurin".into()];
    c.distribution.uniqueness = crate::config::Uniqueness::Major;
    assert!(pair(&c, &s, &from, &to).is_err());
    s.jdks.pop();
    pair(&c, &s, &from, &to).unwrap();
    s.jdks[2].managed = false;
    assert!(pair(&c, &s, &from, &to).is_err());
    s.jdks[2].managed = true;
    s.jdks[2].alias_valid = false;
    assert!(pair(&c, &s, &from, &to).is_err());
    let mut support = Support::default();
    let r = Records::decode(&Default::default()).unwrap();
    assert!(supported(&c, &r, &to, &support).is_err());
    c.policy.ensure_lts = vec![21];
    support.lines.insert(to.clone(), false);
    assert!(supported(&c, &r, &to, &support).is_err());
    support.lines.insert(to.clone(), true);
    supported(&c, &r, &to, &support).unwrap();
}
