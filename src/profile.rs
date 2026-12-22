//! Small, explicit changes to a reviewed machine profile. Use TOML parser
//! spans, preserving unrelated bytes (including comments and automation keys
//! whose mere presence has meaning). Verify the intended settings separately.
use crate::{
    catalog::Key,
    config::{Config, DefaultStrategy},
};
use toml::de::DeTable;

mod change;
mod publish;
pub use change::Change;
pub use publish::publish;
pub(crate) use publish::read;

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Edit {
    Init,
    /// The caller has already verified the release's LTS status.
    Require(Key),
    Withdraw(u32),
    Migrate {
        from: Key,
        to: Key,
    },
    StopTrack,
    ClearDefault,
}

const LIMIT: usize = 1024 * 1024;
const UNSAFE: &str = "Cannot edit this TOML layout safely. Edit the machine profile manually.";

pub fn edit(before: &str, edits: &[Edit]) -> Result<String, String> {
    let mut expected = Config::parse(before)?;
    let mut text = before.strip_prefix('\u{feff}').unwrap_or(before).to_owned();
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    for op in edits {
        match op {
            Edit::Init => {
                if !before.is_empty() || edits.len() != 1 {
                    return Err("Initialization requires an absent machine profile".into());
                }
                text = "schema = 1\n".into();
            }
            Edit::Require(k) => {
                k.id()?;
                let n = k.major.to_string();
                let overrides = &mut expected.distribution.overrides;
                if overrides.get(&n).is_some_and(|v| *v != k.vendor) {
                    return Err(format!(
                        "Existing vendor rule for JDK {n} conflicts with --save"
                    ));
                }
                let required = &mut expected.policy.ensure_lts;
                if !required.contains(&k.major) {
                    change_list(&mut text, None, &n, newline)?;
                    required.push(k.major);
                }
                if let std::collections::btree_map::Entry::Vacant(entry) =
                    overrides.entry(n.clone())
                {
                    insert(
                        &mut text,
                        &["distribution", "overrides"],
                        &format!("\"{n}\" = \"{}\"", k.vendor),
                        newline,
                    )?;
                    entry.insert(k.vendor.clone());
                }
            }
            Edit::Withdraw(n) => {
                let required = &mut expected.policy.ensure_lts;
                if let Some(i) = required.iter().position(|v| v == n) {
                    change_list(&mut text, Some(i), "", newline)?;
                    required.remove(i);
                }
            }
            Edit::Migrate { from, to } => {
                from.id()?;
                to.id()?;
                if from.major != to.major
                    || from.vendor == to.vendor
                    || !expected.distribution.allowed.contains(&to.vendor)
                {
                    return Err(
                        "Migration requires another allowed vendor for the same major".into(),
                    );
                }
                let n = from.major.to_string();
                for (section, name, value) in [
                    (
                        "distribution.overrides",
                        n.as_str(),
                        expected.distribution.overrides.get_mut(&n),
                    ),
                    (
                        "default",
                        "vendor",
                        expected.default.vendor.as_mut().filter(|_| {
                            expected.default.strategy == DefaultStrategy::Fixed
                                && expected.default.major == Some(from.major)
                        }),
                    ),
                    (
                        "policy",
                        "feature_vendor",
                        expected
                            .policy
                            .feature_vendor
                            .as_mut()
                            .filter(|_| expected.policy.feature_major == Some(from.major)),
                    ),
                ] {
                    if let Some(v) = value.filter(|v| **v == from.vendor) {
                        set(&mut text, section, name, Some(&to.vendor))?;
                        *v = to.vendor.clone();
                    }
                }
            }
            Edit::StopTrack => {
                expected.policy.feature_major = None;
                expected.policy.feature_vendor = None;
                set(&mut text, "policy", "feature_major", None)?;
                set(&mut text, "policy", "feature_vendor", None)?;
            }
            Edit::ClearDefault => {
                if expected.default.strategy != DefaultStrategy::Fixed {
                    return Err("Expected a fixed default rule".into());
                }
                expected.default.strategy = DefaultStrategy::Manual;
                expected.default.major = None;
                expected.default.vendor = None;
                set(&mut text, "default", "strategy", Some("manual"))?;
                set(&mut text, "default", "major", None)?;
                set(&mut text, "default", "vendor", None)?;
            }
        }
    }
    if before.starts_with('\u{feff}') {
        text.insert(0, '\u{feff}');
    }
    if text.len() > LIMIT || Config::parse(&text)? != expected {
        return Err(UNSAFE.into());
    }
    Ok(text)
}

fn table<'a, 'i>(root: &'a DeTable<'i>, path: &str) -> Option<&'a DeTable<'i>> {
    path.split('.')
        .try_fold(root, |t, k| t.get(k)?.get_ref().as_table())
}

/// Only rewrite a string's contents or remove a complete setting. Keep
/// any trailing comment as its own line. Refuse ambiguous inline removals.
fn set(text: &mut String, section: &str, name: &str, value: Option<&str>) -> Result<(), String> {
    let doc = DeTable::parse(text).map_err(|_| UNSAFE)?;
    let Some((key, node)) = table(doc.get_ref(), section).and_then(|t| t.get_key_value(name))
    else {
        return Ok(());
    };
    let span = node.span();
    if let Some(value) = value {
        let quote = if text[span.clone()].starts_with('\'') {
            '\''
        } else {
            '"'
        };
        text.replace_range(span, &format!("{quote}{value}{quote}"));
    } else {
        let start = text[..key.span().start].rfind('\n').map_or(0, |i| i + 1);
        if text[start..key.span().start].contains(['{', '=', ',']) {
            return Err(UNSAFE.into());
        }
        text.replace_range(start..span.end, "");
    }
    Ok(())
}

/// Place a new assignment after its real section header, never one in a
/// comment or a string. A completely absent section can be appended.
fn insert(text: &mut String, path: &[&str], assignment: &str, newline: &str) -> Result<(), String> {
    let doc = DeTable::parse(text).map_err(|_| UNSAFE)?;
    let section = path.join(".");
    let (last, parents) = path.split_last().ok_or(UNSAFE)?;
    let Some(found) = parents
        .iter()
        .try_fold(doc.get_ref(), |t, k| t.get(*k)?.get_ref().as_table())
        .and_then(|t| t.get(*last))
    else {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push_str(newline)
        }
        text.push_str(&format!("[{section}]{newline}{assignment}{newline}"));
        return Ok(());
    };
    let span = found.span();
    match text[span.clone()].chars().next() {
        Some('[') => {
            if let Some(end) = text[span.end..].find('\n') {
                text.insert_str(span.end + end + 1, &format!("{assignment}{newline}"));
            } else {
                text.push_str(&format!("{newline}{assignment}{newline}"));
            }
        }
        Some('{') => {
            let suffix = if found.get_ref().as_table().ok_or(UNSAFE)?.is_empty() {
                ""
            } else {
                ", "
            };
            text.insert_str(span.start + 1, &format!("{assignment}{suffix}"));
        }
        _ => {
            // Dotted key. Reuse the prefix in the same parent scope.
            let start = text[..span.start].rfind('\n').map_or(0, |i| i + 1);
            let prefix = &text[start..span.end];
            if prefix.contains(['{', '=', '[', ',']) {
                return Err(UNSAFE.into());
            }
            text.insert_str(start, &format!("{prefix}.{assignment}{newline}"));
        }
    }
    Ok(())
}

fn change_list(
    text: &mut String,
    remove: Option<usize>,
    n: &str,
    newline: &str,
) -> Result<(), String> {
    let doc = DeTable::parse(text).map_err(|_| UNSAFE)?;
    let Some(list) = table(doc.get_ref(), "policy").and_then(|t| t.get("ensure_lts")) else {
        return insert(text, &["policy"], &format!("ensure_lts = [{n}]"), newline);
    };
    let items = list.get_ref().as_array().ok_or(UNSAFE)?;
    if let Some(i) = remove {
        let mut range = items.get(i).ok_or(UNSAFE)?.span();
        let after = text[range.end..].trim_start_matches([' ', '\t']);
        if let Some(rest) = after.strip_prefix(',') {
            range.end = text.len() - rest.trim_start_matches([' ', '\t']).len();
        } else if i > 0 {
            let prev = items[i - 1].span().end;
            if text[prev..range.start].trim_matches([' ', '\t']) == "," {
                range.start = prev;
            }
        }
        text.replace_range(range, "");
    } else {
        let end = list.span().end - 1;
        if let Some(last) = items.last() {
            let last_end = last.span().end;
            let tail = &text[last_end..end];
            if tail.contains('\n') {
                let start = last.span().start;
                let indent = text[..start].rsplit('\n').next().unwrap_or("");
                let indent = if indent.trim().is_empty() {
                    indent
                } else {
                    "  "
                };
                let line = text[..end].rfind('\n').ok_or(UNSAFE)? + 1;
                let needs_comma = !tail.trim_start().starts_with(',');
                text.insert_str(line, &format!("{indent}{n},{newline}"));
                if needs_comma {
                    text.insert(last_end, ',')
                }
            } else {
                text.insert_str(last.span().end, &format!(", {n}"));
            }
        } else {
            text.insert_str(end, n);
        }
    }
    Ok(())
}
