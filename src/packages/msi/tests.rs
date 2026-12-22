use super::*;
use crate::{Diagnostic, retention::tests::sample};
use std::cell::{Cell, RefCell};

struct Fake {
    details: Checked<Option<Details>>,
    status: u32,
    calls: RefCell<Vec<String>>,
    inspections: RefCell<Vec<bool>>,
}

impl Fake {
    fn new(product: &Product) -> Self {
        Self {
            details: Ok(Some(product.expected.clone())),
            status: 0,
            calls: RefCell::default(),
            inspections: RefCell::default(),
        }
    }
}

impl Backend for Fake {
    fn inspect(&self, _: &str, all_users: bool) -> Checked<Option<Details>> {
        self.inspections.borrow_mut().push(all_users);
        self.details.clone()
    }
    fn configure(&self, code: &str) -> Checked<u32> {
        self.calls.borrow_mut().push(code.into());
        Ok(self.status)
    }
}

fn oracle() -> (Snapshot, Key) {
    let (_, mut s) = sample(&[21, 27]);
    let j = &mut s.jdks[0];
    j.vendor = "oracle".into();
    j.version = "21.0.12".into();
    j.runtime_version = Some("21.0.12+7-LTS-205".into());
    let r = j.registration.as_mut().unwrap();
    r.product_code = "{4D090225-3565-56C2-8ECB-9153E42067C3}".into();
    r.version = "21.0.12.0".into();
    r.display_name = "Java(TM) SE Development Kit 21.0.12 (64-bit)".into();
    r.publisher = "Oracle Corporation".into();
    (s, Key::new(21, "oracle"))
}

fn ok() -> Checked<()> {
    Ok(())
}

#[test]
fn exact_machine_code_is_dynamic_across_vendors_and_patch_releases() {
    let (s, k) = oracle();
    for (i, key) in [(0, k), (1, Key::new(27, "temurin"))] {
        let product = Product::resolve(&s, &key).unwrap();
        let native = Fake::new(&product);
        product.verify_with(&native, false).unwrap();
        assert!(native.calls.borrow().is_empty());
        let reviewed = Cell::new(false);
        let approval = || {
            assert_eq!(*native.inspections.borrow(), [false, true]);
            assert!(native.calls.borrow().is_empty());
            reviewed.set(true);
            Ok(())
        };
        assert_eq!(
            product.dispatch(&native, ok, ok, approval).unwrap(),
            Outcome::Success
        );
        assert!(reviewed.get());
        let code = &s.jdks[i].registration.as_ref().unwrap().product_code;
        assert_eq!(&*native.calls.borrow(), std::slice::from_ref(code));
    }
}

#[test]
fn incomplete_or_conflicting_inventory_never_authorizes_an_msi_call() {
    for issue in [
        "unowned",
        "wrong arch",
        "changed home",
        "noncandidate",
        "dangling",
        "duplicate",
        "malformed",
        "missing runtime",
        "empty runtime",
        "incomplete",
    ] {
        let (mut s, k) = oracle();
        let code = s.jdks[0]
            .registration
            .as_ref()
            .unwrap()
            .product_code
            .clone();
        let j = &mut s.jdks[0];
        match issue {
            "unowned" => j.managed = false,
            "wrong arch" => j.architecture = "x86".into(),
            "changed home" => j.home = "another".into(),
            "noncandidate" => j.status = "conflict".into(),
            "dangling" => j.alias_valid = false,
            "missing runtime" => j.runtime_version = None,
            "empty runtime" => j.runtime_version = Some(String::new()),
            "duplicate" => {
                s.jdks[1].registration.as_mut().unwrap().product_code = code.to_lowercase()
            }
            "malformed" => j
                .registration
                .as_mut()
                .unwrap()
                .product_code
                .push_str("\0 REMOVE=ALL"),
            _ => s
                .diagnostics
                .push(Diagnostic::warning("registry.partial", "incomplete")),
        }
        assert!(Product::resolve(&s, &k).is_err(), "{issue}");
    }
}

#[test]
fn identity_is_checked_again_after_the_last_pin_query() {
    let (s, k) = oracle();
    let product = Product::resolve(&s, &k).unwrap();
    for issue in [
        "absent",
        "user collision",
        "version",
        "name",
        "publisher",
        "location",
    ] {
        let mut native = Fake::new(&product);
        product.verify_with(&native, true).unwrap();
        let mut details = product.expected.clone();
        match issue {
            "version" => details.version.push('1'),
            "name" => details.display_name.push('X'),
            "publisher" => details.publisher.push('X'),
            "location" => details.location.push("unexpected"),
            _ => {}
        }
        native.details = match issue {
            "absent" => Ok(None),
            "user collision" => Err("Additional per-user registration".into()),
            _ => Ok(Some(details)),
        };
        assert!(
            product
                .dispatch(&native, ok, ok, || panic!("cannot journal a launch"))
                .is_err()
        );
        assert!(native.calls.borrow().is_empty());
    }
}

#[test]
fn changed_pin_busy_source_or_revoked_full_enrollment_prevents_launch() {
    let (s, k) = oracle();
    let product = Product::resolve(&s, &k).unwrap();
    for block in ["pin", "in use", "revoked"] {
        let native = Fake::new(&product);
        let guard = |name: &str| {
            if block == name {
                Err(name.to_owned())
            } else {
                Ok(())
            }
        };
        let result = product.dispatch(
            &native,
            || guard("pin"),
            || guard("in use"),
            || guard("revoked"),
        );
        assert_eq!(result.unwrap_err(), block);
        assert!(native.calls.borrow().is_empty());
    }
}

#[test]
fn exactly_one_attempt_even_when_the_msi_result_is_uncertain() {
    let (s, k) = oracle();
    let product = Product::resolve(&s, &k).unwrap();
    for status in [0, 3010, 1641, 1603, 1618, 1625, 1605, 0xffff_ffff] {
        let mut native = Fake::new(&product);
        native.status = status;
        let actual = product.dispatch(&native, ok, ok, ok).unwrap();
        assert_eq!(native.calls.borrow().len(), 1);
        match status {
            0 => assert_eq!(actual, Outcome::Success),
            3010 | 1641 => assert_eq!(actual, Outcome::Restart),
            1603 | 1618 | 1625 => assert!(matches!(actual, Outcome::Failed(_))),
            _ => assert!(matches!(actual, Outcome::Indeterminate(_))),
        }
    }
}

#[test]
fn registry_disappearance_does_not_prove_msi_removal() {
    let (s, k) = oracle();
    let product = Product::resolve(&s, &k).unwrap();
    let mut native = Fake::new(&product);
    assert!(absent_with(&native, &product.code).is_err());
    native.details = Err("Installer service unavailable".into());
    assert!(absent_with(&native, &product.code).is_err());
    native.details = Ok(None);
    absent_with(&native, &product.code).unwrap();
    assert!(absent_with(&native, "").is_err());
    assert!(native.calls.borrow().is_empty());
}
