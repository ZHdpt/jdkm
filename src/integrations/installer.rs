//! Installer side effects are reconciled before ordinary default selection.
//! Raw values belong only in the protected operation journal.
use super::{Registry, Value, path_entries, platform};
use crate::catalog::Key;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OriginalEnvironment {
    path: Option<Value>,
    home: Option<Value>,
}

pub(super) fn capture(reg: &dyn Registry) -> Result<OriginalEnvironment, String> {
    Ok(OriginalEnvironment {
        path: reg.read("Path")?,
        home: reg.read("JAVA_HOME")?,
    })
}

pub fn capture_environment() -> Result<OriginalEnvironment, String> {
    capture(&platform::Machine)
}

/// The journal stores the original settings. Derive the only permitted
/// installer changes from the product identities reverified by recovery.
pub fn restore_environment(
    original: &OriginalEnvironment,
    key: &Key,
    previous: Option<&Path>,
    installed: Option<&Path>,
) -> Result<(), String> {
    restore(original, &mut platform::Machine, key, previous, installed)
}

fn normalized(value: &str) -> String {
    let text = value
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(value);
    text.strip_prefix(r"\\?\")
        .unwrap_or(text)
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase()
}

struct Scope {
    homes: Vec<String>,
    shims: Vec<String>,
}

impl Scope {
    fn new(key: &Key, previous: Option<&Path>, installed: Option<&Path>) -> Result<Self, String> {
        let vendor = match key.vendor.as_str() {
            "oracle" => "java",
            "temurin" => "eclipse adoptium",
            _ => return Err("Unsupported installer environment".into()),
        };
        let mut homes = vec![];
        let mut shims = vec![];
        for home in [previous, installed].into_iter().flatten() {
            let path = normalized(home.to_str().ok_or("Non-Unicode installer home")?);
            let (parent, folder) = path.rsplit_once('\\').ok_or("Missing vendor path")?;
            let (root, dir) = parent
                .rsplit_once('\\')
                .ok_or("Missing installation root")?;
            if dir != vendor || folder.is_empty() || root.is_empty() {
                return Err("Unexpected installer home for the approved vendor".into());
            }
            for prefix in [root, "%programfiles%", "%programw6432%"] {
                homes.push(format!(r"{prefix}\{dir}\{folder}"));
            }
            if key.vendor == "oracle" {
                shims.push(format!(r"{root}\common files\oracle\java\javapath"));
            }
        }
        // Oracle uses shared launchers. Never discount these differences
        // during a Temurin operation, or without a verified Oracle home.
        if !shims.is_empty() {
            for common in [
                r"c:\program files (x86)\common files",
                r"c:\programdata",
                "%commonprogramfiles%",
                "%commonprogramfiles(x86)%",
                "%programdata%",
            ] {
                shims.push(format!(r"{common}\oracle\java\javapath"));
            }
        }
        Ok(Self { homes, shims })
    }

    fn remaining<'a>(&self, path: &'a Option<Value>) -> Result<Vec<&'a str>, String> {
        let Some(raw) = path else { return Ok(vec![]) };
        Ok(path_entries(&raw.text)?
            .into_iter()
            .filter(|entry| {
                let p = normalized(entry);
                !self.shims.contains(&p)
                    && !p
                        .strip_suffix(r"\bin")
                        .is_some_and(|home| self.homes.iter().any(|h| h == home))
            })
            .collect())
    }
}

pub(super) fn restore(
    original: &OriginalEnvironment,
    reg: &mut dyn Registry,
    key: &Key,
    previous: Option<&Path>,
    installed: Option<&Path>,
) -> Result<(), String> {
    let mut expected = capture(reg)?;
    if expected == *original {
        return Ok(());
    }
    let scope = Scope::new(key, previous, installed)?;
    // A foreign addition, deletion, reorder or spelling change must survive.
    // No writes to either key until every difference is accounted for.
    if expected.path != original.path
        && (scope.remaining(&expected.path)? != scope.remaining(&original.path)?
            || expected.path.as_ref().map(|v| &v.text) == original.path.as_ref().map(|v| &v.text))
    {
        return Err(
            "Unexpected machine PATH edit. Preserve it and review installer effects.".into(),
        );
    }
    if expected.home != original.home
        && !expected
            .home
            .as_ref()
            .or(original.home.as_ref())
            .is_some_and(|v| scope.homes.contains(&normalized(&v.text)))
    {
        return Err(
            "Unexpected machine JAVA_HOME edit. Preserve it and review installer effects.".into(),
        );
    }
    let mut changed = false;
    let result = (|| {
        for (name, wanted) in [("JAVA_HOME", &original.home), ("Path", &original.path)] {
            if capture(reg)? != expected {
                return Err("Machine environment changed during installer recovery".into());
            }
            let current = if name == "Path" {
                &mut expected.path
            } else {
                &mut expected.home
            };
            if current == wanted {
                continue;
            }
            reg.set(name, wanted.as_ref())?;
            changed = true;
            current.clone_from(wanted);
        }
        if capture(reg)? != *original {
            return Err("Restored machine environment failed verification".into());
        }
        Ok(())
    })();
    if changed {
        reg.notify();
    }
    result
}
