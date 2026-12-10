//! Calendar generation: which days are active, and how an active day's
//! minutes split into sessions inside the habitual window.
//!
//! Hard rules enforced here: at most 6 active days per ISO week (so at
//! least 1 silent day), at least 6 silent days in any rolling 30 days, at
//! most 5 consecutive active days, sessions of 35-95 minutes with breaks
//! of at least 90 minutes.
//!
//! With a `HabitsProfile` attached to the config, the
//! calendar reads its rhythm from the profile: weekday leans weight the
//! active-day draw, an extra-day-off roll can lower a week's target, the
//! primary (or occasionally secondary) window comes from the profile, and
//! sessions get profile-shaped lengths, irregular gaps, in-session
//! pauses, and possible early endings. None of that touches the hard
//! rules above: profile-driven days are generated through the same
//! constraint state, and breaks only reduce or shift listening.

use super::habits::{HabitsProfile, PausePlan};
use super::rng::Rng;
use super::{
    SchedulerConfig, RECOMMENDED_DAILY_LIMIT, RECOMMENDED_WEEKLY_LIMIT, MAX_ACTIVE_DAYS_PER_WEEK,
    MAX_CONSECUTIVE_ACTIVE, MAX_SESSIONS_PER_DAY, MAX_SESSION_MINUTES, MIN_BREAK_MINUTES,
    MIN_SESSION_MINUTES, MIN_SILENT_DAYS_PER_30,
};
use chrono::{Datelike, NaiveDate, Weekday};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

/// Secondary (midday) window used on profile "secondary window" days.
pub const SECONDARY_WINDOW_START_MINUTE: u32 = 11 * 60;
pub const SECONDARY_WINDOW_MINUTES: u32 = 300;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionPlan {
    /// Minutes from midnight of the day; may exceed 1440 when the habitual
    /// window runs past midnight.
    pub start_minute: u32,
    /// Planned music minutes (pauses not included).
    pub minutes: u32,
    /// In-session pauses planned from the habits profile. Empty on the
    /// flat (profile-less) path.
    #[serde(default)]
    pub pauses: Vec<PausePlan>,
    /// When the session will end early: the minute into the session at
    /// which it stops. The unplayed remainder rolls forward through the
    /// plan math like any other missed time.
    #[serde(default)]
    pub early_end_minutes: Option<u32>,
}

impl SessionPlan {
    /// Wall-clock length of the session: music plus pauses.
    pub fn wall_minutes(&self) -> u32 {
        self.minutes + self.pauses.iter().map(|p| p.minutes).sum::<u32>()
    }

    /// Music minutes that will actually play if the session runs as
    /// planned (an early end truncates it).
    pub fn effective_minutes(&self) -> u32 {
        self.early_end_minutes
            .map(|end| end.min(self.minutes))
            .unwrap_or(self.minutes)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DayPlan {
    pub date: NaiveDate,
    pub active: bool,
    pub minutes: u32,
    pub sessions: Vec<SessionPlan>,
}

impl DayPlan {
    /// Music minutes that will actually play across the day's sessions
    /// once early endings are accounted for.
    pub fn effective_minutes(&self) -> u32 {
        self.sessions.iter().map(|s| s.effective_minutes()).sum()
    }
}

/// Rolling constraint state shared by calendar generation and the ceiling
/// simulation, so both apply exactly the same hard rules.
#[derive(Debug, Default)]
struct Constraints {
    week_active: u32,
    week_silent: u32,
    consecutive_active: u32,
    /// Active flags for the previous up-to-29 days, oldest first.
    recent: VecDeque<bool>,
}

impl Constraints {
    fn start_week(&mut self) {
        self.week_active = 0;
        self.week_silent = 0;
    }

    /// Whether the hard rules force `date` to be a silent day.
    fn must_be_silent(&self, date: NaiveDate) -> bool {
        // Rolling 30 days (previous 29 + today) need >= 6 silent days,
        // i.e. at most 24 active.
        let recent_active = self.recent.iter().filter(|b| **b).count() as u32;
        if recent_active >= 30 - MIN_SILENT_DAYS_PER_30 {
            return true;
        }
        if self.consecutive_active >= MAX_CONSECUTIVE_ACTIVE {
            return true;
        }
        if self.week_active >= MAX_ACTIVE_DAYS_PER_WEEK {
            return true;
        }
        // Last day of the ISO week and no silent day yet this week.
        if date.weekday() == Weekday::Sun && self.week_silent == 0 {
            return true;
        }
        false
    }

    fn push(&mut self, active: bool) {
        if active {
            self.week_active += 1;
            self.consecutive_active += 1;
        } else {
            self.week_silent += 1;
            self.consecutive_active = 0;
        }
        self.recent.push_back(active);
        if self.recent.len() > 29 {
            self.recent.pop_front();
        }
    }
}

/// Result of the max-density simulation used for feasibility ceilings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ceiling {
    pub total_minutes: u64,
    /// Days that actually receive minutes under the caps.
    pub effective_days: u64,
}

/// The most automated minutes the recommended limits would allow
/// between `from` and `to` (inclusive), filling every permitted day to
/// the daily limit subject to the weekly limit and the calendar rules.
/// This is the yardstick the plan verdicts are measured against: a guide
/// figure, not an enforced ceiling.
pub fn absolute_ceiling(from: NaiveDate, to: NaiveDate) -> Ceiling {
    let mut state = Constraints::default();
    let mut total: u64 = 0;
    let mut effective_days: u64 = 0;
    let mut week_used: u32 = 0;
    let mut date = from;
    let mut first = true;
    while date <= to {
        if date.weekday() == Weekday::Mon || first {
            state.start_week();
            week_used = 0;
        }
        first = false;
        let active = !state.must_be_silent(date);
        if active {
            let minutes = RECOMMENDED_DAILY_LIMIT.min(RECOMMENDED_WEEKLY_LIMIT.saturating_sub(week_used));
            week_used += minutes;
            if minutes > 0 {
                total += minutes as u64;
                effective_days += 1;
            }
        }
        state.push(active);
        match date.succ_opt() {
            Some(next) => date = next,
            None => break,
        }
    }
    Ceiling {
        total_minutes: total,
        effective_days,
    }
}

/// Split a day's minutes into 1-3 sessions of at most 95 minutes each.
pub fn split_sessions(total: u32) -> Vec<u32> {
    if total == 0 {
        return Vec::new();
    }
    if total <= MAX_SESSION_MINUTES {
        return vec![total];
    }
    let mut count = (total + MAX_SESSION_MINUTES - 1) / MAX_SESSION_MINUTES;
    count = count.min(MAX_SESSIONS_PER_DAY as u32);
    if count <= 1 {
        return vec![total];
    }
    let base = total / count;
    let rem = total % count;
    (0..count)
        .map(|i| base + if i < rem { 1 } else { 0 })
        .collect()
}

/// Profile-shaped split: the session count leans on the profile's
/// sessions-per-day tendency and sampled session length, and the parts
/// are jittered against each other. Every part stays inside the
/// 35-95 minute band (except a sub-35 total, which stays one session),
/// and the parts always sum to `total`.
fn profile_split(total: u32, profile: &HabitsProfile, rng: &mut Rng) -> Vec<u32> {
    if total == 0 {
        return Vec::new();
    }
    if total < MIN_SESSION_MINUTES {
        return vec![total];
    }
    let min_count = ((total + MAX_SESSION_MINUTES - 1) / MAX_SESSION_MINUTES).max(1);
    let max_count = (total / MIN_SESSION_MINUTES)
        .min(MAX_SESSIONS_PER_DAY as u32)
        .max(min_count);
    let target_len = profile.sample_session_length(rng).max(1);
    let by_length = (total + target_len - 1) / target_len;
    let by_tendency = profile.sessions_per_day_tendency.round() as u32;
    let count = ((by_length + by_tendency) / 2).clamp(min_count, max_count);

    let base = total / count;
    let rem = total % count;
    let mut parts: Vec<u32> = (0..count)
        .map(|i| base + if i < rem { 1 } else { 0 })
        .collect();
    // Jitter adjacent parts against each other, keeping both in band.
    for i in 0..parts.len().saturating_sub(1) {
        let (a, b) = (parts[i] as i64, parts[i + 1] as i64);
        let lo = (MIN_SESSION_MINUTES as i64 - a)
            .max(b - MAX_SESSION_MINUTES as i64)
            .max(-12);
        let hi = (MAX_SESSION_MINUTES as i64 - a)
            .min(b - MIN_SESSION_MINUTES as i64)
            .min(12);
        if hi > lo {
            let mv = rng.range_i64(lo, hi);
            parts[i] = (a + mv) as u32;
            parts[i + 1] = (b - mv) as u32;
        }
    }
    parts
}

/// Lay sessions out inside the habitual window: first start jittered,
/// breaks of at least MIN_BREAK_MINUTES, everything ends by window end
/// (when the window is large enough to hold the day at all).
fn build_sessions_flat(
    total: u32,
    win_start: u32,
    win_len: u32,
    jitter_minutes: u32,
    rng: &mut Rng,
) -> Vec<SessionPlan> {
    let parts = split_sessions(total);
    if parts.is_empty() {
        return Vec::new();
    }
    let n = parts.len() as u32;
    let window_start = win_start;
    let window_end = win_start + win_len;
    let min_span = total + MIN_BREAK_MINUTES * (n - 1);
    let latest_start = window_end.saturating_sub(min_span).max(window_start);
    let jitter = rng.range_u32(0, jitter_minutes);
    let start = (window_start + jitter).min(latest_start);
    let slack = window_end.saturating_sub(start + min_span);
    let extra_per_break = if n > 1 { slack / (n - 1) } else { 0 };
    let extra_rem = if n > 1 { slack % (n - 1) } else { 0 };

    let mut sessions = Vec::with_capacity(parts.len());
    let mut cursor = start;
    for (i, part) in parts.iter().enumerate() {
        sessions.push(SessionPlan {
            start_minute: cursor,
            minutes: *part,
            pauses: Vec::new(),
            early_end_minutes: None,
        });
        cursor += part;
        if i + 1 < parts.len() {
            let mut brk = MIN_BREAK_MINUTES + extra_per_break;
            if (i as u32) < extra_rem {
                brk += 1;
            }
            cursor += brk;
        }
    }
    sessions
}

/// Profile-shaped layout: session lengths, pauses, early endings, and
/// irregular gaps all come from the profile. Gaps are at least
/// MIN_BREAK_MINUTES and grow by profile-sampled extras, scaled down to
/// whatever slack the window actually has. If pauses would push the day
/// past its window they are dropped first: breaks are garnish, the hard
/// rules (session band, minimum break, window) are not.
fn build_sessions_profile(
    total: u32,
    profile: &HabitsProfile,
    win_start: u32,
    win_len: u32,
    weekend: bool,
    late_tail: bool,
    rng: &mut Rng,
) -> Vec<SessionPlan> {
    let parts = profile_split(total, profile, rng);
    if parts.is_empty() {
        return Vec::new();
    }
    let n = parts.len() as u32;
    let window_end = win_start + win_len;
    let mut break_plans: Vec<super::habits::SessionBreakPlan> = parts
        .iter()
        .map(|&m| profile.plan_session_breaks(m, rng))
        .collect();
    let pause_total = |plans: &[super::habits::SessionBreakPlan]| -> u32 {
        plans
            .iter()
            .map(|b| b.pauses.iter().map(|p| p.minutes).sum::<u32>())
            .sum()
    };
    let mut span = total + pause_total(&break_plans) + MIN_BREAK_MINUTES * (n - 1);
    if span > win_len {
        for plan in break_plans.iter_mut() {
            plan.pauses.clear();
        }
        span = total + MIN_BREAK_MINUTES * (n - 1);
    }
    let latest_start = window_end.saturating_sub(span).max(win_start);
    // First start samples from the research start wave (weekday/weekend
    // table + chronotype shift), clamped to the latest feasible start.
    let start = profile.sample_window_start(rng, weekend, late_tail, win_start, latest_start);
    let slack = window_end.saturating_sub(start + span);
    let mut extras: Vec<u32> = (0..n.saturating_sub(1))
        .map(|_| profile.sample_gap_extra(rng))
        .collect();
    let desired: u32 = extras.iter().sum();
    if desired > slack && desired > 0 {
        for extra in extras.iter_mut() {
            *extra = (*extra as u64 * slack as u64 / desired as u64) as u32;
        }
    }

    let mut sessions = Vec::with_capacity(parts.len());
    let mut cursor = start;
    for (i, part) in parts.iter().enumerate() {
        let plan = &break_plans[i];
        sessions.push(SessionPlan {
            start_minute: cursor,
            minutes: *part,
            pauses: plan.pauses.clone(),
            early_end_minutes: plan.early_end_minutes,
        });
        cursor += part + plan.pauses.iter().map(|p| p.minutes).sum::<u32>();
        if i + 1 < parts.len() {
            cursor += MIN_BREAK_MINUTES + extras[i];
        }
    }
    sessions
}

/// Generate the calendar for [from, to] at `daily_minutes` per active day
/// (the plan's per-day figure). The figure is followed as given, even past
/// the recommended limits: the limits warn, they do not trim.
pub fn generate_calendar(
    from: NaiveDate,
    to: NaiveDate,
    daily_minutes: u32,
    cfg: &SchedulerConfig,
) -> Vec<DayPlan> {
    let mut rng = Rng::new(cfg.seed);
    let mut state = Constraints::default();
    let mut week_target: u32 = 5;
    let mut days = Vec::new();
    let mut date = from;
    let mut first = true;
    while date <= to {
        if date.weekday() == Weekday::Mon || first {
            state.start_week();
            week_target = match &cfg.profile {
                // Profile: the week's density centres on the archetype's
                // active-days mean [E], jittered by a day; some weeks get
                // an extra day off on top. This only sets a target - the
                // mandatory silent-day rules are enforced by Constraints
                // regardless, and the target never exceeds the hard cap.
                Some(profile) => {
                    let mut target = (profile.active_days_mean.round() as i64
                        + rng.range_i64(-1, 1))
                    .clamp(1, MAX_ACTIVE_DAYS_PER_WEEK as i64)
                        as u32;
                    if rng.next_f64() < profile.extra_day_off_probability {
                        target = target.saturating_sub(1).max(1);
                    }
                    target
                }
                None => rng.range_u32(4, MAX_ACTIVE_DAYS_PER_WEEK),
            };
        }
        first = false;

        let must_silent = state.must_be_silent(date);
        let slots_left_in_week = 7 - date.weekday().num_days_from_monday();
        let still_needed = week_target.saturating_sub(state.week_active);
        let must_active = !must_silent && still_needed >= slots_left_in_week && still_needed > 0;
        let active = if must_silent {
            false
        } else if must_active {
            true
        } else if state.week_active >= week_target {
            false
        } else {
            let p_active = match &cfg.profile {
                Some(profile) => {
                    let mut lean =
                        profile.weekday_lean[date.weekday().num_days_from_monday() as usize];
                    if matches!(date.weekday(), Weekday::Sat | Weekday::Sun) {
                        // Archetype weekend volume multiplier [E].
                        lean = (lean * profile.weekend_volume_multiplier).clamp(0.0, 1.0);
                    }
                    0.60 + 0.35 * lean
                }
                None => 0.8,
            };
            rng.next_f64() < p_active
        };

        let (minutes, sessions) = if active {
            let budget = daily_minutes;
            let (win_start, win_len) = match &cfg.profile {
                Some(profile) => {
                    if rng.next_f64() < profile.secondary_window_probability {
                        (
                            SECONDARY_WINDOW_START_MINUTE,
                            profile.window_minutes.min(SECONDARY_WINDOW_MINUTES),
                        )
                    } else {
                        (profile.window_start_minute, profile.window_minutes)
                    }
                }
                None => (cfg.window_start_minute, cfg.window_minutes),
            };
            let sessions = match &cfg.profile {
                Some(profile) => {
                    let weekend = matches!(date.weekday(), Weekday::Sat | Weekday::Sun);
                    let late_tail = matches!(date.weekday(), Weekday::Fri | Weekday::Sat);
                    build_sessions_profile(
                        budget,
                        profile,
                        win_start,
                        win_len,
                        weekend,
                        late_tail,
                        &mut rng,
                    )
                }
                None => build_sessions_flat(
                    budget,
                    win_start,
                    win_len,
                    cfg.jitter_minutes,
                    &mut rng,
                ),
            };
            (budget, sessions)
        } else {
            (0, Vec::new())
        };
        state.push(active);
        days.push(DayPlan {
            date,
            active,
            minutes,
            sessions,
        });
        match date.succ_opt() {
            Some(next) => date = next,
            None => break,
        }
    }
    days
}

#[cfg(test)]
mod tests {
    use super::super::plan::{compute_plan, PlanStatus};
    use super::super::HabitsProfile;
    use super::*;

    fn cfg() -> SchedulerConfig {
        SchedulerConfig::default()
    }

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    #[test]
    fn split_sessions_respects_bounds() {
        assert_eq!(split_sessions(0), Vec::<u32>::new());
        assert_eq!(split_sessions(60), vec![60]);
        assert_eq!(split_sessions(180), vec![90, 90]);
        let parts = split_sessions(240);
        assert_eq!(parts.len(), 3);
        assert!(parts.iter().all(|p| (35..=95).contains(p)));
        assert_eq!(parts.iter().sum::<u32>(), 240);
    }

    #[test]
    fn ceiling_for_full_window_is_near_the_recommended_limits() {
        let c = absolute_ceiling(d(2026, 1, 1), d(2026, 11, 15));
        // Weekly limit binds: ~45.5 weeks * 1,100, minus calendar losses.
        assert!(c.total_minutes > 40_000, "ceiling {}", c.total_minutes);
        assert!(c.total_minutes < 55_000, "ceiling {}", c.total_minutes);
        assert!(c.effective_days > 150);
    }

    #[test]
    fn calendar_rules_hold_over_60_days() {
        let days = generate_calendar(d(2026, 1, 5), d(2026, 3, 5), 150, &cfg());
        assert_eq!(days.len(), 60);

        // Max 5 consecutive active days.
        let mut run = 0;
        for day in &days {
            run = if day.active { run + 1 } else { 0 };
            assert!(run <= MAX_CONSECUTIVE_ACTIVE, "run of {run} at {}", day.date);
        }

        // Every rolling 30-day window has at least 6 silent days.
        for w in days.windows(30) {
            let silent = w.iter().filter(|x| !x.active).count() as u32;
            assert!(silent >= MIN_SILENT_DAYS_PER_30, "window at {}", w[0].date);
        }

        // Full ISO weeks inside the range: 4-6 active, at least 1 silent.
        let mut i = 0;
        while i + 7 <= days.len() {
            let week = &days[i..i + 7];
            if week[0].date.weekday() == Weekday::Mon {
                let active = week.iter().filter(|x| x.active).count();
                assert!((4..=6).contains(&active), "week {} has {active} active", week[0].date);
                i += 7;
            } else {
                i += 1;
            }
        }
    }

    #[test]
    fn sessions_fit_window_with_real_breaks() {
        let cfg = cfg();
        let days = generate_calendar(d(2026, 1, 5), d(2026, 2, 4), 180, &cfg);
        for day in &days {
            if !day.active {
                assert!(day.sessions.is_empty());
                continue;
            }
            assert!((1..=MAX_SESSIONS_PER_DAY).contains(&day.sessions.len()));
            let mut prev_end: Option<u32> = None;
            for s in &day.sessions {
                assert!(s.minutes >= MIN_SESSION_MINUTES || day.minutes < MIN_SESSION_MINUTES);
                assert!(s.minutes <= MAX_SESSION_MINUTES);
                assert!(s.start_minute >= cfg.window_start_minute);
                assert!(s.start_minute + s.minutes <= cfg.window_end_minute());
                if let Some(end) = prev_end {
                    assert!(s.start_minute - end >= MIN_BREAK_MINUTES);
                }
                prev_end = Some(s.start_minute + s.minutes);
            }
            assert_eq!(day.sessions.iter().map(|s| s.minutes).sum::<u32>(), day.minutes);
        }
    }

    #[test]
    fn calendar_is_deterministic() {
        let a = generate_calendar(d(2026, 1, 5), d(2026, 2, 4), 120, &cfg());
        let b = generate_calendar(d(2026, 1, 5), d(2026, 2, 4), 120, &cfg());
        assert_eq!(a, b);
    }

    #[test]
    fn calendar_follows_the_requested_pace_past_the_recommended_limit() {
        let days = generate_calendar(d(2026, 1, 5), d(2026, 2, 4), 999, &cfg());
        assert!(days.iter().filter(|x| x.active).all(|x| x.minutes == 999));
    }

    fn profile_cfg(seed: u64) -> SchedulerConfig {
        let mut profile = HabitsProfile::generate(seed);
        // Room for a full day plus breaks, so fit assertions are exact.
        profile.window_minutes = 480;
        SchedulerConfig {
            profile: Some(profile),
            seed,
            ..Default::default()
        }
    }

    #[test]
    fn profile_calendar_keeps_hard_rules_over_60_days() {
        for seed in [3u64, 17, 88] {
            let cfg = profile_cfg(seed);
            let profile = cfg.profile.clone().unwrap();
            let days = generate_calendar(d(2026, 1, 5), d(2026, 3, 5), 150, &cfg);
            assert_eq!(days.len(), 60);

            let mut run = 0;
            for day in &days {
                run = if day.active { run + 1 } else { 0 };
                assert!(run <= MAX_CONSECUTIVE_ACTIVE, "seed {seed} run {run} at {}", day.date);
            }
            for w in days.windows(30) {
                let silent = w.iter().filter(|x| !x.active).count() as u32;
                assert!(silent >= MIN_SILENT_DAYS_PER_30, "seed {seed} window at {}", w[0].date);
            }

            let primary_end = profile.window_start_minute + profile.window_minutes;
            let mut week_key: Option<(i32, u32)> = None;
            let mut week_sum = 0u32;
            for day in &days {
                let key = (day.date.iso_week().year(), day.date.iso_week().week());
                if Some(key) != week_key {
                    week_key = Some(key);
                    week_sum = 0;
                }
                week_sum += day.minutes;
                assert!(week_sum <= RECOMMENDED_WEEKLY_LIMIT, "seed {seed} week sum {week_sum}");
                assert!(day.minutes <= RECOMMENDED_DAILY_LIMIT);
                assert!((1..=MAX_SESSIONS_PER_DAY).contains(&day.sessions.len()) || !day.active);
                let mut prev_wall_end: Option<u32> = None;
                for s in &day.sessions {
                    assert!(s.minutes >= MIN_SESSION_MINUTES, "seed {seed} session {}", s.minutes);
                    assert!(s.minutes <= MAX_SESSION_MINUTES);
                    for pause in &s.pauses {
                        assert!(pause.after_minutes < s.minutes);
                        assert!(
                            (profile.pause_len_min..=profile.pause_len_max).contains(&pause.minutes),
                            "pause {} outside profile range",
                            pause.minutes
                        );
                        if let Some(end) = s.early_end_minutes {
                            assert!(pause.after_minutes < end);
                        }
                    }
                    if let Some(end) = prev_wall_end {
                        assert!(
                            s.start_minute - end >= MIN_BREAK_MINUTES,
                            "seed {seed} gap {} at {}",
                            s.start_minute - end,
                            day.date
                        );
                    }
                    prev_wall_end = Some(s.start_minute + s.wall_minutes());
                }
                if let Some(end) = prev_wall_end {
                    assert!(end <= primary_end, "seed {seed} wall end {end} past {primary_end}");
                }
                assert_eq!(
                    day.sessions.iter().map(|s| s.minutes).sum::<u32>(),
                    day.minutes,
                    "seed {seed} day {} session sum",
                    day.date
                );
            }
        }
    }

    #[test]
    fn profile_days_carry_pauses_and_early_endings() {
        let mut profile = HabitsProfile::generate(9);
        profile.pause_probability = 1.0;
        profile.early_end_probability = 1.0;
        profile.window_minutes = 480;
        let cfg = SchedulerConfig {
            profile: Some(profile),
            seed: 9,
            ..Default::default()
        };
        let days = generate_calendar(d(2026, 1, 5), d(2026, 1, 18), 150, &cfg);
        let mut saw_pause = false;
        let mut active_days = 0;
        for day in &days {
            if !day.active {
                continue;
            }
            active_days += 1;
            assert!(day.effective_minutes() < day.minutes, "day {} not truncated", day.date);
            for s in &day.sessions {
                assert!(s.early_end_minutes.is_some(), "session on {} not early-ended", day.date);
                if !s.pauses.is_empty() {
                    saw_pause = true;
                }
            }
        }
        assert!(active_days > 0);
        assert!(saw_pause, "no session carried a pause");
    }

    #[test]
    fn early_end_minutes_roll_forward_and_repacing_follows_the_target() {
        let mut profile = HabitsProfile::generate(9);
        profile.early_end_probability = 1.0;
        profile.window_minutes = 480;
        let cfg = SchedulerConfig {
            profile: Some(profile),
            seed: 9,
            ..Default::default()
        };
        let days = generate_calendar(d(2026, 1, 5), d(2026, 1, 18), 150, &cfg);
        let planned: u64 = days.iter().map(|d| d.minutes as u64).sum();
        let effective: u64 = days.iter().map(|d| d.effective_minutes() as u64).sum();
        assert!(planned > 0);
        assert!(effective < planned, "effective {effective} !< planned {planned}");

        // The unplayed minutes stay in the remaining target and re-pace
        // against the same target: the pace rises, the target never moves.
        let today = d(2026, 1, 19);
        let plan_full = compute_plan(30_000, planned, today, &SchedulerConfig::default());
        let plan_eff = compute_plan(30_000, effective, today, &SchedulerConfig::default());
        assert_eq!(plan_eff.remaining_minutes, 30_000 - effective);
        assert!(plan_eff.remaining_minutes > plan_full.remaining_minutes);
        assert!(plan_eff.minutes_per_active_day.is_some());
    }
}
