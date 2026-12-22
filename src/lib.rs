//! Native JDK inventory, reviewed changes and opt-in maintenance.
use serde::Serialize;
#[cfg(test)]
extern crate self as zhdpt_jdkm;

pub mod catalog;
pub mod config;
mod discovery;
pub mod environment;
pub mod history;
pub mod host;
pub mod in_use;
pub mod integrations;
pub mod inventory;
pub mod lifecycle;
pub mod maven;
pub mod ownership;
pub mod packages;
pub mod paths;
pub mod plan;
pub mod platform;
pub mod policy;
pub mod profile;
pub mod release;
pub mod repair;
pub mod requirement;
pub mod retention;
pub mod store;
pub mod tasks;
pub mod toolchains;
pub mod transport;
pub mod winget;

/// UTC seconds shared by provider evidence, plans and persisted activity.
pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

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
