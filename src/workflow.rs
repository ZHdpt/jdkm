//! CLI orchestration for approval, setup and local maintenance.
use super::Cli;
pub mod reconcile;
pub mod schedule;
use clap::Args;
use serde_json::{Value, json};
use std::io::{self, IsTerminal, Write};
use zhdpt_jdkm::{
    Diagnostic, Snapshot,
    config::{Config, DefaultStrategy},
    host::{self, Host},
    ownership::{self, Records},
    plan::{Action, Intent, Plan},
    platform,
    repair::{self, Job, Support},
    store::{Store, View},
};

#[derive(Args)]
#[command(group(clap::ArgGroup::new("strategy").required(true).args(["major","highest","highest_lts","manual","reset"])))]
pub struct Selection {
    major: Option<u32>,
    #[arg(long, requires = "major")]
    vendor: Option<String>,
    #[arg(long)]
    highest: bool,
    #[arg(long)]
    highest_lts: bool,
    #[arg(long)]
    manual: bool,
    #[arg(long)]
    reset: bool,
}

impl Selection {
    pub fn resolve(self, c: &Config) -> Result<Job, String> {
        if self.reset {
            return Ok(Job::Default(None));
        }
        let strategy = if self.major.is_some() {
            DefaultStrategy::Fixed
        } else if self.manual {
            DefaultStrategy::Manual
        } else if self.highest_lts {
            DefaultStrategy::HighestLts
        } else {
            DefaultStrategy::Highest
        };
        ownership::default_rule(self.major, self.vendor, strategy, c)
            .map(|rule| Job::Default(Some(rule)))
    }
}

pub enum Local {
    Setup,
    Adopt(bool, Intent),
    Manage(Job),
}
impl Local {
    fn name(&self) -> &'static str {
        match self {
            Self::Setup => "setup",
            Self::Adopt(..) => "adopt",
            Self::Manage(Job::Repair) => "repair",
            Self::Manage(Job::Default(_)) => "default",
            Self::Manage(Job::Sync) => "maven sync",
        }
    }
}

pub fn interactive(cli: &Cli) -> bool {
    !cli.json && io::stdin().is_terminal() && io::stdout().is_terminal()
}

pub fn needs_setup() -> Result<bool, String> {
    let view = ownership::live_store()?.read()?;
    Ok(view.machine.is_none() || view.user.is_none())
}

fn all() -> Intent {
    Intent::Adopt {
        major: None,
        vendor: None,
        links: true,
        maven: true,
    }
}

fn read_choice(
    input: &mut dyn io::BufRead,
    out: &mut dyn Write,
    p: &Plan,
) -> Result<Vec<Action>, String> {
    let mut chosen = vec![true; p.actions.len()];
    let mut line = String::new();
    let mut review = || -> io::Result<Option<Vec<Action>>> {
        writeln!(
            out,
            "First setup. Approve ownership only. No packages, links, environment or XML will change during setup."
        )?;
        for w in &p.warnings {
            writeln!(out, "  [{}] {}", w.code, w.message)?;
        }
        loop {
            for (i, a) in p.actions.iter().enumerate() {
                writeln!(
                    out,
                    "[{}] {:>2} {:<12} {} {}  {}",
                    if chosen[i] { "x" } else { " " },
                    i + 1,
                    a.kind,
                    a.target.vendor,
                    a.target.major,
                    a.path.as_deref().unwrap_or("-")
                )?;
            }
            write!(
                out,
                "A adopt selected, E edit, S start empty, C cancel [C] > "
            )?;
            out.flush()?;
            line.clear();
            if input.read_line(&mut line)? == 0 {
                return Ok(None);
            }
            match line.trim().to_ascii_lowercase().as_str() {
                "a" => {
                    return Ok(Some(
                        p.actions
                            .iter()
                            .zip(&chosen)
                            .filter(|(_, yes)| **yes)
                            .map(|(a, _)| a.clone())
                            .collect(),
                    ));
                }
                "e" => {
                    write!(
                        out,
                        "Enter all row numbers to keep, separated by spaces. Include each required package > "
                    )?;
                    out.flush()?;
                    line.clear();
                    if input.read_line(&mut line)? == 0 {
                        return Ok(None);
                    }
                    let mut selection = vec![false; chosen.len()];
                    let valid = line.split_whitespace().all(|v| {
                        if let Some(i) = v
                            .parse::<usize>()
                            .ok()
                            .and_then(|x| x.checked_sub(1))
                            .filter(|i| *i < selection.len())
                        {
                            selection[i] = true;
                            true
                        } else {
                            false
                        }
                    });
                    if valid
                        && p.actions
                            .iter()
                            .enumerate()
                            .filter(|(i, a)| selection[*i] && a.kind != "adopt")
                            .all(|(_, a)| {
                                p.actions.iter().enumerate().all(|(i, b)| {
                                    b.target != a.target || b.kind != "adopt" || selection[i]
                                })
                            })
                    {
                        chosen = selection;
                    } else {
                        writeln!(
                            out,
                            "Invalid selection or missing package. Prior selection retained."
                        )?;
                    }
                }
                "s" => return Ok(Some(vec![])),
                "c" | "" => return Ok(None),
                _ => writeln!(out, "Choose A, E, S or C.")?,
            }
        }
    };
    review()
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "Initialization cancelled. No ownership changes.".into())
}

type Failure = (u8, String);
pub(crate) type ResultCode = Result<u8, Failure>;
fn blocked(e: String) -> Failure {
    (3, e)
}
fn failed(e: String) -> Failure {
    (4, e)
}
fn invalid(e: String) -> Failure {
    (2, e)
}

struct Context<'a> {
    cli: &'a Cli,
    profile: Config,
    store: Store,
    operation: &'static str,
}

impl Context<'_> {
    /// Record only applied work. A reporting error must not replace a
    /// partial result, hide a pending restart or cause an installer retry.
    fn finish(
        &self,
        writer: Option<&zhdpt_jdkm::store::Writer<'_>>,
        mode: &str,
        network: &str,
        schedule: Option<Value>,
        outcome: Result<zhdpt_jdkm::packages::Report, String>,
    ) -> Result<Value, Failure> {
        let mut run = outcome.unwrap_or_else(|reason| {
            let mut r = zhdpt_jdkm::packages::Report {
                exit_code: 3,
                ..Default::default()
            };
            r.plan.blockers.push(reason);
            r
        });
        if let Some(lock) = writer
            && let Err(reason) = zhdpt_jdkm::history::append(
                &self.store,
                lock,
                &self.profile,
                mode,
                schedule.is_some(),
                &run,
            )
        {
            run.plan
                .warnings
                .push(Diagnostic::warning("history.unavailable", reason));
        }
        let mut report = super::header(self.operation, run.exit_code);
        report["mode"] = if writer.is_some() { "apply" } else { "preview" }.into();
        report["network"] = network.into();
        if let Some(t) = schedule {
            report["schedule"] = t;
        }
        let fields = serde_json::to_value(run)
            .map_err(|_| failed("Cannot encode maintenance report".into()))?;
        if let (Some(header), Value::Object(fields)) = (report.as_object_mut(), fields) {
            header.extend(fields)
        }
        Ok(report)
    }

    fn lock(&self, h: &Host) -> Result<zhdpt_jdkm::store::Writer<'_>, Failure> {
        platform::preflight(&self.profile, h, self.cli.config.as_deref()).map_err(blocked)?;
        let lock = self.store.lock().map_err(blocked)?;
        if super::load_config(self.cli.config.as_deref()).map_err(blocked)? != self.profile {
            return Err(blocked("Configuration changed during review".into()));
        }
        if self.operation.starts_with("schedule ") {
            if self.operation == "schedule enable"
                && (repair::pending(&self.store).map_err(blocked)?
                    || zhdpt_jdkm::packages::pending(&self.store).map_err(blocked)?)
            {
                return Err(blocked(
                    "Recovery required. Review repair before starting new work.".into(),
                ));
            }
            return Ok(lock);
        }
        repair::recover(&self.store, &lock).map_err(failed)?;
        if zhdpt_jdkm::release::pending(&self.store).map_err(blocked)? {
            if self.operation != "repair" || self.cli.config.is_some() {
                return Err(blocked(
                    "Resume the interrupted release with repair --apply using the machine profile."
                        .into(),
                ));
            }
            zhdpt_jdkm::release::recover(&self.store, &lock).map_err(failed)?;
            if super::load_config(None).map_err(blocked)? != self.profile {
                return Err(blocked(
                    "Recovered release and changed profile. Preview repair again.".into(),
                ));
            }
        }
        if zhdpt_jdkm::packages::pending(&self.store).map_err(blocked)? {
            if self.operation != "repair"
                || (self.cli.config.is_some()
                    && zhdpt_jdkm::packages::requires_machine_profile(&self.store)
                        .map_err(blocked)?)
            {
                return Err(blocked(
                    "An interrupted package change requires repair --apply with the machine profile".into(),
                ));
            }
            let active = Records::decode(&self.store.read().map_err(blocked)?).map_err(blocked)?;
            zhdpt_jdkm::packages::recover(&self.store, &lock, &active.effective(&self.profile))
                .map_err(failed)?;
            if super::load_config(self.cli.config.as_deref()).map_err(blocked)? != self.profile {
                return Err(blocked(
                    "Recovered package and changed profile. Preview repair again.".into(),
                ));
            }
        }
        Ok(lock)
    }

    fn commit_selection(
        &self,
        view: &View,
        old: &Records,
        intent: &Intent,
        initial: bool,
        save: bool,
    ) -> Result<Vec<Action>, Failure> {
        let c = old.effective(&self.profile);
        let h = host::capture().map_err(blocked)?;
        let s = old.observe(&c, &h);
        let mut p = old.adoption(&c, &s, intent);
        // Retain the exact link kind and raw target as they were displayed.
        // Rechecking only the resolved directory misses changes to relative links.
        let shown_links = p
            .actions
            .iter()
            .filter(|a| a.kind == "adopt-link")
            .map(|a| {
                let path = std::path::Path::new(a.path.as_deref().ok_or("Missing link path")?);
                let j = s
                    .jdks
                    .iter()
                    .find(|j| ownership::key(j) == a.target)
                    .ok_or("Missing alias target")?;
                zhdpt_jdkm::integrations::adopt(path, &j.home)
            })
            .collect::<Result<Vec<_>, String>>()
            .map_err(blocked)?;
        if initial && view.machine.is_some() && self.operation != "adopt" {
            // Another user initialized the machine. Only this user's XML is new.
            p.actions.retain(|a| {
                a.kind == "adopt-maven"
                    && s.jdks
                        .iter()
                        .any(|j| j.managed && ownership::key(j) == a.target)
            });
        }
        if !p.blockers.is_empty() {
            return Err(blocked(p.blockers.join(". ")));
        }
        let mut selected = if initial {
            platform::check_operator().map_err(blocked)?;
            read_choice(&mut io::stdin().lock(), &mut io::stdout().lock(), &p).map_err(blocked)?
        } else {
            p.actions
        };
        let approval = old.selection(&c, &s, &selected).map_err(blocked)?;
        let saved = if save {
            let adopted = approval.observe(&c, &h);
            let before = super::profile_bytes().map_err(blocked)?;
            if Config::parse(
                std::str::from_utf8(&before).map_err(|_| blocked("Invalid profile".into()))?,
            )
            .map_err(blocked)?
                != self.profile
            {
                return Err(blocked("Profile changed during approval".into()));
            }
            Some(
                zhdpt_jdkm::requirement::Change::prepare(intent, &adopted, &[], before)
                    .map_err(blocked)?,
            )
        } else {
            None
        };
        let lock = self.lock(&h)?;
        let fresh = old.observe(&c, &host::capture().map_err(blocked)?);
        let rechecked = old.adoption(&c, &fresh, intent);
        if !rechecked.blockers.is_empty()
            || selected.iter().any(|a| !rechecked.actions.contains(a))
            || approval
                .machine
                .links
                .iter()
                .any(|l| !old.machine.links.contains(l) && !shown_links.contains(l))
            || approval != old.selection(&c, &fresh, &selected).map_err(blocked)?
        {
            return Err(blocked(
                "Selection changed during review. Refresh the inventory.".into(),
            ));
        }
        for j in fresh
            .jdks
            .iter()
            .filter(|j| selected.iter().any(|a| a.target == ownership::key(j)))
        {
            platform::managed_home(&j.home).map_err(blocked)?;
        }
        publish_approval(|| approval.publish(&lock, view))?;
        if let Some(change) = saved {
            let action = change.commit(&self.store, &lock, &c).map_err(failed)?;
            selected.push(action);
        }
        Ok(selected)
    }

    fn manage(&self, job: &Job, mut report: Value) -> ResultCode {
        let h = host::capture().map_err(blocked)?;
        let lock = if self.cli.apply {
            Some(self.lock(&h)?)
        } else {
            None
        };
        let view = self.store.read().map_err(blocked)?;
        let records = Records::decode(&view).map_err(blocked)?;
        let mut c = records.effective(&self.profile);
        if let Job::Default(rule) = job {
            c.default = rule.clone().unwrap_or_else(|| self.profile.default.clone());
        }
        c.network = c
            .network
            .route(self.cli.proxy.as_deref(), self.cli.no_proxy)
            .map_err(invalid)?;
        let s = records.observe(&c, &h);
        let online = !self.cli.offline && *job != Job::Sync && s.jdks.iter().any(|j| j.managed);
        let support = if online {
            Support::fetch(&c, &s, super::now())
        } else {
            Support::default()
        };
        let (path, home) = if *job == Job::Sync || !s.jdks.iter().any(|j| j.managed) {
            (String::new(), None)
        } else {
            zhdpt_jdkm::integrations::environment().map_err(blocked)?
        };
        let proposal = repair::propose(&c, &s, &records, job, &support, (&path, home.as_deref()))
            .map_err(blocked)?;
        let network = if online {
            c.network.mode.as_str()
        } else {
            "offline"
        };
        let mut warnings: Vec<_> = proposal
            .warnings
            .iter()
            .map(|w| Diagnostic::warning("integration", w))
            .collect();
        if let Some(lock) = lock {
            let rescan =
                || -> Result<Snapshot, String> { Ok(records.observe(&c, &host::capture()?)) };
            let fresh = rescan().map_err(blocked)?;
            if fresh
                .diagnostics
                .iter()
                .any(|d| d.code == "ownership.package_conflict")
            {
                return Err(blocked("An owned product changed before repair".into()));
            }
            for j in fresh.jdks.iter().filter(|j| j.managed) {
                platform::managed_home(&j.home).map_err(blocked)?;
            }
            let outcome =
                repair::execute(&self.store, &lock, &view, &c, &proposal, &support, rescan);
            if *job == Job::Repair {
                // Keep the failed installer in history. A separate verified
                // repair closes the hold only once the journals are clear.
                let run = zhdpt_jdkm::packages::Report {
                    exit_code: if outcome.is_ok() { 0 } else { 4 },
                    ..Default::default()
                };
                if let Err(reason) =
                    zhdpt_jdkm::history::append(&self.store, &lock, &c, "repair", false, &run)
                {
                    warnings.push(Diagnostic::warning("history.unavailable", reason));
                }
            }
            outcome.map_err(failed)?;
        }
        report["network"] = network.into();
        report["projected_default"] = json!(proposal.selected);
        report["actions"] = json!(
            proposal
                .actions
                .iter()
                .map(|a| json!({"kind":self.operation,"reason":a,
            "outcome":if self.cli.apply{"verified"}else{"preview"}}))
                .collect::<Vec<_>>()
        );
        report["warnings"] = json!(warnings);
        write_report(self.cli, report)
    }
}

fn write_action(out: &mut impl Write, a: &Value) -> io::Result<()> {
    let kind = a["kind"].as_str().unwrap_or("-");
    let vendor = a["target"]["vendor"].as_str().unwrap_or("-");
    let major = &a["target"]["major"];
    let outcome = a["outcome"].as_str().unwrap_or("-");
    let reason = a["reason"].as_str().unwrap_or("-");
    if a["policy"] == "explicit" && matches!(kind, "install" | "replace" | "uninstall") {
        writeln!(out, "\n{kind} {vendor} {major}  [{outcome}]")?;
        for line in reason.lines() {
            if line.is_empty() {
                writeln!(out)?
            } else {
                writeln!(out, "  {line}")?
            }
        }
    } else if let Some(path) = a["path"].as_str() {
        writeln!(out, "{kind} {vendor} {major}  {path}")?;
        if a["reason"].is_string() {
            writeln!(out, "  {reason} ({outcome})")?;
        }
    } else if let Some(version) = a["to"].as_str() {
        writeln!(out, "{kind} {vendor} {major} -> {version}  ({outcome})")?;
    } else {
        writeln!(out, "{reason}")?;
    }
    Ok(())
}

fn write_report(cli: &Cli, r: Value) -> ResultCode {
    let mut out = io::stdout().lock();
    let code = r["exit_code"].as_u64().unwrap_or(4) as u8;
    let mut show = || -> io::Result<()> {
        if cli.json {
            return writeln!(out, "{r}");
        }
        writeln!(
            out,
            "{} ({})",
            r["operation"].as_str().unwrap_or("-"),
            r["mode"].as_str().unwrap_or("-")
        )?;
        if let Some(text) = r["schedule"]["summary"].as_str() {
            writeln!(out, "{text}")?
        }
        for a in r["actions"].as_array().into_iter().flatten() {
            write_action(&mut out, a)?;
        }
        let explicit = matches!(r["operation"].as_str(), Some("replace" | "uninstall"));
        if explicit {
            writeln!(out)?;
        }
        // The explicit review already includes the global default with the
        // vendor defaults. Avoid repeating it outside the action.
        if !explicit && !r["projected_default"].is_null() {
            writeln!(
                out,
                "Selected JDK  {} {}",
                r["projected_default"]["vendor"].as_str().unwrap_or("-"),
                r["projected_default"]["major"]
            )?;
        }
        for d in r["warnings"].as_array().into_iter().flatten() {
            writeln!(out, "WARN {}", d["message"].as_str().unwrap_or("-"))?;
        }
        for b in r["blockers"].as_array().into_iter().flatten() {
            writeln!(out, "BLOCK {}", b.as_str().unwrap_or("-"))?;
        }
        let count = r["actions"].as_array().map_or(0, Vec::len);
        writeln!(
            out,
            "{count} {}. {}",
            if count == 1 { "action" } else { "actions" },
            if r["mode"] == "preview" {
                "No changes made."
            } else {
                if code == 0 {
                    "Operation complete."
                } else {
                    "Review the blockers before retrying."
                }
            }
        )
    };
    super::output(show(), code)
}

/// Run first-use review before taking the package lock. The track captured
/// here predates any inline adoption, so a first request cannot jump majors.
pub fn packages(
    cli: &Cli,
    profile: Config,
    name: &'static str,
    save: bool,
    intent: Intent,
    retire: bool,
) -> ResultCode {
    use zhdpt_jdkm::packages::{Authority, Retirement};
    if retire && !interactive(cli) {
        return Err(invalid(
            "Retirement requires a separate review in an interactive console".into(),
        ));
    }
    if cli.offline {
        return Err(invalid(
            "Package changes require current vendor and WinGet evidence".into(),
        ));
    }
    intent.validate(&profile).map_err(invalid)?;
    let mut c = profile.clone();
    c.network = c
        .network
        .route(cli.proxy.as_deref(), cli.no_proxy)
        .map_err(invalid)?;
    let store = ownership::live_store().map_err(blocked)?;
    let view = store.read().map_err(blocked)?;
    let records = Records::decode(&view).map_err(blocked)?;
    let first = view.machine.is_none() || view.user.is_none();
    let ctx = Context {
        cli,
        profile,
        store,
        operation: name,
    };
    after_setup(
        first,
        interactive(cli),
        || {
            ctx.commit_selection(&view, &records, &all(), true, false)?;
            Ok(())
        },
        || {
            let lock = ctx.lock(&host::capture().map_err(blocked)?)?;
            let outcome = zhdpt_jdkm::packages::apply_with_save(
                &ctx.store,
                &lock,
                &c,
                &intent,
                records.machine.track.as_ref(),
                if save {
                    Some(super::profile_bytes().map_err(blocked)?)
                } else {
                    None
                },
                &Authority {
                    check: &|| {
                        if super::load_config(cli.config.as_deref())? != ctx.profile {
                            return Err("Profile changed after review".into());
                        }
                        Ok(())
                    },
                    retirement: if retire {
                        Retirement::Interactive(&confirm_removal)
                    } else {
                        Retirement::Disabled
                    },
                },
            );
            let result = ctx.finish(
                Some(&lock),
                if retire { "retire" } else { name },
                &c.network.mode,
                None,
                outcome,
            )?;
            write_report(cli, result)
        },
    )
}

fn summary(out: &mut dyn Write, row: &Value) -> io::Result<()> {
    writeln!(
        out,
        "{} UTC (Unix)  {}  {}  {} actions  {} blockers",
        row["observed_at"],
        row["mode"].as_str().unwrap_or("-"),
        row["result"].as_str().unwrap_or("-"),
        row["actions"].as_array().map_or(0, Vec::len),
        row["blockers"]
    )?;
    for a in row["actions"].as_array().into_iter().flatten() {
        writeln!(
            out,
            "  {} {} {}  {} -> {}  {}",
            a["kind"].as_str().unwrap_or("-"),
            a["target"]["vendor"].as_str().unwrap_or("-"),
            a["target"]["major"],
            a["from"].as_str().unwrap_or("-"),
            a["to"].as_str().unwrap_or("-"),
            a["outcome"].as_str().unwrap_or("-")
        )?;
    }
    if let Some(advice) = row["advice"].as_str() {
        writeln!(out, "  {advice}")?;
    }
    for w in row["warnings"].as_array().into_iter().flatten() {
        writeln!(out, "  {}", w.as_str().unwrap_or("-"))?;
    }
    Ok(())
}
pub fn latest(out: &mut dyn Write, c: &Config) -> io::Result<()> {
    if let Ok(Some(row)) = ownership::live_store().and_then(|s| zhdpt_jdkm::history::latest(&s, c))
    {
        write!(out, "Last maintenance  ")?;
        summary(out, &row)?;
    }
    Ok(())
}
pub fn history(cli: &Cli, c: &Config, last: Option<usize>, only_failed: bool) -> ResultCode {
    if cli.apply || cli.dry_run || cli.proxy.is_some() || cli.no_proxy || last == Some(0) {
        return Err(invalid(
            "History is local and read-only. Use a positive --last count.".into(),
        ));
    }
    let rows = zhdpt_jdkm::history::query(
        &ownership::live_store().map_err(blocked)?,
        c,
        last,
        only_failed,
    )
    .map_err(blocked)?;
    let mut out = io::stdout().lock();
    if cli.json {
        let mut r = super::header("history", 0);
        r["history"] = rows;
        return super::output(writeln!(out, "{r}"), 0);
    }
    let items = rows
        .as_array()
        .ok_or_else(|| failed("Unexpected history format".into()))?;
    if items.is_empty() {
        return super::output(writeln!(out, "No matching maintenance records."), 0);
    }
    super::output(items.iter().try_for_each(|v| summary(&mut out, v)), 0)
}

fn confirm_removal(description: &str) -> Result<bool, String> {
    let mut out = io::stdout().lock();
    writeln!(
        out,
        "{description}\nType RETIRE to confirm this product and its listed resources."
    )
    .map_err(|e| e.to_string())?;
    out.flush().map_err(|e| e.to_string())?;
    let mut answer = String::new();
    io::stdin()
        .read_line(&mut answer)
        .map_err(|e| e.to_string())?;
    Ok(answer.trim() == "RETIRE")
}

/// Explicit zero-ownership provisioning. This can never erase prior state.
pub fn empty(cli: &Cli, profile: Config) -> ResultCode {
    if cli.proxy.is_some() || cli.no_proxy {
        return Err(invalid("Empty setup uses no network".into()));
    }
    let store = ownership::live_store().map_err(blocked)?;
    let view = store.read().map_err(blocked)?;
    let existing = Records::decode(&view).map_err(blocked)?;
    let mut report = super::header("setup", 0);
    report["mode"] = if cli.apply { "apply" } else { "preview" }.into();
    if view.machine.is_some() && view.user.is_some() {
        report["warnings"] = json!([Diagnostic::warning(
            "setup.complete",
            "Already initialized. Existing ownership is unchanged."
        )]);
    } else {
        if cli.apply {
            let ctx = Context {
                cli,
                profile,
                store,
                operation: "setup",
            };
            let lock = ctx.lock(&host::capture().map_err(blocked)?)?;
            publish_approval(|| existing.publish(&lock, &view))?;
        }
        report["actions"] = json!([{"kind":"initialize","reason":"Complete setup with no new adoptions","outcome":if cli.apply{"verified"}else{"preview"}}]);
    }
    write_report(cli, report)
}

pub fn run(cli: &Cli, profile: Config, local: Local) -> ResultCode {
    let name = local.name();
    let local_only = matches!(
        local,
        Local::Adopt(..) | Local::Setup | Local::Manage(Job::Sync)
    );
    if (cli.offline || local_only) && (cli.proxy.is_some() || cli.no_proxy) {
        return Err(invalid("Proxy switches require an online operation".into()));
    }
    profile
        .network
        .route(cli.proxy.as_deref(), cli.no_proxy)
        .map_err(invalid)?;
    if let Local::Adopt(_, ref intent) = local {
        intent.validate(&profile).map_err(invalid)?;
    }
    let store = ownership::live_store().map_err(blocked)?;
    let view = store.read().map_err(blocked)?;
    let records = Records::decode(&view).map_err(blocked)?;
    let first = view.machine.is_none() || view.user.is_none();
    let ctx = Context {
        cli,
        profile,
        store,
        operation: name,
    };
    let apply = cli.apply || matches!(local, Local::Setup);
    let mut report = super::header(name, 0);
    report["mode"] = if apply { "apply" } else { "preview" }.into();
    report["network"] = "offline".into();
    report["offers"] = json!([]);
    if let Local::Manage(job) = &local {
        return after_setup(
            apply && first,
            interactive(cli),
            || {
                ctx.commit_selection(&view, &records, &all(), true, false)?;
                eprintln!("Setup committed. Continuing the requested local operation.");
                Ok(())
            },
            || ctx.manage(job, report),
        );
    }
    if apply {
        if first && !interactive(cli) {
            return Err(initialization_required());
        }
        let intent = match &local {
            Local::Adopt(_, a) => a,
            _ => &all(),
        };
        let selected = ctx.commit_selection(
            &view,
            &records,
            intent,
            first,
            matches!(local, Local::Adopt(true, _)),
        )?;
        report["actions"] = json!(
            selected
                .into_iter()
                .map(|mut a| {
                    a.outcome = "verified";
                    a
                })
                .collect::<Vec<_>>()
        );
        return write_report(cli, report);
    }
    match local {
        Local::Manage(_) => unreachable!(),
        Local::Adopt(save, intent) => {
            let c = records.effective(&ctx.profile);
            let s = records.observe(&c, &host::capture().map_err(blocked)?);
            let mut p = records.adoption(&c, &s, &intent);
            if save {
                zhdpt_jdkm::requirement::preview(
                    &mut p,
                    &intent,
                    &s,
                    &super::profile_bytes().map_err(blocked)?,
                );
            }
            p.warnings.extend(s.diagnostics.into_iter().filter(|d| {
                d.code.starts_with("maven.")
                    || d.code.starts_with("inventory.")
                    || d.code.starts_with("registry.")
            }));
            if !p.blockers.is_empty() {
                report["result"] = "blocked".into();
                report["exit_code"] = 3.into();
            }
            report["actions"] = json!(p.actions);
            report["warnings"] = json!(p.warnings);
            report["blockers"] = json!(p.blockers);
            write_report(cli, report)
        }
        Local::Setup => Err(blocked(
            "Setup already completed in a concurrent invocation".into(),
        )),
    }
}

fn initialization_required() -> Failure {
    blocked("initialization_required: launch jdkm interactively from an elevated terminal under the same account".into())
}

// The continuation is the caller's original operation and carries no extra
// permissions. Setup releases the writer lock before the continuation runs.
fn after_setup(
    first: bool,
    interactive: bool,
    commit: impl FnOnce() -> Result<(), Failure>,
    execute: impl FnOnce() -> ResultCode,
) -> ResultCode {
    if first {
        if !interactive {
            return Err(initialization_required());
        }
        commit()?;
    }
    execute()
}

/// Defer Ctrl+C only while publishing the approved transaction. Hard process
/// termination is covered by the same on-disk recovery protocol.
#[cfg(windows)]
fn publish_approval(f: impl FnOnce() -> Result<(), String>) -> Result<(), Failure> {
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows_sys::Win32::System::Console::{
        CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler,
    };
    static STOP: AtomicBool = AtomicBool::new(false);
    unsafe extern "system" fn handler(code: u32) -> i32 {
        if matches!(code, CTRL_C_EVENT | CTRL_BREAK_EVENT) {
            STOP.store(true, Ordering::SeqCst);
            1
        } else {
            0
        }
    }
    struct Registration;
    impl Drop for Registration {
        fn drop(&mut self) {
            unsafe {
                SetConsoleCtrlHandler(Some(handler), 0);
            }
        }
    }
    STOP.store(false, Ordering::SeqCst);
    // SAFETY: the handler has static lifetime and only writes an atomic flag.
    if unsafe { SetConsoleCtrlHandler(Some(handler), 1) } == 0 {
        return Err(blocked(
            "Cannot protect setup publication against cancellation".into(),
        ));
    }
    let guard = Registration;
    f().map_err(failed)?;
    drop(guard);
    if STOP.load(Ordering::SeqCst) {
        return Err(blocked(
            "Ownership committed. Further work cancelled.".into(),
        ));
    }
    Ok(())
}

#[cfg(not(windows))]
fn publish_approval(f: impl FnOnce() -> Result<(), String>) -> Result<(), Failure> {
    f().map_err(failed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::support::{StandIns, six_jdks};
    #[test]
    fn terminal_actions_keep_multiline_details_and_paths_together() {
        let row = json!({
            "policy":"explicit","kind":"replace","outcome":"verified",
            "target":{"vendor":"oracle","major":21},"path":"C:\\Program Files\\Java\\jdk-21.0.12",
            "reason":"Verified        Temurin 21\n\nOld home        C:\\Program Files\\Java\\jdk-21.0.12\nMSI version     21.0.12.0"
        });
        let mut output = Vec::new();
        write_action(&mut output, &row).unwrap();
        assert_eq!(
            String::from_utf8(output).unwrap(),
            "\nreplace oracle 21  [verified]\n  Verified        Temurin 21\n\n  Old home        C:\\Program Files\\Java\\jdk-21.0.12\n  MSI version     21.0.12.0\n"
        );
        let mut output = Vec::new();
        write_action(&mut output,&json!({"kind":"update","target":{"vendor":"oracle","major":27},"to":"27.0.1.1","outcome":"preview"})).unwrap();
        assert_eq!(
            String::from_utf8(output).unwrap(),
            "update oracle 27 -> 27.0.1.1  (preview)\n"
        );
    }

    #[test]
    fn preview_preserves_history_and_history_failure_cannot_hide_restart() {
        use clap::Parser;
        let root = tempfile::tempdir().unwrap();
        let cli = Cli::try_parse_from(["jdkm", "schedule", "run"]).unwrap();
        let context = Context {
            cli: &cli,
            profile: Config::default(),
            operation: "schedule run",
            store: Store {
                machine: root.path().join("machine"),
                user: root.path().join("user"),
                sid: "test".into(),
            },
        };
        let preview = context
            .finish(None, "patch", "system", Some(json!({})), Err("held".into()))
            .unwrap();
        assert_eq!(preview["exit_code"], 3);
        assert_eq!(preview["mode"], "preview");
        assert!(!context.store.machine.exists());
        let writer = context.store.lock().unwrap();
        let file = context.store.machine.join("history.json");
        std::fs::write(&file, b"malformed").unwrap();
        let run = zhdpt_jdkm::packages::Report {
            exit_code: 5,
            ..Default::default()
        };
        let result = context
            .finish(Some(&writer), "patch", "system", Some(json!({})), Ok(run))
            .unwrap();
        assert_eq!(result["exit_code"], 5);
        assert_eq!(result["warnings"][0]["code"], "history.unavailable");
        assert_eq!(std::fs::read(file).unwrap(), b"malformed");
    }

    #[test]
    fn setup_hands_off_once_after_publication_and_stops_on_cancel() {
        use std::cell::Cell;
        let initialized = Cell::new(false);
        let calls = Cell::new(0);
        let commit = || {
            assert!(!initialized.replace(true));
            Ok(())
        };
        // Test the future maintain handoff with no package adapter.
        let fake_maintain = || {
            assert!(initialized.get());
            calls.set(calls.get() + 1);
            Ok(0)
        };
        assert_eq!(
            after_setup(true, false, commit, fake_maintain),
            Err(initialization_required())
        );
        assert!(
            after_setup(
                true,
                true,
                || Err(blocked("Cancelled".into())),
                fake_maintain
            )
            .is_err()
        );
        assert_eq!(calls.get(), 0);
        assert_eq!(after_setup(true, true, commit, fake_maintain), Ok(0));
        assert_eq!(calls.get(), 1);
        assert_eq!(after_setup(false, false, commit, fake_maintain), Ok(0));
        assert_eq!(calls.get(), 2);
    }

    #[test]
    fn review_owns_exactly_the_rows_selected_and_never_prompts_again_on_empty_commit() {
        let root = tempfile::tempdir().unwrap();
        let mut tools = StandIns::default();
        let h = six_jdks(root.path(), &mut tools);
        let mut c = Config::default();
        c.links.root = root.path().join("current-root");
        let store = Store {
            machine: root.path().join("machine"),
            user: root.path().join("private"),
            sid: "test-id".into(),
        };
        let base = store.read().unwrap();
        let old = Records::decode(&base).unwrap();
        let s = old.observe(&c, &h);
        let p = old.adoption(&c, &s, &all());
        let review = |input: &str| read_choice(&mut input.as_bytes(), &mut vec![], &p);
        for cancel in ["", "c\n", "\n", "E\n1\nC\n"] {
            assert!(review(cancel).is_err());
        }
        assert_eq!(base, store.read().unwrap());
        assert!(!store.machine.exists());
        assert_eq!(review("A\n").unwrap().len(), 16);
        let selected = review("E\n1\nA\n").unwrap();
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].kind, "adopt");
        let empty = review("S\n").unwrap();
        assert!(empty.is_empty());
        let writer = store.lock().unwrap();
        old.selection(&c, &s, &empty)
            .unwrap()
            .publish(&writer, &base)
            .unwrap();
        let done = store.read().unwrap();
        assert!(done.machine.is_some() && done.user.is_some());
        assert!(
            Records::decode(&done)
                .unwrap()
                .observe(&c, &h)
                .jdks
                .iter()
                .all(|j| !j.managed)
        );
    }
}
