//! Public, read-only summaries of maintenance runs. Never persist a Report:
//! it carries installer URLs, free text, local paths and MSI product codes.
//! History has no role in recovery, package ownership or authorization.
use crate::{
    catalog::{Key, package_version},
    config::Config,
    ownership::Records,
    packages::{self, Checked, Report},
    plan::Action,
    store::{self, Store, Writer},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const FILE: &str = "history.json";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Run {
    observed_at: u64,
    actor: String,
    authorization: String,
    mode: String,
    exit_code: u8,
    result: String,
    actions: Vec<Item>,
    warnings: Vec<String>,
    blockers: usize,
    retirements: Option<Vec<Deadline>>,
    unresolved: bool,
    advice: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Item {
    kind: String,
    target: Option<Key>,
    from: Option<String>,
    to: Option<String>,
    outcome: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Deadline {
    predecessor: Key,
    successor: Key,
    eligible_after: Option<u64>,
}

impl From<&Action> for Item {
    fn from(action: &Action) -> Self {
        let version = |value: &Option<String>| {
            value
                .as_ref()
                .filter(|v| package_version(v, action.target.major).is_some())
                .cloned()
        };
        Self {
            kind: match action.kind {
                "install" | "update" | "retire" | "repair" | "remove" | "save" | "release"
                | "restore" | "uninstall" | "replace" => action.kind,
                _ => "other",
            }
            .into(),
            target: action.target.id().ok().map(|_| action.target.clone()),
            from: version(&action.from),
            to: version(&action.to),
            outcome: match action.outcome {
                "verified" | "not run" | "deferred" | "unverified" | "preview" | "retired" => {
                    action.outcome
                }
                _ => "unknown",
            }
            .into(),
        }
    }
}

fn deadlines(store: &Store, config: &Config) -> Checked<Vec<Deadline>> {
    Records::decode(&store.read()?)?
        .machine
        .transitions
        .into_iter()
        .map(|t| {
            t.predecessor.id()?;
            t.successor.id()?;
            Ok(Deadline {
                eligible_after: t.deadline(config).ok(),
                predecessor: t.predecessor,
                successor: t.successor,
            })
        })
        .collect()
}

fn warning(code: &str) -> String {
    match code {
        "catalog.lag"
        | "catalog.unavailable"
        | "default.held"
        | "inventory.unmanaged"
        | "feature.pending"
        | "feature.unavailable"
        | "feature.advanced"
        | "feature.held"
        | "reconciliation.review"
        | "ownership.missing"
        | "ownership.package_conflict"
        | "release.absent"
        | "replace.external"
        | "replace.partial"
        | "release.required"
        | "policy.eol"
        | "maintenance.integration"
        | "policy.frozen"
        | "policy.reuse"
        | "policy.superseded"
        | "policy.migration"
        | "winget.pinned"
        | "retention.pending"
        | "retention.retired"
        | "retention.held" => code,
        _ => "other",
    }
    .into()
}

fn read(store: &Store, config: &Config, now: u64, keep_pending: bool) -> Checked<Vec<Run>> {
    let mut runs: Vec<Run> = store::load(&store.machine.join(FILE))?.unwrap_or_default();
    let lifetime = u64::from(config.report.retention_days) * 86_400;
    runs.retain_mut(|run| {
        run.unresolved &= keep_pending;
        run.unresolved || now.saturating_sub(run.observed_at) < lifetime
    });
    Ok(runs)
}

/// Call before releasing the maintenance writer. Always retain the original
/// operation's exit code if recording its summary also fails.
pub fn append(
    store: &Store,
    writer: &Writer<'_>,
    config: &Config,
    mode: &str,
    scheduled: bool,
    report: &Report,
) -> Checked<()> {
    append_at(store, writer, config, mode, scheduled, report, crate::now())
}

fn append_at(
    store: &Store,
    _writer: &Writer<'_>,
    config: &Config,
    mode: &str,
    scheduled: bool,
    report: &Report,
    now: u64,
) -> Checked<()> {
    if !config.report.enabled {
        return Ok(());
    }
    let mode = match mode {
        "install" | "update" | "check" | "patch" | "maintain" | "full" | "repair" | "retire"
        | "release" | "restore" | "uninstall" | "replace" => mode,
        _ => return Err("Unknown maintenance mode".into()),
    };
    let (result, advice) = match report.exit_code {
        0 => ("completed", None),
        2 => ("invalid", Some("Check the command and machine profile.")),
        3 => (
            "deferred",
            Some("Review blockers in a fresh preview and retry."),
        ),
        4 => (
            "failed",
            Some("Inspect jdkm doctor and preview jdkm repair before retrying."),
        ),
        5 => (
            "restart_required",
            Some("Restart Windows, then preview jdkm repair."),
        ),
        _ => return Err("Unknown maintenance outcome".into()),
    };
    // A pending journal has its own lifetime. Never inspect or modify its
    // contents here. Reclaim old summaries only after the journal clears.
    let unresolved = packages::pending(store)? || crate::repair::pending(store)?;
    let mut runs = read(store, config, now, unresolved)?;
    if config.report.retention_days != 0 || unresolved {
        runs.insert(
            0,
            Run {
                observed_at: now,
                actor: store::fingerprint(store.sid.as_bytes())?,
                authorization: if scheduled {
                    "enrollment"
                } else {
                    "interactive"
                }
                .into(),
                mode: mode.into(),
                exit_code: report.exit_code,
                result: result.into(),
                advice: advice.map(Into::into),
                actions: report.plan.actions.iter().map(Item::from).collect(),
                warnings: report
                    .plan
                    .warnings
                    .iter()
                    .map(|w| warning(&w.code))
                    .collect(),
                blockers: report.plan.blockers.len(),
                // An unavailable ownership view must not hide the run failure.
                retirements: deadlines(store, config).ok(),
                unresolved,
            },
        );
    }
    store::save(&store.machine.join(FILE), &runs)
}

/// Newest first. A deferred operation or restart is not a failed run.
pub fn query(store: &Store, config: &Config, last: Option<usize>, failed: bool) -> Checked<Value> {
    // Ordinary readers never need access to the private journals.
    let mut runs = read(store, config, crate::now(), true)?;
    if failed {
        runs.retain(|run| matches!(run.exit_code, 2 | 4));
    }
    if let Some(n) = last {
        runs.truncate(n);
    }
    serde_json::to_value(runs).map_err(|_| "Cannot render history".into())
}

pub fn latest(store: &Store, config: &Config) -> Checked<Option<Value>> {
    Ok(query(store, config, Some(1), false)?.get(0).cloned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Diagnostic, retention::Transition};
    use serde_json::json;
    use std::fs;

    fn fixture(root: &std::path::Path) -> Store {
        Store {
            machine: root.join("machine"),
            user: root.join("user"),
            sid: "PRIVATE-account".into(),
        }
    }

    #[test]
    fn reads_and_disabled_reporting_leave_no_history() {
        let temp = tempfile::tempdir().unwrap();
        let store = fixture(temp.path());
        let mut config = Config::default();
        assert_eq!(query(&store, &config, None, false).unwrap(), json!([]));
        assert!(latest(&store, &config).unwrap().is_none());
        assert!(!store.machine.exists());
        let writer = store.lock().unwrap();
        config.report.enabled = false;
        append(&store, &writer, &config, "patch", true, &Report::default()).unwrap();
        assert!(!store.machine.join(FILE).exists());
    }

    #[test]
    fn redacts_untrusted_fields_and_reports_features_separately_from_patches() {
        let temp = tempfile::tempdir().unwrap();
        let store = fixture(temp.path());
        let writer = store.lock().unwrap();
        let config = Config::default();
        let view = store.read().unwrap();
        let mut records = Records::decode(&view).unwrap();
        records.machine.transitions.push(Transition {
            predecessor: Key::new(24, "oracle"),
            successor: Key::new(25, "oracle"),
            product_code: "PRIVATE-code".into(),
            verified_at: 200,
            eol_at: Some(100),
        });
        writer
            .commit(&view, &json!(records.machine), &json!(records.user))
            .unwrap();
        let mut report = Report::default();
        report.plan.actions.push(Action {
            kind: "update",
            target: Key::new(21, "temurin"),
            from: Some("21.0.6.1".into()),
            to: Some("21.0.7.1".into()),
            outcome: "verified",
            reason: "PRIVATE-details".into(),
            policy: "PRIVATE-source",
            depends_on: vec!["PRIVATE-dependency".into()],
            path: Some("PRIVATE-path".into()),
        });
        let mut invalid = report.plan.actions[0].clone();
        invalid.target.vendor = "PRIVATE-vendor".into();
        invalid.to = Some("PRIVATE-version".into());
        invalid.outcome = "PRIVATE-outcome";
        report.plan.actions.push(invalid);
        report.plan.blockers.push("http://PRIVATE-proxy".into());
        report
            .plan
            .warnings
            .push(Diagnostic::warning("feature.unavailable", "PRIVATE-info"));
        report
            .plan
            .warnings
            .push(Diagnostic::warning("PRIVATE-name", "PRIVATE-info"));
        append(&store, &writer, &config, "patch", true, &report).unwrap();
        let last = latest(&store, &config).unwrap().unwrap();
        assert_eq!(last["authorization"], "enrollment");
        assert_eq!(last["actions"][0]["from"], "21.0.6.1");
        assert_eq!(last["actions"][0]["outcome"], "verified");
        assert_eq!(last["warnings"][0], "feature.unavailable");
        assert_eq!(last["retirements"][0]["eligible_after"], 200 + 7 * 86_400);
        assert!(
            !fs::read_to_string(store.machine.join(FILE))
                .unwrap()
                .contains("PRIVATE")
        );
    }

    #[test]
    fn filters_failures_before_limiting_and_preserves_newest_first_order() {
        let temp = tempfile::tempdir().unwrap();
        let store = fixture(temp.path());
        let writer = store.lock().unwrap();
        let c = Config::default();
        for exit_code in [4, 3, 5, 0] {
            let report = Report {
                exit_code,
                ..Default::default()
            };
            append(&store, &writer, &c, "maintain", false, &report).unwrap();
        }
        let last = query(&store, &c, Some(2), false).unwrap();
        assert_eq!(last.as_array().unwrap().len(), 2);
        assert_eq!(last[0], latest(&store, &c).unwrap().unwrap());
        assert_eq!(last[1]["result"], "restart_required");
        let failed = query(&store, &c, Some(1), true).unwrap();
        assert_eq!(failed[0]["result"], "failed");
        assert!(failed[0]["advice"].is_string());
    }

    #[test]
    fn repair_closes_the_pending_flag_without_rewriting_the_original_outcome() {
        let root = tempfile::tempdir().unwrap();
        let store = fixture(root.path());
        let writer = store.lock().unwrap();
        let c = Config::default();
        let journal = store.machine.join("private/package.json");
        fs::create_dir(journal.parent().unwrap()).unwrap();
        fs::write(&journal, "test pending").unwrap();
        append(
            &store,
            &writer,
            &c,
            "update",
            false,
            &Report {
                exit_code: 4,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(latest(&store, &c).unwrap().unwrap()["unresolved"], true);
        fs::remove_file(journal).unwrap();
        append(&store, &writer, &c, "repair", false, &Report::default()).unwrap();
        let runs = query(&store, &c, None, false).unwrap();
        assert_eq!(runs[0]["mode"], "repair");
        assert_eq!(runs[0]["result"], "completed");
        assert_eq!(runs[1]["result"], "failed");
        assert_eq!(runs[1]["unresolved"], false);
    }
    #[test]
    fn expiry_uses_report_days_and_preserves_unresolved_journals() {
        let temp = tempfile::tempdir().unwrap();
        let store = fixture(temp.path());
        let writer = store.lock().unwrap();
        let mut c = Config::default();
        c.report.retention_days = 1;
        let report = Report::default();
        append_at(&store, &writer, &c, "check", true, &report, 1).unwrap();
        let journal = store.machine.join("private/package.json");
        fs::create_dir(journal.parent().unwrap()).unwrap();
        fs::write(&journal, "PRIVATE-journal").unwrap();
        let failure = Report {
            exit_code: 4,
            ..Default::default()
        };
        append_at(&store, &writer, &c, "patch", true, &failure, 2).unwrap();
        let path = store.machine.join(FILE);
        let before = fs::read(&path).unwrap();
        assert_eq!(read(&store, &c, 86_400, true).unwrap().len(), 2);
        assert_eq!(read(&store, &c, 86_401, true).unwrap().len(), 1);
        assert_eq!(latest(&store, &c).unwrap().unwrap()["result"], "failed");
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(fs::read_to_string(&journal).unwrap(), "PRIVATE-journal");
        fs::remove_file(journal).unwrap();
        append(&store, &writer, &c, "maintain", false, &report).unwrap();
        assert_eq!(store::load::<Vec<Run>>(&path).unwrap().unwrap().len(), 1);
    }

    #[test]
    fn corrupt_history_is_never_silently_overwritten() {
        let temp = tempfile::tempdir().unwrap();
        let store = fixture(temp.path());
        let writer = store.lock().unwrap();
        let c = Config::default();
        let path = store.machine.join(FILE);
        fs::write(&path, "damaged").unwrap();
        assert!(latest(&store, &c).is_err());
        assert!(append(&store, &writer, &c, "check", true, &Report::default()).is_err());
        assert_eq!(fs::read_to_string(path).unwrap(), "damaged");
    }
}
