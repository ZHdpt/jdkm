use super::*;

// Extracts from redirected WinGet 1.30.320 output. Exclude unrelated manifest
// sections and shorten previous-version lists. Package and installer data are
// public metadata. Both languages were probed with --output-locale.
pub(super) const EN_ID: &str = "Oracle.JDK.27";
pub(super) const EN_VERSIONS: &str = "Found Java(TM) SE Development Kit 27 [Oracle.JDK.27]
Version
--------
27.0.1.1
27.0.1.0";
pub(super) const EN_DETAILS: &str = "Found Java(TM) SE Development Kit 27 [Oracle.JDK.27]
Version: 27.0.1.1
Publisher: Oracle Corporation
Installer:
  Installer Type: wix
  Installer Url: https://download.oracle.com/java/27/archive/jdk-27.0.1.1_windows-x64_bin.msi
  Installer SHA256: e4bf80ce933b333cc7922c61359115dbd0318dab80cac54c195cac4c2e2f468b
  Release Date: 2026-10-27
  Offline Distribution Supported: true";
pub(super) const EN_LIST: &str =
    "Name                                    Id            Version  Available
------------------------------------------------------------------------
Java(TM) SE Development Kit 27 (64-bit) Oracle.JDK.27 27.0.0.0 27.0.1.1";
pub(super) const ZH_ID: &str = "EclipseAdoptium.Temurin.17.JDK";
pub(super) const ZH_VERSIONS: &str =
    "已找到 Eclipse Temurin JDK with Hotspot 17 [EclipseAdoptium.Temurin.17.JDK]
版本
-----------
17.0.21.102
17.0.21.9";
pub(super) const ZH_DETAILS:&str="已找到 Eclipse Temurin JDK with Hotspot 17 [EclipseAdoptium.Temurin.17.JDK]
版本: 17.0.21.102
发布者: Eclipse Adoptium
安装：
  安装程序类型： wix
  安装程序 URL： https://github.com/adoptium/temurin17-binaries/releases/download/jdk-17.0.21.1+2/OpenJDK17U-jdk_x64_windows_hotspot_17.0.21.1_2.msi
  安装程序 SHA256： 28ef9ba7e252c9b16534694a070e0810fdcc7cdb26b72e7b1663c42f6453d45d
  发布日期: 2026-11-20
  支持脱机分发: true";
pub(super) const ZH_LIST:&str="名称                                               ID                             版本        可用
---------------------------------------------------------------------------------------------------------
Eclipse Temurin JDK with Hotspot 17.0.20.1+1 (x64) EclipseAdoptium.Temurin.17.JDK 17.0.20.101 17.0.21.102";
pub(super) const HELP: &str = "--id -e,--exact -s,--source --scope -v,--version --versions -a,--architecture --disable-interactivity --output-locale --proxy --no-proxy";

#[test]
fn redirected_rows_match_one_exact_product_in_both_locales() {
    for (id, major, versions, details, list, expected, offered) in [
        (
            EN_ID,
            27,
            EN_VERSIONS,
            EN_DETAILS,
            EN_LIST,
            "27.0.0.0",
            "27.0.1.1",
        ),
        (
            ZH_ID,
            17,
            ZH_VERSIONS,
            ZH_DETAILS,
            ZH_LIST,
            "17.0.20.101",
            "17.0.21.102",
        ),
    ] {
        let version = latest(versions, id, major).unwrap();
        assert_eq!(version, offered);
        let offer = installer(details, id, major, version).unwrap();
        assert_eq!(offer.version, version);
        assert_eq!(offer.installer_type, "wix");
        assert!(offer.pinned.is_none());
        assert!(correlate(list, id, major, expected, offered).is_ok());
        assert!(correlate(list, id, major, offered, offered).is_err());
        assert!(correlate(list, id, major, expected, expected).is_err());
        assert!(correlate(&format!("{list}\n{list}"), id, major, expected, offered).is_err());
    }
}

#[test]
fn installed_temurin_msi_and_catalog_may_encode_the_same_build_differently() {
    let table = "名称 ID 版本\n-----\nEclipse Temurin JDK with Hotspot 17.0.21.1+2 (x64) EclipseAdoptium.Temurin.17.JDK 17.0.21.10002";
    assert!(correlate(table, ZH_ID, 17, "17.0.21.10002", "17.0.21.102").is_ok());
    // A numerically smaller manifest revision needs independent evidence
    // that WinGet recognizes the package as an upgrade.
    assert!(correlate(table, ZH_ID, 17, "17.0.21.10002", "17.0.21.103").is_err());
    let available = format!("{} 17.0.21.103", table.replace("ID 版本", "ID 版本 可用"));
    assert!(correlate(&available, ZH_ID, 17, "17.0.21.10002", "17.0.21.103").is_ok());
    assert!(correlate(table, ZH_ID, 17, "17.0.21.102", "17.0.21.102").is_err());
    assert!(
        correlate(
            &table.replace("+2", "+3"),
            ZH_ID,
            17,
            "17.0.21.10002",
            "17.0.21.102"
        )
        .is_err()
    );
}

#[test]
fn contradictory_titles_and_product_labels_cannot_verify_an_exact_id() {
    let table = EN_VERSIONS.replace("Kit 27", "Kit 21");
    assert!(latest(&table, EN_ID, 27).is_err());
    let details = ZH_DETAILS.replace("Hotspot 17", "Hotspot 21");
    assert!(installer(&details, ZH_ID, 17, "17.0.21.102").is_err());
    for invalid in [
        EN_LIST.replace("Kit 27", "Kit 21"),
        EN_LIST.replace("(64-bit)", "(32-bit)"),
        EN_LIST.replace("Kit 27", "Kit 27.0.1"),
        EN_LIST.replace("(64-bit)", "(64-bit) Oracle.JDK.21 21.0.12.0"),
    ] {
        assert!(correlate(&invalid, EN_ID, 27, "27.0.0.0", "27.0.1.1").is_err());
    }
    for invalid in [
        ZH_LIST.replace("17.0.20.1+1", "17.0.20.1+2"),
        ZH_LIST.replace("Hotspot", "OpenJ9"),
        ZH_LIST.replace("(x64)", "(aarch64)"),
    ] {
        assert!(correlate(&invalid, ZH_ID, 17, "17.0.20.101", "17.0.21.102").is_err());
    }
    let legacy = "Name Id Version Available\n----\nEclipse Temurin JDK with Hotspot 8u504-b01 (x64) EclipseAdoptium.Temurin.8.JDK 8.0.504.1 8.0.514.1";
    assert!(
        correlate(
            legacy,
            "EclipseAdoptium.Temurin.8.JDK",
            8,
            "8.0.504.1",
            "8.0.514.1"
        )
        .is_ok()
    );
}

#[test]
fn legacy_oracle_rows_are_valid_only_in_known_history() {
    let table = "Found Java(TM) SE Development Kit 17 [Oracle.JDK.17]\nVersion\n---------\n17.0.7\n17.0.6\n17.0.5";
    let id = "Oracle.JDK.17";
    assert!(latest(table, id, 17).is_err());
    assert_eq!(
        latest(&format!("{table}\n17.0.12.0"), id, 17).unwrap(),
        "17.0.12.0"
    );
    assert_eq!(
        latest(&format!("{table}\n17.0.12.0\n17.0.8"), id, 17).unwrap(),
        "17.0.12.0"
    );
    for row in [
        "17.0.13",
        "17.0.7.0",
        "17.0.08",
        "17.1.2",
        "17.0.8 ea",
        "17.0.-8",
    ] {
        assert!(
            latest(&format!("{table}\n17.0.12.0\n{row}"), id, 17).is_err(),
            "{row}"
        );
    }
    assert!(latest(&format!("{EN_VERSIONS}\n27.0.0"), EN_ID, 27).is_err());
}

#[test]
fn stable_client_versions_still_require_successful_capability_checks() {
    let probe = |version: &'static str, flags: &'static str| {
        Winget::check(
            &Network::default(),
            Box::new(move |args| match args {
                ["--version"] => Ok(version.into()),
                [.., "--help"] => Ok(flags.into()),
                _ => panic!("unexpected network call"),
            }),
        )
    };
    for valid in ["v1.30.320", "v2.0.0", "\u{feff}v12.2.1\r\n"] {
        assert!(probe(valid, HELP).is_ok());
        assert!(probe(valid, "--id").is_err());
    }
    for bad in [
        "v0.9.0",
        "v2.3",
        "v2.1.0-beta",
        "v2.3.0.1",
        "v01.2.3",
        "v2.1.+3",
        "v2.3.4\nwarning",
    ] {
        assert!(probe(bad, HELP).is_err(), "{bad}");
    }
}

#[test]
fn incomplete_mismatched_and_ambiguous_responses_are_rejected() {
    for bad in [
        "27.0.1…",
        "27.0.0.0 beta",
        "27.0.1.1",
        "28.0.0.0",
        "Failed to update a source",
    ] {
        assert!(latest(&format!("{EN_VERSIONS}\n{bad}"), EN_ID, 27).is_err());
    }
    assert!(latest(EN_VERSIONS, "oracle.jdk.27", 27).is_err());
    for bad in [
        EN_DETAILS.replace("27.0.1.1", "27.0.1.0"),
        EN_DETAILS.replace("x64", "aarch64"),
        EN_DETAILS.replace("wix", "exe"),
        EN_DETAILS.replace("download.oracle.com", "example.invalid"),
        EN_DETAILS.replace("SHA256: e", "SHA256: "),
        EN_DETAILS.replace("Installer:", "Installer Type: exe\nInstaller:"),
        format!("{EN_DETAILS}\n  Installer Type: wix"),
        format!("{EN_DETAILS}\nSource failed"),
        EN_DETAILS.split_once("Installer:").unwrap().0.to_owned(),
    ] {
        assert!(installer(&bad, EN_ID, 27, "27.0.1.1").is_err());
    }
    assert_eq!(pins("没有已配置包钉。", ZH_ID), Some(false));
    assert_eq!(pins("Pins\nJava Oracle.JDK.27 blocking", EN_ID), Some(true));
    assert_eq!(pins("There are no pins configured.\nWarning", EN_ID), None);
    assert_eq!(pins("", EN_ID), None);
}

#[test]
fn pin_checks_require_only_exact_pin_queries_for_each_affected_id() {
    use std::sync::{Arc, Mutex};
    for mode in ["system", "direct", "proxy"] {
        let proxy = "http://proxy.invalid:3128";
        let network = Network {
            mode: mode.into(),
            url: (mode == "proxy").then(|| proxy.into()),
        };
        let ids = Arc::new(Mutex::new(Vec::new()));
        let seen = ids.clone();
        let run = move |args: &[&str]| match args {
            ["--version"] => Ok("v1.30.320".into()),
            ["settings", "export"] if mode != "system" => {
                Ok(r#"{"adminSettings":{"ProxyCommandLineOptions":true}}"#.into())
            }
            ["pin", "list", "--help"] => Ok(if mode == "system" {
                "--id --exact --source --disable-interactivity".into()
            } else {
                HELP.into()
            }),
            [
                "pin",
                "list",
                "--id",
                id,
                "--exact",
                "--source",
                "winget",
                "--disable-interactivity",
                flags @ ..,
            ] => {
                seen.lock().unwrap().push((*id).to_owned());
                match mode {
                    "proxy" => assert_eq!(flags, ["--output-locale", "en-US", "--proxy", proxy]),
                    "direct" => assert_eq!(flags, ["--output-locale", "en-US", "--no-proxy"]),
                    _ => assert!(flags.is_empty()),
                }
                Ok(if mode == "system" {
                    "没有已配置包钉。"
                } else {
                    "There are no pins configured."
                }
                .into())
            }
            _ => panic!("Pin policy must not depend on catalog or mutation commands"),
        };
        let keys = [&Key::new(21, "oracle"), &Key::new(21, "temurin")];
        Winget::pin_queries(&network, &keys, Box::new(run)).unwrap();
        assert_eq!(
            *ids.lock().unwrap(),
            ["Oracle.JDK.21", "EclipseAdoptium.Temurin.21.JDK"]
        );
    }
}

#[test]
fn missing_pin_evidence_and_changed_destination_pins_block_removal() {
    let keys = [&Key::new(21, "oracle"), &Key::new(21, "temurin")];
    for reply in [
        "Pins\nEclipseAdoptium.Temurin.21.JDK blocking",
        "Pins\nOracle.JDK.21 gating",
        "There are no pins configured.\nPartial result",
        "",
    ] {
        let run = move |args: &[&str]| match args {
            ["--version"] => Ok("v1.30.320".into()),
            ["pin", "list", "--help"] => Ok(HELP.into()),
            ["pin", "list", "--id", "Oracle.JDK.21", ..] => {
                Ok("There are no pins configured.".into())
            }
            ["pin", "list", "--id", "EclipseAdoptium.Temurin.21.JDK", ..] => Ok(reply.into()),
            _ => panic!("Unexpected fallback"),
        };
        let error = Winget::pin_queries(&Network::default(), &keys, Box::new(run)).unwrap_err();
        assert!(error.contains("EclipseAdoptium.Temurin.21.JDK"));
        assert!(!error.contains("Partial result"));
    }
    assert!(Winget::check_pins(&Network::default(), &[]).is_err());
}

#[test]
fn pin_policy_never_falls_back_after_a_proxy_or_capability_failure() {
    let network = Network {
        mode: "proxy".into(),
        url: Some("http://proxy.invalid:8080".into()),
    };
    for issue in [
        "policy",
        "help",
        "--id",
        "--exact",
        "--disable-interactivity",
        "--source",
        "--proxy",
        "runtime",
    ] {
        let run = move |args: &[&str]| match args {
            ["--version"] => Ok("v1.30.320".into()),
            ["settings", "export"] => Ok(
                serde_json::json!({"adminSettings":{"ProxyCommandLineOptions":issue != "policy"}})
                    .to_string(),
            ),
            ["pin", "list", "--help"] if issue == "help" => Err("pin unavailable".into()),
            ["pin", "list", "--help"] if issue != "policy" => Ok(HELP.replace(issue, "")),
            ["pin", "list", ..] if issue == "runtime" && args.contains(&"--proxy") => {
                Err(failure(0x8A15003A))
            }
            _ => panic!("Unexpected query or retry without proxy"),
        };
        let error =
            Winget::pin_queries(&network, &[&Key::new(21, "oracle")], Box::new(run)).unwrap_err();
        assert!(!error.contains("proxy.invalid"));
    }
}

#[test]
fn network_overrides_follow_every_catalog_query() {
    for mode in ["proxy", "direct"] {
        let proxy = "http://proxy.invalid:3128";
        let network = Network {
            mode: mode.into(),
            url: (mode == "proxy").then(|| proxy.to_owned()),
        };
        let runner = move |args: &[&str]| -> Result<String, String> {
            match args {
                ["--version"] => return Ok("v1.30.320".into()),
                ["settings", "export"] => {
                    return Ok(r#"{"adminSettings":{"ProxyCommandLineOptions":true}}"#.into());
                }
                [.., "--help"] => return Ok(HELP.into()),
                _ => {}
            }
            assert!(args.contains(&"--disable-interactivity"));
            assert!(args.contains(&"--exact"));
            assert!(args.windows(2).any(|w| w == ["--output-locale", "en-US"]));
            assert!(args.windows(2).any(|w| w == ["--source", "winget"]));
            assert!(args.windows(2).any(|w| w == ["--id", EN_ID]));
            assert_eq!(
                args.windows(2).any(|w| w == ["--proxy", proxy]),
                mode == "proxy"
            );
            assert_eq!(args.contains(&"--no-proxy"), mode == "direct");
            assert!(!args.contains(&"--accept-source-agreements"));
            match args {
                ["show", ..] if args.contains(&"--versions") => Ok(EN_VERSIONS.into()),
                ["show", ..] => {
                    assert!(args.windows(2).any(|w| w == ["--version", "27.0.1.1"]));
                    assert!(args.windows(2).any(|w| w == ["--scope", "machine"]));
                    assert!(args.windows(2).any(|w| w == ["--architecture", "x64"]));
                    Ok(EN_DETAILS.into())
                }
                ["list", ..] => Ok(EN_LIST.into()),
                ["pin", "list", ..] => Ok("There are no pins configured.".into()),
                _ => panic!("unexpected command"),
            }
        };
        let client = Winget::check(&network, Box::new(runner)).unwrap();
        let offer = client.lookup(EN_ID, 27, Some("27.0.0.0")).unwrap();
        assert_eq!(offer.pinned, Some(false));
    }
}

#[test]
fn runtime_denial_does_not_retry_the_operation_directly() {
    let network = Network {
        mode: "direct".into(),
        url: None,
    };
    let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let calls = count.clone();
    let runner = move |args: &[&str]| -> Result<String, String> {
        match args {
            ["--version"] => Ok("v1.30.320".into()),
            ["settings", "export"] => {
                Ok(r#"{"adminSettings":{"ProxyCommandLineOptions":true}}"#.into())
            }
            [.., "--help"] => Ok(HELP.into()),
            ["show", ..] => {
                calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                assert!(args.contains(&"--no-proxy"));
                Err(failure(0x8A15003A))
            }
            _ => panic!("unexpected query"),
        }
    };
    let client = Winget::check(&network, Box::new(runner)).unwrap();
    assert!(
        client
            .lookup(EN_ID, 27, None)
            .unwrap_err()
            .contains("policy")
    );
    assert_eq!(count.load(std::sync::atomic::Ordering::Relaxed), 1);
}

#[test]
fn pin_query_must_not_hide_a_denied_route() {
    let network = Network {
        mode: "direct".into(),
        url: None,
    };
    let runner = |args: &[&str]| -> Result<String, String> {
        match args {
            ["--version"] => Ok("v1.30.320".into()),
            ["settings", "export"] => {
                Ok(r#"{"adminSettings":{"ProxyCommandLineOptions":true}}"#.into())
            }
            [.., "--help"] => Ok(HELP.into()),
            ["show", ..] if args.contains(&"--versions") => Ok(EN_VERSIONS.into()),
            ["show", ..] => Ok(EN_DETAILS.into()),
            ["list", ..] => Ok(EN_LIST.into()),
            ["pin", "list", ..] if args.contains(&"--no-proxy") => Err(failure(0x8A15003A)),
            _ => panic!("unexpected query or direct retry"),
        }
    };
    let client = Winget::check(&network, Box::new(runner)).unwrap();
    assert!(
        client
            .lookup(EN_ID, 27, Some("27.0.0.0"))
            .unwrap_err()
            .contains("ProxyCommandLineOptions")
    );
}

#[test]
fn policy_and_capability_failures_prevent_network_fallback() {
    let network = Network {
        mode: "proxy".into(),
        url: Some("http://proxy.invalid:8888".into()),
    };
    for policy in [true, false] {
        let runner = move |args: &[&str]| -> Result<String, String> {
            match args {
                ["--version"] => Ok("v1.30.320".into()),
                ["settings", "export"] => Ok(
                    serde_json::json!({"adminSettings":{"ProxyCommandLineOptions":policy}})
                        .to_string(),
                ),
                [.., "--help"] if policy => Ok(HELP.replace("--proxy", "")),
                _ => panic!("unexpected fallback"),
            }
        };
        let Err(msg) = Winget::check(&network, Box::new(runner)) else {
            panic!("missing policy check")
        };
        assert!(msg.contains(if policy {
            "--proxy"
        } else {
            "ProxyCommandLineOptions"
        }));
        assert!(!msg.contains("proxy.invalid"));
    }
    assert!(failure(0x8A150046).contains("agreements"));
    assert!(failure(0x8A150014).contains("no exact match"));
    assert!(failure(0x8A15003A).contains("blocked by policy"));
}

#[cfg(windows)]
#[test]
#[ignore = "requires a registered App Installer, a populated desktop and network access"]
fn registered_client_matches_inventory() {
    let machine = crate::host::capture().unwrap();
    let snapshot = crate::inspect(&crate::config::Config::default(), &machine);
    let client = Winget::probe(&Network::default()).unwrap();
    let mut count = 0;
    for jdk in snapshot.jdks.iter().filter(|j| j.status == "candidate") {
        let id = crate::catalog::Key::new(jdk.major, &jdk.vendor)
            .id()
            .unwrap();
        let installed = &jdk.registration.as_ref().unwrap().version;
        let result = client.lookup(&id, jdk.major, Some(installed));
        println!(
            "{id} -> {:?}",
            result.as_ref().map(|o| (&o.version, o.pinned))
        );
        assert!(result.unwrap().pinned.is_some());
        count += 1;
    }
    assert!(count > 0);
}
