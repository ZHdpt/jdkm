use super::*;
use serde_json::json;

fn account(root: &Path, name: &str) -> Store {
    Store {
        machine: root.join("Program Data"),
        user: root.join("Users").join(name),
        sid: name.into(),
    }
}

#[test]
fn first_read_is_pure_and_empty_setup_is_persistent() {
    let temp = tempfile::tempdir().unwrap();
    let store = account(temp.path(), "a");
    let empty = store.read().unwrap();
    assert_eq!(empty, View::default());
    assert!(!store.machine.exists() && !store.user.exists());
    let writer = store.lock().unwrap();
    let machine = json!({"jdks":[],"links":[]});
    let user = json!({"maven":[]});
    writer.commit(&empty, &machine, &user).unwrap();
    let initialized = store.read().unwrap();
    assert!(initialized.revision.is_some());
    assert_eq!(initialized.machine.as_ref(), Some(&machine));
    assert_eq!(initialized.user.as_ref(), Some(&user));
    writer.commit(&initialized, &machine, &user).unwrap();
    assert_eq!(store.read().unwrap(), initialized);
    assert!(!store.machine.join(JOURNAL).exists());
}

#[test]
fn competing_initializer_and_obsolete_selection_cannot_commit() {
    let temp = tempfile::tempdir().unwrap();
    let a = account(temp.path(), "a");
    let b = account(temp.path(), "b");
    let original = b.read().unwrap();
    let writer = a.lock().unwrap();
    assert!(a.lock().is_err() && b.lock().is_err());
    writer
        .commit(&original, &json!({"jdks":[17]}), &json!({"maven":[17]}))
        .unwrap();
    drop(writer);
    let second = b.lock().unwrap();
    assert!(second.commit(&original, &json!({}), &json!({})).is_err());
    assert_eq!(b.read().unwrap().machine, Some(json!({"jdks":[17]})));
    assert!(!b.user.exists());
}

#[test]
fn second_account_keeps_prior_user_ownership_without_importing_it() {
    let temp = tempfile::tempdir().unwrap();
    let a = account(temp.path(), "a");
    let b = account(temp.path(), "b");
    let packages = json!([17, 21]);
    let first = json!({"entries":["private-label-a"]});
    a.lock()
        .unwrap()
        .commit(&View::default(), &packages, &first)
        .unwrap();
    let bv = b.read().unwrap();
    assert_eq!(bv.machine.as_ref(), Some(&packages));
    assert_eq!(bv.user, None);
    assert!(bv.revision.is_some());
    let file = fs::read(a.user.join(USER)).unwrap();
    b.lock()
        .unwrap()
        .commit(&bv, &packages, &json!({"entries":[21]}))
        .unwrap();
    let av = a.read().unwrap();
    assert_eq!(av.user.as_ref(), Some(&first));
    assert_eq!(fs::read(a.user.join(USER)).unwrap(), file);
    assert_ne!(av.revision, bv.revision);
    assert!(
        !fs::read_to_string(a.machine.join(STATE))
            .unwrap()
            .contains("private-label-a")
    );
    a.lock()
        .unwrap()
        .commit(&av, &json!([17, 21, 25]), &first)
        .unwrap();
    let bv = b.read().unwrap();
    assert_eq!(bv.machine, Some(json!([17, 21, 25])));
    assert_eq!(bv.user, Some(json!({"entries":[21]})));
}

#[test]
fn interruption_never_publishes_a_partial_selection() {
    for existing in [false, true] {
        for stop in ["journal", "staged", "published"] {
            let temp = tempfile::tempdir().unwrap();
            let store = account(temp.path(), "a");
            let writer = store.lock().unwrap();
            if existing {
                writer
                    .commit(
                        &View::default(),
                        &json!({"jdks":[8]}),
                        &json!({"entries":[8]}),
                    )
                    .unwrap();
            }
            let original = store.read().unwrap();
            let machine = json!({"jdks":[17]});
            let user = json!({"entries":[17]});
            let failed = writer.publish(&original, &machine, &user, |step| {
                let observed = store.read()?;
                if step == "published" {
                    assert_eq!(observed.machine.as_ref(), Some(&machine));
                    assert_eq!(observed.user.as_ref(), Some(&user));
                    assert_ne!(observed.revision, original.revision);
                } else {
                    assert_eq!(observed, original);
                }
                if step == stop {
                    Err("interrupted".into())
                } else {
                    Ok(())
                }
            });
            assert_eq!(failed.unwrap_err(), "interrupted");
            drop(writer);
            let before_recovery = store.read().unwrap();
            let other = account(temp.path(), "b");
            assert!(other.lock().unwrap().recover().is_err());
            let next = store.lock().unwrap();
            assert!(store.machine.join(JOURNAL).exists());
            next.recover().unwrap();
            next.recover().unwrap();
            assert_eq!(store.read().unwrap(), before_recovery);
            assert_eq!(before_recovery == original, stop != "published");
            assert!(!store.machine.join(JOURNAL).exists());
            if !existing && stop != "published" {
                assert!(!store.user.join(USER).exists());
            }
        }
    }
}

#[test]
fn malformed_missing_or_replaced_records_block_writes() {
    for failure in [
        "corrupt",
        "missing-machine",
        "missing-user",
        "different-account",
        "user-rewrite",
        "machine-rewrite",
    ] {
        let temp = tempfile::tempdir().unwrap();
        let s = account(temp.path(), "a");
        let m = s.machine.join(STATE);
        let u = s.user.join(USER);
        let w = s.lock().unwrap();
        w.commit(&View::default(), &json!([17]), &json!([17]))
            .unwrap();
        match failure {
            "corrupt" => fs::write(&m, b"broken").unwrap(),
            "missing-machine" => fs::remove_file(&m).unwrap(),
            "missing-user" => fs::remove_file(&u).unwrap(),
            "different-account" | "user-rewrite" => {
                let mut user = s.user_file().unwrap().unwrap();
                if failure == "different-account" {
                    user.sid = "b".into();
                } else {
                    user.latest.data = json!([21]);
                }
                save(&u, &user).unwrap();
            }
            _ => {
                let mut envelope = serde_json::from_slice::<Value>(&fs::read(&m).unwrap()).unwrap();
                envelope["record"]["machine"] = json!([21]);
                fs::write(&m, bytes(&envelope).unwrap()).unwrap();
            }
        }
        assert!(s.read().is_err(), "{failure}");
        assert!(w.recover().is_err(), "{failure}");
        assert!(
            w.commit(&View::default(), &json!([]), &json!([])).is_err(),
            "{failure}"
        );
    }
}

#[test]
fn published_ownership_drift_blocks_recovery_and_retains_journal() {
    let temp = tempfile::tempdir().unwrap();
    let store = account(temp.path(), "a");
    let writer = store.lock().unwrap();
    let failed = writer.publish(&View::default(), &json!([17]), &json!([17]), |step| {
        if step == "published" {
            fs::write(store.user.join(USER), b"damaged").unwrap();
        }
        Ok(())
    });
    assert!(failed.is_err());
    assert!(writer.recover().is_err());
    assert!(store.machine.join(JOURNAL).exists());
    assert!(store.read().is_err());
}

#[test]
fn write_atomic_rejects_traversal_before_touching_files() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let target = root.join("untouched.json");
    fs::write(&target, b"expected").unwrap();
    assert!(
        write_atomic(
            &root.join("child").join("..").join("untouched.json"),
            b"unexpected"
        )
        .is_err()
    );
    assert_eq!(fs::read(target).unwrap(), b"expected");
}
