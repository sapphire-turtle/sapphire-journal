//! The journal's methods on its app server: what the MCP tools call.
//!
//! Every tool reaches the journal the way the framework's own tools reach the
//! workspace — over the app server's IPC, as `sapphire-journal.<tool>` — so one
//! implementation serves the `mcp` subcommand (stdio, dialling the running
//! server) and `/mcp` on the server's HTTP listener alike. [`register`] adds
//! the methods to the server's router; [`crate::tools`] is the other end.
//!
//! The same methods serve the CLI and the desktop app: the app server is the
//! only process that reads or writes the journal's files and its entry cache,
//! and every other process asks it. Some methods exist for those clients only
//! (`entry_get`, `entry_save`, `config_*`, …) and have no MCP tool.
//!
//! [`JournalMethods`] is the journal side of one call: an
//! `Arc<Mutex<JournalState>>`, and a function per method returning text — the
//! message an agent or a person reads, or JSON for a client to parse.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use sapphire_framework::ipc::{RequestCtx, Router, RpcError};
use sapphire_journal_api::{
    self as api, ConfigSetParams, EmptyParams, EntryCheckParams, EntryFixParams, EntryGetParams,
    EntryListParams, EntryModifyParams, EntryNewParams, EntryPrepareParams, EntryRemoveParams,
    EntryResolveParams, EntrySaveParams, EntryShowParams, EntryTreeParams, JournalSettings,
};
use sapphire_journal_core::{
    JournalState, cache,
    entry::Value,
    journal::Journal,
    ops::{self, EntryFields, EntryListItem, UpdateOption},
    parser::read_entry,
    text_input::{fields as core_fields, filter as core_filter},
    user_config::UserConfig,
};
use serde::de::DeserializeOwned;

/// Called after a method writes to the journal, on the blocking thread the
/// method ran on. The argument is the paths affected.
///
/// **One call is one batch.** A rename reports the old and new path in the
/// same call; notifying separately would let a syncing receiver briefly lose
/// the entry.
pub type WriteObserver = Arc<dyn Fn(&[PathBuf]) + Send + Sync>;

/// Where a call finds its journal: asked once per call.
///
/// The app server's journal is whatever workspace it has selected, which
/// `workspace select` can change underneath it; an error refuses the call.
pub type StateSource = Arc<dyn Fn() -> std::io::Result<Arc<Mutex<JournalState>>> + Send + Sync>;

/// Add the journal's methods to the app server's `router`, each resolving the
/// journal through `source` when it is called, and reporting the paths a
/// write touched to `on_write`.
pub fn register(router: Router, source: StateSource, on_write: Option<WriteObserver>) -> Router {
    let methods = Methods { source, on_write };
    let router = route(
        router,
        api::ENTRY_LIST,
        &methods,
        JournalMethods::entry_list,
    );
    let router = route(
        router,
        api::ENTRY_TREE,
        &methods,
        JournalMethods::entry_tree,
    );
    let router = route(
        router,
        api::ENTRY_SHOW,
        &methods,
        JournalMethods::entry_show,
    );
    let router = route(router, api::ENTRY_NEW, &methods, JournalMethods::entry_new);
    let router = route(
        router,
        api::ENTRY_MODIFY,
        &methods,
        JournalMethods::entry_modify,
    );
    let router = route(
        router,
        api::ENTRY_CHECK,
        &methods,
        JournalMethods::entry_check,
    );
    let router = route(router, api::ENTRY_FIX, &methods, JournalMethods::entry_fix);
    let router = route(
        router,
        api::ENTRY_REMOVE,
        &methods,
        JournalMethods::entry_remove,
    );
    let router = route(
        router,
        api::CACHE_INFO,
        &methods,
        JournalMethods::cache_info,
    );
    let router = route(
        router,
        api::CACHE_SYNC,
        &methods,
        JournalMethods::cache_sync,
    );
    let router = route(
        router,
        api::CACHE_REBUILD,
        &methods,
        JournalMethods::cache_rebuild,
    );
    let router = route(router, api::ENTRY_GET, &methods, JournalMethods::entry_get);
    let router = route(
        router,
        api::ENTRY_RESOLVE,
        &methods,
        JournalMethods::entry_resolve,
    );
    let router = route(
        router,
        api::ENTRY_PREPARE,
        &methods,
        JournalMethods::entry_prepare,
    );
    let router = route(
        router,
        api::ENTRY_SAVE,
        &methods,
        JournalMethods::entry_save,
    );
    let router = route(
        router,
        api::CACHE_CLEAN,
        &methods,
        JournalMethods::cache_clean,
    );
    let router = route(
        router,
        api::CONFIG_SHOW,
        &methods,
        JournalMethods::config_show,
    );
    let router = route(
        router,
        api::CONFIG_GET,
        &methods,
        JournalMethods::config_get,
    );
    route(
        router,
        api::CONFIG_SET,
        &methods,
        JournalMethods::config_set,
    )
}

/// What every registered method shares.
#[derive(Clone)]
struct Methods {
    source: StateSource,
    on_write: Option<WriteObserver>,
}

impl Methods {
    fn resolve(&self) -> std::io::Result<JournalMethods> {
        let methods = JournalMethods::from_shared((self.source)()?);
        Ok(match &self.on_write {
            Some(observer) => methods.with_write_observer(Arc::clone(observer)),
            None => methods,
        })
    }
}

/// Register one method: parse its parameters, then run `method` against the
/// current journal on the blocking pool — the journal is files, SQLite and a
/// std mutex.
///
/// The method's text is the result; its error text is the RPC error's message,
/// which the tool hands to the agent as it is.
fn route<P>(
    router: Router,
    name: &str,
    methods: &Methods,
    method: fn(&JournalMethods, P) -> Result<String, String>,
) -> Router
where
    P: DeserializeOwned + Send + 'static,
{
    let methods = methods.clone();
    router.method(name, move |ctx: RequestCtx| {
        let methods = methods.clone();
        async move {
            let params: P = serde_json::from_value(ctx.params)
                .map_err(|e| RpcError::invalid_params(e.to_string()))?;
            let text = tokio::task::spawn_blocking(move || {
                let journal = methods.resolve().map_err(|e| e.to_string())?;
                method(&journal, params)
            })
            .await
            .map_err(|e| RpcError::internal(format!("the journal method panicked: {e}")))?
            .map_err(RpcError::internal)?;
            Ok(serde_json::Value::String(text))
        }
    })
}

#[derive(Clone)]
pub struct JournalMethods {
    /// Cached journal, shared across calls.
    state: Arc<Mutex<JournalState>>,
    write_observer: Option<WriteObserver>,
}

impl std::fmt::Debug for JournalMethods {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JournalMethods").finish_non_exhaustive()
    }
}

impl JournalMethods {
    pub fn new(state: JournalState) -> Self {
        Self::from_shared(Arc::new(Mutex::new(state)))
    }

    /// Build over an existing state handle: every call on the server shares
    /// one journal.
    pub fn from_shared(state: Arc<Mutex<JournalState>>) -> Self {
        Self {
            state,
            write_observer: None,
        }
    }

    pub fn shared_state(&self) -> Arc<Mutex<JournalState>> {
        Arc::clone(&self.state)
    }

    /// Set where post-write notifications go.
    pub fn with_write_observer(mut self, observer: WriteObserver) -> Self {
        self.write_observer = Some(observer);
        self
    }

    /// The observer, when the router was registered with one.
    fn observer(&self) -> Option<&ops::WriteObserver> {
        self.write_observer.as_ref()
    }

    /// Take the journal lock, recovering it if an earlier panic poisoned it.
    ///
    /// `.lock().unwrap()` would turn one panic anywhere under this mutex into
    /// a permanently dead server: every later call would panic on the poison
    /// rather than on anything wrong with the journal. And `JournalState`'s
    /// invariants do not actually depend on the previous holder finishing —
    /// SQLite connections are opened per operation (`open_conn`), and
    /// `sync_cache` runs inside a transaction that rolls back if it is
    /// interrupted. So we say so once and carry on.
    fn lock_state(&self) -> std::sync::MutexGuard<'_, JournalState> {
        if self.state.is_poisoned() {
            tracing::warn!(
                "journal state mutex was poisoned by an earlier panic; recovering it rather \
                 than failing every call for the rest of the process"
            );
        }
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn with_state<F, T>(&self, f: F) -> anyhow::Result<T>
    where
        F: FnOnce(&JournalState) -> anyhow::Result<T>,
    {
        let guard = self.lock_state();
        f(&guard)
    }
}

// ── helpers for parameter parsing ─────────────────────────────────────────────

#[allow(clippy::too_many_arguments)]
fn parse_entry_fields(
    slug: Option<String>,
    tags: Option<String>,
    task_due: Option<&str>,
    task_status: Option<String>,
    task_started_at: Option<&str>,
    task_closed_at: Option<&str>,
    event_start: Option<&str>,
    event_end: Option<&str>,
    hidden: Option<bool>,
) -> anyhow::Result<EntryFields> {
    use core_fields::{parse_optional_date_or_time, parse_optional_datetime, parse_tags_csv};
    Ok(EntryFields {
        title: None,
        body: None,
        parent: UpdateOption::Unchanged,
        slug,
        tags: parse_tags_csv(tags.as_deref()),
        task_due: parse_optional_date_or_time(task_due)?,
        task_status,
        task_started_at: parse_optional_datetime(task_started_at)?,
        task_closed_at: parse_optional_datetime(task_closed_at)?,
        event_start: parse_optional_date_or_time(event_start)?,
        event_end: parse_optional_date_or_time(event_end)?,
        hidden,
    })
}

fn filter_inputs(p: &EntryListParams) -> core_filter::FilterInputs<'_> {
    core_filter::FilterInputs {
        period: p.period.as_deref(),
        active: p.active.unwrap_or(false),
        task_overdue: p.task_overdue.unwrap_or(false),
        task_due: p.task_due.unwrap_or(false),
        task_in_progress: p.task_in_progress.unwrap_or(false),
        task_unstarted: p.task_unstarted.unwrap_or(false),
        event_span: p.event_span.unwrap_or(false),
        created_at: p.created_at.unwrap_or(false),
        updated_at: p.updated_at.unwrap_or(false),
        task_status: p.task_status.as_deref().unwrap_or(&[]),
        tags: p.tags.as_deref().unwrap_or(&[]),
        sort_by: p.sort_by.as_deref(),
        sort_order: p.sort_order.as_deref(),
        include_stale: p.include_stale.unwrap_or(false),
        include_hidden: p.include_hidden.unwrap_or(false),
    }
}

// ── method implementations ────────────────────────────────────────────────────

impl JournalMethods {
    pub fn entry_list(&self, p: EntryListParams) -> Result<String, String> {
        (|| -> anyhow::Result<String> {
            let filter = core_filter::build_filter(filter_inputs(&p))?;
            let has_filter = filter.has_any_filter();
            let entries = self.with_state(|s| ops::list_entries(s, &filter).map_err(Into::into))?;
            let records: Vec<EntryListItem> = entries
                .iter()
                .map(|(entry, match_flags)| EntryListItem {
                    entry: entry.clone(),
                    match_flags: if has_filter {
                        Some(match_flags.clone())
                    } else {
                        None
                    },
                })
                .collect();
            Ok(serde_json::to_string_pretty(&records)?)
        })()
        .map_err(|e| e.to_string())
    }

    pub fn entry_tree(&self, p: EntryTreeParams) -> Result<String, String> {
        (|| -> anyhow::Result<String> {
            let filter = core_filter::build_filter(filter_inputs(&p))?;
            let entries = self.with_state(|s| {
                let entries = ops::list_entries(s, &filter)?;
                // Keep a match's ancestors, flagged `parent_of_match`, so the
                // tree still shows where it sits.
                Ok(if filter.has_any_filter() {
                    ops::fill_ancestor_entries(entries, s)?
                } else {
                    entries
                })
            })?;
            let roots = ops::build_entry_tree(entries);
            Ok(serde_json::to_string_pretty(&roots)?)
        })()
        .map_err(|e| e.to_string())
    }

    pub fn entry_show(&self, p: EntryShowParams) -> Result<String, String> {
        (|| -> anyhow::Result<String> {
            let path = self.with_state(|s| {
                let conn = s.open_conn()?;
                ops::resolve_entry(&p.entry, &conn).map_err(Into::into)
            })?;
            let entry = read_entry(&path)?;
            let fm = &entry.frontmatter;

            let mut out = format!("# {}\n", entry.title());
            out.push_str(&format!(
                "created:  {}\n",
                sapphire_journal_api::time::format(fm.created_at)
            ));
            out.push_str(&format!(
                "updated:  {}\n",
                sapphire_journal_api::time::format(fm.updated_at)
            ));
            if !fm.tags.is_empty() {
                out.push_str(&format!("tags:     {}\n", fm.tags.join(", ")));
            }
            if let Some(task) = &fm.task {
                let status = task.status.as_str();
                match task.due {
                    Some(d) => out.push_str(&format!("task:     {status} (due {d})\n")),
                    None => out.push_str(&format!("task:     {status}\n")),
                }
                if let Some(ca) = task.closed_at {
                    out.push_str(&format!(
                        "closed:   {}\n",
                        sapphire_journal_api::time::format(ca)
                    ));
                }
            }
            if let Some(event) = &fm.event {
                out.push_str(&format!("event:    {} – {}\n", event.start, event.end));
            }
            out.push('\n');
            out.push_str(&entry.body);
            Ok(out)
        })()
        .map_err(|e| e.to_string())
    }

    pub fn entry_new(&self, p: EntryNewParams) -> Result<String, String> {
        (|| -> anyhow::Result<String> {
            let fields = parse_entry_fields(
                p.slug,
                p.tags,
                p.task_due.as_deref(),
                p.task_status,
                p.task_started_at.as_deref(),
                p.task_closed_at.as_deref(),
                p.event_start.as_deref(),
                p.event_end.as_deref(),
                p.hidden,
            )?;
            let fields = EntryFields {
                title: p.title,
                body: p.body,
                parent: match p.parent {
                    Some(r) => UpdateOption::Set(r),
                    None => UpdateOption::Unchanged,
                },
                ..fields
            };
            let dest = self.with_state(|s| {
                s.sync()?;
                // The core path notifies through the observer (#326).
                let dest = ops::create_entry(s, fields, self.observer())?;
                match s.open_conn() {
                    Ok(conn) => cache::warn_upsert(&conn, &dest),
                    Err(e) => cache::warn_conn_open("entry_new", e),
                }
                Ok(dest)
            })?;
            Ok(format!("created: {}", dest.display()))
        })()
        .map_err(|e| e.to_string())
    }

    pub fn entry_modify(&self, p: EntryModifyParams) -> Result<String, String> {
        (|| -> anyhow::Result<String> {
            // Two kinds of string field, two kinds of emptiness:
            //
            // - `tags` is the documented *clear* signal — "pass empty string
            //   to clear all tags" (params.rs) — so a present-but-empty
            //   `tags` counts as an update. `tags: None` stays "leave
            //   untouched".
            // - The date/time fields map an empty or whitespace-only string
            //   to `None` in the parsers (fields.rs): `""` names nothing, so
            //   it is not an update. `entry_modify { task_due: "" }` is the
            //   empty update the check below refuses. (`title`, `body`,
            //   `slug` and `task_status` are free-form and gate on presence
            //   alone — an empty one writes through.)
            //
            // The `named` predicate below mirrors the parsers' empty rule
            // character for character; the gate and the parsers must stay in
            // step, or a call passes the gate and writes nothing — the bug
            // this gate shape was chosen to prevent. `datetime_helpers_agree_on_empty_strings`
            // pins the parsers' rules; `an_empty_tags_string_clears_but_empty_date_fields_name_nothing`
            // pins this gate against them.
            let named = |v: &Option<String>| v.as_deref().is_some_and(|s| !s.trim().is_empty());
            if p.title.is_none()
                && p.body.is_none()
                && p.slug.is_none()
                && p.tags.is_none()
                && !named(&p.task_due)
                && p.task_status.is_none()
                && !named(&p.task_started_at)
                && !named(&p.task_closed_at)
                && !named(&p.event_start)
                && !named(&p.event_end)
                && p.hidden.is_none()
                && p.parent.is_unchanged()
            {
                anyhow::bail!("nothing to update — specify at least one field");
            }

            let fields = parse_entry_fields(
                p.slug,
                p.tags,
                p.task_due.as_deref(),
                p.task_status,
                p.task_started_at.as_deref(),
                p.task_closed_at.as_deref(),
                p.event_start.as_deref(),
                p.event_end.as_deref(),
                p.hidden,
            )?;
            let fields = EntryFields {
                title: p.title,
                body: p.body,
                parent: p.parent,
                ..fields
            };
            let msg = self.with_state(|s| {
                s.sync()?;
                let conn = s.open_conn()?;
                let path = ops::resolve_entry(&p.entry, &conn)?;
                // update_entry notifies through the observer itself: a modify
                // that changes nothing writes no file and must not re-mark
                // the entry for sync (#326).
                let renamed = ops::update_entry(&path, &conn, fields, self.observer())?;
                let msg = match &renamed {
                    Some((new_path, _written)) => {
                        cache::warn_upsert(&conn, new_path);
                        // update_entry notified through the observer (old →
                        // new); the row is refreshed with the new path.
                        format!("updated and renamed: {}", new_path.display())
                    }
                    None => {
                        // The file was written only if the modify changed
                        // something; the row is refreshed either way (the
                        // file may have been edited outside the server).
                        cache::warn_upsert(&conn, &path);
                        format!("updated: {}", path.display())
                    }
                };
                Ok(msg)
            })?;
            Ok(msg)
        })()
        .map_err(|e| e.to_string())
    }

    pub fn entry_check(&self, p: EntryCheckParams) -> Result<String, String> {
        (|| -> anyhow::Result<String> {
            let path = self.with_state(|s| {
                let conn = s.open_conn()?;
                ops::resolve_entry(&p.entry, &conn).map_err(Into::into)
            })?;
            let issues = ops::check_entry(&path)?;
            if issues.is_empty() {
                Ok(format!("ok: {}", path.display()))
            } else {
                let lines: Vec<String> = issues
                    .iter()
                    .map(|i| format!("{}: {}", path.display(), i.as_str()))
                    .collect();
                Ok(lines.join("\n"))
            }
        })()
        .map_err(|e| e.to_string())
    }

    pub fn entry_fix(&self, p: EntryFixParams) -> Result<String, String> {
        (|| -> anyhow::Result<String> {
            let (path, renamed) = self.with_state(|s| {
                let conn = s.open_conn()?;
                let path = ops::resolve_entry(&p.entry, &conn)?;
                let (new_path, (_written, _fixed)) = ops::fix_entry(&path, self.observer())?;
                // The file may have been edited outside the server (`entry
                // edit` runs the user's editor on it): refresh its row either way.
                cache::warn_upsert(&conn, new_path.as_deref().unwrap_or(&path));
                Ok((path, new_path))
            })?;
            match renamed {
                Some(new_path) => {
                    // fix_entry notified through its observer: the write (if
                    // any) and the rename path.
                    Ok(format!(
                        "renamed: {} → {}",
                        path.file_name().unwrap_or_default().to_string_lossy(),
                        new_path.file_name().unwrap_or_default().to_string_lossy(),
                    ))
                }
                None => Ok(format!("ok: {} (already correct)", path.display())),
            }
        })()
        .map_err(|e| e.to_string())
    }

    pub fn entry_remove(&self, p: EntryRemoveParams) -> Result<String, String> {
        (|| -> anyhow::Result<String> {
            let path = self.with_state(|s| {
                s.sync()?;
                let conn = s.open_conn()?;
                let path = ops::resolve_entry(&p.entry, &conn)?;
                // The core path notifies through the observer (#326).
                ops::remove_entry(&path, self.observer())?;
                cache::warn_remove(&conn, &path);
                Ok(path)
            })?;
            Ok(format!("removed: {}", path.display()))
        })()
        .map_err(|e| e.to_string())
    }

    pub fn cache_info(&self, _: EmptyParams) -> Result<String, String> {
        self.with_state(|s| {
                let info = s.cache_info()?;
                Ok(format!(
                    "path: {}\nschema version: v{} (app: v{})\nfiles tracked: {}\nentries: {}\nunique tags: {}",
                    info.db_path.display(),
                    info.schema_version,
                    cache::SCHEMA_VERSION,
                    info.file_count,
                    info.entry_count,
                    info.unique_tag_count,
                ))
            })
        .map_err(|e| e.to_string())
    }

    pub fn cache_sync(&self, _: EmptyParams) -> Result<String, String> {
        self.with_state(|s| {
            s.sync()?;
            let info = s.cache_info()?;
            Ok(format!("synced: {} entries", info.entry_count))
        })
        .map_err(|e| e.to_string())
    }

    pub fn cache_rebuild(&self, _: EmptyParams) -> Result<String, String> {
        (|| -> anyhow::Result<String> {
            let mut guard = self.lock_state();
            // Rebuild the cache file the live state actually uses. Resolving
            // from `JOURNAL_CTX` here would rebuild a different file the moment
            // the state was opened with an explicit cache dir (#407).
            let journal =
                Journal::with_cache_dir(guard.journal.root.clone(), guard.journal.cache_dir()?)?;
            let state = JournalState::rebuild(journal)?;
            state.sync()?;
            let info = state.cache_info()?;
            *guard = state;
            Ok(format!("rebuilt: {} entries indexed", info.entry_count))
        })()
        .map_err(|e| e.to_string())
    }
}

// ── methods for the CLI and the desktop app ───────────────────────────────────

impl JournalMethods {
    /// The whole entry — path, frontmatter and body — as JSON.
    pub fn entry_get(&self, p: EntryGetParams) -> Result<String, String> {
        (|| -> anyhow::Result<String> {
            let path = self.with_state(|s| {
                let conn = s.open_conn()?;
                ops::resolve_entry(&p.entry, &conn).map_err(Into::into)
            })?;
            Ok(serde_json::to_string(&read_entry(&path)?)?)
        })()
        .map_err(|e| e.to_string())
    }

    /// The entry's path.
    pub fn entry_resolve(&self, p: EntryResolveParams) -> Result<String, String> {
        (|| -> anyhow::Result<String> {
            let path = self.with_state(|s| {
                s.sync()?;
                let conn = s.open_conn()?;
                ops::resolve_entry(&p.entry, &conn).map_err(Into::into)
            })?;
            Ok(path.display().to_string())
        })()
        .map_err(|e| e.to_string())
    }

    /// Create an empty entry for an editor to fill in, and return its path.
    pub fn entry_prepare(&self, p: EntryPrepareParams) -> Result<String, String> {
        (|| -> anyhow::Result<String> {
            let path = self.with_state(|s| {
                let parent = match &p.parent {
                    Some(parent) => {
                        s.sync()?;
                        let conn = s.open_conn()?;
                        ops::resolve_parent_id(&conn, Some(parent))?
                    }
                    None => None,
                };
                let path = ops::prepare_new_entry(&s.journal, parent, self.observer())?;
                match s.open_conn() {
                    Ok(conn) => cache::warn_upsert(&conn, &path),
                    Err(e) => cache::warn_conn_open("entry_prepare", e),
                }
                Ok(path)
            })?;
            Ok(path.display().to_string())
        })()
        .map_err(|e| e.to_string())
    }

    /// Write a whole entry back, normalize it (`entry_fix`), and return its
    /// path, which the normalization may have changed.
    pub fn entry_save(&self, p: EntrySaveParams<Value>) -> Result<String, String> {
        (|| -> anyhow::Result<String> {
            let mut entry = p.entry;
            let final_path = self.with_state(|s| {
                ensure_inside(&s.journal, &entry.path)?;
                let written = ops::write_entry_checked(&mut entry)?;
                // The observer rides on the fix: every notification comes
                // from a write or a rename that actually landed. A save
                // whose content was already on disk and whose fix had
                // nothing to sync is a no-op that notifies nothing (#326).
                let (final_path_opt, _) = ops::fix_entry(&entry.path, self.observer())?;
                let final_path = final_path_opt.unwrap_or_else(|| entry.path.clone());
                let _ = written;
                // The observer notifies the search index, not the SQLite
                // cache, so this path warms it itself — and a save that
                // renamed the file leaves the old path's row to drop too.
                match s.open_conn() {
                    Ok(conn) => {
                        cache::warn_upsert(&conn, &final_path);
                        if final_path != entry.path {
                            cache::warn_remove(&conn, &entry.path);
                        }
                    }
                    Err(e) => cache::warn_conn_open("entry_save", e),
                }
                Ok(final_path)
            })?;
            Ok(final_path.display().to_string())
        })()
        .map_err(|e| e.to_string())
    }

    /// Remove the cache files older versions left behind.
    pub fn cache_clean(&self, _: EmptyParams) -> Result<String, String> {
        (|| -> anyhow::Result<String> {
            let removed = self.with_state(|s| Ok(cache::clean_stale_files(&s.journal)?))?;
            if removed.is_empty() {
                return Ok("nothing to clean".to_owned());
            }
            Ok(removed
                .iter()
                .map(|(path, size)| format!("removed: {} ({})", path.display(), human_size(*size)))
                .collect::<Vec<_>>()
                .join("\n"))
        })()
        .map_err(|e| e.to_string())
    }

    /// The user config and the journal config, as their files hold them.
    pub fn config_show(&self, _: EmptyParams) -> Result<String, String> {
        (|| -> anyhow::Result<String> {
            let journal_config = self.with_state(|s| Ok(s.journal.config_path()))?;
            let mut out = String::new();
            for (heading, path) in [
                ("user config", UserConfig::path()),
                ("journal config", journal_config),
            ] {
                out.push_str(&format!("## {heading}\npath: {}\n", path.display()));
                match std::fs::read_to_string(&path) {
                    Ok(raw) => out.push_str(raw.trim_end()),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        out.push_str("(file not found — using defaults)")
                    }
                    Err(e) => return Err(e.into()),
                }
                out.push_str("\n\n");
            }
            Ok(out.trim_end().to_owned())
        })()
        .map_err(|e| e.to_string())
    }

    /// [`JournalSettings`] as JSON.
    pub fn config_get(&self, _: EmptyParams) -> Result<String, String> {
        (|| -> anyhow::Result<String> {
            let settings = self.with_state(|s| settings_of(&s.journal))?;
            Ok(serde_json::to_string(&settings)?)
        })()
        .map_err(|e| e.to_string())
    }

    /// Change [`JournalSettings`]; returns them as they are now, as JSON. A
    /// new `sync_interval_minutes` applies when the server next starts.
    pub fn config_set(&self, p: ConfigSetParams) -> Result<String, String> {
        (|| -> anyhow::Result<String> {
            let settings = self.with_state(|s| {
                if let Some(minutes) = p.sync_interval_minutes {
                    let mut user = UserConfig::load()?;
                    user.sync_interval_minutes = Some(minutes);
                    user.save()?;
                }
                if p.duplicate_title.is_some() || !p.entries_dir.is_unchanged() {
                    let mut config = s.journal.config()?;
                    if let Some(policy) = p.duplicate_title {
                        config.journal.duplicate_title = policy;
                    }
                    match p.entries_dir {
                        UpdateOption::Set(dir) => config.journal.entries_dir = Some(dir),
                        UpdateOption::Clear => config.journal.entries_dir = None,
                        UpdateOption::Unchanged => {}
                    }
                    s.journal.save_config(&config)?;
                }
                settings_of(&s.journal)
            })?;
            Ok(serde_json::to_string(&settings)?)
        })()
        .map_err(|e| e.to_string())
    }
}

fn settings_of(journal: &Journal) -> anyhow::Result<JournalSettings> {
    let config = journal.config()?;
    Ok(JournalSettings {
        root: journal.root.clone(),
        sync_interval_minutes: UserConfig::load()?.sync_interval_minutes,
        duplicate_title: config.journal.duplicate_title,
        entries_dir: config.journal.entries_dir,
    })
}

/// Refuse a path outside the journal, or one that is not an existing file: a
/// client hands `entry_save` the path `entry_get` gave it, and nothing else.
fn ensure_inside(journal: &Journal, path: &std::path::Path) -> anyhow::Result<()> {
    let root = journal.root.canonicalize()?;
    let file = path
        .canonicalize()
        .map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
    if !file.is_file() || !file.starts_with(&root) {
        anyhow::bail!("{} is not an entry of this journal", path.display());
    }
    Ok(())
}

fn human_size(bytes: u64) -> String {
    if bytes >= 1_073_741_824 {
        format!("{:.1} GB", bytes as f64 / 1_073_741_824.0)
    } else if bytes >= 1_048_576 {
        format!("{:.1} MB", bytes as f64 / 1_048_576.0)
    } else if bytes >= 1_024 {
        format!("{:.1} KB", bytes as f64 / 1_024.0)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sapphire_journal_api::{Entry, EntryRef, EntrySaveParams, time};
    use sapphire_journal_core::journal::entry_filename;

    /// A throwaway journal under a fresh `TempDir`, and methods over it. Each
    /// test gets its own cache dir as well as its own journal, so the tests in
    /// this binary cannot share one SQLite file (#401's race, at the method
    /// layer).
    ///
    /// Both `TempDir`s are returned and must be held for the test's duration:
    /// dropping either removes a directory the open journal state points at —
    /// the journal dir, or the cache dir whose SQLite the state keeps open.
    pub(super) fn test_methods() -> (tempfile::TempDir, tempfile::TempDir, JournalMethods) {
        let dir = tempfile::tempdir().expect("failed to create temp dir");
        let cache = tempfile::tempdir().expect("failed to create temp cache dir");
        let journal = Journal::init_with_cache_dir(dir.path(), cache.path().to_path_buf())
            .expect("failed to init test journal");
        let state = JournalState::open(journal).expect("failed to open test journal");
        (dir, cache, JournalMethods::new(state))
    }

    // Every observer test below calls an actual method, so the
    // create/update/fix/remove call sites are the things under test.

    pub(super) fn new_params(title: &str) -> EntryNewParams {
        EntryNewParams {
            title: Some(title.to_owned()),
            ..Default::default()
        }
    }

    /// `entry_new`'s response is `"created: {path}"`; pull the path back out
    /// so the test can hand it to a follow-up `entry_modify`/`entry_remove`
    /// call and compare it against what the observer received.
    fn path_from_created_message(msg: &str) -> PathBuf {
        PathBuf::from(
            msg.strip_prefix("created: ")
                .unwrap_or_else(|| panic!("unexpected entry_new response: {msg}")),
        )
    }

    fn observer() -> (WriteObserver, Arc<Mutex<Vec<Vec<PathBuf>>>>) {
        let observed: Arc<Mutex<Vec<Vec<PathBuf>>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&observed);
        (
            Arc::new(move |paths: &[PathBuf]| sink.lock().unwrap().push(paths.to_vec())),
            observed,
        )
    }

    /// The parameters survive the trip the tools send them on: serialized by
    /// the tool, deserialized by the method. `parent` in particular has three
    /// states, and "unchanged" is the absence of the field.
    #[test]
    fn modify_params_round_trip_all_three_parent_states() {
        let entry = EntryRef::Title("t".to_owned());
        let unchanged = serde_json::to_value(EntryModifyParams::of(entry.clone())).unwrap();
        assert!(unchanged.get("parent").is_none(), "{unchanged}");
        let back: EntryModifyParams = serde_json::from_value(unchanged).unwrap();
        assert!(back.parent.is_unchanged());

        let mut clear = EntryModifyParams::of(entry.clone());
        clear.parent = UpdateOption::Clear;
        let back: EntryModifyParams =
            serde_json::from_value(serde_json::to_value(clear).unwrap()).unwrap();
        assert!(matches!(back.parent, UpdateOption::Clear));

        let mut set = EntryModifyParams::of(entry);
        set.parent = UpdateOption::Set(EntryRef::Title("p".to_owned()));
        let back: EntryModifyParams =
            serde_json::from_value(serde_json::to_value(set).unwrap()).unwrap();
        assert!(matches!(back.parent, UpdateOption::Set(EntryRef::Title(t)) if t == "p"));
    }

    /// The MCP path parses the same date shapes the CLI does: a bare date stays a
    /// date, a date with a time becomes a moment, and a malformed value is an
    /// error rather than a silently dropped field.
    #[test]
    fn entry_new_parses_date_shapes_and_rejects_a_malformed_one() {
        let (_dir, _cache, methods) = test_methods();

        let created = methods
            .entry_new(EntryNewParams {
                title: Some("d".to_owned()),
                task_due: Some("2026-11-08".to_owned()),
                event_start: Some("2026-11-08T09:00".to_owned()),
                ..Default::default()
            })
            .expect("entry_new with valid dates");
        let path = path_from_created_message(&created);

        let json = methods
            .entry_get(EntryGetParams {
                entry: EntryRef::Path(path.clone()),
            })
            .expect("entry_get");
        let entry: Entry = serde_json::from_str(&json).expect("entry_get is an Entry");
        let task = entry.frontmatter.task.expect("a task was written");
        assert!(
            task.due.unwrap().is_date(),
            "a bare date stays an all-day date"
        );
        let event = entry.frontmatter.event.expect("an event was written");
        assert!(
            !event.start.is_date(),
            "a date with a time becomes a moment"
        );

        let bad = methods.entry_new(EntryNewParams {
            title: Some("b".to_owned()),
            task_due: Some("not-a-date".to_owned()),
            ..Default::default()
        });
        assert!(bad.is_err(), "a malformed due is rejected: {bad:?}");
    }

    /// `task_due` reaches the filter through the MCP parameters, and behaves as
    /// the selector it is documented to be: a due inside the period matches,
    /// one outside does not, and a closed task still matches.
    #[test]
    fn entry_list_task_due_matches_through_the_mcp_parameters() {
        let (_dir, _cache, methods) = test_methods();

        let inside = methods
            .entry_new(EntryNewParams {
                title: Some("inside".to_owned()),
                task_due: Some("2026-11-08".to_owned()),
                task_status: Some("open".to_owned()),
                ..Default::default()
            })
            .expect("entry_new inside");
        let inside_path = path_from_created_message(&inside);

        methods
            .entry_new(EntryNewParams {
                title: Some("outside".to_owned()),
                task_due: Some("2026-12-20".to_owned()),
                task_status: Some("open".to_owned()),
                ..Default::default()
            })
            .expect("entry_new outside");

        let list = |task_due: bool| {
            methods
                .entry_list(EntryListParams {
                    period: Some("2026-11-08".to_owned()),
                    task_due: Some(task_due),
                    ..Default::default()
                })
                .expect("entry_list")
        };

        // The selector is what makes the difference: with it off, neither task
        // is in the period by any timestamp field.
        let off = list(false);
        assert!(!off.contains("inside"), "no selector, no match: {off}");

        let on = list(true);
        assert!(
            on.contains("inside"),
            "a due inside the period matches: {on}"
        );
        assert!(!on.contains("outside"), "a due outside does not: {on}");

        // Closing it does not remove it from `task_due`, which is the difference
        // from `task_overdue`.
        methods
            .entry_modify(EntryModifyParams {
                entry: EntryRef::Path(inside_path),
                task_status: Some("done".to_owned()),
                ..EntryModifyParams::of(EntryRef::Title("inside".to_owned()))
            })
            .expect("entry_modify to done");
        let after = list(true);
        assert!(
            after.contains("inside"),
            "a closed task still matches task_due: {after}"
        );
    }

    /// One panic under the journal lock must not end the server.
    ///
    /// The state mutex is shared by every call and by the server's periodic
    /// re-scan. With `.lock().unwrap()` a single panic anywhere under it
    /// poisons the mutex and every later call panics on the poison rather than
    /// on anything actually wrong, for the rest of the process's life.
    #[test]
    fn a_poisoned_journal_lock_does_not_end_the_server() {
        let (_dir, _cache, methods) = test_methods();
        let state = methods.shared_state();

        let poisoner = Arc::clone(&state);
        let _ = std::thread::spawn(move || {
            let _guard = poisoner.lock().unwrap();
            panic!("a call panicked while holding the journal lock");
        })
        .join();
        assert!(
            state.is_poisoned(),
            "precondition: the mutex should be poisoned"
        );

        let msg = methods
            .entry_new(new_params("After The Panic"))
            .expect("entry_new failed after the mutex was poisoned");
        assert!(msg.starts_with("created: "), "{msg}");
    }

    /// The date fields survive the MCP trip in both shapes: a bare date
    /// stays all-day, a moment keeps its time. Both `entry_new` and
    /// `entry_modify` parse them through the same helper, so one create and
    /// one modify cover the path.
    #[test]
    fn entry_new_and_modify_keep_date_and_datetime_shapes() {
        let (_dir, _cache, methods) = test_methods();

        let msg = methods
            .entry_new(EntryNewParams {
                task_due: Some("2026-11-20".into()),
                event_start: Some("2026-11-20T09:00+09:00".into()),
                ..new_params("date shapes")
            })
            .expect("entry_new with date fields failed");
        let path = path_from_created_message(&msg);
        assert!(msg.starts_with("created: "), "{msg}");

        let entry = methods
            .entry_show(EntryShowParams {
                entry: EntryRef::Path(path.clone()),
            })
            .expect("entry_show failed");
        assert!(
            entry.contains("due 2026-11-20"),
            "a bare date stays bare: {entry}"
        );
        // `entry_show` renders the event as one `event: start – end`
        // line; the shown instant is what the entry carried, in the
        // host's zone, so compare the instants rather than the text.
        let shown: sapphire_journal_api::DateOrTime = entry
            .lines()
            .find_map(|l| l.strip_prefix("event:"))
            .and_then(|rest| rest.split(" – ").next())
            .expect("the shown entry carries the event")
            .parse()
            .expect("event_start parses");
        assert_eq!(
            shown.start_bound(),
            time::parse("2026-11-20T09:00:00+09:00").unwrap(),
            "the moment is the same instant the entry carried"
        );

        let modified = methods
            .entry_modify(EntryModifyParams {
                entry: EntryRef::Path(path.clone()),
                task_due: Some("  2026-11-21  ".into()),
                ..EntryModifyParams::of(EntryRef::Path(path.clone()))
            })
            .expect("entry_modify with a due failed");
        assert!(modified.starts_with("updated"), "{modified}");

        let entry = methods
            .entry_show(EntryShowParams {
                entry: EntryRef::Path(path.clone()),
            })
            .expect("entry_show failed");
        assert!(
            entry.contains("due 2026-11-21"),
            "surrounding whitespace trimmed: {entry}"
        );

        // A moment survives the modify path too: the due keeps its time,
        // compared as the instant the entry carries.
        let modified = methods
            .entry_modify(EntryModifyParams {
                entry: EntryRef::Path(path.clone()),
                task_due: Some("2026-11-22T09:30+09:00".into()),
                ..EntryModifyParams::of(EntryRef::Path(path.clone()))
            })
            .expect("entry_modify with a moment due failed");
        assert!(modified.starts_with("updated"), "{modified}");

        let entry = methods
            .entry_show(EntryShowParams {
                entry: EntryRef::Path(path.clone()),
            })
            .expect("entry_show failed");
        // `entry_show` renders a task due inside the `task: … (due …)`
        // line; pull the value out of the parentheses and parse it.
        let shown: sapphire_journal_api::DateOrTime = entry
            .lines()
            .find_map(|l| {
                l.strip_prefix("task:")
                    .and_then(|rest| rest.split_once("(due "))
                    .map(|(_, tail)| tail.trim_end_matches(')'))
            })
            .map(str::trim)
            .expect("the shown entry carries the due")
            .parse()
            .expect("task_due parses");
        assert!(!shown.is_date(), "a moment due stays a moment: {entry}");
        assert_eq!(
            shown.start_bound(),
            time::parse("2026-11-22T09:30:00+09:00").unwrap(),
            "the moment is the same instant the modify carried"
        );
    }

    /// An empty `tags` string is the documented clear signal (params.rs:
    /// "Pass empty string to clear all tags") and must stay an update; every
    /// other string field maps `""` to `None` in the parsers, so it names
    /// nothing and the call is the empty update the gate refuses.
    #[test]
    fn an_empty_tags_string_clears_but_empty_date_fields_name_nothing() {
        let (_dir, _cache, methods) = test_methods();
        let msg = methods
            .entry_new(EntryNewParams {
                tags: Some("work,project".into()),
                ..new_params("tag clearing")
            })
            .expect("entry_new failed");
        let path = path_from_created_message(&msg);
        let entry_ref = EntryRef::Path(path.clone());

        let shown = methods
            .entry_show(EntryShowParams {
                entry: entry_ref.clone(),
            })
            .expect("entry_show failed");
        assert!(shown.contains("tags:     work, project"), "{shown}");

        // The documented clear: present-but-empty tags is an update.
        let cleared = methods
            .entry_modify(EntryModifyParams {
                entry: entry_ref.clone(),
                tags: Some(String::new()),
                ..EntryModifyParams::of(entry_ref.clone())
            })
            .expect("clearing tags with an empty string failed");
        assert!(cleared.starts_with("updated"), "{cleared}");
        let shown = methods
            .entry_show(EntryShowParams {
                entry: entry_ref.clone(),
            })
            .expect("entry_show failed");
        assert!(!shown.contains("tags:"), "tags line must be gone: {shown}");

        // An empty datetime string names nothing: the parsers map it to
        // `None`, so the call is the empty update the gate refuses.
        for (field, err) in [
            (
                "task_due",
                methods.entry_modify(EntryModifyParams {
                    entry: entry_ref.clone(),
                    task_due: Some(String::new()),
                    ..EntryModifyParams::of(entry_ref.clone())
                }),
            ),
            (
                "task_started_at",
                methods.entry_modify(EntryModifyParams {
                    entry: entry_ref.clone(),
                    task_started_at: Some(String::new()),
                    ..EntryModifyParams::of(entry_ref.clone())
                }),
            ),
            (
                "event_start",
                methods.entry_modify(EntryModifyParams {
                    entry: entry_ref.clone(),
                    event_start: Some(String::new()),
                    ..EntryModifyParams::of(entry_ref.clone())
                }),
            ),
        ] {
            let err = err.unwrap_err();
            assert!(
                err.contains("nothing to update"),
                "{field}: empty string must be the empty update, got: {err:?}"
            );
        }

        // The same string alongside a real field is a valid update — the
        // empty field contributes nothing, the named one applies.
        let mixed = methods
            .entry_modify(EntryModifyParams {
                entry: entry_ref.clone(),
                title: Some("tag clearing, retitled".into()),
                task_due: Some(String::new()),
                ..EntryModifyParams::of(entry_ref.clone())
            })
            .expect("title + empty task_due failed");
        assert!(mixed.starts_with("updated"), "{mixed}");
    }

    /// `parse_optional_datetime` trims and maps an empty/whitespace-only
    /// string to `None` — the same "no value" semantics
    /// `parse_optional_date_or_time` documents. Both parsers already pin
    /// this in their own modules; this test stands up the pair *together*,
    /// because the MCP gate's `named` predicate must mirror the parsers'
    /// rule and the two drifting apart is the bug the gate shape prevents.
    #[test]
    fn datetime_helpers_agree_on_empty_strings() {
        use sapphire_journal_core::text_input::fields::{
            parse_optional_date_or_time, parse_optional_datetime,
        };
        for empty in [Some(""), Some("   ")] {
            assert_eq!(parse_optional_datetime(empty).unwrap(), None);
            assert_eq!(parse_optional_date_or_time(empty).unwrap(), None);
        }
    }

    #[test]
    fn entry_new_notifies_the_created_path_once() {
        let (_dir, _cache, methods) = test_methods();
        let (obs, observed) = observer();
        let methods = methods.with_write_observer(obs);

        let msg = methods
            .entry_new(new_params("Original Title"))
            .expect("entry_new failed");
        let created = path_from_created_message(&msg);

        let calls = observed.lock().unwrap();
        assert_eq!(*calls, vec![vec![created]]);
    }

    #[test]
    fn entry_modify_rename_notifies_old_and_new_path_in_one_call() {
        let (_dir, _cache, methods) = test_methods();
        let (obs, observed) = observer();
        let methods = methods.with_write_observer(obs);

        let msg = methods
            .entry_new(new_params("Original Title"))
            .expect("entry_new failed");
        let old_path = path_from_created_message(&msg);
        observed.lock().unwrap().clear(); // isolate the rename notification below

        let mut modify = EntryModifyParams::of(EntryRef::Path(old_path.clone()));
        modify.title = Some("Renamed Title".to_owned());
        let modify_msg = methods.entry_modify(modify).expect("entry_modify failed");
        assert!(
            modify_msg.starts_with("updated and renamed:"),
            "expected a rename, got: {modify_msg}"
        );

        let calls = observed.lock().unwrap();
        assert_eq!(
            calls.len(),
            2,
            "a retitle writes the file, then moves it: write batch, then the rename batch"
        );
        assert_eq!(
            calls[0],
            vec![old_path.clone()],
            "the write notifies the entry's path"
        );
        assert_eq!(
            calls[1],
            vec![old_path.clone(), calls[1][1].clone()],
            "the rename batch carries old and new"
        );
        assert_eq!(
            calls[1][1].with_file_name(""),
            old_path.with_file_name(""),
            "the rename stays in the same directory"
        );
        assert_ne!(calls[1][1], old_path, "and the file moved");
        assert!(
            calls[1][1].to_string_lossy().contains("renamed_title.md"),
            "the new filename carries the new slug: {:?}",
            calls[1][1]
        );
    }

    #[test]
    fn entry_fix_rename_notifies_old_and_new_path_in_one_call() {
        let (_dir, _cache, methods) = test_methods();
        let (obs, observed) = observer();
        let methods = methods.with_write_observer(obs);

        let msg = methods
            .entry_new(new_params("Original Title"))
            .expect("entry_new failed");
        let canonical_path = path_from_created_message(&msg);
        observed.lock().unwrap().clear(); // isolate the fix notification below

        // Put the file into the state `entry_fix` is meant to correct: rename
        // it on disk (same dir, off-canonical name) so it no longer matches
        // the `{id}_{slug}.md` filename `fix_entry` computes from the
        // frontmatter it still carries.
        let mismatched_path = canonical_path.with_file_name("mismatched.md");
        std::fs::rename(&canonical_path, &mismatched_path)
            .expect("failed to rename fixture file on disk");

        let fix_msg = methods
            .entry_fix(EntryFixParams {
                entry: EntryRef::Path(mismatched_path.clone()),
            })
            .expect("entry_fix failed");
        assert!(
            fix_msg.starts_with("renamed:"),
            "expected a rename, got: {fix_msg}"
        );

        let calls = observed.lock().unwrap();
        assert_eq!(calls.len(), 1, "rename must notify in exactly one call");
        assert_eq!(calls[0].len(), 2, "rename must carry both paths");
        assert_eq!(calls[0][0], mismatched_path, "old path must come first");
        assert_ne!(
            calls[0][1], mismatched_path,
            "second path must be the new one"
        );
    }

    #[test]
    fn entry_modify_without_rename_notifies_a_single_path() {
        let (_dir, _cache, methods) = test_methods();
        let (obs, observed) = observer();
        let methods = methods.with_write_observer(obs);

        let msg = methods
            .entry_new(new_params("Stable Title"))
            .expect("entry_new failed");
        let path = path_from_created_message(&msg);
        observed.lock().unwrap().clear(); // isolate the modify notification below

        let mut modify = EntryModifyParams::of(EntryRef::Path(path.clone()));
        modify.tags = Some("work".to_owned());
        let modify_msg = methods.entry_modify(modify).expect("entry_modify failed");
        assert!(
            modify_msg.starts_with("updated:"),
            "expected no rename, got: {modify_msg}"
        );

        let calls = observed.lock().unwrap();
        assert_eq!(*calls, vec![vec![path]]);
    }

    /// `entry_get`'s JSON, parsed back into an `Entry` — the same trip a
    /// client makes between the two calls.
    fn get_entry_json(methods: &JournalMethods, path: &std::path::Path) -> Entry {
        let json = methods
            .entry_get(sapphire_journal_api::EntryGetParams {
                entry: EntryRef::Path(path.to_path_buf()),
            })
            .expect("entry_get failed");
        serde_json::from_str(&json).expect("entry_get's JSON parses as an Entry")
    }

    /// A save whose content is already on disk and whose fix has nothing to
    /// sync lands nothing: the file is not rewritten and no notification is
    /// sent (#326).
    #[test]
    fn entry_save_of_an_unchanged_entry_does_not_notify() {
        let (_dir, _cache, methods) = test_methods();
        let (obs, observed) = observer();
        let methods = methods.with_write_observer(obs);

        let msg = methods
            .entry_new(new_params("Save Me"))
            .expect("entry_new failed");
        let path = path_from_created_message(&msg);
        let entry = get_entry_json(&methods, &path);
        observed.lock().unwrap().clear(); // isolate the save below

        let saved = methods
            .entry_save(EntrySaveParams { entry })
            .expect("entry_save failed");
        assert_eq!(saved, path.display().to_string());

        let calls = observed.lock().unwrap();
        assert!(
            calls.is_empty(),
            "a save that landed nothing must not notify: {calls:?}"
        );
    }

    /// A save whose content really changed writes the file and notifies —
    /// once, through the observer riding the fix itself.
    #[test]
    fn entry_save_of_a_changed_entry_notifies_once() {
        let (_dir, _cache, methods) = test_methods();
        let (obs, observed) = observer();
        let methods = methods.with_write_observer(obs);

        let msg = methods
            .entry_new(new_params("Save Me Too"))
            .expect("entry_new failed");
        let path = path_from_created_message(&msg);
        let mut entry: Entry = get_entry_json(&methods, &path);
        // The body *and* the title: `entry_new` creates an entry with an
        // empty body, and the save must land a real content change. The
        // title change renames the file, so the notification is the pair
        // [final_path, old_path, final_path].
        entry.body = "a different body".to_owned();
        let id = entry.id();
        entry.frontmatter.title = "Save Me Too, Changed".to_owned();
        let renamed = path.with_file_name(entry_filename(id, &entry.frontmatter.title));
        observed.lock().unwrap().clear(); // isolate the save below

        methods
            .entry_save(EntrySaveParams { entry })
            .expect("entry_save failed");

        let calls = observed.lock().unwrap();
        assert_eq!(
            *calls,
            vec![vec![path.clone(), renamed]],
            "the write and the rename merge into one batch: the old and the new path"
        );
    }

    #[test]
    fn entry_remove_notifies_the_removed_path() {
        let (_dir, _cache, methods) = test_methods();
        let (obs, observed) = observer();
        let methods = methods.with_write_observer(obs);

        let msg = methods
            .entry_new(new_params("Doomed Entry"))
            .expect("entry_new failed");
        let path = path_from_created_message(&msg);
        observed.lock().unwrap().clear(); // isolate the remove notification below

        methods
            .entry_remove(EntryRemoveParams {
                entry: EntryRef::Path(path.clone()),
            })
            .expect("entry_remove failed");

        let calls = observed.lock().unwrap();
        assert_eq!(*calls, vec![vec![path]]);
    }

    /// The `entries:` count out of a `cache_info` message. Compared as a
    /// number, not a substring: `contains("entries: 1")` would also match
    /// a cache holding ten or nineteen entries.
    fn entry_count(cache_info: &str) -> Option<u64> {
        cache_info
            .lines()
            .find_map(|l| l.strip_prefix("entries: "))
            .and_then(|n| n.trim().parse().ok())
    }

    /// `entry_remove` must drop the removed file's cache row, not just the
    /// file: a leftover row is what makes `entry_list` keep reporting an
    /// entry that is gone. This is the call site #386 is about, so it is
    /// pinned here rather than left to the helper's own unit test.
    #[test]
    fn entry_remove_drops_the_cache_row() {
        let (_dir, _cache, methods) = test_methods();

        let msg = methods
            .entry_new(new_params("Doomed Cache Row"))
            .expect("entry_new failed");
        let path = path_from_created_message(&msg);

        let before = methods
            .cache_info(EmptyParams {})
            .expect("cache_info failed");
        assert_eq!(
            entry_count(&before),
            Some(1),
            "entry_new must have warmed the cache: {before}"
        );

        methods
            .entry_remove(EntryRemoveParams {
                entry: EntryRef::Path(path.clone()),
            })
            .expect("entry_remove failed");

        let after = methods
            .cache_info(EmptyParams {})
            .expect("cache_info failed");
        assert_eq!(
            entry_count(&after),
            Some(0),
            "entry_remove must drop the cache row: {after}"
        );
    }

    /// `entry_remove` reaches `warn_remove`, not the raw `remove_from_cache`
    /// it replaced. The row-state test above cannot tell the two apart — both
    /// delete the row — so this pins the *call site*: a merge that reverts it
    /// to `let _ = …` makes `warn_remove` dead code again, which is how
    /// #386's fix was lost once already.
    ///
    /// The pin is made discriminating by making the warm-up *fail*: the row is
    /// dropped from the cache before the remove, so `warn_remove`'s own DELETE
    /// runs against an empty table and the helper is the only thing that can
    /// put a `path`-tagged warning in the recording. A call site reverted to
    /// `let _ = …` never reaches the helper and logs nothing, which fails the
    /// assertion below — the control warning alone no longer satisfies it.
    #[test]
    fn entry_remove_routes_its_cache_drop_through_warn_remove() {
        let (_dir, _cache, methods) = test_methods();

        let msg = methods
            .entry_new(new_params("Routing Pin"))
            .expect("entry_new failed");
        let path = path_from_created_message(&msg);

        // Make the warm-up fail for real. Deleting the row instead would
        // leave `warn_remove` nothing to fail on, and the pin would be
        // satisfied by the control alone — the weakness this test replaces.
        //
        // The break must be inside the helper's own SQL and land after the
        // sync `entry_remove` runs first, because that sync reads `files`
        // itself (`stored_stamps`). Removing the cache file does not work:
        // `open_conn` recreates it. A trigger on `entries` does — the sync
        // never deletes from that table, and `warn_remove`'s row DELETE then
        // fails on the trigger, which is what the helper logs.
        methods
            .with_state(|s| {
                let conn = s.open_conn()?;
                conn.execute_batch(
                    "CREATE TRIGGER pin_fail BEFORE DELETE ON entries \
                     BEGIN SELECT RAISE(ABORT, 'pin: no such table'); END;",
                )?;
                Ok(())
            })
            .expect("failed to arm the pin trigger");

        // Positive control: a warning logged on this same thread must be
        // captured, or an empty recording would prove nothing. It carries a
        // path of its own, so it cannot be mistaken for the helper's.
        let events = recording_subscriber::with_recording(|| {
            tracing::warn!(
                path = "control.md",
                "cache: failed to drop a removed entry's row"
            );
            methods
                .entry_remove(EntryRemoveParams {
                    entry: EntryRef::Path(path.clone()),
                })
                .expect("entry_remove failed");
        });

        // The control's own `path` is recorded quoted (`"control.md"`), so
        // compare the value rather than substring-match the message.
        let helper: Vec<&Vec<(String, String)>> = events
            .iter()
            .filter(|fields| {
                fields
                    .iter()
                    .any(|(k, v)| k == "path" && !v.contains("control.md"))
            })
            .collect();
        assert!(
            !helper.is_empty(),
            "entry_remove must reach warn_remove; events={events:?} helper={helper:?}"
        );
    }

    /// `entry_save` warms the cache for the file it wrote. It has no MCP
    /// tool, so nothing else exercises its warm-up — and the observer it
    /// rides on updates the search index, not the SQLite cache.
    #[test]
    fn entry_save_warms_the_cache_for_its_own_path() {
        let (_dir, _cache, methods) = test_methods();

        let msg = methods
            .entry_new(new_params("Saved Entry"))
            .expect("entry_new failed");
        let path = path_from_created_message(&msg);

        // Drop the row `entry_new` warmed, so the save's warm-up is the only
        // thing that can put it back.
        methods
            .with_state(|s| {
                let conn = s.open_conn()?;
                cache::remove_from_cache(&conn, &path)?;
                Ok(())
            })
            .expect("failed to drop the cache row");
        let dropped = methods
            .cache_info(EmptyParams {})
            .expect("cache_info failed");
        assert_eq!(
            entry_count(&dropped),
            Some(0),
            "the row must be gone before the save: {dropped}"
        );

        let mut entry: Entry = get_entry_json(&methods, &path);
        entry.body = "a body the save must cache".to_owned();
        methods
            .entry_save(EntrySaveParams { entry })
            .expect("entry_save failed");

        let after = methods
            .cache_info(EmptyParams {})
            .expect("cache_info failed");
        assert_eq!(
            entry_count(&after),
            Some(1),
            "entry_save must warm the cache for the path it wrote: {after}"
        );
    }

    /// A rebuild must land in the cache directory the live state actually uses,
    /// not in one resolved from the process global. Asserting only the return
    /// message would pass even if the rebuild wrote a file nobody reads.
    #[test]
    fn cache_rebuild_keeps_the_entries() {
        let (_dir, cache, methods) = test_methods();
        methods
            .entry_new(new_params("Kept"))
            .expect("entry_new failed");
        let msg = methods
            .cache_rebuild(EmptyParams {})
            .expect("cache_rebuild failed");
        assert_eq!(msg, "rebuilt: 1 entries indexed");

        // The rebuilt file is the one the state now points at, and it holds the
        // entry that was indexed before the rebuild.
        let state = methods.lock_state();
        let expected =
            sapphire_journal_core::cache::db_path(&state.journal.cache_dir().expect("cache dir"));
        assert_eq!(
            state.journal.cache_dir().expect("cache dir"),
            cache.path(),
            "the state must still use the cache dir this test created"
        );
        assert!(
            expected.exists(),
            "the rebuild must write the cache file at {}: it is missing",
            expected.display()
        );
        let info = state.cache_info().expect("cache_info after rebuild failed");
        assert_eq!(info.db_path, expected);
        assert_eq!(info.entry_count, 1, "the rebuilt cache lost the entry");
    }
}

/// The MCP write paths warm the cache through `warn_upsert` /
/// `warn_conn_open`, which log through `tracing`. This is the call-site
/// half of the #386 coverage: the core crate's copy of the recording
/// subscriber asserts the helpers log; this asserts the MCP call sites
/// actually reach them, and that the recording captures this thread's
/// warnings at all (the positive control).
#[cfg(test)]
mod warm_logging_tests {
    use super::tests::{new_params, test_methods};
    use super::*;

    #[test]
    fn a_failed_warm_up_on_the_mcp_path_is_logged() {
        let (_dir, _cache, methods) = test_methods();

        // Arm a trigger on `entries` so the warm-up's own upsert fails. The
        // sync that runs first never deletes from that table, so the trigger
        // is still armed when `warn_upsert` reaches it.
        methods
            .with_state(|s| {
                let conn = s.open_conn()?;
                conn.execute_batch(
                    "CREATE TRIGGER warm_fail BEFORE INSERT ON entries \
                     BEGIN SELECT RAISE(ABORT, 'warm: no such table'); END;",
                )?;
                Ok(())
            })
            .expect("failed to arm the warm-up trigger");

        let events = recording_subscriber::with_recording(|| {
            // Positive control: a warning logged on this same thread must be
            // captured. Without it the assertion below could pass vacuously —
            // an empty recording looks exactly like "nothing warned".
            tracing::warn!(path = "control.md", "cache: failed to warm an entry");
            methods
                .entry_new(new_params("Quiet Warm-up"))
                .expect("entry_new failed");
        });

        // The subscriber must see this thread at all, or an empty recording
        // would prove nothing.
        assert!(
            events.iter().any(|fields| fields
                .iter()
                .any(|(k, v)| k == "path" && v.contains("control.md"))),
            "the recording subscriber must capture this thread's warnings; got: {events:?}"
        );

        // The helper's own wording, minus the control's warning. This is the
        // discriminating half: a call site reverted to `let _ = …` never
        // reaches `warn_upsert`, so nothing carries the entry's path and the
        // assertion fails.
        let warm: Vec<&Vec<(String, String)>> = events
            .iter()
            .filter(|fields| {
                fields.iter().any(|(k, _)| k == "path")
                    && fields
                        .iter()
                        .any(|(_, v)| v.contains("failed to warm") || v.contains("was not warmed"))
            })
            .filter(|fields| !fields.iter().any(|(_, v)| v.contains("control.md")))
            .collect();
        assert!(
            !warm.is_empty(),
            "entry_new's warm-up must log its failure; got: {events:?}"
        );
    }
}
#[cfg(test)]
#[path = "../tests/recording_subscriber.rs"]
mod recording_subscriber;
