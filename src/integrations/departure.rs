//! A reversible change of defaults before exact removal. Keep the departing
//! product's major alias in place until the installer outcome is known.
use super::*;
use crate::{
    ownership::{Records, key},
    policy,
    repair::Support,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Departure {
    pub actions: Vec<String>,
    changes: Changes,
    obsolete: Vec<AliasRetirement>,
    source: PathBuf,
    removed: Vec<PathBuf>,
}

impl Departure {
    /// Include the receiving vendor's current alias in the same reversible
    /// stage. The global default remains unchanged unless its JDK is leaving.
    pub(crate) fn destination(
        &mut self,
        c: &Config,
        s: &Snapshot,
        next: &mut Records,
        to: &crate::catalog::Key,
        support: &Support,
    ) -> Result<(), String> {
        if !c.links.manage_vendor_current {
            return Ok(());
        }
        let candidates = || s.jdks.iter().filter(|p| p.managed && p.vendor == to.vendor);
        if !candidates().all(|p| support.known(p) && p.alias_valid) {
            return Err("Cannot verify destination vendor defaults".into());
        }
        let j = candidates()
            .filter(|p| support.lines.contains_key(&key(p)))
            .max_by_key(|p| p.major)
            .ok_or("No supported vendor default")?;
        managed_target(s, j)?;
        let path = j
            .home
            .parent()
            .ok_or("Missing vendor root")?
            .join(&c.links.vendor_directory)
            .join(&c.links.vendor_current);
        if self.changes.links.iter().any(|l| same_path(&l.path, &path)) {
            return Err("Default aliases overlap".into());
        }
        self.changes.guard(&j.alias, &j.home, None)?;
        if let Some(l) = next
            .machine
            .links
            .iter()
            .find(|l| same_path(&path, &l.path))
        {
            self.changes.links.push(l.clone());
        }
        self.changes.alias(&path, &j.home, false)?;
        if let Some(link) = self
            .changes
            .links
            .iter()
            .find(|l| same_path(&l.path, &path))
        {
            next.machine.links.retain(|l| !same_path(&l.path, &path));
            next.machine.links.push(link.clone());
        }
        next.machine
            .vendor_defaults
            .retain(|k| k.vendor != to.vendor);
        next.machine.vendor_defaults.push(key(j));
        next.machine.vendor_defaults.sort();
        self.actions.append(&mut self.changes.actions);
        self.actions.append(&mut self.changes.warnings);
        Ok(())
    }

    /// Supply the approved effective configuration and a proposed revision
    /// with the departing product already released. No live writes here.
    pub fn plan(
        c: &Config,
        s: &Snapshot,
        old: &Records,
        next: &mut Records,
        j: &Jdk,
        support: &Support,
        clear_last: bool,
    ) -> Result<Self, String> {
        let mut proposal = next.clone();
        let plan = Self::prepare(
            c,
            s,
            (old, &mut proposal),
            j,
            support,
            clear_last,
            &platform::Machine,
        )?;
        #[cfg(windows)]
        plan.before_path(&std::env::split_paths(&windows::user_path()?).collect::<Vec<_>>())?;
        *next = proposal;
        Ok(plan)
    }

    fn prepare(
        c: &Config,
        s: &Snapshot,
        (old, next): (&Records, &mut Records),
        j: &Jdk,
        support: &Support,
        clear_last: bool,
        reg: &dyn Registry,
    ) -> Result<Self, String> {
        let global = c.links.root.join(&c.links.current);
        let root = j.home.parent().ok_or("Missing vendor root")?;
        let vendor = root
            .join(&c.links.vendor_directory)
            .join(&c.links.vendor_current);
        let source = key(j);
        let active = old.machine.active.as_ref() == Some(&source);
        let vendor_active = old.machine.vendor_defaults.contains(&source);
        let mut plan = Self {
            actions: vec![],
            changes: Changes::default(),
            obsolete: vec![],
            source: j.home.clone(),
            removed: vec![j.alias.clone()],
        };
        let survivors = || s.jdks.iter().filter(|p| p.managed && key(p) != source);
        let clearing_fixed = active
            && clear_last
            && survivors().next().is_none()
            && s.current.strategy == DefaultStrategy::Fixed
            && s.current.fixed_major == Some(j.major)
            && s.current
                .fixed_vendor
                .as_ref()
                .is_none_or(|v| v == &j.vendor);
        let eligible = || survivors().filter(|p| support.lines.contains_key(&key(p)));
        let known = |p: &Jdk| {
            support.known(p) && p.alias_valid && c.distribution.allowed.contains(&p.vendor)
        };
        for path in old
            .machine
            .links
            .iter()
            .filter(|l| same_path(&l.target, &j.home))
            .map(|l| &l.path)
            .chain(
                s.current
                    .aliases
                    .iter()
                    .map(|a| &a.path)
                    .filter(|p| same_home(p, &j.home)),
            )
            .chain(
                [&root.join("latest/jdk-current")]
                    .into_iter()
                    .filter(|p| same_home(p, &j.home)),
            )
        {
            if !same_path(path, &j.alias) && !same_path(path, &global) && !same_path(path, &vendor)
            {
                return Err(format!(
                    "Resolve the reference at {} before removal",
                    path.display()
                ));
            }
        }
        for (path, selected, system) in [(&global, active, true), (&vendor, vendor_active, false)] {
            let mut owned = old
                .machine
                .links
                .iter()
                .filter(|l| same_path(&l.path, path));
            let prior = owned.next();
            if !selected
                && !same_home(path, &j.home)
                && prior.is_none_or(|l| !same_path(&l.target, &j.home))
            {
                continue;
            }
            let link = prior.ok_or_else(|| format!("Unowned reference at {}", path.display()))?;
            if !selected
                || owned.next().is_some()
                || !same_path(&link.target, &j.home)
                || !same_home(path, &j.home)
                || same_path(path, &j.alias)
                || (system && c.default.strategy == DefaultStrategy::Manual && !clearing_fixed)
                || (!system && !c.links.manage_vendor_current)
            {
                return Err(format!(
                    "Resolve the manual or changed default at {}",
                    path.display()
                ));
            }
            if !survivors()
                .filter(|p| system || p.vendor == j.vendor)
                .all(known)
            {
                return Err("Cannot verify all fallback candidates and their support".into());
            }
            let fallback = if system {
                let choice = policy::select_default(c, eligible(), |p| support.lines[&key(p)]);
                if choice.is_none()
                    && (survivors().next().is_some()
                        || c.default.strategy == DefaultStrategy::Fixed)
                {
                    return Err("Resolve the default selection before removing this JDK".into());
                }
                if choice.is_none() && !clear_last {
                    return Err(
                        "Explicit approval is required to clear the last owned global default"
                            .into(),
                    );
                }
                plan.settings(c, path, choice, reg)?;
                next.machine.active = choice.map(key);
                choice
            } else {
                let choice = eligible()
                    .filter(|p| p.vendor == j.vendor)
                    .max_by_key(|p| p.major);
                if let Some(p) = choice {
                    next.machine
                        .vendor_defaults
                        .retain(|k| k.vendor != j.vendor);
                    next.machine.vendor_defaults.push(key(p));
                    next.machine.vendor_defaults.sort();
                }
                choice
            };
            if let Some(p) = fallback {
                managed_target(s, p)?;
                plan.changes.guard(&p.alias, &p.home, None)?;
                plan.changes.links.push(link.clone());
                plan.changes.alias(path, &p.home, system)?;
            } else {
                plan.obsolete.push(AliasRetirement::bind(link)?);
                plan.removed.push(path.clone());
                plan.actions
                    .push(format!("Remove owned default alias {}", path.display()));
            }
        }
        if s.current
            .user_java_home
            .as_ref()
            .is_some_and(|p| same_home(p, &j.home))
        {
            return Err("Resolve the user JAVA_HOME reference before removal".into());
        }
        if (!active || !c.environment.manage_java_home)
            && reg
                .read("JAVA_HOME")?
                .is_some_and(|v| same_home(Path::new(&v.text), &j.home))
        {
            return Err("Resolve the unmanaged JAVA_HOME reference before removal".into());
        }
        next.machine.links.extend(plan.changes.links.clone());
        plan.actions.append(&mut plan.changes.actions);
        Ok(plan)
    }

    fn settings(
        &mut self,
        c: &Config,
        global: &Path,
        fallback: Option<&Jdk>,
        reg: &dyn Registry,
    ) -> Result<(), String> {
        if c.environment.manage_java_home {
            let before = reg
                .read("JAVA_HOME")?
                .filter(|v| same_path(Path::new(&v.text), global))
                .ok_or("Machine JAVA_HOME no longer matches the owned default")?;
            if fallback.is_some() {
                self.changes
                    .unchanged_settings
                    .push(("JAVA_HOME".into(), before));
            } else {
                self.changes.settings.push(Setting {
                    name: "JAVA_HOME".into(),
                    before: Some(before),
                    after: None,
                });
                self.actions.push("Clear owned machine JAVA_HOME".into());
            }
        }
        if c.environment.manage_path {
            let before = reg.read("Path")?.ok_or("Missing machine PATH")?;
            let entries = path_entries(&before.text)?;
            let bin = global.join("bin");
            if !same_path(Path::new(entries[0]), &bin) {
                return Err("Machine PATH no longer starts with the owned bin directory".into());
            }
            if let Some(p) = fallback {
                self.changes.verify_path = Some(p.home.clone());
                self.changes
                    .unchanged_settings
                    .push(("Path".into(), before));
            } else {
                let after = Value {
                    text: entries[1..].join(";"),
                    expand: before.expand,
                };
                self.changes.settings.push(Setting {
                    name: "Path".into(),
                    before: Some(before),
                    after: Some(after),
                });
                self.actions.push(format!(
                    "Remove only the leading {} from machine PATH",
                    bin.display()
                ));
            }
        }
        Ok(())
    }

    #[cfg(any(windows, test))]
    fn before_path(&self, dirs: &[PathBuf]) -> Result<(), String> {
        let leading = self
            .changes
            .settings
            .iter()
            .find(|v| v.name == "Path")
            .and_then(|v| v.before.as_ref())
            .and_then(|v| v.text.split(';').next());
        for (index, dir) in dirs.iter().enumerate() {
            if index == 0 && leading.is_some_and(|bin| same_path(dir, Path::new(bin))) {
                continue;
            }
            let follows_retarget = self
                .changes
                .links
                .iter()
                .any(|l| same_path(dir, &l.path.join("bin")));
            if self.removed.iter().any(|p| same_path(dir, &p.join("bin")))
                || !follows_retarget && same_home(dir, &self.source.join("bin"))
            {
                return Err("A separate PATH entry references a disappearing alias".into());
            }
        }
        Ok(())
    }

    pub fn stage(&mut self) -> Result<(), String> {
        if !cfg!(windows) {
            return Err("Live default changes require Windows".into());
        }
        #[cfg(windows)]
        self.before_path(&std::env::split_paths(&windows::user_path()?).collect::<Vec<_>>())?;
        self.apply_to(&mut platform::Machine)?;
        self.verify()
    }

    fn apply_to(&mut self, reg: &mut dyn Registry) -> Result<(), String> {
        execute(&self.changes, reg)?;
        for edit in &mut self.changes.edits {
            edit.bind_published()?;
        }
        for alias in &self.obsolete {
            alias.hold()?;
        }
        self.check(reg, false)
    }

    fn check(&self, reg: &dyn Registry, finished: bool) -> Result<(), String> {
        self.changes.verify_reused_links()?;
        self.changes.verify_unchanged_settings(reg)?;
        for edit in &self.changes.edits {
            edit.verify()?;
        }
        for delta in &self.changes.settings {
            if reg.read(&delta.name)? != delta.after {
                return Err(format!("Machine {} changed during removal", delta.name));
            }
        }
        for alias in &self.obsolete {
            alias.check_hold(finished)?;
        }
        Ok(())
    }

    pub fn verify(&self) -> Result<(), String> {
        self.check(&platform::Machine, false)?;
        self.verify_environment()
    }

    fn verify_environment(&self) -> Result<(), String> {
        #[cfg(windows)]
        {
            let (path, home) = windows::user_environment()?;
            self.after_environment(
                &std::env::split_paths(&path).collect::<Vec<_>>(),
                home.as_deref(),
            )
        }
        #[cfg(not(windows))]
        Err("Live default verification requires Windows".into())
    }

    #[cfg(any(windows, test))]
    fn after_environment(&self, dirs: &[PathBuf], home: Option<&Path>) -> Result<(), String> {
        // A missing alias cannot be resolved physically. Check its name in
        // the newly constructed environment as well, including user entries.
        for gone in self.removed.iter().chain([&self.source]) {
            if home.is_some_and(|p| same_path(p, gone) || same_home(p, gone)) {
                return Err("Fresh user JAVA_HOME still references the departing JDK".into());
            }
            let bin = gone.join("bin");
            if dirs
                .iter()
                .any(|p| same_path(p, &bin) || same_home(p, &bin))
            {
                return Err("Fresh user PATH still references the departing JDK".into());
            }
        }
        if self.changes.settings.iter().any(|s| s.name == "JAVA_HOME")
            && dirs.iter().any(|dir| {
                dir.to_string_lossy()
                    .to_ascii_lowercase()
                    .contains("%java_home%")
            })
        {
            return Err("Fresh user PATH still depends on the removed JAVA_HOME".into());
        }
        if let Some(selected) = &self.changes.verify_path {
            verify_commands(selected, dirs)?;
        }
        Ok(())
    }

    pub fn rollback(&self) -> Result<(), String> {
        if !cfg!(windows) {
            return Err("Live default rollback requires Windows".into());
        }
        self.undo(&mut platform::Machine)
    }

    fn undo(&self, reg: &mut dyn Registry) -> Result<(), String> {
        for alias in self.obsolete.iter().rev() {
            alias.reinstate()?;
        }
        restore(&self.changes, reg)
    }

    /// Only after proving absence. Safe to replay after partial cleanup.
    pub fn finish(&self) -> Result<(), String> {
        if !cfg!(windows) {
            return Err("Live default cleanup requires Windows".into());
        }
        self.check(&platform::Machine, true)?;
        self.verify_environment()?;
        for alias in &self.obsolete {
            alias.finish()?;
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "departure_tests.rs"]
mod tests;
