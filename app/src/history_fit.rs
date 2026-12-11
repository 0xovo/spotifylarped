//! Fitting the habits profile to a real streaming-history export.
//!
//! The archetype profile is a prior. Imported history is evidence.
//! Every fitted trait is an empirical-Bayes posterior: with little
//! data the prior dominates, with thousands of plays the user's own
//! patterns dominate. Parsing is local and only aggregates survive;
//! raw rows are never stored.

use crate::error::{EngineError, Result};
use crate::scheduler::habits::{HabitsProfile, SKIP_BETA_CONCENTRATION};
use crate::scheduler::model::{beta_posterior_mean, circular_mean_hour, shrink};
use chrono::DateTime;
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
struct EndsongEntry {
    ts: String,
    #[serde(default)]
    ms_played: u64,
    #[serde(default)]
    spotify_track_uri: Option<String>,
    #[serde(default)]
    master_metadata_album_artist_name: Option<String>,
    #[serde(default)]
    skipped: Option<bool>,
    #[serde(default)]
    reason_end: Option<String>,
}

/// Aggregate statistics from a streaming-history export.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryStats {
    pub plays: u64,
    pub active_days: u64,
    pub span_days: f64,
    pub sessions: u64,
    pub median_session_minutes: f64,
    pub skip_rate: f64,
    pub early_skip_rate: f64,
    pub top_artist_share: f64,
    pub mean_start_hour: f64,
    pub start_hour_concentration: f64,
    pub daily_minutes_mean: f64,
}

/// Parse endsong bodies into aggregate history statistics.
/// Sessions split on a 30-minute inactivity gap. Skip flags fall
/// back to reason_end / short ms_played when the export omits the
/// explicit field (older exports do).
pub fn history_stats(contents: &[&str], utc_offset_secs: i64) -> Result<HistoryStats> {
    let mut seen: std::collections::HashSet<(String, u64, Option<String>)> =
        std::collections::HashSet::new();
    // (local unix secs, ms_played, artist, skipped, early)
    let mut plays: Vec<(i64, u64, String, bool, bool)> = Vec::new();
    for body in contents {
        let entries: Vec<EndsongEntry> = serde_json::from_str(body).map_err(|e| {
            EngineError::InvalidConfig(format!(
                "that is not a Spotify streaming history file: {e}"
            ))
        })?;
        for entry in entries {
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
            let local = ts.timestamp() + utc_offset_secs;
            let skipped = entry.skipped.unwrap_or_else(|| {
                entry.reason_end.as_deref() == Some("fwdbtn") || entry.ms_played < 30_000
            });
            let early = skipped && entry.ms_played < 30_000;
            plays.push((
                local,
                entry.ms_played,
                entry
                    .master_metadata_album_artist_name
                    .unwrap_or_else(|| "unknown".into()),
                skipped,
                early,
            ));
        }
    }
    if plays.is_empty() {
        return Err(EngineError::InvalidConfig(
            "no usable plays in those files".into(),
        ));
    }
    plays.sort_by_key(|p| p.0);
    let span_days =
        ((plays.last().unwrap().0 - plays.first().unwrap().0) as f64 / 86_400.0).max(1.0);
    let mut days = std::collections::HashSet::new();
    let mut artist_counts: std::collections::HashMap<&str, u64> =
        std::collections::HashMap::new();
    let mut hours: Vec<f64> = Vec::with_capacity(plays.len());
    let mut total_ms: u64 = 0;
    for (local, ms, artist, _, _) in &plays {
        days.insert(local.div_euclid(86_400));
        *artist_counts.entry(artist.as_str()).or_default() += 1;
        hours.push((local.rem_euclid(86_400) as f64) / 3600.0);
        total_ms += ms;
    }
    // Sessionize: gap over 30 minutes of inactivity starts a session.
    let mut session_minutes: Vec<f64> = Vec::new();
    let mut current_ms: u64 = 0;
    let mut prev_end: Option<i64> = None;
    for (local, ms, _, _, _) in &plays {
        let start = local - (*ms as i64 / 1000);
        if let Some(end) = prev_end {
            if start - end > 1800 && current_ms > 0 {
                session_minutes.push(current_ms as f64 / 60_000.0);
                current_ms = 0;
            }
        }
        current_ms += ms;
        prev_end = Some(*local);
    }
    if current_ms > 0 {
        session_minutes.push(current_ms as f64 / 60_000.0);
    }
    session_minutes.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let median_session = if session_minutes.is_empty() {
        0.0
    } else {
        session_minutes[session_minutes.len() / 2]
    };
    let n = plays.len() as f64;
    let skips = plays.iter().filter(|p| p.3).count() as f64;
    let early = plays.iter().filter(|p| p.4).count() as f64;
    let (mean_hour, concentration) = circular_mean_hour(&hours).unwrap_or((20.0, 0.0));
    Ok(HistoryStats {
        plays: plays.len() as u64,
        active_days: days.len() as u64,
        span_days,
        sessions: session_minutes.len() as u64,
        median_session_minutes: median_session,
        skip_rate: skips / n,
        early_skip_rate: early / n,
        top_artist_share: artist_counts.values().max().cloned().unwrap_or(0) as f64 / n,
        mean_start_hour: mean_hour,
        start_hour_concentration: concentration,
        daily_minutes_mean: total_ms as f64 / 60_000.0 / span_days,
    })
}

/// Fit a habits profile to real history with empirical-Bayes
/// shrinkage. Returns the fitted profile and a confidence in
/// [0, 1] from play count.
pub fn fit_profile_from_history(
    prior: &HabitsProfile,
    stats: &HistoryStats,
) -> (HabitsProfile, f64) {
    let mut fitted = prior.clone();
    let n = stats.plays as f64;
    // Skip rates: Beta posterior at the profile concentration.
    fitted.any_skip_mean = beta_posterior_mean(
        prior.any_skip_mean,
        SKIP_BETA_CONCENTRATION,
        stats.skip_rate * n,
        n,
    )
    .clamp(0.02, 0.95);
    fitted.early_skip_mean = beta_posterior_mean(
        prior.early_skip_mean,
        SKIP_BETA_CONCENTRATION,
        stats.early_skip_rate * n,
        n,
    )
    .clamp(0.0, fitted.any_skip_mean);
    // Session median: shrink in log space, prior strength ~40 sessions.
    if stats.median_session_minutes > 0.0 {
        let log_post = shrink(
            stats.median_session_minutes.ln(),
            prior.session_len_median.ln(),
            stats.sessions as f64,
            40.0,
        );
        fitted.session_len_median = log_post.exp().clamp(10.0, 180.0);
    }
    // Active days per week from observed density.
    let observed_active = (stats.active_days as f64 / stats.span_days * 7.0).clamp(0.5, 7.0);
    fitted.active_days_mean =
        shrink(observed_active, prior.active_days_mean, stats.span_days, 28.0).clamp(0.5, 7.0);
    // Sessions per active day.
    if stats.active_days > 0 {
        let observed = stats.sessions as f64 / stats.active_days as f64;
        fitted.sessions_per_day_tendency = shrink(
            observed,
            prior.sessions_per_day_tendency,
            stats.active_days as f64,
            21.0,
        )
        .clamp(1.0, 3.0);
    }
    // Chronotype: shift the wave so its peak leans toward the
    // observed mean hour, weighted by concentration and evidence.
    let evidence = shrink(1.0, 0.0, n, 300.0) * stats.start_hour_concentration;
    let target_shift = ((stats.mean_start_hour - 17.0 + 36.0) % 24.0) - 12.0;
    fitted.chronotype_shift_hours = shrink(
        target_shift.clamp(-4.0, 6.0),
        prior.chronotype_shift_hours,
        evidence * 100.0,
        35.0,
    )
    .clamp(-4.0, 6.0);
    // Daily minutes tendency.
    fitted.daily_minutes_tendency = shrink(
        stats.daily_minutes_mean,
        prior.daily_minutes_tendency,
        stats.span_days,
        28.0,
    )
    .clamp(10.0, 480.0);
    let confidence = n / (n + 300.0);
    (fitted, confidence)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_stats_and_fit_move_toward_the_user() {
        // Synthetic export: 60 days, evening sessions, heavy skips.
        let mut rows = Vec::new();
        for day in 0..60 {
            for k in 0..20 {
                let skipped = k % 2 == 0;
                rows.push(format!(
                    r#"{{"ts": "2026-{:02}-{:02}T{:02}:{:02}:00Z", "ms_played": {}, "master_metadata_album_artist_name": "{}", "spotify_track_uri": "spotify:track:d{day}t{k}", "skipped": {skipped}}}"#,
                    1 + day / 28,
                    1 + day % 28,
                    20 + (k / 12),
                    (k * 4) % 60,
                    if skipped { 12_000 } else { 210_000 },
                    if k < 14 { "Favourite" } else { "Other" },
                ));
            }
        }
        let body = format!("[{}]", rows.join(","));
        let stats = history_stats(&[&body], 0).unwrap();
        assert_eq!(stats.plays, 1200);
        assert!((stats.skip_rate - 0.5).abs() < 0.01);
        assert!((stats.top_artist_share - 0.7).abs() < 0.01);
        assert!(stats.median_session_minutes > 20.0, "{}", stats.median_session_minutes);
        let prior = HabitsProfile::generate(5);
        let (fitted, confidence) = fit_profile_from_history(&prior, &stats);
        assert!(confidence > 0.75, "confidence {confidence}");
        let lo = prior.any_skip_mean.min(0.5);
        let hi = prior.any_skip_mean.max(0.5);
        assert!(fitted.any_skip_mean >= lo - 1e-9 && fitted.any_skip_mean <= hi + 1e-9);
        assert!((fitted.any_skip_mean - 0.5).abs() < (prior.any_skip_mean - 0.5).abs());
        assert!(fitted.early_skip_mean <= fitted.any_skip_mean);
    }

    #[test]
    fn fit_with_tiny_history_stays_near_prior() {
        let prior = HabitsProfile::generate(5);
        let stats = HistoryStats {
            plays: 3,
            active_days: 1,
            span_days: 1.0,
            sessions: 1,
            median_session_minutes: 200.0,
            skip_rate: 1.0,
            early_skip_rate: 1.0,
            top_artist_share: 1.0,
            mean_start_hour: 4.0,
            start_hour_concentration: 1.0,
            daily_minutes_mean: 600.0,
        };
        let (fitted, confidence) = fit_profile_from_history(&prior, &stats);
        assert!(confidence < 0.05);
        assert!((fitted.any_skip_mean - prior.any_skip_mean).abs() < 0.15);
    }
}
