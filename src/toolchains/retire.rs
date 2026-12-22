//! Reversible removal or migration of one unchanged owned Maven node.
//! Neither operation can generate entries or refresh unrelated metadata.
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

/// Derive the staged document from owned text fields only. Replaying this
/// derivation on recovery preserves every unowned byte, including comments.
pub(super) fn migrate_node(
    text: &str,
    row: &Row<'_, '_>,
    from: &Record,
    to: &Record,
) -> Result<String, String> {
    check_row(from, row)?;
    let node = row.0;
    if from.entry_digest.as_ref() != Some(&fingerprint(&text.as_bytes()[node.range()])?)
        || from.vendor == to.vendor
        || from.major != to.major
        || from.scope != to.scope
        || from.version_label != to.version_label
        || from.generated != to.generated
        || same_path(&from.alias, &to.alias)
        || from.runtime_version.is_some() != to.runtime_version.is_some()
        || from.lts.is_some() != to.lts.is_some()
    {
        return Err(
            "Maven migration requires one unchanged owned node with matching fields".into(),
        );
    }
    let mut changes = Vec::new();
    for (name, mut old, new) in [
        (
            "vendor",
            Some(from.vendor_label.clone()),
            Some(to.vendor_label.clone()),
        ),
        (
            "runtime.version",
            from.runtime_version.clone(),
            to.runtime_version.clone(),
        ),
        ("lts", from.lts.clone(), to.lts.clone()),
    ] {
        refresh(text, node, name, &mut old, new, &mut changes)?;
    }
    let config = maven::child(node, "configuration")?.ok_or("Missing Maven configuration")?;
    let field = maven::child(config, "jdkHome")?.ok_or("Missing Maven jdkHome")?;
    let mut values = field
        .children()
        .filter(|n| n.is_text() && !n.text().unwrap_or_default().trim().is_empty());
    let range = values.next().ok_or("Missing Maven jdkHome text")?.range();
    let raw = &text[range.clone()];
    if values.next().is_some() || raw.contains('<') {
        return Err("Cannot migrate mixed or CDATA jdkHome text".into());
    }
    let start = range.start + raw.len() - raw.trim_start().len();
    changes.push((
        start..range.start + raw.trim_end().len(),
        escape(to.alias.to_str().ok_or("Invalid Maven alias")?),
    ));
    changes.sort_unstable_by_key(|(range, _)| range.start);
    let mut after = text.to_owned();
    for (range, replacement) in changes.into_iter().rev() {
        after.replace_range(range, &replacement);
    }
    if after.len() > maven::XML_LIMIT {
        return Err("Migrated toolchains file exceeds 4 MiB".into());
    }
    Ok(after)
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Migration {
    from: Record,
    to: Record,
    home: PathBuf,
}

/// Persist only in the protected journal. Keep one UTF-8 copy, the original
/// node range and (for a migration) the exact source and destination bindings.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetirementXml {
    file: PathBuf,
    original: String,
    remove: Range<usize>,
    alias: PathBuf,
    home: PathBuf,
    other_inputs: BTreeMap<PathBuf, Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    migration: Option<Migration>,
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
        Self::prepare(edit, alias, home, None)
    }

    /// Capture both verified aliases before changing the source entry. Only
    /// the surviving destination will be required after the source is removed.
    pub fn capture_migration(edit: &Edit, from: &Record) -> Result<Self, String> {
        let [(alias, home), (destination, target)] = edit.targets.as_slice() else {
            return Err("Expected source and destination Maven targets".into());
        };
        let mut matches = edit
            .records
            .iter()
            .filter(|r| same_path(&r.alias, destination) || same_path(&r.alias, alias));
        let to = matches.next().ok_or("Missing migrated Maven record")?;
        if matches.next().is_some()
            || !same_path(destination, &to.alias)
            || !valid_alias(alias, home)
            || !valid_alias(destination, target)
            || same_home(home, target)
        {
            return Err("Ambiguous or changed Maven migration targets".into());
        }
        Self::prepare(
            edit,
            alias,
            home,
            Some(Migration {
                from: from.clone(),
                to: to.clone(),
                home: target.clone(),
            }),
        )
    }

    fn prepare(
        edit: &Edit,
        alias: &Path,
        home: &Path,
        migration: Option<Migration>,
    ) -> Result<Self, String> {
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
            alias: alias.into(),
            home: home.into(),
            other_inputs: edit.other_inputs.clone(),
            migration,
        };
        if matches.next().is_some() || saved.removed()?.as_bytes() != edit.after {
            return Err("Expected one exact owned Maven edit".into());
        }
        Ok(saved)
    }

    fn removed(&self) -> Result<String, String> {
        if self.original.len() > maven::XML_LIMIT
            || self.original.get(self.remove.clone()).is_none()
        {
            return Err("Invalid Maven retirement journal".into());
        }
        let doc = maven::document(&self.original)?;
        let rows = maven::entries(&doc, "retirement")?;
        let mut matches = rows.iter().filter(|(_, t)| same_path(&t.home, &self.alias));
        let source = matches.next().ok_or("Missing journaled Maven source")?;
        if matches.next().is_some() || source.0.range() != self.remove {
            return Err("Maven journal range does not match the unique source node".into());
        }
        if let Some(Migration { from, to, .. }) = &self.migration {
            if !same_path(&self.file, &from.file)
                || !same_path(&self.file, &to.file)
                || rows.iter().any(|(_, t)| same_path(&t.home, &to.alias))
            {
                return Err("Conflicting Maven migration binding".into());
            }
            let after = migrate_node(&self.original, source, from, to)?;
            let staged = maven::document(&after)?;
            let entries = maven::entries(&staged, &to.scope)?;
            let target = entries
                .iter()
                .find(|(_, t)| same_path(&t.home, &to.alias))
                .ok_or("Missing migrated Maven node")?;
            check_row(to, target)?;
            if entries.len() != rows.len()
                || to.entry_digest.as_ref()
                    != Some(&fingerprint(&after.as_bytes()[target.0.range()])?)
            {
                return Err("Migrated node does not match reviewed Maven ownership".into());
            }
            return Ok(after);
        }
        let mut after = self.original.clone();
        after.replace_range(self.remove.clone(), "");
        Ok(after)
    }

    /// Recheck immediately before uninstall and again before committing state.
    pub fn verify_removed(&self) -> Result<(), String> {
        publish::check_scopes(&self.other_inputs)?;
        if self
            .migration
            .as_ref()
            .is_some_and(|m| !valid_alias(&m.to.alias, &m.home))
        {
            return Err("Migrated Maven destination alias changed".into());
        }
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
            assert!(
                serde_json::to_value(&saved)
                    .unwrap()
                    .get("migration")
                    .is_none()
            );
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
    fn migration_replays_one_node_and_guards_both_targets_and_owned_fields() {
        fixture(|c, s, j, r, backup| {
            let parent = backup.parent().unwrap();
            let home = parent.join("new-home");
            fs::create_dir(&home).unwrap();
            support::directory_link(parent, "new-alias", Path::new("new-home"));
            let mut to = r.clone();
            to.vendor = "temurin".into();
            to.vendor_label = "Temurin".into();
            to.alias = parent.join("new-alias");
            to.runtime_version = r.runtime_version.as_ref().map(|_| "27+36".into());
            let original = fs::read_to_string(&r.file).unwrap();
            let doc = maven::document(&original).unwrap();
            let rows = maven::entries(&doc, &c.maven.target).unwrap();
            let row = &rows[locate(&rows, j, c).unwrap()];
            let after = migrate_node(&original, row, &r, &to).unwrap();
            assert!(after.contains("<custom>private</custom><env>JAVA_HOME</env>"));
            let staged = maven::document(&after).unwrap();
            let entries = maven::entries(&staged, &to.scope).unwrap();
            assert_eq!(entries.len(), rows.len());
            let node = entries.iter().find(|(_, t)| t.home == to.alias).unwrap().0;
            to.entry_digest = Some(fingerprint(&after.as_bytes()[node.range()]).unwrap());
            let mut edit = Edit {
                file: r.file.clone(),
                before: Some(original.as_bytes().to_vec()),
                after: after.as_bytes().to_vec(),
                records: vec![to.clone()],
                warnings: vec![],
                targets: vec![
                    (j.alias.clone(), j.home.clone()),
                    (to.alias.clone(), home.clone()),
                ],
                other_inputs: s.maven.other_inputs.clone(),
            };
            let capture = |e: &Edit| RetirementXml::capture_migration(e, &r);
            assert!(RetirementXml::capture(&edit).is_err());
            let mut stale = r.clone();
            stale.entry_digest = None;
            assert!(RetirementXml::capture_migration(&edit, &stale).is_err());
            edit.records[0].lts = Some("true".into());
            assert!(capture(&edit).is_err());
            edit.records[0] = to;
            edit.after = after.replace("private", "changed").into_bytes();
            assert!(capture(&edit).is_err());
            edit.after = after.as_bytes().to_vec();
            let journal = serde_json::to_vec(&capture(&edit).unwrap()).unwrap();
            let recovered: RetirementXml = serde_json::from_slice(&journal).unwrap();
            recovered.undo(backup).unwrap();
            apply(&edit, backup).unwrap();
            recovered.verify_removed().unwrap();
            let moved = parent.join("moved");
            fs::rename(&home, &moved).unwrap();
            assert!(recovered.verify_removed().is_err());
            fs::rename(&moved, &home).unwrap();
            let concurrent = after.replace("private", "another writer");
            fs::write(&edit.file, &concurrent).unwrap();
            assert!(recovered.verify_removed().is_err());
            assert!(recovered.undo(backup).is_err());
            assert_eq!(fs::read_to_string(&edit.file).unwrap(), concurrent);
            fs::write(&edit.file, &after).unwrap();
            recovered.undo(backup).unwrap();
            recovered.undo(backup).unwrap();
            assert_eq!(fs::read_to_string(&edit.file).unwrap(), original);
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
