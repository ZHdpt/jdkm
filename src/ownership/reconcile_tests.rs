use super::*;
use crate::{Diagnostic, plan::Intent, retention::Transition};
use std::{fs, path::Path};

mod fixtures {
    include!("../../tests/support/mod.rs");
}

fn desktop(root: &Path) -> (Host, Config, Records) {
    let h = fixtures::six_jdks(root, &mut fixtures::StandIns::default());
    let mut c = Config::default();
    c.links.root = h.program_files.join("zhdpt/jdkm");
    let r = Records::decode(&Default::default()).unwrap();
    let s = r.observe(&c, &h);
    let intent = Intent::Adopt {
        major: None,
        vendor: None,
        links: true,
        maven: true,
    };
    let r = r
        .selection(&c, &s, &r.adoption(&c, &s, &intent).actions)
        .unwrap();
    assert_eq!(r.machine.packages.len(), 6);
    (h, c, r)
}

#[test]
fn absence_requires_complete_evidence_and_never_adopts_a_replacement() {
    let temp = tempfile::tempdir().unwrap();
    let (mut h, mut c, r) = desktop(temp.path());
    let k = Key::new(21, "oracle");
    let old = r.machine.packages.iter().find(|p| p.key == k).unwrap();
    let index = h
        .registrations
        .iter()
        .position(|p| p.product_code == old.code)
        .unwrap();
    let mut reg = h.registrations.remove(index);
    // The MSI disappeared but its home remains.
    assert!(r.missing(&c, &h, &r.observe(&c, &h)).is_empty());
    let removed = temp.path().join("removed");
    fs::rename(&old.home, &removed).unwrap();
    let missing = r.observe(&c, &h);
    assert_eq!(r.missing(&c, &h, &missing), std::slice::from_ref(old));
    for code in [
        "ownership.package_conflict",
        "ownership.missing",
        "maven.ownership_conflict",
    ] {
        assert!(missing.diagnostics.iter().any(|d| d.code == code));
    }
    assert_eq!(missing.jdks.iter().filter(|j| j.managed).count(), 5);
    for code in [
        "registry.partial",
        "registry.unavailable",
        "inventory.discovery",
        "inventory.unmatched_product",
    ] {
        h.diagnostics.push(Diagnostic::warning(code, "incomplete"));
        let s = r.observe(&c, &h);
        assert!(!s.diagnostics.iter().any(|d| d.code == "ownership.missing"));
        h.diagnostics.pop();
    }
    c.distribution.allowed = vec!["temurin".into()];
    assert!(r.missing(&c, &h, &r.observe(&c, &h)).is_empty());
    c.distribution.allowed.push("oracle".into());
    // A stale registration alone still prevents declaring the product gone.
    h.registrations.push(reg.clone());
    assert!(r.missing(&c, &h, &r.observe(&c, &h)).is_empty());
    reg.location.set_file_name("replacement");
    reg.product_code = "{ABCDEF00-0000-0000-0000-000000000021}".into();
    *h.registrations.last_mut().unwrap() = reg.clone();
    assert!(r.missing(&c, &h, &missing).is_empty());
    fs::rename(removed, &reg.location).unwrap();
    let changed = r.observe(&c, &h);
    assert!(
        changed
            .jdks
            .iter()
            .any(|j| j.home == reg.location && j.status == "candidate" && !j.managed)
    );
    assert!(r.missing(&c, &h, &changed).is_empty());
    assert!(
        changed
            .diagnostics
            .iter()
            .any(|d| d.code == "ownership.package_conflict")
    );
}

#[test]
fn release_is_an_in_memory_detachment_scoped_to_the_recorded_product() {
    let temp = tempfile::tempdir().unwrap();
    let (h, c, mut r) = desktop(temp.path());
    let k = Key::new(17, "temurin");
    let other = Key::new(27, "oracle");
    let install = r
        .machine
        .packages
        .iter()
        .find(|p| p.key == k)
        .unwrap()
        .clone();
    let alias = h.program_files.join("Eclipse Adoptium/latest/jdk-17");
    let xml = h.user_home.as_ref().unwrap().join(".m2/toolchains.xml");
    let bytes = fs::read(&xml).unwrap();
    r.machine.active = Some(k.clone());
    r.machine.track = Some(k.clone());
    r.machine.vendor_defaults = vec![k.clone(), other.clone()];
    r.machine.retained_lts = vec![k.clone(), other.clone()];
    r.machine.installation = r.entries(&c).to_vec();
    r.machine.transitions.push(Transition {
        predecessor: k.clone(),
        successor: Key::new(21, "temurin"),
        product_code: install.code.clone(),
        verified_at: 10,
        eol_at: None,
    });
    let before = r.clone();
    r.release(&k).unwrap();
    assert!(r.machine.active.is_none() && r.machine.track.is_none());
    assert_eq!(r.machine.vendor_defaults, std::slice::from_ref(&other));
    assert_eq!(r.machine.retained_lts, [other]);
    assert!(r.machine.transitions.is_empty());
    assert_eq!(r.machine.links.len() + 1, before.machine.links.len());
    assert!(r.machine.links.iter().all(|l| l.target != install.home));
    for rows in [r.entries(&c), r.machine.installation.as_slice()] {
        assert_eq!(rows.len(), 5);
        assert!(rows.iter().all(|t| t.major != k.major));
    }
    assert_eq!(fs::read(xml).unwrap(), bytes);
    assert!(alias.join("bin/java.exe").is_file());
    let s = r.observe(&c, &h);
    assert_eq!(s.jdks.iter().filter(|j| j.managed).count(), 5);
    assert!(
        s.jdks
            .iter()
            .any(|j| j.major == 17 && j.alias_valid && !j.managed)
    );
    assert!(r.release(&k).is_err());
}

#[test]
fn a_successor_dependency_blocks_release_before_any_record_changes() {
    let temp = tempfile::tempdir().unwrap();
    let (_, _, mut r) = desktop(temp.path());
    let k = Key::new(27, "oracle");
    r.machine.transitions.push(Transition {
        predecessor: Key::new(26, "oracle"),
        successor: k.clone(),
        product_code: "fixture".into(),
        verified_at: 10,
        eol_at: Some(20),
    });
    let original = r.clone();
    assert!(r.release(&k).is_err());
    assert_eq!(r, original);
}
