//! Synthetic native responses only. No installer calls.
use super::*;
use windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED;

fn id() -> Vec<u16> {
    product("{12345678-1234-1234-1234-12345678abcd}").unwrap()
}

#[test]
fn missing_product_and_unreadable_enumeration_are_distinct() {
    for empty in [ERROR_UNKNOWN_PRODUCT, ERROR_NO_MORE_ITEMS] {
        assert!(
            !unique_machine(&id(), |index, _, _| {
                assert_eq!(index, 0);
                empty
            })
            .unwrap()
        );
    }
    assert!(unique_machine(&id(), |_, _, _| ERROR_ACCESS_DENIED).is_err());
    assert!(product("{bad}\0").is_err());
}

#[test]
fn require_one_exact_machine_instance_and_a_complete_enumeration() {
    let code = id();
    assert_eq!(
        String::from_utf16(&code).unwrap(),
        "{12345678-1234-1234-1234-12345678ABCD}\0"
    );
    for (first, last, second, valid) in [
        (
            MSIINSTALLCONTEXT_MACHINE,
            ERROR_NO_MORE_ITEMS,
            MSIINSTALLCONTEXT_NONE,
            true,
        ),
        (
            MSIINSTALLCONTEXT_MACHINE,
            ERROR_UNKNOWN_PRODUCT,
            MSIINSTALLCONTEXT_NONE,
            false,
        ),
        (
            MSIINSTALLCONTEXT_MACHINE,
            ERROR_ACCESS_DENIED,
            MSIINSTALLCONTEXT_NONE,
            false,
        ),
        (
            MSIINSTALLCONTEXT_MACHINE,
            ERROR_SUCCESS,
            MSIINSTALLCONTEXT_USERMANAGED,
            false,
        ),
        (
            MSIINSTALLCONTEXT_MACHINE,
            ERROR_SUCCESS,
            MSIINSTALLCONTEXT_MACHINE,
            false,
        ),
        (
            MSIINSTALLCONTEXT_USERUNMANAGED,
            ERROR_NO_MORE_ITEMS,
            MSIINSTALLCONTEXT_NONE,
            false,
        ),
    ] {
        let result = unique_machine(&code, |index, found, context| {
            found.copy_from_slice(&code);
            if index == 0 {
                *context = first;
                ERROR_SUCCESS
            } else {
                *context = second;
                last
            }
        });
        if valid {
            assert_eq!(result, Ok(true))
        } else {
            assert!(result.is_err())
        }
    }
    assert!(
        unique_machine(&code, |_, _, context| {
            *context = MSIINSTALLCONTEXT_MACHINE;
            ERROR_SUCCESS
        })
        .is_err()
    );
}
