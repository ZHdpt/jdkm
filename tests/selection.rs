//! Fresh installation and moving feature-track previews use the same planner.
mod support;
use support::{StandIns, six_jdks};
use zhdpt_jdkm::{
    Diagnostic, Snapshot,
    catalog::{Catalog, Evidence, Key},
    config::{Config, Uniqueness},
    host::Host,
    inspect,
    lifecycle::Line,
    plan::{Intent, Plan, Planner},
    winget::Offer,
};

const NOW: u64 = 1_797_730_000;

fn offer(cat: &mut Catalog, n: u32, vendor: &str, installed: Option<&str>) {
    let key = Key::new(n, vendor);
    let (version, url) = if vendor == "oracle" {
        (
            format!("{n}.0.1.0"),
            format!("https://download.oracle.com/java/{n}/archive/jdk-{n}.0.1_windows-x64_bin.msi"),
        )
    } else {
        (
            format!("{n}.0.1.2"),
            format!(
                "https://github.com/adoptium/temurin{n}-binaries/releases/download/jdk-{n}.0.1+2/OpenJDK{n}U-jdk_x64_windows_hotspot_{n}.0.1_2.msi"
            ),
        )
    };
    let line = Line {
        lts: matches!(n, 17 | 21 | 25),
        latest: format!("{n}.0.1+2"),
        source: "fixture".into(),
        license: None,
        review_by: None,
    };
    let candidate = Offer {
        version,
        installer_type: "wix".into(),
        url,
        sha256: "a".repeat(64),
        pinned: Some(false),
    };
    let e = Evidence::confirm(key.clone(), line, candidate, installed, NOW).unwrap();
    cat.entries.insert(key, e);
}

fn empty() -> Snapshot {
    let temp = tempfile::tempdir().unwrap();
    inspect(
        &Config::default(),
        &Host {
            program_files: temp.path().to_owned(),
            ..Host::default()
        },
    )
}

fn preview(
    config: &Config,
    snapshot: &Snapshot,
    catalog: &Catalog,
    enrolled: Option<&Key>,
    intent: Intent,
) -> Plan {
    Planner {
        config,
        snapshot,
        catalog,
        now: NOW,
        enrolled,
    }
    .preview(&intent)
}

fn installs(p: &Plan) -> Vec<Key> {
    p.actions
        .iter()
        .filter(|a| a.kind == "install")
        .map(|a| a.target.clone())
        .collect()
}

#[test]
fn fresh_requests_are_limited_to_configured_majors() {
    let mut c = Config::default();
    let mut cat = Catalog::default();
    for n in [17, 21, 25, 27, 28] {
        for v in ["temurin", "oracle"] {
            offer(&mut cat, n, v, None);
        }
    }
    let s = empty();
    let plan = |c: &Config| preview(c, &s, &cat, None, Intent::Maintain);
    assert!(plan(&c).actions.is_empty());
    c.distribution
        .overrides
        .insert("17".into(), "temurin".into());
    assert!(plan(&c).actions.is_empty());
    assert_eq!(Intent::Maintain.queries(&c, &s, None), Default::default());
    c.policy.ensure_lts = vec![17, 21];
    let wanted = vec![Key::new(17, "temurin"), Key::new(21, "oracle")];
    let selected = plan(&c);
    assert_eq!(installs(&selected), wanted);
    assert_eq!(selected.projected_default, Some(Key::new(21, "oracle")));
    assert!(
        selected
            .actions
            .iter()
            .all(|a| a.path.is_none() && !a.depends_on.is_empty())
    );
    c.policy.feature_major = Some(21);
    assert_eq!(installs(&plan(&c)), wanted);
    c.policy.feature_major = Some(27);
    assert_eq!(installs(&plan(&c)).last(), Some(&Key::new(27, "oracle")));
    c.policy.feature_major = Some(29);
    let missing = plan(&c);
    assert_eq!(installs(&missing), wanted);
    assert!(missing.projected_default.is_none());
    assert!(missing.blockers.iter().any(|s| s.contains("29")));
    c.policy.ensure_lts = vec![27];
    c.policy.feature_major = None;
    assert!(plan(&c).actions.is_empty());
    assert!(
        preview(&c, &s, &cat, None, Intent::Update)
            .actions
            .is_empty()
    );
}

#[test]
fn pinned_or_unknown_absent_targets_stay_held_without_switching_vendors() {
    let s = empty();
    let mut cat = Catalog::default();
    let mut c = Config::default();
    c.policy.ensure_lts = vec![21];
    c.policy.feature_major = Some(27);
    for n in [21, 27] {
        offer(&mut cat, n, "oracle", None);
        offer(&mut cat, n, "temurin", None);
    }
    for pins in [Some(true), None, Some(false)] {
        for major in [21, 27] {
            cat.entries
                .get_mut(&Key::new(major, "oracle"))
                .unwrap()
                .pinned = pins;
        }
        if pins == Some(false) {
            c.retention.pinned_majors = vec![21, 27];
        } else {
            let explicit = preview(
                &c,
                &s,
                &cat,
                None,
                Intent::Install {
                    major: 21,
                    vendor: None,
                },
            );
            assert!(explicit.actions.is_empty() && explicit.blockers.len() == 1);
        }
        let plan = preview(&c, &s, &cat, None, Intent::Maintain);
        assert!(plan.actions.is_empty() && plan.projected_default.is_none());
        assert_eq!(plan.blockers.len(), 2, "{:?}", plan.blockers);
        assert!(plan.blockers.iter().all(|b| b.contains("pin")));
    }
}

#[test]
fn feature_seed_uses_the_override_for_queries_and_actions() {
    let mut c = Config::default();
    c.policy.feature_major = Some(25);
    c.policy.ensure_lts = vec![25];
    c.policy.feature_vendor = Some("oracle".into());
    c.distribution
        .overrides
        .insert("25".into(), "temurin".into());
    let mut cat = Catalog::default();
    let s = empty();
    let wanted = Key::new(25, "temurin");
    let (keys, discovery) = Intent::Maintain.queries(&c, &s, None);
    assert_eq!(keys, [wanted.clone()].into());
    assert!(discovery.is_empty());
    offer(&mut cat, 25, "oracle", None);
    let missing = preview(&c, &s, &cat, None, Intent::Maintain);
    assert!(missing.actions.is_empty() && !missing.blockers.is_empty());
    offer(&mut cat, 25, "temurin", None);
    assert_eq!(
        installs(&preview(&c, &s, &cat, None, Intent::Maintain)),
        [wanted]
    );
}

#[test]
fn explicit_vendor_failure_and_incomplete_inventory_never_silently_fall_back() {
    let mut c = Config::default();
    let mut cat = Catalog::default();
    offer(&mut cat, 21, "temurin", None);
    let mut s = empty();
    let request = |v: Option<&str>| Intent::Install {
        major: 21,
        vendor: v.map(str::to_owned),
    };
    let plan = |c: &Config, s: &Snapshot, v: Option<&str>| preview(c, s, &cat, None, request(v));
    assert_eq!(installs(&plan(&c, &s, None)), [Key::new(21, "temurin")]);
    assert!(plan(&c, &s, Some("oracle")).actions.is_empty());
    c.distribution
        .overrides
        .insert("21".into(), "oracle".into());
    assert!(plan(&c, &s, None).actions.is_empty());
    assert_eq!(
        installs(&plan(&c, &s, Some("temurin"))),
        [Key::new(21, "temurin")]
    );
    s.diagnostics
        .push(Diagnostic::warning("registry.partial", "fixture"));
    assert!(plan(&c, &s, Some("temurin")).actions.is_empty());
}

#[test]
fn explicit_second_vendor_depends_on_uniqueness_and_never_replaces() {
    let dir = tempfile::tempdir().unwrap();
    let mut tools = StandIns::default();
    let mut c = Config::default();
    c.links.root = dir.path().join("jdkm");
    let s = inspect(&c, &six_jdks(dir.path(), &mut tools));
    let mut cat = Catalog::default();
    offer(&mut cat, 21, "temurin", None);
    let plan = |c: &Config, v| {
        preview(
            c,
            &s,
            &cat,
            None,
            Intent::Install {
                major: 21,
                vendor: v,
            },
        )
    };
    let conflict = plan(&c, Some("temurin".into()));
    assert!(conflict.actions.is_empty());
    assert!(
        conflict
            .warnings
            .iter()
            .any(|w| w.code == "policy.migration")
    );
    c.retention.protected_majors.push(21);
    assert!(
        plan(&c, Some("temurin".into()))
            .warnings
            .iter()
            .all(|w| w.code != "policy.migration")
    );
    c.distribution.uniqueness = Uniqueness::VendorMajor;
    assert!(plan(&c, None).actions.is_empty());
    assert_eq!(
        installs(&plan(&c, Some("temurin".into()))),
        [Key::new(21, "temurin")]
    );
}

#[test]
fn partial_registration_or_missing_correlation_prevents_assuming_identity() {
    let dir = tempfile::tempdir().unwrap();
    let mut tools = StandIns::default();
    let mut c = Config::default();
    c.links.root = dir.path().join("jdkm");
    let mut s = inspect(&c, &six_jdks(dir.path(), &mut tools));
    s.jdks.retain(|j| j.major == 27);
    let mut cat = Catalog::default();
    offer(&mut cat, 27, "oracle", None);
    s.diagnostics
        .push(Diagnostic::warning("registry.partial", "fixture"));
    let adopt = Intent::Adopt {
        major: Some(27),
        vendor: None,
        links: true,
        maven: true,
    };
    let unverified = preview(&c, &s, &cat, None, adopt);
    assert!(unverified.actions.is_empty() && !unverified.blockers.is_empty());
    s.diagnostics.pop();
    s.jdks[0].managed = true;
    let install = Intent::Install {
        major: 27,
        vendor: None,
    };
    let mismatch = preview(&c, &s, &cat, None, install);
    assert!(!mismatch.blockers.is_empty());
    assert!(mismatch.warnings.iter().all(|w| w.code != "policy.reuse"));
    offer(&mut cat, 27, "oracle", Some("27.0.0.0"));
    let verified = preview(
        &c,
        &s,
        &cat,
        None,
        Intent::Install {
            major: 27,
            vendor: None,
        },
    );
    assert!(verified.blockers.is_empty() && verified.actions.is_empty());
    assert!(verified.warnings.iter().any(|w| w.code == "policy.reuse"));
}

#[test]
fn verified_enrollment_advances_without_reinstalling_the_seed() {
    let dir = tempfile::tempdir().unwrap();
    let mut tools = StandIns::default();
    let mut c = Config::default();
    c.policy.feature_major = Some(24);
    c.policy.feature_vendor = Some("oracle".into());
    c.links.root = dir.path().join("jdkm");
    let mut s = inspect(&c, &six_jdks(dir.path(), &mut tools));
    s.jdks.retain(|j| j.major == 27);
    s.jdks[0].managed = true;
    let mut cat = Catalog::default();
    offer(&mut cat, 24, "oracle", None);
    offer(&mut cat, 27, "oracle", Some("27.0.0.0"));
    offer(&mut cat, 28, "oracle", None);
    let active = Key::new(27, "oracle");
    let before = preview(&c, &s, &cat, None, Intent::Maintain);
    assert_eq!(installs(&before), [Key::new(24, "oracle")]);
    let after = preview(&c, &s, &cat, Some(&active), Intent::Maintain);
    assert_eq!(installs(&after), [Key::new(28, "oracle")]);
    assert_eq!(after.actions.len(), 1, "do not patch a superseded non-LTS");
    assert!(after.warnings.iter().any(|w| w.code == "policy.superseded"));
    assert_eq!(after.projected_default, Some(Key::new(28, "oracle")));
    for pin in [None, Some(true)] {
        cat.entries.get_mut(&Key::new(28, "oracle")).unwrap().pinned = pin;
        let blocked = preview(&c, &s, &cat, Some(&active), Intent::Maintain);
        assert!(blocked.actions.is_empty() && !blocked.blockers.is_empty());
        assert!(blocked.successor.is_none() && blocked.projected_default.is_none());
    }
    cat.entries.get_mut(&Key::new(28, "oracle")).unwrap().pinned = Some(false);
    for n in [27, 28] {
        c.distribution
            .overrides
            .insert(n.to_string(), "temurin".into());
        let conflict = preview(&c, &s, &cat, Some(&active), Intent::Maintain);
        assert!(conflict.actions.is_empty());
        assert!(
            conflict
                .blockers
                .iter()
                .any(|b| b.contains("enrolled vendor"))
        );
        c.distribution.overrides.clear();
    }
    cat.issues
        .insert(Key::new(29, "oracle"), "No GA installer".into());
    let held = preview(&c, &s, &cat, Some(&active), Intent::Maintain);
    assert!(installs(&held).is_empty());
    assert!(!held.blockers.is_empty());
}

#[test]
fn confirmed_eol_permits_a_successor_and_retained_lts_patches_but_no_fallback_downgrade() {
    let temp = tempfile::tempdir().unwrap();
    let mut tools = StandIns::default();
    let mut c = Config::default();
    c.policy.feature_major = Some(24);
    let mut s = inspect(&c, &six_jdks(temp.path(), &mut tools));
    s.jdks.retain(|j| matches!(j.major, 25 | 27));
    for j in &mut s.jdks {
        j.managed = true;
    }
    // Model a retained 25 despite an empty ensure_lts profile.
    s.jdks[0].version = "25".into();
    s.jdks[0].runtime_version = Some("25+1-LTS".into());
    s.jdks[0].registration.as_mut().unwrap().version = "25.0.0.0".into();
    let active = Key::new(27, "oracle");
    let successor = Key::new(28, "oracle");
    let mut cat = Catalog::default();
    offer(&mut cat, 25, "oracle", Some("25.0.0.0"));
    cat.ended.insert(active.clone(), NOW - 10);
    cat.issues.insert(successor.clone(), "No installer".into());
    for intent in [Intent::Update, Intent::Maintain] {
        let wait = preview(&c, &s, &cat, Some(&active), intent);
        assert!(wait.blockers.is_empty(), "{:?}", wait.blockers);
        assert!(wait.projected_default.is_none());
        assert!(wait.warnings.iter().any(|w| w.code == "policy.eol"));
        assert_eq!(wait.actions.len(), 1);
        assert_eq!(wait.actions[0].target.major, 25);
    }
    cat.issues.clear();
    offer(&mut cat, 28, "oracle", None);
    let planner = Planner {
        config: &c,
        snapshot: &s,
        catalog: &cat,
        now: NOW,
        enrolled: Some(&active),
    };
    let plan = planner.preview(&Intent::Maintain);
    assert!(plan.blockers.is_empty(), "{:?}", plan.blockers);
    assert_eq!(installs(&plan), std::slice::from_ref(&successor));
    assert_eq!(plan.projected_default, Some(successor.clone()));
    assert_eq!(plan.successor, Some(successor));
    assert!(plan.actions.iter().all(|a| a.target != active));
    let support = zhdpt_jdkm::repair::Support::from_catalog(&cat, NOW);
    assert_eq!(support.ended, cat.ended);
    assert!(!support.lines.contains_key(&active));
    assert!(support.lines[&Key::new(25, "oracle")]);

    c.policy.patch = false;
    for end in [None, Some(NOW + 1)] {
        cat.ended.clear();
        if let Some(end) = end {
            cat.ended.insert(active.clone(), end);
        }
        let held = preview(&c, &s, &cat, Some(&active), Intent::Maintain);
        assert!(!held.blockers.is_empty());
        assert!(installs(&held).is_empty());
        assert!(held.projected_default.is_none());
    }
}
