# Windows Sandbox field test for RC1

For the subsequent exact removals and uninterrupted patch trial, see [RC2 qualification](qualification.md).

20 December 2026 · Windows client x64 build 26100.10270 · signed-in, elevated disposable account · 1.0.0-rc.1

The test used the existing Windows Sandbox session. Only a dedicated read-only input directory and an empty results directory were shared. Application state, JDK homes, registry edits, toolchains and tasks belonged to the guest. Results below omit the machine SID and network address.

## Clean startup

The original binary failed before printing a version with `0xC0000135`. The image imported `VCRUNTIME140.dll` and the clean guest lacked it. The x64 MSVC build now links its runtime statically. The packaging check rejects the old image and accepts the replacement. The replacement printed its version before any guest prerequisites were installed.

The first corrected standalone executable and its ZIP copy both had SHA-256 `af7dc7de2638c4005b7922e78c72f0df2f3e36659d8472c97c6c172616714a1b`. The example profile passed offline inventory.

| Guest observation | Result |
| --- | --- |
| `doctor --offline` with no JDK, state or App Installer | Exit 0. Missing Java settings reported. No initialization |
| `setup --empty --apply --json` twice | Exit 0 both times. Second call preserved ownership |
| `repair --offline --apply` with no managed homes | Exit 0. No integrations created |
| `schedule status` before and after setup | Disabled |
| `install 17 --vendor temurin` with no WinGet | Exit 3. No fallback or installation |

## Task Scheduler

From a protected subdirectory under Program Files, enable and run each mode on an empty machine. Exercise actual Windows task execution by starting the registered `check` task. Inspect status after each enable. Re-enable without a mode after `full`. Disable before ending the test.

- All four manual invocations exited 0. Windows reported task result 0 for the separate scheduled check. History returned five completed records.
- Re-enabling selected `patch`. The prior full-mode generation was rejected with exit 3. Editing the profile to request `full` blocked the queued patch run with exit 3.
- Revocation succeeded even with malformed test TOML. Ownership remained byte-identical. The test profile was removed and final status was disabled.

These empty-machine runs exercise actual registration and revocation. They do not prove a scheduled patch, unattended retirement, missed triggers or behavior after a restart.

## WinGet and installation

The guest began without App Installer. Direct and proxied downloads of the complete MSIX bundle timed out. Resuming with HTTPS byte ranges over the supplied proxy succeeded. The assembled bundle and prerequisites matched published SHA-256 hashes for [Microsoft's WinGet 1.30.320 release](https://github.com/microsoft/winget-cli/releases/tag/v1.30.320). Registration was confined to the guest.

- Live searches and previews for Oracle 25 and Temurin 17 exited 0 with unchanged ownership. WinGet had a Simplified Chinese locale.
- A direct `install 25 --vendor oracle --apply` selected MSI `25.0.5.1`. Windows Installer reported success. JDKM observed the registration, reused the Oracle alias, published ownership and cleared its journal.
- The persisted machine default pointed to `C:\Program Files\zhdpt\jdkm\current`. The first PATH entry was its `bin` directory. Both `java` and `javac` reported 25.0.5.1 after refreshing the test process environment. The existing PATH and unrelated Maven fixture survived.
- The guest's WinGet `ProxyCommandLineOptions` setting was false. A separate forced-proxy search exited 3 with the policy explanation. It left the policy unchanged and omitted the endpoint from its report. The successful bootstrap transfer used the proxy outside WinGet. It is not evidence of an authorized WinGet proxy install.

## Adoption and physical PATH references

WinGet downloaded the earlier `EclipseAdoptium.Temurin.17.JDK` package `17.0.20.101`. Its hash and valid Eclipse Foundation signature were verified. Installing the [MSI](https://adoptium.net/installation/windows/) directly in the guest simulated a pre-existing installation. Its default options added a version-specific machine PATH entry.

JDKM classified the product as unmanaged. Explicit adoption selected just that product. Repair created the major and vendor aliases, restored the global PATH order and synchronized Maven. The first patch attempt stopped before invoking the installer with exit 3. Ownership was unchanged and there was no pending package journal.

The earlier preview missed that physical PATH reference. The corrected candidate reproduced the hold in preview and identified both paths. The test harness changed exactly the old fixture's `bin` entry to `C:\Program Files\Eclipse Adoptium\latest\jdk-17\bin`, preserving the registry type and entry order. JDKM does not silently adopt such a PATH entry. A new preview selected only the Temurin 17 patch.

## Patch, interruption and recovery

WinGet verified and ran the Temurin upgrade. The pre-fix CLI exited 4 and retained an `Installed` journal. WinGet's catalog offered `17.0.21.102`. The actual MSI and `winget list` both reported `17.0.21.10002`. The release file, MSI display name and approved installer URL all identified `17.0.21.1+2`. The initial verification had treated the two packaging revisions as contradictory.

The corrected build checked both encodings against the independently verified runtime and build. It recovered using `repair --offline --apply` without running the installer again. This was a real upgrade followed by recovery across builds. This run did not exercise an uninterrupted upgrade with the final RC1 executable.

| Postcondition | Observation |
| --- | --- |
| Product and physical folder | Product code changed. Folder changed from `jdk-17.0.20.101-hotspot` to `jdk-17.0.21.10002-hotspot` |
| Major alias | `C:\Program Files\Eclipse Adoptium\latest\jdk-17` unchanged. Its compiler reported 17.0.21.1 |
| Machine default | Refreshed process resolved both Java tools to Oracle 25.0.5.1. One global bin at the front of PATH |
| Maven | Both registered paths ran the expected compiler. Unrelated XML and its comment survived. Repeating sync changed no bytes |
| Stability | Repeated offline repair, update preview and maintain preview returned 0 with no actions. No pending journals |
| Audit | The failed verification remained visible. A follow-up change records a successful repair separately and clears the unresolved flag |

## Final candidate

The final executable SHA-256 was `0689a352d1c2d49ae3d0260b79384816d39f90687fbc8dd54eac0979c09275a8`. In the populated guest, the extracted binary passed offline diagnostics, repeat repair and a check of the history flags. The successful repair appeared above the earlier failure. The failed-only filter retained that historical failure.

Both previews found zero actions. `maintain --apply` and a default `patch` schedule run exited 0. The original XML hash was unchanged, both major aliases remained valid and Java 25 was still the default. The task was disabled and Windows reported no remaining JDKM task. The private directory contained zero pending journals.

The final source passed formatting, strict Clippy, 163 Windows tests and 159 Ubuntu tests. Live provider tests stay separate from the default test counts. The offline packaging script checks the standalone binary against the ZIP copy, dependency inventory, license files, checksums and example profile.

## Scope limits

The guest covered one Windows 11 build and one initiating account. No host JDK, machine environment, Maven profile or scheduled task was changed. The guest retained its two test JDKs and WinGet. RC1 did not test uninstallation, feature transitions, real overlap expiry, reboot recovery, a second account or Windows 10 22H2. See the [release matrix](roadmap.md#windows-release-matrix).
