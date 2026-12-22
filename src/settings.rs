//! Configuration has three separate inputs: the selected TOML, saved default
//! selection and command-local overrides. Only init can write in this module.
use super::{Cli, header, output, profile_bytes, profile_text, workflow};
use clap::Subcommand;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{self, Write},
    path::Path,
};
use zhdpt_jdkm::{
    Diagnostic, Snapshot,
    catalog::Key,
    config::{Config, DefaultStrategy, Distribution, Policy, Retention, Uniqueness},
    host,
    ownership::{self, Records},
    packages,
    paths::same_path,
    plan::{self, Intent},
    platform, policy, profile, repair, requirement, tasks,
};

type Failure = (u8, String);
type ResultCode = Result<u8, Failure>;
fn blocked(message: String) -> Failure {
    (3, message)
}

#[derive(Subcommand)]
pub enum Request {
    /// Show effective settings, their sources and scheduling limits. Redacts the proxy.
    Show,
    /// Validate the selected profile and check local inventory conflicts.
    Validate,
    /// Preview a minimal machine profile. Use --apply to create it after review.
    Init,
    /// Print portable managed requirements as TOML for review. Never writes a file.
    Export,
}

impl Request {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Show => "config show",
            Self::Validate => "config validate",
            Self::Init => "config init",
            Self::Export => "config export",
        }
    }
}

fn print(
    cli: &Cli,
    report: &Value,
    code: u8,
    render: impl FnOnce(&mut dyn Write) -> io::Result<()>,
) -> ResultCode {
    let mut out = io::stdout().lock();
    output(
        if cli.json {
            writeln!(out, "{report}")
        } else {
            render(&mut out)
        },
        code,
    )
}

pub fn run(cli: &Cli, profile: Config, command: &Request) -> ResultCode {
    if cli.apply && !matches!(command, Request::Init) {
        return Err((2, "Only config init accepts --apply".into()));
    }
    if !matches!(command, Request::Show) && (cli.proxy.is_some() || cli.no_proxy) {
        return Err((
            2,
            "This configuration command accepts no network override".into(),
        ));
    }
    match command {
        Request::Init => init(cli, &profile),
        Request::Show => show(cli, profile),
        Request::Validate => validate(cli, profile),
        Request::Export => export(cli, profile),
    }
}

fn check_absent(file: &Path) -> Result<(), Failure> {
    match file.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        _ => Err(blocked(
            "Machine profile already exists or cannot be inspected. Use config show.".into(),
        )),
    }
}

fn init(cli: &Cli, c: &Config) -> ResultCode {
    if cli.config.is_some() {
        return Err((
            2,
            "config init creates only the default machine profile".into(),
        ));
    }
    let store = ownership::live_store().map_err(blocked)?;
    let file = store.machine.join("config.toml");
    check_absent(&file)?;
    let minimal = profile::edit("", &[profile::Edit::Init]).map_err(blocked)?;
    let notice = "No install targets or tasks will be added. A changed profile requires schedule re-enrollment.";
    if cli.apply {
        if !workflow::interactive(cli) {
            return Err((
                2,
                "Creating the machine profile requires interactive review".into(),
            ));
        }
        eprintln!(
            "Create {}\n{minimal}\n{notice}\nCreate this profile? [y/N]",
            file.display()
        );
        let mut line = String::new();
        io::stdin()
            .read_line(&mut line)
            .map_err(|e| blocked(e.to_string()))?;
        if !matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
            return Err(blocked("Profile creation cancelled.".into()));
        }
        platform::preflight(c, &host::capture().map_err(blocked)?, None).map_err(blocked)?;
        let writer = store.lock().map_err(blocked)?;
        check_absent(&file)?;
        if repair::pending(&store).map_err(blocked)?
            || packages::pending(&store).map_err(blocked)?
        {
            return Err(blocked(
                "Resolve pending changes before creating a profile".into(),
            ));
        }
        profile::publish(&store, &writer, &[], &minimal).map_err(|e| (4, e))?;
    }
    let mut report = header("config init", 0);
    report["mode"] = if cli.apply { "apply" } else { "preview" }.into();
    report["toml"] = json!(minimal);
    report["actions"] =
        json!([{"kind":"create-profile","path":file.display().to_string(),"reason":notice}]);
    print(cli, &report, 0, |out| {
        writeln!(
            out,
            "{} {}\n{minimal}\n{notice}",
            if cli.apply { "Created" } else { "Would create" },
            file.display()
        )
    })
}

// Derive the field list from the schema itself. Retain raw key presence because
// an omitted automation ceiling behaves differently from an explicit "patch".
fn settings(
    c: &Config,
    raw: &toml::Table,
    saved: bool,
    alternate: bool,
    route: bool,
) -> Result<Value, Failure> {
    let mut effective =
        serde_json::to_value(c).map_err(|_| (4, "Cannot encode effective configuration".into()))?;
    if c.network.url.is_some() {
        effective["network"]["url"] = "[redacted]".into();
    }
    fn leaves<'a>(out: &mut BTreeMap<String, &'a Value>, prefix: &str, v: &'a Value) {
        if let Some(obj) = v.as_object().filter(|obj| !obj.is_empty()) {
            for (k, child) in obj {
                let key = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                leaves(out, &key, child);
            }
        } else {
            out.insert(prefix.to_string(), v);
        }
    }
    let mut values = BTreeMap::new();
    leaves(&mut values, "", &effective);
    let present = |path: &str| {
        let mut iter = path.split('.');
        let Some(mut v) = iter.next().and_then(|name| raw.get(name)) else {
            return false;
        };
        for name in iter {
            let Some(child) = v.get(name) else {
                return false;
            };
            v = child;
        }
        true
    };
    let origins = values
        .keys()
        .map(|key| {
            let source = if saved && key.starts_with("default.") {
                "saved selection"
            } else if route && key.starts_with("network.") {
                "command"
            } else if present(key) {
                if alternate {
                    "--config"
                } else {
                    "machine profile"
                }
            } else {
                "built-in"
            };
            (key, source)
        })
        .collect::<BTreeMap<_, _>>();
    let mut report = header("config show", 0);
    report["effective"] = effective.clone();
    report["origins"] = json!(origins);
    report["automation_policy"] = json!({
        "enrollment_permitted": !present("automation.enabled") || c.automation.enabled,
        "mode_cap": present("automation.mode").then_some(&c.automation.mode),
        "default_request":"patch"
    });
    Ok(report)
}

fn show(cli: &Cli, mut c: Config) -> ResultCode {
    let raw = profile_text(cli.config.as_deref()).map_err(blocked)?;
    if Config::parse(&raw).map_err(blocked)? != c {
        return Err(blocked("Profile changed during inspection. Retry.".into()));
    }
    let table: toml::Table = toml::from_str(raw.trim_start_matches('\u{feff}'))
        .map_err(|_| (2, "Invalid TOML".into()))?;
    let mut warnings = vec![];
    let mut saved = false;
    let mut grant = "unavailable".to_string();
    if cfg!(windows) {
        let store = ownership::live_store().map_err(blocked)?;
        let records = Records::decode(&store.read().map_err(blocked)?).map_err(blocked)?;
        saved = records.machine.selection.is_some();
        grant = match store.enrollment().map_err(blocked)? {
            None => "disabled".into(),
            Some(e) => {
                let valid = profile_bytes().and_then(|raw| {
                    let machine =
                        Config::parse(std::str::from_utf8(&raw).map_err(|_| "Invalid profile")?)?;
                    tasks::authorize(&store, &e, &machine, &raw, &e.nonce)
                });
                match valid {
                    Ok(mode) => mode.as_str().into(),
                    Err(_) => {
                        warnings.push(Diagnostic::warning(
                            "schedule.unverified",
                            "Run jdkm schedule status to inspect the task.",
                        ));
                        "unverified".into()
                    }
                }
            }
        };
        c = records.effective(&c);
    } else {
        warnings.push(Diagnostic::warning(
            "ownership.unavailable",
            "Windows selection and enrollment are unavailable on this platform.",
        ));
    }
    c.network = c
        .network
        .route(cli.proxy.as_deref(), cli.no_proxy)
        .map_err(|e| (2, e))?;
    let mut report = settings(
        &c,
        &table,
        saved,
        cli.config.is_some(),
        cli.proxy.is_some() || cli.no_proxy,
    )?;
    report["schedule_grant"] = json!(grant);
    report["warnings"] = json!(warnings);
    print(cli, &report, 0, |out| {
        for (key, source) in report["origins"].as_object().unwrap() {
            let value = key.split('.').fold(&report["effective"], |v, k| &v[k]);
            writeln!(out, "{key:<40} {value}  [{}]", source.as_str().unwrap())?;
        }
        let policy = &report["automation_policy"];
        writeln!(
            out,
            "Enrollment permitted by selected profile  {}",
            policy["enrollment_permitted"]
        )?;
        writeln!(
            out,
            "Maximum requested mode  {}",
            policy["mode_cap"].as_str().unwrap_or("uncapped")
        )?;
        writeln!(out, "Machine schedule grant  {grant}")?;
        for w in warnings {
            writeln!(out, "WARN [{}] {}", w.code, w.message)?;
        }
        Ok(())
    })
}

fn active_track(c: &Config, track: Option<&Key>) -> Option<(u32, Option<String>)> {
    let seed = c.policy.feature_major?;
    Some(if let Some(k) = track {
        (k.major, Some(k.vendor.clone()))
    } else {
        (
            seed,
            c.distribution
                .overrides
                .get(&seed.to_string())
                .or(c.policy.feature_vendor.as_ref())
                .cloned(),
        )
    })
}

fn conflicts(c: &Config, s: &Snapshot, track: Option<&Key>) -> Vec<String> {
    let mut issues = s
        .diagnostics
        .iter()
        .filter(|d| {
            matches!(
                d.code.as_str(),
                "registry.partial"
                    | "registry.unavailable"
                    | "ownership.package_conflict"
                    | "ownership.unavailable"
                    | "inventory.registration"
                    | "inventory.discovery"
                    | "inventory.unmatched_product"
                    | "maven.ownership_conflict"
                    | "maven.target_unknown"
                    | "maven.ambiguous_home"
            )
        })
        .map(|d| d.message.clone())
        .collect::<Vec<_>>();
    let feature = active_track(c, track);
    if let Some(active) = track
        && let Some(seed) = c.policy.feature_major
    {
        let requested = c
            .distribution
            .overrides
            .get(&seed.to_string())
            .or(c.policy.feature_vendor.as_ref());
        if requested.is_some_and(|v| v != &active.vendor)
            || c.distribution
                .overrides
                .get(&active.major.to_string())
                .is_some_and(|v| v != &active.vendor)
            || !s
                .jdks
                .iter()
                .any(|j| j.managed && ownership::key(j) == *active)
        {
            issues.push("The saved feature track conflicts with the profile or inventory.".into());
        }
    }
    for (major, vendor) in c
        .policy
        .ensure_lts
        .iter()
        .map(|n| (*n, c.distribution.overrides.get(&n.to_string()).cloned()))
        .chain(feature)
    {
        let current = s
            .jdks
            .iter()
            .filter(|j| j.major == major)
            .collect::<Vec<_>>();
        if current.is_empty() {
            continue;
        }
        let choices = current
            .iter()
            .filter(|j| vendor.as_ref().is_none_or(|v| v == &j.vendor))
            .collect::<Vec<_>>();
        let reason = match choices.as_slice() {
            [] if c.distribution.uniqueness == Uniqueness::VendorMajor => continue,
            [] => "another vendor already occupies the requested major",
            [jdk] if !jdk.managed => "review adoption of the existing installation",
            [jdk] if c.policy.ensure_lts.contains(&major) && !policy::designated_lts(jdk) => {
                "the installed release lacks a local LTS designation"
            }
            [_] => continue,
            _ => "select a vendor to resolve multiple installations",
        };
        issues.push(format!(
            "JDK {major} requirement conflicts with the inventory. {reason}."
        ));
    }
    if c.default.strategy == DefaultStrategy::Fixed
        && !s.jdks.iter().any(|j| {
            j.managed
                && Some(j.major) == c.default.major
                && c.default.vendor.as_ref().is_none_or(|v| v == &j.vendor)
        })
    {
        issues.push("The fixed default has no matching managed installation.".into());
    }
    issues.sort();
    issues.dedup();
    issues
}

fn validate(cli: &Cli, mut c: Config) -> ResultCode {
    let mut issues = Vec::new();
    let mut warnings = Vec::new();
    if c.network
        .url
        .as_deref()
        .is_some_and(|url| url.to_ascii_lowercase().starts_with("https://"))
    {
        issues.push(
            "Use an HTTP proxy for vendor metadata. HTTPS proxy transport is unsupported.".into(),
        );
    }
    if cfg!(windows) {
        let (s, track, saved) = ownership::inventory(&mut c, &host::capture().map_err(blocked)?);
        issues.extend(conflicts(&c, &s, track.as_ref()));
        if saved {
            warnings.push(Diagnostic::warning(
                "default.saved",
                "A saved selection overrides the profile default.",
            ));
        }
        warnings.extend(
            s.diagnostics
                .into_iter()
                .filter(|d| !issues.contains(&d.message)),
        );
    } else {
        warnings.push(Diagnostic::warning(
            "inventory.unavailable",
            "Syntax and settings checked. Live inventory requires Windows.",
        ));
    }
    let code = if issues.is_empty() { 0 } else { 3 };
    let mut report = header("config validate", code);
    report["inventory_checked"] = json!(cfg!(windows));
    report["blockers"] = json!(issues);
    report["warnings"] = json!(warnings);
    print(cli, &report, code, |out| {
        writeln!(out, "Schema 1 accepted. {} conflicts.", issues.len())?;
        for issue in issues {
            writeln!(out, "BLOCK {issue}")?;
        }
        for w in warnings {
            writeln!(out, "WARN [{}] {}", w.code, w.message)?;
        }
        Ok(())
    })
}

// A single requirement cannot express two distributions of the same major.
// Export only policy data. No private endpoints, workstation paths or grants.
fn portable(c: &Config, s: &Snapshot, track: Option<&Key>) -> Result<String, String> {
    let mut policy = c.policy.clone();
    let mut dist = c.distribution.clone();
    let mut notes = String::from(
        "# Review before use. This profile grants no ownership or scheduled access.\n",
    );
    if let Some((major, vendor)) = active_track(c, track) {
        policy.feature_major = Some(major);
        policy.feature_vendor = vendor;
    }
    for j in s.jdks.iter().filter(|j| j.managed) {
        if !policy::designated_lts(j) {
            if policy.feature_major != Some(j.major)
                || policy
                    .feature_vendor
                    .as_ref()
                    .is_some_and(|v| v != &j.vendor)
            {
                notes.push_str(&format!(
                    "# Omitted non-LTS JDK {} outside the enabled feature track.\n",
                    j.major
                ));
            }
            continue;
        }
        if let Some(v) = dist.overrides.insert(j.major.to_string(), j.vendor.clone())
            && v != j.vendor
        {
            return Err(format!(
                "Cannot export multiple vendors for JDK {} as one requirement.",
                j.major
            ));
        }
        policy.ensure_lts.push(j.major);
    }
    policy.ensure_lts.sort_unstable();
    policy.ensure_lts.dedup();
    #[derive(serde::Serialize)]
    struct Portable<'a> {
        schema: u32,
        distribution: Distribution,
        policy: Policy,
        retention: &'a Retention,
    }
    let data = Portable {
        schema: 1,
        distribution: dist,
        policy,
        retention: &c.retention,
    };
    let toml = toml::to_string_pretty(&data).map_err(|_| "Cannot encode portable requirements")?;
    let text = notes + &toml;
    Config::parse(&text)?;
    Ok(text)
}

fn export(cli: &Cli, mut c: Config) -> ResultCode {
    let (s, track, _) = ownership::inventory(&mut c, &host::capture().map_err(blocked)?);
    if s.diagnostics.iter().any(|d| {
        matches!(
            d.code.as_str(),
            "inventory.discovery"
                | "registry.partial"
                | "registry.unavailable"
                | "ownership.unavailable"
                | "ownership.package_conflict"
        )
    }) {
        return Err(blocked(
            "Cannot verify managed installations for export. Run doctor --offline.".into(),
        ));
    }
    let text = portable(&c, &s, track.as_ref()).map_err(blocked)?;
    let mut report = header("config export", 0);
    report["toml"] = json!(text);
    print(cli, &report, 0, |out| write!(out, "{text}"))
}

pub fn explain(cli: &Cli, mut c: Config, major: u32) -> ResultCode {
    if cli.apply || major == 0 {
        return Err((
            2,
            "explain requires a positive major and is read-only.".into(),
        ));
    }
    c.network = c
        .network
        .route(cli.proxy.as_deref(), cli.no_proxy)
        .map_err(|e| (2, e))?;
    let (s, track, saved) = ownership::inventory(&mut c, &host::capture().map_err(blocked)?);
    let mut plan = if cli.offline {
        plan::Plan::default()
    } else {
        let intent = Intent::Search {
            major: Some(major),
            vendor: None,
            diagnostics: true,
        };
        plan::prepare(&c, &s, track.as_ref(), &intent, false).plan
    };
    let feature = active_track(&c, track.as_ref()).filter(|(n, _)| *n == major);
    let required_lts = c.policy.ensure_lts.contains(&major);
    let vendor = c.distribution.overrides.get(&major.to_string());
    let selected = feature.as_ref().and_then(|(_, v)| v.as_ref()).or(vendor);
    let current = s
        .current
        .aliases
        .iter()
        .find(|a| a.scope == "system")
        .and_then(|a| a.home.as_ref());
    let pinned = c.retention.pinned_majors.contains(&major);
    let protected = c.retention.protected_majors.contains(&major);
    let rows: Vec<_> = s.jdks.iter().filter(|j| j.major == major).collect();
    let xml: Vec<_> = s
        .maven
        .entries
        .iter()
        .filter(|e| {
            rows.iter()
                .any(|j| same_path(&e.home, &j.alias) || same_path(&e.home, &j.home))
                || e.version == major.to_string()
                || (major == 8 && e.version == c.maven.java8_label)
        })
        .collect();
    let defaults: Vec<_> = rows
        .iter()
        .filter(|j| current == Some(&j.home))
        .map(|j| &j.vendor)
        .collect();
    let alternatives: Vec<_> = plan
        .offers
        .iter()
        .filter(|e| !rows.iter().any(|j| j.vendor == e.key.vendor))
        .map(|e| &e.key.vendor)
        .collect();
    let warnings = s
        .diagnostics
        .iter()
        .chain(&plan.warnings)
        .filter(|d| !d.code.starts_with("environment.") || d.code == "environment.fixed_missing")
        .collect::<Vec<_>>();
    plan.blockers.extend(conflicts(&c, &s, track.as_ref()));
    let code = if plan.blockers.is_empty() { 0 } else { 3 };
    let mut report = header("explain", code);
    report["major"] = json!(major);
    report["network"] = json!(if cli.offline {
        "offline"
    } else {
        &c.network.mode
    });
    report["mode"] = "preview".into();
    report["required"] = json!(required_lts || feature.is_some());
    report["ensure_lts"] = json!(required_lts);
    report["feature_target"] = json!(feature.is_some());
    report["vendor_override"] = json!(vendor);
    report["target_vendor"] = json!(selected);
    report["preference"] = json!(c.distribution.preference);
    report["default_vendors"] = json!(defaults);
    report["required_by_vendor"] = json!(
        rows.iter()
            .map(|j| (
                &j.vendor,
                requirement::reason(&c, track.as_ref(), &ownership::key(j))
            ))
            .collect::<BTreeMap<_, _>>()
    );
    report["default_selection"] = json!(c.default);
    report["default_source"] = json!(if saved { "saved selection" } else { "profile" });
    report["patch_enabled"] = json!(c.policy.patch);
    report["pinned"] = json!(pinned);
    report["protected"] = json!(protected);
    report["alternatives"] = json!(alternatives);
    report["jdks"] =
        serde_json::to_value(&rows).map_err(|_| (4, "Cannot encode installation paths".into()))?;
    report["toolchains"] =
        serde_json::to_value(&xml).map_err(|_| (4, "Cannot encode Maven paths".into()))?;
    report["offers"] = json!(plan.offers);
    report["warnings"] = json!(warnings);
    report["blockers"] = json!(plan.blockers);
    print(cli, &report, code, |out| {
        writeln!(
            out,
            "JDK {major}    required LTS {required_lts}    feature target {}",
            feature.is_some()
        )?;
        if let Some(v) = selected {
            writeln!(out, "Vendor choice for requests    {v}")?;
        } else {
            writeln!(
                out,
                "Vendor preference    {}",
                c.distribution.preference.join(", ")
            )?;
        }
        writeln!(
            out,
            "Patches enabled {}    pinned {pinned}    protected {protected}",
            c.policy.patch
        )?;
        writeln!(
            out,
            "Default policy {} ({})",
            report["default_selection"]["strategy"],
            report["default_source"].as_str().unwrap()
        )?;
        if rows.is_empty() {
            writeln!(out, "No local installation found for this major.")?;
        }
        for j in rows {
            writeln!(
                out,
                "{} {}    {}    managed {}    global default {}    requirement {}",
                j.vendor,
                j.version,
                j.status,
                j.managed,
                current == Some(&j.home),
                requirement::reason(&c, track.as_ref(), &ownership::key(j)).unwrap_or("none")
            )?;
            writeln!(
                out,
                "  Home    {}\n  Alias   {} (valid {})",
                j.home.display(),
                j.alias.display(),
                j.alias_valid
            )?;
        }
        for t in xml {
            writeln!(
                out,
                "Maven {}    {} {}    {}    {}",
                t.scope,
                t.vendor,
                t.version,
                t.status,
                t.home.display()
            )?;
        }
        if cli.offline {
            writeln!(
                out,
                "Offline. Vendor support, WinGet versions and pins were not queried."
            )?;
        }
        for e in &plan.offers {
            writeln!(
                out,
                "{} {}    supported {}    vendor GA {}    WinGet pin {}",
                e.id,
                e.available,
                if e.lts { "LTS" } else { "feature" },
                e.vendor_latest,
                e.pinned.map_or("unknown", |p| if p { "yes" } else { "no" })
            )?;
        }
        for v in alternatives {
            writeln!(out, "Available alternative    {v} {major}")?;
        }
        for d in warnings {
            writeln!(out, "WARN [{}] {}", d.code, d.message)?;
        }
        for message in &plan.blockers {
            writeln!(out, "BLOCK {message}")?;
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::support::{StandIns, six_jdks};

    #[test]
    fn origins_redaction_and_explicit_limits() {
        let raw = r#"
            [network]
            mode="proxy"
            url="http://private.example:7890"
            [automation]
            enabled=false
            mode="maintain"
            [distribution.overrides]
            "21" = "temurin"
        "#;
        let c = Config::parse(raw).unwrap();
        let doc = settings(&c, &toml::from_str(raw).unwrap(), true, true, false).unwrap();
        assert!(!doc.to_string().contains("private.example"));
        assert_eq!(doc["origins"]["network.mode"], "--config");
        assert_eq!(doc["origins"]["distribution.overrides.21"], "--config");
        assert_eq!(doc["origins"]["default.strategy"], "saved selection");
        assert_eq!(doc["origins"]["policy.patch"], "built-in");
        assert_eq!(doc["automation_policy"]["enrollment_permitted"], false);
        assert_eq!(doc["automation_policy"]["mode_cap"], "maintain");
        let empty = settings(&Config::default(), &toml::Table::new(), false, false, false).unwrap();
        assert_eq!(empty["automation_policy"]["enrollment_permitted"], true);
        assert!(empty["automation_policy"]["mode_cap"].is_null());
    }

    #[test]
    fn export_requires_unique_vendors_and_only_includes_portable_targets() {
        let temp = tempfile::tempdir().unwrap();
        let mut tools = StandIns::default();
        let h = six_jdks(temp.path(), &mut tools);
        let mut c =
            Config::parse("network.mode='proxy'\nnetwork.url='http://private.example:3210'")
                .unwrap();
        c.links.root = temp.path().join("custom-global-alias");
        c.policy.feature_major = Some(26);
        let mut s = zhdpt_jdkm::inspect(&c, &h);
        assert!(
            Config::parse(&portable(&Config::default(), &s, None).unwrap())
                .unwrap()
                .policy
                .ensure_lts
                .is_empty()
        );
        for j in &mut s.jdks {
            j.managed = j.major != 8;
        }
        let text = portable(&c, &s, Some(&Key::new(27, "oracle"))).unwrap();
        assert!(!text.contains("private.example") && !text.contains("custom-global-alias"));
        let config = Config::parse(&text).unwrap();
        assert_eq!(config.policy.ensure_lts, [11, 17, 21, 25]);
        assert_eq!(config.policy.feature_major, Some(27));
        assert_eq!(config.policy.feature_vendor.as_deref(), Some("oracle"));
        assert_eq!(config.distribution.overrides["17"], "temurin");
        c.distribution
            .overrides
            .insert("21".into(), "temurin".into());
        assert!(portable(&c, &s, None).is_err());
        assert!(conflicts(&c, &s, None).is_empty());
        c.policy.ensure_lts.push(21);
        assert!(!conflicts(&c, &s, None).is_empty());
        c.distribution.uniqueness = Uniqueness::VendorMajor;
        assert!(conflicts(&c, &s, None).is_empty());
    }

    #[test]
    fn existing_empty_file_is_not_an_initialization_target() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("config.toml");
        check_absent(&path).unwrap();
        std::fs::write(&path, []).unwrap();
        assert!(check_absent(&path).is_err());
    }
}
