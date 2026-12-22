//! The GA index includes archived releases. Cross-check it against the
//! published Adoptium support table, treating markup changes as unknown.
use super::utc;
use std::collections::BTreeMap;

#[derive(Debug)]
pub(super) struct Window {
    pub lts: bool,
    pub ended: bool,
    pub first: u64,
    pub end: u64,
}

fn month(raw: &str) -> Option<u64> {
    let (name, year) = raw.strip_prefix("{month-")?.split_once("} ")?;
    let n = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ]
    .iter()
    .position(|s| *s == name)?
        + 1;
    if year.len() != 4 || !year.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    utc(&format!("{year}-{n:02}-01T00:00:00Z")).ok()
}

fn row(lines: &[&str]) -> Option<(u32, Window)> {
    let mut lines = lines.iter().copied();
    let title = lines.next()?.strip_prefix("| Java ")?;
    let lts = title.ends_with(" (LTS)");
    let major = title
        .strip_suffix(" (LTS)")
        .unwrap_or(title)
        .parse::<u32>()
        .ok()?;
    let first = month(lines.next()?.strip_prefix("| ")?)?;
    let latest = month(lines.next()?.strip_prefix("| ")?.strip_suffix(" +")?)?;
    lines
        .next()?
        .strip_prefix("[.small]#jdk")?
        .strip_suffix('#')?;
    let next = lines.next()?.strip_prefix("| ")?;
    let ended = next == "EOSL^[2]^";
    let due = if ended {
        latest
    } else {
        let due = month(next.strip_suffix(" +")?)?;
        lines
            .next()?
            .strip_prefix("[.small]#jdk")?
            .strip_suffix('#')?;
        due
    };
    let end = lines.next()?.strip_prefix("| ")?;
    let end = month(if lts {
        end.strip_prefix("{at-least} ")?
    } else {
        end
    })?;
    (lines.next().is_none() && first <= latest && latest <= due && due <= end && first < end)
        .then_some((
            major,
            Window {
                lts,
                ended,
                first,
                end,
            },
        ))
}

pub(super) fn parse(raw: &str) -> Result<BTreeMap<u32, Window>, String> {
    let invalid = "Unrecognized or ambiguous Adoptium support table";
    let mut sections = raw.split("|===");
    let table = sections.nth(1).ok_or(invalid)?;
    if sections.count() != 1 {
        return Err(invalid.into());
    }
    let lines: Vec<_> = table.lines().map(str::trim).collect();
    let mut rows = lines.split(|s| s.is_empty()).filter(|r| !r.is_empty());
    let header = rows.next().ok_or(invalid)?;
    let fields = header.join(" ");
    let mut rest = fields.as_str();
    for key in [
        "java-version",
        "first-availability",
        "latest-release",
        "next-release-due",
        "end-of-availability",
    ] {
        rest = rest
            .trim_start()
            .strip_prefix('|')
            .ok_or(invalid)?
            .trim_start()
            .strip_prefix(&format!("{{col-{key}}}"))
            .ok_or(invalid)?;
    }
    if rest.trim() != "^[1]^" {
        return Err(invalid.into());
    }
    let mut result = BTreeMap::new();
    for lines in rows {
        let (major, window) = row(lines).ok_or(invalid)?;
        if result.insert(major, window).is_some() {
            return Err(invalid.into());
        }
    }
    if result.is_empty() {
        return Err(invalid.into());
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_duplicate_rows_reordered_columns_and_unrecognized_dates() {
        let raw = include_str!("../../tests/fixtures/lifecycle/support.adoc");
        let duplicate = raw.replace("| Java 27", "| Java 26");
        for invalid in [
            duplicate,
            raw.replace("next-release-due", "latest-release"),
            raw.replace("month-jan", "month-xyz"),
            raw.replace("EOSL^[2]^", "pending"),
            raw.replace("|===", ""),
        ] {
            assert!(parse(&invalid).is_err());
        }
    }
}
