# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [8.0.1](https://github.com/sapphire-turtle/sapphire-journal/compare/sapphire-journal-api-v8.0.0...sapphire-journal-api-v8.0.1) - 2027-01-02

### Other

- *(deps)* sapphire-framework 0.32.0, corundum 0.13.3, egui 0.38

## [8.0.0](https://github.com/sapphire-turtle/sapphire-journal/compare/sapphire-journal-api-v7.0.0...sapphire-journal-api-v8.0.0) - 2026-12-17

### Added

- *(ops)* a task_due selector, and date-format docs on the MCP parameters

### Fixed

- address the review — per-field date docs, Period::None, and the test layers
- *(tests)* the gate comment pins the parser rule, a moment survives modify
- *(ops)* a modify that changes nothing writes no file and does not re-notify ([#326](https://github.com/sapphire-turtle/sapphire-journal/pull/326))

### Other

- Merge branch 'main' into maintain/sapphire-journal-cli-params-docs
- resolve ops.rs/methods.rs conflicts against main (#326 observer threading)
- platform-independent date/time round trips, empty-string modify gate
- DateOrTime schema and round trips, text-input coverage, create shapes ([#367](https://github.com/sapphire-turtle/sapphire-journal/pull/367))

## [7.0.0](https://github.com/sapphire-turtle/sapphire-journal/compare/sapphire-journal-api-v6.0.0...sapphire-journal-api-v7.0.0) - 2026-12-06

### Added

- [**breaking**] sync and embed without the Sapphire Bridge

## [6.0.0](https://github.com/sapphire-turtle/sapphire-journal/compare/sapphire-journal-api-v5.0.0...sapphire-journal-api-v6.0.0) - 2026-11-20

### Breaking

- Times are `jiff::Timestamp` and dates `jiff::civil::Date`, not chrono's naive types: chrono is unmaintained (RUSTSEC-2026-0543). `created_at`, `updated_at`, `started_at` and `closed_at` are `Timestamp`s; `DateOrTime` is `Date(Date)` (all day) or `Time(Timestamp)`, which was `DateTime(NaiveDateTime)`. `start_bound` and `end_bound` are `Timestamp`s, an all-day date's in this host's time zone. `time` has the helpers (`now`, `local`, `local_date`, `from_local`, `parse`, `format`).
- A time is written to the minute with this host's offset (`2026-11-08T10:00+09:00`). A time without one — every entry written before — is read in this host's time zone, and gains the offset when the entry is next written. **Journal releases before this one cannot read an entry this one has written: update every device at once.**
- `sapphire-framework-server-api` 7 (re-exported as `server`), with sapphire-framework 0.29: the IPC handshake's API version 7.
- grain-id 0.17 (`GrainId` is re-used in the API types).

## [5.0.0](https://github.com/sapphire-turtle/sapphire-journal/compare/sapphire-journal-api-v4.0.0...sapphire-journal-api-v5.0.0) - 2026-11-09

### Added

- *(cli,mcp)* [**breaking**] a date without a time is stored as all day
- *(core)* [**breaking**] due and event dates keep a date-only value as all day
- *(api)* DateOrTime, a date (all day) or a date and time

## [4.0.0](https://github.com/sapphire-turtle/sapphire-journal/compare/sapphire-journal-api-v3.0.0...sapphire-journal-api-v4.0.0) - 2026-11-03

### Changed

- [**breaking**] `sapphire-framework-server-api` 6.0 (sapphire-framework 0.24), re-exported as `server`; `API_VERSION` 4


## [3.0.0](https://github.com/sapphire-turtle/sapphire-journal/compare/sapphire-journal-api-v2.0.0...sapphire-journal-api-v3.0.0) - 2026-10-25

### Other

- [**breaking**] follow sapphire-framework 0.22

### Changed

- [**breaking**] `sapphire-framework-server-api` 5.0 (sapphire-framework 0.22), re-exported as `server`; `API_VERSION` 3

## [2.0.0](https://github.com/sapphire-turtle/sapphire-journal/releases/tag/sapphire-journal-api-v2.0.0) - 2026-10-15

### Other

- install with the shared script; sapphire-turtle metadata
- pin the toolchain to 1.99.0; apply its fmt and clippy
- [**breaking**] split the journal's IPC API into sapphire-journal-api
