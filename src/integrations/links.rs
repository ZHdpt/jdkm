use super::*;

// Re-check the physical parent chain on each write and bind the nearest
// existing ancestor and destination to the identities seen by the planner.
pub(super) fn directory(path: &Path) -> Result<Id, String> {
    let (parent, id) = anchor(path)?;
    if !same_path(&parent, path) {
        return Err(format!("Missing directory {}", path.display()));
    }
    Ok(id)
}

fn anchor(path: &Path) -> Result<(PathBuf, Id), String> {
    if !is_local(path) || path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(format!("Invalid local directory {}", path.display()));
    }
    let mut nearest = None;
    for p in path.ancestors() {
        match p.symlink_metadata() {
            Ok(m) if m.is_dir() && !platform::reparse(&m) => {
                if nearest.is_none() {
                    nearest = Some((p.into(), platform::id(p).map_err(err)?));
                }
            }
            Ok(_) => return Err(format!("Unsafe alias parent or JDK home {}", p.display())),
            Err(e) if e.kind() == io::ErrorKind::NotFound && nearest.is_none() => {}
            Err(e) => return Err(err(e)),
        }
    }
    nearest.ok_or_else(|| "Missing local root".into())
}

fn err(e: io::Error) -> String {
    format!("Alias verification or replacement failed ({e})")
}

pub(super) fn inspect(path: &Path) -> Result<Option<(Kind, PathBuf)>, String> {
    match path.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(err(e)),
        Ok(m) if !platform::reparse(&m) => Err(format!(
            "Refusing to replace a non-link at {}",
            path.display()
        )),
        Ok(_) => Ok(Some((
            platform::kind(path).map_err(err)?,
            fs::read_link(path).map_err(err)?,
        ))),
    }
}

fn matches(path: &Path, link: &OwnedLink) -> Result<bool, String> {
    Ok(inspect(path)?.is_some_and(|(kind, raw)| kind == link.kind && same_path(&raw, &link.raw)))
}

fn check_absent(path: &Path) -> Result<(), String> {
    if inspect(path)?.is_some() {
        return Err(format!("Unexpected alias at {}", path.display()));
    }
    Ok(())
}

pub(super) fn remove_known(path: &Path, expected: &OwnedLink) -> Result<(), String> {
    if !matches(path, expected)? {
        return Err(format!("Cannot safely unlink {}", path.display()));
    }
    platform::unlink(path).map_err(err)
}

#[derive(Clone, Debug, Serialize, Deserialize, Eq, PartialEq)]
pub(super) struct Edit {
    anchor: (PathBuf, Id),
    prior: Option<(OwnedLink, Id)>,
    next: OwnedLink,
    destination: Id,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    published: Option<Id>,
    nonce: u64,
}

impl Changes {
    pub(super) fn alias(&mut self, path: &Path, home: &Path, global: bool) -> Result<(), String> {
        use std::hash::{BuildHasher, RandomState};
        let parent = path.parent().ok_or("Missing alias parent")?;
        let anchor = anchor(parent)?;
        let position = self.links.iter().position(|l| same_path(&l.path, path));
        let existing = position.map(|i| self.links[i].clone());
        let prior = if let Some((kind, raw)) = inspect(path)? {
            let Some(record) = existing.as_ref() else {
                if !global && same_home(path, home) {
                    self.warnings
                        .push(format!("Reusing unmanaged alias {}", path.display()));
                    return self.guard(path, home, None);
                }
                return Err(format!(
                    "Unmanaged alias {} requires explicit review",
                    path.display()
                ));
            };
            if kind != record.kind || !same_path(&raw, &record.raw) {
                return Err(format!(
                    "Owned alias {} was changed externally",
                    path.display()
                ));
            }
            if same_path(&record.target, home) && same_home(path, home) {
                return self.guard(path, home, Some(record.kind));
            }
            Some((record.clone(), platform::id(path).map_err(err)?))
        } else {
            None
        };
        let initial_kind = if cfg!(windows) {
            Kind::Junction
        } else {
            Kind::Symbolic
        };
        let kind = existing.as_ref().map(|l| l.kind).unwrap_or(initial_kind);
        if global && kind != initial_kind {
            return Err("System current must be a directory junction".into());
        }
        let next = OwnedLink {
            path: path.into(),
            target: home.into(),
            kind,
            raw: home.into(),
        };
        let edit = Edit {
            anchor,
            prior,
            next: next.clone(),
            destination: directory(home)?,
            published: None,
            nonce: RandomState::new().hash_one(path),
        };
        edit.preflight()?;
        self.actions.push(format!(
            "Set alias       {}\nTarget          {}",
            path.display(),
            home.display()
        ));
        self.edits.push(edit);
        match position {
            Some(i) => self.links[i] = next,
            None => self.links.push(next),
        }
        Ok(())
    }
}

impl Edit {
    fn sibling(&self, label: &str) -> PathBuf {
        self.next
            .path
            .with_file_name(format!(".jdkm-{:016x}-{label}", self.nonce))
    }

    fn validate_parent(&self) -> Result<(), String> {
        let parent = self.next.path.parent().ok_or("Missing alias parent")?;
        if !parent.starts_with(&self.anchor.0) || directory(&self.anchor.0)? != self.anchor.1 {
            return Err(format!(
                "Alias parent changed for {}",
                self.next.path.display()
            ));
        }
        anchor(parent)?;
        Ok(())
    }

    fn prior_matches(&self, path: &Path) -> Result<(), String> {
        if let Some((link, id)) = &self.prior {
            if !matches(path, link)? || platform::id(path).map_err(err)? != *id {
                return Err(format!("Alias identity changed at {}", path.display()));
            }
            Ok(())
        } else {
            check_absent(path)
        }
    }

    pub(super) fn preflight(&self) -> Result<(), String> {
        self.validate_parent()?;
        let path = &self.next.path;
        if directory(&self.next.target)? != self.destination {
            return Err(format!("Target changed for {}", path.display()));
        }
        self.prior_matches(path)?;
        check_absent(&self.sibling("stage"))?;
        check_absent(&self.sibling("old"))
    }

    pub(super) fn publish(&self) -> Result<(), String> {
        self.preflight()?;
        let path = &self.next.path;
        let parent = path.parent().ok_or("Missing alias parent")?;
        fs::create_dir_all(parent).map_err(err)?;
        let parent_id = directory(parent)?;
        let stage = self.sibling("stage");
        let old = self.sibling("old");
        platform::create(&stage, self.next.kind, &self.next.raw).map_err(err)?;
        if !matches(&stage, &self.next)?
            || !same_home(&stage, &self.next.target)
            || directory(parent)? != parent_id
            || directory(&self.next.target)? != self.destination
        {
            return Err(format!(
                "Staged alias or parent changed at {}",
                path.display()
            ));
        }
        self.prior_matches(path)?;
        if self.prior.is_some() {
            platform::rename(path, &old).map_err(err)?;
            self.prior_matches(&old)?;
        }
        platform::rename(&stage, path).map_err(err)?;
        self.verify()?;
        if let Some((prior, _)) = &self.prior {
            self.prior_matches(&old)?;
            remove_known(&old, prior)?;
        }
        Ok(())
    }

    // Removal has a second durable checkpoint after publishing defaults.
    // Bind the actual alias as well as its destination across the installer.
    pub(super) fn bind_published(&mut self) -> Result<(), String> {
        self.published = Some(platform::id(&self.next.path).map_err(err)?);
        self.verify()
    }

    fn check_identity(&self) -> Result<(), String> {
        if let Some(expected) = self.published
            && platform::id(&self.next.path).map_err(err)? != expected
        {
            return Err(format!(
                "Staged alias replaced at {}",
                self.next.path.display()
            ));
        }
        Ok(())
    }

    pub(super) fn verify(&self) -> Result<(), String> {
        self.validate_parent()?;
        self.check_identity()?;
        if !matches(&self.next.path, &self.next)?
            || !same_home(&self.next.path, &self.next.target)
            || directory(&self.next.target)? != self.destination
        {
            return Err(format!(
                "Alias verification failed for {}",
                self.next.path.display()
            ));
        }
        Ok(())
    }

    pub(super) fn restore(&self) -> Result<(), String> {
        self.validate_parent()?;
        let path = &self.next.path;
        let stage = self.sibling("stage");
        let old = self.sibling("old");
        if inspect(&stage)?.is_some() {
            remove_known(&stage, &self.next)?;
        }
        let current = inspect(path)?;
        if let Some((previous, _)) = &self.prior {
            if matches(path, previous)? {
                return Ok(());
            }
            if current.is_some() {
                self.check_identity()?;
            }
            if inspect(&old)?.is_some() {
                self.prior_matches(&old)?;
            } else {
                if current.is_none() {
                    return Err("Cannot verify the previous alias after interruption".into());
                }
                if !matches(path, &self.next)? {
                    return Err(format!(
                        "Unrecognized alias at {} during recovery",
                        path.display()
                    ));
                }
                // A later action failed after successful publication and cleanup.
                // Restore the original kind, including an adopted relative link.
                platform::create(&old, previous.kind, &previous.raw).map_err(err)?;
            }
            if current.is_some() {
                remove_known(path, &self.next)?;
            }
            platform::rename(&old, path).map_err(err)?;
            if !matches(path, previous)? {
                return Err("Previous alias could not be restored".into());
            }
        } else if current.is_some() {
            remove_known(path, &self.next)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_after_old_link_rename_restores_the_previous_target() {
        let root = tempfile::tempdir().unwrap();
        let first = root.path().join("first");
        let next = root.path().join("next");
        let alias = root.path().join("jdk-current");
        fs::create_dir(&first).unwrap();
        fs::create_dir(&next).unwrap();
        // Relative symlink on Linux, junction on an ordinary Windows account.
        let kind = if cfg!(windows) {
            Kind::Junction
        } else {
            Kind::Symbolic
        };
        let original = if cfg!(windows) {
            first.as_path()
        } else {
            Path::new("first")
        };
        platform::create(&alias, kind, original).unwrap();
        let link = adopt(&alias, &first).unwrap();
        let mut changes = Changes {
            links: vec![link.clone()],
            ..Default::default()
        };
        changes.alias(&alias, &next, false).unwrap();
        let edit = &changes.edits[0];
        platform::create(&edit.sibling("stage"), kind, &next).unwrap();
        platform::rename(&alias, &edit.sibling("old")).unwrap();
        edit.restore().unwrap();
        edit.restore().unwrap();
        assert_eq!(adopt(&alias, &first).unwrap(), link);
        assert!(!edit.sibling("stage").exists());
        assert!(!edit.sibling("old").exists());
        assert!(first.is_dir() && next.is_dir());
    }
}
