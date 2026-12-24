# Changelog (CLI)

All notable changes to `sapphire-journal` and `sapphire-journal-core` are documented here.

## [Unreleased]

## [0.20.1](https://github.com/sapphire-turtle/sapphire-journal/compare/v0.20.0...v0.20.1) - 2026-12-24

### Other

- updated the following local packages: sapphire-journal-cli

## [0.20.0](https://github.com/sapphire-turtle/sapphire-journal/compare/v0.19.0...v0.20.0) - 2026-12-17

### Other

- update Cargo.lock dependencies

## [0.19.0](https://github.com/sapphire-turtle/sapphire-journal/compare/v0.18.1...v0.19.0) - 2026-12-06

### Added

- [**breaking**] sync and embed without the Sapphire Bridge

## [0.18.1](https://github.com/sapphire-turtle/sapphire-journal/compare/v0.18.0...v0.18.1) - 2026-11-21

### Other

- update Cargo.lock dependencies

## [0.18.0](https://github.com/sapphire-turtle/sapphire-journal/compare/v0.17.0...v0.18.0) - 2026-11-20

### Breaking

- **Journal releases before this one cannot read an entry this one has written: update every device at once.** Times are written to the minute with this host's offset; an entry written before gains the offset when it is next saved.
- sapphire-framework 0.29.1 and corundum-framework 0.13: the IPC handshake's API version is 7, so this release's CLI and MCP server talk only to an app server of this release. Times are jiff's, not chrono's, which is unmaintained (RUSTSEC-2026-0543).

### Security

- rusqlite 0.43, whose bundled SQLite (3.54) fixes RUSTSEC-2026-0459.

## [0.17.0](https://github.com/sapphire-turtle/sapphire-journal/compare/v0.16.0...v0.17.0) - 2026-11-09

### Added

- *(install)* install the CLI with this repository's script, checking its signature

### Other

- CHANGELOG entries for all-day dates

### Changed

- **Breaking:** an event's start and end and a task's due take either a date, meaning all day, or a date and time. `--task-due 2026-11-08` and `--event-start 2026-11-08` (and the MCP tools' `task_due`, `event_start`, `event_end`) are now kept as the date alone, written `due: "2026-11-08"`, not turned into `T23:59` or `T00:00`. A date-only due is overdue from the day after. JSON output gives such a value as `"2026-11-08"`. Entries already written with times are kept as they are. The cache is rebuilt once on first start.

## [0.16.0](https://github.com/sapphire-turtle/sapphire-journal/compare/v0.15.1...v0.16.0) - 2026-11-06

### Changed

- **Breaking:** sapphire-framework 0.28, corundum-framework 0.11: `update` installs only a release file signed with sapphire-turtle's key, and refuses one without a valid signature (sapphire-turtle/sapphire-framework#402).
- Each release file — the bare binaries for servers, the install script and `cargo binstall` — comes with its `<file>.sig`, made with sapphire-turtle's minisign key, which `update` checks (sapphire-turtle/sapphire-framework#402).

## [0.15.1](https://github.com/sapphire-turtle/sapphire-journal/compare/v0.15.0...v0.15.1) - 2026-11-04

### Fixed

- On Windows, `service install` no longer fails with "access is denied": the service is now a logon task for the installing user, which needs no administrator (sapphire-framework 0.27.1, corundum 0.9.1, sapphire-turtle/corundum-framework#105) ([#354](https://github.com/sapphire-turtle/sapphire-journal/pull/354))

## [0.15.0](https://github.com/sapphire-turtle/sapphire-journal/releases/tag/v0.15.0) - 2026-11-03

### Added

- **Breaking:** one desktop binary that runs the CLI too; headless, cli and server crates

### Changed

- [**breaking**] follow sapphire-framework 0.24:
  - HTTP clients (`/mcp`) authenticate with API keys kept in the journal (`.sapphire-journal/api_keys/`), managed with `sapphire-journal api-key list|add|retire|restore|rotate`; `external-device` is a hidden alias for this release. The workgroup's external devices are imported once, so existing tokens keep working.
  - Every key has a profile (`read-only`, `read-write`, `admin`), and `api-key add` requires `--profile`. Existing keys become **read-only**: they may call only the read-only MCP tools (`entry_list`, `entry_tree`, `entry_show`, `entry_check`, `cache_info` and the framework's), so an agent that writes needs a new key, `sapphire-journal api-key add <name> --profile read-write`.
  - `workgroup`, `device` and `embedding` are removed: use `sapphire-bridge workgroup|device|embedding`. `sapphire-bridge` 0.24 is needed alongside (its crate is now `sapphire-bridge-headless`).
  - Windows: settings and data move from `%APPDATA%` to `%LOCALAPPDATA%\sapphire-journal` on the first start; macOS: the service's LaunchAgent label becomes `org.sapphire-turtle.sapphire-journal` (an old agent is moved by `service install`/`uninstall`/`status`).
- **Breaking:** sapphire-framework 0.26: `workspace init` and `select` without a directory use the app's default workspace, `<data dir>/workspaces/default`, not the current directory; pass `.` for the old behaviour.

### Fixed

- name each edition's releases, so update installs them

## [0.14.0](https://github.com/sapphire-turtle/sapphire-journal/compare/v0.13.0...v0.14.0) - 2026-10-25

### Added

- let cargo binstall install the release binaries

### Other

- [**breaking**] follow sapphire-framework 0.22

### Changed

- [**breaking**] follow sapphire-framework 0.22: the server's settings move from `server.toml` to `config.toml` (migrated on the first start), `[mcp] http` is now `[http.mcp] enabled`, `config list|get|set|unset` manage them, and `serve` restarts in place on `server.restart`

## [0.13.0](https://github.com/sapphire-turtle/sapphire-journal/compare/v0.11.1...v0.13.0) - 2026-10-15

### Added

- *(cli)* [**breaking**] print the help on a bare invocation instead of starting the server
- *(mcp,core)* server methods for the CLI and the desktop app
- [**breaking**] follow sapphire-framework 0.17 ([#233](https://github.com/sapphire-turtle/sapphire-journal/pull/233)) as one sapphire-journal binary
- *(core,cli,mcp)* add stale/hidden filter with opt-in restoration (issue #288)

### Other

- install with the shared script; sapphire-turtle metadata
- run CI, cargo-deny and releases on the shared workflows
- pin the toolchain to 1.99.0; apply its fmt and clippy
- *(cli)* release 0.13.0 under `v*` tags
- [**breaking**] split the journal's IPC API into sapphire-journal-api
- *(cli)* [**breaking**] publish the CLI as `sapphire-journal`
- *(deps)* sapphire-framework 0.20
- Merge branch 'main' into chore/framework-0.19
- *(cli)* take the parent id from the file name, not a '/' split
- *(deps)* sapphire-framework 0.19, rmcp 3.5; reconnect to the bridge on its own
- the server reads and writes the journal; everything else asks it
- *(cli)* [**breaking**] the journal's commands go through the running server
- *(core)* centralize stale threshold in STALE_AFTER_DAYS_DEFAULT and default EntryFilter to 30
- adopt repo-layout and language conventions; add CONTRIBUTING and README.ja

## [0.11.1] - 2026-04-13

### Fixed

- `sapphire-workspace` bumped from 0.8.0 to 0.8.1 (fixes sync-related bug)

## [0.11.0] - 2026-04-12

### Changed

- `sapphire-workspace` bumped from 0.5.1 to 0.8.0
- `rmcp` bumped to 1.4.0

## [0.10.0] - 2026-04-10

### Changed

- Bumped `sapphire-workspace`, `sapphire-sync`, and `sapphire-retrieve` to 0.5.0 (now developed in a standalone repository).
- Cache directory layout reorganized via the new `AppContext`: cross-platform cache base resolution and `app_name` folded into the cache path.
- Embedding model cache directory is now injectable through config.

### Fixed

- `sajo mcp`: corrected config path lookup from `cache.embedding` to `cache.retrieve.embedding`.


### Added

- Cache directory is now derived from the journal's canonical absolute path via UUIDv3, replacing the v4 UUID stored in `config.toml`. Two clones or mounts of the same journal at different paths now get independent cache directories, eliminating conflicts when working in parallel.

### Changed

- `sapphire-journal-core` now sources `RetrieveError` and `RETRIEVE_SCHEMA_VERSION` through `sapphire-workspace` re-exports (internal: aligns with new workspace crate structure).
- LanceDB mode (`lancedb-store` feature): the `files` table is now managed by the retrieve DB (previously in the journal cache DB); SQLite cache file is no longer created when LanceDB is selected (lazy init).

### Fixed

- `sapphire-journal` now explicitly declares and enables the `sqlite-store` feature, propagating it to `sapphire-journal-core`. Previously the feature was missing from `sapphire-journal`'s feature set, so `sapphire-journal-core` was compiled without `sqlite-store` during `cargo publish` verification, causing build failures.
- `sapphire-journal-core`: sqlite-store-gated items (`RETRIEVE_SCHEMA_VERSION`, `RetrieveError::Sqlite`, `RetrieveDb::init_sqlite_vec`) are now properly guarded with `#[cfg(feature = "sqlite-store")]`, so the crate also compiles correctly with `--no-default-features`.

## [0.8.0] - 2026-03-29

### Changed

- Project renamed from `archelon` to `sapphire-journal`; all crate names, config/cache directories (`~/.config/sapphire-journal/`, `~/.cache/sapphire-journal/`), and environment variables (`SAPPHIRE_JOURNAL_*`) updated accordingly
- CLI binary renamed from `sapphire-journal` to `sajo`
- ID type renamed from `CarettaId` to `GrainId` (`caretta-id` dependency replaced with `grain-id` v0.14)
- `rusqlite` bumped from 0.37 to 0.39 (required by `grain-id` v0.14)

## [0.7.0] - 2026-03-22

### Added

- `entry_search` MCP tool and VS Code search command for full-text and vector search
- LanceDB vector search backend (`lancedb-store` optional feature)
- sqlite-vec vector search and FTS5 full-text search
- fastembed provider for server-free local embedding (`fastembed-embed` optional feature)
- Versioned cache paths and `cache clean` command
- User-level config and `config show` command
- `JournalState` in `sapphire-journal-core` — unified state holding `Journal`, SQLite connection, vector store, and embedder

### Changed

- Ops API unified to accept `JournalState`; vector store and embedder cached for MCP/GUI reuse
- `VectorStore` trait abstraction with paragraph-level chunking
- Release workflow split into independent CLI and VSCode tracks

### Fixed

- `entry_modify`: parent field now included in "nothing to update" guard
- `VectorDb::LanceDb` serde repr renamed to `"lancedb"`
- fastembed model cache stored under `~/.cache/sapphire-journal/fastembed/`
- lancedb_v1/ placed directly under cache dir (not `lancedb/lancedb_v1/`)
- sqlite-vec loaded via `sqlite3_auto_extension` instead of direct call
- Chunk vectors invalidated when chunk text changes on upsert

## [0.6.0] - 2026-03-17

### Added

- `EntryFlag` and `MatchFlag` enums for structured flag handling; `event_closed` flag detection

### Changed

- MCP: entry references now use structured `EntryRef` instead of a flat string

### Fixed

- `slugify`: unicode characters and hyphens are now preserved in slug generation
- Entry: `slug` and `tags` are always serialized in frontmatter output

## [0.5.0] - 2026-03-16

### Added

- `entries_dir` config field to customize the root directory for entry storage (default: journal root)

### Changed

- Config: `timezone` field removed
- Config: unknown fields are now preserved across read/write (prevents data loss when config was written by a newer version)

## [0.4.0] - 2026-03-15

### Added

- Unified `sapphire-journal` binary combining CLI and MCP server; `sapphire-journal-cli` and `sapphire-journal-mcp` crates removed
- SQLite cache with schema versioning and `cache` subcommands (`info`, `sync`, `rebuild`); FTS5 full-text search index is built but UI-side search is not yet implemented (planned)
- Entry hierarchy: `parent_id` frontmatter field, `--parent` flag for `entry new` / `entry modify`, `--no-parent` flag to clear parent
- `entry tree` command and `entry_tree` MCP tool — displays entries in a parent-child hierarchy (supports same filters as `entry list`)
- Title-based entry lookup: `@title` syntax as an alternative to ID prefix
- Duplicate title detection with configurable `duplicate_title` policy (`warn` | `allow` | `deny`)
- `--task-overdue`, `--task-in-progress`, `--task-unstarted` field selectors for `entry list` / MCP `entry_list`
- `--active` composite flag: matches tasks that are overdue or in-progress
- `--all-periods` flag for `entry list`; period is now a positional argument; extended period keywords
- Symbol system for entry list output: freshness and overdue indicators in a 2-slot prefix

### Changed

- `entry set` renamed to `entry modify` (CLI and MCP tool `entry_set` → `entry_modify`)
- JSON output fields: `status_labels` → `flags`, `match_labels` → `match_flags`
- Period selector no longer falls back to all-fields when any specific selector is explicitly set
- Default `duplicate_title` policy changed from `allow` to `warn`

### Fixed

- `entry fix`: entry is moved to the correct year directory when the year derived from `created_at` differs from its current location
- ID collision retry is now applied to `sync_cache` as well as `create_entry`
- Fullwidth middle dot used instead of fullwidth space as placeholder in `symbols_text`

### Removed

- `sapphire-journal-cli` and `sapphire-journal-mcp` crates (functionality merged into `sapphire-journal`)
- `entry fix --touch` flag

## [0.3.0] - 2026-03-09

### Added

- `task.started_at` timestamp field: auto-set when task status transitions to `in_progress`; supports manual override via `--task-started-at DATETIME` in `entry new` / `entry modify`
- `--task-started` filter for `entry list` (CLI and MCP): matches in-progress tasks (with optional `--period` overlap check)
- Preserve unknown frontmatter fields across round-trips — unknown YAML keys in `Frontmatter`, `TaskMeta`, and `EventMeta` are now retained on read/write, preventing data loss when entries were created by a newer version of sapphire-journal

## [0.2.1] - 2026-03-08

### Fixed

- `entry fix`: repeated calls no longer accumulate blank lines between the frontmatter fence and the body ([#30](https://github.com/fluo10/sapphire-journal/pull/30))

## [0.2.0] - 2026-03-08

### Added

- Install scripts for Linux/macOS (`install.sh`) and Windows (`install.ps1`) — installs pre-built binaries to `~/.local/bin`
- `cargo-binstall` support for `sapphire-journal-cli` and `sapphire-journal-mcp`
- `--version` flag for `sapphire-journal-cli` and `sapphire-journal-mcp`
- `--journal-dir` global option for `sapphire-journal-mcp`
- `entry fix --touch` flag to optionally refresh `updated_at` when fixing an entry
- `entry fix` now syncs `closed_at` based on task status when fixing
- Crate-level documentation for `sapphire-journal-core`

### Changed

- `entry list`: per-field `--FIELD PERIOD` arguments replaced with `--FIELD` boolean selectors that apply a shared `--period` value — simplifies the interface and avoids redundant argument pairs
- `entry list`: `--event-start` / `--event-end` filters replaced with `--event-span`, which matches entries whose event `[start, end]` interval overlaps the given period (in-progress events are included)

### Fixed

- `period`: `overlaps_event` now correctly returns `false` when an entry has no event instead of always matching

## [0.1.1] - 2026-03-07

### Fixed

- `TaskMeta.due` and `TaskMeta.closed_at`: add `#[serde(default)]` to prevent "missing field" errors when these optional fields are absent from the YAML frontmatter

## [0.1.0] - 2026-03-07

### Added

- Initial project structure with workspace crates: `sapphire-journal-core`, `sapphire-journal-cli`, `sapphire-journal-mcp`
- Entry management: create, list, edit, remove commands
- Journal initialization (`sapphire-journal init`) with `.sapphire-journal/` directory discovery (walks up from current directory)
- Entry types: note, task (with status/due), event (with start/end)
- YAML frontmatter with required fields: `id`, `title`, `created_at`
- `id` field using [caretta-id](https://github.com/fluo10/caretta-id) — decisecond-precision BASE32 identifiers for collision-free concurrent editing
- File layout: `{year}/{id}_{slug}.md` for shallow, readable hierarchy
- Auto-rename entry file on create/update to keep filename in sync with title slug
- Entry list filtering: by period (per-field), tags, overdue status
- Entry list sorting
- Entry check/fix/remove commands with shared `EntryRef` type
- `--journal-dir` global option to override journal root
- `--new` flag for `edit` command to create entries in editor
- MCP server (`sapphire-journal-mcp`) for AI agent integration via stdio transport
- CI workflow for pull requests
- Release workflow

### Changed

- Unified title parameter and made frontmatter fields required
- Made `TaskMeta.status` and `EventMeta.start`/`end` required fields
- Minute-precision timestamp serialization
- Moved shared entry operations into `sapphire-journal-core::ops`
- Moved `body` into `EntryFields`
- Unmanaged files excluded from entry list output
