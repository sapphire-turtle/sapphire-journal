//! Serialises tests that repoint the process-global [`crate::JOURNAL_CTX`].
//!
//! [`sapphire_workspace::AppContext::set_cache_dir`] is a process-global,
//! first-writer-wins write, so two tests running in parallel in the same
//! binary race over which scratch cache directory the context points at.
//! Whichever loses still opens its cache through the winner's path — and if
//! that test has already finished, its `TempDir` is gone and SQLite fails
//! with `SystemIoFailure` ("disk I/O error") rather than anything that names
//! the race.
//!
//! Taking this lock around the whole test makes the two deterministic. It is
//! a plain mutex, not a serial test harness: the tests still run in the same
//! binary, they just no longer overlap on the one piece of global state they
//! share.

use std::sync::{Mutex, MutexGuard, OnceLock};

/// The one lock every `set_cache_dir`-touching test takes.
static CTX_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

/// Guard held for the duration of a test that repoints [`crate::JOURNAL_CTX`].
///
/// Drop it last, after the test's own `TempDir`s, so the context cannot be
/// repointed while a cache is still open against the old path.
pub fn lock() -> MutexGuard<'static, ()> {
    CTX_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}
