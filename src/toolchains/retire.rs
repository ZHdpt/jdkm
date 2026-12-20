//! An approved retirement may remove exactly one unchanged owned XML node.
//! It cannot generate new entries or refresh unrelated metadata.
use super::*;
use crate::store::fingerprint;

pub fn retire(c: &Config, s: &Snapshot, owned: &[Record], j: &Jdk) -> Result<Edit, String> {
    let file = target(c, s)?;
    let mut candidates = s.jdks.iter().filter(|item| {
        same_path(&item.alias, &j.alias) || (item.major == j.major && item.vendor == j.vendor)
    });
    if !j.managed
        || !candidates.next().is_some_and(|item| {
            item.managed
                && item.status == "candidate"
                && item.vendor == j.vendor
                && item.major == j.major
                && same_path(&item.alias, &j.alias)
                && same_path(&item.home, &j.home)
        })
        || candidates.next().is_some()
    {
        return Err("Missing or ambiguous managed installation for Maven retirement".into());
    }
    let mut matches = owned.iter().enumerate().filter(|(_, r)| {
        same_path(&r.alias, &j.alias) || (r.major == j.major && r.vendor == j.vendor)
    });
    let (index, r) = matches
        .next()
        .ok_or("No owned Maven entry for retirement")?;
    if matches.next().is_some() {
        return Err("Conflicting Maven ownership records for retirement".into());
    }
    binding(r, c, s, j, file)?;
    let before = publish::read(file)?.ok_or("Missing owned Maven file")?;
    let doc = maven::document(&before)?;
    let rows = maven::entries(&doc, &c.maven.target)?;
    let row = &rows[locate(&rows, j, c)?];
    check_row(r, row)?;
    let remove = row.0.range();
    let digest = fingerprint(&before.as_bytes()[remove.clone()])?;
    if r.entry_digest.as_ref() != Some(&digest) {
        return Err("Cannot retire a changed or unverified Maven entry".into());
    }
    let mut after = before.clone();
    after.replace_range(remove, "");
    let staged = maven::document(&after)?;
    let remaining = maven::entries(&staged, &c.maven.target)?;
    if remaining.len() + 1 != rows.len() || remaining.iter().any(|(_, t)| overlaps(t, j, c)) {
        return Err("Maven retirement left an ambiguous reference".into());
    }
    let mut records = owned.to_owned();
    records.remove(index);
    let mut warnings = Vec::new();
    if !r.generated {
        warnings.push(format!(
            "Removal includes any custom fields in the adopted {} {} Maven entry",
            j.vendor, j.major
        ));
    }
    Ok(Edit {
        file: file.into(),
        before: Some(before.into_bytes()),
        after: after.into_bytes(),
        records,
        warnings,
        targets: vec![(j.alias.clone(), j.home.clone())],
        other_inputs: s.maven.other_inputs.clone(),
    })
}

/// Persist only in the protected journal. One UTF-8 copy and an exact node
/// range are sufficient to distinguish both versions from intervening edits.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetirementXml {
    file: PathBuf,
    original: String,
    remove: Range<usize>,
    alias: PathBuf,
    home: PathBuf,
    other_inputs: BTreeMap<PathBuf, Option<String>>,
}

impl std::fmt::Debug for RetirementXml {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RetirementXml")
            .field("file", &self.file)
            .finish_non_exhaustive()
    }
}

impl RetirementXml {
    /// Capture before applying the edit. Refuse arbitrary XML replacements.
    pub fn capture(edit: &Edit) -> Result<Self, String> {
        let [(alias, home)] = edit.targets.as_slice() else {
            return Err("Expected one Maven retirement target".into());
        };
        let original = std::str::from_utf8(edit.before.as_deref().ok_or("Missing original XML")?)
            .map_err(|e| e.to_string())?;
        let doc = maven::document(original)?;
        let rows = maven::entries(&doc, "retirement")?;
        let mut matches = rows.iter().filter(|(_, t)| same_path(&t.home, alias));
        let remove = matches.next().ok_or("Missing retirement entry")?.0.range();
        let saved = Self {
            file: edit.file.clone(),
            original: original.to_owned(),
            remove,
            alias: alias.clone(),
            home: home.clone(),
            other_inputs: edit.other_inputs.clone(),
        };
        if matches.next().is_some() || saved.removed()?.as_bytes() != edit.after {
            return Err("Expected removal of one complete Maven entry".into());
        }
        Ok(saved)
    }

    fn removed(&self) -> Result<String, String> {
        if self.original.len() > maven::XML_LIMIT
            || self.original.get(self.remove.clone()).is_none()
        {
            return Err("Invalid Maven retirement journal".into());
        }
        let mut after = self.original.clone();
        after.replace_range(self.remove.clone(), "");
        Ok(after)
    }

    /// Recheck immediately before uninstall and again before committing state.
    pub fn verify_removed(&self) -> Result<(), String> {
        publish::check_scopes(&self.other_inputs)?;
        if publish::read(&self.file)? != Some(self.removed()?) {
            return Err("Maven file changed after staging retirement".into());
        }
        Ok(())
    }

    /// Only after a fresh inventory confirms the old product remains valid.
    /// Reuse the backup, alias and compare-before-replace checks for rollback.
    pub fn undo(&self, backup_dir: &Path) -> Result<(), String> {
        publish::check_scopes(&self.other_inputs)?;
        if !valid_alias(&self.alias, &self.home) {
            return Err("Cannot restore a Maven entry for a missing or changed alias".into());
        }
        if publish::read(&self.file)?.as_deref() == Some(&self.original) {
            return Ok(());
        }
        let reverse = Edit {
            file: self.file.clone(),
            before: Some(self.removed()?.into_bytes()),
            after: self.original.as_bytes().to_vec(),
            records: Vec::new(),
            warnings: Vec::new(),
            targets: vec![(self.alias.clone(), self.home.clone())],
            other_inputs: self.other_inputs.clone(),
        };
        apply(&reverse, backup_dir)
    }
}

pub fn undo_retirement(edit: &Edit, backup_dir: &Path) -> Result<(), String> {
    RetirementXml::capture(edit)?.undo(backup_dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    mod support {
        use crate as zhdpt_jdkm;
        include!("../../tests/support/mod.rs");
    }

    fn fixture(test: impl FnOnce(&Config, &Snapshot, &Jdk, Record, &Path)) {
        let tmp = tempfile::tempdir().unwrap();
        let mut tools = support::StandIns::default();
        let host = support::six_jdks(tmp.path(), &mut tools);
        let mut c = Config::default();
        c.links.root = tmp.path().join("global");
        let file = host.user_home.as_ref().unwrap().join(".m2/toolchains.xml");
        let mut original = fs::read_to_string(&file).unwrap();
        original.insert(0, '\u{feff}');
        original = original.replace("<env>", "<custom>private</custom><env>");
        fs::write(&file, original).unwrap();
        let mut s = crate::inspect(&c, &host);
        for j in &mut s.jdks {
            j.managed = true;
        }
        let j = s.jdks.iter().find(|j| j.major == 27).unwrap();
        let r = adopt(&c, &s, j).unwrap();
        test(&c, &s, j, r, &tmp.path().join("backup"));
    }

    #[test]
    fn removes_only_one_node_and_can_undo_after_a_crash() {
        fixture(|c, s, j, r, backup| {
            let keep = adopt(c, s, &s.jdks[0]).unwrap();
            let before = fs::read_to_string(&r.file).unwrap();
            let edit = retire(c, s, &[keep.clone(), r], j).unwrap();
            assert_eq!(edit.records, [keep]);
            assert_eq!(edit.warnings.len(), 1);
            let start = before.rfind("<toolchain>").unwrap();
            let end = before.rfind("</toolchain>").unwrap() + "</toolchain>".len();
            let mut after = before.clone();
            after.replace_range(start..end, "");
            assert_eq!(after.as_bytes(), edit.after);
            let saved = RetirementXml::capture(&edit).unwrap();
            assert!(!format!("{saved:?}").contains("private"));
            let journal = serde_json::to_vec(&saved).unwrap();
            assert!(saved.verify_removed().is_err());
            apply(&edit, backup).unwrap();
            let recovered: RetirementXml = serde_json::from_slice(&journal).unwrap();
            recovered.verify_removed().unwrap();
            recovered.undo(backup).unwrap();
            undo_retirement(&edit, backup).unwrap();
            assert_eq!(fs::read_to_string(&edit.file).unwrap(), before);
            assert_eq!(fs::read_dir(backup).unwrap().count(), 2);
        });
    }

    #[test]
    fn refuses_missing_duplicate_unverified_and_edited_records() {
        fixture(|c, s, j, r, _| {
            assert!(retire(c, s, &[], j).is_err());
            assert!(retire(c, s, &[r.clone(), r.clone()], j).is_err());
            let mut legacy = r.clone();
            legacy.entry_digest = None;
            assert!(retire(c, s, &[legacy], j).is_err());
            let changed = fs::read_to_string(&r.file)
                .unwrap()
                .replace("private", "changed");
            fs::write(&r.file, &changed).unwrap();
            let sync = plan(c, s, &[r], &BTreeMap::new()).unwrap();
            assert!(retire(c, s, &sync.records, j).is_err());
            assert_eq!(fs::read_to_string(&sync.file).unwrap(), changed);
        });
    }

    #[test]
    fn generated_entries_keep_their_digest_across_owned_edits_and_recheck_other_scopes() {
        fixture(|c, s, j, r, backup| {
            fs::write(&r.file, "<toolchains/>").unwrap();
            let generated = plan(c, s, &[], &BTreeMap::from([(j.major, true)])).unwrap();
            apply(&generated, backup).unwrap();
            let updated = plan(
                c,
                s,
                &generated.records,
                &BTreeMap::from([(j.major, false)]),
            )
            .unwrap();
            assert!(updated.changed());
            apply(&updated, backup).unwrap();
            let edit = retire(c, s, &updated.records, j).unwrap();
            assert!(edit.warnings.is_empty());
            let other = s.maven.other_inputs.keys().next().unwrap();
            fs::write(other, fs::read(&r.file).unwrap()).unwrap();
            assert!(retire(c, s, &updated.records, j).is_err());
            assert!(apply(&edit, backup).is_err());
            assert_eq!(fs::read(&r.file).unwrap(), updated.after);
        });
    }

    #[test]
    fn concurrent_changes_block_both_uninstall_and_undo() {
        fixture(|c, s, j, r, backup| {
            let edit = retire(c, s, &[r], j).unwrap();
            let saved = RetirementXml::capture(&edit).unwrap();
            apply(&edit, backup).unwrap();
            let changed = "<toolchains><!-- another writer --></toolchains>";
            fs::write(&edit.file, changed).unwrap();
            assert!(saved.verify_removed().is_err());
            assert!(saved.undo(backup).is_err());
            assert_eq!(fs::read_to_string(&edit.file).unwrap(), changed);
        });
    }
}
