//! Installation is only the first half of replacement. Permit the reviewed
//! pair temporarily without changing any default, XML or persistent policy.
use super::*;
use crate::{
    config::{DefaultStrategy, Uniqueness},
    ownership::Recorded,
    profile,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Binding {
    source: Recorded,
    active: Option<Key>,
    profile: profile::Change,
}

impl Binding {
    pub(super) fn config(&self, store: &Store, records: &Records) -> Checked<Config> {
        self.profile.check(store)?;
        let mut c = records.effective(&self.profile.proposed(store)?);
        c.distribution.uniqueness = Uniqueness::VendorMajor;
        c.maven.auto_sync = false;
        c.links.manage_vendor_current = false;
        c.default.strategy = DefaultStrategy::Manual;
        c.default.major = None;
        c.default.vendor = None;
        Ok(c)
    }

    pub(super) fn verify(
        &self,
        store: &Store,
        c: &Config,
        records: &Records,
        h: &Host,
        offer: &Evidence,
    ) -> Checked<()> {
        if *c != self.config(store, records)?
            || !records.machine.packages.contains(&self.source)
            || self.active != records.machine.active
            || offer.installed.is_some()
            || offer.pinned == Some(true)
            || offer.id != offer.key.id()?
            || !c.distribution.allowed.contains(&offer.key.vendor)
            || offer.key.major != self.source.key.major
            || offer.key.vendor == self.source.key.vendor
        {
            return Err("Replacement identity, selection or profile changed".into());
        }
        let scan = records.observe(c, h);
        let source = target(&scan, &self.source.key)?;
        let unique_major =
            self.profile.proposed(store)?.distribution.uniqueness == Uniqueness::Major;
        let mut majors = std::collections::BTreeSet::new();
        if incomplete(&scan)
            || !source.is_some_and(|j| j.managed && j.alias_valid)
            || scan.jdks.iter().any(|j| {
                j.status == "conflict"
                    || j.major == offer.key.major
                        && key(j) != offer.key
                        && key(j) != self.source.key
                    || unique_major && j.major != offer.key.major && !majors.insert(j.major)
            })
        {
            return Err("Cannot verify the original product and replacement pair".into());
        }
        if let Some(active) = &self.active {
            let j = target(&scan, active)?
                .filter(|j| j.managed && j.alias_valid)
                .ok_or("Missing original default JDK")?;
            if !same_home(&c.links.root.join(&c.links.current), &j.home) {
                return Err("Original global default changed during replacement".into());
            }
        }
        Ok(())
    }

    pub(super) fn completed(
        &self,
        store: &Store,
        c: &Config,
        records: &Records,
        h: &Host,
        offer: &Evidence,
        env: &OriginalEnvironment,
    ) -> Checked<()> {
        self.verify(store, c, records, h, offer)?;
        let scan = records.observe(c, h);
        let j = target(&scan, &offer.key)?
            .filter(|j| j.managed && j.alias_valid)
            .ok_or("Cannot confirm the managed successor and its alias")?;
        if !offer.verifies(j)?
            || integrations::capture_environment()? != *env
            || j.vendor == "temurin"
                && !records
                    .machine
                    .links
                    .iter()
                    .any(|l| same_path(&l.path, &j.alias) && same_path(&l.target, &j.home))
        {
            return Err("Check the successor identity, alias and original machine settings".into());
        }
        Ok(())
    }

    pub(super) fn retry(&self, to: &Key) -> String {
        format!(
            "Recovered the verified successor. Both JDKs remain installed. Review jdkm replace {} --from {} --to {} to finish the switch.",
            to.major, self.source.key.vendor, to.vendor
        )
    }
}

pub(super) fn install(
    request: &Explicit<'_>,
    offer: &Evidence,
    support: &Support,
    check: &dyn Fn() -> Checked<()>,
) -> Result<Change, (u8, String)> {
    let hold = |reason: String| (3, reason);
    let store = request.store;
    let writer = request
        .writer
        .filter(|w| w.protects(store))
        .ok_or_else(|| hold("Replacement requires the machine writer".into()))?;
    if request.offline || pending(store).map_err(hold)? || repair::pending(store).map_err(hold)? {
        return Err(hold(
            "Resolve pending operations and review online first".into(),
        ));
    }
    let view = store.read().map_err(hold)?;
    let records = Records::decode(&view).map_err(hold)?;
    let source = records
        .machine
        .packages
        .iter()
        .find(|p| p.key == *request.key)
        .ok_or_else(|| hold("No owned source product".into()))?;
    let binding = Binding {
        source: source.clone(),
        active: records.machine.active.clone(),
        profile: profile::Change::prepare(request.before, &[]).map_err(hold)?,
    };
    let c = binding.config(store, &records).map_err(hold)?;
    let env = integrations::capture_environment().map_err(hold)?;
    let client = Winget::probe(request.network).map_err(hold)?;
    let recheck = || -> Checked<()> {
        check()?;
        let h = host::capture()?;
        binding.verify(store, &c, &records, &h, offer)?;
        let s = records.observe(&c, &h);
        let alias = installation_alias(&c, &h, &offer.key)?;
        if store.read()? != view
            || store.has_other_users()?
            || !offer.fresh(now())
            || integrations::capture_environment()? != env
            || precondition(&c, &records, &s, offer, false)?.is_some()
            || !alias
                .symlink_metadata()
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        {
            return Err(
                "Successor, alias, profile or ownership changed before installation".into(),
            );
        }
        Ok(())
    };
    let op = Pending {
        started_at: now(),
        sid: store.sid.clone(),
        base: view.revision.clone(),
        stage: Stage::Launching,
        offer: offer.clone(),
        prior: None,
        environment: env.clone(),
        observed_code: None,
        successor: Some(binding.clone()),
    };
    launch(store, writer, &c, &client, op, support, &recheck)
}

#[cfg(test)]
#[path = "successor_tests.rs"]
mod tests;
