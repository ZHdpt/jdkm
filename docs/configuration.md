# Configuring zhdpt jdkm

RC4 keeps schema 1. [Native MSI removal](design.md#native-msi-removal) is automatic for approved JDK removals. No new configuration key is required. WinGet still supplies pins, discovery, installation and upgrade operations.

**RC2 baseline · TOML schema 1** · [What happens after an uninstall](#if-i-uninstall-a-jdk-in-windows) · [Every setting](#schema-1-reference) · [RC3 changes](#accepted-changes-beyond-rc2)

**Using RC3?** See the [current command guide](../README.md#profile-and-ownership) for configuration commands, release, restoration, explicit uninstall and vendor migration. RC3 retains the RC2 settings below and adds `reconciliation.missing`. See `docs/configuration-reference.toml` for the full annotated schema.

## Start with what you want

**If you already adopted your JDKs and just want patches, you can leave `config.toml` absent.** Run `jdkm update` to see eligible patches. The profile controls how commands behave. Saving a file by itself runs nothing.

| I want to… | What to do in RC2 |
| --- | --- |
| Find what JDKM actually manages | Run `jdkm doctor --offline`. Check the managed rows, toolchains, aliases and warnings. |
| Manage an existing JDK | Preview `jdkm adopt 21 --vendor oracle --links --maven`. Select only resources you want JDKM to manage. Existing Oracle major junctions belong to the installer. |
| Patch managed JDKs | Preview `jdkm update`. It stays within the installed vendor and major. It can patch managed JDKs missing from `ensure_lts`. |
| Add one JDK once | Preview `jdkm install 17 --vendor temurin`. An approved installation becomes managed. It does not add a line to the profile. |
| Require selected LTS majors across machines | Set `policy.ensure_lts`, then preview `jdkm maintain`. The list sets a minimum. Other managed JDKs stay managed. |
| Follow new feature releases | Set `policy.feature_major` to a starting number and optionally set `feature_vendor`. Subsequent maintenance can advance a verified enrollment. |
| Use one JDK for the whole machine | Set `[default]` or preview `jdkm default 21 --vendor oracle`. This selects a managed JDK without requesting installation. |
| Change only Maven toolchains | Preview `jdkm maven sync`. Check `jdkm maven doctor` for ambiguous or conflicting entries. |
| Fix paths without installing software | Preview `jdkm repair`. It can reconcile integrations for verified products. Use `--offline` to rely on local evidence and previously approved selections. |
| Schedule patches | Review `jdkm schedule enable --mode patch`. Enrollment requires `--apply`. Check the result with `jdkm schedule status`. |
| Replace Oracle 21 with Temurin 21 | [Review the vendor rules](#the-oracle-21-example). RC2 can add the second vendor but has no supported replacement or release command. |

These explicit previews make no changes. For a supported change, review the plan and use the same command with `--apply` in an elevated terminal under the account signed in to Windows. Bare `jdkm` can start interactive initialization. Initialization records approved ownership and installs no JDK. A first interactive write can continue into the requested operation after setup.

### What lives where

| Question | Source of the answer |
| --- | --- |
| What do I want? | `%ProgramData%\zhdpt\jdkm\config.toml`. Optional settings, requirements and limits. |
| What is installed now? | A fresh scan of Windows registrations, physical JDK homes, release files, aliases, environment and Maven files. |
| Which resources have I entrusted to JDKM? | Machine ownership in `%ProgramData%\zhdpt\jdkm\state.json` and account-specific Maven ownership in `%LOCALAPPDATA%\zhdpt\jdkm\maven-state.json`. An installation, its links and its Maven entry have separate permissions. |
| What can this run do? | The command, approval or scheduled enrollment, applicable profile restrictions, current support and package evidence, reference checks and any unresolved operations. |
| What happened last time? | `jdkm history --last 5`. A recovery journal can block further work independently of history. |

**Removing a requirement does not uninstall a JDK, revoke ownership or stop its patches.** Pin a major if the immediate goal is to pause its patch updates. Changing a path, vendor label or allowed vendor does not migrate existing records. Keep state files and journals intact.

### How settings take effect

1. JDKM reads the default machine file or a complete alternative selected by `--config`. The alternative replaces the file for that invocation. Omitted values use built-in defaults. Both profiles use the same ownership records.
2. A saved default rule from an applied `jdkm default` command takes priority over `[default]`. Check `jdkm current` for the source. Preview `jdkm default --reset` to return to the profile. The saved override is cleared only on apply.
3. Command-specific options affect that request. For a new installation, explicit `--vendor` wins over a per-major override. Without a specified vendor, JDKM considers eligible choices in preference order. For an initial feature release, a per-major override wins over `feature_vendor`.
4. The requested operation determines which rules run. `update` considers managed patches. `maintain` also considers missing LTS requirements, feature advancement and integration checks. Ordinary `maintain --apply` retains predecessors. Eligibility alone grants no removal authority.

To test a **complete** alternative profile without enrolling or installing anything, put it in a local file and compare the plans.

```powershell
jdkm doctor --offline --config .\trial.toml
jdkm update --config .\trial.toml
jdkm maintain --config .\trial.toml
```

A missing default file is valid. An explicitly requested file must exist. Writes require administrator-controlled configuration. A test profile shares the same machine and account state, so keep these comparisons in preview mode. Schedule commands always use the machine profile.

## The Oracle 21 example

Suppose JDKM manages Oracle 21 and Oracle 27. The machine uses the highest eligible managed JDK. These profiles answer different questions.

| Change | Result |
| --- | --- |
| No profile | Both managed JDKs can receive same-vendor updates. There is no request to add a major. |
| `[distribution.overrides]` with `"21" = "temurin"` | Chooses a vendor for a future request for 21. Oracle 21 stays managed. No installation or conversion is requested by this setting. |
| Also set `[policy] ensure_lts = [21]` | Maintenance now requests Temurin 21. With `uniqueness = "major"`, the installed Oracle 21 occupies the slot. The conflict can stop the entire maintenance plan. |
| Also allow `uniqueness = "vendor-major"` | Maintenance may add Temurin 21 alongside Oracle. Both can be managed. JDKM can keep separate vendor paths and Maven labels. Oracle 27 remains the highest eligible global choice. |
| Set `[default] strategy = "fixed"` with major 21 and vendor `temurin` | Requests Temurin 21 as the global default. It must already be managed and eligible. This changes the global Java selection, independently of Maven project selectors. |
| Remove Oracle from `allowed` | All Oracle installations are excluded, including 27. This can invalidate existing ownership and block writes. |
| Switch back to `major` while both 21s remain | Both conflict. RC2 cannot choose one to delete. |

**For a true replacement, keep the working Oracle installation until there is a migration path.** Installing a second vendor changes the set of managed products. A project that requests Maven vendor `Oracle Corporation` or an IDE that points at `Java\latest\jdk-21` still requests Oracle. A JDKM vendor override never rewrites those dependencies.

### Example for a fresh machine

This example asks maintenance for two LTS releases, chooses Temurin for 21, starts a feature track at Oracle 27 and leaves automatic removal off. It is **not** a conversion procedure for a machine with managed Oracle 21.

```toml
[distribution.overrides]
"17" = "temurin"
"21" = "temurin"

[policy]
ensure_lts = [17, 21]
feature_major = 27
feature_vendor = "oracle"
retirement = "never"
```

An unavailable requested release is reported. A new track starts at 27. After verified enrollment a later run can advance within Oracle. The active major is saved in state, so the original 27 in the profile does not force a downgrade. Removing the feature setting pauses tracking and prevents retirement. It does not erase the saved track or remove its installations.

## If I uninstall a JDK in Windows

First ask whether JDKM **ever recorded ownership** of that installation. A configured requirement and a recorded product have different consequences.

| Before the uninstall or scan | What RC2 does next |
| --- | --- |
| Only a vendor preference, override, pin or default mentions the missing major. No ownership or install requirement exists. | No automatic installation. A fixed default can remain unresolved. |
| An eligible LTS is required, absent and has no prior ownership record. | `update` leaves it absent. `maintain` can propose an install. Approved maintenance or an enrolled `maintain` or `full` run may install it if the slot and alias are clear and all checks pass. This includes an unmanaged product removed externally. |
| The required JDK is present but unmanaged. | Review adoption. A requirement alone never authorizes taking control. |
| A managed product disappeared or changed outside JDKM. | The recorded identity no longer matches. Expect `ownership.package_conflict` and possibly `maven.ownership_conflict`. Removing its TOML requirement does not clear the conflict. |
| The active feature JDK is missing. | Maintenance holds the enrollment. It cannot safely guess a replacement or advance from an unverified installation. |
| The scan lacks registry access or an installer may still be running. | Treat the result as uncertain. Preserve records and backups. A missing row alone does not establish that Windows removed the product. |

### What I can do today

```powershell
jdkm doctor --offline
jdkm current
jdkm maven doctor
jdkm history --last 5
jdkm schedule status
```

Read the warnings even when a scan exits successfully. Verify the vendor, major, MSI product code, installed version, physical home and runtime against the previous installation. Check for a changed profile, inaccessible registrations or an incomplete installer transaction before concluding the JDK is gone.

- If the product is intact and only a managed link is missing, preview `jdkm repair`. Oracle's major junction may require installer repair.
- If the original identity can be restored exactly, rescan before considering repair. A same-major reinstall can have a different product code, home or runtime. RC2 offers no general way to release or rebind the stale record.
- While an ownership conflict persists, fresh package changes can be blocked across majors. Adoption, default changes, repair and Maven synchronization can also stop. Keep unrelated working installations intact. Do not delete state, point an Oracle alias at Temurin or repeatedly run `--apply`.

**Verified RC2 limitation.** A temporary Windows fixture simulated a managed Oracle 21 disappearing while `ensure_lts = [21]` remained. The fixture removed its registration and moved its synthetic home out of discovery. Both ownership warnings appeared. The maintenance planner returned one proposed install and zero blockers. The pre-install check then rejected the operation with `Incomplete product evidence. Refresh the inventory.` Repair and adoption also refused. No installer ran. A preview can therefore look actionable while a later ownership check will block it.

[Package recovery](m4.md#interrupted-changes) covers pending installer transactions. [Retention](m5.md) applies only to verified tracked non-LTS predecessors. Neither workflow releases an externally removed Oracle 21.

## Schema 1 reference

The companion file `docs/configuration-reference.toml` shows every setting with optional values commented. The [populated example](design.md#example-profile) requests six majors and explicitly disables schedule enrollment. It is a different profile.

Use a local UTF-8 TOML file up to 1 MiB. Section names and option strings are case-sensitive. Unknown keys and unsupported values fail validation. Omit optional settings instead of using `null`. Use TOML literal strings such as `'C:\Tools\apache-maven'` for Windows paths. Majors are positive integers. Major lists reject duplicates. Counts are unsigned 32-bit integers. A **fixed** value is the only value RC2 supports for that setting.

### Root and packages

| Key | Default | Effect |
| --- | --- | --- |
| `schema` | `1` | Fixed integer format version. |
| `packages.provider` | `"winget"` | Fixed package manager for discovery and package changes. |
| `packages.source` | `"winget"` | Fixed WinGet catalog source. |
| `packages.scope` | `"machine"` | Fixed system-wide installation. |
| `packages.architecture` | `"x64"` | Fixed installer architecture. |

The installer selects the JDK home under the vendor's Program Files directory. Schema 1 has no setting for a custom JDK installation directory.

### Distribution

| Key | Default | Effect |
| --- | --- | --- |
| `distribution.allowed` | `["oracle", "temurin"]` | Nonempty list of distinct eligible vendors. Removing a vendor can exclude existing managed products. |
| `distribution.preference` | `["oracle", "temurin"]` | Ordered list containing each allowed vendor exactly once. Used for new choices and same-major default ties. Change this list as well when narrowing `allowed`. |
| `distribution.uniqueness` | `"major"` | One product per major. `"vendor-major"` permits one per vendor per major. Neither mode permits duplicate patches within one vendor and major. |
| `distribution.replacement` | `"suggest"` | Can suggest migration when an explicit alternative is eligible and conflicts with an occupied major. `"preserve"` suppresses that suggestion. Neither authorizes replacement. |
| `distribution.overrides` | Empty map | Under `[distribution.overrides]` use a canonical positive major key such as `"21"` and an allowed vendor string. Influences requested installs, initial feature selection and tied defaults. An existing track holds on a conflicting override. |

### Policy and retention

| Key | Default | Effect |
| --- | --- | --- |
| `policy.patch` | `true` | Allows eligible same-vendor, same-major updates. `false` skips patches but can still allow new installations and feature advancement. |
| `policy.retain_lts` | `true` | Fixed. When a feature track moves beyond an LTS, keep that LTS managed and eligible for patches. |
| `policy.ensure_lts` | `[]` | LTS majors to require during maintenance. Missing eligible, unowned majors can be added. A non-LTS or unavailable requested line can block the plan. |
| `policy.feature_major` | Omitted | Initial major for one moving track. Omitting it disables advancement and retirement. Once enrolled, JDKM uses the saved current major. |
| `policy.feature_vendor` | Omitted | Optional allowed vendor for the initial feature major. Has no installation effect by itself. A per-major override has higher priority. |
| `policy.retirement` | `"explicit"` | Allows interactive review with `maintain --apply --retire` or prior full enrollment. `"never"` blocks retirement under every mode. |
| `retention.eol_non_lts_days` | `7` | Whole 24-hour days after the later of confirmed vendor EOL and verified local succession. Changing it recalculates pending deadlines. Zero skips only the wait. |
| `retention.protected_majors` | `[]` | Protects listed majors from retirement and suppresses migration suggestions. Patching remains eligible. |
| `retention.pinned_majors` | `[]` | Also blocks same-major patches. A separate WinGet pin can independently block a change. |

Protection and pinning apply across vendors for that major. Neither requests installation nor prevents an enrolled feature track from adding a newer major. Retirement has [additional product and platform restrictions](qualification.md#qualified-products). No LTS is eligible.

### Defaults, environment and stable paths

| Key | Default | Effect |
| --- | --- | --- |
| `default.strategy` | `"highest"` | Highest eligible managed major. `"highest-lts"` restricts it to LTS. `"fixed"` selects a specified major. `"manual"` leaves the global selection and environment to you. |
| `default.major` | Omitted | Required positive major with `"fixed"`. Ignored by other strategies. |
| `default.vendor` | Omitted | Optional allowed vendor filter for `"fixed"`. If omitted, ties use the per-major override, then vendor preference. |
| `environment.scope` | `"machine"` | Fixed. A user-level override can still affect a shell. |
| `environment.manage_java_home` | `true` | Sets machine `JAVA_HOME` to the global alias when JDKM selects a default. Turning it off leaves the existing setting in place. |
| `environment.manage_path` | `true` | Places the global alias's `bin` first on machine PATH. Turning it off leaves existing entries in place. |
| `environment.path_position` | `"first"` | Fixed position for managed PATH updates. |
| `links.root` | `'C:\Program Files\zhdpt\jdkm'` | Absolute parent of the global alias. Writes require a protected location under Program Files. |
| `links.current` | `"current"` | Global alias name below `links.root`. |
| `links.vendor_directory` | `"latest"` | Alias directory inside each vendor root. It must not hide a physical JDK directory. |
| `links.vendor_current` | `"jdk-current"` | Per-vendor default alias name. It must not collide with a major alias. |
| `links.major_pattern` | `"jdk-{major}"` | One directory name containing exactly one `{major}`. The installer owns Oracle major junctions. A changed pattern can make them unverifiable. |
| `links.manage_vendor_current` | `true` | Maintains the highest eligible managed major independently per vendor, including when the global strategy is manual. Disabling this preserves existing aliases. |

Alias names must be single safe Windows path components. No path traversal, reserved device names or separators. The global alias path must also be safe in PATH. A change of naming convention does not move existing resources. Reopen shells and IDEs after machine environment changes.

### Maven toolchains

| Key | Default | Effect |
| --- | --- | --- |
| `maven.enabled` | `true` | Enables managed XML writes. When false, diagnostics can still inspect references, and those references can still block package changes. |
| `maven.target` | `"user"` | Selects `%USERPROFILE%\.m2\toolchains.xml`. `"installation"` selects `conf\toolchains.xml` under Maven home. `"file"` selects an explicit file. |
| `maven.home` | Omitted | Absolute Maven installation root. Overrides discovery, including when inspecting installation entries for conflicts. |
| `maven.path` | Omitted | Absolute XML path required for `target = "file"`. User and explicit file writes use the initiating account. Installation writes require a protected machine target. |
| `maven.ownership` | `"managed"` | Fixed. JDKM can add a missing entry for a managed JDK and update entries it generated or explicitly adopted. |
| `maven.metadata` | `"extended"` | `"minimal"` uses version, vendor and JDK home for new entries. Extended mode also uses available enabled metadata. Existing extra fields are preserved. |
| `maven.auto_sync` | `true` | Enables synchronization during integration repair and package changes. False still permits explicit `maven sync` when enabled. A referenced product can be held if its entry cannot be updated safely. |
| `maven.backup` | `true` | Fixed. Protects the original XML before replacement. |
| `maven.java8_label` | `"1.8"` | String selector for Java 8. For example, `"8"`. Must be unambiguous and have no surrounding whitespace. |
| `maven.vendors.oracle` | `"Oracle Corporation"` | Maven vendor selector label for Oracle. |
| `maven.vendors.temurin` | `"Temurin"` | Maven vendor selector label for Adoptium. The two labels must be nonempty, trimmed and distinct ignoring ASCII case. |
| `maven.metadata_fields.runtime_version` | `true` | Extended mode generates `runtime.version` if known and refreshes a previously owned value. |
| `maven.metadata_fields.runtime_name` | `true` | **Parsed only.** RC2 does not generate or refresh runtime names. |
| `maven.metadata_fields.lts` | `true` | Extended mode generates `lts` when evidence is available and refreshes a previously owned value. |
| `maven.metadata_fields.current` | `false` | **Parsed only.** Existing `current` markers are preserved. Selecting a default does not resolve duplicate markers. |
| `maven.metadata_fields.env` | `false` | **Parsed only.** Existing `env` metadata is preserved. |

Adoption records existing selected fields. Later sync does not fill every absent field in an adopted entry. Changing a label or file can cause a matching conflict. Switching targets leaves prior ownership obligations in place. Back up and review custom toolchains before any migration.

### Automation, schedule and execution

| Key | Default | Effect |
| --- | --- | --- |
| `automation.enabled` | Omitted, parsed as `false` | Omission allows explicit CLI enrollment. Explicit `false` vetoes enrollment. `true` permits enrollment but creates no task. |
| `automation.mode` | Omitted, parsed as `"patch"` | Explicit values cap the CLI request in order `check`, `patch`, `maintain`, `full`. Without the key the CLI may request any mode. Without a CLI mode the request is always `patch`. |
| `schedule.provider` | `"windows-task-scheduler"` | Fixed Windows scheduler. Uses the elevated token of the signed-in account. |
| `schedule.frequency` | `"weekly"` | `"daily"`, `"weekly"` or `"monthly"`. |
| `schedule.day` | `"saturday"` | Weekly uses a lowercase English weekday. Monthly requires a quoted number from `"1"` to `"31"`. Months lacking that date are skipped. Daily ignores the day. |
| `schedule.time` | `"03:00"` | Local 24-hour clock, exactly `HH:MM`. |
| `schedule.run_if_missed` | `true` | Requests catch-up from Windows. The intended user must be signed in to run. |
| `execution.when_in_use` | `"defer"` | Fixed. A busy JDK is held. JDKM does not terminate applications. |
| `execution.on_failure` | `"stop"` | Fixed. Stop the package sequence on execution failure. Earlier completed changes may remain. |
| `execution.allow_reboot` | `false` | Fixed. A restart request requires manual action. |

| Scheduled mode | Maximum operation |
| --- | --- |
| `check` | Preview maintenance and record a summary when reporting is enabled. |
| `patch` | Apply same-major updates. Report possible additions separately. |
| `maintain` | Also install required releases and advance the feature track. |
| `full` | Also authorize eligible retirement after every policy and verification check. |

Editing TOML never creates, upgrades or removes a scheduled task. Enrollment binds the exact profile bytes, executable, account and task. Even comment edits invalidate a previous approval. Disable the existing enrollment, edit the machine profile, review and re-enable the desired mode. Verify with `jdkm schedule status`. Scheduling rejects `--config`, `--offline` and one-off network switches.

### Reporting and network

| Key | Default | Effect |
| --- | --- | --- |
| `report.enabled` | `true` | Appends redacted local maintenance summaries. False stops recording new summaries. Existing history and recovery records remain. |
| `report.retention_days` | `30` | Visibility and retention period for resolved summaries. Zero suppresses resolved history. Unresolved operations and recovery journals have separate lifetimes. |
| `network.mode` | `"system"` | System network settings. `"direct"` requests no proxy. `"proxy"` requires an explicit endpoint. Applies to WinGet and vendor metadata. |
| `network.url` | Omitted | Required only for `"proxy"`. Use `http://host:port`, with no credentials, path or PAC file. The parser accepts HTTPS proxy URLs, but RC2 vendor queries require HTTP proxy transport. |

`--proxy URL` and `--no-proxy` replace the route for a supported invocation. They cannot be combined. If WinGet policy rejects an override, JDKM stops instead of silently changing routes. `--offline` skips network access and cannot apply package changes.

## Accepted changes beyond RC2

**[D7–D11](design.md#managed-jdk-lifecycle) in RC3.** The examples below illustrate the decisions behind the [lifecycle commands](../README.md#profile-and-ownership). Check the [roadmap](roadmap.md#lifecycle-delivery) for implementation and live qualification.

| Schema 1 addition | Default | Behavior |
| --- | --- | --- |
| `reconciliation.missing` | `"prompt"` | Interactive online maintenance offers a choice on confirmed absence. `"defer"` reports the hold. `"restore"` allows approved maintenance to restore one missing required product per run. A scheduled restore requires matching `maintain` or `full` enrollment. No mode automatically releases or replaces a JDK. |

In RC3 both `retention.protected_majors` and `retention.pinned_majors` also block explicit uninstall and replacement. A pin prevents restoration. Changing the profile requires renewed schedule enrollment.

### What should I see when something disappears?

Present one row per affected major, followed by the operations that remain safe. For example, a user with a requirement for Oracle 21 and a verified Oracle 27 default should see something like this.

```text
JDK 21   Oracle   Previously managed   Missing
Required by policy.ensure_lts and distribution.overrides."21"
Windows registration and original JDK home are both absent.
The managed Maven entry still points to C:\Program Files\Java\latest\jdk-21.
Oracle 27 remains the verified global default.
No installer will run for 21 until you decide what to do.
Choose Restore, Stop managing, Replace vendor or Leave pending.
```

If only part of the scan succeeded, the message should instead identify the unreadable evidence. If the product is present under a different identity, show the old and new identities for comparison. Neither case justifies automatic deletion, installation or adoption.

### Which decision belongs to the user?

| Situation | Recommended experience | Trade-off |
| --- | --- | --- |
| Required JDK has never been installed or managed | Allow a normal maintenance install after eligibility checks. | Keeps fresh provisioning predictable. |
| Previously managed JDK confirmed missing | Leave pending by default, including scheduled runs. Keep the requirement visible and offer restoration. | Avoids silently undoing a deliberate Windows uninstall. The user must decide once after an accidental removal. |
| I want it back | Preview the same vendor and major, the exact available supported patch, old and new paths, affected links and Maven entries. Rebind only after the installation and integrations verify. | The available patch may differ from the removed one. Never promise a byte-identical restore. |
| I removed it permanently | Show every active requirement and dependency. Offer one reviewed operation to release ownership and resolve or withdraw conflicting settings. Require separate consent to edit TOML or clean owned references. | Releasing the record alone would let the next maintenance run request it again. A managed policy the user cannot change must remain visibly unsatisfied. |
| I want to keep it installed but manage it myself | Release the explicitly selected permissions and leave the product and working references intact. Show any persistent requirement separately. | The installation no longer receives JDKM patches. |
| I want a different vendor | Preview a same-major replacement. Show the effect on any explicit vendor requirement, global and vendor defaults, Maven selectors and external paths. | A temporary second JDK costs disk space but lets the user test the replacement first. |
| The original product might still be present | Explain the cause and offer a rescan. Do not infer absence from a permission failure, excluded vendor, unexpected identity or interrupted setup. | Recovery waits for reliable evidence. |

A missing default deserves a separate warning. Show the current `JAVA_HOME` and which commands still work. Offer a verified fallback for approval. Avoid silently changing the user's selected major. Continue unrelated patches only when JDKM can prove that the missing product is independent of the shared PATH, aliases, Maven edits and outstanding transactions. Otherwise show the exact dependency blocking the run.

### How should a vendor change work?

For Oracle 21 to Temurin 21, the user should be able to approve one plan while retaining the one-per-major rule. The operation would temporarily allow only that pair. It should verify Temurin before changing integrations, show which owned Maven labels and paths would change, preserve unrelated XML, and keep Oracle 27 as the global default when it is still selected and verified. It should also show the expected change to Temurin's `jdk-current`.

If a project explicitly requires `Oracle Corporation`, selecting Temurin can break that build. Ask for review of the project selector. JDKM cannot discover every IDE, service or project outside its managed files. Retain the old installation if references remain, removal is unqualified or the new JDK fails verification. Report a resumable partial result. A same-major LTS replacement needs its own explicit removal approval and evidence. Never use the non-LTS timer as permission.

### What should the configuration screen explain?

Use `jdkm config show` for effective settings and origins with proxy details redacted. Use `jdkm explain 21` to inspect management, vendor choice, defaults, toolchains and blockers. `jdkm schedule status` reports the actual enrollment separately from the configured limit.

Keep schema 1 sparse. Ordinary users should only need to choose desired majors, vendor preferences, a default, patch policy and whether to schedule. Keep platform constants and advanced XML controls in the reference. Flag accepted settings that do nothing. If unattended restoration is added later, require a specific opt-in for declared requirements. Existing approval to patch or retire should never silently gain restore authority.
