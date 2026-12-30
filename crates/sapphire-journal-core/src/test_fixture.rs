//! One cache directory per test binary, and a scratch root that outlives its
//! caller (#401).
//!
//! A [`Journal`](crate::journal::Journal) built with
//! [`from_root`](crate::journal::Journal::from_root) or
//! [`init`](crate::journal::Journal::init) resolves its cache directory from
//! the process-global [`JOURNAL_CTX`](crate::JOURNAL_CTX), and that context is
//! first-writer-wins: whichever test calls
//! [`set_cache_dir`](sapphire_workspace::AppContext::set_cache_dir) first sets
//! the cache for *every* test in the binary. Every test then opens its SQLite
//! under that one directory, and when the test that created it drops its
//! `TempDir` the directory vanishes underneath the others — a `disk I/O error`
//! that depends on test order.
//!
//! So no test in this crate calls `set_cache_dir`, and none builds a journal
//! through the resolving constructors. Instead:
//!
//! - [`shared_cache_dir`] gives the whole binary one cache root that is never
//!   dropped, so nothing can remove it mid-run.
//! - [`scratch_dir`] hands out a distinct directory under that root, for a
//!   journal root that must outlive its caller.
//! - [`scratch_journal`] returns a journal whose root *and* cache directory are
//!   both owned by the returned value, for the tests that watch the cache
//!   directory itself.
//!
//! Every helper hands back the `TempDir` it made. **Hold it for the duration of
//! the test**: dropping it removes a directory the journal still points at.

use std::path::Path;
use std::sync::OnceLock;

use tempfile::TempDir;

use crate::journal::Journal;

static SHARED_CACHE: OnceLock<TempDir> = OnceLock::new();

/// The cache root for this test binary, created on first use and never dropped.
///
/// First writer wins, which is what the process-global context does too — the
/// difference is that this one is never removed, so a journal built under it
/// keeps a directory that still exists when the test that made it ends.
pub fn shared_cache_dir() -> &'static Path {
    SHARED_CACHE
        .get_or_init(|| tempfile::tempdir().expect("failed to create the shared cache dir"))
        .path()
}

/// A scratch directory under the shared cache root, named `tag`.
///
/// Each call returns a distinct directory, so two tests that both ask for
/// "journal" do not end up sharing a SQLite file. The directory is removed when
/// the returned `TempDir` is dropped — hold it for the test's duration.
pub fn scratch_dir(tag: &str) -> TempDir {
    let dir = shared_cache_dir().join(tag);
    std::fs::create_dir_all(&dir).expect("failed to create the scratch dir");
    tempfile::TempDir::new_in(dir).expect("failed to create a scratch dir inside the shared root")
}

/// A journal in its own scratch root, with a cache directory it owns outright.
///
/// The cache directory sits beside the root rather than inside it, so a test
/// can tell the two apart, and neither is resolved from
/// [`JOURNAL_CTX`](crate::JOURNAL_CTX).
///
/// Returns `(journal, root, cache)`. Hold all three: `root` and `cache` are the
/// `TempDir`s that keep the directories alive.
pub fn scratch_journal(tag: &str) -> (Journal, TempDir, TempDir) {
    let root = scratch_dir(tag);
    let cache = scratch_dir(&format!("{tag}-cache"));
    let journal = Journal::init_with_cache_dir(root.path(), cache.path().to_path_buf())
        .expect("failed to init the scratch journal");
    assert_eq!(
        journal.cache_dir().expect("cache dir"),
        cache.path(),
        "the journal must use the cache dir it was given"
    );
    (journal, root, cache)
}
