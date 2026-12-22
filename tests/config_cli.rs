//! Invalid mutations must be rejected before opening enrollment or the network.
use serde_json::Value;
use std::process::Command;

#[test]
fn save_requires_a_single_major_and_the_machine_profile() {
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("profile.toml");
    std::fs::write(&config, b"# untouched\n").unwrap();
    for args in [
        &["adopt", "--all", "--save"][..],
        &["install", "21", "--save", "--config", "profile.toml"],
        &["adopt", "17", "--save", "--config", "profile.toml"],
        &["update", "--save"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_jdkm"))
            .current_dir(tmp.path())
            .args(args)
            .args(["--json", "--offline"])
            .output()
            .unwrap();
        let json: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?} {json}");
        assert_eq!(json["exit_code"], 2);
    }
    assert_eq!(std::fs::read(config).unwrap(), b"# untouched\n");
}

#[test]
fn profile_reference_describes_the_builtin_defaults() {
    use zhdpt_jdkm::config::Config;
    let parsed = Config::parse(include_str!("../docs/configuration-reference.toml")).unwrap();
    assert_eq!(parsed, Config::default());
}
