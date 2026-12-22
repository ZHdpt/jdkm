//! Redirect one verified Maven binding during temporary vendor coexistence.
//! Product eligibility and lifecycle evidence remain package policy decisions.
use super::*;
use crate::{inventory::is_product_code, store::fingerprint};

fn member(c: &Config, s: &Snapshot, j: &Jdk) -> Result<(), String> {
    check_jdk(j)?;
    let reg = j
        .registration
        .as_ref()
        .ok_or("Missing Maven migration registration")?;
    let mut matches = s.jdks.iter().filter(|p| {
        (p.vendor == j.vendor && p.major == j.major)
            || same_path(&p.alias, &j.alias)
            || same_path(&p.home, &j.home)
            || p.registration
                .as_ref()
                .is_some_and(|r| r.product_code.eq_ignore_ascii_case(&reg.product_code))
    });
    if !j.managed
        || !c.distribution.allowed.contains(&j.vendor)
        || !is_product_code(&reg.product_code)
        || !same_path(&reg.location, &j.home)
        || !matches.next().is_some_and(|p| {
            p.managed
                && p.alias_valid
                && p.status == "candidate"
                && p.vendor == j.vendor
                && p.major == j.major
                && p.architecture == "x64"
                && p.architecture == j.architecture
                && p.version == j.version
                && p.runtime_version == j.runtime_version
                && same_path(&p.alias, &j.alias)
                && same_path(&p.home, &j.home)
                && p.registration.as_ref().is_some_and(|r| {
                    r.product_code == reg.product_code
                        && r.version == reg.version
                        && same_path(&r.location, &j.home)
                })
        })
        || matches.next().is_some()
    {
        return Err("Expected one verified managed installation per migration identity".into());
    }
    Ok(())
}

/// Preserve all selectors and metadata except the owned vendor, home and
/// runtime. The original and replacement node digests bind rollback to this
/// exact edit, including custom fields outside jdkm's ownership.
pub fn migrate(
    c: &Config,
    s: &Snapshot,
    owned: &[Record],
    j: &Jdk,
    destination: &Jdk,
) -> Result<Edit, String> {
    if !c.maven.auto_sync || j.major != destination.major || j.vendor == destination.vendor {
        return Err("Maven migration requires enabled sync and two vendors for one major".into());
    }
    let file = target(c, s)?;
    member(c, s, j)?;
    member(c, s, destination)?;
    let mut related = owned.iter().enumerate().filter(|(_, r)| {
        [j, destination]
            .iter()
            .any(|p| same_path(&r.alias, &p.alias) || (r.major == p.major && r.vendor == p.vendor))
    });
    let (index, from) = related.next().ok_or("No owned Maven source entry")?;
    if related.next().is_some() || other_scope(s, destination, c) {
        return Err("Resolve competing Maven ownership or selectors before replacement".into());
    }
    binding(from, c, s, j, file)?;
    let before = publish::read(file)?.ok_or("Missing owned Maven file")?;
    let doc = maven::document(&before)?;
    let rows = maven::entries(&doc, &c.maven.target)?;
    let source = &rows[locate(&rows, j, c)?];
    if rows.iter().any(|(_, row)| overlaps(row, destination, c)) {
        return Err("An existing Maven selector or home conflicts with the destination".into());
    }
    let mut records = owned.to_vec();
    let to = &mut records[index];
    to.vendor.clone_from(&destination.vendor);
    to.alias.clone_from(&destination.alias);
    to.vendor_label = c
        .maven
        .vendors
        .get(&to.vendor)
        .ok_or("Missing destination Maven vendor label")?
        .clone();
    if from.runtime_version.is_some() {
        if c.maven.metadata != "extended" || !c.maven.metadata_fields.runtime_version {
            return Err("An owned runtime.version requires enabled metadata sync".into());
        }
        to.runtime_version = Some(
            destination
                .runtime_version
                .clone()
                .ok_or("Missing destination runtime version")?,
        );
    }
    let after = retire::migrate_node(&before, source, from, to)?;
    let staged = maven::document(&after)?;
    let migrated = maven::entries(&staged, &c.maven.target)?;
    let replacement = &migrated[locate(&migrated, destination, c)?];
    check_row(to, replacement)?;
    to.entry_digest = Some(fingerprint(&after.as_bytes()[replacement.0.range()])?);
    let mut warnings = vec![format!(
        "Review Maven projects that request vendor '{}' for JDK {}. The migrated entry uses '{}'.",
        from.vendor_label, from.major, to.vendor_label
    )];
    if (from.runtime_version.is_none() && source.1.runtime_version.is_some())
        || source.1.current
        || field(source.0, "env")?.is_some()
    {
        warnings.push("Review preserved Maven metadata outside jdkm ownership".into());
    }
    let edit = Edit {
        file: file.into(),
        before: Some(before.into_bytes()),
        after: after.into_bytes(),
        records,
        warnings,
        targets: vec![
            (j.alias.clone(), j.home.clone()),
            (destination.alias.clone(), destination.home.clone()),
        ],
        other_inputs: s.maven.other_inputs.clone(),
    };
    RetirementXml::capture_migration(&edit, from)?;
    Ok(edit)
}
