//! Command contract tests. The child has no WinGet, Java or Maven on PATH.
use serde_json::Value;
use std::process::{Command, Output};
use zhdpt_jdkm::{
    config::Config,
    host::Host,
    ownership::{self, Records},
    plan::Intent,
    repair::{self, Job, Support},
    store::Store,
};

fn run(args: &[&str], dir: &std::path::Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_jdkm"))
        .current_dir(dir)
        .env("ProgramData", dir)
        .env("ProgramW6432", dir)
        .env("USERPROFILE", dir)
        .env("PATH", "")
        .env_remove("JAVA_HOME")
        .env_remove("M2_HOME")
        .env_remove("MAVEN_HOME")
        .args(args)
        .output()
        .unwrap()
}

fn json_result(output: &Output, code: i32) -> Value {
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["schema"], 1);
    assert_eq!(result["exit_code"], code);
    assert_eq!(result["mode"], "offline");
    assert_eq!(result["actions"].as_array().unwrap().len(), 0);
    result
}

#[test]
fn offline_commands_never_start_setup() {
    let tmp = tempfile::tempdir().unwrap();
    for op in ["list", "current", "doctor", "maven list", "maven doctor"] {
        let mut args = op.split(' ').collect::<Vec<_>>();
        args.extend(["--offline", "--json"]);
        let output = run(&args, tmp.path());
        let code = if cfg!(windows) { 0 } else { 3 };
        let value = json_result(&output, code);
        assert_eq!(value["operation"], op);
        if cfg!(windows) {
            assert_eq!(value["result"], "ok");
            if op == "list" || op == "doctor" {
                assert!(value["jdks"].as_array().unwrap().is_empty());
                assert_eq!(value["managed_count"], 0);
            }
            if op.starts_with("maven") {
                assert_eq!(value["maven"]["managed_count"], 0);
            }
        } else {
            assert!(value["blockers"][0].as_str().unwrap().contains("Windows"));
        }
    }
    assert_eq!(tmp.path().read_dir().unwrap().count(), 0);
}

#[test]
fn invalid_inputs_exit_two_before_inspection() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for args in [
        &["--config", "missing.toml", "--json", "list"][..],
        &["doctor", "--apply", "--json"],
        &["history", "--apply", "--json"],
        &["restore", "21", "--offline", "--json"],
        &[
            "replace",
            "21",
            "--from",
            "oracle",
            "--to",
            "temurin",
            "--apply",
            "--offline",
            "--json",
        ],
        &["uninstall", "21", "--offline", "--apply", "--json"],
        &["release", "21", "--no-proxy", "--json"],
        &["history", "--last", "0", "--json"],
        &["schedule", "status", "--apply", "--json"],
        &["schedule", "enable", "--mode", "unsafe", "--json"],
        &["schedule", "run", "--mode", "full", "--json"],
        &["maintain", "--apply", "--offline", "--json"],
        &["maintain", "--apply", "--retire", "--json"],
        &["setup", "--json"],
        &["install", "21", "--apply", "--offline", "--json"],
        &["adopt", "--all", "--apply", "--dry-run", "--json"],
        &["default", "--highest", "--manual", "--json"],
        &["default", "--manual", "--vendor", "temurin", "--json"],
        &["default", "0", "--json"],
        &["maven", "sync", "--proxy", "http://proxy.invalid", "--json"],
        &["maintain", "--retire", "--json"],
        &["install", "0", "--json"],
        &["adopt", "--json"],
        &["adopt", "--all", "17", "--json"],
        &["search", "--vendor", "wrong", "--json"],
        &[
            "search",
            "--proxy",
            "http://proxy.invalid",
            "--no-proxy",
            "--json",
        ],
        &["update", "--offline", "--no-proxy", "--json"],
        &[
            "install",
            "21",
            "--proxy",
            "http://user:pass@proxy.invalid",
            "--json",
        ],
    ] {
        let value = json_result(&run(args, dir), 2);
        assert!(!value["blockers"].as_array().unwrap().is_empty());
        assert!(!value.to_string().contains("proxy.invalid"));
    }
    assert_eq!(dir.read_dir().unwrap().count(), 0);
    let bad = "network.mode = 'proxy'\nnetwork.url='http://user:pass@proxy.internal'";
    std::fs::write(dir.join("broken.toml"), bad).unwrap();
    let result = run(&["list", "--json", "--config", "broken.toml"], dir);
    json_result(&result, 2);
    assert!(!String::from_utf8_lossy(&result.stdout).contains("pass@proxy"));
    assert_eq!(
        std::fs::read_to_string(dir.join("broken.toml")).unwrap(),
        bad
    );
}

const MISSING_USER: &str = "Published Maven ownership is missing";

// Windows resolves ProgramData through Known Folders independently of the
// child's environment override. An enrolled account's machine record can
// therefore point at a user generation absent from the temporary profile.
// Never read the development user's own Maven state or create a live writer.
fn projected_user_missing(dir: &std::path::Path) -> bool {
    if !cfg!(windows) {
        return false;
    }
    let mut store = ownership::live_store().unwrap();
    store.user = dir.join("AppData/Local/zhdpt/jdkm");
    match store.read() {
        Ok(_) => false,
        Err(reason) => {
            assert!(store.machine.join("state.json").is_file());
            assert_eq!(reason, MISSING_USER);
            true
        }
    }
}

#[test]
fn offline_previews_never_infer_state_or_request_a_package() {
    let tmp = tempfile::tempdir().unwrap();
    let missing_user = projected_user_missing(tmp.path());
    for (op, expected) in [
        ("search --major 21", 3),
        ("install 21", 3),
        ("adopt --all --links --maven", 0),
        ("repair", 0),
        ("maven sync", 0),
        ("default 17 --vendor temurin", 3),
        ("update", 0),
        ("maintain --dry-run", 0),
    ] {
        let mut args = op.split(' ').collect::<Vec<_>>();
        args.extend(["--offline", "--json"]);
        let output = run(&args, tmp.path());
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        if cfg!(windows) {
            // Even an empty synthetic Program Files root uses the actual
            // machine registry. Restricted test accounts may have unreadable keys.
            let incomplete = op.starts_with("adopt")
                && result["warnings"].as_array().unwrap().iter().any(|d| {
                    d["code"] == "registry.partial" || d["code"] == "registry.unavailable"
                });
            let strict = matches!(
                op,
                "adopt --all --links --maven"
                    | "repair"
                    | "maven sync"
                    | "default 17 --vendor temurin"
            );
            let expected = if strict && missing_user {
                assert_eq!(result["blockers"], serde_json::json!([MISSING_USER]));
                3
            } else if incomplete {
                3
            } else {
                expected
            };
            assert_eq!(output.status.code(), Some(expected), "{op} {result}");
            assert_eq!(result["mode"], "preview");
            assert_eq!(result["exit_code"], expected);
            assert_eq!(result["network"], "offline");
            assert!(result["offers"].as_array().unwrap().is_empty());
        } else {
            assert_eq!(output.status.code(), Some(3));
        }
        assert!(result["actions"].as_array().unwrap().is_empty());
    }
    assert_eq!(tmp.path().read_dir().unwrap().count(), 0);
}

#[test]
fn local_previews_distinguish_a_fresh_desktop_from_lost_user_state() {
    let tmp = tempfile::tempdir().unwrap();
    let mut store = Store {
        machine: tmp.path().join("machine"),
        user: tmp.path().join("first-user"),
        sid: "fixture".into(),
    };
    let mut config = Config::default();
    config.links.root = tmp.path().join("links");
    let host = Host {
        program_files: tmp.path().join("packages"),
        user_home: Some(tmp.path().join("profile")),
        ..Default::default()
    };
    let fresh = store.read().unwrap();
    let records = Records::decode(&fresh).unwrap();
    let snapshot = records.observe(&config, &host);
    let adoption = records.adoption(
        &config,
        &snapshot,
        &Intent::Adopt {
            major: None,
            vendor: None,
            links: true,
            maven: true,
        },
    );
    assert!(adoption.blockers.is_empty() && adoption.actions.is_empty());
    let propose = |job: &Job| {
        repair::propose(
            &config,
            &snapshot,
            &records,
            job,
            &Support::default(),
            ("", None),
        )
    };
    for job in [Job::Repair, Job::Sync] {
        assert!(propose(&job).unwrap().actions.is_empty());
    }
    assert!(propose(&Job::Default(None)).is_err());
    assert_eq!(tmp.path().read_dir().unwrap().count(), 0);
    records.publish(&store.lock().unwrap(), &fresh).unwrap();
    assert!(store.read().unwrap().user.is_some());
    store.user = tmp.path().join("empty-profile");
    assert_eq!(store.read().unwrap_err(), MISSING_USER);
    assert!(!store.user.exists());
}

#[test]
fn help_and_version_are_available_before_configuration() {
    let tmp = tempfile::tempdir().unwrap();
    let help = run(&["--help"], tmp.path());
    assert!(help.status.success());
    assert!(String::from_utf8_lossy(&help.stdout).contains("read-only"));
    let version = run(&["--version"], tmp.path());
    assert!(version.status.success());
    assert!(String::from_utf8_lossy(&version.stdout).contains(env!("CARGO_PKG_VERSION")));
}
