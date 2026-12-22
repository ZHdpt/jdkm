# zhdpt jdkm

[![Verify and release](https://github.com/ZHdpt/jdkm/actions/workflows/ci.yml/badge.svg)](https://github.com/ZHdpt/jdkm/actions/workflows/ci.yml) · [Download v1.0.0](https://github.com/ZHdpt/jdkm/releases/tag/v1.0.0) · [Release notes](docs/releases/v1.0.0.md) · [MIT license](LICENSE)

`jdkm` maintains Oracle JDK and Eclipse Temurin on Windows x64. Preview WinGet patches, track feature releases and keep stable JDK paths, `JAVA_HOME`, PATH and Maven toolchains consistent when installers change physical directories.

Windows 10 22H2 and Windows 11 x64 are targets. [Desktop testing is partial](docs/roadmap.md#windows-release-matrix). The build is unsigned. Scheduling is opt-in and defaults to patches. Disable schedules before changing the executable and re-enroll afterward.

## Start with read-only commands

Download the [Windows x64 ZIP](https://github.com/ZHdpt/jdkm/releases/download/v1.0.0/zhdpt-jdkm-1.0.0-windows-x64.zip) and [SHA256SUMS](https://github.com/ZHdpt/jdkm/releases/download/v1.0.0/SHA256SUMS). Run `Get-FileHash .\zhdpt-jdkm-1.0.0-windows-x64.zip -Algorithm SHA256` and compare the ZIP line before extracting. From the extracted folder, try these commands without elevation.

```powershell
.\jdkm.exe --version
.\jdkm.exe list
.\jdkm.exe current
.\jdkm.exe doctor --offline
.\jdkm.exe maven list --json
.\jdkm.exe maven doctor
```

Preview updates or adoption before making changes.

```powershell
.\jdkm.exe update
.\jdkm.exe search --major 21 --diagnostics
.\jdkm.exe adopt --all --links --maven --offline
```

**Bare `jdkm` can start interactive setup.** For ongoing use, put the executable in an administrator-controlled folder such as `C:\Program Files\zhdpt\jdkm\bin`. Read the [setup guide](docs/m3.md) before using `--apply`. Existing resources stay unmanaged until explicitly adopted. See [installation and scheduling](docs/m6.md) or [build from source](docs/m1.md).

## Profile and ownership

`jdkm config show` displays effective values and their sources. Check a local profile with `jdkm config validate --config .\trial.toml`. Preview `jdkm config init` before interactive creation, or use `jdkm config export` to review portable requirements. `jdkm explain 21` includes online package evidence. Use `--offline` for a local explanation.

A managed installation is patched without an explicit requirement. To persist a single LTS and vendor, preview `jdkm adopt 21 --vendor oracle --save` or `jdkm install 17 --vendor temurin --save` and review the profile change before adding `--apply`. Keep the [configuration guide](docs/configuration.md) handy. Profile edits require new schedule enrollment.

For missing installations, inspect `jdkm doctor --offline` first. Preview `jdkm restore 21 --vendor oracle` to restore a confirmed missing product or `jdkm release 21 --vendor oracle` to relinquish management while preserving files. Use `--remove-requirement` or `--keep-requirement` when the choice would leave an LTS requirement unsatisfied. `--stop-track` and `--clear-default` require explicit review of the affected selection. Release never deletes links or XML. Review any dangling references separately.

`[reconciliation]` accepts `missing = "prompt"` (interactive maintenance), `"defer"` or `"restore"`. Automatic restoration needs one confirmed missing requirement, online evidence and approved maintenance. Only an explicit machine profile and fresh `maintain` or `full` enrollment can authorize scheduled restoration. A recovery takes a separate run. Unresolved identities block shared integration work across majors.

### Uninstall a managed JDK

Preview `jdkm uninstall 21 --vendor oracle`. Review the MSI, installation, affected aliases, Maven node and resulting defaults before adding `--apply`. An offline preview reports the missing online checks and exits with a hold. A verified uninstall removes the entire owned Maven node, including custom content on an adopted entry. It preserves unrelated XML and backs up the file. Review project files and other tools that use physical paths separately.

If no surviving product satisfies the requirement, choose `--remove-requirement` to prevent reinstallation or `--keep-requirement` to allow it. An interactive apply can ask. Approve `--stop-track` separately for an active track. Use `default` to select a different fixed default first or review `--clear-default`. With survivors, clearing an affected fixed selection saves the highest-major rule. Clearing the last owned default also removes its global alias and managed environment settings. Manual references block removal.

Explicit uninstall is foreground only. JDKM uses Windows Installer for all removals, including approved automatic retirement. It checks the exact machine product at runtime. A failed or interrupted removal may require `jdkm repair --apply` from the original account. Recovery does not rerun the installer or switch to a different uninstaller.

### Replace a vendor

An interactive replacement asks twice when a new installation is needed. The first prompt installs and verifies the destination while keeping the source. The second approves updating the references and removing the source. Declining the second prompt leaves both JDKs installed. Preview the same command to resume. An already verified, managed destination needs only the switch confirmation.

Review a same-major change with `jdkm replace 21 --from oracle --to temurin`. The example keeps an unrelated Oracle 27 global default and shows both vendor aliases. JDKM checks Oracle 21 against the live MSI registration before installing the successor. WinGet pins and proxy settings still apply. An ambiguous or changed product blocks removal. There is no force option.

Before switching vendors, verify the vendor rules, Maven selectors, available space for both installations and paths used by IDEs or services. A neutral requirement stays neutral. Add `--sync-config` to approve the listed vendor-specific changes when required, then `--apply` for the reviewed operation. The command uses the machine profile. It never widens the allowed vendor list. An external destination needs explicit adoption first.

JDKM verifies the successor before staging the switch. It preserves custom Maven XML, changes owned fields and checks the remaining JDKs before publishing the new ownership and profile. If both products remain after an interruption, inspect `jdkm doctor --offline`. Resolve any pending journal using `repair --apply` from the original account, then preview the same `replace` operation to reuse the verified destination. Unknown installer outcomes remain on hold. A missing source must be restored first or explicitly released before reviewing a separate install.

## Project documents

| Document | What it covers |
| --- | --- |
| [RC2 qualification](docs/qualification.md) | Historical WinGet removal trials and patch upgrade evidence |
| [RC1 field test](docs/field-test.md) | Initial installation, patch recovery and scheduling |
| [Release and scheduling](docs/m6.md) | Distribution, compatibility, scheduling, history and removal of the tool |
| [Maintenance and retention](docs/m5.md) | Start a feature track and inspect fallback windows |
| [Supervised package changes](docs/m4.md) | Install, patch and recover a verified package |
| [Local setup and repair](docs/m3.md) | Interactive ownership, default selection, Maven sync, recovery and test limitations |
| [Catalog and previews](docs/m2.md) | Available commands, proxy settings, interpretation of results and local verification |
| [Detailed design](docs/design.md) | CLI behavior, configuration, release selection, ownership, Windows integration and recovery |
| [Development roadmap](docs/roadmap.md) | Delivery sequence, platform qualification and [release criteria](docs/roadmap.md#first-release-criteria) |
| [Glossary](glossary.md) | Shared terminology for releases, ownership, paths, Maven and automation |
| [Contributor instructions](AGENTS.md) | Repository conventions and verification workflow |
| [Design self-review](docs/roadmap.md#design-self-review) | Conflicts resolved during review, design assumptions and remaining tests |

## Design decisions

| Decision | v1.0 behavior |
| --- | --- |
| [D1 · Distributions](docs/design.md#distribution-policy) | Manage one installation per major by default. Allow one per vendor and major. Use configurable priorities and per-major overrides. Vendor replacement requires explicit approval. |
| [D2 · Lifecycle](docs/design.md#initial-installation-and-retention) | Start with configured majors only. Retain LTS releases acquired through feature tracking. Keep an EOL non-LTS alongside its verified successor for seven days by default. |
| [D3 · Default JDK](docs/design.md#stable-paths-and-windows-environment) | Default to the highest supported managed major. Keep a global `current` junction, vendor-specific `jdk-current` aliases and stable per-major paths. Maintain machine `JAVA_HOME` and PATH order. |
| [D4 · Maven](docs/design.md#maven-toolchains) | Use the user file by default. Sync only generated or explicitly adopted JDK entries. Preserve project labels, custom XML and unrelated toolchains. |
| [D5 · Automation](docs/design.md#maintenance-and-scheduling) | Preview by default. Scheduling is disabled until enabled and defaults to `patch`. Only explicit `full` enrollment authorizes unattended retirement after all retention and eligibility checks. |
| [D6 · Platform](docs/design.md#platform-support-and-extensibility) | Ship a standalone `jdkm.exe` and a ZIP for both Windows targets. Use built-in Rust providers, default JDK directories and a portable planner. Defer custom installation paths and native Linux deployment. |
| [D7 · Requirements](docs/design.md#managed-jdk-lifecycle) | Keep ownership separate from persistent requirements. Save only on request. |
| [D8 · Reconciliation](docs/design.md#managed-jdk-lifecycle) | Verify absence, offer release or restoration and defer unattended by default. |
| [D9 · Replacement](docs/design.md#managed-jdk-lifecycle) | Verify a same-major successor before approved vendor migration. |
| [D10 · Transparency](docs/design.md#managed-jdk-lifecycle) | Explain effective configuration, sources and decisions by major. |
| [D11 · Uninstall](docs/design.md#managed-jdk-lifecycle) | Review exact removal, dependencies, fallback and requirement changes together. |
| [D12 · Native MSI removal](docs/design.md#native-msi-removal) | Verify one machine product and remove only its product code. Keep the same checks for unattended retirement. |

## First use

On an existing machine, [automatic initialization](docs/design.md#automatic-initialization) offers a single review of detected JDKs, links and Maven entries. A matching resource stays unmanaged until selected. On a fresh machine, an empty profile requests no JDK installations.

The [six-JDK example](docs/design.md#worked-example) shows the expected plan for a dated inventory. It is a test case. Actual package changes, Windows compatibility and recovery must be verified during development.
