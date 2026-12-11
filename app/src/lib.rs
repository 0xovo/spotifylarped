//! Spotifylarped engine.
//!
//! Layers:
//! - `config`: environment-only configuration.
//! - `auth`: Authorization Code + PKCE against Spotify accounts.
//! - `token_store`: OS-keyring token storage (refresh token never hits disk).
//! - `engine`: the `SpotifyEngine` catalog trait seam plus the
//!   `PlaybackEngine` Connect trait, with typed results for both.
//! - `rspotify_engine`: production backend on rspotify (pinned).
//! - `playback_engine`: Connect playback for that backend, via the raw
//!   client so HTTP status and Retry-After survive to the policy layer.
//! - `raw`: reqwest escape hatch + typed search over the DTO layer.
//! - `loopback`: 127.0.0.1 redirect listener for the login flow.
//! - `scheduler`: pacing plan, calendar, track selection
//!   and persistence under the harm-reduction caps.
//! - `scheduler::habits`: the generated listening-habits
//!   profile that drives the scheduler's rhythm, breaks, and weights.
//! - `player`: playback control - device handling, the
//!   401/429/403 policy choke point, and the session runner with the
//!   real-listening override (the engine always yields to the user).
//! - `app_config` + `librespot_engine`  the
//!   librespot backend behind the same seam - the app itself is the
//!   Connect device, no client ID - selected by config; the Web API
//!   backend above stays available by selection.
//! - `hybrid`  the default composition - librespot
//!   plays, the Web API picks artists/albums (the only place full
//!   catalog search exists). Default when a client ID is configured;
//!   without one the composition runs librespot-only and picking
//!   reports the typed CatalogSetupRequired error.
//!
//! - : first-run state for the wizard (client ID shape, catalog
//!   login state, playback login state) and the catalog test.
//!
//! Still to come: UI wiring (Tauri shell + screens, including the
//! BYO client ID setup wizard and the two independent login flows).

pub mod app_config;
pub mod auth;
pub mod config;
pub mod engine;
pub mod error;
pub mod hybrid;
pub mod history_fit;
pub mod import;
pub mod librespot_engine;
pub mod loopback;
pub mod playback_engine;
pub mod player;
pub mod raw;
pub mod rspotify_engine;
pub mod scheduler;
pub mod setup;
pub mod search;
pub mod token_store;

pub use app_config::{AppConfig, BackendKind, LibrespotSettings};
pub use hybrid::{build_hybrid_engine, HybridEngine, ProductionHybridEngine};
pub use config::Config;
pub use librespot_engine::LibrespotEngine;
pub use engine::{
    Album, Artist, Device, PlayRequest, PlaybackEngine, PlaybackState, SearchPage, SpotifyEngine,
    Track,
};
pub use error::{EngineError, Result};
pub use player::{
    AuthTokenRefresher, PlannedTrack, PlayerConfig, SessionState, TokenRefresher,
};
pub use raw::{RawResponse, RawSpotifyClient};
pub use history_fit::{fit_profile_from_history, history_stats, HistoryStats};
pub use import::{parse_streaming_history, ImportedListening};
pub use scheduler::{
    total_logged, HabitsProfile, ManualOffset, Plan, PlanStatus, SchedulerConfig, SchedulerStore,
};
pub use rspotify_engine::RspotifyEngine;
pub use token_store::{KeyringTokenStore, TokenSet, TokenStore};
