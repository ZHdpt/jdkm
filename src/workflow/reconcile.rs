//! A single reviewed recovery action per invocation. Never treat an
//! unconfirmed product as a clean installation slot.
use super::*;
use crate::{Command, preview};
use zhdpt_jdkm::{
    catalog::Key,
    packages::{self, Authority, Report, Retirement},
    release::{self, Requirement},
    requirement,
    store::Writer,
};

#[derive(Args, Clone)]
pub struct Target {
    pub major: u32,
    #[arg(long)]
    pub vendor: Option<String>,
}

#[derive(Args, Clone)]
pub struct Decision {
    #[command(flatten)]
    pub target: Target,
    /// Also withdraw an unsatisfied ensure_lts requirement.
    #[arg(long, conflicts_with = "keep_requirement")]
    pub remove_requirement: bool,
    /// Allow a later maintenance run to request this major again.
    #[arg(long)]
    pub keep_requirement: bool,
    /// Explicitly end feature tracking for the selected installation.
    #[arg(long)]
    pub stop_track: bool,
    /// Explicitly relinquish a dependent default selection.
    #[arg(long)]
    pub clear_default: bool,
}

impl Target {
    pub(super) fn resolve(&self, r: &Records) -> Result<Key, Failure> {
        if self.major == 0 {
            return Err(invalid("Expected a positive major".into()));
        }
        let mut rows = r.machine.packages.iter().filter(|p| {
            p.key.major == self.major && self.vendor.as_ref().is_none_or(|v| v == &p.key.vendor)
        });
        let k = rows.next().ok_or_else(|| {
            blocked("No matching managed product. Check list or review adoption.".into())
        })?;
        if rows.next().is_some() {
            return Err(blocked("Multiple vendors. Specify --vendor.".into()));
        }
        Ok(k.key.clone())
    }
}

pub(super) fn ask(message: &str) -> Result<String, Failure> {
    eprint!("{message} ");
    io::stderr().flush().map_err(|e| failed(e.to_string()))?;
    let mut value = String::new();
    io::stdin()
        .read_line(&mut value)
        .map_err(|e| failed(e.to_string()))?;
    Ok(value.trim().to_ascii_lowercase())
}

impl Decision {
    pub(super) fn requirement(
        &self,
        cli: &Cli,
        c: &Config,
        r: &Records,
        k: &Key,
    ) -> Result<Requirement, Failure> {
        if self.remove_requirement {
            return Ok(Requirement::Remove);
        }
        if self.keep_requirement {
            return Ok(Requirement::Keep);
        }
        if cli.apply && interactive(cli) && release::needs_requirement(c, r, k) {
            return match ask("This major is required. [R]emove the requirement, [K]eep it (maintenance can reinstall), [C]ancel (default)")?.as_str(){
                "r"=>Ok(Requirement::Remove),"k"=>Ok(Requirement::Keep),
                _=>Err(blocked("Cancelled. No changes made.".into())),
            };
        }
        Ok(Requirement::Ask)
    }
}

fn choose_missing(c: &Config, track: Option<&Key>, keys: &[Key]) -> Option<Key> {
    match keys {
        [k] if c.reconciliation.missing == "restore"
            && requirement::reason(c, track, k).is_some()
            && !c.retention.pinned_majors.contains(&k.major) =>
        {
            Some(k.clone())
        }
        _ => None,
    }
}

fn missing(c: &Config, r: &Records) -> Result<Vec<Key>, String> {
    let h = host::capture()?;
    let s = r.observe(c, &h);
    Ok(r.missing(c, &h, &s).into_iter().map(|p| p.key).collect())
}

pub(super) fn scheduled(
    ctx: &Context<'_>,
    r: &Records,
    writer: Option<&Writer<'_>>,
    authority: &Authority<'_>,
) -> Result<Option<Report>, String> {
    if ctx.profile.reconciliation.missing != "restore" {
        return Ok(None);
    }
    let c = r.effective(&ctx.profile);
    let Some(k) = choose_missing(&c, r.machine.track.as_ref(), &missing(&c, r)?) else {
        return Ok(None);
    };
    (authority.check)()?;
    packages::restore(&ctx.store, writer, &c, &k, authority).map(Some)
}

pub(crate) fn intercept(cli: &Cli, c: &Config, command: &Command) -> Option<ResultCode> {
    match command {
        Command::Release(d) => Some(direct(cli, c, &d.target, Some(d), None)),
        Command::Uninstall(d) => Some(dispose(cli, c, Disposition::Uninstall(d))),
        Command::Replace(d) => Some(dispose(cli, c, Disposition::Replace(d))),
        Command::Restore(t) => Some(direct(cli, c, t, None, None)),
        Command::Preview(preview::Request::Maintain { retire: false })
            if !cli.offline
                && cli.config.is_none()
                && (c.reconciliation.missing == "restore"
                    || cli.apply && interactive(cli) && c.reconciliation.missing == "prompt") =>
        {
            match maintenance(cli, c) {
                Ok(res) => res,
                Err(e) => Some(Err(e)),
            }
        }
        _ => None,
    }
}

#[derive(Args, Clone)]
pub struct Replace {
    pub major: u32,
    #[arg(long)]
    pub from: String,
    #[arg(long)]
    pub to: String,
    /// Approve only the affected vendor-specific TOML and saved default changes.
    #[arg(long)]
    pub sync_config: bool,
}
enum Disposition<'a> {
    Uninstall(&'a Decision),
    Replace(&'a Replace),
}
enum Reviewed {
    Uninstall(packages::Uninstall),
    Replace(Key, bool),
}
impl Disposition<'_> {
    fn name(&self) -> &'static str {
        match self {
            Self::Uninstall(_) => "uninstall",
            Self::Replace(_) => "replace",
        }
    }
}

fn dispose(cli: &Cli, c: &Config, choice: Disposition<'_>) -> ResultCode {
    if cli.config.is_some() || cli.apply && cli.offline {
        return Err(invalid(
            "Use the machine profile. Applying removal requires online verification.".into(),
        ));
    }
    let op = choice.name();
    let ctx = Context {
        cli,
        profile: c.clone(),
        store: ownership::live_store().map_err(blocked)?,
        operation: op,
    };
    let network = c
        .network
        .route(cli.proxy.as_deref(), cli.no_proxy)
        .map_err(invalid)?;
    let before = crate::profile_bytes().map_err(blocked)?;
    let view = ctx.store.read().map_err(blocked)?;
    let r = Records::decode(&view).map_err(blocked)?;
    let (k, opts) = match &choice {
        Disposition::Uninstall(d) => {
            let key = d.target.resolve(&r)?;
            let o = packages::Uninstall {
                requirement: d.requirement(cli, c, &r, &key)?,
                clear_default: d.clear_default,
                stop_track: d.stop_track,
            };
            (key, Reviewed::Uninstall(o))
        }
        Disposition::Replace(d) => {
            let target = Target {
                major: d.major,
                vendor: Some(d.from.clone()),
            };
            let from = Key::new(d.major, &d.from);
            let to = Key::new(d.major, &d.to);
            from.id().map_err(invalid)?;
            to.id().map_err(invalid)?;
            if from == to {
                return Err(invalid("Choose two distinct vendors".into()));
            }
            (target.resolve(&r)?, Reviewed::Replace(to, d.sync_config))
        }
    };
    let lock = if cli.apply {
        Some(ctx.lock(&host::capture().map_err(blocked)?)?)
    } else {
        None
    };
    if ctx.store.read().map_err(blocked)? != view
        || crate::profile_bytes().map_err(blocked)? != before
    {
        return Err(blocked("State changed. Review the operation again.".into()));
    }
    let review = |details: &str| {
        if !interactive(cli) {
            return Ok(true);
        }
        let answer = ask(&format!("{details}\nProceed with {op}? [y/N]")).map_err(|(_, e)| e)?;
        Ok(matches!(answer.as_str(), "yes" | "y"))
    };
    let request = packages::Explicit {
        store: &ctx.store,
        writer: lock.as_ref(),
        profile: c,
        before: &before,
        network: &network,
        offline: cli.offline,
        key: &k,
        review: &review,
    };
    let outcome = match opts {
        Reviewed::Uninstall(options) => request.uninstall(&options),
        Reviewed::Replace(to, sync) => request.replace(&to, sync),
    };
    let report = ctx.finish(
        lock.as_ref(),
        op,
        if cli.offline {
            "offline"
        } else {
            &network.mode
        },
        None,
        outcome,
    )?;
    write_report(cli, report)
}

fn maintenance(cli: &Cli, c: &Config) -> Result<Option<ResultCode>, Failure> {
    let store = ownership::live_store().map_err(blocked)?;
    let view = store.read().map_err(blocked)?;
    if view.machine.is_none() || view.user.is_none() {
        return Ok(None);
    }
    if repair::pending(&store).map_err(blocked)? || packages::pending(&store).map_err(blocked)? {
        return Err(blocked(
            "Pending changes. Inspect repair before reconciliation.".into(),
        ));
    }
    let r = Records::decode(&view).map_err(blocked)?;
    let effective = r.effective(c);
    let keys = missing(&effective, &r).map_err(blocked)?;
    if let Some(k) = choose_missing(&effective, r.machine.track.as_ref(), &keys) {
        return Ok(Some(direct(
            cli,
            c,
            &Target {
                major: k.major,
                vendor: Some(k.vendor),
            },
            None,
            Some(&view),
        )));
    }
    if !cli.apply || !interactive(cli) || c.reconciliation.missing != "prompt" {
        return Ok(None);
    }
    let Some(k) = keys.first() else {
        return Ok(None);
    };
    let d = Decision {
        target: Target {
            major: k.major,
            vendor: Some(k.vendor.clone()),
        },
        remove_requirement: false,
        keep_requirement: false,
        stop_track: false,
        clear_default: false,
    };
    let choice = ask(&format!(
        "Missing managed {} {}. [R]estore, [L]eave management, [M]igrate vendor, [S]kip (default)",
        k.vendor, k.major
    ))?;
    match choice.as_str() {
        "r" => Ok(Some(direct(cli, c, &d.target, None, Some(&view)))),
        "l" => Ok(Some(direct(cli, c, &d.target, Some(&d), Some(&view)))),
        "m" => {
            let to = if k.vendor == "oracle" {
                "temurin"
            } else {
                "oracle"
            };
            Err(blocked(format!(
                "Replacement requires a verified source. Review restore {} --vendor {} first, then replace {} --from {} --to {to}. Alternatively release the absent product and review a new install. No changes made.",
                k.major, k.vendor, k.major, k.vendor
            )))
        }
        _ => Err(blocked("Left pending. No maintenance applied.".into())),
    }
}

fn direct(
    cli: &Cli,
    c: &Config,
    t: &Target,
    release: Option<&Decision>,
    prior: Option<&View>,
) -> ResultCode {
    if cli.config.is_some() {
        return Err(invalid(
            "Reconciliation uses only the machine profile.".into(),
        ));
    }
    if release.is_none() && cli.offline {
        return Err(invalid(
            "Restoration requires online installer and vendor evidence.".into(),
        ));
    }
    if prior.is_none() && release.is_some() && (cli.proxy.is_some() || cli.no_proxy) {
        return Err(invalid(
            "Release is local and accepts no network overrides.".into(),
        ));
    }
    let op = if release.is_some() {
        "release"
    } else {
        "restore"
    };
    let ctx = Context {
        cli,
        profile: c.clone(),
        store: ownership::live_store().map_err(blocked)?,
        operation: op,
    };
    let before = crate::profile_bytes().map_err(blocked)?;
    let view = ctx.store.read().map_err(blocked)?;
    if prior.is_some_and(|v| *v != view) {
        return Err(blocked("Ownership changed during reconciliation".into()));
    }
    let records = Records::decode(&view).map_err(blocked)?;
    let k = t.resolve(&records)?;
    let req = release
        .map(|d| d.requirement(cli, c, &records, &k))
        .transpose()?;
    let lock = if cli.apply {
        Some(ctx.lock(&host::capture().map_err(blocked)?)?)
    } else {
        None
    };
    if ctx.store.read().map_err(blocked)? != view
        || crate::profile_bytes().map_err(blocked)? != before
    {
        return Err(blocked("State changed. Review the operation again.".into()));
    }
    let mut effective = records.effective(c);
    effective.network = c
        .network
        .route(cli.proxy.as_deref(), cli.no_proxy)
        .map_err(invalid)?;
    let outcome = if let Some(d) = release {
        release::release(
            &ctx.store,
            lock.as_ref(),
            c,
            &k,
            req.unwrap(),
            d.stop_track,
            d.clear_default,
            &before,
        )
    } else {
        packages::restore(
            &ctx.store,
            lock.as_ref(),
            &effective,
            &k,
            &Authority {
                check: &|| {
                    if crate::profile_bytes()? != before {
                        return Err("Profile changed before restore".into());
                    }
                    Ok(())
                },
                retirement: Retirement::Disabled,
            },
        )
    };
    let outcome=outcome.map(|mut run|{
        if prior.is_some() {
            run.plan.warnings.push(Diagnostic::warning("reconciliation.review","Reconciliation takes its own run. Preview maintenance again after resolving the missing product."));
        }
        run
    });
    let report = ctx.finish(
        lock.as_ref(),
        op,
        if release.is_some() {
            "offline"
        } else {
            &effective.network.mode
        },
        None,
        outcome,
    )?;
    write_report(cli, report)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn auto_restore_needs_an_explicit_policy_and_single_matching_requirement() {
        let k = Key::new(21, "oracle");
        let mut c = Config::default();
        let one = std::slice::from_ref(&k);
        c.policy.ensure_lts.push(21);
        assert_eq!(choose_missing(&c, None, one), None);
        c.reconciliation.missing = "restore".into();
        assert_eq!(choose_missing(&c, None, one), Some(k.clone()));
        assert_eq!(choose_missing(&c, None, &[k.clone(), k.clone()]), None);
        c.distribution
            .overrides
            .insert("21".into(), "temurin".into());
        assert_eq!(choose_missing(&c, None, one), None);
        c.policy.ensure_lts.clear();
        assert_eq!(choose_missing(&c, None, one), None);
        assert!(Config::parse("reconciliation.missing='release'").is_err());
    }
}
