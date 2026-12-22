//! Replay the dated design inventory without contacting vendors or WinGet.
mod support;

use support::{StandIns, six_jdks};
use zhdpt_jdkm::{
    Snapshot,
    catalog::{Catalog, Evidence, Key},
    config::{Config, DefaultStrategy},
    inspect,
    lifecycle::Line,
    plan::{Intent, Plan, Planner},
    winget::Offer,
};

const OBSERVED: u64 = 1_797_638_400; // 19 December 2026, midnight UTC.
const DAY: u64 = 86_400;

struct Case {
    config: Config,
    snapshot: Snapshot,
    catalog: Catalog,
}

impl Case {
    fn new(managed: bool) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let mut tools = StandIns::default();
        let host = six_jdks(temp.path(), &mut tools);
        let profile = include_str!("../docs/design.md")
            .split_once("```toml")
            .unwrap()
            .1
            .split_once("```")
            .unwrap()
            .0;
        let mut config = Config::parse(profile).unwrap();
        config.links.root = host.program_files.join("zhdpt/jdkm");
        let mut snapshot = inspect(&config, &host);
        assert_eq!(snapshot.jdks.len(), 6);
        let mut catalog = Catalog::default();
        for j in &mut snapshot.jdks {
            assert!(!j.managed);
            j.managed = managed;
            let n = j.major;
            let key = Key::new(n, &j.vendor);
            let (package, runtime, latest) = match n {
                8 => ("8.0.514.1", "8u514-b01", "8u514-b01"),
                11 => ("11.0.33.101", "11.0.33.1+1", "11.0.33.1+1"),
                17 => ("17.0.21.102", "17.0.21.1+2", "17.0.21.1+2"),
                21 => ("21.0.12.0", "21.0.12", "21.0.13.1"),
                25 => ("25.0.5.1", "25.0.5.1", "25.0.5.1"),
                27 => ("27.0.1.1", "27.0.1.1", "27.0.1.1"),
                _ => panic!("Unexpected fixture major {n}"),
            };
            let url = if j.vendor == "oracle" {
                format!(
                    "https://download.oracle.com/java/{n}/archive/jdk-{runtime}_windows-x64_bin.msi"
                )
            } else {
                let tag = if n == 8 {
                    runtime.to_owned()
                } else {
                    format!("-{}", runtime.replace('+', "%2B"))
                };
                let file = runtime.replace("-b", "b").replace('+', "_");
                format!(
                    "https://github.com/adoptium/temurin{n}-binaries/releases/download/jdk{tag}/OpenJDK{n}U-jdk_x64_windows_hotspot_{file}.msi"
                )
            };
            let line = Line {
                latest: latest.into(),
                lts: n != 27,
                source: "synthetic snapshot".into(),
                review_by: (j.vendor == "temurin").then_some(OBSERVED + 2 * DAY),
                license: None,
            };
            let offer = Offer {
                version: package.into(),
                installer_type: "msi".into(),
                sha256: "a".repeat(64),
                url,
                pinned: Some(false),
            };
            let installed = j.registration.as_ref().unwrap().version.as_str();
            let e = Evidence::confirm(key.clone(), line, offer, Some(installed), OBSERVED).unwrap();
            catalog.entries.insert(key, e);
        }
        Self {
            config,
            snapshot,
            catalog,
        }
    }

    fn plan(&self, intent: Intent, now: u64) -> Plan {
        Planner {
            config: &self.config,
            snapshot: &self.snapshot,
            catalog: &self.catalog,
            now,
            enrolled: None,
        }
        .preview(&intent)
    }
}

fn count(plan: &Plan, kind: &str) -> usize {
    plan.actions.iter().filter(|a| a.kind == kind).count()
}

#[test]
fn dated_snapshot_only_upgrades_after_simulated_adoption() {
    let mut case = Case::new(false);
    for intent in [Intent::Update, Intent::Maintain] {
        let unowned = case.plan(intent, OBSERVED);
        assert!(unowned.actions.is_empty());
        assert!(unowned.projected_default.is_none());
        assert_eq!(unowned.offers.len(), 6);
        assert_eq!(
            unowned
                .warnings
                .iter()
                .filter(|w| w.code == "inventory.unmanaged")
                .count(),
            6
        );
    }
    for j in &mut case.snapshot.jdks {
        j.managed = true;
    }
    let plan = case.plan(Intent::Maintain, OBSERVED);
    assert!(plan.blockers.is_empty(), "{:?}", plan.blockers);
    assert_eq!(plan.actions, case.plan(Intent::Maintain, OBSERVED).actions);
    assert_eq!(plan.projected_default, Some(Key::new(27, "oracle")));
    assert_eq!(plan.actions.len(), 5);
    assert_eq!(count(&plan, "update"), 5);
    let lag: Vec<_> = plan
        .warnings
        .iter()
        .filter(|w| w.code == "catalog.lag")
        .collect();
    assert_eq!(lag.len(), 1);
    assert!(lag[0].message.contains("Oracle.JDK.21"));
    for (action, (n, vendor, from, to)) in plan.actions.iter().zip([
        (8, "temurin", "8.0.504.1", "8.0.514.1"),
        (11, "temurin", "11.0.32.101", "11.0.33.101"),
        (17, "temurin", "17.0.20.101", "17.0.21.102"),
        (25, "oracle", "25.0.4.1", "25.0.5.1"),
        (27, "oracle", "27.0.0.0", "27.0.1.1"),
    ]) {
        assert_eq!(action.target, Key::new(n, vendor));
        assert_eq!(action.from.as_deref(), Some(from));
        assert_eq!(action.to.as_deref(), Some(to));
        assert_eq!(action.outcome, "preview");
        assert!(action.path.is_none());
        assert!(action.depends_on.iter().any(|d| d.contains("Maven")));
    }
    // Model a successful rescan where the same offers are still visible.
    for j in &mut case.snapshot.jdks {
        let e = case
            .catalog
            .entries
            .get_mut(&Key::new(j.major, &j.vendor))
            .unwrap();
        j.registration.as_mut().unwrap().version = e.available.clone();
        j.runtime_version = Some(e.runtime.clone());
        e.installed = Some(e.available.clone());
    }
    let second = case.plan(Intent::Maintain, OBSERVED + 1);
    assert!(second.blockers.is_empty() && second.actions.is_empty());
}

#[test]
fn adoption_scopes_exclude_oracle_major_aliases_and_conflicting_toolchains() {
    let mut case = Case::new(false);
    case.catalog = Catalog::default();
    let adopt = |major, links, maven| Intent::Adopt {
        major,
        vendor: None,
        links,
        maven,
    };
    let package = case.plan(adopt(Some(17), false, false), OBSERVED);
    assert_eq!(package.actions.len(), 1);
    assert_eq!(package.actions[0].kind, "adopt");
    assert_eq!(package.actions[0].target, Key::new(17, "temurin"));
    let all = case.plan(adopt(None, true, true), OBSERVED);
    assert_eq!(count(&all, "adopt"), 6);
    assert_eq!(count(&all, "adopt-maven"), 6);
    assert_eq!(count(&all, "adopt-link"), 4);
    let oracle_links: Vec<_> = all
        .actions
        .iter()
        .filter(|a| a.kind == "adopt-link" && a.target.vendor == "oracle")
        .collect();
    assert_eq!(oracle_links.len(), 1);
    assert!(
        oracle_links[0]
            .path
            .as_ref()
            .unwrap()
            .ends_with("jdk-current")
    );
    assert_eq!(
        all.warnings
            .iter()
            .filter(|w| w.code == "adopt.vendor_owned")
            .count(),
        3
    );
    assert!(case.plan(Intent::Repair, OBSERVED).actions.is_empty());
    let j = case
        .snapshot
        .jdks
        .iter_mut()
        .find(|j| j.major == 17)
        .unwrap();
    j.managed = true;
    let maven = case.plan(adopt(Some(17), false, true), OBSERVED);
    assert_eq!(maven.actions.len(), 1);
    assert_eq!(maven.actions[0].kind, "adopt-maven");
    let entries = &mut case.snapshot.maven.entries;
    entries.push(entries.iter().find(|e| e.version == "17").unwrap().clone());
    let conflict = case.plan(adopt(Some(17), false, true), OBSERVED);
    assert!(conflict.actions.is_empty());
    assert!(
        conflict
            .warnings
            .iter()
            .any(|w| w.code == "adopt.maven_unverified")
    );
}

#[test]
fn filtered_search_explains_catalog_lag_and_skips_expired_offers() {
    let case = Case::new(false);
    let search = |diagnostics| Intent::Search {
        major: Some(21),
        vendor: Some("oracle".into()),
        diagnostics,
    };
    let plain = case.plan(search(false), OBSERVED);
    assert!(plain.blockers.is_empty() && plain.actions.is_empty());
    assert_eq!(plain.offers.len(), 1);
    assert_eq!(plain.offers[0].id, "Oracle.JDK.21");
    assert!(plain.warnings.iter().all(|w| w.code != "catalog.lag"));
    let details = case.plan(search(true), OBSERVED);
    assert_eq!(details.offers[0].available, "21.0.12.0");
    assert_eq!(details.offers[0].vendor_latest, "21.0.13.1");
    assert!(details.warnings.iter().any(|w| w.code == "catalog.lag"));
    let old = case.plan(search(true), OBSERVED + DAY);
    assert!(old.offers.is_empty() && !old.blockers.is_empty());
    assert!(old.warnings.iter().any(|w| w.code == "catalog.unavailable"));
}

#[test]
fn missing_installed_product_match_holds_the_highest_default() {
    let mut case = Case::new(true);
    let key = Key::new(27, "oracle");
    case.catalog.entries.get_mut(&key).unwrap().installed = None;
    let plan = case.plan(Intent::Update, OBSERVED);
    assert!(plan.actions.iter().all(|a| a.target != key));
    assert!(plan.blockers.iter().any(|b| b.contains("27")));
    assert!(plan.projected_default.is_none());
    assert!(plan.warnings.iter().any(|w| w.code == "default.held"));
}

#[test]
fn projected_default_respects_lts_fixed_and_manual_modes() {
    let mut case = Case::new(true);
    case.config.default.strategy = DefaultStrategy::HighestLts;
    assert_eq!(
        case.plan(Intent::Update, OBSERVED).projected_default,
        Some(Key::new(25, "oracle"))
    );
    case.config.default.strategy = DefaultStrategy::Fixed;
    case.config.default.major = Some(17);
    assert_eq!(
        case.plan(Intent::Update, OBSERVED).projected_default,
        Some(Key::new(17, "temurin"))
    );
    case.config.default.vendor = Some("oracle".into());
    let missing = case.plan(Intent::Update, OBSERVED);
    assert!(missing.projected_default.is_none());
    assert!(missing.warnings.iter().any(|w| w.code == "default.held"));
    case.config.default.strategy = DefaultStrategy::Manual;
    let manual = case.plan(Intent::Update, OBSERVED);
    assert!(manual.projected_default.is_none());
    assert_eq!(count(&manual, "update"), 5);
}

#[test]
fn policy_pins_and_winget_pins_hold_only_affected_products() {
    let mut case = Case::new(true);
    case.config.retention.pinned_majors = vec![8];
    case.config.retention.protected_majors = vec![25];
    case.catalog
        .entries
        .get_mut(&Key::new(11, "temurin"))
        .unwrap()
        .pinned = Some(true);
    case.catalog
        .entries
        .get_mut(&Key::new(17, "temurin"))
        .unwrap()
        .pinned = None;
    let plan = case.plan(Intent::Update, OBSERVED);
    assert_eq!(
        plan.actions
            .iter()
            .map(|a| a.target.major)
            .collect::<Vec<_>>(),
        [25, 27]
    );
    assert!(plan.warnings.iter().any(|w| w.code == "policy.frozen"));
    assert!(plan.warnings.iter().any(|w| w.code == "winget.pinned"));
    assert!(
        plan.blockers
            .iter()
            .any(|b| b.contains("17") && b.contains("pin"))
    );
    case.config.policy.patch = false;
    assert!(case.plan(Intent::Update, OBSERVED).actions.is_empty());
}

#[test]
fn temurin_msi_and_manifest_order_requires_matching_runtime_builds() {
    let mut case = Case::new(true);
    let target = Key::new(17, "temurin");
    let j = case
        .snapshot
        .jdks
        .iter_mut()
        .find(|j| j.major == 17)
        .unwrap();
    let e = case.catalog.entries.get_mut(&target).unwrap();
    j.registration.as_mut().unwrap().version = "17.0.21.10002".into();
    j.runtime_version = Some("17.0.21.1+2".into());
    e.installed = Some("17.0.21.10002".into());
    assert_eq!(e.patch_for(j), Ok(false));
    e.available = "17.0.21.103".into();
    assert!(
        e.patch_for(j).is_err(),
        "installer runtime still identifies +2"
    );
    e.runtime = "17.0.21.1+3".into();
    assert_eq!(e.patch_for(j), Ok(true));
    j.runtime_version = Some("17.0.21.1+4".into());
    assert!(
        e.patch_for(j).is_err(),
        "MSI does not corroborate the installed build"
    );
    j.registration.as_mut().unwrap().version = "17.0.21.10004".into();
    e.installed = Some("17.0.21.10004".into());
    assert!(e.patch_for(j).unwrap_err().contains("Downgrade"));
}

#[test]
fn stale_or_conflicting_evidence_cannot_authorize_an_upgrade() {
    let mut case = Case::new(true);
    assert_eq!(
        count(&case.plan(Intent::Update, OBSERVED + DAY - 1), "update"),
        5
    );
    for now in [OBSERVED - 1, OBSERVED + DAY] {
        let expired = case.plan(Intent::Update, now);
        assert!(expired.actions.is_empty() && expired.offers.is_empty());
        assert!(!expired.blockers.is_empty());
        assert!(expired.projected_default.is_none());
    }
    case.catalog
        .entries
        .get_mut(&Key::new(8, "temurin"))
        .unwrap()
        .review_by = Some(OBSERVED + 5);
    case.catalog.entries.remove(&Key::new(11, "temurin"));
    case.catalog
        .entries
        .get_mut(&Key::new(17, "temurin"))
        .unwrap()
        .installed = None;
    let oracle = case
        .catalog
        .entries
        .get_mut(&Key::new(27, "oracle"))
        .unwrap();
    oracle.installed = Some("27.0.2.0".into());
    let local = case
        .snapshot
        .jdks
        .iter_mut()
        .find(|j| j.major == 27)
        .unwrap();
    local.registration.as_mut().unwrap().version = "27.0.2.0".into();
    local.runtime_version = Some("27.0.2+1".into());
    let partial = case.plan(Intent::Update, OBSERVED + 5);
    assert_eq!(partial.actions.len(), 1);
    assert_eq!(partial.actions[0].target, Key::new(25, "oracle"));
    assert!(partial.projected_default.is_none());
    assert!(partial.blockers.iter().any(|b| b.contains("Downgrade")));
    assert!(partial.blockers.iter().any(|b| b.contains("17")));
}

#[test]
fn later_physical_path_blocks_the_patch_in_preview_but_a_major_alias_is_safe() {
    let mut case = Case::new(true);
    let temp = tempfile::tempdir().unwrap();
    let mut tools = StandIns::default();
    let mut host = six_jdks(temp.path(), &mut tools);
    let snapshot = inspect(&case.config, &host);
    let j = snapshot.jdks.iter().find(|j| j.major == 17).unwrap();
    let alias = j.alias.join("bin");
    host.machine_path.push(j.home.join("bin"));
    for held in [true, false] {
        case.snapshot = inspect(&case.config, &host);
        for j in &mut case.snapshot.jdks {
            j.managed = true;
        }
        let plan = case.plan(Intent::Update, OBSERVED);
        assert_eq!(
            plan.blockers
                .iter()
                .any(|b| b.contains("Machine PATH") && b.contains("jdk-17")),
            held
        );
        assert_eq!(plan.actions.iter().any(|a| a.target.major == 17), !held);
        *host.machine_path.last_mut().unwrap() = alias.clone();
    }
}
