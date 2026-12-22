//! Match the exact WinGet package to independent vendor evidence.
//! A package revision is never interpreted as a Java build or a physical path.
use crate::config::Config;
use crate::discovery::{JavaVersion, java_version};
use crate::inventory::Jdk;
use crate::lifecycle::{Feed, Line, Status, temurin_asset};
use crate::winget::{Offer, Winget};
use serde::Serialize;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

const DAY: u64 = 86_400;

#[derive(Clone, Debug, Serialize, serde::Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Key {
    pub major: u32,
    pub vendor: String,
}

impl Key {
    pub fn new(major: u32, vendor: &str) -> Self {
        Self {
            major,
            vendor: vendor.into(),
        }
    }

    pub fn id(&self) -> Result<String, String> {
        let n = self.major;
        match self.vendor.as_str() {
            "oracle" if n >= 17 => Ok(format!("Oracle.JDK.{n}")),
            "temurin" if n >= 8 => Ok(format!("EclipseAdoptium.Temurin.{n}.JDK")),
            _ => Err("Unverified distribution or legacy WinGet package family".into()),
        }
    }
}

/// This adapter supports the four-component MSI versions in our two families.
pub fn package_version(value: &str, major: u32) -> Option<[u32; 4]> {
    let mut parts = value.split('.');
    let mut numbers = [0; 4];
    for number in &mut numbers {
        let p = parts.next()?;
        if !p.bytes().all(|b| b.is_ascii_digit()) || p.len() > 1 && p.starts_with('0') {
            return None;
        }
        *number = p.parse().ok()?;
    }
    (parts.next().is_none() && numbers[0] == major && major >= 8).then_some(numbers)
}

/// Numeric comparison only. A Temurin MSI can encode the same patch and
/// build with two extra decimal places. Do not pass the resulting sort key
/// to WinGet or use it as evidence of a runtime version.
pub(crate) fn package_rank(vendor: &str, mut version: [u32; 4]) -> Option<[u32; 4]> {
    if vendor == "temurin" && version[3] >= 10_000 {
        let patch = version[3] / 10_000;
        let build = version[3] % 10_000;
        if patch >= 100 || build >= 100 {
            return None;
        }
        version[3] = patch * 100 + build;
    }
    Some(version)
}

fn compare(a: JavaVersion, b: JavaVersion) -> Ordering {
    a.release
        .cmp(&b.release)
        .then_with(|| match (a.build, b.build) {
            (Some(x), Some(y)) => x.cmp(&y),
            _ => Ordering::Equal,
        })
}

/// Cross-check each observed number against the runtime, never against a
/// guessed directory name. Temurin 17.0.21.1+2 was published in WinGet as
/// 17.0.21.102 and installed with MSI DisplayVersion 17.0.21.10002.
pub(crate) fn matches_package(vendor: &str, runtime: JavaVersion, package: [u32; 4]) -> bool {
    match vendor {
        "oracle" => runtime.release == package,
        "temurin" => {
            let Some(build) = runtime.build.filter(|b| *b < 100) else {
                return false;
            };
            let patch = runtime.release[3];
            runtime.release[..3] == package[..3]
                && patch < 100
                && [100, 10_000]
                    .iter()
                    .any(|scale| patch * scale + build == package[3])
        }
        _ => false,
    }
}

// Verify the runtime named by the *actual installer*, including the Temurin
// release tag. Reject unknown or contradictory packaging instead of guessing.
fn installer_release(key: &Key, url: &str, package: [u32; 4]) -> Option<String> {
    let n = key.major;
    match key.vendor.as_str() {
        "oracle" => {
            let release = url
                .strip_prefix(&format!(
                    "https://download.oracle.com/java/{n}/archive/jdk-"
                ))?
                .strip_suffix("_windows-x64_bin.msi")?;
            let java = java_version(release).ok()?;
            (matches_package(&key.vendor, java, package) && java.build.is_none())
                .then(|| release.into())
        }
        "temurin" => {
            let rest = url.strip_prefix(&format!(
                "https://github.com/adoptium/temurin{n}-binaries/releases/download/"
            ))?;
            let (tag, file) = rest.split_once('/')?;
            let tag = tag.replace("%2B", "+").replace("%2b", "+");
            let release = temurin_asset(n, &tag, file)?;
            let java = java_version(release).ok()?;
            matches_package(&key.vendor, java, package).then(|| release.into())
        }
        _ => None,
    }
}

#[cfg(test)]
mod version_tests {
    use super::*;

    #[test]
    fn package_order_is_numeric_and_scoped_to_one_major() {
        assert!(package_version("21.0.13.102", 21) > package_version("21.0.13.9", 21));
        for version in [
            "21.0.13",
            "21.0.13.1+2",
            "21.0.13.1.2",
            "21.0.13.001",
            "21.0.13.1…",
            "22.0.13.1",
            "21.0.13.+2",
        ] {
            assert!(package_version(version, 21).is_none(), "{version}");
        }
    }

    #[test]
    fn temurin_package_revision_requires_corresponding_build() {
        let package = [17, 0, 20, 101];
        let matches = |v| matches_package("temurin", java_version(v).unwrap(), package);
        assert!(matches("17.0.20.1+1"));
        for v in [
            "17.0.20.1+2",
            "17.0.20.1",
            "17.0.20+101",
            "17.0.20.4294967295+1",
        ] {
            assert!(!matches(v), "{v}");
        }
        assert!(matches_package(
            "temurin",
            java_version("1.8.0_504-b01").unwrap(),
            [8, 0, 504, 1]
        ));
    }

    #[test]
    fn package_url_and_build_must_agree() {
        let key = Key::new(21, "temurin");
        let url = "https://github.com/adoptium/temurin21-binaries/releases/download/jdk-21.0.13.1%2B2/OpenJDK21U-jdk_x64_windows_hotspot_21.0.13.1_2.msi";
        assert_eq!(
            installer_release(&key, url, [21, 0, 13, 102]).as_deref(),
            Some("21.0.13.1+2")
        );
        assert_eq!(installer_release(&key, url, [21, 0, 13, 101]), None);
        assert_eq!(
            installer_release(&key, &url.replace("x64", "x86"), [21, 0, 13, 102]),
            None
        );
        assert!(Key::new(8, "oracle").id().is_err());
        assert_eq!(
            compare(
                java_version("8u514-b10").unwrap(),
                java_version("1.8.0_514-b02").unwrap()
            ),
            Ordering::Greater
        );
    }
}

#[derive(Clone, Debug, Serialize, serde::Deserialize)]
pub struct Evidence {
    #[serde(flatten)]
    pub key: Key,
    pub id: String,
    pub available: String,
    pub runtime: String,
    pub installed: Option<String>,
    pub vendor_latest: String,
    pub catalog_lag: bool,
    pub lts: bool,
    pub license: Option<String>,
    pub source: String,
    pub observed_at: u64,
    pub review_by: Option<u64>,
    pub pinned: Option<bool>,
    pub installer_type: String,
    pub sha256: String,
    pub url: String,
}

impl Evidence {
    pub fn fresh(&self, now: u64) -> bool {
        now.checked_sub(self.observed_at)
            .is_some_and(|age| age < DAY)
            && self.review_by.is_none_or(|end| now < end)
    }

    pub fn confirm(
        key: Key,
        line: Line,
        offer: Offer,
        installed: Option<&str>,
        observed_at: u64,
    ) -> Result<Self, String> {
        let id = key.id()?;
        let version =
            package_version(&offer.version, key.major).ok_or("Unknown package version scheme")?;
        if !matches!(
            offer.installer_type.to_ascii_lowercase().as_str(),
            "msi" | "wix"
        ) || offer.sha256.len() != 64
            || !offer.sha256.bytes().all(|c| c.is_ascii_hexdigit())
        {
            return Err("Unverified installer type or SHA-256".into());
        }
        let runtime = installer_release(&key, &offer.url, version)
            .ok_or("Unverified installer or package-to-runtime mapping")?;
        let actual = java_version(&runtime)?;
        let newest = java_version(&line.latest)?;
        if newest.release[0] != key.major || compare(actual, newest) == Ordering::Greater {
            return Err("Package conflicts with the vendor's latest GA".into());
        }
        if let Some(v) = installed {
            package_version(v, key.major).ok_or("Unknown installed package version scheme")?;
        }
        let e = Self {
            key,
            id,
            available: offer.version,
            runtime,
            installed: installed.map(str::to_owned),
            vendor_latest: line.latest,
            catalog_lag: compare(actual, newest) == Ordering::Less,
            lts: line.lts,
            source: line.source,
            observed_at,
            review_by: line.review_by,
            pinned: offer.pinned,
            license: line.license,
            installer_type: offer.installer_type,
            sha256: offer.sha256,
            url: offer.url,
        };
        if !e.fresh(observed_at) {
            return Err("Vendor review expired".into());
        }
        Ok(e)
    }

    /// Check a completed operation independently of the prior registration
    /// bound to the original offer. Recovery must apply the same checks.
    pub(crate) fn verifies(&self, j: &Jdk) -> Result<bool, String> {
        let Some(reg) = &j.registration else {
            return Ok(false);
        };
        let Some(msi) = package_version(&reg.version, self.key.major) else {
            return Ok(false);
        };
        let Some(offer) = package_version(&self.available, self.key.major) else {
            return Ok(false);
        };
        let actual = java_version(j.runtime_version.as_deref().unwrap_or(&j.version))?;
        let expected = java_version(&self.runtime)?;
        Ok(j.major == self.key.major
            && j.vendor == self.key.vendor
            && j.architecture == "x64"
            && actual.agrees_with(expected)
            && (expected.build.is_none() || expected.build == actual.build)
            && matches_package(&j.vendor, actual, msi)
            && matches_package(&j.vendor, expected, offer))
    }

    pub fn patch_for(&self, j: &Jdk) -> Result<bool, String> {
        let installed = j
            .registration
            .as_ref()
            .ok_or("Missing local registration")?;
        if j.major != self.key.major
            || j.vendor != self.key.vendor
            || self.installed.as_deref() != Some(installed.version.as_str())
        {
            return Err("No unique matching installed WinGet product".into());
        }
        let before =
            package_version(&installed.version, j.major).ok_or("Unknown installed version")?;
        let after = package_version(&self.available, j.major).ok_or("Unknown offered version")?;
        let local = java_version(j.runtime_version.as_ref().unwrap_or(&j.version))?;
        if !matches_package(&j.vendor, local, before) {
            return Err("Installed package revision and runtime build cannot be verified".into());
        }
        let remote = java_version(&self.runtime)?;
        if !matches_package(&j.vendor, remote, after) {
            return Err("Offered package revision and runtime build cannot be verified".into());
        }
        let before = package_rank(&j.vendor, before).ok_or("Unknown installed revision")?;
        let after = package_rank(&j.vendor, after).ok_or("Unknown offered revision")?;
        match (after.cmp(&before), compare(remote, local)) {
            (Ordering::Less, _) | (_, Ordering::Less) => Err("Downgrade blocked".into()),
            (Ordering::Equal, Ordering::Equal) => Ok(false),
            (Ordering::Greater, Ordering::Greater) => Ok(true),
            _ => Err("Package and runtime order disagree or build evidence is missing".into()),
        }
    }
}

/// An invocation-local cache. Failure observations are diagnostics only.
#[derive(Default)]
pub struct Catalog {
    pub entries: BTreeMap<Key, Evidence>,
    /// Confirmed non-LTS EOL. Absolute Oracle end date or Temurin observation.
    pub ended: BTreeMap<Key, u64>,
    pub issues: BTreeMap<Key, String>,
    pub failures: Vec<String>,
}

impl Catalog {
    pub(crate) fn is_ended(&self, k: &Key, now: u64) -> bool {
        self.ended.get(k).is_some_and(|end| *end <= now)
            && !self.entries.contains_key(k)
            && !self.issues.contains_key(k)
    }

    pub fn get(&self, k: &Key, now: u64) -> Result<&Evidence, String> {
        if self.ended.contains_key(k) {
            return if self.is_ended(k, now) {
                Err("Vendor confirms end of support for this major".into())
            } else {
                Err("Conflicting support evidence or clock moved backwards".into())
            };
        }
        match self.entries.get(k) {
            Some(e) if e.fresh(now) => Ok(e),
            Some(_) => Err("Evidence expired or clock moved backwards".into()),
            None => Err(self
                .issues
                .get(k)
                .cloned()
                .unwrap_or_else(|| "No fresh vendor and WinGet evidence".into())),
        }
    }

    /// Only request the exact pairs needed for the invocation. Full searches
    /// and established feature tracks may also discover new vendor GA majors.
    pub fn query(
        config: &Config,
        jdks: &[Jdk],
        mut keys: BTreeSet<Key>,
        discover: &BTreeSet<String>,
        now: u64,
    ) -> Self {
        let mut result = Self::default();
        if keys.is_empty() && discover.is_empty() {
            return result;
        }
        let winget = match Winget::probe(&config.network) {
            Ok(w) => w,
            Err(e) => {
                result.failures.push(e);
                return result;
            }
        };
        for vendor in &config.distribution.allowed {
            if !discover.contains(vendor) && !keys.iter().any(|k| &k.vendor == vendor) {
                continue;
            }
            let feed = match Feed::fetch(vendor, &config.network, now) {
                Ok(f) => f,
                Err(e) => {
                    result.failures.push(format!("{vendor}: {e}"));
                    continue;
                }
            };
            if discover.contains(vendor) {
                keys.extend(feed.majors().into_iter().map(|n| Key::new(n, vendor)));
                // Supported-only discovery omits precisely the predecessors
                // whose lifecycle must be checked during an enrolled transition.
                keys.extend(
                    jdks.iter()
                        .filter(|j| j.managed && j.vendor == *vendor)
                        .map(|j| Key::new(j.major, vendor)),
                );
            }
            for k in keys.iter().filter(|k| &k.vendor == vendor) {
                let line = match feed.status(k.major) {
                    Ok(Status::Supported(line)) => line,
                    Ok(Status::Ended(end)) => {
                        result.ended.insert(k.clone(), end);
                        continue;
                    }
                    Err(reason) => {
                        result.issues.insert(k.clone(), reason);
                        continue;
                    }
                };
                let lookup = || -> Result<Evidence, String> {
                    let id = k.id()?;
                    let mut matches = jdks
                        .iter()
                        .filter(|j| j.major == k.major && j.vendor == *vendor);
                    let local = matches.next();
                    if matches.next().is_some() {
                        return Err("Ambiguous installed products".into());
                    }
                    let installed = local
                        .and_then(|j| j.registration.as_ref())
                        .map(|p| p.version.as_str());
                    let offer = winget.lookup(&id, k.major, installed)?;
                    Evidence::confirm(k.clone(), line, offer, installed, now)
                };
                match lookup() {
                    Ok(e) => {
                        result.entries.insert(k.clone(), e);
                    }
                    Err(reason) => {
                        result.issues.insert(k.clone(), reason);
                    }
                }
            }
        }
        result
    }
}
