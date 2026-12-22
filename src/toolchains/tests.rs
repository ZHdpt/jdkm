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
    fn pair() -> Self {
        let mut f = Self::build();
        f.c.distribution.uniqueness = crate::config::Uniqueness::VendorMajor;
        let root = f.host.program_files.join("Eclipse Adoptium");
        let folder = "jdk-21.0.13.102-hotspot";
        let home = root.join(folder);
        f._binaries.create(&home.join("bin"));
        fs::write(
            home.join("release"),
            concat!(
                "IMPLEMENTOR=\"Eclipse Adoptium\"\nJAVA_VERSION=\"21.0.13.1\"\n",
                "OS_ARCH=\"x86_64\"\nJAVA_RUNTIME_VERSION=\"21.0.13.1+2\"\n"
            ),
        )
        .unwrap();
        support::directory_link(
            &root.join("latest"),
            "jdk-21",
            &Path::new("..").join(folder),
        );
        f.host.registrations.push(crate::host::Registration {
            product_code: "{00000000-0000-0000-0001-000000000021}".into(),
            display_name: "Eclipse Temurin JDK with Hotspot 21.0.13.1+2 (x64)".into(),
            version: "21.0.13.102".into(),
            publisher: "Eclipse Adoptium".into(),
            location: home,
        });
        f
    }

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

fn jdk_pair(s: &Snapshot) -> (&Jdk, &Jdk) {
    let find = |vendor: &str| {
        s.jdks
            .iter()
            .find(|j| j.major == 21 && j.vendor == vendor)
            .unwrap()
    };
    (find("oracle"), find("temurin"))
}

#[test]
fn migration_rewrites_only_owned_oracle_21_fields_and_undo_restores_the_custom_entry() {
    let mut f = Fixture::pair();
    f.c.maven
        .vendors
        .insert("temurin".into(), "Temurin & Co".into());
    let text = fs::read_to_string(&f.file).unwrap().replace(
        "<vendor>Temurin</vendor>", "<vendor>Temurin &amp; Co</vendor>"
    ).replace(
        "<vendor>Oracle Corporation</vendor><version>21</version>",
        "<vendor> Oracle Corporation </vendor><!-- my selector --><version>21</version><custom name='x'/>"
    );
    let before = format!("\u{feff}{text}");
    fs::write(&f.file, &before).unwrap();
    let s = f.snapshot();
    let (j, dest) = jdk_pair(&s);
    let from = adopt(&f.c, &s, j).unwrap();
    let keep = adopt(&f.c, &s, s.jdks.iter().find(|p| p.major == 25).unwrap()).unwrap();
    let edit = migrate(&f.c, &s, &[keep.clone(), from.clone()], j, dest).unwrap();
    assert_eq!(edit.records[0], keep);
    let to = &edit.records[1];
    assert!(!to.generated);
    assert_eq!(to.alias, dest.alias);
    assert_eq!(to.vendor, "temurin");
    assert_eq!(to.runtime_version, dest.runtime_version);
    assert_eq!(to.version_label, "21");
    assert_ne!(to.entry_digest, from.entry_digest);
    assert!(edit.warnings[0].contains("Oracle Corporation"));
    let expected = before
        .replace(" Oracle Corporation ", " Temurin &amp; Co ")
        .replace("21.0.12+7-LTS-205", "21.0.13.1+2")
        .replace(
            &escape(j.alias.to_str().unwrap()),
            &escape(dest.alias.to_str().unwrap()),
        );
    assert_eq!(edit.after, expected.as_bytes());
    assert_eq!(fs::read(&f.file).unwrap(), before.as_bytes());
    let journal = RetirementXml::capture_migration(&edit, &from).unwrap();
    apply(&edit, &f.backup).unwrap();
    journal.verify_removed().unwrap();
    verify(to, &f.c, &f.snapshot(), dest).unwrap();
    journal.undo(&f.backup).unwrap();
    assert_eq!(fs::read_to_string(&f.file).unwrap(), before);
}

#[test]
fn migration_preserves_unowned_runtime_and_refuses_other_scope_selectors() {
    let mut f = Fixture::pair();
    f.c.maven.metadata = "minimal".into();
    let s = f.snapshot();
    let (j, dest) = jdk_pair(&s);
    let from = adopt(&f.c, &s, j).unwrap();
    assert!(from.runtime_version.is_none());
    let owned = std::slice::from_ref(&from);
    let edit = migrate(&f.c, &s, owned, j, dest).unwrap();
    assert!(edit.records[0].runtime_version.is_none());
    assert!(
        std::str::from_utf8(&edit.after)
            .unwrap()
            .contains("21.0.12+7-LTS-205")
    );
    assert!(edit.warnings.iter().any(|w| w.contains("metadata")));
    let other = f.host.maven_homes[0].join("conf/toolchains.xml");
    fs::write(
        other,
        concat!(
            "<toolchains><toolchain><type>jdk</type><provides>",
            "<vendor>Temurin</vendor><version>21</version>",
            "</provides></toolchain></toolchains>"
        ),
    )
    .unwrap();
    assert!(apply(&edit, &f.backup).is_err());
    assert!(migrate(&f.c, &f.snapshot(), owned, j, dest).is_err());
}

#[test]
fn migration_rejects_edited_nodes_conflicting_selectors_and_unverified_msi() {
    let f = Fixture::pair();
    let s = f.snapshot();
    let (j, dest) = jdk_pair(&s);
    let from = adopt(&f.c, &s, j).unwrap();
    let records = std::slice::from_ref(&from);
    assert!(migrate(&f.c, &s, &[], j, dest).is_err());
    assert!(migrate(&f.c, &s, &[from.clone(), from.clone()], j, dest).is_err());
    assert!(migrate(&f.c, &s, records, j, j).is_err());
    assert!(migrate(&f.c, &s, records, j, &s.jdks[0]).is_err());
    let mut other = f.snapshot();
    let to = other
        .jdks
        .iter_mut()
        .find(|item| item.alias == dest.alias)
        .unwrap();
    to.managed = false;
    assert!(migrate(&f.c, &s, records, j, to).is_err());
    to.managed = true;
    to.registration.as_mut().unwrap().product_code =
        j.registration.as_ref().unwrap().product_code.clone();
    assert!(migrate(&f.c, &s, records, j, to).is_err());
    assert!(migrate(&f.c, &other, records, j, dest).is_err());
    let original = fs::read_to_string(&f.file).unwrap();
    for changed in [
        original.replace(
            "<version>21</version>",
            "<version>21</version><!-- unknown -->",
        ),
        original.replace("<version>17</version>", "<version>21</version>"),
        original
            .replace("<version>17</version>", "<version>21</version>")
            .replace("<vendor>Temurin</vendor>", ""),
        original.replace(
            &escape(s.jdks[0].alias.to_str().unwrap()),
            &escape(dest.alias.to_str().unwrap()),
        ),
    ] {
        fs::write(&f.file, &changed).unwrap();
        assert!(migrate(&f.c, &s, records, j, dest).is_err());
        assert_eq!(fs::read_to_string(&f.file).unwrap(), changed);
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
