//! The session runner: executes one scheduler SessionPlan worth of
//! tracks through the PlaybackEngine seam.
//!
//! Flow: pick a device (the active Connect device, or transfer to a
//! chosen one), refuse to stomp on whatever the user is already doing,
//! start the first track, and keep Spotify's own queue fed a few tracks
//! ahead. The caller polls on PlayerConfig::poll_interval_secs and calls
//! `tick`; each tick reconciles the plan against reality:
//!
//! - Our next track started: record the finished plays, feed more queue.
//! - The user skipped back or paused our track: adapt, never force.
//! - Anything else - a foreign track (including one he starts on
//!   our own Connect device from Spotify), playback on another
//!   device, a Private Session appearing - the engine YIELDS
//!   instantly. It stops feeding the queue, never reloads its own
//!   track over his, leaves his playback completely alone, and
//!   stays yielded while he plays and for the AFK delay after he
//!   actually stops: the clock runs from the stop, not the yield,
//!   and resuming his track resets it. His pause of a queue track
//!   pauses the session; his skip advances it. Neither is
//!   corrected.
//! - A restriction (403) or repeated 429s halts the session via the
//!   policy choke point (see policy.rs); every call goes through it.
//! - A track that never reaches playing is a stall, not a session:
//!   the runner retries the load once, skips, and halts honestly
//!   after a few failed starts instead of claiming to run in silence.
//!
//! Every transition logs one `session:` line to stderr with the
//! evidence behind it. No credentials, ever; track URIs and device
//! ids only.

use super::policy::{ApiPolicy, PolicyAction};
use super::{
    ForeignEvidence, InterruptReason, PlannedTrack, PlayerConfig, PrivateSessionAdvisory,
    SessionState, TokenRefresher, YieldSource,
};
use crate::engine::{Device, PlaybackEngine, PlayRequest};
use crate::error::{EngineError, Result};
use crate::scheduler::{PlayRecord, SchedulerStore};
use chrono::NaiveDate;
use std::future::Future;

/// Poll cadence for a session state; see
/// `SessionRunner::poll_interval_ms`.
pub fn poll_interval_ms(state: &SessionState, _observed_loading: bool) -> u64 {
    match state {
        // Running polls fast too: a cluster update (he pressed play
        // elsewhere, or on our device) must surface as a yield
        // within a fraction of a second, not up to a second later.
        // tick reads local player/cluster state, no network.
        SessionState::Starting => 300,
        SessionState::Running => 300,
        // Yielded: keep the Paused-for-you wording (what and where
        // he is playing) and the AFK clock honest within a second.
        SessionState::Interrupted { .. } => 1_000,
        _ => 5_000,
    }
}

pub struct SessionRunner<'a, E: PlaybackEngine, R: TokenRefresher> {
    engine: &'a E,
    refresher: Option<&'a R>,
    policy: ApiPolicy,
    cfg: PlayerConfig,
    playlist: Vec<PlannedTrack>,
    state: SessionState,
    device_id: Option<String>,
    current_index: Option<usize>,
    next_to_enqueue: usize,
    interrupted_at_secs: Option<u64>,
    /// Last observed Private Session flag. None means "the API cannot
    /// say" (the normal case) - see PlaybackState::private_session.
    private_session: Option<bool>,
    /// True once any track has been observed actually playing. Until
    /// then the session is Starting, and a vanished playback is a
    /// failed start, not the user overriding.
    ever_played: bool,
    /// Last tick's observed is_playing for our track, so the caller
    /// can tell playing from paused without another engine call.
    observed_playing: bool,
    /// When the current track's load was issued (caller's clock).
    current_since_secs: Option<u64>,
    /// The current track already got its one stall retry.
    retried_current: bool,
    /// Tracks that failed to start in a row.
    failed_starts: usize,
    /// When our track was first seen paused mid-session.
    paused_since_secs: Option<u64>,
    /// Evidence behind the last yield, for honest UI wording.
    last_foreign: Option<ForeignEvidence>,
    /// When the user's foreign playback was first observed stopped
    /// or paused, on the caller's clock. The AFK delay runs from
    /// here, never from the yield moment. None while he is playing
    /// (or has not been observed since the yield): no clock runs.
    foreign_stopped_at_secs: Option<u64>,
    /// Tracks in a row that ended seconds after starting. Three in a
    /// row is a skip storm (an unpaced sink racing through the
    /// playlist, proven live 2026-12-10), not listening: halt
    /// instead of burning the whole day plan in a minute.
    rapid_ends: usize,
    /// The current track was just advanced to and has not been
    /// observed playing yet: an inter-track gap, not a pause. The
    /// caller shows Loading for this, never Paused.
    observed_loading: bool,
    /// Start volume already applied for this session.
    volume_applied: bool,
    /// Foreign track we already handed back to his device once.
    /// If he deliberately transfers that same track back onto our
    /// device, that is his choice: never bounce it again.
    handed_back_track: Option<String>,
    /// Wall-clock anchor from the last start/resume check, so tick
    /// can tell a stale cluster snapshot (stamped minutes ago) from
    /// live displacement without a new clock parameter.
    wall_anchor_ms: Option<i64>,
    wall_anchor_secs: u64,
}

/// Evidence for one foreign snapshot, names included so the UI can
/// say what he is playing and where.
fn evidence_from(pb: &crate::engine::PlaybackState, source: YieldSource) -> ForeignEvidence {
    ForeignEvidence {
        track_uri: pb.track_uri.clone(),
        track_name: pb.track_name.clone(),
        device_id: pb.device_id.clone(),
        device_name: pb.device_name.clone(),
        is_playing: pb.is_playing,
        progress_ms: pb.progress_ms,
        timestamp_ms: pb.timestamp_ms,
        source,
    }
}

impl<'a, E: PlaybackEngine, R: TokenRefresher> SessionRunner<'a, E, R> {
    pub fn new(
        engine: &'a E,
        cfg: PlayerConfig,
        playlist: Vec<PlannedTrack>,
        refresher: Option<&'a R>,
    ) -> Self {
        let policy = ApiPolicy::new(cfg.max_rate_limit_strikes);
        Self {
            engine,
            refresher,
            policy,
            cfg,
            playlist,
            state: SessionState::NotStarted,
            device_id: None,
            current_index: None,
            next_to_enqueue: 0,
            interrupted_at_secs: None,
            private_session: None,
            ever_played: false,
            observed_playing: false,
            current_since_secs: None,
            retried_current: false,
            failed_starts: 0,
            paused_since_secs: None,
            last_foreign: None,
            foreign_stopped_at_secs: None,
            rapid_ends: 0,
            observed_loading: false,
            volume_applied: false,
            handed_back_track: None,
            wall_anchor_ms: None,
            wall_anchor_secs: 0,
        }
    }

    pub fn state(&self) -> &SessionState {
        &self.state
    }

    /// Whether our track was actually playing at the last tick.
    pub fn observed_playing(&self) -> bool {
        self.observed_playing
    }

    /// The current track just advanced and is still loading. This
    /// is a gap between tracks, not a pause.
    pub fn observed_loading(&self) -> bool {
        self.observed_loading
    }

    /// How long the caller should wait before the next tick.
    ///
    /// Starting and the gap between tracks poll fast: the player
    /// usually reports playing within a second of the load, and a
    /// flat 5s poll left the Switch reading "Starting" for seconds
    /// after the track was already playing (live 2026-12-10:
    /// playing at 21:50:35, green only at 21:50:39). Playing polls
    /// at 1s so track-name changes land promptly; yielded and
    /// terminal states keep the slow cadence. tick reads local
    /// player state, so the fast cadence costs nothing.
    pub fn poll_interval_ms(&self) -> u64 {
        poll_interval_ms(&self.state, self.observed_loading)
    }

    /// Evidence behind the last yield to foreign playback, if any.
    pub fn interrupt_evidence(&self) -> Option<&ForeignEvidence> {
        self.last_foreign.as_ref()
    }

    pub fn device_id(&self) -> Option<&str> {
        self.device_id.as_deref()
    }

    pub fn private_session_advisory(&self) -> PrivateSessionAdvisory {
        match self.private_session {
            Some(true) => PrivateSessionAdvisory::Active,
            Some(false) => PrivateSessionAdvisory::Off,
            None => PrivateSessionAdvisory::Unknown,
        }
    }

    /// The AFK rule: an interrupted session may only resume once
    /// the configured delay has passed since the user's playback
    /// actually stopped. While he is playing, or paused only
    /// recently, this stays false however long ago the yield was:
    /// stealing back mid-song is the aggression this rule exists
    /// to prevent.
    pub fn can_resume(&self, now_secs: u64) -> bool {
        if !matches!(self.state, SessionState::Interrupted { .. }) {
            return false;
        }
        match self.foreign_stopped_at_secs {
            Some(stopped) => now_secs >= stopped + self.cfg.afk_resume_delay_secs,
            None => false,
        }
    }

    /// Seconds until an automatic resume is allowed, for honest
    /// wording. None while he is still playing: the wait only
    /// starts when he stops, so no countdown can be promised.
    pub fn resume_wait_secs(&self, now_secs: u64) -> Option<u64> {
        if !matches!(self.state, SessionState::Interrupted { .. }) {
            return None;
        }
        self.foreign_stopped_at_secs
            .map(|stopped| (stopped + self.cfg.afk_resume_delay_secs).saturating_sub(now_secs))
    }

    /// While yielded to the user's listening, poll reality and
    /// run the AFK clock honestly:
    ///
    /// - He is playing (anywhere, including our device): stay
    ///   yielded, no clock runs, evidence stays current for the
    ///   Paused-for-you wording.
    /// - He paused or stopped: the clock starts at that observed
    ///   stop. Resume only once the full AFK delay has passed
    ///   since it. If he resumes, the clock resets.
    /// - Nothing foreign at all: same clock from first sight.
    ///
    /// Returns Some(state) when a resume was attempted. The old
    /// behaviour resumed the moment he paused; that read as the
    /// app fighting him for the account.
    pub async fn resume_if_clear(
        &mut self,
        now_secs: u64,
        wall_now_ms: i64,
    ) -> Result<Option<SessionState>> {
        self.wall_anchor_ms = Some(wall_now_ms);
        self.wall_anchor_secs = now_secs;
        let (reason, at_secs) = match self.state {
            SessionState::Interrupted { reason, at_secs } => (reason, at_secs),
            _ => return Ok(None),
        };
        let engine = self.engine;
        let pb = self.with_policy(now_secs, || engine.current_playback()).await?;
        // A paused snapshot stamped minutes ago is a stop that
        // already happened: the clock runs from the stamp, not
        // from now. A playing snapshot is never stale, however
        // old its stamp: a long track sends no cluster updates,
        // so the stamp ages while he is still listening, and
        // treating that as a stop resumed over his music.
        let stale_secs = pb.as_ref().and_then(|pb| {
            if pb.is_playing {
                return None;
            }
            pb.timestamp_ms
                .map(|ts| ((wall_now_ms - ts).max(0) / 1000) as u64)
                .filter(|age| *age > 120)
        });
        let foreign = pb.as_ref().filter(|pb| {
            pb.track_uri
                .as_deref()
                .map(|uri| !self.is_ours(uri))
                .unwrap_or(false)
                || (pb.device_id.is_some() && pb.device_id != self.device_id)
        });
        // Any playing snapshot while yielded is him listening,
        // including a pick track he pressed play on himself:
        // the clock resets, every time he plays.
        let playing = pb.as_ref().filter(|pb| pb.is_playing);
        match playing.or(foreign) {
            Some(pb) if pb.is_playing => {
                let source = self.yield_source(pb);
                // Hand back only a foreign track on our device.
                // A pick he resumed himself stays where he put it.
                if pb
                    .track_uri
                    .as_deref()
                    .map(|uri| !self.is_ours(uri))
                    .unwrap_or(false)
                {
                    let pb_owned = pb.clone();
                    self.maybe_hand_back(&pb_owned, source, now_secs).await;
                }
                if self.foreign_stopped_at_secs.is_some()
                    || self
                        .last_foreign
                        .as_ref()
                        .map(|e| !e.is_playing || e.track_uri != pb.track_uri)
                        .unwrap_or(true)
                {
                    eprintln!(
                        "session: yield holds, he is playing track={:?} device={:?} device_name={:?} source={}",
                        pb.track_uri, pb.device_id, pb.device_name, source.as_str()
                    );
                }
                self.foreign_stopped_at_secs = None;
                self.last_foreign = Some(evidence_from(pb, source));
                // Playback-gone can turn into him playing elsewhere;
                // name it as the yield it now is.
                if reason == InterruptReason::PlaybackGone {
                    self.state = SessionState::Interrupted {
                        reason: if source == YieldSource::Displacement {
                            InterruptReason::UserDeviceSwitch
                        } else {
                            InterruptReason::UserOverride
                        },
                        at_secs,
                    };
                }
                Ok(None)
            }
            _ => {
                // Paused, stopped, stale, or gone: start the clock
                // at the stop if it is not already running.
                if let Some(pb) = foreign {
                    let source = self.yield_source(pb);
                    self.last_foreign = Some(evidence_from(pb, source));
                }
                if self.foreign_stopped_at_secs.is_none() {
                    let stopped = now_secs.saturating_sub(stale_secs.unwrap_or(0));
                    self.foreign_stopped_at_secs = Some(stopped);
                    eprintln!(
                        "session: his playback stopped, AFK clock starts ({}s delay, resume at {}s)",
                        self.cfg.afk_resume_delay_secs,
                        stopped + self.cfg.afk_resume_delay_secs
                    );
                }
                if !self.can_resume(now_secs) {
                    return Ok(None);
                }
                eprintln!("session: AFK delay since his stop elapsed, resuming");
                let state = self.start(now_secs, None, false, wall_now_ms).await?;
                Ok(Some(state))
            }
        }
    }

    /// Where his command landed, from one playback snapshot.
    fn yield_source(&self, pb: &crate::engine::PlaybackState) -> YieldSource {
        match (&pb.device_id, &self.device_id) {
            (Some(theirs), Some(ours)) if theirs != ours => YieldSource::Displacement,
            (Some(theirs), Some(ours)) if theirs == ours => {
                YieldSource::ForeignOnOurDevice
            }
            _ => YieldSource::ForeignElsewhere,
        }
    }

    /// His song landed on our device because we held the seat when
    /// he pressed play on his phone, desktop or web. Yielding alone
    /// leaves it playing into our silent sink (live 2026-12-11
    /// 04:33: his phone showed the Spotifylarped device label).
    /// Hand it back to one of his devices, playing, once per track.
    /// No visible device or a failed transfer keeps the plain
    /// yield; the AFK rules are untouched either way.
    async fn maybe_hand_back(
        &mut self,
        pb: &crate::engine::PlaybackState,
        source: YieldSource,
        now_secs: u64,
    ) {
        if source != YieldSource::ForeignOnOurDevice || !pb.is_playing {
            return;
        }
        let Some(track) = pb.track_uri.clone() else { return };
        if self.handed_back_track.as_deref() == Some(track.as_str()) {
            eprintln!(
                "session: foreign track {track} back on our device after hand-back, leaving it (his choice)"
            );
            return;
        }
        self.handed_back_track = Some(track.clone());
        let engine = self.engine;
        let own = self.device_id.clone();
        match self
            .with_policy(now_secs, || engine.hand_back_playback(own.as_deref()))
            .await
        {
            Ok(Some(target)) => eprintln!(
                "session: handed his track {track} back to device {:?} type={} (was playing silently on ours)",
                target.name, target.device_type
            ),
            Ok(None) => eprintln!(
                "session: no other device visible to hand his track {track} back to, yield stands"
            ),
            Err(err) => eprintln!(
                "session: hand-back of his track {track} failed: {err}, yield stands"
            ),
        }
    }

    /// The choke point: every player call in this runner goes through
    /// here, so the policy (401 refresh-and-retry-once, 429 cooldown,
    /// 403 halt) is applied uniformly.
    async fn with_policy<T, F, Fut>(&mut self, now_secs: u64, mut f: F) -> Result<T>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<T>>,
    {
        self.policy.gate(now_secs)?;
        let mut refreshed = false;
        loop {
            match f().await {
                Ok(value) => {
                    self.policy.on_success();
                    return Ok(value);
                }
                Err(err) => match self.policy.on_error(&err, now_secs) {
                    PolicyAction::RetryAfterRefresh if !refreshed => {
                        refreshed = true;
                        let refresher = self.refresher.ok_or_else(|| {
                            EngineError::Auth(
                                "spotify returned 401 and no token refresher is configured"
                                    .into(),
                            )
                        })?;
                        let token = refresher.refresh_access_token().await?;
                        self.engine.set_access_token(&token)?;
                    }
                    PolicyAction::RetryAfterRefresh => return Err(err),
                    PolicyAction::Cooldown { until_secs } => {
                        return Err(EngineError::RateLimited {
                            retry_after_secs: Some(until_secs.saturating_sub(now_secs)),
                        });
                    }
                    PolicyAction::Halt(reason) => {
                        self.state = SessionState::Halted {
                            reason: reason.clone(),
                        };
                        return Err(EngineError::Restricted(reason));
                    }
                    PolicyAction::Fail => return Err(err),
                },
            }
        }
    }

    fn is_ours(&self, uri: &str) -> bool {
        self.playlist.iter().any(|t| t.uri == uri)
    }

    fn interrupt(
        &mut self,
        reason: InterruptReason,
        now_secs: u64,
        evidence: Option<ForeignEvidence>,
    ) {
        match &evidence {
            Some(ev) => eprintln!(
                "session: yield source={} reason={reason:?} track={:?} track_name={:?} device={:?} device_name={:?} is_playing={} at={now_secs}s ever_played={}",
                ev.source.as_str(),
                ev.track_uri,
                ev.track_name,
                ev.device_id,
                ev.device_name,
                ev.is_playing,
                self.ever_played
            ),
            None => eprintln!(
                "session: yield source=playback-gone reason={reason:?} at={now_secs}s ever_played={}",
                self.ever_played
            ),
        }
        self.interrupted_at_secs = Some(now_secs);
        self.observed_playing = false;
        self.observed_loading = false;
        // The AFK clock starts only once he has stopped. Yielding
        // to playback already paused starts it now; yielding to
        // live playback leaves it unstarted until resume_if_clear
        // observes the stop. Playback gone is a stop already.
        self.foreign_stopped_at_secs = match &evidence {
            Some(ev) if ev.is_playing => None,
            _ => Some(now_secs),
        };
        if evidence.is_some() {
            self.last_foreign = evidence;
        }
        self.state = SessionState::Interrupted {
            reason,
            at_secs: now_secs,
        };
    }

    fn halt(&mut self, reason: String) {
        eprintln!("session: halted reason={reason:?}");
        self.observed_playing = false;
        self.state = SessionState::Halted { reason };
    }

    async fn select_device(
        &mut self,
        devices: &[Device],
        preferred_device_id: Option<&str>,
        now_secs: u64,
    ) -> Result<String> {
        if let Some(active) = devices.iter().find(|d| d.is_active) {
            if let Some(id) = &active.id {
                return Ok(id.clone());
            }
        }
        let target = preferred_device_id
            .map(|s| s.to_string())
            .or_else(|| {
                if devices.len() == 1 {
                    devices[0].id.clone()
                } else {
                    None
                }
            });
        match target {
            Some(id) => {
                let engine = self.engine;
                let id_for_call = id.clone();
                self.with_policy(now_secs, || {
                    engine.transfer_playback(&id_for_call, false)
                })
                .await?;
                Ok(id)
            }
            None => Err(EngineError::NoActiveDevice),
        }
    }

    async fn feed_queue(&mut self, now_secs: u64) -> Result<()> {
        let engine = self.engine;
        let current = self.current_index.unwrap_or(0);
        while self.next_to_enqueue < self.playlist.len()
            && self.next_to_enqueue <= current + self.cfg.queue_lookahead
        {
            let uri = self.playlist[self.next_to_enqueue].uri.clone();
            let device = self.device_id.clone();
            self.with_policy(now_secs, || engine.enqueue(&uri, device.as_deref()))
                .await?;
            self.next_to_enqueue += 1;
        }
        Ok(())
    }

    /// Start the session. Returns the resulting state; a session that
    /// yields to the user's own listening returns Ok(Interrupted), it is
    /// not an error. Hard failures (no device, private session, halt)
    /// are Err. A successful play call lands in Starting, not Running:
    /// Running is earned when a tick observes a track actually playing.
    ///
    /// `force` is the user's explicit "start anyway": foreign playback
    /// is taken over instead of yielded to. Without it, only foreign
    /// playback that is actually playing blocks the start; a paused
    /// foreign track is a stale session, and the flip takes over.
    pub async fn start(
        &mut self,
        now_secs: u64,
        preferred_device_id: Option<&str>,
        force: bool,
        wall_now_ms: i64,
    ) -> Result<SessionState> {
        self.wall_anchor_ms = Some(wall_now_ms);
        self.wall_anchor_secs = now_secs;
        eprintln!(
            "session: start requested playlist={} force={force} at={now_secs}s",
            self.playlist.len()
        );
        if self.playlist.is_empty() {
            eprintln!("session: empty playlist, nothing to start");
            self.state = SessionState::Completed;
            return Ok(self.state.clone());
        }
        let engine = self.engine;
        let devices = self.with_policy(now_secs, || engine.devices()).await?;
        eprintln!(
            "session: devices={:?}",
            devices
                .iter()
                .map(|d| format!(
                    "{}:{}:active={}",
                    d.id.as_deref().unwrap_or("-"),
                    d.name,
                    d.is_active
                ))
                .collect::<Vec<_>>()
        );
        let device_id = self
            .select_device(&devices, preferred_device_id, now_secs)
            .await?;
        self.device_id = Some(device_id.clone());
        eprintln!("session: device selected {device_id}");

        // Observe before touching anything: never stomp on the user.
        let before = self
            .with_policy(now_secs, || engine.current_playback())
            .await?;
        match &before {
            None => eprintln!("session: playback before start: none"),
            Some(pb) => eprintln!(
                "session: playback before start: uri={:?} is_playing={} device={:?} progress_ms={:?} timestamp_ms={:?} wall_now_ms={wall_now_ms} private={:?}",
                pb.track_uri, pb.is_playing, pb.device_id, pb.progress_ms,
                pb.timestamp_ms, pb.private_session
            ),
        }
        if let Some(pb) = &before {
            self.private_session = pb.private_session;
            if pb.private_session == Some(true) {
                eprintln!("session: private session is on, refusing to start");
                return Err(EngineError::PrivateSession);
            }
            let foreign = pb
                .track_uri
                .as_deref()
                .map(|uri| !self.is_ours(uri))
                .unwrap_or(false)
                || (pb.device_id.is_some() && pb.device_id != self.device_id);
            // A snapshot stamped minutes ago is not live listening,
            // whatever is_playing claims. Spotify's own timestamp
            // decides; no timestamp means no staleness claim.
            // Only a paused snapshot can be stale. A playing one
            // is live listening however old its stamp is.
            let stale = !pb.is_playing
                && pb
                    .timestamp_ms
                    .map(|ts| wall_now_ms - ts > 120_000)
                    .unwrap_or(false);
            let source = self.yield_source(pb);
            if foreign && stale {
                eprintln!(
                    "session: foreign playback is stale (timestamp {:?}, wall {wall_now_ms}), taking over",
                    pb.timestamp_ms
                );
            } else if foreign && pb.is_playing && !force {
                // Live foreign playback, wherever it is - including
                // on our own device, where he remote-controlled us
                // from Spotify. That is him; the flip yields and
                // Start anyway is the explicit override.
                self.interrupt(
                    if source == YieldSource::Displacement {
                        InterruptReason::UserDeviceSwitch
                    } else {
                        InterruptReason::UserOverride
                    },
                    now_secs,
                    Some(evidence_from(pb, source)),
                );
                let pb_owned = pb.clone();
                self.maybe_hand_back(&pb_owned, source, now_secs).await;
                return Ok(self.state.clone());
            } else if foreign && !pb.is_playing && !force {
                // Paused foreign playback. On a fresh flip that is a
                // stale leftover (often our own earlier session on
                // our device) and the flip takes over. Mid-yield it
                // is him, paused recently: only the AFK clock or
                // Start anyway may take it from him.
                let mid_yield = matches!(self.state, SessionState::Interrupted { .. });
                if mid_yield && !self.can_resume(now_secs) {
                    let stopped = self.foreign_stopped_at_secs;
                    eprintln!(
                        "session: foreign track paused recently, holding the yield (AFK clock from {stopped:?})"
                    );
                    self.interrupt(
                        if source == YieldSource::Displacement {
                            InterruptReason::UserDeviceSwitch
                        } else {
                            InterruptReason::UserOverride
                        },
                        now_secs,
                        Some(evidence_from(pb, source)),
                    );
                    // interrupt() restarted the clock at now; the
                    // stop was earlier and keeps its start.
                    if stopped.is_some() {
                        self.foreign_stopped_at_secs = stopped;
                    }
                    return Ok(self.state.clone());
                }
                eprintln!("session: foreign track is paused, taking over");
            }
            if foreign && pb.is_playing && force {
                eprintln!("session: force start over foreign playback");
            }
        }

        // Resume where the session left off. Restarting from track 1
        // after every interrupt replays the head of the playlist and
        // records those minutes a second time.
        let start_at = self
            .current_index
            .filter(|i| *i < self.playlist.len())
            .unwrap_or(0);
        // Start volume first, once: the configured level, not
        // whatever the device was left at.
        if !self.volume_applied {
            if let Some(pct) = self.cfg.start_volume_percent {
                let device = device_id.clone();
                self.with_policy(now_secs, || {
                    engine.set_volume(pct.min(100), Some(&device))
                })
                .await?;
                eprintln!("session: start volume {pct}% applied");
            }
            self.volume_applied = true;
        }
        let first = self.playlist[start_at].uri.clone();
        eprintln!("session: play issued {first} at index {start_at}");
        let request = PlayRequest::uris(vec![first]);
        let device = device_id.clone();
        self.with_policy(now_secs, || engine.play(&request, Some(&device)))
            .await?;
        self.current_index = Some(start_at);
        self.foreign_stopped_at_secs = None;
        self.next_to_enqueue = start_at + 1;
        self.current_since_secs = Some(now_secs);
        self.retried_current = false;
        self.observed_playing = false;
        self.state = SessionState::Starting;
        self.feed_queue(now_secs).await?;
        eprintln!(
            "session: starting, queue fed to {} of {}",
            self.next_to_enqueue,
            self.playlist.len()
        );
        Ok(self.state.clone())
    }

    /// A track never reached playing. Retry its load once, then skip;
    /// after a few failed starts in a row, halt with the real reason
    /// instead of sitting green in silence.
    async fn handle_stall(&mut self, now_secs: u64, what: &str) -> Result<SessionState> {
        let current = self.current_index.unwrap_or(0);
        let uri = self.playlist[current].uri.clone();
        if !self.retried_current {
            self.retried_current = true;
            self.current_since_secs = Some(now_secs);
            eprintln!("session: stall ({what}) on {uri}, retrying load once");
            let request = PlayRequest::uris(vec![uri]);
            let device = self.device_id.clone();
            let engine = self.engine;
            self.with_policy(now_secs, || engine.play(&request, device.as_deref()))
                .await?;
            self.next_to_enqueue = current + 1;
            self.feed_queue(now_secs).await?;
            return Ok(self.state.clone());
        }
        self.failed_starts += 1;
        eprintln!(
            "session: stall ({what}) on {uri} again, failed_starts={}",
            self.failed_starts
        );
        if self.failed_starts >= self.cfg.max_failed_starts
            || current + 1 >= self.playlist.len()
        {
            self.halt(
                "Spotify is not delivering audio to this app. The tracks never started. Check the Playback sign-in in Settings, then flip again."
                    .to_string(),
            );
            return Ok(self.state.clone());
        }
        let next = current + 1;
        let next_uri = self.playlist[next].uri.clone();
        eprintln!("session: skipping to {next_uri}");
        let request = PlayRequest::uris(vec![next_uri]);
        let device = self.device_id.clone();
        let engine = self.engine;
        self.with_policy(now_secs, || engine.play(&request, device.as_deref()))
            .await?;
        self.current_index = Some(next);
        self.next_to_enqueue = next + 1;
        self.current_since_secs = Some(now_secs);
        self.retried_current = false;
        self.feed_queue(now_secs).await?;
        Ok(self.state.clone())
    }

    fn stall_due(&self, now_secs: u64) -> bool {
        match self.current_since_secs {
            Some(since) => now_secs >= since + self.cfg.start_timeout_secs,
            None => false,
        }
    }

    /// One poll of playback state, reconciling reality against the plan.
    /// Finished tracks are written into the scheduler store (when given)
    /// as they complete, so the caps stay restart-safe.
    pub async fn tick(
        &mut self,
        now_secs: u64,
        store: Option<&mut SchedulerStore>,
        date: NaiveDate,
        session_start_minute: u32,
    ) -> Result<SessionState> {
        if !matches!(
            self.state,
            SessionState::Starting | SessionState::Running
        ) {
            return Ok(self.state.clone());
        }
        // Inside a 429 cooldown, polling would just earn another 429.
        if self.policy.in_cooldown(now_secs).is_some() {
            return Ok(self.state.clone());
        }
        let engine = self.engine;
        let mut store = store;
        let pb = self.with_policy(now_secs, || engine.current_playback()).await?;

        let current = match self.current_index {
            Some(i) => i,
            None => return Ok(self.state.clone()),
        };

        let pb = match pb {
            Some(pb) => pb,
            None => {
                self.observed_playing = false;
                if !self.ever_played {
                    // Nothing ever played and nothing is loaded: the
                    // start failed, the user did not override. Give
                    // the load its window, then retry/skip/halt.
                    if self.stall_due(now_secs) {
                        return self.handle_stall(now_secs, "nothing loaded").await;
                    }
                    return Ok(self.state.clone());
                }
                // Nothing playing anywhere. If we were on the last track,
                // the session played out; otherwise playback vanished.
                if current + 1 >= self.playlist.len() {
                    if let Some(store) = store.as_deref_mut() {
                        let elapsed = now_secs
                            .saturating_sub(self.current_since_secs.unwrap_or(now_secs));
                        let played = elapsed
                            .min(self.playlist[current].duration_ms / 1000);
                        self.record_range(
                            store,
                            current,
                            current + 1,
                            date,
                            session_start_minute,
                            played,
                        )?;
                    }
                    eprintln!("session: completed, playlist played out");
                    self.state = SessionState::Completed;
                } else {
                    self.interrupt(InterruptReason::PlaybackGone, now_secs, None);
                }
                return Ok(self.state.clone());
            }
        };

        self.private_session = pb.private_session;
        if pb.private_session == Some(true) {
            // Automation under Private Session burns caps for nothing.
            self.halt("private session turned on mid-session".to_string());
            return Ok(self.state.clone());
        }

        if let (Some(theirs), Some(ours)) = (&pb.device_id, &self.device_id) {
            if theirs != ours && (pb.is_playing || pb.track_uri.is_some()) {
                // A snapshot stamped minutes ago is not displacement,
                // it is the leftover start() already took over from
                // (live 2026-12-12: resume played, then this stale
                // paused snapshot re-yielded 1s later and the screen
                // stayed Paused for you while the queue played).
                // Wait for the cluster to name the real seat; a load
                // that never lands still stalls honestly.
                let wall_now_ms = self.wall_anchor_ms.map(|anchor| {
                    anchor
                        + (now_secs.saturating_sub(self.wall_anchor_secs) as i64) * 1000
                });
                let stale = !pb.is_playing
                    && match (pb.timestamp_ms, wall_now_ms) {
                        (Some(ts), Some(wall)) => wall - ts > 120_000,
                        _ => false,
                    };
                if stale {
                    eprintln!(
                        "session: ignoring stale displacement snapshot track={:?} device={:?} timestamp_ms={:?}",
                        pb.track_uri, pb.device_id, pb.timestamp_ms
                    );
                    if self.stall_due(now_secs) {
                        return self
                            .handle_stall(now_secs, "stale displacement, load never landed")
                            .await;
                    }
                    return Ok(self.state.clone());
                }
                // Displacement: playback lives on his device now,
                // playing or already paused there. Yield this tick;
                // never re-activate over him. Pause our own player
                // too: yielding in state only left the queue playing
                // behind a Paused-for-you screen.
                let engine = self.engine;
                if let Err(err) = self
                    .with_policy(now_secs, || engine.pause(None))
                    .await
                {
                    eprintln!("session: pausing our player on yield failed: {err}");
                }
                self.interrupt(
                    InterruptReason::UserDeviceSwitch,
                    now_secs,
                    Some(evidence_from(&pb, YieldSource::Displacement)),
                );
                return Ok(self.state.clone());
            }
        }

        match &pb.track_uri {
            Some(uri) if self.is_ours(uri) => {
                let idx = self
                    .playlist
                    .iter()
                    .position(|t| &t.uri == uri)
                    .unwrap_or(current);
                let mut just_advanced = false;
                if idx > current {
                    just_advanced = true;
                    if self.ever_played || pb.is_playing {
                        // Credit the seconds actually heard, never
                        // whole songs: the wall time since this
                        // track was current, capped at the finished
                        // tracks' total duration, shared across them.
                        // A skip storm therefore credits seconds,
                        // not the 35-to-64-minutes-in-seconds jump
                        // seen live when full durations were booked.
                        let elapsed = now_secs
                            .saturating_sub(self.current_since_secs.unwrap_or(now_secs));
                        let expected: u64 = self.playlist[current..idx]
                            .iter()
                            .map(|t| t.duration_ms / 1000)
                            .sum();
                        let played = elapsed.min(expected);
                        if let Some(store) = store.as_deref_mut() {
                            self.record_range(
                                store,
                                current,
                                idx,
                                date,
                                session_start_minute,
                                played,
                            )?;
                        }
                        eprintln!(
                            "session: advanced to {} (index {idx}), finished {} track(s) in {elapsed}s, credited {played}s",
                            self.playlist[idx].uri,
                            idx - current
                        );
                        // Storm brake: full-length tracks ending
                        // seconds after starting, three in a row, is
                        // a broken sink racing the playlist, not
                        // listening. Halt honestly; the caller
                        // pauses the player on Halted.
                        // His skip from Spotify loads the next queue
                        // track without this one ending; that is a
                        // command, not a sink racing. Only tracks
                        // that END seconds after starting count
                        // toward the storm brake.
                        let rapid = elapsed < 10
                            && !pb.skipped_to_current
                            && self.playlist[current].duration_ms > 30_000;
                        if rapid {
                            self.rapid_ends += idx - current;
                        } else {
                            self.rapid_ends = 0;
                        }
                        if pb.skipped_to_current {
                            eprintln!(
                                "session: he skipped to {} (index {idx}), queue position follows",
                                self.playlist[idx].uri
                            );
                        }
                        if self.rapid_ends >= 3 {
                            self.halt(
                                "Tracks keep ending seconds after they start, so playback is not pacing properly. Stopped instead of skipping through your whole playlist. Flip again, and if it repeats, the player needs a fix."
                                    .to_string(),
                            );
                            return Ok(self.state.clone());
                        }
                    } else {
                        // Tracks are being skipped past without ever
                        // playing: unavailable storm. Count them as
                        // failed starts so the halt rule still fires.
                        self.failed_starts += idx - current;
                        eprintln!(
                            "session: {} track(s) skipped without playing, failed_starts={}",
                            idx - current,
                            self.failed_starts
                        );
                        if self.failed_starts >= self.cfg.max_failed_starts
                            && !pb.is_playing
                        {
                            self.halt(
                                "Spotify keeps refusing these tracks. None of them started. Check the Playback sign-in in Settings, then flip again."
                                    .to_string(),
                            );
                            return Ok(self.state.clone());
                        }
                    }
                    self.current_index = Some(idx);
                    self.current_since_secs = Some(now_secs);
                    self.retried_current = false;
                    self.feed_queue(now_secs).await?;
                } else if idx < current {
                    // User skipped back or is replaying an earlier pick.
                    // Adapt the plan's cursor; never fight the user.
                    eprintln!("session: cursor moved back to index {idx}");
                    self.current_index = Some(idx);
                    self.current_since_secs = Some(now_secs);
                }
                self.observed_playing = pb.is_playing;
                self.observed_loading = just_advanced && !pb.is_playing;
                if pb.is_playing {
                    if pb.progress_ms.map_or(false, |ms| ms >= 30_000) {
                        // A track genuinely playing past 30 seconds
                        // clears the storm count.
                        self.rapid_ends = 0;
                    }
                    if !self.ever_played {
                        eprintln!("session: playing {uri}");
                    }
                    self.ever_played = true;
                    self.failed_starts = 0;
                    self.paused_since_secs = None;
                    self.state = SessionState::Running;
                } else if !self.ever_played {
                    // Loaded (or loading) but not playing yet. Inside
                    // the window that is normal; past it, a stall.
                    if self.stall_due(now_secs) {
                        return self
                            .handle_stall(now_secs, "loaded but not playing")
                            .await;
                    }
                } else if just_advanced {
                    // Snapshot caught the gap between tracks: the
                    // next track is loading, nothing is paused.
                    // Calling this Paused was a storm side effect.
                    self.paused_since_secs = None;
                    eprintln!("session: inter-track gap, {} loading", uri);
                } else {
                    // Our track, paused mid-session. That is him
                    // pressing pause in Spotify (or displacement
                    // the cluster has not named yet). Respect it:
                    // no resume attempt, however long the pause
                    // drags. Pressing play there, flipping off and
                    // on, or Start anyway are his moves to make.
                    if self.paused_since_secs.is_none() {
                        self.paused_since_secs = Some(now_secs);
                        eprintln!("session: our track paused {uri}, respecting the pause");
                    }
                }
            }
            Some(uri) => {
                // Foreign track. On our own device that is him
                // remote-controlling Spotifylarped from Spotify;
                // elsewhere it is his listening. Either way yield
                // this tick and stop feeding the queue. Reloading
                // our track over his was the aggression he named
                // (live 2026-12-10 22:14:28 and 22:14:33).
                let source = self.yield_source(&pb);
                self.interrupt(
                    InterruptReason::UserOverride,
                    now_secs,
                    Some(evidence_from(&pb, source)),
                );
                self.maybe_hand_back(&pb, source, now_secs).await;
                let _ = uri;
            }
            None => {
                // No track item (an ad, an episode, a gap between
                // tracks): nothing to reconcile, wait for the next poll.
                // Unless nothing ever played and the window ran out.
                self.observed_playing = false;
                if !self.ever_played && self.stall_due(now_secs) {
                    return self.handle_stall(now_secs, "no track item").await;
                }
            }
        }
        Ok(self.state.clone())
    }

    /// Record finished tracks crediting `total_played_secs` of
    /// actual listening shared across the range, each track capped
    /// at its own duration. Whole-song credit for a two-second
    /// skip is how minutes today jumped by songs in seconds.
    fn record_range(
        &self,
        store: &mut SchedulerStore,
        from: usize,
        to: usize,
        date: NaiveDate,
        session_start_minute: u32,
        total_played_secs: u64,
    ) -> Result<()> {
        let mut start = session_start_minute;
        let mut remaining = total_played_secs;
        for (i, track) in self.playlist.iter().enumerate() {
            if i >= to {
                break;
            }
            if i < from {
                start += track.duration_minutes();
                continue;
            }
            let secs = remaining.min(track.duration_ms / 1000);
            remaining -= secs;
            store.record_play(PlayRecord {
                track_id: track.track_id.clone(),
                artist: track.artist.clone(),
                date,
                start_minute: start,
                duration_minutes: (secs / 60) as u32,
                played_seconds: Some(secs as u32),
            })?;
            start += (secs / 60) as u32;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Track;
    use crate::player::mock::{device, playback, MockEngine, ScriptedFailure};

    struct StubRefresher {
        token: String,
    }

    impl TokenRefresher for StubRefresher {
        async fn refresh_access_token(&self) -> Result<String> {
            Ok(self.token.clone())
        }
    }

    fn make_playlist(n: usize) -> Vec<PlannedTrack> {
        (0..n)
            .map(|i| {
                PlannedTrack::from_track(&Track {
                    id: format!("t{i}"),
                    name: format!("Track {i}"),
                    artists: vec![format!("Artist {}", i % 2)],
                    album_name: None,
                    duration_ms: 180_000,
                    explicit: false,
                    popularity: None,
                    image_url: None,
                    preview_url: None,
                })
            })
            .collect()
    }

    fn uri(i: usize) -> String {
        format!("spotify:track:t{i}")
    }

    fn date() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 7).unwrap()
    }

    fn runner<'a>(
        engine: &'a MockEngine,
        refresher: Option<&'a StubRefresher>,
        playlist: Vec<PlannedTrack>,
    ) -> SessionRunner<'a, MockEngine, StubRefresher> {
        SessionRunner::new(engine, PlayerConfig::default(), playlist, refresher)
    }

    fn started_engine() -> MockEngine {
        let engine = MockEngine::new();
        engine.set_devices(vec![device("d1", true)]);
        engine.set_playback(None);
        engine
    }

    #[tokio::test]
    async fn active_device_is_used_without_transfer() {
        let engine = started_engine();
        let mut r = runner(&engine, None, make_playlist(2));
        let state = r.start(0, None, false, 1_700_000_000_000).await.unwrap();
        // Play issued is not playing: Starting until a tick sees it.
        assert_eq!(state, SessionState::Starting);
        assert!(!r.observed_playing());
        assert_eq!(r.device_id(), Some("d1"));
        assert!(engine.calls_starting_with("transfer").is_empty());
        engine.set_playback(Some(playback(Some(&uri(0)), Some("d1"), true)));
        let state = r.tick(5, None, date(), 1200).await.unwrap();
        assert_eq!(state, SessionState::Running);
        assert!(r.observed_playing());
    }

    #[tokio::test]
    async fn session_starts_at_configured_volume_once() {
        let engine = started_engine();
        let cfg = PlayerConfig {
            start_volume_percent: Some(25),
            ..PlayerConfig::default()
        };
        let mut r = SessionRunner::new(&engine, cfg, make_playlist(3), None::<&StubRefresher>);
        r.start(0, None, false, 1_700_000_000_000).await.unwrap();
        let calls = engine.calls();
        let vol = calls.iter().position(|c| c == "volume:25@d1");
        let play = calls.iter().position(|c| c.starts_with("play:"));
        assert!(vol.is_some(), "no volume call in {calls:?}");
        assert!(vol < play, "volume must land before play: {calls:?}");
        // A second start (resume) does not stomp a level the user
        // may have set in Spotify meanwhile.
        engine.set_playback(Some(playback(Some(&uri(0)), Some("d1"), true)));
        r.tick(5, None, date(), 1200).await.unwrap();
        r.start(10, None, false, 1_700_000_010_000).await.unwrap();
        assert_eq!(engine.calls_starting_with("volume").len(), 1);
    }

    #[tokio::test]
    async fn no_device_is_a_typed_error() {
        let engine = MockEngine::new();
        engine.set_devices(vec![]);
        let mut r = runner(&engine, None, make_playlist(1));
        match r.start(0, None, false, 1_700_000_000_000).await {
            Err(EngineError::NoActiveDevice) => {}
            other => panic!("expected NoActiveDevice, got {other:?}"),
        }

        // Two idle devices and no preference is ambiguous: same error.
        let engine2 = MockEngine::new();
        engine2.set_devices(vec![device("d1", false), device("d2", false)]);
        let mut r2 = runner(&engine2, None, make_playlist(1));
        match r2.start(0, None, false, 1_700_000_000_000).await {
            Err(EngineError::NoActiveDevice) => {}
            other => panic!("expected NoActiveDevice, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn single_idle_device_and_preferred_device_get_transfer() {
        let engine = MockEngine::new();
        engine.set_devices(vec![device("d1", false)]);
        engine.set_playback(None);
        let mut r = runner(&engine, None, make_playlist(1));
        assert_eq!(r.start(0, None, false, 1_700_000_000_000).await.unwrap(), SessionState::Starting);
        assert_eq!(
            engine.calls_starting_with("transfer"),
            vec!["transfer:d1:false".to_string()]
        );

        let engine2 = MockEngine::new();
        engine2.set_devices(vec![device("d1", false), device("d2", false)]);
        engine2.set_playback(None);
        let mut r2 = runner(&engine2, None, make_playlist(1));
        assert_eq!(
            r2.start(0, Some("d2"), false, 1_700_000_000_000).await.unwrap(),
            SessionState::Starting
        );
        assert_eq!(
            engine2.calls_starting_with("transfer"),
            vec!["transfer:d2:false".to_string()]
        );
    }

    #[tokio::test]
    async fn queue_is_fed_ahead_in_order_as_tracks_advance() {
        let engine = started_engine();
        let mut cfg = PlayerConfig::default();
        cfg.queue_lookahead = 2;
        let mut r = SessionRunner::new(&engine, cfg, make_playlist(5), None::<&StubRefresher>);
        r.start(0, None, false, 1_700_000_000_000).await.unwrap();
        assert_eq!(
            engine.calls_starting_with("play"),
            vec![format!("play:{}@d1", uri(0))]
        );
        assert_eq!(
            engine.calls_starting_with("enqueue"),
            vec![
                format!("enqueue:{}@d1", uri(1)),
                format!("enqueue:{}@d1", uri(2)),
            ]
        );

        engine.set_playback(Some(playback(Some(&uri(1)), Some("d1"), true)));
        r.tick(5, None, date(), 1200).await.unwrap();
        engine.set_playback(Some(playback(Some(&uri(2)), Some("d1"), true)));
        r.tick(10, None, date(), 1200).await.unwrap();
        assert_eq!(
            engine.calls_starting_with("enqueue"),
            vec![
                format!("enqueue:{}@d1", uri(1)),
                format!("enqueue:{}@d1", uri(2)),
                format!("enqueue:{}@d1", uri(3)),
                format!("enqueue:{}@d1", uri(4)),
            ]
        );
        assert_eq!(r.state(), &SessionState::Running);
    }

    #[tokio::test]
    async fn foreign_playback_before_start_prevents_start() {
        let engine = MockEngine::new();
        engine.set_devices(vec![device("d1", true)]);
        engine.set_playback(Some(playback(
            Some("spotify:track:not-ours"),
            Some("d1"),
            true,
        )));
        let mut r = runner(&engine, None, make_playlist(3));
        let state = r.start(0, None, false, 1_700_000_000_000).await.unwrap();
        match state {
            SessionState::Interrupted {
                reason: InterruptReason::UserOverride,
                ..
            } => {}
            other => panic!("expected Interrupted(UserOverride), got {other:?}"),
        }
        assert!(engine.calls_starting_with("play").is_empty());
        assert!(engine.calls_starting_with("enqueue").is_empty());
    }

    #[tokio::test]
    async fn user_override_yields_stops_feeding_and_afk_gates_resume() {
        let engine = started_engine();
        let mut r = runner(&engine, None, make_playlist(5));
        r.start(100, None, false, 1_700_000_000_000).await.unwrap();
        engine.set_playback(Some(playback(Some(&uri(0)), Some("d1"), true)));
        r.tick(102, None, date(), 1200).await.unwrap();
        let enqueues_before = engine.calls_starting_with("enqueue").len();

        engine.set_playback(Some(playback(
            Some("spotify:track:foreign"),
            Some("d1"),
            true,
        )));
        let state = r.tick(105, None, date(), 1200).await.unwrap();
        match state {
            SessionState::Interrupted {
                reason: InterruptReason::UserOverride,
                at_secs: 105,
            } => {}
            other => panic!("expected Interrupted(UserOverride), got {other:?}"),
        }
        // Nothing more was fed, and the user's playback was never touched.
        assert_eq!(engine.calls_starting_with("enqueue").len(), enqueues_before);
        assert!(engine.calls_starting_with("pause").is_empty());

        // While he is playing there is no resume, however long ago
        // the yield was: the AFK clock has not started.
        let delay = PlayerConfig::default().afk_resume_delay_secs;
        assert!(!r.can_resume(105 + delay));
        assert!(!r.can_resume(105 + delay * 10));
        assert_eq!(r.resume_wait_secs(105 + delay), None);
    }

    #[tokio::test]
    async fn playback_on_another_device_counts_as_override() {
        let engine = started_engine();
        let mut r = runner(&engine, None, make_playlist(3));
        r.start(0, None, false, 1_700_000_000_000).await.unwrap();
        engine.set_playback(Some(playback(Some(&uri(0)), Some("d2"), true)));
        let state = r.tick(5, None, date(), 1200).await.unwrap();
        match state {
            SessionState::Interrupted {
                reason: InterruptReason::UserDeviceSwitch,
                ..
            } => {}
            other => panic!("expected Interrupted(UserDeviceSwitch), got {other:?}"),
        }
    }

    #[tokio::test]
    async fn stale_displacement_after_resume_does_not_reyield() {
        // Live 2026-12-12: AFK resume took over from a stale paused
        // snapshot on his device and issued play; the next tick saw
        // that same stale snapshot, re-yielded, and the screen stayed
        // Paused for you while the queue actually played. The stale
        // snapshot must be ignored until the cluster names us, then
        // the session reads Running.
        let engine = started_engine();
        let mut r = runner(&engine, None, make_playlist(3));
        r.start(0, None, false, WALL).await.unwrap();
        let mut stale = playback(
            Some("spotify:track:sometimes"),
            Some("fedora"),
            false,
        );
        stale.timestamp_ms = Some(WALL - 900_000);
        engine.set_playback(Some(stale));
        let state = r.tick(1, None, date(), 1200).await.unwrap();
        assert_eq!(state, SessionState::Starting);
        assert!(engine.calls_starting_with("pause").is_empty());
        // Cluster catches up: our track playing on our device.
        engine.set_playback(Some(playback(Some(&uri(0)), Some("d1"), true)));
        let state = r.tick(2, None, date(), 1200).await.unwrap();
        assert_eq!(state, SessionState::Running);
        assert!(r.observed_playing());
    }

    #[tokio::test]
    async fn restriction_halts_the_session() {
        let engine = started_engine();
        engine.push_failure(
            "play",
            ScriptedFailure::new(403, "{\"error\":{\"message\":\"Restriction violated\"}}", None),
        );
        let mut r = runner(&engine, None, make_playlist(2));
        match r.start(0, None, false, 1_700_000_000_000).await {
            Err(EngineError::Restricted(reason)) => {
                assert!(reason.contains("Restriction"));
            }
            other => panic!("expected Restricted, got {other:?}"),
        }
        match r.state() {
            SessionState::Halted { .. } => {}
            other => panic!("expected Halted state, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn rate_limit_cooldown_blocks_calls_then_recovers() {
        let engine = started_engine();
        engine.push_failure(
            "devices",
            ScriptedFailure::new(429, "slow down", Some(30)),
        );
        let mut r = runner(&engine, None, make_playlist(1));
        match r.start(1_000, None, false, 1_700_000_000_000).await {
            Err(EngineError::RateLimited {
                retry_after_secs: Some(30),
            }) => {}
            other => panic!("expected RateLimited(30), got {other:?}"),
        }
        // Inside the cooldown the gate refuses locally: no new API call.
        match r.start(1_010, None, false, 1_700_000_000_000).await {
            Err(EngineError::RateLimited { .. }) => {}
            other => panic!("expected RateLimited in cooldown, got {other:?}"),
        }
        assert_eq!(engine.calls_starting_with("devices").len(), 1);
        // After the cooldown the same start goes through.
        assert_eq!(
            r.start(1_031, None, false, 1_700_000_000_000).await.unwrap(),
            SessionState::Starting
        );
    }

    #[tokio::test]
    async fn unauthorized_refreshes_token_and_retries() {
        let engine = started_engine();
        engine.push_failure("play", ScriptedFailure::new(401, "expired", None));
        let refresher = StubRefresher {
            token: "tok2".to_string(),
        };
        let mut r = runner(&engine, Some(&refresher), make_playlist(1));
        assert_eq!(r.start(0, None, false, 1_700_000_000_000).await.unwrap(), SessionState::Starting);
        assert_eq!(engine.token_swaps(), vec!["tok2".to_string()]);
        assert_eq!(engine.calls_starting_with("play").len(), 2);
    }

    #[tokio::test]
    async fn private_session_blocks_start() {
        let engine = MockEngine::new();
        engine.set_devices(vec![device("d1", true)]);
        let mut pb = playback(None, Some("d1"), false);
        pb.private_session = Some(true);
        engine.set_playback(Some(pb));
        let mut r = runner(&engine, None, make_playlist(1));
        match r.start(0, None, false, 1_700_000_000_000).await {
            Err(EngineError::PrivateSession) => {}
            other => panic!("expected PrivateSession, got {other:?}"),
        }
        assert_eq!(
            r.private_session_advisory(),
            PrivateSessionAdvisory::Active
        );
    }

    #[tokio::test]
    async fn session_completes_and_records_finished_plays() {
        let engine = started_engine();
        let dir = std::env::temp_dir().join(format!(
            "spotifylarped-runner-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let mut store = SchedulerStore::open(&dir).unwrap();

        let mut r = runner(&engine, None, make_playlist(2));
        r.start(0, None, false, 1_700_000_000_000).await.unwrap();
        engine.set_playback(Some(playback(Some(&uri(0)), Some("d1"), true)));
        r.tick(2, Some(&mut store), date(), 1200).await.unwrap();

        engine.set_playback(Some(playback(Some(&uri(1)), Some("d1"), true)));
        r.tick(182, Some(&mut store), date(), 1200).await.unwrap();
        assert_eq!(store.state.records.len(), 1);
        assert_eq!(store.state.records[0].track_id, "t0");
        assert_eq!(store.state.records[0].duration_minutes, 3);
        assert_eq!(store.state.records[0].played_seconds, Some(180));
        assert_eq!(store.state.records[0].start_minute, 1200);

        engine.set_playback(None);
        let state = r.tick(362, Some(&mut store), date(), 1200).await.unwrap();
        assert_eq!(state, SessionState::Completed);
        assert_eq!(store.state.records.len(), 2);
        assert_eq!(store.state.records[1].track_id, "t1");
        assert_eq!(store.state.records[1].start_minute, 1203);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn foreign_paused_before_start_is_taken_over() {
        // A paused foreign track is a stale session, not listening.
        // The flip is an explicit order; it must not pause for 15 min
        // waiting for a stop that already happened.
        let engine = MockEngine::new();
        engine.set_devices(vec![device("d1", true)]);
        engine.set_playback(Some(playback(
            Some("spotify:track:not-ours"),
            Some("d1"),
            false,
        )));
        let mut r = runner(&engine, None, make_playlist(3));
        let state = r.start(0, None, false, 1_700_000_000_000).await.unwrap();
        assert_eq!(state, SessionState::Starting);
        assert_eq!(engine.calls_starting_with("play").len(), 1);
    }

    #[tokio::test]
    async fn force_start_takes_over_foreign_playback() {
        let engine = MockEngine::new();
        engine.set_devices(vec![device("d1", true)]);
        engine.set_playback(Some(playback(
            Some("spotify:track:not-ours"),
            Some("d1"),
            true,
        )));
        let mut r = runner(&engine, None, make_playlist(3));
        // Without force: yield, with evidence kept for the wording.
        let state = r.start(0, None, false, 1_700_000_000_000).await.unwrap();
        assert!(matches!(
            state,
            SessionState::Interrupted {
                reason: InterruptReason::UserOverride,
                ..
            }
        ));
        let ev = r.interrupt_evidence().expect("evidence kept");
        assert_eq!(ev.track_uri.as_deref(), Some("spotify:track:not-ours"));
        assert_eq!(ev.device_id.as_deref(), Some("d1"));
        assert!(ev.is_playing);
        // Start anyway: the same start with force plays.
        let state = r.start(5, None, true, 1_700_000_000_000).await.unwrap();
        assert_eq!(state, SessionState::Starting);
        assert_eq!(engine.calls_starting_with("play").len(), 1);
    }

    #[tokio::test]
    async fn stalled_start_retries_once_then_skips_then_plays() {
        // The 2026-12-10 live failure shape: play issued, nothing ever
        // loads, playback stays None. The session must not sit green
        // claiming to run; it retries, skips, and earns Running only
        // when a track is observed playing.
        let engine = started_engine();
        let mut r = runner(&engine, None, make_playlist(5));
        assert_eq!(
            r.start(0, None, false, 1_700_000_000_000).await.unwrap(),
            SessionState::Starting
        );
        // Inside the start window: still starting, no extra play.
        let state = r.tick(10, None, date(), 1200).await.unwrap();
        assert_eq!(state, SessionState::Starting);
        assert_eq!(engine.calls_starting_with("play").len(), 1);
        // Past the window: one retry of the same track.
        let state = r.tick(30, None, date(), 1200).await.unwrap();
        assert_eq!(state, SessionState::Starting);
        assert_eq!(
            engine.calls_starting_with("play"),
            vec![format!("play:{}@d1", uri(0)), format!("play:{}@d1", uri(0))]
        );
        // Still nothing: skip to the next track.
        let state = r.tick(60, None, date(), 1200).await.unwrap();
        assert_eq!(state, SessionState::Starting);
        assert_eq!(
            engine.calls_starting_with("play").last().unwrap(),
            &format!("play:{}@d1", uri(1))
        );
        // That one plays: Running, honestly earned.
        engine.set_playback(Some(playback(Some(&uri(1)), Some("d1"), true)));
        let state = r.tick(65, None, date(), 1200).await.unwrap();
        assert_eq!(state, SessionState::Running);
        assert!(r.observed_playing());
    }

    #[tokio::test]
    async fn stalled_start_halts_honestly_never_paused_for_you() {
        let engine = started_engine();
        let mut r = runner(&engine, None, make_playlist(6));
        r.start(0, None, false, 1_700_000_000_000).await.unwrap();
        // Nothing ever loads. Drive ticks past each stall window:
        // retry, skip, retry, skip, retry, skip, halt.
        let mut state = SessionState::Starting;
        for t in [30, 60, 90, 120, 150, 180, 210] {
            state = r.tick(t, None, date(), 1200).await.unwrap();
            assert!(
                !matches!(state, SessionState::Interrupted { .. }),
                "a failed start is not a user override, got {state:?} at {t}s"
            );
        }
        match state {
            SessionState::Halted { reason } => {
                assert!(reason.contains("not delivering audio"), "{reason}");
            }
            other => panic!("expected Halted, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn unavailable_storm_halts_instead_of_skipping_forever() {
        let engine = started_engine();
        let mut r = runner(&engine, None, make_playlist(8));
        r.start(0, None, false, 1_700_000_000_000).await.unwrap();
        // Backend advanced past three tracks without any playing.
        engine.set_playback(Some(playback(Some(&uri(3)), Some("d1"), false)));
        let state = r.tick(5, None, date(), 1200).await.unwrap();
        match state {
            SessionState::Halted { reason } => {
                assert!(reason.contains("refusing these tracks"), "{reason}");
            }
            other => panic!("expected Halted, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn loaded_but_not_playing_stalls_the_same_way() {
        let engine = started_engine();
        let mut r = runner(&engine, None, make_playlist(4));
        r.start(0, None, false, 1_700_000_000_000).await.unwrap();
        engine.set_playback(Some(playback(Some(&uri(0)), Some("d1"), false)));
        let state = r.tick(10, None, date(), 1200).await.unwrap();
        assert_eq!(state, SessionState::Starting);
        assert!(!r.observed_playing());
        let state = r.tick(30, None, date(), 1200).await.unwrap();
        assert_eq!(state, SessionState::Starting);
        assert_eq!(engine.calls_starting_with("play").len(), 2, "one retry");
    }

    const WALL: i64 = 1_700_000_000_000;

    #[tokio::test]
    async fn stale_foreign_snapshot_is_taken_over() {
        // Paused, and Spotify stamped the snapshot three minutes
        // ago: he stopped, the state is stale. His flip must not
        // wait 15 minutes for a stop that happened. A playing
        // snapshot is never stale this way (see the AFK tests):
        // a long track sends no updates while he listens.
        let engine = MockEngine::new();
        engine.set_devices(vec![device("d1", true)]);
        let mut pb = playback(Some("spotify:track:not-ours"), Some("d1"), false);
        pb.timestamp_ms = Some(WALL - 180_000);
        pb.progress_ms = Some(42_000);
        engine.set_playback(Some(pb));
        let mut r = runner(&engine, None, make_playlist(3));
        let state = r.start(0, None, false, WALL).await.unwrap();
        assert_eq!(state, SessionState::Starting);
        assert_eq!(engine.calls_starting_with("play").len(), 1);
    }

    #[tokio::test]
    async fn fresh_foreign_playback_still_yields() {
        let engine = MockEngine::new();
        engine.set_devices(vec![device("d1", true)]);
        let mut pb = playback(Some("spotify:track:not-ours"), Some("d1"), true);
        pb.timestamp_ms = Some(WALL - 2_000);
        engine.set_playback(Some(pb));
        let mut r = runner(&engine, None, make_playlist(3));
        let state = r.start(0, None, false, WALL).await.unwrap();
        assert!(matches!(
            state,
            SessionState::Interrupted {
                reason: InterruptReason::UserOverride,
                ..
            }
        ));
        assert!(engine.calls_starting_with("play").is_empty());
    }

    #[tokio::test]
    async fn own_player_leftover_is_not_the_user() {
        // Librespot shape: a foreign track left PAUSED in our
        // device before a fresh flip is our own earlier session.
        // (Playing would be him remote-controlling us; that yields,
        // see foreign_playing_on_our_device_before_start_yields.)
        let engine = MockEngine::new();
        engine.set_devices(vec![device("d1", true)]);
        engine.set_playback(Some(playback(
            Some("spotify:track:leftover"),
            Some("d1"),
            false,
        )));
        let mut cfg = PlayerConfig::default();
        cfg.own_device_exclusive = true;
        let mut r = SessionRunner::new(&engine, cfg, make_playlist(3), None::<&StubRefresher>);
        let state = r.start(0, None, false, WALL).await.unwrap();
        assert_eq!(state, SessionState::Starting);
        assert_eq!(engine.calls_starting_with("play").len(), 1);
    }

    #[tokio::test]
    async fn afk_clock_runs_from_his_stop_not_the_yield() {
        let engine = MockEngine::new();
        engine.set_devices(vec![device("d1", true)]);
        engine.set_playback(Some(playback(
            Some("spotify:track:not-ours"),
            Some("phone"),
            true,
        )));
        let mut r = runner(&engine, None, make_playlist(3));
        let state = r.start(0, None, false, WALL).await.unwrap();
        assert!(matches!(state, SessionState::Interrupted { .. }));
        let delay = PlayerConfig::default().afk_resume_delay_secs;
        // Still playing long past yield+delay: never steal back.
        let out = r.resume_if_clear(delay + 600, WALL).await.unwrap();
        assert!(out.is_none());
        assert!(engine.calls_starting_with("play").is_empty());
        // He pauses at t=delay+600: the clock starts there.
        engine.set_playback(Some(playback(
            Some("spotify:track:not-ours"),
            Some("phone"),
            false,
        )));
        let paused_at = delay + 600;
        assert!(r.resume_if_clear(paused_at, WALL).await.unwrap().is_none());
        assert_eq!(r.resume_wait_secs(paused_at), Some(delay));
        // One second early: still his.
        assert!(r
            .resume_if_clear(paused_at + delay - 1, WALL)
            .await
            .unwrap()
            .is_none());
        assert!(engine.calls_starting_with("play").is_empty());
        // Full delay after the stop: resume.
        let out = r.resume_if_clear(paused_at + delay, WALL).await.unwrap();
        assert_eq!(out, Some(SessionState::Starting));
        assert_eq!(engine.calls_starting_with("play").len(), 1);
    }

    #[tokio::test]
    async fn afk_clock_resets_when_he_resumes() {
        let engine = MockEngine::new();
        engine.set_devices(vec![device("d1", true)]);
        engine.set_playback(Some(playback(
            Some("spotify:track:not-ours"),
            Some("phone"),
            true,
        )));
        let mut r = runner(&engine, None, make_playlist(3));
        r.start(0, None, false, WALL).await.unwrap();
        let delay = PlayerConfig::default().afk_resume_delay_secs;
        // Pause, wait almost the whole delay, resume: clock resets.
        engine.set_playback(Some(playback(
            Some("spotify:track:not-ours"),
            Some("phone"),
            false,
        )));
        assert!(r.resume_if_clear(100, WALL).await.unwrap().is_none());
        engine.set_playback(Some(playback(
            Some("spotify:track:not-ours"),
            Some("phone"),
            true,
        )));
        assert!(r
            .resume_if_clear(100 + delay - 10, WALL)
            .await
            .unwrap()
            .is_none());
        assert_eq!(r.resume_wait_secs(100 + delay - 10), None);
        // Pause again: a fresh full delay from this stop.
        engine.set_playback(Some(playback(
            Some("spotify:track:not-ours"),
            Some("phone"),
            false,
        )));
        let second_pause = 100 + delay;
        assert!(r.resume_if_clear(second_pause, WALL).await.unwrap().is_none());
        assert!(r
            .resume_if_clear(second_pause + delay - 1, WALL)
            .await
            .unwrap()
            .is_none());
        assert!(engine.calls_starting_with("play").is_empty());
        let out = r
            .resume_if_clear(second_pause + delay, WALL)
            .await
            .unwrap();
        assert_eq!(out, Some(SessionState::Starting));
    }

    #[tokio::test]
    async fn afk_clock_resets_on_long_track_with_old_stamp() {
        // He plays a long track on his phone: no cluster updates,
        // so the snapshot stamp ages past the stale window while
        // he is still listening. That must reset the AFK clock,
        // never read as a stop three minutes ago.
        let engine = MockEngine::new();
        engine.set_devices(vec![device("d1", true)]);
        engine.set_playback(Some(playback(
            Some("spotify:track:not-ours"),
            Some("phone"),
            true,
        )));
        let mut r = runner(&engine, None, make_playlist(3));
        r.start(0, None, false, WALL).await.unwrap();
        let delay = PlayerConfig::default().afk_resume_delay_secs;
        // Pause: clock starts.
        engine.set_playback(Some(playback(
            Some("spotify:track:not-ours"),
            Some("phone"),
            false,
        )));
        assert!(r.resume_if_clear(100, WALL).await.unwrap().is_none());
        // He plays again; the snapshot is stamped 10 minutes old.
        let mut pb = playback(Some("spotify:track:not-ours"), Some("phone"), true);
        pb.timestamp_ms = Some(WALL - 600_000);
        engine.set_playback(Some(pb));
        let at = 100 + delay - 10;
        assert!(r.resume_if_clear(at, WALL).await.unwrap().is_none());
        assert_eq!(r.resume_wait_secs(at), None);
        assert!(engine.calls_starting_with("play").is_empty());
    }

    #[tokio::test]
    async fn afk_clock_resets_when_he_plays_a_pick_himself() {
        // Yielded, then he presses play on a pick track on our
        // device. Ours by URI, his by action: the clock resets
        // and nothing resumes over him.
        let engine = MockEngine::new();
        engine.set_devices(vec![device("d1", true)]);
        engine.set_playback(Some(playback(
            Some("spotify:track:not-ours"),
            Some("phone"),
            true,
        )));
        let mut r = runner(&engine, None, make_playlist(3));
        r.start(0, None, false, WALL).await.unwrap();
        let delay = PlayerConfig::default().afk_resume_delay_secs;
        engine.set_playback(Some(playback(
            Some("spotify:track:not-ours"),
            Some("phone"),
            false,
        )));
        assert!(r.resume_if_clear(100, WALL).await.unwrap().is_none());
        engine.set_playback(Some(playback(Some(&uri(0)), Some("d1"), true)));
        let at = 100 + delay - 10;
        assert!(r.resume_if_clear(at, WALL).await.unwrap().is_none());
        assert_eq!(r.resume_wait_secs(at), None);
        assert!(engine.calls_starting_with("play").is_empty());
    }

    fn temp_store(tag: &str) -> (SchedulerStore, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "spotifylarped-runner-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        (SchedulerStore::open(&dir).unwrap(), dir)
    }

    #[tokio::test]
    async fn skip_storm_halts_and_credits_seconds_not_songs() {
        // Live shape 2026-12-10 21:03: three full-length tracks
        // finished inside one 5-second poll. The brake halts, and
        // the records credit the 5 seconds heard, not 9 minutes.
        let engine = started_engine();
        let (mut store, dir) = temp_store("storm");
        let mut r = runner(&engine, None, make_playlist(8));
        r.start(0, None, false, WALL).await.unwrap();
        engine.set_playback(Some(playback(Some(&uri(0)), Some("d1"), true)));
        r.tick(2, Some(&mut store), date(), 1200).await.unwrap();
        engine.set_playback(Some(playback(Some(&uri(3)), Some("d1"), true)));
        let state = r.tick(7, Some(&mut store), date(), 1200).await.unwrap();
        match state {
            SessionState::Halted { reason } => {
                assert!(reason.contains("ending seconds"), "{reason}");
            }
            other => panic!("expected Halted, got {other:?}"),
        }
        assert_eq!(store.state.records.len(), 3);
        let credited: u64 = store
            .state
            .records
            .iter()
            .map(|r| r.credited_seconds())
            .sum();
        assert!(credited <= 7, "credited {credited}s for 7s of wall time");
        assert!(store
            .state
            .records
            .iter()
            .all(|r| r.duration_minutes == 0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn early_skip_credits_actual_seconds() {
        let engine = started_engine();
        let (mut store, dir) = temp_store("skip");
        let mut r = runner(&engine, None, make_playlist(3));
        r.start(0, None, false, WALL).await.unwrap();
        engine.set_playback(Some(playback(Some(&uri(0)), Some("d1"), true)));
        r.tick(2, Some(&mut store), date(), 1200).await.unwrap();
        // Skipped at 30 seconds: 30 credited, not the full 180.
        engine.set_playback(Some(playback(Some(&uri(1)), Some("d1"), true)));
        let state = r.tick(30, Some(&mut store), date(), 1200).await.unwrap();
        assert_eq!(state, SessionState::Running);
        assert_eq!(store.state.records.len(), 1);
        assert_eq!(store.state.records[0].played_seconds, Some(30));
        assert_eq!(store.state.records[0].duration_minutes, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn inter_track_gap_is_loading_not_paused() {
        let engine = started_engine();
        let mut r = runner(&engine, None, make_playlist(3));
        r.start(0, None, false, WALL).await.unwrap();
        engine.set_playback(Some(playback(Some(&uri(0)), Some("d1"), true)));
        r.tick(2, None, date(), 1200).await.unwrap();
        // Advance lands on a not-yet-playing snapshot: the gap
        // between tracks, which used to read as Paused.
        engine.set_playback(Some(playback(Some(&uri(1)), Some("d1"), false)));
        let state = r.tick(182, None, date(), 1200).await.unwrap();
        assert_eq!(state, SessionState::Running);
        assert!(r.observed_loading());
        assert!(!r.observed_playing());
        engine.set_playback(Some(playback(Some(&uri(1)), Some("d1"), true)));
        r.tick(187, None, date(), 1200).await.unwrap();
        assert!(!r.observed_loading());
        assert!(r.observed_playing());
    }
    fn own_device_runner<'a>(
        engine: &'a MockEngine,
        playlist: Vec<PlannedTrack>,
    ) -> SessionRunner<'a, MockEngine, StubRefresher> {
        let mut cfg = PlayerConfig::default();
        cfg.own_device_exclusive = true;
        SessionRunner::new(engine, cfg, playlist, None::<&StubRefresher>)
    }

    #[tokio::test]
    async fn foreign_track_on_our_device_yields_never_reloads() {
        // Live shape 2026-12-10 22:14:28: he started a non-queue
        // track on Spotifylarped from Spotify and the app reloaded
        // its queue over him, twice. Now: yield this tick, queue
        // feeding stops, his track is never touched.
        let engine = started_engine();
        let mut r = own_device_runner(&engine, make_playlist(5));
        r.start(0, None, false, WALL).await.unwrap();
        engine.set_playback(Some(playback(Some(&uri(0)), Some("d1"), true)));
        r.tick(2, None, date(), 1200).await.unwrap();
        let plays_before = engine.calls_starting_with("play").len();
        let enqueues_before = engine.calls_starting_with("enqueue").len();
        let mut his = playback(Some("spotify:track:his"), Some("d1"), true);
        his.device_name = Some("Spotifylarped".into());
        his.track_name = Some("His Song".into());
        engine.set_playback(Some(his));
        let state = r.tick(30, None, date(), 1200).await.unwrap();
        assert!(matches!(
            state,
            SessionState::Interrupted {
                reason: InterruptReason::UserOverride,
                ..
            }
        ));
        assert_eq!(engine.calls_starting_with("play").len(), plays_before);
        assert_eq!(
            engine.calls_starting_with("enqueue").len(),
            enqueues_before
        );
        assert!(engine.calls_starting_with("pause").is_empty());
        let ev = r.interrupt_evidence().expect("evidence kept");
        assert_eq!(ev.source, YieldSource::ForeignOnOurDevice);
        assert_eq!(ev.track_name.as_deref(), Some("His Song"));
        assert_eq!(ev.device_name.as_deref(), Some("Spotifylarped"));
        // No steal-back while he plays, however long.
        assert!(!r.can_resume(30 + 100_000));
    }

    #[tokio::test]
    async fn override_arc_yield_hold_afk_resume() {
        // The whole override story in one run: session playing, he
        // starts his own track on our device, the app yields and
        // holds for as long as he plays, the wait runs from his
        // stop, and only then does the queue come back.
        let engine = started_engine();
        let mut r = own_device_runner(&engine, make_playlist(5));
        r.start(0, None, false, WALL).await.unwrap();
        engine.set_playback(Some(playback(Some(&uri(0)), Some("d1"), true)));
        r.tick(2, None, date(), 1200).await.unwrap();
        let plays_before = engine.calls_starting_with("play").len();

        let mut his = playback(Some("spotify:track:his"), Some("d1"), true);
        his.track_name = Some("His Song".into());
        engine.set_playback(Some(his.clone()));
        let state = r.tick(30, None, date(), 1200).await.unwrap();
        assert!(matches!(state, SessionState::Interrupted { .. }));

        // An hour of his listening: no resume, no reload, no pause.
        for t in [60u64, 1800, 3600] {
            assert!(r.resume_if_clear(t, WALL).await.unwrap().is_none());
            assert!(!r.can_resume(t));
        }
        assert_eq!(engine.calls_starting_with("play").len(), plays_before);
        assert!(engine.calls_starting_with("pause").is_empty());

        // He stops at 3700. The AFK wait runs from there.
        his.is_playing = false;
        engine.set_playback(Some(his));
        assert!(r.resume_if_clear(3700, WALL).await.unwrap().is_none());
        let delay = PlayerConfig::default().afk_resume_delay_secs;
        assert!(r
            .resume_if_clear(3700 + delay - 1, WALL)
            .await
            .unwrap()
            .is_none());
        assert_eq!(engine.calls_starting_with("play").len(), plays_before);

        // Wait over: the queue resumes where it left off.
        let resumed = r
            .resume_if_clear(3700 + delay, WALL)
            .await
            .unwrap()
            .expect("resume after AFK wait");
        assert_eq!(resumed, SessionState::Starting);
        assert_eq!(engine.calls_starting_with("play").len(), plays_before + 1);
    }

    #[tokio::test]
    async fn foreign_playing_on_our_device_before_start_yields() {
        // He is already playing through our device when the flip
        // lands: yield, Start anyway is the override.
        let engine = MockEngine::new();
        engine.set_devices(vec![device("d1", true)]);
        engine.set_playback(Some(playback(
            Some("spotify:track:his"),
            Some("d1"),
            true,
        )));
        let mut r = own_device_runner(&engine, make_playlist(3));
        let state = r.start(0, None, false, WALL).await.unwrap();
        assert!(matches!(state, SessionState::Interrupted { .. }));
        assert!(engine.calls_starting_with("play").is_empty());
        let state = r.start(5, None, true, WALL).await.unwrap();
        assert_eq!(state, SessionState::Starting);
        assert_eq!(engine.calls_starting_with("play").len(), 1);
    }

    #[tokio::test]
    async fn displacement_yields_even_if_he_already_paused_there() {
        let engine = started_engine();
        let mut r = own_device_runner(&engine, make_playlist(5));
        r.start(0, None, false, WALL).await.unwrap();
        engine.set_playback(Some(playback(Some(&uri(0)), Some("d1"), true)));
        r.tick(2, None, date(), 1200).await.unwrap();
        let plays_before = engine.calls_starting_with("play").len();
        // Cluster truth: seat moved to his phone, already paused.
        let mut his = playback(Some("spotify:track:his"), Some("phone"), false);
        his.device_name = Some("My phone".into());
        his.track_name = Some("His Song".into());
        engine.set_playback(Some(his));
        let state = r.tick(30, None, date(), 1200).await.unwrap();
        assert!(matches!(
            state,
            SessionState::Interrupted {
                reason: InterruptReason::UserDeviceSwitch,
                ..
            }
        ));
        assert_eq!(engine.calls_starting_with("play").len(), plays_before);
        let ev = r.interrupt_evidence().expect("evidence kept");
        assert_eq!(ev.source, YieldSource::Displacement);
        assert_eq!(ev.device_name.as_deref(), Some("My phone"));
        // Paused there: clock runs from the yield observation.
        let delay = PlayerConfig::default().afk_resume_delay_secs;
        assert!(!r.can_resume(30 + delay - 1));
        assert!(r.can_resume(30 + delay));
    }

    #[tokio::test]
    async fn his_pause_of_a_queue_track_is_never_corrected() {
        let engine = started_engine();
        let mut r = own_device_runner(&engine, make_playlist(3));
        r.start(0, None, false, WALL).await.unwrap();
        engine.set_playback(Some(playback(Some(&uri(0)), Some("d1"), true)));
        r.tick(2, None, date(), 1200).await.unwrap();
        let plays_before = engine.calls_starting_with("play").len();
        engine.set_playback(Some(playback(Some(&uri(0)), Some("d1"), false)));
        // Minutes of pause: still paused, no resume issued.
        for t in [30, 120, 600, 3600] {
            let state = r.tick(t, None, date(), 1200).await.unwrap();
            assert_eq!(state, SessionState::Running);
            assert!(!r.observed_playing());
        }
        assert_eq!(engine.calls_starting_with("play").len(), plays_before);
    }

    #[tokio::test]
    async fn his_skips_advance_the_queue_and_credit_actual_seconds() {
        let engine = started_engine();
        let (mut store, dir) = temp_store("hisskips");
        let mut r = own_device_runner(&engine, make_playlist(6));
        r.start(0, None, false, WALL).await.unwrap();
        engine.set_playback(Some(playback(Some(&uri(0)), Some("d1"), true)));
        r.tick(2, Some(&mut store), date(), 1200).await.unwrap();
        // Three quick skips from Spotify: respected, no storm halt,
        // each credited only the seconds actually heard.
        for (t, idx) in [(12u64, 1usize), (17, 2), (20, 3)] {
            let mut pb = playback(Some(&uri(idx)), Some("d1"), true);
            pb.skipped_to_current = true;
            engine.set_playback(Some(pb));
            let state = r.tick(t, Some(&mut store), date(), 1200).await.unwrap();
            assert_eq!(state, SessionState::Running, "skip to {idx} halted");
        }
        let credited: u64 = store
            .state
            .records
            .iter()
            .map(|rec| rec.credited_seconds())
            .sum();
        assert_eq!(store.state.records.len(), 3);
        assert!(credited <= 20, "credited {credited}s for 20s of wall time");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn resume_start_never_steals_a_recent_pause() {
        // Yielded, he paused a minute ago: a non-force start (the
        // automatic resume path) must hold, Start anyway overrides.
        let engine = MockEngine::new();
        engine.set_devices(vec![device("d1", true)]);
        engine.set_playback(Some(playback(
            Some("spotify:track:his"),
            Some("phone"),
            true,
        )));
        let mut r = runner(&engine, None, make_playlist(3));
        r.start(0, None, false, WALL).await.unwrap();
        engine.set_playback(Some(playback(
            Some("spotify:track:his"),
            Some("phone"),
            false,
        )));
        assert!(r.resume_if_clear(60, WALL).await.unwrap().is_none());
        let state = r.start(120, None, false, WALL).await.unwrap();
        assert!(matches!(state, SessionState::Interrupted { .. }));
        assert!(engine.calls_starting_with("play").is_empty());
        // The clock kept its original start (t=60), not t=120.
        let delay = PlayerConfig::default().afk_resume_delay_secs;
        assert_eq!(r.resume_wait_secs(120), Some(60 + delay - 120));
        let state = r.start(130, None, true, WALL).await.unwrap();
        assert_eq!(state, SessionState::Starting);
        assert_eq!(engine.calls_starting_with("play").len(), 1);
    }

    #[test]
    fn poll_cadence_is_fast_while_starting_and_loading() {
        assert_eq!(poll_interval_ms(&SessionState::Starting, false), 300);
        assert_eq!(poll_interval_ms(&SessionState::Running, true), 300);
        assert_eq!(poll_interval_ms(&SessionState::Running, false), 300);
        assert_eq!(poll_interval_ms(&SessionState::NotStarted, false), 5_000);
        assert_eq!(
            poll_interval_ms(
                &SessionState::Interrupted {
                    reason: InterruptReason::UserDeviceSwitch,
                    at_secs: 0,
                },
                false
            ),
            1_000
        );
    }

    #[test]
    fn starting_poll_surfaces_playing_within_half_a_second() {
        // Simulate the caller loop: flip at t=0 in Starting, the
        // player reports playing at t=1_000ms. The first tick at or
        // after that must land within 500ms of it, for any phase
        // offset of the event inside a poll interval. The old flat
        // 5s poll could lag by almost the whole interval.
        for event_ms in (0..5_000).step_by(37) {
            let mut t = 0u64;
            loop {
                t += poll_interval_ms(&SessionState::Starting, false);
                if t >= event_ms {
                    break;
                }
            }
            assert!(
                t - event_ms <= 500,
                "event at {event_ms}ms surfaced at {t}ms"
            );
        }
    }

    fn his_device(id: &str, name: &str, kind: &str) -> Device {
        Device {
            id: Some(id.to_string()),
            name: name.to_string(),
            device_type: kind.to_string(),
            is_active: false,
            is_restricted: false,
            volume_percent: Some(50),
        }
    }

    #[tokio::test]
    async fn foreign_track_handed_back_to_his_device_once() {
        // Live 2026-12-11 04:33: he tapped a song on his phone,
        // Spotify loaded it on our device, yield left it playing
        // silently. Now it transfers to his device, playing, once.
        // Phone, desktop and web targets all count: whichever of
        // his devices Spotify lists first is the hand-back target.
        for (id, name, kind) in [
            ("phone", "My phone", "Smartphone"),
            ("desk", "Desktop app", "Computer"),
            ("web", "Web Player (Chrome)", "Computer"),
        ] {
            let engine = MockEngine::new();
            engine.set_devices(vec![device("d1", true), his_device(id, name, kind)]);
            engine.set_playback(None);
            let mut r = own_device_runner(&engine, make_playlist(3));
            r.start(0, None, false, WALL).await.unwrap();
            engine.set_playback(Some(playback(Some(&uri(0)), Some("d1"), true)));
            r.tick(2, None, date(), 1200).await.unwrap();
            assert!(engine.calls_starting_with("transfer").is_empty(), "{kind}");

            engine.set_playback(Some(playback(
                Some("spotify:track:his"),
                Some("d1"),
                true,
            )));
            let state = r.tick(30, None, date(), 1200).await.unwrap();
            assert!(matches!(state, SessionState::Interrupted { .. }));
            assert_eq!(
                engine.calls_starting_with("transfer"),
                vec![format!("transfer:{id}:true")],
                "{kind}"
            );

            // He deliberately transfers the same track back onto
            // our device: his choice, never bounce it again.
            assert!(r.resume_if_clear(60, WALL).await.unwrap().is_none());
            assert_eq!(engine.calls_starting_with("transfer").len(), 1, "{kind}");
        }
    }

    #[tokio::test]
    async fn foreign_track_no_other_device_yield_stands() {
        let engine = started_engine();
        let mut r = own_device_runner(&engine, make_playlist(3));
        r.start(0, None, false, WALL).await.unwrap();
        engine.set_playback(Some(playback(Some(&uri(0)), Some("d1"), true)));
        r.tick(2, None, date(), 1200).await.unwrap();
        engine.set_playback(Some(playback(
            Some("spotify:track:his"),
            Some("d1"),
            true,
        )));
        let state = r.tick(30, None, date(), 1200).await.unwrap();
        assert!(matches!(state, SessionState::Interrupted { .. }));
        assert!(engine.calls_starting_with("transfer").is_empty());
    }

    #[tokio::test]
    async fn queue_track_never_triggers_hand_back() {
        let engine = MockEngine::new();
        engine.set_devices(vec![
            device("d1", true),
            his_device("phone", "My phone", "Smartphone"),
        ]);
        engine.set_playback(None);
        let mut r = own_device_runner(&engine, make_playlist(3));
        r.start(0, None, false, WALL).await.unwrap();
        engine.set_playback(Some(playback(Some(&uri(0)), Some("d1"), true)));
        let state = r.tick(2, None, date(), 1200).await.unwrap();
        assert_eq!(state, SessionState::Running);
        assert!(engine.calls_starting_with("transfer").is_empty());
    }
}
