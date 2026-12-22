//! Temporary directories and in-memory registry tests.

use super::*;
use crate::host::Host;
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Fake(pub(super) BTreeMap<String, Value>);
impl Registry for Fake {
    fn read(&self, name: &str) -> Result<Option<Value>, String> {
        Ok(self.0.get(name).cloned())
    }
    fn set(&mut self, name: &str, value: Option<&Value>) -> Result<(), String> {
        if let Some(v) = value {
            self.0.insert(name.into(), v.clone());
        } else {
            self.0.remove(name);
        }
        Ok(())
    }
    fn notify(&self) {}
}

pub(super) fn fixture(root: &Path) -> (Config, Snapshot) {
    let mut c = Config::default();
    c.links.root = root.join("Program Files/jdkm");
    let host = Host {
        program_files: root.join("Program Files"),
        ..Host::default()
    };
    for n in [11, 17] {
        let home = host.program_files.join(format!("Eclipse Adoptium/jdk-{n}"));
        fs::create_dir_all(home.join("bin")).unwrap();
        for binary in ["java.exe", "javac.exe"] {
            fs::write(home.join("bin").join(binary), b"fixture").unwrap();
        }
        fs::write(
            home.join("release"),
            format!("IMPLEMENTOR=Eclipse Adoptium\nJAVA_VERSION={n}\nOS_ARCH=x64"),
        )
        .unwrap();
    }
    let mut s = crate::inspect(&c, &host);
    assert_eq!(s.jdks.len(), 2);
    for j in &mut s.jdks {
        j.managed = true;
        j.status = "candidate".into();
    }
    (c, s)
}

pub(super) fn sample(
    c: &Config,
    s: &Snapshot,
    links: &[OwnedLink],
    default: usize,
    r: &Fake,
) -> Result<Changes, String> {
    let path = r.read("Path")?.map(|v| v.text).unwrap_or_default();
    let home = r.read("JAVA_HOME")?.map(|v| v.text);
    planned(
        c,
        s,
        links,
        Some(&s.jdks[default]),
        &[&s.jdks[1]],
        (&path, home.as_deref()),
        r,
    )
}

#[test]
fn temporary_repair_preserves_vendor_default_and_can_recover() {
    let tmp = tempfile::tempdir().unwrap();
    let (c, s) = fixture(tmp.path());
    let system = c.links.root.join("current");
    let vendor = s.jdks[1].alias.parent().unwrap().join("jdk-current");
    let bin = system.join("bin");
    let original = format!(
        "C:\\Oracle\\javapath;\"{}\";%SystemRoot%;{};;\"a;b\"",
        bin.display(),
        bin.display()
    );
    let mut r = Fake::default();
    r.0.insert(
        "Path".into(),
        Value {
            text: original.clone(),
            expand: true,
        },
    );
    let first = sample(&c, &s, &[], 1, &r).unwrap();
    assert_eq!(first.links.len(), 4);
    assert!(!system.exists());
    execute(&first, &mut r).unwrap();
    assert!(same_home(&system, &s.jdks[1].home));
    assert!(same_home(&vendor, &s.jdks[1].home));
    assert_eq!(
        r.0["Path"].text,
        format!(
            "{};C:\\Oracle\\javapath;%SystemRoot%;;\"a;b\"",
            bin.display()
        )
    );
    assert!(r.0["Path"].expand);
    assert!(
        sample(&c, &s, &first.links, 1, &r)
            .unwrap()
            .actions
            .is_empty()
    );
    let second = sample(&c, &s, &first.links, 0, &r).unwrap();
    execute(&second, &mut r).unwrap();
    assert!(same_home(&system, &s.jdks[0].home));
    assert!(same_home(&vendor, &s.jdks[1].home));
    let journal: Changes = serde_json::from_slice(&serde_json::to_vec(&second).unwrap()).unwrap();
    restore(&journal, &mut r).unwrap();
    assert!(same_home(&system, &s.jdks[1].home));
    restore(&first, &mut r).unwrap();
    assert_eq!(r.0["Path"].text, original);
    assert!(!r.0.contains_key("JAVA_HOME"));
    assert!(!system.exists());
    assert!(s.jdks.iter().all(|j| j.home.join("bin/java.exe").is_file()));
}

#[test]
fn concurrent_directory_and_registry_changes_are_preserved() {
    let tmp = tempfile::tempdir().unwrap();
    let (c, s) = fixture(tmp.path());
    let mut r = Fake::default();
    let plan = sample(&c, &s, &[], 1, &r).unwrap();
    r.0.insert(
        "Path".into(),
        Value {
            text: "new".into(),
            expand: true,
        },
    );
    assert!(execute(&plan, &mut r).is_err());
    assert!(!s.jdks[0].alias.exists());
    r.0.clear();
    let conflict = &s.jdks[1].alias;
    fs::create_dir_all(conflict).unwrap();
    fs::write(conflict.join("mine"), b"original").unwrap();
    assert!(execute(&plan, &mut r).is_err());
    assert!(sample(&c, &s, &[], 1, &r).is_err());
    assert_eq!(fs::read(conflict.join("mine")).unwrap(), b"original");
}

#[test]
fn manual_and_independent_environment_switches_are_respected() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut c, s) = fixture(tmp.path());
    let r = Fake::default();
    c.environment.manage_path = false;
    let changes = sample(&c, &s, &[], 1, &r).unwrap();
    assert_eq!(changes.settings.len(), 1);
    assert_eq!(changes.settings[0].name, "JAVA_HOME");
    c.environment.manage_path = true;
    c.environment.manage_java_home = false;
    assert_eq!(sample(&c, &s, &[], 1, &r).unwrap().settings[0].name, "Path");
    c.default.strategy = DefaultStrategy::Manual;
    let manual = sample(&c, &s, &[], 1, &r).unwrap();
    assert!(manual.settings.is_empty());
    assert_eq!(manual.links.len(), 3);
    assert!(
        manual
            .links
            .iter()
            .all(|l| !l.path.starts_with(&c.links.root))
    );
}

#[test]
fn foreign_alias_is_never_replaced_without_adoption() {
    let tmp = tempfile::tempdir().unwrap();
    let (c, s) = fixture(tmp.path());
    let vendor = s.jdks[1].alias.parent().unwrap().join("jdk-current");
    fs::create_dir_all(vendor.parent().unwrap()).unwrap();
    let kind = if cfg!(windows) {
        Kind::Junction
    } else {
        Kind::Symbolic
    };
    platform::create(&vendor, kind, &s.jdks[0].home).unwrap();
    let mut r = Fake::default();
    assert!(sample(&c, &s, &[], 1, &r).is_err());
    let owned = adopt(&vendor, &s.jdks[0].home).unwrap();
    let changes = sample(&c, &s, &[owned], 1, &r).unwrap();
    execute(&changes, &mut r).unwrap();
    assert!(same_home(&vendor, &s.jdks[1].home));
    restore(&changes, &mut r).unwrap();
    assert!(same_home(&vendor, &s.jdks[0].home));
}

#[test]
fn link_switch_rechecks_unchanged_environment_values() {
    let tmp = tempfile::tempdir().unwrap();
    let (c, s) = fixture(tmp.path());
    let mut reg = Fake::default();
    let first = sample(&c, &s, &[], 1, &reg).unwrap();
    execute(&first, &mut reg).unwrap();
    let switch = sample(&c, &s, &first.links, 0, &reg).unwrap();
    assert!(switch.settings.is_empty());
    reg.0.get_mut("JAVA_HOME").unwrap().text = "changed outside jdkm".into();
    assert!(execute(&switch, &mut reg).is_err());
    assert!(same_home(&c.links.root.join("current"), &s.jdks[1].home));
    assert_eq!(reg.0["JAVA_HOME"].text, "changed outside jdkm");
}

#[test]
fn unchanged_alias_is_rechecked_before_environment_edits() {
    let tmp = tempfile::tempdir().unwrap();
    let (c, s) = fixture(tmp.path());
    let mut r = Fake::default();
    let first = sample(&c, &s, &[], 1, &r).unwrap();
    execute(&first, &mut r).unwrap();
    let current = c.links.root.join("current");
    verify_commands(&s.jdks[1].home, &[current.join("bin")]).unwrap();
    assert!(verify_commands(&s.jdks[0].home, &[current.join("bin")]).is_err());
    r.0.remove("JAVA_HOME");
    let second = sample(&c, &s, &first.links, 1, &r).unwrap();
    let link = first.links.iter().find(|l| l.path == current).unwrap();
    platform::unlink(&current).unwrap();
    platform::create(&current, link.kind, &s.jdks[0].home).unwrap();
    assert!(execute(&second, &mut r).is_err());
    assert!(!r.0.contains_key("JAVA_HOME"));
    assert!(same_home(&current, &s.jdks[0].home));
}

#[test]
fn installer_junction_is_reused_but_never_owned() {
    let tmp = tempfile::tempdir().unwrap();
    let (c, mut s) = fixture(tmp.path());
    let mut r = Fake::default();
    let old = s.jdks[0].alias.clone();
    s.jdks[0].vendor = "oracle".into();
    assert!(sample(&c, &s, &[], 1, &r).is_err());
    fs::create_dir_all(old.parent().unwrap()).unwrap();
    let kind = if cfg!(windows) {
        Kind::Junction
    } else {
        Kind::Symbolic
    };
    platform::create(&old, kind, &s.jdks[0].home).unwrap();
    s.jdks[0].alias_valid = true;
    let changes = sample(&c, &s, &[], 1, &r).unwrap();
    assert!(changes.links.iter().all(|o| o.path != old));
    execute(&changes, &mut r).unwrap();
    restore(&changes, &mut r).unwrap();
    assert!(same_home(&old, &s.jdks[0].home));
}

#[test]
fn installer_recovery_preserves_raw_path_order_and_type_and_absent_home() {
    let key = crate::catalog::Key::new(17, "temurin");
    let installed = Path::new(r"C:\Program Files\Eclipse Adoptium\jdk-17.0.21.102-hotspot");
    let mut reg = Fake::default();
    let prior =
        r#"%SystemRoot%;"C:\tools;extra";;C:\Program Files\Common Files\Oracle\Java\javapath"#;
    reg.0.insert(
        "Path".into(),
        Value {
            text: prior.into(),
            expand: true,
        },
    );
    let original = installer::capture(&reg).unwrap();
    let original: OriginalEnvironment =
        serde_json::from_slice(&serde_json::to_vec(&original).unwrap()).unwrap();
    let home = r"%ProgramFiles%\Eclipse Adoptium\jdk-17.0.21.102-hotspot";
    reg.0.insert(
        "JAVA_HOME".into(),
        Value {
            text: home.into(),
            expand: false,
        },
    );
    reg.0.insert(
        "Path".into(),
        Value {
            text: format!(r"{home}\bin;{prior}"),
            expand: false,
        },
    );
    installer::restore(&original, &mut reg, &key, None, Some(installed)).unwrap();
    assert_eq!(reg.0["Path"].text, prior);
    assert!(reg.0["Path"].expand);
    assert!(!reg.0.contains_key("JAVA_HOME"));
    installer::restore(&original, &mut reg, &key, None, Some(installed)).unwrap();
}

#[test]
fn unrecognized_install_edits_block_restoration_of_both_settings() {
    let key = crate::catalog::Key::new(21, "oracle");
    let installed = Path::new(r"C:\Program Files\Java\jdk-21");
    let mut reg = Fake::default();
    let original = installer::capture(&reg).unwrap();
    let home = r"%ProgramFiles%\Java\jdk-21";
    reg.0.insert(
        "JAVA_HOME".into(),
        Value {
            text: home.into(),
            expand: false,
        },
    );
    reg.0.insert(
        "Path".into(),
        Value {
            text: format!(r"{home}\bin;C:\external"),
            expand: false,
        },
    );
    let foreign = reg.0.clone();
    assert!(installer::restore(&original, &mut reg, &key, None, Some(installed)).is_err());
    assert_eq!(reg.0, foreign);
    reg.0.remove("Path");
    reg.0.get_mut("JAVA_HOME").unwrap().text = r"C:\my custom JDK".into();
    assert!(installer::restore(&original, &mut reg, &key, None, Some(installed)).is_err());
}

#[test]
fn recovery_does_not_erase_another_vendor_or_another_edition_of_the_same_jdk() {
    let key = crate::catalog::Key::new(17, "temurin");
    let old = Path::new(r"D:\Program Files\Eclipse Adoptium\jdk-17.0.20.101-hotspot");
    let new = Path::new(r"D:\Program Files\Eclipse Adoptium\jdk-17.0.21.10002-hotspot");
    let value = |text: String| Value { text, expand: true };
    let mut reg = Fake::default();
    reg.0.insert(
        "Path".into(),
        value(format!(r"{}\bin;C:\tools", old.display())),
    );
    reg.0
        .insert("JAVA_HOME".into(), value(old.display().to_string()));
    let original = installer::capture(&reg).unwrap();
    let rollback = |reg: &mut Fake| installer::restore(&original, reg, &key, Some(old), Some(new));
    for other in [
        r"D:\Program Files\Java\jdk-21",
        r"%ProgramFiles%\Eclipse Adoptium\jdk-11.0.32.101-hotspot",
        r"D:\Program Files\Eclipse Adoptium\jdk-17.0.21.102-hotspot",
    ] {
        for (home, bin) in [
            (other, new.to_str().unwrap()),
            (new.to_str().unwrap(), other),
        ] {
            reg.0
                .insert("Path".into(), value(format!(r"{bin}\bin;C:\tools")));
            reg.0.insert("JAVA_HOME".into(), value(home.into()));
            let edited = reg.0.clone();
            assert!(rollback(&mut reg).is_err());
            assert_eq!(reg.0, edited);
        }
    }
    reg.0.insert(
        "Path".into(),
        value(format!(r#"C:\tools;"{}\bin""#, new.display())),
    );
    reg.0.insert(
        "JAVA_HOME".into(),
        value(r"%ProgramW6432%\Eclipse Adoptium\jdk-17.0.21.10002-hotspot".into()),
    );
    rollback(&mut reg).unwrap();
    assert_eq!(installer::capture(&reg).unwrap(), original);
}

#[test]
fn only_a_verified_oracle_operation_can_restore_an_oracle_shim() {
    let mut reg = Fake::default();
    let oracle = crate::catalog::Key::new(21, "oracle");
    let temurin = crate::catalog::Key::new(21, "temurin");
    let old = Path::new(r"D:\Program Files\Java\jdk-21.0.12");
    let other = Path::new(r"D:\Program Files\Eclipse Adoptium\jdk-21.0.13.102-hotspot");
    for shim in [
        r"D:\Program Files\Common Files\Oracle\Java\javapath",
        r"%CommonProgramFiles%\Oracle\Java\javapath",
        r"%ProgramData%\Oracle\Java\javapath",
    ] {
        reg.0.insert(
            "Path".into(),
            Value {
                text: format!(r"C:\tools;{shim}"),
                expand: true,
            },
        );
        let original = installer::capture(&reg).unwrap();
        reg.0.get_mut("Path").unwrap().text = r"C:\tools".into();
        assert!(installer::restore(&original, &mut reg, &temurin, Some(other), None).is_err());
        assert!(installer::restore(&original, &mut reg, &oracle, None, None).is_err());
        assert_eq!(reg.0["Path"].text, r"C:\tools");
        installer::restore(&original, &mut reg, &oracle, Some(old), None).unwrap();
        assert_eq!(installer::capture(&reg).unwrap(), original);
    }
}
