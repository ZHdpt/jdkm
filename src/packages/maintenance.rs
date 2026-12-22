//! Commit the moving track only after the resulting homes and integrations
//! have been re-read. An interrupted install can be reused by a later run.
use super::*;
use crate::{Diagnostic, ownership::Machine, retention};

pub(super) struct Run<'a> {
    pub store: &'a Store,
    pub writer: &'a Writer<'a>,
    pub c: &'a Config,
    pub catalog: &'a Catalog,
    pub support: &'a Support,
    pub authority: &'a Authority<'a>,
}

fn installed<'a>(s: &'a Snapshot, k: &Key) -> Checked<&'a Jdk> {
    target(s, k)?
        .filter(|j| j.managed && j.alias_valid)
        .ok_or_else(|| {
            format!(
                "Verify managed {} {} and its major alias",
                k.vendor, k.major
            )
        })
}

fn advance(
    machine: &mut Machine,
    s: &Snapshot,
    support: &Support,
    prior: &Key,
    next: &Key,
    at: u64,
) -> Checked<()> {
    if machine.track.as_ref() != Some(prior) || !support.lines.contains_key(next) {
        return Err("Track or successor support changed during verification".into());
    }
    let j = installed(s, prior)?;
    let successor = installed(s, next)?;
    let lts = match support.lines.get(prior) {
        Some(lts) => *lts,
        None if support.ended.contains_key(prior) => false,
        _ => return Err("Cannot establish the predecessor lifecycle".into()),
    };
    // A later feed disagreement must not turn an enrolled LTS into a
    // retirement candidate, including future majors with no local LTS suffix.
    let lts = lts || machine.retained_lts.contains(prior) || crate::policy::designated_lts(j);
    retention::record(&mut machine.transitions, j, successor, lts, at)?;
    if lts {
        machine.retain_lts(prior);
    }
    machine.enroll(next, support.lines[next]);
    Ok(())
}

fn confirm_windows(m: &mut Machine, support: &Support, at: u64) -> Checked<()> {
    for t in &mut m.transitions {
        if t.verified_at > at || t.eol_at.is_some_and(|end| end > at) {
            return Err("Clock precedes the recorded transition".into());
        }
        if let Some(&end) = support.ended.get(&t.predecessor) {
            if end > at {
                return Err("Future end of support".into());
            }
            // Oracle publishes an instant. For Temurin the data gives us
            // an observation, so repeated scans cannot move the goalposts.
            let saved = t.eol_at.get_or_insert(end);
            if t.predecessor.vendor == "oracle" {
                *saved = (*saved).max(end);
            }
        } else if support.lines.contains_key(&t.predecessor) {
            // A positive reinstatement invalidates earlier EOL evidence.
            t.eol_at = None;
        }
    }
    Ok(())
}

/// If the release protecting an older fallback has itself reached EOL,
/// verify a replacement and start a complete new local overlap.
fn refresh_successors(m: &mut Machine, s: &Snapshot, support: &Support, at: u64) -> Checked<()> {
    let Some(active) = m.track.as_ref().filter(|k| support.lines.contains_key(*k)) else {
        return Ok(());
    };
    for t in m.transitions.clone() {
        if t.successor.vendor == active.vendor
            && t.successor.major < active.major
            && support.ended.contains_key(&t.successor)
        {
            retention::record(
                &mut m.transitions,
                installed(s, &t.predecessor)?,
                installed(s, active)?,
                false,
                at,
            )?;
        }
    }
    Ok(())
}

impl Run<'_> {
    fn integrate(&self, result: &mut Report) -> Checked<()> {
        let view = self.store.read()?;
        let records = Records::decode(&view)?;
        let scan = || -> Checked<Snapshot> { Ok(records.observe(self.c, &host::capture()?)) };
        let s = scan()?;
        if !s.jdks.iter().any(|j| j.managed) {
            return Ok(());
        }
        if incomplete(&s) {
            return Err("Incomplete inventory after maintenance".into());
        }
        let (path, home) = integrations::environment()?;
        let proposal = repair::propose(
            self.c,
            &s,
            &records,
            &Job::Repair,
            self.support,
            (&path, home.as_deref()),
        )?;
        result.plan.projected_default = proposal.selected.clone();
        result.plan.warnings.extend(
            proposal
                .warnings
                .iter()
                .map(|m| Diagnostic::warning("maintenance.integration", m)),
        );
        (self.authority.check)()?;
        repair::execute(
            self.store,
            self.writer,
            &view,
            self.c,
            &proposal,
            self.support,
            scan,
        )
    }

    pub(super) fn finish(
        &self,
        enrolled: Option<&Key>,
        successor: Option<&Key>,
        result: &mut Report,
    ) -> Checked<()> {
        self.integrate(result)?;
        let view = self.store.read()?;
        let mut records = Records::decode(&view)?;
        let s = records.observe(self.c, &host::capture()?);
        let before = records.machine.clone();
        let m = &mut records.machine;
        if let Some(next) = successor {
            let prior = enrolled.ok_or("A new enrollment may not advance")?;
            if incomplete(&s)
                || s.diagnostics
                    .iter()
                    .any(|d| d.code == "maven.ownership_conflict")
            {
                return Err("Successor integration verification failed".into());
            }
            self.catalog.get(next, now())?;
            advance(m, &s, self.support, prior, next, now())?;
            result.plan.warnings.push(Diagnostic::warning(
                "feature.advanced",
                format!(
                    "Verified {} {} after {}. The prior release remains installed.",
                    next.vendor, next.major, prior.major
                ),
            ));
        } else if m.track.is_none()
            && let Some(seed) = self.c.policy.feature_major
        {
            // A profile may start tracking an installation already owned.
            let vendor = crate::plan::seed_vendor(self.c, seed);
            let mut candidates = s.jdks.iter().filter(|j| {
                j.major == seed
                    && j.managed
                    && j.alias_valid
                    && vendor.is_none_or(|v| v == j.vendor)
                    && self.support.lines.contains_key(&key(j))
            });
            if let (Some(j), None) = (candidates.next(), candidates.next()) {
                let seed = key(j);
                m.enroll(&seed, self.catalog.get(&seed, now())?.lts);
            }
        } else if self.c.policy.feature_major.is_some()
            && let Some(active) = &m.track
            && !m.retained_lts.contains(active)
            && self.catalog.get(active, now()).is_ok_and(|e| e.lts)
        {
            // Backfill ownership from versions which retained an LTS only
            // when moving on to its successor.
            let verified = installed(&s, active)?;
            m.retain_lts(&key(verified));
        }
        if self.c.policy.feature_major.is_some() {
            refresh_successors(m, &s, self.support, now())?;
        }
        confirm_windows(m, self.support, now())?;
        if before != *m {
            (self.authority.check)()?;
            records.publish(self.writer, &view)?;
        }
        for t in &records.machine.transitions {
            if matches!(self.authority.retirement, Retirement::Disabled) {
                result.plan.warnings.push(t.notice(self.c));
                continue;
            }
            (self.authority.check)()?;
            match retire::attempt(self, t, result) {
                Ok(()) => result.plan.warnings.push(Diagnostic::warning(
                    "retention.retired",
                    format!("Retired {} {}", t.predecessor.vendor, t.predecessor.major),
                )),
                Err(e) if result.exit_code >= 4 || removal::pending(self.store)? => return Err(e),
                Err(e) => {
                    result.plan.warnings.push(t.notice(self.c));
                    let msg = format!(
                        "Keep {} {} ({}). {e}",
                        t.predecessor.vendor, t.predecessor.major, t.product_code
                    );
                    if t.deadline(self.c).is_ok_and(|d| d <= now())
                        && self.c.policy.retirement != "never"
                    {
                        result.plan.blockers.push(msg);
                        result.exit_code = 3;
                    } else {
                        result
                            .plan
                            .warnings
                            .push(Diagnostic::warning("retention.held", msg));
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn loss_of_the_intermediate_successor_restarts_a_full_overlap() {
        let (c, s) = crate::retention::tests::sample(&[26, 27, 28]);
        let k: Vec<_> = s.jdks.iter().map(key).collect();
        let mut m = Machine::default();
        m.track = Some(k[0].clone());
        let mut support = Support::default();
        support.ended.insert(k[0].clone(), 10);
        support.lines.insert(k[1].clone(), false);
        advance(&mut m, &s, &support, &k[0], &k[1], 20).unwrap();
        confirm_windows(&mut m, &support, 20).unwrap();
        support.lines.remove(&k[1]);
        support.ended.insert(k[1].clone(), 200);
        support.lines.insert(k[2].clone(), false);
        advance(&mut m, &s, &support, &k[1], &k[2], 300).unwrap();
        refresh_successors(&mut m, &s, &support, 300).unwrap();
        assert_eq!(m.transitions[0].successor, k[2]);
        assert_eq!(m.transitions[0].eol_at, Some(10));
        assert_eq!(m.transitions[0].deadline(&c), Ok(300 + 7 * 86400));
    }
    #[test]
    fn retained_designation_survives_a_later_conflicting_end_of_support() {
        let (_, s) = crate::retention::tests::sample(&[29, 30]);
        let prior = key(&s.jdks[0]);
        let next = key(&s.jdks[1]);
        let mut support = Support::default();
        support.ended.insert(prior.clone(), 100);
        support.lines.insert(next.clone(), false);
        let mut m = Machine::default();
        m.enroll(&prior, true);
        advance(&mut m, &s, &support, &prior, &next, 200).unwrap();
        assert_eq!(m.retained_lts, [prior]);
        assert!(m.transitions.is_empty());
    }

    #[test]
    fn verified_movement_retains_lts_and_only_starts_a_non_lts_timer_once() {
        let (c, mut s) = crate::retention::tests::sample(&[24, 25, 26, 27]);
        let keys: Vec<_> = s.jdks.iter().map(key).collect();
        let mut support = Support::default();
        let mut m = Machine::default();
        m.track = Some(keys[0].clone());
        support.lines.insert(keys[1].clone(), true);
        support.lines.insert(keys[2].clone(), false);
        support.ended.insert(keys[0].clone(), 100);
        s.jdks[1].alias_valid = false;
        assert!(advance(&mut m, &s, &support, &keys[0], &keys[1], 200).is_err());
        assert!(m.transitions.is_empty());
        s.jdks[1].alias_valid = true;
        advance(&mut m, &s, &support, &keys[0], &keys[1], 200).unwrap();
        assert_eq!(m.track.as_ref(), Some(&keys[1]));
        assert_eq!(m.retained_lts, [keys[1].clone()]);
        confirm_windows(&mut m, &support, 200).unwrap();
        let deadline = m.transitions[0].deadline(&c).unwrap();
        advance(&mut m, &s, &support, &keys[1], &keys[2], 300).unwrap();
        let mut restored: Machine =
            serde_json::from_slice(&serde_json::to_vec(&m).unwrap()).unwrap();
        assert_eq!(restored.retained_lts, [keys[1].clone()]);
        assert_eq!(restored.transitions.len(), 1);
        support.lines.insert(keys[3].clone(), false);
        advance(&mut restored, &s, &support, &keys[2], &keys[3], 400).unwrap();
        support.ended.insert(keys[0].clone(), 500);
        confirm_windows(&mut restored, &support, 500).unwrap();
        assert_eq!(restored.transitions.len(), 2);
        assert_eq!(restored.transitions[0].deadline(&c), Ok(deadline));
        assert!(restored.transitions[1].deadline(&c).is_err());
        assert_eq!(c.policy.feature_major, Some(24));
        assert!(c.policy.ensure_lts.is_empty());
    }
}
