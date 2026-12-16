//! The one binary's command line: the journal's verbs and the framework's,
//! flat at the top level (#300).

use clap::Parser as _;
use sapphire_journal_cli::cli::{Cli, Command, FrameworkCommand, FrameworkVerbs};
use sapphire_journal_cli::commands::config::ConfigCommand;

fn parse(args: &[&str]) -> Cli {
    Cli::try_parse_from(std::iter::once("sapphire-journal").chain(args.iter().copied()))
        .unwrap_or_else(|e| panic!("{args:?} should parse: {e}"))
}

#[test]
fn a_bare_invocation_prints_the_help() {
    // The framework's recommendation: nothing starts on a bare invocation;
    // the service manager starts the binary with `serve`.
    let err = Cli::try_parse_from(["sapphire-journal"])
        .err()
        .expect("a bare invocation does not parse");
    assert_eq!(
        err.kind(),
        clap::error::ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
    );
    assert!(matches!(
        parse(&["serve"]).command,
        Command::Framework(FrameworkVerbs(FrameworkCommand::Serve))
    ));
}

#[test]
fn the_framework_verbs_sit_at_the_top_level() {
    for args in [
        &["status"][..],
        &["service", "status"],
        &["workspace", "show"],
        &["workspace", "select", "/tmp/journal"],
        &["api-key", "list"],
        // The hidden alias `api-key` keeps for this release.
        &["external-device", "list"],
        &["update", "--check"],
        &["mcp"],
    ] {
        assert!(
            matches!(parse(args).command, Command::Framework(_)),
            "{args:?} should be a framework verb"
        );
    }
}

#[test]
fn the_bridge_verbs_are_gone() {
    // Workgroups went with the bridge (#442); embedding is `config`'s.
    for args in [&["workgroup", "list"][..], &["embedding", "show"]] {
        assert!(
            Cli::try_parse_from(std::iter::once("sapphire-journal").chain(args.iter().copied()))
                .is_err(),
            "{args:?} should no longer parse"
        );
    }
}

#[test]
fn the_journal_verbs_still_parse_beside_them() {
    assert!(matches!(
        parse(&["entry", "list", "today"]).command,
        Command::Entry { .. }
    ));
    assert!(matches!(
        parse(&["cache", "info"]).command,
        Command::Cache { .. }
    ));
    assert!(matches!(
        parse(&["config", "show"]).command,
        Command::Config {
            action: ConfigCommand::Show
        }
    ));
}

#[test]
fn config_holds_the_journal_show_and_the_framework_settings() {
    for args in [
        &["config", "list"][..],
        &["config", "get", "http.mcp.enabled"],
        &["config", "set", "http.mcp.enabled=true"],
        &["config", "unset", "http.mcp"],
    ] {
        assert!(
            matches!(
                parse(args).command,
                Command::Config {
                    action: ConfigCommand::Settings(_)
                }
            ),
            "{args:?} should be the framework's settings verb"
        );
    }
}

#[test]
fn the_journal_follows_the_server_not_a_directory() {
    // The server serves one journal; `workspace init|select` picks it.
    for args in [
        &["init", "/tmp/j"][..],
        &["--journal-dir", "/tmp/j", "entry", "list", "today"],
    ] {
        let parsed =
            Cli::try_parse_from(std::iter::once("sapphire-journal").chain(args.iter().copied()));
        assert!(parsed.is_err(), "{args:?} should no longer parse");
    }
    assert!(matches!(
        parse(&["workspace", "init", "/tmp/j"]).command,
        Command::Framework(_)
    ));
}

#[test]
fn the_old_embedding_cache_command_is_gone() {
    let parsed = Cli::try_parse_from(["sapphire-journal", "cache", "embed"]);
    assert!(parsed.is_err(), "`cache embed` is gone: the server embeds");
}

fn modify_fields(args: &[&str]) -> sapphire_journal_cli::commands::entry::EntryFields {
    let mut all = vec!["entry", "modify", "X"];
    all.extend_from_slice(args);
    match parse(&all).command {
        Command::Entry {
            action: sapphire_journal_cli::commands::entry::EntryCommand::Modify { fields, .. },
        } => fields,
        _ => panic!("expected entry modify"),
    }
}

#[test]
fn due_date_only_parses_as_date() {
    let fields = modify_fields(&["--task-due", "2026-11-08"]);
    let want = jiff::civil::date(2026, 11, 8);
    assert_eq!(
        fields.task_due,
        Some(sapphire_journal_api::DateOrTime::Date(want))
    );
}

#[test]
fn event_start_with_time_parses_as_datetime() {
    let fields = modify_fields(&["--event-start", "2026-11-08T09:00"]);
    // A time without an offset is read in this host's time zone.
    let want =
        sapphire_journal_api::time::from_local(jiff::civil::date(2026, 11, 8).at(9, 0, 0, 0))
            .unwrap();
    assert_eq!(
        fields.event_start,
        Some(sapphire_journal_api::DateOrTime::Time(want))
    );
}
fn new_fields(args: &[&str]) -> sapphire_journal_cli::commands::entry::EntryFields {
    let mut all = vec!["entry", "new"];
    all.extend_from_slice(args);
    match parse(&all).command {
        Command::Entry {
            action: sapphire_journal_cli::commands::entry::EntryCommand::New { fields },
        } => fields,
        _ => panic!("expected entry new"),
    }
}

fn filter_args(args: &[&str]) -> sapphire_journal_cli::commands::entry::EntryFilterArgs {
    let mut all = vec!["entry", "list"];
    all.extend_from_slice(args);
    match parse(&all).command {
        Command::Entry {
            action: sapphire_journal_cli::commands::entry::EntryCommand::List { filter, .. },
        } => filter,
        _ => panic!("expected entry list"),
    }
}

#[test]
fn event_end_with_time_parses_as_datetime() {
    let fields = modify_fields(&["--event-end", "2026-11-08T17:30"]);
    let want =
        sapphire_journal_api::time::from_local(jiff::civil::date(2026, 11, 8).at(17, 30, 0, 0))
            .unwrap();
    assert_eq!(
        fields.event_end,
        Some(sapphire_journal_api::DateOrTime::Time(want))
    );
}

#[test]
fn entry_new_carries_the_same_fields_as_modify() {
    let fields = new_fields(&["--title", "T", "--task-due", "2026-11-08"]);
    assert_eq!(fields.title.as_deref(), Some("T"));
    assert_eq!(
        fields.task_due,
        Some(sapphire_journal_api::DateOrTime::Date(jiff::civil::date(
            2026, 11, 8
        )))
    );
    // An unmodified field stays None rather than becoming an explicit empty value.
    assert!(fields.body.is_none());
    assert!(fields.event_end.is_none());
}

#[test]
fn a_malformed_date_is_rejected_at_parse_time() {
    for bad in ["not-a-date", "2026-13-01", "2026-11-8T9:0", ""] {
        let parsed = Cli::try_parse_from([
            "sapphire-journal",
            "entry",
            "modify",
            "X",
            "--task-due",
            bad,
        ]);
        assert!(
            parsed.is_err(),
            "`--task-due {bad}` should not parse as a date"
        );
    }
}

#[test]
fn an_unknown_sort_field_is_rejected_when_the_filter_is_built() {
    // `--sort-by` is a free-form string at the clap layer; the field name is
    // validated by `SortField::from_str` inside `build_filter`, which
    // `list_params` calls before anything is sent to the server. Pinned here so
    // the error text and the timing are both deliberate.
    let filter = filter_args(&["today", "--sort-by", "nonsense"]);
    let err = sapphire_journal_core::text_input::filter::build_filter((&filter).into())
        .expect_err("an unknown sort field is rejected");
    assert!(
        err.to_string().contains("nonsense"),
        "the error names the bad field: {err}"
    );

    let ok = filter_args(&["today", "--sort-by", "task_due"]);
    assert!(sapphire_journal_core::text_input::filter::build_filter((&ok).into()).is_ok());
}

#[test]
fn the_new_selectors_reach_the_filter() {
    let filter = filter_args(&["today", "--task-due", "--task-overdue"]);
    assert!(filter.task_due, "--task-due sets the selector");
    assert!(filter.task_overdue, "--task-overdue still sets its own");

    let plain = filter_args(&["today"]);
    assert!(!plain.task_due, "no flag, no selector");
    assert!(!plain.task_overdue);
}

#[test]
fn a_period_and_all_periods_are_mutually_exclusive_by_construction() {
    // `list_params` requires one of the two; clap itself takes both, so the
    // check is pinned here rather than at parse time.
    let filter = filter_args(&["today"]);
    assert!(filter.period.is_some());
    assert!(!filter.all_periods);

    let all = filter_args(&["--all-periods"]);
    assert!(all.period.is_none());
    assert!(all.all_periods);
}
