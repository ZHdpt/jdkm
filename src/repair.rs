//! Transaction boundary for M3. No package operation is reachable from here.
use crate::{
    Snapshot,
    catalog::Key,
    config::{Config, DefaultSelection, DefaultStrategy},
    integrations::{self, Changes},
    inventory::Jdk,
    lifecycle::Feed,
    ownership::{Records, key},
    platform, policy,
    store::{self, Store, View, Writer},
    toolchains::{self, Edit},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
};
type Checked<T> = Result<T, String>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Job {
    Repair,
    Sync,
    Default(Option<DefaultSelection>),
}

#[derive(Default)]
pub struct Support {
    pub lines: BTreeMap<Key, bool>,
    pub warnings: Vec<String>,
}

impl Support {
    /// Only vendor lifecycle evidence is needed to choose an existing JDK.
    /// A repair never invokes WinGet, even if the network is available.
    pub fn fetch(c: &Config, s: &Snapshot, now: u64) -> Self {
        let mut result = Self::default();
        for v in &c.distribution.allowed {
            let mut jdks = s
                .jdks
                .iter()
                .filter(|j| j.managed && &j.vendor == v)
                .peekable();
            if jdks.peek().is_none() {
                continue;
            }
            let feed = match Feed::fetch(v, &c.network, now) {
                Ok(f) => f,
                Err(e) => {
                    result.warnings.push(format!("{v}: {e}"));
                    continue;
                }
            };
            for j in jdks {
                match feed.line(j.major) {
                    Ok(line) => {
                        result.lines.insert(key(j), line.lts);
                    }
                    Err(e) => result.warnings.push(format!("{v} {}: {e}", j.major)),
                }
            }
        }
        result
    }
    pub fn lts(&self) -> BTreeMap<u32, bool> {
        self.lines.iter().map(|(k, v)| (k.major, *v)).collect()
    }
}

fn choose<'a>(
    c: &Config,
    managed: &[&'a Jdk],
    state: &Records,
    job: &Job,
    support: &Support,
) -> Checked<(Option<&'a Jdk>, Vec<&'a Jdk>)> {
    let all_known = managed.iter().all(|j| support.lines.contains_key(&key(j)));
    let resolved = if c.default.strategy == DefaultStrategy::Manual {
        None
    } else if all_known {
        policy::select_default(c, managed.iter().copied(), |j| support.lines[&key(j)])
    } else if matches!(job, Job::Repair) {
        // Restore an already approved selection even if a feed is unavailable.
        managed
            .iter()
            .copied()
            .find(|j| state.machine.active.as_ref() == Some(&key(j)))
    } else {
        None
    };
    if resolved.is_none()
        && c.default.strategy != DefaultStrategy::Manual
        && matches!(job, Job::Default(_))
    {
        return Err("No verified eligible default. Keep the previous selection. Check the requested target and fresh vendor evidence.".into());
    }
    let mut vendors = vec![];
    if c.links.manage_vendor_current {
        for vendor in &c.distribution.allowed {
            let choices: Vec<_> = managed
                .iter()
                .copied()
                .filter(|j| &j.vendor == vendor)
                .collect();
            let selected = if choices.iter().all(|j| support.lines.contains_key(&key(j))) {
                choices.into_iter().max_by_key(|j| j.major)
            } else {
                choices
                    .into_iter()
                    .find(|j| state.machine.vendor_defaults.contains(&key(j)))
            };
            if let Some(j) = selected {
                vendors.push(j);
            }
        }
    }
    Ok((resolved, vendors))
}

pub struct Proposal {
    pub next: Records,
    pub changes: Changes,
    pub actions: Vec<String>,
    pub warnings: Vec<String>,
    pub sync: bool,
    pub selected: Option<Key>,
    // The edit is recomputed after link repair. Bind it to the file that was
    // reviewed, including absence, so a removed foreign row cannot be claimed.
    xml_input: Option<(PathBuf, Option<String>)>,
    other_inputs: BTreeMap<PathBuf, Option<String>>,
}

pub fn propose(
    c: &Config,
    s: &Snapshot,
    old: &Records,
    job: &Job,
    support: &Support,
    environment: (&str, Option<&str>),
) -> Checked<Proposal> {
    if s.diagnostics
        .iter()
        .any(|d| d.code == "ownership.package_conflict")
    {
        return Err(
            "A recorded JDK no longer matches its installation. Resolve ownership first.".into(),
        );
    }
    let mut next = old.clone();
    let managed: Vec<_> = s.jdks.iter().filter(|j| j.managed).collect();
    let sync = match job {
        Job::Sync if !c.maven.enabled => return Err("Maven integration is disabled".into()),
        Job::Sync => true,
        Job::Repair => c.maven.enabled && c.maven.auto_sync,
        Job::Default(_) => false,
    };
    let mut report = Proposal {
        next: old.clone(),
        changes: Changes::default(),
        actions: vec![],
        warnings: support.warnings.clone(),
        sync,
        selected: None,
        xml_input: None,
        other_inputs: s.maven.other_inputs.clone(),
    };
    if managed.is_empty() && !matches!(job, Job::Default(_)) {
        report
            .warnings
            .push("No managed JDKs. No integration changes are authorized.".into());
        report.sync = false;
        return Ok(report);
    }
    if !matches!(job, Job::Sync) {
        let (selected, vendors) = choose(c, &managed, old, job, support)?;
        if selected.is_none() && c.default.strategy != DefaultStrategy::Manual {
            report
                .warnings
                .push("No new default selected. Existing machine settings are preserved.".into());
        }
        let (path, home) = environment;
        let changes = integrations::plan(c, s, &old.machine.links, selected, &vendors, path, home)?;
        next.machine.links = changes.links.clone();
        if let Some(j) = selected {
            next.machine.active = Some(key(j));
            report.selected = Some(key(j));
        }
        for j in vendors {
            next.machine
                .vendor_defaults
                .retain(|v| v.vendor != j.vendor);
            next.machine.vendor_defaults.push(key(j));
        }
        next.machine.vendor_defaults.sort();
        if let Job::Default(rule) = job {
            next.machine.selection = rule.clone();
            if c.default.strategy == DefaultStrategy::Manual {
                next.machine.active = None;
            }
            if old.machine.selection != *rule {
                report
                    .actions
                    .push("Save the approved default selection rule".into());
            }
        }
        report.actions.extend(changes.actions.clone());
        report.warnings.extend(changes.warnings.clone());
        report.changes = changes;
    }
    if sync {
        let file = s
            .maven
            .target
            .as_deref()
            .ok_or("Cannot resolve Maven target")?;
        report.xml_input = Some((file.to_owned(), observed(file)?));
        if s.jdks.iter().any(|j| j.managed && !j.alias_valid) && matches!(job, Job::Repair) {
            report
                .actions
                .push("Recheck Maven toolchains after alias verification".into());
        } else {
            let edit = toolchains::plan(c, s, next.entries(c), &support.lts())?;
            if edit.changed() {
                report.actions.push(format!(
                    "Synchronize owned toolchains in {}",
                    edit.file.display()
                ));
            }
            report.warnings.extend(edit.warnings);
        }
    }
    report.next = next;
    Ok(report)
}

// The journal contains registry values and local paths. Never render it to
// stdout. No XML bytes, proxy settings or command lines are recorded.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Operation {
    schema: u32,
    sid: String,
    base: Option<String>,
    next: Records,
    changes: Changes,
    xml: Option<Xml>,
    verified: bool,
}
#[derive(Serialize, Deserialize)]
struct Xml {
    file: PathBuf,
    before: Option<String>,
    after: String,
    installation: bool,
}

fn journal(store: &Store) -> PathBuf {
    store.machine.join("private").join("repair.json")
}
fn save(file: &Path, op: &Operation) -> Checked<()> {
    let bytes = serde_json::to_vec(op).map_err(|e| e.to_string())?;
    store::write_atomic(file, &bytes)
}
fn finish(file: &Path) -> Checked<()> {
    fs::remove_file(file).map_err(|e| format!("Cannot clear repair journal: {e}"))
}
fn observed(file: &Path) -> Checked<Option<String>> {
    if !crate::paths::is_local(file) {
        return Err("Maven inspection requires a local path".into());
    }
    #[cfg(windows)]
    platform::guard(file)?;
    let f = match fs::File::open(file) {
        Ok(f) => f,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    if !f.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err("Expected a regular Maven file".into());
    }
    let mut b = vec![];
    f.take(4 * 1024 * 1024 + 1)
        .read_to_end(&mut b)
        .map_err(|e| e.to_string())?;
    if b.len() > 4 * 1024 * 1024 {
        return Err("Maven file exceeds the maximum size".into());
    }
    store::fingerprint(&b).map(Some)
}

/// Resolve only the recorded operation. Never re-run a package command or
/// overwrite XML that a user has changed since the interrupted sync.
pub fn recover(store: &Store, writer: &Writer<'_>) -> Checked<()> {
    writer.recover()?;
    let path = journal(store);
    let file = match fs::File::open(&path) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.to_string()),
    };
    let mut op: Operation = serde_json::from_reader(file.take(16 * 1024 * 1024))
        .map_err(|_| "Damaged repair journal. Review backups before another write.")?;
    if op.schema != 1 || op.sid != store.sid {
        return Err("Recovery requires the original account and a supported journal".into());
    }
    let view = store.read()?;
    if let Some(xml) = &op.xml {
        let actual = if xml.installation {
            observed(&xml.file)?
        } else {
            platform::as_user(|| observed(&xml.file))?
        };
        if actual.as_ref() == Some(&xml.after) {
            op.verified = true;
        } else if actual != xml.before || op.verified {
            return Err(
                "Toolchains changed after interruption. Preserve the file and review its backup."
                    .into(),
            );
        }
    }
    if view.revision != op.base {
        if !op.verified || Records::decode(&view)? != op.next {
            return Err("Unexpected ownership revision during recovery".into());
        }
    } else if op.verified {
        op.next.publish(writer, &view)?;
    } else if !op.changes.actions.is_empty() {
        integrations::rollback(&op.changes)?;
    }
    finish(&path)
}

fn publish_xml(store: &Store, op: &mut Operation, edit: &Edit, installation: bool) -> Checked<()> {
    op.xml = Some(Xml {
        file: edit.file.clone(),
        before: edit.before.as_deref().map(store::fingerprint).transpose()?,
        after: store::fingerprint(&edit.after)?,
        installation,
    });
    save(&journal(store), op)?;
    if installation {
        platform::machine_target(&edit.file)?;
        toolchains::apply(edit, &store.machine.join("private/backups"))
    } else {
        platform::as_user(|| toolchains::apply(edit, &store.user.join("backups")))
    }
}

/// Call under the single-writer lock, after rechecking the user's plan.
pub fn execute(
    store: &Store,
    writer: &Writer<'_>,
    view: &View,
    c: &Config,
    proposal: &Proposal,
    support: &Support,
    rescan: impl Fn() -> Checked<Snapshot>,
) -> Checked<()> {
    let path = journal(store);
    if store.read()? != *view || path.try_exists().map_err(|e| e.to_string())? {
        return Err("State changed or recovery required before repair".into());
    }
    if proposal.actions.is_empty() && proposal.next == Records::decode(view)? {
        return Ok(());
    }
    let mut op = Operation {
        schema: 1,
        sid: store.sid.clone(),
        base: view.revision.clone(),
        next: proposal.next.clone(),
        changes: proposal.changes.clone(),
        xml: None,
        verified: false,
    };
    save(&path, &op)?;
    let result = (|| {
        if !op.changes.actions.is_empty() {
            integrations::apply(&op.changes)?;
        }
        let snapshot = rescan()?;
        if snapshot
            .diagnostics
            .iter()
            .any(|d| d.code == "ownership.package_conflict")
        {
            return Err("Product changed during repair".into());
        }
        if proposal.sync {
            let edit = toolchains::plan(c, &snapshot, op.next.entries(c), &support.lts())?;
            let current_input = (
                edit.file.clone(),
                edit.before.as_deref().map(store::fingerprint).transpose()?,
            );
            if proposal.xml_input.as_ref() != Some(&current_input)
                || proposal.other_inputs != snapshot.maven.other_inputs
            {
                return Err("Maven input changed after planning. No XML written.".into());
            }
            op.next.replace_entries(c, edit.records.clone());
            if edit.changed() {
                publish_xml(store, &mut op, &edit, c.maven.target == "installation")?;
            }
        }
        op.verified = true;
        save(&path, &op)?;
        op.next.publish(writer, view)?;
        finish(&path)
    })();
    if let Err(e) = result {
        return match recover(store, writer) {
            Ok(()) => Err(format!(
                "{e}. Recorded work reconciled. Inspect the current state."
            )),
            Err(other) => Err(format!("{e}. Recovery required: {other}")),
        };
    }
    Ok(())
}
