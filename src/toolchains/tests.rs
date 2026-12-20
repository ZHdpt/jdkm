use super::*;
use crate::host::Host;
use std::fs;
mod support {
    use crate as zhdpt_jdkm;
    include!("../../tests/support/mod.rs");
}

struct Fixture {
    c: Config,
    host: Host,
    file: PathBuf,
    backup: PathBuf,
    _binaries: support::StandIns,
    _temp: tempfile::TempDir,
}

impl Fixture {
    fn build() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("unit & 测试");
        let mut binaries = support::StandIns::default();
        let host = support::six_jdks(&root, &mut binaries);
        let file = host.user_home.as_ref().unwrap().join(".m2/toolchains.xml");
        let mut c = Config::default();
        c.links.root = root.join("jdkm");
        Self {
            c,
            host,
            file,
            backup: root.join("backup"),
            _binaries: binaries,
            _temp: temp,
        }
    }
    fn snapshot(&self) -> Snapshot {
        let mut s = crate::inspect(&self.c, &self.host);
        for j in &mut s.jdks {
            j.managed = true;
        }
        s
    }
}

#[test]
fn adopted_runtime_only_changes_its_text_with_preserved_comments_bom_and_labels() {
    let f = Fixture::build();
    let before = format!(
        "\u{feff}{}",
        fs::read_to_string(&f.file).unwrap().replace(
            "<runtime.version>1.8.0_504-b01",
            "<custom attr='&amp;'/> <!-- custom --> <runtime.version> 1.8.0_504-b01  "
        )
    );
    fs::write(&f.file, &before).unwrap();
    let mut s = f.snapshot();
    let r = adopt(&f.c, &s, &s.jdks[0]).unwrap();
    assert_eq!(r.version_label, "1.8");
    assert_eq!(fs::read_to_string(&f.file).unwrap(), before);
    s.jdks[0].runtime_version = Some("1.8.0_514-b01".into());
    verify(&r, &f.c, &s, &s.jdks[0]).unwrap();
    let edit = plan(&f.c, &s, &[r], &BTreeMap::new()).unwrap();
    assert_eq!(edit.records.len(), 1);
    assert_eq!(edit.warnings.len(), 5);
    assert_eq!(edit.after, before.replace("504-b01", "514-b01").as_bytes());
    apply(&edit, &f.backup).unwrap();
    let backups: Vec<_> = fs::read_dir(&f.backup).unwrap().collect();
    assert_eq!(backups.len(), 1);
    assert_eq!(
        fs::read_to_string(backups[0].as_ref().unwrap().path()).unwrap(),
        before
    );
    let again = plan(&f.c, &s, &edit.records, &BTreeMap::new()).unwrap();
    assert!(!again.changed());
    apply(&again, &f.backup).unwrap();
    assert_eq!(fs::read_dir(&f.backup).unwrap().count(), 1);
    assert_eq!(fs::read(&f.file).unwrap(), edit.after);
}

#[test]
fn conflicting_foreign_entries_and_reordering_never_transfer_ownership() {
    let f = Fixture::build();
    let s = f.snapshot();
    let mut r = adopt(&f.c, &s, &s.jdks[2]).unwrap();
    let before = fs::read_to_string(&f.file).unwrap();
    assert!(!plan(&f.c, &s, &[], &BTreeMap::new()).unwrap().changed());
    let start = before.find("<toolchain>").unwrap();
    let end = before.find("</toolchain>").unwrap() + "</toolchain>".len();
    let row = &before[start..end];
    let reordered = before
        .replace(row, "")
        .replace("</toolchains>", &format!("{row}</toolchains>"));
    fs::write(&f.file, &reordered).unwrap();
    verify(&r, &f.c, &s, &s.jdks[2]).unwrap();
    let conflict = before.replace("17.0.20.1+1", "changed");
    fs::write(&f.file, &conflict).unwrap();
    assert!(verify(&r, &f.c, &s, &s.jdks[2]).is_err());
    assert!(plan(&f.c, &s, std::slice::from_ref(&r), &BTreeMap::new()).is_err());
    fs::write(&f.file, before.replace(row, &format!("{row}{row}"))).unwrap();
    assert!(adopt(&f.c, &s, &s.jdks[0]).is_err());
    r.file = f.backup.join("other.xml");
    assert!(verify(&r, &f.c, &s, &s.jdks[2]).is_err());
}

#[test]
fn no_duplicate_ownership_from_foreign_file_and_no_overwrite_after_edit() {
    let f = Fixture::build();
    let xml = "<m:toolchains xmlns:m='http://maven.apache.org/TOOLCHAINS/1.1.0'>\n\t<!--pre-->\n\t<m:toolchain><m:type>other</m:type></m:toolchain>\n</m:toolchains>";
    fs::write(&f.file, xml).unwrap();
    let s = f.snapshot();
    let edit = plan(&f.c, &s, &[], &BTreeMap::from([(8, true), (27, false)])).unwrap();
    let after = std::str::from_utf8(&edit.after).unwrap();
    assert!(after.contains("\n\t<m:toolchain>\n\t\t<m:type>jdk</m:type>"));
    assert!(after.contains("<m:lts>true</m:lts>"));
    assert!(after.contains("<m:version>1.8</m:version>"));
    assert!(after.contains("&amp; 测试"));
    assert!(!after.contains('\r'));
    for forbidden in ["current>", "env>", "runtime.name>"] {
        assert!(!after.contains(forbidden));
    }
    fs::write(&f.file, format!("{xml}\n")).unwrap();
    assert!(apply(&edit, &f.backup).is_err());
    assert_eq!(fs::read_to_string(&f.file).unwrap(), format!("{xml}\n"));
    assert!(!f.backup.exists());
    fs::write(&f.file, xml).unwrap();
    apply(&edit, &f.backup).unwrap();
    let refreshed = f.snapshot();
    assert_eq!(refreshed.maven.entries.len(), 6);
    for (j, r) in refreshed.jdks.iter().zip(&edit.records) {
        verify(r, &f.c, &refreshed, j).unwrap();
    }
    let unrecorded = plan(&f.c, &refreshed, &[], &BTreeMap::new()).unwrap();
    assert!(!unrecorded.changed() && unrecorded.records.is_empty());
}

#[test]
fn minimal_new_file_never_clobbers_existing_xml_and_respects_installation_scope() {
    let mut f = Fixture::build();
    fs::write(&f.file, "<toolchains/>").unwrap();
    f.c.maven.target = "installation".into();
    f.c.maven.metadata = "minimal".into();
    let file = f.host.maven_homes[0].join("conf/toolchains.xml");
    fs::remove_file(&file).unwrap();
    let s = f.snapshot();
    let edit = plan(&f.c, &s, &[], &BTreeMap::from([(8, true)])).unwrap();
    assert_eq!(edit.file, file);
    assert!(edit.before.is_none());
    assert!(
        !std::str::from_utf8(&edit.after)
            .unwrap()
            .contains("runtime.")
    );
    assert!(
        edit.records
            .iter()
            .all(|r| r.generated && r.scope == "installation")
    );
    fs::write(&file, "<toolchains/>").unwrap();
    assert!(apply(&edit, &f.backup).is_err());
    assert_eq!(fs::read_to_string(&file).unwrap(), "<toolchains/>");
    fs::remove_file(&file).unwrap();
    apply(&edit, &f.backup).unwrap();
    assert_eq!(fs::read(&file).unwrap(), edit.after);
    assert!(!f.backup.exists());
    assert_eq!(fs::read_to_string(&f.file).unwrap(), "<toolchains/>");
}

#[test]
fn custom_path_overlaps_and_unsafe_xml_cannot_create_new_entries() {
    let mut f = Fixture::build();
    let file = f.backup.join("custom.xml");
    f.c.maven.target = "file".into();
    f.c.maven.path = Some(file.clone());
    let skipped = plan(&f.c, &f.snapshot(), &[], &BTreeMap::new()).unwrap();
    assert!(!skipped.changed());
    assert_eq!(skipped.warnings.len(), 6);
    apply(&skipped, &f.backup).unwrap();
    assert!(!file.exists());
    fs::create_dir_all(&f.backup).unwrap();
    let malformed = "<!DOCTYPE toolchains [<!ENTITY x 'unknown'>]><toolchains/>";
    fs::write(&file, malformed).unwrap();
    assert!(plan(&f.c, &f.snapshot(), &[], &BTreeMap::new()).is_err());
    assert_eq!(fs::read_to_string(&file).unwrap(), malformed);
}

#[test]
fn a_new_overlapping_installation_file_stops_user_publication() {
    let f = Fixture::build();
    let global = f.host.maven_homes[0].join("conf/toolchains.xml");
    fs::remove_file(&global).unwrap();
    let xml = fs::read(&f.file).unwrap();
    fs::write(&f.file, "<toolchains/>").unwrap();
    let s = f.snapshot();
    let edit = plan(&f.c, &s, &[], &BTreeMap::new()).unwrap();
    assert!(edit.changed());
    fs::write(&global, &xml).unwrap();
    assert!(apply(&edit, &f.backup).is_err());
    assert!(!f.backup.exists());
    assert_eq!(fs::read_to_string(&f.file).unwrap(), "<toolchains/>");
    assert_eq!(fs::read(&global).unwrap(), xml);
}
