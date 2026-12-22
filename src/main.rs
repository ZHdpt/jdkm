use clap::{Parser, Subcommand};
use serde_json::{Value, json};
use std::env;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
#[cfg(test)]
use zhdpt_jdkm::inspect;
use zhdpt_jdkm::now;
use zhdpt_jdkm::{Snapshot, config::Config, host, ownership, paths, repair::Job};
mod preview;
mod settings;
mod workflow;

#[derive(Parser)]
#[command(
    name = "jdkm",
    version,
    about = "zhdpt jdkm — Windows JDK management. Previews are read-only."
)]
struct Cli {
    /// Emit a versioned JSON result.
    #[arg(long, global = true)]
    json: bool,
    /// Require local evidence only. Never call WinGet or vendor APIs.
    #[arg(long, global = true)]
    offline: bool,
    /// Use this HTTP proxy for both WinGet and vendor queries.
    #[arg(long, global = true, conflicts_with_all=["offline","no_proxy"], value_name="URL")]
    proxy: Option<String>,
    /// Require a direct connection on both query paths.
    #[arg(long, global = true, conflicts_with = "offline")]
    no_proxy: bool,
    /// Explicitly request a preview without setup or writes.
    #[arg(long, global = true)]
    dry_run: bool,
    /// Recheck and apply only the requested operation.
    #[arg(long, global = true, conflicts_with = "dry_run")]
    apply: bool,
    /// Read a local TOML profile instead of the machine configuration.
    #[arg(long, global = true, value_name = "FILE")]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Inspect or initialize the JDKM profile.
    Config {
        #[command(subcommand)]
        command: settings::Request,
    },
    /// Explain management, requirements and package options for a major.
    Explain { major: u32 },
    /// Relinquish management without uninstalling the product.
    Release(workflow::reconcile::Decision),
    /// Remove one verified managed JDK and reconcile its owned references.
    Uninstall(workflow::reconcile::Decision),
    /// Migrate a managed JDK to another vendor of the same major.
    Replace(workflow::reconcile::Replace),
    /// Restore a confirmed missing installation from the same vendor and major.
    Restore(workflow::reconcile::Target),
    /// Manage opt-in Windows Task Scheduler maintenance for this account.
    Schedule {
        #[command(subcommand)]
        command: workflow::schedule::Schedule,
    },
    /// Read local redacted maintenance results, newest first.
    History {
        #[arg(long)]
        last: Option<usize>,
        #[arg(long)]
        failed: bool,
    },
    /// Explicitly initialize empty ownership on a provisioned desktop.
    Setup {
        /// Do not adopt any existing installation, alias or Maven entry.
        #[arg(long, required = true)]
        empty: bool,
    },
    /// Select a managed default or reset the saved selection.
    Default(workflow::Selection),
    #[command(flatten)]
    Preview(preview::Request),
    /// Show installed Oracle and Temurin JDKs and local registration evidence.
    List,
    /// Show the configured selection, effective Java paths and stable aliases.
    Current,
    /// Inspect installations, environment, links and Maven toolchains.
    Doctor,
    /// Inspect Maven toolchains without running Maven.
    Maven {
        #[command(subcommand)]
        command: MavenCommand,
    },
}

#[derive(Subcommand)]
enum MavenCommand {
    /// Preview or synchronize owned toolchains and missing entries.
    Sync,
    /// List toolchains in local Maven configuration files.
    List,
    /// Explain conflicting or unverified toolchains.
    Doctor,
}

impl Command {
    fn name(&self) -> &'static str {
        match self {
            Self::Config { command } => command.name(),
            Self::Explain { .. } => "explain",
            Self::Release(_) => "release",
            Self::Uninstall(_) => "uninstall",
            Self::Replace(_) => "replace",
            Self::Restore(_) => "restore",
            Self::Schedule { command } => command.name(),
            Self::History { .. } => "history",
            Self::Setup { .. } => "setup",
            Self::Default(_) => "default",
            Self::Maven {
                command: MavenCommand::Sync,
            } => "maven sync",
            Self::Preview(req) => req.name(),
            Self::List => "list",
            Self::Current => "current",
            Self::Doctor => "doctor",
            Self::Maven {
                command: MavenCommand::List,
            } => "maven list",
            Self::Maven {
                command: MavenCommand::Doctor,
            } => "maven doctor",
        }
    }
}

fn load_config(requested: Option<&Path>) -> Result<Config, String> {
    Config::parse(&profile_text(requested)?)
}
fn profile_bytes() -> Result<Vec<u8>, String> {
    Ok(profile_text(None)?.into_bytes())
}
fn profile_text(requested: Option<&Path>) -> Result<String, String> {
    let path = match requested {
        Some(path) => {
            std::path::absolute(path).map_err(|e| format!("Invalid configuration path: {e}"))?
        }
        None => {
            let Some(program_data) = env::var_os("ProgramData") else {
                return Ok(String::new());
            };
            PathBuf::from(program_data)
                .join("zhdpt")
                .join("jdkm")
                .join("config.toml")
        }
    };
    if !paths::is_local(&path) {
        return Err("Configuration requires a local path".into());
    }
    let read = || -> io::Result<String> {
        let f = fs::File::open(&path)?;
        let mut text = String::new();
        if !f.metadata()?.is_file()
            || f.take(1024 * 1024 + 1).read_to_string(&mut text)? > 1024 * 1024
        {
            return Err(io::Error::other("expected a regular TOML file up to 1 MiB"));
        }
        Ok(text)
    };
    match read() {
        Ok(text) => Ok(text),
        Err(e) if requested.is_none() && e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(format!("Cannot read {}: {e}", path.display())),
    }
}

fn header(operation: &str, code: u8) -> Value {
    let timestamp = now();
    json!({
        "schema":1, "operation":operation,"mode":"offline","observed_at":timestamp,
        "actions":[],"warnings":[],"blockers":[],"result":if code==0 {"ok"} else {"blocked"},"exit_code":code
    })
}

fn report(command: &Command, s: &Snapshot) -> serde_json::Result<Value> {
    let mut result = header(command.name(), 0);
    let warnings: Vec<_> = s
        .diagnostics
        .iter()
        .filter(|d| match command {
            Command::Preview(_)
            | Command::Config { .. }
            | Command::Explain { .. }
            | Command::Release(_)
            | Command::Uninstall(_)
            | Command::Replace(_)
            | Command::Restore(_)
            | Command::Default(_)
            | Command::Setup { .. }
            | Command::History { .. }
            | Command::Schedule { .. } => false,
            Command::Doctor => true,
            Command::List | Command::Current => !d.code.starts_with("maven."),
            Command::Maven { .. } => {
                d.code.starts_with("maven.")
                    || d.code.starts_with("inventory.")
                    || d.code.starts_with("registry.")
                    || d.code.starts_with("ownership.")
            }
        })
        .collect();
    result["warnings"] = json!(warnings);
    if matches!(command, Command::List | Command::Doctor) {
        result["jdks"] = serde_json::to_value(&s.jdks)?;
        result["managed_count"] = json!(s.jdks.iter().filter(|j| j.managed).count());
    }
    if matches!(command, Command::List | Command::Current | Command::Doctor) {
        result["current"] = serde_json::to_value(&s.current)?;
    }
    if matches!(command, Command::Maven { .. } | Command::Doctor) {
        result["maven"] = json!({
            "target": serde_json::to_value(&s.maven.target)?,
            "entries": serde_json::to_value(&s.maven.entries)?,
            "managed_count": s.maven.managed_count
        });
    }
    Ok(result)
}

fn display_path(path: Option<&Path>) -> String {
    path.map_or_else(|| "-".to_owned(), |p| p.display().to_string())
}

fn render(out: &mut dyn Write, command: &Command, s: &Snapshot, report: &Value) -> io::Result<()> {
    if matches!(command, Command::List | Command::Doctor) {
        writeln!(
            out,
            "{:>5}  {:<8}  {:<16}  {:<13}  {:<8}  {:<7}  HOME",
            "MAJOR", "VENDOR", "JAVA VERSION", "STATUS", "REQUIRED", "ALIAS"
        )?;
        for (i, j) in s.jdks.iter().enumerate() {
            writeln!(
                out,
                "{:>5}  {:<8}  {:<16}  {:<13}  {:<8}  {:<7}  {}",
                j.major,
                j.vendor,
                j.version,
                if j.managed { "managed" } else { &j.status },
                report["jdks"][i]["requirement"].as_str().unwrap_or("-"),
                if j.alias_valid { "valid" } else { "invalid" },
                j.home.display()
            )?;
        }
        writeln!(
            out,
            "{} installations, {} managed (read-only inventory)",
            s.jdks.len(),
            report["managed_count"]
        )?;
        if matches!(command, Command::List) {
            writeln!(
                out,
                "Effective JDK on PATH  {}",
                display_path(s.current.effective_home.as_deref())
            )?;
        }
    }
    if matches!(command, Command::Current | Command::Doctor) {
        let current = &s.current;
        writeln!(
            out,
            "\nDefault strategy   {}",
            report["current"]["strategy"].as_str().unwrap_or("-")
        )?;
        if let Some(major) = current.fixed_major {
            writeln!(
                out,
                "Fixed target       {} {}",
                major,
                current.fixed_vendor.as_deref().unwrap_or("")
            )?;
        }
        writeln!(
            out,
            "Selection source   {}",
            report["current"]["policy_source"]
                .as_str()
                .unwrap_or("profile")
        )?;
        for (label, value) in [
            ("Machine JAVA_HOME", &current.machine_java_home),
            ("User JAVA_HOME", &current.user_java_home),
            ("Process JAVA_HOME", &current.process_java_home),
            ("Machine java", &current.machine_java),
            ("Process java", &current.java),
            ("Process javac", &current.javac),
            ("Effective JDK", &current.effective_home),
            ("Oracle registry", &current.oracle_registered_home),
            ("Local candidate", &current.local_candidate),
        ] {
            writeln!(out, "{label:<19}{}", display_path(value.as_deref()))?;
        }
        for a in &current.aliases {
            writeln!(
                out,
                "{:<19}{} -> {}",
                a.scope,
                a.path.display(),
                display_path(a.home.as_deref())
            )?;
        }
        if current.local_candidate.is_some() {
            writeln!(
                out,
                "The local candidate uses inventory evidence only. It does not change the default."
            )?;
        }
    }
    if matches!(command, Command::Maven { .. } | Command::Doctor) {
        writeln!(
            out,
            "\nMaven target  {}",
            display_path(s.maven.target.as_deref())
        )?;
        writeln!(
            out,
            "{:<13}  {:<8}  {:<20}  {:<12}  HOME",
            "SCOPE", "VERSION", "VENDOR", "STATUS"
        )?;
        for t in &s.maven.entries {
            writeln!(
                out,
                "{:<13}  {:<8}  {:<20}  {:<12}  {}",
                t.scope,
                t.version,
                t.vendor,
                t.status,
                t.home.display()
            )?;
        }
        writeln!(
            out,
            "{} JDK toolchains, {} managed",
            s.maven.entries.len(),
            s.maven.managed_count
        )?;
    }
    if let Some(warnings) = report["warnings"].as_array() {
        if !warnings.is_empty()
            || matches!(
                command,
                Command::Doctor
                    | Command::Maven {
                        command: MavenCommand::Doctor
                    }
            )
        {
            writeln!(out, "\n{} warnings", warnings.len())?;
        }
        for warning in warnings {
            writeln!(
                out,
                "  [{}] {}",
                warning["code"].as_str().unwrap_or(""),
                warning["message"].as_str().unwrap_or("")
            )?;
        }
    }
    Ok(())
}

fn run(mut cli: Cli) -> Result<u8, (u8, String)> {
    // Revocation must remain available even if the enrolled profile no
    // longer parses. The protected grant alone determines the task to revoke.
    if matches!(
        cli.command,
        Some(Command::Schedule {
            command: workflow::schedule::Schedule::Disable
        })
    ) {
        return workflow::schedule::run(
            &cli,
            Config::default(),
            workflow::schedule::Schedule::Disable,
        );
    }
    let mut config = load_config(cli.config.as_deref()).map_err(|msg| (2, msg))?;
    if cli.command.is_none()
        && workflow::interactive(&cli)
        && !cli.dry_run
        && !cli.apply
        && !cli.offline
        && cli.proxy.is_none()
        && !cli.no_proxy
        && cli.config.is_none()
        && workflow::needs_setup().map_err(|e| (3, e))?
    {
        return workflow::run(&cli, config, workflow::Local::Setup);
    }
    let command = cli.command.take().unwrap_or(Command::List);
    if let Some(outcome) = workflow::reconcile::intercept(&cli, &config, &command) {
        return outcome;
    }
    if matches!(&command, Command::Preview(req) if req.save()) && cli.config.is_some() {
        return Err((2, "--save requires the default machine profile".into()));
    }
    match command {
        Command::Config { command } => return settings::run(&cli, config, &command),
        Command::Explain { major } => return settings::explain(&cli, config, major),
        Command::Schedule { command } => return workflow::schedule::run(&cli, config, command),
        Command::History { last, failed } => return workflow::history(&cli, &config, last, failed),
        Command::Preview(
            req @ (preview::Request::Install { .. }
            | preview::Request::Update
            | preview::Request::Maintain { .. }),
        ) if cli.apply => {
            let retire = matches!(req, preview::Request::Maintain { retire: true });
            return workflow::packages(&cli, config, req.name(), req.save(), req.intent(), retire);
        }
        Command::Setup { empty: true } => return workflow::empty(&cli, config),
        Command::Default(args) => {
            let job = args.resolve(&config).map_err(|m| (2, m))?;
            return workflow::run(&cli, config, workflow::Local::Manage(job));
        }
        Command::Maven {
            command: MavenCommand::Sync,
        } => return workflow::run(&cli, config, workflow::Local::Manage(Job::Sync)),
        Command::Preview(preview::Request::Repair) => {
            return workflow::run(&cli, config, workflow::Local::Manage(Job::Repair));
        }
        Command::Preview(req @ preview::Request::Adopt { .. }) => {
            return workflow::run(
                &cli,
                config,
                workflow::Local::Adopt(req.save(), req.intent()),
            );
        }
        _ => {}
    }
    if cli.apply {
        return Err((2, "--apply is unavailable for this operation".into()));
    }
    if let Command::Preview(req) = command {
        return preview::run(
            req,
            &mut config,
            cli.proxy,
            cli.no_proxy,
            cli.offline,
            cli.json,
        );
    }
    if cli.proxy.is_some() || cli.no_proxy || cli.dry_run {
        return Err((2,"Inventory commands are always local. Proxy and preview switches apply to catalog operations.".into()));
    }
    let machine = host::capture().map_err(|msg| (3, msg))?;
    let (snapshot, track, saved) = ownership::inventory(&mut config, &machine);
    let mut result = report(&command, &snapshot).map_err(|_| {
        (
            4,
            "Cannot encode inventory. A local path contains invalid Unicode.".into(),
        )
    })?;
    if let Some(rows) = result["jdks"].as_array_mut() {
        for (row, j) in rows.iter_mut().zip(&snapshot.jdks) {
            row["requirement"] = json!(zhdpt_jdkm::requirement::reason(
                &config,
                track.as_ref(),
                &ownership::key(j)
            ));
        }
    }
    if let Some(current) = result.get_mut("current") {
        current["policy_source"] = if saved { "state" } else { "profile" }.into();
    }
    let mut out = io::stdout().lock();
    let printed = if cli.json {
        writeln!(out, "{result}")
    } else {
        if matches!(command, Command::Doctor | Command::Current | Command::List)
            && workflow::interactive(&cli)
        {
            workflow::latest(&mut out, &config).map_err(|e| (4, e.to_string()))?;
        }
        render(&mut out, &command, &snapshot, &result)
    };
    output(printed, 0)
}

fn output(printed: io::Result<()>, code: u8) -> Result<u8, (u8, String)> {
    printed.map(|_| code).or_else(|e| {
        if e.kind() == io::ErrorKind::BrokenPipe {
            Ok(code)
        } else {
            Err((4, e.to_string()))
        }
    })
}

fn fail(json: bool, operation: &str, code: u8, message: String) -> ExitCode {
    if json {
        let mut result = header(operation, code);
        if code >= 3 && matches!(operation, "default" | "adopt" | "repair" | "maven sync") {
            if env::args_os().any(|a| a == "--offline")
                || matches!(operation, "adopt" | "maven sync")
            {
                result["network"] = "offline".into();
            }
            result["offers"] = json!([]);
            result["projected_default"] = Value::Null;
            result["mode"] = if env::args_os().any(|a| a == "--apply") {
                "apply"
            } else {
                "preview"
            }
            .into();
        }
        result["blockers"] = json!([message]);
        let _ = writeln!(io::stdout(), "{result}");
    } else {
        let _ = writeln!(io::stderr(), "{message}");
    }
    ExitCode::from(code)
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(e) if e.use_stderr() => {
            let json = env::args_os().any(|a| a == "--json");
            let message = if env::args_os().any(|a| a.to_string_lossy().contains("://")) {
                "Invalid arguments. Check the command and network options with --help.".into()
            } else {
                e.to_string()
            };
            return fail(json, "parse", 2, message);
        }
        Err(e) => e.exit(),
    };
    let op = cli.command.as_ref().unwrap_or(&Command::List).name();
    let json = cli.json;
    match run(cli) {
        Ok(code) => ExitCode::from(code),
        Err((code, message)) => fail(json, op, code, message),
    }
}

#[cfg(test)]
#[path = "../tests/support/mod.rs"]
mod support;

#[cfg(test)]
mod tests {
    use super::*;
    use support::{StandIns, six_jdks};

    #[test]
    fn six_jdk_reports_and_tables_describe_the_same_unmanaged_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let mut tools = StandIns::default();
        let host = six_jdks(dir.path(), &mut tools);
        let mut config = Config::default();
        config.links.root = host.program_files.join("zhdpt/jdkm");
        let snapshot = inspect(&config, &host);

        let list = report(&Command::List, &snapshot).unwrap();
        assert_eq!(list["jdks"].as_array().unwrap().len(), 6);
        assert_eq!(list["managed_count"], 0);
        assert!(
            list["jdks"]
                .as_array()
                .unwrap()
                .iter()
                .all(|j| j["managed"] == false)
        );
        let maven = Command::Maven {
            command: MavenCommand::List,
        };
        let entries = report(&maven, &snapshot).unwrap();
        assert_eq!(entries["maven"]["entries"].as_array().unwrap().len(), 6);
        assert_eq!(entries["maven"]["managed_count"], 0);
        let full = report(&Command::Doctor, &snapshot).unwrap();
        assert_eq!(full["current"], list["current"]);
        assert!(list["current"]["effective_home"].is_null());
        assert!(
            list["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["code"] == "environment.oracle_shim")
        );
        assert!(entries["maven"].get("diagnostics").is_none());
        assert_eq!(full["jdks"], list["jdks"]);
        assert_eq!(full["maven"], entries["maven"]);
        for (command, result, expected) in [
            (Command::List, list, "6 installations, 0 managed"),
            (maven, entries, "6 JDK toolchains, 0 managed"),
            (Command::Doctor, full, "[maven.multiple_current]"),
        ] {
            let mut text = Vec::new();
            render(&mut text, &command, &snapshot, &result).unwrap();
            assert!(String::from_utf8(text).unwrap().contains(expected));
            assert_eq!(result["actions"], json!([]));
        }
    }

    #[test]
    fn invalid_unicode_in_a_path_returns_a_report_error() {
        #[cfg(windows)]
        let invalid = {
            use std::os::windows::ffi::OsStringExt;
            std::ffi::OsString::from_wide(&[0xd800])
        };
        #[cfg(unix)]
        let invalid = {
            use std::os::unix::ffi::OsStringExt;
            std::ffi::OsString::from_vec(vec![0xff])
        };
        let machine = host::Host {
            process_java_home: Some(invalid.into()),
            ..Default::default()
        };
        let snapshot = inspect(&Config::default(), &machine);
        assert!(report(&Command::Current, &snapshot).is_err());
    }
}
