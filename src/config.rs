//! Schema 1. Parsing configuration never discovers or enrolls an installation.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum DefaultStrategy {
    Highest,
    HighestLts,
    Fixed,
    Manual,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Uniqueness {
    Major,
    VendorMajor,
}

// Keep each field next to its default. Missing sections and partial sections
// have the same semantics, including nested Maven metadata settings.
macro_rules! section {
    ($name:ident { $($field:ident: $ty:ty = $value:expr),* $(,)? }) => {
        #[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
        #[serde(default, deny_unknown_fields)]
        pub struct $name {
            $(pub $field: $ty,)*
        }

        impl Default for $name {
            fn default() -> Self {
                Self { $($field: $value,)* }
            }
        }
    };
}

section!(Config {
    schema: u32 = 1,
    packages: Packages = Packages::default(),
    distribution: Distribution = Distribution::default(),
    policy: Policy = Policy::default(),
    retention: Retention = Retention::default(),
    reconciliation: Reconciliation = Reconciliation::default(),
    default: DefaultSelection = DefaultSelection::default(),
    environment: Environment = Environment::default(),
    links: Links = Links::default(),
    maven: Maven = Maven::default(),
    automation: Automation = Automation::default(),
    schedule: Schedule = Schedule::default(),
    execution: Execution = Execution::default(),
    report: Report = Report::default(),
    network: Network = Network::default(),
});

section!(Packages {
    provider: String = "winget".into(),
    source: String = "winget".into(),
    scope: String = "machine".into(),
    architecture: String = "x64".into(),
});

const VENDORS: [&str; 2] = ["oracle", "temurin"];

section!(Distribution {
    allowed: Vec<String> = VENDORS.map(String::from).into(),
    preference: Vec<String> = VENDORS.map(String::from).into(),
    uniqueness: Uniqueness = Uniqueness::Major,
    replacement: String = "suggest".into(),
    overrides: BTreeMap<String, String> = BTreeMap::new(),
});

section!(Policy {
    patch: bool = true,
    retain_lts: bool = true,
    ensure_lts: Vec<u32> = vec![],
    feature_major: Option<u32> = None,
    feature_vendor: Option<String> = None,
    retirement: String = "explicit".into(),
});

section!(Reconciliation {
    missing: String = "prompt".into(),
});

section!(Retention {
    eol_non_lts_days: u32 = 7,
    protected_majors: Vec<u32> = vec![],
    pinned_majors: Vec<u32> = vec![],
});

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct DefaultSelection {
    pub strategy: DefaultStrategy,
    pub major: Option<u32>,
    pub vendor: Option<String>,
}

impl Default for DefaultSelection {
    fn default() -> Self {
        Self {
            strategy: DefaultStrategy::Highest,
            major: None,
            vendor: None,
        }
    }
}

section!(Environment {
    scope: String = "machine".into(),
    manage_java_home: bool = true,
    manage_path: bool = true,
    path_position: String = "first".into(),
});

section!(Links {
    root: PathBuf = PathBuf::from(r"C:\Program Files\zhdpt\jdkm"),
    current: String = "current".into(),
    vendor_directory: String = "latest".into(),
    vendor_current: String = "jdk-current".into(),
    major_pattern: String = "jdk-{major}".into(),
    manage_vendor_current: bool = true,
});

section!(Maven {
    enabled: bool = true,
    target: String = "user".into(),
    home: Option<PathBuf> = None,
    path: Option<PathBuf> = None,
    ownership: String = "managed".into(),
    metadata: String = "extended".into(),
    auto_sync: bool = true,
    backup: bool = true,
    java8_label: String = "1.8".into(),
    vendors: BTreeMap<String, String> = BTreeMap::from([
        ("oracle".into(), "Oracle Corporation".into()),
        ("temurin".into(), "Temurin".into()),
    ]),
    metadata_fields: MetadataFields = MetadataFields::default(),
});

section!(MetadataFields {
    runtime_version: bool = true,
    runtime_name: bool = true,
    lts: bool = true,
    current: bool = false,
    env: bool = false,
});

section!(Automation {
    enabled: bool = false,
    mode: String = "patch".into(),
});

section!(Schedule {
    provider: String = "windows-task-scheduler".into(),
    frequency: String = "weekly".into(),
    day: String = "saturday".into(),
    time: String = "03:00".into(),
    run_if_missed: bool = true,
});

section!(Execution {
    when_in_use: String = "defer".into(),
    on_failure: String = "stop".into(),
    allow_reboot: bool = false,
});

section!(Report {
    enabled: bool = true,
    retention_days: u32 = 30,
});

section!(Network {
    mode: String = "system".into(),
    url: Option<String> = None,
});

impl Network {
    /// A command override replaces the entire configured route, including
    /// the saved proxy address. Validate before setup or provider access.
    pub fn route(&self, proxy: Option<&str>, direct: bool) -> Result<Self, String> {
        let route = match (proxy, direct) {
            (Some(_), true) => return Err("Conflicting network overrides".into()),
            (Some(url), false) => Self {
                mode: "proxy".into(),
                url: Some(url.to_owned()),
            },
            (None, true) => Self {
                mode: "direct".into(),
                url: None,
            },
            (None, false) => self.clone(),
        };
        route.validate()?;
        Ok(route)
    }
    /// Validate the final mode and endpoint together, including any CLI override.
    /// Diagnostics deliberately omit the endpoint.
    pub fn validate(&self) -> Result<(), String> {
        choice("network.mode", &self.mode, &["system", "proxy", "direct"])?;
        match (self.mode.as_str(), self.url.as_deref()) {
            ("proxy", None) => Err("network.mode proxy requires network.url".into()),
            ("proxy", Some(url)) if valid_proxy(url) => Ok(()),
            ("proxy", Some(_)) => Err(
                "network.url requires an HTTP(S) proxy host and optional port without credentials"
                    .into(),
            ),
            (_, Some(_)) => Err("network.url requires network.mode proxy".into()),
            (_, None) => Ok(()),
        }
    }
}

// Accept only an HTTP(S) authority. In particular, never interpret an endpoint
// as a list of proxies, a path, a PAC file, or credentials.
fn valid_proxy(url: &str) -> bool {
    let Some((scheme, endpoint)) = url.split_once("://") else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return false;
    }
    let authority = endpoint.strip_suffix('/').unwrap_or(endpoint);
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) if !authority.ends_with(']') => (host, Some(port)),
        _ => (authority, None),
    };
    if port.is_some_and(|p| {
        !p.bytes().all(|c| c.is_ascii_digit()) || !p.parse::<u16>().is_ok_and(|n| n > 0)
    }) {
        return false;
    }
    if let Some(ip) = host.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        return ip.parse::<std::net::Ipv6Addr>().is_ok();
    }
    let host = host.strip_suffix('.').unwrap_or(host);
    if host.bytes().all(|c| c.is_ascii_digit() || c == b'.') {
        return host.parse::<std::net::Ipv4Addr>().is_ok();
    }
    host.len() <= 253
        && host.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
}

impl Config {
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let mut config: Self = toml::from_str(text).map_err(|e: toml::de::Error| {
            // The TOML error's Display implementation includes the source line,
            // which could disclose credentials even on a malformed proxy URL.
            let offset = e.span().map_or(0, |s| s.start.min(text.len()));
            let line = 1 + text.as_bytes()[..offset]
                .iter()
                .filter(|&&b| b == b'\n')
                .count();
            let message = e.message();
            if message.contains("://") || message.contains('@') {
                format!("invalid configuration at line {line}")
            } else {
                format!("invalid configuration at line {line}: {message}")
            }
        })?;
        // Deserializing a TOML table replaces a map, so supply missing labels
        // even when the user customizes just one of the two vendors.
        for (vendor, label) in Maven::default().vendors {
            config.maven.vendors.entry(vendor).or_insert(label);
        }
        config.validate()?;
        Ok(config)
    }

    fn validate(&self) -> Result<(), String> {
        if self.schema != 1 {
            return Err("unsupported schema, expected 1".into());
        }
        if self.packages != Packages::default() {
            return Err(
                "packages requires source and provider winget, scope machine and architecture x64"
                    .into(),
            );
        }
        if self.environment.scope != "machine" || self.environment.path_position != "first" {
            return Err("environment requires machine scope and first PATH position".into());
        }
        self.validate_selection()?;
        choice(
            "reconciliation.missing",
            &self.reconciliation.missing,
            &["prompt", "defer", "restore"],
        )?;
        self.links.validate()?;
        self.maven.validate()?;
        choice(
            "automation.mode",
            &self.automation.mode,
            &["check", "patch", "maintain", "full"],
        )?;
        self.schedule.validate()?;
        if self.execution != Execution::default() {
            return Err(
                "execution must defer in-use JDKs, stop on failure and prohibit reboot".into(),
            );
        }
        self.network.validate()
    }

    fn validate_selection(&self) -> Result<(), String> {
        let dist = &self.distribution;
        let allowed: BTreeSet<_> = dist.allowed.iter().map(String::as_str).collect();
        if allowed.is_empty()
            || allowed.len() != dist.allowed.len()
            || !allowed.iter().all(|vendor| VENDORS.contains(vendor))
        {
            return Err("distribution.allowed must contain unique built-in vendors".into());
        }
        if dist.preference.len() != allowed.len()
            || dist
                .preference
                .iter()
                .map(String::as_str)
                .collect::<BTreeSet<_>>()
                != allowed
        {
            return Err(
                "distribution.preference must include each allowed vendor exactly once".into(),
            );
        }
        choice(
            "distribution.replacement",
            &dist.replacement,
            &["preserve", "suggest"],
        )?;
        for (major, vendor) in &dist.overrides {
            if !major
                .parse::<u32>()
                .is_ok_and(|n| n > 0 && n.to_string() == *major)
                || !allowed.contains(vendor.as_str())
            {
                return Err(
                    "distribution.overrides requires positive major keys and allowed vendors"
                        .into(),
                );
            }
        }
        if self
            .default
            .vendor
            .iter()
            .chain(&self.policy.feature_vendor)
            .any(|v| !allowed.contains(v.as_str()))
        {
            return Err("default.vendor and policy.feature_vendor must be allowed vendors".into());
        }
        if self.default.major == Some(0) || self.policy.feature_major == Some(0) {
            return Err("default.major and policy.feature_major must be positive".into());
        }
        if self.default.strategy == DefaultStrategy::Fixed && self.default.major.is_none() {
            return Err("fixed default requires default.major".into());
        }
        for (key, values) in [
            ("policy.ensure_lts", &self.policy.ensure_lts),
            (
                "retention.protected_majors",
                &self.retention.protected_majors,
            ),
            ("retention.pinned_majors", &self.retention.pinned_majors),
        ] {
            if values.contains(&0) || values.iter().collect::<BTreeSet<_>>().len() != values.len() {
                return Err(format!("{key} requires distinct positive majors"));
            }
        }
        if !self.policy.retain_lts {
            return Err("policy.retain_lts must be true".into());
        }
        choice(
            "policy.retirement",
            &self.policy.retirement,
            &["explicit", "never"],
        )
    }
}

fn choice(key: &str, value: &str, options: &[&str]) -> Result<(), String> {
    if options.contains(&value) {
        Ok(())
    } else {
        Err(format!("{key} must be one of {}", options.join(", ")))
    }
}

impl Links {
    fn validate(&self) -> Result<(), String> {
        if !absolute_path(&self.root) {
            return Err("links.root requires an absolute path".into());
        }
        if self.root.as_os_str().to_string_lossy().contains(';') || self.current.contains(';') {
            return Err("the global Java alias cannot contain the PATH separator".into());
        }
        for (name, component) in [
            ("current", &self.current),
            ("vendor_directory", &self.vendor_directory),
            ("vendor_current", &self.vendor_current),
        ] {
            if !valid_component(component) {
                return Err(format!(
                    "links.{name} requires a single safe path component"
                ));
            }
        }
        // Scanning excludes the alias directory. It must never hide an actual
        // vendor installation, even before live paths can be checked.
        if self
            .vendor_directory
            .to_ascii_lowercase()
            .strip_prefix("jdk-")
            .is_some_and(|version| version.starts_with(|c: char| c.is_ascii_digit()))
        {
            return Err(
                "links.vendor_directory overlaps the JDK installation naming scheme".into(),
            );
        }
        let pattern = self.major_pattern.to_lowercase();
        if !self.major_pattern.contains("{major}")
            || !valid_component(&self.major_pattern.replacen("{major}", "1", 1))
            || !valid_component(&self.major_pattern.replacen("{major}", "4294967295", 1))
        {
            return Err(
                "links.major_pattern requires exactly one {major} in a safe path component".into(),
            );
        }
        if let Some((prefix, suffix)) = pattern.split_once("{major}")
            && self
                .vendor_current
                .to_lowercase()
                .strip_prefix(prefix)
                .and_then(|s| s.strip_suffix(suffix))
                .is_some_and(|s| s.parse::<u32>().is_ok())
        {
            return Err("links.vendor_current collides with a major alias".into());
        }
        Ok(())
    }
}

// Windows profiles must validate the same on a Linux CI host. Allow native
// absolute paths for fixture roots but never accept drive-relative paths.
fn absolute_path(path: &Path) -> bool {
    let Some(s) = path.to_str() else { return false };
    let rest = match s.as_bytes() {
        [drive, b':', b'\\' | b'/', ..] if drive.is_ascii_alphabetic() => &s[3..],
        #[cfg(not(windows))]
        [b'/', ..] => &s[1..],
        _ => return false,
    };
    !rest.starts_with(['/', '\\'])
        && rest
            .split(['\\', '/'])
            .filter(|p| !p.is_empty())
            .all(valid_component)
}

fn valid_component(name: &str) -> bool {
    if name.is_empty()
        || name.encode_utf16().count() > 255
        || name.ends_with(['.', ' '])
        || name
            .chars()
            .any(|c| c.is_control() || r#"<>:"/\|?*{}"#.contains(c))
    {
        return false;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "NUL" | "PRN" | "CON" | "AUX" | "CONIN$" | "CONOUT$"
    ) && !stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|n| n.chars().count() == 1 && "123456789¹²³".contains(n))
}

impl Maven {
    fn validate(&self) -> Result<(), String> {
        choice(
            "maven.target",
            &self.target,
            &["user", "installation", "file"],
        )?;
        choice("maven.metadata", &self.metadata, &["minimal", "extended"])?;
        if self.ownership != "managed" || !self.backup {
            return Err("maven requires managed ownership and backups".into());
        }
        if self.target == "file" && self.path.is_none() {
            return Err("maven.target file requires maven.path".into());
        }
        if self
            .home
            .iter()
            .chain(&self.path)
            .any(|p| !absolute_path(p))
        {
            return Err("maven.home and maven.path require absolute paths".into());
        }
        if self.java8_label.trim().is_empty()
            || self.java8_label.trim() != self.java8_label
            || self.java8_label.parse::<u32>().is_ok_and(|n| n != 8)
            || self.vendors.iter().any(|(vendor, label)| {
                !VENDORS.contains(&vendor.as_str()) || label.is_empty() || label.trim() != label
            })
            || self.vendors["oracle"].eq_ignore_ascii_case(&self.vendors["temurin"])
        {
            return Err(
                "maven requires an unambiguous Java 8 label and distinct vendor labels without surrounding whitespace".into(),
            );
        }
        Ok(())
    }
}

impl Schedule {
    fn validate(&self) -> Result<(), String> {
        if self.provider != "windows-task-scheduler" {
            return Err("unsupported schedule.provider".into());
        }
        match self.frequency.as_str() {
            "daily" => {}
            "weekly" => choice(
                "schedule.day",
                &self.day,
                &[
                    "monday",
                    "tuesday",
                    "wednesday",
                    "thursday",
                    "friday",
                    "saturday",
                    "sunday",
                ],
            )?,
            "monthly" if self.day.parse::<u32>().is_ok_and(|d| (1..=31).contains(&d)) => {}
            "monthly" => return Err("monthly schedule.day must be 1 through 31".into()),
            _ => return Err("schedule.frequency must be daily, weekly or monthly".into()),
        }
        if !matches!(
            self.time.as_bytes(),
            [b'0' | b'1', b'0'..=b'9', b':', b'0'..=b'5', b'0'..=b'9']
                | [b'2', b'0'..=b'3', b':', b'0'..=b'5', b'0'..=b'9']
        ) {
            return Err("schedule.time requires HH:MM in 24-hour time".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_profile_has_no_implicit_targets_or_schedule() {
        let config = Config::parse("\u{feff}# Empty profile\n").unwrap();
        assert_eq!(config, Config::default());
        assert!(config.policy.ensure_lts.is_empty());
        assert!(config.policy.feature_major.is_none());
        assert!(!config.automation.enabled);
        assert_eq!(config.automation.mode, "patch");
        assert_eq!(config.retention.eol_non_lts_days, 7);
        assert_eq!(config.distribution.uniqueness, Uniqueness::Major);
        assert_eq!(config.default.strategy, DefaultStrategy::Highest);
    }

    #[test]
    fn documented_profile_stays_in_sync() {
        let text = include_str!("../docs/design.md")
            .split("```toml")
            .nth(1)
            .unwrap()
            .split("```")
            .next()
            .unwrap();
        let config = Config::parse(text).unwrap();
        assert_eq!(config.policy.ensure_lts, [8, 11, 17, 21, 25]);
        assert_eq!(config.policy.feature_major, Some(27));
        assert_eq!(config.distribution.overrides["8"], "temurin");
        assert_eq!(config.maven, Maven::default());
        assert_eq!(config.links, Links::default());
        assert_eq!(config.retention, Retention::default());
        assert_eq!(config.automation, Automation::default());
    }

    #[test]
    fn partial_settings_preserve_other_defaults() {
        let config = Config::parse(
            r#"
            [default]
            strategy = "fixed"
            major = 17
            vendor = "temurin"
            [distribution]
            uniqueness = "vendor-major"
            preference = ["temurin", "oracle"]
            [retention]
            eol_non_lts_days = 0
            [maven.vendors]
            temurin = "Eclipse"
            [maven.metadata_fields]
            lts = false
        "#,
        )
        .unwrap();
        assert_eq!(config.default.major, Some(17));
        assert_eq!(config.distribution.uniqueness, Uniqueness::VendorMajor);
        assert_eq!(config.maven.vendors["oracle"], "Oracle Corporation");
        assert_eq!(config.maven.vendors["temurin"], "Eclipse");
        assert!(config.maven.metadata_fields.runtime_version);
        assert!(!config.maven.metadata_fields.lts);
    }

    #[test]
    fn rejects_unknown_or_contradictory_settings() {
        for bad in [
            "schema = 2",
            "roots.oracle = 'C:\\Java'",
            "packages.scope = 'user'",
            "distribution.allowed = ['unknown']",
            "distribution.preference = ['oracle', 'oracle']",
            "distribution.overrides.'8.0' = 'temurin'",
            "distribution.overrides.'8' = 'other'",
            "policy.retain_lts = false",
            "policy.ensure_lts = [17, 17]",
            "policy.feature_major = 0",
            "retention.eol_non_lts_days = -1",
            "retention.eol_non_lts_days = 4294967296",
            "default.strategy = 'fixed'",
            "maven.target = 'file'",
            "maven.java8_label = '17'",
            "maven.vendors.oracle = ' Temurin '",
            "maven.metadata_fields.extra = true",
            "automation.mode = 'auto'",
            "schedule.time = '24:00'",
            "execution.allow_reboot = true",
            "network.mode = 'proxy'",
        ] {
            assert!(Config::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn rejects_unsafe_aliases_on_all_hosts() {
        for bad in [
            "links.root = 'C:relative'",
            "links.root = 'C:\\jdk\\..\\alias'",
            "links.root = 'C:\\alias;D:\\other'",
            "links.current = 'current;extra'",
            "links.vendor_directory = '..'",
            "links.vendor_directory = 'JDK-17.0.1-hotspot'",
            "links.vendor_current = 'JDK-21'",
            "links.vendor_current = 'ÉDITION-21'\nlinks.major_pattern = 'édition-{major}'",
            "links.current = 'CON.txt'",
            "links.current = 'x\\y'",
            "links.major_pattern = 'fixed'",
            "links.major_pattern = '{major}-{major}'",
            "links.major_pattern = 'a/{major}'",
        ] {
            assert!(Config::parse(bad).is_err(), "{bad}");
        }
        let oversized = "📁".repeat(128);
        assert!(Config::parse(&format!("links.current = '{oversized}'")).is_err());
    }

    #[test]
    fn network_override_replaces_the_complete_route_and_keeps_the_original() {
        let saved = Network::default()
            .route(Some("http://example.invalid:8080"), false)
            .unwrap();
        assert_eq!(saved.route(None, false).unwrap(), saved);
        let direct = saved.route(None, true).unwrap();
        assert!(direct.url.is_none() && direct.mode == "direct");
        assert!(
            saved
                .route(Some("http://example.invalid:8080"), true)
                .is_err()
        );
        assert!(saved.url.is_some());
    }
    #[test]
    fn proxy_mode_requires_a_single_valid_http_authority() {
        for url in [
            "http://localhost",
            "http://proxy.example.org:8080/",
            "https://192.0.2.1:443",
            "http://[::1]",
            "https://[2001:db8::1]:8443",
        ] {
            let profile = format!("network.mode = 'proxy'\nnetwork.url = '{url}'");
            assert!(Config::parse(&profile).is_ok(), "{url}");
            assert!(Config::parse(&format!("network.url = '{url}'")).is_err());
        }
        for url in [
            "http://",
            "http://proxy:0",
            "http://proxy:65536",
            "http://proxy:+123",
            "http://proxy:",
            "http://proxy:port",
            "http://proxy:8080/secret",
            "http://proxy:8080;direct",
            "http://[::1",
            "http://::1",
            "http://999.1.1.1",
            "http://user%40proxy",
            "http://user:pass@proxy",
            "https://proxy#token",
        ] {
            let profile = format!("network.mode = 'proxy'\nnetwork.url = '{url}'");
            let message = Config::parse(&profile).unwrap_err();
            assert!(!message.contains(url));
        }
    }

    #[test]
    fn proxy_errors_do_not_expose_the_endpoint() {
        for input in [
            "network.url = 'http://user:password@localhost'",
            "network.url = 'http://user:password@localhost",
            "schema = 'http://user:password@localhost'",
        ] {
            let message = Config::parse(input).unwrap_err();
            assert!(!message.contains("password"));
            assert!(!message.contains("localhost"));
        }
    }
}
