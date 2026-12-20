//! Offline M1 demonstration against a temporary, synthetic six-JDK machine.
mod support;
use std::fs;
use std::path::{Path, PathBuf};
use support::{StandIns, directory_link, six_jdks};
use zhdpt_jdkm::{config::Config, host::Registration, inspect};

#[test]
fn offline_inventory_is_repeatable_without_setup_or_adoption() {
    let dir = tempfile::tempdir().unwrap();
    let mut tools = StandIns::default();
    let host = six_jdks(dir.path(), &mut tools);
    let file = dir.path().join("user/.m2/toolchains.xml");
    let original = fs::read(&file).unwrap();
    let mut config = Config::default();
    config.links.root = host.program_files.join("zhdpt/jdkm");

    let first = inspect(&config, &host);
    let majors: Vec<_> = first.jdks.iter().map(|jdk| jdk.major).collect();
    assert_eq!(majors, [8, 11, 17, 21, 25, 27]);
    for jdk in &first.jdks {
        assert_eq!(
            jdk.vendor,
            if jdk.major < 21 { "temurin" } else { "oracle" }
        );
        assert!(
            jdk.alias_valid && !jdk.managed && jdk.status == "candidate",
            "{jdk:?}"
        );
    }
    assert_eq!(first.maven.entries.len(), 6);
    assert_eq!(first.maven.managed_count, 0);
    assert!(
        first
            .maven
            .entries
            .iter()
            .all(|e| e.scope == "user" && e.status == "candidate")
    );
    assert_eq!(first.maven.entries[0].version, "1.8");
    for code in [
        "environment.java_home_missing",
        "environment.oracle_shim",
        "maven.multiple_current",
    ] {
        assert!(
            first.diagnostics.iter().any(|d| d.code == code),
            "missing {code}: {:?}",
            first.diagnostics
        );
    }

    let second = inspect(&config, &host);
    assert_eq!(
        serde_json::to_value(&first.jdks).unwrap(),
        serde_json::to_value(&second.jdks).unwrap()
    );
    assert_eq!(
        serde_json::to_value(&first.maven).unwrap(),
        serde_json::to_value(&second.maven).unwrap()
    );
    assert_eq!(first.diagnostics, second.diagnostics);
    assert_eq!(fs::read(file).unwrap(), original);
    assert!(!config.links.root.exists());
    assert!(
        !host
            .program_files
            .join("Eclipse Adoptium/latest/jdk-current")
            .exists()
    );
    for (path, _) in &tools.0 {
        assert_eq!(fs::read(path).unwrap(), b"inventory fixture");
        assert!(fs::metadata(path).unwrap().permissions().readonly());
    }
}

#[test]
fn actual_path_and_default_policy_are_independent() {
    use zhdpt_jdkm::config::DefaultStrategy;
    let dir = tempfile::tempdir().unwrap();
    let mut tools = StandIns::default();
    let mut host = six_jdks(dir.path(), &mut tools);
    let mut config = Config::default();
    config.links.root = host.program_files.join("zhdpt/jdkm");
    let oracle = host.program_files.join("Java");
    let active = oracle.join("jdk-27");
    let alias = oracle.join("latest/jdk-current");
    host.machine_java_home = Some(alias.clone());
    host.machine_path = vec![PathBuf::from("%JAVA_HOME%").join("bin")];
    host.process_path = vec![alias.join("bin")];
    host.process_java_home = Some(alias.clone());
    let first = inspect(&config, &host);
    assert_eq!(
        first.current.machine_java,
        Some(alias.join("bin").join("java.exe"))
    );
    assert_eq!(
        first.current.local_candidate.as_deref(),
        Some(active.as_path())
    );
    assert_eq!(
        first.current.effective_home.as_deref(),
        Some(active.as_path())
    );
    config.default.strategy = DefaultStrategy::HighestLts;
    assert_eq!(
        inspect(&config, &host).current.local_candidate,
        Some(oracle.join("jdk-25.0.4.1"))
    );
    config.default.strategy = DefaultStrategy::Manual;
    assert!(inspect(&config, &host).current.local_candidate.is_none());

    config.default.strategy = DefaultStrategy::Fixed;
    config.default.major = Some(17);
    let fixed = inspect(&config, &host);
    assert!(
        fixed
            .diagnostics
            .iter()
            .any(|d| d.code == "environment.fixed_mismatch")
    );
    assert_eq!(fixed.current.effective_home, Some(active));
    assert_eq!(
        fixed.current.local_candidate,
        Some(fixed.jdks[2].home.clone())
    );
    config.default.vendor = Some("oracle".into());
    assert!(inspect(&config, &host).current.local_candidate.is_none());
}

#[test]
fn conflicting_registrations_never_grant_ownership() {
    let dir = tempfile::tempdir().unwrap();
    let mut tools = StandIns::default();
    let mut host = six_jdks(dir.path(), &mut tools);
    host.registrations.remove(0);
    host.registrations[0].version = "11.0.40.0".into();
    host.registrations[2].product_code = "not-an-msi-product-code".into();
    host.registrations.push(host.registrations[1].clone());
    let mut config = Config::default();
    config.links.root = host.program_files.join("zhdpt/jdkm");
    let s = inspect(&config, &host);
    assert_eq!(s.jdks[0].status, "unregistered");
    assert_eq!(s.jdks[1].status, "conflict");
    assert_eq!(s.jdks[2].status, "conflict");
    assert_eq!(s.jdks[3].status, "conflict");
    assert!(s.jdks.iter().all(|j| !j.managed));
    assert!(s.maven.entries[..4].iter().all(|t| t.status == "conflict"));
    host.registrations.retain(|r| !r.version.starts_with("27."));
    let unresolved = inspect(&config, &host);
    assert!(
        unresolved.current.local_candidate.is_none(),
        "the unresolved highest major must not select an older default"
    );
}

#[test]
fn default_ties_honor_vendor_selection_and_registration_evidence() {
    use zhdpt_jdkm::policy::select_default;
    let dir = tempfile::tempdir().unwrap();
    let mut tools = StandIns::default();
    let mut host = six_jdks(dir.path(), &mut tools);
    let mut config = Config::parse("distribution.uniqueness = 'vendor-major'").unwrap();
    config.links.root = host.program_files.join("zhdpt/jdkm");
    let base = host.program_files.join("Eclipse Adoptium");
    let folder = "jdk-21.0.13.102-hotspot";
    let home = base.join(folder);
    tools.create(&home.join("bin"));
    fs::write(home.join("release"),
        "IMPLEMENTOR=\"Eclipse Adoptium\"\nJAVA_VERSION=\"21.0.13.1\"\nOS_ARCH=\"x86_64\"\nJAVA_RUNTIME_VERSION=\"21.0.13.1+2\"\n"
    ).unwrap();
    directory_link(
        &base.join("latest"),
        "jdk-21",
        &Path::new("..").join(folder),
    );
    host.registrations.push(Registration {
        product_code: "{00000000-0000-0000-0001-000000000021}".into(),
        display_name: "Eclipse Temurin JDK with Hotspot 21.0.13.1+2 (x64)".into(),
        version: "21.0.13.102".into(),
        publisher: "Eclipse Adoptium".into(),
        location: home,
    });
    let mut jdks = inspect(&config, &host).jdks;
    jdks.retain(|j| j.major == 21);
    assert_eq!(jdks.len(), 2);
    assert!(jdks.iter().all(|j| j.status == "candidate"));
    let preferred = |cfg: &Config| select_default(cfg, &jdks, |_| true).map(|j| j.vendor.as_str());
    assert_eq!(preferred(&config), Some("oracle"));
    config
        .distribution
        .overrides
        .insert("21".into(), "temurin".into());
    assert_eq!(preferred(&config), Some("temurin"));
    config.default.strategy = zhdpt_jdkm::config::DefaultStrategy::Fixed;
    config.default.major = Some(21);
    config.default.vendor = Some("oracle".into());
    assert_eq!(preferred(&config), Some("oracle"));
    let oracle = jdks.iter().find(|j| j.vendor == "oracle").unwrap();
    assert!(select_default(&config, [oracle, oracle], |_| true).is_none());
    config.distribution.uniqueness = zhdpt_jdkm::config::Uniqueness::Major;
    assert!(
        inspect(&config, &host)
            .jdks
            .iter()
            .filter(|j| j.major == 21)
            .all(|j| j.status == "conflict")
    );
}
