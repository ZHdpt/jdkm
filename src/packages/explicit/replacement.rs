//! A replacement is two separately verified product operations. A confirmed
//! successor remains managed even if a later removal cannot be completed.
use super::*;

#[cfg(test)]
#[path = "replacement_tests.rs"]
mod tests;

/// Temporary vendor-major discovery applies only during one replacement.
/// Reject unrelated duplicate majors that a broader view would legitimize.
pub(super) fn pair(c: &Config, s: &Snapshot, from: &Key, to: &Key) -> Checked<()> {
    from.id()?;
    to.id()?;
    if from.vendor == to.vendor
        || from.major != to.major
        || !c.distribution.allowed.contains(&to.vendor)
        || !c.distribution.allowed.contains(&from.vendor)
    {
        return Err("Select two different allowed vendors for the same major".into());
    }
    let mut keys = std::collections::BTreeSet::new();
    let mut majors = std::collections::BTreeSet::new();
    for j in &s.jdks {
        let row = key(j);
        if !keys.insert(row.clone())
            || j.status == "conflict"
            || j.major == from.major && row != *from && row != *to
            || c.distribution.uniqueness == crate::config::Uniqueness::Major
                && !majors.insert(j.major)
                && j.major != from.major
        {
            return Err("Resolve inventory conflicts outside this replacement pair".into());
        }
    }
    if let Some(other) = target(s, to)? {
        if !other.managed {
            return Err(
                "The destination already exists. Review explicit adoption before replacement."
                    .into(),
            );
        }
        if !other.alias_valid || other.status != "candidate" {
            return Err("The destination requires repair".into());
        }
    }
    Ok(())
}

pub(super) fn supported(c: &Config, r: &Records, to: &Key, support: &Support) -> Checked<()> {
    let lts = *support
        .lines
        .get(to)
        .ok_or("No fresh support evidence for replacement target")?;
    if support.ended.contains_key(to)
        || !lts && (c.policy.ensure_lts.contains(&to.major) || r.machine.retained_lts.contains(to))
    {
        return Err("Replacement cannot meet the existing support or LTS requirement".into());
    }
    Ok(())
}

fn check_maven(c: &Config, source: &Source, from: &Key, to: &Key) -> Checked<()> {
    let rows = source.records.entries(c);
    let owned = rows
        .iter()
        .find(|p| p.vendor == from.vendor && p.major == from.major);
    if owned.is_none() {
        return Ok(());
    }
    if !c.maven.enabled || !c.maven.auto_sync {
        return Err("Maven integration is suspended".into());
    }
    if source.scan.maven.entries.iter().any(|row| {
        crate::maven::major(&row.version, &c.maven.java8_label) == Some(to.major)
            && (row.vendor.is_empty() || Some(&row.vendor) == c.maven.vendors.get(&to.vendor))
    }) {
        return Err("A Maven selector already matches the replacement. Resolve it before changing either product.".into());
    }
    let j = target(&source.scan, from)?.ok_or("Source missing")?;
    // Preflight the exact source node and its digest even when the new
    // directory is not installed yet. Never publish this removal edit.
    crate::toolchains::retire(c, &source.scan, rows, j)?;
    Ok(())
}

impl Explicit<'_> {
    pub fn replace(&self, to: &Key, sync_config: bool) -> Checked<Report> {
        let mut report = Report::default();
        let source = self.source(Some(to))?;
        let result = self.replace_from(source, to, sync_config, &mut report);
        if (result.is_err() || report.exit_code != 0) && !report.products.is_empty() {
            if report.exit_code == 3 {
                report.exit_code = 4;
            }
            report.plan.warnings.push(Diagnostic::warning("replace.partial","The replacement was installed and verified. Inspect both products. Resolve any pending recovery and preview the same replace command to reuse the destination."));
        }
        self.complete(report, result)
    }

    fn replace_from(
        &self,
        source: Source,
        to: &Key,
        sync_config: bool,
        report: &mut Report,
    ) -> Checked<()> {
        let from = self.key;
        let original = &source.records;
        let c = self.profile;
        self.review_source(&source, "replace", report)?;
        let migration = migration::policy(c, original, from, to)?;
        let change = profile::Change::prepare(self.before, &migration.edits)?;
        let mut after = migration.next.effective(&change.proposed(self.store)?);
        after.network = self.network.clone();
        let destination = target(&source.scan, to)?;
        let plan = &mut report.plan;
        let active = original.machine.active.as_ref();
        plan.projected_default = active.map(|k| if k == from { to.clone() } else { k.clone() });
        let mut details = migration.details;
        if !change.changed() {
            details.push("Keep the machine profile unchanged.".into())
        }
        if migration.approval && !sync_config {
            plan.blockers.push(
                "Review the affected vendor settings. Approve them separately with --sync-config."
                    .into(),
            );
        }
        let id = to.id()?;
        let introduction = if let Some(j) = destination {
            format!(
                "Reuse and verify {id} {} at {}.",
                j.version,
                j.home.display()
            )
        } else {
            format!(
                "Install and verify {id} alongside the source first. Allow disk space for both JDKs."
            )
        };
        let row = plan.actions.first_mut().ok_or("Missing source review")?;
        row.reason = format!(
            "{introduction} After verification, {} {}",
            row.reason.replacen("Remove ", "remove ", 1),
            details.join(" ")
        );
        row.depends_on.push(format!(
            "Verified target {id}, both java and javac, supported defaults and exact source removal"
        ));
        let m = &original.machine;
        for vendor in [&from.vendor, &to.vendor] {
            if c.links.manage_vendor_current {
                let expected = source
                    .scan
                    .jdks
                    .iter()
                    .filter(|p| p.managed && p.vendor == *vendor && key(p) != *from)
                    .map(|p| p.major)
                    .chain((vendor == &to.vendor).then_some(to.major))
                    .max();
                let hint = expected.map_or_else(
                    || "remove obsolete alias".into(),
                    |n| format!("candidate {n}"),
                );
                row.reason.push_str(&format!(
                    " {vendor} vendor default pending support check ({hint})."
                ));
            }
        }
        if let Some(k) = active.filter(|k| **k != *from) {
            row.reason
                .push_str(&format!(" Preserve global {} {}.", k.vendor, k.major));
        }
        if original
            .entries(c)
            .iter()
            .any(|r| r.major == from.major && r.vendor == from.vendor)
        {
            row.reason.push_str(&format!(
                " Migrate the owned Maven vendor '{}' to '{}' and update its JDK home.",
                c.maven.vendors[&from.vendor], c.maven.vendors[&to.vendor]
            ));
        }
        plan.warnings.push(Diagnostic::warning("replace.external","Review vendor-specific Maven project selectors, IDEs, services and paths outside JDKM. They will not be rewritten."));
        check_maven(c, &source, from, to)?;
        // A hold on the old MSI must not cause a new installation.
        self.verify_removal(&source.scan, Some(to))?;
        if !plan.blockers.is_empty() {
            report.exit_code = 3;
            return Ok(());
        }
        let mut support = Support::fetch(&after, &source.scan, now());
        if destination.is_none() {
            let offer_catalog = Catalog::query(
                &after,
                &source.scan.jdks,
                [to.clone()].into_iter().collect(),
                &Default::default(),
                now(),
            );
            let offer = offer_catalog.get(to, now())?;
            if offer.installed.is_some() || offer.pinned == Some(true) {
                return Err("Unexpected target registration or pin".into());
            }
            support.lines.insert(to.clone(), offer.lts);
            supported(&after, &migration.next, to, &support)?;
            let alias = installation_alias(&after, &host::capture()?, to)?;
            if !matches!(alias.symlink_metadata(),Err(e) if e.kind()==std::io::ErrorKind::NotFound)
            {
                return Err(format!(
                    "Resolve the pre-existing or inaccessible destination alias {}",
                    alias.display()
                ));
            }
            let text = format!(
                "Install {} {} ({}) and verify {}. Allow disk space for both JDKs.",
                offer.id,
                offer.available,
                offer.runtime,
                alias.display()
            );
            // The first action now carries the exact, verified destination.
            // Keep a single copy of the source review in the second action.
            plan.actions[0].reason = plan.actions[0]
                .reason
                .trim_start_matches(&introduction)
                .trim_start()
                .to_owned();
            plan.offers.push(offer.clone());
            plan.actions.insert(
                0,
                Action {
                    kind: "install",
                    target: to.clone(),
                    reason: text.clone(),
                    policy: "explicit",
                    from: None,
                    to: Some(offer.available.clone()),
                    outcome: "preview",
                    depends_on: vec!["Verified source machine MSI and unpinned package IDs".into()],
                    path: Some(alias.display().to_string()),
                },
            );
            let Some(_) = self.writer else { return Ok(()) };
            if !(self.review)(&format!("{text}\n{}", plan.actions[1].reason))? {
                return Err("Cancelled before installing the destination".into());
            }
            let check = || {
                change.check(self.store)?;
                removal::check_pins(self.network, from, Some(to))?;
                if self.store.read()? != source.view
                    || self.store.has_other_users()?
                    || !offer.fresh(now())
                {
                    return Err("Ownership or offer changed before installation".into());
                }
                let h = host::capture()?;
                let fresh = original.observe(c, &h);
                pair(c, &fresh, from, to)?;
                msi::Product::resolve(&fresh, from)?.verify(true)?;
                if incomplete(&fresh)
                    || !target(&fresh, from)?.is_some_and(|j| j.managed && j.alias_valid)
                    || target(&fresh, to)?.is_some()
                    || !matches!(alias.symlink_metadata(),Err(e) if e.kind()==std::io::ErrorKind::NotFound)
                {
                    return Err("Source or destination changed before installation".into());
                }
                Ok(())
            };
            self.verify_removal(&source.scan, Some(to))?;
            match successor::install(self, offer, &support, &check) {
                Ok(result) => {
                    report.products.push(result);
                    plan.actions[0].outcome = "verified";
                }
                Err((code, e)) => {
                    report.exit_code = code;
                    plan.actions[0].outcome = if code == 3 { "deferred" } else { "unverified" };
                    return Err(e);
                }
            }
        } else {
            supported(&after, &migration.next, to, &support)?;
        }
        let current = self.source(Some(to))?;
        let j = target(&current.scan, to)?
            .filter(|j| j.managed && j.alias_valid)
            .ok_or("Destination did not verify")?;
        platform::managed_home(&j.home)?;
        integrations::guard_retirement(j)?()?;
        if original
            .machine
            .packages
            .iter()
            .any(|p| !current.records.machine.packages.contains(p))
            || current.records.machine.active != m.active
            || current.records.machine.selection != m.selection
            || current.records.machine.transitions != m.transitions
        {
            return Err("An existing product, default or retention obligation changed. Review both installations.".into());
        }
        if destination.is_some() && current.view != source.view {
            return Err("Ownership changed during replacement".into());
        }
        let confirmed = migration::policy(c, &current.records, from, to)?;
        if confirmed.edits != migration.edits || confirmed.approval != migration.approval {
            return Err("Configuration effects changed during replacement. Review again.".into());
        }
        let proposal = Proposed {
            replacement: Some(to.clone()),
            next: confirmed.next,
            edits: confirmed.edits,
            details: vec![format!(
                "Verified {} {} at {}.",
                to.vendor,
                to.major,
                j.home.display()
            )],
            clear_last: false,
        };
        self.remove(current, proposal, report)
    }
}
