# zhdpt jdkm — Detailed design

**Windows design · D1–D12 accepted · [Delivery status](roadmap.md#lifecycle-delivery)**

[Design decisions](../README.md#design-decisions) · [Development roadmap](roadmap.md) · [Self-review](roadmap.md#design-self-review)

| Area | Sections |
| --- | --- |
| Scope and use | [Platforms and deliverables](#platform-support-and-extensibility) · [Worked example](#worked-example) · [Commands](#operator-interface) · [Scheduling](#maintenance-and-scheduling) |
| Policy | [Configuration](#configuration-and-durable-state) · [Retention](#initial-installation-and-retention) · [Initialization](#automatic-initialization) · [Selection](#selection-rules) |
| Implementation | [Rust modules](#rust-design) · [Ownership](#first-run-and-ownership) · [WinGet](#winget-adapter) |
| System changes | [Paths and default](#stable-paths-and-windows-environment) · [Maven](#maven-toolchains) · [Recovery](#apply-failure-and-recovery) |

## Purpose and scope

A developer should be able to point an IDE at `C:\Program Files\Eclipse Adoptium\latest\jdk-17` once, upgrade JDK 17 repeatedly, and keep using that path. Updating JDK 8 last should leave the selected JDK 27 first on `PATH`. A new feature release should replace an obsolete non-LTS only after the new one works.

The v1.0 targets are Windows 10 22H2 x64 and Windows 11 x64. The standalone Rust executable `jdkm.exe` manages machine-wide Oracle JDK and Eclipse Temurin installations through WinGet and integrates with Maven 3.9.x. The Cargo package is `zhdpt-jdkm`. Local inventory requires no Java runtime. See [platform support](#platform-support-and-extensibility) for installer restrictions and the [roadmap](roadmap.md) for required tests.

A **major** is the Java feature number, such as 8 or 27. A **patch** here includes interim, update, patch and build revisions within that major. A **feature transition** changes the tracked major. The policy distinguishes generally available releases (GA), early access (EA), long-term support (LTS) and end of service life (EOSL).

**Existing capabilities.** The workspace contained no application code. Reuse WinGet's package catalog, installer execution and verification, vendor-provided JDK `release` files and Oracle junctions. Use Windows Task Scheduler for optional scheduling. [Winget-AutoUpdate](https://github.com/Romanitho/Winget-AutoUpdate) already covers scheduled package upgrades. [DiamTek JVM](https://diamtek.github.io/Java-Version-Manager-Windows/docs/USAGE.html) is a useful reference for diagnostics and [mise](https://mise.jdx.dev/lang/java.html) for version selection. The work specific to this project is coordinating those changes with release support, durable paths and Maven.

**Outside the first release.** No custom JDK download or extraction, general removal of unmanaged Java products, JRE management, project shell hooks, GUI, resident daemon or Linux installer. The tool does not rewrite IDE settings, project POMs, service configurations or arbitrary Java registry records.

## Worked example

A read-only inventory on 19 December 2026 found the following machine packages. Versions below are WinGet package versions. They are examples for tests, never a built-in list of current releases.

| Package candidate | Installed | Offered by WinGet | Expected result after adoption |
| --- | --- | --- | --- |
| `EclipseAdoptium.Temurin.8.JDK` | `8.0.504.1` | `8.0.514.1` | Patch 8, keep Maven label `1.8` |
| `EclipseAdoptium.Temurin.11.JDK` | `11.0.32.101` | `11.0.33.101` | Patch 11 |
| `EclipseAdoptium.Temurin.17.JDK` | `17.0.20.101` | `17.0.21.102` | Patch 17 |
| `Oracle.JDK.21` | `21.0.12.0` | `21.0.12.0` | Report catalog lag, retain Oracle 21 |
| `Oracle.JDK.25` | `25.0.4.1` | `25.0.5.1` | Patch 25, retain as LTS |
| `Oracle.JDK.27` | `27.0.0.0` | `27.0.1.1` | Patch 27, keep as default and follow the feature release |

[Oracle published 21.0.13.1](https://www.oracle.com/java/technologies/downloads/) while the local WinGet source offered only 21.0.12.0 for Oracle. Temurin 21 was available separately. A correct report distinguishes a missing vendor update in WinGet from a fully patched installation. It never interprets this gap as end of support or consent to change vendor.

**Before adoption.** All six installations are visible. None may be updated or removed by jdkm. The existing Oracle `latest\jdk-21`, `jdk-25` and `jdk-27` are junctions. Temurin has three matching symbolic links. Oracle's directory also contains a relative `latest\jdk-current` link. Machine `PATH` contains Oracle's `javapath` shim. No persistent `JAVA_HOME` was found. The Maven user file has six usable paths and two entries marked `current`.

**After review and adoption.** With the profile below, the dated support and catalog evidence and successful provider checks, the preview should show five possible upgrades, one catalog warning, no new major and zero removals. It should list any environment changes, identify reusable links, and warn about the Maven metadata. Actual new directories are discovered after installation. After successful application, repeating the same policy against unchanged offers should produce no additional package or integration changes, even if warnings remain.

The following abbreviated preview illustrates the distinction between a patch, a hold and an already working alias. Actual output would include every affected product and resource.

```text
UPDATE   EclipseAdoptium.Temurin.17.JDK  17.0.20.101 -> 17.0.21.102
RECHECK  Temurin latest\jdk-17           discover and verify new home
HOLD     Oracle.JDK.21                   vendor newer than WinGet
REUSE    Oracle latest\jdk-27            installer-owned junction
DEFAULT  Oracle 27                       highest eligible managed major
WARN     Maven user toolchains           current appears on 25 and 27
TOTAL    5 upgrades, 0 new majors, 0 removals
```

## Operator interface

Each example is a separate PowerShell invocation for the planned CLI. In particular, the two schedule commands show alternative permissions. The accepted [first-run setup](#automatic-initialization) starts from bare `jdkm` or the first interactive write. Observation commands remain read-only. Action subcommands preview unless `--apply` is present. `--dry-run` explicitly requests preview and conflicts with `--apply`.

```powershell
jdkm list
jdkm current
jdkm search --vendor temurin --major 21
jdkm doctor --offline
jdkm maven list
jdkm maven doctor
jdkm adopt --all --links --maven
jdkm adopt --all --links --maven --apply
jdkm install 17 --vendor temurin --apply
jdkm update --proxy http://127.0.0.1:7890
jdkm update --apply
jdkm maintain --dry-run
jdkm maintain --apply
jdkm maintain --apply --retire
jdkm default 25 --apply
jdkm default 17 --vendor temurin --apply
jdkm default --highest-lts --apply
jdkm default --manual --apply
jdkm default --highest --apply
jdkm repair --apply
jdkm maven sync
jdkm maven sync --apply
jdkm schedule status
jdkm schedule enable --apply
jdkm schedule enable --mode full --apply
jdkm schedule run --apply
jdkm schedule disable --apply
jdkm history --last 10
jdkm history --failed
```

| Command | Contract |
| --- | --- |
| `jdkm` without arguments | On first interactive launch, offer setup in the same invocation. On later launches show status. |
| `list` | Show local installations, owners, actual Java versions, links and effective default. No network required. |
| `current` | Show the saved selection policy, resolved major, vendor, physical home, system and vendor aliases, and any difference between persisted and effective command paths. |
| `search` | List supported GA JDKs with applicable WinGet packages. Show catalog gaps separately on request with `--diagnostics`. |
| `doctor` | Explain unsupported, ambiguous, untracked or stale evidence, conflicts, proxy restrictions, permissions and unfinished runs. |
| `adopt` | Optional for later additions, recovery or targeted enrollment. Select one installation by major and optional `--vendor`, or use `--all` for all unambiguous installations. Record package identity. `--links` and `--maven` separately authorize maintenance of verified matching resources. Show conflicts before enrollment. |
| `install` | Add one eligible JDK under the configured uniqueness rule. Reuse a matching managed package. A pre-existing unmanaged match requires adoption. Never replace another vendor implicitly. |
| `update` | Upgrade managed releases within their major and vendor, then reconcile links, environment and Maven. No new major or retirement. |
| `maintain` | Update managed JDKs, ensure configured majors and advance an established feature track. Show retained predecessors, earliest removal times and any blockers. |
| `default` | Persist a validated default rule in machine state and reconcile the default. An unavailable fixed target leaves the previous rule and default intact. |
| `repair` | Rebuild owned links, environment and Maven entries from verified installations. Never run an installer or uninstaller. |
| `maven list` | Show entries, selected file, resolved JDKs and ownership status without writes. |
| `maven doctor` | Report duplicates, stale or conflicting metadata, ownership conflicts and broken references. |
| `maven sync` | Preview Maven-only changes. Use `--apply` to write and verify them with a backup. Never implicitly adopt an entry, retarget a link or invoke WinGet. |
| `schedule` | Inspect status, enable, disable or run the configured schedule. Writes require `--apply`. Show the account, mode, cadence, next run and authorized actions. |
| `history` | Inspect redacted maintenance results, including deferred items and recovery advice. Filter by `--last N` or `--failed`. |

### Maintenance and scheduling

**D5 accepted.** Give each command a clear limit on what it may change. Preview is the default. An explicit `--apply` calculates and executes a fresh plan in one invocation. A separate preview is optional. Preview does not alter packages, links, registry values, Maven files, ownership or timers. An online query can still refresh provider caches. After first-run adoption, show the resulting action plan for the selected resources. Setup confirmation grants ownership only. Recheck the plan under the writer lock and stop if its scope changes.

| Invocation | Permitted work after successful initialization |
| --- | --- |
| `jdkm update` or `jdkm maintain` | Show the corresponding plan, including blocked actions. No managed changes or start of a retention period. |
| `jdkm update --apply` | Patch managed JDKs within their current major and vendor. Reconcile approved links, environment and Maven entries. Report new feature releases and pending cleanup separately. |
| `jdkm maintain --apply` | Include patching, configured missing majors and an enrolled feature track. A new major can become the system default immediately under D3. Retain predecessors. |
| `jdkm maintain --apply --retire` | Also offer interactive removal of eligible predecessors after all D2 checks. This can perform the other maintenance actions in the same invocation. |

**Scheduling is opt-in.** Installation and first-run setup create no tasks. Once enabled, Windows Task Scheduler runs under the initialized Windows account. The default mode is `patch`. Selecting `full` explicitly grants standing approval for the bounded retirement policy below. The selected mode is an upper limit on allowed actions. All modes honor the configuration, WinGet pins and existing ownership.

| Mode | Same-major patches | Configured additions and new GA releases | Eligible EOL non-LTS removal |
| --- | --- | --- | --- |
| Disabled (`enabled = false`) | No task | No task | No task |
| `check` | Report | Report | Report |
| `patch` (default when enabled) | Apply | Report | Report |
| `maintain` | Apply | Apply | Report |
| `full` (explicit opt-in) | Apply | Apply | Apply after revalidation |

**Task controls.** `jdkm schedule enable --apply` enables patching by default. `jdkm schedule enable --mode full --apply` explicitly selects unattended maintenance, including eligible removals. The other selectable modes are `check` and `maintain`. Omit `--apply` for a preview. Use `schedule status` to inspect, `schedule disable --apply` to revoke and `schedule run --apply` to execute the enrolled mode now. Re-enabling without a mode always selects `patch`. Support daily, weekly and monthly local-time triggers and optional catch-up. The weekly time in the example profile is illustrative.

**Authority for scheduled work.** CLI enrollment records the authorized maximum mode, account SID, executable path and hash, profile hash and task identity in protected machine state. The CLI leaves TOML unchanged. An explicit `automation.enabled = false` vetoes enrollment. When present, `automation.mode` caps the requested mode in the order `check < patch < maintain < full`. Editing TOML alone cannot create or widen a task. A changed profile or executable requires fresh enrollment. Revoke the grant before removing the task. Treat interrupted registration as disabled until the task and state agree.

Register the absolute path of an administrator-controlled `jdkm.exe` with arguments `schedule run --apply --json` and its enrollment ID. The ID distinguishes generations of the same task. Refuse enrollment from a user-writable executable location. Reject an obsolete enrollment ID, a different account or a mismatched task definition before planning changes. Under the writer lock, reload authorization before each new mutation. Never execute a queued action above the current limit. A running installer is allowed to settle before reconciliation. Re-enabling a task creates a new enrollment. No schedule may adopt unmanaged resources, migrate an existing vendor, accept agreements or bypass installer restrictions.

**Full mode.** Use the same planner and checks as interactive maintenance. An enrolled GA successor can become the new default immediately under D3. Retain its predecessor and keep the existing alias and Maven entry usable through the D2 interval. On the first eligible run at or after expiry, recompute the exact predecessor identity, ownership, fresh EOL evidence, successor health, default, references, locks and protection status. Only then may full mode retire the old product unattended. Always exclude LTS releases, unmanaged or ambiguous installations, pins, protected majors and the active or fixed default. A schedule delay can extend the overlap. It can never shorten it.

**Unattended execution.** Never prompt for setup, elevation, agreements, vendor changes or ownership. Report missing prerequisites and exit without waiting. Defer an in-use JDK and dependent actions to the next run. Proceed with independent operations only if safe. Stop package changes after an unexpected execution failure and reconcile the observed state. Never kill processes, reboot automatically or overlap another writer. Reuse the normal recovery journal and D4 user scope.

**Retirement authority.** Interactive `maintain --apply --retire` requires confirmation of the displayed products, versions, dependent links and XML entries. Only an enabled `full` schedule can authorize retirement without that prompt. An ordinary `maintain --apply`, `--json` alone or elapsed time never grants removal authority. `policy.retirement = "never"` overrides both paths. Recheck permissions and stop on a changed target. Package and source agreements require separate prior acceptance.

**History.** Keep redacted local summaries with mode, actor, authorization source, versions, outcomes, deferred work, retirement dates and failures. Report unavailable feature information separately from patch results. Show the latest result on the next interactive status display. Support `jdkm history`, `jdkm history --last 10` and `jdkm history --failed`. The illustrative 30-day history limit is independent of JDK retention. Preserve unresolved recovery records.

### Result contract

Text and `--json` report the same operation. Use a versioned JSON object containing `schema`, `operation`, `mode`, `observed_at`, `actions`, `warnings`, `blockers`, `result` and `exit_code`. Each action names the target, effective policy source, reason, outcome and any recovery step. Show predicted paths as unresolved until verified. JSON mode sends diagnostics to stderr and never prompts.

| Exit | Meaning |
| --- | --- |
| `0` | Valid preview or completed operation. Warnings and informational opportunities are listed separately. |
| `2` | Invalid arguments, schema or unsupported settings. |
| `3` | Required work blocked or deferred before any requested change completed, including missing initialization or another writer. |
| `4` | Execution failure or partial completion, including successful patches alongside deferred required patches. |
| `5` | A restart is required. Stop further package work and record the resume point. |

A restart takes precedence over partial completion. A schedule may report a new GA or pending retirement outside its authority without treating it as failed work. An unexpected failure is distinct from an expected deferral.

## Configuration and durable state

### Distribution policy

**D1 accepted.** These three rules govern management within one target scope. The sample priority order and vendor assignments below illustrate the configuration. They do not authorize changes to any installed JDK.

| Choice | Behavior |
| --- | --- |
| Installation uniqueness | `major` is the default. Oracle 21 and Temurin 21 compete for one managed installation. In `vendor-major` mode both may be managed, each with its own stable vendor path and Maven vendor label. Neither mode retains multiple patches of one vendor and major. |
| Vendor selection | For a new installation, filter for eligible vendors. Honor an explicit `--vendor` first, then a per-major override. Otherwise choose the first eligible vendor in the configured priority list. If a specifically requested vendor or override is unavailable, report the blocker. |
| Vendor replacement | `suggest` is the default. Report an eligible alternative and the affected paths and toolchains. Upgrades keep their current vendor. Only a separately approved replacement may switch an existing installation. |

Changing the priority list, an override or the uniqueness mode never removes a JDK. Switching back to `major` with two managed vendors creates a conflict that requires selecting which to keep. In `vendor-major` mode a request to install a second vendor is an addition. Commands targeting one installed product must disambiguate matching vendors. Bulk updates consider each independently.

For the Oracle 21 catalog gap, v1.0 reports the lag and can suggest Temurin. It does not uninstall Oracle 21 or change vendor-specific paths. Only an explicitly reviewed [vendor replacement](#managed-jdk-lifecycle) may switch a managed installation.

### Initial installation and retention

**Confirmed for D2.** A fresh setup installs only the versions specified in configuration. Automatically retain an LTS acquired through feature tracking, even if absent from the original configuration. Keep an end-of-life (EOL) non-LTS alongside the new generally available (GA) JDK for a configurable number of days. The default is seven days.

**Initial package selection.** Installation and [automatic initialization](#automatic-initialization) alone have no JDK side effects. On the first manual or scheduled maintenance run that may add majors, only `policy.ensure_lts` and an optional, explicitly numbered `policy.feature_major` request installations. An empty configuration requests none. Vendor preferences, overrides and the existence of newer releases never add initial targets. An unavailable or unsupported requested major is reported without substituting another major. Existing JDKs require explicit adoption, which the first-run review can collect inline.

For example, `ensure_lts = [17, 21]` alone requests just 17 and 21. Adding `feature_major = 27` starts a moving track at 27. Only after that starting major has been verified and enrolled may a subsequent maintenance run advance the track. Persist its current major separately so the original starting number never causes a downgrade or reinstallation after a transition. A missing enrollment record requires reconciliation before advancing. A one-off `install` remains an explicit user operation.

**LTS retention on an established machine.** When a tracked release is verified as LTS, record its retained status in machine state alongside its feature role. When a newer GA takes over, only the feature role moves. Keep the LTS installation, stable path and Maven entry, and continue eligible same-major updates. Do not start the non-LTS timer for it. Keep the original TOML unchanged so copying it to another machine still installs only its configured majors.

For example, if feature tracking installed 25 during a 24 → 25 → 26 transition, 25 remains managed alongside 26 even if `ensure_lts` never listed 25. If 25 was already managed, reuse the same installation and Maven entry.

**Overlap calculation.** Start the overlap at the later of confirmed end of support and the first successful local verification of the successor for this transition. Verification includes the JDK, stable paths, configured environment and enabled Maven integration. This gives a full week to test the successor even if WinGet publishes it late. If the vendor gives no precise end timestamp, use the first observation that positively establishes EOL. Missing support evidence or a failed verification keeps the predecessor in place.

| Example with `retention.eol_non_lts_days = 7` | Outcome |
| --- | --- |
| Day 0 · JDK 26 reaches EOL, 27 is unavailable locally | Keep 26. No countdown starts. |
| Day 3 at 10:00 UTC · 27 passes all local checks | Start the overlap. Keep 26, its stable alias and Maven entry usable for fallback. |
| Day 10 at 09:59 UTC · retirement requested | Still too early, even with `--retire`. |
| Day 10 at 10:00 UTC or later | Recheck eligibility on the next maintenance run. Removal still depends on D5 authorization and a working successor. |

Store the two timestamps and both installation identities in durable state. Calculate the earliest removal time in UTC using whole 24-hour days. Repeated checks, ordinary patch updates and restarts preserve the start time. A preview never starts the clock. Recompute the deadline from that start and the current setting, and show it in text and JSON. Reject negative, fractional or overflowing values. Zero removes only the waiting period. With missing state, a clock anomaly or an unusable successor, defer removal.

Keep the old release visible as an unsupported fallback. Exclude it from new automatic default choices and preserve its alias and Maven entry until actual retirement. A user can invoke its binaries by the stable path. The timer never applies to LTS installations or unmanaged JDKs. The full overlap costs disk space for one additional JDK and leaves an unsupported runtime available for explicit use.

**Lifecycle defaults.** Keep an unsupported LTS installed, warn and suggest an eligible alternative vendor when available. Do not start a non-LTS timer for it. Exclude early access. Protecting a major prevents retirement and replacement while allowing supported patches. Pinning additionally freezes its patch level.

### Example profile

This example names the six majors in the inventory. The five LTS majors are retained and 27 is the initial feature target. Omitting the feature target leaves tracking disabled on a fresh setup. The populated example is for the reference machine only. Ship it as a separate example with no automatic import. A missing configuration requests zero new JDKs and enables no schedule.

```toml
schema = 1

[packages]
provider = "winget"
source = "winget"
scope = "machine"
architecture = "x64"

[distribution]
allowed = ["oracle", "temurin"]
preference = ["oracle", "temurin"]
uniqueness = "major" # Also supports "vendor-major"
replacement = "suggest"

[distribution.overrides]
"8" = "temurin"
"11" = "temurin"
"17" = "temurin"
"21" = "oracle"
"25" = "oracle"

[policy]
patch = true
retain_lts = true
ensure_lts = [8, 11, 17, 21, 25]
feature_major = 27
feature_vendor = "oracle"
retirement = "explicit" # Interactive confirmation or explicit full-mode enrollment

[retention]
eol_non_lts_days = 7
protected_majors = []
pinned_majors = []

[default]
strategy = "highest"

[environment]
scope = "machine"
manage_java_home = true
manage_path = true
path_position = "first"

[links]
root = 'C:\Program Files\zhdpt\jdkm'
current = "current"
vendor_directory = "latest"
vendor_current = "jdk-current"
major_pattern = "jdk-{major}"
manage_vendor_current = true

[maven]
enabled = true
target = "user"
ownership = "managed"
metadata = "extended"
auto_sync = true
backup = true
java8_label = "1.8"

[maven.vendors]
oracle = "Oracle Corporation"
temurin = "Temurin"

[maven.metadata_fields]
runtime_version = true
runtime_name = true
lts = true
current = false
env = false

[automation]
enabled = false
mode = "patch"

[schedule]
provider = "windows-task-scheduler"
frequency = "weekly"
day = "saturday"
time = "03:00"
run_if_missed = true

[execution]
when_in_use = "defer"
on_failure = "stop"
allow_reboot = false

[report]
enabled = true
retention_days = 30

[network]
mode = "system"
```

- **Precedence.** Valid command overrides take precedence over the saved default selection, machine TOML and built-in defaults, in that order. The saved selection affects only `default`. `default --reset` clears it. Show the effective source for each override. A command cannot bypass management ownership or policy prohibitions.
- **Validation.** Unknown keys, unsupported schemas, invalid majors, conflicting vendor rules and unsupported provider capabilities stop planning. Require absolute roots and single safe path components for each alias name and vendor subdirectory. Only `links.major_pattern` takes a placeholder, exactly one `{major}`. Reject traversal, reserved names and collisions with physical homes. Validate vendor names and require the priority list to contain each allowed vendor once. `retain_lts = false` is also reserved. A user may disable patching, omit the feature track, select `retirement = "never"` or protect specific majors using `retention.protected_majors`. Protection blocks retirement and vendor replacement while permitting supported patch updates. `retention.pinned_majors` also blocks automatic patching.
- **Resolution.** For a new major, apply [D1](#distribution-policy). The optional `feature_vendor` selects the starting vendor absent a per-major override. Persist the enrolled vendor. If a later override conflicts with it, or the successor is unavailable for that vendor, report the conflict and hold the transition. Priority fallback may never silently change an established track.
- **Paths and scope.** Resolve vendor defaults using the Windows Program Files location. Do not accept a custom JDK installation root or user package scope in v1.0. The `links.root` setting controls the global alias parent only. `maven.home` and `maven.path` locate toolchain files independently. Machine environment changes and user-scoped Maven writes have separate authorization.
- **Storage.** Under `%ProgramData%\zhdpt\jdkm` keep administrator-controlled `config.toml`, versioned `state.json`, cached lifecycle evidence and per-run recovery records. Separate desired configuration, observed package ownership and disposable cache. Store user Maven ownership and backups in the target user's local application data. Missing or corrupt ownership data requires re-adoption. Never reconstruct permission to delete from a folder name.
- **Network.** Support `system`, `proxy` with `network.url`, and `direct`. `--proxy URL` and `--no-proxy` are mutually exclusive. Apply the same selection to WinGet and vendor metadata queries. Reject embedded credentials and redact endpoints from reports. `--offline` prevents network use, allows local diagnostics and repairs to known verified paths, and blocks package operations or a new default choice without current evidence.

## Managed JDK lifecycle

**D7–D12 accepted.** This extension supersedes the original deferral of vendor migration. [RC2 behavior](configuration.md) remains the baseline for existing users. See the [roadmap](roadmap.md#lifecycle-delivery) for delivery and field evidence.

### D7 · Requirements and ownership

An installed JDK can be unmanaged or managed. A requirement is independent of both. Keep the profile sparse. `install` and `adopt` record verified ownership without changing TOML unless the user requests `--save`. For a single, unambiguous LTS, saving ensures a unique entry in `policy.ensure_lts` and the chosen vendor in `distribution.overrides`. Reject unrepresentable requests such as saving both vendors for one major. A feature track is an explicit user decision. Never infer a track from an incidental install. Removing a requirement preserves ownership and future patch eligibility.

Show the affected settings in preview. Preserve comments, unrelated keys, UTF-8 and line endings. Restrict writes to the protected machine profile under the existing writer lock. Never write through a substituted profile, link or stale snapshot. Validate the proposed file, back up the original and replace atomically. Save only after the associated ownership change verifies. If a later step fails, report completed work, retain recovery evidence and never replay a package to repair a configuration edit. Changed profile bytes invalidate the task grant. Require reviewed re-enrollment and never silently widen authority.

### D8 · Missing installations

Classify a recorded product separately as verified, confirmed missing, changed or uncertain. Absence requires a complete scan, no matching registration, no original home or replacement identity and no unresolved installer. An unreadable registry, policy exclusion or different MSI cannot establish absence. Surface the same reasons in preview and execution, including the effect on other majors. Continue independent work only when every affected reference and transaction can be verified.

`release N [--vendor V]` relinquishes ownership without uninstalling. Preserve working links and XML as unmanaged resources. Review dangling owned references separately. `restore N [--vendor V]` requests a supported same-vendor, same-major installer, then verifies and rebinds the resulting identity. Restoration can change the patch. A read-only command reports choices without prompts. Interactive maintenance offers restore, release, replacement or leave pending, with pending the safe default. A requirement that would reinstall a released product must be explicitly retained or withdrawn.

Schema 1 adds optional `[reconciliation] missing = "prompt"`. With `defer` report only. With `restore`, only confirmed missing required products may be restored by approved maintenance. Unattended restoration requires fresh enrollment in `maintain` or `full` covering that explicit setting. A schedule never prompts, adopts a replacement or releases ownership.

### D9 · Vendor replacement

`replace N --from V --to W` migrates one managed installation. Installation and verification of the target precede any source removal. Permit temporary coexistence only for this pair. Reuse an eligible managed target or hold for adoption. Preserve the existing global default when unrelated. Review fixed choices, both vendor defaults, feature and retention obligations, temporary disk use, project selectors and external path risks. Migrate only owned Maven fields, preserve custom XML and verify both tools. Keep the old JDK on any failed prerequisite.

With no profile or a vendor-neutral requirement, keep TOML unchanged. Show the minimum edits for a conflicting vendor override or vendor-specific fixed selection, including any saved default rule. Obtain separate approval. Never broaden allowed vendors, change global preference, override a protection or redirect the installer-owned Oracle link. Record intermediate phases and retain a resumable result if both products remain.

### D10 · Explain decisions

`config show` presents effective values and origins, including saved selection and automation limits. `config validate` checks syntax, constraints and inventory conflicts. `config init` offers a minimal reviewed profile. `config export` produces portable requirements for review without granting ownership or exporting private endpoints. `explain N` explains management, requirements, vendor choice, installed and available versions, support, pins, paths, toolchains, default, blockers and alternatives. Support local inspection and structured output without materializing state. Distinguish an unset automation key from an explicit limit.

### D11 · Explicit uninstallation

`uninstall N [--vendor V]` targets one verified managed product. Show the exact MSI, vendor, version, physical path, affected aliases, Maven entries, resulting defaults and configuration effects. Never infer the target from preference when ambiguous. An approved explicit uninstall can remove an LTS or shorten an overlap. Scheduled full mode retains only D2 retirement authority. Share native MSI identity checks, idle checks, revalidation, survivor verification and recovery between removal workflows. Reject pins, protected products, unknown or unqualified identities, other account dependencies and unresolved references. No force switch.

- Preserve a standalone preference or override. If a requirement would become unsatisfied, ask to remove it, keep it with a reinstall warning or cancel. Noninteractive callers must choose exactly one of `--remove-requirement` and `--keep-requirement` in that case. Keep requirements still fulfilled by a surviving vendor.
- Verify and switch automatic defaults before removal. Resolve a fixed selection explicitly. Block manual references. Require explicit approval before clearing the last owned global settings. Safely remove obsolete owned vendor aliases and stop or replace an active feature track with approval. Never discard dependent transitions.
- Review and journal the operation before staging. Recheck authority and identity at launch. Verify product absence and surviving integrations before publishing ownership and configuration. Restore reversible changes after a verified failure. A crash, unknown outcome or reboot request must prevent installer replay. Preserve evidence for the same account and report recovery steps.

## Native MSI removal

**D12 · Accepted for RC4.** Explicit `uninstall`, the source step of `replace`, foreground retirement and eligible unattended retirement use one Windows Installer adapter. This supersedes the RC2 WinGet removal allowlist. Product codes, OS revisions and WinGet builds from [earlier field tests](qualification.md) are historical evidence. RC4 retains the supported desktop and architecture checks. No operator-supplied product codes, uninstall strings, executable paths or alternate removal commands are accepted.

**Selection and permission.** WinGet still supplies discovery, installer delivery, upgrades and pins. A removal needs a known unpinned result for each affected package ID. Apply proxy policy to WinGet and vendor requests. Native removal takes no proxy arguments. Keep D2 retention, successor, idle and deadline checks and D11 ownership, consent, default, link, account, Maven and recovery checks. An explicit foreground decision never grants schedule permission. Only a currently authorized `full` run may retire a qualifying predecessor. Re-enroll after replacing the executable.

**Identity.** Bind one managed Oracle or Temurin JDK to its recorded product code, physical home, installed MSI version, vendor and recorded runtime version. Missing runtime evidence blocks removal. Require one x64 uninstall registration under HKLM with the Windows Installer marker and no competing 32-bit key. Check the [product contexts](https://learn.microsoft.com/en-us/windows/win32/api/msi/nf-msi-msienumproductsexw) for the exact code. Reject per-user ambiguity, advertised products, missing or unreadable data and mismatches with [machine product information](https://learn.microsoft.com/en-us/windows/win32/api/msi/nf-msi-msigetproductinfoexw). A preview can inspect the signed-in account and machine. Apply checks all accounts. Recheck the original before installing a replacement, before staging changes and at dispatch.

**Dispatch.** Serialize removal under the machine writer. Stage reversible changes, check pins again, then revalidate local identity, staged references and authority. Record launch intent before the single [MsiConfigureProductExW](https://learn.microsoft.com/en-us/windows/win32/api/msi/nf-msi-msiconfigureproductexw) call with `INSTALLSTATE_ABSENT`, silent UI and [REBOOT=ReallySuppress](https://learn.microsoft.com/en-us/windows/win32/msi/reboot). Restore the prior UI level. No shell or WinGet uninstall fallback. Treat a non-start as a rejection. An installer error permits rollback only after proof that the old installation is intact. Treat 3010 and 1641 as restart holds. A lost result or uncertain return retains the journal and blocks replay.

**Verification.** Success requires native product absence, disappearance from both registry views and the original home, and verified surviving installations, aliases, environment and Maven bindings. Only then publish ownership and approved profile edits. Recovery uses the same evidence without launching any installer. A failed check preserves the journal for investigation. Validate the native path independently on disposable desktops before claiming release qualification.

**Windows visibility.** Always inspect the current user and machine. Apply additionally enumerates all users. Windows Installer can omit advertised-only unmanaged products for other accounts during that enumeration. An unknown product at the start of a read-only enumeration is evidence of absence in that scope. The same status returned by an uninstall leaves the outcome unconfirmed.

## Rust design

Start with a single Cargo package containing a thin binary and a library. Group behavior by decisions that change together. Keep Windows-specific dependencies behind `cfg(windows)`. A portable planner can run against recorded evidence on any development machine.

```text
                         command + profile
                                |
            local inventory + lifecycle + package offers
                                |
                                v
                  policy and ordered action plan
                         /              \
                  render preview       apply with lock
                                           |
                          package -> rescan -> integrate
                                           |
                             verify -> optional retirement
                                           |
                                    rescan and report
```

| Module | Interface and responsibility | Replacement or test double |
| --- | --- | --- |
| `cli` | Parse intent, validate incompatible flags, render the same result as text or JSON. | Command transcripts |
| `inventory` | Return verified homes, registration evidence, paths, conflicts and ownership from a read-only scan. | Windows registry and filesystem, recorded inventory |
| `catalog` | Given an exact distribution, major, target and network mode, return versioned offers and their applicability. Execute one authorized package action and classify its outcome. | WinGet CLI, scripted fake, future Linux package manager |
| `lifecycle` | Return timed vendor evidence for GA status, LTS classification, maintenance and latest known patch, each with provenance. | Oracle, Temurin, recorded or offline data |
| `policy` | Convert observations, profile, intent and a supplied clock into an ordered plan. Own vendor filters, retention, update and default rules. | Table-driven inputs, no OS calls |
| `windows` | Inspect or change a single link or environment setting with an expected prior value. Return verification evidence and restoration information. | Temporary roots and an in-memory environment |
| `maven` | Given XML and verified homes, produce a minimal edit set or explain a conflict. Apply against an unchanged target with backup. | Fixture files and Maven integration tests |
| `run` | Serialize writes, journal progress, enforce prerequisites, rescan after installers and reconcile interrupted work. | Failure injection at each durable checkpoint |
| `schedule` | Register, inspect and disable a task for the initialized account. Invoke the same planner and executor as manual runs. | Windows Task Scheduler, test clock and fake scheduler, future Linux timer |

Use Rust traits at the package, lifecycle and operating system seams where behavior must vary. Keep policy choices as data and pure functions. Avoid a runtime plugin loader or a separate crate per module initially. Evaluate `clap`, `serde`, `toml`, `serde_json`, `windows`, a blocking HTTPS client with system trust and explicit proxy control, and an XML parser with source ranges. Confirm proxy behavior, XML fidelity, licenses and Windows build support before selecting dependencies.

### Identities and evidence

| Record | Important fields and invariant |
| --- | --- |
| Installation | Vendor, major, architecture, scope, canonical home, implementation, Java release string, runtime build, package ID, installed package version and product code where available. A path is only one piece of evidence. |
| Managed record | Stable logical identity, installed or adopted origin, retained LTS and tracked feature roles, initiating user SID, predecessor identity, last verified product and paths, authorized alias and XML ownership. A changed MSI product code requires revalidation. |
| Feature transition | Tracked vendor and major, predecessor and successor identities, confirmed EOL time, first verified transition time and status. Preserve evidence until retirement is resolved. |
| Offer | Source, exact package ID, raw version, scope, architecture, compatibility evidence and time. Keep package and Java version namespaces separate. |
| Lifecycle fact | Vendor, major, release status, support status, LTS flag, latest vendor build if known, source, observed time and expiry. Missing facts stay unknown. |
| Action | Kind, reason, target, required evidence, expected prior state, dependencies, authority and success checks. A preview can leave the new physical home unresolved. |
| Run record | Run ID, actor, machine scope, config fingerprint, original observations, each attempted action, observed result, restoration data and next safe operation. |

The planner produces the same action ordering for the same inputs. It never executes commands derived from a saved plan. Apply rebuilds the plan under the lock, checks preconditions immediately before each write and stops on a changed identity, target version or authorization. Re-scanning may resolve an expected unknown path. Any new package or removal outside the plan stops the operation. A subsequent invocation must calculate a new plan within its authorized scope.

## Discovery and release selection

### Automatic initialization

**Automatic initialization accepted.** A first-time user can complete setup in a single interactive invocation. Bare `jdkm` starts setup automatically. A first interactive `jdkm maintain --apply` or other write command starts the same review and can continue the requested action in that process. There is no prerequisite sequence of `list`, `adopt` and `maintain` commands.

1. **Detect.** Check the machine state and recovery journal. A valid initialized state with zero managed items counts as complete. An unfinished transaction, corrupt state or evidence of lost records requires recovery. If no records survive, treat everything as unmanaged. A new Windows user reuses valid machine state and reviews only their own uninitialized Maven scope when relevant.
2. **Discover and review.** Reuse the [ownership checks](#first-run-and-ownership) to build one in-memory selection. Show exact packages, eligible links and Maven entries separately, including exclusions and conflicts. Allow edits in place. Offer **Adopt selected**, **Start without adoption** and **Cancel**. One explicit approval covers only the displayed selections. Starting empty records a completed setup with zero adoptions. Cancellation leaves setup uncommitted and stops the requested action.
3. **Commit together.** Acquire the existing writer lock, recheck the approved identities and stop for a refreshed review if they changed. Reuse the existing journal to stage and verify selected machine and user records under one transaction ID. Publish that ID in the authoritative state last. Readers ignore uncommitted records. No separate first-run flag or persistent wizard step is needed. A concurrent invocation re-reads committed state before proceeding.
4. **Continue.** Bare `jdkm` ends with a summary. For a requested write, apply only its original scope and permissions after setup commits. Honor the original `adopt` selectors if supplied. Setup approval never authorizes upgrades, removal, XML edits or changes to PATH. Existing install and retirement checks still apply. A later installer failure leaves a valid initialized state and its own recoverable operation.

**Interruption contract.** Cancellation before commit leaves the previous state visible. Defer normal cancellation during the short commit, then stop before further work. After a crash or power loss, check the journal and published ID before any new write. Discard unpublished setup data or finish verifying a published set. If the published records disagree, block writes for recovery. Never expose partial ownership or replay a package action as part of setup.

**Read-only and unattended use.** Help, version, inventory, diagnostics and previews never prompt or initialize. JSON output and unattended tasks must never open a wizard. Scheduled changes rely exclusively on existing authorization. A write that requires missing setup returns a structured `initialization_required` result (exit `3`) with the interactive remedy. A user can still inspect an uninitialized machine.

### First run and ownership

**Discovery is read-only.** On a new machine with no ownership records, jdkm manages zero pre-existing resources. Configuration describes desired versions. A matching WinGet registration, JDK path, XML label or even an exact copy of an entry generated elsewhere establishes no authority to edit it. A reinstall with intact state can resume management after revalidation.

| Resource | Evidence for a proposed match | What grants management |
| --- | --- | --- |
| JDK installation | One package registration corroborated by product identity, vendor, major, architecture, scope, actual home and JDK `release` data | A verified jdkm installation, explicit first-run selection or `adopt` |
| Stable link | A known alias resolves to that verified home | Creation by jdkm, explicit first-run link selection or `adopt --links`. Installer-owned Oracle junctions remain vendor-owned. |
| Maven entry | One JDK entry in the selected file has a compatible vendor label, normalized major and stable `jdkHome` resolving to the verified installation | Verified generation, explicit first-run selection of that entry or `adopt --maven` |

On the reference machine, expect six detected JDKs and six existing Maven entries. All start unmanaged. A unique match is an **adoption candidate**. An unmatched entry stays unmanaged. Duplicates or inconsistent evidence are **conflicts** and must be excluded from bulk adoption. Never resolve a conflict by taking the first match.

**First-run example.** Launch `jdkm` once. The review lists each path and vendor before submitting the selection. This abbreviated summary assumes all six matches pass verification.

```text
First setup
  JDKs           Temurin 8, 11, 17 and Oracle 21, 25, 27
  Links          3 Temurin major aliases and Oracle jdk-current
  Reuse only     3 Oracle installer-owned junctions
  Maven          6 matching user entries

[A] Adopt selected   [E] Edit selection   [S] Start empty   [C] Cancel
```

**Optional later adoption.** If setup started empty, an operator can select one package and its Maven entry later in a single command.

```powershell
jdkm adopt 17 --vendor temurin --maven --apply
```

This records the verified Temurin 17 package and its matching Maven entry. Omit `--apply` for a preview. The other five JDKs and all existing links retain their previous status. Omitting `--maven` would leave the entry unmanaged. For an already managed package the same flag can add XML ownership later. `--all` selects unambiguous candidates for this invocation only. Show the actual matches and exclusions, and revalidate before recording. Adoption alone records the approved scope without rewriting XML or running an installer.

**Ownership records.** Keep the installation ID and verified package evidence in `%ProgramData%\zhdpt\jdkm\state.json`. Keep user Maven records in `%LOCALAPPDATA%\zhdpt\jdkm\maven-state.json`, and installation-wide records in protected machine state. Bind each entry to its scope, user SID where applicable, canonical toolchains file path, installation ID, stable alias path, vendor and version labels. Record its origin, owned fields and the last verified values. Retain the alias path as identity while its physical target may change after a verified update. XML order, comments and patch numbers are unsuitable identifiers.

**Later runs.** Require both a valid ownership record and a unique match. Compare only the fields jdkm maintains against their recorded values before editing. Preserve unrelated edits. If identity or owned fields changed externally, the target file moved, state was lost, or two entries now match, show a conflict and suspend edits to the affected entry. Never append a replacement to resolve uncertain ownership. Recover from a verified journal or request explicit adoption again. A user XML record never authorizes a machine package operation.

### Local inventory

1. Inspect machine uninstall registrations, vendor-default roots and existing alias directories. Treat registrations and WinGet correlations as evidence to cross-check. Exclude `latest` and reparse points from physical-home enumeration. Follow an alias only for bounded target validation.
2. Require `bin\java.exe`, `bin\javac.exe` and a readable `release` file. Read `IMPLEMENTOR`, `JAVA_VERSION`, `OS_ARCH` and, if present, `JAVA_RUNTIME_VERSION` or `FULL_VERSION`. Normalize `amd64` and `x86_64` to x64. Map `1.8.0_504` to major 8. Check the implementation and package family together to exclude unrelated Oracle-built OpenJDK distributions and JREs.
3. Resolve homes by file identity and canonical path. A missing registration, two physical homes sharing the configured uniqueness key outside an approved migration, a conflicting package ID or a mismatch between package and runtime makes the result diagnostic-only until resolved. Show duplicate and out-of-support installations in inventory even when absent from search.
4. Never run an arbitrary discovered executable with elevated rights. A post-install smoke test may run verified `java -version` and `javac -version` as the initiating user against absolute paths, with injection-related Java options cleared and a timeout.

### Lifecycle and package freshness

First determine support and release status, then resolve eligible packages through WinGet. Treat vendor support, availability through WinGet and authorization to accept license terms as separate questions.

| Source | How to use it | What it cannot establish alone |
| --- | --- | --- |
| [Oracle Java public APIs](https://docs.oracle.com/en-us/iaas/jms/doc/public-api-oracle-java-releases.html) and [support roadmap](https://www.oracle.com/java/technologies/java-se-support-roadmap.html) | Use `javaVersions` for support and LTS status, and `currentJavaReleases` for published builds and reported license metadata. Check release dates with the supplied clock. | Entitlement, applicability to a particular organization or package availability |
| [Adoptium release information](https://api.adoptium.net/v3/info/available_releases) and [support roadmap](https://adoptium.net/support/) | Use `most_recent_feature_release` for GA, verify Windows x64 JDK assets and cross-check the [live support table](https://github.com/adoptium/adoptium.net/blob/main/content/asciidoc-pages/support/_partials/support-table.adoc) for that major. Require an explicit EOSL row, a reached end month and a newer GA for non-LTS retirement. | Available archives may be retired. `most_recent_feature_version` can point to early access. An “at least” support date alone never proves retirement. |
| [WinGet show](https://learn.microsoft.com/en-us/windows/package-manager/winget/show) | Confirm an exact ID, version and compatible installer under the configured scope, source and architecture. | Vendor support or whether another distribution has a newer build |

Use a 24-hour freshness limit for network evidence. Record source, retrieval time, review-by date for curated rules, and reason for every decision. Cache successful validated observations only. An expired review date, failed refresh with expired data, conflicting evidence or clock anomaly yields `unknown`. Local diagnostics and restoring existing verified paths remain possible. Require fresh affirmative support for package additions and updates, and a live recheck of both retirement and successor eligibility before removal. An unavailable source cannot establish retirement. Expired Temurin rules need review even if the network API is responding.

Require explicit vendor end-of-service evidence before retiring a Temurin non-LTS. Validate the vendor’s supersession rule and successor availability during qualification. A delayed binary or catalog update leaves the old installation usable and explains why the transition is pending.

**Version comparisons.** Compare package versions within one supported ID and packaging scheme. Normalize recognized Temurin MSI and manifest revision encodings for comparison only. Require agreement with the runtime build and explicit WinGet upgrade evidence for a numerically reversed transition. Keep the original spelling for WinGet. Compare Java releases using parsed feature, interim, update, patch and build fields, with a separate legacy Java 8 parser. For example, the [Temurin 21 manifest](https://github.com/microsoft/winget-pkgs/blob/master/manifests/e/EclipseAdoptium/Temurin/21/JDK/21.0.13.102/EclipseAdoptium.Temurin.21.JDK.installer.yaml) maps package `21.0.13.102` to runtime `21.0.13.1+2`. Never synthesize a JDK home or runtime from the package string. Report uncertain mappings as unverified. Unknown order, early access, a downgrade or a pinned package blocks an automatic change.

### Selection rules

1. Filter by allowed vendor, real JDK, architecture, scope, GA and positive maintenance evidence. Only a compatible exact WinGet offer is installable. Existing held or unsupported homes remain visible.
2. Follow the [initial installation rules](#initial-installation-and-retention) on fresh machines. Retain managed LTS lines and ensure explicitly configured LTS majors. Never switch vendor because a patch was skipped.
3. Only for a previously enrolled feature track, resolve the moving target to the newest supported GA **including LTS**. Reuse an existing eligible same-vendor major. Merge coincident LTS and feature requirements into a single installation. If the requested vendor differs from an installed one, apply D1. In `major` mode show a migration suggestion. In `vendor-major` mode require an explicit second-vendor selection before adding it.

   The track starts only when the configured seed is verified and explicitly adopted or installed. Use enrollment as it stood at the start of the invocation. Inline adoption of the seed cannot also advance it to an unlisted major in that invocation. Persist the successor only after its package and integrations verify, and retain it separately if it is an LTS. A disabled track or changed vendor blocks unattended cleanup.

   Keep one pending record per non-LTS predecessor, even when another GA arrives before cleanup. Do not remove an intermediate successor that still protects an older predecessor. Process eligible predecessors oldest first. If the recorded successor is no longer eligible, require a newly verified replacement and a fresh overlap for that predecessor. A patch of the same working successor does not reset the clock.

4. For each eligible managed major, select the highest applicable same-ID patch newer than installed when patching is enabled. Report a vendor-versus-catalog gap separately. An already superseded non-LTS never receives an automatic patch.
5. Choose the default from verified eligible managed homes after package actions. Apply the [D3 selection rules](#stable-paths-and-windows-environment). A missing fixed target, unresolved higher candidate or empty eligible set keeps the last working default and reports the issue. Never choose an older default solely because a source was unavailable. If the active tracked non-LTS has reached EOSL and its successor is unavailable, preserve the working selection across unrelated upgrades, warn prominently and block retirement. This exception preserves an existing default only. It cannot newly select an unsupported JDK.
6. A managed, previously tracked non-LTS must have confirmed EOL and complete its [retention period](#initial-installation-and-retention) before it can be removed. Recheck the successor and all known references. Exclude protected or pinned installations, the active or fixed default, ambiguous products, unmanaged homes and every LTS.

| Transition | Expected plan |
| --- | --- |
| 26 → 27, 21 and 25 retained | Verify 27 and switch the default if appropriate. Keep 26 for the configured overlap before considering removal. |
| 24 → 25, 25 already managed | Reuse 25 and keep one Maven entry for 25. Verify it as the successor and preserve 24 through the overlap. |
| 25 → 26 | Keep 25 as LTS and add 26 once as the moving target. |
| 27 → 28, only EA or no compatible package | Hold 27. Explain the missing prerequisite. Never downgrade or remove it. |
| New LTS conflicts with a different vendor in `major` mode | Show both choices, keep the installation and block automatic replacement. |

## WinGet adapter

Use `winget.exe` for the first Windows release. It provides per-invocation proxy switches and matches the existing installation workflow. The [WinGet COM interface](https://github.com/microsoft/winget-cli/blob/master/src/Microsoft.Management.Deployment/PackageManager.idl) offers structured queries, but the reviewed interface lacks equivalent per-call proxy controls. Keep all text interpretation inside the CLI adapter. Revisit structured discovery if it can honor the same network policy.

**Package mapping.** Start from the union of configured, installed and vendor-reported GA majors. Use the configured vendor allowlist to limit exact lookups. Candidate families are `Oracle.JDK.<major>` for verified modern majors and `EclipseAdoptium.Temurin.<major>.JDK`. Query the exact case-sensitive ID. Only enable exceptions such as legacy Oracle 8 after verifying their distinct IDs, supported versions and installer behavior. A pattern match alone never authorizes an action.

| Task | Planned invocation or check |
| --- | --- |
| Discovery | Probe client version and capabilities. Query [show](https://learn.microsoft.com/en-us/windows/package-manager/winget/show) with `--id ID --exact --source winget --versions`. Check the selected `--version V --scope machine --architecture x64` separately. Correlate [list](https://learn.microsoft.com/en-us/windows/package-manager/winget/list) results with local product records. |
| [Install](https://learn.microsoft.com/en-us/windows/package-manager/winget/install) | `install --id ID --exact --source winget --version V --scope machine --architecture x64 --no-upgrade` |
| [Upgrade](https://learn.microsoft.com/en-us/windows/package-manager/winget/upgrade) | `upgrade --id ID --exact --source winget --version V --scope machine --architecture x64`. Require exactly one corresponding installed package. |
| Remove | Use the [D12 Windows Installer adapter](#native-msi-removal) for all product removals. WinGet supplies pin policy only. |

Require positive installer evidence for the pinned version, including a supported type, download URL and hash for the requested architecture and scope. A successful lookup that has no applicable installer blocks the action. Inspect [WinGet pins](https://learn.microsoft.com/en-us/windows/package-manager/winget/pinning) using `winget pin list` during planning and immediately before execution. A normal pin can still permit a targeted upgrade. Hold every pinned product, including gated versions, from automatic upgrade or retirement. If pin state cannot be verified, defer the affected action.

Invoke a verified Windows App Installer executable with separate OS arguments. Never evaluate shell text. Request noninteractive behavior and use silent installers when qualified. Detect supported locale flags and test redirected output. Accept only complete, unambiguous version rows for the exact family and expected major. Reject truncation, new channel formats, partial source results and unexpected output. Unknown WinGet versions can still support local inventory. Enable mutation only for qualified behavior.

Use numeric process outcomes and fresh observations to distinguish no matching package, no update, ambiguous result, blocked policy, cancellation, installer failure, timeout and restart required. Successful process exit alone proves nothing about the resulting JDK. No `upgrade --all`, forced downgrades, hash bypass, blanket agreement acceptance, automatic reboot or arbitrary installer arguments.

**Proxy handling.** Forward the requested `--proxy URL` or `--no-proxy` on every applicable lookup and mutation. Probe `winget settings export` and handle runtime denial. [WinGet gates both flags](https://github.com/microsoft/winget-cli/blob/master/src/AppInstallerCLICore/Argument.cpp#L516-L519) through `ProxyCommandLineOptions`. A denied override stops the network operation with instructions to check administrator policy. Never change policy or retry directly. The [WinGet proxy specification](https://github.com/microsoft/winget-cli/blob/master/doc/specs/%23190%20-%20Proxy%20Support.md) covers sources and package downloads. An MSI's own network access can differ.

**Installation paths.** Rely on vendor defaults for the standard roots. The [Oracle 27 manifest](https://github.com/microsoft/winget-pkgs/blob/master/manifests/o/Oracle/JDK/27/27.0.1.1/Oracle.JDK.27.installer.yaml) and [Temurin 8 manifest](https://github.com/microsoft/winget-pkgs/blob/master/manifests/e/EclipseAdoptium/Temurin/8/JDK/8.0.514.1/EclipseAdoptium.Temurin.8.JDK.installer.yaml) illustrate machine installers. The latter advertises an older path and enables all MSI features. [Adoptium documents](https://adoptium.net/installation/windows/) that these can change PATH and JAVA_HOME. Discover the new physical home on disk. Never pass `--location` in v1.0. If the observed path falls outside the vendor root, report the mismatch and withhold dependent actions.

## Stable paths and Windows environment

**D3 accepted.** Keep the system default independent of vendor-specific aliases and per-major toolchains. Evaluate verified, supported managed installations in the configured scope. Recompute after every package operation, regardless of the order in which installers run.

| `default.strategy` | System selection |
| --- | --- |
| `highest` (default) | Highest eligible major across vendors. With the sample inventory this selects Oracle 27. |
| `highest-lts` | Highest eligible LTS major. This selects Oracle 25 in the example. |
| `fixed` | Select `default.major` and optional `default.vendor`. Follow patch updates within that selection. Hold the existing default and report a missing requested target. |
| `manual` | Preserve the existing default and environment, including across installer side effects. Maintain independently authorized per-major and vendor aliases. |

For ties within a major use an explicit vendor selection first, then the D1 per-major override and configured priority. Never install a missing vendor or migrate packages just to satisfy a default. An ambiguous result leaves the last verified selection intact.

The global junction lives under `links.root`. Vendor aliases live under their respective installation roots. Each `jdk-current` selects that vendor's highest eligible managed major, even if the machine default is fixed to another major or vendor. A vendor with no verified eligible target cannot borrow one from another vendor. Report the unresolved alias and block removal of its target while still referenced.

| Resource | Ownership and handling |
| --- | --- |
| `%ProgramFiles%\Java\latest\jdk-N` | Reuse a valid [Oracle installer junction](https://docs.oracle.com/en/java/javase/25/install/installation-jdk-microsoft-windows-platforms.html). Treat it as vendor-owned, even if missing or stale. Report an expected but broken junction and require installer repair. |
| `%ProgramFiles%\Eclipse Adoptium\latest\jdk-N` | Reuse verified links. Create a directory junction if missing. Retarget a matching adopted symbolic link or owned junction after a patch. Preserve the existing link kind when possible. |
| `%ProgramFiles%\zhdpt\jdkm\current` | Create a managed directory junction to the selected verified physical home. Avoid chaining through a replaceable per-major link. |
| `%ProgramFiles%\Java\latest\jdk-current` | Maintain the Oracle selection. Verify the existing relative symbolic link during adoption. Preserve it when correct and retarget it only after link adoption. |
| `%ProgramFiles%\Eclipse Adoptium\latest\jdk-current` | Maintain the Temurin selection. Create a junction if missing, or verify and adopt an existing matching link. |

For example, setting the system default to Temurin 11 leaves Oracle's `jdk-current` on 27 and Temurin's on 17 in the reference inventory. Maven's per-major links also stay unchanged.

For each write, validate the parent, expected reparse type, recorded previous target, approved roots and file identity immediately before replacement. Never overwrite a real directory, an unexpected link or an unknown reparse point. Stage and verify a sibling link, retain the old name for recovery, replace it and re-open the final path. A two-rename sequence can expose a brief gap. Test interruption and sharing violations. Never recursively delete a link target or an installation tree.

**Machine default.** Capture the original unexpanded registry values and types before an installer runs. In automatic and fixed modes, set machine `JAVA_HOME` to `C:\Program Files\zhdpt\jdkm\current` and put `C:\Program Files\zhdpt\jdkm\current\bin` first on machine `Path`, using the configured root when overridden. Honor `manage_java_home` and `manage_path` independently. Restore captured values for disabled settings if an installer changes them. Using the literal path avoids dependence on variable expansion order. Remove duplicate copies of that owned entry, preserve unrelated entries, variables, order and Oracle shims behind it. Report conflicting user overrides separately. A machine operation never silently rewrites another user's environment.

Use the [Windows environment registry and change notification](https://learn.microsoft.com/en-us/windows/win32/procthread/environment-variables). Broadcast `WM_SETTINGCHANGE` with a timeout. Verify persisted values and resolve `java` and `javac` in a newly constructed environment for the intended user. Existing terminals and IDEs may need restarting. Repeat verification after every install, upgrade and uninstall, including failures. Manual mode restores the captured working selection after installer side effects. When a managed alias points at the selected vendor and major, it may follow a verified same-major patch. If an unmanaged physical path would disappear, defer the patch before invoking WinGet. Never restore a broken path or silently pick a different major.

## Maven toolchains

**D4 accepted.** Manage only XML entries generated or explicitly adopted by jdkm. Follow the [first-run ownership rules](#first-run-and-ownership) even when a package is already managed. Default to the initiating user’s file. Sync after verified JDK changes and support independent inspection, diagnosis and synchronization.

The Maven 3.9.12 user file on the reference machine has six active JDK entries. The installation file has none. Manage a single selected file and inspect the other for overlaps. [Maven merges both sources](https://github.com/apache/maven/blob/maven-3.9.12/maven-core/src/main/java/org/apache/maven/toolchain/building/DefaultToolchainsBuilder.java#L67-L75) using [the type and the entire set of provided values](https://github.com/apache/maven/blob/maven-3.9.12/maven-core/src/main/mdo/toolchains.mdo#L204-L223). Entries with the same vendor and version but different runtime metadata can both remain. Report overlapping project selectors that resolve to different homes before applying changes.

[Maven reads installation and user toolchains](https://maven.apache.org/docs/3.3.1/release-notes.html). Support `maven.target` values `user`, `installation` and `file`. Set `maven.enabled = false` to disable integration. Resolve the initiating user's `.m2\toolchains.xml` for `user`. Resolve the selected Maven home's `conf\toolchains.xml` for `installation`. Accept `maven.home` or `maven.path` for explicit selection. Multiple Maven homes without a unique selection require a path. Check both scopes for conflicting effective entries and never write both by default.

For this machine, `target = "user"` preserves the existing toolchains across Maven upgrades. To manage Maven's own directory, select `target = "installation"` and point `maven.home` to the Maven distribution root. Preview both files for conflicts before switching. The [Maven toolchains guide](https://maven.apache.org/guides/mini/guide-using-toolchains.html) describes how project requirements match version and vendor labels.

Use the stable vendor-specific major path for each JDK. A switch of the global or vendor default must never redirect a version-specific build. Keep a retained non-LTS entry available until the corresponding JDK is actually retired. With two vendors for one major, generate one entry per installation and warn that a project selecting only the major may match both.

Generate extended metadata by default. Use the verified runtime version, runtime name and LTS status when available. Omit unknown fields and avoid guessing from directory names. Omit `current` and `env` on new entries by default. The following example shows the optional `minimal` format. The surrounding document determines the namespace and indentation.

```xml
<toolchain>
  <type>jdk</type>
  <provides>
    <version>17</version>
    <vendor>Temurin</vendor>
  </provides>
  <configuration>
    <jdkHome>C:\Program Files\Eclipse Adoptium\latest\jdk-17</jdkHome>
  </configuration>
</toolchain>
```

1. Parse XML with namespace awareness, external entities and DTDs disabled. Preserve existing namespace, comments, encoding, line endings and all unrelated entries. Reject malformed or unsupported encodings without writing.
2. Match a direct JDK toolchain by verified stable path, normalized major and explicit vendor label or approved alias. A project may depend on the exact text `1.8` or `Temurin`. Keep the existing spelling. Skip identical foreign entries and report conflicting or ambiguous matches. Never append a duplicate as a workaround.
3. Record explicitly adopted entries and their original fields outside the XML. Refresh managed `runtime.version` from `JAVA_RUNTIME_VERSION` or Java 8 `FULL_VERSION`. Preserve custom fields and existing labels. Refresh `runtime.name` only when owned and independently verified. The [Maven discovery plugin](https://maven.apache.org/plugins/maven-toolchains-plugin/toolchains/jdk-discovery.html) describes `current` in terms of the JVM executing Maven. Warn about stale `current` or `env` metadata without rewriting it or using it to choose the system default.
4. Before removing a toolchain, require valid ownership, an unchanged entry, [D5 authorization](#maintenance-and-scheduling) and a verified backup. Include adopted entries with custom fields in the interactive review or the scope shown when enabling full automation. Defer removal outside the approved scope. Unmanaged references and unverified edits block retirement. Recheck other known toolchain files for shadowing.
5. Edit just the owned XML ranges, reparse staged content and validate every new `jdkHome`. Compare the original file fingerprint before writing. Skip identical bytes. Use a same-volume temporary file and backup with [ReplaceFileW](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-replacefilew) for an existing file, or create a new file without overwriting a concurrent creation. Verify the final file before committing new ownership or updating recorded field values. If verification or state persistence fails, use the journal to reconcile the two before another sync. On an error inspect actual paths before restoring.

## Apply, failure and recovery

Run observations without elevation. For machine writes use an elevated process under the same registered Windows account. Keep user XML edits and executable probes in the initiating user's context. Restrict the elevated process to validated machine operations and administrator-controlled paths. Bind requests to the initiating identity and current run. Refuse mismatched profiles, user-writable machine targets or changes to validated inputs. The [WinGet CLI requires a registered user context](https://learn.microsoft.com/en-us/windows/package-manager/winget/troubleshooting#system-context), which rules out a LocalSystem task.

Associate user toolchain obligations with the initiating Windows security identifier (SID) in machine state. A different administrator may inspect machine inventory but cannot replace a registered user's approval or verify their XML by editing another profile. Block a change that could break outstanding references for another registered user. Report the limit of discovery for profiles and external applications outside the managed set. Disabling Maven sync or changing its selected file does not erase prior obligations. Before invalidating a referenced home, verify that outstanding references have been migrated or released. Otherwise hold the affected action.

**Before replacing any home**, check both owned and unowned references. A known unmanaged Temurin alias or XML path that would become invalid requires explicit adoption or correction first. Check locks and running Java processes before patching as well as retirement. Follow [Oracle's process shutdown guidance](https://docs.oracle.com/en/java/javase/27/install/installation-jdk-microsoft-windows-platforms.html) for affected installers. Defer the operation and report the blocker without terminating processes.

| Checkpoint | Required evidence before proceeding |
| --- | --- |
| 1. Preflight | Acquire a machine-wide lock. Read any unfinished journal first. Recompute the plan, validate authority, storage, agreements, provider capabilities, required XML and known dependencies. Capture prior links, environment and XML. |
| 2. Package change | Journal intent durably. Run one exact versioned action. Re-scan product registration, actual home, release, architecture and vendor. A restart request suspends the run. |
| 3. Integration | Repair required per-major and vendor aliases, the selected default, environment and toolchains against verified homes. Revalidate all affected Java commands and paths. Persist the verified result of each action before starting the next package. |
| 4. Retirement check | Require valid [D5 authority](#maintenance-and-scheduling) for the exact current set, fresh EOL evidence, elapsed retention period, known old product identity, working successor, verified default and no unresolved references. Check known running Java processes and locks. Any uncertainty retains the old package. |
| 5. Retirement | Stage removal of old owned references with recovery data. Recheck identity and authority immediately before execution. If either changed, restore staged references where safe and stop. Uninstall one exact product. Re-scan, repair installer side effects and confirm all surviving managed homes and paths. |
| 6. Completion | Save verified ownership and outcomes. Remove only temporary resources known to belong to this run. Release the lock and report pending or manual work. |

Checkpoints are per action. A multi-package run is **not atomic**. Stop further package mutations on an unexpected failure. Preserve verified successes. Reconcile the actual disk state even if the installer returned an error. Do not assume an MSI upgrade leaves the prior patch installed or that package rollback is possible.

| Failure | Recovery contract |
| --- | --- |
| Missing package, denied proxy, agreement required or stale lifecycle | Explain the blocked action and leave its working installation intact. |
| Installer failed after changing PATH or replacing a home | Re-scan and repair only verified paths. Restore captured values if still valid. If no valid target remains, report the exact package requiring repair. No retirement. |
| Bad successor, locked link or concurrent XML edit | Keep the prior working default where possible. Preserve intervening edits. Record pending integration and recommend `doctor` then `repair`. |
| Uninstall failed or returned an uncertain result | Check whether the old product is present before restoring any removed references. Keep the verified successor active. Reconcile ambiguous outcomes first. Recheck eligibility and D5 authority before any new attempt. |
| Crash, reboot or second invocation | A concurrent writer exits. After restart, compare journal intentions with actual products and paths. Finish safe repairs through `repair --apply`. Never blindly replay an installer or removal. |

Store original values, file fingerprints and backups with restrictive access. Restore a value only if it still equals the last value written by this run and the old target is valid. Keep unresolved records until repaired. Bound completed history by a configurable retention period. Avoid recording credentials, full proxy URLs, unrelated environment values or XML bodies in normal logs.

## Platform support and extensibility

**D6 accepted.** Windows 10 22H2 x64 and Windows 11 x64 are both required for v1.0. Build one native `jdkm.exe` with the [Rust MSVC target](https://doc.rust-lang.org/rustc/platform-support.html) `x86_64-pc-windows-msvc`. Publish the executable separately and in a ZIP with example configuration, usage, compatibility and recovery instructions. Verify identical executable bytes, release checksums and startup on clean machines. No separate Rust toolchain, Java, Maven or scripting runtime is required to launch jdkm.

| Area | v1.0 contract | Verification |
| --- | --- | --- |
| Windows 10 22H2 x64 | Required desktop target, [OS build 19045](https://learn.microsoft.com/en-us/windows/release-health/release-information). | Record edition, build revision, WinGet version, registered account and permissions on a dedicated test image. |
| Windows 11 x64 | Required desktop target, with the same command and policy contracts. | Record the exact tested Windows release and build independently of Windows 10. |
| JDKs | Machine-wide Oracle JDK and Eclipse Temurin JDK x64 only, at the vendor defaults. | Test both families on each OS. Verify observed scope, architecture, stable paths and capabilities per major. |
| Package provider | Use [WinGet](https://learn.microsoft.com/en-us/windows/package-manager/winget/) with the `winget` source. | Check registration and actual command capabilities under both interactive and scheduled accounts. Local inventory and diagnostics remain usable without WinGet. |
| Portability | Portable policy and planning tests on Windows and Linux starting at M1. | The portable test target must build without Windows dependencies. Native Linux installation is outside v1.0. |

### Compatibility reporting

Publish three distinct facts for an OS and JDK pair. Report the vendor's support for the Java major, the vendor's OS certification for that build, and the jdkm operations tested on that machine. WinGet availability is additional installation evidence. For example, [Oracle's JDK 21 platform list](https://www.oracle.com/java/technologies/javase/products-doc-jdk21certconfig.html) lists Windows 10 as no longer supported, while [Oracle's JDK 25 list](https://www.oracle.com/java/technologies/javase/products-doc-jdk25certconfig.html) lists Windows 11 and omits Windows 10. Record “unsupported” and “unlisted” separately. Neither status proves that a Java major has reached EOL or authorizes replacement, downgrade or removal.

Check lookup, exact installation, same-major upgrade, precise removal, proxy overrides and unattended operation individually. Report limitations and block mutations when runtime evidence is insufficient. A successful MSI run cannot establish vendor certification. A per-package restriction must not hide a missing OS test or count a read-only demonstration as release qualification. See the [Windows release matrix](roadmap.md#windows-release-matrix).

### Provider boundaries

- **Distribution definitions.** Ship Oracle and Temurin definitions with package-family rules, implementor checks, runtime parsers, lifecycle providers, vendor root discovery and Maven label defaults. Allow the documented filters, preferences, overrides and labels in TOML. Validate them against the compiled providers. Do not load executable code or installer commands from configuration.
- **Installation paths.** Let the installer choose its versioned directory. The expected parent is `%ProgramFiles%\Java` for Oracle and `%ProgramFiles%\Eclipse Adoptium` for Temurin. [Temurin's MSI](https://adoptium.net/installation/windows/) is machine-wide. WinGet [location support](https://learn.microsoft.com/en-us/windows/package-manager/winget/install) depends on the installer. Custom JDK installation roots and per-user JDK installs are deferred. Report installations outside supported locations without moving or deleting them.
- **Platform adapters.** Compile adapters into the executable. Configuration selects among supported capabilities. Future providers can replace WinGet, Windows inventory, link handling, privilege elevation, environment management and Task Scheduler independently. Keep configuration validation, lifecycle rules, selection, planning, ownership checks, Maven edits and reporting portable.
- **Future releases.** Qualify one Linux distribution with its native package manager, symlinks, default Java mechanism, privileges and timer. Additional architectures, custom JDK roots, optional installers and package-manager publication require their own compatibility tests. Dynamic plugins and service installation are outside v1.0.
