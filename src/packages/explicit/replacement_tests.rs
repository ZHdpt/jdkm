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
            "Oracle 27 (unchanged)",
            "Oracle Corporation -> Temurin",
            "EclipseAdoptium.Temurin.21.JDK",
            "candidate 21",
        ] {
            assert!(reason.contains(detail), "{reason}");
        }
        for label in [
            "MSI version",
            "Product code",
            "Old home",
            "Major alias",
            "Maven vendor",
            "Global default",
        ] {
            assert_eq!(
                reason
                    .lines()
                    .filter(|line| line.starts_with(label))
                    .count(),
                1,
                "{reason}"
            );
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
fn confirmation_text_distinguishes_install_switch_and_resume() {
    let from = Key::new(21, "oracle");
    let to = Key::new(21, "temurin");
    let package = "Package         EclipseAdoptium.Temurin.21.JDK\nRuntime         21.0.13.1+2";
    let install = install_prompt(&from, &to, package);
    assert!(install.contains("Step 1 of 2"));
    assert!(install.contains("Oracle 21 stays installed"));
    assert!(install.ends_with("Install and verify Temurin 21?"));
    let source = "Verified        Temurin 21\nOld home        C:\\Program Files\\Java\\jdk-21.0.12";
    let switch = removal_prompt(&from, Some(&to), true, source);
    assert!(switch.contains("Step 2 of 2"));
    assert!(switch.contains("Declining leaves both JDKs installed."));
    assert!(switch.ends_with("Switch to Temurin 21 and uninstall Oracle 21?"));
    let resume = removal_prompt(&from, Some(&to), false, source);
    assert!(!resume.contains("of 2"));
    assert!(resume.contains("Switch to Temurin 21 and uninstall Oracle 21?"));
    let uninstall = removal_prompt(&from, None, false, source);
    assert!(uninstall.ends_with("Uninstall Oracle 21?"));
    assert!(!uninstall.contains("both JDKs"));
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
