use super::*;
use crate::{config::Network, host::Registration, lifecycle::Line, winget::tests::*};
use std::sync::{Arc, Mutex};

type Calls = Arc<Mutex<Vec<Vec<String>>>>;
const PRODUCT: &str = "{00000000-0000-0000-0000-000000000027}";
const ORACLE_26: &str = "{C5146493-47CC-5A33-8909-9C4F6DECCCA3}";
const TEMURIN_26: &str = "{B6E51852-9ECE-4920-84FA-14BC895BFD8E}";

// Redirected list --details from the same client as the uninstall tests.
const ORACLE_MSI: &str = r"Java(TM) SE Development Kit 26.0.2 (64-bit) [Oracle.JDK.26]
Version: 26.0.2.0
Publisher: Oracle Corporation
Local Identifier: ARP\Machine\X64\{C5146493-47CC-5A33-8909-9C4F6DECCCA3}
Product Code: {c5146493-47cc-5a33-8909-9c4f6deccca3}
Upgrade Code: {64a3a4f4-b792-11d6-a78a-00b0d0200260}
Installer Category: msi
Installed Scope: Machine
Installed Locale: en-US
Installed Location: C:\Program Files\Java\jdk-26.0.2\";
const TEMURIN_MSI: &str = r"Eclipse Temurin JDK with Hotspot 26.0.2.1+1 (x64) [EclipseAdoptium.Temurin.26.JDK]
Version: 26.0.2.101
Publisher: Eclipse Adoptium
Local Identifier: ARP\Machine\X64\{B6E51852-9ECE-4920-84FA-14BC895BFD8E}
Product Code: {b6e51852-9ece-4920-84fa-14bc895bfd8e}
Upgrade Code: {9acab121-78d8-f7c5-7c96-a1de9cc8ecdb}
Installer Category: msi
Installed Scope: Machine
Installed Locale: zh-CN
Installed Location: C:\Program Files\Eclipse Adoptium\jdk-26.0.2.101-hotspot\";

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
                        "{HELP} --silent --installer-type --no-upgrade --product-code --details"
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
                ["list", ..] if args.contains(&"--details") => {
                    for pair in [
                        ["--scope", "machine"],
                        ["--source", "winget"],
                        ["--output-locale", "en-US"],
                    ] {
                        assert!(args.windows(2).any(|w| w == pair));
                    }
                    assert!(args.contains(&"--exact") && args.contains(&"--disable-interactivity"));
                    match args[2] {
                        "Oracle.JDK.26" => ORACLE_MSI,
                        "EclipseAdoptium.Temurin.26.JDK" => TEMURIN_MSI,
                        _ => panic!("unexpected removal target"),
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
    w.msi_removal_build = |_| Ok((26100, 10270));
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

fn registered(
    files: &std::path::Path,
    vendor: &str,
    runtime: &str,
    version: &str,
    code: &str,
) -> Host {
    let (root, publisher, display_name) = match vendor {
        "oracle" => (
            "Java",
            "Oracle Corporation",
            format!("Java(TM) SE Development Kit {runtime} (64-bit)"),
        ),
        "temurin" => (
            "Eclipse Adoptium",
            "Eclipse Adoptium",
            format!("Eclipse Temurin JDK with Hotspot {runtime} (x64)"),
        ),
        _ => unreachable!(),
    };
    let location = files.join(root).join(format!("jdk-{runtime}"));
    std::fs::create_dir_all(location.join("bin")).unwrap();
    for binary in ["java.exe", "javac.exe"] {
        std::fs::write(location.join("bin").join(binary), b"fixture").unwrap();
    }
    std::fs::write(
        location.join("release"),
        format!("IMPLEMENTOR={publisher}\nJAVA_VERSION={runtime}\nOS_ARCH=x64"),
    )
    .unwrap();
    Host {
        program_files: files.into(),
        registrations: vec![Registration {
            location,
            product_code: code.into(),
            display_name,
            publisher: publisher.into(),
            version: version.into(),
        }],
        ..Default::default()
    }
}

#[test]
fn exact_registration_is_required_but_does_not_qualify_another_major() {
    let tmp = tempfile::tempdir().unwrap();
    let mut host = registered(tmp.path(), "oracle", "27", "27.0.0.0", PRODUCT);
    let key = Key::new(27, "oracle");
    let verified = |h: &Host| removal_identity(h, &key, PRODUCT, "27.0.0.0");
    assert!(verified(&host).is_ok());
    let (w, calls) = fixture("direct", "There are no pins configured.", 0);
    let op = PackageOperation::Remove {
        key: key.clone(),
        product_code: PRODUCT.into(),
        installed: "27.0.0.0".into(),
    };
    assert!(
        w.change_checked(&op, || panic!("unqualified"))
            .unwrap_err()
            .contains("not been qualified")
    );
    assert!(calls.lock().unwrap().is_empty());
    host.registrations.push(host.registrations[0].clone());
    assert!(verified(&host).is_err());
    host.registrations[1].product_code = "{00000000-0000-0000-0000-000000000028}".into();
    assert!(verified(&host).is_err());
    host.registrations[1].location = tmp.path().join("missing");
    assert!(verified(&host).is_err());
    host.registrations.pop();
    host.registrations[0].version = "27.0.0.1".into();
    assert!(verified(&host).is_err());
    host.registrations[0].version = "27.0.0.0".into();
    host.diagnostics
        .push(crate::Diagnostic::warning("registry.partial", "fixture"));
    assert!(verified(&host).is_err());
}

#[test]
fn qualified_products_target_one_registered_msi_and_preserve_the_route() {
    for (mode, vendor, runtime, version, code) in [
        ("system", "oracle", "26.0.2", "26.0.2.0", ORACLE_26),
        ("direct", "temurin", "26.0.2.1+1", "26.0.2.101", TEMURIN_26),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let input = || Ok(registered(tmp.path(), vendor, runtime, version, code));
        let (w, calls) = fixture(mode, "There are no pins configured.", 0);
        let key = Key::new(26, vendor);
        w.qualified_removal(&key, code, version).unwrap();
        let op = PackageOperation::Remove {
            key,
            product_code: code.into(),
            installed: version.into(),
        };
        assert_eq!(
            w.dispatch(&op, input, &|| Err("revoked".into())),
            Err("revoked".into())
        );
        assert!(
            w.change_checked(&op, || Ok(registered(
                tmp.path(),
                vendor,
                runtime,
                version,
                PRODUCT
            )))
            .is_err()
        );
        assert!(calls.lock().unwrap().is_empty());
        assert_eq!(w.change_checked(&op, input), Ok(Outcome::Success));
        let mut expected = vec![
            "uninstall",
            "--source",
            "winget",
            "--exact",
            "--scope",
            "machine",
            "--silent",
            "--disable-interactivity",
            "--product-code",
            code,
            "--version",
            version,
        ];
        if mode == "direct" {
            expected.push("--no-proxy");
        }
        assert_eq!(*calls.lock().unwrap(), [expected]);
    }
}

#[test]
fn changed_platform_client_product_or_pin_blocks_even_a_previously_reviewed_removal() {
    let key = Key::new(26, "oracle");
    let op = PackageOperation::Remove {
        key: key.clone(),
        product_code: ORACLE_26.into(),
        installed: "26.0.2.0".into(),
    };
    for change in [
        "build", "revision", "marker", "version", "details", "pin", "unknown", "policy", "flag",
    ] {
        let (mut w, calls) = fixture("proxy", "There are no pins configured.", 0);
        w.qualified_removal(&key, ORACLE_26, "26.0.2.0").unwrap();
        assert!(w.qualified_removal(&key, TEMURIN_26, "26.0.2.0").is_err());
        assert!(w.qualified_removal(&key, ORACLE_26, "26.0.2.1").is_err());
        assert!(
            w.qualified_removal(&Key::new(26, "temurin"), ORACLE_26, "26.0.2.0")
                .is_err()
        );
        match change {
            "build" => w.msi_removal_build = |_| Ok((19045, 10270)),
            "revision" => w.msi_removal_build = |_| Ok((26100, 10271)),
            "marker" => w.msi_removal_build = |_| Err("missing WindowsInstaller".into()),
            "details" => w.removal_details = false,
            _ => {
                let run = w.run;
                w.run = Box::new(move |args| match (change, args) {
                    ("version", ["--version"]) => Ok("v1.30.321".into()),
                    ("pin", ["pin", "list", ..]) => Ok("Pins\nOracle.JDK.26 blocking".into()),
                    ("unknown", ["pin", "list", ..]) => Ok("unexpected".into()),
                    ("policy", ["list", ..]) => Err("policy denied".into()),
                    ("flag", ["uninstall", "--help"]) => Ok(format!("{HELP} --silent")),
                    _ => run(args),
                });
            }
        }
        assert!(
            w.change_checked(&op, || panic!("unexpected launch"))
                .is_err(),
            "{change}"
        );
        assert!(calls.lock().unwrap().is_empty());
    }
}

#[test]
fn removal_outcomes_do_not_repeat_or_fall_back_to_a_different_route() {
    let op = PackageOperation::Remove {
        key: Key::new(26, "oracle"),
        product_code: ORACLE_26.into(),
        installed: "26.0.2.0".into(),
    };
    let tmp = tempfile::tempdir().unwrap();
    for status in [0x8A150030, 0x80072EE2, 0xC000013A, 0xC0000005, 1, 3010] {
        let (w, calls) = fixture("proxy", "There are no pins configured.", status);
        let outcome = w
            .change_checked(&op, || {
                Ok(registered(
                    tmp.path(),
                    "oracle",
                    "26.0.2",
                    "26.0.2.0",
                    ORACLE_26,
                ))
            })
            .unwrap();
        match status {
            0x8A150030 => assert!(matches!(outcome, Outcome::Failed(_))),
            3010 => assert_eq!(outcome, Outcome::Restart),
            _ => assert!(matches!(outcome, Outcome::Indeterminate(_))),
        }
        let calls = calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert!(calls[0].ends_with(&[
            "--proxy".to_string(),
            "http://proxy.invalid:3128".to_string()
        ]));
    }
}

#[test]
fn duplicate_conflicting_or_partial_details_block_dispatch_without_echoing_provider_output() {
    let op = PackageOperation::Remove {
        key: Key::new(26, "oracle"),
        product_code: ORACLE_26.into(),
        installed: "26.0.2.0".into(),
    };
    for row in [
        ORACLE_MSI.replace("Oracle.JDK.26", "Oracle.JDK.27"),
        ORACLE_MSI.replace("26.0.2.0", "26.0.2.1"),
        ORACLE_MSI.replace("Oracle Corporation", "Unexpected publisher"),
        ORACLE_MSI.replace(ORACLE_26, TEMURIN_26),
        ORACLE_MSI.replace(&ORACLE_26.to_ascii_lowercase(), TEMURIN_26),
        ORACLE_MSI.replace(r"Machine\X64", r"Machine\X86"),
        ORACLE_MSI.replace("Category: msi", "Category: exe"),
        ORACLE_MSI.replace("Scope: Machine", "Scope: User"),
        ORACLE_MSI.replace("Product Code", "Another Field"),
        format!("{ORACLE_MSI}\nProduct Code: {ORACLE_26}"),
        format!("{ORACLE_MSI}\n    {TEMURIN_26}"),
        format!("{ORACLE_MSI}\n{TEMURIN_MSI}"),
        format!("{ORACLE_MSI}\nInstalled Architecture: ARM64"),
        format!("{ORACLE_MSI}\nOrigin Source: other"),
        format!("{ORACLE_MSI}\nWarning: sensitive diagnostic"),
    ] {
        let (mut w, calls) = fixture("system", "There are no pins configured.", 0);
        let run = w.run;
        w.run = Box::new(move |args| {
            if args.contains(&"--details") {
                Ok(row.clone())
            } else {
                run(args)
            }
        });
        let msg = w
            .change_checked(&op, || panic!("invalid details"))
            .unwrap_err();
        assert!(
            msg.contains("single exact")
                && !msg.contains("sensitive")
                && !msg.contains("Program Files")
        );
        assert!(calls.lock().unwrap().is_empty());
    }
}
