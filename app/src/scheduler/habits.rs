//! Generated listening-habits profile.
//!
//! One profile is generated per user from a seed and then drives the
//! scheduler: calendar density and weekday rhythm, session timing,
//! in-session pauses, early session endings, and track-selection weights
//! all read their distributions from the profile instead of flat global
//! ranges, so one user's automated listening keeps one consistent set of
//! habits day after day.
//!
//! Retuned following the research report, section 7:
//! - The profile first draws one of 7 listener archetypes (a synthesis
//!   of the report's five typologies); every trait range comes from the
//!   report's §7 parameter table for that archetype.
//! - Session lengths sample from Weibull or log-normal distributions
//!   (right-skewed, mean above median), never a symmetric spread.
//! - Session start times sample from the report's synthesised 24-hour
//!   weekday/weekend start waves, shifted by a per-profile chronotype.
//! - Skips run through a two-state Markov chain: per-track probability
//!   is Beta-distributed per user, modulated by whether the previous
//!   track completed, and skip timing follows the published Lamere
//!   cumulative curve.
//!
//! Provenance flags match the report: [S] sourced, [D] derived from
//! sourced numbers, [E] educated estimate. Where the report flags the
//! evidence as thin (breaks, sessions/day, zero-days), the 
//! behaviour is kept and marked [E].
//!
//! The profile is a pacing/personality layer ONLY. Every hard cap from
//! earlier version (daily/weekly minute caps, per-track caps, recency
//! window, artist share, silent-day rules, 90-minute minimum breaks,
//! 35-95 minute sessions) stays a hard constraint on top of it:
//! generation clamps any out-of-range draw into its allowed band and
//! records the clamp in `clamps_applied`, and the consumers clamp again
//! at use time. Breaks only ever reduce or shift listening; unplayed
//! minutes roll forward through the normal plan math, never surged.

use super::rng::Rng;
use super::{MAX_SESSION_MINUTES, MIN_SESSION_MINUTES};
use serde::{Deserialize, Serialize};

/// Share of a day's session starts per hour of day, weekday.
/// [E] table, synthesised in research §2 from Edison diary data [S],
/// Heggli et al. time blocks [S] and Park et al. intensity curve [S];
/// calibrated, not published as a table. Weekday peak 15:00-16:00.
pub const WEEKDAY_START_WAVE: [f64; 24] = [
    2.5, 1.2, 0.6, 0.4, 0.4, 0.8, 2.2, 4.0, 5.0, 5.5, 5.8, 5.8, //
    5.2, 5.2, 5.5, 6.5, 6.2, 6.0, 5.8, 5.5, 5.2, 4.8, 4.2, 3.6,
];

/// Share of a day's session starts per hour of day, weekend.
/// [E] table, same synthesis as the weekday wave; weekend peak
/// 10:00-11:00 and a slower morning [S components]. The 23:00 value is a
/// Sat/Sun-daytime average; Fri/Sat late nights are handled by the
/// late-tail adjustment in `wave_weight` [E, per research §2 footnote].
pub const WEEKEND_START_WAVE: [f64; 24] = [
    4.0, 2.2, 1.2, 0.7, 0.5, 0.6, 1.2, 2.2, 3.5, 5.5, 7.5, 7.5, //
    7.8, 7.2, 6.8, 6.2, 5.8, 5.5, 5.2, 5.0, 4.8, 4.2, 3.2, 1.7,
];

/// Lamere (2014) cumulative skip probabilities over all plays [S]:
/// skipped within 5 s / 10 s / 30 s / before the track ends.
pub const SKIP_LT5S: f64 = 0.2414; // [S]
pub const SKIP_LT10S: f64 = 0.2897; // [S]
pub const SKIP_LT30S: f64 = 0.3505; // [S]
pub const SKIP_BEFORE_END: f64 = 0.486; // [S]

/// Markov modulation of next-track skip odds: multiplied by this after
/// a completed track (previous completion is the strongest non-skip
/// predictor [S direction, Brost et al.]; magnitude [E]).
pub const MARKOV_AFTER_COMPLETE: f64 = 0.7; // [E magnitude, S direction]
/// ...and by this after a skipped track (skip bursts [S direction]).
pub const MARKOV_AFTER_SKIP: f64 = 1.35; // [E magnitude, S direction]
/// Beta concentration for the per-user skip distribution: higher means
/// users sit closer to their archetype mean. [E]
pub const SKIP_BETA_CONCENTRATION: f64 = 12.0; // [E]

/// How a listener tends to skip: early in a track, late, or anywhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SkipStyle {
    EarlyBiased,
    LateBiased,
    Mixed,
}

/// Session-level skip style, the four Meggetto et al. types [S types].
/// A per-session draw in the research; here it is the profile's home
/// style and it fixes the timing bias (`SkipStyle`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SkipHomeStyle {
    Listener,
    ListenThenSkip,
    SkipThenListen,
    Skipper,
}

impl SkipHomeStyle {
    /// Timing bias implied by the home style [E mapping of S types].
    pub fn timing_style(self) -> SkipStyle {
        match self {
            SkipHomeStyle::Listener => SkipStyle::Mixed,
            SkipHomeStyle::ListenThenSkip => SkipStyle::LateBiased,
            SkipHomeStyle::SkipThenListen => SkipStyle::EarlyBiased,
            SkipHomeStyle::Skipper => SkipStyle::EarlyBiased,
        }
    }
}

/// Which fitted family session lengths sample from. Both are the
/// published best fits for real session lengths [S, research §1/§7].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LengthFamily {
    Weibull,
    LogNormal,
}

/// The 7 generator archetypes: combinations of the research's five
/// typologies (skip style, exploration style, involvement, taste
/// position, session posture) [E synthesis, research §6].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Archetype {
    BackgroundLeanBack,
    FocusedDailyRegular,
    RepeaterComfortExploiter,
    ExplorerHunter,
    SpecialistExplorer,
    OccasionalWeekend,
    NightOwl,
}

/// Per-archetype trait ranges, transcribed from research §7's parameter
/// table. Every range is a per-user draw: sample the trait from the
/// range, then sample behaviour from the trait.
#[derive(Debug, Clone, Copy)]
pub struct ArchetypeParams {
    /// [E, anchored to Ter Bogt involvement split - S]
    pub population_weight: f64,
    /// Active days per week, Beta-Binomial mean. [E]
    pub active_days: (f64, f64),
    /// Sessions per active day, NegBin mean. [D/E]
    pub sessions_per_day: (f64, f64),
    /// Session length median in minutes; family Weibull/log-normal [S].
    pub session_median_minutes: (f64, f64),
    /// Daily listening total in minutes on active days. [D/E]
    pub daily_minutes: (f64, f64),
    /// Chronotype shift vs the population wave, hours.
    pub chronotype_shift_hours: (f64, f64),
    /// Per-track early-skip (<30 s) probability, Beta mean.
    /// Population anchor 0.3505 [S].
    pub early_skip: (f64, f64),
    /// Per-track any-skip (before end) probability, Beta mean.
    /// Population anchor 0.486 [S].
    pub any_skip: (f64, f64),
    /// New-track share of plays, exploit regime. [E]
    pub new_track_exploit: (f64, f64),
    /// New-track share of plays, explore regime. [E]
    pub new_track_explore: (f64, f64),
    /// Explore-regime weekly Markov stay-probability. [E]
    pub explore_stay: (f64, f64),
    /// Share of plays from the user's top-20 tracks. [E, direction S]
    pub top20_repeat_share: (f64, f64),
    /// Same-track replay within a session, probability. [E]
    pub within_session_replay: (f64, f64),
    /// Repeat interval for a current favourite, log-normal median days;
    /// gaps grow per cycle [S direction, E multiplier].
    pub favourite_repeat_median_days: (f64, f64),
    /// Organic/library share of plays. [E, direction S - Anderson 2020]
    pub library_share: (f64, f64),
    /// P(long pause > 60 s) per track transition. [E]
    pub long_pause_probability: (f64, f64),
    /// Inter-session gap same day, log-normal median hours. [E]
    pub inter_session_gap_median_hours: (f64, f64),
    /// P(a gap of 7+ days happens in a month). [E]
    pub long_break_monthly_probability: (f64, f64),
    /// Weekend volume multiplier vs weekday. [E]
    pub weekend_volume_multiplier: (f64, f64),
    /// Seasonal amplitude on exploration, fraction. [E, direction S]
    pub seasonal_amplitude: (f64, f64),
    /// Home skip style [S types].
    pub home_skip_style: SkipHomeStyle,
}

impl Archetype {
    pub const ALL: [Archetype; 7] = [
        Archetype::BackgroundLeanBack,
        Archetype::FocusedDailyRegular,
        Archetype::RepeaterComfortExploiter,
        Archetype::ExplorerHunter,
        Archetype::SpecialistExplorer,
        Archetype::OccasionalWeekend,
        Archetype::NightOwl,
    ];

    /// Draw an archetype by population weight [E].
    pub fn draw(rng: &mut Rng) -> Self {
        let weights: Vec<f64> = Self::ALL.iter().map(|a| a.params().population_weight).collect();
        Self::ALL[rng.sample_categorical(&weights)]
    }

    /// The §7 parameter table row for this archetype.
    pub fn params(self) -> ArchetypeParams {
        use SkipHomeStyle::*;
        match self {
            Archetype::BackgroundLeanBack => ArchetypeParams {
                population_weight: 15.0,
                active_days: (5.0, 7.0),
                sessions_per_day: (1.0, 2.0),
                session_median_minutes: (60.0, 120.0),
                daily_minutes: (90.0, 240.0),
                chronotype_shift_hours: (0.0, 0.0),
                early_skip: (0.10, 0.25),
                any_skip: (0.25, 0.40),
                new_track_exploit: (0.05, 0.15),
                new_track_explore: (0.15, 0.30),
                explore_stay: (0.55, 0.70),
                top20_repeat_share: (0.30, 0.50),
                within_session_replay: (0.02, 0.06),
                favourite_repeat_median_days: (2.0, 7.0),
                library_share: (0.40, 0.60),
                long_pause_probability: (0.10, 0.20),
                inter_session_gap_median_hours: (3.0, 6.0),
                long_break_monthly_probability: (0.05, 0.15),
                weekend_volume_multiplier: (1.0, 1.2),
                seasonal_amplitude: (0.05, 0.05),
                home_skip_style: Listener,
            },
            Archetype::FocusedDailyRegular => ArchetypeParams {
                population_weight: 30.0,
                active_days: (5.0, 7.0),
                sessions_per_day: (2.0, 3.0),
                session_median_minutes: (30.0, 60.0),
                daily_minutes: (60.0, 150.0),
                chronotype_shift_hours: (-0.5, 0.0),
                early_skip: (0.25, 0.40),
                any_skip: (0.40, 0.55),
                new_track_exploit: (0.10, 0.25),
                new_track_explore: (0.25, 0.40),
                explore_stay: (0.60, 0.75),
                top20_repeat_share: (0.25, 0.40),
                within_session_replay: (0.03, 0.08),
                favourite_repeat_median_days: (1.0, 4.0),
                library_share: (0.55, 0.75),
                long_pause_probability: (0.05, 0.12),
                inter_session_gap_median_hours: (2.0, 5.0),
                long_break_monthly_probability: (0.10, 0.25),
                weekend_volume_multiplier: (0.9, 1.2),
                seasonal_amplitude: (0.05, 0.10),
                home_skip_style: Listener,
            },
            Archetype::RepeaterComfortExploiter => ArchetypeParams {
                population_weight: 20.0,
                active_days: (4.0, 6.0),
                sessions_per_day: (1.0, 3.0),
                session_median_minutes: (30.0, 75.0),
                daily_minutes: (60.0, 180.0),
                chronotype_shift_hours: (0.0, 0.5),
                early_skip: (0.15, 0.30),
                any_skip: (0.30, 0.50),
                new_track_exploit: (0.03, 0.12),
                new_track_explore: (0.10, 0.25),
                explore_stay: (0.50, 0.65),
                top20_repeat_share: (0.45, 0.65),
                within_session_replay: (0.08, 0.20),
                favourite_repeat_median_days: (0.5, 3.0),
                library_share: (0.70, 0.90),
                long_pause_probability: (0.05, 0.12),
                inter_session_gap_median_hours: (2.0, 5.0),
                long_break_monthly_probability: (0.10, 0.25),
                weekend_volume_multiplier: (1.0, 1.3),
                seasonal_amplitude: (0.0, 0.05),
                home_skip_style: Listener,
            },
            Archetype::ExplorerHunter => ArchetypeParams {
                population_weight: 12.0,
                active_days: (4.0, 6.0),
                sessions_per_day: (2.0, 4.0),
                session_median_minutes: (15.0, 45.0),
                daily_minutes: (45.0, 120.0),
                chronotype_shift_hours: (0.5, 1.0),
                early_skip: (0.40, 0.60),
                any_skip: (0.55, 0.70),
                new_track_exploit: (0.25, 0.45),
                new_track_explore: (0.45, 0.65),
                explore_stay: (0.65, 0.85),
                top20_repeat_share: (0.10, 0.25),
                within_session_replay: (0.01, 0.05),
                favourite_repeat_median_days: (3.0, 14.0),
                library_share: (0.45, 0.65),
                long_pause_probability: (0.02, 0.08),
                inter_session_gap_median_hours: (1.5, 4.0),
                long_break_monthly_probability: (0.15, 0.35),
                weekend_volume_multiplier: (1.1, 1.4),
                seasonal_amplitude: (0.10, 0.15),
                home_skip_style: Skipper,
            },
            Archetype::SpecialistExplorer => ArchetypeParams {
                population_weight: 8.0,
                active_days: (3.0, 6.0),
                sessions_per_day: (1.0, 3.0),
                session_median_minutes: (30.0, 60.0),
                daily_minutes: (45.0, 120.0),
                chronotype_shift_hours: (0.5, 1.0),
                early_skip: (0.35, 0.55),
                any_skip: (0.50, 0.65),
                new_track_exploit: (0.30, 0.50),
                new_track_explore: (0.50, 0.70),
                explore_stay: (0.65, 0.85),
                top20_repeat_share: (0.20, 0.35),
                within_session_replay: (0.03, 0.10),
                favourite_repeat_median_days: (2.0, 10.0),
                library_share: (0.60, 0.80),
                long_pause_probability: (0.03, 0.10),
                inter_session_gap_median_hours: (2.0, 5.0),
                long_break_monthly_probability: (0.20, 0.40),
                weekend_volume_multiplier: (1.0, 1.3),
                seasonal_amplitude: (0.05, 0.10),
                home_skip_style: SkipThenListen,
            },
            Archetype::OccasionalWeekend => ArchetypeParams {
                population_weight: 10.0,
                active_days: (1.0, 3.0),
                sessions_per_day: (1.0, 2.0),
                session_median_minutes: (20.0, 60.0),
                daily_minutes: (20.0, 90.0),
                chronotype_shift_hours: (1.0, 1.0), // weekend +1 h [S]
                early_skip: (0.25, 0.45),
                any_skip: (0.40, 0.60),
                new_track_exploit: (0.10, 0.30),
                new_track_explore: (0.25, 0.45),
                explore_stay: (0.50, 0.70),
                top20_repeat_share: (0.25, 0.45),
                within_session_replay: (0.03, 0.10),
                favourite_repeat_median_days: (3.0, 14.0),
                library_share: (0.40, 0.60),
                long_pause_probability: (0.05, 0.15),
                inter_session_gap_median_hours: (4.0, 8.0),
                long_break_monthly_probability: (0.50, 0.80),
                weekend_volume_multiplier: (2.0, 4.0),
                seasonal_amplitude: (0.05, 0.10),
                home_skip_style: ListenThenSkip,
            },
            Archetype::NightOwl => ArchetypeParams {
                population_weight: 5.0,
                active_days: (4.0, 7.0),
                sessions_per_day: (1.0, 2.0),
                session_median_minutes: (45.0, 120.0),
                daily_minutes: (60.0, 180.0),
                chronotype_shift_hours: (3.0, 5.0), // [E]
                early_skip: (0.15, 0.35),
                any_skip: (0.30, 0.50),
                new_track_exploit: (0.10, 0.25),
                new_track_explore: (0.20, 0.40),
                explore_stay: (0.55, 0.75),
                top20_repeat_share: (0.30, 0.50),
                within_session_replay: (0.04, 0.10),
                favourite_repeat_median_days: (1.0, 7.0),
                library_share: (0.50, 0.70),
                long_pause_probability: (0.08, 0.18),
                inter_session_gap_median_hours: (3.0, 6.0),
                long_break_monthly_probability: (0.10, 0.30),
                weekend_volume_multiplier: (1.1, 1.4),
                seasonal_amplitude: (0.0, 0.05),
                home_skip_style: Listener,
            },
        }
    }
}

/// One planned pause inside a session: after `after_minutes` of music,
/// playback pauses for `minutes` minutes. Pauses extend the session's
/// wall-clock span; they never add music minutes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PausePlan {
    pub after_minutes: u32,
    pub minutes: u32,
}

/// What the profile plans for one session's breaks: its pauses and, when
/// the session will end early, the minute at which it stops.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionBreakPlan {
    pub pauses: Vec<PausePlan>,
    pub early_end_minutes: Option<u32>,
}

/// A skip decision for one track, rolled against the profile through a
/// `SkipChain`. The playback layer asks for one of these per track.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkipDecision {
    /// Second into the track at which the skip happens. Skips are
    /// front-loaded [S]: most land in the first 30 seconds.
    pub at_seconds: u32,
    pub style: SkipStyle,
}

/// Raw, unclamped generation draws. `HabitsProfile::from_raw` turns
/// these into a valid profile, clamping every trait into its archetype
/// range (intersected with the global hard bands) and recording each
/// adjustment.
#[derive(Debug, Clone)]
pub struct RawProfile {
    pub archetype: Archetype,
    pub window_start_minute: f64,
    pub window_minutes: f64,
    pub start_jitter_minutes: f64,
    pub secondary_window_probability: f64,
    pub active_days_mean: f64,
    pub daily_minutes_tendency: f64,
    pub session_len_family: LengthFamily,
    pub session_len_median: f64,
    pub session_len_sigma: f64,
    pub session_len_weibull_k: f64,
    pub sessions_per_day_tendency: f64,
    pub any_skip_mean: f64,
    pub early_skip_mean: f64,
    pub new_track_share_exploit: f64,
    pub new_track_share_explore: f64,
    pub explore_stay_probability: f64,
    pub top20_repeat_share: f64,
    pub within_session_replay_probability: f64,
    pub favourite_repeat_median_days: f64,
    pub library_share: f64,
    pub library_mix_ratio: f64,
    pub long_pause_probability: f64,
    pub inter_session_gap_median_hours: f64,
    pub long_break_monthly_probability: f64,
    pub weekend_volume_multiplier: f64,
    pub seasonal_amplitude: f64,
    pub chronotype_shift_hours: f64,
    pub pause_probability: f64,
    pub pause_len_min: f64,
    pub pause_len_max: f64,
    pub rank_weight_exponent: f64,
    pub weekday_lean: [f64; 7],
    pub loyalty: f64,
    pub extra_day_off_probability: f64,
    pub early_end_probability: f64,
    pub early_end_min_fraction: f64,
}

/// A generated listening-habits profile. Persisted in the scheduler
/// store; the same seed always regenerates the identical profile.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HabitsProfile {
    pub seed: u64,
    /// The archetype drawn for this user; all trait ranges come from
    /// its §7 table row.
    pub archetype: Archetype,
    /// Primary active window start, minutes from midnight (may exceed
    /// 1440 for windows that begin after midnight). Product-shaped
    /// (evening/night: the app loops while the user sleeps or is AFK)
    /// [E product constraint]; start times inside the window follow
    /// the research start waves via `sample_window_start`.
    pub window_start_minute: u32,
    pub window_minutes: u32,
    /// Retained from earlier version; within-window start scatter is now
    /// handled by the wave sampler.
    pub start_jitter_minutes: u32,
    /// Probability that a day's sessions use the secondary (midday)
    /// window instead of the primary one.
    pub secondary_window_probability: f64,
    /// Mean active days per week for this user (Beta-Binomial mean in
    /// the research model). [E]
    pub active_days_mean: f64,
    /// The user's typical daily listening total on active days, a
    /// trait for pacing context; the plan math still owns the actual
    /// per-day minutes. [D/E]
    pub daily_minutes_tendency: f64,
    /// Session-length distribution: fitted family [S], per-user median
    /// from the archetype table, sigma 0.7-1.0 [S] for log-normal,
    /// shape k 0.8-1.2 [S] for Weibull.
    pub session_len_family: LengthFamily,
    pub session_len_median: f64,
    pub session_len_sigma: f64,
    pub session_len_weibull_k: f64,
    /// Lean for how many sessions a day gets; drawn from the archetype
    /// NegBin-mean range [D/E], hard-clamped to the 1-3 session cap.
    pub sessions_per_day_tendency: f64,
    /// Per-track skip probabilities (Beta means) for this user.
    pub any_skip_mean: f64,
    pub early_skip_mean: f64,
    pub skip_home_style: SkipHomeStyle,
    pub skip_style: SkipStyle,
    /// New-track share of plays in the exploit / explore regimes. [E]
    pub new_track_share_exploit: f64,
    pub new_track_share_explore: f64,
    /// Weekly Markov stay-probability of the explore regime. [E]
    pub explore_stay_probability: f64,
    /// Share of plays coming from the user's top-20 tracks. [E]
    pub top20_repeat_share: f64,
    pub within_session_replay_probability: f64,
    /// Log-normal median repeat interval for a current favourite, days.
    pub favourite_repeat_median_days: f64,
    /// Organic/library share of plays (research trait). [E]
    pub library_share: f64,
    /// Genuine-library share fed to track selection: the 
    /// hard band 0.20-0.30 applies to this slot regardless of the
    /// broader `library_share` trait above.
    pub library_mix_ratio: f64,
    /// P(long pause > 60 s) per track transition. [E]
    pub long_pause_probability: f64,
    /// Inter-session gap on the same day, log-normal median hours. [E]
    pub inter_session_gap_median_hours: f64,
    /// Mean extra break minutes beyond the 90-minute minimum, derived
    /// from `inter_session_gap_median_hours` [E derivation].
    pub gap_extra_mean_minutes: u32,
    /// P(a gap of 7+ days in a month). [E]
    pub long_break_monthly_probability: f64,
    pub weekend_volume_multiplier: f64,
    /// Seasonal amplitude on exploration, fraction. [E, direction S]
    pub seasonal_amplitude: f64,
    /// Per-profile shift of the start wave, hours. [E per archetype;
    /// weekend +1 h is S]
    pub chronotype_shift_hours: f64,
    /// In-session pause behaviour: thin evidence, ranges
    /// kept. [E]
    pub pause_probability: f64,
    pub pause_len_min: u32,
    pub pause_len_max: u32,
    /// Bag-weight exponent around the 0.7 baseline: higher means the
    /// top picks dominate more strongly.
    pub rank_weight_exponent: f64,
    /// Per-weekday activity lean, index 0 = Monday .. 6 = Sunday.
    pub weekday_lean: [f64; 7],
    /// 0 = variety-seeking (harsh recency penalty), 1 = loyal
    /// (repeats forgiven quickly).
    pub loyalty: f64,
    /// Weekly probability of one extra silent day beyond the mandatory
    /// silent-day minimums.
    pub extra_day_off_probability: f64,
    pub early_end_probability: f64,
    /// An early-ending session stops somewhere between this fraction
    /// and 95% of its planned length.
    pub early_end_min_fraction: f64,
    /// Human-readable record of every clamp applied at generation.
    pub clamps_applied: Vec<String>,
}

fn draw_f(rng: &mut Rng, range: (f64, f64)) -> f64 {
    range.0 + rng.next_f64() * (range.1 - range.0)
}

fn clamp_f64(name: &str, value: f64, lo: f64, hi: f64, log: &mut Vec<String>) -> f64 {
    let clamped = value.clamp(lo, hi);
    if (clamped - value).abs() > 1e-12 {
        log.push(format!("{name}: {value:.3} clamped to {clamped:.3}"));
    }
    clamped
}

fn clamp_range(name: &str, value: f64, range: (f64, f64), log: &mut Vec<String>) -> f64 {
    clamp_f64(name, value, range.0, range.1, log)
}

fn clamp_u32(name: &str, value: f64, lo: u32, hi: u32, log: &mut Vec<String>) -> u32 {
    let raw = value.round();
    let clamped = raw.clamp(lo as f64, hi as f64);
    if (clamped - raw).abs() > 0.01 {
        log.push(format!("{name}: {raw:.0} clamped to {clamped:.0}"));
    }
    clamped as u32
}

impl HabitsProfile {
    /// Generate the profile for `seed`. Deterministic: the same seed
    /// always produces the identical profile.
    pub fn generate(seed: u64) -> Self {
        let mut rng = Rng::new(seed ^ 0x0BAD_5EED);
        let archetype = Archetype::draw(&mut rng);
        let p = archetype.params();
        // Habitual window: product-shaped (the app loops while the user
        // sleeps or is AFK), a night-leaning start (20:00-01:00) or an
        // evening-leaning one (17:00-21:00). [E, earlier version kept]
        let night = rng.next_f64() < 0.55;
        let window_start = if night {
            draw_f(&mut rng, (20.0 * 60.0, 25.0 * 60.0))
        } else {
            draw_f(&mut rng, (17.0 * 60.0, 21.0 * 60.0))
        };
        let session_len_family = if rng.next_f64() < 0.5 {
            LengthFamily::Weibull
        } else {
            LengthFamily::LogNormal
        };
        let pause_len_min = draw_f(&mut rng, (1.0, 12.0));
        let raw = RawProfile {
            archetype,
            window_start_minute: window_start,
            window_minutes: draw_f(&mut rng, (200.0, 660.0)),
            start_jitter_minutes: draw_f(&mut rng, (5.0, 110.0)),
            secondary_window_probability: draw_f(&mut rng, (0.0, 0.45)),
            active_days_mean: draw_f(&mut rng, p.active_days),
            daily_minutes_tendency: draw_f(&mut rng, p.daily_minutes),
            session_len_family,
            session_len_median: draw_f(&mut rng, p.session_median_minutes),
            session_len_sigma: draw_f(&mut rng, (0.7, 1.0)), // [S]
            session_len_weibull_k: draw_f(&mut rng, (0.8, 1.2)), // [S]
            sessions_per_day_tendency: draw_f(&mut rng, p.sessions_per_day),
            any_skip_mean: draw_f(&mut rng, p.any_skip),
            early_skip_mean: draw_f(&mut rng, p.early_skip),
            new_track_share_exploit: draw_f(&mut rng, p.new_track_exploit),
            new_track_share_explore: draw_f(&mut rng, p.new_track_explore),
            explore_stay_probability: draw_f(&mut rng, p.explore_stay),
            top20_repeat_share: draw_f(&mut rng, p.top20_repeat_share),
            within_session_replay_probability: draw_f(&mut rng, p.within_session_replay),
            favourite_repeat_median_days: draw_f(&mut rng, p.favourite_repeat_median_days),
            library_share: draw_f(&mut rng, p.library_share),
            library_mix_ratio: draw_f(&mut rng, (0.10, 0.40)),
            long_pause_probability: draw_f(&mut rng, p.long_pause_probability),
            inter_session_gap_median_hours: draw_f(&mut rng, p.inter_session_gap_median_hours),
            long_break_monthly_probability: draw_f(&mut rng, p.long_break_monthly_probability),
            weekend_volume_multiplier: draw_f(&mut rng, p.weekend_volume_multiplier),
            seasonal_amplitude: draw_f(&mut rng, p.seasonal_amplitude),
            chronotype_shift_hours: draw_f(&mut rng, p.chronotype_shift_hours),
            pause_probability: draw_f(&mut rng, (0.05, 0.60)),
            pause_len_min,
            pause_len_max: pause_len_min + draw_f(&mut rng, (2.0, 24.0)),
            rank_weight_exponent: draw_f(&mut rng, (0.35, 1.15)),
            weekday_lean: [
                draw_f(&mut rng, (0.0, 1.0)),
                draw_f(&mut rng, (0.0, 1.0)),
                draw_f(&mut rng, (0.0, 1.0)),
                draw_f(&mut rng, (0.0, 1.0)),
                draw_f(&mut rng, (0.0, 1.0)),
                draw_f(&mut rng, (0.0, 1.0)),
                draw_f(&mut rng, (0.0, 1.0)),
            ],
            loyalty: draw_f(&mut rng, (0.0, 1.0)),
            extra_day_off_probability: draw_f(&mut rng, (0.0, 0.50)),
            early_end_probability: draw_f(&mut rng, (0.0, 0.35)),
            early_end_min_fraction: draw_f(&mut rng, (0.40, 0.80)),
        };
        Self::from_raw(seed, &raw)
    }

    /// Build a valid profile from raw draws, clamping every trait into
    /// its archetype range (intersected with the global hard bands) and
    /// recording each clamp.
    pub fn from_raw(seed: u64, raw: &RawProfile) -> Self {
        let p = raw.archetype.params();
        let mut log: Vec<String> = Vec::new();
        let pause_len_min = clamp_u32("pause_len_min", raw.pause_len_min, 2, 10, &mut log);
        let pause_len_max = clamp_u32(
            "pause_len_max",
            raw.pause_len_max,
            pause_len_min + 2,
            30,
            &mut log,
        );
        let mut lean = [0.0f64; 7];
        for (i, v) in raw.weekday_lean.iter().enumerate() {
            lean[i] = clamp_f64(&format!("weekday_lean[{i}]"), *v, 0.0, 1.0, &mut log);
        }
        let any_skip_mean = clamp_range("any_skip_mean", raw.any_skip_mean, p.any_skip, &mut log);
        // An early skip is a subset of any skip: the early mean can
        // never exceed the any mean.
        let early_skip_mean = clamp_f64(
            "early_skip_mean",
            clamp_range("early_skip_mean", raw.early_skip_mean, p.early_skip, &mut log),
            0.0,
            any_skip_mean,
            &mut log,
        );
        // Sessions/day: archetype range, then the hard 1-3 session cap.
        let sessions_per_day_tendency = clamp_f64(
            "sessions_per_day_tendency",
            clamp_range(
                "sessions_per_day_tendency",
                raw.sessions_per_day_tendency,
                p.sessions_per_day,
                &mut log,
            ),
            1.0,
            MAX_SESSIONS_PER_DAY_HARD,
            &mut log,
        );
        let gap_median_hours = clamp_range(
            "inter_session_gap_median_hours",
            raw.inter_session_gap_median_hours,
            p.inter_session_gap_median_hours,
            &mut log,
        );
        // Extra minutes beyond the 90-minute minimum break, derived
        // from the gap median (mean sits a bit above the median for a
        // log-normal gap [E derivation]).
        let gap_extra_mean_minutes = clamp_u32(
            "gap_extra_mean_minutes",
            ((gap_median_hours * 60.0 - 90.0).max(0.0)) * 1.15,
            0,
            150,
            &mut log,
        );
        Self {
            seed,
            archetype: raw.archetype,
            window_start_minute: clamp_u32(
                "window_start_minute",
                raw.window_start_minute,
                12 * 60,
                26 * 60,
                &mut log,
            ),
            window_minutes: clamp_u32("window_minutes", raw.window_minutes, 300, 600, &mut log),
            start_jitter_minutes: clamp_u32(
                "start_jitter_minutes",
                raw.start_jitter_minutes,
                15,
                75,
                &mut log,
            ),
            secondary_window_probability: clamp_f64(
                "secondary_window_probability",
                raw.secondary_window_probability,
                0.0,
                0.45,
                &mut log,
            ),
            active_days_mean: clamp_range("active_days_mean", raw.active_days_mean, p.active_days, &mut log),
            daily_minutes_tendency: clamp_range(
                "daily_minutes_tendency",
                raw.daily_minutes_tendency,
                p.daily_minutes,
                &mut log,
            ),
            session_len_family: raw.session_len_family,
            session_len_median: clamp_range(
                "session_len_median",
                raw.session_len_median,
                p.session_median_minutes,
                &mut log,
            ),
            session_len_sigma: clamp_f64("session_len_sigma", raw.session_len_sigma, 0.7, 1.0, &mut log),
            session_len_weibull_k: clamp_f64(
                "session_len_weibull_k",
                raw.session_len_weibull_k,
                0.8,
                1.2,
                &mut log,
            ),
            sessions_per_day_tendency,
            any_skip_mean,
            early_skip_mean,
            skip_home_style: p.home_skip_style,
            skip_style: p.home_skip_style.timing_style(),
            new_track_share_exploit: clamp_range(
                "new_track_share_exploit",
                raw.new_track_share_exploit,
                p.new_track_exploit,
                &mut log,
            ),
            new_track_share_explore: clamp_range(
                "new_track_share_explore",
                raw.new_track_share_explore,
                p.new_track_explore,
                &mut log,
            ),
            explore_stay_probability: clamp_range(
                "explore_stay_probability",
                raw.explore_stay_probability,
                p.explore_stay,
                &mut log,
            ),
            top20_repeat_share: clamp_range(
                "top20_repeat_share",
                raw.top20_repeat_share,
                p.top20_repeat_share,
                &mut log,
            ),
            within_session_replay_probability: clamp_range(
                "within_session_replay_probability",
                raw.within_session_replay_probability,
                p.within_session_replay,
                &mut log,
            ),
            favourite_repeat_median_days: clamp_range(
                "favourite_repeat_median_days",
                raw.favourite_repeat_median_days,
                p.favourite_repeat_median_days,
                &mut log,
            ),
            library_share: clamp_range("library_share", raw.library_share, p.library_share, &mut log),
            library_mix_ratio: clamp_f64("library_mix_ratio", raw.library_mix_ratio, 0.20, 0.30, &mut log),
            long_pause_probability: clamp_range(
                "long_pause_probability",
                raw.long_pause_probability,
                p.long_pause_probability,
                &mut log,
            ),
            inter_session_gap_median_hours: gap_median_hours,
            gap_extra_mean_minutes,
            long_break_monthly_probability: clamp_range(
                "long_break_monthly_probability",
                raw.long_break_monthly_probability,
                p.long_break_monthly_probability,
                &mut log,
            ),
            weekend_volume_multiplier: clamp_range(
                "weekend_volume_multiplier",
                raw.weekend_volume_multiplier,
                p.weekend_volume_multiplier,
                &mut log,
            ),
            seasonal_amplitude: clamp_range(
                "seasonal_amplitude",
                raw.seasonal_amplitude,
                p.seasonal_amplitude,
                &mut log,
            ),
            chronotype_shift_hours: clamp_range(
                "chronotype_shift_hours",
                raw.chronotype_shift_hours,
                p.chronotype_shift_hours,
                &mut log,
            ),
            pause_probability: clamp_f64(
                "pause_probability",
                raw.pause_probability,
                0.05,
                0.60,
                &mut log,
            ),
            pause_len_min,
            pause_len_max,
            rank_weight_exponent: clamp_f64(
                "rank_weight_exponent",
                raw.rank_weight_exponent,
                0.40,
                1.10,
                &mut log,
            ),
            weekday_lean: lean,
            loyalty: clamp_f64("loyalty", raw.loyalty, 0.0, 1.0, &mut log),
            extra_day_off_probability: clamp_f64(
                "extra_day_off_probability",
                raw.extra_day_off_probability,
                0.0,
                0.50,
                &mut log,
            ),
            early_end_probability: clamp_f64(
                "early_end_probability",
                raw.early_end_probability,
                0.0,
                0.35,
                &mut log,
            ),
            early_end_min_fraction: clamp_f64(
                "early_end_min_fraction",
                raw.early_end_min_fraction,
                0.40,
                0.80,
                &mut log,
            ),
            clamps_applied: log,
        }
    }

    /// Recency-penalty multiplier applied per same-day repeat of a
    /// pick: loyal profiles forgive repeats (factor near 0.75),
    /// variety-seeking ones punish them (factor near 0.30). Matches
    /// the scheduler's flat 0.5 at loyalty ~0.44.
    pub fn recency_penalty_factor(&self) -> f64 {
        0.30 + 0.45 * self.loyalty
    }

    /// Weibull scale implied by the profile's median and shape:
    /// median = lambda * (ln 2)^(1/k). [D]
    pub fn weibull_lambda(&self) -> f64 {
        self.session_len_median / std::f64::consts::LN_2.powf(1.0 / self.session_len_weibull_k)
    }

    /// Sample a session length from the profile's fitted distribution,
    /// unclamped (the raw draw; may exceed the session band).
    pub fn sample_session_length_raw(&self, rng: &mut Rng) -> f64 {
        match self.session_len_family {
            LengthFamily::LogNormal => rng.sample_lognormal(self.session_len_median, self.session_len_sigma),
            LengthFamily::Weibull => rng.sample_weibull(self.session_len_weibull_k, self.weibull_lambda()),
        }
        .max(1.0)
    }

    /// Sample a session length, hard-clamped into the 35-95 minute
    /// session band (cap; the distribution's tail is cut
    /// by the cap, never accommodated by widening it).
    pub fn sample_session_length(&self, rng: &mut Rng) -> u32 {
        let sampled = self.sample_session_length_raw(rng).round();
        (sampled as i64).clamp(MIN_SESSION_MINUTES as i64, MAX_SESSION_MINUTES as i64) as u32
    }

    /// The 24-hour start wave for this profile: the population table
    /// (weekday or weekend) shifted by the chronotype. Index = clock
    /// hour 0-23. [E table + per-user shift]
    pub fn shifted_wave(&self, weekend: bool) -> [f64; 24] {
        let base = if weekend { WEEKEND_START_WAVE } else { WEEKDAY_START_WAVE };
        let shift = self.chronotype_shift_hours.round() as i32;
        let mut out = [0.0f64; 24];
        for (h, slot) in out.iter_mut().enumerate() {
            *slot = base[(h as i32 - shift).rem_euclid(24) as usize];
        }
        out
    }

    /// Sample a session start clock hour from the profile's wave.
    pub fn sample_start_hour(&self, rng: &mut Rng, weekend: bool) -> u32 {
        rng.sample_categorical(&self.shifted_wave(weekend)) as u32
    }

    /// Wave weight for one clock hour. On Fri/Sat late nights the
    /// 23:00-02:00 hours take the heavier of the two tables [E, per
    /// the research §2 footnote: evening block extends to 03:00-04:00].
    pub fn wave_weight(&self, clock_hour: u32, weekend: bool, late_tail: bool) -> f64 {
        let wave = self.shifted_wave(weekend);
        let w = wave[(clock_hour % 24) as usize];
        if late_tail && matches!(clock_hour % 24, 23 | 0 | 1 | 2) {
            let other = self.shifted_wave(!weekend)[(clock_hour % 24) as usize];
            w.max(other)
        } else {
            w
        }
    }

    /// Sample the first session's start minute inside
    /// [win_start, latest_start] (timeline minutes, may exceed 1440),
    /// weighted by the start wave: each clock-hour segment of the
    /// range contributes weight x length, then the minute is uniform
    /// inside the chosen segment.
    pub fn sample_window_start(
        &self,
        rng: &mut Rng,
        weekend: bool,
        late_tail: bool,
        win_start: u32,
        latest_start: u32,
    ) -> u32 {
        if latest_start <= win_start {
            return win_start;
        }
        let mut segments: Vec<(u32, u32, f64)> = Vec::new();
        let mut start = win_start;
        while start <= latest_start {
            let hour_end = (start / 60 + 1) * 60;
            let seg_end = hour_end.min(latest_start + 1);
            let weight = self.wave_weight((start / 60) % 24, weekend, late_tail)
                * (seg_end - start) as f64;
            segments.push((start, seg_end, weight));
            start = seg_end;
        }
        let weights: Vec<f64> = segments.iter().map(|s| s.2).collect();
        let (seg_start, seg_end, _) = segments[rng.sample_categorical(&weights)];
        if seg_end <= seg_start + 1 {
            seg_start
        } else {
            rng.range_u32(seg_start, seg_end - 1)
        }
    }

    /// Sample one inter-session gap's extra minutes beyond the
    /// 90-minute minimum break: the profile mean, varied by +-50%.
    pub fn sample_gap_extra(&self, rng: &mut Rng) -> u32 {
        let mean = self.gap_extra_mean_minutes as f64;
        (mean * (0.5 + rng.next_f64())).round() as u32
    }

    /// Plan one session's breaks: its pauses and a possible early end.
    /// Pauses sit strictly inside the session and never past an early
    /// end. Breaks only reduce or delay music; they never add any.
    /// (Pause evidence is thin [E], so pauses stay rare.)
    pub fn plan_session_breaks(&self, session_minutes: u32, rng: &mut Rng) -> SessionBreakPlan {
        let early_end_minutes = if session_minutes >= 20
            && rng.next_f64() < self.early_end_probability
        {
            let fraction =
                self.early_end_min_fraction + rng.next_f64() * (0.95 - self.early_end_min_fraction);
            let at = ((session_minutes as f64 * fraction).floor() as u32).max(10);
            if at < session_minutes {
                Some(at)
            } else {
                None
            }
        } else {
            None
        };
        let audible_end = early_end_minutes.unwrap_or(session_minutes);

        let mut pauses: Vec<PausePlan> = Vec::new();
        if session_minutes >= 24 && rng.next_f64() < self.pause_probability {
            let first = PausePlan {
                after_minutes: rng.range_u32(8, session_minutes - 8),
                minutes: rng.range_u32(self.pause_len_min, self.pause_len_max),
            };
            if first.after_minutes < audible_end {
                pauses.push(first);
            }
            // A second, rarer pause on long sessions.
            if session_minutes >= 60 && rng.next_f64() < self.pause_probability * 0.4 {
                let second = PausePlan {
                    after_minutes: rng.range_u32(8, session_minutes - 8),
                    minutes: rng.range_u32(self.pause_len_min, self.pause_len_max),
                };
                let overlaps = pauses.iter().any(|p| {
                    second.after_minutes < p.after_minutes + p.minutes + 5
                        && p.after_minutes < second.after_minutes + second.minutes + 5
                });
                if !overlaps && second.after_minutes < audible_end {
                    pauses.push(second);
                }
            }
        }
        pauses.sort_by_key(|p| p.after_minutes);
        SessionBreakPlan {
            pauses,
            early_end_minutes,
        }
    }

    /// Beta parameters for this user's per-track skip probability.
    pub fn skip_beta_params(&self) -> (f64, f64) {
        let mean = self.any_skip_mean.clamp(0.01, 0.99);
        (
            mean * SKIP_BETA_CONCENTRATION,
            (1.0 - mean) * SKIP_BETA_CONCENTRATION,
        )
    }

    /// Share of this user's skips that land in the first 30 s: the
    /// early/any mean ratio, nudged by the timing style. The
    /// population value is 0.3505/0.486 = 0.72 [D from S].
    pub fn early_skip_share(&self) -> f64 {
        let share = if self.any_skip_mean > 0.0 {
            (self.early_skip_mean / self.any_skip_mean).clamp(0.30, 0.95)
        } else {
            0.72
        };
        match self.skip_style {
            SkipStyle::EarlyBiased => (share * 1.15).min(0.97),
            SkipStyle::LateBiased => share * 0.80,
            SkipStyle::Mixed => share,
        }
    }

    /// Roll a skip for one track with no session history (a fresh
    /// chain). Session playback should use a persistent `SkipChain`.
    pub fn roll_skip(&self, track_minutes: u32, rng: &mut Rng) -> Option<SkipDecision> {
        SkipChain::new().roll(self, track_minutes, rng)
    }
}

/// The hard sessions-per-day cap from earlier version, applied on top of
/// the archetype's sessions range.
const MAX_SESSIONS_PER_DAY_HARD: f64 = 3.0;

/// Two-state Markov skip chain for one session [research §3/§7]:
/// whether the previous track completed modulates the next track's
/// skip odds (down after a completion, up after a skip - skips are
/// bursty). Per-track base probability is drawn from the profile's
/// Beta; skip timing follows the Lamere curve [S].
#[derive(Debug, Clone, Default)]
pub struct SkipChain {
    prev_completed: Option<bool>,
    consecutive_skips: u32,
    position: u32,
}

impl SkipChain {
    pub fn new() -> Self {
        Self::default()
    }

    /// Roll the outcome for one track. `None` = the track plays
    /// through (and becomes the "previous completed" state).
    pub fn roll(
        &mut self,
        profile: &HabitsProfile,
        track_minutes: u32,
        rng: &mut Rng,
    ) -> Option<SkipDecision> {
        self.roll_in_context(
            profile,
            track_minutes,
            rng,
            super::model::Context::Comfort,
            0.5,
            0.3,
        )
    }

    /// Roll with session context: the stateful hazard from
    /// scheduler::model (context offset, familiarity, mismatch,
    /// position, skip-burst state) blended with the per-user Beta
    /// base rate and the two-state Markov modulation.
    pub fn roll_in_context(
        &mut self,
        profile: &HabitsProfile,
        track_minutes: u32,
        rng: &mut Rng,
        context: super::model::Context,
        familiarity01: f64,
        context_mismatch: f64,
    ) -> Option<SkipDecision> {
        let track_secs = track_minutes * 60;
        if track_secs < 30 {
            return None;
        }
        let (alpha, beta) = profile.skip_beta_params();
        let base = rng.sample_beta(alpha, beta).clamp(1e-6, 1.0 - 1e-6);
        let hazard = super::model::skip_probability(
            profile,
            context,
            &super::model::SkipHazardInputs {
                familiarity01,
                context_mismatch,
                position_in_session: self.position,
                consecutive_skips: self.consecutive_skips,
                recent_repeats: 0,
            },
        );
        // Blend Beta draw with hazard on the odds scale, then apply
        // Markov modulation for the previous outcome.
        let hazard = hazard.clamp(1e-6, 1.0 - 1e-6);
        let odds = (base / (1.0 - base)).sqrt() * (hazard / (1.0 - hazard)).sqrt();
        let multiplier = match self.prev_completed {
            Some(true) => MARKOV_AFTER_COMPLETE,
            Some(false) => MARKOV_AFTER_SKIP,
            None => 1.0,
        };
        let odds = odds * multiplier;
        let p = odds / (1.0 + odds);
        self.position += 1;
        if rng.next_f64() >= p {
            self.prev_completed = Some(true);
            self.consecutive_skips = 0;
            return None;
        }
        self.prev_completed = Some(false);
        self.consecutive_skips += 1;

        // Timing, conditional on a skip: mixture of early rejection,
        // mid-track boredom and near-end skip, calibrated to the
        // Lamere early share (see scheduler::model).
        let at_seconds = super::model::sample_skip_timing(profile, track_secs, rng);
        Some(SkipDecision {
            at_seconds: at_seconds.clamp(1, track_secs - 1),
            style: profile.skip_style,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Baseline raw draws, all inside the FocusedDailyRegular ranges,
    /// so `from_raw` records no clamps for them.
    fn raw_baseline() -> RawProfile {
        RawProfile {
            archetype: Archetype::FocusedDailyRegular,
            window_start_minute: 1260.0,
            window_minutes: 480.0,
            start_jitter_minutes: 50.0,
            secondary_window_probability: 0.2,
            active_days_mean: 6.0,
            daily_minutes_tendency: 100.0,
            session_len_family: LengthFamily::LogNormal,
            session_len_median: 45.0,
            session_len_sigma: 0.85,
            session_len_weibull_k: 1.0,
            sessions_per_day_tendency: 2.5,
            any_skip_mean: 0.48,
            early_skip_mean: 0.32,
            new_track_share_exploit: 0.18,
            new_track_share_explore: 0.32,
            explore_stay_probability: 0.68,
            top20_repeat_share: 0.32,
            within_session_replay_probability: 0.05,
            favourite_repeat_median_days: 2.5,
            library_share: 0.65,
            library_mix_ratio: 0.25,
            long_pause_probability: 0.08,
            inter_session_gap_median_hours: 3.5,
            long_break_monthly_probability: 0.18,
            weekend_volume_multiplier: 1.05,
            seasonal_amplitude: 0.07,
            chronotype_shift_hours: -0.25,
            pause_probability: 0.3,
            pause_len_min: 5.0,
            pause_len_max: 15.0,
            rank_weight_exponent: 0.7,
            weekday_lean: [0.5; 7],
            loyalty: 0.5,
            extra_day_off_probability: 0.25,
            early_end_probability: 0.15,
            early_end_min_fraction: 0.6,
        }
    }

    fn in_range(name: &str, v: f64, range: (f64, f64)) {
        assert!(
            v >= range.0 - 1e-12 && v <= range.1 + 1e-12,
            "{name} {v} outside archetype range {range:?}"
        );
    }

    fn assert_in_ranges(p: &HabitsProfile) {
        let a = p.archetype.params();
        assert!((12 * 60..=26 * 60).contains(&p.window_start_minute), "window start {}", p.window_start_minute);
        assert!((300..=600).contains(&p.window_minutes), "window minutes {}", p.window_minutes);
        assert!((15..=75).contains(&p.start_jitter_minutes));
        assert!((0.0..=0.45).contains(&p.secondary_window_probability));
        in_range("active_days_mean", p.active_days_mean, a.active_days);
        in_range("daily_minutes_tendency", p.daily_minutes_tendency, a.daily_minutes);
        in_range("session_len_median", p.session_len_median, a.session_median_minutes);
        assert!((0.7..=1.0).contains(&p.session_len_sigma), "sigma {}", p.session_len_sigma);
        assert!((0.8..=1.2).contains(&p.session_len_weibull_k), "k {}", p.session_len_weibull_k);
        in_range("sessions_per_day_tendency", p.sessions_per_day_tendency, a.sessions_per_day);
        assert!(p.sessions_per_day_tendency <= 3.0, "hard session cap");
        in_range("any_skip_mean", p.any_skip_mean, a.any_skip);
        in_range("early_skip_mean", p.early_skip_mean, a.early_skip);
        assert!(p.early_skip_mean <= p.any_skip_mean, "early is a subset of any");
        assert_eq!(p.skip_home_style, a.home_skip_style);
        assert_eq!(p.skip_style, a.home_skip_style.timing_style());
        in_range("new_track_share_exploit", p.new_track_share_exploit, a.new_track_exploit);
        in_range("new_track_share_explore", p.new_track_share_explore, a.new_track_explore);
        in_range("explore_stay_probability", p.explore_stay_probability, a.explore_stay);
        in_range("top20_repeat_share", p.top20_repeat_share, a.top20_repeat_share);
        in_range("within_session_replay_probability", p.within_session_replay_probability, a.within_session_replay);
        in_range("favourite_repeat_median_days", p.favourite_repeat_median_days, a.favourite_repeat_median_days);
        in_range("library_share", p.library_share, a.library_share);
        assert!((0.20..=0.30).contains(&p.library_mix_ratio), "mix {}", p.library_mix_ratio);
        in_range("long_pause_probability", p.long_pause_probability, a.long_pause_probability);
        in_range("inter_session_gap_median_hours", p.inter_session_gap_median_hours, a.inter_session_gap_median_hours);
        assert!(p.gap_extra_mean_minutes <= 150);
        in_range("long_break_monthly_probability", p.long_break_monthly_probability, a.long_break_monthly_probability);
        in_range("weekend_volume_multiplier", p.weekend_volume_multiplier, a.weekend_volume_multiplier);
        in_range("seasonal_amplitude", p.seasonal_amplitude, a.seasonal_amplitude);
        in_range("chronotype_shift_hours", p.chronotype_shift_hours, a.chronotype_shift_hours);
        assert!((0.05..=0.60).contains(&p.pause_probability));
        assert!((2..=10).contains(&p.pause_len_min));
        assert!(p.pause_len_max >= p.pause_len_min + 2 && p.pause_len_max <= 30);
        assert!((0.40..=1.10).contains(&p.rank_weight_exponent));
        assert!(p.weekday_lean.iter().all(|v| (0.0..=1.0).contains(v)));
        assert!((0.0..=1.0).contains(&p.loyalty));
        assert!((0.0..=0.50).contains(&p.extra_day_off_probability));
        assert!((0.0..=0.35).contains(&p.early_end_probability));
        assert!((0.40..=0.80).contains(&p.early_end_min_fraction));
        let factor = p.recency_penalty_factor();
        assert!((0.30..=0.75).contains(&factor));
    }

    #[test]
    fn same_seed_regenerates_identical_profile() {
        for seed in [0u64, 1, 42, 0x5eed_ca1e, u64::MAX] {
            assert_eq!(HabitsProfile::generate(seed), HabitsProfile::generate(seed));
        }
    }

    #[test]
    fn different_seeds_give_meaningfully_different_profiles() {
        let profiles: Vec<HabitsProfile> = (1..=16).map(HabitsProfile::generate).collect();
        for (i, a) in profiles.iter().enumerate() {
            for b in profiles.iter().skip(i + 1) {
                assert_ne!(a, b);
            }
        }
        let starts: std::collections::HashSet<u32> =
            profiles.iter().map(|p| p.window_start_minute).collect();
        assert!(starts.len() >= 8, "only {} distinct window starts", starts.len());
        let medians: std::collections::HashSet<u64> =
            profiles.iter().map(|p| (p.session_len_median * 10.0) as u64).collect();
        assert!(medians.len() >= 8, "only {} distinct session medians", medians.len());
    }

    #[test]
    fn archetype_parameter_bounds_across_many_seeds() {
        for seed in 0..300u64 {
            assert_in_ranges(&HabitsProfile::generate(seed));
        }
    }

    #[test]
    fn archetype_draw_covers_all_seven() {
        let seen: std::collections::HashSet<Archetype> =
            (0..400u64).map(|s| HabitsProfile::generate(s).archetype).collect();
        assert_eq!(seen.len(), 7, "archetypes seen: {seen:?}");
    }

    #[test]
    fn out_of_range_draws_are_clamped_and_recorded() {
        let mut raw = raw_baseline();
        raw.session_len_median = 500.0;
        raw.any_skip_mean = 0.99;
        raw.early_skip_mean = 0.99;
        raw.sessions_per_day_tendency = 9.0;
        raw.library_mix_ratio = 0.02;
        raw.rank_weight_exponent = 1.9;
        raw.pause_len_min = 40.0;
        raw.early_end_probability = 0.9;
        let p = HabitsProfile::from_raw(7, &raw);
        assert_eq!(p.session_len_median, 60.0);
        assert_eq!(p.any_skip_mean, 0.55);
        assert_eq!(p.early_skip_mean, 0.40);
        assert_eq!(p.sessions_per_day_tendency, 3.0);
        assert_eq!(p.library_mix_ratio, 0.20);
        assert_eq!(p.rank_weight_exponent, 1.10);
        assert_eq!(p.pause_len_min, 10);
        assert_eq!(p.early_end_probability, 0.35);
        assert!(p.clamps_applied.len() >= 6, "clamps: {:?}", p.clamps_applied);
        assert!(p.clamps_applied.iter().any(|c| c.contains("session_len_median")));
        assert_in_ranges(&p);
    }

    #[test]
    fn in_range_draws_record_no_clamps() {
        let p = HabitsProfile::from_raw(3, &raw_baseline());
        assert!(p.clamps_applied.is_empty(), "clamps: {:?}", p.clamps_applied);
    }

    #[test]
    fn session_lengths_are_right_skewed() {
        let mut samples: Vec<f64> = Vec::new();
        for seed in 0..40u64 {
            let p = HabitsProfile::generate(seed);
            let mut rng = Rng::new(seed ^ 0x1234);
            for _ in 0..250 {
                samples.push(p.sample_session_length_raw(&mut rng));
            }
        }
        let mean = samples.iter().sum::<f64>() / samples.len() as f64;
        let mut sorted = samples.clone();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let median = sorted[sorted.len() / 2];
        assert!(
            mean > median * 1.05,
            "not right-skewed: mean {mean:.1}, median {median:.1}"
        );
        // The clamped sampler never leaves the hard session band.
        let p = HabitsProfile::generate(5);
        let mut rng = Rng::new(1);
        for _ in 0..500 {
            let len = p.sample_session_length(&mut rng);
            assert!((MIN_SESSION_MINUTES..=MAX_SESSION_MINUTES).contains(&len));
        }
    }

    #[test]
    fn start_hours_follow_weekday_and_weekend_waves() {
        let mut raw = raw_baseline();
        raw.chronotype_shift_hours = 0.0;
        let p = HabitsProfile::from_raw(3, &raw);
        let n = 20_000;
        let mut rng = Rng::new(77);
        let weekday: Vec<u32> = (0..n).map(|_| p.sample_start_hour(&mut rng, false)).collect();
        let weekend: Vec<u32> = (0..n).map(|_| p.sample_start_hour(&mut rng, true)).collect();
        let share = |v: &[u32], hours: &[u32]| {
            v.iter().filter(|h| hours.contains(h)).count() as f64 / v.len() as f64
        };
        // Weekend mornings are heavier (weekend peak 10:00-11:00).
        let wd_morning = share(&weekday, &[9, 10, 11]);
        let we_morning = share(&weekend, &[9, 10, 11]);
        assert!(we_morning > wd_morning, "weekend morning {we_morning:.3} !> weekday {wd_morning:.3}");
        // The 07:00 commute hour is a weekday thing.
        let wd_commute = share(&weekday, &[7]);
        let we_commute = share(&weekend, &[7]);
        assert!(wd_commute > we_commute, "weekday 07:00 {wd_commute:.3} !> weekend {we_commute:.3}");
    }

    #[test]
    fn window_starts_lean_early_in_a_night_window() {
        let p = HabitsProfile::from_raw(3, &raw_baseline());
        let mut rng = Rng::new(5);
        let starts: Vec<u32> = (0..2000)
            .map(|_| p.sample_window_start(&mut rng, false, false, 1260, 1500))
            .collect();
        assert!(starts.iter().all(|s| (1260..=1500).contains(s)));
        let mean = starts.iter().sum::<u32>() as f64 / starts.len() as f64;
        // The weekday wave declines across 21:00-00:00, so starts lean
        // before the window midpoint (1380).
        assert!(mean < 1380.0, "mean start {mean:.0}");
    }

    #[test]
    fn markov_chain_skips_less_after_a_completion() {
        let p = HabitsProfile::from_raw(3, &raw_baseline());
        let mut chain = SkipChain::new();
        let mut rng = Rng::new(31);
        let mut prev: Option<bool> = None; // Some(true) = previous skipped
        let (mut after_skip, mut after_skip_n) = (0u64, 0u64);
        let (mut after_done, mut after_done_n) = (0u64, 0u64);
        for _ in 0..20_000 {
            let skipped = chain.roll(&p, 4, &mut rng).is_some();
            match prev {
                Some(true) => {
                    after_skip_n += 1;
                    if skipped {
                        after_skip += 1;
                    }
                }
                Some(false) => {
                    after_done_n += 1;
                    if skipped {
                        after_done += 1;
                    }
                }
                None => {}
            }
            prev = Some(skipped);
        }
        let rate_after_skip = after_skip as f64 / after_skip_n as f64;
        let rate_after_done = after_done as f64 / after_done_n as f64;
        assert!(
            rate_after_done + 0.03 < rate_after_skip,
            "after completion {rate_after_done:.3}, after skip {rate_after_skip:.3}"
        );
    }

    #[test]
    fn skip_timing_follows_the_lamere_shape() {
        let mut raw = raw_baseline();
        raw.any_skip_mean = 0.55;
        raw.early_skip_mean = 0.40;
        let p = HabitsProfile::from_raw(3, &raw);
        let mut chain = SkipChain::new();
        let mut rng = Rng::new(8);
        let mut skips: Vec<u32> = Vec::new();
        for _ in 0..6000 {
            if let Some(d) = chain.roll(&p, 4, &mut rng) {
                assert!(d.at_seconds >= 1 && d.at_seconds < 240);
                skips.push(d.at_seconds);
            }
        }
        assert!(skips.len() > 2000, "only {} skips", skips.len());
        let early = skips.iter().filter(|s| **s < 30).count() as f64 / skips.len() as f64;
        // Profile early share is 0.40/0.55 = 0.73.
        assert!((0.60..0.85).contains(&early), "early share {early:.3}");
        let instant = skips.iter().filter(|s| **s < 5).count() as f64 / skips.len() as f64;
        assert!(instant > 0.25, "sub-5s share {instant:.3}");
    }

    #[test]
    fn skip_chain_respects_extreme_means() {
        let mut raw = raw_baseline();
        raw.any_skip_mean = 0.55;
        raw.early_skip_mean = 0.40;
        let mut p = HabitsProfile::from_raw(3, &raw);
        p.any_skip_mean = 0.99;
        let mut chain = SkipChain::new();
        let mut rng = Rng::new(6);
        let skips = (0..100).filter(|_| chain.roll(&p, 4, &mut rng).is_some()).count();
        assert!(skips >= 90, "only {skips} skips at mean 0.99");
        p.any_skip_mean = 0.01;
        let mut chain = SkipChain::new();
        let skips = (0..200).filter(|_| chain.roll(&p, 4, &mut rng).is_some()).count();
        assert!(skips <= 10, "{skips} skips at mean 0.01");
    }

    #[test]
    fn break_parameters_stay_in_range_across_seeds() {
        for seed in 0..200u64 {
            let p = HabitsProfile::generate(seed);
            assert!(p.pause_len_min >= 2 && p.pause_len_max <= 30);
            assert!(p.pause_len_max > p.pause_len_min);
            assert!(p.gap_extra_mean_minutes <= 150);
            assert!((0.0..=0.35).contains(&p.early_end_probability));
            let mut rng = Rng::new(seed);
            for _ in 0..50 {
                let len = p.sample_session_length(&mut rng);
                assert!((MIN_SESSION_MINUTES..=MAX_SESSION_MINUTES).contains(&len));
                let plan = p.plan_session_breaks(90, &mut rng);
                for pause in &plan.pauses {
                    assert!(pause.after_minutes < 90);
                    assert!((p.pause_len_min..=p.pause_len_max).contains(&pause.minutes));
                    if let Some(end) = plan.early_end_minutes {
                        assert!(pause.after_minutes < end);
                    }
                }
                if let Some(end) = plan.early_end_minutes {
                    assert!(end < 90 && end >= 10);
                }
            }
        }
    }

    #[test]
    fn forced_pauses_and_early_ends_land_inside_the_session() {
        let mut p = HabitsProfile::generate(9);
        p.pause_probability = 1.0;
        p.early_end_probability = 1.0;
        p.early_end_min_fraction = 0.95;
        let mut rng = Rng::new(4);
        for _ in 0..100 {
            let plan = p.plan_session_breaks(90, &mut rng);
            assert!(!plan.pauses.is_empty());
            let end = plan.early_end_minutes.expect("early end forced");
            assert!(end < 90);
            assert!(plan.pauses.iter().all(|x| x.after_minutes < end));
            for w in plan.pauses.windows(2) {
                assert!(w[1].after_minutes >= w[0].after_minutes + w[0].minutes + 5);
            }
        }
    }
}
