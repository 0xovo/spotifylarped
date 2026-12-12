//! Librespot backend: the app itself is the
//! Spotify Connect device, built on librespot 0.8.0. Implements the same
//! `SpotifyEngine` + `PlaybackEngine` seam as the Web API backend, so
//! the scheduler, habits, plan math, store and session runner are
//! untouched by the swap.
//!
//! How it differs from the Web API backend, honestly:
//! - Auth is librespot OAuth (the official client's own flow) or the
//!   reusable credentials in the librespot cache. No client ID, no
//!   client secret, no developer app, no 5-user allowlist.
//! - Playback is local: a librespot `Player` streams the audio, and
//!   `Spirc` (Spotify Connect) owns that player. Spirc is not
//!   decoration: its connect-state updates are the only playback
//!   reporting Spotify's servers ever see, so they are what makes a
//!   play land in recently-played and stats. Driving the player
//!   directly streams real audio that registers as nothing (proven
//!   live 2026-12-10: full tracks played paced, recently-played never
//!   moved, the device never appeared in Spotify's device list, and
//!   the web player played over the top because the account did not
//!   consider this session to be playing at all). The original
//!   removal was because Spirc overrides loads it did not
//!   issue; the fix is to never issue any: every load, pause and skip
//!   goes through Spirc, and the player is only observed.
//! - The queue is still ours. The runner's model (play the first
//!   track, feed the rest through `enqueue`) maps onto batch
//!   contexts: `play` loads the tracks it was given as one Spirc
//!   context, enqueued tracks wait in the playback queue, and when a
//!   context ends the next batch loads as a fresh context. Spirc
//!   advances inside a context and reports every track; the batch
//!   boundary is the only seam, and it looks like any track change.
//! - Search is the one place the swap is lossy, and the loss is
//!   documented rather than papered over: librespot-core 0.8.0's
//!   spclient exposes NO catalog search endpoint (checked in the crate
//!   source), keymaster token requests are refused by Spotify for this
//!   session type (403 on every scope set, probed live), and Web API
//!   search with a desktop-client token is answered 429 from the first
//!   request (also probed live). What the session CAN do is resolve
//!   `spotify:search:<query>` contexts (context-resolve), which return
//!   track URIs, fleshed out with extended metadata. So track search
//!   works; artist and album search return a typed Unsupported error.
//!   Use the Web API backend if those categories matter.
//! - Override detection rides the cluster. Alongside Spirc, this
//!   backend listens to connect-state cluster updates itself: the
//!   active device, its name, and what is playing there. Playing
//!   on another device (displacement) or starting a non-queue
//!   track on this device therefore reaches the runner on its
//!   next 300ms tick with the track and device named, and the
//!   runner yields instead of fighting (the reload-over-him bug,
//!   live 2026-12-10 22:14). While yielded, the same cluster view
//!   tracks his pause/stop so the AFK clock runs from the stop.
//! - Private Session: Connect state does not expose it either, so
//!   `private_session` stays None (unknown) - same honesty rule as the
//!   Web API backend.
//! - Errors are librespot errors, never HTTP statuses, so the runner's
//!   401/429/403 policy simply never fires for this backend; build
//!   librespot runners with `refresher: None` (see `UnavailableRefresher`).

use crate::app_config::LibrespotSettings;
use crate::engine::{
    Album, Artist, Device, PlayRequest, PlaybackEngine, PlaybackState, SearchPage, SpotifyEngine,
    Track,
};
use crate::error::{EngineError, Result};
use crate::player::TokenRefresher;
use futures_util::StreamExt;
use librespot_connect::{ConnectConfig, LoadRequest, LoadRequestOptions, PlayingTrack, Spirc};
use librespot_core::dealer::protocol::Message;
use librespot_protocol::connect::ClusterUpdate;
use librespot_metadata::Metadata as _;
use librespot_core::authentication::Credentials;
use librespot_core::cache::Cache;
use librespot_core::config::{DeviceType, SessionConfig};
use librespot_core::session::Session;
use librespot_core::spotify_uri::SpotifyUri;
use librespot_oauth::OAuthClientBuilder;
use librespot_playback::audio_backend::{Sink, SinkResult};
use librespot_playback::config::{Bitrate, PlayerConfig};
use librespot_playback::convert::Converter;
use librespot_playback::decoder::AudioPacket;
use librespot_playback::mixer::{self, Mixer, MixerConfig};
use librespot_playback::player::{Player, PlayerEvent};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The silent sink, paced to wall clock.
///
/// The old sink was librespot's pipe backend writing PCM to
/// /dev/null. A pipe never blocks, so nothing paced decoding to
/// real time: the player raced through every track as fast as it
/// could decode, each song "ended" in a second or two, and the
/// session burned a 251-track playlist as a skip storm (proven live
/// 2026-12-10 21:03). Plays under 30 seconds do not count, so that
/// behaviour was worthless even before it looked broken.
///
/// This sink discards samples like the pipe did, but blocks in
/// `write` until the packet's playback deadline, exactly the way a
/// hardware sink blocks on its buffer. Position advances at
/// wall-clock rate, end-of-track fires at the track's duration,
/// and the machine stays silent on every platform with no audio
/// device involved.
#[derive(Default)]
pub struct PacedNullSink {
    /// When the audio written so far finishes playing.
    deadline: Option<Instant>,
}

impl PacedNullSink {
    fn packet_duration(packet: &AudioPacket) -> Duration {
        match packet {
            // Interleaved stereo f64 at librespot's fixed rate.
            AudioPacket::Samples(samples) => {
                let frames = (samples.len() / 2) as u64;
                Duration::from_micros(frames * 1_000_000 / 44_100)
            }
            // Raw passthrough is never enabled in this app; there is
            // no honest duration to pace by, so do not invent one.
            AudioPacket::Raw(_) => Duration::ZERO,
        }
    }
}

impl Sink for PacedNullSink {
    fn start(&mut self) -> SinkResult<()> {
        // Anchor on the first write after a start, so a pause or a
        // seek never leaves a stale deadline to burst through.
        self.deadline = None;
        Ok(())
    }

    fn stop(&mut self) -> SinkResult<()> {
        self.deadline = None;
        Ok(())
    }

    fn write(&mut self, packet: AudioPacket, _converter: &mut Converter) -> SinkResult<()> {
        let now = Instant::now();
        let base = match self.deadline {
            // A deadline far in the past means playback was paused
            // or stalled without a stop; re-anchor instead of
            // bursting to catch up.
            Some(d) if now.duration_since(d) > Duration::from_secs(1) => now,
            Some(d) => d.max(now),
            None => now,
        };
        let deadline = base + Self::packet_duration(&packet);
        self.deadline = Some(deadline);
        if deadline > now {
            std::thread::sleep(deadline - now);
        }
        Ok(())
    }
}

/// The scope list librespot's own OAuth requests (same as the probe).
const OAUTH_SCOPES: &[&str] = &[
    "app-remote-control",
    "playlist-modify",
    "playlist-modify-private",
    "playlist-modify-public",
    "playlist-read",
    "playlist-read-collaborative",
    "playlist-read-private",
    "streaming",
    "ugc-image-upload",
    "user-follow-modify",
    "user-follow-read",
    "user-library-modify",
    "user-library-read",
    "user-modify",
    "user-modify-playback-state",
    "user-modify-private",
    "user-personalized",
    "user-read-birthdate",
    "user-read-currently-playing",
    "user-read-email",
    "user-read-play-history",
    "user-read-playback-position",
    "user-read-playback-state",
    "user-read-private",
    "user-read-recently-played",
    "user-top-read",
];


/// Percent (0-100, the trait's unit) to librespot's u16 volume scale.
pub fn percent_to_u16(percent: u32) -> u16 {
    ((percent.min(100) as u32 * u16::MAX as u32 + 50) / 100) as u16
}

/// librespot's u16 volume scale back to percent.
pub fn u16_to_percent(volume: u16) -> u32 {
    ((volume as u32 * 100 + u16::MAX as u32 / 2) / u16::MAX as u32).min(100)
}

/// `spotify:track:<id>` -> `<id>`; None for other URI kinds / shapes.
pub fn track_id_from_uri(uri: &str) -> Option<String> {
    uri.strip_prefix("spotify:track:")
        .filter(|id| !id.is_empty() && !id.contains(':'))
        .map(str::to_string)
}

/// The playback queue: the backend's half of the runner's
/// feed-ahead model. Pure and unit-tested; the event task and the trait
/// methods share one instance behind a mutex.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TrackQueue {
    items: Vec<String>,
    index: Option<usize>,
}

impl TrackQueue {
    pub fn replace(&mut self, items: Vec<String>, start_index: usize) {
        self.index = if items.is_empty() {
            None
        } else {
            Some(start_index.min(items.len() - 1))
        };
        self.items = items;
    }

    pub fn push(&mut self, uri: String) {
        self.items.push(uri);
        if self.index.is_none() {
            self.index = Some(0);
        }
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.index = None;
    }

    pub fn current(&self) -> Option<&str> {
        self.index.and_then(|i| self.items.get(i)).map(String::as_str)
    }

    /// Move to the next item; returns the URI to load, or None when the
    /// queue is exhausted.
    pub fn advance(&mut self) -> Option<String> {
        let next = self.index? + 1;
        if next < self.items.len() {
            self.index = Some(next);
            Some(self.items[next].clone())
        } else {
            self.index = None;
            None
        }
    }

    /// Move to the previous item; returns the URI to load.
    pub fn back(&mut self) -> Option<String> {
        let idx = self.index?;
        if idx > 0 {
            self.index = Some(idx - 1);
            Some(self.items[idx - 1].clone())
        } else {
            None
        }
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

/// Playback snapshot fed by the player event task; `current_playback`
/// reads it. Mirrors what the player is actually doing, nothing more.
#[derive(Debug, Default)]
struct Shared {
    queue: TrackQueue,
    /// True when Spirc is playing a context URI we did not resolve to
    /// a local track list; the playback queue does not mirror it.
    context_mode: bool,
    /// Queue index where the current Spirc context started, and the
    /// exclusive index it covers up to. Enqueued tracks beyond
    /// `context_end` load as the next batch when the context ends.
    context_start: usize,
    context_end: usize,
    /// The last context ended with nothing queued behind it. An
    /// enqueue after that starts a fresh batch; an enqueue during
    /// playback just waits its turn.
    exhausted: bool,
    loaded_uri: Option<String>,
    is_playing: bool,
    position_ms: u64,
    volume_percent: u32,
    /// Latest connect-state cluster view: who holds the account's
    /// playback seat and what is playing there. Fed by the dealer
    /// listener, read by current_playback.
    cluster: Option<ClusterSnapshot>,
    /// A context we did not load is playing in our player (he
    /// remote-controlled this device). Its track endings must
    /// never load our next batch over him.
    foreign_context: bool,
    /// Last track that ended naturally, so a load that follows it
    /// is advancement, while a load with no ending before it is
    /// his skip.
    last_ended_uri: Option<String>,
    /// The loaded track was reached by skipping the previous one.
    skipped_to_current: bool,
}

/// One cluster update, distilled to what the runner needs.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ClusterSnapshot {
    pub active_device_id: String,
    pub device_name: Option<String>,
    pub track_uri: Option<String>,
    pub track_name: Option<String>,
    pub is_playing: bool,
    pub progress_ms: Option<u64>,
    pub timestamp_ms: Option<i64>,
}

/// Cluster view as a playback snapshot, when playback lives on a
/// device that is not ours. None when we hold the seat (the local
/// player snapshot is the truth then) or nobody does.
/// Displacement snapshot, unless our own player is actually
/// playing and the cluster claim is paused or stale. After an AFK
/// resume the cluster can keep naming his device with a paused
/// track stamped minutes ago while our load is already playing;
/// returning that stale claim forever froze the UI on Paused for
/// you while music played (live 2026-12-12). A fresh cluster claim
/// that he is playing elsewhere still wins: that is displacement.
pub fn displacement_playback(
    snap: &ClusterSnapshot,
    own_device_id: &str,
    local_playing: bool,
    wall_now_ms: i64,
) -> Option<PlaybackState> {
    let pb = cluster_playback(snap, own_device_id)?;
    if local_playing && !snap.is_playing {
        // A paused cluster claim never displaces our playing
        // player, however fresh. A playing claim always does,
        // however old its stamp: a long track sends no cluster
        // updates, so the stamp ages while he is still listening.
        let _ = wall_now_ms;
        return None;
    }
    Some(pb)
}

pub fn cluster_playback(snap: &ClusterSnapshot, own_device_id: &str) -> Option<PlaybackState> {
    if snap.active_device_id.is_empty() || snap.active_device_id == own_device_id {
        return None;
    }
    Some(PlaybackState {
        device_id: Some(snap.active_device_id.clone()),
        device_name: snap.device_name.clone(),
        is_playing: snap.is_playing,
        progress_ms: snap.progress_ms,
        track_id: snap.track_uri.as_deref().and_then(track_id_from_uri),
        track_uri: snap.track_uri.clone(),
        track_name: snap.track_name.clone(),
        context_uri: None,
        timestamp_ms: snap.timestamp_ms,
        private_session: None,
        skipped_to_current: false,
    })
}

pub struct LibrespotEngine {
    session: Session,
    player: Arc<Player>,
    mixer: Arc<dyn Mixer>,
    spirc: Arc<Spirc>,
    shared: Arc<Mutex<Shared>>,
    device_id: String,
    device_name: String,
}

fn backend_err<E: std::fmt::Display>(ctx: &str, e: E) -> EngineError {
    EngineError::Backend(format!("librespot {ctx}: {e}"))
}

impl LibrespotEngine {
    /// Connect using only cached credentials. Ok(None) when the cache
    /// has none (the caller then decides to run the OAuth login flow).
    /// Never prompts, never blocks on stdin.
    pub async fn connect_cached(settings: &LibrespotSettings) -> Result<Option<Self>> {
        let (cache, credentials) = Self::cache_and_credentials(settings)?;
        match credentials {
            Some(credentials) => Ok(Some(Self::build(settings, cache, credentials).await?)),
            None => Ok(None),
        }
    }

    /// Connect with cached credentials if present, otherwise run the
    /// librespot OAuth flow. The redirect carries a port, so the
    /// oauth helper listens on 127.0.0.1:8898 and the browser return
    /// finishes the sign-in by itself; nobody copies a link back.
    pub async fn connect(settings: &LibrespotSettings) -> Result<Self> {
        let (cache, credentials) = Self::cache_and_credentials(settings)?;
        let credentials = match credentials {
            Some(c) => c,
            None => Self::oauth_credentials().await?,
        };
        Self::build(settings, cache, credentials).await
    }

    fn cache_and_credentials(
        settings: &LibrespotSettings,
    ) -> Result<(Cache, Option<Credentials>)> {
        std::fs::create_dir_all(&settings.cache_dir)?;
        let cache = Cache::new(
            Some(&settings.cache_dir),
            Some(&settings.cache_dir),
            Some(&settings.cache_dir),
            None::<u64>,
        )
        .map_err(|e| backend_err("cache init", e))?;
        let credentials = cache.credentials();
        Ok((cache, credentials))
    }

    async fn oauth_credentials() -> Result<Credentials> {
        let client_id = SessionConfig::default().client_id;
        let token = tokio::task::spawn_blocking(move || {
            let client =
                OAuthClientBuilder::new(
                    &client_id,
                    "http://127.0.0.1:8898/login",
                    OAUTH_SCOPES.to_vec(),
                )
                .with_custom_message(
                    "<!doctype html><title>Spotifylarped</title>                     <body style=\"font-family:sans-serif;background:#111;color:#f6f6f0;                     display:flex;align-items:center;justify-content:center;height:100vh;margin:0\">                     <p>Done. You can close this tab.</p>",
                )
                .build()
                    .map_err(|e| e.to_string())?;
            client.get_access_token().map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| EngineError::Auth(format!("librespot oauth task: {e}")))?
        .map_err(EngineError::Auth)?;
        Ok(Credentials::with_access_token(token.access_token))
    }

    async fn build(
        settings: &LibrespotSettings,
        cache: Cache,
        credentials: Credentials,
    ) -> Result<Self> {
        let mut session_config = SessionConfig::default();
        // Never autoplay similar tracks when a batch context ends:
        // the queue is the runner's plan, nothing else plays.
        session_config.autoplay = Some(false);
        let session = Session::new(session_config, Some(cache));
        let device_id = session.device_id().to_string();

        // Player: softvol mixer + paced null sink (silent, but paced
        // to wall clock - see PacedNullSink), lowest bitrate - the
        // product keeps usage as low as it goes.
        let mixer_fn = mixer::find(Some("softvol"))
            .ok_or_else(|| EngineError::Backend("librespot softvol mixer not found".into()))?;
        let mixer_box = mixer_fn(MixerConfig::default())
            .map_err(|e| backend_err("mixer open", e))?;
        let soft_volume = mixer_box.get_soft_volume();
        let mixer: Arc<dyn Mixer> = Arc::from(mixer_box);

        let mut player_config = PlayerConfig::default();
        player_config.bitrate = Bitrate::Bitrate96;
        let player = Player::new(player_config, session.clone(), soft_volume, move || {
            Box::new(PacedNullSink::default())
        });

        let shared = Arc::new(Mutex::new(Shared {
            volume_percent: settings.initial_volume_percent,
            ..Shared::default()
        }));

        // Spirc connects the session itself (its dealer listeners
        // must be registered before connect) and owns the player
        // from here. Every load, pause and skip goes through it:
        // its connect-state updates are the only playback reporting
        // Spotify's servers see, so they are what makes plays count.
        // The device name is the honest one from settings; Spotify's
        // own apps will show it in the device picker.
        // Our own cluster listener, registered before Spirc
        // connects (dealer subscriptions must precede connect).
        // The dealer map holds a Vec of subscribers per URI, so
        // this coexists with Spirc's own cluster subscription.
        let cluster_updates = session
            .dealer()
            .listen_for("hm://connect-state/v1/cluster", Message::from_raw::<ClusterUpdate>)
            .map_err(|e| backend_err("cluster listener", e))?;
        let connect_config = ConnectConfig {
            name: settings.device_name.clone(),
            device_type: DeviceType::Computer,
            initial_volume: percent_to_u16(settings.initial_volume_percent),
            ..ConnectConfig::default()
        };
        let (spirc, spirc_task) = Spirc::new(
            connect_config,
            session.clone(),
            credentials,
            player.clone(),
            mixer.clone(),
        )
        .await
        .map_err(|e| backend_err("connect device init", e))?;
        let spirc = Arc::new(spirc);
        tokio::spawn(spirc_task);
        eprintln!(
            "player: librespot session connected, connect device {}",
            settings.device_name
        );
        Self::spawn_event_task(player.clone(), shared.clone(), spirc.clone());
        Self::spawn_cluster_task(
            cluster_updates,
            shared.clone(),
            session.clone(),
            device_id.clone(),
            settings.device_name.clone(),
        );

        Ok(Self {
            session,
            player,
            mixer,
            spirc,
            shared,
            device_id,
            device_name: settings.device_name.clone(),
        })
    }

    /// The event task: keeps the snapshot honest. Spirc advances
    /// inside a context by itself; this task only mirrors where the
    /// queue index landed and loads the next batch when a context
    /// ends with enqueued tracks waiting behind it. It never loads
    /// the player directly - a load Spirc did not issue is exactly
    /// what it overrides, and unreported playback does not count.
    fn spawn_event_task(player: Arc<Player>, shared: Arc<Mutex<Shared>>, spirc: Arc<Spirc>) {
        let mut events = player.get_player_event_channel();
        tokio::spawn(async move {
            while let Some(event) = events.recv().await {
                match event {
                    PlayerEvent::Loading { track_id, .. } => {
                        eprintln!("player: loading {}", uri_string(&track_id));
                        let mut sh = shared.lock().unwrap();
                        let uri = uri_string(&track_id);
                        // A load with no natural ending before it is
                        // a skip (his, from Spotify); a load after
                        // EndOfTrack is advancement.
                        sh.skipped_to_current = match &sh.loaded_uri {
                            Some(prev) => {
                                prev != &uri
                                    && sh.last_ended_uri.as_deref() != Some(prev.as_str())
                            }
                            None => false,
                        };
                        sh.loaded_uri = Some(uri.clone());
                        sh.position_ms = 0;
                        if !sh.context_mode {
                            // A track outside our queue means he
                            // remote-controlled this device: mark
                            // the context foreign so its endings
                            // never load our batch over him. Our
                            // own queue track clears the mark.
                            sh.foreign_context =
                                !sh.queue.items.iter().any(|item| item == &uri);
                            if sh.foreign_context {
                                eprintln!(
                                    "player: foreign track {uri} on our device, queue stands down"
                                );
                            }
                            sync_queue_index(&mut sh.queue, &uri);
                        }
                    }
                    PlayerEvent::Playing {
                        track_id,
                        position_ms,
                        ..
                    } => {
                        eprintln!(
                            "player: playing {} at {position_ms}ms",
                            uri_string(&track_id)
                        );
                        let mut sh = shared.lock().unwrap();
                        sh.loaded_uri = Some(uri_string(&track_id));
                        sh.is_playing = true;
                        sh.position_ms = position_ms as u64;
                        if !sh.context_mode {
                            let uri = uri_string(&track_id);
                            sync_queue_index(&mut sh.queue, &uri);
                        }
                    }
                    PlayerEvent::Paused {
                        track_id,
                        position_ms,
                        ..
                    } => {
                        eprintln!(
                            "player: paused {} at {position_ms}ms",
                            uri_string(&track_id)
                        );
                        let mut sh = shared.lock().unwrap();
                        sh.loaded_uri = Some(uri_string(&track_id));
                        sh.is_playing = false;
                        sh.position_ms = position_ms as u64;
                    }
                    PlayerEvent::PositionChanged { position_ms, .. } => {
                        shared.lock().unwrap().position_ms = position_ms as u64;
                    }
                    PlayerEvent::VolumeChanged { volume } => {
                        shared.lock().unwrap().volume_percent = u16_to_percent(volume);
                    }
                    PlayerEvent::EndOfTrack { track_id, .. }
                    | PlayerEvent::Unavailable { track_id, .. } => {
                        let ended = uri_string(&track_id);
                        eprintln!("player: ended or unavailable {ended}");
                        let batch = {
                            let mut sh = shared.lock().unwrap();
                            sh.is_playing = false;
                            sh.last_ended_uri = Some(ended.clone());
                            if sh.foreign_context {
                                // His context ended on our device.
                                // Loading our batch here would steal
                                // the seat back; the runner's yield
                                // and AFK clock decide resumption.
                                eprintln!(
                                    "player: foreign context track ended, not loading ours"
                                );
                                None
                            } else if sh.context_mode
                                || sh.loaded_uri.as_deref() != Some(ended.as_str())
                            {
                                // Spirc owns advancement inside a
                                // context; its next load arrives as
                                // Loading/Playing.
                                None
                            } else {
                                match boundary_action(
                                    sh.queue.len(),
                                    sh.context_end,
                                    sh.queue.index,
                                ) {
                                    Boundary::InsideContext => None,
                                    Boundary::LoadBatch(start) => {
                                        let tracks = sh.queue.items[start..].to_vec();
                                        sh.context_start = start;
                                        sh.context_end = sh.queue.len();
                                        sh.queue.index = Some(start);
                                        sh.exhausted = false;
                                        Some(tracks)
                                    }
                                    Boundary::Exhausted => {
                                        sh.exhausted = true;
                                        sh.loaded_uri = None;
                                        eprintln!(
                                            "player: queue exhausted, nothing loaded"
                                        );
                                        None
                                    }
                                }
                            }
                        };
                        if let Some(tracks) = batch {
                            eprintln!(
                                "player: context ended, loading next batch of {}",
                                tracks.len()
                            );
                            load_batch(&spirc, tracks, 0);
                        }
                    }
                    PlayerEvent::Stopped { .. } => {
                        eprintln!("player: stopped");
                        let mut sh = shared.lock().unwrap();
                        sh.is_playing = false;
                        sh.loaded_uri = None;
                    }
                    _ => {}
                }
            }
        });
    }

    /// The cluster task: keeps the account-wide view honest. Every
    /// update names the active device and its track; changes log
    /// one line (device, track, playing - never credentials). A
    /// missing track name is filled from extended metadata after
    /// the snapshot lands, so naming never delays the yield.
    fn spawn_cluster_task(
        mut updates: librespot_core::dealer::manager::BoxedStreamResult<ClusterUpdate>,
        shared: Arc<Mutex<Shared>>,
        session: Session,
        own_device_id: String,
        own_device_name: String,
    ) {
        tokio::spawn(async move {
            while let Some(update) = updates.next().await {
                let update = match update {
                    Ok(u) => u,
                    Err(e) => {
                        eprintln!("player: cluster update unreadable: {e}");
                        continue;
                    }
                };
                let Some(cluster) = update.cluster.into_option() else {
                    continue;
                };
                let active = cluster.active_device_id.clone();
                let device_name = cluster
                    .device
                    .get(&active)
                    .map(|info| info.name.clone())
                    .filter(|name| !name.is_empty())
                    .or_else(|| {
                        (active == own_device_id).then(|| own_device_name.clone())
                    });
                let player_state = &cluster.player_state;
                let track_uri = {
                    let uri = player_state.track.uri.clone();
                    (!uri.is_empty()).then_some(uri)
                };
                let track_name = player_state
                    .track
                    .metadata
                    .get("title")
                    .cloned()
                    .filter(|name| !name.is_empty());
                let snap = ClusterSnapshot {
                    active_device_id: active,
                    device_name,
                    track_uri,
                    track_name,
                    is_playing: player_state.is_playing && !player_state.is_paused,
                    progress_ms: u64::try_from(player_state.position_as_of_timestamp).ok(),
                    timestamp_ms: (cluster.server_timestamp_ms > 0)
                        .then_some(cluster.server_timestamp_ms)
                        .or_else(|| {
                            (player_state.timestamp > 0).then_some(player_state.timestamp)
                        }),
                };
                let changed = {
                    let mut sh = shared.lock().unwrap();
                    let changed = sh.cluster.as_ref().map(|old| {
                        (
                            old.active_device_id.clone(),
                            old.track_uri.clone(),
                            old.is_playing,
                        )
                    }) != Some((
                        snap.active_device_id.clone(),
                        snap.track_uri.clone(),
                        snap.is_playing,
                    ));
                    // Keep a name we already resolved for this track.
                    let mut snap = snap;
                    if snap.track_name.is_none() {
                        if let Some(old) = &sh.cluster {
                            if old.track_uri == snap.track_uri {
                                snap.track_name = old.track_name.clone();
                            }
                        }
                    }
                    sh.cluster = Some(snap.clone());
                    if changed {
                        eprintln!(
                            "player: cluster active={:?} device_name={:?} track={:?} playing={}",
                            snap.active_device_id, snap.device_name, snap.track_uri,
                            snap.is_playing
                        );
                    }
                    changed.then_some(snap)
                };
                if let Some(snap) = changed {
                    if snap.track_name.is_none() {
                        if let Some(uri) = snap.track_uri.clone() {
                            let shared = shared.clone();
                            let session = session.clone();
                            tokio::spawn(async move {
                                let Ok(parsed) = SpotifyUri::from_uri(&uri) else {
                                    return;
                                };
                                if let Ok(meta) =
                                    librespot_metadata::Track::get(&session, &parsed).await
                                {
                                    let mut sh = shared.lock().unwrap();
                                    if let Some(cur) = &mut sh.cluster {
                                        if cur.track_uri.as_deref() == Some(uri.as_str()) {
                                            cur.track_name = Some(meta.name);
                                        }
                                    }
                                }
                            });
                        }
                    }
                }
            }
            eprintln!("player: cluster listener ended");
        });
    }

    /// Stop playback and disconnect the Connect session. Call before
    /// dropping the engine at shutdown; nothing is left playing and
    /// the device leaves Spotify's device list.
    pub fn shutdown(&self) {
        let _ = self.spirc.shutdown();
        self.player.stop();
    }

    fn check_device(&self, device_id: Option<&str>) -> Result<()> {
        match device_id {
            None => Ok(()),
            Some(id) if id == self.device_id => Ok(()),
            Some(id) => Err(EngineError::Backend(format!(
                "librespot backend controls only its own device ({id} is not it)"
            ))),
        }
    }

    /// Load the queue slice starting at `start` as the next Spirc
    /// context and point the bookkeeping at it.
    fn load_from(&self, start: usize, position_ms: u64) {
        let tracks = {
            let mut sh = self.shared.lock().unwrap();
            sh.context_start = start;
            sh.context_end = sh.queue.len();
            sh.queue.index = Some(start);
            sh.exhausted = false;
            sh.queue.items[start..].to_vec()
        };
        load_batch(&self.spirc, tracks, position_ms);
    }

    /// Track search via context-resolve: `spotify:search:<query>`
    /// resolves to a context whose pages carry track URIs; each URI in
    /// the requested window is fleshed out with extended metadata.
    /// `total` is the number of tracks the context resolved to (the
    /// context's size), not a catalog-wide total - context-resolve
    /// does not publish one.
    async fn search_tracks_impl(
        &self,
        query: &str,
        limit: u32,
        offset: u32,
    ) -> Result<SearchPage<Track>> {
        let limit = crate::engine::clamp_limit(limit);
        if query.trim().is_empty() {
            return Ok(SearchPage::empty(limit, offset));
        }
        let encoded = query.split_whitespace().collect::<Vec<_>>().join("+");
        let context_uri = format!("spotify:search:{encoded}");
        let ctx = self
            .session
            .spclient()
            .get_context(&context_uri)
            .await
            .map_err(|e| backend_err("search context-resolve", e))?;
        let mut uris: Vec<String> = Vec::new();
        for page in &ctx.pages {
            for track in &page.tracks {
                if let Some(uri) = &track.uri {
                    uris.push(uri.clone());
                }
            }
        }
        let total = uris.len() as u32;
        let start = (offset as usize).min(uris.len());
        let end = ((offset + limit) as usize).min(uris.len());
        let window = uris[start..end].to_vec();

        // Extended metadata per track, fetched concurrently; a track
        // whose metadata cannot be fetched is dropped from the page
        // rather than faked.
        let mut set = tokio::task::JoinSet::new();
        for (idx, uri) in window.iter().enumerate() {
            let session = self.session.clone();
            let uri = uri.clone();
            set.spawn(async move {
                let parsed = SpotifyUri::from_uri(&uri).ok()?;
                let meta = librespot_metadata::Track::get(&session, &parsed)
                    .await
                    .ok()?;
                Some((idx, meta_to_track(&uri, &meta)))
            });
        }
        let mut items: Vec<(usize, Track)> = Vec::new();
        while let Some(joined) = set.join_next().await {
            if let Ok(Some(pair)) = joined {
                items.push(pair);
            }
        }
        items.sort_by_key(|(idx, _)| *idx);
        Ok(SearchPage {
            items: items.into_iter().map(|(_, t)| t).collect(),
            total,
            limit,
            offset,
        })
    }
}

/// The album cover out of extended metadata. The metadata carries
/// cover file ids, not URLs; Spotify's image CDN serves exactly those
/// ids (librespot-metadata builds the same URL shape for audio items),
/// so the URL is assembled from data the session actually returned.
/// Largest cover wins, matching the Web API's biggest-first order.
fn cover_url(images: &librespot_metadata::image::Images) -> Option<String> {
    images
        .iter()
        .max_by_key(|i| (i.width.max(0) as i64) * (i.height.max(0) as i64))
        .map(|i| format!("https://i.scdn.co/image/{id}", id = i.id))
}

/// Extended metadata (librespot-metadata) -> the engine's typed Track.
fn meta_to_track(uri: &str, meta: &librespot_metadata::Track) -> Track {
    Track {
        id: track_id_from_uri(uri).unwrap_or_else(|| uri.to_string()),
        name: meta.name.clone(),
        artists: meta.artists.iter().map(|a| a.name.clone()).collect(),
        album_name: if meta.album.name.is_empty() {
            None
        } else {
            Some(meta.album.name.clone())
        },
        duration_ms: meta.duration.max(0) as u64,
        explicit: meta.is_explicit,
        popularity: u32::try_from(meta.popularity).ok(),
        image_url: cover_url(&meta.album.covers)
            .or_else(|| cover_url(&meta.album.cover_group)),
        // Librespot metadata carries no preview clip; previews come
        // from the catalog side or not at all.
        preview_url: None,
    }
}

fn uri_string(uri: &SpotifyUri) -> String {
    uri.to_uri().unwrap_or_else(|_| uri.to_string())
}

/// Load tracks as one Spirc context, claiming the active seat
/// first. Load is ignored while the device is not active (fresh
/// start, or displaced by playback elsewhere); commands run in
/// order on Spirc's channel, so activate-then-load is safe.
fn load_batch(spirc: &Spirc, tracks: Vec<String>, position_ms: u64) {
    if tracks.is_empty() {
        return;
    }
    eprintln!(
        "player: load issued {} (+{} in context)",
        tracks[0],
        tracks.len() - 1
    );
    let _ = spirc.activate();
    let _ = spirc.load(LoadRequest::from_tracks(
        tracks,
        LoadRequestOptions {
            start_playing: true,
            seek_to: position_ms.min(u32::MAX as u64) as u32,
            ..LoadRequestOptions::default()
        },
    ));
}

/// Mirror the queue index onto the track the player actually
/// loaded. Duplicates are real (the same song can be picked twice),
/// so search forward from the current index first.
fn sync_queue_index(queue: &mut TrackQueue, uri: &str) {
    let current = queue.index.unwrap_or(0);
    if queue.items.get(current).map(String::as_str) == Some(uri) {
        queue.index = Some(current);
        return;
    }
    if let Some(offset) = queue.items[current..].iter().position(|u| u == uri) {
        queue.index = Some(current + offset);
        return;
    }
    if let Some(pos) = queue.items.iter().position(|u| u == uri) {
        queue.index = Some(pos);
    }
}

/// What a track ending means for the batch bookkeeping.
#[derive(Debug, PartialEq, Eq)]
enum Boundary {
    /// More tracks in the current Spirc context; it advances itself.
    InsideContext,
    /// The context ended and enqueued tracks wait at this index.
    LoadBatch(usize),
    /// The context ended and nothing is queued behind it.
    Exhausted,
}

fn boundary_action(queue_len: usize, context_end: usize, ended_index: Option<usize>) -> Boundary {
    match ended_index {
        Some(i) if i + 1 < context_end => Boundary::InsideContext,
        _ if context_end < queue_len => Boundary::LoadBatch(context_end),
        _ => Boundary::Exhausted,
    }
}

enum NextAction {
    InsideContext,
    LoadBatch(usize),
    Stop,
}

impl SpotifyEngine for LibrespotEngine {
    fn backend_name(&self) -> &str {
        "librespot"
    }

    async fn search_artists(
        &self,
        _query: &str,
        _limit: u32,
        _offset: u32,
    ) -> Result<SearchPage<Artist>> {
        Err(EngineError::Unsupported(
            "librespot backend: artist search does not exist on the session's private              channels (context-resolve returns tracks only); select the Web API backend              for artist search"
                .into(),
        ))
    }

    async fn search_tracks(
        &self,
        query: &str,
        limit: u32,
        offset: u32,
    ) -> Result<SearchPage<Track>> {
        self.search_tracks_impl(query, limit, offset).await
    }

    async fn artist_top_tracks(&self, _artist_id: &str, _market: &str) -> Result<Vec<Track>> {
        Err(EngineError::Unsupported(
            "librespot backend: artist top tracks do not exist on the session's private channels; select the Web API backend (or hybrid mode) for artist detail"
                .into(),
        ))
    }

    async fn album_tracks(
        &self,
        _album_id: &str,
        _limit: u32,
        _offset: u32,
    ) -> Result<SearchPage<Track>> {
        Err(EngineError::Unsupported(
            "librespot backend: album track lists do not exist on the session's private channels; select the Web API backend (or hybrid mode) for album detail"
                .into(),
        ))
    }

    async fn search_albums(
        &self,
        _query: &str,
        _limit: u32,
        _offset: u32,
    ) -> Result<SearchPage<Album>> {
        Err(EngineError::Unsupported(
            "librespot backend: album search does not exist on the session's private              channels (context-resolve returns tracks only); select the Web API backend              for album search"
                .into(),
        ))
    }
}

impl PlaybackEngine for LibrespotEngine {
    async fn devices(&self) -> Result<Vec<Device>> {
        let volume = self.shared.lock().unwrap().volume_percent;
        Ok(vec![Device {
            id: Some(self.device_id.clone()),
            name: self.device_name.clone(),
            device_type: "Computer".to_string(),
            is_active: true,
            is_restricted: false,
            volume_percent: Some(volume),
        }])
    }

    async fn transfer_playback(&self, device_id: &str, _force_play: bool) -> Result<()> {
        self.check_device(Some(device_id))?;
        // Become the account's active Connect device. Playback state
        // itself is loaded by play(); this just claims the seat.
        self.spirc
            .activate()
            .map_err(|e| backend_err("activate", e))?;
        Ok(())
    }

    async fn current_playback(&self) -> Result<Option<PlaybackState>> {
        let sh = self.shared.lock().unwrap();
        // Displacement first: if the cluster says playback lives
        // on his device, that is the account truth, whatever our
        // stopped player last held. This is what lets the runner
        // yield instantly and track his stop for the AFK clock.
        if let Some(snap) = &sh.cluster {
            let wall_now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            let local_playing = sh.is_playing && sh.loaded_uri.is_some();
            if let Some(pb) =
                displacement_playback(snap, &self.device_id, local_playing, wall_now_ms)
            {
                return Ok(Some(pb));
            }
        }
        Ok(match &sh.loaded_uri {
            None => None,
            Some(uri) => Some(PlaybackState {
                device_id: Some(self.device_id.clone()),
                device_name: Some(self.device_name.clone()),
                is_playing: sh.is_playing,
                progress_ms: Some(sh.position_ms),
                track_id: track_id_from_uri(uri),
                track_uri: Some(uri.clone()),
                track_name: sh
                    .cluster
                    .as_ref()
                    .filter(|snap| snap.track_uri.as_deref() == Some(uri.as_str()))
                    .and_then(|snap| snap.track_name.clone()),
                context_uri: None,
                timestamp_ms: None,
                // Connect state does not expose Private Session either.
                private_session: None,
                skipped_to_current: sh.skipped_to_current,
            }),
        })
    }

    async fn play(&self, request: &PlayRequest, device_id: Option<&str>) -> Result<()> {
        self.check_device(device_id)?;
        if let Some(uris) = &request.uris {
            if uris.is_empty() {
                return Ok(());
            }
            let start = request
                .offset_index
                .unwrap_or(0)
                .min(uris.len() - 1);
            {
                let mut sh = self.shared.lock().unwrap();
                sh.context_mode = false;
                sh.foreign_context = false;
                sh.skipped_to_current = false;
                sh.queue.replace(uris.clone(), start);
            }
            // The tracks we were handed are one Spirc context; the
            // runner's enqueues wait behind it as the next batch.
            self.load_from(start, request.position_ms);
            Ok(())
        } else if let Some(context_uri) = &request.context_uri {
            {
                let mut sh = self.shared.lock().unwrap();
                sh.context_mode = true;
                sh.exhausted = false;
                sh.queue.clear();
                sh.context_start = 0;
                sh.context_end = 0;
            }
            eprintln!("player: load issued context {context_uri}");
            let _ = self.spirc.activate();
            self.spirc
                .load(LoadRequest::from_context_uri(
                    context_uri.clone(),
                    LoadRequestOptions {
                        start_playing: true,
                        seek_to: request.position_ms.min(u32::MAX as u64) as u32,
                        playing_track: request
                            .offset_index
                            .map(|i| PlayingTrack::Index(i as u32)),
                        ..LoadRequestOptions::default()
                    },
                ))
                .map_err(|e| backend_err("load context", e))?;
            Ok(())
        } else {
            // Resume. Activate first: commands are ignored while the
            // device is not active (fresh start, or displaced by
            // playback elsewhere), and resuming is claiming the seat.
            let _ = self.spirc.activate();
            self.spirc.play().map_err(|e| backend_err("play", e))?;
            Ok(())
        }
    }

    async fn deactivate(&self) -> Result<()> {
        eprintln!("player: disconnect issued, giving up the active seat");
        // Disconnect pauses and marks the device inactive, so
        // Spotify stops naming it as the player. The session and
        // cluster listener stay up; the next load re-activates.
        self.spirc
            .disconnect(true)
            .map_err(|e| backend_err("disconnect", e))?;
        self.shared.lock().unwrap().is_playing = false;
        Ok(())
    }

    async fn pause(&self, device_id: Option<&str>) -> Result<()> {
        self.check_device(device_id)?;
        eprintln!("player: pause issued");
        // Through Spirc, so the paused state is what Spotify's
        // servers hold too. Ignored while inactive, which is fine:
        // inactive already means stopped.
        self.spirc.pause().map_err(|e| backend_err("pause", e))?;
        Ok(())
    }

    async fn next_track(&self, device_id: Option<&str>) -> Result<()> {
        self.check_device(device_id)?;
        let action = {
            let sh = self.shared.lock().unwrap();
            match sh.queue.index {
                Some(i) if i + 1 < sh.context_end => NextAction::InsideContext,
                Some(i) if i + 1 < sh.queue.len() => NextAction::LoadBatch(i + 1),
                _ => NextAction::Stop,
            }
        };
        match action {
            NextAction::InsideContext => {
                self.spirc.next().map_err(|e| backend_err("next", e))?;
            }
            NextAction::LoadBatch(start) => self.load_from(start, 0),
            NextAction::Stop => {
                let _ = self.spirc.pause();
            }
        }
        Ok(())
    }

    async fn previous_track(&self, device_id: Option<&str>) -> Result<()> {
        self.check_device(device_id)?;
        let (position_ms, index, context_start) = {
            let sh = self.shared.lock().unwrap();
            (sh.position_ms, sh.queue.index, sh.context_start)
        };
        if position_ms > 3_000 {
            self.spirc
                .set_position_ms(0)
                .map_err(|e| backend_err("seek", e))?;
            return Ok(());
        }
        match index {
            Some(i) if i > context_start => {
                self.spirc.prev().map_err(|e| backend_err("prev", e))?;
            }
            Some(i) if i > 0 => self.load_from(i - 1, 0),
            _ => {
                self.spirc
                    .set_position_ms(0)
                    .map_err(|e| backend_err("seek", e))?;
            }
        }
        Ok(())
    }

    async fn seek(&self, position_ms: u64, device_id: Option<&str>) -> Result<()> {
        self.check_device(device_id)?;
        self.spirc
            .set_position_ms(position_ms.min(u32::MAX as u64) as u32)
            .map_err(|e| backend_err("seek", e))?;
        Ok(())
    }

    async fn set_volume(&self, percent: u32, device_id: Option<&str>) -> Result<()> {
        self.check_device(device_id)?;
        // Spirc sets the mixer and reports the volume; set the mixer
        // directly too so the level is right even while inactive
        // (Spirc ignores commands then).
        self.mixer.set_volume(percent_to_u16(percent));
        let _ = self.spirc.set_volume(percent_to_u16(percent));
        self.shared.lock().unwrap().volume_percent = percent.min(100);
        Ok(())
    }

    async fn enqueue(&self, uri: &str, device_id: Option<&str>) -> Result<()> {
        self.check_device(device_id)?;
        eprintln!("player: enqueue {uri}");
        let batch_start = {
            let mut sh = self.shared.lock().unwrap();
            sh.queue.push(uri.to_string());
            // Enqueues during playback wait behind the current
            // context. Only an exhausted queue starts right away.
            if sh.exhausted
                && !sh.context_mode
                && !sh.foreign_context
                && sh.context_end < sh.queue.len()
            {
                Some(sh.context_end)
            } else {
                None
            }
        };
        if let Some(start) = batch_start {
            self.load_from(start, 0);
        }
        Ok(())
    }

    // set_access_token: deliberately not overridden. Librespot sessions
    // do not run on Web API access tokens; there is nothing to swap.
    // The trait default errors, and the runner's 401 path never fires
    // for this backend because its errors carry no HTTP status.
}

/// TokenRefresher for librespot runners: librespot credentials refresh
/// inside the session, there is no access-token refresh to hand the
/// runner. Exists so call sites can name a concrete refresher type;
/// the runner only calls it after a 401, which this backend never
/// produces.
pub struct UnavailableRefresher;

impl TokenRefresher for UnavailableRefresher {
    async fn refresh_access_token(&self) -> Result<String> {
        Err(EngineError::Auth(
            "librespot sessions do not use access-token refresh".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_mapping_round_trips() {
        assert_eq!(percent_to_u16(0), 0);
        assert_eq!(percent_to_u16(100), u16::MAX);
        assert_eq!(percent_to_u16(140), u16::MAX);
        assert_eq!(u16_to_percent(0), 0);
        assert_eq!(u16_to_percent(u16::MAX), 100);
        for p in [1u32, 25, 50, 99] {
            assert_eq!(u16_to_percent(percent_to_u16(p)), p);
        }
    }

    #[test]
    fn track_id_extraction() {
        assert_eq!(
            track_id_from_uri("spotify:track:4cOdK2wGLETKBW3PvgPWqT"),
            Some("4cOdK2wGLETKBW3PvgPWqT".to_string())
        );
        assert_eq!(track_id_from_uri("spotify:album:xyz"), None);
        assert_eq!(track_id_from_uri("spotify:track:"), None);
        assert_eq!(track_id_from_uri("not a uri"), None);
    }

    #[test]
    fn cluster_playback_names_displacement_only() {
        let snap = ClusterSnapshot {
            active_device_id: "phone".into(),
            device_name: Some("My phone".into()),
            track_uri: Some("spotify:track:his".into()),
            track_name: Some("His Song".into()),
            is_playing: true,
            progress_ms: Some(12_000),
            timestamp_ms: Some(1_700_000_000_000),
        };
        let pb = cluster_playback(&snap, "ours").expect("displaced");
        assert_eq!(pb.device_id.as_deref(), Some("phone"));
        assert_eq!(pb.device_name.as_deref(), Some("My phone"));
        assert_eq!(pb.track_name.as_deref(), Some("His Song"));
        assert!(pb.is_playing);
        // We hold the seat: local player snapshot is the truth.
        assert!(cluster_playback(&snap, "phone").is_none());
        // Nobody holds it: nothing to yield to.
        let idle = ClusterSnapshot::default();
        assert!(cluster_playback(&idle, "ours").is_none());
    }

    #[test]
    fn stale_paused_cluster_does_not_override_local_playing() {
        let wall = 1_700_000_000_000i64;
        let mut snap = ClusterSnapshot {
            active_device_id: "fedora".into(),
            device_name: Some("fedora".into()),
            track_uri: Some("spotify:track:sometimes".into()),
            track_name: Some("Sometimes".into()),
            is_playing: false,
            progress_ms: Some(1_114),
            timestamp_ms: Some(wall - 900_000),
        };
        // Our load is playing: local truth wins over the stale claim.
        assert!(displacement_playback(&snap, "ours", true, wall).is_none());
        // Not playing locally: the claim is the AFK evidence.
        assert!(displacement_playback(&snap, "ours", false, wall).is_some());
        // Fresh and playing elsewhere: real displacement wins even
        // while our player has not stopped yet.
        snap.is_playing = true;
        snap.timestamp_ms = Some(wall - 1_000);
        assert!(displacement_playback(&snap, "ours", true, wall).is_some());
        // Old-stamped playing claim still wins: a long track
        // sends no cluster updates while he is still listening,
        // so the stamp ages mid-song. Playing is playing.
        snap.timestamp_ms = Some(wall - 900_000);
        assert!(displacement_playback(&snap, "ours", true, wall).is_some());
    }

    #[test]
    fn queue_replace_push_and_exhaustion() {
        let mut q = TrackQueue::default();
        assert!(q.is_empty());
        assert_eq!(q.current(), None);
        q.replace(
            vec!["a".to_string(), "b".to_string(), "c".to_string()],
            0,
        );
        assert_eq!(q.current(), Some("a"));
        q.push("d".to_string());
        assert_eq!(q.len(), 4);
        assert_eq!(q.advance(), Some("b".to_string()));
        assert_eq!(q.advance(), Some("c".to_string()));
        assert_eq!(q.advance(), Some("d".to_string()));
        assert_eq!(q.advance(), None);
        assert_eq!(q.current(), None);
    }

    #[test]
    fn boundary_action_batches_only_at_context_end() {
        // Context covers 0..4, queue fed to 7: endings inside the
        // context are Spirc's business.
        assert_eq!(boundary_action(7, 4, Some(0)), Boundary::InsideContext);
        assert_eq!(boundary_action(7, 4, Some(2)), Boundary::InsideContext);
        // Last context track ends: next batch starts at 4.
        assert_eq!(boundary_action(7, 4, Some(3)), Boundary::LoadBatch(4));
        // Nothing queued behind the context: exhausted.
        assert_eq!(boundary_action(4, 4, Some(3)), Boundary::Exhausted);
        assert_eq!(boundary_action(0, 0, None), Boundary::Exhausted);
    }

    #[test]
    fn sync_queue_index_handles_duplicates_forward_first() {
        let mut q = TrackQueue::default();
        q.replace(
            vec!["a".into(), "b".into(), "a".into(), "c".into()],
            0,
        );
        sync_queue_index(&mut q, "b");
        assert_eq!(q.index, Some(1));
        // Second "a" is ahead of index 1; land there, not back at 0.
        sync_queue_index(&mut q, "a");
        assert_eq!(q.index, Some(2));
        sync_queue_index(&mut q, "c");
        assert_eq!(q.index, Some(3));
        // Unknown uri leaves the index alone.
        sync_queue_index(&mut q, "nope");
        assert_eq!(q.index, Some(3));
    }

    #[test]
    fn cover_url_picks_the_largest_cover() {
        use librespot_metadata::image::{Image, Images};
        let bytes: [u8; 20] = [0xab; 20];
        let img = |w: i32, h: i32| Image {
            id: librespot_core::FileId::from(&bytes[..]),
            size: Default::default(),
            width: w,
            height: h,
        };
        let images = Images(vec![img(64, 64), img(640, 640), img(300, 300)]);
        let url = cover_url(&images).expect("a cover");
        assert_eq!(
            url,
            format!(
                "https://i.scdn.co/image/{}",
                librespot_core::FileId::from(&bytes[..])
            )
        );
        assert_eq!(cover_url(&Images(Vec::new())), None);
    }

    #[test]
    fn queue_back_and_start_offset() {
        let mut q = TrackQueue::default();
        q.replace(
            vec!["a".to_string(), "b".to_string(), "c".to_string()],
            1,
        );
        assert_eq!(q.current(), Some("b"));
        assert_eq!(q.back(), Some("a".to_string()));
        assert_eq!(q.back(), None);
        assert_eq!(q.current(), Some("a"));
        // Start offset past the end clamps to the last item.
        q.replace(vec!["x".to_string(), "y".to_string()], 9);
        assert_eq!(q.current(), Some("y"));
        // Push onto an empty queue makes the item current.
        let mut q2 = TrackQueue::default();
        q2.push("only".to_string());
        assert_eq!(q2.current(), Some("only"));
    }

    #[test]
    fn paced_sink_advances_at_wall_clock_rate() {
        // Ten packets of 100 ms each (4410 stereo frames at 44.1 kHz)
        // must take about a second of wall time to write. The old
        // pipe sink returned instantly, which is the skip storm.
        let mut sink = PacedNullSink::default();
        let mut converter = Converter::new(None);
        sink.start().unwrap();
        let started = Instant::now();
        for _ in 0..10 {
            sink.write(AudioPacket::Samples(vec![0.0; 4410 * 2]), &mut converter)
                .unwrap();
        }
        let elapsed = started.elapsed();
        assert!(
            elapsed >= Duration::from_millis(900),
            "paced sink raced: 1s of audio written in {elapsed:?}"
        );
        assert!(
            elapsed < Duration::from_secs(2),
            "paced sink over-slept: 1s of audio took {elapsed:?}"
        );
        sink.stop().unwrap();
    }

    #[test]
    fn paced_sink_reanchors_after_stop() {
        // After a stop (pause/seek), the next write anchors fresh:
        // it paces its own packet, it does not burst or stall.
        let mut sink = PacedNullSink::default();
        let mut converter = Converter::new(None);
        sink.start().unwrap();
        sink.write(AudioPacket::Samples(vec![0.0; 4410 * 2]), &mut converter)
            .unwrap();
        sink.stop().unwrap();
        std::thread::sleep(Duration::from_millis(50));
        sink.start().unwrap();
        let started = Instant::now();
        sink.write(AudioPacket::Samples(vec![0.0; 4410 * 2]), &mut converter)
            .unwrap();
        let elapsed = started.elapsed();
        assert!(elapsed >= Duration::from_millis(90), "raced: {elapsed:?}");
        assert!(elapsed < Duration::from_millis(500), "stalled: {elapsed:?}");
    }
}
