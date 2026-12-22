//! Exact WinGet queries and single-product changes. All text interpretation
//! and process invocations stay in this adapter.
use crate::{
    catalog::{Key, matches_package, package_rank, package_version},
    config::Network,
    discovery::java_version,
};
use serde::Serialize;
mod execute;
#[cfg(windows)]
mod process;
pub use crate::packages::Outcome;
pub use execute::PackageOperation;

#[derive(Clone, Debug, Serialize)]
pub struct Offer {
    pub version: String,
    pub installer_type: String,
    pub url: String,
    pub sha256: String,
    /// None when a pin cannot be ruled out, including on an absent package.
    pub pinned: Option<bool>,
}

type Runner = Box<dyn Fn(&[&str]) -> Result<String, String> + Send + Sync>;
// Err is reserved for failures before a process started.
type Mutator = Box<dyn Fn(&[&str]) -> Result<Outcome, String> + Send + Sync>;

#[cfg(any(windows, test))]
const PIN_HELP: &[&str] = &["pin", "list", "--help"];

fn supports(help: &str, flag: &str) -> bool {
    help.split(|c: char| c.is_whitespace() || c == ',')
        .any(|s| s == flag)
}

pub struct Winget {
    run: Runner,
    mutate: Mutator,
    network: Network,
    output_locale: bool,
    pins_supported: bool,
}

impl Winget {
    pub fn probe(network: &Network) -> Result<Self, String> {
        network.validate()?;
        #[cfg(windows)]
        {
            let exe = process::executable()?;
            let reader = exe.clone();
            let mut client =
                Self::check(network, Box::new(move |args| process::run(&reader, args)))?;
            client.mutate = Box::new(move |args| process::change(&exe, args));
            Ok(client)
        }
        #[cfg(not(windows))]
        Err("Live WinGet lookup requires Windows".into())
    }

    #[cfg(any(windows, test))]
    fn check(network: &Network, run: Runner) -> Result<Self, String> {
        Self::capabilities(
            network,
            run,
            &[&["show", "--help"], &["list", "--help"], PIN_HELP],
        )
    }

    /// Native MSI removal needs pin policy even when a product is no longer
    /// available in the catalog. Query only the exact affected package IDs.
    pub(crate) fn check_pins(network: &Network, keys: &[&Key]) -> Result<(), String> {
        network.validate()?;
        if keys.is_empty() {
            return Err("No package supplied for WinGet pin verification".into());
        }
        #[cfg(windows)]
        {
            let exe = process::executable()?;
            Self::pin_queries(
                network,
                keys,
                Box::new(move |args| process::run(&exe, args)),
            )
        }
        #[cfg(not(windows))]
        Err("Live WinGet pin checks require Windows".into())
    }

    #[cfg(any(windows, test))]
    fn pin_queries(network: &Network, keys: &[&Key], run: Runner) -> Result<(), String> {
        let client = Self::capabilities(network, run, &[PIN_HELP])?;
        keys.iter().try_for_each(|key| client.ensure_unpinned(key))
    }

    #[cfg(any(windows, test))]
    fn capabilities(network: &Network, run: Runner, commands: &[&[&str]]) -> Result<Self, String> {
        let version = run(&["--version"])?;
        let version = version.trim().trim_start_matches('\u{feff}');
        let v = version.strip_prefix('v').unwrap_or("");
        // Accept stable releases by capability. Reject preview suffixes,
        // ambiguous components and unrelated data in the version response.
        if v.starts_with("0.")
            || v.split('.').count() != 3
            || !v.split('.').all(|s| {
                (s.len() == 1 || !s.starts_with('0'))
                    && s.bytes().all(|b| b.is_ascii_digit())
                    && s.parse::<u32>().is_ok()
            })
        {
            return Err("Unsupported WinGet client version".into());
        }
        let override_flag = match network.mode.as_str() {
            "proxy" => Some("--proxy"),
            "direct" => Some("--no-proxy"),
            _ => None,
        };
        if override_flag.is_some() {
            let settings = run(&["settings", "export"])?;
            let settings: serde_json::Value =
                serde_json::from_str(settings.trim_start_matches('\u{feff}'))
                    .map_err(|_| "Cannot verify WinGet proxy policy")?;
            if settings["adminSettings"]["ProxyCommandLineOptions"] != true {
                return Err("WinGet proxy override is disabled or unknown. Check ProxyCommandLineOptions administrator policy.".into());
            }
        }
        let mut output_locale = true;
        let mut pins_supported = true;
        for &cmd in commands {
            let help = match run(cmd) {
                Ok(text) => text,
                Err(_) if cmd[0] == "pin" => {
                    pins_supported = false;
                    continue;
                }
                Err(e) => return Err(e),
            };
            let has = |flag: &str| supports(&help, flag);
            let extra: &[&str] = match cmd[0] {
                "show" => &["--versions", "--version", "--architecture", "--scope"],
                "list" => &["--scope"],
                _ => &[],
            };
            if let Some(flag) = ["--id", "--exact", "--disable-interactivity", "--source"]
                .into_iter()
                .chain(extra.iter().copied())
                .chain(override_flag)
                .find(|f| !has(f))
            {
                if cmd[0] == "pin" {
                    pins_supported = false;
                    continue;
                }
                return Err(format!("WinGet {} lacks required option {flag}", cmd[0]));
            }
            output_locale &= has("--output-locale");
        }
        Ok(Self {
            run,
            mutate: Box::new(|_| Err("No authorized WinGet mutation runner".into())),
            network: network.clone(),
            output_locale,
            pins_supported,
        })
    }

    fn query(&self, cmd: &[&str], id: &str, options: &[&str]) -> Result<String, String> {
        let mut args = cmd.to_vec();
        args.extend([
            "--id",
            id,
            "--exact",
            "--source",
            "winget",
            "--disable-interactivity",
        ]);
        args.extend_from_slice(options);
        if self.output_locale {
            args.extend(["--output-locale", "en-US"])
        }
        self.route(&mut args)?;
        (self.run)(&args)
    }

    fn route<'a>(&'a self, args: &mut Vec<&'a str>) -> Result<(), String> {
        match self.network.mode.as_str() {
            "proxy" => args.extend([
                "--proxy",
                self.network.url.as_deref().ok_or("Missing proxy URL")?,
            ]),
            "direct" => args.push("--no-proxy"),
            "system" => {}
            _ => return Err("Unsupported network mode".into()),
        }
        Ok(())
    }

    pub(crate) fn ensure_unpinned(&self, key: &Key) -> Result<(), String> {
        if !self.pins_supported {
            return Err("WinGet pin checks unavailable".into());
        }
        let id = key.id()?;
        execute::unpinned(pins(&self.query(&["pin", "list"], &id, &[])?, &id))
            .map_err(|e| format!("{id}: {e}"))
    }
    pub fn lookup(&self, id: &str, major: u32, installed: Option<&str>) -> Result<Offer, String> {
        if family(id, major).is_none() {
            return Err("Unsupported WinGet JDK family".into());
        }
        let versions = self.query(&["show"], id, &["--versions"])?;
        let version = latest(&versions, id, major)?;
        let details = self.query(
            &["show"],
            id,
            &[
                "--version",
                version,
                "--scope",
                "machine",
                "--architecture",
                "x64",
            ],
        )?;
        let mut offer = installer(&details, id, major, version)?;
        if let Some(expected) = installed {
            let list = self.query(&["list"], id, &["--scope", "machine"])?;
            correlate(&list, id, major, expected, version)?;
        }
        if self.pins_supported {
            // A previously pinned package can be absent. Unknown status may
            // inform a search but never authorizes installation or upgrade.
            offer.pinned = match self.query(&["pin", "list"], id, &[]) {
                Ok(text) => pins(&text, id),
                Err(reason) if self.network.mode != "system" => return Err(reason),
                Err(_) => None,
            };
        }
        Ok(offer)
    }
}

// HRESULT values from the WinGet project's AppInstallerErrors.h.
#[cfg(any(windows, test))]
fn known_failure(code: u32) -> Option<&'static str> {
    let reason = match code {
        0x8A150002 => "rejected query options. Check client capabilities and proxy policy",
        0x8A150005 | 0x8A150077 | 0x8A15010C | 1223 | 1602 => "cancelled",
        0x8A150006 | 1603 => "installer failed",
        0x8A150008 => "download failed",
        0x8A150011 | 0x8A15002D | 0x8A15002E => "installer integrity check failed",
        0x8A150030 => "uninstaller failed",
        0x8A15000B | 0x8A15000F | 0x8A150012 | 0x8A150015 => "source unavailable",
        0x8A150010 => "no applicable installer",
        0x8A150014 => "no exact match",
        0x8A150016 => "ambiguous package match",
        0x8A15002B => "no applicable update",
        0x8A15003A => "blocked by policy. Check ProxyCommandLineOptions for network overrides",
        0x8A150041 | 0x8A150046 => "package or source agreements required",
        _ => return None,
    };
    Some(reason)
}

#[cfg(any(windows, test))]
fn failure(code: u32) -> String {
    let reason = match code {
        0x8A150109..=0x8A15010B | 3010 | 1641 => "restart required",
        0x80072EE2 | 0x800705B4 | 1460 => "request timed out",
        _ => known_failure(code).unwrap_or("command failed. Check source, network and policy"),
    };
    format!("WinGet {reason} (0x{code:08X})")
}

// Accept complete redirected English and Simplified Chinese records only.
// Reject progress, ellipses, extra channel columns and partial source errors.
fn lines(text: &str) -> impl Iterator<Item = &str> {
    text.trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

// WinGet show uses the major in the title. WinGet list uses the full MSI
// display version and architecture. Verify both against the requested family.
struct Family {
    vendor: &'static str,
    name: &'static str,
    arch: &'static str,
}

fn family(id: &str, major: u32) -> Option<Family> {
    [
        Family {
            vendor: "oracle",
            name: "Java(TM) SE Development Kit",
            arch: "(64-bit)",
        },
        Family {
            vendor: "temurin",
            name: "Eclipse Temurin JDK with Hotspot",
            arch: "(x64)",
        },
    ]
    .into_iter()
    .find(|f| Key::new(major, f.vendor).id().as_deref() == Ok(id))
}

fn found(line: Option<&str>, id: &str, major: u32) -> bool {
    let Some(f) = family(id, major) else {
        return false;
    };
    let title = line.and_then(|s| {
        s.strip_prefix("Found ")
            .or_else(|| s.strip_prefix("已找到 "))
    });
    title.is_some_and(|s| s == format!("{} {major} [{id}]", f.name))
}

fn separator(line: Option<&str>) -> bool {
    line.is_some_and(|s| s.len() >= 3 && s.bytes().all(|b| b == b'-'))
}

fn latest<'a>(text: &'a str, id: &str, major: u32) -> Result<&'a str, String> {
    let mut rows = lines(text);
    if !found(rows.next(), id, major)
        || !matches!(rows.next(), Some("Version" | "版本"))
        || !separator(rows.next())
    {
        return Err("Unrecognized or incomplete WinGet version table".into());
    }
    let vendor = family(id, major)
        .ok_or("Unsupported WinGet package family")?
        .vendor;
    let mut seen = std::collections::BTreeMap::new();
    for row in rows {
        // A canonical Oracle 17.0.N historical row can only participate in
        // ordering. The final winner must still be a complete MSI version.
        let n = package_version(row, major)
            .or_else(|| {
                if id != "Oracle.JDK.17" || major != 17 || !row.starts_with("17.0.") {
                    return None;
                }
                package_version(&format!("{row}.0"), major)
            })
            .ok_or("Invalid WinGet package version or channel")?;
        let rank = package_rank(vendor, n).ok_or("Unsupported package revision")?;
        if seen.insert(rank, row).is_some() {
            return Err("Ambiguous WinGet package version".into());
        }
    }
    seen.last_key_value()
        .map(|(_, s)| *s)
        .filter(|v| package_version(v, major).is_some())
        .ok_or_else(|| "No WinGet versions available".into())
}

fn field<'a>(line: &'a str, en: &str, zh: &str) -> Option<&'a str> {
    let (key, value) = line.split_once([':', '：'])?;
    (key == en || key == zh).then(|| value.trim())
}

fn installer(text: &str, id: &str, major: u32, version: &str) -> Result<Offer, String> {
    let mut rows = lines(text);
    if !found(rows.next(), id, major)
        || rows.next().and_then(|s| field(s, "Version", "版本")) != Some(version)
    {
        return Err("WinGet detail identity or version mismatch".into());
    }
    let oracle = id.starts_with("Oracle.");
    let publisher = if oracle {
        "Oracle Corporation"
    } else {
        "Eclipse Adoptium"
    };
    if rows.next().and_then(|s| field(s, "Publisher", "发布者")) != Some(publisher) {
        return Err("Unexpected WinGet publisher".into());
    }
    let mut section = false;
    let (mut kind, mut url, mut hash) = (None, None, None);
    for row in rows {
        if matches!(row, "Installer:" | "安装：" | "安装:") {
            if section {
                return Err("Ambiguous WinGet installer section".into());
            }
            section = true;
        } else if row.starts_with("Found ")
            || row.starts_with("已找到 ")
            || field(row, "Version", "版本").is_some()
            || field(row, "Publisher", "发布者").is_some()
            || (!section && (row.starts_with("Installer ") || row.starts_with("安装程序")))
        {
            return Err("Conflicting WinGet package details".into());
        } else if section {
            let (slot, val) = if let Some(v) = field(row, "Installer Type", "安装程序类型") {
                (&mut kind, v)
            } else if let Some(v) = field(row, "Installer Url", "安装程序 URL") {
                (&mut url, v)
            } else if let Some(v) = field(row, "Installer SHA256", "安装程序 SHA256") {
                (&mut hash, v)
            } else if field(row, "Release Date", "发布日期").is_some()
                || field(row, "Offline Distribution Supported", "支持脱机分发").is_some()
            {
                continue;
            } else {
                return Err("Unrecognized or unavailable WinGet installer".into());
            };
            if slot.replace(val).is_some() {
                return Err("Duplicate WinGet installer field".into());
            }
        }
    }
    let (Some(ty @ ("wix" | "msi")), Some(url), Some(sha256)) = (kind, url, hash) else {
        return Err("No verified x64 machine MSI in WinGet".into());
    };
    let recognized = if oracle {
        url.starts_with(&format!("https://download.oracle.com/java/{major}/"))
            && url.contains(&format!("/jdk-{major}"))
            && url.ends_with("_windows-x64_bin.msi")
    } else {
        url.starts_with(&format!(
            "https://github.com/adoptium/temurin{major}-binaries/releases/download/"
        )) && url.contains(&format!("/OpenJDK{major}U-jdk_x64_windows_hotspot_"))
            && url.ends_with(".msi")
    };
    if !recognized
        || url.contains("..")
        || !url
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b":/._-+%".contains(&b))
        || sha256.len() != 64
        || !sha256.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err("Unverified WinGet installer URL or SHA256".into());
    }
    Ok(Offer {
        version: version.into(),
        installer_type: ty.into(),
        url: url.into(),
        sha256: sha256.into(),
        pinned: None,
    })
}

fn correlate(
    text: &str,
    id: &str,
    major: u32,
    expected: &str,
    offered: &str,
) -> Result<(), String> {
    let mut rows = lines(text);
    let headings = rows
        .next()
        .unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>();
    let available = match headings.as_slice() {
        ["Name", "Id", "Version"] | ["名称", "ID", "版本"] => false,
        ["Name", "Id", "Version", "Available"] | ["名称", "ID", "版本", "可用"] => true,
        _ => return Err("Unsupported WinGet installed package table".into()),
    };
    if !separator(rows.next()) {
        return Err("Missing WinGet product table".into());
    }
    let row = rows.next().ok_or("Missing installed WinGet package")?;
    let family = family(id, major).ok_or("Unrecognized WinGet product")?;
    let label = row
        .strip_prefix(family.name)
        .and_then(|s| s.strip_prefix(' '))
        .ok_or("Unexpected installed product name")?;
    let mut fields = label.split_whitespace();
    let runtime = java_version(fields.next().ok_or("Missing installed Java version")?)?;
    let version = package_version(expected, major).ok_or("Unknown installed package version")?;
    if !matches_package(family.vendor, runtime, version)
        || fields.next() != Some(family.arch)
        || fields.next() != Some(id)
        || fields.next() != Some(expected)
    {
        return Err(
            "Installed WinGet product is ambiguous or disagrees with its registration".into(),
        );
    }
    if available && fields.next() != Some(offered) {
        return Err("WinGet list and show disagree about the available version".into());
    }
    // A longer MSI encoding can look numerically newer than the manifest.
    // Require WinGet itself to corroborate the exact proposed upgrade too.
    let next = package_version(offered, major).ok_or("Unknown offered package version")?;
    if !available
        && next < version
        && package_rank(family.vendor, next).ok_or("Unknown offered revision")?
            > package_rank(family.vendor, version).ok_or("Unknown installed revision")?
    {
        return Err("WinGet did not confirm this cross-encoding upgrade".into());
    }
    if fields.next().is_some() || rows.next().is_some() {
        return Err("Ambiguous or incomplete WinGet installed product output".into());
    }
    Ok(())
}

fn pins(text: &str, id: &str) -> Option<bool> {
    let mut rows = lines(text);
    let header = rows.next()?;
    if matches!(header, "There are no pins configured." | "没有已配置包钉。")
        && rows.next().is_none()
    {
        return Some(false);
    }
    // A pin of any kind holds this exact package. Unknown formats stay unknown.
    rows.any(|s| s.split_whitespace().any(|field| field == id))
        .then_some(true)
}

#[cfg(test)]
mod tests;
