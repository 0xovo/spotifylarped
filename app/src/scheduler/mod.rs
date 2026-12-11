//! Pacing scheduler. Pure logic: it plans automated listening
//! against the harm-reduction caps from the algorithm research. It makes no
//! Spotify calls; playback control executes the
//! plans produced here through the `SpotifyEngine` seam.
//!
//! Hard rules, enforced in code and unit-tested at their boundaries:
//! - Yearly minutes target paced over the Wrapped window Jan 1 to Nov 15.
//! - Automated target range 60-180 min/day; recommended limits 240 min/day
//!   and 1,100 min/week. The limits are guides, not locks: a target that
//!   needs more is paced as asked and the plan flags it AboveLimit.
//! - 4-6 active days/week, at least 1 silent day/week, at least 6 silent
//!   days per rolling 30 days, max 5 consecutive active days.
//! - Sessions 35-95 min, 1-3 per day, breaks of at least 90 min, starts
//!   inside a configurable habitual-hours window with jitter.
//! - Track picks play as weighted shuffle-without-replacement bags
//!   (weight = rank^0.7, top pick heaviest), per-track caps 3/day and
//!   12/week, no repeat within 10 tracks or 45 minutes, one artist at most
//!   40% of a day, 20-30% genuine-library mix.
//! - With a generated HabitsProfile attached, the
//!   calendar, session layout, and selection read their distributions
//!   from the profile: weekday leans, extra days off, irregular gaps,
//!   in-session pauses, and early endings. Breaks only ever reduce or
//!   shift listening; the pattern rules above still shape the days the
//!   profile draws.
//! - The profile follows the listening-habits research:
//!   7 archetypes with per-archetype trait ranges, Weibull/log-normal
//!   session lengths, start times from the weekday/weekend start waves
//!   with a chronotype shift, and a Markov-modulated Beta skip model
//!   with Lamere-curve timing. Provenance flags ([S]/[D]/[E]) live in
//!   habits.rs next to the constants they describe.

pub mod calendar;
pub mod eval;
pub mod habits;
pub mod model;
pub mod plan;
pub mod rng;
pub mod selection;
pub mod store;

pub use calendar::{generate_calendar, DayPlan, SessionPlan};
pub use habits::{
    Archetype, HabitsProfile, LengthFamily, PausePlan, SessionBreakPlan, SkipChain, SkipDecision,
    SkipHomeStyle, SkipStyle,
};
pub use plan::{compute_plan, minutes_in_active_window, total_logged, ManualOffset, Plan, PlanStatus};
pub use rng::Rng;
pub use model::{Context, DayRegime};
pub use selection::{select_day_playlist, LibrarySource, Pick, PicksOnlyLibrary};
pub use store::{SchedulerState, SchedulerStore};

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

/// Automated target range per active day (minutes).
pub const MIN_DAILY_TARGET: u32 = 60;
pub const MAX_DAILY_TARGET: u32 = 180;
/// Recommended limits, not locks. Pacing follows the target even past
/// these numbers; the plan layer reads them to flag an AboveLimit warning
/// so the user can see where the recommended line sits.
pub const RECOMMENDED_DAILY_LIMIT: u32 = 240;
pub const RECOMMENDED_WEEKLY_LIMIT: u32 = 1100;

pub const MIN_SESSION_MINUTES: u32 = 35;
pub const MAX_SESSION_MINUTES: u32 = 95;
pub const MAX_SESSIONS_PER_DAY: usize = 3;
pub const MIN_BREAK_MINUTES: u32 = 90;

pub const MAX_ACTIVE_DAYS_PER_WEEK: u32 = 6;
pub const MIN_SILENT_DAYS_PER_30: u32 = 6;
pub const MAX_CONSECUTIVE_ACTIVE: u32 = 5;

pub const MAX_TRACK_PLAYS_PER_DAY: u32 = 3;
pub const MAX_TRACK_PLAYS_PER_WEEK: u32 = 12;
pub const RECENCY_TRACKS: usize = 10;
pub const RECENCY_MINUTES: i64 = 45;
pub const MAX_ARTIST_SHARE: f64 = 0.40;

/// The Wrapped window for a year: Jan 1 to Nov 15 inclusive
/// (319 days in 2026; a leap year yields 320).
pub fn wrapped_window(year: i32) -> (NaiveDate, NaiveDate) {
    let start = NaiveDate::from_ymd_opt(year, 1, 1).expect("Jan 1 exists");
    let end = NaiveDate::from_ymd_opt(year, 11, 15).expect("Nov 15 exists");
    (start, end)
}

/// The Wrapped window in effect on `today`. Windows run Jan 1 to
/// Nov 15; once Nov 15 has passed, that year's Wrapped is settled and
/// the window in effect is next year's.
pub fn active_window(today: NaiveDate) -> (NaiveDate, NaiveDate) {
    let (_, end) = wrapped_window(today.year());
    if today > end {
        wrapped_window(today.year() + 1)
    } else {
        wrapped_window(today.year())
    }
}

/// One played track, as kept in the persistent history. Counters for every
/// cap (per-day, per-week, recency, artist share) derive from these records,
/// so the caps survive restarts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayRecord {
    pub track_id: String,
    pub artist: String,
    pub date: NaiveDate,
    /// Minutes from midnight of `date`; may exceed 1440 for sessions that
    /// start after midnight under the habitual window.
    pub start_minute: u32,
    pub duration_minutes: u32,
    /// Actual seconds heard, when the runner measured them. None on
    /// records written before this field existed (and on simulated
    /// history), which credit their whole minutes as before. A track
    /// skipped after two seconds credits two seconds, never its full
    /// duration: minutes today must not jump by whole songs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub played_seconds: Option<u32>,
}

impl PlayRecord {
    /// Absolute minute on a linear timeline, for recency comparisons.
    pub fn abs_minute(&self) -> i64 {
        self.date.num_days_from_ce() as i64 * 1440 + self.start_minute as i64
    }

    /// Seconds this record credits toward logged minutes.
    pub fn credited_seconds(&self) -> u64 {
        match self.played_seconds {
            Some(secs) => secs as u64,
            None => self.duration_minutes as u64 * 60,
        }
    }
}

use chrono::Datelike;

/// Tunables for the scheduler. Defaults follow the research spec.
#[derive(Debug, Clone, PartialEq)]
pub struct SchedulerConfig {
    /// Habitual window start, minutes from midnight (default 20:00).
    pub window_start_minute: u32,
    /// Habitual window length in minutes (default 480: 20:00 to 04:00).
    pub window_minutes: u32,
    /// Max jitter on the first session start, in minutes (default 50).
    pub jitter_minutes: u32,
    /// Genuine-library share of a day's plays, 0.20-0.30 (default 0.25).
    pub library_mix_ratio: f64,
    /// Seed for calendar and playlist generation.
    pub seed: u64,
    /// Generated listening-habits profile. When present,
    /// the calendar, session layout, and track selection read their
    /// distributions from it. `None` keeps the flat ranges.
    pub profile: Option<HabitsProfile>,
}

impl Default for SchedulerConfig {
    fn default() -> Self {
        Self {
            window_start_minute: 20 * 60,
            window_minutes: 480,
            jitter_minutes: 50,
            library_mix_ratio: 0.25,
            seed: 0x5eed_ca1e,
            profile: None,
        }
    }
}

impl SchedulerConfig {
    pub fn window_end_minute(&self) -> u32 {
        self.window_start_minute + self.window_minutes
    }

    /// Clamp the library mix into the specced 20-30% band.
    pub fn clamped_ratio(&self) -> f64 {
        self.library_mix_ratio.clamp(0.20, 0.30)
    }

    /// The library mix the selection actually uses: the profile's ratio
    /// when a profile is attached (already inside the band), else the
    /// clamped config ratio.
    pub fn effective_ratio(&self) -> f64 {
        match &self.profile {
            Some(profile) => profile.library_mix_ratio.clamp(0.20, 0.30),
            None => self.clamped_ratio(),
        }
    }

    /// Bag-weight exponent: the profile's around the 0.7 baseline.
    pub fn rank_exponent(&self) -> f64 {
        self.profile
            .as_ref()
            .map(|p| p.rank_weight_exponent)
            .unwrap_or(0.7)
    }

    /// Recency-penalty multiplier per same-day repeat: the profile's
    /// loyalty-derived factor, else the flat 0.5.
    pub fn recency_factor(&self) -> f64 {
        self.profile
            .as_ref()
            .map(|p| p.recency_penalty_factor())
            .unwrap_or(0.5)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapped_window_2026_is_319_days() {
        let (start, end) = wrapped_window(2026);
        assert_eq!((end - start).num_days() + 1, 319);
    }

    #[test]
    fn active_window_rolls_to_next_year_after_nov_15() {
        let d = |m: u32, day: u32| NaiveDate::from_ymd_opt(2026, m, day).unwrap();
        assert_eq!(active_window(d(6, 1)), wrapped_window(2026));
        assert_eq!(active_window(d(11, 14)), wrapped_window(2026));
        assert_eq!(active_window(d(11, 15)), wrapped_window(2026));
        assert_eq!(active_window(d(11, 16)), wrapped_window(2027));
        assert_eq!(active_window(d(12, 25)), wrapped_window(2027));
        let jan1 = NaiveDate::from_ymd_opt(2027, 1, 1).unwrap();
        assert_eq!(active_window(jan1), wrapped_window(2027));
    }

    #[test]
    fn library_ratio_clamps_to_spec_band() {
        let mut cfg = SchedulerConfig {
            library_mix_ratio: 0.5,
            ..Default::default()
        };
        assert_eq!(cfg.clamped_ratio(), 0.30);
        cfg.library_mix_ratio = 0.05;
        assert_eq!(cfg.clamped_ratio(), 0.20);
    }
}
