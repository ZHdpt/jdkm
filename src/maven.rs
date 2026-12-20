//! Offline Maven toolchain discovery. XML provides evidence for adoption, never ownership.
use crate::Diagnostic;
use crate::config::Config;
use crate::inventory::Jdk;
use crate::paths::{is_local, same_home, same_path};
use roxmltree::{Document, Node, ParsingOptions};
use serde::Serialize;
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, Serialize)]
pub struct MavenReport {
    pub target: Option<PathBuf>,
    pub entries: Vec<Toolchain>,
    pub managed_count: usize,
    pub diagnostics: Vec<Diagnostic>,
    // Protect against a new shadowing entry in another scope between the
    // inventory scan and publication. Capture absence as well as content.
    #[serde(skip)]
    pub other_inputs: BTreeMap<PathBuf, Option<String>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Toolchain {
    pub scope: String,
    pub version: String,
    pub vendor: String,
    pub home: PathBuf,
    pub current: bool,
    pub runtime_version: Option<String>,
    pub status: String,
}

pub fn inspect(
    config: &Config,
    user_home: Option<&Path>,
    maven_homes: &[PathBuf],
    jdks: &[Jdk],
) -> MavenReport {
    let settings = &config.maven;
    let mut report = MavenReport::default();
    let installation = settings.home.as_ref().or_else(|| {
        let (first, others) = maven_homes.split_first()?;
        if others.iter().all(|p| same_path(first, p) || same_home(first, p)) {
            Some(first)
        } else {
            report.diagnostics.push(Diagnostic::warning(
                "maven.ambiguous_home",
                "Multiple Maven installations detected. Set maven.home to inspect installation toolchains.",
            ));
            None
        }
    });
    let mut sources = vec![
        (
            "user",
            user_home.map(|p| p.join(".m2").join("toolchains.xml")),
        ),
        (
            "installation",
            installation.map(|p| p.join("conf").join("toolchains.xml")),
        ),
    ];
    if settings.target == "file" {
        sources.push(("file", settings.path.clone()));
    }
    if settings.enabled {
        report.target = sources
            .iter()
            .find(|(scope, _)| *scope == settings.target)
            .and_then(|(_, path)| path.clone());
        if report.target.is_none() {
            report.diagnostics.push(Diagnostic::warning(
                "maven.target_unknown",
                format!(
                    "Cannot locate the selected {} toolchains file",
                    settings.target
                ),
            ));
        }
    }
    // A custom target can name a conventional file through a junction or a
    // path containing '..'. Keep the requested scope and inspect it only once.
    let mut seen: Vec<PathBuf> = Vec::new();
    for (scope, path) in sources {
        let Some(path) = path else { continue };
        if !is_local(&path) {
            report.diagnostics.push(Diagnostic::warning(
                "maven.nonlocal",
                format!("Skipped {scope} toolchains: expected an absolute local path"),
            ));
            continue;
        }
        let same_file = |p: &Path| same_path(p, &path) || same_home(p, &path);
        if seen.iter().any(|p| same_file(p)) {
            continue;
        }
        seen.push(path.clone());
        let selected = report.target.as_deref().is_some_and(same_file);
        let scope = if selected {
            settings.target.as_str()
        } else {
            scope
        };
        let text = match read_xml(&path) {
            Ok(text) => {
                if !selected {
                    match crate::store::fingerprint(text.as_bytes()) {
                        Ok(digest) => {
                            report.other_inputs.insert(path.clone(), Some(digest));
                        }
                        Err(reason) => report
                            .diagnostics
                            .push(Diagnostic::warning("maven.scope_unavailable", reason)),
                    }
                }
                text
            }
            Err(error)
                if error.kind() == io::ErrorKind::NotFound
                    && !(selected && settings.target == "file") =>
            {
                if !selected {
                    report.other_inputs.insert(path, None);
                }
                continue;
            }
            Err(error) => {
                report.diagnostics.push(Diagnostic::warning(
                    if selected {
                        "maven.read"
                    } else {
                        "maven.scope_unavailable"
                    },
                    format!("Cannot read {}: {error}", path.display()),
                ));
                continue;
            }
        };
        match parse(&text, scope) {
            Ok(mut entries) => {
                for entry in &mut entries {
                    // Never open or execute paths supplied by XML.
                    classify(entry, selected, config, jdks, &mut report.diagnostics);
                }
                report.entries.append(&mut entries);
            }
            Err(reason) => report.diagnostics.push(Diagnostic::warning(
                "maven.invalid_xml",
                format!("{}: {reason}", path.display()),
            )),
        }
    }
    check_overlaps(&mut report, &settings.java8_label, jdks);
    report
}

pub(crate) const XML_LIMIT: usize = 4 * 1024 * 1024;

pub(crate) fn read_xml(path: &Path) -> io::Result<String> {
    if !fs::metadata(path)?.is_file() {
        return Err(io::Error::other("expected a regular file"));
    }
    let mut text = String::new();
    if fs::File::open(path)?
        .take(XML_LIMIT as u64 + 1)
        .read_to_string(&mut text)?
        > XML_LIMIT
    {
        return Err(io::Error::other("toolchains file exceeds 4 MiB"));
    }
    Ok(text)
}

// Only direct children in the root namespace are Maven fields.
pub(crate) fn child<'a, 'i>(
    node: Node<'a, 'i>,
    name: &str,
) -> Result<Option<Node<'a, 'i>>, &'static str> {
    let mut children = node.children().filter(|n| {
        n.has_tag_name(name) && n.tag_name().namespace() == node.tag_name().namespace()
    });
    let first = children.next();
    if children.next().is_some() {
        return Err("ambiguous repeated toolchain field");
    }
    Ok(first)
}

pub(crate) fn value(node: Option<Node<'_, '_>>, name: &str) -> Result<String, &'static str> {
    let Some(node) = node else {
        return Ok(String::new());
    };
    let Some(field) = child(node, name)? else {
        return Ok(String::new());
    };
    if field.children().any(|n| n.is_element()) {
        return Err("expected a text toolchain field");
    }
    let text: String = field
        .children()
        .filter(|n| n.is_text())
        .filter_map(|n| n.text())
        .collect();
    Ok(text.trim().to_owned())
}

fn parse(text: &str, scope: &str) -> Result<Vec<Toolchain>, &'static str> {
    Ok(entries(&document(text)?, scope)?
        .into_iter()
        .map(|(_, entry)| entry)
        .collect())
}

pub(crate) fn document(text: &str) -> Result<Document<'_>, &'static str> {
    let options = ParsingOptions {
        allow_dtd: false,
        nodes_limit: 100_000,
        entity_resolver: None,
    };
    let doc = Document::parse_with_options(text, options)
        .map_err(|_| "invalid or unsafe toolchains XML")?;
    // roxmltree validates the declaration syntax, then discards it. read_xml
    // decodes UTF-8 only. Conflicting encodings can change vendor/path text.
    if let Some(declaration) = text.trim_start_matches('\u{feff}').strip_prefix("<?xml")
        && declaration.starts_with(char::is_whitespace)
        && let Some((header, _)) = declaration.split_once("?>")
        && let Some((_, attribute)) = header.split_once("encoding")
        && !attribute.split(['\'', '"']).nth(1).is_some_and(|name| {
            name.eq_ignore_ascii_case("utf-8") || name.eq_ignore_ascii_case("utf8")
        })
    {
        return Err("unsupported toolchains encoding, expected UTF-8");
    }
    let root = doc.root_element();
    let namespace = root.tag_name().namespace();
    if !root.has_tag_name("toolchains")
        || !matches!(
            namespace,
            None | Some(
                "http://maven.apache.org/TOOLCHAINS/1.0.0"
                    | "http://maven.apache.org/TOOLCHAINS/1.1.0"
            )
        )
    {
        return Err("unexpected Maven toolchains root or namespace");
    }
    Ok(doc)
}

// Use the same nodes and field rules for inventory and byte-preserving edits.
pub(crate) fn entries<'a, 'i>(
    doc: &'a Document<'i>,
    scope: &str,
) -> Result<Vec<(Node<'a, 'i>, Toolchain)>, &'static str> {
    let root = doc.root_element();
    let namespace = root.tag_name().namespace();
    let mut entries = Vec::new();
    for node in root
        .children()
        .filter(|n| n.has_tag_name("toolchain") && n.tag_name().namespace() == namespace)
    {
        if value(Some(node), "type")? != "jdk" {
            continue;
        }
        let provides = child(node, "provides")?;
        let runtime = value(provides, "runtime.version")?;
        entries.push((
            node,
            Toolchain {
                scope: scope.into(),
                version: value(provides, "version")?,
                vendor: value(provides, "vendor")?,
                current: value(provides, "current")?.eq_ignore_ascii_case("true"),
                home: value(child(node, "configuration")?, "jdkHome")?.into(),
                runtime_version: (!runtime.is_empty()).then_some(runtime),
                status: "unmanaged".into(),
            },
        ));
    }
    Ok(entries)
}

pub(crate) fn major(version: &str, java8_label: &str) -> Option<u32> {
    if version == "1.8" || version == java8_label {
        return Some(8);
    }
    // A noncanonical selector such as '+17' might be a custom project label.
    // Never infer eligibility for adoption from Rust's permissive integer parser.
    let n = version.parse::<u32>().ok()?;
    (n > 0 && n.to_string() == version).then_some(n)
}

fn classify(
    entry: &mut Toolchain,
    selected: bool,
    config: &Config,
    jdks: &[Jdk],
    diagnostics: &mut Vec<Diagnostic>,
) {
    let mut matches = jdks.iter().filter(|jdk| same_path(&entry.home, &jdk.alias));
    let Some(jdk) = matches.next() else {
        let reason = if jdks.iter().any(|jdk| same_path(&entry.home, &jdk.home)) {
            "references a physical home instead of a stable major alias"
        } else {
            "does not match a known JDK alias"
        };
        diagnostics.push(Diagnostic::warning(
            "maven.unmatched_home",
            format!(
                "{} JDK entry {reason}: {}",
                entry.scope,
                entry.home.display()
            ),
        ));
        return;
    };
    if jdk.status == "excluded" {
        return;
    }
    if matches.next().is_some()
        || !jdk.alias_valid
        || jdk.status != "candidate"
        || major(&entry.version, &config.maven.java8_label) != Some(jdk.major)
        || config.maven.vendors.get(&jdk.vendor) != Some(&entry.vendor)
    {
        entry.status = "conflict".into();
        diagnostics.push(Diagnostic::warning(
            "maven.identity_conflict",
            format!(
                "{} JDK entry cannot be verified against {}",
                entry.scope,
                jdk.alias.display()
            ),
        ));
        return;
    }
    if selected {
        entry.status = "candidate".into();
    }
    if let (Some(recorded), Some(actual)) = (&entry.runtime_version, &jdk.runtime_version)
        && recorded != actual
    {
        diagnostics.push(Diagnostic::warning(
            "maven.stale_runtime",
            format!(
                "{} JDK {} runtime.version differs from the release file",
                entry.scope, jdk.major
            ),
        ));
    }
}

fn check_overlaps(report: &mut MavenReport, java8_label: &str, jdks: &[Jdk]) {
    let mut selectors = BTreeMap::new();
    let mut vendors = BTreeMap::new();
    let mut current = 0;
    let mut conflicts = Vec::new();
    for (i, entry) in report.entries.iter().enumerate() {
        current += usize::from(entry.current);
        let Some(n) = major(&entry.version, java8_label) else {
            continue;
        };
        if let Some(previous) = selectors.insert((n, entry.vendor.as_str()), i) {
            conflicts.extend([previous, i]);
            report.diagnostics.push(Diagnostic::warning(
                "maven.overlap",
                format!("JDK {n} has overlapping version and vendor selectors"),
            ));
        }
        if let Some(previous) = vendors.insert(n, &entry.vendor)
            && previous != &entry.vendor
        {
            report.diagnostics.push(Diagnostic::warning(
                "maven.multiple_vendors",
                format!("JDK {n} requires a vendor selector to disambiguate toolchains"),
            ));
        }
    }
    for index in conflicts {
        report.entries[index].status = "conflict".into();
    }
    // Even incompatible labels can reference the same stable alias. Don't leave
    // the first matching entry eligible for adoption in that case.
    for jdk in jdks {
        let matching: Vec<_> = report
            .entries
            .iter_mut()
            .filter(|e| same_path(&e.home, &jdk.alias))
            .collect();
        if matching.len() > 1 && matching.iter().any(|e| e.status == "candidate") {
            for e in matching {
                e.status = "conflict".into();
            }
            report.diagnostics.push(Diagnostic::warning(
                "maven.duplicate_home",
                format!("Multiple toolchains reference {}", jdk.alias.display()),
            ));
        }
    }
    if current > 1 {
        report.diagnostics.push(Diagnostic::warning(
            "maven.multiple_current",
            format!("{current} JDK toolchains are marked current"),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(version: &str) -> String {
        format!(
            r#"<toolchains xmlns="http://maven.apache.org/TOOLCHAINS/1.1.0">
             <!-- <toolchain><type>jdk</type></toolchain> -->
             <toolchain><type>other</type></toolchain>
             <toolchain>
              <type>jdk</type>
              <provides>
               <version>{version}</version><vendor>Temurin</vendor>
               <current>true</current><runtime.version>1.8.0_504-b01</runtime.version>
              </provides>
              <configuration><jdkHome>unresolved &amp; synthetic</jdkHome></configuration>
             </toolchain>
            </toolchains>"#
        )
    }

    #[test]
    fn reads_only_direct_jdk_entries_and_preserves_labels() {
        let entries = parse(&sample("1.8"), "user").unwrap();
        assert_eq!(entries.len(), 1);
        let e = &entries[0];
        assert_eq!(e.version, "1.8");
        assert_eq!(e.vendor, "Temurin");
        assert_eq!(e.runtime_version.as_deref(), Some("1.8.0_504-b01"));
        assert_eq!(e.home, Path::new("unresolved & synthetic"));
        assert_eq!(e.status, "unmanaged");
        assert!(e.current);
        let foreign = r#"<toolchains xmlns:x="urn:other"><x:toolchain><x:type>jdk</x:type></x:toolchain></toolchains>"#;
        assert!(parse(foreign, "user").unwrap().is_empty());
    }

    #[test]
    fn rejects_contradictory_encoding_without_confusing_processing_instructions() {
        let xml = sample("1.8");
        for declaration in [
            "<?xml version='1.0' encoding='windows-1252'?>",
            "\u{feff}<?xml version='1.0' encoding = \"UTF-16\"?>",
        ] {
            assert!(parse(&format!("{declaration}{xml}"), "user").is_err());
        }
        let header = "\u{feff}<?xml version='1.0' encoding = 'uTf-8' standalone='yes'?>";
        assert_eq!(parse(&format!("{header}{xml}"), "user").unwrap().len(), 1);
        assert!(parse("<?xml-stylesheet encoding='latin1'?><toolchains/>", "user").is_ok());
    }

    #[test]
    fn only_recognized_project_labels_match_majors() {
        for label in ["+17", "017", "0", "17-ea", ""] {
            assert_eq!(major(label, "1.8"), None);
        }
        assert_eq!(major("17", "1.8"), Some(17));
        assert_eq!(major("legacy", "legacy"), Some(8));
    }

    #[test]
    fn rejects_dtd_malformed_or_ambiguous_xml() {
        for input in [
            "<toolchains>",
            "<settings/>",
            "<!DOCTYPE toolchains [<!ENTITY x 'abc'>]><toolchains>&x;</toolchains>",
            "<toolchains><toolchain><type>jdk</type><type>jdk</type></toolchain></toolchains>",
        ] {
            assert!(parse(input, "user").is_err());
        }
    }

    #[test]
    fn matching_alias_is_a_candidate_only_in_the_target_and_only_when_unique() {
        let config = Config::default();
        let mut jdk = Jdk {
            vendor: "temurin".into(),
            major: 8,
            version: "1.8.0_514".into(),
            runtime_version: Some("1.8.0_514-b01".into()),
            architecture: "x64".into(),
            home: "jdk8".into(),
            alias: "latest/jdk-8".into(),
            alias_valid: true,
            registration: None,
            status: "candidate".into(),
            managed: false,
        };
        let mut entry = parse(&sample("1.8"), "user").unwrap().remove(0);
        entry.home = jdk.alias.clone();
        let mut diagnostics = Vec::new();
        classify(
            &mut entry,
            false,
            &config,
            std::slice::from_ref(&jdk),
            &mut diagnostics,
        );
        assert_eq!(entry.status, "unmanaged");
        classify(
            &mut entry,
            true,
            &config,
            std::slice::from_ref(&jdk),
            &mut diagnostics,
        );
        assert_eq!(entry.status, "candidate");
        assert!(diagnostics.iter().any(|d| d.code == "maven.stale_runtime"));
        let mut other = entry.clone();
        other.vendor = "Oracle Corporation".into();
        classify(
            &mut other,
            true,
            &config,
            std::slice::from_ref(&jdk),
            &mut diagnostics,
        );
        assert_eq!(other.status, "conflict");
        let mut report = MavenReport {
            entries: vec![entry.clone(), other],
            ..MavenReport::default()
        };
        check_overlaps(&mut report, "1.8", std::slice::from_ref(&jdk));
        assert!(report.entries.iter().all(|e| e.status == "conflict"));
        jdk.alias_valid = false;
        classify(&mut entry, true, &config, &[jdk], &mut diagnostics);
        assert_eq!(entry.status, "conflict");
    }

    #[test]
    fn both_scopes_detect_overlap_and_duplicate_current_without_changes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join(".m2")).unwrap();
        fs::create_dir(root.join("conf")).unwrap();
        let user = root.join(".m2/toolchains.xml");
        let global = root.join("conf/toolchains.xml");
        fs::write(&user, sample("1.8")).unwrap();
        fs::write(&global, sample("8")).unwrap();
        let config = Config::default();
        let report = inspect(
            &config,
            Some(root),
            &[root.to_owned(), root.to_owned()],
            &[],
        );
        assert_eq!(report.target.as_deref(), Some(user.as_path()));
        assert_eq!(report.managed_count, 0);
        assert_eq!(report.entries.len(), 2);
        assert!(report.entries.iter().all(|e| e.status == "conflict"));
        for code in ["maven.overlap", "maven.multiple_current"] {
            assert!(report.diagnostics.iter().any(|d| d.code == code));
        }
        assert_eq!(fs::read_to_string(user).unwrap(), sample("1.8"));
        assert_eq!(fs::read_to_string(global).unwrap(), sample("8"));
    }

    #[test]
    fn ambiguous_installations_require_an_explicit_home() {
        let dir = tempfile::tempdir().unwrap();
        let homes = [dir.path().join("maven-a"), dir.path().join("maven-b")];
        for (home, label) in homes.iter().zip(["8", "17"]) {
            fs::create_dir_all(home.join("conf")).unwrap();
            fs::write(home.join("conf/toolchains.xml"), sample(label)).unwrap();
        }
        let mut config = Config::default();
        config.maven.target = "installation".into();
        let unknown = inspect(&config, None, &homes, &[]);
        assert!(unknown.target.is_none());
        assert!(unknown.entries.is_empty());
        assert!(
            unknown
                .diagnostics
                .iter()
                .any(|d| d.code == "maven.ambiguous_home")
        );
        config.maven.home = Some(homes[1].clone());
        let chosen = inspect(&config, None, &homes, &[]);
        assert_eq!(chosen.entries.len(), 1);
        assert_eq!(chosen.entries[0].version, "17");
        assert!(
            !chosen
                .diagnostics
                .iter()
                .any(|d| d.code == "maven.ambiguous_home")
        );
    }

    #[test]
    fn inspection_never_creates_a_missing_target_or_reads_a_custom_target_twice() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join(".m2/toolchains.xml");
        let mut config = Config::default();
        config.maven.target = "file".into();
        config.maven.path = Some(target.clone());
        let report = inspect(&config, Some(dir.path()), &[], &[]);
        assert!(report.diagnostics.iter().any(|d| d.code == "maven.read"));
        assert!(!target.exists());
        fs::create_dir(target.parent().unwrap()).unwrap();
        fs::write(&target, sample("8")).unwrap();
        let report = inspect(&config, Some(dir.path()), &[], &[]);
        assert_eq!(report.entries.len(), 1);
        assert_eq!(report.entries[0].status, "unmanaged");

        config.maven.path = Some(dir.path().join(".m2/../.m2/toolchains.xml"));
        let report = inspect(&config, Some(dir.path()), &[], &[]);
        assert_eq!(report.entries.len(), 1);
        assert_eq!(report.entries[0].scope, "file");
        assert_eq!(report.entries[0].status, "unmanaged");
        assert!(!report.diagnostics.iter().any(|d| d.code == "maven.overlap"));
    }
}
