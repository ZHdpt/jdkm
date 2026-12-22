//! Optional, explicit persistence of one LTS requirement. A verified product
//! remains managed if the independent profile publication needs a retry.
use crate::{
    Snapshot,
    catalog::Key,
    config::Config,
    host,
    ownership::{Records, key},
    plan::{Action, Intent, Plan},
    profile::{self, Edit},
    store::{Store, Writer},
};

pub struct Change {
    target: Key,
    before: Vec<u8>,
    after: String,
}

/// Which policy would actively request this installation? A vendor override
/// alone only chooses a provider if a request is made.
pub fn reason(c: &Config, track: Option<&Key>, k: &Key) -> Option<&'static str> {
    if let Some(seed) = c.policy.feature_major
        && track.map_or_else(
            || seed == k.major && crate::plan::seed_vendor(c, seed).is_none_or(|v| v == k.vendor),
            |active| active == k,
        )
    {
        return Some("track");
    }
    (c.policy.ensure_lts.contains(&k.major)
        && c.distribution
            .overrides
            .get(&k.major.to_string())
            .is_none_or(|v| v == &k.vendor))
    .then_some("lts")
}

impl Change {
    pub fn prepare(
        intent: &Intent,
        s: &Snapshot,
        actions: &[Action],
        before: Vec<u8>,
    ) -> Result<Self, String> {
        let (n, vendor) = match intent {
            Intent::Install { major, vendor }
            | Intent::Adopt {
                major: Some(major),
                vendor,
                ..
            } => (*major, vendor),
            _ => return Err("Save one unambiguous LTS at a time".into()),
        };
        if !crate::policy::known_lts(n) {
            return Err(
                "--save requires a recognized LTS. Use policy.feature_major for feature tracking."
                    .into(),
            );
        }
        let relevant = |k: &Key| k.major == n && vendor.as_ref().is_none_or(|v| v == &k.vendor);
        let mut targets = s
            .jdks
            .iter()
            .filter(|j| j.managed)
            .map(key)
            .chain(
                actions
                    .iter()
                    .filter(|a| matches!(a.kind, "install" | "adopt"))
                    .map(|a| a.target.clone()),
            )
            .filter(relevant);
        let target = targets
            .next()
            .ok_or("Verify installation or adoption before saving a requirement")?;
        if targets.next().is_some()
            || s.jdks
                .iter()
                .any(|j| j.managed && j.major == n && j.vendor != target.vendor)
        {
            return Err(
                "Cannot represent two managed vendors for a major in one requirement".into(),
            );
        }
        let text = std::str::from_utf8(&before).map_err(|_| "Expected a UTF-8 machine profile")?;
        let after = profile::edit(text, &[Edit::Require(target.clone())])?;
        Ok(Self {
            target,
            before,
            after,
        })
    }

    fn action(&self, outcome: &'static str) -> Action {
        Action {
            kind: "save",
            target: self.target.clone(),
            policy: "policy.ensure_lts",
            reason: if self.before == self.after.as_bytes() {
                format!(
                    "Requirement for {} {} already saved",
                    self.target.vendor, self.target.major
                )
            } else {
                format!(
                    "Save policy.ensure_lts and distribution.overrides.{} = {}. Re-enroll any existing schedule.",
                    self.target.major, self.target.vendor
                )
            },
            from: None,
            to: None,
            path: None,
            depends_on: vec![],
            outcome,
        }
    }

    pub fn commit(&self, store: &Store, writer: &Writer<'_>, c: &Config) -> Result<Action, String> {
        let r = Records::decode(&store.read()?)?;
        let s = r.observe(c, &host::capture()?);
        if !s.jdks.iter().any(|j| j.managed && key(j) == self.target) {
            return Err("Ownership could not be verified. Profile unchanged.".into());
        }
        profile::publish(store,writer,&self.before,&self.after).map_err(|e|format!(
            "Ownership already recorded. Check the profile and retry adopt {} --vendor {} --save after review. {e}",
            self.target.major,self.target.vendor))?;
        Ok(self.action("verified"))
    }
}

pub fn preview(p: &mut Plan, intent: &Intent, s: &Snapshot, before: &[u8]) {
    if p.blockers.is_empty() {
        match Change::prepare(intent, s, &p.actions, before.to_vec()) {
            Ok(change) => p.actions.push(change.action("preview")),
            Err(reason) => p.blockers.push(reason),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn requirements_are_independent_of_vendor_preferences_and_seed_advancement() {
        let mut c = Config::default();
        let k = Key::new(21, "temurin");
        c.distribution
            .overrides
            .insert("21".into(), "temurin".into());
        assert_eq!(reason(&c, None, &k), None);
        c.policy.ensure_lts.push(21);
        assert_eq!(reason(&c, None, &k), Some("lts"));
        assert_eq!(reason(&c, None, &Key::new(21, "oracle")), None);
        c.policy.feature_major = Some(26);
        let newer = Key::new(27, "oracle");
        assert_eq!(reason(&c, Some(&newer), &newer), Some("track"));
        assert_eq!(reason(&c, Some(&newer), &Key::new(26, "oracle")), None);
    }
    #[test]
    fn only_selected_lts_can_be_saved() {
        let (_, mut s) = crate::retention::tests::sample(&[21, 27]);
        let intent = |major| Intent::Install {
            major,
            vendor: None,
        };
        assert!(Change::prepare(&intent(27), &s, &[], vec![]).is_err());
        let change = Change::prepare(&intent(21), &s, &[], vec![]).unwrap();
        let c = Config::parse(&change.after).unwrap();
        assert_eq!(c.policy.ensure_lts, [21]);
        assert_eq!(c.distribution.overrides["21"], "temurin");
        s.jdks.iter_mut().find(|j| j.major == 21).unwrap().managed = false;
        assert!(Change::prepare(&intent(21), &s, &[], vec![]).is_err());
        let mut p = Plan::default();
        preview(&mut p, &intent(21), &s, &[]);
        assert_eq!(p.blockers.len(), 1);
    }
}
