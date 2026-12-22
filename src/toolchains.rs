//! Explicit Maven ownership and minimal XML range edits. The caller holds the
//! writer lock, binds these records to the user and installation, and journals
//! the edit before publication. Never follow arbitrary paths found in XML.
use crate::{
    Snapshot,
    config::Config,
    inventory::Jdk,
    maven::{self, Toolchain},
    paths::{link_target, same_home, same_path},
};
use roxmltree::Node;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    ops::Range,
    path::{Path, PathBuf},
};

mod migrate;
pub(crate) mod publish;
mod retire;
pub use migrate::migrate;
pub use publish::apply;
pub use retire::{RetirementXml, retire, undo_retirement};

#[derive(Debug, Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub file: PathBuf,
    pub scope: String,
    pub vendor: String,
    pub major: u32,
    pub alias: PathBuf,
    pub version_label: String,
    pub vendor_label: String,
    pub generated: bool,
    // Only fields actually adopted or emitted belong to this record.
    pub runtime_version: Option<String>,
    pub lts: Option<String>,
    // Retirement removes the entire node, including unowned fields. It needs
    // stronger evidence than a synchronization of owned text values.
    #[serde(default)]
    pub entry_digest: Option<String>,
}

#[derive(Debug)]
pub struct Edit {
    pub file: PathBuf,
    pub before: Option<Vec<u8>>,
    pub after: Vec<u8>,
    pub records: Vec<Record>,
    pub warnings: Vec<String>,
    targets: Vec<(PathBuf, PathBuf)>,
    other_inputs: BTreeMap<PathBuf, Option<String>>,
}

impl Edit {
    pub fn changed(&self) -> bool {
        self.before.as_deref().unwrap_or_default() != self.after
    }
}

fn target<'a>(c: &Config, s: &'a Snapshot) -> Result<&'a Path, String> {
    if !c.maven.enabled {
        return Err("Maven integration is disabled".into());
    }
    let path = s
        .maven
        .target
        .as_deref()
        .ok_or("Maven target is unresolved")?;
    if s.maven.diagnostics.iter().any(|d| {
        matches!(
            d.code.as_str(),
            "maven.ambiguous_home"
                | "maven.invalid_xml"
                | "maven.nonlocal"
                | "maven.target_unknown"
                | "maven.scope_unavailable"
        )
    }) {
        return Err("Resolve unreadable or ambiguous Maven scopes before editing".into());
    }
    publish::validate(path)?;
    publish::check_scopes(&s.maven.other_inputs)?;
    Ok(path)
}

fn valid_alias(alias: &Path, home: &Path) -> bool {
    link_target(alias).is_some_and(|p| same_home(&p, home))
}

fn check_jdk(j: &Jdk) -> Result<(), String> {
    if j.status != "candidate" || !j.alias_valid || !valid_alias(&j.alias, &j.home) {
        return Err(format!(
            "Unverified JDK or major alias for {} {}",
            j.vendor, j.major
        ));
    }
    Ok(())
}

fn overlaps(t: &Toolchain, j: &Jdk, c: &Config) -> bool {
    same_path(&t.home, &j.alias)
        || same_path(&t.home, &j.home)
        || (maven::major(&t.version, &c.maven.java8_label) == Some(j.major)
            && (t.vendor.is_empty() || c.maven.vendors.get(&j.vendor) == Some(&t.vendor)))
}

fn other_scope(s: &Snapshot, j: &Jdk, c: &Config) -> bool {
    s.maven
        .entries
        .iter()
        .any(|t| t.scope != c.maven.target && overlaps(t, j, c))
}

type Row<'a, 'i> = (Node<'a, 'i>, Toolchain);

fn locate<'a, 'i>(rows: &'a [Row<'_, 'i>], j: &Jdk, c: &Config) -> Result<usize, String> {
    let mut matches = rows
        .iter()
        .enumerate()
        .filter(|(_, (_, t))| overlaps(t, j, c));
    if let Some((i, (_, t))) = matches.next()
        && matches.next().is_none()
        && same_path(&t.home, &j.alias)
        && maven::major(&t.version, &c.maven.java8_label) == Some(j.major)
        && c.maven.vendors.get(&j.vendor) == Some(&t.vendor)
    {
        return Ok(i);
    }
    Err(format!(
        "Missing, changed or ambiguous Maven entry for {} {}",
        j.vendor, j.major
    ))
}

fn field(node: Node<'_, '_>, name: &str) -> Result<Option<String>, String> {
    let text = maven::value(maven::child(node, "provides")?, name)?;
    Ok((!text.is_empty()).then_some(text))
}

fn check_row(record: &Record, row: &Row<'_, '_>) -> Result<(), String> {
    let (node, t) = row;
    if t.version != record.version_label
        || t.vendor != record.vendor_label
        || t.home != record.alias
        || record.runtime_version.is_some() && record.runtime_version != t.runtime_version
        || record.lts.is_some() && record.lts != field(*node, "lts")?
    {
        return Err(
            "An owned Maven field was edited outside jdkm. Review it before synchronization."
                .into(),
        );
    }
    Ok(())
}

pub fn adopt(c: &Config, s: &Snapshot, j: &Jdk) -> Result<Record, String> {
    let file = target(c, s)?;
    check_jdk(j)?;
    let text = maven::read_xml(file).map_err(|e| e.to_string())?;
    let doc = maven::document(&text)?;
    let rows = maven::entries(&doc, &c.maven.target)?;
    let (node, t) = &rows[locate(&rows, j, c)?];
    if other_scope(s, j, c)
        || !s.maven.entries.iter().any(|s| {
            s.scope == c.maven.target
                && s.status == "candidate"
                && s.home == t.home
                && s.vendor == t.vendor
                && s.version == t.version
                && s.runtime_version == t.runtime_version
        })
    {
        return Err("Maven entry changed or lacks an unambiguous adoption candidate".into());
    }
    let settings = &c.maven.metadata_fields;
    let extended = c.maven.metadata == "extended";
    Ok(Record {
        file: file.to_owned(),
        scope: c.maven.target.clone(),
        vendor: j.vendor.clone(),
        major: j.major,
        alias: t.home.clone(),
        version_label: t.version.clone(),
        vendor_label: t.vendor.clone(),
        generated: false,
        runtime_version: if extended && settings.runtime_version {
            t.runtime_version.clone()
        } else {
            None
        },
        lts: if extended && settings.lts {
            field(*node, "lts")?
        } else {
            None
        },
        entry_digest: Some(crate::store::fingerprint(&text.as_bytes()[node.range()])?),
    })
}

fn binding(record: &Record, c: &Config, s: &Snapshot, j: &Jdk, file: &Path) -> Result<(), String> {
    if record.scope != c.maven.target
        || !same_path(file, &record.file)
        || record.vendor != j.vendor
        || record.major != j.major
        || !same_path(&record.alias, &j.alias)
        || other_scope(s, j, c)
    {
        return Err(
            "Maven scope, file or JDK binding changed. Preserve the existing record.".into(),
        );
    }
    check_jdk(j)
}

pub fn verify(record: &Record, c: &Config, s: &Snapshot, j: &Jdk) -> Result<(), String> {
    let file = target(c, s)?;
    binding(record, c, s, j, file)?;
    let text = maven::read_xml(file).map_err(|e| e.to_string())?;
    let doc = maven::document(&text)?;
    let rows = maven::entries(&doc, &c.maven.target)?;
    check_row(record, &rows[locate(&rows, j, c)?])
}

type Change = (Range<usize>, String);

/// Never replace the enclosing element. Preserve comments and whitespace
/// outside a single text node and refuse mixed content with unclear boundaries.
fn refresh(
    text: &str,
    node: Node<'_, '_>,
    name: &str,
    owned: &mut Option<String>,
    new: Option<String>,
    changes: &mut Vec<Change>,
) -> Result<(), String> {
    let (Some(old), Some(new)) = (owned.as_mut(), new) else {
        return Ok(());
    };
    if *old == new {
        return Ok(());
    }
    let provides = maven::child(node, "provides")?.ok_or("Missing Maven provides element")?;
    replace_text(text, provides, name, &new, changes)?;
    *old = new;
    Ok(())
}

fn replace_text(
    text: &str,
    parent: Node<'_, '_>,
    name: &str,
    value: &str,
    changes: &mut Vec<Change>,
) -> Result<(), String> {
    let field = maven::child(parent, name)?.ok_or("Missing owned Maven field")?;
    let mut values = field
        .children()
        .filter(|n| n.is_text() && !n.text().unwrap_or_default().trim().is_empty());
    let range = values.next().ok_or("Missing Maven field text")?.range();
    let raw = &text[range.clone()];
    if values.next().is_some() || raw.contains('<') {
        return Err(format!(
            "Cannot safely replace a mixed or CDATA value in {name}"
        ));
    }
    let start = range.start + raw.len() - raw.trim_start().len();
    changes.push((start..range.start + raw.trim_end().len(), escape(value)));
    Ok(())
}

fn escape(v: &str) -> String {
    v.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn insert(text: &str, root: Node<'_, '_>, additions: &[Record]) -> Result<Change, String> {
    let raw = &text[root.range()];
    let name = raw[1..]
        .split([' ', '\t', '\n', '\r', '/', '>'])
        .next()
        .ok_or("Expected XML root")?;
    let prefix = name
        .strip_suffix("toolchains")
        .ok_or("Unexpected XML root")?;
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let indent = |i: usize| {
        text[..i]
            .rsplit('\n')
            .next()
            .filter(|s| s.trim().is_empty())
    };
    let outer = indent(root.range().start)
        .filter(|s| s.len() <= 128)
        .unwrap_or("");
    let unit = root
        .children()
        .filter(Node::is_element)
        .find_map(|n| {
            indent(n.range().start)
                .and_then(|s| s.strip_prefix(outer))
                .filter(|s| !s.is_empty() && s.len() <= 128)
        })
        .unwrap_or("  ");
    let (range, mut block) = if raw.ends_with("/>") {
        (root.range().end - 2..root.range().end, ">".to_owned())
    } else {
        let close = root.range().start + raw.rfind("</").ok_or("Expected closing tag")?;
        let at = text[..close].trim_end().len();
        (at..at, String::new())
    };
    let mut line = |depth: usize, value: String| {
        block.push_str(newline);
        block.push_str(outer);
        block.push_str(&unit.repeat(depth));
        block.push_str(&value);
    };
    for r in additions {
        line(1, format!("<{prefix}toolchain>"));
        line(2, format!("<{prefix}type>jdk</{prefix}type>"));
        line(2, format!("<{prefix}provides>"));
        for (k, v) in [
            ("version", Some(&r.version_label)),
            ("vendor", Some(&r.vendor_label)),
            ("runtime.version", r.runtime_version.as_ref()),
            ("lts", r.lts.as_ref()),
        ] {
            if let Some(val) = v {
                line(3, format!("<{prefix}{k}>{}</{prefix}{k}>", escape(val)));
            }
        }
        line(2, format!("</{prefix}provides>"));
        line(2, format!("<{prefix}configuration>"));
        let alias = escape(r.alias.to_str().ok_or("Cannot encode JDK alias")?);
        line(3, format!("<{prefix}jdkHome>{alias}</{prefix}jdkHome>"));
        line(2, format!("</{prefix}configuration>"));
        line(1, format!("</{prefix}toolchain>"));
    }
    if raw.ends_with("/>") {
        line(0, format!("</{name}>"));
    } else if text[range.start..].starts_with("</") {
        line(0, String::new());
    }
    Ok((range, block))
}

pub fn plan(
    c: &Config,
    s: &Snapshot,
    owned: &[Record],
    lts: &BTreeMap<u32, bool>,
) -> Result<Edit, String> {
    let file = target(c, s)?;
    let before = publish::read(file)?;
    let text = before
        .as_deref()
        .unwrap_or("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\r\n<toolchains/>\r\n");
    let doc = maven::document(text)?;
    let rows = maven::entries(&doc, &c.maven.target)?;
    let settings = &c.maven.metadata_fields;
    let extended = c.maven.metadata == "extended";
    let mut records = owned.to_vec();
    let mut warnings = Vec::new();
    let mut changes = Vec::new();
    let mut targets = Vec::new();
    let mut unchanged_entries = Vec::new();
    for (i, r) in records.iter_mut().enumerate() {
        let j = s
            .jdks
            .iter()
            .find(|j| j.managed && same_path(&j.alias, &r.alias))
            .ok_or("Owned toolchain is missing a managed installation")?;
        if owned[..i]
            .iter()
            .any(|prev| same_path(&prev.alias, &r.alias))
        {
            return Err("Duplicate Maven ownership records".into());
        }
        binding(r, c, s, j, file)?;
        let row = &rows[locate(&rows, j, c)?];
        check_row(r, row)?;
        let digest = crate::store::fingerprint(&text.as_bytes()[row.0.range()])?;
        unchanged_entries.push(r.entry_digest.as_ref() == Some(&digest));
        targets.push((j.alias.clone(), j.home.clone()));
        if row.1.current || field(row.0, "env")?.is_some() {
            warnings.push(format!(
                "Preserved existing current or env metadata for {} {}",
                j.vendor, j.major
            ));
        }
        if extended && settings.runtime_version {
            refresh(
                text,
                row.0,
                "runtime.version",
                &mut r.runtime_version,
                j.runtime_version.clone(),
                &mut changes,
            )?;
        }
        if extended && settings.lts {
            refresh(
                text,
                row.0,
                "lts",
                &mut r.lts,
                lts.get(&j.major).map(bool::to_string),
                &mut changes,
            )?;
        }
    }
    for j in s.jdks.iter().filter(|j| j.managed) {
        if owned.iter().any(|r| same_path(&r.alias, &j.alias)) {
            continue;
        }
        check_jdk(j)?;
        if other_scope(s, j, c) || rows.iter().any(|(_, t)| overlaps(t, j, c)) {
            warnings.push(format!(
                "Preserved unowned or conflicting Maven entry for {} {}",
                j.vendor, j.major
            ));
            continue;
        }
        let version_label = if j.major == 8 {
            c.maven.java8_label.clone()
        } else {
            j.major.to_string()
        };
        records.push(Record {
            file: file.to_owned(),
            scope: c.maven.target.clone(),
            major: j.major,
            vendor: j.vendor.clone(),
            alias: j.alias.clone(),
            version_label,
            vendor_label: c
                .maven
                .vendors
                .get(&j.vendor)
                .ok_or("Missing Maven vendor label")?
                .clone(),
            generated: true,
            runtime_version: if extended && settings.runtime_version {
                j.runtime_version.clone()
            } else {
                None
            },
            lts: if extended && settings.lts {
                lts.get(&j.major).map(bool::to_string)
            } else {
                None
            },
            entry_digest: None,
        });
        targets.push((j.alias.clone(), j.home.clone()));
    }
    if records.len() > owned.len() {
        changes.push(insert(text, doc.root_element(), &records[owned.len()..])?);
    }
    let mut after = if changes.is_empty() && before.is_none() {
        String::new()
    } else {
        text.to_owned()
    };
    changes.sort_unstable_by_key(|(range, _)| range.start);
    for (range, replacement) in changes.into_iter().rev() {
        after.replace_range(range, &replacement);
    }
    if after.len() > maven::XML_LIMIT {
        return Err("Edited toolchains file exceeds 4 MiB".into());
    }
    if !after.is_empty() {
        let staged = maven::document(&after)?;
        let rows = maven::entries(&staged, &c.maven.target)?;
        for (i, r) in records.iter_mut().enumerate() {
            let j = s
                .jdks
                .iter()
                .find(|j| same_path(&j.alias, &r.alias))
                .ok_or("Missing verified alias")?;
            let row = &rows[locate(&rows, j, c)?];
            check_row(r, row)?;
            // Never silently approve a legacy record or someone else's new
            // custom fields just because we updated an owned version label.
            if i >= owned.len() || unchanged_entries[i] {
                r.entry_digest = Some(crate::store::fingerprint(&after.as_bytes()[row.0.range()])?);
            }
        }
    }
    Ok(Edit {
        file: file.into(),
        before: before.map(String::into_bytes),
        after: after.into_bytes(),
        records,
        warnings,
        targets,
        other_inputs: s.maven.other_inputs.clone(),
    })
}

#[cfg(test)]
mod tests;
