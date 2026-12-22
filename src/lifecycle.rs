//! Vendor maintenance and GA status, independent of WinGet offers and licensing.
//! Fetch the index once, then check Windows assets only for the majors requested.
use crate::{config::Network, discovery::java_version, transport::get_json};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

mod roadmap;

const ORACLE: &str = "https://java.oraclecloud.com/javaVersions?isSupportedVersion=true";
const ADOPTIUM: &str = "https://api.adoptium.net/v3/info/available_releases";

#[derive(Clone, Debug, Serialize)]
pub struct Line {
    pub lts: bool,
    pub latest: String,
    pub source: String,
    pub review_by: Option<u64>,
    /// Vendor metadata only. A license name grants no entitlement or approval.
    pub license: Option<String>,
}

/// A missing feed or contradictory evidence is an error, never an EOL date.
pub(crate) enum Status {
    Supported(Line),
    Ended(u64),
}

pub struct Feed {
    index: Index,
    network: Network,
    now: u64,
}

enum Index {
    Oracle(BTreeMap<u32, OracleVersion>),
    Temurin(Adoptium),
}

impl Feed {
    pub fn fetch(vendor: &str, network: &Network, now: u64) -> Result<Self, String> {
        let index = match vendor {
            "oracle" => Index::Oracle(oracle_index(get_json(ORACLE, network)?)?),
            "temurin" => Index::Temurin(adoptium_index(
                get_json(ADOPTIUM, network)?,
                &crate::transport::temurin_roadmap(network)?,
            )?),
            _ => return Err("Unknown lifecycle provider".into()),
        };
        Ok(Self {
            index,
            network: network.clone(),
            now,
        })
    }

    pub fn majors(&self) -> Vec<u32> {
        match &self.index {
            Index::Oracle(rows) => rows.keys().copied().collect(),
            Index::Temurin(info) => info
                .available_releases
                .iter()
                .copied()
                .filter(|n| {
                    info.available_lts_releases.contains(n)
                        || *n == info.most_recent_feature_release
                })
                .collect(),
        }
    }

    pub fn line(&self, major: u32) -> Result<Line, String> {
        self.resolve(major, |url| get_json(url, &self.network))
    }

    pub(crate) fn status(&self, major: u32) -> Result<Status, String> {
        self.status_with(major, |url| get_json(url, &self.network))
    }

    /// This evidence is deliberately independent of the set of available
    /// installers. A missing package or superseding release cannot prove EOL.
    pub(crate) fn confirmed_eol(&self, major: u32) -> Result<Option<u64>, String> {
        self.eol_with(major, |url| get_json(url, &self.network))
    }

    fn eol_with(
        &self,
        major: u32,
        read: impl Fn(&str) -> Result<Value, String>,
    ) -> Result<Option<u64>, String> {
        match &self.index {
            Index::Oracle(rows) => {
                if let Some(row) = rows.get(&major) {
                    if !row.is_supported_version || utc(&row.end_of_support_life_date)? <= self.now
                    {
                        return Err("Oracle support flag and dates disagree".into());
                    }
                    return Ok(None);
                }
                let url = format!("https://java.oraclecloud.com/javaVersions?jdkVersion={major}");
                let exact = oracle_index(read(&url)?)?;
                if let Some(row) = exact.get(&major)
                    && !row.is_supported_version
                    && !row.is_lts
                    && !row.latest_release_version.split('-').any(|s| s == "LTS")
                    && java_version(&row.latest_release_version)
                        .is_ok_and(|v| v.release[0] == major)
                {
                    let expiry = utc(&row.end_of_support_life_date)?;
                    if expiry <= self.now {
                        return Ok(Some(expiry));
                    }
                }
                Err("Oracle non-LTS support for this major is unknown or contradictory".into())
            }
            Index::Temurin(info) => {
                // The reviewed roadmap supplies no precise UTC timestamp.
                Ok(matches!(info.reviewed(major, self.now)?, Support::Eol).then_some(self.now))
            }
        }
    }

    fn resolve(
        &self,
        major: u32,
        read: impl Fn(&str) -> Result<Value, String>,
    ) -> Result<Line, String> {
        match self.status_with(major, read)? {
            Status::Supported(line) => Ok(line),
            Status::Ended(_) => {
                Err("Vendor explicitly reports end of support (EOSL) for this major".into())
            }
        }
    }

    fn status_with(
        &self,
        major: u32,
        read: impl Fn(&str) -> Result<Value, String>,
    ) -> Result<Status, String> {
        match &self.index {
            Index::Oracle(rows) => {
                let Some(version) = rows.get(&major) else {
                    return self
                        .eol_with(major, read)?
                        .map(Status::Ended)
                        .ok_or_else(|| {
                            "Oracle support for this major is unknown or contradictory".into()
                        });
                };
                let expiry = utc(&version.end_of_support_life_date)?;
                if !version.is_supported_version || self.now >= expiry {
                    return Err(
                        "Oracle support flag and dates do not establish active support".into(),
                    );
                }
                // A new line may appear before the old flag changes. Hold the
                // superseded non-LTS without treating that overlap as EOL.
                if !version.is_lts
                    && rows
                        .iter()
                        .any(|(&n, v)| n > major && v.is_supported_version)
                {
                    return Err("A newer Oracle major supersedes this non-LTS line".into());
                }
                let url = format!(
                    "https://java.oraclecloud.com/currentJavaReleases/{major}?osFamily=windows&architecture=x64&artifactType=JDK"
                );
                let data = read(&url)?;
                oracle_line(version, major, self.now, expiry, data, url).map(Status::Supported)
            }
            Index::Temurin(info) => {
                let Support::Maintained { lts, review_by } = info.reviewed(major, self.now)? else {
                    return Ok(Status::Ended(self.now));
                };
                let url = format!(
                    "https://api.adoptium.net/v3/assets/latest/{major}/hotspot?architecture=x64&image_type=jdk&os=windows&vendor=eclipse"
                );
                let data = read(&url)?;
                temurin_line(major, lts, self.now, review_by, data, url).map(Status::Supported)
            }
        }
    }
}

// https://docs.oracle.com/en-us/iaas/jms/doc/public-api-oracle-java-releases.html
#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct OracleVersion {
    jdk_version: String,
    is_supported_version: bool,
    is_lts: bool,
    latest_release_version: String,
    end_of_support_life_date: String,
}

fn oracle_index(mut data: Value) -> Result<BTreeMap<u32, OracleVersion>, String> {
    let items: Vec<OracleVersion> = serde_json::from_value(
        data.get_mut("items")
            .ok_or("Missing Oracle version index")?
            .take(),
    )
    .map_err(|_| "Invalid Oracle version index")?;
    let mut rows = BTreeMap::new();
    for item in items {
        // Oracle also publishes special product lines, for example 8-perf.
        let Ok(major) = item.jdk_version.parse::<u32>() else {
            continue;
        };
        if item.jdk_version != major.to_string() || rows.insert(major, item).is_some() {
            return Err("Ambiguous Oracle version index".into());
        }
    }
    if rows.is_empty() {
        return Err("No Oracle version evidence".into());
    }
    Ok(rows)
}

fn oracle_line(
    expected: &OracleVersion,
    major: u32,
    now: u64,
    expiry: u64,
    mut data: Value,
    source: String,
) -> Result<Line, String> {
    let details: OracleVersion = serde_json::from_value(
        data.get_mut("jdkDetails")
            .ok_or("Missing Oracle JDK details")?
            .take(),
    )
    .map_err(|_| "Invalid Oracle JDK details")?;
    if &details != expected
        || data["securityStatus"] != "UP_TO_DATE"
        || data["releaseVersion"] != expected.latest_release_version
        || !matches!(
            data["releaseType"].as_str(),
            Some("FEATURE" | "CPU" | "PATCH_RELEASE")
        )
    {
        return Err("Oracle release and support evidence disagree or are incomplete".into());
    }
    if utc(data["releaseDate"]
        .as_str()
        .ok_or("Missing Oracle release date")?)?
        > now
    {
        return Err("Oracle release date is in the future".into());
    }
    if !data["artifacts"].as_array().is_some_and(|items| {
        items.iter().any(|a| {
            a["architecture"] == "x64"
                && a["osFamily"] == "windows"
                && a["artifactType"] == "JDK"
                && matches!(a["packageType"].as_str(), Some("msi" | "exe"))
        })
    }) {
        return Err("No Oracle Windows x64 JDK installer evidence".into());
    }
    let latest = data["releaseFullVersion"]
        .as_str()
        .and_then(|v| v.strip_prefix("jdk-"))
        .ok_or("Invalid Oracle runtime version")?;
    let full = java_version(latest)?;
    if full.release[0] != major
        || full.build.is_none()
        || (!expected.is_lts && latest.split('-').any(|s| s == "LTS"))
        || !full.agrees_with(java_version(&expected.latest_release_version)?)
    {
        return Err("Oracle runtime does not match the requested release".into());
    }
    let license = data["licenseDetails"]["licenseType"]
        .as_str()
        .filter(|s| matches!(*s, "NFTC" | "OTN"))
        .map(str::to_owned);
    Ok(Line {
        lts: expected.is_lts,
        latest: latest.into(),
        source,
        review_by: Some(expiry),
        license,
    })
}

#[derive(Deserialize)]
struct Adoptium {
    available_releases: BTreeSet<u32>,
    available_lts_releases: BTreeSet<u32>,
    most_recent_lts: u32,
    most_recent_feature_release: u32,
    #[serde(skip)]
    windows: BTreeMap<u32, roadmap::Window>,
}

fn adoptium_index(data: Value, table: &str) -> Result<Adoptium, String> {
    let mut info: Adoptium =
        serde_json::from_value(data).map_err(|_| "Invalid Adoptium release index")?;
    if info.available_releases.last() != Some(&info.most_recent_feature_release)
        || info.available_lts_releases.last() != Some(&info.most_recent_lts)
        || !info
            .available_lts_releases
            .is_subset(&info.available_releases)
    {
        return Err("Contradictory Adoptium GA and LTS information".into());
    }
    info.windows = roadmap::parse(table)?;
    Ok(info)
}

enum Support {
    Maintained { lts: bool, review_by: u64 },
    Eol,
}

impl Adoptium {
    fn reviewed(&self, major: u32, now: u64) -> Result<Support, String> {
        let window = self
            .windows
            .get(&major)
            .ok_or("Unknown Temurin support window")?;
        if !self.available_releases.contains(&major)
            || self.available_lts_releases.contains(&major) != window.lts
            || (!window.lts && crate::policy::known_lts(major))
            || now < window.first
        {
            return Err("Adoptium GA or LTS evidence is incomplete or contradictory".into());
        }
        let superseded = major < self.most_recent_feature_release;
        if window.ended && !window.lts && superseded && now >= window.end {
            return Ok(Support::Eol);
        }
        if !window.lts && superseded {
            return Err("A newer Temurin major supersedes this non-LTS line".into());
        }
        // Dates have month precision. Stop relying on the promise at the
        // start of its last month. Expiry alone never authorizes retirement.
        if window.ended || now >= window.end {
            return Err("The Temurin roadmap does not establish active support".into());
        }
        Ok(Support::Maintained {
            lts: window.lts,
            review_by: window.end,
        })
    }
}

/// Both the vendor asset and the pinned WinGet installer must identify
/// the Windows x64 HotSpot JDK for the exact release tag.
pub(crate) fn temurin_asset<'a>(major: u32, tag: &'a str, filename: &str) -> Option<&'a str> {
    let (release, suffix) = if major == 8 {
        let release = tag.strip_prefix("jdk")?;
        let (_, build) = release.strip_prefix("8u")?.split_once("-b")?;
        if build.is_empty() {
            return None;
        }
        (release, release.replace("-b", "b"))
    } else {
        let release = tag.strip_prefix("jdk-")?;
        let (_, build) = release.split_once('+')?;
        if build.is_empty() || !build.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        (release, release.replace('+', "_"))
    };
    let version = java_version(release).ok()?;
    (version.release[0] == major
        && filename == format!("OpenJDK{major}U-jdk_x64_windows_hotspot_{suffix}.msi"))
    .then_some(release)
}

fn temurin_line(
    major: u32,
    lts: bool,
    now: u64,
    review_by: u64,
    data: Value,
    source: String,
) -> Result<Line, String> {
    let Some([item]) = data.as_array().map(Vec::as_slice) else {
        return Err("Expected one Temurin Windows x64 JDK release".into());
    };
    let binary = &item["binary"];
    if item["vendor"] != "eclipse"
        || binary["architecture"] != "x64"
        || binary["os"] != "windows"
        || binary["image_type"] != "jdk"
        || binary["jvm_impl"] != "hotspot"
        || binary["project"] != "jdk"
    {
        return Err("No matching Temurin Windows x64 HotSpot JDK installer".into());
    }
    if utc(binary["updated_at"]
        .as_str()
        .ok_or("Missing Temurin asset date")?)?
        > now
    {
        return Err("Temurin asset timestamp is in the future".into());
    }
    let version = &item["version"];
    let latest = version["openjdk_version"]
        .as_str()
        .ok_or("Missing Temurin runtime")?;
    let parsed = java_version(latest)?;
    let tag = item["release_name"]
        .as_str()
        .and_then(|s| temurin_asset(major, s, binary["installer"]["name"].as_str()?))
        .ok_or("Missing or inconsistent Temurin GA tag and installer")?;
    if parsed.release[0] != major
        || parsed.build.is_none()
        || parsed != java_version(tag)?
        || version["major"] != major
        || version["build"].as_u64() != parsed.build.map(u64::from)
        || (latest.split('-').any(|s| s == "LTS") && !lts)
    {
        return Err("Temurin asset and release identity disagree".into());
    }
    Ok(Line {
        lts,
        latest: latest.into(),
        source,
        review_by: Some(review_by),
        license: None,
    })
}

// Both APIs publish UTC RFC 3339 timestamps. Reuse the TOML parser's checked
// calendar and time fields, independent of host locale and DST.
fn utc(raw: &str) -> Result<u64, String> {
    use toml::value::{Datetime, Offset};
    let Ok(Datetime {
        date: Some(date),
        time: Some(time),
        offset: Some(Offset::Z),
    }) = raw.parse::<Datetime>()
    else {
        return Err("Invalid vendor UTC date".into());
    };
    if date.year < 1970 || time.second > 59 {
        return Err("Unsupported vendor UTC date".into());
    }
    let leap = |year: u16| {
        year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400))
    };
    let months = [
        31,
        28 + u64::from(leap(date.year)),
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    let days = (1970..date.year)
        .map(|y| 365 + u64::from(leap(y)))
        .sum::<u64>()
        + months[..usize::from(date.month - 1)].iter().sum::<u64>()
        + u64::from(date.day - 1);
    Ok(days * 86400
        + u64::from(time.hour) * 3600
        + u64::from(time.minute) * 60
        + u64::from(time.second))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const REVIEWED: u64 = 1_797_724_800;
    const REVIEW_BY: u64 = 1_803_859_200;
    const TABLE: &str = include_str!("../tests/fixtures/lifecycle/support.adoc");

    // Reduced vendor responses. Omit URLs, shell commands and unrelated artifacts.
    fn oracle() -> (Feed, Value) {
        let mut data: Value =
            serde_json::from_str(include_str!("../tests/fixtures/lifecycle/oracle.json")).unwrap();
        let index = Index::Oracle(oracle_index(data["versions"].take()).unwrap());
        (
            Feed {
                index,
                network: Network::default(),
                now: REVIEWED,
            },
            data,
        )
    }

    fn temurin() -> (Feed, Value) {
        let mut data: Value =
            serde_json::from_str(include_str!("../tests/fixtures/lifecycle/temurin.json")).unwrap();
        let index = Index::Temurin(adoptium_index(data["index"].take(), TABLE).unwrap());
        (
            Feed {
                index,
                network: Network::default(),
                now: REVIEWED,
            },
            data,
        )
    }

    #[test]
    fn oracle_requires_matching_active_ga_and_windows_assets() {
        let (mut feed, data) = oracle();
        let line = feed
            .resolve(21, |url| {
                assert!(url.ends_with("/21?osFamily=windows&architecture=x64&artifactType=JDK"));
                Ok(data["current"].clone())
            })
            .unwrap();
        assert!(line.lts);
        assert_eq!(line.latest, "21.0.13.1+4-LTS-22");
        assert_eq!(line.license.as_deref(), Some("OTN"));
        for (pointer, invalid) in [
            ("/jdkDetails/isLts", json!(false)),
            ("/releaseFullVersion", json!("jdk-21-ea+9")),
            ("/releaseVersion", json!("21.0.2")),
            ("/releaseDate", json!("2030-11-17T00:00:00.000Z")),
            ("/securityStatus", json!("UPDATE_REQUIRED")),
            ("/artifacts/0/architecture", json!("aarch64")),
            ("/artifacts", Value::Null),
        ] {
            let mut current = data["current"].clone();
            *current.pointer_mut(pointer).unwrap() = invalid;
            assert!(
                feed.resolve(21, |_| Ok(current.clone())).is_err(),
                "{pointer}"
            );
        }
        feed.now = line.review_by.unwrap();
        assert!(feed.resolve(21, |_| panic!("expired line")).is_err());
    }

    #[test]
    fn missing_oracle_data_is_distinct_from_explicit_eol() {
        let (feed, data) = oracle();
        assert!(
            feed.resolve(26, |url| {
                assert!(url.ends_with("?jdkVersion=26"));
                Ok(data["eosl"].clone())
            })
            .unwrap_err()
            .contains("explicitly")
        );
        assert!(
            feed.resolve(28, |_| Ok(data["eosl"].clone()))
                .unwrap_err()
                .contains("unknown")
        );
        let mut conflicting = data["eosl"].clone();
        conflicting["items"][0]["latestReleaseVersion"] = json!("25.0.2");
        assert!(
            feed.resolve(26, |_| Ok(conflicting.clone()))
                .unwrap_err()
                .contains("unknown")
        );
        assert!(
            feed.resolve(26, |_| Err("Source offline".into()))
                .unwrap_err()
                .contains("offline")
        );
        for value in [json!([]), json!(42), Value::Null, json!({"items":[]})] {
            assert!(oracle_index(value.clone()).is_err());
            assert!(feed.resolve(21, |_| Ok(value.clone())).is_err());
        }
    }

    #[test]
    fn only_a_matching_non_lts_negative_can_supply_an_oracle_retirement_date() {
        let (feed, data) = oracle();
        assert_eq!(feed.confirmed_eol(21), Ok(None));
        assert_eq!(
            feed.eol_with(26, |_| Ok(data["eosl"].clone())),
            Ok(Some(utc("2026-09-17T23:59:59Z").unwrap()))
        );
        for (field, value) in [
            ("isSupportedVersion", json!(true)),
            ("isLts", json!(true)),
            ("jdkVersion", json!("24")),
            ("endOfSupportLifeDate", json!("2027-03-03T00:00:00Z")),
            ("latestReleaseVersion", json!("26-ea")),
            ("latestReleaseVersion", json!("26+7-LTS")),
        ] {
            let mut row = data["eosl"].clone();
            row["items"][0][field] = value;
            assert!(feed.eol_with(26, |_| Ok(row.clone())).is_err(), "{field}");
        }
        assert!(feed.eol_with(26, |_| Err("offline".into())).is_err());
    }

    #[test]
    fn temurin_requires_a_current_roadmap_and_matching_archive_and_ga_information() {
        let (mut feed, _) = temurin();
        assert_eq!(feed.confirmed_eol(26), Ok(Some(REVIEWED)));
        assert_eq!(feed.confirmed_eol(25), Ok(None));
        assert_eq!(feed.confirmed_eol(27), Ok(None));
        assert!(feed.confirmed_eol(28).is_err());
        feed.now = utc("2026-08-01T00:00:00Z").unwrap();
        assert!(feed.confirmed_eol(26).is_err());
        feed.now = REVIEWED;
        let Index::Temurin(info) = &mut feed.index else {
            unreachable!()
        };
        info.available_releases.remove(&26);
        info.available_lts_releases.insert(24);
        assert!(feed.confirmed_eol(26).is_err());
        assert!(feed.confirmed_eol(24).is_err());
    }

    #[test]
    fn temurin_uses_ga_and_reviewed_support_not_archives_or_early_access() {
        let (mut feed, data) = temurin();
        assert_eq!(feed.majors(), [8, 11, 17, 21, 25, 27]);
        let legacy = feed.resolve(8, |_| Ok(data["legacy"].clone())).unwrap();
        assert_eq!(legacy.latest, "1.8.0_514-b01");
        let modern = feed.resolve(21, |_| Ok(data["assets"].clone())).unwrap();
        assert_eq!(modern.latest, "21.0.13.1+2-LTS");
        assert_eq!(modern.review_by, Some(utc("2031-09-01T00:00:00Z").unwrap()));
        let no_assets = |_: &str| panic!("cannot query an unverified major");
        assert!(feed.resolve(26, no_assets).unwrap_err().contains("EOSL"));
        assert!(feed.resolve(28, no_assets).unwrap_err().contains("Unknown"));
        feed.now = REVIEW_BY;
        assert!(feed.resolve(27, no_assets).is_err());
        assert!(feed.resolve(8, |_| Ok(data["legacy"].clone())).is_ok());
        assert_eq!(feed.confirmed_eol(26), Ok(Some(REVIEW_BY)));
        feed.now = modern.review_by.unwrap();
        assert!(feed.resolve(21, no_assets).is_err());
        assert!(feed.confirmed_eol(21).is_err());
    }

    #[test]
    fn future_ga_and_lts_lines_follow_live_vendor_evidence() {
        let (mut feed, _) = temurin();
        let Index::Temurin(info) = &mut feed.index else {
            unreachable!()
        };
        info.available_releases.extend([28, 29]);
        info.most_recent_feature_release = 28;
        info.windows = roadmap::parse(
            &TABLE
                .replace("Java 27", "Java 28")
                .replace("Java 25", "Java 29"),
        )
        .unwrap();
        assert!(matches!(
            info.reviewed(28, REVIEWED),
            Ok(Support::Maintained { lts: false, .. })
        ));
        assert!(info.reviewed(29, REVIEWED).is_err());
        info.available_lts_releases.insert(29);
        info.most_recent_feature_release = 29;
        assert!(matches!(
            info.reviewed(29, REVIEWED),
            Ok(Support::Maintained { lts: true, .. })
        ));
        assert!(info.reviewed(28, REVIEW_BY).is_err());
        info.windows.get_mut(&29).unwrap().ended = true;
        assert!(info.reviewed(29, REVIEW_BY).is_err());
    }

    #[test]
    fn supersession_blocks_non_lts_without_implying_end_of_support() {
        let (mut oracle, _) = oracle();
        let Index::Oracle(rows) = &mut oracle.index else {
            unreachable!()
        };
        for major in [27, 28] {
            rows.insert(
                major,
                OracleVersion {
                    jdk_version: major.to_string(),
                    is_lts: false,
                    is_supported_version: true,
                    latest_release_version: major.to_string(),
                    end_of_support_life_date: "2027-03-15T23:59:59Z".into(),
                },
            );
        }
        let (mut temurin, _) = temurin();
        let Index::Temurin(info) = &mut temurin.index else {
            unreachable!()
        };
        info.available_releases.insert(28);
        info.most_recent_feature_release = 28;
        for feed in [oracle, temurin] {
            let reason = feed
                .resolve(27, |_| panic!("no asset check for superseded lines"))
                .unwrap_err();
            assert!(reason.contains("supersede"));
            assert!(!reason.contains("EOSL"));
        }
    }

    #[test]
    fn temurin_rejects_conflicting_or_incomplete_assets() {
        let (feed, data) = temurin();
        for (pointer, invalid) in [
            ("/0/version/build", json!(4)),
            ("/0/binary/os", json!("linux")),
            ("/0/binary/image_type", json!("jre")),
            ("/0/binary/updated_at", json!("2030-01-01T00:00:00Z")),
            ("/0/release_name", json!("jdk-21-ea+1")),
            (
                "/0/binary/installer/name",
                json!("OpenJDK21U-jdk_x64_windows_hotspot_21.0.13.1_1.msi"),
            ),
            (
                "/0/binary/installer/name",
                json!("OpenJDK21U-jre_x64_windows_hotspot_21.0.13.1_2.msi"),
            ),
            ("/0/binary/installer", Value::Null),
        ] {
            let mut assets = data["assets"].clone();
            *assets.pointer_mut(pointer).unwrap() = invalid;
            assert!(
                feed.resolve(21, |_| Ok(assets.clone())).is_err(),
                "{pointer}"
            );
        }
    }

    #[test]
    fn utc_dates_are_checked_at_second_precision() {
        assert_eq!(utc("2026-12-20T00:00:00Z"), Ok(REVIEWED));
        assert_eq!(utc("2027-03-01T00:00:00.000Z"), Ok(REVIEW_BY));
        assert_eq!(utc("2024-02-29T12:34:56Z"), Ok(1_709_210_096));
        for bad in [
            "2026-11-17",
            "2026-02-29T00:00:00Z",
            "2026-01-01T00:00:00+08:00",
            "garbage",
        ] {
            assert!(utc(bad).is_err());
        }
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "opt-in live vendor metadata check using the system network"]
    fn live_vendor_metadata() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        for (vendor, majors) in [
            ("oracle", &[21, 25, 27][..]),
            ("temurin", &[8, 11, 17, 21, 25, 27][..]),
        ] {
            let feed = Feed::fetch(vendor, &Network::default(), now).unwrap();
            for &major in majors {
                let line = feed.line(major).unwrap();
                println!("{vendor} {major} {} {:?}", line.latest, line.license);
            }
        }
    }
}
