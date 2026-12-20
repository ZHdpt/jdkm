//! Read-only JDK discovery and diagnostics. No package or setup actions are available in M1.
use serde::Serialize;

pub mod config;
mod discovery;
pub mod environment;
pub mod host;
pub mod inventory;
pub mod maven;
pub mod paths;
pub mod policy;

#[derive(Debug, Serialize)]
pub struct Snapshot {
    pub jdks: Vec<inventory::Jdk>,
    pub current: environment::Current,
    pub maven: maven::MavenReport,
    pub diagnostics: Vec<Diagnostic>,
}

/// Inspect an already captured host. All filesystem operations are read-only.
pub fn inspect(config: &config::Config, host: &host::Host) -> Snapshot {
    let mut diagnostics = host.diagnostics.clone();
    let jdks = inventory::inspect(config, host, &mut diagnostics);
    let current = environment::inspect(config, host, &jdks, &mut diagnostics);
    let maven = maven::inspect(config, host.user_home.as_deref(), &host.maven_homes, &jdks);
    diagnostics.extend(maven.diagnostics.iter().cloned());
    diagnostics.sort_by(|a, b| (&a.code, &a.message).cmp(&(&b.code, &b.message)));
    Snapshot {
        jdks,
        current,
        maven,
        diagnostics,
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: String,
    pub message: String,
}

impl Diagnostic {
    pub fn warning(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}
