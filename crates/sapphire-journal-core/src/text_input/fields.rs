use jiff::Timestamp;
use sapphire_journal_api::DateOrTime;

use crate::{
    error::{Error, Result},
    period::parse_datetime,
};

/// Split a comma-separated tag string into a `Vec<String>`, trimming and dropping empties.
/// Returns `None` when the input is `None`, preserving the "leave tags untouched" semantics.
/// Used by MCP where tags arrive as a single string; CLI uses clap's value_delimiter and skips this.
pub fn parse_tags_csv(tags: Option<&str>) -> Option<Vec<String>> {
    tags.map(|s| {
        s.split(',')
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty())
            .collect()
    })
}

/// Parse an optional timestamp, mapping an empty (or whitespace-only) string
/// to `None` — "no value" — the same way [`parse_optional_date_or_time`]
/// does. An `entry_modify { task_started_at: "" }` is therefore not a
/// parse error but the empty update the callers' gates refuse.
pub fn parse_optional_datetime(s: Option<&str>) -> Result<Option<Timestamp>> {
    match s {
        Some(s) if !s.trim().is_empty() => parse_datetime(s.trim())
            .map(Some)
            .map_err(Error::InvalidInput),
        _ => Ok(None),
    }
}

/// Parse a `due` / event value, keeping a date-only input as a date (all day).
///
/// An empty (or whitespace-only) string parses to `None` — "no value":
/// MCP callers that carry fields as optional strings can send `""` for
/// "not set" without tripping the parser's error path. Note the contrast
/// with `parse_tags_csv`, where `""` is the documented *clear* signal
/// (`Some(vec![])`), not "no value" — the MCP gate keeps the two apart.
pub fn parse_optional_date_or_time(s: Option<&str>) -> Result<Option<DateOrTime>> {
    match s {
        Some(s) if !s.trim().is_empty() => s.trim().parse().map(Some).map_err(Error::InvalidInput),
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_csv_trims_and_drops_empties() {
        assert_eq!(
            parse_tags_csv(Some(" work, project ,,work ")),
            Some(vec![
                "work".to_owned(),
                "project".to_owned(),
                "work".to_owned()
            ])
        );
        assert_eq!(parse_tags_csv(None), None);
        assert_eq!(parse_tags_csv(Some("")), Some(vec![]));
    }

    #[test]
    fn a_date_only_value_stays_a_date() {
        let v = parse_optional_date_or_time(Some("2026-11-08"))
            .unwrap()
            .unwrap();
        assert!(v.is_date());
    }

    #[test]
    fn a_datetime_value_stays_a_time() {
        let v = parse_optional_date_or_time(Some("2026-11-08T10:00+09:00"))
            .unwrap()
            .unwrap();
        assert!(!v.is_date());
    }

    #[test]
    fn an_empty_or_whitespace_value_is_none() {
        assert_eq!(parse_optional_date_or_time(None).unwrap(), None);
        assert_eq!(parse_optional_date_or_time(Some("")).unwrap(), None);
        assert_eq!(parse_optional_date_or_time(Some("   ")).unwrap(), None);
    }

    #[test]
    fn garbage_is_an_error() {
        let err = parse_optional_date_or_time(Some("11/08")).unwrap_err();
        assert!(matches!(err, Error::InvalidInput(_)), "{err:?}");
    }

    #[test]
    fn a_datetime_timestamp_parses() {
        let v = parse_optional_datetime(Some("2026-11-08T10:00+09:00"))
            .unwrap()
            .unwrap();
        assert_eq!(v, "2026-11-08T10:00+09:00".parse::<Timestamp>().unwrap());
        assert_eq!(parse_optional_datetime(None).unwrap(), None);
    }

    #[test]
    fn a_datetime_empty_or_whitespace_value_is_none() {
        assert_eq!(parse_optional_datetime(Some("")).unwrap(), None);
        assert_eq!(parse_optional_datetime(Some("   ")).unwrap(), None);
    }
}
