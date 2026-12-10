//! Plan math: pace a yearly minutes target across the Wrapped window
//! in effect (Jan 1 to Nov 15; after Nov 15 the window in effect is
//! next year's, and the pace targets that one).
//!
//! The verdict is explicit. The recommended limits (240 min/day,
//! 1,100 min/week) are guides, not locks: a target that needs a faster
//! pace is planned at that pace and flagged `AboveLimit`, so the user
//! sees the warning and decides. Missed days roll forward into the same
//! math; the pace rises, the target never moves.

use super::calendar::{absolute_ceiling, generate_calendar};
use super::{
    active_window, PlayRecord, SchedulerConfig, MAX_DAILY_TARGET, MAX_SESSIONS_PER_DAY,
    MAX_SESSION_MINUTES,
};
use crate::import::ImportedListening;
use chrono::{Datelike, NaiveDate};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanStatus {
    /// Target already met by logged minutes.
    Achieved,
    /// Reachable within the 60-180 min/day target range.
    Feasible,
    /// Reachable only above the 180 target range, still inside the
    /// recommended limits (240/day, 1,100/week).
    Stretched,
    /// The pace this target needs runs past the recommended limits. The
    /// plan still paces at `required_per_day`; this status is the
    /// warning, not a refusal.
    AboveLimit { required_per_day: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub status: PlanStatus,
    pub target_minutes: u64,
    pub minutes_logged: u64,
    pub remaining_minutes: u64,
    /// The window this plan paces to: the one in effect today, which is
    /// next year's window once Nov 15 has passed.
    pub window_start: NaiveDate,
    pub window_end: NaiveDate,
    /// Days until the window opens; 0 once it has.
    pub days_until_open: i64,
    pub days_elapsed: i64,
    pub days_remaining: i64,
    /// Active days in the remaining window under the normal calendar.
    pub planned_active_days: u64,
    /// Required automated minutes per remaining active day (the pacing
    /// figure the calendar is generated with). None when achieved or when
    /// no active days remain.
    pub minutes_per_active_day: Option<u32>,
    /// Total automated minutes the recommended limits would allow in
    /// the remaining window. A guide figure for the verdicts, not a cap
    /// on the plan itself.
    pub ceiling_remaining_minutes: u64,
    /// Set when a scheduling default (the usual session pattern) had to
    /// give way so the pace could follow the target.
    pub note: Option<String>,
}

/// Minutes from the play history that fall inside the window in effect
/// on `today`. Plays outside the window do not count toward it, so a
/// December play aimed at a window that has not opened yet leaves that
/// window's logged figure at zero until the window opens.
pub fn minutes_in_active_window(records: &[PlayRecord], today: NaiveDate) -> u64 {
    let (start, end) = active_window(today);
    records
        .iter()
        .filter(|r| r.date >= start && r.date <= end && r.date <= today)
        .map(|r| r.credited_seconds())
        .sum::<u64>()
        / 60
}

/// Minutes the user says they already listened in a window, typed in
/// by hand in Settings. The fallback for when there is no Spotify data
/// import; tagged with its window year so last year's figure cannot
/// leak into this year's plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManualOffset {
    pub minutes: u64,
    pub window_year: i32,
}

/// A play record's start as a unix timestamp. Records keep a local
/// date plus minutes from local midnight, so the caller supplies the
/// local UTC offset; the export timestamps it is compared against are
/// UTC. (start_minute can run past 1440 for after-midnight sessions;
/// the arithmetic just carries into the next day, which is correct.)
fn record_unix(rec: &PlayRecord, utc_offset_secs: i64) -> i64 {
    // num_days_from_ce of 1970-01-01, the unix epoch.
    const UNIX_EPOCH_DAY: i64 = 719_163;
    (rec.date.num_days_from_ce() as i64 - UNIX_EPOCH_DAY) * 86_400
        + rec.start_minute as i64 * 60
        - utc_offset_secs
}

/// The one logged figure the plan and the Settings screen agree on.
///
/// With an import for the active window, the import is the truth up to
/// the export's newest timestamp, and only app plays after that moment
/// are added (the export already contains the earlier ones, the app's
/// included, so adding them again would count them twice). Without an
/// import, the hand-typed offset for this window rides on top of the
/// app's own minutes in the window. Figures tagged with another
/// window's year are ignored entirely.
pub fn total_logged(
    records: &[PlayRecord],
    today: NaiveDate,
    import: Option<&ImportedListening>,
    manual: Option<&ManualOffset>,
    utc_offset_secs: i64,
) -> u64 {
    let (start, end) = active_window(today);
    let window_year = start.year();
    if let Some(imp) = import.filter(|i| i.window_year == window_year) {
        let after_export: u64 = records
            .iter()
            .filter(|r| r.date >= start && r.date <= end && r.date <= today)
            .filter(|r| record_unix(r, utc_offset_secs) > imp.latest_ts_unix)
            .map(|r| r.credited_seconds())
            .sum::<u64>()
            / 60;
        return imp.minutes + after_export;
    }
    let app_minutes = minutes_in_active_window(records, today);
    match manual.filter(|m| m.window_year == window_year) {
        Some(m) => app_minutes + m.minutes,
        None => app_minutes,
    }
}

pub fn compute_plan(
    target_minutes: u64,
    minutes_logged: u64,
    today: NaiveDate,
    cfg: &SchedulerConfig,
) -> Plan {
    let (start, end) = active_window(today);
    let days_until_open = if today < start {
        (start - today).num_days()
    } else {
        0
    };
    let days_elapsed = if today < start {
        0
    } else {
        (today - start).num_days() + 1
    };
    // Pacing runs from today, or from the day the window opens when it
    // has not opened yet; either way it spreads over the whole stretch
    // of window that is left.
    let pace_from = if today < start { start } else { today };
    let days_remaining = (end - pace_from).num_days() + 1;
    let remaining_minutes = target_minutes.saturating_sub(minutes_logged);

    if remaining_minutes == 0 {
        return Plan {
            status: PlanStatus::Achieved,
            target_minutes,
            minutes_logged,
            remaining_minutes,
            window_start: start,
            window_end: end,
            days_until_open,
            days_elapsed,
            days_remaining,
            planned_active_days: 0,
            minutes_per_active_day: None,
            ceiling_remaining_minutes: 0,
            note: None,
        };
    }

    let ceiling = absolute_ceiling(pace_from, end);

    // Active days under the normal-density calendar drive the pacing figure.
    let calendar = generate_calendar(pace_from, end, MAX_DAILY_TARGET, cfg);
    let planned_active_days = calendar.iter().filter(|d| d.active).count() as u64;

    let required_per_day = if planned_active_days > 0 {
        ceil_div(remaining_minutes, planned_active_days)
    } else {
        0
    };

    let (status, minutes_per_active_day, note) =
        if planned_active_days > 0 && required_per_day <= MAX_DAILY_TARGET as u64 {
            (PlanStatus::Feasible, Some(required_per_day as u32), None)
        } else if remaining_minutes <= ceiling.total_minutes && ceiling.effective_days > 0 {
            (
                PlanStatus::Stretched,
                Some(ceil_div(remaining_minutes, ceiling.effective_days) as u32),
                None,
            )
        } else if planned_active_days > 0 {
            // Past the recommended limits. The target wins: pace at the
            // required rate and let the status carry the warning. When
            // the pace outgrows the usual session envelope (3 sessions
            // of at most 95 minutes), the days run longer than the usual
            // pattern, and the plan says so.
            let note = if required_per_day > (MAX_SESSION_MINUTES * MAX_SESSIONS_PER_DAY as u32) as u64 {
                Some(
                    "Holding this pace means longer listening days than the usual session pattern."
                        .to_string(),
                )
            } else {
                None
            };
            (
                PlanStatus::AboveLimit {
                    required_per_day: required_per_day as u32,
                },
                Some(required_per_day as u32),
                note,
            )
        } else {
            (
                PlanStatus::AboveLimit { required_per_day: 0 },
                None,
                None,
            )
        };

    Plan {
        status,
        target_minutes,
        minutes_logged,
        remaining_minutes,
        window_start: start,
        window_end: end,
        days_until_open,
        days_elapsed,
        days_remaining,
        planned_active_days,
        minutes_per_active_day,
        ceiling_remaining_minutes: ceiling.total_minutes,
        note,
    }
}

fn ceil_div(a: u64, b: u64) -> u64 {
    if b == 0 {
        return a;
    }
    (a + b - 1) / b
}

#[cfg(test)]
mod tests {
    use super::super::RECOMMENDED_DAILY_LIMIT;
    use super::*;

    fn cfg() -> SchedulerConfig {
        SchedulerConfig::default()
    }

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn rec(y: i32, m: u32, day: u32, minutes: u32) -> PlayRecord {
        PlayRecord {
            track_id: "t".to_string(),
            artist: "a".to_string(),
            date: d(y, m, day),
            start_minute: 1200,
            duration_minutes: minutes,
            played_seconds: None,
        }
    }

    #[test]
    fn future_records_do_not_count_as_logged() {
        let records = vec![rec(2026, 6, 21, 500), rec(2026, 6, 20, 30)];
        assert_eq!(minutes_in_active_window(&records, d(2026, 6, 20)), 30);
        assert_eq!(total_logged(&records, d(2026, 6, 20), None, None, 0), 30);
    }

    #[test]
    fn hundred_thousand_is_above_limit_and_still_paces() {
        let plan = compute_plan(100_000, 0, d(2026, 1, 1), &cfg());
        match plan.status {
            PlanStatus::AboveLimit { required_per_day } => {
                assert!(required_per_day > RECOMMENDED_DAILY_LIMIT, "pace {required_per_day}");
                // The plan follows the target: the pacing figure is the
                // required pace itself, not a clamped one.
                assert_eq!(plan.minutes_per_active_day, Some(required_per_day));
            }
            other => panic!("expected AboveLimit, got {other:?}"),
        }
        assert_eq!(plan.days_remaining, 319);
        // The recommended-limit yardstick is still reported for context.
        assert!(plan.ceiling_remaining_minutes > 40_000);
        assert!(plan.ceiling_remaining_minutes < 55_000);
    }

    #[test]
    fn modest_target_is_feasible_inside_target_range() {
        let plan = compute_plan(30_000, 0, d(2026, 1, 1), &cfg());
        assert_eq!(plan.status, PlanStatus::Feasible);
        let per_day = plan.minutes_per_active_day.unwrap();
        assert!(per_day <= MAX_DAILY_TARGET, "per day {per_day}");
        assert!(plan.planned_active_days > 150);
    }

    #[test]
    fn achieved_when_logged_meets_target() {
        let plan = compute_plan(10_000, 10_500, d(2026, 3, 1), &cfg());
        assert_eq!(plan.status, PlanStatus::Achieved);
        assert_eq!(plan.remaining_minutes, 0);
    }

    #[test]
    fn mid_window_pacing_uses_remaining_days_only() {
        // 10,000 minutes left with ~5.5 months of window: comfortably paced.
        let plan = compute_plan(30_000, 20_000, d(2026, 6, 1), &cfg());
        assert_eq!(plan.status, PlanStatus::Feasible);
        let per_day = plan.minutes_per_active_day.unwrap();
        assert!(per_day <= MAX_DAILY_TARGET, "per day {per_day}");
        assert!(plan.days_elapsed > 150 && plan.days_elapsed < 160);
        assert_eq!(plan.window_start, d(2026, 1, 1));
        assert_eq!(plan.window_end, d(2026, 11, 15));
        assert_eq!(plan.days_until_open, 0);
    }

    #[test]
    fn missed_days_roll_forward_and_the_pace_just_rises() {
        // Same remaining target, later start: the per-day pace rises past
        // the recommended limit and the plan flags it instead of refusing.
        let early = compute_plan(48_000, 0, d(2026, 1, 1), &cfg());
        let late = compute_plan(48_000, 0, d(2026, 9, 1), &cfg());
        let early_pace = early.minutes_per_active_day.unwrap();
        assert!(early_pace <= RECOMMENDED_DAILY_LIMIT, "early per day {early_pace}");
        match late.status {
            PlanStatus::AboveLimit { required_per_day } => {
                assert!(required_per_day > early_pace);
                assert_eq!(late.minutes_per_active_day, Some(required_per_day));
            }
            other => panic!("expected AboveLimit, got {other:?}"),
        }
    }

    #[test]
    fn stretched_band_between_target_range_and_recommended_limits() {
        let plan = compute_plan(48_000, 0, d(2026, 1, 1), &cfg());
        assert_eq!(plan.status, PlanStatus::Stretched, "plan {plan:?}");
        let per_day = plan.minutes_per_active_day.unwrap();
        assert!(per_day > MAX_DAILY_TARGET, "per day {per_day}");
        assert!(per_day <= RECOMMENDED_DAILY_LIMIT, "per day {per_day}");
    }

    #[test]
    fn last_two_days_of_the_window_still_belong_to_it() {
        let nov14 = compute_plan(30_000, 0, d(2026, 11, 14), &cfg());
        assert_eq!(nov14.window_end, d(2026, 11, 15));
        assert_eq!(nov14.days_remaining, 2);
        assert_eq!(nov14.days_until_open, 0);

        let nov15 = compute_plan(30_000, 29_900, d(2026, 11, 15), &cfg());
        assert_eq!(nov15.window_start, d(2026, 1, 1));
        assert_eq!(nov15.window_end, d(2026, 11, 15));
        assert_eq!(nov15.days_remaining, 1);
        assert_eq!(nov15.remaining_minutes, 100);
    }

    #[test]
    fn after_nov_15_the_plan_targets_next_years_window() {
        let nov16 = compute_plan(30_000, 0, d(2026, 11, 16), &cfg());
        assert_eq!(nov16.window_start, d(2027, 1, 1));
        assert_eq!(nov16.window_end, d(2027, 11, 15));
        assert_eq!(nov16.days_until_open, 46);
        assert_eq!(nov16.days_elapsed, 0);
        assert_eq!(nov16.days_remaining, 319);
        // The pace spreads over the full upcoming window, so a normal
        // target is a normal plan, not a dead one.
        assert_eq!(nov16.status, PlanStatus::Feasible);
        assert!(nov16.minutes_per_active_day.is_some());
    }

    #[test]
    fn december_paces_over_the_full_upcoming_window() {
        let plan = compute_plan(30_000, 0, d(2026, 12, 25), &cfg());
        assert_eq!(plan.window_start, d(2027, 1, 1));
        assert_eq!(plan.window_end, d(2027, 11, 15));
        assert_eq!(plan.days_until_open, 7);
        assert_eq!(plan.days_elapsed, 0);
        assert_eq!(plan.days_remaining, 319);
        assert_eq!(plan.status, PlanStatus::Feasible);
        let per_day = plan.minutes_per_active_day.unwrap();
        assert!(per_day <= MAX_DAILY_TARGET, "per day {per_day}");

        // A heavy target in December warns the same way it does in
        // January: AboveLimit with a real pace, never a closed window.
        let heavy = compute_plan(100_000, 0, d(2026, 12, 25), &cfg());
        match heavy.status {
            PlanStatus::AboveLimit { required_per_day } => {
                assert!(required_per_day > RECOMMENDED_DAILY_LIMIT);
                assert_eq!(heavy.minutes_per_active_day, Some(required_per_day));
            }
            other => panic!("expected AboveLimit, got {other:?}"),
        }
    }

    #[test]
    fn new_years_day_opens_the_window_it_belongs_to() {
        let plan = compute_plan(30_000, 0, d(2027, 1, 1), &cfg());
        assert_eq!(plan.window_start, d(2027, 1, 1));
        assert_eq!(plan.window_end, d(2027, 11, 15));
        assert_eq!(plan.days_until_open, 0);
        assert_eq!(plan.days_elapsed, 1);
        assert_eq!(plan.days_remaining, 319);
    }

    #[test]
    fn record_unix_matches_a_known_timestamp() {
        // 2026-03-01 20:00 local at UTC+3 is 17:00 UTC.
        let r = PlayRecord {
            track_id: "t".into(),
            artist: "a".into(),
            date: d(2026, 3, 1),
            start_minute: 20 * 60,
            duration_minutes: 30,
            played_seconds: None,
        };
        let utc = chrono::DateTime::parse_from_rfc3339("2026-03-01T17:00:00Z")
            .unwrap()
            .timestamp();
        assert_eq!(record_unix(&r, 3 * 3600), utc);
        assert_eq!(record_unix(&r, 0), utc + 3 * 3600);
    }

    #[test]
    fn total_logged_prefers_the_import_and_adds_only_later_app_plays() {
        // Export edge: 2026-03-01T20:00:00Z, 90 minutes inside the
        // window. Records are local (UTC+3 in this test): the Feb 28
        // play is inside the export already, the Mar 2 play is not.
        let imp = ImportedListening {
            window_year: 2026,
            minutes: 90,
            latest_ts_unix: chrono::DateTime::parse_from_rfc3339("2026-03-01T20:00:00Z")
                .unwrap()
                .timestamp(),
        };
        let records = vec![rec(2026, 2, 28, 45), rec(2026, 3, 2, 30)];
        let manual = ManualOffset {
            minutes: 500,
            window_year: 2026,
        };
        // Import wins over the manual figure; 90 + the 30 after it.
        assert_eq!(
            total_logged(&records, d(2026, 3, 5), Some(&imp), Some(&manual), 3 * 3600),
            120
        );
    }

    #[test]
    fn total_logged_falls_back_to_manual_plus_app_minutes() {
        let records = vec![rec(2026, 2, 28, 45), rec(2026, 3, 2, 30)];
        let manual = ManualOffset {
            minutes: 500,
            window_year: 2026,
        };
        assert_eq!(
            total_logged(&records, d(2026, 3, 5), None, Some(&manual), 0),
            575
        );
        // No manual figure either: just the app's own minutes.
        assert_eq!(total_logged(&records, d(2026, 3, 5), None, None, 0), 75);
    }

    #[test]
    fn total_logged_ignores_figures_from_another_window() {
        let records = vec![rec(2026, 2, 28, 45)];
        let stale_import = ImportedListening {
            window_year: 2025,
            minutes: 90_000,
            latest_ts_unix: 0,
        };
        let stale_manual = ManualOffset {
            minutes: 90_000,
            window_year: 2025,
        };
        assert_eq!(
            total_logged(
                &records,
                d(2026, 3, 5),
                Some(&stale_import),
                Some(&stale_manual),
                0
            ),
            45
        );
    }

    #[test]
    fn plan_achieves_on_the_combined_logged_figure() {
        // 300 app minutes + 9,700 typed in by hand = the 10,000 target.
        let records = vec![rec(2026, 3, 1, 180), rec(2026, 3, 2, 120)];
        let logged = total_logged(
            &records,
            d(2026, 3, 5),
            None,
            Some(&ManualOffset {
                minutes: 9_700,
                window_year: 2026,
            }),
            0,
        );
        assert_eq!(logged, 10_000);
        let plan = compute_plan(10_000, logged, d(2026, 3, 5), &cfg());
        assert_eq!(plan.status, PlanStatus::Achieved);
        assert_eq!(plan.remaining_minutes, 0);
    }

    #[test]
    fn logged_minutes_count_only_inside_the_active_window() {
        let records = vec![
            rec(2026, 6, 1, 60),
            rec(2026, 12, 20, 40),
            rec(2027, 2, 1, 50),
        ];
        // Mid-window: only that window's plays count.
        assert_eq!(minutes_in_active_window(&records, d(2026, 6, 2)), 60);
        // December: the active window is 2027's and it has not opened,
        // so nothing counts toward it yet, not even December's own plays.
        // (The February record is dated after this "today"; a real
        // history never holds plays from the future.)
        assert_eq!(minutes_in_active_window(&records[..2], d(2026, 12, 25)), 0);
        // Inside the 2027 window: only its own plays count.
        assert_eq!(minutes_in_active_window(&records, d(2027, 3, 1)), 50);
    }
}
