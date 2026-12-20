//! No test registers, launches or removes a Windows task. Simulate the
//! protected record and the observed definition separately.
use super::*;
use definition::*;

const SID: &str = "S-1-5-21-11-22-33-1001";
const A: &str = "0123456789abcdef0123456789abcdef";
const B: &str = "fedcba9876543210fedcba9876543210";

fn fixture(path: &Path, mode: &str, profile: &str, nonce: &str) -> Checked<Enrollment> {
    let c = Config::parse(profile)?;
    let d = LocalDate {
        year: 2026,
        month: 12,
        day: 20,
        weekday: 0,
        hour: 15,
        minute: 30,
    };
    let s = &c.schedule;
    let start = d.next(&s.frequency, &s.day, &s.time)?;
    bind(mode, SID, &c, path, profile.as_bytes(), nonce.into(), start)
}

fn exe(root: &Path) -> PathBuf {
    let dir = root.join("JDK & 工具");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("jdkm.exe");
    fs::write(&path, b"stand-in").unwrap();
    path
}

#[test]
fn fresh_and_reenabled_tasks_never_grant_implicit_full_maintenance() {
    let temp = tempfile::tempdir().unwrap();
    let exe = exe(temp.path());
    let first = fixture(&exe, "full", "", A).unwrap();
    let patch = fixture(&exe, "patch", "", B).unwrap();
    let c = Config::default();
    assert!(check_run(&patch, SID, &c, &exe, b"", A).is_err());
    assert_eq!(check_run(&patch, SID, &c, &exe, b"", B), Ok(Scope::Patch));
    assert!(inspect(&patch, &xml(&first).unwrap()).is_err());
    assert!(fixture(&exe, "full", "automation.enabled=false", B).is_err());
    assert!(fixture(&exe, "upgrade", "", B).is_err());
    assert!(check_run(&first, "S-1-5-18", &c, &exe, b"", A).is_err());
    assert!(check_run(&first, "S-1-5-21-11-22-33-1002", &c, &exe, b"", A).is_err());
    let mut service = first.clone();
    service.sid = "S-1-5-18".into();
    assert!(xml(&service).is_err());
}

#[test]
fn application_and_profile_changes_invalidate_the_generation() {
    let temp = tempfile::tempdir().unwrap();
    let exe = exe(temp.path());
    let profile =
        "automation.mode='patch'\nnetwork.mode='proxy'\nnetwork.url='http://proxy.invalid:8080'";
    let c = Config::parse(profile).unwrap();
    let task = fixture(&exe, "full", profile, A).unwrap();
    assert_eq!(task.mode, "patch");
    assert!(
        !serde_json::to_string(&task)
            .unwrap()
            .contains("proxy.invalid")
    );
    assert!(!xml(&task).unwrap().contains("proxy.invalid"));
    for changed in [
        "automation.mode='full'",
        "automation.mode='check'",
        "automation.enabled=false",
        "",
        "network.mode='direct'",
    ] {
        let c = Config::parse(changed).unwrap();
        assert!(check_run(&task, SID, &c, &exe, changed.as_bytes(), A).is_err());
    }
    assert!(
        check_run(
            &task,
            SID,
            &c,
            &temp.path().join("jdkm.exe"),
            profile.as_bytes(),
            A
        )
        .is_err()
    );
    fs::write(&exe, b"new version").unwrap();
    assert!(check_run(&task, SID, &c, &exe, profile.as_bytes(), A).is_err());
}

#[test]
fn simulated_authority_never_exceeds_either_limit() {
    let temp = tempfile::tempdir().unwrap();
    let exe = exe(temp.path());
    let modes = ["check", "patch", "maintain", "full"];
    for (n, enrolled) in modes.iter().enumerate() {
        for (i, configured) in modes.iter().enumerate() {
            let profile = format!("[automation]\nenabled=true\nmode='{configured}'");
            let c = Config::parse(&profile).unwrap();
            let e = fixture(&exe, enrolled, &profile, A).unwrap();
            let scope = check_run(&e, SID, &c, &exe, profile.as_bytes(), A).unwrap();
            assert_eq!(scope.as_str(), modes[i.min(n)]);
            assert_eq!(serde_json::to_value(&e).unwrap()["mode"], scope.as_str());
            assert_eq!(
                matches!(scope.intent(), Intent::Update),
                scope == Scope::Patch
            );
            assert_eq!(
                matches!(scope.retirement(&c), Retirement::Full),
                i == 3 && n == 3
            );
        }
    }
}

#[test]
fn a_recorded_mode_above_the_profile_limit_invalidates_the_grant() {
    let temp = tempfile::tempdir().unwrap();
    let exe = exe(temp.path());
    let raw = "automation.mode='patch'";
    let c = Config::parse(raw).unwrap();
    let mut e = fixture(&exe, "full", raw, A).unwrap();
    assert_eq!(e.mode, "patch");
    e.mode = "full".into();
    let reason = check_run(&e, SID, &c, &exe, raw.as_bytes(), A).unwrap_err();
    assert!(reason.contains("authorized mode changed"));
}

#[test]
fn authorization_reloads_the_published_generation_before_live_checks() {
    let temp = tempfile::tempdir().unwrap();
    let exe = exe(temp.path());
    let store = Store {
        machine: temp.path().join("machine"),
        user: temp.path().join("user"),
        sid: SID.into(),
    };
    let e = fixture(&exe, "full", "", A).unwrap();
    let replacement = fixture(&exe, "patch", "", B).unwrap();
    let c = Config::default();
    let refused = || {
        let reason = authorize(&store, &e, &c, b"", A).unwrap_err();
        assert!(reason.contains("replaced or revoked"));
    };
    refused();
    let writer = store.lock().unwrap();
    writer.set_enrollment(Some(&e)).unwrap();
    assert_eq!(store.enrollment().unwrap(), Some(e.clone()));
    writer.set_enrollment(Some(&replacement)).unwrap();
    refused();
    writer.set_enrollment(None).unwrap();
    refused();
}

#[test]
fn scheduled_definition_rejects_extra_actions_and_revoked_authority() {
    let temp = tempfile::tempdir().unwrap();
    let exe = exe(temp.path());
    let e = fixture(&exe, "check", "", A).unwrap();
    assert_eq!(e.start, "2026-12-26T03:00:00");
    let text = xml(&e).unwrap();
    let bytes = encode(&text);
    assert_eq!(decode(&bytes).unwrap(), text);
    assert!(decode(&bytes[..bytes.len() - 1]).is_err());
    assert!(inspect(&e, &text).unwrap());
    assert!(text.contains("JDK &amp; 工具"));
    let off = text.replace(
        "<Enabled>true</Enabled><ExecutionTimeLimit>",
        "<Enabled>false</Enabled><ExecutionTimeLimit>",
    );
    assert!(!inspect(&e, &off).unwrap());
    for altered in [
        text.replace(SID, "S-1-5-18"),
        text.replace("InteractiveToken", "ServiceAccount"),
        text.replace("HighestAvailable", "LeastPrivilege"),
        text.replace("</Actions>", "<Exec/></Actions>"),
        text.replace("jdkm.exe", "jvm.exe"),
        text.replace("schedule run", "maintain --retire"),
        text.replace("<Saturday/>", "<Monday/>"),
        text.replace("</CalendarTrigger>", "<Repetition/></CalendarTrigger>"),
        text.replace(
            "</Settings>",
            "<RestartOnFailure><Count>3</Count></RestartOnFailure></Settings>",
        ),
        text.replace("<StartWhenAvailable>true", "<StartWhenAvailable>false"),
        text.replace("03:00:00", "04:00:00"),
        text.replace(A, B),
    ] {
        assert!(inspect(&e, &altered).is_err());
    }
}

#[test]
fn calendar_skips_short_months_and_accepts_daily_monthly_and_weekly() {
    let temp = tempfile::tempdir().unwrap();
    let exe = exe(temp.path());
    let d = LocalDate {
        year: 2028,
        month: 1,
        day: 31,
        weekday: 1,
        hour: 3,
        minute: 0,
    };
    assert_eq!(
        d.next("monthly", "31", "03:00").unwrap(),
        "2028-03-31T03:00:00"
    );
    assert_eq!(
        d.next("monthly", "29", "02:00").unwrap(),
        "2028-02-29T02:00:00"
    );
    assert_eq!(
        d.next("daily", "x", "02:59").unwrap(),
        "2028-02-01T02:59:00"
    );
    assert_eq!(
        d.next("weekly", "monday", "03:01").unwrap(),
        "2028-01-31T03:01:00"
    );
    for spec in [
        "frequency='daily'\nrun_if_missed=false",
        "frequency='monthly'\nday='31'",
        "frequency='weekly'\nday='wednesday'",
    ] {
        let task = fixture(&exe, "maintain", &format!("[schedule]\n{spec}"), A).unwrap();
        assert!(inspect(&task, &xml(&task).unwrap()).unwrap());
    }
}
