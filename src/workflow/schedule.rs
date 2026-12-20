//! Scheduled runs use the enrolled account's normal planner and executor.
//! Nothing here starts setup, prompts for input or accepts agreements.
use super::{
    Cli, Context, Failure, ResultCode, blocked, failed, initialization_required, invalid,
    write_report,
};
use crate::{header, profile_bytes};
use serde_json::{Value, json};
use zhdpt_jdkm::{
    Diagnostic,
    catalog::Catalog,
    config::Config,
    history, host,
    ownership::{self, Records},
    packages::{self, Authority, Checked, Report, Retirement},
    plan::{Intent, Plan, Planner},
    store::Writer,
    tasks::{self, Enrollment},
};

#[derive(clap::Subcommand)]
pub enum Schedule {
    /// Register a task under this account. Every enable defaults to patch.
    Enable {
        #[arg(long, default_value="patch", value_parser=["check","patch","maintain","full"])]
        mode: String,
    },
    /// Revoke the grant before removing the registered task.
    Disable,
    /// Preview or execute the existing schedule. Never starts setup.
    Run {
        #[arg(long, hide = true)]
        enrollment: Option<String>,
    },
    /// Verify the current account, executable, profile and Windows task.
    Status,
}

impl Schedule {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Enable { .. } => "schedule enable",
            Self::Disable => "schedule disable",
            Self::Run { .. } => "schedule run",
            Self::Status => "schedule status",
        }
    }
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum Scope {
    Check,
    Patch,
    Maintain,
    Full,
}

impl Scope {
    fn parse(mode: &str) -> Checked<Self> {
        match mode {
            "check" => Ok(Self::Check),
            "patch" => Ok(Self::Patch),
            "maintain" => Ok(Self::Maintain),
            "full" => Ok(Self::Full),
            _ => Err("Unknown schedule mode".into()),
        }
    }

    fn intent(self) -> Intent {
        if self == Self::Patch {
            Intent::Update
        } else {
            Intent::Maintain
        }
    }

    fn retirement(self, profile: &Config) -> Retirement<'static> {
        if self == Self::Full && profile.policy.retirement == "explicit" {
            Retirement::Full
        } else {
            Retirement::Disabled
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::Check => "Report available work only",
            Self::Patch => "Apply same-major updates only",
            Self::Maintain => {
                "Patch, install configured majors and advance the enrolled feature track"
            }
            Self::Full => {
                "Maintain and retire eligible non-LTS predecessors with their owned aliases and generated or adopted Maven entries, including custom fields. Removal requires prior vendor qualification and policy approval"
            }
        }
    }
}

fn initialized(ctx: &Context<'_>) -> Result<Records, Failure> {
    let view = ctx.store.read().map_err(blocked)?;
    if view.machine.is_none() || view.user.is_none() {
        return Err(initialization_required());
    }
    Records::decode(&view).map_err(blocked)
}

fn unchanged(ctx: &Context<'_>, expected: Option<&Enrollment>) -> Checked<()> {
    if ctx.store.enrollment()?.as_ref() != expected {
        return Err("This schedule was replaced or revoked. Review schedule status.".into());
    }
    Ok(())
}

fn verify(ctx: &Context<'_>, e: &Enrollment, nonce: &str) -> Checked<()> {
    let raw = profile_bytes()?;
    let exe = std::env::current_exe().map_err(|_| "Cannot locate jdkm.exe")?;
    tasks::authorize(e, &ctx.store.sid, &ctx.profile, &exe, &raw, nonce)?;
    if tasks::effective_mode(e, &ctx.profile, &raw)? != e.mode {
        return Err("The authorized mode changed. Review and re-enable scheduling.".into());
    }
    Ok(())
}

fn describe(e: &Enrollment, enabled: bool, preview: bool) -> Checked<Value> {
    let scope = if enabled || preview {
        Scope::parse(&e.mode)?.description()
    } else {
        "No work authorized"
    };
    let cadence = if e.frequency == "daily" {
        format!("daily at {}", e.time)
    } else {
        format!("{} {} at {}", e.frequency, e.day, e.time)
    };
    let next = if enabled || preview {
        Some(tasks::next_run(e)?)
    } else {
        None
    };
    let state = if preview {
        "Proposed"
    } else if enabled {
        "Enabled"
    } else {
        "Inactive"
    };
    let summary = format!(
        "{state} for {}. Mode {}. {cadence}. Next local run {}. {scope}.",
        e.sid,
        e.mode,
        next.as_deref().unwrap_or("none")
    );
    Ok(json!({
        "enabled":enabled, "account":e.sid, "mode":e.mode, "cadence":cadence,
        "run_if_missed":e.run_if_missed, "next_run_local":next, "authorized":scope, "summary":summary
    }))
}

fn disabled() -> Value {
    json!({"enabled":false,"summary":"Scheduling is disabled."})
}

fn revoke(writer: &Writer<'_>, prior: &Enrollment) -> Result<(), Failure> {
    writer.set_enrollment(None).map_err(failed)?;
    tasks::unregister(prior).map_err(|reason| {
        failed(format!(
            "Grant revoked. Review the remaining Windows task {}. {reason}",
            prior.name
        ))
    })
}

fn enable(ctx: &Context<'_>, prior: Option<&Enrollment>, mode: &str) -> Result<Value, Failure> {
    initialized(ctx)?;
    let exe = std::env::current_exe().map_err(|_| blocked("Cannot locate jdkm.exe".into()))?;
    let raw = profile_bytes().map_err(blocked)?;
    let next = tasks::enroll(mode, &ctx.store.sid, &ctx.profile, &exe, &raw).map_err(blocked)?;
    let description = describe(&next, ctx.cli.apply, !ctx.cli.apply).map_err(blocked)?;
    if !ctx.cli.apply {
        return Ok(description);
    }
    let writer = ctx.lock(&host::capture().map_err(blocked)?)?;
    initialized(ctx)?;
    unchanged(ctx, prior).map_err(blocked)?;
    if raw != profile_bytes().map_err(blocked)? {
        return Err(blocked("Profile changed during enrollment".into()));
    }
    if let Some(old) = prior {
        revoke(&writer, old)?;
    }
    tasks::register(&next).map_err(failed)?;
    // No task has authority until its actual definition has been validated
    // and the independent protected grant has been durably published.
    if let Err(reason) =
        verify(ctx, &next, &next.nonce).and_then(|()| writer.set_enrollment(Some(&next)))
    {
        let cleanup = tasks::unregister(&next);
        return Err(failed(if cleanup.is_ok() {
            reason
        } else {
            format!(
                "Enrollment incomplete. Review Windows task {}. {reason}",
                next.name
            )
        }));
    }
    Ok(description)
}

pub fn run(cli: &Cli, profile: Config, request: Schedule) -> ResultCode {
    if cli.config.is_some() || cli.proxy.is_some() || cli.no_proxy || cli.offline {
        return Err(invalid(
            "Schedules use only the default machine profile and its network policy".into(),
        ));
    }
    if matches!(request, Schedule::Status) && cli.apply {
        return Err(invalid("Schedule status is read-only".into()));
    }
    let name = request.name();
    let ctx = Context {
        cli,
        profile,
        operation: name,
        store: ownership::live_store().map_err(blocked)?,
    };
    let prior = ctx.store.enrollment().map_err(blocked)?;
    if !matches!(request, Schedule::Status)
        && prior.as_ref().is_some_and(|e| e.sid != ctx.store.sid)
    {
        return Err(blocked(
            "Only the enrolled Windows account may manage this schedule".into(),
        ));
    }
    let mut report = header(name, 0);
    report["mode"] = if cli.apply { "apply" } else { "preview" }.into();
    report["schedule"] = match request {
        Schedule::Status => {
            report["mode"] = "offline".into();
            if let Some(e) = prior {
                let active =
                    initialized(&ctx).and_then(|_| verify(&ctx, &e, &e.nonce).map_err(blocked));
                if let Err((_, reason)) = &active {
                    report["warnings"] = json!([Diagnostic::warning("schedule.inactive", reason)]);
                }
                describe(&e, active.is_ok(), false).map_err(blocked)?
            } else {
                disabled()
            }
        }
        Schedule::Enable { mode } => enable(&ctx, prior.as_ref(), &mode)?,
        Schedule::Disable => {
            if let Some(e) = prior {
                if cli.apply {
                    // No installer, Maven, alias or profile preflight here.
                    zhdpt_jdkm::platform::check_operator().map_err(blocked)?;
                    let writer = ctx.store.lock().map_err(blocked)?;
                    unchanged(&ctx, Some(&e)).map_err(blocked)?;
                    revoke(&writer, &e)?;
                } else {
                    report["schedule"] = json!({"summary":format!("Would revoke {} scheduling for {}", e.mode, e.sid)});
                    return write_report(cli, report);
                }
            }
            disabled()
        }
        Schedule::Run { enrollment } => {
            initialized(&ctx)?;
            let e = prior.ok_or_else(|| blocked("Scheduling is disabled".into()))?;
            return execute(&ctx, &e, enrollment.as_deref().unwrap_or(&e.nonce));
        }
    };
    write_report(cli, report)
}

fn preview(ctx: &Context<'_>, intent: &Intent) -> Checked<Plan> {
    let records = Records::decode(&ctx.store.read()?)?;
    let c = records.effective(&ctx.profile);
    let track = records.machine.track.as_ref();
    let snapshot = records.observe(&c, &host::capture()?);
    let (keys, discover) = intent.queries(&c, &snapshot, track);
    let catalog = Catalog::query(&c, &snapshot.jdks, keys, &discover, packages::now());
    let mut plan = Planner {
        config: &c,
        snapshot: &snapshot,
        catalog: &catalog,
        now: packages::now(),
        enrolled: track,
    }
    .preview(intent);
    plan.warnings
        .extend(records.machine.transitions.iter().map(|t| t.notice(&c)));
    Ok(plan)
}

/// An optional maintenance lookup cannot turn successful patches into a
/// partial failure. Only informational additions escape this secondary plan.
fn opportunities(patches: &mut Plan, lookup: Checked<Plan>) {
    let unavailable = || {
        Diagnostic::warning(
            "feature.unavailable",
            "Feature information is incomplete. Preview maintain to check new majors.",
        )
    };
    let Ok(plan) = lookup else {
        patches.warnings.push(unavailable());
        return;
    };
    if !plan.blockers.is_empty() || plan.warnings.iter().any(|w| w.code == "feature.held") {
        patches.warnings.push(unavailable());
    }
    for mut action in plan.actions.into_iter().filter(|a| a.kind == "install") {
        action.outcome = "deferred";
        patches.warnings.push(Diagnostic::warning(
            "feature.pending",
            format!(
                "{} {} is available outside patch scope.",
                action.target.vendor, action.target.major
            ),
        ));
        patches.actions.push(action);
    }
}

fn execute(ctx: &Context<'_>, e: &Enrollment, nonce: &str) -> ResultCode {
    let check = || {
        unchanged(ctx, Some(e))?;
        verify(ctx, e, nonce)
    };
    check().map_err(blocked)?;
    let scope = Scope::parse(&e.mode).map_err(blocked)?;
    let intent = scope.intent();
    let writer = if ctx.cli.apply {
        let lock = ctx.lock(&host::capture().map_err(blocked)?)?;
        check().map_err(blocked)?;
        Some(lock)
    } else {
        None
    };
    let records = initialized(ctx)?;
    let outcome = match &writer {
        Some(_)
            if zhdpt_jdkm::repair::pending(&ctx.store).map_err(blocked)?
                || packages::pending(&ctx.store).map_err(blocked)? =>
        {
            Err("Recovery required. Review repair before scheduling further work.".into())
        }
        Some(lock) if scope != Scope::Check => packages::apply(
            &ctx.store,
            lock,
            &ctx.profile,
            &intent,
            records.machine.track.as_ref(),
            &Authority {
                check: &check,
                retirement: scope.retirement(&ctx.profile),
            },
        ),
        _ => preview(ctx, &intent).map(|plan| Report {
            exit_code: if plan.blockers.is_empty() { 0 } else { 3 },
            plan,
            ..Report::default()
        }),
    };
    let mut result = outcome.unwrap_or_else(|reason| {
        let mut blocked = Report {
            exit_code: 3,
            ..Report::default()
        };
        blocked.plan.blockers.push(reason);
        blocked
    });
    if scope == Scope::Patch && result.exit_code == 0 {
        let policy = &ctx.profile.policy;
        if writer.is_some() {
            result.plan.warnings.extend(
                records
                    .machine
                    .transitions
                    .iter()
                    .map(|t| t.notice(&ctx.profile)),
            );
        }
        if policy.feature_major.is_some() || !policy.ensure_lts.is_empty() {
            opportunities(
                &mut result.plan,
                check().and_then(|()| preview(ctx, &Intent::Maintain)),
            );
        }
    }
    if let Some(lock) = writer.as_ref()
        && let Err(reason) = history::append(&ctx.store, lock, &ctx.profile, &e.mode, true, &result)
    {
        result
            .plan
            .warnings
            .push(Diagnostic::warning("history.unavailable", reason));
    }
    let mut report = header(ctx.operation, result.exit_code);
    report["mode"] = if ctx.cli.apply { "apply" } else { "preview" }.into();
    report["network"] = json!(ctx.profile.network.mode);
    report["schedule"] = describe(e, true, false).map_err(blocked)?;
    if let (Some(fields), Value::Object(data)) = (report.as_object_mut(), json!(result)) {
        fields.extend(data);
    }
    write_report(ctx.cli, report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use zhdpt_jdkm::{catalog::Key, plan::Action};

    #[derive(Parser)]
    struct Args {
        #[command(subcommand)]
        request: Schedule,
    }

    #[test]
    fn all_network_and_profile_overrides_are_rejected_before_accessing_the_host() {
        for switches in [
            &["--offline"][..],
            &["--no-proxy"],
            &["--proxy", "https://proxy.invalid:8080"],
            &["--config", "test.toml"],
        ] {
            let cli = Cli::try_parse_from(std::iter::once("jdkm").chain(switches.iter().copied()))
                .unwrap();
            let request = Schedule::Run { enrollment: None };
            assert!(matches!(run(&cli, Config::default(), request), Err((2, _))));
        }
    }

    #[test]
    fn a_queued_generation_loses_authority_as_soon_as_the_grant_is_revoked() {
        let root = tempfile::tempdir().unwrap();
        let cli = Cli::try_parse_from(["jdkm"]).unwrap();
        let ctx = Context {
            cli: &cli,
            operation: "schedule run",
            profile: Config::default(),
            store: zhdpt_jdkm::store::Store {
                machine: root.path().join("machine"),
                user: root.path().join("user"),
                sid: "fixture".into(),
            },
        };
        assert!(matches!(initialized(&ctx), Err((3, _))));
        assert!(!ctx.store.machine.exists());
        let lock = ctx.store.lock().unwrap();
        let e: Enrollment = serde_json::from_value(json!({
            "name":"simulated","nonce":"first","sid":"fixture","mode":"full",
            "exe":root.path().join("jdkm.exe"),"frequency":"daily","day":"sunday",
            "time":"03:00","run_if_missed":false,"start":"2026-12-21T03:00:00",
            "exe_hash":"fixture","profile_hash":"fixture"
        }))
        .unwrap();
        lock.set_enrollment(Some(&e)).unwrap();
        assert!(unchanged(&ctx, Some(&e)).is_ok());
        assert!(matches!(initialized(&ctx), Err((3, _))));
        lock.set_enrollment(None).unwrap();
        assert!(unchanged(&ctx, Some(&e)).is_err());
        let mut replacement = e.clone();
        replacement.nonce = "second".into();
        replacement.mode = "patch".into();
        lock.set_enrollment(Some(&replacement)).unwrap();
        assert!(unchanged(&ctx, Some(&e)).is_err());
        assert!(unchanged(&ctx, Some(&replacement)).is_ok());
    }

    #[test]
    fn enabling_defaults_to_patch_and_a_queued_run_cannot_supply_a_mode() {
        let args = |v: &[&str]| Args::try_parse_from(v).map(|args| args.request);
        assert!(
            matches!(args(&["schedule", "enable"]), Ok(Schedule::Enable{mode}) if mode=="patch")
        );
        assert!(
            matches!(args(&["schedule", "enable", "--mode", "full"]), Ok(Schedule::Enable{mode}) if mode=="full")
        );
        assert!(args(&["schedule", "enable", "--mode", "unknown"]).is_err());
        assert!(args(&["schedule", "run", "--mode", "full"]).is_err());
        assert!(
            matches!(args(&["schedule","run","--enrollment","previous"]),
            Ok(Schedule::Run{enrollment: Some(id)}) if id=="previous")
        );
        assert!(args(&["schedule", "disable", "--enrollment", "previous"]).is_err());
    }

    #[test]
    fn retirement_requires_full_mode_and_profile_permission() {
        let mut c = Config::default();
        for m in ["check", "patch", "maintain", "full"] {
            let scope = Scope::parse(m).unwrap();
            assert_eq!(matches!(scope.intent(), Intent::Update), m == "patch");
            assert_eq!(
                matches!(scope.retirement(&c), Retirement::Full),
                m == "full"
            );
        }
        c.policy.retirement = "never".into();
        assert!(matches!(Scope::Full.retirement(&c), Retirement::Disabled));
        assert!(Scope::parse("invalid").is_err());
    }

    #[test]
    fn a_new_major_is_only_reported_and_feature_failures_do_not_block_patches() {
        let update = Action {
            kind: "update",
            target: Key::new(21, "oracle"),
            reason: String::new(),
            policy: "policy.patch",
            from: Some("21.0.2.1".into()),
            to: Some("21.0.3.1".into()),
            outcome: "verified",
            path: None,
            depends_on: vec![],
        };
        let mut patches = Plan {
            actions: vec![update.clone()],
            ..Plan::default()
        };
        let available = Action {
            kind: "install",
            target: Key::new(27, "oracle"),
            policy: "policy.feature_major",
            from: None,
            to: Some("27.0.1.1".into()),
            outcome: "preview",
            ..update.clone()
        };
        let maintenance = Plan {
            actions: vec![update.clone(), available],
            blockers: vec!["unavailable".into()],
            ..Plan::default()
        };
        opportunities(&mut patches, Ok(maintenance));
        assert!(patches.blockers.is_empty());
        assert_eq!(patches.actions.len(), 2);
        assert_eq!(patches.actions[0], update);
        assert_eq!(patches.actions[1].outcome, "deferred");
        assert_eq!(patches.actions[1].target.major, 27);
        assert!(patches.warnings.iter().any(|d| d.code == "feature.pending"));
        assert!(
            patches
                .warnings
                .iter()
                .any(|d| d.code == "feature.unavailable")
        );
        opportunities(&mut patches, Err("provider error".into()));
        assert_eq!(patches.actions.len(), 2);
        assert!(patches.blockers.is_empty());
    }
}
