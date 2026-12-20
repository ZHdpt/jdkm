//! Read-only inspection of physical Windows JDK homes, also usable with portable fixtures.
//! Registry correlation and alias verification are intentionally separate from this scan.
use crate::Diagnostic;
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, Metadata};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Home {
    pub vendor: String,
    pub major: u32,
    pub version: String,
    pub runtime_version: Option<String>,
    pub architecture: String,
    pub home: PathBuf,
}

const MAX_RELEASE_BYTES: u64 = 64 * 1024;

#[cfg(windows)]
fn is_link(metadata: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    // Junctions and other reparse points must not be traversed as physical homes.
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_link(metadata: &Metadata) -> bool {
    metadata.file_type().is_symlink()
}

pub fn scan(
    roots: &[(String, PathBuf)],
    alias_dir: &str,
    diagnostics: &mut Vec<Diagnostic>,
) -> Vec<Home> {
    let mut homes = Vec::new();
    let mut seen = HashSet::new();
    for (vendor, root) in roots {
        let mut warn = |path: &Path, reason: String| {
            diagnostics.push(Diagnostic::warning(
                "inventory.discovery",
                format!("{}: {reason}", path.display()),
            ));
        };
        if !crate::paths::is_local(root) {
            warn(root, "skipped non-local root".into());
            continue;
        }
        match fs::symlink_metadata(root) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => {
                warn(root, err.to_string());
                continue;
            }
            Ok(metadata) if is_link(&metadata) || !metadata.is_dir() => {
                warn(root, "expected a physical vendor directory".into());
                continue;
            }
            Ok(_) => {}
        }
        let entries = match fs::read_dir(root) {
            Ok(entries) => entries,
            Err(err) => {
                warn(root, err.to_string());
                continue;
            }
        };
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(err) => {
                    warn(root, err.to_string());
                    continue;
                }
            };
            let name = entry.file_name();
            let path = entry.path();
            let metadata = match entry.metadata() {
                Ok(metadata) => metadata,
                Err(err) => {
                    warn(&path, err.to_string());
                    continue;
                }
            };
            if !metadata.is_dir() || is_link(&metadata) {
                continue;
            }
            // A configured alias directory may collide with a real JDK. Do not
            // let that configuration silently hide an existing installation.
            if (name.eq_ignore_ascii_case("latest") || name.eq_ignore_ascii_case(alias_dir))
                && path
                    .join("release")
                    .symlink_metadata()
                    .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
            {
                continue;
            }

            match inspect(&path, vendor) {
                Ok(home) => match path.canonicalize() {
                    Ok(identity) => {
                        if seen.insert(identity) {
                            homes.push(home);
                        }
                    }
                    Err(err) => warn(&path, err.to_string()),
                },
                Err(reason) => warn(&path, reason),
            }
        }
    }
    homes.sort_by(|a, b| (a.major, &a.vendor, &a.home).cmp(&(b.major, &b.vendor, &b.home)));
    homes
}

fn inspect(path: &Path, vendor: &str) -> Result<Home, String> {
    for name in ["release", "bin", "bin/java.exe", "bin/javac.exe"] {
        let metadata =
            fs::symlink_metadata(path.join(name)).map_err(|err| format!("{name}: {err}"))?;
        let regular = if name == "bin" {
            metadata.is_dir()
        } else {
            metadata.is_file()
        };
        if !regular || is_link(&metadata) {
            return Err(format!("unexpected file type or reparse point at {name}"));
        }
    }

    let mut contents = String::new();
    fs::File::open(path.join("release"))
        .and_then(|file| {
            file.take(MAX_RELEASE_BYTES + 1)
                .read_to_string(&mut contents)
        })
        .map_err(|err| format!("cannot read release: {err}"))?;
    if contents.len() as u64 > MAX_RELEASE_BYTES {
        return Err("release file exceeds 64 KiB".into());
    }
    parse_release(path, vendor, &contents)
}

fn parse_release(path: &Path, vendor: &str, text: &str) -> Result<Home, String> {
    let mut fields = BTreeMap::new();
    for line in text.trim_start_matches('\u{feff}').lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if !matches!(
            key,
            "IMPLEMENTOR"
                | "JAVA_VERSION"
                | "JAVA_RUNTIME_VERSION"
                | "FULL_VERSION"
                | "OS_ARCH"
                | "OS_NAME"
        ) {
            continue;
        }
        let value = value.trim();
        let value = value
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .unwrap_or(value);
        if value.is_empty() || value.contains('"') || fields.insert(key, value).is_some() {
            return Err(format!("invalid or duplicate release field {key}"));
        }
    }

    let implementor = fields
        .get("IMPLEMENTOR")
        .copied()
        .ok_or("missing IMPLEMENTOR")?;
    if !matches!(
        (vendor, implementor),
        ("oracle", "Oracle Corporation") | ("temurin", "Eclipse Adoptium")
    ) {
        return Err("unrecognized IMPLEMENTOR or vendor root mismatch".into());
    }
    if fields
        .get("OS_NAME")
        .is_some_and(|os| !os.eq_ignore_ascii_case("Windows"))
    {
        return Err("expected a Windows JDK".into());
    }
    if !matches!(
        fields.get("OS_ARCH").copied(),
        Some("amd64" | "x86_64" | "x64")
    ) {
        return Err("missing or unsupported OS_ARCH (expected x64)".into());
    }
    let version = fields
        .get("JAVA_VERSION")
        .copied()
        .ok_or("missing JAVA_VERSION")?;
    let mut evidence = java_version(version)?;
    let mut runtime_version = None;
    for key in ["JAVA_RUNTIME_VERSION", "FULL_VERSION"] {
        if let Some(&runtime) = fields.get(key) {
            let parsed = java_version(runtime)?;
            if !evidence.agrees_with(parsed) {
                return Err("Java release and runtime versions disagree".into());
            }
            if runtime_version.is_none() || (evidence.build.is_none() && parsed.build.is_some()) {
                runtime_version = Some(runtime);
            }
            evidence.build = evidence.build.or(parsed.build);
        }
    }

    Ok(Home {
        vendor: vendor.into(),
        major: evidence.release[0],
        version: version.into(),
        runtime_version: runtime_version.map(str::to_owned),
        architecture: "x64".into(),
        home: path.into(),
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct JavaVersion {
    pub release: [u32; 4],
    pub build: Option<u32>,
}

impl JavaVersion {
    pub fn agrees_with(self, other: Self) -> bool {
        self.release == other.release && self.build.zip(other.build).is_none_or(|(a, b)| a == b)
    }
}

#[cfg(test)]
fn java_release(version: &str) -> Result<[u32; 4], &'static str> {
    java_version(version).map(|v| v.release)
}

// Java build numbers can be absent from a display label. Keep them separate
// from the fourth release component and from vendor-specific MSI revisions.
pub(crate) fn java_version(version: &str) -> Result<JavaVersion, &'static str> {
    const INVALID: &str = "unsupported or malformed Java version";
    fn number(part: &str) -> Result<u32, &'static str> {
        if !part.bytes().all(|b| b.is_ascii_digit()) {
            return Err(INVALID);
        }
        part.parse().map_err(|_| INVALID)
    }

    if let Some(legacy) = version
        .strip_prefix("1.8.0_")
        .or_else(|| version.strip_prefix("8u"))
    {
        let (update, build) = if let Some((update, build)) = legacy.split_once("-b") {
            (update, Some(number(build)?))
        } else {
            (legacy, None)
        };
        return Ok(JavaVersion {
            release: [8, 0, number(update)?, 0],
            build,
        });
    }

    let (base, build) = version
        .split_once('+')
        .map_or((version, None), |(v, b)| (v, Some(b)));
    if base.contains('-') {
        return Err("early access or other pre-release Java version");
    }
    let build = if let Some(build) = build {
        let digits = if let Some((digits, metadata)) = build.split_once('-') {
            if metadata.is_empty()
                || !metadata
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
            {
                return Err(INVALID);
            }
            digits
        } else {
            build
        };
        Some(number(digits)?)
    } else {
        None
    };
    let mut components = [0; 4];
    for (index, component) in base.split('.').enumerate() {
        *components.get_mut(index).ok_or(INVALID)? = number(component)?;
    }
    if components[0] < 8 || base.starts_with('0') {
        return Err(INVALID);
    }
    Ok(JavaVersion {
        release: components,
        build,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separates_release_components_from_build_metadata() {
        assert_eq!(java_release("1.8.0_504-b01"), Ok([8, 0, 504, 0]));
        assert_eq!(java_release("8u504"), Ok([8, 0, 504, 0]));
        assert_eq!(java_release("25.0.4.1+1-LTS-5"), Ok([25, 0, 4, 1]));
        assert_eq!(java_release("27+35-2325"), Ok([27, 0, 0, 0]));
        for invalid in [
            "",
            "0",
            "1.8.0_foo",
            "1.8.0_3-b",
            "28-ea+23",
            "17..1",
            "21.0.1.2.3",
            "17+",
            "21+2\n",
            "4294967296",
        ] {
            assert!(java_release(invalid).is_err(), "{invalid}");
        }
    }

    const TEMURIN: &str = "IMPLEMENTOR=\"Eclipse Adoptium\"\r\nJAVA_VERSION=\"1.8.0_504\"\r\nOS_ARCH=\"amd64\"\r\nFULL_VERSION=\"1.8.0_504-b01\"\r\n";

    #[test]
    fn legacy_home_and_conflicting_evidence() {
        let read = |vendor: &str, text: &str| parse_release(Path::new("home"), vendor, text);
        let home = read("temurin", TEMURIN).unwrap();
        assert_eq!(home.runtime_version.as_deref(), Some("1.8.0_504-b01"));
        assert_eq!(home.architecture, "x64");
        assert!(read("oracle", TEMURIN).is_err());
        for invalid in [
            "OS_ARCH=x86",
            "JAVA_RUNTIME_VERSION=17+3",
            "JAVA_RUNTIME_VERSION=1.8.0_504-b02",
            "OS_NAME=Linux",
            "JAVA_VERSION=\"11",
        ] {
            assert!(read("temurin", &format!("{TEMURIN}{invalid}")).is_err());
        }
    }

    #[test]
    fn scans_physical_homes_only_and_reports_bad_neighbors() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("physical");
        fs::create_dir_all(path.join("bin")).unwrap();
        fs::write(path.join("bin/java.exe"), []).unwrap();
        fs::write(path.join("release"), TEMURIN).unwrap();
        let roots = [("temurin".to_string(), root.path().to_path_buf())];
        let mut warnings = Vec::new();
        assert!(scan(&roots, "stable", &mut warnings).is_empty());
        assert!(warnings[0].message.contains("javac.exe"));

        fs::write(path.join("bin/javac.exe"), []).unwrap();
        fs::create_dir(root.path().join("latest")).unwrap();
        fs::create_dir(root.path().join("stable")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&path, root.path().join("another")).unwrap();
        let mut warnings = Vec::new();
        let homes = scan(
            &[roots[0].clone(), roots[0].clone()],
            "stable",
            &mut warnings,
        );
        assert!(warnings.is_empty());
        assert_eq!(homes.len(), 1);
        assert_eq!(homes[0].major, 8);
        assert_eq!(homes[0].home, path);

        fs::write(
            path.join("release"),
            vec![b' '; MAX_RELEASE_BYTES as usize + 1],
        )
        .unwrap();
        assert!(scan(&roots, "stable", &mut warnings).is_empty());
        assert!(warnings[0].message.contains("64 KiB"));
    }
}
