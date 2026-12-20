use super::*;
use crate::{config::Network, host::Registration, lifecycle::Line, winget::tests::*};
use std::sync::{Arc, Mutex};

type Calls = Arc<Mutex<Vec<Vec<String>>>>;
const PRODUCT: &str = "{00000000-0000-0000-0000-000000000027}";

fn fixture(mode: &'static str, pin: &'static str, status: u32) -> (Winget, Calls) {
    let calls = Calls::default();
    let record = calls.clone();
    let proxy = "http://proxy.invalid:3128";
    let mut w = Winget::check(
        &Network {
            mode: mode.into(),
            url: (mode == "proxy").then(|| proxy.into()),
        },
        Box::new(move |args| {
            match args {
                ["--version"] => return Ok("v1.30.320".into()),
                ["settings", "export"] => {
                    return Ok(r#"{"adminSettings":{"ProxyCommandLineOptions":true}}"#.into());
                }
                [.., "--help"] => {
                    return Ok(format!(
                        "{HELP} --silent --installer-type --no-upgrade --product-code"
                    ));
                }
                _ => {}
            }
            assert_eq!(args.contains(&"--no-proxy"), mode == "direct");
            assert_eq!(
                args.windows(2).any(|w| w == ["--proxy", proxy]),
                mode == "proxy"
            );
            let en = args.contains(&EN_ID);
            Ok(match args {
                ["show", ..] if args.contains(&"--versions") => {
                    if en {
                        EN_VERSIONS
                    } else {
                        ZH_VERSIONS
                    }
                }
                ["show", ..] => {
                    if en {
                        EN_DETAILS
                    } else {
                        ZH_DETAILS
                    }
                }
                ["list", ..] => {
                    if en {
                        EN_LIST
                    } else {
                        ZH_LIST
                    }
                }
                ["pin", "list", ..] => pin,
                _ => panic!("Unexpected preflight invocation"),
            }
            .into())
        }),
    )
    .unwrap();
    w.mutate = Box::new(move |args| {
        record
            .lock()
            .unwrap()
            .push(args.iter().map(|v| v.to_string()).collect());
        Ok(Outcome::from_exit(status))
    });
    (w, calls)
}

fn evidence(w: &Winget, temurin: bool, upgrade: bool) -> Evidence {
    let (vendor, n, installed, latest) = if temurin {
        ("temurin", 17, "17.0.20.101", "17.0.21.1+2")
    } else {
        ("oracle", 27, "27.0.0.0", "27.0.1.1")
    };
    let key = Key::new(n, vendor);
    let version = upgrade.then_some(installed);
    let mut offer = w.lookup(&key.id().unwrap(), n, version).unwrap();
    if upgrade {
        offer.pinned = Some(false);
    }
    Evidence::confirm(
        key,
        Line {
            latest: latest.into(),
            source: "fixture".into(),
            license: None,
            lts: temurin,
            review_by: None,
        },
        offer,
        version,
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
    .unwrap()
}

#[test]
fn revoked_permission_after_the_last_query_prevents_dispatch() {
    let (w, records) = fixture("direct", "There are no pins configured.", 0);
    let op = PackageOperation::Install(evidence(&w, true, false));
    assert_eq!(
        w.change_authorized(&op, &|| Err("revoked".into())),
        Err("revoked".into())
    );
    assert!(records.lock().unwrap().is_empty());
}
#[test]
fn exact_single_package_command_is_scoped_and_preserves_the_network_route() {
    for (mode, temurin, upgrade) in [
        ("direct", false, false),
        ("system", false, true),
        ("proxy", true, true),
        ("proxy", true, false),
    ] {
        let (w, records) = fixture(mode, "There are no pins configured.", 0);
        let e = evidence(&w, temurin, upgrade);
        let op = if upgrade {
            PackageOperation::Upgrade(e.clone())
        } else {
            PackageOperation::Install(e.clone())
        };
        assert_eq!(w.change(&op), Ok(Outcome::Success));
        let mut expected = vec![
            if upgrade { "upgrade" } else { "install" },
            "--source",
            "winget",
            "--exact",
            "--scope",
            "machine",
            "--silent",
            "--disable-interactivity",
        ];
        if !upgrade {
            expected.push("--no-upgrade");
        }
        expected.extend([
            "--id",
            &e.id,
            "--version",
            &e.available,
            "--architecture",
            "x64",
            "--installer-type",
            "wix",
        ]);
        match mode {
            "proxy" => expected.extend(["--proxy", "http://proxy.invalid:3128"]),
            "direct" => expected.push("--no-proxy"),
            _ => {}
        }
        assert_eq!(*records.lock().unwrap(), [expected]);
    }
}

#[test]
fn a_changed_pin_hash_scope_or_version_stops_before_the_installer() {
    for pin in ["Pins\nOracle.JDK.27 gating", "bad pin response"] {
        let (w, records) = fixture("system", pin, 0);
        let error = w
            .change(&PackageOperation::Upgrade(evidence(&w, false, true)))
            .unwrap_err();
        assert!(error.contains("pin"));
        assert!(records.lock().unwrap().is_empty());
    }
    let (mut w, records) = fixture("system", "There are no pins configured.", 0);
    let e = evidence(&w, false, true);
    assert!(w.change(&PackageOperation::Install(e.clone())).is_err());
    for change in [
        "hash",
        "version",
        "vendor",
        "pinned",
        "expired",
        "downgrade",
    ] {
        let mut changed = e.clone();
        match change {
            "hash" => changed.sha256 = "1".repeat(64),
            "version" => changed.available = "27.0.2.0".into(),
            "vendor" => changed.key.vendor = "temurin".into(),
            "pinned" => changed.pinned = Some(true),
            "expired" => changed.observed_at = 0,
            _ => changed.available = "27.0.0.0".into(),
        }
        assert!(w.change(&PackageOperation::Upgrade(changed)).is_err());
    }
    w.run = Box::new(|args| {
        assert_eq!(args, ["upgrade", "--help"]);
        Ok(HELP.into())
    });
    assert!(w.change(&PackageOperation::Upgrade(e)).is_err());
    assert!(records.lock().unwrap().is_empty());
}

#[test]
fn failure_and_restart_never_trigger_a_second_command_or_a_direct_retry() {
    for (code, reason) in [
        (0x8A150041, "agreements"),
        (0x8A150046, "agreements"),
        (0x8A150011, "integrity"),
        (1602, "cancelled"),
        (0x8A15003A, "policy"),
        (1603, "failed"),
    ] {
        let (w, calls) = fixture("proxy", "", code);
        let op = PackageOperation::Install(evidence(&w, false, false));
        let Outcome::Failed(message) = w.change(&op).unwrap() else {
            panic!()
        };
        assert!(message.contains(reason) && !message.contains("proxy.invalid"));
        assert_eq!(calls.lock().unwrap().len(), 1);
    }
    for code in [3010, 0x8A150109, 0x8A15010A, 0x8A15010B, 1641] {
        assert_eq!(Outcome::from_exit(code), Outcome::Restart);
    }
}

#[test]
fn losing_status_after_launch_is_distinct_from_refusal_to_launch() {
    let (mut w, calls) = fixture("proxy", "", 0x80072EE2);
    let op = PackageOperation::Install(evidence(&w, false, false));
    assert!(matches!(w.change(&op), Ok(Outcome::Indeterminate(_))));
    assert_eq!(calls.lock().unwrap().len(), 1);
    w.mutate = Box::new(|_| Ok(Outcome::Indeterminate("status lost".into())));
    assert!(matches!(w.change(&op), Ok(Outcome::Indeterminate(_))));
    w.mutate = Box::new(|_| Err("could not start".into()));
    assert_eq!(w.change(&op), Err("could not start".into()));
}

#[test]
fn only_the_current_exact_registered_product_can_be_removed() {
    let tmp = tempfile::tempdir().unwrap();
    let location = tmp.path().join("Java/jdk-27");
    std::fs::create_dir_all(location.join("bin")).unwrap();
    for binary in ["java.exe", "javac.exe"] {
        std::fs::write(location.join("bin").join(binary), b"fixture").unwrap();
    }
    std::fs::write(
        location.join("release"),
        "IMPLEMENTOR=Oracle Corporation\nJAVA_VERSION=27\nOS_ARCH=x64",
    )
    .unwrap();
    let input = || {
        Ok(Host {
            program_files: tmp.path().into(),
            registrations: vec![Registration {
                location: location.clone(),
                product_code: PRODUCT.into(),
                display_name: "Java(TM) SE Development Kit 27 (64-bit)".into(),
                publisher: "Oracle Corporation".into(),
                version: "27.0.0.0".into(),
            }],
            ..Default::default()
        })
    };
    let operation = |code: &str| PackageOperation::Remove {
        key: Key::new(27, "oracle"),
        product_code: code.into(),
        installed: "27.0.0.0".into(),
    };
    let (w, calls) = fixture("direct", "There are no pins configured.", 0);
    assert!(
        w.change_checked(&operation("{00000000-0000-0000-0000-000000000028}"), input)
            .is_err()
    );
    assert_eq!(
        w.change_checked(&operation(PRODUCT), input),
        Ok(Outcome::Success)
    );
    assert_eq!(
        *calls.lock().unwrap(),
        [vec![
            "uninstall",
            "--source",
            "winget",
            "--exact",
            "--scope",
            "machine",
            "--silent",
            "--disable-interactivity",
            "--product-code",
            PRODUCT,
            "--version",
            "27.0.0.0",
            "--no-proxy"
        ]]
    );
    assert!(location.is_dir());
}
