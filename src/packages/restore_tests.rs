use super::*;
use crate::{
    host::Registration,
    lifecycle::Line,
    packages::fixtures::{StandIns, six_jdks},
    winget::Offer,
};
use std::path::Path;

fn missing(root: &Path, k: &Key) -> (Config, Host, Records, Registration, PathBuf) {
    let mut h = six_jdks(root, &mut StandIns::default());
    let mut c = Config::default();
    c.links.root = root.join("global");
    let r = Records::decode(&Default::default()).unwrap();
    let s = r.observe(&c, &h);
    let j = target(&s, k).unwrap().unwrap();
    let p = r.adoption(
        &c,
        &s,
        &Intent::Adopt {
            major: Some(k.major),
            vendor: Some(k.vendor.clone()),
            links: true,
            maven: true,
        },
    );
    let r = r.selection(&c, &s, &p.actions).unwrap();
    let reg = h.registrations.remove(
        h.registrations
            .iter()
            .position(|reg| reg.location == j.home)
            .unwrap(),
    );
    fs::rename(&j.home, root.join("absent")).unwrap();
    (c, h, r, reg, j.alias.clone())
}

#[test]
fn require_a_free_alias_or_own_dangling_temurin_link_and_intact_maven_record() {
    for key in [Key::new(17, "temurin"), Key::new(21, "oracle")] {
        let tmp = tempfile::tempdir().unwrap();
        let (mut c, h, mut r, _, alias) = missing(tmp.path(), &key);
        let check = |c: &Config, r: &Records| absent(c, r, &h, &r.observe(c, &h), &key);
        if key.vendor == "temurin" {
            check(&c, &r).unwrap();
            r.machine.links.clear();
        }
        // No right to replace an external or installer-owned dangling link.
        assert!(check(&c, &r).is_err());
        #[cfg(windows)]
        fs::remove_dir(&alias).unwrap();
        #[cfg(unix)]
        fs::remove_file(&alias).unwrap();
        check(&c, &r).unwrap();
        c.retention.pinned_majors.push(key.major);
        assert!(check(&c, &r).is_err());
        c.retention.pinned_majors.clear();
        let file = h.user_home.as_ref().unwrap().join(".m2/toolchains.xml");
        let before = fs::read_to_string(&file).unwrap();
        fs::write(
            &file,
            before.replace("<configuration>", "<configuration><!-- external -->"),
        )
        .unwrap();
        assert!(check(&c, &r).is_err());
        fs::write(file, before).unwrap();
        fs::create_dir(&alias).unwrap();
        assert!(check(&c, &r).is_err());
    }
}

#[test]
fn restoration_installs_without_upgrade_and_rebinds_only_verified_msi_runtime() {
    let e = Evidence::confirm(Key::new(17,"temurin"),
        Line{lts:true,latest:"17.0.20.1+1".into(),license:None,source:"fixture".into(),review_by:None},
        Offer{version:"17.0.20.101".into(),installer_type:"wix".into(),pinned:None,
        url:"https://github.com/adoptium/temurin17-binaries/releases/download/jdk-17.0.20.1+1/OpenJDK17U-jdk_x64_windows_hotspot_17.0.20.1_1.msi".into(),sha256:"0".repeat(64)},
        None,1).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let (c, mut h, r, mut reg, _) = missing(tmp.path(), &e.key);
    let old = absent(&c, &r, &h, &r.observe(&c, &h), &e.key).unwrap();
    assert!(matches!(operation(&e), PackageOperation::Install(_)));
    // Older restore journals recorded no pin status. Reconcile the observed
    // result without authorizing another installation from that evidence.
    assert!(require_install_offer(&e).unwrap_err().contains("unknown"));
    offer_allowed(&old, &e).unwrap();
    let mut changed = old.clone();
    changed.version = "17.0.20.10001".into();
    offer_allowed(&changed, &e).unwrap();
    changed.version = "17.0.20.10002".into();
    changed.runtime = Some("17.0.20.1+2".into());
    assert!(offer_allowed(&changed, &e).is_err());
    changed.key = Key::new(17, "oracle");
    assert!(offer_allowed(&changed, &e).is_err());
    assert!(reconcile(&c, &r, &h, &e, Some(&old.code)).is_err());
    fs::rename(tmp.path().join("absent"), &reg.location).unwrap();
    reg.product_code = "{00000000-0000-0000-0001-000000000017}".into();
    h.registrations.push(reg.clone());
    assert!(absent(&c, &r, &h, &r.observe(&c, &h), &e.key).is_err());
    assert!(reconcile(&c, &r, &h, &e, Some("unrelated")).is_err());
    let (next, change) = reconcile(&c, &r, &h, &e, Some(&old.code)).unwrap();
    assert_eq!(change.previous_code, Some(old.code));
    assert_eq!(change.product_code, reg.product_code);
    assert!(
        target(&next.observe(&c, &h), &e.key)
            .unwrap()
            .unwrap()
            .managed
    );
}
