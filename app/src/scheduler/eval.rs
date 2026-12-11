//! Evaluation harness for the listening model: simulate many days
//! across seeds and personas, then measure the distributions the
//! research says real listening has. This is the scorecard that
//! keeps algorithm changes honest: a change that makes days too
//! regular, too concentrated, or too skip-heavy fails here with
//! numbers, not vibes.
//!
//! Metrics: sessions/day, session length, start-hour concentration,
//! skip/completion rates, repeat intervals, artist concentration
//! (Gini, HHI, top share), lag-1/lag-7 autocorrelation of daily
//! minutes, same-artist adjacency (transition coherence), and
//! forecast calibration of daily minutes (interval coverage).

use super::model::{
    sample_skip_timing, sample_start_hour, score_track, skip_probability, softmax, Context,
    DayRegime, ScoreInputs, SkipHazardInputs,
};
use super::rng::Rng;
use super::HabitsProfile;
use std::collections::HashMap;

/// One simulated play.
#[derive(Debug, Clone)]
pub struct SimPlay {
    pub day: usize,
    pub artist: usize,
    pub track: usize,
    pub start_hour: f64,
    pub skipped: bool,
    pub played_seconds: u32,
    pub track_seconds: u32,
}

/// One simulated day.
#[derive(Debug, Clone, Default)]
pub struct SimDay {
    pub minutes: f64,
    pub sessions: usize,
    pub session_lengths: Vec<f64>,
    pub plays: Vec<SimPlay>,
}

/// Scorecard over a simulated run.
#[derive(Debug, Clone, Default)]
pub struct Scorecard {
    pub days: usize,
    pub mean_sessions_per_day: f64,
    pub mean_session_minutes: f64,
    pub median_session_minutes: f64,
    pub mean_daily_minutes: f64,
    pub daily_minutes_cv: f64,
    pub skip_rate: f64,
    pub early_skip_share: f64,
    pub completion_rate: f64,
    pub artist_gini: f64,
    pub artist_hhi: f64,
    pub top_artist_share: f64,
    pub same_artist_adjacency: f64,
    pub median_repeat_interval_days: f64,
    pub lag1_autocorr: f64,
    pub lag7_autocorr: f64,
    pub start_hour_resultant: f64,
    pub forecast_80_coverage: f64,
}

impl Scorecard {
    pub fn summary(&self) -> String {
        format!(
            "days={} sessions/day={:.2} session_med={:.0}min daily={:.0}min cv={:.2} \
             skip={:.3} early_share={:.2} completion={:.3} gini={:.3} hhi={:.3} \
             top_artist={:.3} adjacency={:.3} repeat_med={:.1}d lag1={:.2} lag7={:.2} \
             hour_R={:.2} fc80={:.2}",
            self.days,
            self.mean_sessions_per_day,
            self.median_session_minutes,
            self.mean_daily_minutes,
            self.daily_minutes_cv,
            self.skip_rate,
            self.early_skip_share,
            self.completion_rate,
            self.artist_gini,
            self.artist_hhi,
            self.top_artist_share,
            self.same_artist_adjacency,
            self.median_repeat_interval_days,
            self.lag1_autocorr,
            self.lag7_autocorr,
            self.start_hour_resultant,
            self.forecast_80_coverage,
        )
    }
}

/// Gini coefficient of a count distribution. 0 = perfectly even,
/// approaching 1 = one artist takes everything.
pub fn gini(counts: &[f64]) -> f64 {
    let n = counts.len() as f64;
    if n == 0.0 {
        return 0.0;
    }
    let mut sorted = counts.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let total: f64 = sorted.iter().sum();
    if total <= 0.0 {
        return 0.0;
    }
    let weighted: f64 = sorted
        .iter()
        .enumerate()
        .map(|(i, x)| (i as f64 + 1.0) * x)
        .sum();
    (2.0 * weighted) / (n * total) - (n + 1.0) / n
}

/// Herfindahl index of shares: sum of squared shares.
pub fn hhi(counts: &[f64]) -> f64 {
    let total: f64 = counts.iter().sum();
    if total <= 0.0 {
        return 0.0;
    }
    counts.iter().map(|c| (c / total).powi(2)).sum()
}

/// Lag-k autocorrelation of a series.
pub fn autocorrelation(series: &[f64], lag: usize) -> f64 {
    if series.len() <= lag + 2 {
        return 0.0;
    }
    let mean = series.iter().sum::<f64>() / series.len() as f64;
    let var: f64 = series.iter().map(|x| (x - mean).powi(2)).sum();
    if var <= 0.0 {
        return 0.0;
    }
    let cov: f64 = series
        .windows(lag + 1)
        .map(|w| (w[0] - mean) * (w[lag] - mean))
        .sum();
    cov / var
}

/// Two-sample Kolmogorov-Smirnov distance between two samples.
pub fn ks_distance(a: &[f64], b: &[f64]) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 1.0;
    }
    let mut sa = a.to_vec();
    let mut sb = b.to_vec();
    sa.sort_by(|x, y| x.partial_cmp(y).unwrap());
    sb.sort_by(|x, y| x.partial_cmp(y).unwrap());
    let mut points: Vec<f64> = sa.iter().chain(sb.iter()).cloned().collect();
    points.sort_by(|x, y| x.partial_cmp(y).unwrap());
    let cdf = |s: &[f64], x: f64| s.iter().filter(|v| **v <= x).count() as f64 / s.len() as f64;
    points
        .iter()
        .map(|x| (cdf(&sa, *x) - cdf(&sb, *x)).abs())
        .fold(0.0, f64::max)
}

fn median(values: &mut [f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let mid = values.len() / 2;
    if values.len() % 2 == 1 {
        values[mid]
    } else {
        (values[mid - 1] + values[mid]) / 2.0
    }
}

/// Simulate `days` of listening for one profile over a synthetic
/// catalog: `artists` artists with `tracks_per_artist` tracks each,
/// affinity following a power law over artist rank. This exercises
/// the full model stack (regime, context, circadian starts, soft
/// scoring, skip hazard) without touching any real account.
pub fn simulate_days(
    profile: &HabitsProfile,
    days: usize,
    artists: usize,
    tracks_per_artist: usize,
    seed: u64,
) -> Vec<SimDay> {
    let mut rng = Rng::new(seed ^ profile.seed.wrapping_mul(0x9E37_79B9));
    let temperature = super::model::persona_temperature(profile);
    // Power-law artist affinity: rank^-0.8 in log space.
    let artist_affinity: Vec<f64> = (0..artists).map(|r| -0.8 * ((r + 1) as f64).ln()).collect();
    let total_tracks = artists * tracks_per_artist;
    let mut lifetime_plays = vec![0u32; total_tracks];
    let mut last_play_abs_hour = vec![f64::NEG_INFINITY; total_tracks];
    let mut regime = DayRegime::initial(&mut rng, false);
    let mut out: Vec<SimDay> = Vec::with_capacity(days);

    for day in 0..days {
        let weekday = day % 7; // day 0 = Monday
        let weekend = weekday >= 5;
        if day > 0 {
            regime = regime.next(&mut rng, weekend);
        }
        let mut sim_day = SimDay::default();
        // Active-day draw from profile tendency x regime intensity.
        let active_p =
            (profile.active_days_mean / 7.0 * regime.intensity().powf(0.35)).clamp(0.05, 0.97);
        if rng.next_f64() < active_p {
            let mean_sessions = profile.sessions_per_day_tendency * regime.intensity();
            // Poisson-ish session count, 1..=4.
            let sessions = (1 + poisson(&mut rng, (mean_sessions - 1.0).max(0.05))).min(4);
            let context_weights = regime.context_weights();
            let mut day_context = Context::ALL[rng.sample_categorical(&context_weights)];
            for _session in 0..sessions {
                // Context persists across sessions with p=0.55
                // (semi-Markov intent), else redraws from regime.
                if rng.next_f64() >= 0.55 {
                    day_context = Context::ALL[rng.sample_categorical(&context_weights)];
                }
                let context = day_context;
                let start_hour = sample_start_hour(profile, context, weekday, &mut rng);
                let raw_len =
                    profile.sample_session_length_raw(&mut rng) * context.length_multiplier();
                let session_minutes = raw_len.clamp(8.0, 240.0);
                sim_day.sessions += 1;
                sim_day.session_lengths.push(session_minutes);

                let mut elapsed_min = 0.0;
                let mut prev_artist: Option<usize> = None;
                let mut consecutive_skips = 0u32;
                let mut position = 0u32;
                let mut artist_today: HashMap<usize, u32> = HashMap::new();
                while elapsed_min < session_minutes {
                    let abs_hour = day as f64 * 24.0 + start_hour + elapsed_min / 60.0;
                    // Soft scoring over the whole catalog.
                    let mut scores = Vec::with_capacity(total_tracks);
                    for track in 0..total_tracks {
                        let artist = track / tracks_per_artist;
                        let hours_since = if last_play_abs_hour[track].is_finite() {
                            Some((abs_hour - last_play_abs_hour[track]).max(0.0))
                        } else {
                            None
                        };
                        let plays_last_day = match hours_since {
                            Some(h) if h < 24.0 => 1,
                            _ => 0,
                        };
                        scores.push(score_track(
                            &ScoreInputs {
                                affinity: artist_affinity[artist],
                                lifetime_plays: lifetime_plays[track],
                                plays_last_day,
                                artist_plays_today: *artist_today.get(&artist).unwrap_or(&0),
                                hours_since_last: hours_since,
                                same_artist_as_prev: prev_artist == Some(artist),
                                is_library: artist < artists / 3,
                                context_fit: 0.0,
                            },
                            context,
                        ));
                    }
                    let probs = softmax(&scores, temperature * context.temperature_multiplier());
                    let track = rng.sample_categorical(&probs);
                    let artist = track / tracks_per_artist;
                    let track_seconds = 150 + ((track * 37) % 150) as u32;
                    let familiarity01 = ((1.0 + lifetime_plays[track] as f64).ln() / 2.4).min(1.0);
                    let p_skip = skip_probability(
                        profile,
                        context,
                        &SkipHazardInputs {
                            familiarity01,
                            context_mismatch: if artist < artists / 3 { 0.15 } else { 0.45 },
                            position_in_session: position,
                            consecutive_skips,
                            recent_repeats: if last_play_abs_hour[track].is_finite()
                                && abs_hour - last_play_abs_hour[track] < 24.0
                            {
                                1
                            } else {
                                0
                            },
                        },
                    );
                    let skipped = rng.next_f64() < p_skip;
                    let played_seconds = if skipped {
                        consecutive_skips += 1;
                        sample_skip_timing(profile, track_seconds, &mut rng)
                    } else {
                        consecutive_skips = 0;
                        track_seconds
                    };
                    // Session length is wall-clock listening time; a skipped
                    // track still occupied its slot in the session.
                    elapsed_min += track_seconds as f64 / 60.0;
                    sim_day.minutes += played_seconds as f64 / 60.0;
                    lifetime_plays[track] += 1;
                    last_play_abs_hour[track] = abs_hour;
                    *artist_today.entry(artist).or_default() += 1;
                    sim_day.plays.push(SimPlay {
                        day,
                        artist,
                        track,
                        start_hour,
                        skipped,
                        played_seconds,
                        track_seconds,
                    });
                    prev_artist = Some(artist);
                    position += 1;
                    // Abandonment: three straight skips often ends it.
                    if consecutive_skips >= 3 && rng.next_f64() < 0.5 {
                        break;
                    }
                }
            }
        }
        out.push(sim_day);
    }
    out
}

fn poisson(rng: &mut Rng, lambda: f64) -> usize {
    // Knuth, fine for small lambda.
    let l = (-lambda).exp();
    let mut k = 0usize;
    let mut p = 1.0;
    loop {
        p *= rng.next_f64();
        if p <= l || k > 12 {
            return k;
        }
        k += 1;
    }
}

/// Measure the scorecard over simulated days.
pub fn scorecard(days: &[SimDay]) -> Scorecard {
    let mut card = Scorecard {
        days: days.len(),
        ..Default::default()
    };
    if days.is_empty() {
        return card;
    }
    let daily: Vec<f64> = days.iter().map(|d| d.minutes).collect();
    card.mean_daily_minutes = daily.iter().sum::<f64>() / daily.len() as f64;
    let var = daily
        .iter()
        .map(|m| (m - card.mean_daily_minutes).powi(2))
        .sum::<f64>()
        / daily.len() as f64;
    card.daily_minutes_cv = if card.mean_daily_minutes > 0.0 {
        var.sqrt() / card.mean_daily_minutes
    } else {
        0.0
    };
    card.mean_sessions_per_day =
        days.iter().map(|d| d.sessions as f64).sum::<f64>() / days.len() as f64;
    let mut lengths: Vec<f64> = days
        .iter()
        .flat_map(|d| d.session_lengths.iter().cloned())
        .collect();
    card.mean_session_minutes = if lengths.is_empty() {
        0.0
    } else {
        lengths.iter().sum::<f64>() / lengths.len() as f64
    };
    card.median_session_minutes = median(&mut lengths);

    let plays: Vec<&SimPlay> = days.iter().flat_map(|d| d.plays.iter()).collect();
    if !plays.is_empty() {
        let skips = plays.iter().filter(|p| p.skipped).count() as f64;
        card.skip_rate = skips / plays.len() as f64;
        let early = plays
            .iter()
            .filter(|p| p.skipped && p.played_seconds < 30)
            .count() as f64;
        card.early_skip_share = if skips > 0.0 { early / skips } else { 0.0 };
        card.completion_rate =
            plays.iter().filter(|p| !p.skipped).count() as f64 / plays.len() as f64;

        let max_artist = plays.iter().map(|p| p.artist).max().unwrap_or(0);
        let mut counts = vec![0.0f64; max_artist + 1];
        for p in &plays {
            counts[p.artist] += 1.0;
        }
        card.artist_gini = gini(&counts);
        card.artist_hhi = hhi(&counts);
        card.top_artist_share = counts.iter().cloned().fold(0.0, f64::max) / plays.len() as f64;

        let mut adjacent = 0usize;
        let mut pairs = 0usize;
        for d in days {
            for w in d.plays.windows(2) {
                pairs += 1;
                if w[0].artist == w[1].artist {
                    adjacent += 1;
                }
            }
        }
        card.same_artist_adjacency = if pairs > 0 {
            adjacent as f64 / pairs as f64
        } else {
            0.0
        };

        // Repeat intervals per track, in days.
        let mut last_seen: HashMap<usize, usize> = HashMap::new();
        let mut intervals: Vec<f64> = Vec::new();
        for p in &plays {
            if let Some(prev) = last_seen.insert(p.track, p.day) {
                if p.day > prev {
                    intervals.push((p.day - prev) as f64);
                }
            }
        }
        card.median_repeat_interval_days = median(&mut intervals);

        let hours: Vec<f64> = plays.iter().map(|p| p.start_hour).collect();
        card.start_hour_resultant = super::model::circular_mean_hour(&hours)
            .map(|(_, r)| r)
            .unwrap_or(0.0);
    }

    card.lag1_autocorr = autocorrelation(&daily, 1);
    card.lag7_autocorr = autocorrelation(&daily, 7);

    // Forecast calibration: expanding-window 80% interval from the
    // first half's mean/sd, coverage measured on the second half.
    if daily.len() >= 28 {
        let half = daily.len() / 2;
        let train = &daily[..half];
        let mean = train.iter().sum::<f64>() / train.len() as f64;
        let sd =
            (train.iter().map(|m| (m - mean).powi(2)).sum::<f64>() / train.len() as f64).sqrt();
        let (lo, hi) = (mean - 1.28 * sd, mean + 1.28 * sd);
        let test = &daily[half..];
        card.forecast_80_coverage =
            test.iter().filter(|m| **m >= lo && **m <= hi).count() as f64 / test.len() as f64;
    }
    card
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metric_primitives_are_correct() {
        // Perfectly even: Gini 0. One takes all: near (n-1)/n.
        assert!(gini(&[10.0, 10.0, 10.0, 10.0]).abs() < 1e-12);
        assert!((gini(&[0.0, 0.0, 0.0, 40.0]) - 0.75).abs() < 1e-12);
        assert!((hhi(&[50.0, 50.0]) - 0.5).abs() < 1e-12);
        // Alternating series: lag-1 near -1. Constant: 0.
        let alt: Vec<f64> = (0..40).map(|i| (i % 2) as f64).collect();
        assert!(autocorrelation(&alt, 1) < -0.8);
        assert_eq!(autocorrelation(&[3.0; 20], 1), 0.0);
        // KS: identical samples 0, disjoint near 1.
        assert!(ks_distance(&[1.0, 2.0, 3.0], &[1.0, 2.0, 3.0]) < 1e-12);
        assert!(ks_distance(&[1.0, 2.0], &[10.0, 11.0]) > 0.99);
    }

    /// The big one: simulate 12 personas x 90 days and hold the
    /// pooled distributions inside research-shaped ranges. Ranges
    /// are deliberately wide (population heterogeneity is real) but
    /// tight enough to catch a model that goes uniform, degenerate,
    /// or skip-crazy.
    #[test]
    fn simulation_scorecard_stays_in_research_ranges() {
        let mut all_days: Vec<SimDay> = Vec::new();
        let mut per_persona = Vec::new();
        for seed in 1..=12u64 {
            let profile = HabitsProfile::generate(seed * 7919);
            let days = simulate_days(&profile, 90, 24, 6, seed);
            let card = scorecard(&days);
            println!("seed {seed} {:?}: {}", profile.archetype, card.summary());
            per_persona.push(card);
            all_days.extend(days);
        }
        let pooled = scorecard(&all_days);
        println!("POOLED: {}", pooled.summary());

        // Sessions: 0.5-3.5/day pooled, median length 15-120 min,
        // right-skewed (mean above median).
        assert!(
            (0.5..=3.5).contains(&pooled.mean_sessions_per_day),
            "sessions/day {}",
            pooled.mean_sessions_per_day
        );
        assert!(
            (15.0..=120.0).contains(&pooled.median_session_minutes),
            "session median {}",
            pooled.median_session_minutes
        );
        assert!(
            pooled.mean_session_minutes > pooled.median_session_minutes,
            "session lengths must be right-skewed: mean {} median {}",
            pooled.mean_session_minutes,
            pooled.median_session_minutes
        );
        // Daily minutes vary day to day (CV well above a metronome).
        assert!(
            pooled.daily_minutes_cv > 0.35,
            "daily CV too regular: {}",
            pooled.daily_minutes_cv
        );
        // Skips: population any-skip anchor 0.486, early share of
        // skips ~0.72. Personas vary; pooled must sit near anchors.
        assert!(
            (0.25..=0.65).contains(&pooled.skip_rate),
            "skip rate {}",
            pooled.skip_rate
        );
        assert!(
            (0.45..=0.92).contains(&pooled.early_skip_share),
            "early skip share {}",
            pooled.early_skip_share
        );
        // Concentration: heavy-tailed but not one-artist-takes-all.
        assert!(
            (0.25..=0.85).contains(&pooled.artist_gini),
            "gini {}",
            pooled.artist_gini
        );
        assert!(
            pooled.top_artist_share < 0.45,
            "top artist share {}",
            pooled.top_artist_share
        );
        // Transition coherence: same-artist adjacency above the
        // uniform-catalog baseline (1/24 ~ 0.04) but not a loop.
        assert!(
            (0.05..=0.55).contains(&pooled.same_artist_adjacency),
            "adjacency {}",
            pooled.same_artist_adjacency
        );
        // Start hours cluster (circadian), not uniform around clock.
        assert!(
            pooled.start_hour_resultant > 0.15,
            "hour resultant {}",
            pooled.start_hour_resultant
        );
        // Forecast interval roughly calibrated.
        assert!(
            (0.55..=0.97).contains(&pooled.forecast_80_coverage),
            "forecast coverage {}",
            pooled.forecast_80_coverage
        );
        // Personas differ from each other (heterogeneity is real).
        let skips: Vec<f64> = per_persona.iter().map(|c| c.skip_rate).collect();
        let spread =
            skips.iter().cloned().fold(0.0, f64::max) - skips.iter().cloned().fold(1.0, f64::min);
        assert!(
            spread > 0.08,
            "personas too identical, skip spread {spread}"
        );
    }

    #[test]
    fn simulation_is_seed_reproducible() {
        let profile = HabitsProfile::generate(123);
        let a = simulate_days(&profile, 30, 12, 4, 9);
        let b = simulate_days(&profile, 30, 12, 4, 9);
        assert_eq!(a.len(), b.len());
        for (x, y) in a.iter().zip(b.iter()) {
            assert_eq!(x.plays.len(), y.plays.len());
            assert!((x.minutes - y.minutes).abs() < 1e-9);
        }
    }
}
