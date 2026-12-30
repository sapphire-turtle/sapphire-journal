use std::path::{Path, PathBuf};

use grain_id::GrainId;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::{Error, Result};

const JOURNAL_DIR_NAME: &str = ".sapphire-journal";

/// A located journal — a directory tree that contains a `.sapphire-journal` directory.
#[derive(Debug, Clone)]
pub struct Journal {
    /// The directory that directly contains `.sapphire-journal/`.
    pub root: PathBuf,
    /// The machine-local cache directory for this journal, owned by this
    /// value rather than resolved from a process-global context. See
    /// [`Journal::cache_dir`].
    cache_dir: PathBuf,
}

impl Journal {
    /// Create a `Journal` from an explicit root path, resolving its cache
    /// directory from the platform cache root.
    ///
    /// The cache directory is `{cache_dir}/{uuid}/`, where `cache_dir` is the
    /// app cache root [`crate::JOURNAL_CTX`] resolves and `uuid` is derived
    /// from the canonicalized `root` — see
    /// [`cache_dir`](Self::cache_dir).
    ///
    /// Returns `Err(Error::JournalNotFound)` if `root` does not contain a `.sapphire-journal` directory.
    pub fn from_root(root: PathBuf) -> Result<Self> {
        Self::with_cache_dir(root.clone(), crate::JOURNAL_CTX.cache_dir_for(&root))
    }

    /// Create a `Journal` from an explicit root path and an explicit cache
    /// directory, bypassing the platform cache root.
    ///
    /// Returns `Err(Error::JournalNotFound)` if `root` does not contain a `.sapphire-journal` directory.
    ///
    /// Use this when the cache must live somewhere other than the platform's
    /// cache directory — a test's scratch dir, or a caller that has already
    /// resolved the root itself. [`from_root`](Self::from_root) is the same
    /// call with the cache directory resolved from
    /// [`crate::JOURNAL_CTX`].
    pub fn with_cache_dir(root: PathBuf, cache_dir: PathBuf) -> Result<Self> {
        if root.join(JOURNAL_DIR_NAME).is_dir() {
            Ok(Journal { root, cache_dir })
        } else {
            Err(Error::JournalNotFound)
        }
    }

    /// Path to the `.sapphire-journal` directory itself.
    /// Turn `root` into a journal: create it if need be, then its
    /// `.sapphire-journal/` with a default `config.toml`.
    ///
    /// The cache directory is resolved from the platform cache root, exactly
    /// as in [`from_root`](Self::from_root).
    ///
    /// Returns `Err(Error::EntryAlreadyExists)` if `root` is a journal already.
    pub fn init(root: &Path) -> Result<Self> {
        Self::init_with_cache_dir(root, crate::JOURNAL_CTX.cache_dir_for(root))
    }

    /// Turn `root` into a journal, placing its cache in `cache_dir` instead of
    /// the platform's cache root. See [`from_root`](Self::from_root) and
    /// [`with_cache_dir`](Self::with_cache_dir) for the same distinction at
    /// open time.
    ///
    /// Returns `Err(Error::EntryAlreadyExists)` if `root` is a journal already.
    pub fn init_with_cache_dir(root: &Path, cache_dir: PathBuf) -> Result<Self> {
        std::fs::create_dir_all(root)?;
        let journal_dir = root.join(JOURNAL_DIR_NAME);
        if journal_dir.exists() {
            return Err(Error::EntryAlreadyExists(journal_dir.display().to_string()));
        }
        std::fs::create_dir(&journal_dir)?;
        let config = toml::to_string_pretty(&JournalConfig::default())
            .map_err(|e| Error::InvalidConfig(e.to_string()))?;
        std::fs::write(journal_dir.join("config.toml"), config)?;
        // Ignore the cache directory (SQLite etc.) while keeping config.toml tracked.
        std::fs::write(journal_dir.join(".gitignore"), "cache/\n")?;
        Journal::with_cache_dir(root.to_path_buf(), cache_dir)
    }

    pub fn journal_dir(&self) -> PathBuf {
        self.root.join(JOURNAL_DIR_NAME)
    }

    /// Path to the directory that directly contains year subdirectories.
    ///
    /// Returns `root.join(entries_dir)` when `entries_dir` is configured in
    /// `.sapphire-journal/config.toml`, otherwise returns `root` itself.
    pub fn entries_root(&self) -> Result<PathBuf> {
        let config = self.config()?;
        Ok(match config.journal.entries_dir {
            Some(ref dir) if !dir.is_empty() => self.root.join(dir),
            _ => self.root.clone(),
        })
    }

    /// Read the journal config from `.sapphire-journal/config.toml`.
    /// Returns the default config if the file does not exist.
    pub fn config(&self) -> Result<JournalConfig> {
        let path = self.journal_dir().join("config.toml");
        if !path.exists() {
            return Ok(JournalConfig::default());
        }
        let contents = std::fs::read_to_string(&path)?;
        toml::from_str(&contents).map_err(|e| Error::InvalidConfig(e.to_string()))
    }

    /// Find a single `.md` entry file whose stem starts with `id_prefix`.
    ///
    /// Scans `self.root` and all direct year subdirectories.
    /// Returns `Err(EntryNotFound)` if nothing matches, or `Err(AmbiguousId)`
    /// if more than one file matches.
    pub fn find_entry_by_id(&self, id_prefix: &str) -> Result<PathBuf> {
        let mut matches = Vec::new();
        for dir in std::iter::once(self.entries_root()?).chain(self.year_subdirs()?) {
            let Ok(rd) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in rd.filter_map(|e| e.ok()) {
                let p = entry.path();
                if p.extension().and_then(|s| s.to_str()) == Some("md")
                    && p.file_stem()
                        .and_then(|s| s.to_str())
                        .is_some_and(|stem| stem.starts_with(id_prefix))
                {
                    matches.push(p);
                }
            }
        }

        match matches.len() {
            0 => Err(Error::EntryNotFound(id_prefix.to_owned())),
            1 => Ok(matches.remove(0)),
            n => Err(Error::AmbiguousId(id_prefix.to_owned(), n)),
        }
    }

    /// Collect all `.md` entry files in the journal: root + year subdirectories.
    pub fn collect_entries(&self) -> Result<Vec<PathBuf>> {
        let entries_root = self.entries_root()?;
        let mut paths = Vec::new();
        collect_md_in(&entries_root, &mut paths)?;
        for subdir in self.year_subdirs()? {
            collect_md_in(&subdir, &mut paths)?;
        }
        paths.sort();
        Ok(paths)
    }

    fn year_subdirs(&self) -> Result<Vec<PathBuf>> {
        let root = self.entries_root()?;
        let mut dirs = Vec::new();
        for entry in std::fs::read_dir(&root)?.filter_map(|e| e.ok()) {
            let p = entry.path();
            if p.is_dir()
                && let Some(name) = p.file_name().and_then(|n| n.to_str())
                && !name.starts_with('.')
                && name.chars().all(|c| c.is_ascii_digit())
            {
                dirs.push(p);
            }
        }
        Ok(dirs)
    }

    /// Return the stable journal ID, generating and persisting it if not yet set.
    #[allow(deprecated)] // id field is deprecated in config but still used at runtime
    pub fn journal_id(&self) -> Result<Uuid> {
        let config = self.config()?;
        if let Some(id) = config.journal.id {
            return Ok(id);
        }
        let id = Uuid::new_v4();
        self.save_journal_id(id)?;
        Ok(id)
    }

    #[allow(deprecated)]
    fn save_journal_id(&self, id: Uuid) -> Result<()> {
        let mut config = self.config()?;
        config.journal.id = Some(id);
        self.save_config(&config)
    }

    /// Path of the journal-level config, `.sapphire-journal/config.toml`.
    pub fn config_path(&self) -> PathBuf {
        self.journal_dir().join("config.toml")
    }

    /// Write `config` to `.sapphire-journal/config.toml`, keeping the tables
    /// other than `[journal]` it was read with.
    pub fn save_config(&self, config: &JournalConfig) -> Result<()> {
        let content =
            toml::to_string_pretty(config).map_err(|e| Error::InvalidConfig(e.to_string()))?;
        std::fs::write(self.config_path(), content)?;
        Ok(())
    }

    /// Machine-local cache directory for this journal.
    ///
    /// This is the directory the journal was constructed with, and nothing
    /// else: it is fixed at construction and never re-resolved. Which directory
    /// that is depends on the constructor —
    /// [`from_root`](Self::from_root) and [`init`](Self::init) resolve one from
    /// [`crate::JOURNAL_CTX`], [`with_cache_dir`](Self::with_cache_dir) and
    /// [`init_with_cache_dir`](Self::init_with_cache_dir) take it as given.
    ///
    /// For the resolving constructors the directory is `{cache_dir}/{uuid}/`,
    /// where `cache_dir` is `~/.cache/sapphire-journal` on Linux,
    /// `~/Library/Caches/sapphire-journal` on macOS, `%LOCALAPPDATA%/sapphire-journal`
    /// on Windows, or the platform-provided app cache directory on mobile. The
    /// directory name is a UUIDv8 derived from the MD5 hash of the journal's
    /// canonical absolute path (via [`sapphire_workspace::path_uuid`]), so two
    /// clones or mounts of the same journal at different paths on the same
    /// machine each get independent cache directories, avoiding conflicts.
    ///
    /// Either way the directory is intentionally outside the journal directory,
    /// so it is never synced by git, Syncthing, or Nextcloud.
    ///
    /// Individual cache files within this directory are named with their schema
    /// version (e.g. `cache_v2.db`) so that old data survives schema upgrades
    /// until explicitly removed with `sapphire-journal cache clean`.
    ///
    /// The `Result` is vestigial: resolution used to be able to fail (an
    /// uninitialised [`crate::JOURNAL_CTX`] panicked here), but that moved into
    /// the constructors, so this is infallible. It stays `Result` because
    /// [`Journal`] is a public type and the four call sites in `cache.rs`
    /// already handle it.
    pub fn cache_dir(&self) -> Result<PathBuf> {
        Ok(self.cache_dir.clone())
    }

    /// Path to the retrieve database (FTS + vector index) for this journal.
    ///
    /// Resolves to `{cache_dir}/retrieve.db`. The redb backend derives its own
    /// store directory (`retrieve.redb/`) from this path.
    pub fn retrieve_db_path(&self) -> Result<PathBuf> {
        Ok(self.cache_dir()?.join("retrieve.db"))
    }

    /// Path to the mtime change-detection store for this journal.
    ///
    /// The filename is versioned so an incompatible redb format bump orphans
    /// the old file rather than failing to open; the store is a rebuildable
    /// cache.
    pub fn track_db_path(&self) -> Result<PathBuf> {
        Ok(self.cache_dir()?.join("track_v1.redb"))
    }
}

fn collect_md_in(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Ok(());
    };
    for entry in rd.filter_map(|e| e.ok()) {
        let p = entry.path();
        if p.extension().and_then(|s| s.to_str()) == Some("md") {
            out.push(p);
        }
    }
    Ok(())
}

// ── config ────────────────────────────────────────────────────────────────────

/// Contents of `.sapphire-journal/config.toml`.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct JournalConfig {
    #[serde(default)]
    pub journal: JournalSection,

    /// The other tables of the marker's `config.toml`, kept as they are:
    /// sapphire-framework before 0.20 wrote its `[workspace]` registry into
    /// the same file.
    #[serde(flatten)]
    pub extra: IndexMap<String, toml::Value>,
}

#[allow(deprecated)]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JournalSection {
    /// **Deprecated.** ISO weeks (Monday start) are now always used.
    /// Kept for backward-compatible deserialization; ignored at runtime.
    #[deprecated(note = "ISO weeks (Monday start) are always used; this field is ignored")]
    #[serde(default, skip_serializing)]
    pub week_start: WeekStart,

    /// **Deprecated.** The cache ID is now derived from the journal root path hash.
    /// Kept for backward-compatible deserialization; ignored at runtime.
    #[deprecated(
        note = "cache ID is now derived from the journal root path; this field is ignored"
    )]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<Uuid>,

    /// What to do when two entries share the same title during cache sync.
    ///
    /// - `allow` (default): duplicates are silently permitted.
    /// - `warn`: a warning is printed to stderr but sync succeeds.
    /// - `error`: sync fails immediately with [`Error::DuplicateTitle`].
    #[serde(default)]
    pub duplicate_title: DuplicateTitlePolicy,

    /// Sub-directory (relative to the journal root) where year directories are
    /// created.  When unset, year directories are placed directly under the
    /// journal root.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entries_dir: Option<String>,

    /// Number of days after which an incomplete task is considered *stale* and
    /// excluded from default list/tree results. When unset, 30 is used.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stale_after_days: Option<u64>,

    /// Unknown fields preserved for round-trip compatibility.
    #[serde(flatten)]
    pub extra: IndexMap<String, toml::Value>,
}

#[allow(deprecated)]
impl Default for JournalSection {
    fn default() -> Self {
        JournalSection {
            week_start: WeekStart::Monday,
            id: None,
            duplicate_title: DuplicateTitlePolicy::default(),
            entries_dir: None,
            stale_after_days: None,
            extra: IndexMap::new(),
        }
    }
}

pub use sapphire_journal_api::DuplicateTitlePolicy;

/// **Deprecated.** ISO weeks (Monday start) are always used now.
/// Kept for backward-compatible deserialization of existing `config.toml` files.
#[deprecated(note = "ISO weeks (Monday start) are always used")]
#[allow(deprecated)]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum WeekStart {
    #[default]
    Monday,
    Sunday,
}

// ── filename helpers ──────────────────────────────────────────────────────────

/// Convert a title to a filename-safe slug.
///
/// Lowercases the string, replaces whitespace with `_`, and strips any
/// character that is not ASCII alphanumeric or `_`.
///
/// ```
/// # use sapphire_journal_core::journal::slugify;
/// assert_eq!(slugify("My Example Entry!"), "my_example_entry");
/// ```
pub fn slugify(title: &str) -> String {
    title
        .chars()
        .map(|c| match c {
            c if c.is_whitespace() => '_',
            c if c.is_ascii_uppercase() => c.to_ascii_lowercase(),
            c if c.is_ascii_alphanumeric() => c,
            '-' | '_' | '.' => c,
            c if !c.is_ascii() => c,
            _ => '_',
        })
        .collect::<String>()
        .split('_')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("_")
}

/// Build the canonical entry filename: `{id}_{slug}.md`.
///
/// If the slug is empty the filename is just `{id}.md`.
pub fn entry_filename(id: GrainId, title: &str) -> String {
    let slug = slugify(title);
    if slug.is_empty() {
        format!("{id}.md")
    } else {
        format!("{id}_{slug}.md")
    }
}

/// Generate a relative path for a new entry: `{year}/{id}_{slug}.md`.
///
/// The ID is based on the current Unix time (`GrainId::now_unix()`), so
/// filenames sort chronologically within a year directory.
///
/// Returns `(relative_path, id)` so the caller can embed the ID in frontmatter.
pub fn new_entry_path(title: &str) -> (PathBuf, GrainId) {
    let id = GrainId::now_unix();
    let year = sapphire_journal_api::time::local(jiff::Timestamp::now()).year();
    let path = PathBuf::from(year.to_string()).join(entry_filename(id, title));
    (path, id)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The cache directory a journal takes is the one it was given, and it is
    /// never re-resolved from the process-global context afterwards (#401).
    ///
    /// This is the invariant the whole `test_fixture` module exists to protect:
    /// a journal whose cache dir is re-resolved at open time would point at
    /// whatever directory the first test in the binary happened to install, and
    /// follow it when that test's `TempDir` went away.
    #[test]
    fn the_cache_dir_is_the_one_the_caller_gave() {
        let (journal, _root, cache) = crate::test_fixture::scratch_journal("cache-dir-fixed");
        assert_eq!(
            journal.cache_dir().unwrap(),
            cache.path(),
            "an explicit cache dir must survive to open time"
        );
        // Opening the cache creates the database in that directory and nowhere
        // else: a re-resolved dir would leave this one empty.
        let conn = crate::cache::open_cache(&journal).unwrap();
        let db = crate::cache::db_path(cache.path());
        assert!(db.exists(), "the cache file must be at {}", db.display());
        let info = crate::cache::cache_info(&journal, &conn).unwrap();
        assert_eq!(info.db_path, db);
    }

    #[test]
    fn slugify_basic() {
        assert_eq!(slugify("My Example Entry"), "my_example_entry");
    }

    #[test]
    fn slugify_preserves_hyphens() {
        assert_eq!(slugify("2026-03-17"), "2026-03-17");
    }

    #[test]
    fn slugify_preserves_japanese() {
        assert_eq!(slugify("日本語タイトル"), "日本語タイトル");
    }

    #[test]
    fn slugify_japanese_with_spaces() {
        assert_eq!(slugify("今日の メモ"), "今日の_メモ");
    }

    #[test]
    fn slugify_replaces_special_chars() {
        assert_eq!(slugify("Hello, World! (2026)"), "hello_world_2026");
        assert_eq!(slugify("a/b:c*d"), "a_b_c_d");
    }

    #[test]
    fn slugify_trims_underscores() {
        assert_eq!(slugify("  leading"), "leading");
    }
}
