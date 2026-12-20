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
        pinned: installed.map(|_| false),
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
