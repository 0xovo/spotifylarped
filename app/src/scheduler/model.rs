//! Hierarchical listening model: the mathematical layer above the
//! generated habits profile.
//!
//! Shape, top to bottom:
//! archetype prior -> personalized posterior (empirical-Bayes
//! shrinkage toward the prior as real history arrives) -> day regime
//! (semi-Markov, weekly seasonality) -> session context (latent
//! intent with duration-dependent persistence) -> circadian session
//! initiation (Fourier intensity x weekday multiplier) -> track
//! choice by soft log-linear scoring under a persona temperature ->
//! stateful skip hazard.
//!
//! Everything here is pure math over the profile and play history.
//! Hard product caps stay where they were, in selection and calendar;
//! this layer shapes distributions, it never overrides a cap.

use super::habits::HabitsProfile;
use super::rng::Rng;
use serde::{Deserialize, Serialize};

/// Latent session intent. A session has one home context; contexts
/// persist across tracks and usually across sessions in a day.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Context {
    Focus,
    Commute,
    Social,
    Relax,
    Sleep,
    Discovery,
    Comfort,
}

impl Context {
    pub const ALL: [Context; 7] = [
        Context::Focus,
        Context::Commute,
        Context::Social,
        Context::Relax,
        Context::Sleep,
        Context::Discovery,
        Context::Comfort,
    ];

    /// Session-length multiplier vs the profile median.
    pub fn length_multiplier(self) -> f64 {
        match self {
            Context::Focus => 1.35,
            Context::Commute => 0.55,
            Context::Social => 0.9,
            Context::Relax => 1.1,
            Context::Sleep => 1.5,
            Context::Discovery => 0.8,
            Context::Comfort => 1.15,
        }
    }

    /// Logit offset on skip probability: focused and sleep listening
    /// skips less, discovery and social skip more.
    pub fn skip_logit_offset(self) -> f64 {
        match self {
            Context::Focus => -0.55,
            Context::Commute => 0.10,
            Context::Social => 0.35,
            Context::Relax => -0.25,
            Context::Sleep => -0.70,
            Context::Discovery => 0.45,
            Context::Comfort => -0.35,
        }
    }

    /// Weight on the novelty term in track scoring.
    pub fn novelty_weight(self) -> f64 {
        match self {
            Context::Discovery => 1.6,
            Context::Social => 0.7,
            Context::Focus => 0.25,
            Context::Sleep => 0.10,
            Context::Comfort => 0.15,
            Context::Commute => 0.5,
            Context::Relax => 0.4,
        }
    }

    /// Choice-temperature multiplier: discovery wanders, sleep and
    /// comfort stay close to favourites.
    pub fn temperature_multiplier(self) -> f64 {
        match self {
            Context::Discovery => 1.5,
            Context::Social => 1.2,
            Context::Commute => 1.0,
            Context::Relax => 0.9,
            Context::Focus => 0.8,
            Context::Comfort => 0.7,
            Context::Sleep => 0.6,
        }
    }

    /// Circadian affinity centre, clock hour. Contexts nudge the
    /// start-hour distribution; they never hard-switch it.
    pub fn peak_hour(self) -> f64 {
        match self {
            Context::Focus => 10.0,
            Context::Commute => 8.0,
            Context::Social => 20.0,
            Context::Relax => 19.0,
            Context::Sleep => 23.0,
            Context::Discovery => 16.0,
            Context::Comfort => 21.0,
        }
    }

    /// Prior weight of this context at a clock hour: a wrapped
    /// Gaussian bump around the peak hour on the 24h circle.
    pub fn hour_affinity(self, hour: f64) -> f64 {
        let d = circular_distance_hours(hour, self.peak_hour());
        (-0.5 * (d / 3.5).powi(2)).exp()
    }
}

/// Day-level regime. Regimes persist day to day (semi-Markov through
/// the transition matrix), which is what gives daily minutes their
/// autocorrelation instead of independent daily draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DayRegime {
    Normal,
    Busy,
    WeekendSocial,
    DiscoveryBurst,
    Rest,
}

impl DayRegime {
    pub const ALL: [DayRegime; 5] = [
        DayRegime::Normal,
        DayRegime::Busy,
        DayRegime::WeekendSocial,
        DayRegime::DiscoveryBurst,
        DayRegime::Rest,
    ];

    /// Listening-intensity multiplier for the day.
    pub fn intensity(self) -> f64 {
        match self {
            DayRegime::Normal => 1.0,
            DayRegime::Busy => 0.45,
            DayRegime::WeekendSocial => 1.25,
            DayRegime::DiscoveryBurst => 1.15,
            DayRegime::Rest => 0.25,
        }
    }

    /// Context prior weights under this regime, in Context::ALL order.
    pub fn context_weights(self) -> [f64; 7] {
        // Focus, Commute, Social, Relax, Sleep, Discovery, Comfort
        match self {
            DayRegime::Normal => [3.0, 2.0, 1.0, 2.5, 2.0, 1.5, 2.5],
            DayRegime::Busy => [3.5, 2.5, 0.4, 1.0, 1.5, 0.5, 1.0],
            DayRegime::WeekendSocial => [0.7, 0.3, 4.0, 2.5, 2.0, 1.5, 2.0],
            DayRegime::DiscoveryBurst => [1.5, 1.0, 1.5, 1.5, 1.0, 5.0, 1.0],
            DayRegime::Rest => [0.5, 0.1, 0.5, 3.0, 3.5, 0.5, 3.5],
        }
    }

    /// Semi-Markov transition row: P(next regime | this regime,
    /// weekend tomorrow). Diagonal-heavy on purpose; regimes last
    /// days, they do not coin-flip daily.
    pub fn transition_weights(self, weekend_next: bool) -> [f64; 5] {
        // Normal, Busy, WeekendSocial, DiscoveryBurst, Rest
        let mut w = match self {
            DayRegime::Normal => [0.62, 0.16, 0.05, 0.10, 0.07],
            DayRegime::Busy => [0.34, 0.48, 0.03, 0.05, 0.10],
            DayRegime::WeekendSocial => [0.45, 0.08, 0.30, 0.07, 0.10],
            DayRegime::DiscoveryBurst => [0.38, 0.10, 0.05, 0.40, 0.07],
            DayRegime::Rest => [0.48, 0.12, 0.05, 0.05, 0.30],
        };
        if weekend_next {
            w[2] *= 4.0; // WeekendSocial
            w[1] *= 0.35; // Busy
        } else {
            w[2] *= 0.15;
        }
        w
    }

    pub fn next(self, rng: &mut Rng, weekend_next: bool) -> DayRegime {
        DayRegime::ALL[rng.sample_categorical(&self.transition_weights(weekend_next))]
    }

    /// Stationary-ish starting draw for a weekday.
    pub fn initial(rng: &mut Rng, weekend: bool) -> DayRegime {
        let w = if weekend {
            [0.45, 0.06, 0.30, 0.09, 0.10]
        } else {
            [0.60, 0.18, 0.02, 0.10, 0.10]
        };
        DayRegime::ALL[rng.sample_categorical(&w)]
    }
}

/// Shortest distance between two clock hours on the 24h circle.
pub fn circular_distance_hours(a: f64, b: f64) -> f64 {
    let d = (a - b).rem_euclid(24.0);
    d.min(24.0 - d)
}

/// Circadian session-initiation intensity at a clock hour: Fourier
/// series with 24h and 12h harmonics, phase-shifted by the profile
/// chronotype, scaled by a weekday multiplier. Always positive;
/// peak-to-trough ratio is bounded so nights never go to zero and
/// afternoons never explode.
pub fn circadian_intensity(profile: &HabitsProfile, hour: f64, weekday_mon0: usize) -> f64 {
    let phase = (hour - profile.chronotype_shift_hours) * std::f64::consts::TAU / 24.0;
    // Main peak late afternoon/evening, secondary late morning.
    let wave = 1.0
        + 0.55 * (phase - 2.55).cos()
        + 0.22 * (2.0 * phase - 1.9).cos()
        + 0.10 * (3.0 * phase - 0.7).cos();
    let weekday_mult = [1.0, 1.02, 1.03, 1.05, 1.12, 1.18, 1.08][weekday_mon0.min(6)];
    (wave.max(0.12)) * weekday_mult
}

/// Sample a session start hour from circadian intensity x context
/// affinity, by rejection-free categorical draw over quarter hours.
pub fn sample_start_hour(
    profile: &HabitsProfile,
    context: Context,
    weekday_mon0: usize,
    rng: &mut Rng,
) -> f64 {
    let weights: Vec<f64> = (0..96)
        .map(|q| {
            let hour = q as f64 / 4.0;
            circadian_intensity(profile, hour, weekday_mon0) * (0.35 + context.hour_affinity(hour))
        })
        .collect();
    rng.sample_categorical(&weights) as f64 / 4.0
}

/// Persona choice temperature: explorers wander (high temperature,
/// flatter choice distribution), loyal repeaters concentrate.
/// Derived from profile traits so it personalizes with the profile.
pub fn persona_temperature(profile: &HabitsProfile) -> f64 {
    let explore = profile.new_track_share_explore; // ~0.1..0.7
    let loyalty = profile.loyalty; // 0..1
    (0.85 + 1.1 * explore - 0.45 * loyalty).clamp(0.45, 1.9)
}

/// Inputs to soft track scoring for one candidate.
#[derive(Debug, Clone, Copy, Default)]
pub struct ScoreInputs {
    /// Rank affinity in log space: ln(rank weight). Top picks higher.
    pub affinity: f64,
    /// Lifetime plays of this track in history.
    pub lifetime_plays: u32,
    /// Plays of this track in the last 24h of the simulated cursor.
    pub plays_last_day: u32,
    /// Plays of this artist today.
    pub artist_plays_today: u32,
    /// Hours since this track last played; None = never.
    pub hours_since_last: Option<f64>,
    /// Same artist as the previous track in the queue.
    pub same_artist_as_prev: bool,
    /// Library (genuine taste) track rather than a pick.
    pub is_library: bool,
    /// Context fit in [-1, 1]: caller-supplied match of the track to
    /// the session context. 0 when unknown.
    pub context_fit: f64,
}

/// Familiarity: log(1 + plays), capped. Liking grows with exposure
/// but saturates.
pub fn familiarity(lifetime_plays: u32) -> f64 {
    (1.0 + lifetime_plays as f64).ln().min(2.4)
}

/// Satiation: recent repetition suppresses, decaying exponentially
/// with a ~18h half-life on the last play plus same-day count.
pub fn satiation(plays_last_day: u32, hours_since_last: Option<f64>) -> f64 {
    let recency = match hours_since_last {
        Some(h) => (-h.max(0.0) / 26.0).exp(), // ~18h half-life
        None => 0.0,
    };
    1.15 * recency + 0.55 * (plays_last_day as f64).sqrt()
}

/// Rediscovery: a formerly-played track absent for weeks gets a
/// bump that peaks around a month and fades after. Gaussian in
/// log-days since last play.
pub fn rediscovery(lifetime_plays: u32, hours_since_last: Option<f64>) -> f64 {
    if lifetime_plays < 3 {
        return 0.0;
    }
    match hours_since_last {
        Some(h) => {
            let days = (h / 24.0).max(0.05);
            let z = (days.ln() - 30f64.ln()) / 0.9;
            0.65 * (-0.5 * z * z).exp()
        }
        None => 0.0,
    }
}

/// Soft log-linear track score. Higher is more likely; choice is
/// softmax(score / temperature), so no term is a hard wall except
/// the product caps applied by the caller.
pub fn score_track(inputs: &ScoreInputs, context: Context) -> f64 {
    let novelty = if inputs.lifetime_plays == 0 {
        1.0
    } else if inputs.lifetime_plays <= 2 {
        0.45
    } else {
        0.0
    };
    let transition = if inputs.same_artist_as_prev {
        0.38
    } else {
        0.0
    };
    let artist_crowding = 0.16 * (inputs.artist_plays_today as f64).sqrt();
    1.25 * inputs.affinity + 0.55 * familiarity(inputs.lifetime_plays)
        - satiation(inputs.plays_last_day, inputs.hours_since_last)
        + rediscovery(inputs.lifetime_plays, inputs.hours_since_last)
        + context.novelty_weight() * 0.55 * novelty
        + transition
        + 0.8 * inputs.context_fit
        - artist_crowding
        + if inputs.is_library { 0.12 } else { 0.0 }
}

/// Softmax probabilities for a slice of scores at a temperature.
/// Numerically stable (max-subtracted); sums to 1.
pub fn softmax(scores: &[f64], temperature: f64) -> Vec<f64> {
    if scores.is_empty() {
        return Vec::new();
    }
    let t = temperature.max(0.05);
    let max = scores.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    let exps: Vec<f64> = scores.iter().map(|s| ((s - max) / t).exp()).collect();
    let total: f64 = exps.iter().sum();
    exps.iter().map(|e| e / total).collect()
}

/// Empirical-Bayes shrinkage of an observed mean toward a prior:
/// posterior = w*observed + (1-w)*prior with w = n / (n + k).
/// k is the prior's pseudo-count strength.
pub fn shrink(observed: f64, prior: f64, n: f64, prior_strength: f64) -> f64 {
    let w = n / (n + prior_strength.max(0.0));
    w * observed + (1.0 - w) * prior
}

/// Beta posterior mean for a rate: prior Beta(a, b) updated with
/// successes/failures. The archetype prior is the profile mean at
/// the profile's Beta concentration.
pub fn beta_posterior_mean(
    prior_mean: f64,
    concentration: f64,
    successes: f64,
    trials: f64,
) -> f64 {
    let a = prior_mean.clamp(0.001, 0.999) * concentration;
    let b = (1.0 - prior_mean.clamp(0.001, 0.999)) * concentration;
    (a + successes) / (a + b + trials)
}

/// Circular mean of clock hours, returned as (mean hour, resultant
/// length R in [0,1]). R near 1 = tightly clustered, near 0 = spread
/// around the clock. Used to fit chronotype from real start times.
pub fn circular_mean_hour(hours: &[f64]) -> Option<(f64, f64)> {
    if hours.is_empty() {
        return None;
    }
    let (mut sx, mut sy) = (0.0, 0.0);
    for h in hours {
        let a = h * std::f64::consts::TAU / 24.0;
        sx += a.cos();
        sy += a.sin();
    }
    let n = hours.len() as f64;
    let r = ((sx / n).powi(2) + (sy / n).powi(2)).sqrt();
    let mean = (sy.atan2(sx) * 24.0 / std::f64::consts::TAU).rem_euclid(24.0);
    Some((mean, r))
}

/// Logistic function.
pub fn logistic(x: f64) -> f64 {
    if x >= 0.0 {
        1.0 / (1.0 + (-x).exp())
    } else {
        let e = x.exp();
        e / (1.0 + e)
    }
}

/// Stateful skip hazard inputs for one track.
#[derive(Debug, Clone, Copy, Default)]
pub struct SkipHazardInputs {
    /// 0 = unknown track, 1 = well-loved favourite.
    pub familiarity01: f64,
    /// Distance from session intent in [0, 1]; 0 = perfect fit.
    pub context_mismatch: f64,
    /// Position in session, 0-based.
    pub position_in_session: u32,
    /// Consecutive skips immediately before this track.
    pub consecutive_skips: u32,
    /// Recent repeats of this track/artist (satiation proxy).
    pub recent_repeats: u32,
}

/// P(skip before end) for one track: logistic hazard over the
/// profile base rate, context, familiarity, mismatch, position and
/// skip-burst state. Calibrated so a neutral track in a neutral
/// context lands near the profile's any-skip mean.
pub fn skip_probability(
    profile: &HabitsProfile,
    context: Context,
    inputs: &SkipHazardInputs,
) -> f64 {
    let base = profile.any_skip_mean.clamp(0.02, 0.95);
    let base_logit = (base / (1.0 - base)).ln();
    let logit = base_logit + context.skip_logit_offset()
        - 1.15 * (inputs.familiarity01.clamp(0.0, 1.0) - 0.5)
        + 0.70 * inputs.context_mismatch.clamp(0.0, 1.0)
        + 0.020 * (inputs.position_in_session.min(20) as f64)
        + 0.30 * (inputs.consecutive_skips.min(4) as f64)
        + 0.30 * (inputs.recent_repeats.min(4) as f64);
    logistic(logit).clamp(0.005, 0.97)
}

/// Skip timing mixture, conditional on a skip: early rejection
/// (lognormal, median ~6s), mid-track boredom (uniform hazard),
/// near-end skip (last 15%). Returns seconds into the track.
pub fn sample_skip_timing(profile: &HabitsProfile, track_seconds: u32, rng: &mut Rng) -> u32 {
    let track = track_seconds.max(31) as f64;
    let early_share = profile.early_skip_share();
    let r = rng.next_f64();
    let at = if r < early_share {
        // Early rejection: lognormal median 8s, sigma 0.9, mostly <30s.
        rng.sample_lognormal(6.0, 1.0)
    } else if r < early_share + (1.0 - early_share) * 0.55 {
        // Mid-track boredom: uniform over the middle.
        30.0 + rng.next_f64() * (track * 0.85 - 30.0).max(1.0)
    } else {
        // Near-end: last 15%.
        track * (0.85 + 0.14 * rng.next_f64())
    };
    (at.round() as i64).clamp(1, track_seconds.saturating_sub(1).max(1) as i64) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn circadian_intensity_is_positive_and_bounded() {
        for seed in 0..20u64 {
            let p = HabitsProfile::generate(seed);
            let mut lo = f64::INFINITY;
            let mut hi = 0.0f64;
            for q in 0..96 {
                let v = circadian_intensity(&p, q as f64 / 4.0, 2);
                assert!(v > 0.0 && v.is_finite());
                lo = lo.min(v);
                hi = hi.max(v);
            }
            assert!(hi / lo < 12.0, "peak/trough {} seed {seed}", hi / lo);
            assert!(hi / lo > 1.8, "wave too flat {} seed {seed}", hi / lo);
        }
    }

    #[test]
    fn softmax_sums_to_one_and_temperature_flattens() {
        let scores = [2.0, 1.0, 0.0, -1.0];
        let cold = softmax(&scores, 0.5);
        let hot = softmax(&scores, 2.0);
        assert!((cold.iter().sum::<f64>() - 1.0).abs() < 1e-12);
        assert!((hot.iter().sum::<f64>() - 1.0).abs() < 1e-12);
        assert!(cold[0] > hot[0] && hot[3] > cold[3]);
        assert!(softmax(&[], 1.0).is_empty());
    }

    #[test]
    fn satiation_and_rediscovery_are_non_monotonic() {
        // Just played: heavy satiation. A day later: much less.
        assert!(satiation(1, Some(1.0)) > satiation(1, Some(24.0)));
        assert!(satiation(1, Some(24.0)) > satiation(0, Some(24.0 * 30.0)));
        // Rediscovery peaks near a month, not at a day or a year.
        let day = rediscovery(10, Some(24.0));
        let month = rediscovery(10, Some(24.0 * 30.0));
        let year = rediscovery(10, Some(24.0 * 365.0));
        assert!(month > day && month > year, "{day} {month} {year}");
        assert_eq!(rediscovery(1, Some(24.0 * 30.0)), 0.0);
    }

    #[test]
    fn shrinkage_moves_with_evidence() {
        // No data: prior. Lots of data: observation.
        assert!((shrink(0.9, 0.4, 0.0, 50.0) - 0.4).abs() < 1e-12);
        assert!(shrink(0.9, 0.4, 10_000.0, 50.0) > 0.89);
        let mid = shrink(0.9, 0.4, 50.0, 50.0);
        assert!((mid - 0.65).abs() < 1e-12);
        // Beta posterior: 90 skips in 100 trials overwhelms a 0.4 prior.
        assert!(beta_posterior_mean(0.4, 12.0, 90.0, 100.0) > 0.8);
        assert!((beta_posterior_mean(0.4, 12.0, 0.0, 0.0) - 0.4).abs() < 1e-12);
    }

    #[test]
    fn circular_mean_wraps_midnight() {
        let (mean, r) = circular_mean_hour(&[23.0, 0.0, 1.0]).unwrap();
        assert!(circular_distance_hours(mean, 0.0) < 0.1, "mean {mean}");
        assert!(r > 0.9);
        let (_, r_spread) = circular_mean_hour(&[0.0, 6.0, 12.0, 18.0]).unwrap();
        assert!(r_spread < 0.05);
    }

    #[test]
    fn skip_hazard_orders_sensibly() {
        let p = HabitsProfile::generate(7);
        let loved = SkipHazardInputs {
            familiarity01: 1.0,
            ..Default::default()
        };
        let unknown = SkipHazardInputs {
            familiarity01: 0.0,
            context_mismatch: 0.8,
            ..Default::default()
        };
        let burst = SkipHazardInputs {
            consecutive_skips: 3,
            ..Default::default()
        };
        let neutral = SkipHazardInputs {
            familiarity01: 0.5,
            ..Default::default()
        };
        assert!(
            skip_probability(&p, Context::Comfort, &loved)
                < skip_probability(&p, Context::Discovery, &unknown)
        );
        assert!(
            skip_probability(&p, Context::Relax, &burst)
                > skip_probability(&p, Context::Relax, &neutral)
        );
        // Neutral track, neutral-ish context: near the profile mean.
        let near = skip_probability(&p, Context::Commute, &neutral);
        assert!(
            (near - p.any_skip_mean).abs() < 0.12,
            "{near} vs {}",
            p.any_skip_mean
        );
    }

    #[test]
    fn regimes_persist_and_weekends_shift() {
        let mut rng = Rng::new(42);
        let mut regime = DayRegime::Normal;
        let mut stays = 0;
        for _ in 0..2000 {
            let next = regime.next(&mut rng, false);
            if next == regime {
                stays += 1;
            }
            regime = next;
        }
        let stay_rate = stays as f64 / 2000.0;
        assert!(stay_rate > 0.30, "regimes flip too fast: {stay_rate}");
        // Weekend transitions land on WeekendSocial far more often.
        let mut rng = Rng::new(1);
        let weekend_hits = (0..2000)
            .filter(|_| DayRegime::Normal.next(&mut rng, true) == DayRegime::WeekendSocial)
            .count();
        let mut rng = Rng::new(1);
        let weekday_hits = (0..2000)
            .filter(|_| DayRegime::Normal.next(&mut rng, false) == DayRegime::WeekendSocial)
            .count();
        assert!(
            weekend_hits > weekday_hits * 4,
            "{weekend_hits} vs {weekday_hits}"
        );
    }
}
