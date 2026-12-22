use super::*;
use crate::{
    lifecycle::Line,
    packages::fixtures::{StandIns, six_jdks},
    winget::Offer,
};

fn offer() -> Evidence {
    Evidence::confirm(
        Key::new(21, "temurin"),
        Line { lts: true, latest: "21.0.13.1+2".into(), license: None, source: "fixture".into(), review_by: None },
        Offer {version:"21.0.13.102".into(),installer_type:"wix".into(),pinned:None,
            url:"https://github.com/adoptium/temurin21-binaries/releases/download/jdk-21.0.13.1%2B2/OpenJDK21U-jdk_x64_windows_hotspot_21.0.13.1_2.msi".into(),sha256:"0".repeat(64)},
        None, 1
    ).unwrap()
}

#[test]
fn temporary_pair_binds_original_product_profile_and_selection() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store {
        machine: tmp.path().join("machine"),
        user: tmp.path().join("user"),
        sid: "fixture".into(),
    };
    let h = six_jdks(tmp.path(), &mut StandIns::default());
    let r = Records::decode(&Default::default()).unwrap();
    let c = Config::default();
    let s = r.observe(&c, &h);
    let p = r.adoption(
        &c,
        &s,
        &Intent::Adopt {
            major: Some(21),
            vendor: Some("oracle".into()),
            links: true,
            maven: true,
        },
    );
    let mut r = r.selection(&c, &s, &p.actions).unwrap();
    let b = Binding {
        source: r.machine.packages[0].clone(),
        active: None,
        profile: profile::Change::prepare(&[], &[]).unwrap(),
    };
    let temp = b.config(&store, &r).unwrap();
    assert_eq!(temp.default.strategy, DefaultStrategy::Manual);
    assert_eq!(temp.distribution.uniqueness, Uniqueness::VendorMajor);
    assert!(!temp.maven.auto_sync && !temp.links.manage_vendor_current);
    // A pending journal may predate pin evidence on absent products.
    let mut e = offer();
    b.verify(&store, &temp, &r, &h, &e).unwrap();
    assert!(
        precondition(&temp, &r, &s, &e, false)
            .unwrap_err()
            .contains("unknown")
    );
    e.pinned = Some(true);
    assert!(
        precondition(&temp, &r, &s, &e, false)
            .unwrap_err()
            .contains("pinned")
    );
    e.pinned = Some(false);
    assert!(precondition(&c, &r, &s, &e, false).is_err());
    assert_eq!(precondition(&temp, &r, &s, &e, false).unwrap(), None);
    assert!(b.verify(&store, &c, &r, &h, &e).is_err());
    let mut bad = e.clone();
    bad.key.major = 25;
    assert!(b.verify(&store, &temp, &r, &h, &bad).is_err());
    r.machine.active = Some(b.source.key.clone());
    assert!(b.verify(&store, &temp, &r, &h, &e).is_err());
    r.machine.active = None;
    r.machine.packages[0].code.push('X');
    assert!(b.verify(&store, &temp, &r, &h, &e).is_err());
    fs::create_dir_all(&store.machine).unwrap();
    fs::write(store.machine.join("config.toml"), "# changed").unwrap();
    assert!(b.config(&store, &r).is_err());
    assert!(
        b.retry(&e.key)
            .contains("replace 21 --from oracle --to temurin")
    );
}

#[test]
fn pre_migration_install_journal_does_not_authorize_an_overlap() {
    let entry = serde_json::json!({
        "sid":"fixture", "base":null, "stage":"Installed", "started_at":1, "offer":offer(),
        "prior":null,"environment":{"path":null,"home":null},"observed_code":null
    });
    let op: Pending = serde_json::from_value(entry).unwrap();
    assert!(op.successor.is_none());
    assert!(serde_json::to_value(op).unwrap().get("successor").is_none());
}
