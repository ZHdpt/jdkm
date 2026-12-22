# zhdpt jdkm — Development roadmap

**Windows roadmap · M0–M6 baseline · [M7–M12 lifecycle work](#lifecycle-delivery) · desktop qualification pending**

[Design decisions](../README.md#design-decisions) · [Detailed design](design.md) · [Windows release matrix](#windows-release-matrix) · [Self-review](#design-self-review)

The first implementation milestone delivers a read-only inventory. M4 introduces supervised patching. M5 verifies feature transitions and safe retirement. M6 adds opt-in scheduling and packages the release. **Windows 10 22H2 x64** and **Windows 11 x64** are targets. The [first public release](releases/v1.0.0.md) uses reduced field qualification.

M0 records design decisions. For M1 and M2, local Windows and portable tests can close a milestone when hosted runners or disposable desktops are unavailable. Record each gap separately. This reduces the cost of development while leaving OS and installer behavior unverified. See the [M1 verification guide](m1.md).

## Delivery sequence

| Milestone | User-visible result | Depends on | Changes allowed by that milestone |
| --- | --- | --- | --- |
| M0 · Design review | Final design and reviewed acceptance cases | D1–D6 and initialization | Documentation only |
| M1 · 0.1 | Local inventory, default and Maven diagnostics | M0 | Read-only inspection |
| M2 · 0.2 | `search` and accurate previews | M1 | Read-only package and lifecycle queries |
| M3 · 0.3 | Setup, adoption, default selection, repair and Maven synchronization | M2 | Approved state, paths, environment and XML |
| M4 · 0.4 | `install` and `update` | M3 | Verified installs and same-major upgrades |
| M5 · 0.5 | `maintain` and optional `--retire` | M4 | Feature transitions and individually qualified removals |
| M6 · 1.0 | Windows distribution and repeatable maintenance | M5 | Opt-in scheduling, including qualified full unattended maintenance |

## M0 · Design baseline

- [x] [D1](design.md#distribution-policy) Establish uniqueness rules, vendor selection and explicit migration approval.
- [x] [D2](design.md#initial-installation-and-retention) Request only configured majors initially. Retain new LTS installations and keep EOL non-LTS predecessors for seven days by default.
- [x] [D3](design.md#stable-paths-and-windows-environment) Specify stable global, per-vendor and per-major aliases, machine JAVA_HOME and PATH order.
- [x] [D4](design.md#maven-toolchains) Specify managed Maven entries, extended metadata, backups and synchronization.
- [x] [Initialization](design.md#automatic-initialization) Define single-invocation review and recoverable first-run enrollment.
- [x] [D5](design.md#maintenance-and-scheduling) Specify previews, one-command apply, patch scheduling by default when enabled, explicit full automation, deferrals and history.
- [x] [D6](design.md#platform-support-and-extensibility) Require both desktop OS targets, x64 Rust, machine-wide WinGet packages, vendor-default directories, compiled providers, standalone EXE and ZIP.
- [x] Complete the [design self-review](#design-self-review) and assign outstanding evidence to implementation milestones.

**Exit evidence.** The design decisions, acceptance cases and platform matrix are recorded. Implementation starts at M1. VM provisioning and client qualification are development tasks.

## M1 · Establish trustworthy inventory

- [x] Create one stable Rust package, a library and the `jdkm` binary. Record the toolchain, minimum Rust version, dependency choices and locked build instructions. Build a Windows x64 executable.
- [x] Add Windows and Linux CI for configuration, selection policy, inventory and CLI tests. Keep Windows registry and drive APIs behind Windows compilation guards.
- [x] Verify the CLI locally on Windows x64 and run portable tests with the minimum Rust version. Defer hosted CI until the workflow can run on a remote.
- [x] Exercise an empty synthetic installation and an existing Windows desktop without elevation. Defer the [disposable desktop matrix](#windows-release-matrix) and network isolation checks under the reduced qualification scope.
- [x] Implement typed configuration, local discovery, legacy and modern Java version parsing, physical-home deduplication, ownership reporting and default resolution. Implement read-only Maven inspection for `maven list` and `maven doctor`.
- [x] Model the [six-JDK snapshot](design.md#worked-example) with synthetic registry, directory, environment and Maven fixtures. Include the relative alias and two `current` tags. Exclude local usernames, proxy values and unrelated registry data.
- [x] Add readable tables, schema-versioned JSON and exit-code tests. Make offline inventory independent of WinGet, Java execution, Maven execution and elevation.

**Demonstration.** `jdkm list --json` returns six distinct, unowned JDKs from the fixture. `jdkm maven list` shows six existing entries and zero managed entries. `jdkm doctor --offline` explains the absent JAVA_HOME, Oracle shim and Maven metadata conflict. Repeat with an empty process PATH. The local report still works and does not mutate configuration.

**Local results, 20 December 2026.** The Windows x64 build passed 33 tests and the portable suite passed 31 tests on Ubuntu. Both the synthetic inventory and a non-elevated Windows 11 scan found six JDKs and six toolchains with zero managed resources. An empty process PATH test passed. The [self-review](m1.md#m1-self-review) records fixes and limitations.

## M2 · Prove catalog discovery and preview

The read-only planner combines the inventory with exact WinGet offers and dated vendor evidence. See [M2 commands and local verification](m2.md) for supported package schemes, the proxy tests and outstanding limitations.

- [x] Test exact WinGet lookup and installed-product correlation with redirected English and Chinese output. Verify support for version, scope, architecture, source, policy and proxy switches. Classify numeric process outcomes. Report absent WinGet registration separately. Distinguish provider limitations, vendor OS certification, release maintenance and catalog lag. Reject unsupported root or scope requests before invoking an installer.
- [x] Record redacted response fixtures for both vendor sources. Define expiration and review dates, test clock changes and validate the Temurin EOSL evidence process. Establish supported package-to-runtime comparisons.
- [x] Implement candidate filtering, desired majors, default selection, duplicate handling and explicit reasons for every proposed action or hold. Render dependent changes and unknown future paths.
- [x] Simulate empty configuration, only 17 and 21, a vendor override without an installation request, a duplicate LTS and feature major, and an unavailable target. On a fresh setup no unlisted major may appear, even if a newer GA exists. After enrollment, a later run may advance the track without reinstalling the original major.
- [x] Test both uniqueness modes, vendor priority, per-major overrides, unavailable explicit selections and migration suggestions. Switching modes must never silently remove an installation.
- [x] Preview `install`, `adopt`, `repair`, `update` and `maintain`. Keep all mutation paths disabled. Test policy failures, unreachable sources, missing agreements, pins and incomplete output.

**Local results, 20 December 2026.** The live preview confirmed five newer packages, Oracle 21 catalog lag and zero authorized changes. Simulated adoption produced five patch actions, no removals and projected default Oracle 27. The same evidence produced identical actions. WinHTTP proxy rejection was tested on loopback. A test runner verified WinGet proxy arguments and failure behavior. A full proxy traffic trace remains deferred.

**Decision point.** If the WinGet CLI cannot reliably identify offers or products for a supported client, retain read-only reporting for that case. Evaluate structured queries with equivalent proxy guarantees before enabling writes.

## M3 · Repair an existing installation safely

- [x] Introduce versioned ownership records, explicit adoption, a machine lock, journal, backup and interruption recovery. Validate the initiating user, privileged operations and protected storage.
- [x] Use simulated input to exercise selected adoption, intentional empty setup and cancellation. Use a fake executor to verify the handoff from first-run setup to `maintain --apply` without invoking a real installer. A subsequent launch must skip completed setup even with zero managed packages. Check that read-only commands and unattended tasks never start an interactive setup.
- [x] Interrupt setup before and after publishing the transaction ID, start competing initializers and change an entry during review. Verify that readers see only a complete approved selection. Test damaged state and a second Windows user without re-adopting machine packages.
- [x] Exercise [first-run ownership](design.md#first-run-and-ownership). Adopt only Temurin 17 without `--maven` and verify zero managed entries. Apply explicit XML adoption for 17, restart and verify exactly one managed entry, unchanged XML and five unmanaged entries. Test link adoption independently.
- [x] Test a fresh generated entry, an identical foreign entry, duplicate candidates, reordered XML, a different profile, a moved file, a changed managed field, missing state and interruption between XML verification and state persistence. Never take ownership by inference or generate duplicates.
- [x] Implement the global junction and both vendor aliases, all four selection strategies, D1 tie-breaking, environment notification and fresh-process resolution. Exercise adoption of the fixture Oracle link and creation of the missing Temurin link.
- [x] Build the XML editor independently with byte-preservation fixtures. Cover both Maven scopes, custom paths, vendor labels, existing custom fields, conflicts and user overrides. Cover extended and minimal generation, omission of `current` and `env` for new entries, backups, automatic sync and all three independent Maven commands.
- [x] Integrate the changes under `repair --apply`. Require matching preconditions and rescan after each operation. Never invoke WinGet mutations during repair. Verify that manual defaults remain valid or the operation is deferred. Disabling sync or changing the Maven file must preserve outstanding references.

**Local scope.** Checked items cover implementation, isolated fixtures and the [M3 verification results](m3.md#verification). The registry was simulated. A real offline Maven build ran on Oracle 27 and compiled with Temurin 17 using a generated temporary toolchain. Machine writes and the full elevated sequence remain unqualified.

- [ ] Run the following desktop demonstration when an isolated machine is available. This is deferred under the reduced test scope.

**Deferred demonstration.** In an isolated Windows VM, launch `jdkm` once and approve the six JDKs and matched Maven entries in one review. Verify that setup leaves existing XML, JDKs and environment unchanged. Select Temurin 11 and verify the global junction follows it while the Oracle and Temurin aliases still resolve to 27 and 17 respectively. Restore highest-major selection. Disturb one owned alias and PATH order, then repair both. Compile a small Maven project using a selected older toolchain while a fresh shell runs the highest managed major. A second repair produces zero writes. A concurrent edit survives.

## M4 · Deliver same-major updates

- [x] Execute one exact approved install or upgrade at a time. Validate scope, package ID, architecture, version and observed physical home. Record any change in product code.
- [ ] Test both vendors in disposable VM snapshots. Inspect each installer's environment and directory changes. Include a Temurin build with a changed folder and an Oracle build with an installer-owned junction. In `vendor-major` mode, verify both vendors for one major can be patched independently with separate aliases and Maven entries. Assert that the provider never passes `--location` and resolves the actual installation under the correct vendor parent.
- [ ] Exercise blocked proxies, unavailable versions, source failures, installer cancellation, an ordinary WinGet pin, running Java processes, a foreign link, duplicate products, Windows restart requests and interrupted post-install integration.
- [ ] Publish a candidate binary with a compatibility table, installation instructions, redacted example output and a recovery guide. Keep retirement disabled for every product and platform lacking exact removal evidence.

**Demonstration.** Upgrade a lower major last. A fresh shell still selects the configured default. IDE-style stable paths and Maven toolchain selection resolve correctly. An injected failure leaves a precise recovery report. Running `update` again against the same successful fixture changes nothing.

**Local evidence.** [M4 operator guide and verification](m4.md) covers the supervised development build. [One guest](field-test.md) has since exercised an Oracle install and a Temurin upgrade with recovery. Full vendor qualification remains pending.

**First operational checkpoint.** This is the earliest candidate recommended for a supervised patch run outside the test VM, after reviewing its preview and the qualification evidence for the exact environment.

## M5 · Qualify feature transitions and removal

- [x] Add rolling GA selection to apply, with explicit LTS retention. Test a successor that is already installed, a new LTS, a missing package and an EA-only candidate.
- [ ] Run the first interactive `maintain --apply` with the real provider on a disposable target. Verify setup completes in one invocation and only requested majors are installed. Advance the enrolled track in a subsequent invocation.
- [x] Test successive GA releases before cleanup, interrupted verification and a vendor-specific catalog gap. Preserve pending predecessor records and block an implicit vendor change.
- [ ] Start with 25 absent from `ensure_lts`. Simulate 24 → 25 → 26, restart the tool and verify 25 still receives eligible patches. Its stable path and Maven entry must survive the non-LTS deadline. Check that TOML stays byte-identical and a fresh machine gets no extra LTS from this history.
- [ ] Complete and verify the successor before inspecting the predecessor for removal. Detect known external references, active processes, protected majors and conflicting ownership.
- [x] Persist the [retention window](design.md#initial-installation-and-retention). Use a controlled clock to check late WinGet availability, EOL after verification, unsuccessful verification, a restart, a repeated scan, zero days, a custom duration and invalid values. Verify that a preview cannot start the timer and an unavailable successor blocks cleanup even after expiry.
- [ ] Qualify precise uninstall targeting for each supported vendor. Capture the old and new product identities. Confirm an unrelated installation of another major survives. Test interactive confirmation of the exact product and resource set and the separate full-mode authorization path. Block a changed target or revoked approval. Test a change between review and execution and a different initiating account.
- [ ] Interrupt every step between installing the successor and verifying the surviving environment. Test pending cleanup, ambiguous uninstall outcomes, stale data, locked files and a second maintenance run.

**Demonstration.** In the 26 → 27 fixture, verify 27 three days after 26 reaches EOL. Keep 26, its alias and its Maven entry usable for seven full days after verification. Requesting retirement at 167 hours and 59 minutes must leave 26 intact. At 168 hours recheck all prerequisites and authorization before removing only 26. In 24 → 25 → 26, reuse 25 and retain it as LTS. A failed transition never initiates removal of the predecessor.

**Local evidence.** The [M5 guide](m5.md) covers the retention boundary. [RC2 qualification](qualification.md) records precise targeting for two JDK 26 products in one x64 Windows 11 guest. Keep the broader removal milestone open for interactive confirmation, other builds, restarts and multi-account testing.

**Decision point.** If exact removal cannot be proven for a package family, leave it installed and show a manual cleanup report. Do not advertise automatic retirement for that family.

## M6 · First release and operation

- [ ] Verify supported Windows and WinGet combinations on clean and previously populated machines. Test a managed proxy, a restricted account and paths containing spaces and non-ASCII characters.
- [x] Publish a D6 capability matrix by OS, CPU architecture, package provider, vendor, scope, root and operation. Require an explicit unsupported result for combinations outside the tested set. Run portable planner fixtures on Windows and Linux.
- [ ] Qualify [D5 scheduling](design.md#maintenance-and-scheduling) under the initialized Windows account. Verify that installation and setup create no tasks. Test enable, status, disable and run, supported triggers and missed-run handling. Enabling without an explicit mode selects `patch`.
- [ ] Exercise `check`, `patch`, `maintain` and `full` on identical snapshots. Only full mode may retire eligible non-LTS predecessors unattended. Verify the seven-day boundary, missing successor, never-retire setting, protected builds, changed XML, blocked process, different account, revoked mode and interrupted retirement. Try a queued full task after lowering the mode, editing TOML to widen scope, replacing the executable path or disabling the task. No stale approval may permit a removal.
- [ ] Verify that `jdkm history` reports applied, deferred and failed work. Inspect redaction, expiry of completed history, retention of unresolved recovery records and reporting of pending new majors in patch mode.
- [ ] Verify no interactive agreement or elevation prompt can strand a scheduled run. Test overlapping invocations, machine restart, no logged-in desktop where supported, partial availability and return-code reporting.
- [ ] Build the locked `x86_64-pc-windows-msvc` release. Publish `jdkm.exe` and a ZIP containing that same binary, example configuration, usage, compatibility and recovery guides. Verify checksums and include a dependency and license inventory, release notes and instructions for removing jdkm without breaking JDK paths.
- [x] Assign a review cadence for provider behavior and support data. Recheck before every feature release and whenever vendor terms, WinGet output or installer behavior changes.

**Candidate evidence.** [Operation and release notes](m6.md) cover the local build, supported scope and outstanding limitations. The initial M6 snapshot passed 154 Windows and 150 Ubuntu tests, including schedule definitions, all four permission levels, revocation, queue replacement, history redaction and expiry. The [RC1 field report](field-test.md#final-candidate) records the first patch recovery. The [RC2 report](qualification.md) covers the subsequent trials. Local packaging verifies both formats and every ZIP entry. No public release or desktop qualification is implied.

## Lifecycle delivery

[Accepted decisions D7–D12](design.md#managed-jdk-lifecycle) extend the RC2 baseline. Implement, review, test and commit each milestone separately. Preserve existing state and opt-in permissions. Report live qualification separately from fixture results.

| Milestone | Acceptance examples | Status |
| --- | --- | --- |
| M7 · Configuration and visibility | Inspect effective settings and origins, validate, initialize, export, explain a major and save an explicit requirement. Exercise comments, redaction, concurrent edits and task invalidation. | Implemented. 188 Windows and 184 Ubuntu tests. Read-only profile, export, explanation and save preview checked on six managed JDKs. Live profile writes pending. |
| M8 · Release and restoration | Simulate externally removed Oracle 21, replacement MSI and incomplete evidence. Match preview to apply, review the requirement, release or restore without replay. Test prompt and unattended policy boundaries. | Implemented. 200 Windows and 196 Ubuntu tests. Live previews accepted Oracle 21 release, blocked redundant restore and protected the active Oracle 27. No live mutation. |
| M9 · Shared removal | Isolate exact targeting, approvals, integration staging and recoverable execution from D2 retirement decisions. Retain RC2 safeguards under failure, restart and re-entry. | Implemented. 206 Windows and 202 Ubuntu tests. Exercised reversible default changes, XML and profile replay guards and lost installer results. No change to exact MSI qualification. |
| M10 · Explicit uninstall | Exercise one unambiguous managed target, pins, requirements, active track, fallback defaults, last JDK and shared references. No unattended expansion. | Implemented. 215 Windows and 211 Ubuntu tests. Host Oracle 21 preview verified exact MSI hold, owned Maven and alias impact. No live uninstall. |
| M11 · Vendor replacement | Exercise Oracle 21 to Temurin 21 with preserved Oracle 27 default, minimum approved profile edits, owned Maven migration, failed successor, interruption and survivor checks. | Implemented. RC3 passed 228 Windows and 224 Ubuntu tests. Verified Windows x64 packaging. Oracle 21 host preview preserved Oracle 27 as projected default and held on exact qualification before installing Temurin. Live migration pending. |
| M12 · Native MSI removal | Use the exact Windows Installer product code for explicit uninstall, replacement, foreground and scheduled retirement. Exercise rejected and changed identities, revoked approvals, pins, failures, restarts and no replay. | Implemented in RC4. 234 Windows and 228 Ubuntu tests passed. Verified the packaged Oracle 21 and Temurin 17 uninstall previews and Oracle 21 to Temurin 21 preview with proxy. Oracle 27 remained the projected default. Six managed products and Maven bytes were unchanged. No live removal. |

**RC4 field observation.** After a user-run Oracle 21 to Temurin 21 replacement, read-only checks confirmed both actions in history, no remaining Oracle 21 MSI key or major alias, six managed installations and six managed toolchains with zero doctor warnings. An offline Maven build launched on Oracle 27 selected the migrated Temurin 21 toolchain. The compiled class ran on Adoptium 21.0.13.1+2-LTS. This is one interactive result.

**Deferred field evidence.** The [RC2 trials](qualification.md#qualified-products) tested WinGet uninstall. Verify [D12](design.md#native-msi-removal) independently on disposable desktops. Include Oracle 21 to Temurin 21 with an unrelated default, removal of each vendor, both retirement modes, a matching per-user product, installer errors, restart recovery and re-enrollment on both OS families. Preserve before and after registrations, MSI events, surviving hashes and toolchain files.

## 1.0.0 release review

**Standards** — Four issues fixed. Installer recovery now limits environment rollback to verified homes and applicable Oracle shims. Installation requires known WinGet pin state. Temurin package ordering accounts for both verified revision encodings. Test stores use their existing user context abstraction so headless builds do not need a desktop session.

**Spec** — Four issues fixed and one limitation documented. The [Adoptium roadmap](m2.md) replaces a blanket expiry date. Saving a future LTS uses matching evidence. LTS retention begins at enrollment. WinGet validates client capabilities and legacy Oracle rows without enumerating individual patch releases. The native installer call remains synchronous. If Windows Installer stops responding, inspect the product and installer activity before recovery. JDKM cannot safely infer failure or replay removal.

The Windows and Ubuntu CI jobs build and test Rust stable and the minimum supported compiler. On a matching version tag, the release job checks the archived executable, notes and SHA-256 manifest from the same run before publishing. Only the tag job receives write permission.

## Windows release matrix

Full desktop qualification requires testing the same build on both OS families. Windows 11 success cannot substitute for Windows 10 evidence. The rows below still require full qualification. The [initial field test](field-test.md) and [RC2 trials](qualification.md) record partial evidence from one Windows 11 guest. Use separate disposable x64 environments with snapshots for machine-changing tests.

| Qualification | Windows 10 22H2 x64 | Windows 11 x64 | Evidence to retain |
| --- | --- | --- | --- |
| OS and client identity | Build 19045, record revision | Record release and build | Edition, architecture, locale, WinGet version, source and account registration |
| Clean desktop | EXE and ZIP | EXE and ZIP | Matching binary checksums, startup without a JDK, local inventory without WinGet, no setup side effects on read-only commands |
| Populated desktop | Oracle and Temurin | Oracle and Temurin | Verified package identities, machine scope, actual default paths, links, adoption and Maven file before and after |
| Patching and feature transitions | Test each vendor | Test each vendor | Direct and proxied queries, safe deferrals, same-major upgrades, default selection and exact-removal evidence |
| Scheduling and recovery | All four enabled modes | All four enabled modes | Registered account, privilege separation, cancellation, restart, revoked authority, history and no implicit enrollment |

Use the observed WinGet 1.30.320 and Maven 3.9.12 as reference versions. Determine minimum client capabilities through tests. M2 establishes the required command capabilities. Record tested client versions per OS. The [reference inventory](design.md#worked-example) covers Temurin 8, 11 and 17 plus Oracle 21, 25 and 27. Replay the dated offers in fixtures. For live runs, use eligible versions actually available at test time and explain differences from the fixture.

**Release decision.** Publish results by OS, vendor, major, architecture, scope and operation. Record upstream certification separately from observed behavior. Document blocked combinations with a reason and a negative test. For 1.0.0 the maintainer accepted reduced field qualification because both disposable OS environments were unavailable. Publish after review, Windows packaging and green CI. Retain the open rows for later desktop testing. A successful hosted build does not qualify an installer or scheduler.

## First release criteria

These are the full qualification goals, including deferred field work. Each completed row requires recorded evidence. Synthetic tests establish decision logic. Only disposable-machine integration runs establish Windows installer behavior. Keep the development candidate separate from final release qualification. Block unsafe or ambiguous targets at runtime. The decision IDs refer to the README.

| Acceptance case | Decision | Required result | Evidence |
| --- | --- | --- | --- |
| A1 · Existing machine | D1, D5 | Six homes, correct vendors and Java 8 version, no duplicate aliases, no implicit adoption | Fixture JSON and read-only comparison |
| A2 · Package selection | D1, D2 | Five upgrades on the dated fixture, one catalog gap, both uniqueness modes and correct vendor precedence. No unapproved replacement or downgrade | Deterministic planner tests |
| A3 · Trustworthy network behavior | D6 | Explicit proxy and direct modes honored or rejected, no bypass, no credentials in logs | Controlled network trace and failure reports |
| A4 · Machine-wide installation | D6 | Each qualified vendor installs under its intended root and resolves from a second Windows account | Before and after VM inventory |
| A5 · Stable selection | D3 | Highest, highest LTS, fixed and manual modes survive reverse installation order. Vendor aliases remain independent. A managed PATH starts with one absolute global bin entry and preserves vendor shims behind it. | Inspect junctions, machine environment and fresh-shell resolution of `java` and `javac` |
| A6 · Maven | D4 | Only generated or explicitly adopted entries change. A selected older compiler works, Java 8 keeps `1.8`, custom fields survive and a second sync changes no bytes. | First-run and recovery tests, XML comparison and a real Maven build |
| A7 · Lifecycle | D1, D2 | Fresh setup installs only configured majors. Tracked LTS retention and the seven-day non-LTS overlap survive restarts. Missing successors, stale data, pins, unknown ownership and LTS status prevent unsafe removal. | Policy fixtures, clock tests and a controlled transition |
| A8 · Recovery | D3–D5 | No unintended product removal, lost concurrent XML edit, overwritten foreign directory or blind installer replay | Crash injection and VM recovery logs |
| A9 · Unattended use | D5 | No task by default. Patch mode never adds or retires a major. Full mode retires only verified eligible predecessors after the overlap. Blocked work never prompts, terminates processes or reboots. | Mode matrix, scheduler history, JSON results, recovery journal and next interactive status |
| A10 · Portability | D6 | Planner tests pass with recorded inputs without importing Windows dependencies | Windows and Linux CI results |
| A11 · Distribution | D6 | Standalone binary and extracted ZIP launch on clean Windows 10 22H2 x64 and Windows 11 x64 images. Both formats contain the same executable. Verify the provider omits `--location`. | Executable checksums, packaging inventory and separate OS test logs |

Run formatting, linting, locked builds and tests locally and in CI where available. Keep privileged, networked installation tests separate from routine pull-request tests. Preserve build identifiers, environment versions, redacted plans, observed postconditions and unresolved exceptions with each qualification run.

## Design self-review

**20 December 2026 · Documentation review complete.** The review checked the six decisions and automatic initialization against the CLI, configuration, state transitions and release tests. The following changes resolve inconsistencies found during review. Runtime evidence remains outstanding.

| Finding | Resolution in the design | Verification during development |
| --- | --- | --- |
| Windows 10 was optional and examples suggested arbitrary JDK roots. | Both x64 OS targets are mandatory. Use vendor defaults and never pass `--location`. Keep Maven file selection and the global alias independent. | M2 and M6, A4 and A11 |
| Vendor OS certification, a maintained Java major and an available package could be confused. | Report them independently. Preserve the Oracle 21 catalog gap as a regression case. No implicit downgrade, removal or vendor change. | M2, A2 and A4 |
| Inline enrollment could advance the feature track before the first requested installation finished. | Evaluate the track as it stood at command start. A newly enrolled starting major advances only on a later maintenance run. | M2, M3 and M5, A1 and A7 |
| A newer GA could overwrite pending cleanup, or a delayed installer could consume the overlap. | Preserve each predecessor separately. Start the interval at the later of EOL and verified local transition. Recheck current eligibility before removal. | M5, A7 and A8 |
| A patch could leave a manual default or a previously registered Maven file pointing at a deleted home. | Check existing references before mutation, including disabled or relocated XML targets. Defer unsafe changes and preserve unrelated edits. | M3–M5, A5, A6 and A8 |
| Scheduled authority could diverge from configuration or outlive revocation. | Record the maximum mode at enrollment. Recheck the account, current permission and target before changing any resource. A pending job cannot raise its own authority. | M5 and M6, A9 |
| M3 previously required a live maintenance operation before package execution existed. | Exercise the first-run handoff with a fake executor at M3 and with actual qualified package actions at M5. | M3 and M5, A1 and A8 |

**Document checks passed.** Rendered all three Markdown files, checked table structure, whitespace and 60 local links and anchors, parsed the TOML and XML samples, and verified their paths, labels and default settings. Checked the six decisions, seven milestones, eleven acceptance cases and the 168-hour example for consistency. These checks cover documentation only.

**Design assumptions to verify.** The 24-hour lifecycle cache, end-of-support evidence, WinGet output handling, scheduled account rights and installer correlation need tests on the exact clients. The weekly schedule and 30-day history in the example are configurable. The later-of rule for starting the seven-day overlap protects the full local fallback period. The tool cannot discover every external dependency or guarantee MSI rollback. A failed verification must preserve the last working configuration where possible and report recovery steps.

## After Windows 1.0

1. Qualify custom JDK installation roots, other architectures and additional Windows editions independently. Allow user scope only for a provider that can honor it.
2. Extend vendor migration to additional qualified products and platforms.
3. Prototype a Linux distribution using its native package manager, symlinks, environment, privileges and timer. Reuse the portable acceptance cases with platform-specific expectations.
4. Consider WinGet publication of jdkm itself, an MSI, additional JDK distributions and Gradle. Defer runtime plugins until there is a demonstrated need.
