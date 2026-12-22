//! Restore a positively identified missing product. Reinstallation is a
//! WinGet install, but ownership rebinds the old MSI like an upgrade.
use super::*;
use crate::{
    catalog::{matches_package, package_version},
    discovery::java_version,
    ownership::Recorded,
    plan::Action,
};

/// A newer vendor release may use a different encoding of the fourth
/// component in the WinGet catalog and the Windows Installer registration.
fn offer_allowed(old: &Recorded, e: &Evidence) -> Checked<()> {
    if old.key != e.key
        || e.installed.is_some()
        || e.pinned == Some(true)
        || e.id != old.key.id()?
    {
        return Err("Expected an available installer for the missing vendor and major".into());
    }
    let prior =
        package_version(&old.version, old.key.major).ok_or("Unknown recorded MSI version")?;
    let candidate =
        package_version(&e.available, e.key.major).ok_or("Unknown restore package version")?;
    let local = java_version(old.runtime.as_deref().unwrap_or(&old.version))?;
    let remote = java_version(&e.runtime)?;
    if !matches_package(&old.key.vendor, local, prior)
        || !matches_package(&e.key.vendor, remote, candidate)
        || remote.release < local.release
        || remote.release == local.release
            && remote.build.zip(local.build).is_some_and(|(a, b)| a < b)
    {
        return Err("Unverified version or downgrade during restore".into());
    }
    Ok(())
}

/// Recheck the journal against the original product on both successful
/// completion and recovery. Oracle installer URLs identify the release but
/// the actual build is available only after installation.
pub(super) fn verify_result(
    records: &Records,
    h: &Host,
    offer: &Evidence,
    prior: &str,
    j: &Jdk,
) -> Checked<()> {
    let old = records
        .machine
        .packages
        .iter()
        .find(|p| p.key == offer.key && p.code == prior)
        .ok_or("Missing original identity for restoration")?;
    offer_allowed(old, offer)?;
    let registration = j
        .registration
        .as_ref()
        .ok_or("Missing restored registration")?;
    if !registration.product_code.eq_ignore_ascii_case(prior) {
        if h.registrations
            .iter()
            .any(|reg| reg.product_code.eq_ignore_ascii_case(prior))
        {
            return Err("The previous MSI registration has reappeared".into());
        }
        #[cfg(windows)]
        platform::verify_key_absent(prior)?;
    }
    let previous = java_version(old.runtime.as_deref().unwrap_or(&old.version))?;
    let actual = java_version(j.runtime_version.as_deref().unwrap_or(&j.version))?;
    if previous.release == actual.release && previous.build > actual.build {
        return Err("Restored runtime build is older or unverifiable".into());
    }
    Ok(())
}

/// A stale Maven reference is expected for this JDK alone. Check ownership
/// and the entire node before committing to an installation. The ordinary
/// repair transaction rechecks and refreshes the node after links work.
fn verify_maven(
    c: &Config,
    r: &Records,
    s: &Snapshot,
    old: &Recorded,
    alias: &std::path::Path,
) -> Checked<()> {
    let own = |row: &crate::toolchains::Record| {
        row.vendor == old.key.vendor && row.major == old.key.major
    };
    let mut inactive = c.clone();
    inactive.maven.target = if c.maven.target == "installation" {
        "user"
    } else {
        "installation"
    }
    .into();
    if r.entries(&inactive)
        .iter()
        .any(|row| own(row) || same_path(&row.alias, alias))
    {
        return Err("A previous Maven scope still references the missing JDK".into());
    }
    let mut records = r.entries(c).iter().filter(|row| own(row));
    let row = records.next();
    if records.next().is_some()
        || s.diagnostics
            .iter()
            .filter(|d| d.code == "maven.ownership_conflict")
            .count()
            != usize::from(row.is_some())
        || s.diagnostics.iter().any(|d| {
            matches!(
                d.code.as_str(),
                "maven.read"
                    | "maven.nonlocal"
                    | "maven.invalid_xml"
                    | "maven.target_unknown"
                    | "maven.ambiguous_home"
                    | "maven.scope_unavailable"
            )
        })
    {
        return Err("Resolve Maven ownership or file conflicts before restoration".into());
    }
    let related: Vec<_> = s
        .maven
        .entries
        .iter()
        .filter(|e| {
            same_path(&e.home, &old.home)
                || same_path(&e.home, alias)
                || (crate::maven::major(&e.version, &c.maven.java8_label) == Some(old.key.major)
                    && (e.vendor.is_empty()
                        || c.maven.vendors.get(&old.key.vendor) == Some(&e.vendor)))
        })
        .collect();
    let Some(row) = row else {
        return if related.is_empty() {
            Ok(())
        } else {
            Err("An unowned Maven entry refers to the missing installation".into())
        };
    };
    if !c.maven.enabled
        || !c.maven.auto_sync
        || c.maven.target != row.scope
        || !same_path(&row.alias, alias)
        || !s
            .maven
            .target
            .as_ref()
            .is_some_and(|p| same_path(p, &row.file))
        || !matches!(related.as_slice(),[e] if e.scope==row.scope && same_path(&e.home,alias) && e.vendor==row.vendor_label && e.version==row.version_label)
        || c.maven.vendors.get(&old.key.vendor) != Some(&row.vendor_label)
    {
        return Err("The Maven binding changed or automatic sync is disabled".into());
    }
    let text = crate::maven::read_xml(&row.file).map_err(|e| e.to_string())?;
    let doc = crate::maven::document(&text)?;
    let entries = crate::maven::entries(&doc, &row.scope)?;
    let mut matches = entries.iter().filter(|(_, e)| same_path(&e.home, alias));
    let node = matches.next().ok_or("Missing owned Maven entry")?.0;
    if matches.next().is_some()
        || row.entry_digest.as_ref() != Some(&store::fingerprint(&text.as_bytes()[node.range()])?)
    {
        return Err("The previously owned Maven entry was edited externally".into());
    }
    Ok(())
}

fn absent(c: &Config, r: &Records, h: &Host, s: &Snapshot, k: &Key) -> Checked<Recorded> {
    if !c.distribution.allowed.contains(&k.vendor)
        || c.retention.pinned_majors.contains(&k.major)
        || c.distribution
            .overrides
            .get(&k.major.to_string())
            .is_some_and(|v| v != &k.vendor)
        || c.distribution.uniqueness == crate::config::Uniqueness::Major
            && s.jdks.iter().any(|j| j.major == k.major)
        || r.machine.transitions.iter().any(|t| t.predecessor == *k)
    {
        return Err(
            "Policy, an existing installation or pending retirement prevents restoration".into(),
        );
    }
    if s.diagnostics
        .iter()
        .filter(|d| d.code == "ownership.package_conflict")
        .count()
        != 1
    {
        return Err("Restoration requires exactly one unresolved product identity".into());
    }
    let old = r
        .missing(c, h, s)
        .into_iter()
        .find(|p| p.key == *k)
        .ok_or("No confirmed missing product for this vendor and major")?;
    let alias = installation_alias(c, h, k)?;
    let owned = r.machine.links.iter().find(|l| same_path(&l.path, &alias));
    if owned.is_some_and(|link| k.vendor != "temurin" || !same_path(&link.target, &old.home)) {
        return Err("Unexpected major alias ownership".into());
    }
    match alias.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Ok(_) => {
            let link = owned.ok_or("A pre-existing unowned major alias blocks restore")?;
            integrations::AliasRetirement::capture(link)?;
        }
        Err(_) => return Err("Cannot inspect the existing major alias".into()),
    }
    verify_maven(c, r, s, &old, &alias)?;
    Ok(old)
}

pub fn restore(
    store: &Store,
    writer: Option<&Writer<'_>>,
    c: &Config,
    k: &Key,
    authority: &Authority<'_>,
) -> Checked<Report> {
    if pending(store)? || repair::pending(store)? {
        return Err("Settle pending operations before restoring a JDK".into());
    }
    if store.has_other_users()? {
        return Err("Other enrolled accounts require a separate reference review".into());
    }
    let view = store.read()?;
    let records = Records::decode(&view)?;
    let c = &records.effective(c);
    let host = host::capture()?;
    let s = records.observe(c, &host);
    let old = absent(c, &records, &host, &s, k)?;
    let mut keys = s
        .jdks
        .iter()
        .filter(|j| j.managed)
        .map(key)
        .collect::<std::collections::BTreeSet<_>>();
    keys.insert(k.clone());
    let catalog = Catalog::query(c, &s.jdks, keys, &Default::default(), now());
    let offer = catalog.get(k, now())?;
    require_install_offer(offer)?;
    offer_allowed(&old, offer)?;
    let client = Winget::probe(&c.network)?;
    client.ensure_unpinned(k)?;
    let mut result = Report::default();
    result.plan.offers.push(offer.clone());
    result.plan.actions.push(Action {
        kind: "restore",
        target: k.clone(),
        policy: "ownership.missing",
        reason: format!(
            "Restore missing {} {} and verify the new identity before rebinding MSI {}",
            k.vendor, k.major, old.code
        ),
        from: Some(old.version.clone()),
        to: Some(offer.available.clone()),
        outcome: "preview",
        depends_on: vec![
            "Verify original absence, current installer, aliases and Maven ownership".into(),
        ],
        path: Some(old.home.display().to_string()),
    });
    let Some(writer) = writer else {
        return Ok(result);
    };
    if !writer.protects(store) {
        return Err("Wrong machine writer for restoration".into());
    }
    let env = integrations::capture_environment()?;
    let check = || {
        client.ensure_unpinned(k)?;
        let h = host::capture()?;
        let current = records.observe(c, &h);
        if store.read()? != view
            || absent(c, &records, &h, &current, k)? != old
            || integrations::capture_environment()? != env
            || !offer.fresh(now())
        {
            return Err(
                "Product, ownership, environment or evidence changed before restoration".into(),
            );
        }
        (authority.check)()
    };
    let op = Pending {
        started_at: now(),
        sid: store.sid.clone(),
        base: view.revision.clone(),
        stage: Stage::Launching,
        offer: offer.clone(),
        prior: Some(old.code.clone()),
        environment: env.clone(),
        observed_code: None,
        successor: None,
    };
    match launch(
        store,
        writer,
        c,
        &client,
        op,
        &Support::from_catalog(&catalog, now()),
        &check,
    ) {
        Ok(change) => {
            result.products.push(change);
            result.plan.actions[0].outcome = "verified";
        }
        Err((code, reason)) => {
            result.exit_code = code;
            result.plan.blockers.push(reason);
            result.plan.actions[0].outcome = if code == 3 { "deferred" } else { "unverified" };
        }
    }
    Ok(result)
}

#[cfg(test)]
#[path = "restore_tests.rs"]
mod tests;
