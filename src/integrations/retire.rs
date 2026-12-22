//! Remove one approved Temurin major alias. Check the reparse point itself,
//! including its file ID, even after the installer removes the destination.
use super::*;
use std::hash::{BuildHasher, RandomState};

/// Bind the reviewed alias and physical directory to their original file IDs.
/// This guard is read-only, including for an installer-owned Oracle junction.
pub(crate) fn guard_retirement(j: &Jdk) -> Result<impl Fn() -> Result<(), String> + use<>, String> {
    let mut checks = Changes::default();
    let kind = (cfg!(windows) && j.vendor == "oracle").then_some(Kind::Junction);
    checks.guard(&j.alias, &j.home, kind)?;
    Ok(move || checks.verify_reused_links())
}

/// The process PATH can predate a default change. Verify both tools in a
/// newly built user environment and also check entries after the first match.
pub(crate) fn verify_retirement_path(
    default: Option<&Path>,
    predecessor: Option<&Path>,
) -> Result<(), String> {
    #[cfg(windows)]
    {
        let path = windows::user_path()?;
        let dirs: Vec<_> = std::env::split_paths(&path).collect();
        if let Some(home) = predecessor {
            let bin = home.join("bin");
            if dirs.iter().any(|p| same_home(p, &bin)) {
                return Err("Fresh user PATH still references the predecessor".into());
            }
        }
        if let Some(home) = default {
            verify_commands(home, &dirs)?;
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (default, predecessor);
        Err("Verifying a live user PATH requires Windows".into())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AliasRetirement {
    link: OwnedLink,
    parent: Id,
    file: Id,
    nonce: u64,
}

fn parent(link: &OwnedLink) -> Result<&Path, String> {
    let dir = link.path.parent().ok_or("Missing alias directory")?;
    let base = dir.parent().ok_or("Missing vendor directory")?;
    let name = link.target.file_name().ok_or("Missing installation name")?;
    // The caller matches the configured major pattern and the approved JDK.
    // Independently exclude Oracle junctions, the system default and indirect
    // redirects. An adopted relative link may target a sibling of latest.
    if !base
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case("Eclipse Adoptium"))
        || !same_path(&link.target, &base.join(name))
        || !link
            .path
            .file_name()
            .is_some_and(|n| n.to_string_lossy().contains(|c: char| c.is_ascii_digit()))
        || !(same_path(&link.raw, &link.target)
            || same_path(&link.raw, &Path::new("..").join(name)))
    {
        return Err("Expected a direct Temurin major alias".into());
    }
    Ok(dir)
}

fn file_id(path: &Path) -> Result<Id, String> {
    platform::id(path).map_err(|e| format!("Cannot verify alias identity ({e})"))
}

impl AliasRetirement {
    /// Save in the private transaction journal before invoking the installer.
    pub fn capture(link: &OwnedLink) -> Result<Self, String> {
        parent(link)?;
        Self::bind(link)
    }

    pub(super) fn bind(link: &OwnedLink) -> Result<Self, String> {
        let parent = links::directory(link.path.parent().ok_or("Missing alias directory")?)?;
        let file = file_id(&link.path)?;
        let Some((kind, raw)) = links::inspect(&link.path)? else {
            return Err("Missing owned alias".into());
        };
        if kind != link.kind || !same_path(&raw, &link.raw) {
            return Err("The owned alias changed".into());
        }
        let guard = Self {
            // Preserve the OS spelling, including any Windows namespace prefix.
            link: OwnedLink {
                raw,
                ..link.clone()
            },
            parent,
            file,
            nonce: RandomState::new().hash_one(&link.path),
        };
        guard.verify(&link.path)?;
        if links::inspect(&guard.stage())?.is_some() {
            return Err("Alias retirement staging path is occupied".into());
        }
        Ok(guard)
    }

    fn stage(&self) -> PathBuf {
        self.link
            .path
            .with_file_name(format!(".jdkm-{:016x}-retire", self.nonce))
    }

    fn check_parent(&self) -> Result<(), String> {
        if links::directory(self.link.path.parent().ok_or("Missing alias directory")?)?
            != self.parent
        {
            return Err("Alias parent changed during retirement".into());
        }
        Ok(())
    }

    fn verify(&self, path: &Path) -> Result<(), String> {
        self.check_parent()?;
        if !links::inspect(path)?.is_some_and(|(kind, raw)| {
            kind == self.link.kind && raw.as_os_str() == self.link.raw.as_os_str()
        }) || file_id(path)? != self.file
        {
            return Err("Alias was changed or replaced during retirement".into());
        }
        Ok(())
    }

    /// Call only after confirming product removal. Replaying after a crash
    /// checks both journaled names and never unlinks an unexpected replacement.
    pub fn remove(&self) -> Result<(), String> {
        parent(&self.link)?;
        self.check_parent()?;
        if links::inspect(&self.link.path)?.is_some() {
            self.hold()?;
        }
        self.finish()
    }

    pub(super) fn hold(&self) -> Result<(), String> {
        self.verify(&self.link.path)?;
        platform::rename(&self.link.path, &self.stage())
            .map_err(|e| format!("Cannot stage alias removal ({e})"))?;
        self.check_hold(false)
    }

    pub(super) fn check_hold(&self, finished: bool) -> Result<(), String> {
        self.check_parent()?;
        if links::inspect(&self.link.path)?.is_some() {
            return Err("Obsolete alias has been replaced".into());
        }
        if !finished || links::inspect(&self.stage())?.is_some() {
            self.verify(&self.stage())?;
        }
        Ok(())
    }

    pub(super) fn reinstate(&self) -> Result<(), String> {
        self.check_parent()?;
        if links::inspect(&self.stage())?.is_some() {
            self.check_hold(false)?;
            platform::rename(&self.stage(), &self.link.path)
                .map_err(|e| format!("Cannot restore alias ({e})"))?;
        }
        self.verify(&self.link.path)
    }

    pub(super) fn finish(&self) -> Result<(), String> {
        self.check_hold(true)?;
        let stage = self.stage();
        if links::inspect(&stage)?.is_some() {
            self.verify(&stage)?;
            links::remove_known(&stage, &self.link)?;
        }
        self.check_parent()?;
        if links::inspect(&self.link.path)?.is_some() || links::inspect(&stage)?.is_some() {
            return Err("Alias retirement was interrupted by another edit".into());
        }
        Ok(())
    }
}

/// For an immediate removal under the writer lock. Across an uninstall, use
/// AliasRetirement::capture before the operation and keep the guard in state.
pub fn remove_owned(link: &OwnedLink) -> Result<(), String> {
    AliasRetirement::capture(link)?.remove()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(root: &Path) -> OwnedLink {
        let base = root.join("Eclipse Adoptium");
        let alias = base.join("latest/jdk-26");
        let home = base.join("jdk-26.0.2-hotspot");
        fs::create_dir_all(alias.parent().unwrap()).unwrap();
        fs::create_dir(&home).unwrap();
        if cfg!(windows) {
            platform::create(&alias, Kind::Junction, &home).unwrap();
        } else {
            platform::create(&alias, Kind::Symbolic, Path::new("../jdk-26.0.2-hotspot")).unwrap();
        }
        adopt(&alias, &home).unwrap()
    }

    #[test]
    fn recovers_after_rename_with_dangling_target() {
        let temp = tempfile::tempdir().unwrap();
        let link = fixture(temp.path());
        let guard = AliasRetirement::capture(&link).unwrap();
        fs::remove_dir(&link.target).unwrap();
        let saved = serde_json::to_vec(&guard).unwrap();
        platform::rename(&link.path, &guard.stage()).unwrap();
        let restored: AliasRetirement = serde_json::from_slice(&saved).unwrap();
        restored.remove().unwrap();
        restored.remove().unwrap();
        assert!(links::inspect(&link.path).unwrap().is_none());
        assert!(links::inspect(&guard.stage()).unwrap().is_none());
    }

    #[test]
    fn excludes_oracle_junctions_and_current_aliases() {
        let temp = tempfile::tempdir().unwrap();
        let link = fixture(temp.path());
        for relative in ["Java/latest/jdk-26", "Eclipse Adoptium/latest/jdk-current"] {
            let path = temp.path().join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            platform::create(&path, link.kind, &link.target).unwrap();
            let candidate = adopt(&path, &link.target).unwrap();
            assert!(remove_owned(&candidate).is_err());
            assert!(same_home(&path, &link.target));
        }
    }

    #[test]
    fn rejects_replaced_link_to_same_target_and_non_links() {
        let temp = tempfile::tempdir().unwrap();
        let link = fixture(temp.path());
        let guard = AliasRetirement::capture(&link).unwrap();
        let (_, mut snapshot) = crate::retention::tests::sample(&[26]);
        let j = &mut snapshot.jdks[0];
        j.alias = link.path.clone();
        j.home = link.target.clone();
        let before_launch = guard_retirement(j).unwrap();
        before_launch().unwrap();
        platform::rename(&link.path, &link.path.with_file_name("other")).unwrap();
        platform::create(&link.path, link.kind, &link.raw).unwrap();
        assert!(before_launch().is_err());
        assert!(guard.remove().is_err());
        assert!(same_home(&link.path, &link.target));
        remove_owned(&link).unwrap();
        assert!(link.target.is_dir());
        fs::create_dir(&link.path).unwrap();
        assert!(remove_owned(&link).is_err());
        assert!(link.path.is_dir());
    }
}
