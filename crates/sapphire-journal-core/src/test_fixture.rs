//! Shared fixtures for the crate's tests.
//!
//! The cache directory lives on the process-global [`crate::JOURNAL_CTX`], and
//! `AppContext::set_cache_dir` is first-writer-wins: the first call in a test
//! binary decides the cache dir for *every* test in that binary. Two tests
//! that each point it at their own `TempDir` therefore race — the second one's
//! dir is ignored, and when the first test finishes and drops its tempdir the
//! SQLite file the second one opened disappears under it (`disk I/O error`,
//! order-dependent, seen on one platform only).
//!
//! [`shared_cache_dir`] removes the race by giving the whole binary one cache
//! dir that is never dropped. Tests call it instead of `set_cache_dir` and
//! never call `set_cache_dir` themselves.
//!
//! Nothing here cleans up after itself, deliberately: a directory that is
//! removed at the end of a run is the thing that caused the race.

use std::path::PathBuf;
use std::sync::OnceLock;

/// One cache dir for the whole test binary, created on first use and leaked
/// so it outlives every test.
static SHARED: OnceLock<PathBuf> = OnceLock::new();

/// The process-global cache dir every test in this binary shares, and the
/// directory it points [`crate::JOURNAL_CTX`] at.
///
/// Idempotent: the first caller creates the directory and points the context
/// at it, later callers get the same path back.
pub fn shared_cache_dir() -> PathBuf {
    SHARED
        .get_or_init(|| {
            let dir = std::env::temp_dir().join(format!(
                "sapphire-journal-core-tests-{}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).expect("create the shared test cache dir");
            crate::JOURNAL_CTX.set_cache_dir(dir.clone());
            dir
        })
        .clone()
}

/// A scratch directory that outlives the caller, named after `tag`.
///
/// A `TempDir` is deleted on drop, which is what made one test's cache dir
/// vanish under another. Use this where a directory must survive the test that
/// created it; use `tempfile::tempdir` where cleanup is what you want.
///
/// The directory is created empty and is *not* reused between calls: a second
/// caller with the same tag gets a fresh one, so two tests in one run cannot
/// collide. Across runs the name can repeat (the pid is reused), and then
/// `Journal::init` fails loudly with `EntryAlreadyExists` rather than
/// silently sharing a root.
pub fn scratch_dir(tag: &str) -> PathBuf {
    static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "sapphire-journal-core-{tag}-{}-{seq}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create the scratch test dir");
    dir
}
