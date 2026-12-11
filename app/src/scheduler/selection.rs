//! Track selection: soft log-linear scoring over the user's ordered
//! picks (see scheduler::model), sampled by softmax at the persona
//! temperature inside a shuffle-without-replacement bag cycle, with
//! the harm-reduction play caps applied as hard eligibility filters.
//! A pick that would break a cap is never played; if nothing
//! eligible remains, the day simply ends early.
//!
//! Score terms: rank affinity, familiarity, satiation, rediscovery,
//! novelty, same-artist transition, artist crowding. Caps stay hard
//! backstops; everything else is a distribution, not a wall.

use super::model::{persona_temperature, score_track, Context, DayRegime, ScoreInputs};
use super::rng::Rng;
use super::{
    PlayRecord, SchedulerConfig, MAX_ARTIST_SHARE, MAX_TRACK_PLAYS_PER_DAY,
    MAX_TRACK_PLAYS_PER_WEEK, RECENCY_MINUTES, RECENCY_TRACKS,
};
use crate::engine::Track;
use chrono::{Datelike, NaiveDate};

/// One user pick. `rank` is 1 for the top pick.
#[derive(Debug, Clone, PartialEq)]
pub struct Pick {
    pub track: Track,
    pub rank: usize,
}

impl Pick {
    pub fn new(track: Track, rank: usize) -> Self {
        Self { track, rank }
    }
}

/// Source of genuine-library tracks for the mix slot. The shell
/// fetches the real list (liked songs, most-played as fallback)
/// before selection and hands it over as a VecLibrary.
pub trait LibrarySource {
    fn library_tracks(&self) -> Vec<Track>;
}

/// The real library list, fetched by the caller.
pub struct VecLibrary(pub Vec<Track>);

impl LibrarySource for VecLibrary {
    fn library_tracks(&self) -> Vec<Track> {
        self.0.clone()
    }
}

/// No library available (signed out of Search, or Spotify refused):
/// the mix slot falls back to picks, and the shell says so in the
/// journal instead of pretending the mix ran.
pub struct PicksOnlyLibrary;

impl LibrarySource for PicksOnlyLibrary {
    fn library_tracks(&self) -> Vec<Track> {
        Vec::new()
    }
}

/// Selection weight for a pick: top pick heaviest.
/// `rank` is 1-based from the top; rank_from_bottom = total - rank + 1.
pub fn weight_for_rank(rank: usize, total: usize) -> f64 {
    weight_for_rank_with_exponent(rank, total, 0.7)
}

/// Selection weight with a caller-supplied exponent (the habits
/// profile's, around the 0.7 baseline).
pub fn weight_for_rank_with_exponent(rank: usize, _total: usize, exponent: f64) -> f64 {
    // Rank is the pick's place in its kind list, 1 (top) to 5. The
    // expanded pool size must not dilute it: a 50-track album pick at
    // rank 1 and a track pick at rank 1 carry the same weight.
    let from_bottom = 6usize.saturating_sub(rank.clamp(1, 5));
    (from_bottom.max(1) as f64).powf(exponent)
}

fn track_minutes(track: &Track) -> u32 {
    ((track.duration_ms + 59_999) / 60_000).max(1) as u32
}

fn artist_of(track: &Track) -> String {
    track
        .artists
        .first()
        .cloned()
        .unwrap_or_else(|| "unknown".to_string())
}

/// Counters derived from the (simulated) full history for one date.
struct DayCounters {
    date: NaiveDate,
    week_start: NaiveDate,
    records: Vec<PlayRecord>,
}

impl DayCounters {
    /// History means played. Records stamped after the cutoff (a
    /// session recorded against tonight's window start before it
    /// happened, a plan that never played) are not plays yet and
    /// must not block selection through recency or caps.
    fn new(history: &[PlayRecord], date: NaiveDate, cutoff_abs: i64) -> Self {
        let week_start = date - chrono::Duration::days(date.weekday().num_days_from_monday() as i64);
        Self {
            date,
            week_start,
            records: history
                .iter()
                .filter(|r| r.abs_minute() <= cutoff_abs)
                .cloned()
                .collect(),
        }
    }

    fn plays_on(&self, track_id: &str, date: NaiveDate) -> u32 {
        self.records
            .iter()
            .filter(|r| r.track_id == track_id && r.date == date)
            .count() as u32
    }

    fn plays_this_week(&self, track_id: &str) -> u32 {
        let week_end = self.week_start + chrono::Duration::days(6);
        self.records
            .iter()
            .filter(|r| r.track_id == track_id && r.date >= self.week_start && r.date <= week_end)
            .count() as u32
    }

    fn artist_plays_today(&self, artist: &str) -> u32 {
        self.records
            .iter()
            .filter(|r| r.artist == artist && r.date == self.date)
            .count() as u32
    }

    fn lifetime_plays(&self, track_id: &str) -> u32 {
        self.records.iter().filter(|r| r.track_id == track_id).count() as u32
    }

    fn last_play_abs(&self, track_id: &str, cursor_abs: i64) -> Option<i64> {
        self.records
            .iter()
            .filter(|r| r.track_id == track_id && r.abs_minute() <= cursor_abs)
            .map(|r| r.abs_minute())
            .max()
    }

    fn total_plays_today(&self) -> u32 {
        self.records.iter().filter(|r| r.date == self.date).count() as u32
    }

    /// Hard-cap eligibility of one candidate at the simulated cursor.
    /// `relax` is the explicit-flip escape hatch: 0 = every rule,
    /// 1 = recency gives way, 2 = recency and artist share give
    /// way. Per-track day/week caps never relax. Relaxation only
    /// runs when the stricter pass produced an empty playlist, so
    /// a flip the user ordered is never refused by recency alone
    /// (phantom records aged past the future
    /// filter and locked out his whole pool).
    fn eligible(&self, track: &Track, cursor_abs: i64, relax: u8) -> bool {
        let id = track.id.as_str();
        if self.plays_on(id, self.date) >= MAX_TRACK_PLAYS_PER_DAY {
            return false;
        }
        if self.plays_this_week(id) >= MAX_TRACK_PLAYS_PER_WEEK {
            return false;
        }
        // Recency: not among the last RECENCY_TRACKS plays, and not played
        // within RECENCY_MINUTES of the cursor.
        if relax == 0 {
            if let Some(pos) = self
                .records
                .iter()
                .rposition(|r| r.track_id == id && r.abs_minute() <= cursor_abs)
            {
            // The last-N rule is about today's listening. Gating it
            // on all history blocks a small pool forever: once every
            // pick has played, each is always among the last N plays
            // and no new play can ever clear it.
            if self.records[pos].date == self.date
                && self.records.len() - pos <= RECENCY_TRACKS
            {
                return false;
            }
                if cursor_abs - self.records[pos].abs_minute() < RECENCY_MINUTES {
                    return false;
                }
            }
        }
        // Artist share: once the day has a few plays, one artist may hold
        // at most MAX_ARTIST_SHARE of them.
        if relax >= 2 {
            return true;
        }
        let total_after = self.total_plays_today() + 1;
        if total_after >= 5 {
            let share = (self.artist_plays_today(&artist_of(track)) + 1) as f64 / total_after as f64;
            if share > MAX_ARTIST_SHARE + 1e-9 {
                return false;
            }
        }
        true
    }
}

/// Weighted draw (roulette) over (index, weight) pairs.
fn weighted_draw(rng: &mut Rng, items: &[(usize, f64)]) -> Option<usize> {
    if items.is_empty() {
        return None;
    }
    let total: f64 = items.iter().map(|(_, w)| *w).sum();
    if total <= 0.0 {
        return Some(items[0].0);
    }
    let mut roll = rng.next_f64() * total;
    for (idx, w) in items {
        roll -= *w;
        if roll <= 0.0 {
            return Some(*idx);
        }
    }
    items.last().map(|(idx, _)| *idx)
}

/// Build one day's playlist: picks drawn from a weighted bag, with
/// genuine-library tracks interleaved to the configured mix ratio when a
/// library source provides them. Stops at `budget_minutes` of music or
/// when no eligible track remains.
pub fn select_day_playlist(
    picks: &[Pick],
    library: &dyn LibrarySource,
    budget_minutes: u32,
    history: &[PlayRecord],
    date: NaiveDate,
    cfg: &SchedulerConfig,
    rng: &mut Rng,
) -> Vec<Track> {
    let cursor = date.num_days_from_ce() as i64 * 1440 + cfg.window_start_minute as i64;
    select_day_playlist_at(picks, library, budget_minutes, history, date, cfg, rng, cursor)
}

/// Live selection for a session starting now. The cursor is the real
/// clock, and history stamped in the future does not count as played.
pub fn select_day_playlist_at(
    picks: &[Pick],
    library: &dyn LibrarySource,
    budget_minutes: u32,
    history: &[PlayRecord],
    date: NaiveDate,
    cfg: &SchedulerConfig,
    rng: &mut Rng,
    now_abs_minute: i64,
) -> Vec<Track> {
    for relax in [0u8, 1, 2] {
        let playlist = select_pass(
            picks, library, budget_minutes, history, date, cfg, rng, now_abs_minute, relax,
        );
        if !playlist.is_empty() || picks.is_empty() {
            return playlist;
        }
    }
    Vec::new()
}

#[allow(clippy::too_many_arguments)]
fn select_pass(
    picks: &[Pick],
    library: &dyn LibrarySource,
    budget_minutes: u32,
    history: &[PlayRecord],
    date: NaiveDate,
    cfg: &SchedulerConfig,
    rng: &mut Rng,
    now_abs_minute: i64,
    relax: u8,
) -> Vec<Track> {
    let library_tracks = library.library_tracks();
    let ratio = cfg.effective_ratio();
    let mut counters = DayCounters::new(history, date, now_abs_minute);
    let mut cursor_abs = now_abs_minute;
    let mut bag: Vec<usize> = Vec::new();
    let mut playlist: Vec<Track> = Vec::new();
    let mut total_minutes: u32 = 0;
    let mut lib_chosen: u32 = 0;
    // Session context for the day: regime prior when a profile is
    // attached, Comfort otherwise. One context per playlist keeps
    // the queue coherent instead of re-rolling intent per track.
    let weekend = matches!(
        date.weekday(),
        chrono::Weekday::Sat | chrono::Weekday::Sun
    );
    let context = if cfg.profile.is_some() {
        let regime = DayRegime::initial(rng, weekend);
        Context::ALL[rng.sample_categorical(&regime.context_weights())]
    } else {
        Context::Comfort
    };
    let temperature = cfg
        .profile
        .as_ref()
        .map(persona_temperature)
        .unwrap_or(1.0)
        * context.temperature_multiplier();
    let mut prev_artist: Option<String> = None;

    for _ in 0..10_000 {
        if total_minutes >= budget_minutes {
            break;
        }
        let chosen_so_far = playlist.len() as u32;
        let want_library = !library_tracks.is_empty()
            && (lib_chosen as f64) < (((chosen_so_far + 1) as f64) * ratio).round();

        let mut picked: Option<Track> = None;
        if want_library {
            picked = draw_from_pool(&library_tracks, &counters, cursor_abs, rng, relax, |_| 1.0);
        }
        if picked.is_none() {
            picked = draw_from_bag(
                picks,
                &mut bag,
                &counters,
                cursor_abs,
                rng,
                cfg.rank_exponent(),
                context,
                temperature,
                prev_artist.as_deref(),
                relax,
            );
        }
        if picked.is_none() && !want_library && !library_tracks.is_empty() {
            picked = draw_from_pool(&library_tracks, &counters, cursor_abs, rng, relax, |_| 1.0);
        }
        let track = match picked {
            Some(t) => t,
            None => break,
        };
        let is_library = !picks.iter().any(|p| p.track.id == track.id);
        if is_library {
            lib_chosen += 1;
        }
        let minutes = track_minutes(&track);
        counters.records.push(PlayRecord {
            track_id: track.id.clone(),
            artist: artist_of(&track),
            date,
            start_minute: cursor_abs.rem_euclid(1440) as u32,
            duration_minutes: minutes,
            played_seconds: None,
        });
        cursor_abs += minutes as i64;
        total_minutes += minutes;
        prev_artist = Some(artist_of(&track));
        playlist.push(track);
    }
    playlist
}


/// Why a live selection came back empty, in the user's words. Caps
/// only get blamed when caps are actually the reason.
pub fn empty_playlist_reason(
    picks: &[Pick],
    history: &[PlayRecord],
    date: NaiveDate,
    now_abs_minute: i64,
) -> &'static str {
    let counters = DayCounters::new(history, date, now_abs_minute);
    let capped = picks.iter().all(|p| {
        counters.plays_on(&p.track.id, date) >= MAX_TRACK_PLAYS_PER_DAY
            || counters.plays_this_week(&p.track.id) >= MAX_TRACK_PLAYS_PER_WEEK
    });
    if capped && !picks.is_empty() {
        return "Nothing playable left today under the caps.";
    }
    // Artist share is its own wall: waiting does not help, only
    // other artists playing (or tomorrow) does. Name it.
    let total_after = counters.total_plays_today() + 1;
    if total_after >= 5
        && !picks.is_empty()
        && picks.iter().all(|p| {
            let share =
                (counters.artist_plays_today(&artist_of(&p.track)) + 1) as f64 / total_after as f64;
            share > MAX_ARTIST_SHARE + 1e-9
        })
    {
        return "One artist already holds today's share. Add picks from other artists, or flip again tomorrow.";
    }
    "Everything playable was played too recently. Give it a little while, then flip again."
}

/// Draw one eligible track from an arbitrary pool (used for library tracks).
fn draw_from_pool(
    pool: &[Track],
    counters: &DayCounters,
    cursor_abs: i64,
    rng: &mut Rng,
    relax: u8,
    weight: impl Fn(&Track) -> f64,
) -> Option<Track> {
    let eligible: Vec<(usize, f64)> = pool
        .iter()
        .enumerate()
        .filter(|(_, t)| counters.eligible(t, cursor_abs, relax))
        .map(|(i, t)| (i, weight(t)))
        .collect();
    weighted_draw(rng, &eligible).map(|i| pool[i].clone())
}

/// Draw one eligible pick from the weighted bag; refills the bag (a fresh
/// shuffle-without-replacement cycle) when it runs dry.
#[allow(clippy::too_many_arguments)]
fn draw_from_bag(
    picks: &[Pick],
    bag: &mut Vec<usize>,
    counters: &DayCounters,
    cursor_abs: i64,
    rng: &mut Rng,
    exponent: f64,
    context: Context,
    temperature: f64,
    prev_artist: Option<&str>,
    relax: u8,
) -> Option<Track> {
    for _attempt in 0..2 {
        if bag.is_empty() {
            *bag = (0..picks.len()).collect();
        }
        let today = counters.date;
        let eligible: Vec<(usize, f64)> = bag
            .iter()
            .filter(|idx| counters.eligible(&picks[**idx].track, cursor_abs, relax))
            .map(|idx| {
                let pick = &picks[*idx];
                let artist = artist_of(&pick.track);
                let hours_since_last = counters
                    .last_play_abs(&pick.track.id, cursor_abs)
                    .map(|m| ((cursor_abs - m).max(0) as f64) / 60.0);
                let mut score = score_track(
                    &ScoreInputs {
                        affinity: weight_for_rank_with_exponent(
                            pick.rank,
                            picks.len(),
                            exponent,
                        )
                        .ln(),
                        lifetime_plays: counters.lifetime_plays(&pick.track.id),
                        plays_last_day: counters.plays_on(&pick.track.id, today),
                        artist_plays_today: counters.artist_plays_today(&artist),
                        hours_since_last,
                        same_artist_as_prev: prev_artist == Some(artist.as_str()),
                        is_library: false,
                        context_fit: 0.0,
                    },
                    context,
                );
                if relax > 0 {
                    // Relaxed pass: the longest-unplayed pick is
                    // the most due. Age in hours, capped, as a
                    // gentle score bonus.
                    let age_hours = hours_since_last.unwrap_or(48.0).min(48.0);
                    score += (1.0 + age_hours / 12.0).ln();
                }
                // Softmax sampling weight at persona temperature.
                (*idx, (score / temperature.max(0.05)).exp())
            })
            .collect();
        if let Some(idx) = weighted_draw(rng, &eligible) {
            bag.retain(|b| *b != idx);
            return Some(picks[idx].track.clone());
        }
        // Nothing in this bag is eligible; force a refill and try once more.
        bag.clear();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str, artist: &str, seconds: u64) -> Track {
        Track {
            id: id.to_string(),
            name: format!("Song {id}"),
            artists: vec![artist.to_string()],
            album_name: None,
            duration_ms: seconds * 1000,
            explicit: false,
            popularity: None,
            image_url: None,
            preview_url: None,
        }
    }

    fn picks(n: usize) -> Vec<Pick> {
        (0..n)
            .map(|i| Pick::new(track(&format!("t{i}"), &format!("Artist {i}"), 210), i + 1))
            .collect()
    }

    fn cfg() -> SchedulerConfig {
        SchedulerConfig::default()
    }

    fn date() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 2, 2).unwrap() // a Monday
    }

    struct FakeLibrary(Vec<Track>);
    impl LibrarySource for FakeLibrary {
        fn library_tracks(&self) -> Vec<Track> {
            self.0.clone()
        }
    }

    #[test]
    fn rank_weights_favor_the_top_pick() {
        assert!(weight_for_rank(1, 5) > weight_for_rank(3, 5));
        assert!(weight_for_rank(3, 5) > weight_for_rank(5, 5));
        assert!((weight_for_rank(1, 5) - 5f64.powf(0.7)).abs() < 1e-9);
        assert!((weight_for_rank(5, 5) - 1.0).abs() < 1e-9);
    }

    #[test]
    fn no_repeat_within_recency_window() {
        let picks = picks(15);
        let mut rng = Rng::new(99);
        let playlist = select_day_playlist(&picks, &PicksOnlyLibrary, 170, &[], date(), &cfg(), &mut rng);
        assert!(playlist.len() >= 20, "got {}", playlist.len());
        for (i, t) in playlist.iter().enumerate() {
            for (j, other) in playlist.iter().enumerate() {
                if i != j && t.id == other.id {
                    assert!(i.abs_diff(j) > RECENCY_TRACKS, "repeat at {i} and {j}");
                }
            }
        }
    }

    #[test]
    fn per_track_daily_cap_holds_with_tiny_pool() {
        let picks = picks(3);
        let mut rng = Rng::new(5);
        let playlist = select_day_playlist(&picks, &PicksOnlyLibrary, 240, &[], date(), &cfg(), &mut rng);
        for pick in &picks {
            let count = playlist.iter().filter(|t| t.id == pick.track.id).count();
            assert!(count <= MAX_TRACK_PLAYS_PER_DAY as usize, "{} played {count}x", pick.track.id);
        }
    }

    #[test]
    fn artist_share_cap_holds() {
        let mut pool = vec![Pick::new(track("a1", "Solo Artist", 200), 1)];
        for i in 0..10 {
            pool.push(Pick::new(track(&format!("b{i}"), &format!("Band {i}"), 200), i + 2));
        }
        let mut rng = Rng::new(11);
        let playlist = select_day_playlist(&pool, &PicksOnlyLibrary, 170, &[], date(), &cfg(), &mut rng);
        assert!(playlist.len() >= 10, "got {}", playlist.len());
        let solo = playlist.iter().filter(|t| t.artists[0] == "Solo Artist").count();
        let share = solo as f64 / playlist.len() as f64;
        assert!(share <= MAX_ARTIST_SHARE + 0.01, "share {share}");
    }

    #[test]
    fn library_mix_lands_in_band_when_library_exists() {
        let picks = picks(12);
        let lib: Vec<Track> = (0..12)
            .map(|i| track(&format!("lib{i}"), &format!("Lib Artist {i}"), 210))
            .collect();
        let mut rng = Rng::new(3);
        let playlist = select_day_playlist(&picks, &FakeLibrary(lib), 170, &[], date(), &cfg(), &mut rng);
        assert!(playlist.len() >= 20, "got {}", playlist.len());
        let lib_count = playlist.iter().filter(|t| t.id.starts_with("lib")).count();
        let share = lib_count as f64 / playlist.len() as f64;
        assert!((0.15..=0.35).contains(&share), "library share {share}");
    }

    #[test]
    fn library_mix_counts_at_quarter_share() {
        // The shipped default shape: ratio 0.25 over a full window
        // budget. Count the actual library tracks in the playlist.
        let picks = picks(30);
        let lib: Vec<Track> = (0..50)
            .map(|i| track(&format!("lib{i}"), &format!("Lib Artist {i}"), 210))
            .collect();
        let mut c = cfg();
        c.library_mix_ratio = 0.25;
        let mut rng = Rng::new(7);
        let playlist =
            select_day_playlist(&picks, &VecLibrary(lib), 480, &[], date(), &c, &mut rng);
        let lib_count = playlist.iter().filter(|t| t.id.starts_with("lib")).count();
        let share = lib_count as f64 / playlist.len() as f64;
        println!(
            "library mix: {lib_count} of {} tracks = {share:.3}",
            playlist.len()
        );
        assert!(playlist.len() >= 80, "got {}", playlist.len());
        assert!((0.20..=0.30).contains(&share), "library share {share}");
    }

    #[test]
    fn picks_only_stub_yields_picks_only() {
        let picks = picks(8);
        let mut rng = Rng::new(21);
        let playlist = select_day_playlist(&picks, &PicksOnlyLibrary, 120, &[], date(), &cfg(), &mut rng);
        assert!(!playlist.is_empty());
        assert!(playlist.iter().all(|t| !t.id.starts_with("lib")));
    }

    #[test]
    fn recency_expires_by_next_day_for_small_pools() {
        // Five picks, all played yesterday: the last-N rule must not
        // block them forever.
        let picks = picks(5);
        let yesterday = date() - chrono::Duration::days(1);
        let history: Vec<PlayRecord> = (0..5)
            .map(|i| PlayRecord {
                track_id: format!("t{i}"),
                artist: format!("Artist {i}"),
                date: yesterday,
                start_minute: 1200 + (i as u32) * 10,
                duration_minutes: 4,
                played_seconds: None,
            })
            .collect();
        let mut rng = Rng::new(3);
        let playlist =
            select_day_playlist(&picks, &PicksOnlyLibrary, 60, &history, date(), &cfg(), &mut rng);
        assert!(!playlist.is_empty(), "small pool blocked forever");
    }

    #[test]
    fn weekly_cap_blocks_a_track_at_twelve() {
        let picks = picks(6);
        // History: t0 already played 12 times this week (Mon-Fri before).
        let mut history = Vec::new();
        let monday = date();
        for k in 0..12 {
            history.push(PlayRecord {
                track_id: "t0".to_string(),
                artist: "Artist 0".to_string(),
                date: monday + chrono::Duration::days((k % 5) as i64),
                start_minute: 1200 + (k as u32) * 10,
                duration_minutes: 4,
                played_seconds: None,
            });
        }
        let mut rng = Rng::new(8);
        let saturday = monday + chrono::Duration::days(5);
        let playlist = select_day_playlist(&picks, &PicksOnlyLibrary, 120, &history, saturday, &cfg(), &mut rng);
        assert!(playlist.iter().all(|t| t.id != "t0"));
    }

    #[test]
    fn sixty_day_profile_simulation_never_breaks_a_cap() {
        use crate::scheduler::calendar::generate_calendar;
        use crate::scheduler::HabitsProfile;

        for seed in [5u64, 23] {
            let mut profile = HabitsProfile::generate(seed);
            profile.window_minutes = 480;
            let cfg = SchedulerConfig {
                window_start_minute: profile.window_start_minute,
                profile: Some(profile),
                seed,
                ..Default::default()
            };
            let picks = picks(12);
            let start = NaiveDate::from_ymd_opt(2026, 1, 5).unwrap();
            let days = generate_calendar(start, start + chrono::Duration::days(59), 150, &cfg);
            assert_eq!(days.len(), 60);
            let mut history: Vec<PlayRecord> = Vec::new();
            let mut rng = Rng::new(seed ^ 0x51ab);
            for day in &days {
                assert!(day.minutes <= crate::scheduler::RECOMMENDED_DAILY_LIMIT);
                if !day.active {
                    continue;
                }
                let playlist = select_day_playlist(
                    &picks,
                    &PicksOnlyLibrary,
                    day.minutes,
                    &history,
                    day.date,
                    &cfg,
                    &mut rng,
                );
                for pick in &picks {
                    let count = playlist.iter().filter(|t| t.id == pick.track.id).count() as u32;
                    assert!(
                        count <= MAX_TRACK_PLAYS_PER_DAY,
                        "seed {seed} {} played {count}x on {}",
                        pick.track.id,
                        day.date
                    );
                }
                if playlist.len() >= 5 {
                    for pick in &picks {
                        let artist = &pick.track.artists[0];
                        let share = playlist.iter().filter(|t| &t.artists[0] == artist).count()
                            as f64
                            / playlist.len() as f64;
                        assert!(share <= MAX_ARTIST_SHARE + 1e-9, "seed {seed} share {share}");
                    }
                }
                for (i, t) in playlist.iter().enumerate() {
                    for (j, other) in playlist.iter().enumerate() {
                        if i != j && t.id == other.id {
                            assert!(
                                i.abs_diff(j) > RECENCY_TRACKS,
                                "seed {seed} repeat on {}",
                                day.date
                            );
                        }
                    }
                }
                let mut cursor = day
                    .sessions
                    .first()
                    .map(|s| s.start_minute)
                    .unwrap_or(1200);
                for t in &playlist {
                    let minutes = ((t.duration_ms + 59_999) / 60_000).max(1) as u32;
                    history.push(PlayRecord {
                        track_id: t.id.clone(),
                        artist: t.artists.first().cloned().unwrap_or_default(),
                        date: day.date,
                        start_minute: cursor,
                        duration_minutes: minutes,
                        played_seconds: None,
                    });
                    cursor += minutes;
                }
            }
            assert!(history.len() > 500, "seed {seed} only {} plays", history.len());
            // Per-track weekly cap across the whole simulated run.
            let mut by_week: std::collections::HashMap<(String, NaiveDate), u32> =
                Default::default();
            for r in &history {
                let week_start = r.date
                    - chrono::Duration::days(r.date.weekday().num_days_from_monday() as i64);
                *by_week.entry((r.track_id.clone(), week_start)).or_default() += 1;
            }
            assert!(by_week.values().all(|c| *c <= MAX_TRACK_PLAYS_PER_WEEK));
        }
    }

    #[test]
    fn future_records_do_not_block_a_live_flip() {
        // The 2026-12-10 refusal: five track picks, five records
        // stamped tonight 20:00-20:07 while it is still afternoon.
        let picks: Vec<Pick> = (0..5)
            .map(|i| Pick::new(track(&format!("t{i}"), "Drake", 210), i + 1))
            .collect();
        let history: Vec<PlayRecord> = (0..5)
            .map(|i| PlayRecord {
                track_id: format!("t{i}"),
                artist: "Drake".to_string(),
                date: date(),
                start_minute: 1200 + i as u32,
                duration_minutes: 4,
                played_seconds: None,
            })
            .collect();
        let now_abs = date().num_days_from_ce() as i64 * 1440 + 17 * 60 + 2;
        let mut rng = Rng::new(7);
        let playlist = select_day_playlist_at(
            &picks, &PicksOnlyLibrary, 313, &history, date(), &cfg(), &mut rng, now_abs,
        );
        assert!(!playlist.is_empty(), "future records must not empty the playlist");
        // And the diagnosis never blames caps for recency.
        let recent: Vec<PlayRecord> = (0..5)
            .map(|i| PlayRecord {
                track_id: format!("t{i}"),
                artist: "Drake".to_string(),
                date: date(),
                start_minute: 17 * 60,
                duration_minutes: 4,
                played_seconds: None,
            })
            .collect();
        // All five recent plays are one artist, so the binding wall
        // is artist share, and the reason must say so, not recency.
        assert!(empty_playlist_reason(&picks, &recent, date(), now_abs).contains("share"));
    }

    #[test]
    fn explicit_flip_relaxes_recency_and_share_instead_of_refusing() {
        // Regression shape: five track picks,
        // all one artist, phantom records stamped 20:00 today (no
        // longer future at the 20:44 flip) plus real plays earlier.
        // Recency and artist share together locked out the pool.
        let picks: Vec<Pick> = (0..5)
            .map(|i| Pick::new(track(&format!("t{i}"), "Drake", 210), i + 1))
            .collect();
        let mut history: Vec<PlayRecord> = (0..5)
            .map(|i| PlayRecord {
                track_id: format!("t{i}"),
                artist: "Drake - Some Album".to_string(),
                date: date(),
                start_minute: 1200 + (i as u32) * 3,
                duration_minutes: 4,
                played_seconds: None,
            })
            .collect();
        for i in 0..4 {
            history.push(PlayRecord {
                track_id: format!("t{i}"),
                artist: "Drake".to_string(),
                date: date(),
                start_minute: 1093 + (i as u32) * 3,
                duration_minutes: 4,
                played_seconds: None,
            });
        }
        let now_abs = date().num_days_from_ce() as i64 * 1440 + 20 * 60 + 44;
        let mut rng = Rng::new(7);
        let playlist = select_day_playlist_at(
            &picks, &PicksOnlyLibrary, 313, &history, date(), &cfg(), &mut rng, now_abs,
        );
        assert!(!playlist.is_empty(), "explicit flip refused by recency/share");
    }

    #[test]
    fn relaxation_never_breaks_per_track_caps() {
        // One pick already at the daily cap: even the relaxed
        // passes must refuse, and the reason must blame caps.
        let picks = vec![Pick::new(track("t0", "Drake", 210), 1)];
        let history: Vec<PlayRecord> = (0..MAX_TRACK_PLAYS_PER_DAY)
            .map(|i| PlayRecord {
                track_id: "t0".to_string(),
                artist: "Drake".to_string(),
                date: date(),
                start_minute: 600 + i * 10,
                duration_minutes: 4,
                played_seconds: None,
            })
            .collect();
        let now_abs = date().num_days_from_ce() as i64 * 1440 + 20 * 60;
        let mut rng = Rng::new(7);
        let playlist = select_day_playlist_at(
            &picks, &PicksOnlyLibrary, 120, &history, date(), &cfg(), &mut rng, now_abs,
        );
        assert!(playlist.is_empty(), "daily cap relaxed away");
        assert!(empty_playlist_reason(&picks, &history, date(), now_abs).contains("caps"));
    }
}
