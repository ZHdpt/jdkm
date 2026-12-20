//! Exercise M3 user-scope publication from a temporary, non-SID account.
//! No package operations, environment settings or link edits are authorized.
mod support;

use std::{fs, path::PathBuf};
use support::{StandIns, six_jdks};
use zhdpt_jdkm::{
    Snapshot,
    config::Config,
    host::Host,
    integrations::Changes,
    ownership::Records,
    plan::Intent,
    repair::{self, Job, Proposal, Support},
    store::{self, Store, View},
    toolchains,
};

struct Fixture {
    c: Config,
    host: Host,
    store: Store,
    file: PathBuf,
    journal: PathBuf,
    _stand_ins: StandIns,
    _temp: tempfile::TempDir,
}

impl Fixture {
    fn new(adopt_xml: bool) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let mut tools = StandIns::default();
        let host = six_jdks(tmp.path(), &mut tools);
        let mut c = Config::default();
        c.links.root = host.program_files.join("zhdpt/jdkm");
        c.maven.auto_sync = false; // explicit sync still works
        let file = host.user_home.as_ref().unwrap().join(".m2/toolchains.xml");
        let original = fs::read_to_string(&file).unwrap();
        let version = original.find("<version>17</version>").unwrap();
        let start = original[..version].rfind("<toolchain>").unwrap();
        let end =
            version + original[version..].find("</toolchain>").unwrap() + "</toolchain>".len();
        let mut contents = original.clone();
        if adopt_xml {
            let row = original[start..end]
                .replace("17.0.20.1+1", "17.0.19+7")
                .replace(
                    "</provides>",
                    "<site>keep</site><!--keep this comment--></provides>",
                );
            contents.replace_range(start..end, &row);
        } else {
            contents.replace_range(start..end, "<!-- intentionally absent -->");
        }
        fs::write(&file, &contents).unwrap();
        let store = Store {
            sid: "sync-fixture".into(),
            machine: tmp.path().join("machine"),
            user: tmp.path().join("local"),
        };
        let journal = store.machine.join("private/repair.json");
        fs::create_dir_all(journal.parent().unwrap()).unwrap();
        let initial = store.read().unwrap();
        let records = Records::decode(&initial).unwrap();
        let s = records.observe(&c, &host);
        let intent = Intent::Adopt {
            major: Some(17),
            vendor: Some("temurin".into()),
            links: false,
            maven: adopt_xml,
        };
        let plan = records.adoption(&c, &s, &intent);
        assert!(plan.blockers.is_empty());
        assert_eq!(plan.actions.len(), if adopt_xml { 2 } else { 1 });
        let records = records.selection(&c, &s, &plan.actions).unwrap();
        records.publish(&store.lock().unwrap(), &initial).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), contents);
        Self {
            c,
            host,
            store,
            file,
            journal,
            _stand_ins: tools,
            _temp: tmp,
        }
    }

    fn read(&self) -> (View, Records, Snapshot) {
        let view = self.store.read().unwrap();
        let records = Records::decode(&view).unwrap();
        let s = records.observe(&self.c, &self.host);
        (view, records, s)
    }

    fn propose(&self) -> (View, Proposal) {
        let (v, r, s) = self.read();
        let p =
            repair::propose(&self.c, &s, &r, &Job::Sync, &Support::default(), ("", None)).unwrap();
        assert!(p.sync);
        assert_eq!(p.changes, Changes::default());
        assert!(p.selected.is_none());
        (v, p)
    }

    fn execute(&self, v: &View, p: &Proposal) -> Result<(), String> {
        assert_eq!(p.changes, Changes::default());
        let lock = self.store.lock()?;
        repair::execute(
            &self.store,
            &lock,
            v,
            &self.c,
            p,
            &Support::default(),
            || Ok(self.read().2),
        )
    }

    // Construct the documented crash boundary between intent, XML verification
    // and state publication. The journal carries fingerprints, never XML bytes.
    fn interrupt(&self) -> toolchains::Edit {
        let (v, mut next, s) = self.read();
        let edit =
            toolchains::plan(&self.c, &s, next.entries(&self.c), &Default::default()).unwrap();
        assert!(edit.changed());
        next.replace_entries(&self.c, edit.records.clone());
        let intent = serde_json::json!({
            "schema":1,"sid":self.store.sid,"base":v.revision,"next":next,
            "changes":Changes::default(),"verified":false,
            "xml":{"file":edit.file,"installation":false,
                "before":edit.before.as_deref().map(store::fingerprint).transpose().unwrap(),
                "after":store::fingerprint(&edit.after).unwrap()}
        });
        store::write_atomic(&self.journal, &serde_json::to_vec(&intent).unwrap()).unwrap();
        edit
    }
}

#[test]
fn sync_generates_only_the_missing_managed_toolchain_then_stops_writing() {
    let f = Fixture::new(false);
    let (v, p) = f.propose();
    assert_eq!(p.actions.len(), 1);
    assert!(!f.journal.exists());
    assert_eq!(f.read().2.maven.entries.len(), 5);
    f.execute(&v, &p).unwrap();
    let (committed, records, s) = f.read();
    assert_eq!(v.machine, committed.machine);
    assert_ne!(v.revision, committed.revision);
    assert_eq!(s.maven.entries.len(), 6);
    assert_eq!(s.maven.managed_count, 1);
    let owned = records.entries(&f.c);
    assert_eq!(owned.len(), 1);
    assert!(owned[0].generated);
    assert_eq!(owned[0].major, 17);
    assert_eq!(owned[0].file, f.file);
    assert_eq!(owned[0].runtime_version.as_deref(), Some("17.0.20.1+1"));
    assert!(records.machine.links.is_empty() && !f.c.links.root.exists());
    let xml = fs::read(&f.file).unwrap();
    let (again, p) = f.propose();
    assert!(p.actions.is_empty());
    f.execute(&again, &p).unwrap();
    assert_eq!(f.store.read().unwrap(), committed);
    assert_eq!(fs::read(&f.file).unwrap(), xml);
    assert!(!f.journal.exists());
    assert_eq!(
        fs::read_dir(f.store.user.join("backups")).unwrap().count(),
        1
    );
}

#[test]
fn adopted_sync_persists_the_new_owned_value_and_preserves_foreign_xml() {
    let f = Fixture::new(true);
    let before = fs::read_to_string(&f.file).unwrap();
    let (v, p) = f.propose();
    f.execute(&v, &p).unwrap();
    let (_, records, s) = f.read();
    assert_eq!(
        fs::read_to_string(&f.file).unwrap(),
        before.replace("17.0.19+7", "17.0.20.1+1")
    );
    assert!(!records.entries(&f.c)[0].generated);
    assert_eq!(s.maven.managed_count, 1);
    assert!(
        s.maven
            .entries
            .iter()
            .any(|e| e.version == "17" && e.status == "managed")
    );
    assert!(f.propose().1.actions.is_empty());
    assert!(!f.journal.exists());
}

#[test]
fn an_owned_field_edited_between_preview_and_execution_is_preserved() {
    let f = Fixture::new(true);
    let (v, p) = f.propose();
    let changed = fs::read_to_string(&f.file)
        .unwrap()
        .replace("17.0.19+7", "edited by user");
    fs::write(&f.file, &changed).unwrap();
    assert!(f.execute(&v, &p).is_err());
    assert_eq!(fs::read_to_string(&f.file).unwrap(), changed);
    assert_eq!(f.store.read().unwrap(), v);
    assert_eq!(f.read().2.maven.managed_count, 0);
    assert!(!f.journal.exists());
}

#[test]
fn interrupted_sync_commits_ownership_only_after_verifying_the_published_xml() {
    let f = Fixture::new(false);
    let original = f.store.read().unwrap();
    let writer = f.store.lock().unwrap();
    let pending = f.interrupt();
    repair::recover(&f.store, &writer).unwrap();
    assert_eq!(f.store.read().unwrap(), original);
    assert_eq!(fs::read(&f.file).unwrap(), pending.before.unwrap());
    assert!(!f.journal.exists());

    let pending = f.interrupt();
    toolchains::apply(&pending, &f.store.user.join("backups")).unwrap();
    assert_eq!(f.read().2.maven.managed_count, 0);
    repair::recover(&f.store, &writer).unwrap();
    let (committed, r, s) = f.read();
    assert_eq!(s.maven.managed_count, 1);
    assert_eq!(r.entries(&f.c), pending.records);
    assert_eq!(fs::read(&f.file).unwrap(), pending.after);
    assert!(!f.journal.exists());
    repair::recover(&f.store, &writer).unwrap();
    assert_eq!(f.store.read().unwrap(), committed);
}

#[test]
fn interrupted_sync_preserves_external_changes_and_blocks_unrelated_recovery() {
    let f = Fixture::new(false);
    let original = f.store.read().unwrap();
    let writer = f.store.lock().unwrap();
    let pending = f.interrupt();
    toolchains::apply(&pending, &f.store.user.join("backups")).unwrap();
    let mut changed = pending.after;
    changed.extend_from_slice(b"\r\n<!-- concurrent change -->");
    fs::write(&f.file, &changed).unwrap();
    assert!(repair::recover(&f.store, &writer).is_err());
    assert!(f.journal.is_file());
    assert_eq!(f.store.read().unwrap(), original);
    assert_eq!(fs::read(&f.file).unwrap(), changed);
}

#[test]
fn unrelated_edit_after_planning_stops_user_xml_publication() {
    let f = Fixture::new(false);
    let (v, p) = f.propose();
    let current = fs::read_to_string(&f.file).unwrap();
    let changed = current.replace(
        "</toolchains>",
        "<!-- other tool wrote here --></toolchains>",
    );
    fs::write(&f.file, &changed).unwrap();
    assert!(f.execute(&v, &p).is_err());
    assert_eq!(fs::read_to_string(&f.file).unwrap(), changed);
    assert_eq!(f.store.read().unwrap(), v);
    assert!(!f.journal.exists());
}
