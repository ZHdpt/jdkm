//! Correlate physical installations with local product registrations.
//! The strongest conclusion in M1 is "candidate". No local evidence grants ownership.
use crate::Diagnostic;
use crate::config::{Config, Uniqueness};
use crate::discovery::{self, Home};
use crate::host::{Host, Registration};
use crate::paths::{link_target, same_path};
use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(Debug, Serialize)]
pub struct Jdk {
    pub vendor: String,
    pub major: u32,
    pub version: String,
    pub runtime_version: Option<String>,
    pub architecture: String,
    pub home: PathBuf,
    pub alias: PathBuf,
    pub alias_valid: bool,
    pub registration: Option<Registration>,
    pub status: String,
    pub managed: bool,
}

pub fn roots(files: &Path) -> [(String, PathBuf); 2] {
    [
        ("oracle".into(), files.join("Java")),
        ("temurin".into(), files.join("Eclipse Adoptium")),
    ]
}

impl Registration {
    // Other uninstall keys may use similar display names. Require a complete
    // Windows Installer product code before suggesting a registration match.
    fn has_product_code(&self) -> bool {
        self.product_code
            .strip_prefix('{')
            .and_then(|value| value.strip_suffix('}'))
            .is_some_and(|guid| {
                guid.len() == 36
                    && guid.bytes().enumerate().all(|(i, byte)| {
                        if matches!(i, 8 | 13 | 18 | 23) {
                            byte == b'-'
                        } else {
                            byte.is_ascii_hexdigit()
                        }
                    })
            })
    }

    // Use the same vendor-specific mapping for adoption and update previews.
    fn matches_release(&self, jdk: &Home) -> bool {
        let label = match (jdk.vendor.as_str(), self.publisher.as_str()) {
            ("oracle", "Oracle Corporation") => self
                .display_name
                .strip_prefix("Java(TM) SE Development Kit ")
                .and_then(|s| s.strip_suffix(" (64-bit)")),
            ("temurin", "Eclipse Adoptium") => self
                .display_name
                .strip_prefix("Eclipse Temurin JDK with Hotspot ")
                .and_then(|s| s.strip_suffix(" (x64)")),
            _ => None,
        };
        let Some(display) = label.and_then(|v| discovery::java_version(v).ok()) else {
            return false;
        };
        let Ok(actual) = discovery::java_version(&jdk.version) else {
            return false;
        };
        let Some(packaged) = crate::catalog::package_version(&self.version, jdk.major) else {
            return false;
        };
        let runtime = match jdk.runtime_version.as_deref() {
            Some(v) => match discovery::java_version(v) {
                Ok(parsed) if display.agrees_with(parsed) => parsed,
                _ => return false,
            },
            None => actual,
        };
        let observed = discovery::JavaVersion {
            build: runtime.build.or(display.build),
            ..runtime
        };
        self.has_product_code()
            && display.agrees_with(actual)
            && crate::catalog::matches_package(&jdk.vendor, observed, packaged)
    }
}

pub fn inspect(config: &Config, host: &Host, warnings: &mut Vec<Diagnostic>) -> Vec<Jdk> {
    let homes = discovery::scan(
        &roots(&host.program_files),
        &config.links.vendor_directory,
        warnings,
    );
    let mut jdks = Vec::new();
    for home in &homes {
        let alias = home
            .home
            .parent()
            .expect("discovery returns children of a root")
            .join(&config.links.vendor_directory)
            .join(
                config
                    .links
                    .major_pattern
                    .replace("{major}", &home.major.to_string()),
            );
        let alias_valid = link_target(&alias)
            .is_some_and(|t| home.home.canonicalize().is_ok_and(|p| same_path(&t, &p)));
        if !alias_valid {
            warnings.push(Diagnostic::warning(
                "alias.invalid",
                format!(
                    "{} is missing, is not a link, or does not resolve to {}.",
                    alias.display(),
                    home.home.display()
                ),
            ));
        }

        let matches: Vec<_> = host
            .registrations
            .iter()
            .filter(|p| same_path(&p.location, &home.home))
            .collect();
        let duplicate = homes.iter().any(|other| {
            other.major == home.major
                && other.home != home.home
                && (config.distribution.uniqueness == Uniqueness::Major
                    || other.vendor == home.vendor)
        });
        let alias_collision = home.home.file_name().is_some_and(|name| {
            name.eq_ignore_ascii_case(&config.links.vendor_directory)
                || name.eq_ignore_ascii_case("latest")
        });
        let (status, reason) = if alias_collision {
            (
                "conflict",
                Some("The alias directory is a physical JDK home"),
            )
        } else if duplicate {
            (
                "conflict",
                Some("More than one installation matches the configured uniqueness key"),
            )
        } else if !config.distribution.allowed.contains(&home.vendor) {
            ("excluded", None)
        } else {
            match matches.as_slice() {
                [] => (
                    "unregistered",
                    Some("No matching Windows product registration"),
                ),
                [reg] if reg.matches_release(home) => ("candidate", None),
                [_] => (
                    "conflict",
                    Some("Package identity disagrees with release metadata"),
                ),
                _ => (
                    "conflict",
                    Some("More than one product registration for the same home"),
                ),
            }
        };
        if let Some(reason) = reason {
            warnings.push(Diagnostic::warning(
                "inventory.registration",
                format!("{reason}: {}", home.home.display()),
            ));
        }
        jdks.push(Jdk {
            vendor: home.vendor.clone(),
            major: home.major,
            version: home.version.clone(),
            runtime_version: home.runtime_version.clone(),
            architecture: home.architecture.clone(),
            home: home.home.clone(),
            alias,
            alias_valid,
            registration: match matches.as_slice() {
                [reg] => Some((*reg).clone()),
                _ => None,
            },
            status: status.into(),
            managed: false,
        });
    }
    for reg in &host.registrations {
        if !homes.iter().any(|jdk| same_path(&jdk.home, &reg.location)) {
            warnings.push(Diagnostic::warning(
                "inventory.unmatched_product",
                format!(
                    "No verified JDK in the vendor roots for {} at {}",
                    reg.display_name,
                    reg.location.display()
                ),
            ));
        }
    }
    jdks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinct_runtime_builds_are_not_the_same_registration() {
        let mut home = Home {
            vendor: "temurin".into(),
            major: 17,
            version: "17.0.20.1".into(),
            runtime_version: Some("17.0.20.1+1".into()),
            architecture: "x64".into(),
            home: "jdk17".into(),
        };
        let mut registration = Registration {
            product_code: "{00000000-0000-0000-0000-000000000017}".into(),
            display_name: "Eclipse Temurin JDK with Hotspot 17.0.20.1+1 (x64)".into(),
            version: "17.0.20.101".into(),
            publisher: "Eclipse Adoptium".into(),
            location: home.home.clone(),
        };
        assert!(registration.matches_release(&home));
        home.runtime_version = Some("17.0.20.1+2".into());
        assert!(!registration.matches_release(&home));
        home.runtime_version = None;
        assert!(registration.matches_release(&home));
        registration.version = "17.0.20.102".into();
        assert!(!registration.matches_release(&home));
        registration.version = "17.0.20.101+5".into();
        assert!(!registration.matches_release(&home));
    }

    #[test]
    fn alias_directory_cannot_hide_a_physical_jdk() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("Java/stable");
        std::fs::create_dir_all(home.join("bin")).unwrap();
        std::fs::write(
            home.join("release"),
            "IMPLEMENTOR=Oracle Corporation\nJAVA_VERSION=21\nOS_ARCH=x64",
        )
        .unwrap();
        for name in ["java.exe", "javac.exe"] {
            std::fs::write(home.join("bin").join(name), []).unwrap();
        }
        let host = Host {
            program_files: root.path().into(),
            ..Host::default()
        };
        let mut config = Config::default();
        config.links.vendor_directory = "stable".into();
        let jdks = inspect(&config, &host, &mut Vec::new());
        assert_eq!(jdks.len(), 1);
        assert_eq!(jdks[0].status, "conflict");
    }
}
