# zhdpt jdkm glossary

These terms describe the [v1.0 design](docs/design.md). The [roadmap](docs/roadmap.md) records when each behavior becomes available.

## JDK identity and support

| Term | Meaning in jdkm |
| --- | --- |
| JDK | Java Development Kit. A local candidate needs a readable `release` file and both `java` and `javac`. A runtime-only JRE is outside scope. |
| Distribution | A vendor's JDK build family. v1.0 recognizes Oracle JDK (`oracle`) and Eclipse Temurin from Adoptium (`temurin`). |
| Major / feature release | The Java feature number, such as 8, 17 or 27. `1.8.0_504` belongs to major 8. |
| Patch | A newer interim, update, patch or build within the same major and vendor. Pinning freezes automatic patch changes. |
| Java version / runtime version | `JAVA_VERSION` identifies the Java release. `JAVA_RUNTIME_VERSION` or legacy `FULL_VERSION` can include the precise build. |
| Package ID / package version | WinGet's distribution identifier and version. For example, `EclipseAdoptium.Temurin.21.JDK` package `21.0.13.102` corresponds to runtime `21.0.13.1+2`. Keep the two formats distinct. |
| MSI display version | The product version registered by Windows Installer. Its last field can encode the same verified runtime differently from the WinGet package version. For Temurin `17.0.21.1+2` these were `17.0.21.10002` and `17.0.21.102`. |
| Product code | Windows Installer identifier for a particular installed product. It may change during an upgrade. |
| GA / EA | Generally available / early access. Only GA releases qualify for installation. |
| LTS | Long-term support designation. An LTS acquired through feature tracking stays managed after the next GA. |
| EOL / EOSL | End of life / end of service life for a vendor's release line. Requires affirmative lifecycle evidence. A missing package or OS certification cannot establish EOL. |
| Offer | A WinGet version with a matching machine-wide x64 installer and fresh vendor evidence for the requested GA line. It does not establish entitlement, ownership, operating system certification or permission to install. |
| Catalog lag | A vendor publishes an update ahead of the configured WinGet catalog. Report it without changing vendors. |
| Qualification | Recorded test evidence for a specific OS, package, provider and operation. Vendor OS certification is a separate fact. |

## Discovery and ownership

| Term | Meaning in jdkm |
| --- | --- |
| Inventory | Read-only observations about packages, physical homes, aliases, environment and toolchains. |
| Physical home | The actual JDK directory, identified independently of any links that lead to it. Multiple aliases can reach one installation. |
| Adoption candidate | An existing, uniquely matched resource that can be offered for explicit enrollment. Discovery alone gives no authority to change it. |
| Local candidate | The JDK that the configured default strategy would select using local registration and inventory evidence. It can differ from the Java on PATH. Vendor maintenance and management status require separate evidence. |
| Managed / unmanaged | A managed resource has a verified creation or adoption record. Package, link and XML ownership are independent. A resource without that evidence is unmanaged. |
| Vendor-owned | A resource maintained by the installer, such as an Oracle per-major junction. Validate and reuse it. |
| Conflict | Contradictory or ambiguous evidence, such as two homes sharing the configured uniqueness key. Hold affected changes for review. |
| Uniqueness | `major` allows one managed installation per major. `vendor-major` allows one per distribution and major. |
| Initialization | The first interactive review and recoverable commitment of selected ownership records in one invocation. Starting with no adoptions is valid. |
| Published revision | The transaction ID made visible by the last machine manifest write. It selects a specific user record for each Windows security identifier (SID). Staged records do not grant ownership. |
| Repair journal | A private record of integration preconditions, intended results and XML fingerprints. A later writer resolves an interrupted repair before starting new work. |
| Configuration / state / journal | TOML describes desired behavior. Durable state records ownership and verified transitions. The journal records progress needed to recover an interrupted operation. |
| Required JDK | A declared LTS requirement or applicable feature target. An installed product can be managed without being required. |
| Save | Explicitly persist a supported installation requirement and vendor choice. A saved rule alone grants no ownership. |
| Reconciliation | Compare durable ownership with observed products and resolve missing or changed installations after review. |
| Confirmed missing | A previously managed installation whose registration and home are absent with complete evidence and no conflicting identity or pending operation. |
| Release | Relinquish approved ownership without uninstalling the product. |
| Restore | Reinstall a verified missing product from the same vendor and major and rebind verified resources. |
| Replacement | Migrate one major to another vendor after verifying the successor and approving affected resources. |
| Explicit uninstall | User-authorized removal of a specific managed installation, distinct from automated non-LTS retirement. |
| Effective profile | Settings resolved from defaults, the selected TOML, a saved selection and applicable command options. |

## Paths and Maven

| Term | Meaning in jdkm |
| --- | --- |
| Major alias | A stable path such as `latest\jdk-17` under a vendor's root. Its physical target can change after a patch. |
| Junction / symbolic link | Windows directory aliases. An adopted symbolic link may have a relative target. Validate the target and ownership before retargeting. |
| Vendor current | `latest\jdk-current` under each vendor root, selecting that vendor's highest eligible managed major. |
| System default | The selected JDK for machine `JAVA_HOME` and the first managed `Path` entry. The global `current` junction defaults to `%ProgramFiles%\zhdpt\jdkm\current`. |
| Effective Java | The executable that the current process would resolve. It may differ from persisted machine settings or the configured selection. |
| Maven toolchain | A `toolchains.xml` entry matching project requirements to a JDK home. Keep the stable major path and existing labels such as `1.8`. Maven's `current` metadata describes a running JVM. |
| Maven scope | The user file under `.m2` by default, an installation's `conf` file or an explicit file. Inspect overlaps and manage only the selected file. |

## Planning and maintenance

| Term | Meaning in jdkm |
| --- | --- |
| Feature track | An explicitly configured starting major that can advance to the latest supported GA, including an LTS. |
| Retention window | Time to keep an EOL non-LTS usable with its verified successor. Default seven days from the later of confirmed EOL and successful local verification. |
| Retirement | Authorized removal of an eligible tracked non-LTS predecessor after revalidation. Expiry alone grants no removal authority. |
| [Native MSI removal](docs/design.md#native-msi-removal) | Ask Windows Installer to remove one verified machine product by its registered product code. All removal workflows share this adapter. |
| [Removal qualification](docs/qualification.md#qualified-products) | Evidence from testing a particular removal provider and environment. RC2 used a fixed WinGet list. Since RC4, JDKM checks live MSI identity separately from authorization and release testing. |
| Protected / pinned | Both block retirement, explicit uninstall and vendor replacement. Pinning also blocks automatic patching and restoration. |
| Projected default | The vendor and major the planner expects after verification of the proposed changes. A blocked or manual selection preserves the existing default. |
| Preview / apply | A preview describes changes without making them. `--apply` recomputes and executes authorized work within the requested scope. |
| Update / maintain / repair | Update patches existing installations. Maintain also handles configured additions and feature transitions. Repair reconciles owned integrations without invoking installers. |
| Schedule enrollment | Protected, per-account permission bound to an executable, a profile and one Windows task generation. Re-enabling replaces that identity. |
| Maintenance history | Redacted run summaries retained separately from protected transaction journals and JDK fallback windows. |
| Schedule mode | Scheduling starts disabled. `check` reports, `patch` applies same-major updates, `maintain` adds feature transitions, and explicit `full` also permits eligible unattended retirement. |
| Provider | A compiled-in implementation for a capability such as package delivery, lifecycle evidence or scheduling. |
