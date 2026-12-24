# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.20.1](https://github.com/sapphire-turtle/sapphire-journal/compare/sapphire-journal-cli-v0.20.0...sapphire-journal-cli-v0.20.1) - 2026-12-24

### Other

- updated the following local packages: sapphire-journal-core, sapphire-journal-mcp, sapphire-journal-server

## [0.20.0](https://github.com/sapphire-turtle/sapphire-journal/compare/sapphire-journal-cli-v0.19.0...sapphire-journal-cli-v0.20.0) - 2026-12-17

### Added

- *(ops)* a task_due selector, and date-format docs on the MCP parameters

### Fixed

- address the review — per-field date docs, Period::None, and the test layers

## [0.19.0](https://github.com/sapphire-turtle/sapphire-journal/compare/sapphire-journal-cli-v0.18.1...sapphire-journal-cli-v0.19.0) - 2026-12-06

### Added

- [**breaking**] sync and embed without the Sapphire Bridge

## [0.18.1](https://github.com/sapphire-turtle/sapphire-journal/compare/sapphire-journal-cli-v0.18.0...sapphire-journal-cli-v0.18.1) - 2026-11-21

### Other

- update Cargo.toml dependencies

## [0.18.0](https://github.com/sapphire-turtle/sapphire-journal/compare/sapphire-journal-cli-v0.17.0...sapphire-journal-cli-v0.18.0) - 2026-11-20

### Changed

- `--task-due`, `--event-start`, `--event-end`, `--task-started-at` and `--task-closed-at` take a time with an offset (`2026-11-08T09:00+09:00`) or without one, in this host's time zone; `entry show` prints times with their offset.

## [0.17.0](https://github.com/sapphire-turtle/sapphire-journal/compare/sapphire-journal-cli-v0.16.0...sapphire-journal-cli-v0.17.0) - 2026-11-09

### Added

- *(cli,mcp)* [**breaking**] a date without a time is stored as all day
- *(core)* [**breaking**] due and event dates keep a date-only value as all day

## [0.16.0](https://github.com/sapphire-turtle/sapphire-journal/compare/sapphire-journal-cli-v0.15.1...sapphire-journal-cli-v0.16.0) - 2026-11-06

### Changed

- sapphire-framework 0.28 (sapphire-turtle/sapphire-framework#402).

## [0.15.1](https://github.com/sapphire-turtle/sapphire-journal/compare/sapphire-journal-cli-v0.15.0...sapphire-journal-cli-v0.15.1) - 2026-11-04

### Other

- update Cargo.toml dependencies

## [0.15.0](https://github.com/sapphire-turtle/sapphire-journal/compare/sapphire-journal-cli-v0.12.0...sapphire-journal-cli-v0.15.0) - 2026-11-03

### Added

- **Breaking:** one desktop binary that runs the CLI too; headless, cli and server crates

### Changed

- **Breaking:** sapphire-framework 0.26

### Fixed

- name each edition's releases, so update installs them
