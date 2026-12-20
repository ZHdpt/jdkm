//! Persisted environment and process PATH observations are deliberately separate.
use crate::Diagnostic;
use crate::config::{Config, DefaultStrategy};
use crate::host::Host;
use crate::inventory::{self, Jdk};
use crate::paths::{first_on_path, is_local, link_target, same_home, same_path};
use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(Debug, Serialize)]
pub struct Alias {
    pub scope: String,
    pub path: PathBuf,
    /// Only populated if the alias resolves to an inventory home of the expected vendor.
    pub home: Option<PathBuf>,
}

#[derive(Debug, Serialize)]
pub struct Current {
    pub strategy: DefaultStrategy,
    pub fixed_major: Option<u32>,
    pub fixed_vendor: Option<String>,
    /// Local inventory projection, independent of the verified system default.
    pub local_candidate: Option<PathBuf>,
    pub machine_java_home: Option<PathBuf>,
    pub user_java_home: Option<PathBuf>,
    pub process_java_home: Option<PathBuf>,
    pub machine_java: Option<PathBuf>,
    /// Only matching inventory homes. Do not expose the rest of machine PATH.
    #[serde(skip)]
    physical_bins: Vec<PathBuf>,
    pub oracle_registered_home: Option<PathBuf>,
    pub java: Option<PathBuf>,
    pub javac: Option<PathBuf>,
    pub effective_home: Option<PathBuf>,
    pub aliases: Vec<Alias>,
}

impl Current {
    /// A physical bin can appear after the selected Java. Command resolution
    /// alone cannot show whether an upgrade would break that reference.
    pub(crate) fn check_patch_path(&self, j: &Jdk) -> Result<(), String> {
        let bin = j.home.join("bin");
        if self.physical_bins.iter().any(|p| same_path(p, &bin)) {
            return Err(format!(
                "Machine PATH directly references {}. Review that entry and use {} after verifying its target, then preview again.",
                bin.display(),
                j.alias.join("bin").display()
            ));
        }
        Ok(())
    }
}

fn inspect_alias(
    path: PathBuf,
    vendor: Option<&str>,
    jdks: &[Jdk],
    warnings: &mut Vec<Diagnostic>,
) -> Alias {
    let target = link_target(&path);
    let home = target.and_then(|target| {
        jdks.iter()
            .find(|jdk| vendor.is_none_or(|v| jdk.vendor == v) && same_home(&target, &jdk.home))
            .map(|jdk| jdk.home.clone())
    });
    if home.is_none() {
        warnings.push(Diagnostic::warning(
            "alias.current_unresolved",
            format!("{} does not resolve to an expected JDK", path.display()),
        ));
    }
    Alias {
        scope: vendor.unwrap_or("system").into(),
        path,
        home,
    }
}

fn resolve_command(path: Option<&Path>, jdks: &[Jdk]) -> Option<PathBuf> {
    let exe = path?.canonicalize().ok()?;
    let bin = exe.parent()?;
    let home = bin.parent()?;
    jdks.iter()
        .find(|jdk| same_home(home, &jdk.home) && same_path(&home.join("bin"), bin))
        .map(|jdk| jdk.home.clone())
}

// Use persisted machine settings for JAVA_HOME, not an override in this shell.
fn machine_dir(host: &Host, path: &Path) -> Option<PathBuf> {
    if is_local(path) {
        return Some(path.into());
    }
    let (key, tail) = path.to_str()?.strip_prefix('%')?.split_once('%')?;
    let base = match key.to_ascii_lowercase().as_str() {
        "java_home" => host.machine_java_home.clone()?,
        "programfiles" | "programw6432" => host.program_files.clone(),
        "commonprogramfiles" | "commonprogramw6432" => host.program_files.join("Common Files"),
        "windir" | "systemroot" => std::env::var_os("SystemRoot")?.into(),
        _ => return None,
    };
    Some(base.join(tail.trim_start_matches(['\\', '/'])))
}

pub fn inspect(
    config: &Config,
    host: &Host,
    jdks: &[Jdk],
    warnings: &mut Vec<Diagnostic>,
) -> Current {
    let mut aliases = Vec::new();
    let system = config.links.root.join(&config.links.current);
    let auto = config.default.strategy != DefaultStrategy::Manual;
    if !jdks.is_empty() && (auto || (is_local(&system) && system.symlink_metadata().is_ok())) {
        aliases.push(inspect_alias(system.clone(), None, jdks, warnings));
    }
    if config.links.manage_vendor_current {
        for (vendor, root) in inventory::roots(&host.program_files) {
            if jdks.iter().any(|j| j.vendor == vendor) {
                let alias = root
                    .join(&config.links.vendor_directory)
                    .join(&config.links.vendor_current);
                aliases.push(inspect_alias(alias, Some(&vendor), jdks, warnings));
            }
        }
    }

    if let Some(machine) = host.machine_java_home.as_ref() {
        if !jdks.iter().any(|jdk| same_home(machine, &jdk.home)) {
            warnings.push(Diagnostic::warning(
                "environment.java_home_unknown",
                "Machine JAVA_HOME does not resolve to a discovered JDK",
            ));
        }
        if let Some(user) = host.user_java_home.as_ref()
            && !same_path(user, machine)
        {
            warnings.push(Diagnostic::warning(
                "environment.user_override",
                "User JAVA_HOME overrides the machine setting",
            ));
        }
    } else {
        warnings.push(Diagnostic::warning(
            "environment.java_home_missing",
            "Machine JAVA_HOME is unset",
        ));
    }
    let local_candidate = crate::policy::local_candidate(config, jdks).map(|j| j.home.clone());
    if config.default.strategy == DefaultStrategy::Fixed && local_candidate.is_none() {
        warnings.push(Diagnostic::warning(
            "environment.fixed_missing",
            "No unambiguous registered installation matches the configured fixed JDK",
        ));
    }

    let dirs = host
        .machine_path
        .iter()
        .filter_map(|p| machine_dir(host, p))
        .collect::<Vec<_>>();
    let machine = first_on_path(&dirs, "java.exe");
    if dirs.len() != host.machine_path.len() || machine.partial {
        warnings.push(Diagnostic::warning("environment.machine_path_partial",
            "Some machine PATH entries could not be checked offline. Machine resolution is partial."));
    }
    let machine_java = machine.local;
    let java = first_on_path(&host.process_path, "java.exe");
    let javac = first_on_path(&host.process_path, "javac.exe");
    let partial = java.partial || javac.partial;
    let (java, javac) = (java.local, javac.local);
    if partial {
        warnings.push(Diagnostic::warning(
            "environment.process_path_partial",
            "An earlier process PATH entry could not be checked offline. Local matches may be shadowed.",
        ));
    }

    if [machine_java.as_deref(), java.as_deref()]
        .into_iter()
        .flatten()
        .any(|p| {
            p.parent()
                .and_then(Path::file_name)
                .is_some_and(|n| n.eq_ignore_ascii_case("javapath"))
        })
    {
        warnings.push(Diagnostic::warning(
            "environment.oracle_shim",
            "Oracle javapath is the first local match for java on the machine or process PATH. A shim may hide the actual JDK.",
        ));
    }
    if auto && config.environment.manage_path {
        let desired = system.join("bin");
        if host
            .machine_path
            .first()
            .is_none_or(|p| !same_path(p, &desired))
        {
            warnings.push(Diagnostic::warning(
                "environment.path_order",
                "The global current bin is not first in machine PATH",
            ));
        }
        if host
            .machine_path
            .iter()
            .filter(|p| same_path(p, &desired))
            .count()
            > 1
        {
            warnings.push(Diagnostic::warning(
                "environment.duplicate_path",
                "Machine PATH contains duplicate jdkm entries",
            ));
        }
    }
    let java_home = resolve_command(java.as_deref(), jdks);
    let javac_home = resolve_command(javac.as_deref(), jdks);
    if java.is_none() || javac.is_none() {
        warnings.push(Diagnostic::warning(
            "environment.path_missing",
            "java.exe or javac.exe is missing from the local process PATH",
        ));
    } else if java_home != javac_home {
        warnings.push(Diagnostic::warning(
            "environment.mixed_path",
            "java and javac do not resolve to the same verified JDK",
        ));
    } else if java_home.is_none() {
        warnings.push(Diagnostic::warning(
            "environment.unresolved",
            "The process PATH does not identify a verified JDK home",
        ));
    }
    let effective_home = if !partial && java_home == javac_home {
        java_home
    } else {
        None
    };
    if config.default.strategy == DefaultStrategy::Fixed
        && let (Some(expected), Some(actual)) = (&local_candidate, &effective_home)
        && !same_path(expected, actual)
    {
        warnings.push(Diagnostic::warning(
            "environment.fixed_mismatch",
            "The effective JDK on PATH differs from the configured fixed JDK",
        ));
    }
    if let (Some(process), Some(effective)) = (&host.process_java_home, &effective_home)
        && !same_home(process, effective)
    {
        warnings.push(Diagnostic::warning(
            "environment.java_home_mismatch",
            "Process JAVA_HOME differs from the JDK on PATH",
        ));
    }
    Current {
        strategy: config.default.strategy,
        fixed_major: config.default.major,
        fixed_vendor: config.default.vendor.clone(),
        local_candidate,
        machine_java_home: host.machine_java_home.clone(),
        user_java_home: host.user_java_home.clone(),
        process_java_home: host.process_java_home.clone(),
        physical_bins: jdks
            .iter()
            .map(|j| j.home.join("bin"))
            .filter(|bin| {
                dirs.iter()
                    .chain(&host.machine_path)
                    .any(|p| same_path(p, bin))
            })
            .collect(),
        machine_java,
        oracle_registered_home: host.oracle_registered_home.clone(),
        java,
        javac,
        effective_home,
        aliases,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skipped_path_entries_only_mask_later_executables() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("Java/jdk-21");
        let bin = home.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(
            home.join("release"),
            "IMPLEMENTOR=Oracle Corporation\nJAVA_VERSION=21\nOS_ARCH=x64",
        )
        .unwrap();
        for name in ["java.exe", "javac.exe"] {
            std::fs::write(bin.join(name), []).unwrap();
        }
        let mut host = Host {
            program_files: root.path().into(),
            process_path: vec![PathBuf::from("."), bin.clone()],
            ..Host::default()
        };
        let mut config = Config::default();
        config.links.root = root.path().join("jdks");
        let first = crate::inspect(&config, &host);
        assert_eq!(first.current.java, Some(bin.join("java.exe")));
        assert!(first.current.effective_home.is_none());
        assert!(
            first
                .diagnostics
                .iter()
                .any(|d| d.code == "environment.process_path_partial")
        );
        host.process_path.reverse();
        let second = crate::inspect(&config, &host);
        assert_eq!(second.current.effective_home, Some(home));
        assert!(
            !second
                .diagnostics
                .iter()
                .any(|d| d.code == "environment.process_path_partial")
        );
    }
}
