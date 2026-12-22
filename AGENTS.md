# Working on zhdpt jdkm

Evaluate technical proposals, including user suggestions, against the requirements and trade-offs before accepting them. Before planning new features, inspect the existing code, dependencies, tests and documentation for behavior that can be reused.

## Working agreement

- Inspect the branch and working tree. Preserve unrelated changes. Review the diff and checks for each milestone before committing.
- Read the [decisions](README.md#design-decisions) and relevant [design](docs/design.md). Keep [glossary.md](glossary.md) current when terminology changes. Record evidence and deferred qualification separately in the [roadmap](docs/roadmap.md).
- Keep one Rust package with portable policy and compiled-in platform adapters. Target Windows 10 22H2 and Windows 11 x64. Keep support evidence, package availability, ownership and permission separate.

## Find the right code

- For installation, patching and retention, start at `src/plan/prepare.rs` and `src/packages.rs`. Reuse the start-of-run feature track and the locked observation. See [package recovery](docs/m4.md) and [retention](docs/m5.md).
- For [native MSI removal](docs/design.md#native-msi-removal), follow `src/packages/removal.rs` and `src/packages/msi.rs`. Keep live MSI calls out of routine tests. Never fall back to a second uninstaller.
- For setup, defaults, links and Maven, follow [ownership](docs/m3.md) through `ownership.rs` and `repair.rs`. Preserve Oracle junctions, unowned resources and unrelated XML. Keep user files separate from machine writes.
- For [scheduling and history](docs/m6.md), check `tasks::authorize`, `workflow/schedule.rs` and `history.rs`. Recovery must preserve uncertain outcomes. Redacted summaries never confer permission.

## Verify

- Use a developer shell with the [build prerequisites](docs/m1.md). Run `pwsh -NoProfile -File scripts/verify.ps1`. Add `-WorkspaceCache` only for a trusted checkout with the local SDK and crate caches. Add `-Package` on x64 Windows for the verified distribution. Each tree needs its own Cargo target directory.
- Keep routine tests in temporary directories with synthetic data. Run portable tests on Linux as well. Report actual checks, failures and unavailable platforms.
- On the development host use explicit observation commands such as `doctor --offline`. Bare `jdkm` can initialize. Reserve real `--apply`, installer changes, registry writes and live schedules for an authorized disposable system. See the [release matrix](docs/roadmap.md#windows-release-matrix).
