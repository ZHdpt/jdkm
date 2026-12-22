//! Explicit, foreground disposition of a verified owned product. The same
//! review is produced for preview, approval, and blocked qualification.
use super::*;
use crate::{Diagnostic, plan::Action, profile, release::Requirement};

pub struct Explicit<'a> {
    pub store: &'a Store,
    pub writer: Option<&'a Writer<'a>>,
    pub profile: &'a Config,
    pub before: &'a [u8],
    pub network: &'a crate::config::Network,
    pub offline: bool,
    pub key: &'a Key,
    pub review: &'a dyn Fn(&str) -> Checked<bool>,
}

struct Proposed {
    next: Records,
    edits: Vec<profile::Edit>,
    details: Vec<String>,
    clear_last: bool,
}

struct Source {
    view: store::View,
    records: Records,
    scan: Snapshot,
}

impl Explicit<'_> {
    fn source(&self) -> Checked<Source> {
        if self.offline && self.writer.is_some() {
            return Err("Live removal requires online evidence".into());
        }
        if self.writer.is_some_and(|w| !w.protects(self.store))
            || pending(self.store)?
            || repair::pending(self.store)?
        {
            return Err("Inspect pending operations with repair first".into());
        }
        if Config::parse(std::str::from_utf8(self.before).map_err(|_| "Invalid UTF-8 profile")?)?
            != *self.profile
        {
            return Err("The machine profile changed during review".into());
        }
        profile::Change::prepare(self.before, &[])?.check(self.store)?;
        let view = self.store.read()?;
        let records = Records::decode(&view)?;
        let c = records.effective(self.profile);
        let scan = records.observe(&c, &host::capture()?);
        Ok(Source {
            view,
            records,
            scan,
        })
    }

    fn review_source(
        &self,
        source: &Source,
        kind: &'static str,
        report: &mut Report,
    ) -> Checked<()> {
        let r = &source.records;
        let s = &source.scan;
        let c = r.effective(self.profile);
        let j = target(s, self.key)?
            .filter(|j| j.managed)
            .ok_or("No verified owned product. Review doctor --offline, release or restore.")?;
        let reg = j.registration.as_ref().ok_or("Missing MSI registration")?;
        let mut detail = format!(
            "Remove {} {} v{} (MSI {}) at {}. Major alias {} ({}).",
            j.vendor,
            j.major,
            reg.version,
            reg.product_code,
            j.home.display(),
            j.alias.display(),
            if j.vendor == "oracle" {
                "installer-owned"
            } else {
                "verify and remove after uninstall"
            }
        );
        for row in r
            .entries(&c)
            .iter()
            .filter(|p| p.vendor == j.vendor && p.major == j.major)
        {
            detail.push_str(&format!(
                " Affected {} Maven entry in {}.",
                row.scope,
                row.file.display()
            ));
        }
        for alias in r
            .machine
            .links
            .iter()
            .filter(|l| same_path(&l.target, &j.home) && !same_path(&l.path, &j.alias))
        {
            detail.push_str(&format!(" Review {}.", alias.path.display()));
        }
        report.plan.actions.push(Action {
            kind,
            target: self.key.clone(),
            policy: "explicit",
            reason: detail,
            from: Some(reg.version.clone()),
            to: None,
            outcome: "preview",
            depends_on: vec![],
            path: Some(j.home.display().to_string()),
        });
        if self.store.has_other_users()? {
            return Err("Another enrolled account needs a separate reference review".into());
        }
        if c.retention.pinned_majors.contains(&j.major)
            || c.retention.protected_majors.contains(&j.major)
        {
            return Err("A pinned or protected major cannot be removed".into());
        }
        references(&c, s, r, j, false)?;
        integrations::guard_retirement(j)?()?;
        Ok(())
    }

    fn qualify(&self, scan: &Snapshot) -> Checked<()> {
        let j = target(scan, self.key)?.ok_or("Missing source")?;
        let reg = j.registration.as_ref().ok_or("Missing MSI registration")?;
        if self.offline {
            return Err("Offline preview only. Exact MSI qualification, pins and support must be checked online.".into());
        }
        Winget::probe(self.network)?.qualified_removal(
            self.key,
            &reg.product_code,
            &reg.version,
        )?;
        platform::managed_home(&j.home)?;
        in_use::ensure_idle(&j.home)
    }

    pub fn uninstall(&self, o: &uninstall::Options) -> Checked<Report> {
        let mut report = Report::default();
        let source = self.source()?;
        let run = || -> Checked<()> {
            self.review_source(&source, "uninstall", &mut report)?;
            let (next, edits, details) =
                uninstall::policy(self.profile, &source.records, &source.scan, self.key, o)?;
            if o.requirement == Requirement::Keep {
                report.plan.warnings.push(Diagnostic::warning(
                    "release.required",
                    "Kept policy.ensure_lts. Maintenance can reinstall this major.",
                ));
            }
            let proposal = Proposed {
                next,
                edits,
                details,
                clear_last: o.clear_default,
            };
            self.remove(source, proposal, &mut report)
        };
        let result = run();
        self.complete(report, result)
    }

    fn complete(&self, mut report: Report, result: Checked<()>) -> Checked<Report> {
        if let Err(reason) = result {
            if report.exit_code == 0 {
                report.exit_code = if self.writer.is_some()
                    && (pending(self.store)? || !report.products.is_empty())
                {
                    4
                } else {
                    3
                };
            }
            if self.writer.is_some() && pending(self.store)? {
                report.plan.blockers.push(
                    "Recovery pending. Inspect repair with the original account before retrying."
                        .into(),
                );
            }
            report.plan.blockers.push(reason);
            for a in &mut report.plan.actions {
                if a.outcome == "preview" {
                    a.outcome = "deferred"
                }
            }
        }
        Ok(report)
    }

    fn remove(&self, source: Source, mut proposal: Proposed, report: &mut Report) -> Checked<()> {
        let Source {
            view,
            records,
            scan,
        } = source;
        let k = self.key;
        let j = target(&scan, k)?.ok_or("Missing removal target")?;
        let change = profile::Change::prepare(self.before, &proposal.edits)?;
        let mut c = proposal.next.effective(&change.proposed(self.store)?);
        c.network = self.network.clone();
        if change.changed() {
            report.plan.warnings.push(Diagnostic::warning(
                "profile.changed",
                "Re-enroll any existing schedule after the profile changes.",
            ));
        } else {
            proposal
                .details
                .push("Keep the machine profile unchanged.".into())
        }
        if records
            .entries(&c)
            .iter()
            .any(|p| p.major == k.major && p.vendor == k.vendor)
        {
            if !c.maven.enabled || !c.maven.auto_sync {
                return Err("Maven integration is suspended".into());
            }
            let edit = crate::toolchains::retire(&c, &scan, records.entries(&c), j)?;
            proposal.details.push(format!(
                "Back up {} and remove only the owned entry.",
                edit.file.display()
            ));
            proposal.details.extend(edit.warnings);
        }
        let index = report.plan.actions.len() - 1;
        let append = |report: &mut Report, details: &[String]| {
            if !details.is_empty() {
                let text = &mut report.plan.actions[index].reason;
                text.push(' ');
                text.push_str(&details.join(" "));
            }
        };
        append(report, &proposal.details);
        if let Err(reason) = self.qualify(&scan) {
            report.plan.blockers.push(reason)
        }
        let at = now();
        let changes_default = records.machine.active.as_ref() == Some(k)
            || records.machine.vendor_defaults.contains(k);
        let support = if !self.offline && changes_default {
            Support::fetch(&c, &scan, at)
        } else {
            Support::default()
        };
        for w in &support.warnings {
            report
                .plan
                .warnings
                .push(Diagnostic::warning("default.support", w))
        }
        let defaults = integrations::Departure::plan(
            &c,
            &scan,
            &records,
            &mut proposal.next,
            j,
            &support,
            proposal.clear_last,
        )?;
        append(report, &defaults.actions);
        let m = &proposal.next.machine;
        report.plan.projected_default = m.active.clone();
        let names = m
            .vendor_defaults
            .iter()
            .map(|k| format!("{} {}", k.vendor, k.major))
            .collect::<Vec<_>>();
        append(
            report,
            &[format!(
                "Resulting managed vendor defaults [{}].",
                names.join(", ")
            )],
        );
        if !report.plan.blockers.is_empty() {
            report.exit_code = 3;
            return Ok(());
        }
        if self.store.read()? != view {
            return Err("Ownership changed. Review again.".into());
        }
        change.check(self.store)?;
        let Some(writer) = self.writer else {
            return Ok(());
        };
        let description = report.plan.actions[index].reason.clone();
        let action = report.plan.actions[index].kind;
        let authorize = || {
            change.check(self.store)?;
            if now().checked_sub(at).is_none_or(|age| age >= 86_400) {
                return Err("Review expired. Refresh the preview.".into());
            }
            Ok(())
        };
        let approval = |_: &str, _: &Snapshot| {
            if (self.review)(&description)? {
                Ok(())
            } else {
                Err("Cancelled before staging".into())
            }
        };
        let eligible = |_: &Records, s: &Snapshot| {
            let observed = target(s, k)?
                .filter(|p| p.managed)
                .ok_or("Source ownership changed")?;
            if !same_path(&observed.home, &j.home)
                || !same_path(&observed.alias, &j.alias)
                || observed
                    .registration
                    .as_ref()
                    .map(|r| (&r.product_code, &r.version))
                    != j.registration
                        .as_ref()
                        .map(|r| (&r.product_code, &r.version))
            {
                return Err("The approved MSI changed".into());
            }
            Ok(())
        };
        removal::Request {
            store: self.store,
            writer,
            c: &c,
            key: k,
            authorize: &authorize,
            approve: &approval,
            eligible: &eligible,
            kind: action,
            policy: "explicit",
            reason: &description,
            adjustment: Some(removal::Adjustment {
                view,
                next: proposal.next,
                profile: change.clone(),
                defaults,
            }),
        }
        .execute(report)
    }
}
