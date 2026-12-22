# RC2 field qualification

20 December 2026 · zhdpt jdkm 1.0.0-rc.2 · Windows Sandbox · one elevated signed-in account

The [RC1 field run](field-test.md) established the Oracle 25 and Temurin 17 baseline. This run reused that guest. It covered exact uninstall selection independently of JDKM, then exercised maintenance with a real completed feature transition. All JDKs, schedules, machine environment writes and Maven changes were confined to the guest.

## Qualified products

Both rows require **Windows 11 native x64 client build 26100.10270, WinGet 1.30.320, source `winget` and machine scope**. RC2 checked this combination at runtime. [D12](design.md#native-msi-removal) supersedes that restriction. A different product code, installed version, OS revision, client or missing capability leaves the product installed. The table grants no authority to start a removal. See [retention and recovery](m5.md#retirement-checks).

| Exact WinGet ID | Installed MSI version | Machine product code | Verified successor |
| --- | --- | --- | --- |
| `Oracle.JDK.26` | `26.0.2.0` | `{C5146493-47CC-5A33-8909-9C4F6DECCCA3}` | Oracle 27.0.1.1 |
| `EclipseAdoptium.Temurin.26.JDK` | `26.0.2.101` | `{B6E51852-9ECE-4920-84FA-14BC895BFD8E}` | Temurin 27.0.1.1+4 |

The source offers for 26 and 27 supplied the installation URLs and SHA-256 values. Staging used the supplied HTTP proxy for the HTTPS downloads. The harness verified hashes and vendor signatures before installing the guest fixtures with Windows Installer. WinGet performed the actual removals. The guest's restriction on WinGet proxy overrides stayed in force.

The 26 fixtures matched the following SHA-256 values. These identify the installation media used for the test. JDKM looks up the installed MSI registration at removal time.

| Installer | SHA-256 |
| --- | --- |
| Oracle 26 x64 | `adcdce75861b5b544a74f11787fb455203c390f11d387408a7ad1878bc58c658` |
| Temurin 26 x64 | `7983e6655af9fd546d1f5d9f9aa9ef83d2b5b32b32c51c77c2d44266826f3f95` |

## Exact targeting

1. Record every JDK's machine registration, product code, version, installation folder and hashes of `release`, `java.exe` and `javac.exe`. Install both 26 products side by side with the two LTS products. Keep this targeting test separate from the normal one-per-major policy.
2. Confirm `winget list --details` identifies one x64 machine MSI with the expected ID, publisher, display name, installed version, local identifier and product code. Check the package is unpinned. Use the installed MSI version for uninstall.
3. Exercise `winget uninstall --source winget --exact --scope machine --silent --disable-interactivity --product-code GUID --version INSTALLED`. First use an absent code. Require a nonzero result and unchanged inventory. Repeat with one known test product at a time. Check the WinGet diagnostic log, MSI events, target absence, surviving products and toolchains.

| Target | Observed result |
| --- | --- |
| Absent product, matching version | `0x8A150014`. All four products unchanged |
| Oracle 26 | Exit 0. One matching `Removing` record. Temurin 26, Oracle 25 and Temurin 17 survived |
| Temurin 26 | Exit 0. One matching `Removing` record. Oracle 25 and Temurin 17 survived |

All surviving registrations, versions, folders and file hashes matched the baseline for each command. Each surviving compiler ran. JDKM ownership and Maven bytes were unchanged by these standalone tests. The Windows Installer events corroborated both removals.

## Maintenance trials

For each vendor, start with the two LTS installations, add 26 and 27 as test fixtures and explicitly adopt them under a feature track seeded at 26. Use the standard major aliases, user toolchains and a fixed Oracle 25 default. Suspend patching for these trials. Keep the existing vendor-current links in place. Reuse a verified, already installed 27. The vendor feeds confirmed end of support for 26.

Use a real `full` enrollment to test the default seven-day hold. Disable the task, change only the test profile to `eol_non_lts_days = 0` and enroll again at each level. The shorter policy tests the eligible branch without editing clocks or transition timestamps. The real seven-day interval did not elapse. Fixtures cover the minute before and the instant of expiry.

| Track | Verified successor (Unix UTC) | Earliest default retirement (Unix UTC) | Full mode before deadline | Maintain at zero days |
| --- | --- | --- | --- | --- |
| Oracle | 1797765841 | 1798370641 | Held | Held |
| Temurin | 1797766356 | 1798371156 | Held | Held |

The harness disabled the enrolled generation before changing the profile. A changed profile requires fresh authority. No scheduling configuration shipped with the executable enables full maintenance by default.

### Oracle

The first maintenance apply held the track when successor evidence was incomplete. A subsequent apply verified 27, recorded the transition and kept 26. The default full-mode run reported a deadline exactly 604,800 seconds after verification. With zero days, `maintain` kept the eligible predecessor. An enrolled `schedule run --apply` in `full` mode returned 0 and reported `retention.retired`. WinGet logged only the Oracle 26 product code. The installer removed the major junction. Oracle 27, Oracle 25 and Temurin 17 retained their file hashes and ran through their aliases. The default stayed on Oracle 25. The 26 home, Maven entry and pending transition disappeared. The three surviving toolchain paths stayed in the file. History recorded the completed full run.

### Temurin

The 27 offer was `27.0.1.104`. The installed MSI was `27.0.1.10004`. Both identified runtime `27.0.1.1+4`. The fixture installers added physical paths, so the harness restored the original guest PATH before adoption, after checking that only known fixture additions differed. JDKM created both major junctions and synchronized Maven.

Full mode kept 26 during the seven-day window. The deadline was exactly 604,800 seconds after local verification. At zero days, `maintain` still kept 26. The harness then used `Start-ScheduledTask` on the registered full task. Windows reported result 0. History contained one `retire` action for Temurin 26, from `26.0.2.101`, with outcome `retired`. WinGet logged only the Temurin 26 code.

The old MSI, physical home, owned junction, Maven entry and pending transition were gone. Temurin 27, Temurin 17 and Oracle 25 retained their file hashes and ran through their aliases. In both trials the unmanaged sample toolchain and comment survived, the global bin stayed first on PATH, the default compiler reported 25.0.5.1 and no retirement journal remained. The harness disabled each task after use.

### Test inventory

| Product | Machine product code | Role |
| --- | --- | --- |
| Oracle 25.0.5.1 | `{1589383A-207B-5B6E-93AB-7F1673F8EE43}` | Fixed default throughout both trials |
| Temurin 17.0.21.10002 | `{920F99E9-1DB3-4E35-9220-D8C168D6E616}` | Other LTS throughout both trials |
| Oracle 27.0.1.1 | `{4199E4C2-95E4-5076-A613-9E84D7214105}` | Oracle successor |
| Temurin 27.0.1.10004 | `{935A9403-4AA0-4305-B2F0-9F5A2535FC35}` | Temurin successor |

These four products are outside the automatic removal list. Between cases the harness restored a saved disposable profile and removed the temporary successor by its exact test identity. That cleanup is separate from JDKM policy. The trials exercised reuse of installed successors. Installing a new successor and retiring a predecessor in a single live run remains untested.

## Uninterrupted Temurin patch

The harness archived the original disposable ownership files, verified the archived Eclipse-signed MSI and re-created the previous Temurin 17 installation. It preserved the unrelated XML fixture and restored the guest's stable PATH. A fresh setup, explicit adoption and repair established the pre-upgrade state. No recovery journal or ownership record was fabricated.

The preview proposed just one action. `update --apply --json` ran from 19:36:35 to 19:49:01 local time. WinGet logged one upgrade, verified the installer hash and Windows Installer reported success. JDKM returned 0 and recorded one completed update with outcome `verified`. The executable stayed unchanged throughout. No intervening repair, restart or second installation was needed.

| Evidence | Before | After |
| --- | --- | --- |
| Installed MSI | `17.0.20.101` | `17.0.21.10002` for WinGet offer `17.0.21.102` |
| Product code | `{E8C508F2-9798-43CA-84B4-B25D1274380B}` | `{920F99E9-1DB3-4E35-9220-D8C168D6E616}` |
| Physical directory | `jdk-17.0.20.101-hotspot` | `jdk-17.0.21.10002-hotspot` |
| Stable path | `Eclipse Adoptium\latest\jdk-17` | Unchanged. Compiler reported 17.0.21.1 |
| Global default | Oracle 25.0.5.1 | Same Java and compiler in a refreshed environment |

Before any follow-up repair, the old registration and physical directory were gone, no package journal remained and both Maven paths launched the expected compiler. The sample toolchain and comment survived. The next update preview and offline repair had zero actions. Maven synchronization preserved the XML hash. The guest ended with the original two verified LTS products, one leading global bin, byte-for-byte matching machine PATH and JAVA_HOME strings, no active JDKM tasks, no temporary policy and no pending journals.

## Candidate and limits

The binary used for both retirements and the entire patch upgrade had SHA-256 `248497d88253f9bc2a04038b1542ddaa00664eb565b1a25c8307a44df28c6454`. The Oracle transition was initially recorded before the last guard changes. The final binary performed its hold, authorization and removal checks. The Temurin transition and removal used that binary throughout. A subsequent rebuild after adding a test differed only in four linker timestamps and the CodeView debug identifier. The field-tested ZIP preserves the exact guest executable.

Formatting, strict Clippy, 175 regular Windows tests and 171 Ubuntu tests passed. A separate offline Maven build on the development machine ran on Oracle 27 and compiled with Temurin 17 using a temporary toolchain and working directory. In the guest all four opt-in library tests passed. They exercised Restart Manager, live vendor data, installation permissions and the registered WinGet client. Ownership and toolchain bytes stayed unchanged.

The full [release matrix](roadmap.md#windows-release-matrix) remains open. Windows 10 22H2, other Windows revisions and WinGet clients, interactive removal confirmation, a second account, calendar or missed triggers, restart handling and live interruption during uninstall still need independent evidence. The only automatic retirement targets are the two rows above. No host installation, machine setting, user toolchain or scheduled task was changed.
