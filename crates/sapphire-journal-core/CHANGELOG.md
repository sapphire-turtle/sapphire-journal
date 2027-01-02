# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.20.0](https://github.com/sapphire-turtle/sapphire-journal/compare/sapphire-journal-core-v0.19.0...sapphire-journal-core-v0.20.0) - 2027-01-02

### Fixed

- *(ops)* --parent @<id> rejects an id that names no entry
- *(cache)* restore the entry_remove and entry_save cache upkeep lost in the main merge
- *(cache)* the read path logs its fallbacks too; the negative test gets a control
- *(cache)* greppable call-site labels in warn_conn_open; cargo fmt
- *(cache)* per-test recording subscriber, log connection-open failures
- *(cache)* warm-up failures are logged, not swallowed

### Other

- Merge pull request #411 from sapphire-turtle/maintain/sapphire-journal-401-cache-dir-test-helper
- *(core)* one cache dir per test binary, and a journal fixture that owns its dirs ([#401](https://github.com/sapphire-turtle/sapphire-journal/pull/401))
- *(core)* drop the ctx lock #387 added for the two racing tests
- Merge origin/main into pr407
- *(core)* address the #407 review gate
- *(journal)* make the warm-up pins fail on regression
- *(core)* thread the cache dir through Journal, not the process global
- Merge remote-tracking branch 'origin/main' into pr387-rebase
- *(cache)* pin entry_remove's warn_remove call site; exact cache counts
- *(core)* serialise the two tests that repoint JOURNAL_CTX
- origin/main; tracing-subscriber to dev-dependencies; eprintln! -> tracing::warn!
- resolve methods.rs against main's observer threading ([#326](https://github.com/sapphire-turtle/sapphire-journal/pull/326)), keep warn-on-failure warming
- *(cache)* hoist the recording subscriber into a shared test target

## [0.19.0](https://github.com/sapphire-turtle/sapphire-journal/compare/sapphire-journal-core-v0.18.0...sapphire-journal-core-v0.19.0) - 2026-12-17

### Added

- *(ops)* a task_due selector, and date-format docs on the MCP parameters

### Fixed

- *(core)* review round 1 — checked path_str into upsert_entry, Windows-safe tests, sync_cache coverage
- *(core)* warn on non-UTF-8 paths instead of caching a lossy name ([#75](https://github.com/sapphire-turtle/sapphire-journal/pull/75))
- address the review — per-field date docs, Period::None, and the test layers
- *(core,desktop)* ride the cargo group bump — rusqlite 0.44's ToSql and egui 0.37
- *(tests)* the gate comment pins the parser rule, a moment survives modify
- *(core,mcp)* the write observer rides the whole write path ([#326](https://github.com/sapphire-turtle/sapphire-journal/pull/326))
- *(mcp)* make cache rebuild/sync observe the journal's live state
- *(ops)* thread the write observer through update/fix, notify at the write site
- *(mcp)* an empty tags string clears; datetime helpers agree on empties
- *(tests)* hold the scratch cache dir for the create-shapes test
- *(ops)* a modify that changes nothing writes no file and does not re-notify ([#326](https://github.com/sapphire-turtle/sapphire-journal/pull/326))

### Other

- Merge branch 'main' into maintain/sapphire-journal-cli-params-docs
- Merge pull request #388 from sapphire-turtle/maintain/sapphire-journal-cal-remainder-core
- Merge pull request #400 from sapphire-turtle/maintain/sapphire-journal-non-utf8-path-warn
- *(core)* gate the non-UTF-8 tests to Linux — macOS/APFS rejects 0xFF in file names (CI round 2)
- *(core)* note the U+FFFD-collision edge in remove_from_cache's comment
- resolve ops.rs/methods.rs conflicts against main (#326 observer threading)
- *(ops)* factor the observer-recording type out of the test helper
- *(ops)* repair the observer-wiring tests broken by the branch's test merge
- *(ops)* make rename_entry's report carry the write signal
- *(ops)* cover the observer wiring through update_entry and fix_entry
- DateOrTime schema and round trips, text-input coverage, create shapes ([#367](https://github.com/sapphire-turtle/sapphire-journal/pull/367))

## [0.18.0](https://github.com/sapphire-turtle/sapphire-journal/compare/sapphire-journal-core-v0.17.1...sapphire-journal-core-v0.18.0) - 2026-12-06

### Added

- [**breaking**] sync and embed without the Sapphire Bridge

## [0.17.1](https://github.com/sapphire-turtle/sapphire-journal/compare/sapphire-journal-core-v0.17.0...sapphire-journal-core-v0.17.1) - 2026-11-21

### Other

- update Cargo.toml dependencies

## [0.17.0](https://github.com/sapphire-turtle/sapphire-journal/compare/sapphire-journal-core-v0.16.0...sapphire-journal-core-v0.17.0) - 2026-11-20

### Changed

- Times are `jiff` types (see sapphire-journal-api). A period (`today`, `2026-W15`, `2026-03-01/2026-03-07`, …) covers its days in this host's time zone; its ends may carry an offset.
- The cache is rebuilt (schema 8) to hold times with their offset.
- sapphire-framework 0.29, corundum-framework 0.13.

### Security

- rusqlite 0.43, whose bundled SQLite (3.54) fixes RUSTSEC-2026-0459 (uninitialized page-cache memory read through a crafted `-wal` file). grain-id 0.17, which has no rusqlite support of its own, so ids are stored through a local adapter, as the same integers as before.

## [0.16.0](https://github.com/sapphire-turtle/sapphire-journal/compare/sapphire-journal-core-v0.15.2...sapphire-journal-core-v0.16.0) - 2026-11-09

### Added

- *(core)* [**breaking**] due and event dates keep a date-only value as all day

### Other

- *(core)* date-only due is overdue over its own day, not the day before

## [0.15.2](https://github.com/sapphire-turtle/sapphire-journal/compare/sapphire-journal-core-v0.15.1...sapphire-journal-core-v0.15.2) - 2026-11-06

### Changed

- sapphire-framework 0.28 (sapphire-turtle/sapphire-framework#402).

## [0.15.1](https://github.com/sapphire-turtle/sapphire-journal/compare/sapphire-journal-core-v0.15.0...sapphire-journal-core-v0.15.1) - 2026-11-04

### Other

- update Cargo.toml dependencies

## [0.15.0](https://github.com/sapphire-turtle/sapphire-journal/compare/sapphire-journal-core-v0.14.0...sapphire-journal-core-v0.15.0) - 2026-11-03

### Changed

- **Breaking:** sapphire-framework 0.26

## [0.14.0](https://github.com/sapphire-turtle/sapphire-journal/compare/sapphire-journal-core-v0.13.0...sapphire-journal-core-v0.14.0) - 2026-10-25

### Other

- [**breaking**] follow sapphire-framework 0.22

## [0.13.0](https://github.com/sapphire-turtle/sapphire-journal/compare/sapphire-journal-core-v0.12.0...sapphire-journal-core-v0.13.0) - 2026-10-15

### Added

- *(mcp,core)* server methods for the CLI and the desktop app
- [**breaking**] follow sapphire-framework 0.17 ([#233](https://github.com/sapphire-turtle/sapphire-journal/pull/233)) as one sapphire-journal binary
- *(core,cli,mcp)* add stale/hidden filter with opt-in restoration (issue #288)

### Fixed

- *(core,deny)* read frontmatter with the framework, not serde_yaml
- adapt cache change-detection to framework FileStamp API
- *(core)* update include_str docs/config path after crate move

### Other

- install with the shared script; sapphire-turtle metadata
- pin the toolchain to 1.99.0; apply its fmt and clippy
- [**breaking**] split the journal's IPC API into sapphire-journal-api
- Merge branch 'main' into chore/framework-0.20
- *(core)* split and render entries with the framework's frontmatter
- *(deps)* sapphire-framework 0.20
- *(core)* centralize stale threshold in STALE_AFTER_DAYS_DEFAULT and default EntryFilter to 30
- *(core)* add unit tests for stale/hidden filter gate
- *(deps)* switch sapphire-framework from git/branch to crates.io version
- adopt repo-layout and language conventions; add CONTRIBUTING and README.ja

## [0.12.0](https://github.com/fluo10/sapphire-journal/compare/core-v0.11.1...core-v0.12.0) - 2026-05-24

### Added

- *(sync)* enable periodic sync by default and surface settings to VS Code
- *(deps)* upgrade sapphire-workspace to 0.9.0

### Fixed

- *(core)* [**breaking**] initialise AppContext at startup, bump sapphire-workspace to 0.11

### Other

- *(deps)* bump sapphire-workspace to 0.12.1
- *(deps)* bump sapphire-workspace to 0.12.0
- scrub leftover Archelon identifiers in active code
- extract shared frontend helpers from mcp to core
- adopt release-plz for per-crate release cycles
- *(deps)* bump grain-id from 0.14 to 0.15 (closes #188)
- Merge pull request #189 from fluo10/dependabot/cargo/sapphire-workspace-0.10.1
- Merge pull request #185 from fluo10/docs/config-examples
