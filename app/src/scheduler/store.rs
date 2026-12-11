//! Persistence: all scheduler state (play history, generated calendar,
//! counters derived from them) lives in ONE declared place:
//! `scheduler_state.json` inside the app state dir from `Config`. A move
//! or reinstall copies that one file. Writes go to a temp file renamed
//! over the target, so a crash mid-save cannot corrupt the state.

use super::calendar::DayPlan;
use super::habits::HabitsProfile;
use super::PlayRecord;
use crate::error::Result;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const STATE_FILE_NAME: &str = "scheduler_state.json";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SchedulerState {
    /// Every automated play, in order. All caps derive from this.
    pub records: Vec<PlayRecord>,
    /// The generated calendar the plans were quoted against.
    pub days: Vec<DayPlan>,
    /// Generated listening-habits profile, once created.
    /// `serde(default)` keeps pre-state files loadable.
    #[serde(default)]
    pub habits_profile: Option<HabitsProfile>,
    /// One-time correction marker. Builds before the paced sink
    /// (2026-12-10) raced every track in 1-2 seconds yet credited
    /// full durations, so a record with no measured played_seconds
    /// never represented real listening: Spotify counts a play only
    /// past 30 seconds. On first open by a current build those
    /// legacy records are dropped once, then this flag keeps the
    /// correction from ever running again.
    #[serde(default)]
    pub legacy_credit_corrected: bool,
}

#[derive(Debug)]
pub struct SchedulerStore {
    path: PathBuf,
    pub state: SchedulerState,
}

impl SchedulerStore {
    pub fn file_path(state_dir: &Path) -> PathBuf {
        state_dir.join(STATE_FILE_NAME)
    }

    /// Open the store under `state_dir`, loading existing state if present
    /// and starting empty otherwise.
    pub fn open(state_dir: &Path) -> Result<Self> {
        let path = Self::file_path(state_dir);
        let mut state: SchedulerState = if path.exists() {
            let body = std::fs::read_to_string(&path)?;
            serde_json::from_str(&body)?
        } else {
            SchedulerState::default()
        };
        if !state.legacy_credit_corrected {
            let before = state.records.len();
            state.records.retain(|r| r.played_seconds.is_some());
            state.legacy_credit_corrected = true;
            if path.exists() {
                let dropped = before - state.records.len();
                if dropped > 0 {
                    eprintln!(
                        "scheduler: dropped {dropped} pre-pacing play records \
                         that credited full durations for raced tracks"
                    );
                }
                // Persist the correction now so a crash before the
                // next save cannot resurrect the false minutes.
                let store = Self { path, state };
                store.save()?;
                return Ok(store);
            }
        }
        Ok(Self { path, state })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Persist the current state atomically (temp file + rename).
    pub fn save(&self) -> Result<()> {
        self.save_state(&self.state)
    }

    fn save_state(&self, state: &SchedulerState) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let body = serde_json::to_string_pretty(state)?;
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, body)?;
        std::fs::rename(&tmp, &self.path)?;
        Ok(())
    }

    /// Append one play and persist. This is the write path playback control
    /// will call as sessions actually play, keeping every cap restart-safe.
    pub fn record_play(&mut self, record: PlayRecord) -> Result<()> {
        // Save first, swap after: a failed save must not leave a
        // phantom play counting toward logged minutes and caps.
        let mut next = self.state.clone();
        next.records.push(record);
        self.save_state(&next)?;
        self.state = next;
        Ok(())
    }

    /// Replace the generated calendar and persist.
    pub fn set_days(&mut self, days: Vec<DayPlan>) -> Result<()> {
        let mut next = self.state.clone();
        next.days = days;
        self.save_state(&next)?;
        self.state = next;
        Ok(())
    }

    /// The persisted habits profile, if one has been generated.
    pub fn habits_profile(&self) -> Option<&HabitsProfile> {
        self.state.habits_profile.as_ref()
    }

    /// Return the persisted profile, generating and persisting one from
    /// `seed` first when none exists yet. A profile is created once;
    /// later calls return the stored one regardless of seed.
    pub fn ensure_habits_profile(&mut self, seed: u64) -> Result<&HabitsProfile> {
        if self.state.habits_profile.is_none() {
            let mut next = self.state.clone();
            next.habits_profile = Some(HabitsProfile::generate(seed));
            self.save_state(&next)?;
            self.state = next;
        }
        Ok(self.state.habits_profile.as_ref().expect("profile just set"))
    }

    /// Replace the profile with a fitted one (history import) and persist.
    pub fn set_habits_profile(&mut self, profile: HabitsProfile) -> Result<()> {
        let mut next = self.state.clone();
        next.habits_profile = Some(profile);
        self.save_state(&next)?;
        self.state = next;
        Ok(())
    }

    /// Replace the profile with a fresh one from a new seed and persist.
    pub fn regenerate_habits_profile(&mut self, seed: u64) -> Result<&HabitsProfile> {
        let mut next = self.state.clone();
        next.habits_profile = Some(HabitsProfile::generate(seed));
        self.save_state(&next)?;
        self.state = next;
        Ok(self.state.habits_profile.as_ref().expect("profile just set"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scheduler::calendar::{DayPlan, SessionPlan};
    use chrono::NaiveDate;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "spotifylarped-store-test-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn sample_record() -> PlayRecord {
        PlayRecord {
            track_id: "t0".to_string(),
            artist: "Artist 0".to_string(),
            date: NaiveDate::from_ymd_opt(2026, 2, 2).unwrap(),
            start_minute: 1230,
            duration_minutes: 4,
            played_seconds: None,
        }
    }

    #[test]
    fn state_round_trips_through_the_store() {
        let dir = temp_dir("roundtrip");
        let mut store = SchedulerStore::open(&dir).unwrap();
        assert!(store.state.records.is_empty());
        store.record_play(sample_record()).unwrap();
        store
            .set_days(vec![DayPlan {
                date: NaiveDate::from_ymd_opt(2026, 2, 2).unwrap(),
                active: true,
                minutes: 120,
                sessions: vec![SessionPlan {
                    start_minute: 1210,
                    minutes: 60,
                    pauses: Vec::new(),
                    early_end_minutes: None,
                }],
            }])
            .unwrap();
        drop(store);

        let reopened = SchedulerStore::open(&dir).unwrap();
        assert_eq!(reopened.state.records, vec![sample_record()]);
        assert_eq!(reopened.state.days.len(), 1);
        assert_eq!(reopened.state.days[0].sessions[0].start_minute, 1210);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_file_starts_empty_and_saves_on_demand() {
        let dir = temp_dir("fresh");
        let store = SchedulerStore::open(&dir).unwrap();
        // Empty, and born corrected: nothing legacy to drop.
        assert_eq!(
            store.state,
            SchedulerState {
                legacy_credit_corrected: true,
                ..SchedulerState::default()
            }
        );
        assert!(!SchedulerStore::file_path(&dir).exists());
        store.save().unwrap();
        assert!(SchedulerStore::file_path(&dir).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Exact on every discrete field, tolerant on floats: a profile
    /// reloaded from disk may differ by an ulp in a few float fields
    /// (serde_json's float parser), which is not a persistence failure.
    fn assert_profile_approx_eq(a: &HabitsProfile, b: &HabitsProfile) {
        assert_eq!(a.seed, b.seed);
        assert_eq!(a.window_start_minute, b.window_start_minute);
        assert_eq!(a.window_minutes, b.window_minutes);
        assert_eq!(a.start_jitter_minutes, b.start_jitter_minutes);
        assert_eq!(a.archetype, b.archetype);
        assert_eq!(a.skip_home_style, b.skip_home_style);
        assert_eq!(a.skip_style, b.skip_style);
        assert_eq!(a.session_len_family, b.session_len_family);
        assert_eq!(a.pause_len_min, b.pause_len_min);
        assert_eq!(a.pause_len_max, b.pause_len_max);
        assert_eq!(a.gap_extra_mean_minutes, b.gap_extra_mean_minutes);
        assert_eq!(a.clamps_applied, b.clamps_applied);
        let floats_a = [
            a.secondary_window_probability,
            a.active_days_mean,
            a.daily_minutes_tendency,
            a.session_len_median,
            a.session_len_sigma,
            a.session_len_weibull_k,
            a.sessions_per_day_tendency,
            a.any_skip_mean,
            a.early_skip_mean,
            a.new_track_share_exploit,
            a.new_track_share_explore,
            a.explore_stay_probability,
            a.top20_repeat_share,
            a.within_session_replay_probability,
            a.favourite_repeat_median_days,
            a.library_share,
            a.library_mix_ratio,
            a.long_pause_probability,
            a.inter_session_gap_median_hours,
            a.long_break_monthly_probability,
            a.weekend_volume_multiplier,
            a.seasonal_amplitude,
            a.chronotype_shift_hours,
            a.pause_probability,
            a.rank_weight_exponent,
            a.loyalty,
            a.extra_day_off_probability,
            a.early_end_probability,
            a.early_end_min_fraction,
        ];
        let floats_b = [
            b.secondary_window_probability,
            b.active_days_mean,
            b.daily_minutes_tendency,
            b.session_len_median,
            b.session_len_sigma,
            b.session_len_weibull_k,
            b.sessions_per_day_tendency,
            b.any_skip_mean,
            b.early_skip_mean,
            b.new_track_share_exploit,
            b.new_track_share_explore,
            b.explore_stay_probability,
            b.top20_repeat_share,
            b.within_session_replay_probability,
            b.favourite_repeat_median_days,
            b.library_share,
            b.library_mix_ratio,
            b.long_pause_probability,
            b.inter_session_gap_median_hours,
            b.long_break_monthly_probability,
            b.weekend_volume_multiplier,
            b.seasonal_amplitude,
            b.chronotype_shift_hours,
            b.pause_probability,
            b.rank_weight_exponent,
            b.loyalty,
            b.extra_day_off_probability,
            b.early_end_probability,
            b.early_end_min_fraction,
        ];
        for (x, y) in floats_a.iter().zip(floats_b.iter()) {
            assert!((x - y).abs() < 1e-9, "float drift {x} vs {y}");
        }
        for (x, y) in a.weekday_lean.iter().zip(b.weekday_lean.iter()) {
            assert!((x - y).abs() < 1e-9, "lean drift {x} vs {y}");
        }
    }

    #[test]
    fn habits_profile_persists_and_regenerates() {
        let dir = temp_dir("profile");
        let mut store = SchedulerStore::open(&dir).unwrap();
        assert!(store.habits_profile().is_none());

        let created = store.ensure_habits_profile(42).unwrap().clone();
        assert_eq!(created, HabitsProfile::generate(42));
        // Created once: a different seed does not replace it.
        let again = store.ensure_habits_profile(99).unwrap().clone();
        assert_eq!(again, created);
        drop(store);

        let mut reopened = SchedulerStore::open(&dir).unwrap();
        assert_profile_approx_eq(reopened.habits_profile().unwrap(), &created);

        let fresh = reopened.regenerate_habits_profile(99).unwrap().clone();
        assert_eq!(fresh, HabitsProfile::generate(99));
        assert_ne!(fresh, created);
        drop(reopened);

        let reopened = SchedulerStore::open(&dir).unwrap();
        assert_profile_approx_eq(reopened.habits_profile().unwrap(), &fresh);
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn legacy_unmeasured_records_are_dropped_once_on_open() {
        // The 2026-12-10 skip storm left 44 records with no
        // played_seconds crediting 157 false minutes. First open by
        // a current build drops them, keeps measured plays, and the
        // correction never runs twice.
        let dir = temp_dir("legacy-correction");
        std::fs::create_dir_all(&dir).unwrap();
        let mut measured = sample_record();
        measured.track_id = "real".to_string();
        measured.played_seconds = Some(187);
        let legacy_state = SchedulerState {
            records: vec![sample_record(), measured.clone()],
            days: Vec::new(),
            habits_profile: None,
            legacy_credit_corrected: false,
        };
        std::fs::write(
            SchedulerStore::file_path(&dir),
            serde_json::to_string_pretty(&legacy_state).unwrap(),
        )
        .unwrap();

        let store = SchedulerStore::open(&dir).unwrap();
        assert_eq!(store.state.records, vec![measured]);
        assert!(store.state.legacy_credit_corrected);
        drop(store);

        // Persisted: reopening sees the corrected state, and a
        // legacy-shaped record written afterwards is left alone.
        let mut reopened = SchedulerStore::open(&dir).unwrap();
        assert_eq!(reopened.state.records.len(), 1);
        reopened.record_play(sample_record()).unwrap();
        drop(reopened);
        let again = SchedulerStore::open(&dir).unwrap();
        assert_eq!(again.state.records.len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fresh_store_is_born_corrected_without_writing_a_file() {
        let dir = temp_dir("fresh-corrected");
        let store = SchedulerStore::open(&dir).unwrap();
        assert!(store.state.legacy_credit_corrected);
        assert!(!SchedulerStore::file_path(&dir).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
