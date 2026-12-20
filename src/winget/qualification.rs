//! A WinGet product-code filter selects a package. Its MSI uninstaller can
//! then process every product code associated with the installed version.
use super::{Key, Winget, execute::unpinned, lines, pins};
use std::collections::BTreeMap;

struct RemovalTarget {
    id: &'static str,
    code: &'static str,
    installed: &'static str,
    display_name: &'static str,
    publisher: &'static str,
}

// Only exact machine MSI registrations demonstrated in isolation tests.
// Record DisplayVersion, which can differ from the WinGet offer.
const VERIFIED: &[RemovalTarget] = &[
    RemovalTarget {
        id: "Oracle.JDK.26",
        code: "{C5146493-47CC-5A33-8909-9C4F6DECCCA3}",
        installed: "26.0.2.0",
        display_name: "Java(TM) SE Development Kit 26.0.2 (64-bit)",
        publisher: "Oracle Corporation",
    },
    RemovalTarget {
        id: "EclipseAdoptium.Temurin.26.JDK",
        code: "{B6E51852-9ECE-4920-84FA-14BC895BFD8E}",
        installed: "26.0.2.101",
        display_name: "Eclipse Temurin JDK with Hotspot 26.0.2.1+1 (x64)",
        publisher: "Eclipse Adoptium",
    },
];

impl RemovalTarget {
    fn matches_details(&self, text: &str) -> bool {
        let mut rows = lines(text);
        let title = format!("{} [{}]", self.display_name, self.id);
        if rows.next() != Some(title.as_str()) {
            return false;
        }
        let mut fields = BTreeMap::new();
        for row in rows {
            let Some((name, value)) = row.split_once(": ") else {
                return false;
            };
            if value.is_empty() || fields.insert(name, value).is_some() {
                return false;
            }
        }
        let local = format!(r"ARP\Machine\X64\{}", self.code);
        fields.remove("Version") == Some(self.installed)
            && fields.remove("Publisher") == Some(self.publisher)
            && fields.remove("Local Identifier") == Some(local.as_str())
            && fields
                .remove("Product Code")
                .is_some_and(|v| v.eq_ignore_ascii_case(self.code))
            && fields.remove("Installer Category") == Some("msi")
            && fields.remove("Installed Scope") == Some("Machine")
            && fields.into_iter().all(|(name, value)| match name {
                "Upgrade Code" | "Installed Locale" | "Installed Location" => true,
                "Installed Architecture" => value == "X64",
                "Origin Source" => value == "winget",
                _ => false,
            })
    }
}

impl Winget {
    /// Check before staging references and again before invoking WinGet.
    pub(crate) fn qualified_removal(
        &self,
        key: &Key,
        code: &str,
        installed: &str,
    ) -> Result<(), String> {
        let id = key.id()?;
        let unqualified = || {
            format!(
                "Manual cleanup only. Exact WinGet removal has not been qualified for {id} {installed} on this system."
            )
        };
        let target = VERIFIED
            .iter()
            .find(|t| t.id == id && t.code == code && t.installed == installed)
            .ok_or_else(unqualified)?;
        if !self.removal_details
            || !self.pins_supported
            || (self.msi_removal_build)(code)? != (26100, 10270)
            || !lines(&(self.run)(&["--version"])?).eq(["v1.30.320"])
        {
            return Err(unqualified());
        }
        let details = self.query(&["list"], &id, &["--scope", "machine", "--details"])?;
        if !target.matches_details(&details) {
            return Err("Cannot verify a single exact installed WinGet MSI product".into());
        }
        unpinned(pins(&self.query(&["pin", "list"], &id, &[])?, &id))?;
        // The two provider queries may block. Recheck WindowsInstaller and
        // both registry views before returning to the local launch guard.
        if (self.msi_removal_build)(code)? != (26100, 10270) {
            return Err(unqualified());
        }
        Ok(())
    }
}
