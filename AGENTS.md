# Working on zhdpt jdkm

Evaluate technical proposals, including user suggestions, against the requirements and trade-offs before accepting them. Before planning new features, inspect the existing code, dependencies, tests and documentation for behavior that can be reused.

## Start here

- Check the current branch and working tree. Keep unrelated changes intact.
- Read [design decisions](README.md#design-decisions), the relevant sections of the [design](docs/design.md) and the current [roadmap milestone](docs/roadmap.md#delivery-sequence). Use [glossary.md](glossary.md) for domain language. Update the glossary when a term or its meaning changes.
- Distinguish approved behavior, implemented behavior, fixture results and verified operating-system behavior. Update milestone evidence as work lands. Do not mark a platform qualified based on a build or an inventory scan alone.

## Architecture and scope

- Keep one Rust package `zhdpt-jdkm` with library code and a thin `jdkm` executable. Isolate Windows dependencies from portable policy and tests. Prefer small compiled-in adapters over runtime plugins.
- Target Windows 10 22H2 x64 and Windows 11 x64. Use WinGet for machine-wide Oracle and Eclipse Temurin JDKs in their vendor-default locations. Keep vendor support, installer availability and OS qualification separate.
- M1 covers local, read-only inventory and diagnostics. It must work without WinGet, Maven or Java execution, network access, elevation or first-run setup. Keep writes and scheduling in their planned milestones.
- M2 permits explicit read-only WinGet and vendor queries. Use exact IDs, verify both sources and honor the same network choice throughout. Keep package availability separate from maintenance, ownership and authorization. Exercise [preview behavior](docs/m2.md) with fixtures. Keep online provider checks opt-in.
- M3 adds approved local writes. See [the M3 guide](docs/m3.md). Bare `jdkm` can initialize. Use explicit observation commands for host checks. Keep ordinary tests in temporary roots with a simulated registry. Exercise real `--apply` operations only on an authorized disposable system. Recheck both the versioned state and the physical resources under the writer lock.
- Preserve the separation of discovery, ownership and authorization. An existing JDK, link or Maven entry remains unmanaged until explicitly adopted. Reuse Oracle-owned junctions. Do not infer ownership from a package match, a path or configuration.
- Preserve vendor choice on update. Protect LTS installations. Enforce confirmed EOL, verified succession, retention and current authority before retiring a tracked non-LTS. Scheduling starts disabled and defaults to patching when enabled. Only explicit full enrollment can permit unattended retirement.
- Only change generated or adopted Maven entries. Preserve unrelated XML and project labels. Keep machine settings separate from the initiating user's files.

## Verification

- Once Cargo files exist, run `cargo fmt --all -- --check`, `cargo clippy --locked --all-targets -- -D warnings` and `cargo test --locked`. Use `cargo build --release --locked` to check the distributable build. Record unavailable checks or failures.
- Exercise portable logic on Windows and Linux. Use synthetic fixtures with no personal information, credentials or local environment dumps. Test both success and failure behavior, including malformed inputs and ambiguous ownership.
- For read-only milestones, use available local tests, portable fixtures and non-elevated Windows observations. Record unavailable hosted CI and disposable desktop checks as deferred. Keep both Windows targets in scope and distinguish a skipped check from a passing one.
- Use the [Windows release matrix](docs/roadmap.md#windows-release-matrix) for privileged or machine-changing scenarios. Perform those tests on disposable machines. Do not modify the developer's JDKs, machine environment, Maven files or scheduled tasks during routine development.
- Review the diff before committing. Keep examples, CLI contracts and tests aligned. Report actual checks and any gaps.
