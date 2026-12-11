//! Playback control: Spotify Connect remote control of the
//! official Spotify app, driven by the scheduler's plans.
//!
//! - `policy`: the single choke point for 401 refresh, 429 cooldown and
//!   the 403 halt rule, shared by every player call.
//! - `runner`: the session runner. It is tick-driven: the caller polls
//!   roughly every `PlayerConfig::poll_interval_secs` and calls `tick`;
//!   the runner never sleeps, which keeps it deterministic under test.
//! - `mock` (tests only): a scripted PlaybackEngine for the runner tests.
//!
//! The product's core rule lives in the runner: real listening always
//! wins. If the user starts playing anything themselves, on any device,
//! the engine yields immediately and does not resume until the AFK rule
//! (`PlayerConfig::afk_resume_delay_secs` after the interruption) allows.

pub mod policy;
pub mod runner;

#[cfg(test)]
pub(crate) mod mock;

pub use policy::{ApiPolicy, PolicyAction};
pub use runner::SessionRunner;

use crate::engine::{PlaybackState, Track};
use crate::error::{EngineError, Result};
use crate::scheduler::Pick;
use crate::token_store::{TokenSet, TokenStore};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq)]
pub struct PlayerConfig {
    /// Advisory poll cadence for the caller's loop (the runner itself is
    /// tick-driven and never sleeps).
    pub poll_interval_secs: u64,
    /// How many tracks ahead of the current one are fed into Spotify's
    /// queue.
    pub queue_lookahead: usize,
    /// After a user override, the engine stays yielded for at least this
    /// long (the AFK rule; a user setting in the app preferences later).
    pub afk_resume_delay_secs: u64,
    /// Consecutive 429s (no success in between) that halt a session.
    pub max_rate_limit_strikes: u32,
    /// How long a track may sit loaded-but-not-playing (or never load)
    /// before the runner treats the start as stalled: retry the load
    /// once, then skip. A load that never reaches playing must not
    /// leave the session claiming to run forever.
    pub start_timeout_secs: u64,
    /// Tracks that fail to start in a row before the session halts
    /// honestly instead of skipping through the whole playlist.
    pub max_failed_starts: usize,
    /// The playback device is exclusively ours (librespot: the app is
    /// the player, and Spotify shows it in the Connect picker). A
    /// foreign track PLAYING in it mid-session is the user
    /// remote-controlling our device from Spotify: yield instantly,
    /// never reload the queue over him (proven live 2026-12-10
    /// 22:14, twice in five seconds). Only a foreign track left
    /// PAUSED in it before a fresh flip is our own leftover, taken
    /// over by the flip.
    pub own_device_exclusive: bool,
    /// Volume the session starts at, percent. Applied once, right
    /// before the first track loads, so a level changed in Spotify
    /// since the last session does not carry into this one. A
    /// resume after a yield does not re-apply it: by then the
    /// level is the user's business again.
    pub start_volume_percent: Option<u32>,
}

impl Default for PlayerConfig {
    fn default() -> Self {
        Self {
            poll_interval_secs: 5,
            queue_lookahead: 3,
            afk_resume_delay_secs: 900,
            max_rate_limit_strikes: policy::DEFAULT_MAX_RATE_LIMIT_STRIKES,
            start_timeout_secs: 25,
            max_failed_starts: 3,
            own_device_exclusive: false,
            start_volume_percent: None,
        }
    }
}

/// One track of a session playlist, in playback form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedTrack {
    pub uri: String,
    pub track_id: String,
    pub artist: String,
    pub duration_ms: u64,
}

impl PlannedTrack {
    pub fn from_track(track: &Track) -> Self {
        Self {
            uri: format!("spotify:track:{}", track.id),
            track_id: track.id.clone(),
            artist: track.artists.first().cloned().unwrap_or_default(),
            duration_ms: track.duration_ms,
        }
    }

    pub fn from_pick(pick: &Pick) -> Self {
        Self::from_track(&pick.track)
    }

    /// Whole minutes, rounded to nearest, for scheduler PlayRecords.
    pub fn duration_minutes(&self) -> u32 {
        ((self.duration_ms + 30_000) / 60_000) as u32
    }
}

pub fn playlist_from_tracks(tracks: &[Track]) -> Vec<PlannedTrack> {
    tracks.iter().map(PlannedTrack::from_track).collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InterruptReason {
    /// The user started playing something that is not ours.
    UserOverride,
    /// Playback moved to a different device than the session's.
    UserDeviceSwitch,
    /// Playback vanished mid-session (app closed, device gone).
    PlaybackGone,
}

/// How the runner inferred a yield: where the user's command landed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum YieldSource {
    /// Playback moved to another device (cluster active device is
    /// not ours): he pressed play on his phone or the web player.
    Displacement,
    /// A non-queue track started on our own Connect device: he
    /// remote-controlled Spotifylarped from Spotify.
    ForeignOnOurDevice,
    /// A foreign track on a device that is not ours, seen through
    /// the account-wide view without a device switch mid-session.
    ForeignElsewhere,
    /// Playback vanished with nothing foreign to name.
    PlaybackGone,
}

impl YieldSource {
    pub fn as_str(&self) -> &'static str {
        match self {
            YieldSource::Displacement => "displacement",
            YieldSource::ForeignOnOurDevice => "foreign-track-on-our-device",
            YieldSource::ForeignElsewhere => "foreign-track-elsewhere",
            YieldSource::PlaybackGone => "playback-gone",
        }
    }
}

/// What the runner actually saw when it yielded to foreign playback.
/// Kept so the UI can name what was detected instead of guessing, and
/// so the session log carries the evidence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForeignEvidence {
    pub track_uri: Option<String>,
    pub track_name: Option<String>,
    pub device_id: Option<String>,
    pub device_name: Option<String>,
    pub is_playing: bool,
    pub progress_ms: Option<u64>,
    pub timestamp_ms: Option<i64>,
    pub source: YieldSource,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionState {
    NotStarted,
    /// Play was issued for the first track but nothing has been
    /// observed actually playing yet. Green is earned in Running,
    /// not here: a load can stall, fail, or be refused, and the
    /// session must say "starting" until a track is really playing.
    Starting,
    Running,
    /// The engine yielded (or playback broke). `at_secs` is when, on
    /// the caller's monotonic clock. The AFK rule does NOT measure
    /// from here: it measures from when the user's playback actually
    /// stopped, which the runner tracks separately.
    Interrupted {
        reason: InterruptReason,
        at_secs: u64,
    },
    /// The halt rule fired. Terminal for this session.
    Halted { reason: String },
    Completed,
}

/// What the player can honestly say about Private Session. The Web API
/// never reports it (see PlaybackState::private_session), so in practice
/// this is `Unknown` and the UI must show the standing warning: check the
/// official app, Private Session must be OFF for plays to count toward
/// top artists and songs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrivateSessionAdvisory {
    /// Confirmed active: automation must not run.
    Active,
    /// Confirmed off.
    Off,
    /// The API cannot say. Surface the warning, do not fake a check.
    Unknown,
}

pub fn private_session_advisory(state: &PlaybackState) -> PrivateSessionAdvisory {
    match state.private_session {
        Some(true) => PrivateSessionAdvisory::Active,
        Some(false) => PrivateSessionAdvisory::Off,
        None => PrivateSessionAdvisory::Unknown,
    }
}

/// Source of a fresh access token for the policy's 401 path.
#[allow(async_fn_in_trait)]
pub trait TokenRefresher: Send + Sync {
    async fn refresh_access_token(&self) -> Result<String>;
}

/// Production refresher: wraps earlier version's auth::refresh_access_token
/// plus the token store. Refreshes against Spotify, persists the new
/// TokenSet (the refresh token may have rotated), returns the new access
/// token for the engine swap.
pub struct AuthTokenRefresher {
    config: crate::config::Config,
    store: Arc<dyn TokenStore>,
    http: reqwest::Client,
}

impl AuthTokenRefresher {
    pub fn new(config: crate::config::Config, store: Arc<dyn TokenStore>) -> Self {
        Self {
            config,
            store,
            http: reqwest::Client::new(),
        }
    }
}

impl TokenRefresher for AuthTokenRefresher {
    async fn refresh_access_token(&self) -> Result<String> {
        let current: TokenSet = self
            .store
            .load()?
            .ok_or_else(|| EngineError::Auth("no stored token to refresh".into()))?;
        let next =
            crate::auth::refresh_access_token(&self.http, &self.config.client_id, &current)
                .await?;
        let token = next.access_token.clone();
        self.store.save(&next)?;
        Ok(token)
    }
}
