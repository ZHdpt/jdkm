use super::*;
use crate::store::Store;
use Edit::*;
use std::fs;

fn require() -> Edit {
    Require(Key::new(21, "temurin"))
}

#[test]
fn journal_replays_only_the_exact_approved_migration_once() {
    let temp = tempfile::tempdir().unwrap();
    let s = Store {
        machine: temp.path().join("machine"),
        user: temp.path().join("user"),
        sid: "fixture".into(),
    };
    let writer = s.lock().unwrap();
    let path = s.machine.join("config.toml");
    let ops = [Migrate {
        from: Key::new(21, "oracle"),
        to: Key::new(21, "temurin"),
    }];
    let unchanged = Change::prepare(b"", &ops).unwrap();
    assert!(!unchanged.changed());
    unchanged.check(&s).unwrap();
    assert_eq!(unchanged.proposed(&s).unwrap(), Config::default());
    unchanged.publish(&s, &writer).unwrap();
    assert!(!path.exists());

    let before = b"# private endpoint\r\ndistribution.overrides.'21' = 'oracle'\r\n";
    fs::write(&path, before).unwrap();
    assert!(unchanged.proposed(&s).is_err());
    let change = Change::prepare(before, &ops).unwrap();
    let json = serde_json::to_string(&change).unwrap();
    assert!(!json.contains("private endpoint"));
    let change: Change = serde_json::from_str(&json).unwrap();
    assert!(change.changed());
    change.check(&s).unwrap();
    let expected = change.proposed(&s).unwrap();
    assert_eq!(expected.distribution.overrides["21"], "temurin");
    change.publish(&s, &writer).unwrap();
    assert!(change.check(&s).is_err());
    assert_eq!(change.proposed(&s).unwrap(), expected);
    change.publish(&s, &writer).unwrap();
    assert_eq!(
        fs::read_dir(s.machine.join("private/backups"))
            .unwrap()
            .count(),
        1
    );
    fs::write(&path, "# unrelated").unwrap();
    assert!(change.check(&s).is_err());
    assert!(change.proposed(&s).is_err());
    assert!(change.publish(&s, &writer).is_err());
    assert_eq!(fs::read_to_string(path).unwrap(), "# unrelated");
}

#[test]
fn initialize_and_save_preserve_comments_and_omitted_automation_mode() {
    assert_eq!(edit("", &[Init]).unwrap(), "schema = 1\n");
    assert!(edit("# keep", &[Init]).is_err());
    let source = "\u{feff}# café\r\n[policy] # settings\r\npatch = false\r\n[automation]\r\n# enabled = false\r\n";
    let out = edit(source, &[require()]).unwrap();
    assert_eq!(
        out,
        "\u{feff}# café\r\n[policy] # settings\r\nensure_lts = [21]\r\npatch = false\r\n[automation]\r\n# enabled = false\r\n[distribution.overrides]\r\n\"21\" = \"temurin\"\r\n"
    );
    assert_eq!(edit(&out, &[require()]).unwrap(), out);
    assert!(edit(&out, &[Require(Key::new(21, "oracle"))]).is_err());
}

#[test]
fn edit_only_requested_ranges_in_arrays_and_overrides() {
    let old = "[policy]\nensure_lts = [\n   8, # legacy\n   17 # keep\n]\n[distribution.overrides]\n'17'='oracle'\n";
    let out = edit(old, &[require()]).unwrap();
    assert!(out.contains("8, # legacy\n   17, # keep\n   21,\n]"));
    assert!(out.contains("'17'='oracle'"));
    let changed = edit(&out, &[Withdraw(8), Withdraw(21)]).unwrap();
    assert!(changed.contains("# legacy"));
    assert!(changed.contains("# keep"));
    let c = Config::parse(&changed).unwrap();
    assert_eq!(c.policy.ensure_lts, [17]);
    assert_eq!(c.distribution.overrides["21"], "temurin");
    let simple = "[policy]\nensure_lts = [8, 21] # keep";
    assert_eq!(
        edit(simple, &[Withdraw(21)]).unwrap(),
        "[policy]\nensure_lts = [8] # keep"
    );
}

#[test]
fn insert_into_existing_inline_and_dotted_tables() {
    for before in [
        "",
        "policy.patch = false\ndistribution.overrides.'17'='oracle'",
        "[distribution]\npreference = ['temurin','oracle']",
        "[distribution]\noverrides = { '17' = 'oracle' }",
        "policy = {patch=false}\n[distribution.overrides]",
        "[policy]\nensure_lts = [0x11,]\n# [distribution.overrides]",
    ] {
        let out = edit(before, &[require()]).unwrap_or_else(|e| panic!("{before}: {e}"));
        let c = Config::parse(&out).unwrap();
        assert!(c.policy.ensure_lts.contains(&21));
        assert_eq!(c.distribution.overrides["21"], "temurin");
    }
}

#[test]
fn migration_only_changes_specific_rules_and_release_preserves_overrides() {
    let migrate = Migrate {
        from: Key::new(21, "oracle"),
        to: Key::new(21, "temurin"),
    };
    assert_eq!(edit("", std::slice::from_ref(&migrate)).unwrap(), "");
    let old = "[distribution.overrides]\n'21' = 'oracle' # JDK\n'27' = 'oracle'\n[default]\nstrategy='fixed'\nmajor=21\nvendor=\"oracle\"\n[policy]\nfeature_major=21\nfeature_vendor='oracle' # note";
    let out = edit(old, &[migrate]).unwrap();
    assert!(out.contains("'21' = 'temurin' # JDK"));
    assert!(out.contains("'27' = 'oracle'"));
    assert!(out.contains("vendor=\"temurin\""));
    assert!(out.contains("feature_vendor='temurin' # note"));
    let cleared = edit(&out, &[StopTrack, ClearDefault]).unwrap();
    let c = Config::parse(&cleared).unwrap();
    assert_eq!(c.default.strategy, DefaultStrategy::Manual);
    assert!(c.default.vendor.is_none() && c.default.major.is_none());
    assert!(c.policy.feature_vendor.is_none() && c.policy.feature_major.is_none());
    assert!(cleared.contains("# note"));
    assert_eq!(c.distribution.overrides["21"], "temurin");
}

#[test]
fn publish_checks_lock_original_and_backup() {
    let root = tempfile::tempdir().unwrap();
    let s = Store {
        machine: root.path().join("machine"),
        user: root.path().join("user"),
        sid: "fixture".into(),
    };
    let writer = s.lock().unwrap();
    let profile = s.machine.join("config.toml");
    let original = "# initial\nschema = 1\n";
    publish(&s, &writer, &[], original).unwrap();
    let changed = edit(original, &[require()]).unwrap();
    assert!(publish(&s.clone(), &writer, original.as_bytes(), &changed).is_err());
    assert!(publish(&s, &writer, b"other", &changed).is_err());
    assert!(publish(&s, &writer, original.as_bytes(), "unknown=1").is_err());
    assert_eq!(fs::read_to_string(&profile).unwrap(), original);
    publish(&s, &writer, original.as_bytes(), &changed).unwrap();
    publish(&s, &writer, changed.as_bytes(), &changed).unwrap();
    let backups = fs::read_dir(s.machine.join("private/backups"))
        .unwrap()
        .map(|f| fs::read_to_string(f.unwrap().path()).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(backups, [original]);
    assert_eq!(fs::read_to_string(profile).unwrap(), changed);
}
