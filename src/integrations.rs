//! Stable alias and machine environment repair. Changes is a protected journal
//! payload. Only actions and warnings belong in a user-facing report.
use crate::{
    Snapshot,
    config::{Config, DefaultStrategy},
    inventory::Jdk,
    paths::{is_local, same_home, same_path},
};
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Component, Path, PathBuf},
};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as platform;
#[cfg(unix)]
mod portable;
#[cfg(unix)]
use portable as platform;
mod departure;
mod installer;
mod links;
mod retire;
pub use departure::Departure;
pub use installer::{OriginalEnvironment, capture_environment, restore_environment};
pub use retire::{AliasRetirement, remove_owned};
pub(crate) use retire::{guard_retirement, verify_retirement_path};

type Id = (u64, u64);

#[derive(Debug, Clone, Serialize, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct OwnedLink {
    pub path: PathBuf,
    pub target: PathBuf,
    kind: Kind,
    raw: PathBuf,
}

#[derive(Debug, Copy, Clone, Serialize, Deserialize, Eq, PartialEq)]
enum Kind {
    Junction,
    Symbolic,
}

#[derive(Debug, Clone, Serialize, Deserialize, Eq, PartialEq)]
struct Value {
    text: String,
    expand: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Eq, PartialEq)]
struct Setting {
    name: String,
    before: Option<Value>,
    after: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Eq, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct Changes {
    pub links: Vec<OwnedLink>,
    pub actions: Vec<String>,
    pub warnings: Vec<String>,
    edits: Vec<links::Edit>,
    settings: Vec<Setting>,
    unchanged: Vec<(OwnedLink, Id, Id)>,
    #[serde(default)]
    unchanged_settings: Vec<(String, Value)>,
    verify_path: Option<PathBuf>,
}

trait Registry {
    fn read(&self, name: &str) -> Result<Option<Value>, String>;
    fn set(&mut self, name: &str, value: Option<&Value>) -> Result<(), String>;
    fn notify(&self);
}

pub fn environment() -> Result<(String, Option<String>), String> {
    let r = platform::Machine;
    Ok((
        r.read("Path")?.map(|v| v.text).unwrap_or_default(),
        r.read("JAVA_HOME")?.map(|v| v.text),
    ))
}

pub fn adopt(path: &Path, target: &Path) -> Result<OwnedLink, String> {
    let parent = path.parent().ok_or("Missing alias parent")?;
    links::directory(parent)?;
    links::directory(target)?;
    let Some((kind, raw)) = links::inspect(path)? else {
        return Err(format!("Missing alias {}", path.display()));
    };
    if !same_home(path, target) {
        return Err(format!("Alias does not match {}", target.display()));
    }
    Ok(OwnedLink {
        path: path.into(),
        target: target.into(),
        kind,
        raw,
    })
}

fn managed_target(s: &Snapshot, j: &Jdk) -> Result<(), String> {
    if !s.jdks.iter().any(|item| {
        item.managed
            && item.status == "candidate"
            && item.vendor == j.vendor
            && item.major == j.major
            && same_path(&item.home, &j.home)
    }) {
        return Err(format!(
            "Unverified or unmanaged target {}",
            j.home.display()
        ));
    }
    links::directory(&j.home)?;
    Ok(())
}

fn path_entries(previous: &str) -> Result<Vec<&str>, String> {
    let mut quoted = false;
    let entries = previous
        .split(|c| {
            if c == '"' {
                quoted = !quoted;
            }
            c == ';' && !quoted
        })
        .collect();
    if quoted {
        return Err("Unbalanced quotes in machine PATH".into());
    }
    Ok(entries)
}

fn with_bin_first(previous: &str, bin: &Path) -> Result<String, String> {
    let desired = bin.to_str().ok_or("Unencodable managed PATH entry")?;
    if desired.contains([';', '"', '\0']) {
        return Err("Invalid managed PATH entry".into());
    }
    let mut result = desired.to_owned();
    if !previous.is_empty() {
        // Keep empty entries, variable spelling and quoting, even around
        // semicolons within a quoted directory. Remove only our literal bin.
        for value in path_entries(previous)? {
            if !same_path(Path::new(value.trim_matches('"')), bin) {
                result.push(';');
                result.push_str(value);
            }
        }
    }
    if result.encode_utf16().count() >= 32767 {
        return Err("Machine PATH is too long".into());
    }
    Ok(result)
}

impl Changes {
    fn guard(&mut self, path: &Path, home: &Path, kind: Option<Kind>) -> Result<(), String> {
        let link = adopt(path, home)?;
        if kind.is_some_and(|expected| expected != link.kind) {
            return Err(format!("Unexpected alias type at {}", path.display()));
        }
        let id = platform::id(path).map_err(|e| e.to_string())?;
        self.unchanged.push((link, id, links::directory(home)?));
        Ok(())
    }

    // Even a no-op registry value is a precondition of switching the global
    // alias. Never overwrite or roll back a concurrent change to such a value.
    fn verify_unchanged_settings(&self, reg: &dyn Registry) -> Result<(), String> {
        for (name, value) in &self.unchanged_settings {
            if reg.read(name)?.as_ref() != Some(value) {
                return Err(format!("Machine {name} changed during review"));
            }
        }
        Ok(())
    }

    fn verify_reused_links(&self) -> Result<(), String> {
        for (link, id, target) in &self.unchanged {
            if platform::id(&link.path).map_err(|e| e.to_string())? != *id
                || links::directory(&link.target)? != *target
                || adopt(&link.path, &link.target)? != *link
            {
                return Err(format!("Reused alias changed at {}", link.path.display()));
            }
        }
        Ok(())
    }

    fn setting(
        &mut self,
        reg: &dyn Registry,
        name: &str,
        old: Option<&str>,
        new: &str,
    ) -> Result<(), String> {
        if old == Some(new) {
            let value = reg
                .read(name)?
                .filter(|v| v.text == new)
                .ok_or_else(|| format!("Machine {name} changed during review"))?;
            self.unchanged_settings.push((name.into(), value));
            return Ok(());
        }
        // Preserve REG_EXPAND_SZ and the distinction between a missing and
        // an empty Path. Apply will compare the snapshot again before writing.
        let observed = reg.read(name)?;
        let before =
            if observed.as_ref().map(|v| v.text.as_str()).unwrap_or("") == old.unwrap_or("") {
                observed
            } else {
                old.map(|s| Value {
                    text: s.into(),
                    expand: name == "Path",
                })
            };
        let expand = before.as_ref().map_or(name == "Path", |v| v.expand);
        self.settings.push(Setting {
            name: name.into(),
            before,
            after: Some(Value {
                text: new.into(),
                expand,
            }),
        });
        self.actions.push(format!("Set machine {name}"));
        Ok(())
    }
}

pub fn plan(
    c: &Config,
    s: &Snapshot,
    owned: &[OwnedLink],
    default: Option<&Jdk>,
    vendor_defaults: &[&Jdk],
    machine_path: &str,
    java_home: Option<&str>,
) -> Result<Changes, String> {
    planned(
        c,
        s,
        owned,
        default,
        vendor_defaults,
        (machine_path, java_home),
        &platform::Machine,
    )
}

fn planned(
    c: &Config,
    s: &Snapshot,
    owned: &[OwnedLink],
    default: Option<&Jdk>,
    vendor_defaults: &[&Jdk],
    (machine_path, java_home): (&str, Option<&str>),
    reg: &dyn Registry,
) -> Result<Changes, String> {
    let mut out = Changes {
        links: owned.to_vec(),
        ..Changes::default()
    };
    for (i, link) in owned.iter().enumerate() {
        if owned[..i].iter().any(|o| same_path(&o.path, &link.path)) {
            return Err("Duplicate link ownership".into());
        }
    }
    let mut reserved = Vec::<PathBuf>::new();
    let mut reserve = |path: &Path| -> Result<(), String> {
        if reserved.iter().any(|a| same_path(a, path))
            || s.jdks
                .iter()
                .any(|j| path.ancestors().any(|p| same_path(p, &j.home)))
        {
            return Err(format!(
                "Overlapping alias or physical home at {}",
                path.display()
            ));
        }
        reserved.push(path.into());
        Ok(())
    };
    // Never replace a vendor's own per-major junction or adopt a link by inference.
    for j in s.jdks.iter().filter(|j| j.managed) {
        managed_target(s, j)?;
        reserve(&j.alias)?;
        if j.vendor == "oracle" {
            if !j.alias_valid
                || !same_home(&j.alias, &j.home)
                || owned.iter().any(|o| same_path(&o.path, &j.alias))
            {
                return Err(format!(
                    "Oracle installer repair required for {}",
                    j.alias.display()
                ));
            }
            out.guard(&j.alias, &j.home, cfg!(windows).then_some(Kind::Junction))?;
            continue;
        }
        out.alias(&j.alias, &j.home, false)?;
    }
    if c.links.manage_vendor_current {
        for j in vendor_defaults {
            managed_target(s, j)?;
            let path = j
                .alias
                .parent()
                .ok_or("Missing vendor alias directory")?
                .join(&c.links.vendor_current);
            reserve(&path)?;
            out.alias(&path, &j.home, false)?;
        }
    }
    if let Some(j) = default
        && c.default.strategy != DefaultStrategy::Manual
    {
        managed_target(s, j)?;
        let path = c.links.root.join(&c.links.current);
        reserve(&path)?;
        out.alias(&path, &j.home, true)?;
        let java = path.to_str().ok_or("Unencodable global JDK alias")?;
        if java.contains('%') {
            return Err("The global alias cannot contain environment variable expansions".into());
        }
        if c.environment.manage_java_home {
            out.setting(reg, "JAVA_HOME", java_home, java)?;
        }
        if c.environment.manage_path {
            out.verify_path = Some(j.home.clone());
            let desired = with_bin_first(machine_path, &path.join("bin"))?;
            out.setting(reg, "Path", Some(machine_path), &desired)?;
        }
    }
    Ok(out)
}

fn write_env(reg: &mut dyn Registry, settings: &[Setting], undo: bool) -> Result<(), String> {
    let mut changed = false;
    let result = (|| {
        for delta in settings {
            if !matches!(delta.name.as_str(), "JAVA_HOME" | "Path") {
                return Err("Invalid environment journal key".into());
            }
            let (before, after) = (delta.before.as_ref(), delta.after.as_ref());
            let (expected, wanted) = if undo {
                (after, before)
            } else {
                (before, after)
            };
            let current = reg.read(&delta.name)?;
            if undo && current.as_ref() == wanted {
                continue;
            }
            if current.as_ref() != expected {
                return Err(format!("Machine {} changed concurrently", delta.name));
            }
            reg.set(&delta.name, wanted)?;
            changed = true;
            if reg.read(&delta.name)?.as_ref() != wanted {
                return Err(format!("Could not verify machine {}", delta.name));
            }
        }
        Ok(())
    })();
    if changed {
        reg.notify();
    }
    result
}

fn execute(c: &Changes, reg: &mut dyn Registry) -> Result<(), String> {
    c.verify_reused_links()?;
    c.verify_unchanged_settings(reg)?;
    for edit in &c.edits {
        edit.preflight()?;
    }
    for delta in &c.settings {
        if reg.read(&delta.name)? != delta.before {
            return Err(format!("Machine {} changed during review", delta.name));
        }
    }
    for edit in &c.edits {
        edit.publish()?;
    }
    for edit in &c.edits {
        edit.verify()?;
    }
    c.verify_reused_links()?;
    c.verify_unchanged_settings(reg)?;
    write_env(reg, &c.settings, false)?;
    c.verify_unchanged_settings(reg)
}

fn restore(c: &Changes, reg: &mut dyn Registry) -> Result<(), String> {
    let env_result = write_env(reg, &c.settings, true);
    let mut errors = Vec::new();
    for edit in c.edits.iter().rev() {
        if let Err(e) = edit.restore() {
            errors.push(e);
        }
    }
    if let Err(e) = env_result {
        errors.push(e);
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join(". "))
    }
}

/// Caller holds the writer lock and has durably journaled this operation.
pub fn apply(changes: &Changes) -> Result<(), String> {
    if !cfg!(windows) {
        return Err("Live integrations require Windows".into());
    }
    execute(changes, &mut platform::Machine)?;
    #[cfg(windows)]
    if let Some(home) = &changes.verify_path {
        let path = windows::user_path()?;
        let directories = std::env::split_paths(&path).collect::<Vec<_>>();
        verify_commands(home, &directories)?;
    }
    Ok(())
}

#[cfg(any(windows, test))]
fn verify_commands(home: &Path, dirs: &[PathBuf]) -> Result<(), String> {
    for name in ["java.exe", "javac.exe"] {
        let resolved = crate::paths::first_on_path(dirs, name);
        if resolved.partial
            || !resolved
                .local
                .is_some_and(|path| same_home(&path, &home.join("bin").join(name)))
        {
            return Err(format!(
                "Fresh user PATH does not resolve {name} to {}",
                home.display()
            ));
        }
    }
    Ok(())
}

pub fn rollback(changes: &Changes) -> Result<(), String> {
    if !cfg!(windows) {
        return Err("Live integrations require Windows".into());
    }
    restore(changes, &mut platform::Machine)
}

#[cfg(test)]
mod tests;
