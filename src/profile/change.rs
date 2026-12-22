//! Journal the reviewed operations and both file fingerprints. Keep raw TOML
//! (including any private network settings) out of operation journals.
use super::{Config, Edit, edit, publish, read};
use crate::store::{Store, Writer, fingerprint};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    before: String,
    after: String,
    edits: Vec<Edit>,
}

fn utf8(bytes: &[u8]) -> Result<&str, String> {
    std::str::from_utf8(bytes).map_err(|_| "Expected a UTF-8 profile".into())
}

impl Change {
    pub fn prepare(before: &[u8], edits: &[Edit]) -> Result<Self, String> {
        let desired = edit(utf8(before)?, edits)?;
        Ok(Self {
            before: fingerprint(before)?,
            after: fingerprint(desired.as_bytes())?,
            edits: edits.to_vec(),
        })
    }

    pub fn changed(&self) -> bool {
        self.before != self.after
    }

    fn current(&self, store: &Store) -> Result<Vec<u8>, String> {
        let raw = read(&store.machine.join("config.toml"))?;
        if self.edits.contains(&Edit::Init) && raw.as_ref().is_some_and(Vec::is_empty) {
            return Err("Initialization requires an absent machine profile".into());
        }
        Ok(raw.unwrap_or_default())
    }

    /// Before starting any side effects, only the original bytes are valid.
    pub fn check(&self, store: &Store) -> Result<(), String> {
        if fingerprint(&self.current(store)?)? != self.before {
            return Err("Machine profile changed. Refresh the preview.".into());
        }
        Ok(())
    }

    /// Recovery may observe an already-published edit. Never rebase an
    /// approved change on top of a concurrent edit or an unknown file.
    fn resolve(&self, store: &Store) -> Result<(Vec<u8>, String), String> {
        let raw = self.current(store)?;
        let hash = fingerprint(&raw)?;
        let desired = if hash == self.after {
            utf8(&raw)?.to_owned()
        } else {
            if hash != self.before {
                return Err(
                    "Machine profile changed. Restore the reviewed profile before recovery.".into(),
                );
            }
            let desired = edit(utf8(&raw)?, &self.edits)?;
            if fingerprint(desired.as_bytes())? != self.after {
                return Err("Cannot reproduce the approved profile change".into());
            }
            desired
        };
        Ok((raw, desired))
    }

    pub fn proposed(&self, store: &Store) -> Result<Config, String> {
        let (_, desired) = self.resolve(store)?;
        Config::parse(&desired)
    }

    pub fn publish(&self, store: &Store, writer: &Writer<'_>) -> Result<(), String> {
        let (raw, desired) = self.resolve(store)?;
        publish(store, writer, &raw, &desired)
    }
}
