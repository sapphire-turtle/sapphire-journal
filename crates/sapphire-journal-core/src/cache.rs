//! Machine-local SQLite cache for fast entry lookups.
//!
//! The cache lives at `$XDG_CACHE_HOME/sapphire-journal/{journal_id}/cache.db` — outside
//! the journal directory so it is never synced by git, Syncthing, or Nextcloud.
//!
//! # Sync strategy
//!
//! On each invocation, all `.md` files are stat()-ed (O(n), syscalls only).
//! Per-file mtime comparison is used rather than a global `last_synced_at`
//! timestamp: syncing tools such as Syncthing preserve the original mtime, so a
//! global watermark would miss files changed or deleted on another machine.
//!
//! # Schema
//!
//! - `files`: tracks every `.md` file ever scanned (path + mtime + size), the
//!   change-detection snapshot `sync_cache` diffs the disk against.
//! - `entries`: managed-entry metadata (no body — read it from disk).
//! - `tags`: many-to-many tag index for efficient tag filtering.
//!
//! Full-text and vector search are not here: the framework's app server indexes
//! every file of the workspace itself (`workspace.search`).
//!
//! # Keeping the cache honest
//!
//! Write paths warm the cache after touching a file: the operation itself is
//! the truth (the file on disk is), so a failed warm-up must not fail the
//! call — but it is logged, so a stale row can be traced instead of surfacing
//! as a missing entry hours later.
//!
//! The snapshot lives in SQLite rather than in a redb store so that every
//! process — the app server, a one-shot CLI command, the desktop app — can open
//! the cache at once. redb takes an exclusive lock on its file.
//!
//! # Schema versioning
//!
//! [`SCHEMA_VERSION`] is stored in SQLite's `PRAGMA user_version`.
//! - **DB version = 0** (fresh file): schema is applied and version is set.
//! - **DB version = app version**: opened as-is.
//! - **DB version ≠ app version**: returns [`Error::CacheSchemaTooNew`].

use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

use grain_id::GrainId;

use crate::sql_id::{self, SqlId};
use rusqlite::{Connection, OptionalExtension as _, params};
use sapphire_track::{FileStamp, file_stamp};

use crate::{
    error::{Error, Result},
    journal::{DuplicateTitlePolicy, Journal},
    parser::{read_entry, render_entry},
};

// ── schema version ────────────────────────────────────────────────────────────

/// Stored in `PRAGMA user_version`.  Increment whenever the schema changes.
pub const SCHEMA_VERSION: i32 = 8;

// ── schema ────────────────────────────────────────────────────────────────────

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS entries (
    id              INTEGER PRIMARY KEY,
    parent_id       INTEGER REFERENCES entries(id),
    path            TEXT    NOT NULL UNIQUE,
    title           TEXT    NOT NULL DEFAULT '',
    slug            TEXT    NOT NULL DEFAULT '',
    created_at      TEXT,
    updated_at      TEXT,
    task_status     TEXT,
    task_due        TEXT,
    task_started_at TEXT,
    task_closed_at  TEXT,
    event_start     TEXT,
    event_end       TEXT,
    hidden          INTEGER
);
CREATE INDEX IF NOT EXISTS idx_entries_parent      ON entries(parent_id);
CREATE INDEX IF NOT EXISTS idx_entries_title       ON entries(title);
CREATE INDEX IF NOT EXISTS idx_entries_created_at  ON entries(created_at);
CREATE INDEX IF NOT EXISTS idx_entries_updated_at  ON entries(updated_at);
CREATE INDEX IF NOT EXISTS idx_entries_task_status ON entries(task_status);
CREATE INDEX IF NOT EXISTS idx_entries_task_due    ON entries(task_due);
CREATE INDEX IF NOT EXISTS idx_entries_event_start ON entries(event_start);

CREATE TABLE IF NOT EXISTS tags (
    entry_id INTEGER NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
    tag      TEXT    NOT NULL,
    PRIMARY KEY (entry_id, tag)
);
CREATE INDEX IF NOT EXISTS idx_tags_tag ON tags(tag);

CREATE TABLE IF NOT EXISTS files (
    path     TEXT    PRIMARY KEY,
    mtime_ns INTEGER NOT NULL,
    len      INTEGER NOT NULL
);
";

/// Read a `due` / event column back as a date or a date and time.
fn parse_dot_opt(s: Option<String>) -> Option<sapphire_journal_api::DateOrTime> {
    s.as_deref().and_then(|s| s.parse().ok())
}

// ── public API ────────────────────────────────────────────────────────────────

/// Compute the path to the current-version SQLite cache file within `cache_dir`.
pub fn db_path(cache_dir: &Path) -> PathBuf {
    cache_dir.join(format!("cache_v{SCHEMA_VERSION}.db"))
}

/// Open (or create) the SQLite cache for `journal`.
pub fn open_cache(journal: &Journal) -> Result<Connection> {
    let cache_dir = journal.cache_dir()?;
    std::fs::create_dir_all(&cache_dir)?;
    open_or_init(&db_path(&cache_dir))
}

/// Delete the current-version cache file and create a fresh one.
pub fn rebuild_cache(journal: &Journal) -> Result<Connection> {
    let cache_dir = journal.cache_dir()?;
    std::fs::create_dir_all(&cache_dir)?;
    let p = db_path(&cache_dir);
    wipe_db_files(&p);
    open_or_init(&p)
}

/// Summary information about the current cache state.
pub struct CacheInfo {
    pub db_path: PathBuf,
    pub schema_version: i32,
    /// Total `.md` files tracked (managed entries + unmanaged files like README.md).
    pub file_count: u64,
    pub entry_count: u64,
    pub unique_tag_count: u64,
}

/// Collect cache statistics for display.
pub fn cache_info(journal: &Journal, conn: &Connection) -> Result<CacheInfo> {
    let db_path = db_path(&journal.cache_dir()?);
    let schema_version = conn.query_row("PRAGMA user_version", [], |row| row.get::<_, i32>(0))?;
    let file_count =
        conn.query_row("SELECT COUNT(*) FROM files", [], |row| row.get::<_, i64>(0))? as u64;
    let entry_count = conn.query_row("SELECT COUNT(*) FROM entries", [], |row| {
        row.get::<_, i64>(0)
    })? as u64;
    let unique_tag_count = conn.query_row("SELECT COUNT(DISTINCT tag) FROM tags", [], |row| {
        row.get::<_, i64>(0)
    })? as u64;
    Ok(CacheInfo {
        db_path,
        schema_version,
        file_count,
        entry_count,
        unique_tag_count,
    })
}

/// The redb change-detection store versions before 0.13 kept beside the entry
/// cache; the cache tracks its files itself now.
const OLD_TRACK_FILE: &str = "track_v1.redb";

/// Cache files of older versions in `journal`'s cache directory, with their
/// sizes: `cache_vN.db` for every N but [`SCHEMA_VERSION`], and the old redb
/// change-detection store. The current cache is never among them.
pub fn stale_files(journal: &Journal) -> Result<Vec<(PathBuf, u64)>> {
    let cache_dir = journal.cache_dir()?;
    let current = format!("cache_v{SCHEMA_VERSION}.db");
    let Ok(rd) = std::fs::read_dir(&cache_dir) else {
        return Ok(Vec::new());
    };
    let mut stale: Vec<(PathBuf, u64)> = rd
        .filter_map(|e| e.ok())
        .filter(|e| {
            let name = e.file_name();
            let n = name.to_string_lossy();
            (n.starts_with("cache_v") && n.ends_with(".db") && n != current.as_str())
                || n == OLD_TRACK_FILE
        })
        .map(|e| {
            let p = e.path();
            let size = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
            (p, size)
        })
        .collect();
    stale.sort();
    Ok(stale)
}

/// Remove [`stale_files`], with an SQLite file's WAL/SHM sidecars, and return
/// what was removed.
pub fn clean_stale_files(journal: &Journal) -> Result<Vec<(PathBuf, u64)>> {
    let stale = stale_files(journal)?;
    for (path, _) in &stale {
        if path.extension().is_some_and(|e| e == "db") {
            wipe_db_files(path);
        } else {
            std::fs::remove_file(path)?;
        }
    }
    Ok(stale)
}

// ── open helpers ──────────────────────────────────────────────────────────────

fn open_or_init(db_path: &Path) -> Result<Connection> {
    let conn = Connection::open(db_path)?;
    conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;")?;

    let db_version: i32 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;

    if db_version == 0 {
        conn.execute_batch(SCHEMA)?;
        conn.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION}"))?;
        return Ok(conn);
    }

    if db_version == SCHEMA_VERSION {
        return Ok(conn);
    }

    Err(Error::CacheSchemaTooNew {
        db_version,
        app_version: SCHEMA_VERSION,
    })
}

fn wipe_db_files(db_path: &Path) {
    let base = db_path.to_string_lossy();
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{base}{suffix}"));
    }
}

/// The path as it is stored in the cache, or `None` when it is not valid
/// UTF-8.
///
/// The cache stores paths as SQLite `TEXT`, which is UTF-8 by definition.
/// `to_string_lossy()` would replace the malformed bytes with `U+FFFD`, and
/// the stored path would no longer match the real file — update detection
/// would silently break for that entry. Callers warn and skip instead.
fn cache_path_str(path: &Path) -> Option<Cow<'_, str>> {
    path.to_str().map(Cow::Borrowed)
}

/// Incrementally sync the cache against the journal's `.md` files.
///
/// Files whose mtime changed or whose path is new are re-parsed and upserted.
/// Files present in the DB but gone from disk are removed.
///
pub fn sync_cache(journal: &Journal, conn: &Connection) -> Result<()> {
    let disk_files = collect_stamps(journal);
    let mut disk_paths: HashSet<String> = HashSet::new();
    for (p, _) in &disk_files {
        match cache_path_str(p) {
            Some(s) => {
                disk_paths.insert(s.into_owned());
            }
            None => tracing::warn!(
                path = %p.display(),
                "cache: skipping a non-UTF-8 path; it is not cached"
            ),
        }
    }

    let db_files = stored_stamps(conn)?;

    conn.execute_batch("PRAGMA defer_foreign_keys=ON; BEGIN")?;

    // ── delete files removed from disk ───────────────────────────────────────
    for db_path in db_files.keys() {
        if !disk_paths.contains(db_path.as_str()) {
            conn.execute("DELETE FROM entries WHERE path = ?1", [db_path])?;
            remove_stamp(conn, db_path)?;
        }
    }

    // ── upsert new / modified files ──────────────────────────────────────────
    for (path, mtime) in &disk_files {
        let Some(path_str) = cache_path_str(path) else {
            // Already warned about in the disk_paths pass above.
            continue;
        };
        let needs_update = db_files
            .get(path_str.as_ref())
            .is_none_or(|&stored| stored != *mtime);

        if needs_update {
            match read_entry(path) {
                Ok(entry) => {
                    let entry = increment_until_free(conn, entry)?;
                    let final_stamp = file_stamp(&entry.path);
                    let Some(final_str) = cache_path_str(&entry.path) else {
                        tracing::warn!(
                            path = %entry.path.display(),
                            "cache: skipping a non-UTF-8 path; it is not cached"
                        );
                        continue;
                    };
                    upsert_stamp(conn, final_str.as_ref(), final_stamp)?;
                    upsert_entry(conn, &entry, &final_str)?;
                }
                Err(e) => {
                    upsert_stamp(conn, path_str.as_ref(), *mtime)?;
                    conn.execute("DELETE FROM entries WHERE path = ?1", [path_str.as_ref()])?;
                    tracing::warn!(path = %path.display(), "cache: skipped an unparseable file during sync: {e}");
                }
            }
        }
    }

    // ── duplicate title check ─────────────────────────────────────────────────
    let dup_policy = journal.config().unwrap_or_default().journal.duplicate_title;
    if dup_policy != DuplicateTitlePolicy::Allow {
        let mut stmt = conn.prepare(
            "SELECT title FROM entries WHERE title != '' \
             GROUP BY title HAVING COUNT(*) > 1 LIMIT 1",
        )?;
        let dup: Option<String> = stmt
            .query_map([], |row| row.get::<_, String>(0))?
            .next()
            .transpose()?;

        if let Some(title) = dup {
            match dup_policy {
                DuplicateTitlePolicy::Warn => {
                    tracing::warn!(title = %title, "cache: duplicate title detected during sync");
                }
                DuplicateTitlePolicy::Error => {
                    conn.execute_batch("ROLLBACK")?;
                    return Err(Error::DuplicateTitle(title));
                }
                DuplicateTitlePolicy::Allow => unreachable!(),
            }
        }
    }

    conn.execute_batch("COMMIT")?;

    Ok(())
}

/// An in-memory connection holding just the schema, for tests in other
/// modules that need a real cache without a `Journal` or a real cache dir.
#[cfg(test)]
pub(crate) fn test_conn() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(SCHEMA).unwrap();
    conn
}

/// Look up an entry by its [`GrainId`].
pub fn find_entry_by_id(conn: &Connection, id: GrainId) -> Result<crate::entry::Entry> {
    match fetch_full_entry(conn, id) {
        Ok(entry) => {
            if !entry.path.exists() {
                conn.execute("DELETE FROM entries WHERE id = ?1", [SqlId(id)])?;
                return Err(Error::EntryNotFound(id.to_string()));
            }
            Ok(entry)
        }
        Err(Error::Cache(rusqlite::Error::QueryReturnedNoRows)) => {
            Err(Error::EntryNotFound(id.to_string()))
        }
        Err(e) => Err(e),
    }
}

/// Look up an entry by its exact title.
pub fn find_entry_by_title(conn: &Connection, title: &str) -> Result<crate::entry::Entry> {
    let mut stmt = conn.prepare("SELECT id, path FROM entries WHERE title = ?1")?;
    let rows: Vec<(GrainId, String)> = stmt
        .query_map([title], |row| {
            Ok((row.get::<_, SqlId>(0)?.0, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    match rows.len() {
        0 => Err(Error::EntryNotFoundByTitle(title.to_owned())),
        1 => {
            let (id, path_str) = rows.into_iter().next().unwrap();
            if !PathBuf::from(&path_str).exists() {
                conn.execute("DELETE FROM entries WHERE path = ?1", [&path_str])?;
                // Its `files` row is cleaned up on the next sync_cache call.
                return Err(Error::EntryNotFoundByTitle(title.to_owned()));
            }
            fetch_full_entry(conn, id)
        }
        n => Err(Error::AmbiguousTitle(title.to_owned(), n)),
    }
}

/// Read all entries from the cache as [`EntryHeader`] structs (no body).
pub fn list_entries_from_cache(conn: &Connection) -> Result<Vec<crate::entry::EntryHeader>> {
    use crate::entry::{EntryHeader, EventMetaView, FrontmatterView, TaskMetaView};
    use jiff::Timestamp;

    let mut tag_map: HashMap<GrainId, Vec<String>> = HashMap::new();
    {
        let mut stmt = conn.prepare("SELECT entry_id, tag FROM tags ORDER BY entry_id, tag")?;
        let rows = stmt
            .query_map([], |row| {
                Ok((row.get::<_, SqlId>(0)?.0, row.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (id, tag) in rows {
            tag_map.entry(id).or_default().push(tag);
        }
    }

    let parse_dt = |s: &str| sapphire_journal_api::time::parse(s).unwrap_or_default();
    let parse_dt_opt = |s: Option<String>| -> Option<Timestamp> {
        s.as_deref()
            .and_then(|s| sapphire_journal_api::time::parse(s).ok())
    };

    let mut stmt = conn.prepare(
        "SELECT id, parent_id, path, title, slug, created_at, updated_at,
                task_status, task_due, task_started_at, task_closed_at,
                event_start, event_end, hidden
         FROM entries ORDER BY id",
    )?;

    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, SqlId>(0)?.0,
                row.get::<_, Option<SqlId>>(1)?.map(|id| id.0),
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, Option<String>>(7)?,
                row.get::<_, Option<String>>(8)?,
                row.get::<_, Option<String>>(9)?,
                row.get::<_, Option<String>>(10)?,
                row.get::<_, Option<String>>(11)?,
                row.get::<_, Option<String>>(12)?,
                row.get::<_, Option<i64>>(13)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let mut result = Vec::with_capacity(rows.len());
    for (
        id,
        parent_id,
        path,
        title,
        slug,
        created_at,
        updated_at,
        task_status,
        task_due,
        task_started_at,
        task_closed_at,
        event_start,
        event_end,
        hidden,
    ) in rows
    {
        let tags = tag_map.remove(&id).unwrap_or_default();

        let task = task_status.map(|status| TaskMetaView {
            status,
            due: parse_dot_opt(task_due),
            started_at: parse_dt_opt(task_started_at),
            closed_at: parse_dt_opt(task_closed_at),
        });

        let event = match (parse_dot_opt(event_start), parse_dot_opt(event_end)) {
            (Some(start), Some(end)) => Some(EventMetaView { start, end }),
            _ => None,
        };

        // キャッシュの hidden カラムは 0/1。NULL（未設定）は None = 通常表示。
        let hidden = hidden.map(|h| h != 0);

        let frontmatter = FrontmatterView {
            id,
            parent_id,
            title,
            slug,
            tags,
            created_at: parse_dt(&created_at),
            updated_at: parse_dt(&updated_at),
            task,
            event,
            hidden,
        };

        // stale 判定の閾値はリスト側（EntryFilter）で設定値を反映するため、
        // ここでは既定の 30 日を使う。
        let flags = crate::labels::entry_flags(
            frontmatter.task.as_ref(),
            frontmatter.event.as_ref(),
            frontmatter.hidden == Some(true),
            frontmatter.created_at,
            frontmatter.updated_at,
            jiff::SignedDuration::from_hours(24 * (crate::labels::STALE_AFTER_DAYS_DEFAULT as i64)),
        );
        result.push(EntryHeader {
            path,
            frontmatter,
            flags,
        });
    }

    Ok(result)
}

/// Remove an entry row from the cache by file path.
///
/// Tags are removed automatically via `ON DELETE CASCADE`.
pub fn remove_from_cache(conn: &Connection, path: &Path) -> Result<()> {
    // Lossy on purpose: a non-UTF-8 path was never cached (sync_cache and
    // upsert_entry_from_path skip it), so this can only match nothing or a
    // pre-fix lossy row — deleting the latter is the desired cleanup. (The
    // one exotic exception: a cached path literally containing U+FFFD would
    // also match a lossy conversion of a distinct non-UTF-8 path.)
    let path_str = path.to_string_lossy();
    conn.execute("DELETE FROM entries WHERE path = ?1", [path_str.as_ref()])?;
    remove_stamp(conn, path_str.as_ref())
}

/// Upsert a single entry into the cache by re-reading its file.
///
/// Use this after `create_entry` or `update_entry` to keep the cache warm
/// without a full sync round-trip.
pub fn upsert_entry_from_path(conn: &Connection, path: &Path) -> Result<()> {
    let entry = read_entry(path)?;
    let entry = increment_until_free(conn, entry)?;
    let mtime = file_stamp(&entry.path);
    let Some(path_str) = cache_path_str(&entry.path) else {
        tracing::warn!(
            path = %entry.path.display(),
            "cache: skipping a non-UTF-8 path; it is not cached"
        );
        return Ok(());
    };
    upsert_stamp(conn, path_str.as_ref(), mtime)?;
    upsert_entry(conn, &entry, &path_str)
}

/// Warm the cache for one file after a successful write.
///
/// The write's result is the truth — the file on disk is — so a failed
/// warm-up must not fail the operation. But silence is worse than noise: a
/// missing or stale row otherwise surfaces as a missing entry in `entry_list`
/// hours later, with no clue it was this call that dropped it. So every
/// failure is logged with the path it belongs to.
pub fn warn_upsert(conn: &Connection, path: &Path) {
    if let Err(e) = upsert_entry_from_path(conn, path) {
        tracing::warn!(path = %path.display(), "cache: failed to warm an entry after a write; the cache row may be stale or missing: {e}");
    }
}

/// Log that a write method could not even open the cache connection, so its
/// warm-up was skipped entirely.
///
/// The same reasoning as [`warn_upsert`]: the write's result is the truth,
/// so a failure here must not fail the operation either — but an unlogged
/// skip is the same silent path, one step earlier, so it is logged too.
/// `op` names the caller's call site for the log line; it is the *method*
/// name, not necessarily an MCP tool name (`entry_prepare` and `entry_save`
/// have no tool).
pub fn warn_conn_open(op: &str, e: impl std::fmt::Display) {
    tracing::warn!(
        op = op,
        "cache: failed to open the cache connection after a write; the entry was not warmed: {e}"
    );
}

/// Log that a read path could not use the cache and is falling back to a
/// disk scan.
///
/// Same rule as [`warn_upsert`] applied to reads: the fallback is the right
/// behaviour, so this never fails the call — but an unlogged one leaves
/// `entry_list` quietly disagreeing with the cache with no trace of why.
/// `op` names the read that fell back.
pub fn warn_fallback(op: &str, e: impl std::fmt::Display) {
    tracing::warn!(
        op = op,
        "cache: read fell back to a disk scan; the listing may be stale: {e}"
    );
}

/// Drop a removed file's row from the cache after a successful remove.
///
/// Same reasoning as [`warn_upsert`]: the file is gone either way, but a
/// leftover row would let `entry_list` keep reporting a removed entry.
pub fn warn_remove(conn: &Connection, path: &Path) {
    if let Err(e) = remove_from_cache(conn, path) {
        tracing::warn!(path = %path.display(), "cache: failed to drop a removed entry's row; the cache may report a stale entry: {e}");
    }
}

// ── internals ─────────────────────────────────────────────────────────────────

fn fetch_full_entry(conn: &Connection, id: GrainId) -> Result<crate::entry::Entry> {
    use crate::entry::{Entry, EventMeta, Frontmatter, TaskMeta};
    use indexmap::IndexMap;
    use jiff::Timestamp;

    let (
        parent_id,
        path_str,
        title,
        slug,
        created_at,
        updated_at,
        task_status,
        task_due,
        task_started_at,
        task_closed_at,
        event_start,
        event_end,
        hidden,
    ) = conn.query_row(
        "SELECT parent_id, path, title, slug, created_at, updated_at,
                task_status, task_due, task_started_at, task_closed_at,
                event_start, event_end, hidden
         FROM entries WHERE id = ?1",
        [SqlId(id)],
        |row| {
            Ok((
                row.get::<_, Option<SqlId>>(0)?.map(|id| id.0),
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, Option<String>>(7)?,
                row.get::<_, Option<String>>(8)?,
                row.get::<_, Option<String>>(9)?,
                row.get::<_, Option<String>>(10)?,
                row.get::<_, Option<String>>(11)?,
                row.get::<_, Option<i64>>(12)?,
            ))
        },
    )?;

    let mut tags_stmt = conn.prepare("SELECT tag FROM tags WHERE entry_id = ?1 ORDER BY tag")?;
    let tags: Vec<String> = tags_stmt
        .query_map([SqlId(id)], |row| row.get(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let parse_dt = |s: &str| sapphire_journal_api::time::parse(s).unwrap_or_default();
    let parse_dt_opt = |s: Option<String>| -> Option<Timestamp> {
        s.as_deref()
            .and_then(|s| sapphire_journal_api::time::parse(s).ok())
    };

    let task = task_status.map(|status| TaskMeta {
        status,
        due: parse_dot_opt(task_due),
        started_at: parse_dt_opt(task_started_at),
        closed_at: parse_dt_opt(task_closed_at),
        extra: IndexMap::new(),
    });

    let event = match (parse_dot_opt(event_start), parse_dot_opt(event_end)) {
        (Some(start), Some(end)) => Some(EventMeta {
            start,
            end,
            extra: IndexMap::new(),
        }),
        _ => None,
    };

    let frontmatter = Frontmatter {
        id,
        parent_id,
        title,
        slug,
        tags,
        created_at: parse_dt(&created_at),
        updated_at: parse_dt(&updated_at),
        task,
        event,
        hidden: hidden.map(|h| h != 0),
        extra: IndexMap::new(),
    };

    // Body is not stored in the cache; callers that need it should read from disk.
    Ok(Entry {
        path: PathBuf::from(path_str),
        frontmatter,
        body: String::new(),
    })
}

/// Re-mint `entry`'s id (and rename its file) until no *other* on-disk entry
/// claims the same id.
///
/// This is one half of a single policy for "two files share one id", and the
/// half that runs whenever both files parse as entries: **keep both, give one
/// a new id.** Nothing is destroyed, so it is safe to apply eagerly on every
/// sync.
///
/// A file whose name carries an id but whose contents do not parse (a partial
/// write, an editor artifact) never gets here: `read_entry` fails on it and
/// `sync_cache` skips it, leaving it for a person to look at.
fn increment_until_free(
    conn: &Connection,
    mut entry: crate::entry::Entry,
) -> Result<crate::entry::Entry> {
    loop {
        let path_str = match cache_path_str(&entry.path) {
            Some(s) => s,
            None => Cow::Owned(entry.path.to_string_lossy().into_owned()),
        };
        let conflict: Option<String> = conn
            .query_row(
                "SELECT path FROM entries WHERE id = ?1 AND path != ?2",
                params![SqlId(entry.frontmatter.id), path_str.as_ref()],
                |row| row.get(0),
            )
            .optional()?;
        // A cache row for this id at a *different* path isn't necessarily a
        // real collision: `entries.id` is the primary key, so re-upserting
        // under the same id (e.g. after `update_entry`/`fix_entry` renamed
        // the file) simply replaces that one row — no second entry is ever
        // created. The row this query just found is stale (the entry's own
        // pre-rename location) unless a file still exists there, in which
        // case it really is a second, unrelated entry that happens to share
        // an id (e.g. a copy-pasted `.md` file) and does need a new one.
        //
        // `try_exists()`, not `exists()`: the latter maps every IO error
        // (locked file, permission denied, ...) to `false`, which would let
        // a real collision slip through as "absent". An IO error is treated
        // as a collision — the conservative behaviour the original,
        // unfiltered check had.
        let conflict = conflict.filter(|p| Path::new(p).try_exists().unwrap_or(true));
        if conflict.is_none() {
            break;
        }
        entry.frontmatter.id = entry.frontmatter.id.increment();
        let new_name =
            crate::ops::entry_filename_from_frontmatter(entry.frontmatter.id, &entry.frontmatter);
        let new_path = entry.path.with_file_name(new_name);
        std::fs::rename(&entry.path, &new_path)?;
        entry.path = new_path;
        std::fs::write(&entry.path, render_entry(&entry))?;
    }
    Ok(entry)
}

fn collect_stamps(journal: &Journal) -> Vec<(PathBuf, FileStamp)> {
    journal
        .collect_entries()
        .unwrap_or_default()
        .into_iter()
        .map(|path| {
            let stamp = file_stamp(&path);
            (path, stamp)
        })
        .collect()
}

fn upsert_entry(conn: &Connection, entry: &crate::entry::Entry, path_str: &str) -> Result<()> {
    let fm = &entry.frontmatter;

    conn.execute(
        "INSERT OR REPLACE INTO entries (
            id, parent_id, path,
            title, slug, created_at, updated_at,
            task_status, task_due, task_started_at, task_closed_at,
            event_start, event_end, hidden
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        params![
            SqlId(fm.id),
            sql_id::opt(fm.parent_id),
            path_str,
            fm.title,
            fm.slug,
            sapphire_journal_api::time::format(fm.created_at),
            sapphire_journal_api::time::format(fm.updated_at),
            fm.task.as_ref().map(|t| t.status.clone()),
            fm.task.as_ref().and_then(|t| t.due).map(|d| d.to_string()),
            fm.task
                .as_ref()
                .and_then(|t| t.started_at)
                .map(sapphire_journal_api::time::format),
            fm.task
                .as_ref()
                .and_then(|t| t.closed_at)
                .map(sapphire_journal_api::time::format),
            fm.event.as_ref().map(|e| e.start.to_string()),
            fm.event.as_ref().map(|e| e.end.to_string()),
            fm.hidden.map(i64::from),
        ],
    )?;

    conn.execute("DELETE FROM tags WHERE entry_id = ?1", [SqlId(fm.id)])?;
    for tag in &fm.tags {
        conn.execute(
            "INSERT OR IGNORE INTO tags (entry_id, tag) VALUES (?1, ?2)",
            params![SqlId(fm.id), tag],
        )?;
    }

    Ok(())
}

// ── change-detection snapshot (`files`) ──────────────────────────────────────

fn stored_stamps(conn: &Connection) -> Result<HashMap<String, FileStamp>> {
    let mut stmt = conn.prepare("SELECT path, mtime_ns, len FROM files")?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                FileStamp {
                    mtime_ns: row.get(1)?,
                    len: row.get::<_, i64>(2)? as u64,
                },
            ))
        })?
        .collect::<rusqlite::Result<HashMap<_, _>>>()?;
    Ok(rows)
}

fn upsert_stamp(conn: &Connection, path: &str, stamp: FileStamp) -> Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO files (path, mtime_ns, len) VALUES (?1, ?2, ?3)",
        params![path, stamp.mtime_ns, stamp.len as i64],
    )?;
    Ok(())
}

fn remove_stamp(conn: &Connection, path: &str) -> Result<()> {
    conn.execute("DELETE FROM files WHERE path = ?1", [path])?;
    Ok(())
}

// The recording subscriber lives in its own integration-test target so the
// MCP crate can carry the same one: `tests/` targets are not importable
// across crates, so the file is duplicated there rather than shared.
#[cfg(test)]
#[path = "../tests/recording_subscriber.rs"]
mod recording_subscriber;

#[cfg(test)]
mod tests {
    //! Regression coverage for `increment_until_free`'s collision check.
    //!
    //! Both tests use a bare in-memory connection (schema only, no `Journal`)
    //! since `increment_until_free` only ever touches `conn` and the
    //! filesystem — pulling in a full `Journal`/`open_cache` would just add
    //! unrelated setup (and write to the real XDG cache dir) for no benefit
    //! here.

    use super::*;
    use crate::entry::{Entry, Frontmatter};

    fn conn_with_schema() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        conn
    }

    /// Write `entry` to disk as rendered Markdown, matching its own
    /// frontmatter (the same invariant `create_entry`/`fix_entry_mut` keep).
    fn write_fixture(entry: &Entry) {
        std::fs::write(&entry.path, render_entry(entry)).unwrap();
    }

    fn frontmatter(id: GrainId, title: &str) -> Frontmatter {
        let now = jiff::Timestamp::now();
        Frontmatter {
            id,
            parent_id: None,
            title: title.to_owned(),
            slug: String::new(),
            created_at: now,
            updated_at: now,
            tags: Vec::new(),
            task: None,
            event: None,
            hidden: None,
            extra: indexmap::IndexMap::new(),
        }
    }

    #[test]
    fn cache_round_trips_date_or_time() {
        use sapphire_journal_api::DateOrTime;
        let tmp = tempfile::tempdir().unwrap();
        let conn = conn_with_schema();
        let id = GrainId::now_unix();
        let mut fm = frontmatter(id, "rt");
        let d = DateOrTime::Date(jiff::civil::date(2026, 11, 8));
        let dt = DateOrTime::Time(
            sapphire_journal_api::time::from_local(jiff::civil::date(2026, 11, 9).at(0, 0, 0, 0))
                .unwrap(),
        );
        fm.task = Some(crate::entry::TaskMeta {
            due: Some(d),
            status: "open".into(),
            started_at: None,
            closed_at: None,
            extra: indexmap::IndexMap::new(),
        });
        fm.event = Some(crate::entry::EventMeta {
            start: dt,
            end: d,
            extra: indexmap::IndexMap::new(),
        });
        let entry = Entry {
            path: tmp.path().join("rt.md"),
            frontmatter: fm,
            body: String::new(),
        };
        write_fixture(&entry);
        upsert_entry(&conn, &entry, &entry.path.to_string_lossy()).unwrap();
        let headers = list_entries_from_cache(&conn).unwrap();
        assert_eq!(headers.len(), 1);
        let h = &headers[0].frontmatter;
        assert_eq!(h.task.as_ref().unwrap().due, Some(d));
        let ev = h.event.as_ref().unwrap();
        assert_eq!((ev.start, ev.end), (dt, d));
    }

    /// A retitle-driven rename (`update_entry`/`fix_entry`) re-upserts the
    /// entry under its *own* id at a *new* path. The cache row left behind at
    /// the old path is stale — the entry's own pre-rename location, not a
    /// second entry — so it must not cause a new id to be minted.
    #[test]
    fn retitle_then_upsert_keeps_the_same_id() {
        let tmp = tempfile::tempdir().unwrap();
        let conn = conn_with_schema();
        let id = GrainId::now_unix();

        // The pre-rename state, already indexed (mirrors what entry_new left
        // behind before the title change).
        let old_path = tmp.path().join("before.md");
        let old_entry = Entry {
            path: old_path.clone(),
            frontmatter: frontmatter(id, "before"),
            body: String::new(),
        };
        write_fixture(&old_entry);
        upsert_entry(&conn, &old_entry, &old_entry.path.to_string_lossy()).unwrap();

        // Simulate the rename `fix_entry_mut` performs: same id, new path,
        // old path gone.
        let new_path = tmp.path().join("after.md");
        std::fs::rename(&old_path, &new_path).unwrap();
        let renamed = Entry {
            path: new_path.clone(),
            frontmatter: frontmatter(id, "after"),
            body: String::new(),
        };

        let result = increment_until_free(&conn, renamed).unwrap();

        assert_eq!(
            result.frontmatter.id, id,
            "a same-entry rename must not mint a new id"
        );
        assert_eq!(
            result.path, new_path,
            "no id change means no further rename either"
        );
    }

    /// A copy-pasted `.md` file that happens to reuse an id, with the
    /// *original* file still on disk, is the genuine collision this check
    /// exists for — it must still get a new id (and be renamed to match),
    /// exactly as before the fix.
    #[test]
    fn a_genuine_id_collision_still_gets_a_new_id() {
        let tmp = tempfile::tempdir().unwrap();
        let conn = conn_with_schema();
        let id = GrainId::now_unix();

        // The original entry: indexed, and — unlike the rename case — its
        // file is still on disk.
        let original_path = tmp.path().join("original.md");
        let original = Entry {
            path: original_path.clone(),
            frontmatter: frontmatter(id, "original"),
            body: String::new(),
        };
        write_fixture(&original);
        upsert_entry(&conn, &original, &original.path.to_string_lossy()).unwrap();

        // A copy-pasted duplicate: same id, different path, also on disk.
        let copy_path = tmp.path().join("copy.md");
        let copy = Entry {
            path: copy_path.clone(),
            frontmatter: frontmatter(id, "copy"),
            body: String::new(),
        };
        write_fixture(&copy);

        let result = increment_until_free(&conn, copy).unwrap();

        assert_ne!(
            result.frontmatter.id, id,
            "a real duplicate must get a new id"
        );
        assert_ne!(
            result.path, copy_path,
            "the duplicate's file must be renamed to match its new id"
        );
        assert!(
            result.path.exists(),
            "the renamed file must exist at its reported path"
        );
        assert!(
            original_path.exists(),
            "the original entry's file must be untouched"
        );
    }

    // ── warm-up failure logging (issue #386) ─────────────────────────────────

    /// The warm-up helpers must log with the path, never swallow: a failed
    /// warm-up otherwise surfaces as a missing entry in `entry_list` hours
    /// later, with no clue which call dropped it.
    #[test]
    fn a_failed_warm_up_is_logged_with_the_path() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("no-frontmatter.md");
        std::fs::write(&path, "hello, no front matter").unwrap();

        // No schema applied. This particular file fails even earlier, at
        // `read_entry` ("missing front matter"), so nothing reaches SQL — the
        // warm-up fails either way, and the point is that the failure is
        // logged rather than dropped.
        let conn = Connection::open_in_memory().unwrap();
        let events = recording_subscriber::with_recording(|| warn_upsert(&conn, &path));

        assert!(
            events.iter().any(|fields| fields
                .iter()
                .any(|(k, v)| k == "path" && v.contains("no-frontmatter.md"))),
            "a failed warm-up must log a warning carrying the path; got: {events:?}"
        );
    }

    #[test]
    fn a_failed_warm_up_remove_is_logged_with_the_path() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("gone.md");
        std::fs::write(&path, "hello").unwrap();

        let conn = Connection::open_in_memory().unwrap(); // no schema applied
        let events = recording_subscriber::with_recording(|| warn_remove(&conn, &path));

        assert!(
            events.iter().any(|fields| fields
                .iter()
                .any(|(k, v)| k == "path" && v.contains("gone.md"))),
            "a failed cache drop must log a warning carrying the path; got: {events:?}"
        );
    }

    /// A call site that cannot even open the cache connection must say so,
    /// and name itself: this is the failure one step before the warm-up runs,
    /// and without the log line the skip is indistinguishable from a cache
    /// that was simply never warmed.
    /// A read path that falls back to a disk scan must log it, naming the
    /// read. Without this the fallback is indistinguishable from a cache that
    /// simply had nothing, which is how `entry_list` came to disagree with the
    /// cache silently.
    #[test]
    fn a_read_fallback_is_logged_with_the_read_that_fell_back() {
        let events = recording_subscriber::with_recording(|| {
            warn_fallback("parent-index load", "no such table: entries");
        });

        assert!(
            events.iter().any(|fields| fields
                .iter()
                .any(|(k, v)| k == "op" && v.contains("parent-index load"))),
            "a read fallback must log a warning naming the read; got: {events:?}"
        );
    }

    #[test]
    fn a_failed_connection_open_is_logged_with_its_call_site() {
        let events = recording_subscriber::with_recording(|| {
            warn_conn_open("entry_new", "no such directory");
        });

        assert!(
            events.iter().any(|fields| fields
                .iter()
                .any(|(k, v)| k == "op" && v.contains("entry_new"))),
            "a failed connection open must log a warning naming its call site; got: {events:?}"
        );
        assert!(
            events.iter().any(|fields| fields
                .iter()
                .any(|(_, v)| v.contains("failed to open the cache connection"))),
            "the warning must say the cache connection would not open; got: {events:?}"
        );
    }

    /// A path that is not valid UTF-8 must not be cached: the stored `TEXT`
    /// would carry `U+FFFD` and never match the real file again. `sync_cache`
    /// and `upsert_entry_from_path` warn and skip it instead.
    ///
    /// Gated to Linux: macOS/APFS rejects `0xFF` in a file name outright
    /// (EINVAL), and Windows has no `OsStringExt::from_vec`. The behaviour is
    /// platform-independent — `Path::to_str()` is the only check.
    #[cfg(target_os = "linux")]
    #[test]
    fn non_utf8_path_is_skipped_not_cached() {
        use std::os::unix::ffi::OsStringExt as _;
        let tmp = tempfile::tempdir().unwrap();
        let bad_name = std::ffi::OsString::from_vec(vec![b'b', b'a', b'd', 0xFF, b'.', b'm', b'd']);
        let bad_path = tmp.path().join(&bad_name);
        // A parseable entry file at the bad path, so the only reason it is
        // not cached is the path itself.
        let id = GrainId::now_unix();
        let entry = Entry {
            path: bad_path.clone(),
            frontmatter: frontmatter(id, "bad"),
            body: String::new(),
        };
        write_fixture(&entry);
        let conn = conn_with_schema();
        // upsert_entry_from_path: warns, returns Ok, stores nothing.
        upsert_entry_from_path(&conn, &bad_path).unwrap();
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM entries", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0, "a non-UTF-8 path must not reach the entries table");
        // And the path is not silently stored under a lossy name either.
        let paths: Vec<String> = {
            let mut st = conn.prepare("SELECT path FROM entries").unwrap();
            let rows = st.query_map([], |r| r.get(0)).unwrap();
            rows.collect::<rusqlite::Result<Vec<_>>>().unwrap()
        };
        assert!(paths.is_empty(), "no lossy path was stored: {paths:?}");
    }

    /// `sync_cache` against a real journal: a non-UTF-8 file is warned about
    /// and never cached, and a pre-fix lossy row for it is purged on the next
    /// sync (the delete loop only ever sees valid UTF-8 disk paths).
    /// Linux-gated for the same reason as above.
    #[cfg(target_os = "linux")]
    #[test]
    fn sync_cache_skips_non_utf8_and_purges_a_stale_lossy_row() {
        use std::os::unix::ffi::OsStringExt as _;

        let tmp = tempfile::tempdir().unwrap();
        // This journal owns its cache dir outright — no process-global
        // context involved, so nothing else in the test binary can see or
        // clobber it (the race #401 described).
        let cache = tempfile::tempdir().unwrap();
        let journal =
            crate::journal::Journal::init_with_cache_dir(tmp.path(), cache.path().to_path_buf())
                .unwrap();
        // The journal uses the dir it was given, not one re-resolved from the
        // process-global context: this is what the old shape got wrong.
        assert_eq!(journal.cache_dir().unwrap(), cache.path());
        let conn = open_cache(&journal).unwrap();

        let bad_name = std::ffi::OsString::from_vec(vec![b'b', b'a', b'd', 0xFF, b'.', b'm', b'd']);
        let bad_path = tmp.path().join(&bad_name);
        let id = GrainId::now_unix();
        let entry = Entry {
            path: bad_path.clone(),
            frontmatter: frontmatter(id, "bad"),
            body: String::new(),
        };
        write_fixture(&entry);

        // Pre-fix state: a lossy row for the same file already in the cache.
        let lossy = bad_path.to_string_lossy().into_owned();
        upsert_stamp(&conn, &lossy, file_stamp(&bad_path)).unwrap();
        conn.execute(
            "INSERT INTO entries (id, path, title, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                SqlId(id),
                lossy.as_str(),
                "bad",
                sapphire_journal_api::time::format(entry.frontmatter.created_at),
                sapphire_journal_api::time::format(entry.frontmatter.updated_at),
            ],
        )
        .unwrap();

        sync_cache(&journal, &conn).unwrap();

        assert!(
            db_path(cache.path()).exists(),
            "the cache must live in the journal's own cache dir"
        );

        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM entries", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            n, 0,
            "the non-UTF-8 file must not be cached, and the stale lossy row purged"
        );
        let stamps: i64 = conn
            .query_row("SELECT COUNT(*) FROM files", [], |r| r.get(0))
            .unwrap();
        assert_eq!(stamps, 0, "no stamp for a path that was never cacheable");
    }
}
