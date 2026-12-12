//! A test-only `tracing` subscriber that records events, and a way to run a
//! closure under it.
//!
//! The MCP call sites that warm the cache log through `tracing` — a failed
//! warm-up (`warn_upsert`) or a connection that will not even open
//! (`warn_conn_open`) — so a test that wants to assert on a log line has to
//! capture it. `tracing` events go to the *thread-local default* subscriber,
//! and [`with_recording`] installs one for the duration of `f` only — which
//! is what makes two tests recording in parallel safe: each gets a fresh sink
//! scoped to its own closure, with no process-global default and no shared
//! sink for one test to `clear()` between another's event and its read.
//!
//! This works because the call sites warn from the calling thread: a
//! connection that fails to open does so on that same thread.
//!
//! `sapphire-journal-core`'s own test tree carries an identical copy; the two
//! cannot share one file, since a `tests/` target of one crate is not
//! importable by the other. The trailing tests here guard the helper itself:
//! they run under *both* crates' copies, so a break in the thread-local
//! scoping shows up wherever this file is compiled.

use std::sync::{Arc, Mutex};

use tracing::Subscriber;
use tracing_subscriber::layer::{Context, SubscriberExt as _};
use tracing_subscriber::registry::LookupSpan;

/// One recorded event's fields, as `(field name, rendered value)` pairs.
pub type RecordedEvents = Arc<Mutex<Vec<Vec<(String, String)>>>>;

/// A `tracing` subscriber that records every event's fields.
#[derive(Clone, Default)]
pub struct Recording {
    events: RecordedEvents,
}

impl<S: Subscriber + for<'a> LookupSpan<'a>> tracing_subscriber::layer::Layer<S> for Recording {
    fn on_event(&self, event: &tracing::Event<'_>, _ctx: Context<'_, S>) {
        struct Fields(Vec<(String, String)>);
        impl tracing::field::Visit for Fields {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                self.0
                    .push((field.name().to_owned(), format!("{:?}", value)));
            }
        }
        let mut fields = Fields(Vec::new());
        event.record(&mut fields);
        self.events.lock().unwrap().push(fields.0);
    }
}

/// Run `f` under a fresh [`Recording`] subscriber, as *this thread's*
/// default, and return every event's fields it collected.
pub fn with_recording(f: impl FnOnce()) -> Vec<Vec<(String, String)>> {
    let events: RecordedEvents = Arc::new(Mutex::new(Vec::new()));
    let subscriber = tracing_subscriber::registry().with(Recording {
        events: Arc::clone(&events),
    });
    tracing::subscriber::with_default(subscriber, f);
    events.lock().unwrap().clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The subscriber records what the closure logs, and nothing before it.
    #[test]
    fn it_records_events_logged_inside_the_closure() {
        let events = with_recording(|| {
            tracing::warn!(path = "a.md", "cache: failed to warm an entry");
        });

        assert_eq!(
            events.len(),
            1,
            "exactly one event must be recorded; got {events:?}"
        );
        let fields = &events[0];
        assert!(
            fields
                .iter()
                .any(|(k, v)| k == "path" && v.contains("a.md")),
            "the path field must be recorded; got {fields:?}"
        );
    }

    /// Events logged outside the subscriber are not captured: the sink is
    /// scoped to `f`, so a second `with_recording` starts empty.
    #[test]
    fn a_second_closure_gets_a_fresh_sink() {
        let first = with_recording(|| {
            tracing::warn!(path = "a.md", "first");
        });
        let second = with_recording(|| {
            tracing::warn!(path = "b.md", "second");
        });

        assert_eq!(first.len(), 1, "the first closure records its own event");
        assert_eq!(
            second.len(),
            1,
            "the second closure must not see the first's event"
        );
        assert!(
            second[0].iter().any(|(_, v)| v.contains("b.md")),
            "the second closure records only its own; got {second:?}"
        );
    }
}
