//! High-level entry operations shared across CLI, MCP, and future frontends.
//!
//! Each public function accepts already-parsed, typed arguments so that the
//! caller only needs to handle input-format concerns (CLI arg parsing, JSON
//! deserialization, etc.) and output formatting.

use std::{
    cmp::Ordering,
    path::{Path, PathBuf},
    str::FromStr,
};

use indexmap::IndexMap;

use grain_id::GrainId;
use jiff::Timestamp;
use rusqlite::Connection;
use sapphire_journal_api::DateOrTime;

use crate::{
    cache,
    entry::{self, Entry, EntryHeader, EventMeta, Frontmatter, TaskMeta},
    entry_ref::EntryRef,
    error::{Error, Result},
    journal::{DuplicateTitlePolicy, Journal, slugify},
    journal_state::JournalState,
    labels::is_stale,
    parser::{read_entry, render_entry},
    period::Period,
};

pub use sapphire_journal_api::{EntryListItem, EntryTreeNode, MatchFlag, UpdateOption};

// ── SortField / SortOrder ─────────────────────────────────────────────────────

/// Which field to sort entries by in [`list_entries`].
///
/// The default variant is `Unsorted`, which preserves the order returned by the
/// cache or filesystem (no sort applied).  Callers that want to bypass Rust-side
/// sorting — for example to perform locale-aware title sorting in a frontend —
/// should leave `sort_by` as `Unsorted` and sort the results themselves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortField {
    /// No sort — preserve cache / filesystem order.
    #[default]
    Unsorted,
    Id,
    Title,
    TaskStatus,
    CreatedAt,
    UpdatedAt,
    TaskDue,
    EventStart,
}

impl FromStr for SortField {
    type Err = String;
    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s {
            "id" => Ok(Self::Id),
            "title" => Ok(Self::Title),
            "task_status" => Ok(Self::TaskStatus),
            "created_at" => Ok(Self::CreatedAt),
            "updated_at" => Ok(Self::UpdatedAt),
            "task_due" => Ok(Self::TaskDue),
            "event_start" => Ok(Self::EventStart),
            other => Err(format!(
                "unknown sort field `{other}`; expected one of: \
                 id, title, task_status, created_at, updated_at, task_due, event_start"
            )),
        }
    }
}

/// Sort direction for [`list_entries`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortOrder {
    #[default]
    Asc,
    Desc,
}

impl FromStr for SortOrder {
    type Err = String;
    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s {
            "asc" => Ok(Self::Asc),
            "desc" => Ok(Self::Desc),
            other => Err(format!(
                "unknown sort order `{other}`; expected `asc` or `desc`"
            )),
        }
    }
}

// ── FieldSelector ─────────────────────────────────────────────────────────────

/// Selects which fields and semantic task conditions to filter on.
///
/// When **all** fields are `false` (the default) and a `period` is set, the period is
/// applied to every timestamp field simultaneously (OR — "all-fields" fallback).  Setting
/// any field to `true` disables that fallback so only the selected conditions apply.
///
/// **Period-field selectors** (`event_span`, `created_at`, `updated_at`): restrict period
/// matching to specific timestamp fields.  Without a `period`, a `true` flag means "the
/// field must be present (set)".
///
/// **Semantic task selectors** — use the period end as a cutoff where applicable:
/// - `task_overdue`: `closed_at` absent **and** `due ≤ period_end` (or `due < now`);
///   a date-only `due` counts until 23:59:59 of that day.
/// - `task_due`: `due` falls inside the period (a date-only `due` counts for that
///   whole day).  Unlike `task_overdue` this says nothing about whether the task is
///   closed — it is a date window, not a lateness claim.  Without a period it means
///   "has a due date"; under `Period::None`, as for every selector, it matches tasks
///   with no due date.
/// - `task_in_progress`: `closed_at` absent **and** `started_at ≤ period_end` (or set).
/// - `task_unstarted`: `started_at` and `closed_at` both absent; period is not applied.
#[derive(Debug, Default, Clone)]
pub struct FieldSelector {
    pub task_overdue: bool,
    pub task_due: bool,
    pub task_in_progress: bool,
    pub task_unstarted: bool,
    pub event_span: bool,
    pub created_at: bool,
    pub updated_at: bool,
}

impl FieldSelector {
    /// Returns `true` when no field of any kind is selected.
    ///
    /// When this returns `true` and a `period` is set, the period is applied to all
    /// timestamp fields simultaneously (OR — "all-fields" fallback).
    pub fn is_empty(&self) -> bool {
        !self.task_overdue
            && !self.task_due
            && !self.task_in_progress
            && !self.task_unstarted
            && !self.event_span
            && !self.created_at
            && !self.updated_at
    }

    /// Return a selector with all fields enabled — equivalent to the `--active` CLI flag.
    ///
    /// Combines `task_overdue`, `task_in_progress`, `event_span`, `created_at`, and
    /// `updated_at`.  `task_unstarted` is intentionally excluded because unstarted tasks
    /// carry no timestamp relationship to the period.
    pub fn active() -> Self {
        Self {
            task_overdue: true,
            task_due: false,
            task_in_progress: true,
            task_unstarted: false,
            event_span: true,
            created_at: true,
            updated_at: true,
        }
    }
}

// ── EntryFilter ───────────────────────────────────────────────────────────────

/// Filter criteria for [`list_entries`].
///
/// `period` combined with `fields` forms the timestamp filter:
/// - `period` set, `fields` empty → apply the period to all timestamp fields (OR).
/// - `period` set, `fields` non-empty → apply the period to only the selected fields (OR).
/// - `period` absent, `fields` non-empty → include entries where the selected fields exist.
///
/// `task_status` and `tags` are ANDed on top.
///
/// `include_stale` / `include_hidden` are entry-level gates applied on top of
/// every other condition: by default (both `false`) stale tasks and explicitly
/// `hidden: true` entries are excluded from results regardless of how they
/// matched. Setting the corresponding flag to `true` restores them.
/// `stale_after_days` is the stale threshold (a task is stale once its
/// `updated_at` is at least this many days old); callers load it from the
/// journal config (`stale_after_days`, defaulting to 30).
#[derive(Debug, Clone)]
pub struct EntryFilter {
    /// Period to match against timestamp fields.
    pub period: Option<Period>,
    /// Which fields the period applies to (empty = all fields).
    pub fields: FieldSelector,
    /// AND condition on task status (empty = no constraint).
    pub task_status: Vec<String>,
    /// AND condition: entry must contain ALL of these tags (empty = no constraint).
    pub tags: Vec<String>,
    /// Field to sort results by (default: `Unsorted` = preserve cache/filesystem order).
    pub sort_by: SortField,
    /// Sort direction (default: ascending).
    pub sort_order: SortOrder,
    /// Include stale tasks in results (default `false` → stale tasks excluded).
    pub include_stale: bool,
    /// Include explicitly hidden entries in results (default `false` → hidden excluded).
    pub include_hidden: bool,
    /// Stale threshold in days: an incomplete task whose `updated_at` is at least
    /// this many days old is stale. Ignored when `include_stale` is set.
    pub stale_after_days: u64,
}

impl Default for EntryFilter {
    /// Note: `stale_after_days` defaults to [`STALE_AFTER_DAYS_DEFAULT`] (30),
    /// not `0` — a zero default would make every incomplete task stale.
    fn default() -> Self {
        Self {
            period: None,
            fields: FieldSelector::default(),
            task_status: Vec::new(),
            tags: Vec::new(),
            sort_by: SortField::default(),
            sort_order: SortOrder::default(),
            include_stale: false,
            include_hidden: false,
            stale_after_days: crate::labels::STALE_AFTER_DAYS_DEFAULT,
        }
    }
}

impl EntryFilter {
    pub fn has_timestamp_filter(&self) -> bool {
        self.period.is_some() || !self.fields.is_empty()
    }

    pub fn has_any_filter(&self) -> bool {
        self.has_timestamp_filter() || !self.task_status.is_empty() || !self.tags.is_empty()
    }

    /// Evaluate whether `entry` should be included.
    ///
    /// Returns `(include, labels)` where `labels` lists which timestamp fields
    /// matched (empty when no timestamp filter is active).
    pub fn matches(&self, entry: &EntryHeader) -> (bool, Vec<MatchFlag>) {
        let mut labels = Vec::new();

        let timestamp_ok = if self.has_timestamp_filter() {
            let event_start_val = entry
                .frontmatter
                .event
                .as_ref()
                .map(|e| e.start.start_bound());
            let event_end_val = entry.frontmatter.event.as_ref().map(|e| e.end.end_bound());
            let created_val = Some(entry.frontmatter.created_at);
            let updated_val = Some(entry.frontmatter.updated_at);

            if let Some(p) = &self.period {
                // No selectors at all → apply period to all timestamp fields simultaneously (OR).
                // Any explicit selector (including semantic task selectors) disables this fallback.
                let all = self.fields.is_empty();
                if (all || self.fields.event_span)
                    && p.overlaps_event(event_start_val, event_end_val)
                {
                    labels.push(MatchFlag::EventSpan);
                }
                if (all || self.fields.created_at) && p.matches(created_val) {
                    labels.push(MatchFlag::CreatedAt);
                }
                if (all || self.fields.updated_at) && p.matches(updated_val) {
                    labels.push(MatchFlag::UpdatedAt);
                }

                // task_overdue: incomplete task with due ≤ period end
                if self.fields.task_overdue
                    && let Period::Range(_, end) = p
                {
                    let is_overdue = entry.frontmatter.task.as_ref().is_some_and(|t| {
                        t.closed_at.is_none() && t.due.is_some_and(|due| due.end_bound() <= *end)
                    });
                    if is_overdue {
                        labels.push(MatchFlag::TaskOverdue);
                    }
                }

                // task_due: due inside the period, closed or not. Under
                // `Period::None` the same rule as every other selector applies
                // — match where the field is absent — so this matches a task
                // with no due date rather than nothing at all.
                if self.fields.task_due {
                    let due_in_period = match p {
                        Period::Range(start, end) => {
                            entry.frontmatter.task.as_ref().is_some_and(|t| {
                                t.due.is_some_and(|due| {
                                    due.start_bound() <= *end && due.end_bound() >= *start
                                })
                            })
                        }
                        Period::None => entry
                            .frontmatter
                            .task
                            .as_ref()
                            .is_some_and(|t| t.due.is_none()),
                    };
                    if due_in_period {
                        labels.push(MatchFlag::TaskDue);
                    }
                }

                // task_in_progress: incomplete task with started_at ≤ period end
                if self.fields.task_in_progress
                    && let Period::Range(_, end) = p
                {
                    let is_in_progress = entry.frontmatter.task.as_ref().is_some_and(|t| {
                        t.closed_at.is_none() && t.started_at.is_some_and(|sa| sa <= *end)
                    });
                    if is_in_progress {
                        labels.push(MatchFlag::TaskInProgress);
                    }
                }

                // task_unstarted: task that exists but has not been started (period not applied)
                if self.fields.task_unstarted {
                    let is_unstarted = entry
                        .frontmatter
                        .task
                        .as_ref()
                        .is_some_and(|t| t.started_at.is_none() && t.closed_at.is_none());
                    if is_unstarted {
                        labels.push(MatchFlag::TaskUnstarted);
                    }
                }
            } else {
                // No period: period-field flags → check that the field exists (is set)
                if self.fields.event_span && (event_start_val.is_some() || event_end_val.is_some())
                {
                    labels.push(MatchFlag::EventSpan);
                }
                // created_at / updated_at are always set on every entry → no useful existence check

                // task_overdue: incomplete task with due < now
                if self.fields.task_overdue {
                    let now = jiff::Timestamp::now();
                    let is_overdue = entry.frontmatter.task.as_ref().is_some_and(|t| {
                        t.closed_at.is_none() && t.due.is_some_and(|due| due.end_bound() < now)
                    });
                    if is_overdue {
                        labels.push(MatchFlag::TaskOverdue);
                    }
                }

                // task_due without a period: the task simply has a due date
                if self.fields.task_due {
                    let has_due = entry
                        .frontmatter
                        .task
                        .as_ref()
                        .is_some_and(|t| t.due.is_some());
                    if has_due {
                        labels.push(MatchFlag::TaskDue);
                    }
                }

                // task_in_progress: incomplete task with started_at set
                if self.fields.task_in_progress {
                    let is_in_progress = entry
                        .frontmatter
                        .task
                        .as_ref()
                        .is_some_and(|t| t.closed_at.is_none() && t.started_at.is_some());
                    if is_in_progress {
                        labels.push(MatchFlag::TaskInProgress);
                    }
                }

                // task_unstarted: task that exists but has not been started
                if self.fields.task_unstarted {
                    let is_unstarted = entry
                        .frontmatter
                        .task
                        .as_ref()
                        .is_some_and(|t| t.started_at.is_none() && t.closed_at.is_none());
                    if is_unstarted {
                        labels.push(MatchFlag::TaskUnstarted);
                    }
                }
            }

            labels.dedup();
            !labels.is_empty()
        } else {
            true
        };

        let status_ok = if !self.task_status.is_empty() {
            entry.frontmatter.task.as_ref().is_some_and(|t| {
                let s = t.status.as_str();
                self.task_status.iter().any(|ts| ts == s)
            })
        } else {
            true
        };

        let tags_ok = if !self.tags.is_empty() {
            self.tags
                .iter()
                .all(|tag| entry.frontmatter.tags.contains(tag))
        } else {
            true
        };

        // Entry-level gates: hidden/stale take priority over every match reason
        // above — an entry that matched a selector is still excluded unless the
        // matching include-flag restores it.
        let hidden_ok = self.include_hidden || entry.frontmatter.hidden != Some(true);
        let stale_ok = self.include_stale
            || !is_stale(
                entry.frontmatter.task.as_ref(),
                entry.frontmatter.updated_at,
                jiff::SignedDuration::from_hours(24 * (self.stale_after_days as i64)),
            );

        (
            timestamp_ok && status_ok && tags_ok && hidden_ok && stale_ok,
            labels,
        )
    }
}

// ── MatchFlag ────────────────────────────────────────────────────────────────

/// Organise a flat list of `(entry, labels)` pairs into a forest (list of
/// root trees) based on each entry's `parent_id`.
///
/// An entry is treated as a root when its `parent_id` is `None` **or** when
/// its parent is not present in the provided list.  Sibling order within each
/// level mirrors the order of the input slice (i.e. the sort order chosen by
/// the caller is preserved).
pub fn build_entry_tree(entries: Vec<(EntryHeader, Vec<MatchFlag>)>) -> Vec<EntryTreeNode> {
    use std::collections::HashMap;

    // Build an index: GrainId → position in the input slice.
    let id_index: HashMap<grain_id::GrainId, usize> = entries
        .iter()
        .enumerate()
        .map(|(i, (e, _))| (e.frontmatter.id, i))
        .collect();

    // Determine which entries are roots (parent absent or parent not in list).
    let is_root: Vec<bool> = entries
        .iter()
        .map(|(e, _)| {
            e.frontmatter
                .parent_id
                .is_none_or(|pid| !id_index.contains_key(&pid))
        })
        .collect();

    // Build children lists: parent_index → [child_indices] in input order.
    let mut children_of: Vec<Vec<usize>> = vec![Vec::new(); entries.len()];
    for (i, (e, _)) in entries.iter().enumerate() {
        if let Some(pid) = e.frontmatter.parent_id
            && let Some(&parent_i) = id_index.get(&pid)
        {
            children_of[parent_i].push(i);
        }
    }

    // Move entries out of the Vec into a parallel structure of Options so we
    // can take ownership during recursive construction without cloning.
    let mut slots: Vec<Option<(EntryHeader, Vec<MatchFlag>)>> =
        entries.into_iter().map(Some).collect();

    fn build_node(
        idx: usize,
        slots: &mut Vec<Option<(EntryHeader, Vec<MatchFlag>)>>,
        children_of: &Vec<Vec<usize>>,
    ) -> EntryTreeNode {
        let (entry, labels) = slots[idx].take().unwrap();
        let children = children_of[idx]
            .iter()
            .map(|&ci| build_node(ci, slots, children_of))
            .collect();
        EntryTreeNode {
            entry,
            match_flags: labels,
            children,
        }
    }

    (0..slots.len())
        .filter(|&i| is_root[i])
        .map(|i| build_node(i, &mut slots, &children_of))
        .collect()
}

/// Enrich a filtered entry list with ancestor entries that were excluded by
/// the filter but are needed to preserve tree context.
///
/// For every entry in `filtered` whose `parent_id` is not already present,
/// this function walks up the parent chain and adds the missing ancestors
/// with a single [`MatchFlag::ParentOfMatch`] label.  The ancestors are
/// appended after the filtered entries; `build_entry_tree` then places them
/// at the correct positions in the hierarchy.
///
/// If `filtered` is empty or no ancestors are missing this is a no-op.
pub fn fill_ancestor_entries(
    mut filtered: Vec<(EntryHeader, Vec<MatchFlag>)>,
    state: &JournalState,
) -> Result<Vec<(EntryHeader, Vec<MatchFlag>)>> {
    use std::collections::{HashMap, HashSet};

    if filtered.is_empty() {
        return Ok(filtered);
    }

    // IDs already present in the filtered set.
    let present: HashSet<GrainId> = filtered.iter().map(|(e, _)| e.frontmatter.id).collect();

    // Load the full entry index for parent lookups (cache already synced by
    // caller). A cache failure falls back to a disk scan — the fallback is
    // the right behaviour — but it is logged, so a listing that quietly
    // disagrees with the cache leaves a trace.
    let all_map: HashMap<GrainId, EntryHeader> = {
        let cached = state
            .open_conn()
            .map_err(|e| cache::warn_fallback("parent-index load", e))
            .and_then(|conn| {
                cache::list_entries_from_cache(&conn)
                    .map_err(|e| cache::warn_fallback("parent-index load", e))
            })
            .ok();
        let all = cached.unwrap_or_else(|| {
            state
                .journal
                .collect_entries()
                .unwrap_or_default()
                .iter()
                .filter_map(|p| read_entry(p).ok().map(entry::header))
                .collect()
        });
        all.into_iter().map(|e| (e.frontmatter.id, e)).collect()
    };

    // Walk up from every filtered entry and collect missing ancestors.
    // Use an IndexMap to preserve insertion order (roughly child→parent) and
    // deduplicate automatically.
    let mut to_add: IndexMap<GrainId, EntryHeader> = IndexMap::new();
    for (entry, _) in &filtered {
        let mut current_pid = entry.frontmatter.parent_id;
        while let Some(pid) = current_pid {
            if present.contains(&pid) || to_add.contains_key(&pid) {
                break;
            }
            match all_map.get(&pid) {
                Some(parent) => {
                    let next = parent.frontmatter.parent_id;
                    to_add.insert(pid, parent.clone());
                    current_pid = next;
                }
                None => break,
            }
        }
    }

    for (_, ancestor) in to_add {
        filtered.push((ancestor, vec![MatchFlag::ParentOfMatch]));
    }

    Ok(filtered)
}

// ── list ──────────────────────────────────────────────────────────────────────

/// Collect and filter journal entries using the open cache in `state`.
///
/// Incrementally syncs the cache before querying.
/// Falls back to a disk scan if the cache is unavailable.
///
/// Returns `(entry, match_labels)` pairs. When no filter is active every
/// entry is returned with an empty label list.
pub fn list_entries(
    state: &JournalState,
    filter: &EntryFilter,
) -> Result<Vec<(EntryHeader, Vec<MatchFlag>)>> {
    // Load the stale threshold from the journal config (`stale_after_days`,
    // default 30) so the entry-level stale gate in `matches` uses the configured
    // value rather than the filter's default.
    let mut filter = filter.clone();
    if let Ok(cfg) = state.journal.config() {
        filter.stale_after_days = cfg
            .journal
            .stale_after_days
            .unwrap_or(crate::labels::STALE_AFTER_DAYS_DEFAULT);
    }
    let filter = &filter;
    // Same rule as the write paths (see `cache`'s "Keeping the cache honest"):
    // the disk scan below is the fallback, so a failure here must not fail
    // the call — but an unlogged one is the silent path that makes
    // `entry_list` quietly disagree with the cache.
    match state.open_conn() {
        Ok(conn) => {
            if let Err(e) = cache::sync_cache(&state.journal, &conn) {
                cache::warn_fallback("list: sync", e);
            }
            match cache::list_entries_from_cache(&conn) {
                Ok(entries) => return apply_filter_and_sort(entries, filter),
                Err(e) => cache::warn_fallback("list: entries", e),
            }
        }
        Err(e) => cache::warn_fallback("list: open", e),
    }
    // Fallback: read from disk when the cache is unavailable.
    let entries: Vec<EntryHeader> = state
        .journal
        .collect_entries()?
        .iter()
        .filter_map(|p| match read_entry(p) {
            Ok(e) => Some(entry::header(e)),
            Err(e) => {
                tracing::warn!(path = %p.display(), "cache: skipped an unparseable file while scanning the disk: {e}");
                None
            }
        })
        .collect();
    apply_filter_and_sort(entries, filter)
}

fn apply_filter_and_sort(
    entries: Vec<EntryHeader>,
    filter: &EntryFilter,
) -> Result<Vec<(EntryHeader, Vec<MatchFlag>)>> {
    let has_filter = filter.has_any_filter();
    let mut result = Vec::new();
    for entry in entries {
        let (include, labels) = filter.matches(&entry);
        if has_filter && !include {
            continue;
        }
        result.push((entry, labels));
    }
    if filter.sort_by != SortField::Unsorted {
        result.sort_by(|(a, _), (b, _)| {
            let ord = sort_cmp(a, b, filter.sort_by);
            if filter.sort_order == SortOrder::Desc {
                ord.reverse()
            } else {
                ord
            }
        });
    }
    Ok(result)
}

fn sort_cmp(a: &EntryHeader, b: &EntryHeader, field: SortField) -> Ordering {
    match field {
        SortField::Unsorted => Ordering::Equal,
        SortField::Id => a.id().cmp(&b.id()),
        SortField::Title => a.title().cmp(b.title()),
        SortField::TaskStatus => {
            let sa = a
                .frontmatter
                .task
                .as_ref()
                .map(|t| t.status.as_str())
                .unwrap_or("");
            let sb = b
                .frontmatter
                .task
                .as_ref()
                .map(|t| t.status.as_str())
                .unwrap_or("");
            sa.cmp(sb)
        }
        SortField::CreatedAt => a.frontmatter.created_at.cmp(&b.frontmatter.created_at),
        SortField::UpdatedAt => a.frontmatter.updated_at.cmp(&b.frontmatter.updated_at),
        SortField::TaskDue => cmp_opt(
            a.frontmatter
                .task
                .as_ref()
                .and_then(|t| t.due)
                .map(|d| d.end_bound()),
            b.frontmatter
                .task
                .as_ref()
                .and_then(|t| t.due)
                .map(|d| d.end_bound()),
        ),
        SortField::EventStart => cmp_opt(
            a.frontmatter.event.as_ref().map(|e| e.start.start_bound()),
            b.frontmatter.event.as_ref().map(|e| e.start.start_bound()),
        ),
    }
}

/// Compare two `Option<T>` values; `None` sorts after `Some(_)`.
fn cmp_opt<T: Ord>(a: Option<T>, b: Option<T>) -> Ordering {
    match (a, b) {
        (Some(x), Some(y)) => x.cmp(&y),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

// ── EntryFields ───────────────────────────────────────────────────────────────

/// Parsed frontmatter fields used for creating or updating an entry.
///
/// All fields are optional.  For [`create_entry`], `title` defaults to an
/// empty string when `None`; `body` defaults to empty.  For [`update_entry`],
/// `None` means "leave unchanged".
#[derive(Debug, Default)]
pub struct EntryFields {
    pub title: Option<String>,
    pub body: Option<String>,
    /// Parent entry reference.  Resolved to a `GrainId` via the cache at
    /// write time.  `Unchanged` means "leave parent unchanged" in update; "no
    /// parent" in create.  `Clear` sets `parent_id` to `None`.
    pub parent: UpdateOption<EntryRef>,
    pub slug: Option<String>,
    /// `None` = leave tags unchanged; `Some([])` = clear all tags.
    pub tags: Option<Vec<String>>,
    pub task_due: Option<DateOrTime>,
    pub task_status: Option<String>,
    pub task_started_at: Option<Timestamp>,
    pub task_closed_at: Option<Timestamp>,
    pub event_start: Option<DateOrTime>,
    pub event_end: Option<DateOrTime>,
    /// Hidden flag. `None` = leave unchanged (update) / don't write (create);
    /// `Some(true)` / `Some(false)` = write the flag to the frontmatter.
    pub hidden: Option<bool>,
}

// ── create ────────────────────────────────────────────────────────────────────

/// Create a new entry in `journal` with the given `fields`.
///
/// `fields.title` defaults to `""` when `None`; `fields.body` defaults to `""`.
///
/// Fails with:
/// - [`Error::DuplicateTitle`] if another entry already has the same title.
/// - [`Error::DuplicateId`] if the generated ID already exists in the cache
///   (extremely rare in practice).
/// - [`Error::EntryAlreadyExists`] if the destination file already exists on disk.
/// - [`Error::EntryNotFound`] / [`Error::EntryNotFoundByTitle`] if `fields.parent`
///   cannot be resolved.
pub fn create_entry(
    state: &JournalState,
    fields: EntryFields,
    observer: Option<&WriteObserver>,
) -> Result<PathBuf> {
    let journal = &state.journal;
    let conn = state.open_conn()?;
    let id = GrainId::now_unix();
    let year = sapphire_journal_api::time::local(jiff::Timestamp::now()).year();

    let title = fields.title.unwrap_or_default();
    let body = fields.body.unwrap_or_default();

    // ── duplicate title check ──────────────────────────────────────────────
    if !title.is_empty() {
        let dup_policy = journal.config().unwrap_or_default().journal.duplicate_title;
        if dup_policy != DuplicateTitlePolicy::Allow {
            let count: i64 = conn.query_row(
                "SELECT COUNT(*) FROM entries WHERE title = ?1",
                [&title],
                |row| row.get(0),
            )?;
            if count > 0 {
                match dup_policy {
                    DuplicateTitlePolicy::Warn => {
                        tracing::warn!(title = %title, "cache: duplicate title detected at create time");
                    }
                    DuplicateTitlePolicy::Error => {
                        return Err(Error::DuplicateTitle(title.clone()));
                    }
                    DuplicateTitlePolicy::Allow => unreachable!(),
                }
            }
        }
    }

    // ── resolve parent ─────────────────────────────────────────────────────
    let parent_id = match &fields.parent {
        UpdateOption::Set(r) => resolve_parent_id(&conn, Some(r))?,
        UpdateOption::Clear | UpdateOption::Unchanged => None,
    };

    let tags = fields.tags.unwrap_or_default();

    let task = if fields.task_due.is_some()
        || fields.task_status.is_some()
        || fields.task_started_at.is_some()
        || fields.task_closed_at.is_some()
    {
        let status = fields.task_status.unwrap_or_else(|| "open".to_owned());
        let inactive = matches!(status.as_str(), "done" | "cancelled" | "archived");
        let in_progress = status == "in_progress";
        let started_at = fields
            .task_started_at
            .or_else(|| in_progress.then(jiff::Timestamp::now));
        let closed_at = fields
            .task_closed_at
            .or_else(|| inactive.then(jiff::Timestamp::now));
        Some(TaskMeta {
            due: fields.task_due,
            status,
            started_at,
            closed_at,
            extra: IndexMap::new(),
        })
    } else {
        None
    };

    let event = if fields.event_start.is_some() || fields.event_end.is_some() {
        let start = fields.event_start.or(fields.event_end).unwrap();
        let end = fields.event_end.or(fields.event_start).unwrap();
        Some(EventMeta {
            start,
            end,
            extra: IndexMap::new(),
        })
    } else {
        None
    };

    let now = jiff::Timestamp::now();
    let frontmatter = Frontmatter {
        id,
        parent_id,
        title,
        slug: fields.slug.unwrap_or_default(),
        tags,
        created_at: now,
        updated_at: now,
        task,
        event,
        hidden: fields.hidden,
        extra: IndexMap::new(),
    };

    let dest = journal
        .entries_root()?
        .join(year.to_string())
        .join(entry_filename_from_frontmatter(id, &frontmatter));
    if dest.exists() {
        return Err(Error::EntryAlreadyExists(dest.display().to_string()));
    }

    let entry = Entry {
        path: dest.clone(),
        frontmatter,
        body,
    };

    std::fs::create_dir_all(dest.parent().unwrap())?;
    std::fs::write(&dest, render_entry(&entry))?;
    if let Some(observer) = observer {
        observer(std::slice::from_ref(&dest));
    }
    Ok(dest)
}

/// A post-write notification: which entry files a write touched. The MCP
/// methods hand their observer to the core write paths so each write path
/// notifies only when its write actually landed (#326); every write in one
/// operation arrives in the same call.
pub type WriteObserver = std::sync::Arc<dyn Fn(&[PathBuf]) + Send + Sync>;

/// Write an [`Entry`] back to its source file, updating `updated_at` first,
/// with the write signal: returns whether the file was rewritten. A save
/// whose content already matches the disk writes nothing (#326), so the
/// caller can tell "the file landed" from "nothing happened".
///
pub fn write_entry_checked(entry: &mut Entry) -> Result<bool> {
    if !content_differs(entry, &disk_entry(&entry.path)) {
        return Ok(false);
    }
    entry.frontmatter.updated_at = jiff::Timestamp::now();
    std::fs::write(&entry.path, render_entry(entry))?;
    Ok(true)
}

// ── update ────────────────────────────────────────────────────────────────────

/// Update the frontmatter of the entry at `path` with non-`None` fields.
///
/// `updated_at` is refreshed automatically by [`write_entry`].
/// If the title or slug changed, the file is also renamed to match the new
/// canonical filename.  Returns `Some((new_path, written))` when renamed —
/// `written` says whether the modify changed content (the rename itself may
/// still move the file without one) — `None` when nothing was renamed.
///
/// Fails with [`Error::DuplicateTitle`] if another entry already uses the new
/// title.  Fails with [`Error::EntryNotFound`] / [`Error::EntryNotFoundByTitle`]
/// if `fields.parent` cannot be resolved.
pub fn update_entry(
    path: &Path,
    conn: &Connection,
    fields: EntryFields,
    observer: Option<&WriteObserver>,
) -> Result<Option<(PathBuf, bool)>> {
    // Snapshot what the disk holds and which fields the caller named, before
    // the fields are applied — `fields_named` moves the fields out of
    // `fields`, so both must precede them: when the update changes nothing,
    // the write must leave `updated_at` alone (#326).
    let disk = disk_entry(path);
    let named = fields_named(&fields);
    let mut entry = read_entry(path)?;

    if let Some(t) = fields.title {
        // ── duplicate title check (exclude current entry) ──────────────────
        if t != entry.frontmatter.title && !t.is_empty() {
            let count: i64 = conn.query_row(
                "SELECT COUNT(*) FROM entries WHERE title = ?1 AND id != ?2",
                rusqlite::params![t, crate::sql_id::SqlId(entry.frontmatter.id)],
                |row| row.get(0),
            )?;
            if count > 0 {
                return Err(Error::DuplicateTitle(t));
            }
        }
        entry.frontmatter.title = t;
    }
    if let Some(b) = fields.body {
        entry.body = b;
    }
    match &fields.parent {
        UpdateOption::Set(r) => {
            entry.frontmatter.parent_id = Some(resolve_parent_id(conn, Some(r))?.unwrap());
        }
        UpdateOption::Clear => {
            entry.frontmatter.parent_id = None;
        }
        UpdateOption::Unchanged => {}
    }
    if let Some(s) = fields.slug {
        entry.frontmatter.slug = s;
    }
    if let Some(ts) = fields.tags {
        entry.frontmatter.tags = ts;
    }

    if fields.task_due.is_some()
        || fields.task_status.is_some()
        || fields.task_started_at.is_some()
        || fields.task_closed_at.is_some()
    {
        let task = entry.frontmatter.task.get_or_insert_with(|| TaskMeta {
            status: "open".to_owned(),
            due: None,
            started_at: None,
            closed_at: None,
            extra: IndexMap::new(),
        });
        if let Some(d) = fields.task_due {
            task.due = Some(d);
        }
        if let Some(s) = fields.task_status {
            let in_progress = s == "in_progress";
            let inactive = matches!(s.as_str(), "done" | "cancelled" | "archived");
            task.status = s;
            if in_progress && task.started_at.is_none() && fields.task_started_at.is_none() {
                task.started_at = Some(jiff::Timestamp::now());
            }
            if inactive && task.closed_at.is_none() && fields.task_closed_at.is_none() {
                task.closed_at = Some(jiff::Timestamp::now());
            }
        }
        if let Some(sa) = fields.task_started_at {
            task.started_at = Some(sa);
        }
        if let Some(ca) = fields.task_closed_at {
            task.closed_at = Some(ca);
        }
    }

    if fields.event_start.is_some() || fields.event_end.is_some() {
        let event = entry.frontmatter.event.get_or_insert_with(|| {
            let start = fields.event_start.or(fields.event_end).unwrap();
            let end = fields.event_end.or(fields.event_start).unwrap();
            EventMeta {
                start,
                end,
                extra: IndexMap::new(),
            }
        });
        if let Some(s) = fields.event_start {
            event.start = s;
        }
        if let Some(e) = fields.event_end {
            event.end = e;
        }
    }

    if let Some(h) = fields.hidden {
        entry.frontmatter.hidden = Some(h);
    }

    // Write only what the caller changed: compare against the snapshot taken
    // before the fields were applied, skipping the fields the caller named —
    // a field the caller left alone compares against the disk, one the caller
    // set is its own change. The task/event sync timestamps are always
    // skipped: they are the fix's bookkeeping, not the caller's edit, and a
    // fill-in is picked up by the rename/write path below.
    let changed = match &disk {
        Some((disk_fm, disk_body)) => {
            frontmatter_changed_by_caller(&entry, disk_fm, &named) || entry.body != *disk_body
        }
        None => true,
    };
    let mut written = false;
    if changed {
        entry.frontmatter.updated_at = jiff::Timestamp::now();
        std::fs::write(&entry.path, render_entry(&entry))?;
        written = true;
        if let Some(observer) = observer {
            observer(std::slice::from_ref(&entry.path));
        }
    }
    let renamed = rename_entry(&mut entry, observer)?;
    Ok(renamed.map(|new_path| (new_path, written)))
}

/// Which fields the caller named in `fields`, before the fields are moved
/// out of it.
struct NamedFields {
    title: bool,
    slug: bool,
    parent: bool,
    tags: bool,
    task: bool,
    event: bool,
    hidden: bool,
}

fn fields_named(fields: &EntryFields) -> NamedFields {
    NamedFields {
        title: fields.title.is_some(),
        slug: fields.slug.is_some(),
        parent: !matches!(fields.parent, UpdateOption::Unchanged),
        tags: fields.tags.is_some(),
        task: fields.task_due.is_some()
            || fields.task_status.is_some()
            || fields.task_started_at.is_some()
            || fields.task_closed_at.is_some(),
        event: fields.event_start.is_some() || fields.event_end.is_some(),
        hidden: fields.hidden.is_some(),
    }
}

/// Whether the caller's update changed anything on disk: for every field the
/// caller **named**, the new value is compared against the disk snapshot
/// taken before the fields were applied — a named field is the caller's own
/// change, so a different value is a change; for every field left alone, the
/// comparison is skipped entirely. The sync timestamps (`started_at`,
/// `closed_at`) are always skipped — they are the fix's bookkeeping, not the
/// caller's edit.
fn frontmatter_changed_by_caller(
    entry: &Entry,
    disk_fm: &Frontmatter,
    named: &NamedFields,
) -> bool {
    let fm = &entry.frontmatter;
    let mut changed = false;
    if named.title && fm.title != disk_fm.title {
        changed = true;
    }
    if named.slug && fm.slug != disk_fm.slug {
        changed = true;
    }
    if named.parent && fm.parent_id != disk_fm.parent_id {
        changed = true;
    }
    if named.tags && fm.tags != disk_fm.tags {
        changed = true;
    }
    if named.task && task_sync_differs(&fm.task, &disk_fm.task) {
        changed = true;
    }
    if named.event && event_differs(&fm.event, &disk_fm.event) {
        changed = true;
    }
    if named.hidden && fm.hidden != disk_fm.hidden {
        changed = true;
    }
    changed
}

/// Compare two task metas ignoring only the two sync timestamps.
fn task_sync_differs(a: &Option<TaskMeta>, b: &Option<TaskMeta>) -> bool {
    match (a, b) {
        (None, None) => false,
        (Some(x), Some(y)) => {
            x.status != y.status
                || x.due != y.due
                || x.extra != y.extra
                || sync_timestamp_differs(&x.started_at, &y.started_at)
                || sync_timestamp_differs(&x.closed_at, &y.closed_at)
        }
        _ => true,
    }
}

/// Whether two optional timestamps agree, treating two absent values as
/// equal.  Used to compare the two sync timestamps, which this module owns:
/// a timestamp that moved from absent to set is a change, but two missing
/// values are not.
fn sync_timestamp_differs(a: &Option<Timestamp>, b: &Option<Timestamp>) -> bool {
    match (a.as_ref(), b.as_ref()) {
        (Some(x), Some(y)) => x != y,
        // One side missing, the other set: the field was only ever on one.
        (Some(_), None) | (None, Some(_)) => true,
        (None, None) => false,
    }
}

// ── helpers ───────────────────────────────────────────────────────────────────

/// Resolve an optional [`EntryRef`] to the corresponding `GrainId` by looking
/// up the entry in the cache.  Returns `Ok(None)` when `parent` is `None`.
///
/// Every arm validates that the entry it names actually exists, so a parent
/// that does not resolve is an error rather than a silently dangling
/// `parent_id`. The [`EntryRef::Id`] arm used to pass its id straight through,
/// which meant `--parent @<id>` accepted a typo'd or deleted id that
/// `--parent "<title>"` would have rejected.
pub fn resolve_parent_id(conn: &Connection, parent: Option<&EntryRef>) -> Result<Option<GrainId>> {
    match parent {
        None => Ok(None),
        Some(EntryRef::Id(id)) => {
            // `find_entry_by_id` already maps a missing cache row to
            // `EntryNotFound`, and drops the row when its file is gone.
            cache::find_entry_by_id(conn, *id)?;
            Ok(Some(*id))
        }
        Some(EntryRef::Path(path)) => Ok(Some(read_entry(path)?.frontmatter.id)),
        Some(EntryRef::Title(title)) => Ok(Some(
            cache::find_entry_by_title(conn, title)?.frontmatter.id,
        )),
    }
}

// ── prepare new (for editor workflow) ─────────────────────────────────────────

/// Create a new entry file with a frontmatter template in the journal's year directory.
///
/// The file is named `<id>.md` with required frontmatter pre-filled and optional
/// fields commented out.  The caller should open an editor on the returned path
/// and then call [`fix_entry`] to rename the file once the user has set a title.
///
/// When `parent_id` is `Some`, the `parent_id` field is included in the frontmatter.
pub fn prepare_new_entry(
    journal: &Journal,
    parent_id: Option<GrainId>,
    observer: Option<&WriteObserver>,
) -> Result<PathBuf> {
    let id = GrainId::now_unix();
    let year = sapphire_journal_api::time::local(jiff::Timestamp::now()).year();
    let now = jiff::Timestamp::now();
    let now_fmt = sapphire_journal_api::time::format(now);

    let dir = journal.entries_root()?.join(year.to_string());
    std::fs::create_dir_all(&dir)?;

    let path = dir.join(format!("{id}.md"));

    let parent_line = match parent_id {
        Some(pid) => format!("parent_id: '{pid}'\n"),
        None => String::new(),
    };

    let template = format!(
        "---\n\
         id: '{id}'\n\
         {parent_line}\
         title: ''\n\
         created_at: {now_fmt}\n\
         updated_at: {now_fmt}\n\
         # slug: ''\n\
         # tags: [tag1, tag2]\n\
         # task:\n\
         #   status: open\n\
         #   due: YYYY-MM-DD\n\
         # event:\n\
         #   start: YYYY-MM-DD\n\
         #   end: YYYY-MM-DD\n\
         ---\n\n"
    );

    std::fs::write(&path, template)?;
    if let Some(observer) = observer {
        observer(std::slice::from_ref(&path));
    }
    Ok(path)
}

// ── EntryRef resolution ───────────────────────────────────────────────────────

/// Resolve an [`EntryRef`] to a concrete path using an already-open cache connection.
///
/// - `Path` variant: returned as-is.
/// - `Id` variant: looks up by exact GrainId via the cache.
/// - `Title` variant: looks up by exact title (case-sensitive) via the cache.
pub fn resolve_entry(entry_ref: &EntryRef, conn: &Connection) -> Result<PathBuf> {
    match entry_ref {
        EntryRef::Path(p) => Ok(p.clone()),
        EntryRef::Id(id) => cache::find_entry_by_id(conn, *id).map(|e| e.path),
        EntryRef::Title(title) => cache::find_entry_by_title(conn, title).map(|e| e.path),
    }
}

// ── CheckIssue ────────────────────────────────────────────────────────────────

/// A problem reported by [`check_entry`].
#[derive(Debug, Clone)]
pub enum CheckIssue {
    /// The filename does not match the ID + title/slug derived from the frontmatter.
    FilenameMismatch {
        /// The filename the entry *should* have.
        expected_filename: String,
    },
}

impl CheckIssue {
    pub fn as_str(&self) -> String {
        match self {
            CheckIssue::FilenameMismatch { expected_filename } => {
                format!("filename mismatch — should be `{expected_filename}`")
            }
        }
    }
}

// ── check ─────────────────────────────────────────────────────────────────────

/// Validate an entry's frontmatter and filename.
///
/// Returns a (possibly empty) list of [`CheckIssue`]s.
/// An empty list means the entry passes all checks.
pub fn check_entry(path: &Path) -> Result<Vec<CheckIssue>> {
    let entry = read_entry(path)?;
    let expected = entry_filename_from_frontmatter(entry.frontmatter.id, &entry.frontmatter);
    let actual = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default();

    let mut issues = Vec::new();
    if actual != expected {
        issues.push(CheckIssue::FilenameMismatch {
            expected_filename: expected,
        });
    }
    Ok(issues)
}

// ── write-if-changed ────────────────────────────────────────────────────────

/// What the entry's source on disk holds, for the write-if-changed checks:
/// the parsed frontmatter and the body. `None` when the file does not read
/// or parse — the write then (re)creates it.
type DiskEntry = Option<(Frontmatter, String)>;

/// Read and parse the entry at `path` for comparison.
fn disk_entry(path: &Path) -> DiskEntry {
    let source = std::fs::read_to_string(path).ok()?;
    let on_disk = crate::parser::parse_entry(path, &source).ok()?;
    Some((on_disk.frontmatter, on_disk.body))
}

/// Whether `candidate` differs from the disk entry in anything other than
/// `updated_at` — the field every write path refreshes. A file whose
/// on-disk formatting differs from today's renderer (list indentation,
/// quoting, key order) parses to the same values and so does not count.
fn content_differs(candidate: &Entry, disk: &DiskEntry) -> bool {
    let Some((disk_fm, disk_body)) = disk else {
        // No readable source on disk: the write below (re)creates it.
        return true;
    };
    let fm = &candidate.frontmatter;
    fm.id != disk_fm.id
        || fm.parent_id != disk_fm.parent_id
        || fm.title != disk_fm.title
        || fm.slug != disk_fm.slug
        || fm.created_at != disk_fm.created_at
        || fm.tags != disk_fm.tags
        || fm.hidden != disk_fm.hidden
        || fm.extra != disk_fm.extra
        || task_differs(&fm.task, &disk_fm.task)
        || event_differs(&fm.event, &disk_fm.event)
        || candidate.body != *disk_body
}

/// Compare two optional task metas through their JSON form, so the metas
/// compare by value whatever the entry's unknown-field type is.
fn task_differs(a: &Option<crate::entry::TaskMeta>, b: &Option<crate::entry::TaskMeta>) -> bool {
    match (a, b) {
        (None, None) => false,
        (Some(x), Some(y)) => json_differs(x, y),
        _ => true,
    }
}

/// The same for event metas.
fn event_differs(a: &Option<crate::entry::EventMeta>, b: &Option<crate::entry::EventMeta>) -> bool {
    match (a, b) {
        (None, None) => false,
        (Some(x), Some(y)) => json_differs(x, y),
        _ => true,
    }
}

/// Serialise both sides and compare the JSON.
fn json_differs<T: serde::Serialize, U: serde::Serialize>(a: &T, b: &U) -> bool {
    match (serde_json::to_value(a), serde_json::to_value(b)) {
        (Ok(x), Ok(y)) => x != y,
        _ => true,
    }
}

// ── fix ───────────────────────────────────────────────────────────────────────

/// If the entry has a task with `in_progress` status and no `started_at`, set it to now.
fn sync_started_at(entry: &mut Entry) {
    if let Some(task) = &mut entry.frontmatter.task
        && task.status == "in_progress"
        && task.started_at.is_none()
    {
        task.started_at = Some(jiff::Timestamp::now());
    }
}

/// If the entry has a task with a closed status and no `closed_at`, set it to now.
fn sync_closed_at(entry: &mut Entry) {
    if let Some(task) = &mut entry.frontmatter.task {
        let is_closed = matches!(task.status.as_str(), "done" | "cancelled" | "archived");
        if is_closed && task.closed_at.is_none() {
            task.closed_at = Some(jiff::Timestamp::now());
        }
    }
}

/// Core fix logic on an already-loaded entry: sync `closed_at`, update `updated_at`,
/// write the file, and rename it if the filename no longer matches the frontmatter.
///
/// `updated_at` and the write only happen when something actually changed. The
/// entry is compared with its on-disk source in parsed form (see [`content_differs`]),
/// so a save that changes nothing, a `fix` with nothing to sync, and a
/// renderer-format change on disk leave `updated_at` and the file alone — and
/// sync does not mark the entry "Updated" on every host. The rename and the
/// year-directory move still happen regardless: they are idempotent and the
/// file must end up in canonical shape either way.
///
/// Returns `(renamed, (written, fixed))`: `renamed` is `Some(new_path)` when
/// the file moved; `written` is true when a write changed the file's content,
/// `fixed` when it was rewritten because it moved. `observer`, when given,
/// marks each write's path for sync (#326).
fn fix_entry_mut(
    entry: &mut Entry,
    observer: Option<&WriteObserver>,
) -> Result<(Option<PathBuf>, (bool, bool))> {
    // Snapshot what the disk holds before the sync helpers touch anything:
    // a save that changes no content and a fix with nothing to sync must
    // leave `updated_at` alone (#326). The two sync timestamps are compared
    // too — a fill-in is a real change and refreshes the stamp.
    let disk = disk_entry(&entry.path);
    sync_started_at(entry);
    sync_closed_at(entry);
    let mut written = false;
    if content_differs(entry, &disk) {
        entry.frontmatter.updated_at = jiff::Timestamp::now();
        std::fs::write(&entry.path, render_entry(entry))?;
        written = true;
        if let Some(observer) = observer {
            observer(std::slice::from_ref(&entry.path));
        }
    }
    let renamed = rename_entry(entry, observer)?;
    // A rename rewrites the file only when it moved: the content is already
    // right, the path was not. `rename_entry` has moved the file and left
    // `entry.path` at the new location, so this write lands there.
    let fixed = renamed.is_some();
    if fixed {
        std::fs::write(&entry.path, render_entry(entry))?;
    }
    Ok((renamed, (written, fixed)))
}

/// Move the entry to its canonical filename and year directory, if either
/// no longer matches. Returns `Some(new_path)` when the file moved. `observer`,
/// when given, marks the moved file for sync (#326).
fn rename_entry(entry: &mut Entry, observer: Option<&WriteObserver>) -> Result<Option<PathBuf>> {
    let expected = entry_filename_from_frontmatter(entry.frontmatter.id, &entry.frontmatter);
    let path = entry.path.clone();
    let current_dir = path.parent().unwrap_or_else(|| Path::new("."));

    // Entries live in <journal_root>/<year>/<file>.
    // If the current directory name is a 4-digit year, compute the expected
    // year directory from created_at so the file is moved when necessary.
    let expected_dir = if let Some(journal_root) = current_dir.parent() {
        let current_year_name = current_dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("");
        if current_year_name.len() == 4 && current_year_name.chars().all(|c| c.is_ascii_digit()) {
            let year = sapphire_journal_api::time::local(entry.frontmatter.created_at).year();
            journal_root.join(year.to_string())
        } else {
            current_dir.to_path_buf()
        }
    } else {
        current_dir.to_path_buf()
    };

    let new_path = expected_dir.join(&expected);

    if path == new_path {
        return Ok(None);
    }

    std::fs::create_dir_all(&expected_dir)?;
    std::fs::rename(&path, &new_path)?;
    entry.path = new_path.clone();
    if let Some(observer) = observer {
        // One call is one batch: the old and the new path together, so a
        // syncing receiver never briefly loses the entry (#326).
        observer(&[path, new_path.clone()]);
    }
    Ok(Some(new_path))
}

/// Normalize an entry: sync `closed_at`, update `updated_at` and rewrite the
/// file when the content changed, and rename the file to match its
/// frontmatter ID and title/slug.
///
/// Returns `(renamed, (written, fixed))`: `renamed` is `Some(new_path)` when
/// the file moved, `None` when it was already correct; `written` says
/// whether the content was rewritten (the two sync timestamps count), and
/// `fixed` whether the rename wrote the file. The pair lets a caller decide
/// whether anything actually landed — a save whose content was already on
/// disk and whose fix had nothing to sync is a no-op that must not
/// re-mark the entry for sync (#326).
///
/// Returns `Err` if the file is not a managed entry.
pub fn fix_entry(
    path: &Path,
    observer: Option<&WriteObserver>,
) -> Result<(Option<PathBuf>, (bool, bool))> {
    let mut entry = read_entry(path)?;
    fix_entry_mut(&mut entry, observer)
}

// ── remove ────────────────────────────────────────────────────────────────────

/// Delete an entry file from disk. `observer`, when given, marks the
/// removed path for sync (#326).
pub fn remove_entry(path: &Path, observer: Option<&WriteObserver>) -> Result<()> {
    std::fs::remove_file(path).map_err(Error::Io)?;
    if let Some(observer) = observer {
        observer(std::slice::from_ref(&path.to_path_buf()));
    }
    Ok(())
}

// ── internal helpers ──────────────────────────────────────────────────────────

/// Build the canonical filename for an entry using the frontmatter slug (if set)
/// or `slugify(title)` as a fallback.
pub fn entry_filename_from_frontmatter(id: GrainId, fm: &Frontmatter) -> String {
    let slug = if !fm.slug.is_empty() {
        fm.slug.clone()
    } else if fm.title.is_empty() {
        String::new()
    } else {
        slugify(&fm.title)
    };
    if slug.is_empty() {
        format!("{id}.md")
    } else {
        format!("{id}_{slug}.md")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::{EntryHeader, FrontmatterView, TaskMetaView};
    use crate::parser::write_entry;

    fn now() -> jiff::Timestamp {
        Timestamp::now()
    }

    /// Build a minimal [EntryHeader] with the given task/hidden/updated_at.
    fn header(
        task: Option<TaskMetaView>,
        hidden: Option<bool>,
        updated_at: jiff::Timestamp,
    ) -> EntryHeader {
        let frontmatter = FrontmatterView {
            id: grain_id::GrainId::now_unix(),
            parent_id: None,
            title: "t".into(),
            slug: "t".into(),
            created_at: updated_at,
            updated_at,
            tags: Vec::new(),
            task,
            event: None,
            hidden,
        };
        EntryHeader {
            path: "/t".into(),
            frontmatter,
            flags: Vec::new(),
        }
    }

    fn day(d: i8) -> jiff::civil::Date {
        jiff::civil::date(2026, 11, d)
    }

    fn at(d: i8, h: i8, m: i8) -> jiff::Timestamp {
        sapphire_journal_api::time::from_local(day(d).at(h, m, 0, 0)).unwrap()
    }

    fn today_period() -> Period {
        Period::Range(
            sapphire_journal_api::time::from_local(day(8).at(0, 0, 0, 0)).unwrap(),
            sapphire_journal_api::time::from_local(day(8).at(23, 59, 59, 0)).unwrap(),
        )
    }

    fn event_header(start: DateOrTime, end: DateOrTime) -> EntryHeader {
        let mut h = header(None, None, now());
        h.frontmatter.event = Some(crate::entry::EventMetaView { start, end });
        h
    }

    /// `task_due` is a date window, not a lateness claim: it matches a task whose
    /// due falls inside the period whether or not the task is closed.
    #[test]
    fn task_due_matches_a_due_inside_the_period() {
        let mut task = open_task();
        task.due = Some(DateOrTime::Date(day(8)));
        let h = header(Some(task), None, now());
        let f = EntryFilter {
            period: Some(today_period()),
            fields: FieldSelector {
                task_due: true,
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(f.matches(&h).0, "a due inside the period matches");
    }

    #[test]
    fn task_due_excludes_a_due_outside_the_period() {
        let mut task = open_task();
        task.due = Some(DateOrTime::Date(day(20)));
        let h = header(Some(task), None, now());
        let f = EntryFilter {
            period: Some(today_period()),
            fields: FieldSelector {
                task_due: true,
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(!f.matches(&h).0, "a due after the period does not match");
    }

    #[test]
    fn task_due_matches_a_closed_task_task_overdue_does_not() {
        // The difference between the two selectors: `task_overdue` demands
        // `closed_at` absent, `task_due` does not.
        let mut task = open_task();
        task.due = Some(DateOrTime::Date(day(8)));
        task.closed_at = Some(at(8, 12, 0));
        let h = header(Some(task), None, now());
        let sel = |task_due: bool| EntryFilter {
            period: Some(today_period()),
            fields: FieldSelector {
                task_due,
                task_overdue: !task_due,
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(sel(true).matches(&h).0, "task_due ignores closed_at");
        assert!(!sel(false).matches(&h).0, "task_overdue does not");
    }

    #[test]
    fn task_due_without_a_period_means_has_a_due_date() {
        let mut task = open_task();
        task.due = Some(DateOrTime::Date(day(8)));
        let with_due = header(Some(task), None, now());
        let no_due = header(Some(open_task()), None, now());
        let f = EntryFilter {
            period: None,
            fields: FieldSelector {
                task_due: true,
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(f.matches(&with_due).0);
        assert!(
            !f.matches(&no_due).0,
            "a task without a due date does not match"
        );
    }

    #[test]
    fn task_due_under_period_none_matches_a_task_with_no_due() {
        // `Period::None` means "the field is absent" for every selector, so
        // `task_due` follows the same rule rather than matching nothing.
        let with_due = {
            let mut t = open_task();
            t.due = Some(DateOrTime::Date(day(8)));
            header(Some(t), None, now())
        };
        let no_due = header(Some(open_task()), None, now());
        let f = EntryFilter {
            period: Some(Period::None),
            fields: FieldSelector {
                task_due: true,
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(!f.matches(&with_due).0, "a task with a due is not absent");
        assert!(f.matches(&no_due).0, "a task without a due matches");
    }

    #[test]
    fn task_due_labels_the_match() {
        let mut task = open_task();
        task.due = Some(DateOrTime::Date(day(8)));
        let h = header(Some(task), None, now());
        let f = EntryFilter {
            period: Some(today_period()),
            fields: FieldSelector {
                task_due: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let (include, labels) = f.matches(&h);
        assert!(include);
        assert_eq!(labels, vec![MatchFlag::TaskDue], "the match is labelled");
    }

    #[test]
    fn task_due_bounds_are_inclusive_at_both_ends() {
        // A due just outside either end does not match; one exactly on an end does.
        let mk = |due: DateOrTime| {
            let mut t = open_task();
            t.due = Some(due);
            header(Some(t), None, now())
        };
        let f = EntryFilter {
            period: Some(today_period()),
            fields: FieldSelector {
                task_due: true,
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(
            f.matches(&mk(DateOrTime::Date(day(8)))).0,
            "the period's own day"
        );
        assert!(
            !f.matches(&mk(DateOrTime::Date(day(7)))).0,
            "the day before the period"
        );
        assert!(
            !f.matches(&mk(DateOrTime::Date(day(9)))).0,
            "the day after the period"
        );
    }

    #[test]
    fn date_due_matches_today() {
        let mut task = open_task();
        task.due = Some(DateOrTime::Date(day(8)));
        let h = header(Some(task), None, now());
        let f = EntryFilter {
            period: Some(today_period()),
            fields: FieldSelector {
                task_overdue: true,
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(f.matches(&h).0, "due today is overdue-or-due within today");
    }

    #[test]
    fn date_due_is_not_overdue_the_day_before() {
        // With a period, `task_overdue` means "due by the period's end"; a
        // date-only due counts until 23:59:59 of its day.
        let mut task = open_task();
        task.due = Some(DateOrTime::Date(day(8)));
        let h = header(Some(task), None, now());
        let over = |p: Period| EntryFilter {
            period: Some(p),
            fields: FieldSelector {
                task_overdue: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let day_before = Period::Range(
            at(7, 0, 0),
            sapphire_journal_api::time::from_local(day(7).at(23, 59, 59, 0)).unwrap(),
        );
        assert!(!over(day_before).matches(&h).0);
        assert!(over(today_period()).matches(&h).0);
    }

    #[test]
    fn timed_event_ending_yesterday_is_out() {
        let h = event_header(
            DateOrTime::Time(at(7, 22, 0)),
            DateOrTime::Time(at(7, 23, 59)),
        );
        let f = EntryFilter {
            period: Some(today_period()),
            fields: FieldSelector {
                event_span: true,
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(!f.matches(&h).0);
    }

    #[test]
    fn all_day_event_over_two_days_overlaps_both() {
        let h = event_header(DateOrTime::Date(day(7)), DateOrTime::Date(day(8)));
        for d in [7, 8] {
            let p = Period::Range(
                sapphire_journal_api::time::from_local(day(d).at(0, 0, 0, 0)).unwrap(),
                sapphire_journal_api::time::from_local(day(d).at(23, 59, 59, 0)).unwrap(),
            );
            let f = EntryFilter {
                period: Some(p),
                fields: FieldSelector {
                    event_span: true,
                    ..Default::default()
                },
                ..Default::default()
            };
            assert!(f.matches(&h).0, "overlaps 2026-11-{d:02}");
        }
    }

    /// A date-only due stays a date on disk — bare, no time — and a moment
    /// due stays a moment. The YAML writer may quote the value; either way
    /// a date gains no time and a moment keeps its time.
    ///
    /// Each case gets its own journal and its own cache dir, owned by that
    /// journal outright — no process-global context is involved, so the two
    /// cases cannot interfere with each other (the race #401 described).
    #[test]
    fn create_keeps_date_and_datetime_shapes() {
        fn create_with_due(title: &str, due: DateOrTime) -> String {
            let tmp = tempfile::tempdir().unwrap();
            // This journal owns its cache dir outright.
            let cache = tempfile::tempdir().unwrap();
            let journal = crate::journal::Journal::init_with_cache_dir(
                tmp.path(),
                cache.path().to_path_buf(),
            )
            .unwrap();
            // The journal uses the dir it was given, not one re-resolved from
            // the process-global context: this is what the old shape got wrong.
            assert_eq!(journal.cache_dir().unwrap(), cache.path());
            let state = JournalState::open(journal).unwrap();
            let path = create_entry(
                &state,
                EntryFields {
                    title: Some(title.into()),
                    task_due: Some(due),
                    ..Default::default()
                },
                None,
            )
            .unwrap();
            assert!(
                crate::cache::db_path(cache.path()).exists(),
                "the cache must be created in the journal's own cache dir"
            );
            std::fs::read_to_string(path).unwrap()
        }

        fn due_line(text: &str) -> String {
            text.lines()
                .find_map(|l| l.trim().strip_prefix("due:"))
                .unwrap_or_else(|| panic!("no due line in {text}"))
                .trim()
                .trim_matches(|c| c == '"' || c == '\'')
                .to_owned()
        }

        // A date: bare, no time.
        let text = create_with_due("date due", DateOrTime::Date(day(20)));
        assert_eq!(due_line(&text), "2026-11-20", "{text}");

        // A moment: keeps its time (and the host's offset), not collapsed
        // to the date.
        let text = create_with_due("moment due", DateOrTime::Time(at(20, 9, 30)));
        let due = due_line(&text);
        assert!(
            due.starts_with("2026-11-20T09:30"),
            "a moment due must keep its time: {due}"
        );
    }

    fn open_task() -> TaskMetaView {
        TaskMetaView {
            due: None,
            status: "open".into(),
            started_at: None,
            closed_at: None,
        }
    }

    fn closed_task(closed_at: jiff::Timestamp) -> TaskMetaView {
        TaskMetaView {
            due: None,
            status: "done".into(),
            started_at: None,
            closed_at: Some(closed_at),
        }
    }

    #[test]
    fn stale_task_is_excluded_by_default() {
        let f = EntryFilter {
            stale_after_days: 30,
            ..Default::default()
        };
        let h = header(
            Some(open_task()),
            None,
            now() - jiff::SignedDuration::from_hours(24 * 40),
        );
        assert!(
            !f.matches(&h).0,
            "a stale incomplete task must be excluded by default"
        );
    }

    #[test]
    fn include_stale_restores_a_stale_task() {
        let f = EntryFilter {
            stale_after_days: 30,
            include_stale: true,
            ..Default::default()
        };
        let h = header(
            Some(open_task()),
            None,
            now() - jiff::SignedDuration::from_hours(24 * 40),
        );
        assert!(f.matches(&h).0, "include_stale must restore a stale task");
    }

    #[test]
    fn hidden_entry_is_excluded_by_default() {
        let f = EntryFilter::default();
        let h = header(None, Some(true), now());
        assert!(
            !f.matches(&h).0,
            "a hidden entry must be excluded by default"
        );
    }

    #[test]
    fn include_hidden_restores_a_hidden_entry() {
        let f = EntryFilter {
            include_hidden: true,
            ..Default::default()
        };
        let h = header(None, Some(true), now());
        assert!(
            f.matches(&h).0,
            "include_hidden must restore a hidden entry"
        );
    }

    #[test]
    fn custom_stale_after_days_threshold_takes_effect() {
        let updated = now() - jiff::SignedDuration::from_hours(24 * 10);
        // 10 days old: stale under a 5-day threshold, not under a 30-day one.
        let strict = EntryFilter {
            stale_after_days: 5,
            ..Default::default()
        };
        let lenient = EntryFilter {
            stale_after_days: 30,
            ..Default::default()
        };
        let h = header(Some(open_task()), None, updated);
        assert!(
            !strict.matches(&h).0,
            "10-day-old task is stale under a 5-day threshold"
        );
        assert!(
            lenient.matches(&h).0,
            "10-day-old task is not stale under a 30-day threshold"
        );
    }

    #[test]
    fn gate_beats_other_match_reasons() {
        // A stale task that also matches an active selector is still excluded
        // unless include_stale is set: the entry-level gate takes priority.
        let f = EntryFilter {
            fields: FieldSelector::active(),
            stale_after_days: 30,
            ..Default::default()
        };
        let h = header(
            Some(open_task()),
            None,
            now() - jiff::SignedDuration::from_hours(24 * 40),
        );
        assert!(
            !f.matches(&h).0,
            "the stale gate must override other match reasons"
        );
    }

    #[test]
    fn closed_task_is_not_excluded_even_when_old() {
        let f = EntryFilter {
            stale_after_days: 30,
            ..Default::default()
        };
        let old = now() - jiff::SignedDuration::from_hours(24 * 400);
        let h = header(Some(closed_task(old)), None, old);
        assert!(
            f.matches(&h).0,
            "a closed task is never stale, so it stays included"
        );
    }

    #[test]
    fn hidden_false_and_absent_are_included_by_default() {
        let f = EntryFilter::default();
        assert!(f.matches(&header(None, Some(false), now())).0);
        assert!(f.matches(&header(None, None, now())).0);
    }

    // ── write-if-changed (#326) ────────────────────────────────────────────

    /// Write a well-formed entry file under `<tmp>/<id>_<slug>.md` and return
    /// its path. The filename already matches the frontmatter, so a fix does
    /// not rename it.
    fn write_entry_file(tmp: &std::path::Path, id: GrainId, title: &str, body: &str) -> PathBuf {
        // created_at decides the year directory the fix expects, so pin it to
        // the same year as the directory instead of letting it default.
        // Any timestamp whose local year is 2026 works for the test.
        let created = jiff::Timestamp::from_str("2026-01-15T00:00:00Z").unwrap();
        let frontmatter = Frontmatter {
            id,
            parent_id: None,
            title: title.to_owned(),
            slug: String::new(),
            created_at: created,
            updated_at: created,
            tags: Vec::new(),
            task: None,
            event: None,
            hidden: None,
            extra: IndexMap::new(),
        };
        let dir = tmp.join("2026");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(entry_filename_from_frontmatter(id, &frontmatter));
        // Write today's rendering under a temp name, then rename to the
        // canonical name: the write path is exercised end to end, and the
        // file lands where `rename_entry` expects it to stay.
        let scratch = dir.join(format!("{id}.scratch.md"));
        std::fs::write(
            &scratch,
            render_entry(&crate::entry::Entry {
                path: scratch.clone(),
                frontmatter,
                body: body.to_owned(),
            }),
        )
        .unwrap();
        std::fs::rename(&scratch, &path).unwrap();
        path
    }

    fn entry_updated_at(path: &Path) -> jiff::Timestamp {
        read_entry(path).unwrap().frontmatter.updated_at
    }

    /// What `renamed_entry_with_observer` returns: the temp directory, the
    /// entry handle, its current path, and the observer's recorded calls.
    type ObservedRename = (
        tempfile::TempDir,
        Entry,
        PathBuf,
        std::sync::Arc<std::sync::Mutex<Vec<Vec<PathBuf>>>>,
    );

    #[test]
    fn fix_of_an_unchanged_entry_keeps_updated_at() {
        let tmp = tempfile::tempdir().unwrap();
        let path = write_entry_file(tmp.path(), GrainId::now_unix(), "same", "body");
        let before = entry_updated_at(&path);
        std::thread::sleep(std::time::Duration::from_millis(10));
        let (renamed, (written, fixed)) = fix_entry(&path, None).unwrap();
        assert_eq!(renamed, None, "the filename was already correct");
        assert_eq!((written, fixed), (false, false), "nothing was written");
        assert_eq!(
            entry_updated_at(&path),
            before,
            "a fix with nothing to sync must not touch updated_at"
        );
    }

    /// After a move, `entry.path` must point at the new location: the
    /// post-rename content write in `fix_entry_mut` targets `entry.path`,
    /// and without the update it would recreate the file at the old path.
    #[test]
    fn rename_moves_the_entry_path_along() {
        let tmp = tempfile::tempdir().unwrap();
        let id = GrainId::now_unix();
        let path = write_entry_file(tmp.path(), id, "move me", "body");
        let misnamed = path.with_file_name(format!("{id}_wrong.md"));
        std::fs::rename(&path, &misnamed).unwrap();
        let mut entry = read_entry(&misnamed).unwrap();
        entry.path = misnamed.clone();
        let (renamed, _) = fix_entry_mut(&mut entry, None).unwrap();
        assert_eq!(renamed, Some(path.clone()), "the file must move back");
        assert_eq!(
            entry.path, path,
            "entry.path must point at the moved location"
        );
        assert!(path.exists(), "the file lives at the new path");
        assert!(!misnamed.exists(), "nothing is left at the old path");
    }

    /// An entry whose only defect is the wrong path, and an observer that
    /// counts notifications. Returns the entry, its current path, and the
    /// observed paths, so a test can drive a follow-up call on the moved file
    /// and compare it against what the fix reported.
    ///
    /// `rename_entry` updates `entry.path` as it moves the file, so the
    /// handle follows the reported move: after the helper's first fix the
    /// entry sits back at the canonical `2026/` path, and a second call on
    /// the same handle is a no-op that can be compared against the first.
    fn renamed_entry_with_observer() -> ObservedRename {
        let tmp = tempfile::tempdir().unwrap();
        let id = GrainId::now_unix();
        let path = write_entry_file(tmp.path(), id, "keep", "body");
        let mut entry = read_entry(&path).unwrap();

        // Off-canonical: wrong directory, right filename. `rename_entry`
        // keeps the current directory for non-year dirs, so the canonical
        // target is the same filename under `stray/`.
        let misnamed = path.with_file_name(format!("{id}_wrong.md"));
        std::fs::rename(&path, &misnamed).unwrap();
        entry.path = misnamed.clone();

        let calls: std::sync::Arc<std::sync::Mutex<Vec<Vec<PathBuf>>>> =
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let observed = calls.clone();
        let observer: WriteObserver = std::sync::Arc::new(move |paths: &[std::path::PathBuf]| {
            observed.lock().unwrap().push(paths.to_vec());
        });
        let (renamed, _) = fix_entry_mut(&mut entry, Some(&observer)).unwrap();
        assert_eq!(
            renamed,
            Some(path.clone()),
            "the fix moves the file back to 2026/"
        );
        assert_eq!(entry.path, path, "the handle follows the reported move");
        (tmp, entry, path, calls)
    }

    /// `fix_entry`'s rename report is about the *entry*, not the file's
    /// current path, so a second fix on the same entry is a no-op that
    /// neither writes nor notifies again.
    #[test]
    fn a_second_fix_after_a_rename_notifies_nothing() {
        let (_dir, mut entry, path, calls) = renamed_entry_with_observer();

        assert_eq!(
            calls.lock().unwrap().len(),
            1,
            "the first fix notified once: {:?}",
            calls.lock().unwrap()
        );
        calls.lock().unwrap().clear();

        let before = entry_updated_at(&path);
        let (renamed, (written, fixed)) = fix_entry_mut(&mut entry, None).unwrap();
        assert_eq!(renamed, None, "the entry is already in canonical shape");
        assert_eq!((written, fixed), (false, false));
        assert_eq!(
            entry_updated_at(&path),
            before,
            "a no-op fix on the moved file must not re-mark it for sync"
        );
        assert_eq!(
            calls.lock().unwrap().len(),
            0,
            "the second fix notified nothing: {:?}",
            calls.lock().unwrap()
        );
    }

    /// A no-op modify on the canonical path neither renames, writes nor
    /// notifies: the file is already where it belongs and its content is
    /// already on disk (#326).
    #[test]
    fn update_entry_of_an_unchanged_entry_notifies_nothing() {
        let (_dir, mut _entry, path, calls) = renamed_entry_with_observer();

        let before = entry_updated_at(&path);
        let fields = EntryFields {
            title: None,
            body: None,
            parent: UpdateOption::Unchanged,
            slug: None,
            tags: None,
            task_due: None,
            task_status: None,
            task_started_at: None,
            task_closed_at: None,
            event_start: None,
            event_end: None,
            hidden: None,
        };
        // A fresh in-memory connection stands in for the cache's: the entry
        // titles are unique, so no duplicate-title check fires.
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        // Same observer the helper built, passed through explicitly.
        let observer: WriteObserver = {
            let calls = calls.clone();
            std::sync::Arc::new(move |paths: &[std::path::PathBuf]| {
                calls.lock().unwrap().push(paths.to_vec());
            })
        };
        let renamed = update_entry(&path, &conn, fields, Some(&observer)).unwrap();
        assert_eq!(renamed, None, "the file is already where it belongs");
        assert!(
            path.exists(),
            "the entry must still exist at the moved path"
        );
        assert_eq!(
            entry_updated_at(&path),
            before,
            "a no-op update must not re-mark it for sync"
        );
        // The helper's fix already notified once, for the move itself; the
        // no-op update must add nothing on top of that.
        assert_eq!(
            calls.lock().unwrap().len(),
            1,
            "only the helper's fix notified: {:?}",
            calls.lock().unwrap()
        );
    }

    /// A fix whose only defect is the path still moves the file back, and a
    /// rename alone is not a content change: `updated_at` stays (#326).
    #[test]
    fn fix_still_renames_an_unchanged_entry() {
        let tmp = tempfile::tempdir().unwrap();
        let id = GrainId::now_unix();
        let path = write_entry_file(tmp.path(), id, "same", "body");
        let before = entry_updated_at(&path);
        // Rename the file out from under the entry: the fix must move it back.
        let misnamed = path.with_file_name(format!("{id}_wrong.md"));
        std::fs::rename(&path, &misnamed).unwrap();
        let mut entry = read_entry(&misnamed).unwrap();
        entry.path = misnamed.clone();
        let (renamed, (written, fixed)) = fix_entry_mut(&mut entry, None).unwrap();
        assert_eq!(renamed, Some(path.clone()), "the file must move back");
        assert_eq!((written, fixed), (false, true), "only the path moved");
        assert!(path.exists());
        assert_eq!(
            entry_updated_at(&path),
            before,
            "a rename alone is not a content change"
        );
    }

    #[test]
    fn fix_syncs_a_missing_closed_at_and_refreshes_updated_at() {
        let tmp = tempfile::tempdir().unwrap();
        let path = write_entry_file(tmp.path(), GrainId::now_unix(), "task", "body");
        // Give the entry a task with a closed status and no closed_at.
        let mut entry = read_entry(&path).unwrap();
        entry.frontmatter.task = Some(TaskMeta {
            status: "done".to_owned(),
            due: None,
            started_at: None,
            closed_at: None,
            extra: IndexMap::new(),
        });
        std::fs::write(&path, render_entry(&entry)).unwrap();
        let before = entry_updated_at(&path);
        std::thread::sleep(std::time::Duration::from_millis(10));
        let (renamed, (written, fixed)) = fix_entry(&path, None).unwrap();
        assert_eq!(renamed, None);
        assert_eq!((written, fixed), (true, false), "the fill-in was written");
        assert!(
            entry_updated_at(&path) > before,
            "the sync timestamps are a real change: updated_at must refresh"
        );
        let entry = read_entry(&path).unwrap();
        let task = entry.frontmatter.task.unwrap();
        assert!(task.closed_at.is_some(), "closed_at must be filled in");
    }

    #[test]
    fn write_entry_of_an_unchanged_entry_keeps_updated_at() {
        let tmp = tempfile::tempdir().unwrap();
        let path = write_entry_file(tmp.path(), GrainId::now_unix(), "same", "body");
        let before = entry_updated_at(&path);
        std::thread::sleep(std::time::Duration::from_millis(10));
        let mut entry = read_entry(&path).unwrap();
        write_entry(&mut entry).unwrap();
        assert_eq!(
            entry.frontmatter.updated_at, before,
            "a save that changes nothing must not touch updated_at"
        );
        assert_eq!(entry_updated_at(&path), before);
    }

    #[test]
    fn write_entry_of_a_changed_entry_refreshes_updated_at() {
        let tmp = tempfile::tempdir().unwrap();
        let path = write_entry_file(tmp.path(), GrainId::now_unix(), "changed", "body");
        let before = entry_updated_at(&path);
        std::thread::sleep(std::time::Duration::from_millis(10));
        let mut entry = read_entry(&path).unwrap();
        entry.frontmatter.title = "a new title".to_owned();
        write_entry(&mut entry).unwrap();
        assert!(entry_updated_at(&path) > before);
    }

    #[test]
    fn write_entry_tolerates_a_renderer_format_difference() {
        // The on-disk file uses the old list indentation; the current renderer
        // would write `  - x`. Parsed values are equal, so nothing is written
        // and updated_at stays.
        let tmp = tempfile::tempdir().unwrap();
        let id = GrainId::now_unix();
        let dir = tmp.path().join("2026");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{id}_tags.md"));
        std::fs::write(
            &path,
            format!("---\nid: '{id}'\ntags:\n- rust\n- cli\n---\nbody\n"),
        )
        .unwrap();
        let before = entry_updated_at(&path);
        std::thread::sleep(std::time::Duration::from_millis(10));
        let mut entry = read_entry(&path).unwrap();
        write_entry(&mut entry).unwrap();
        let after_text = std::fs::read_to_string(&path).unwrap();
        assert!(
            after_text.contains("- rust"),
            "the file must keep its old formatting: {after_text}"
        );
        assert_eq!(entry_updated_at(&path), before);
    }

    /// `resolve_parent_id` must reject an id that names no entry, exactly as
    /// it already rejects an unknown title or path. Before the fix the
    /// `EntryRef::Id` arm passed its id straight through, so `--parent @<id>`
    /// wrote a `parent_id` no entry ever had.
    #[test]
    fn resolve_parent_id_rejects_an_id_that_names_no_entry() {
        let conn = parent_test_conn();
        let ghost = GrainId::now_unix();

        let err = resolve_parent_id(&conn, Some(&EntryRef::Id(ghost))).unwrap_err();
        assert!(
            matches!(err, Error::EntryNotFound(ref id) if *id == ghost.to_string()),
            "a missing id must be reported as EntryNotFound, got {err:?}"
        );
    }

    /// The valid case still resolves, so the check above is not simply
    /// "always error".
    #[test]
    fn resolve_parent_id_accepts_an_id_that_names_an_entry() {
        let conn = parent_test_conn();
        let id = GrainId::now_unix();
        let path = std::env::temp_dir().join(format!("{}-parent.md", id));
        let now = jiff::Timestamp::now();
        let entry = crate::entry::Entry {
            path: path.clone(),
            frontmatter: crate::entry::Frontmatter {
                id,
                parent_id: None,
                title: "p".into(),
                slug: String::new(),
                created_at: now,
                updated_at: now,
                tags: Vec::new(),
                task: None,
                event: None,
                hidden: None,
                extra: indexmap::IndexMap::new(),
            },
            body: "body".into(),
        };
        std::fs::write(&path, crate::parser::render_entry(&entry)).unwrap();
        cache::upsert_entry_from_path(&conn, &path).unwrap();

        assert_eq!(
            resolve_parent_id(&conn, Some(&EntryRef::Id(id))).unwrap(),
            Some(id)
        );
        let _ = std::fs::remove_file(&path);
    }

    fn parent_test_conn() -> rusqlite::Connection {
        cache::test_conn()
    }
}
