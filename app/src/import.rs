//! Spotify's own data export: the endsong files from the privacy
//! download (Account data / Extended streaming history). Spotify's API
//! has no total-minutes endpoint anywhere, but this export is the
//! account's real history with exact per-play milliseconds, so it is
//! the one honest source of "how much have I actually listened".
//!
//! Parsing sums ms_played inside the Wrapped window in effect and
//! remembers the newest timestamp in the export, so the logged math in
//! scheduler::plan can add only the app plays that happened after the
//! export was made and never count a play twice.

use crate::error::{EngineError, Result};
use crate::scheduler::active_window;
use chrono::{DateTime, Datelike, NaiveDate, Utc};
use serde::{Deserialize, Serialize};

/// What an import boils down to: exact minutes inside one window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportedListening {
    /// Start year of the Wrapped window these minutes belong to.
    pub window_year: i32,
    /// Whole minutes listened inside that window, per the export.
    pub minutes: u64,
    /// Newest play timestamp in the export, unix seconds. App plays
    /// after this are not in the export yet and get added on top.
    pub latest_ts_unix: i64,
}

#[derive(Debug, Deserialize)]
struct EndsongEntry {
    ts: String,
    #[serde(default)]
    ms_played: u64,
    #[serde(default)]
    spotify_track_uri: Option<String>,
}

/// Parse one or more endsong file bodies into an ImportedListening for
/// the window in effect on `today`.
pub fn parse_streaming_history(
    contents: &[&str],
    today: NaiveDate,
    utc_offset_secs: i64,
) -> Result<ImportedListening> {
    let (start, end) = active_window(today);
    let mut total_ms: u64 = 0;
    let mut latest: Option<DateTime<Utc>> = None;
    // Overlapping endsong files in one import must not double-count:
    // the same play (timestamp, length, track) counts once.
    let mut seen: std::collections::HashSet<(String, u64, Option<String>)> =
        std::collections::HashSet::new();
    for body in contents {
        let entries: Vec<EndsongEntry> = serde_json::from_str(body).map_err(|e| {
            EngineError::InvalidConfig(format!(
                "that is not a Spotify streaming history file: {e}"
            ))
        })?;
        for entry in entries {
            // A row with a broken timestamp cannot be placed in any
            // window; skip it rather than sink the whole import.
            let Ok(ts) = DateTime::parse_from_rfc3339(&entry.ts) else {
                continue;
            };
            if !seen.insert((
                entry.ts.clone(),
                entry.ms_played,
                entry.spotify_track_uri.clone(),
            )) {
                continue;
            }
            let ts = ts.with_timezone(&Utc);
            if latest.map_or(true, |l| ts > l) {
                latest = Some(ts);
            }
            // Window membership is by local date, the same calendar
            // `today` came from; UTC dates shift plays across the
            // window edges for anyone east or west of Greenwich.
            let date = (ts + chrono::Duration::seconds(utc_offset_secs)).date_naive();
            if date >= start && date <= end {
                total_ms = total_ms.saturating_add(entry.ms_played);
            }
        }
    }
    let latest = latest.ok_or_else(|| {
        EngineError::InvalidConfig(
            "no usable plays in those files; pick the endsong_*.json files from the export".into(),
        )
    })?;
    Ok(ImportedListening {
        window_year: start.year(),
        minutes: total_ms / 60_000,
        latest_ts_unix: latest.timestamp(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    // Hand-made endsong rows: two inside the 2026 window, one in the
    // 2025 window (before it), one after Nov 15 (outside it), plus the
    // extra fields real exports carry, which must be ignored.
    const FIXTURE: &str = r#"[
      {"ts": "2026-03-01T20:00:00Z", "ms_played": 1800000, "master_metadata_track_name": "A", "spotify_track_uri": "spotify:track:x"},
      {"ts": "2026-06-15T21:30:00Z", "ms_played": 3600000, "master_metadata_track_name": "B"},
      {"ts": "2025-05-01T20:00:00Z", "ms_played": 7200000, "master_metadata_track_name": "Old"},
      {"ts": "2026-12-01T20:00:00Z", "ms_played": 7200000, "master_metadata_track_name": "TooLate"}
    ]"#;

    #[test]
    fn import_sums_only_the_active_window() {
        let imp = parse_streaming_history(&[FIXTURE], d(2026, 6, 20), 0).unwrap();
        assert_eq!(imp.window_year, 2026);
        // 30 + 60 minutes inside the window; the 2025 and December
        // rows are real plays but not this window's.
        assert_eq!(imp.minutes, 90);
        // The newest timestamp is the export's edge, wherever it sits.
        assert_eq!(imp.latest_ts_unix, 1796155200); // 2026-12-01T20:00:00Z
    }

    #[test]
    fn import_in_december_targets_next_years_window() {
        let imp = parse_streaming_history(&[FIXTURE], d(2026, 12, 25), 0).unwrap();
        assert_eq!(imp.window_year, 2027);
        // Nothing in the fixture falls inside the 2027 window.
        assert_eq!(imp.minutes, 0);
    }

    #[test]
    fn import_dedupes_overlapping_files() {
        let once = parse_streaming_history(&[FIXTURE], d(2026, 6, 20), 0).unwrap();
        let twice = parse_streaming_history(&[FIXTURE, FIXTURE], d(2026, 6, 20), 0).unwrap();
        assert_eq!(once.minutes, twice.minutes);
    }

    #[test]
    fn import_rejects_files_that_are_not_endsong() {
        assert!(parse_streaming_history(&["{\"hello\": 1}"], d(2026, 6, 20), 0).is_err());
        assert!(parse_streaming_history(&["[]"], d(2026, 6, 20), 0).is_err());
        assert!(parse_streaming_history(&[], d(2026, 6, 20), 0).is_err());
    }
}
