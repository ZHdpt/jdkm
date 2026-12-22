//! Native Windows Installer calls for one reviewed machine product.
//! Policy, authority, journaling and interpretation of exit codes live above.
use super::{Backend, Checked, Details, product_code};
use crate::platform;
use std::{
    path::PathBuf,
    ptr::{null, null_mut},
};
use windows_sys::{
    Win32::{
        Foundation::{ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, ERROR_UNKNOWN_PRODUCT},
        System::ApplicationInstallationAndServicing::*,
    },
    core::{PCWSTR, w},
};

pub(super) struct Native;

#[cfg(test)]
mod tests;

fn product(code: &str) -> Checked<Vec<u16>> {
    Ok(product_code(code)?.encode_utf16().chain([0]).collect())
}

/// Query the exact product in all installation contexts. Enumerating a
/// second row is already enough to disprove uniqueness.
fn machine_instance(code: &[u16], everyone: bool) -> Checked<bool> {
    let sid = if everyone { w!("S-1-1-0") } else { null() };
    unique_machine(code, |index, found, context| {
        // SAFETY: product and optional SID are NUL-terminated. The code
        // buffer holds 38 GUID characters plus NUL, and both optional SID
        // outputs are omitted. Both calls execute on the same thread.
        unsafe {
            MsiEnumProductsExW(
                code.as_ptr(),
                sid,
                MSIINSTALLCONTEXT_ALL as u32,
                index,
                found.as_mut_ptr(),
                context,
                null_mut(),
                null_mut(),
            )
        }
    })
}

fn unique_machine(
    code: &[u16],
    mut query: impl FnMut(u32, &mut [u16; 39], &mut MSIINSTALLCONTEXT) -> u32,
) -> Checked<bool> {
    for index in 0..=1 {
        let mut found = [0u16; 39];
        let mut context = MSIINSTALLCONTEXT_NONE;
        let status = query(index, &mut found, &mut context);
        match status {
            // An exact-code lookup can report unknown product instead of
            // an empty enumeration. After one match this would be a race.
            ERROR_UNKNOWN_PRODUCT if index == 0 => return Ok(false),
            ERROR_NO_MORE_ITEMS => return Ok(index == 1),
            ERROR_SUCCESS if context == MSIINSTALLCONTEXT_MACHINE && found.as_slice() == code => {}
            ERROR_SUCCESS => return Err("Per-user or unexpected Windows Installer product".into()),
            other => {
                return Err(format!(
                    "Cannot enumerate Windows Installer contexts ({other})"
                ));
            }
        }
    }
    Err("Duplicate Windows Installer registration".into())
}

/// Bound the allocation independently of the property's reported length.
/// Refuse missing, truncated or malformed UTF-16 instead of coercing it.
fn property(code: &[u16], name: PCWSTR) -> Checked<String> {
    let mut buf = vec![0u16; 32_768];
    let mut len = buf.len() as u32;
    // SAFETY: product and property are NUL-terminated. Per-machine queries
    // require a null user SID. len initially includes room for the terminator.
    let status = unsafe {
        MsiGetProductInfoExW(
            code.as_ptr(),
            null(),
            MSIINSTALLCONTEXT_MACHINE,
            name,
            buf.as_mut_ptr(),
            &mut len,
        )
    };
    let len = len as usize;
    if status != ERROR_SUCCESS
        || len == 0
        || len >= buf.len()
        || buf[len] != 0
        || buf[..len].contains(&0)
    {
        return Err(format!(
            "Missing or invalid Windows Installer product information ({status})"
        ));
    }
    String::from_utf16(&buf[..len])
        .map_err(|_| "Invalid UTF-16 in Windows Installer identity".into())
}

struct RestoreUi(INSTALLUILEVEL);

impl Drop for RestoreUi {
    fn drop(&mut self) {
        // SAFETY: this level was returned by MsiSetInternalUI. The null
        // owner argument leaves the previous owner window unchanged.
        unsafe { MsiSetInternalUI(self.0, null_mut()) };
    }
}

impl Backend for Native {
    fn inspect(&self, code: &str, all_users: bool) -> Checked<Option<Details>> {
        let id = product(code)?;
        // An Everyone query can omit advertised-only unmanaged products.
        // Also check the calling account, which can see its own advertisements.
        let present = machine_instance(&id, false)?;
        if all_users && machine_instance(&id, true)? != present {
            return Err("Windows Installer machine identity changed during inspection".into());
        }
        if !present {
            return Ok(None);
        }
        platform::verify_machine_msi(code)?;
        if property(&id, INSTALLPROPERTY_PRODUCTSTATE)? != INSTALLSTATE_DEFAULT.to_string() {
            return Err("Windows Installer product is advertised or not fully installed".into());
        }
        Ok(Some(Details {
            version: property(&id, INSTALLPROPERTY_VERSIONSTRING)
                .map_err(|e| format!("MSI version: {e}"))?,
            display_name: property(&id, INSTALLPROPERTY_INSTALLEDPRODUCTNAME)
                .map_err(|e| format!("MSI name: {e}"))?,
            publisher: property(&id, INSTALLPROPERTY_PUBLISHER)
                .map_err(|e| format!("MSI publisher: {e}"))?,
            location: PathBuf::from(
                property(&id, INSTALLPROPERTY_INSTALLLOCATION)
                    .map_err(|e| format!("MSI location: {e}"))?,
            ),
        }))
    }

    fn configure(&self, code: &str) -> Checked<u32> {
        let id = product(code)?;
        // SAFETY: the caller serializes configuration under the machine
        // writer lock. A null owner preserves the existing owner window.
        let previous = unsafe { MsiSetInternalUI(INSTALLUILEVEL_NONE, null_mut()) };
        if previous == INSTALLUILEVEL_NOCHANGE {
            return Err("Cannot select silent Windows Installer mode".into());
        }
        let _restore = RestoreUi(previous);
        // SAFETY: both strings are NUL-terminated and live through the call.
        // Return every installer result verbatim, including errors and restarts.
        Ok(unsafe {
            MsiConfigureProductExW(
                id.as_ptr(),
                INSTALLLEVEL_DEFAULT,
                INSTALLSTATE_ABSENT,
                w!("REBOOT=ReallySuppress MSIRESTARTMANAGERCONTROL=DisableShutdown"),
            )
        })
    }
}
