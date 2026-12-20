//! Command contract tests. The child has no WinGet, Java or Maven on PATH.
use serde_json::Value;
use std::process::{Command, Output};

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
        &["maintain", "--json"],
    ] {
        let value = json_result(&run(args, dir), 2);
        assert!(!value["blockers"].as_array().unwrap().is_empty());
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
