# zhdpt jdkm

**v1.0 design finalized · 20 December 2026 · M1 read-only inventory complete with local verification**

`jdkm` is a Rust CLI for maintaining multiple JDKs on **Windows 10 22H2 x64 and Windows 11 x64**. The current build inspects Oracle JDK, Eclipse Temurin, Java paths and Maven toolchains offline. WinGet installation, updates, ownership and repairs are planned for later milestones.

## Try the read-only build

From a Windows x64 Rust development shell, follow the [build and verification guide](docs/m1.md) or run these commands with Cargo dependencies available.

```powershell
cargo build --release --locked
.\target\release\jdkm.exe list
.\target\release\jdkm.exe current
.\target\release\jdkm.exe doctor --offline
.\target\release\jdkm.exe maven list --json
.\target\release\jdkm.exe maven doctor
```

No setup or elevation is required to inspect a machine. All discovered resources remain unmanaged.

## Project documents

| Document | What it covers |
| --- | --- |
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

## Planned first use in v1.0

On an existing machine, [automatic initialization](docs/design.md#automatic-initialization) offers a single review of detected JDKs, links and Maven entries. A matching resource stays unmanaged until selected. On a fresh machine, an empty profile requests no JDK installations.

The [six-JDK example](docs/design.md#worked-example) shows the expected plan for a dated inventory. It is a test case. Actual package changes, Windows compatibility and recovery must be verified during development.
