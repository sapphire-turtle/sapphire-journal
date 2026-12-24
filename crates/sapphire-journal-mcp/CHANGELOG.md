# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.7.2](https://github.com/sapphire-turtle/sapphire-journal/compare/sapphire-journal-mcp-v0.7.1...sapphire-journal-mcp-v0.7.2) - 2026-12-24

### Fixed

- *(cache)* restore the entry_remove and entry_save cache upkeep lost in the main merge
- *(cache)* the read path logs its fallbacks too; the negative test gets a control
- *(cache)* greppable call-site labels in warn_conn_open; cargo fmt
- *(cache)* per-test recording subscriber, log connection-open failures
- *(cache)* warm-up failures are logged, not swallowed

### Other

- *(mcp)* cache_rebuild must land in the cache dir the state uses
- *(mcp)* hold the cache TempDir for the test's duration too
- *(core)* drop the ctx lock #387 added for the two racing tests
- Merge origin/main into pr407
- *(core)* address the #407 review gate
- *(journal)* make the warm-up pins fail on regression
- Merge remote-tracking branch 'origin/main' into pr387-rebase
- *(cache)* pin entry_remove's warn_remove call site; exact cache counts
- origin/main; tracing-subscriber to dev-dependencies; eprintln! -> tracing::warn!
- resolve methods.rs against main's observer threading ([#326](https://github.com/sapphire-turtle/sapphire-journal/pull/326)), keep warn-on-failure warming
- *(cache)* hoist the recording subscriber into a shared test target

## [0.7.1](https://github.com/sapphire-turtle/sapphire-journal/compare/sapphire-journal-mcp-v0.7.0...sapphire-journal-mcp-v0.7.1) - 2026-12-17

### Added

- *(ops)* a task_due selector, and date-format docs on the MCP parameters

### Fixed

- address the review — per-field date docs, Period::None, and the test layers
- *(mcp)* the gate comment points at both pinning tests; the due extraction anchors on the task line
- *(tests)* the gate comment pins the parser rule, a moment survives modify
- *(core,mcp)* the write observer rides the whole write path ([#326](https://github.com/sapphire-turtle/sapphire-journal/pull/326))
- *(ops)* thread the write observer through update/fix, notify at the write site
- *(mcp)* an empty tags string clears; datetime helpers agree on empties
- *(tests)* hold the scratch cache dir for the create-shapes test
- *(ops)* a modify that changes nothing writes no file and does not re-notify ([#326](https://github.com/sapphire-turtle/sapphire-journal/pull/326))

### Other

- Merge branch 'main' into maintain/sapphire-journal-cli-params-docs
- *(mcp)* assert the selector is what makes task_due match
- resolve ops.rs/methods.rs conflicts against main (#326 observer threading)
- *(mcp)* the gate comment scopes the empty-to-None rule to the parsed date/time fields
- platform-independent date/time round trips, empty-string modify gate
- DateOrTime schema and round trips, text-input coverage, create shapes ([#367](https://github.com/sapphire-turtle/sapphire-journal/pull/367))

## [0.7.0](https://github.com/sapphire-turtle/sapphire-journal/compare/sapphire-journal-mcp-v0.6.1...sapphire-journal-mcp-v0.7.0) - 2026-12-06

### Added

- [**breaking**] sync and embed without the Sapphire Bridge

## [0.6.1](https://github.com/sapphire-turtle/sapphire-journal/compare/sapphire-journal-mcp-v0.6.0...sapphire-journal-mcp-v0.6.1) - 2026-11-21

### Other

- update Cargo.toml dependencies

## [0.6.0](https://github.com/sapphire-turtle/sapphire-journal/compare/sapphire-journal-mcp-v0.5.0...sapphire-journal-mcp-v0.6.0) - 2026-11-20

### Other

- [**breaking**] times are jiff Timestamps, all-day dates civil dates (RUSTSEC-2026-0543)

## [0.5.0](https://github.com/sapphire-turtle/sapphire-journal/compare/sapphire-journal-mcp-v0.4.2...sapphire-journal-mcp-v0.5.0) - 2026-11-09

### Added

- *(cli,mcp)* [**breaking**] a date without a time is stored as all day
- *(core)* [**breaking**] due and event dates keep a date-only value as all day

## [0.4.2](https://github.com/sapphire-turtle/sapphire-journal/compare/sapphire-journal-mcp-v0.4.1...sapphire-journal-mcp-v0.4.2) - 2026-11-06

### Changed

- sapphire-framework 0.28 (sapphire-turtle/sapphire-framework#402).

## [0.4.1](https://github.com/sapphire-turtle/sapphire-journal/compare/sapphire-journal-mcp-v0.4.0...sapphire-journal-mcp-v0.4.1) - 2026-11-04

### Other

- update Cargo.toml dependencies

## [0.4.0](https://github.com/sapphire-turtle/sapphire-journal/compare/sapphire-journal-mcp-v0.3.0...sapphire-journal-mcp-v0.4.0) - 2026-11-03

### Changed

- **Breaking:** sapphire-journal-api 4.0.0, for sapphire-framework-server-api 6
- **Breaking:** sapphire-framework 0.26

## [0.3.0](https://github.com/sapphire-turtle/sapphire-journal/compare/sapphire-journal-mcp-v0.2.0...sapphire-journal-mcp-v0.3.0) - 2026-10-25

### Other

- [**breaking**] follow sapphire-framework 0.22

## [0.2.0](https://github.com/sapphire-turtle/sapphire-journal/compare/sapphire-journal-mcp-v0.1.0...sapphire-journal-mcp-v0.2.0) - 2026-10-15

### Added

- *(mcp,core)* server methods for the CLI and the desktop app
- [**breaking**] follow sapphire-framework 0.17 ([#233](https://github.com/sapphire-turtle/sapphire-journal/pull/233)) as one sapphire-journal binary
- *(core,cli,mcp)* add stale/hidden filter with opt-in restoration (issue #288)

### Other

- pin the toolchain to 1.99.0; apply its fmt and clippy
- [**breaking**] split the journal's IPC API into sapphire-journal-api
- Merge branch 'main' into chore/framework-0.19
- *(deps)* sapphire-framework 0.19, rmcp 3.5; reconnect to the bridge on its own
- adopt repo-layout and language conventions; add CONTRIBUTING and README.ja

## [0.1.0](https://github.com/fluo10/sapphire-journal/releases/tag/mcp-v0.1.0) - 2026-05-24

### Added

- *(desktop)* expose journal to AI agents via in-process HTTP MCP server

### Other

- *(release-plz)* enable mcp and reset to 0.1.0 for initial release
- *(sapphire-journal-core)* release v0.12.0
- scrub leftover Archelon identifiers in active code
- *(mcp)* convert mcp crate to lib-only and expose via cli `mcp` subcommand
- *(mcp)* drop journal open/close modes for a static tool list
- extract shared frontend helpers from mcp to core
- adopt release-plz for per-crate release cycles
- extract MCP server into sapphire-journal-mcp crate
