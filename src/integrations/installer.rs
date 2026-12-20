//! Installer side effects are reconciled before ordinary default selection.
//! Raw values belong only in the protected operation journal.
use super::{Registry, Value, path_entries, platform};
use serde::{Deserialize, Serialize};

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

pub fn restore_environment(original: &OriginalEnvironment) -> Result<(), String> {
    restore(original, &mut platform::Machine)
}

fn normalized(value: &str) -> String {
    let text = value
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(value);
    text.replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

fn vendor_home(home: &str) -> bool {
    let Some((base, folder)) = home.rsplit_once('\\') else {
        return false;
    };
    let Some(version) = folder.strip_prefix("jdk-") else {
        return false;
    };
    let version = version.strip_suffix("-hotspot").unwrap_or(version);
    if !version
        .split('.')
        .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    {
        return false;
    }
    let Some((parent, vendor)) = base.rsplit_once('\\') else {
        return false;
    };
    if !matches!(vendor, "java" | "eclipse adoptium") {
        return false;
    }
    let root = std::env::var("ProgramW6432")
        .or_else(|_| std::env::var("ProgramFiles"))
        .unwrap_or_else(|_| r"C:\Program Files".into());
    parent == normalized(&root) || matches!(parent, "%programfiles%" | "%programw6432%")
}

fn vendor_bin(value: &str) -> bool {
    let path = normalized(value);
    if path.strip_suffix(r"\bin").is_some_and(vendor_home) {
        return true;
    }
    let Some(common) = path.strip_suffix(r"\oracle\java\javapath") else {
        return false;
    };
    matches!(
        common,
        r"c:\program files\common files"
            | r"c:\program files (x86)\common files"
            | r"c:\programdata"
            | "%commonprogramfiles%"
            | "%commonprogramfiles(x86)%"
            | "%programdata%"
    )
}

fn remaining(path: &Option<Value>) -> Result<Vec<&str>, String> {
    let Some(raw) = path else {
        return Ok(Vec::new());
    };
    Ok(path_entries(&raw.text)?
        .into_iter()
        .filter(|v| !vendor_bin(v))
        .collect())
}

pub(super) fn restore(
    original: &OriginalEnvironment,
    reg: &mut dyn Registry,
) -> Result<(), String> {
    let mut expected = capture(reg)?;
    if expected == *original {
        return Ok(());
    }
    // A foreign addition, deletion, reorder or spelling change must survive.
    // No writes to either key until every difference is accounted for.
    if expected.path != original.path
        && (remaining(&expected.path)? != remaining(&original.path)?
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
            .is_some_and(|v| vendor_home(&normalized(&v.text)))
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
