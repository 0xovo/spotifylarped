// Spotifylarped desktop shell. All the real work lives in the engine
// crate; this file is screens, state, and the session task.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use chrono::{Datelike, Timelike};
use serde::{Deserialize, Serialize};
use spotifylarped_engine::app_config::{AppConfig, BackendKind, LibrespotSettings};
use spotifylarped_engine::config::{resolve_state_dir, Config};
use spotifylarped_engine::engine::{normalize_spotify_id, PlaybackEngine, SpotifyEngine};
use spotifylarped_engine::error::EngineError;
use spotifylarped_engine::hybrid::build_hybrid_engine;
use spotifylarped_engine::librespot_engine::{LibrespotEngine, UnavailableRefresher};
use spotifylarped_engine::player::{
    playlist_from_tracks, AuthTokenRefresher, InterruptReason, PlayerConfig, SessionRunner,
    SessionState, TokenRefresher,
};
use spotifylarped_engine::scheduler::selection::{Pick, VecLibrary};
use spotifylarped_engine::history_fit::{fit_profile_from_history, history_stats};
use spotifylarped_engine::import::{parse_streaming_history, ImportedListening};
use spotifylarped_engine::scheduler::{
    active_window, compute_plan, total_logged, ManualOffset, PlanStatus, PlayRecord, Rng,
    SchedulerConfig, SchedulerStore, RECOMMENDED_DAILY_LIMIT,
};
use spotifylarped_engine::setup::{
    client_id_shape_ok, playback_login_state, run_catalog_test, setup_status,
    begin_login, CatalogState, CatalogTest, ClientIdState, PendingLogin, PlaybackLoginState,
};
use spotifylarped_engine::token_store::{KeyringTokenStore, TokenStore};
use spotifylarped_engine::ProductionHybridEngine;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

mod preview;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, State};

// ---------- settings (the app layer's own state, one JSON file) ----------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PickDto {
    pub kind: String, // artist | track | album
    pub id: String,
    pub name: String,
    pub subtitle: String,
    #[serde(default)]
    pub image_url: Option<String>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
    /// Preview clip URL when the search result carried one, so a
    /// picked track can play its sample without resolving it again.
    #[serde(default)]
    pub preview_url: Option<String>,
    /// Real first artist for track picks, so artist-share grouping
    /// groups by artist, not by the "Artist - Album" subtitle.
    #[serde(default)]
    pub artist: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GuiSettings {
    pub client_id: Option<String>,
    pub target_minutes: u64,
    pub window_start_minute: u32,
    pub window_minutes: u32,
    pub jitter_minutes: u32,
    pub library_mix_ratio: f64,
    pub theme: String,
    pub device_name: String,
    pub volume_percent: u32,
    pub afk_delay_secs: u64,
    pub market: String,
    pub habits_seed: u64,
    pub setup_complete: bool,
    pub picks: Vec<PickDto>,
    /// Minutes listened outside the app this window, typed in by hand.
    /// Stamped with the window year it was entered for; the plan math
    /// ignores it once the window rolls.
    #[serde(default)]
    pub already_listened_minutes: u64,
    #[serde(default)]
    pub already_listened_year: i32,
    /// Minutes from a Spotify data export, once he imports one. Wins
    /// over the hand-typed figure when both exist.
    #[serde(default)]
    pub listening_import: Option<ImportedListening>,
    /// Resolved preview clip URLs by track id, so repeat taps in
    /// Picks are instant. A null value is a remembered miss: neither
    /// Spotify nor iTunes had a clip for that track.
    #[serde(default)]
    pub preview_cache: HashMap<String, Option<String>>,
    /// Spotify refused the top-tracks endpoint for this app once
    /// (Development tier answers 403). Remembered so
    /// artist expansion goes straight to albums on every later
    /// flip instead of paying a refused round trip per artist.
    #[serde(default)]
    pub top_tracks_refused: bool,
    /// Last track seen playing, ours or his. The player card shows
    /// it when nothing is playing instead of vanishing, and it
    /// survives a restart.
    #[serde(default)]
    pub last_played: Option<LastPlayed>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LastPlayed {
    pub track_name: String,
    pub artist: Option<String>,
    pub image: Option<String>,
    pub duration_ms: Option<u64>,
}

impl Default for GuiSettings {
    fn default() -> Self {
        Self {
            client_id: None,
            target_minutes: 100_000,
            window_start_minute: 20 * 60,
            window_minutes: 480,
            jitter_minutes: 50,
            library_mix_ratio: 0.25,
            theme: "dark".into(),
            device_name: "Spotifylarped".into(),
            volume_percent: 25,
            afk_delay_secs: 900,
            market: "US".into(),
            habits_seed: 0x5eed_ca1e,
            setup_complete: false,
            picks: Vec::new(),
            already_listened_minutes: 0,
            already_listened_year: 0,
            listening_import: None,
            preview_cache: HashMap::new(),
            top_tracks_refused: false,
        last_played: None,
        }
    }
}

impl GuiSettings {
    fn load(state_dir: &std::path::Path) -> Self {
        let path = state_dir.join("app_state.json");
        match std::fs::read_to_string(&path) {
            Ok(body) => match serde_json::from_str::<GuiSettings>(&body) {
                Ok(mut settings) => {
                    // Migrate stored pick ids to bare base62: older
                    // state carries spotify:album:<id> URIs, which
                    // the Web API rejects with 400.
                    for pick in &mut settings.picks {
                        pick.id = normalize_spotify_id(&pick.id);
                    }
                    settings
                }
                Err(e) => {
                    // One bad field must not wipe picks, sign-in, and
                    // target. Keep the corrupt file for recovery and
                    // say so in the log.
                    eprintln!("settings: app_state.json unreadable ({e}), backing it up");
                    let backup = state_dir.join("app_state.json.corrupt");
                    let _ = std::fs::rename(&path, &backup);
                    GuiSettings::default()
                }
            },
            Err(_) => GuiSettings::default(),
        }
    }

    fn save(&self, state_dir: &std::path::Path) -> Result<(), String> {
        std::fs::create_dir_all(state_dir).map_err(|e| e.to_string())?;
        let path = state_dir.join("app_state.json");
        let body = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        // Atomic: a crash mid-write must not truncate the only copy.
        let tmp = state_dir.join("app_state.json.tmp");
        std::fs::write(&tmp, body).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &path).map_err(|e| e.to_string())
    }
}

// ---------- backend state ----------

/// Expanded artist/album picks by "kind:id:market" with fetch time,
/// so a repeat flip skips the network entirely.
type ExpansionCache =
    Mutex<HashMap<String, (std::time::Instant, Vec<spotifylarped_engine::Track>)>>;

pub struct Backend {
    state_dir: PathBuf,
    settings: Mutex<GuiSettings>,
    store: Arc<dyn TokenStore>,
    engine: tokio::sync::Mutex<Option<Arc<ProductionHybridEngine>>>,
    pending_login: tokio::sync::Mutex<Option<Arc<PendingLogin>>>,
    login_child: Mutex<Option<LoginChild>>,
    scheduler: Mutex<SchedulerStore>,
    session: Mutex<SessionDto>,
    session_cancel: Arc<AtomicBool>,
    /// Session generation. Every flip on mints a new one; a session
    /// loop whose generation is stale exits silently without pausing
    /// or emitting, so flip off then quickly on cannot let the old
    /// loop kill or overwrite the new session.
    session_gen: Arc<AtomicU64>,
    /// Set by the Start anyway button: the session loop takes over
    /// now instead of waiting out the AFK delay.
    force_start: Arc<AtomicBool>,
    expansion_cache: Arc<ExpansionCache>,
    preview_player: preview::PreviewPlayer,
}

struct LoginChild {
    child: Child,
    url: Arc<Mutex<Option<String>>>,
    ok: Arc<AtomicBool>,
    err: Arc<Mutex<Option<String>>>,
}

impl Backend {
    fn settings(&self) -> GuiSettings {
        self.settings.lock().unwrap().clone()
    }

    fn update_settings<F: FnOnce(&mut GuiSettings)>(&self, f: F) -> Result<(), String> {
        // Mutate a clone, save it, then swap: a failed save must not
        // change live state and then persist on the next success.
        let mut guard = self.settings.lock().unwrap();
        let mut next = guard.clone();
        f(&mut next);
        next.save(&self.state_dir)?;
        *guard = next;
        Ok(())
    }

    fn app_config(&self) -> AppConfig {
        let s = self.settings();
        // Keep a malformed ID visible as malformed instead of
        // filtering it into "missing": setup status, the mode row,
        // and the sign-in row must tell the same story.
        let webapi = s
            .client_id
            .as_deref()
            .filter(|id| !id.trim().is_empty())
            .map(|id| Config {
                client_id: id.to_string(),
                redirect_port: 8973,
                state_dir: self.state_dir.clone(),
            });
        let backend = if webapi.is_some() {
            BackendKind::Hybrid
        } else {
            BackendKind::Librespot
        };
        AppConfig {
            backend,
            state_dir: self.state_dir.clone(),
            webapi,
            librespot: LibrespotSettings {
                cache_dir: self.state_dir.join("librespot-cache"),
                device_name: s.device_name.clone(),
                initial_volume_percent: s.volume_percent,
                sink_target: "/dev/null".into(),
            },
        }
    }

    fn scheduler_config(&self) -> SchedulerConfig {
        let s = self.settings();
        let profile = self.scheduler.lock().unwrap().state.habits_profile.clone();
        SchedulerConfig {
            window_start_minute: s.window_start_minute,
            window_minutes: s.window_minutes,
            jitter_minutes: s.jitter_minutes,
            library_mix_ratio: s.library_mix_ratio,
            seed: s.habits_seed,
            profile,
        }
    }

    async fn ensure_engine(&self) -> Result<Arc<ProductionHybridEngine>, String> {
        let mut guard = self.engine.lock().await;
        if let Some(e) = &*guard {
            return Ok(e.clone());
        }
        let app = self.app_config();
        let engine = build_hybrid_engine(&app, self.store.clone())
            .await
            .map_err(|e| match e {
                EngineError::Auth(_) => {
                    "playback is not signed in yet".to_string()
                }
                other => other.to_string(),
            })?;
        if self.settings().top_tracks_refused {
            engine.set_top_tracks_refused(true);
        }
        let arc = Arc::new(engine);
        *guard = Some(arc.clone());
        Ok(arc)
    }

    /// The logged figure everything agrees on: the import when there
    /// is one for this window, else the hand-typed figure, plus the
    /// app's own plays (only the post-export ones, with an import).
    fn total_logged(&self) -> u64 {
        let s = self.settings();
        let store = self.scheduler.lock().unwrap();
        let now = chrono::Local::now();
        let offset = now.offset().local_minus_utc() as i64;
        total_logged(
            &store.state.records,
            now.date_naive(),
            s.listening_import.as_ref(),
            Some(&ManualOffset {
                minutes: s.already_listened_minutes,
                window_year: s.already_listened_year,
            }),
            offset,
        )
    }

    /// Where the logged figure mainly comes from, for the Settings line.
    fn logged_source(&self) -> &'static str {
        let s = self.settings();
        let today = chrono::Local::now().date_naive();
        let window_year = active_window(today).0.year();
        if s.listening_import
            .as_ref()
            .map_or(false, |i| i.window_year == window_year)
        {
            "import"
        } else if s.already_listened_minutes > 0 && s.already_listened_year == window_year {
            "manual"
        } else {
            "app"
        }
    }

    fn minutes_today(&self) -> u32 {
        let store = self.scheduler.lock().unwrap();
        let today = chrono::Local::now().date_naive();
        (store
            .state
            .records
            .iter()
            .filter(|r| r.date == today)
            .map(|r| r.credited_seconds())
            .sum::<u64>()
            / 60) as u32
    }
}

// ---------- DTOs ----------

#[derive(Debug, Clone, Serialize)]
pub struct SetupDto {
    pub client_id: String,
    pub catalog: String,
    pub playback: String,
    pub setup_complete: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct TestDto {
    pub passed: bool,
    pub sample_artist: Option<String>,
    pub total: Option<u32>,
    pub reason: Option<String>,
    /// A catalog login is in flight: this is a progress note, not a verdict.
    pub in_flight: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionDto {
    pub on: bool,
    /// off | starting | playing | paused | waiting | halted.
    /// Green is only "playing": a track observed actually playing.
    pub state: String,
    pub label: String,
    pub detail: String,
    pub track_name: Option<String>,
    #[serde(default)]
    pub now_artist: Option<String>,
    #[serde(default)]
    pub now_image: Option<String>,
    #[serde(default)]
    pub now_progress_ms: Option<u64>,
    #[serde(default)]
    pub now_duration_ms: Option<u64>,
    #[serde(default)]
    pub now_device: Option<String>,
    /// Last played track, filled by get_session from settings so
    /// the player card still shows it on the Switch page.
    #[serde(default)]
    pub last_track_name: Option<String>,
    #[serde(default)]
    pub last_artist: Option<String>,
    #[serde(default)]
    pub last_image: Option<String>,
    #[serde(default)]
    pub last_duration_ms: Option<u64>,
    pub minutes_today: u32,
    pub cap_minutes: u32,
}

impl Default for SessionDto {
    fn default() -> Self {
        Self {
            on: false,
            state: "off".into(),
            label: "Off".into(),
            detail: "Flip on when you go to bed or step away.".into(),
            track_name: None,
            now_artist: None,
            now_image: None,
            now_progress_ms: None,
            now_duration_ms: None,
            now_device: None,
            last_track_name: None,
            last_artist: None,
            last_image: None,
            last_duration_ms: None,
            minutes_today: 0,
            cap_minutes: 240,
        }
    }
}

// ---------- setup + auth commands ----------

#[tauri::command]
fn get_setup_status(state: State<'_, Backend>) -> SetupDto {
    let app = state.app_config();
    let status = setup_status(&app, state.store.as_ref());
    SetupDto {
        client_id: match status.client_id {
            ClientIdState::Missing => "missing",
            ClientIdState::Malformed => "malformed",
            ClientIdState::Present => "present",
        }
        .into(),
        catalog: match status.catalog {
            CatalogState::NotConfigured => "not_configured",
            CatalogState::LoginNeeded => "login_needed",
            CatalogState::Ready => "ready",
            CatalogState::Error => "error",
        }
        .into(),
        playback: match status.playback {
            PlaybackLoginState::SignedIn => "signed_in",
            PlaybackLoginState::SignedOut => "signed_out",
        }
        .into(),
        setup_complete: state.settings().setup_complete,
    }
}

#[tauri::command]
async fn save_client_id(
    state: State<'_, Backend>,
    client_id: String,
) -> Result<SetupDto, String> {
    let id = client_id.trim().to_string();
    if !client_id_shape_ok(&id) {
        return Err(
            "That does not look like a client ID. It is 32 characters, letters and numbers only."
                .into(),
        );
    }
    let changed = state.settings().client_id.as_deref() != Some(id.as_str());
    state.update_settings(|s| s.client_id = Some(id))?;
    if changed {
        // A token issued under the old ID cannot refresh against the
        // new one; keeping it reads Connected and fails later.
        let _ = state.store.clear();
        *state.engine.lock().await = None;
    }
    Ok(get_setup_status(state))
}

#[tauri::command]
async fn skip_client_id(state: State<'_, Backend>) -> Result<SetupDto, String> {
    state.update_settings(|s| s.client_id = None)?;
    let _ = state.store.clear();
    *state.engine.lock().await = None;
    Ok(get_setup_status(state))
}

#[tauri::command]
async fn catalog_login_begin(state: State<'_, Backend>) -> Result<String, String> {
    let app = state.app_config();
    let cfg = app
        .webapi
        .clone()
        .ok_or("add your client ID first".to_string())?;
    let pending = begin_login(&cfg).map_err(|e| e.to_string())?;
    let url = pending.authorize_url.clone();
    *state.pending_login.lock().await = Some(Arc::new(pending));
    eprintln!("catalog-login: begin, sign-in link handed to the frontend");
    Ok(url)
}

/// Shared tail of the two ways a catalog login can land: the browser
/// coming back to the loopback listener, or the user pasting the address
/// from the browser tab. Either way the login is exchanged, saved, and
/// only then tested, so a test verdict never describes a login that did
/// not finish.
async fn complete_catalog_login(
    state: &Backend,
    pasted: Option<&str>,
) -> Result<TestDto, String> {
    let app = state.app_config();
    let cfg = app
        .webapi
        .clone()
        .ok_or("add your client ID first".to_string())?;
    let pending = state
        .pending_login
        .lock()
        .await
        .clone()
        .ok_or("no sign-in in flight, start one first".to_string())?;
    let landed = match pasted {
        Some(text) => {
            pending
                .submit_redirect(&cfg, state.store.clone(), text)
                .await
        }
        None => pending.finish(&cfg, state.store.clone()).await,
    };
    {
        let mut slot = state.pending_login.lock().await;
        if slot.as_ref().map(|p| Arc::ptr_eq(p, &pending)).unwrap_or(false) {
            *slot = None;
        }
    }
    landed.map_err(|e| {
        eprintln!("catalog-login: sign-in stage failed: {e}");
        e.to_string()
    })?;
    // The cached engine may have been built without a catalog side;
    // drop it so the next search sees the login that just landed.
    *state.engine.lock().await = None;
    Ok(test_dto(run_catalog_test(&cfg, state.store.as_ref()).await))
}

#[tauri::command]
async fn catalog_login_finish(state: State<'_, Backend>) -> Result<TestDto, String> {
    complete_catalog_login(&state, None).await
}

#[tauri::command]
async fn catalog_login_submit(
    state: State<'_, Backend>,
    pasted: String,
) -> Result<TestDto, String> {
    eprintln!("catalog-login: pasted address submitted from the app");
    let result = complete_catalog_login(&state, Some(&pasted)).await;
    match &result {
        Ok(dto) if dto.passed => {
            eprintln!("catalog-login: pasted sign-in outcome: test passed")
        }
        Ok(dto) => eprintln!(
            "catalog-login: pasted sign-in outcome: test failed: {}",
            dto.reason.as_deref().unwrap_or("no reason given")
        ),
        Err(e) => eprintln!("catalog-login: pasted sign-in outcome: {e}"),
    }
    result
}

#[tauri::command]
async fn catalog_test(state: State<'_, Backend>) -> Result<TestDto, String> {
    if state.pending_login.lock().await.is_some() {
        return Ok(TestDto {
            passed: false,
            sample_artist: None,
            total: None,
            reason: Some("sign-in still in progress".into()),
            in_flight: true,
        });
    }
    let app = state.app_config();
    let cfg = app
        .webapi
        .clone()
        .ok_or("add your client ID first".to_string())?;
    Ok(test_dto(run_catalog_test(&cfg, state.store.as_ref()).await))
}

fn test_dto(test: CatalogTest) -> TestDto {
    match test {
        CatalogTest::Passed {
            sample_artist,
            total,
        } => TestDto {
            passed: true,
            sample_artist: Some(sample_artist),
            total: Some(total),
            reason: None,
            in_flight: false,
        },
        CatalogTest::Failed { reason } => TestDto {
            passed: false,
            sample_artist: None,
            total: None,
            reason: Some(reason),
            in_flight: false,
        },
    }
}

// Ask the desktop portal to open the link. That is the route the
// desktop's own apps use, and from a background service like this one
// it is the route that actually lands in the browser the user already
// has open. The plain hand-off below (xdg-open and friends) also
// reports success from here, but the running flatpak browser quietly
// drops the tab when the ask comes from a service; from a normal app
// window the same ask works. Proven on this machine both ways, so the
// portal leads and the old chain stays as the fallback. Callers still
// never treat Ok as proof the tab is visible; the wizard keeps its
// recovery actions on screen either way.
#[cfg(target_os = "linux")]
fn portal_open(url: &str) -> bool {
    let conn = match zbus::blocking::Connection::session() {
        Ok(c) => c,
        Err(_) => return false,
    };
    let options: std::collections::HashMap<&str, zbus::zvariant::Value> =
        std::collections::HashMap::new();
    conn.call_method(
        Some("org.freedesktop.portal.Desktop"),
        "/org/freedesktop/portal/desktop",
        Some("org.freedesktop.portal.OpenURI"),
        "OpenURI",
        &("", url, options),
    )
    .is_ok()
}

#[cfg(not(target_os = "linux"))]
fn portal_open(_url: &str) -> bool { false }

#[tauri::command]
fn open_url(url: String) -> Result<(), String> {
    if portal_open(&url) {
        return Ok(());
    }
    if open::that_detached(&url).is_ok() || open::that_detached(&url).is_ok() {
        return Ok(());
    }
    let spawn_route = |program: &str, extra: &[&str]| -> bool {
        let mut cmd = std::process::Command::new(program);
        cmd.args(extra)
            .arg(&url)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        match cmd.spawn() {
            Ok(mut child) => match child.try_wait() {
                Ok(Some(status)) => status.success(),
                Ok(None) => true,
                Err(_) => false,
            },
            Err(_) => false,
        }
    };
    if spawn_route("xdg-open", &[]) || spawn_route("gio", &["open"]) {
        return Ok(());
    }
    Err("could not open a browser".to_string())
}


// ---------- clipboard ----------
//
// The webview clipboard is denied on this origin, so copy buttons
// come here. wl-copy on Wayland, xclip or xsel on X11, pbcopy on
// macOS, clip on Windows. The app may run as a background service
// without display variables, so the Wayland socket is discovered in
// the runtime dir when the environment does not name one.
#[tauri::command]
fn copy_text(text: String) -> Result<(), String> {
    let mut attempts: Vec<(String, Vec<String>, Vec<(String, String)>)> = Vec::new();
    #[cfg(target_os = "linux")]
    {
        let mut env: Vec<(String, String)> = Vec::new();
        if std::env::var_os("WAYLAND_DISPLAY").is_none() {
            if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR") {
                if let Ok(entries) = std::fs::read_dir(&runtime) {
                    for entry in entries.flatten() {
                        let name = entry.file_name().to_string_lossy().into_owned();
                        if name.starts_with("wayland-") && !name.ends_with(".lock") {
                            env.push(("WAYLAND_DISPLAY".into(), name));
                            break;
                        }
                    }
                }
            }
        }
        attempts.push(("wl-copy".into(), vec![], env));
        attempts.push((
            "xclip".into(),
            vec!["-selection".into(), "clipboard".into()],
            vec![],
        ));
        attempts.push((
            "xsel".into(),
            vec!["--clipboard".into(), "--input".into()],
            vec![],
        ));
    }
    #[cfg(target_os = "macos")]
    attempts.push(("pbcopy".into(), vec![], vec![]));
    #[cfg(target_os = "windows")]
    attempts.push(("clip".into(), vec![], vec![]));

    let mut last_err = "no clipboard tool found".to_string();
    for (prog, args, env) in attempts {
        let mut cmd = Command::new(&prog);
        cmd.args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        for (k, v) in env {
            cmd.env(k, v);
        }
        match cmd.spawn() {
            Ok(mut child) => {
                if let Some(mut stdin) = child.stdin.take() {
                    let _ = stdin.write_all(text.as_bytes());
                }
                match child.wait() {
                    Ok(status) if status.success() => return Ok(()),
                    Ok(status) => last_err = format!("{prog} exited with {status}"),
                    Err(e) => last_err = e.to_string(),
                }
            }
            Err(e) => last_err = e.to_string(),
        }
    }
    Err(last_err)
}

#[tauri::command]
fn complete_setup(state: State<'_, Backend>) -> Result<(), String> {
    state.update_settings(|s| s.setup_complete = true)
}

// ---------- playback login (librespot OAuth, driven through a child) ----------
//
// The librespot OAuth flow prints an authorize URL and listens on
// 127.0.0.1:8898 for the browser return, so sign-in finishes by
// itself. The app runs itself with --librespot-login as a child with
// piped stdio and ferries the authorize URL to the screen. The paste
// fallback feeds the same listener, so there is one return path.

#[derive(Debug, Clone, Serialize)]
pub struct PlaybackLoginDto {
    pub state: String, // signed_in | waiting | working | failed
    pub url: Option<String>,
    pub error: Option<String>,
}

#[tauri::command]
async fn playback_login_start(state: State<'_, Backend>) -> Result<PlaybackLoginDto, String> {
    let app = state.app_config();
    if playback_login_state(&app.librespot) == PlaybackLoginState::SignedIn {
        state.ensure_engine().await?;
        return Ok(PlaybackLoginDto {
            state: "signed_in".into(),
            url: None,
            error: None,
        });
    }
    {
        let mut guard = state.login_child.lock().unwrap();
        if let Some(child) = &mut *guard {
            if login_child_terminal(child).is_none() {
                return Ok(PlaybackLoginDto {
                    state: "waiting".into(),
                    url: child.url.lock().unwrap().clone(),
                    error: None,
                });
            }
            // A finished or failed attempt must not block re-login
            // forever; only a restart used to clear this slot.
            *guard = None;
        }
    }
    let s = state.settings();
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut cmd = Command::new(exe);
    cmd.arg("--librespot-login")
        .env("SPOTIFYLARPED_STATE_DIR", &state.state_dir)
        .env(
            "SPOTIFYLARPED_LIBRESPOT_CACHE_DIR",
            state.state_dir.join("librespot-cache"),
        )
        .env("SPOTIFYLARPED_DEVICE_NAME", &s.device_name)
        .env(
            "SPOTIFYLARPED_INITIAL_VOLUME_PERCENT",
            s.volume_percent.to_string(),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    drop(child.stdin.take());
    let url_slot = Arc::new(Mutex::new(None::<String>));
    let ok_flag = Arc::new(AtomicBool::new(false));
    let err_slot = Arc::new(Mutex::new(None::<String>));

    for stream in ["stdout", "stderr"] {
        let reader: Box<dyn std::io::Read + Send> = match stream {
            "stdout" => Box::new(child.stdout.take().ok_or("no child stdout")?),
            _ => Box::new(child.stderr.take().ok_or("no child stderr")?),
        };
        let url_slot = url_slot.clone();
        let ok_flag = ok_flag.clone();
        let err_slot = err_slot.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(reader).lines() {
                let Ok(line) = line else { break };
                if line.contains("LARP_LOGIN_OK") {
                    ok_flag.store(true, Ordering::SeqCst);
                }
                if let Some(found) = line
                    .split_whitespace()
                    .find(|t| t.starts_with("https://accounts.spotify.com"))
                {
                    *url_slot.lock().unwrap() = Some(found.trim_matches('"').to_string());
                }
                let lower = line.to_lowercase();
                if lower.contains("login failed") || lower.contains("panicked") {
                    *err_slot.lock().unwrap() = Some(line.clone());
                }
            }
        });
    }

    *state.login_child.lock().unwrap() = Some(LoginChild {
        child,
        url: url_slot,
        ok: ok_flag,
        err: err_slot,
    });
    Ok(PlaybackLoginDto {
        state: "waiting".into(),
        url: None,
        error: None,
    })
}

/// Terminal state of a login child, if it reached one. Poll and
/// start both consult this so a finished attempt never lingers.
fn login_child_terminal(child: &mut LoginChild) -> Option<PlaybackLoginDto> {
    if child.ok.load(Ordering::SeqCst) {
        return Some(PlaybackLoginDto {
            state: "signed_in".into(),
            url: None,
            error: None,
        });
    }
    if let Some(err) = child.err.lock().unwrap().clone() {
        return Some(PlaybackLoginDto {
            state: "failed".into(),
            url: None,
            error: Some(err),
        });
    }
    if let Ok(Some(status)) = child.child.try_wait() {
        return Some(if status.success() {
            PlaybackLoginDto {
                state: "signed_in".into(),
                url: None,
                error: None,
            }
        } else {
            PlaybackLoginDto {
                state: "failed".into(),
                url: None,
                error: Some("the sign-in helper stopped before finishing".into()),
            }
        });
    }
    None
}

#[tauri::command]
fn playback_login_poll(state: State<'_, Backend>) -> PlaybackLoginDto {
    let mut guard = state.login_child.lock().unwrap();
    match &mut *guard {
        Some(child) => {
            if let Some(dto) = login_child_terminal(child) {
                *guard = None;
                return dto;
            }
            PlaybackLoginDto {
                state: "waiting".into(),
                url: child.url.lock().unwrap().clone(),
                error: None,
            }
        }
        None => PlaybackLoginDto {
            state: "signed_out".into(),
            url: None,
            error: None,
        },
    }
}

#[tauri::command]
async fn playback_login_submit(
    state: State<'_, Backend>,
    redirect_url: String,
) -> Result<PlaybackLoginDto, String> {
    {
        let guard = state.login_child.lock().unwrap();
        if guard.is_none() {
            return Err("no login in flight".into());
        }
    }
    // The fallback paste goes to the same loopback listener the
    // browser would have hit, code and all.
    let pasted = redirect_url.trim();
    let query = pasted.split('?').nth(1).unwrap_or("");
    if !query.contains("code=") {
        return Err("that address has no sign-in code in it".into());
    }
    let mut delivered = false;
    for _ in 0..20 {
        if let Ok(mut stream) =
            std::net::TcpStream::connect(("127.0.0.1", 8898))
        {
            let req = format!(
                "GET /login?{query} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
            );
            if stream.write_all(req.as_bytes()).is_ok() {
                delivered = true;
                break;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
    if !delivered {
        return Err("the sign-in listener is not answering".into());
    }
    // The child connects the session and caches credentials, then exits.
    for _ in 0..240 {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        let app = state.app_config();
        if playback_login_state(&app.librespot) == PlaybackLoginState::SignedIn {
            {
                let mut guard = state.login_child.lock().unwrap();
                if let Some(mut child) = guard.take() {
                    let _ = child.child.kill();
                    let _ = child.child.wait();
                }
            }
            state.ensure_engine().await?;
            return Ok(PlaybackLoginDto {
                state: "signed_in".into(),
                url: None,
                error: None,
            });
        }
        let failed = {
            let guard = state.login_child.lock().unwrap();
            guard
                .as_ref()
                .and_then(|c| c.err.lock().unwrap().clone())
        };
        if let Some(err) = failed {
            return Err(err);
        }
    }
    Err("login timed out, nothing came back from Spotify".into())
}

// ---------- search + picks ----------

#[derive(Debug, Clone, Serialize)]
pub struct SearchItemDto {
    pub kind: String,
    pub id: String,
    pub name: String,
    pub subtitle: String,
    pub image_url: Option<String>,
    pub duration_ms: Option<u64>,
    pub preview_url: Option<String>,
    pub artist: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SearchDto {
    pub locked: bool,
    pub message: Option<String>,
    pub items: Vec<SearchItemDto>,
}

#[tauri::command]
async fn search(
    state: State<'_, Backend>,
    kind: String,
    query: String,
) -> Result<SearchDto, String> {
    let engine = match state.ensure_engine().await {
        Ok(e) => e,
        Err(e) => {
            return Ok(SearchDto {
                locked: true,
                message: Some(e),
                items: vec![],
            })
        }
    };
    let q = query.trim();
    if q.is_empty() {
        return Ok(SearchDto {
            locked: false,
            message: None,
            items: vec![],
        });
    }
    let locked_dto = |msg: &str| SearchDto {
        locked: true,
        message: Some(msg.into()),
        items: vec![],
    };
    match kind.as_str() {
        "track" => match engine.search_tracks(q, 10, 0).await {
            Ok(page) => Ok(SearchDto {
                locked: false,
                message: None,
                items: page
                    .items
                    .iter()
                    .map(|t| SearchItemDto {
                        kind: "track".into(),
                        id: t.id.clone(),
                        name: t.name.clone(),
                        subtitle: match &t.album_name {
                            Some(a) => format!("{} - {}", t.artists.join(", "), a),
                            None => t.artists.join(", "),
                        },
                        image_url: t.image_url.clone(),
                        duration_ms: Some(t.duration_ms),
                        preview_url: t.preview_url.clone(),
                        artist: t.artists.first().cloned(),
                    })
                    .collect(),
            }),
            Err(e) => Err(e.to_string()),
        },
        "artist" => match engine.search_artists(q, 10, 0).await {
            Ok(page) => Ok(SearchDto {
                locked: false,
                message: None,
                items: page
                    .items
                    .iter()
                    .map(|a| SearchItemDto {
                        kind: "artist".into(),
                        id: a.id.clone(),
                        name: a.name.clone(),
                        subtitle: match a.followers {
                            Some(f) => format!("{f} followers"),
                            None => "Artist".into(),
                        },
                        image_url: a.image_url.clone(),
                        duration_ms: None,
                        preview_url: None,
                        artist: None,
                    })
                    .collect(),
            }),
            Err(EngineError::CatalogSetupRequired(_)) => Ok(locked_dto(
                "Artist and album search is locked. Track search still works. Add a Client ID in Settings to unlock full search.",
            )),
            Err(e) => Err(e.to_string()),
        },
        "album" => match engine.search_albums(q, 10, 0).await {
            Ok(page) => Ok(SearchDto {
                locked: false,
                message: None,
                items: page
                    .items
                    .iter()
                    .map(|a| SearchItemDto {
                        kind: "album".into(),
                        id: a.id.clone(),
                        name: a.name.clone(),
                        subtitle: match &a.release_date {
                            Some(d) => format!("{} - {}", a.artists.join(", "), &d[..4.min(d.len())]),
                            None => a.artists.join(", "),
                        },
                        image_url: a.image_url.clone(),
                        duration_ms: None,
                        preview_url: None,
                        artist: None,
                    })
                    .collect(),
            }),
            Err(EngineError::CatalogSetupRequired(_)) => Ok(locked_dto(
                "Artist and album search is locked. Track search still works. Add a Client ID in Settings to unlock full search.",
            )),
            Err(e) => Err(e.to_string()),
        },
        other => Err(format!("unknown search kind: {other}")),
    }
}

/// The picks contract, enforced where the data lands, not only in
/// the frontend: known kinds, non-empty ids, no duplicates, at most
/// five per kind. Legacy stored lists are cleaned on read so an
/// invisible or over-cap pick cannot hide in the state file forever.
fn sanitize_picks(picks: Vec<PickDto>) -> Vec<PickDto> {
    let mut out: Vec<PickDto> = Vec::new();
    for mut pick in picks {
        pick.id = normalize_spotify_id(&pick.id);
        if !matches!(pick.kind.as_str(), "artist" | "track" | "album") {
            continue;
        }
        if pick.id.trim().is_empty() {
            continue;
        }
        if out.iter().any(|p| p.kind == pick.kind && p.id == pick.id) {
            continue;
        }
        if out.iter().filter(|p| p.kind == pick.kind).count() >= 5 {
            continue;
        }
        out.push(pick);
    }
    out
}

#[tauri::command]
fn get_picks(state: State<'_, Backend>) -> Vec<PickDto> {
    let stored = state.settings().picks;
    let clean = sanitize_picks(stored.clone());
    if clean != stored {
        eprintln!(
            "picks: cleaned stored list {} -> {}",
            stored.len(),
            clean.len()
        );
        let _ = state.update_settings(|s| s.picks = clean.clone());
    }
    clean
}

#[tauri::command]
fn save_picks(state: State<'_, Backend>, picks: Vec<PickDto>) -> Result<(), String> {
    let clean = sanitize_picks(picks.clone());
    if clean.len() != picks.len() {
        return Err(
            "Picks must be five per kind at most, with no duplicates.".into(),
        );
    }
    // Save the sanitized list, not the raw input: ids land bare.
    state.update_settings(|s| s.picks = clean)
}

// ---------- track previews ----------
// Previews are public 30 second sample files. The webview plays them
// with a plain audio element; nothing here touches the listening
// engine, the user's Spotify account, or the play log. These two
// commands only remember which track resolved to which clip URL
// (a null entry is a remembered miss) so repeat taps are instant.

#[tauri::command]
fn get_preview_cache(state: State<'_, Backend>) -> HashMap<String, Option<String>> {
    state.settings().preview_cache
}

#[tauri::command]
fn cache_preview(
    state: State<'_, Backend>,
    track_id: String,
    url: Option<String>,
) -> Result<(), String> {
    state.update_settings(|s| {
        s.preview_cache.insert(track_id, url);
    })
}

/// Warm a preview clip into the on-disk cache. Download only, no
/// audio device is touched, so warming can never freeze anything.
#[tauri::command]
async fn preview_warm(state: State<'_, Backend>, track_id: String, url: String) -> Result<(), String> {
    preview::fetch_clip(&state.state_dir, &track_id, &url).await?;
    Ok(())
}

/// Play a preview natively. The webview never sees the audio: its
/// media pipeline froze the desktop twice. Returns clip length ms.
#[tauri::command]
async fn preview_play(
    state: State<'_, Backend>,
    track_id: String,
    url: String,
) -> Result<u64, String> {
    let generation = state.preview_player.gate.begin(&track_id);
    let bytes = preview::fetch_clip(&state.state_dir, &track_id, &url).await?;
    if !state.preview_player.gate.is_current(generation, &track_id) {
        return Err("superseded".into());
    }
    state.preview_player.play_bytes(bytes)
}

#[tauri::command]
fn preview_stop(state: State<'_, Backend>) {
    state.preview_player.stop();
}

// ---------- plan ----------

#[derive(Debug, Clone, Serialize)]
pub struct PlanDto {
    pub status: String,
    pub headline: String,
    pub body: String,
    pub target: u64,
    pub logged: u64,
    pub remaining: u64,
    pub per_day: Option<u32>,
    pub ceiling_total: u64,
    pub active_days: u64,
    pub days_remaining: i64,
    pub window_label: String,
    pub opens_in_days: i64,
    /// Where the goal slider's recommended-pace tick sits: the
    /// recommended daily limit spread over the whole window.
    pub recommended_pace_total: u64,
}

fn plan_dto(state: &Backend) -> PlanDto {
    let s = state.settings();
    let cfg = state.scheduler_config();
    let today = chrono::Local::now().date_naive();
    let logged = state.total_logged();
    let plan = compute_plan(s.target_minutes, logged, today, &cfg);
    let (status, headline, mut body) = match &plan.status {
        PlanStatus::Achieved => (
            "achieved",
            "Done for the year.".to_string(),
            format!(
                "You already hit {} min. Time to actually sleep.",
                plan.target_minutes
            ),
        ),
        PlanStatus::Feasible => (
            "feasible",
            "Right on pace.".to_string(),
            format!(
                "Needs {} min on active days. Fits cleanly inside normal daily limits.",
                plan.minutes_per_active_day.unwrap_or(0)
            ),
        ),
        PlanStatus::Stretched => (
            "stretched",
            "Cutting it close.".to_string(),
            format!(
                "Needs {} min on active days. Past the usual target range, still inside the recommended limits. Misses will hurt.",
                plan.minutes_per_active_day.unwrap_or(0)
            ),
        ),
        PlanStatus::AboveLimit { required_per_day } => (
            "above_limit",
            "Above the limit.".to_string(),
            format!(
                "Needs about {} min on active days, past the recommended 240 a day and 1,100 a week. It still runs. Going past them is your call.",
                required_per_day
            ),
        ),
    };
    // Physical possibility, not the advisory limits: a day cannot
    // hold more listening than the active window is long, however
    // large the goal. Say so where the pace is shown.
    if let Some(per_day) = plan.minutes_per_active_day {
        if per_day > s.window_minutes && s.window_minutes > 0 {
            body = format!(
                "{body} Your active window is {} min, so one day can hold at most {} min of it.",
                s.window_minutes, s.window_minutes
            );
        }
    }
    PlanDto {
        status: status.into(),
        headline,
        body,
        target: plan.target_minutes,
        logged: plan.minutes_logged,
        remaining: plan.remaining_minutes,
        per_day: plan.minutes_per_active_day,
        ceiling_total: plan.minutes_logged + plan.ceiling_remaining_minutes,
        active_days: plan.planned_active_days,
        days_remaining: plan.days_remaining,
        window_label: format!(
            "{} to {}",
            plan.window_start.format("%b %-d"),
            plan.window_end.format("%b %-d, %Y")
        ),
        opens_in_days: plan.days_until_open,
        recommended_pace_total: {
            let window_days = (plan.window_end - plan.window_start).num_days() + 1;
            RECOMMENDED_DAILY_LIMIT as u64 * window_days.max(0) as u64
        },
    }
}

#[tauri::command]
fn get_plan(state: State<'_, Backend>) -> PlanDto {
    plan_dto(&state)
}

#[tauri::command]
fn set_target(state: State<'_, Backend>, target_minutes: u64) -> Result<PlanDto, String> {
    // A goal past ten million minutes is a typo, not a plan; storing
    // it wraps the pace math into a small bogus budget.
    let target_minutes = target_minutes.min(10_000_000);
    state.update_settings(|s| s.target_minutes = target_minutes)?;
    Ok(plan_dto(&state))
}

// ---------- spotify larp (the parody Wrapped) ----------

#[derive(Debug, Clone, Serialize)]
pub struct LarpDto {
    pub has_data: bool,
    pub year: i32,
    /// The plan's logged figure: import or hand-typed minutes plus the
    /// app's own plays in the active window.
    pub total_minutes: u64,
    pub target_minutes: u64,
    pub percent: f64,
    pub top_artist_name: Option<String>,
    pub top_artist_plays: u64,
    pub top_artist_image: Option<String>,
    pub top_track_name: Option<String>,
    pub top_track_artist: Option<String>,
    pub top_track_plays: u64,
    pub top_track_image: Option<String>,
    pub sessions: u64,
    pub longest_session_minutes: u32,
    /// Engine archetype name (Debug form, e.g. "NightOwl"); the
    /// frontend maps it to a display name and a one-liner.
    pub archetype: String,
}

fn larp_dto(state: &Backend) -> LarpDto {
    let s = state.settings();
    let total = state.total_logged();
    let today = chrono::Local::now().date_naive();
    let year = active_window(today).0.year();

    let (sessions, longest, artist_counts, track_counts, archetype, has_records) = {
        let store = state.scheduler.lock().unwrap();
        let records = &store.state.records;
        let mut artists: HashMap<String, u64> = HashMap::new();
        let mut tracks: HashMap<String, (u64, String)> = HashMap::new();
        for r in records {
            if !r.artist.trim().is_empty() {
                *artists.entry(r.artist.clone()).or_default() += 1;
            }
            let e = tracks
                .entry(r.track_id.clone())
                .or_insert((0, r.artist.clone()));
            e.0 += 1;
        }
        // Sessions: plays on one timeline; a gap of more than 45
        // minutes after a play ends starts the next session. Session
        // length is the sum of its play durations.
        let mut sorted: Vec<&PlayRecord> = records.iter().collect();
        sorted.sort_by_key(|r| r.abs_minute());
        let mut sessions = 0u64;
        let mut longest = 0u32;
        let mut cur = 0u32;
        let mut prev_end: Option<i64> = None;
        for r in sorted {
            let start = r.abs_minute();
            let end = start + r.duration_minutes as i64;
            match prev_end {
                Some(pe) if start - pe <= 45 => {
                    cur += r.duration_minutes;
                }
                _ => {
                    longest = longest.max(cur);
                    cur = r.duration_minutes;
                    sessions += 1;
                }
            }
            prev_end = Some(prev_end.map_or(end, |pe| pe.max(end)));
        }
        longest = longest.max(cur);
        let archetype = store
            .state
            .habits_profile
            .as_ref()
            .map(|p| format!("{:?}", p.archetype))
            .unwrap_or_default();
        (sessions, longest, artists, tracks, archetype, !records.is_empty())
    };

    let (top_artist_name, top_artist_plays) = artist_counts
        .iter()
        .max_by(|a, b| a.1.cmp(b.1))
        .map(|(n, c)| (Some(n.clone()), *c))
        .unwrap_or((None, 0));
    let top_artist_image = top_artist_name.as_ref().and_then(|name| {
        s.picks
            .iter()
            .find(|p| p.kind == "artist" && p.name.eq_ignore_ascii_case(name))
            .or_else(|| s.picks.iter().find(|p| p.name.eq_ignore_ascii_case(name)))
            .and_then(|p| p.image_url.clone())
    });

    let (top_track_id, top_track_plays, top_track_artist) = track_counts
        .iter()
        .max_by(|a, b| (a.1).0.cmp(&(b.1).0))
        .map(|(id, (c, a))| (Some(id.clone()), *c, Some(a.clone())))
        .unwrap_or((None, 0, None));
    let top_track_pick = top_track_id.as_ref().and_then(|id| {
        s.picks
            .iter()
            .find(|p| p.kind == "track" && &p.id == id)
    });
    let top_track_name = top_track_pick.map(|p| p.name.clone());
    let top_track_image = top_track_pick.and_then(|p| p.image_url.clone());

    let percent = if s.target_minutes > 0 {
        ((total as f64 * 1000.0) / s.target_minutes as f64).round() / 10.0
    } else {
        0.0
    };

    LarpDto {
        has_data: total > 0 || has_records,
        year,
        total_minutes: total,
        target_minutes: s.target_minutes,
        percent,
        top_artist_name,
        top_artist_plays,
        top_artist_image,
        top_track_name,
        top_track_artist,
        top_track_plays,
        top_track_image,
        sessions,
        longest_session_minutes: longest,
        archetype,
    }
}

#[tauri::command]
fn get_larp(state: State<'_, Backend>) -> LarpDto {
    larp_dto(&state)
}

/// Save one exported LARP card PNG into the user's Downloads folder
/// (home folder when there is no Downloads). The PNG arrives base64
/// encoded; the name is flattened to a plain file name first, so
/// nothing outside that folder is reachable.
#[tauri::command]
fn save_larp_card(filename: String, data: String) -> Result<String, String> {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    let name = filename
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .to_string();
    if name.is_empty() || !name.ends_with(".png") || name.contains("..") {
        return Err("bad file name".into());
    }
    let bytes = STANDARD.decode(data.as_bytes()).map_err(|e| e.to_string())?;
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or("no home dir")?;
    let mut dir = home.join("Downloads");
    if !dir.is_dir() {
        dir = home;
    }
    let path = dir.join(&name);
    std::fs::write(&path, &bytes).map_err(|e| e.to_string())?;
    Ok(path.to_string_lossy().into_owned())
}

// ---------- window size memory ----------

fn load_window_size(dir: &std::path::Path) -> Option<(f64, f64)> {
    let body = std::fs::read_to_string(dir.join("window_state.json")).ok()?;
    let v: serde_json::Value = serde_json::from_str(&body).ok()?;
    let w = v.get("width")?.as_f64()?;
    let h = v.get("height")?.as_f64()?;
    // The portrait build restores portrait-era sizes only. A wider
    // saved size predates the phone layout; ignore it and open at the
    // configured default instead.
    if (340.0..=900.0).contains(&w) && (560.0..=4320.0).contains(&h) {
        Some((w, h))
    } else {
        None
    }
}

fn save_window_size(dir: &std::path::Path, w: f64, h: f64) {
    let body = serde_json::json!({ "width": w, "height": h }).to_string();
    let _ = std::fs::write(dir.join("window_state.json"), body);
}

// ---------- settings ----------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SettingsDto {
    pub theme: String,
    pub device_name: String,
    pub volume_percent: u32,
    pub window_start: String,
    pub window_minutes: u32,
    pub jitter_minutes: u32,
    pub library_mix_percent: f64,
    pub afk_delay_secs: u64,
    pub market: String,
    pub client_id: Option<String>,
    pub target_minutes: u64,
    pub already_listened_minutes: u64,
    /// True when a hand-typed figure from an old window was dropped
    /// to zero for display; it no longer counts and must not pose
    /// as current.
    #[serde(default)]
    pub already_stale: bool,
    /// The combined logged figure right now, and where it comes from
    /// ("import" | "manual" | "app"). Display only.
    pub logged_minutes: u64,
    pub logged_source: String,
    pub import_minutes: Option<u64>,
    pub import_latest: Option<String>,
}

fn settings_dto(state: &Backend) -> SettingsDto {
    let s = state.settings();
    let today = chrono::Local::now().date_naive();
    let window_year = active_window(today).0.year();
    let import = s
        .listening_import
        .as_ref()
        .filter(|i| i.window_year == window_year);
    let already_stale =
        s.already_listened_minutes > 0 && s.already_listened_year != window_year;
    SettingsDto {
        already_listened_minutes: if already_stale {
            0
        } else {
            s.already_listened_minutes
        },
        already_stale,
        logged_minutes: state.total_logged(),
        logged_source: state.logged_source().to_string(),
        import_minutes: import.map(|i| i.minutes),
        import_latest: import.and_then(|i| {
            chrono::DateTime::from_timestamp(i.latest_ts_unix, 0)
                .map(|d| d.format("%b %-d, %Y").to_string())
        }),
        theme: s.theme.clone(),
        device_name: s.device_name.clone(),
        volume_percent: s.volume_percent,
        window_start: format!(
            "{:02}:{:02}",
            (s.window_start_minute % 1440) / 60,
            s.window_start_minute % 60
        ),
        window_minutes: s.window_minutes,
        jitter_minutes: s.jitter_minutes,
        library_mix_percent: s.library_mix_ratio * 100.0,
        afk_delay_secs: s.afk_delay_secs,
        market: s.market.clone(),
        client_id: s.client_id.clone(),
        target_minutes: s.target_minutes,
    }
}

#[tauri::command]
fn get_settings(state: State<'_, Backend>) -> SettingsDto {
    settings_dto(&state)
}

#[tauri::command]
async fn save_settings(state: State<'_, Backend>, dto: SettingsDto) -> Result<SettingsDto, String> {
    // Validate plainly and store what was sent. Silent clamps made
    // unrelated saves (a theme flip) rewrite stored values; the
    // sliders own the ranges, the backend only refuses nonsense.
    let parts: Vec<&str> = dto.window_start.split(':').collect();
    let start_minute = if parts.len() == 2 {
        let h: u32 = parts[0].parse().map_err(|_| "bad start time")?;
        let m: u32 = parts[1].parse().map_err(|_| "bad start time")?;
        if h > 23 || m > 59 {
            return Err("bad start time".into());
        }
        h * 60 + m
    } else {
        return Err("bad start time".into());
    };
    if dto.theme != "dark" && dto.theme != "light" {
        return Err("theme must be dark or light".into());
    }
    let market = dto.market.trim().to_ascii_uppercase();
    if market.len() != 2 || !market.bytes().all(|b| b.is_ascii_alphabetic()) {
        return Err("market must be a two-letter country code".into());
    }
    if dto.window_minutes > 1440 {
        return Err("active window cannot be longer than a day".into());
    }
    if dto.jitter_minutes > 1440 {
        return Err("jitter cannot be longer than a day".into());
    }
    if !(0.0..=100.0).contains(&dto.library_mix_percent) {
        return Err("library mix must be a percent".into());
    }
    if dto.afk_delay_secs > 7 * 24 * 3600 {
        return Err("pause after you play cannot be longer than a week".into());
    }
    let device_name = {
        let trimmed = dto.device_name.trim();
        if trimmed.is_empty() {
            "Spotifylarped".to_string()
        } else {
            trimmed.to_string()
        }
    };
    let before = state.settings();
    let device_changed = before.device_name != device_name;
    let volume_changed = before.volume_percent != dto.volume_percent.min(100);
    state.update_settings(|s| {
        s.theme = dto.theme.clone();
        s.device_name = device_name.clone();
        s.volume_percent = dto.volume_percent.min(100);
        s.window_start_minute = start_minute;
        s.window_minutes = dto.window_minutes;
        s.jitter_minutes = dto.jitter_minutes;
        s.library_mix_ratio = dto.library_mix_percent / 100.0;
        s.afk_delay_secs = dto.afk_delay_secs;
        s.market = market.clone();
        s.target_minutes = dto.target_minutes;
        if dto.already_listened_minutes != s.already_listened_minutes {
            s.already_listened_minutes = dto.already_listened_minutes;
            let today = chrono::Local::now().date_naive();
            s.already_listened_year = active_window(today).0.year();
        }
    })?;
    // The device name is baked into the engine at connect time and
    // forces a reconnect. Volume is not: it applies to the live
    // engine at once, so a change mid-session is heard now and a
    // change while idle is the level the next session starts at.
    // Autosave writes on every control change and must not drop a
    // live engine for anything else (a second session on the same
    // account would displace the playing one).
    if device_changed {
        *state.engine.lock().await = None;
    } else if volume_changed {
        let engine = state.engine.lock().await.clone();
        if let Some(engine) = engine {
            let pct = dto.volume_percent.min(100);
            match engine.set_volume(pct, None).await {
                Ok(()) => eprintln!("settings: volume {pct}% applied to live engine"),
                Err(e) => eprintln!("settings: live volume apply failed: {e}"),
            }
        }
    }
    Ok(settings_dto(&state))
}

#[tauri::command]
fn shuffle_rhythm(state: State<'_, Backend>) -> Result<(), String> {
    let seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x5eed);
    {
        let mut store = state.scheduler.lock().unwrap();
        store
            .regenerate_habits_profile(seed)
            .map_err(|e| e.to_string())?;
        store.save().map_err(|e| e.to_string())?;
    }
    state.update_settings(|s| s.habits_seed = seed)
}

#[tauri::command]
async fn sign_out_playback(state: State<'_, Backend>) -> Result<(), String> {
    let app = state.app_config();
    let creds = app.librespot.cache_dir.join("credentials.json");
    if creds.exists() {
        std::fs::remove_file(&creds).map_err(|e| e.to_string())?;
    }
    *state.engine.lock().await = None;
    // Kill any login child too: a stale one would report the old
    // sign-in as current and block the next attempt.
    if let Some(mut child) = state.login_child.lock().unwrap().take() {
        let _ = child.child.kill();
        let _ = child.child.wait();
    }
    // A session cannot outlive the sign-in it plays through. Stop it
    // and say so, instead of leaving the Switch claiming it is on
    // with no engine behind it.
    state.session_gen.fetch_add(1, Ordering::SeqCst);
    state.session_cancel.store(true, Ordering::SeqCst);
    *state.session.lock().unwrap() = off_dto(
        &state,
        "Signed out of playback. The session stopped.",
    );
    Ok(())
}

#[tauri::command]
async fn sign_out_catalog(state: State<'_, Backend>) -> Result<(), String> {
    state.store.clear().map_err(|e| e.to_string())?;
    // The cached engine holds the old access token in memory and
    // would keep searching after sign-out until it expires.
    *state.engine.lock().await = None;
    Ok(())
}

// ---------- listening history: import + top lists + artwork ----------

#[derive(Debug, Clone, Serialize)]
pub struct ImportResultDto {
    pub minutes: u64,
    pub latest: String,
    pub window_year: i32,
}

/// Take the endsong file bodies from the Settings file picker, boil
/// them down to this window's exact minutes, and keep the result.
#[tauri::command]
fn import_spotify_data(
    state: State<'_, Backend>,
    contents: Vec<String>,
) -> Result<ImportResultDto, String> {
    let now = chrono::Local::now();
    let today = now.date_naive();
    let refs: Vec<&str> = contents.iter().map(|c| c.as_str()).collect();
    let imp = parse_streaming_history(&refs, today, now.offset().local_minus_utc() as i64)
        .map_err(|e| e.to_string())?;
    let dto = ImportResultDto {
        minutes: imp.minutes,
        latest: chrono::DateTime::from_timestamp(imp.latest_ts_unix, 0)
            .map(|d| d.format("%b %-d, %Y").to_string())
            .unwrap_or_default(),
        window_year: imp.window_year,
    };
    state.update_settings(|s| s.listening_import = Some(imp))?;
    // Fit the habits profile to the real history, locally. The
    // archetype prior shrinks toward the user's own patterns as
    // evidence grows; raw rows never leave this machine.
    if let Ok(stats) = history_stats(&refs, now.offset().local_minus_utc() as i64) {
        let mut scheduler = state.scheduler.lock().unwrap();
        if let Some(prior) = scheduler.state.habits_profile.clone() {
            let (fitted, confidence) = fit_profile_from_history(&prior, &stats);
            eprintln!(
                "history fit: {} plays, confidence {:.2}, skip {:.2} -> {:.2}",
                stats.plays, confidence, prior.any_skip_mean, fitted.any_skip_mean
            );
            let _ = scheduler.set_habits_profile(fitted);
        }
    }
    Ok(dto)
}

#[derive(Debug, Clone, Serialize)]
pub struct TopDto {
    pub available: bool,
    pub artists: Vec<SearchItemDto>,
    pub tracks: Vec<SearchItemDto>,
}

/// His real most-played artists and tracks from the catalog login.
/// Unavailable (no login, or the login predates the top-read scope)
/// simply hides the section in Picks.
#[tauri::command]
async fn get_top_stuff(state: State<'_, Backend>) -> Result<TopDto, String> {
    let empty = TopDto {
        available: false,
        artists: Vec::new(),
        tracks: Vec::new(),
    };
    let engine = match state.ensure_engine().await {
        Ok(e) => e,
        Err(_) => return Ok(empty),
    };
    let artists = match engine.top_artists(20).await {
        Ok(a) => a,
        Err(_) => return Ok(empty),
    };
    let tracks = match engine.top_tracks(20).await {
        Ok(t) => t,
        Err(_) => return Ok(empty),
    };
    Ok(TopDto {
        available: true,
        artists: artists
            .iter()
            .map(|a| SearchItemDto {
                kind: "artist".into(),
                id: a.id.clone(),
                name: a.name.clone(),
                subtitle: if !a.genres.is_empty() {
                    a.genres
                        .iter()
                        .take(2)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(", ")
                } else {
                    match a.followers {
                        Some(f) => format!("{f} followers"),
                        None => "Artist".into(),
                    }
                },
                image_url: a.image_url.clone(),
                duration_ms: None,
                preview_url: None,
                artist: None,
            })
            .collect(),
        tracks: tracks
            .iter()
            .map(|t| SearchItemDto {
                kind: "track".into(),
                id: t.id.clone(),
                name: t.name.clone(),
                subtitle: match &t.album_name {
                    Some(a) => format!("{} - {}", t.artists.join(", "), a),
                    None => t.artists.join(", "),
                },
                image_url: t.image_url.clone(),
                duration_ms: Some(t.duration_ms),
                preview_url: t.preview_url.clone(),
                artist: t.artists.first().cloned(),
            })
            .collect(),
    })
}

/// Cover art, cached on disk in the state dir so lists stop refetching
/// the same covers every render. Returns a data URI for the webview.
/// Only Spotify's own image CDN is cached; anything else is refused.
#[tauri::command]
async fn artwork(state: State<'_, Backend>, url: String) -> Result<String, String> {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    use sha2::{Digest, Sha256};
    if !url.starts_with("https://i.scdn.co/image/") {
        return Err("only Spotify cover art is cached".into());
    }
    let dir = state.state_dir.join("artwork");
    let key: String = Sha256::digest(url.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let path = dir.join(format!("{key}.img"));
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(_) => {
            let resp = reqwest::Client::new()
                .get(&url)
                .send()
                .await
                .map_err(|e| e.to_string())?;
            if !resp.status().is_success() {
                return Err(format!("cover fetch failed: {}", resp.status()));
            }
            let b = resp.bytes().await.map_err(|e| e.to_string())?.to_vec();
            if b.is_empty() {
                return Err("cover fetch came back empty".into());
            }
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            let _ = std::fs::write(&path, &b);
            b
        }
    };
    let mime = if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        "image/png"
    } else if bytes.len() > 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "image/webp"
    } else {
        "image/jpeg"
    };
    Ok(format!("data:{mime};base64,{}", STANDARD.encode(&bytes)))
}

// ---------- the switch ----------

enum AnyRefresher {
    Web(AuthTokenRefresher),
    None(UnavailableRefresher),
}

impl TokenRefresher for AnyRefresher {
    async fn refresh_access_token(&self) -> spotifylarped_engine::Result<String> {
        match self {
            AnyRefresher::Web(r) => r.refresh_access_token().await,
            AnyRefresher::None(r) => r.refresh_access_token().await,
        }
    }
}

// The cap a session runs against is the plan's per-day budget, not
// a fixed number: the Switch readout divides minutes today by this.
/// Where now sits against the active-hours window. The window may
/// cross midnight (20:00 for 480 minutes ends 04:00): 02:00 is
/// inside it with 120 minutes left, 05:00 is before it.
#[derive(Debug, PartialEq, Eq)]
enum WindowState {
    Inside { remaining_minutes: u32 },
    Before { wait_minutes: u32 },
}

fn window_state(now_minute: u32, start_minute: u32, window_minutes: u32) -> WindowState {
    if window_minutes == 0 || window_minutes >= 1440 {
        return WindowState::Inside {
            remaining_minutes: window_minutes.max(1440),
        };
    }
    let rel = (now_minute % 1440 + 1440 - (start_minute % 1440)) % 1440;
    if rel < window_minutes {
        WindowState::Inside {
            remaining_minutes: window_minutes - rel,
        }
    } else {
        WindowState::Before {
            wait_minutes: 1440 - rel,
        }
    }
}

fn session_cap(backend: &Backend) -> u32 {
    // What today can actually hold: pace clamped to the active
    // window, never the raw pace the window cannot fit.
    let pace = plan_dto(backend).per_day.unwrap_or(240);
    let window = backend.settings().window_minutes;
    if window > 0 {
        pace.min(window)
    } else {
        pace
    }
}

fn halt_dto(e: &EngineError, backend: &Backend) -> SessionDto {
    let (label, detail) = match e {
        EngineError::PrivateSession => (
            "Halted: Private Session is ON".to_string(),
            "Turn Private Session OFF in Spotify, then flip back on.".to_string(),
        ),
        EngineError::Restricted(_) => (
            "Halted by Spotify".to_string(),
            "Spotify restricted playback (403). Give your account a rest.".to_string(),
        ),
        EngineError::RateLimited { retry_after_secs } => (
            "Cooling down".to_string(),
            format!(
                "Spotify asked us to slow down. Trying again in {}s.",
                retry_after_secs.unwrap_or(60)
            ),
        ),
        EngineError::NoActiveDevice => (
            "No Spotify device found".to_string(),
            "Open the Spotify app on any device, then flip on again.".to_string(),
        ),
        other => ("Halted".to_string(), other.to_string()),
    };
    eprintln!("session: halt dto label={label:?} detail={detail:?}");
    SessionDto {
        on: false,
        state: "halted".into(),
        label,
        detail,
        track_name: None,
        now_artist: None,
        now_image: None,
        now_progress_ms: None,
        now_duration_ms: None,
        now_device: None,
        minutes_today: backend.minutes_today(),
        cap_minutes: session_cap(backend),
    ..Default::default()
    }
}

fn off_dto(backend: &Backend, detail: &str) -> SessionDto {
    SessionDto {
        on: false,
        state: "off".into(),
        label: "Off".into(),
        detail: detail.into(),
        track_name: None,
        now_artist: None,
        now_image: None,
        now_progress_ms: None,
        now_duration_ms: None,
        now_device: None,
        minutes_today: backend.minutes_today(),
        cap_minutes: session_cap(backend),
    ..Default::default()
    }
}


/// The real first artist behind a track pick. New picks carry it;
/// older ones only have the "Artist - Album" subtitle, so parse it.
fn pick_artist(pick: &PickDto) -> String {
    if let Some(a) = &pick.artist {
        if !a.trim().is_empty() {
            return a.clone();
        }
    }
    pick.subtitle
        .split(" - ")
        .next()
        .unwrap_or("")
        .split(", ")
        .next()
        .unwrap_or("")
        .trim()
        .to_string()
}

/// Short honest reason for an expansion failure, in the user's
/// words. The journal keeps the full error; the Switch line names
/// the cause class, never a generic "check the sign-in".
fn expansion_reason(e: &EngineError) -> &'static str {
    match e {
        EngineError::Api { status: 403, .. } => {
            "Spotify will not serve that endpoint for this app"
        }
        EngineError::Api { status: 401, .. } | EngineError::Auth(_) => {
            "the Search sign-in needs renewing in Settings"
        }
        EngineError::Api { status: 429, .. } | EngineError::RateLimited { .. } => {
            "Spotify asked us to slow down"
        }
        EngineError::CatalogSetupRequired(_) => "Search is not set up yet",
        EngineError::Unsupported(_) => "this playback mode cannot load artist or album picks",
        _ => "Spotify did not answer",
    }
}

/// How long an expanded artist/album pick stays fresh. Album track
/// lists do not change under us; a few hours stale beats paying
/// seconds of network on every flip.
const EXPANSION_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(6 * 3600);

struct ExpansionOutcome {
    picks: Vec<Pick>,
    failed: Vec<String>,
    reasons: Vec<&'static str>,
    cached: usize,
    fetched: usize,
}

/// The real library list for the mix slot: liked songs first. A
/// Search login from before the library scope existed is refused
/// there, so most-played tracks (already authorized) stand in
/// until the next Search sign-in. Neither answering means no mix,
/// said plainly in the journal, never faked.
async fn fetch_library<E: SpotifyEngine>(
    engine: &E,
) -> (Vec<spotifylarped_engine::Track>, &'static str) {
    match engine.library_tracks(50).await {
        Ok(tracks) if !tracks.is_empty() => (tracks, "liked songs"),
        Ok(_) => match engine.top_tracks(50).await {
            Ok(tracks) if !tracks.is_empty() => (tracks, "most played"),
            _ => (Vec::new(), "none"),
        },
        Err(e) => {
            eprintln!("session: liked songs unavailable ({e}), trying most played");
            match engine.top_tracks(50).await {
                Ok(tracks) if !tracks.is_empty() => (tracks, "most played"),
                Err(e2) => {
                    eprintln!("session: most played unavailable too ({e2}), no library mix");
                    (Vec::new(), "none")
                }
                _ => (Vec::new(), "none"),
            }
        }
    }
}

/// Expand picks into tracks: artists become their top tracks (or
/// recent-album tracks where the tier refuses top-tracks), albums
/// become their track lists, ranked by place in each kind list.
///
/// All network expansion runs concurrently and successful results
/// are cached per pick: sequentially, five artists cost about six
/// seconds of flip-to-green on 2026-12-10 (each a refused
/// top-tracks call plus the albums fallback), which read as the
/// app hanging on "Loading your first track."
async fn expand_picks<E: SpotifyEngine + 'static>(
    engine: Arc<E>,
    picks_dto: &[PickDto],
    market: &str,
    cache: &ExpansionCache,
) -> ExpansionOutcome {
    // Rank is the pick's place in its own kind list, 1 (top) to 5,
    // the same rank the UI shows. A global index would let addition
    // order across kinds silently change the weights.
    let mut kind_counts: HashMap<&str, usize> = HashMap::new();
    let mut ranks: Vec<usize> = Vec::with_capacity(picks_dto.len());
    for pick in picks_dto {
        let n = kind_counts.entry(pick.kind.as_str()).or_insert(0);
        *n += 1;
        ranks.push(*n);
    }

    type JobResult = Result<Vec<spotifylarped_engine::Track>, EngineError>;
    let mut results: Vec<Option<JobResult>> = (0..picks_dto.len()).map(|_| None).collect();
    // Jobs to fetch: (pick index, cache key, kind, id).
    let mut jobs: Vec<(usize, String, String, String)> = Vec::new();
    let mut cached = 0usize;
    for (i, pick) in picks_dto.iter().enumerate() {
        match pick.kind.as_str() {
            "track" => {
                results[i] = Some(Ok(vec![spotifylarped_engine::Track {
                    id: normalize_spotify_id(&pick.id),
                    name: pick.name.clone(),
                    artists: vec![pick_artist(pick)],
                    album_name: None,
                    duration_ms: pick.duration_ms.unwrap_or(180_000),
                    explicit: false,
                    popularity: None,
                    image_url: pick.image_url.clone(),
                    preview_url: pick.preview_url.clone(),
                }]));
            }
            "artist" | "album" => {
                let id = normalize_spotify_id(&pick.id);
                let key = format!("{}:{}:{}", pick.kind, id, market);
                let hit = {
                    let guard = cache.lock().unwrap();
                    guard.get(&key).and_then(|(at, tracks)| {
                        (at.elapsed() < EXPANSION_CACHE_TTL).then(|| tracks.clone())
                    })
                };
                if let Some(tracks) = hit {
                    cached += 1;
                    results[i] = Some(Ok(tracks));
                } else {
                    jobs.push((i, key, pick.kind.clone(), id));
                }
            }
            _ => results[i] = Some(Ok(Vec::new())),
        }
    }
    let fetched = jobs.len();
    if !jobs.is_empty() {
        // Concurrent on one thread via LocalSet: the engine trait's
        // futures carry no Send bound, and the wait being overlapped
        // is network latency, not CPU.
        let market = market.to_string();
        let done = tokio::task::LocalSet::new()
            .run_until(async {
                let mut handles = Vec::with_capacity(jobs.len());
                for (i, key, kind, id) in jobs {
                    let engine = engine.clone();
                    let market = market.clone();
                    handles.push((
                        i,
                        key,
                        tokio::task::spawn_local(async move {
                            if kind == "artist" {
                                engine.artist_top_tracks(&id, &market).await
                            } else {
                                engine
                                    .album_tracks(&id, 50, 0)
                                    .await
                                    .map(|page| page.items)
                            }
                        }),
                    ));
                }
                let mut done = Vec::with_capacity(handles.len());
                for (i, key, handle) in handles {
                    let result = match handle.await {
                        Ok(result) => result,
                        Err(e) => {
                            Err(EngineError::Backend(format!("expansion task failed: {e}")))
                        }
                    };
                    done.push((i, key, result));
                }
                done
            })
            .await;
        for (i, key, result) in done {
            if let Ok(tracks) = &result {
                cache
                    .lock()
                    .unwrap()
                    .insert(key, (std::time::Instant::now(), tracks.clone()));
            }
            results[i] = Some(result);
        }
    }

    // Assemble in pick order so failure naming and weights are
    // exactly what the sequential version produced.
    let mut picks: Vec<Pick> = Vec::new();
    let mut failed: Vec<String> = Vec::new();
    let mut reasons: Vec<&'static str> = Vec::new();
    for (i, pick) in picks_dto.iter().enumerate() {
        match results[i].take().expect("every pick resolved") {
            Ok(tracks) => {
                for mut t in tracks {
                    // Album track lists carry no cover of their own;
                    // the album pick's art is the cover. Without this
                    // the player showed the app logo for album songs.
                    if t.image_url.is_none() && pick.kind == "album" {
                        t.image_url = pick.image_url.clone();
                    }
                    picks.push(Pick::new(t, ranks[i]));
                }
            }
            Err(e) => {
                eprintln!("session: expansion failed for {}: {e}", pick.name);
                let reason = expansion_reason(&e);
                if !reasons.contains(&reason) {
                    reasons.push(reason);
                }
                failed.push(pick.name.clone());
            }
        }
    }
    ExpansionOutcome {
        picks,
        failed,
        reasons,
        cached,
        fetched,
    }
}

#[tauri::command]
async fn switch_on(app: AppHandle, state: State<'_, Backend>) -> Result<SessionDto, String> {
    if state.session.lock().unwrap().on {
        eprintln!("session: flip on ignored, session already on");
        return Ok(state.session.lock().unwrap().clone());
    }
    eprintln!("session: flip on");
    // Refusals are stored, not just returned: get_session must not
    // resurrect the previous halted reason after a refused flip.
    let refuse = |detail: &str| {
        let dto = off_dto(&state, detail);
        *state.session.lock().unwrap() = dto.clone();
        let _ = app.emit("session-status", dto.clone());
        dto
    };
    let plan = plan_dto(&state);
    if plan.status == "achieved" {
        return Ok(refuse("Done for the year. Time to actually sleep."));
    }
    // Today's budget is what is left of today's pace, not a fresh
    // full day on every flip.
    let pace_minutes = plan.per_day.unwrap_or(0);
    // The playlist cannot exceed what the active window can hold:
    // a 208,000-minute goal paced at 1,005 min/day against a
    // 480-minute window built a 255-track day that could never
    // play out. Advisory caps stay advisory; this is physics.
    let settings_now = state.settings();
    let now_local = chrono::Local::now();
    let now_minute = now_local.hour() * 60 + now_local.minute();
    let win = window_state(
        now_minute,
        settings_now.window_start_minute,
        settings_now.window_minutes,
    );
    // Inside the window the playlist may only hold what is left of
    // it; before the window it is built for the full window and
    // waits for the start (Start anyway overrides the wait).
    let (window_cap, wait_minutes) = match win {
        WindowState::Inside { remaining_minutes } => (remaining_minutes, 0),
        WindowState::Before { wait_minutes } => {
            (settings_now.window_minutes.max(1), wait_minutes)
        }
    };
    let window_end = std::time::Instant::now()
        + std::time::Duration::from_secs((wait_minutes + window_cap) as u64 * 60);
    let minutes_at_flip = state.minutes_today();
    let budget = pace_minutes
        .min(window_cap)
        .saturating_sub(minutes_at_flip);
    // The denominator the Switch shows: what today can actually
    // hold, already played plus this playlist's budget. Raw pace
    // read "157 of 1005 min today" against a 323-minute playlist
    // in a 480-minute window; both numbers misled.
    let day_total = minutes_at_flip + budget;
    if budget == 0 {
        return Ok(refuse(
            "Today's pace is already done. Flip again tomorrow, or raise the goal in Plan.",
        ));
    }
    let engine = state.ensure_engine().await.map_err(|e| {
        eprintln!("session: engine connect failed: {e}");
        e
    })?;
    eprintln!("session: engine ready");
    let s = state.settings();
    let cfg = state.scheduler_config();
    let today = chrono::Local::now().date_naive();

    // Mint the generation before expansion so a flip off during
    // the network work wins over this flip on.
    let session_gen = state.session_gen.fetch_add(1, Ordering::SeqCst) + 1;
    state.session_cancel.store(false, Ordering::SeqCst);
    state.force_start.store(false, Ordering::SeqCst);
    // Progress honestly: expansion is its own wait, named as such,
    // instead of hiding inside "Loading your first track."
    let starting = SessionDto {
        on: true,
        state: "starting".into(),
        label: "Starting".into(),
        detail: "Loading your picks.".into(),
        track_name: None,
        now_artist: None,
        now_image: None,
        now_progress_ms: None,
        now_duration_ms: None,
        now_device: None,
        minutes_today: minutes_at_flip,
        cap_minutes: day_total,
    ..Default::default()
    };
    *state.session.lock().unwrap() = starting.clone();
    let _ = app.emit("session-status", starting);

    let expand_started = std::time::Instant::now();
    // Expansion runs on its own thread: the engine trait's futures
    // carry no Send bound, and this command's future must be Send.
    // The oneshot carries only the finished outcome back.
    let (lib_tx, lib_rx) = tokio::sync::oneshot::channel();
    {
        let engine = engine.clone();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("library runtime");
            let library = rt.block_on(fetch_library(&*engine));
            let _ = lib_tx.send(library);
        });
    }
    let outcome = {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let engine = engine.clone();
        let picks_dto = s.picks.clone();
        let market = s.market.clone();
        let cache = state.expansion_cache.clone();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("expansion runtime");
            let outcome = rt.block_on(expand_picks(engine, &picks_dto, &market, &cache));
            let _ = tx.send(outcome);
        });
        rx.await
            .map_err(|_| "pick expansion stopped unexpectedly".to_string())?
    };
    let (library_tracks, library_source) = lib_rx.await.unwrap_or_default();
    eprintln!(
        "session: expansion took {}ms ({} cached, {} fetched)",
        expand_started.elapsed().as_millis(),
        outcome.cached,
        outcome.fetched
    );
    // Remember a top-tracks refusal across restarts.
    if engine.top_tracks_refused() && !s.top_tracks_refused {
        let _ = state.update_settings(|next| next.top_tracks_refused = true);
    }
    if state.session_gen.load(Ordering::SeqCst) != session_gen {
        eprintln!("session: flip superseded during expansion");
        return Ok(state.session.lock().unwrap().clone());
    }
    let picks = outcome.picks;
    let expansion_failed = outcome.failed;
    let expansion_reasons = outcome.reasons;
    if picks.is_empty() {
        // Three different truths hide behind an empty playlist; the
        // Switch has to say which one happened.
        let detail_owned;
        let detail = if !expansion_failed.is_empty() {
            detail_owned = format!(
                "Could not load {} ({}).",
                expansion_failed.join(", "),
                expansion_reasons.join("; ")
            );
            detail_owned.as_str()
        } else if s.picks.is_empty() {
            "No picks yet. Add a few songs to start larping."
        } else {
            "Those picks have no playable tracks. Try different picks."
        };
        return Ok(refuse(detail));
    }

    let history = state.scheduler.lock().unwrap().state.records.clone();
    let seed = s.habits_seed ^ (today.num_days_from_ce() as u64);
    let mut rng = Rng::new(seed);
    let now = chrono::Local::now();
    let now_abs = today.num_days_from_ce() as i64 * 1440
        + now.hour() as i64 * 60
        + now.minute() as i64;
    // Library tracks that are also picks would count as picks in
    // selection; drop the overlap so the mix share is real.
    let pick_ids: std::collections::HashSet<&str> =
        picks.iter().map(|p| p.track.id.as_str()).collect();
    let library_tracks: Vec<_> = library_tracks
        .into_iter()
        .filter(|t| !pick_ids.contains(t.id.as_str()))
        .collect();
    let tracks = spotifylarped_engine::scheduler::selection::select_day_playlist_at(
        &picks,
        &VecLibrary(library_tracks),
        budget,
        &history,
        today,
        &cfg,
        &mut rng,
        now_abs,
    );
    let library_in_playlist = tracks
        .iter()
        .filter(|t| !pick_ids.contains(t.id.as_str()))
        .count();
    eprintln!(
        "session: library mix {} of {} tracks from {} (set {}%)",
        library_in_playlist,
        tracks.len(),
        library_source,
        (s.library_mix_ratio * 100.0).round() as u32
    );
    if tracks.is_empty() {
        let rest = spotifylarped_engine::scheduler::selection::empty_playlist_reason(
            &picks, &history, today, now_abs,
        );
        let detail = if !expansion_failed.is_empty() {
            format!(
                "Could not load {} ({}). {rest}",
                expansion_failed.join(", "),
                expansion_reasons.join("; ")
            )
        } else {
            rest.to_string()
        };
        return Ok(refuse(&detail));
    }
    // Partial expansion failure is said out loud, not swallowed: the
    // session plays what loaded and the detail names what did not.
    let expansion_note = if expansion_failed.is_empty() {
        None
    } else {
        Some(format!(
            "Could not load {} ({}), playing the rest.",
            expansion_failed.join(", "),
            expansion_reasons.join("; ")
        ))
    };
    let names: HashMap<String, (String, String, Option<String>, u64)> = tracks
        .iter()
        .map(|t| (t.id.clone(), (t.name.clone(), t.artists.join(", "), t.image_url.clone(), t.duration_ms)))
        .collect();
    let playlist = playlist_from_tracks(&tracks);

    let refresher = match &state.app_config().webapi {
        Some(cfg) => AnyRefresher::Web(AuthTokenRefresher::new(
            cfg.clone(),
            state.store.clone(),
        )),
        None => AnyRefresher::None(UnavailableRefresher),
    };
    let pcfg = PlayerConfig {
        afk_resume_delay_secs: s.afk_delay_secs,
        // Playback is librespot: the app is the Connect device he
        // sees in Spotify. A foreign track playing in it is him
        // remote-controlling us; the runner yields to it.
        own_device_exclusive: true,
        start_volume_percent: Some(s.volume_percent),
        ..PlayerConfig::default()
    };

    eprintln!(
        "session: picks expanded to {} tracks, playlist {} tracks, budget {} min, expansion_failed={:?}",
        picks.len(),
        playlist.len(),
        budget,
        expansion_failed
    );
    // Honest from the first frame: starting, not listening. Green is
    // earned when a track is observed actually playing. Outside the
    // active hours the session is armed and waiting, and says when.
    let start_clock = format!(
        "{:02}:{:02}",
        (s.window_start_minute % 1440) / 60,
        s.window_start_minute % 60
    );
    let dto = SessionDto {
        on: true,
        state: if wait_minutes > 0 {
            "waiting".into()
        } else {
            "starting".into()
        },
        label: if wait_minutes > 0 {
            "Waiting".into()
        } else {
            "Starting".into()
        },
        detail: if wait_minutes > 0 {
            format!("Active hours start at {start_clock}. Start anyway plays now.")
        } else {
            expansion_note
                .clone()
                .unwrap_or_else(|| "Loading your first track.".into())
        },
        track_name: None,
        now_artist: None,
        now_image: None,
        now_progress_ms: None,
        now_duration_ms: None,
        now_device: None,
        minutes_today: state.minutes_today(),
        cap_minutes: day_total,
    ..Default::default()
    };
    *state.session.lock().unwrap() = dto.clone();
    let cancel = state.session_cancel.clone();
    // The session loop holds the scheduler store across runner ticks, so
    // it gets its own thread and runtime instead of the shared pool.
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("session runtime");
        rt.block_on(run_session(
            app,
            session_gen,
            engine,
            refresher,
            pcfg,
            playlist,
            names,
            cancel,
            today,
            now.hour() * 60 + now.minute(),
            day_total,
            expansion_note,
            wait_minutes,
            start_clock,
            window_end,
        ));
    });
    Ok(dto)
}

fn session_dto(
    backend: &Backend,
    on: bool,
    state: &str,
    label: &str,
    detail: String,
    track_name: Option<String>,
    cap_minutes: u32,
) -> SessionDto {
    SessionDto {
        on,
        state: state.into(),
        label: label.into(),
        detail,
        track_name,
        now_artist: None,
        now_image: None,
        now_progress_ms: None,
        now_duration_ms: None,
        now_device: None,
        minutes_today: backend.minutes_today(),
        cap_minutes,
        ..Default::default()
    }
}

/// Wording for a yield, from the evidence the runner kept. The user
/// flipped the switch and got silence; this line owes him what was
/// detected, when it retries on its own, and that Start anyway exists.
fn interrupted_wording(
    reason: InterruptReason,
    evidence: Option<&spotifylarped_engine::player::ForeignEvidence>,
    device_name: Option<&str>,
    wait_mins: Option<u64>,
    afk_mins: u64,
) -> (&'static str, &'static str, String) {
    let where_ = match device_name {
        Some(name) => format!(" on {name}"),
        None => " somewhere else".to_string(),
    };
    let what = evidence
        .and_then(|e| e.track_name.as_deref())
        .map(|name| format!("'{name}'"));
    // While he is playing there is no countdown to promise: the
    // AFK clock starts when he stops.
    let tail = match wait_mins {
        Some(mins) => format!("Larber tries again in {mins} min, or start now."),
        None => format!(
            "Larber waits until {afk_mins} min after you stop, or start now."
        ),
    };
    match reason {
        InterruptReason::UserOverride | InterruptReason::UserDeviceSwitch => {
            let playing = evidence.map(|e| e.is_playing).unwrap_or(true);
            let lead = match (&what, playing) {
                (Some(track), true) => format!("You are playing {track}{where_}."),
                (Some(track), false) => format!("{track} is paused{where_}."),
                (None, true) => format!("Spotify is playing{where_}."),
                (None, false) => format!("Spotify is paused{where_}."),
            };
            ("paused", "Paused for you", format!("{lead} {tail}"))
        }
        InterruptReason::PlaybackGone => (
            "waiting",
            "Waiting",
            format!("Playback stopped. {tail}"),
        ),
    }
}

async fn run_session(
    app: AppHandle,
    session_gen: u64,
    engine: Arc<ProductionHybridEngine>,
    refresher: AnyRefresher,
    pcfg: PlayerConfig,
    playlist: Vec<spotifylarped_engine::player::PlannedTrack>,
    names: HashMap<String, (String, String, Option<String>, u64)>,
    cancel: Arc<AtomicBool>,
    today: chrono::NaiveDate,
    window_start_minute: u32,
    cap_minutes: u32,
    expansion_note: Option<String>,
    wait_minutes: u32,
    start_clock: String,
    window_end: std::time::Instant,
) {
    let backend = app.state::<Backend>();
    let last_emitted = Mutex::new(String::new());
    let emit = |dto: SessionDto| {
        if backend.session_gen.load(Ordering::SeqCst) != session_gen {
            return; // stale loop: a newer flip owns the Switch now
        }
        let key = format!("{}|{}|{}", dto.state, dto.label, dto.detail);
        let mut last = last_emitted.lock().unwrap();
        if *last != key {
            eprintln!(
                "session: state={} label={:?} detail={:?} track={:?}",
                dto.state, dto.label, dto.detail, dto.track_name
            );
            *last = key;
        }
        drop(last);
        *backend.session.lock().unwrap() = dto.clone();
        let _ = app.emit("session-status", dto);
    };
    let afk_secs = pcfg.afk_resume_delay_secs;
    // Active hours: armed before the window means waiting for it.
    // Start anyway (force flag) plays now; flip off ends the wait.
    if wait_minutes > 0 {
        eprintln!(
            "session: outside active hours, waiting {wait_minutes} min for {start_clock}"
        );
        emit(session_dto(
            &backend,
            true,
            "waiting",
            "Waiting",
            format!("Active hours start at {start_clock}. Start anyway plays now."),
            None,
            cap_minutes,
        ));
        let wait_until = std::time::Instant::now()
            + std::time::Duration::from_secs(wait_minutes as u64 * 60);
        loop {
            if backend.session_gen.load(Ordering::SeqCst) != session_gen
                || cancel.load(Ordering::SeqCst)
            {
                eprintln!("session: wait ended by flip off");
                return;
            }
            if backend.force_start.swap(false, Ordering::SeqCst) {
                eprintln!("session: start anyway during active-hours wait");
                break;
            }
            if std::time::Instant::now() >= wait_until {
                eprintln!("session: active hours reached, starting");
                break;
            }
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
    }
    let started = std::time::Instant::now();
    let mut runner = SessionRunner::new(&*engine, pcfg, playlist, Some(&refresher));
    // Device name behind the current yield, resolved once per episode.
    let mut resolved_device: Option<(String, String)> = None;
    match runner
        .start(0, None, false, chrono::Utc::now().timestamp_millis())
        .await
    {
        Ok(state) => {
            eprintln!("session: start result {state:?}");
            if let SessionState::Interrupted { reason, at_secs } = state {
                let dto = interrupted_dto(
                    &backend, &engine, &runner, reason, at_secs, 0, afk_secs,
                    cap_minutes, &mut resolved_device,
                )
                .await;
                emit(dto);
            }
        }
        Err(e) => {
            eprintln!("session: start failed: {e}");
            // A halt must not leave playback running unmanaged.
            let _ = engine.pause(None).await;
            emit(halt_dto(&e, &backend));
            return;
        }
    }
    // Adaptive poll: fast while starting or loading the next
    // track, so green lands within about half a second of the
    // player reporting playing instead of up to a flat 5s later.
    let mut poll_ms = runner.poll_interval_ms();
    loop {
        tokio::time::sleep(std::time::Duration::from_millis(poll_ms)).await;
        if backend.session_gen.load(Ordering::SeqCst) != session_gen {
            // Superseded by a newer flip, or switched off (which also
            // bumps the generation). Only pause when no newer session
            // owns the player; flip off must never leave audio running.
            if !backend.session.lock().unwrap().on {
                eprintln!("session: stale loop gen {session_gen} pausing and exiting");
                let _ = engine.pause(None).await;
            } else {
                eprintln!("session: stale loop gen {session_gen} exiting silently");
            }
            return;
        }
        if std::time::Instant::now() >= window_end {
            // The window closed under a yield or a long pause: the
            // playlist budget already fits inside it, so reaching
            // here means time ran past the end some other way.
            eprintln!("session: active hours over, pausing and ending session");
            backend.force_start.store(false, Ordering::SeqCst);
            let _ = engine.pause(None).await;
            emit(off_dto(&backend, "Active hours are over. Flip on again tonight."));
            return;
        }
        if cancel.load(Ordering::SeqCst) {
            eprintln!("session: flip off, pausing and ending session");
            backend.force_start.store(false, Ordering::SeqCst);
            let _ = engine.pause(None).await;
            emit(off_dto(&backend, "Flip on when you go to bed or step away."));
            return;
        }
        let now = started.elapsed().as_secs();
        let ticked = {
            let mut store = backend.scheduler.lock().unwrap();
            runner
                .tick(now, Some(&mut store), today, window_start_minute)
                .await
        };
        match ticked {
            Ok(SessionState::Starting) => {
                emit(session_dto(
                    &backend,
                    true,
                    "starting",
                    "Starting",
                    expansion_note
                        .clone()
                        .unwrap_or_else(|| "Loading your first track.".into()),
                    None,
                    cap_minutes,
                ));
            }
            Ok(SessionState::Running) => {
                if runner.observed_loading() {
                    emit(session_dto(
                        &backend,
                        true,
                        "starting",
                        "Starting",
                        "Loading your next track.".into(),
                        None,
                        cap_minutes,
                    ));
                } else if runner.observed_playing() {
                    let pb = engine.current_playback().await.ok().flatten();
                    let meta = pb.as_ref().and_then(|pb| pb.track_id.as_ref())
                        .and_then(|id| names.get(id).cloned());
                    let mut dto = session_dto(
                        &backend,
                        true,
                        "playing",
                        "Totally listening",
                        expansion_note.clone().unwrap_or_else(|| {
                            format!("{} of {} min today.", backend.minutes_today(), cap_minutes)
                        }),
                        meta.as_ref().map(|m| m.0.clone()),
                        cap_minutes,
                    );
                    if let Some(m) = meta {
                        dto.now_artist = Some(m.1);
                        dto.now_image = m.2;
                        dto.now_duration_ms = Some(m.3);
                    }
                    dto.now_progress_ms = pb.and_then(|pb| pb.progress_ms);
                    emit(dto);
                } else {
                    emit(session_dto(
                        &backend,
                        true,
                        "paused",
                        "Paused",
                        "Paused from Spotify. Press play there to keep going, or flip off and on."
                            .into(),
                        None,
                        cap_minutes,
                    ));
                }
            }
            Ok(SessionState::Interrupted { reason, at_secs }) => {
                let force = backend.force_start.swap(false, Ordering::SeqCst);
                if force || runner.can_resume(now) {
                    eprintln!(
                        "session: resuming now (force={force}, afk elapsed={})",
                        runner.can_resume(now)
                    );
                    resolved_device = None;
                    match runner
                        .start(now, None, force, chrono::Utc::now().timestamp_millis())
                        .await
                    {
                        Ok(state) => {
                            eprintln!("session: resume result {state:?}");
                            if let SessionState::Interrupted { reason, at_secs } = state {
                                let dto = interrupted_dto(
                                    &backend, &engine, &runner, reason, at_secs, now,
                                    afk_secs, cap_minutes, &mut resolved_device,
                                )
                                .await;
                                emit(dto);
                            } else {
                                emit(session_dto(
                                    &backend,
                                    true,
                                    "starting",
                                    "Starting",
                                    "Loading your first track.".into(),
                                    None,
                                    cap_minutes,
                                ));
                            }
                        }
                        Err(e) => {
                            eprintln!("session: resume failed: {e}");
                            let _ = engine.pause(None).await;
                            emit(halt_dto(&e, &backend));
                            return;
                        }
                    }
                } else {
                    // Poll reality while yielded: track his
                    // playing/paused state so the AFK clock runs
                    // from his stop, and resume only after it.
                    match runner
                        .resume_if_clear(now, chrono::Utc::now().timestamp_millis())
                        .await
                    {
                        Ok(Some(state)) => {
                            eprintln!("session: prompt resume result {state:?}");
                            resolved_device = None;
                            if let SessionState::Interrupted { reason, at_secs } = state {
                                let dto = interrupted_dto(
                                    &backend, &engine, &runner, reason, at_secs, now,
                                    afk_secs, cap_minutes, &mut resolved_device,
                                )
                                .await;
                                emit(dto);
                            } else {
                                emit(session_dto(
                                    &backend,
                                    true,
                                    "starting",
                                    "Starting",
                                    "Loading your first track.".into(),
                                    None,
                                    cap_minutes,
                                ));
                            }
                        }
                        Ok(None) => {
                            let dto = interrupted_dto(
                                &backend, &engine, &runner, reason, at_secs, now,
                                afk_secs, cap_minutes, &mut resolved_device,
                            )
                            .await;
                            emit(dto);
                        }
                        Err(e) => {
                            eprintln!("session: yield check failed: {e}");
                            let _ = engine.pause(None).await;
                            emit(halt_dto(&e, &backend));
                            return;
                        }
                    }
                }
            }
            Ok(SessionState::Halted { reason }) => {
                let _ = engine.pause(None).await;
                emit(session_dto(
                    &backend,
                    false,
                    "halted",
                    "Halted",
                    reason,
                    None,
                    cap_minutes,
                ));
                return;
            }
            Ok(SessionState::Completed) => {
                eprintln!("session: completed");
                emit(off_dto(&backend, "Session done for today. The Larber clocked out."));
                return;
            }
            Ok(_) => {}
            Err(e) => {
                // One 429 is a cooldown, not a death: say waiting,
                // wait it out, keep the session. The detail used to
                // promise a retry that never happened.
                if let EngineError::RateLimited { retry_after_secs } = e {
                    let wait = retry_after_secs.unwrap_or(60).clamp(5, 300);
                    eprintln!("session: rate limited, cooling down {wait}s");
                    emit(session_dto(
                        &backend,
                        true,
                        "waiting",
                        "Cooling down",
                        format!("Spotify asked us to slow down. Trying again in {wait}s."),
                        None,
                        cap_minutes,
                    ));
                    let mut waited = 0;
                    while waited < wait
                        && !cancel.load(Ordering::SeqCst)
                        && backend.session_gen.load(Ordering::SeqCst) == session_gen
                    {
                        let step = (wait - waited).min(5);
                        tokio::time::sleep(std::time::Duration::from_secs(step)).await;
                        waited += step;
                    }
                    continue;
                }
                eprintln!("session: tick failed: {e}");
                let _ = engine.pause(None).await;
                emit(halt_dto(&e, &backend));
                return;
            }
        }
        poll_ms = runner.poll_interval_ms();
    }
}

/// Build the DTO for a yield: resolve the device name from the
/// evidence once, count the wait down honestly.
#[allow(clippy::too_many_arguments)]
async fn interrupted_dto(
    backend: &Backend,
    engine: &Arc<ProductionHybridEngine>,
    runner: &SessionRunner<'_, ProductionHybridEngine, AnyRefresher>,
    reason: InterruptReason,
    at_secs: u64,
    now_secs: u64,
    afk_secs: u64,
    cap_minutes: u32,
    resolved_device: &mut Option<(String, String)>,
) -> SessionDto {
    let evidence = runner.interrupt_evidence();
    let evidence_device_name = evidence.and_then(|e| e.device_name.clone());
    let device_name = match evidence.and_then(|e| e.device_id.as_ref()) {
        Some(id) => {
            if resolved_device.as_ref().map(|(k, _)| k) != Some(id) {
                let name = engine
                    .devices()
                    .await
                    .ok()
                    .and_then(|ds| {
                        ds.into_iter()
                            .find(|d| d.id.as_deref() == Some(id.as_str()))
                            .map(|d| d.name)
                    })
                    .unwrap_or_else(|| "another device".to_string());
                *resolved_device = Some((id.clone(), name));
            }
            resolved_device.as_ref().map(|(_, n)| n.as_str())
        }
        None => None,
    };
    let _ = at_secs;
    let wait_mins = runner
        .resume_wait_secs(now_secs)
        .map(|secs| ((secs + 59) / 60).max(1));
    let afk_mins = ((afk_secs + 59) / 60).max(1);
    let device_name = evidence_device_name.as_deref().or(device_name);
    let (state, label, detail) =
        interrupted_wording(reason, evidence, device_name, wait_mins, afk_mins);
    let mut dto = session_dto(
        backend, true, state, label, detail,
        evidence.and_then(|e| e.track_name.clone()), cap_minutes,
    );
    dto.now_device = device_name.map(|n| n.to_string());
    dto.now_progress_ms = evidence.and_then(|e| e.progress_ms);
    dto
}

#[tauri::command]
fn switch_off(state: State<'_, Backend>) -> SessionDto {
    eprintln!("session: flip off");
    state.session_gen.fetch_add(1, Ordering::SeqCst);
    state.session_cancel.store(true, Ordering::SeqCst);
    state.force_start.store(false, Ordering::SeqCst);
    let dto = off_dto(&state, "Flip on when you go to bed or step away.");
    *state.session.lock().unwrap() = dto.clone();
    dto
}

/// Start anyway: his flip was an explicit order, so a yield to his
/// own listening (or a stopped playback) can be overridden now
/// instead of waiting out the AFK delay. The session loop picks the
/// flag up within one tick and starts with force.
#[tauri::command]
fn switch_start_anyway(state: State<'_, Backend>) -> SessionDto {
    eprintln!("session: start anyway pressed");
    let mut dto = state.session.lock().unwrap().clone();
    if dto.on && (dto.state == "paused" || dto.state == "waiting") {
        state.force_start.store(true, Ordering::SeqCst);
        dto.state = "starting".into();
        dto.label = "Starting".into();
        dto.detail = "Taking over now.".into();
        *state.session.lock().unwrap() = dto.clone();
    }
    dto
}

#[tauri::command]
fn get_session(state: State<'_, Backend>) -> SessionDto {
    let mut dto = state.session.lock().unwrap().clone();
    dto.minutes_today = state.minutes_today();
    if let Some(name) = dto.track_name.clone() {
        let changed = state
            .settings()
            .last_played
            .map(|l| l.track_name != name)
            .unwrap_or(true);
        if changed {
            let last = LastPlayed {
                track_name: name,
                artist: dto.now_artist.clone(),
                image: dto.now_image.clone(),
                duration_ms: dto.now_duration_ms,
            };
            let _ = state.update_settings(|s| s.last_played = Some(last));
        }
    }
    if let Some(last) = state.settings().last_played {
        dto.last_track_name = Some(last.track_name);
        dto.last_artist = last.artist;
        dto.last_image = last.image;
        dto.last_duration_ms = last.duration_ms;
    }
    dto
}

// ---------- entry ----------

fn run_librespot_login_child() {
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    rt.block_on(async {
        let cfg = match AppConfig::from_env() {
            Ok(c) => c,
            Err(e) => {
                eprintln!("config error: {e}");
                std::process::exit(2);
            }
        };
        match LibrespotEngine::connect(&cfg.librespot).await {
            Ok(engine) => {
                println!("LARP_LOGIN_OK");
                engine.shutdown();
            }
            Err(e) => {
                eprintln!("login failed: {e}");
                std::process::exit(1);
            }
        }
    });
}

fn main() {
    // WebKitGTK DMA-BUF rendering thrashes on some NVIDIA setups and
    // makes the whole desktop feel laggy, mouse included, while CPU
    // and RAM look innocent. The shared-memory path is plenty for
    // this small window. Respect an explicit user setting.
    #[cfg(target_os = "linux")]
    if std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none() {
        std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
    }
    if std::env::args().any(|a| a == "--librespot-login") {
        run_librespot_login_child();
        return;
    }

    let home = std::env::var_os("HOME").map(PathBuf::from);
    let env_map: HashMap<String, String> = std::env::vars().collect();
    let state_dir = resolve_state_dir(&env_map, home.as_deref());
    let settings = GuiSettings::load(&state_dir);
    let mut scheduler = SchedulerStore::open(&state_dir).expect("scheduler store opens");
    if scheduler.state.habits_profile.is_none() {
        let _ = scheduler.ensure_habits_profile(settings.habits_seed);
        let _ = scheduler.save();
    }
    let store: Arc<dyn TokenStore> = Arc::new(KeyringTokenStore::new());
    let backend = Backend {
        state_dir,
        settings: Mutex::new(settings),
        store,
        engine: tokio::sync::Mutex::new(None),
        pending_login: tokio::sync::Mutex::new(None),
        login_child: Mutex::new(None),
        scheduler: Mutex::new(scheduler),
        session: Mutex::new(SessionDto::default()),
        session_cancel: Arc::new(AtomicBool::new(false)),
        session_gen: Arc::new(AtomicU64::new(0)),
        force_start: Arc::new(AtomicBool::new(false)),
        expansion_cache: Arc::new(Mutex::new(HashMap::new())),
        preview_player: preview::PreviewPlayer::default(),
    };

    tauri::Builder::default()
        .manage(backend)
        .setup(|app| {
            // Restore the size he left the window at, then keep saving
            // it (throttled while resizing, once more on close).
            let dir = app.state::<Backend>().state_dir.clone();
            if let Some(window) = app.get_webview_window("main") {
                if let Some((w, h)) = load_window_size(&dir) {
                    let _ = window.set_size(tauri::LogicalSize::new(w, h));
                }
                let pending: Arc<Mutex<Option<(f64, f64)>>> =
                    Arc::new(Mutex::new(None));
                let last_write: Arc<Mutex<std::time::Instant>> =
                    Arc::new(Mutex::new(std::time::Instant::now()));
                let win = window.clone();
                window.on_window_event(move |event| match event {
                    tauri::WindowEvent::Resized(size) => {
                        if size.width == 0 || size.height == 0 {
                            return;
                        }
                        let scale = win.scale_factor().unwrap_or(1.0);
                        let logical = size.to_logical::<f64>(scale);
                        *pending.lock().unwrap() =
                            Some((logical.width, logical.height));
                        let mut lw = last_write.lock().unwrap();
                        if lw.elapsed() >= std::time::Duration::from_secs(2) {
                            *lw = std::time::Instant::now();
                            if let Some((w, h)) = *pending.lock().unwrap() {
                                save_window_size(&dir, w, h);
                            }
                        }
                    }
                    tauri::WindowEvent::CloseRequested { .. } => {
                        if let Some((w, h)) = *pending.lock().unwrap() {
                            save_window_size(&dir, w, h);
                        }
                    }
                    _ => {}
                });
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_setup_status,
            save_client_id,
            skip_client_id,
            catalog_login_begin,
            catalog_login_finish,
            catalog_login_submit,
            catalog_test,
            open_url,
            copy_text,
            complete_setup,
            playback_login_start,
            playback_login_poll,
            playback_login_submit,
            search,
            get_picks,
            save_picks,
            get_preview_cache,
            cache_preview,
            preview_warm,
            preview_play,
            preview_stop,
            get_plan,
            set_target,
            get_settings,
            save_settings,
            shuffle_rhythm,
            sign_out_playback,
            sign_out_catalog,
            import_spotify_data,
            get_top_stuff,
            artwork,
            get_larp,
            save_larp_card,
            switch_on,
            switch_off,
            switch_start_anyway,
            get_session
        ])
        .run(tauri::generate_context!())
        .expect("error while running spotifylarped");
}

#[cfg(test)]
mod expansion_tests {
    use super::*;
    use spotifylarped_engine::engine::{Album, Artist, SearchPage};
    use std::sync::atomic::AtomicUsize;

    /// Catalog fake with a fixed per-call delay, so sequential
    /// versus parallel expansion is measurable, and a call counter
    /// so cache hits are provable.
    struct SlowEngine {
        delay: std::time::Duration,
        calls: AtomicUsize,
        fail_id: Option<String>,
    }

    impl SlowEngine {
        fn track(id: &str) -> spotifylarped_engine::Track {
            spotifylarped_engine::Track {
                id: id.to_string(),
                name: format!("Song {id}"),
                artists: vec!["Artist".to_string()],
                album_name: None,
                duration_ms: 200_000,
                explicit: false,
                popularity: None,
                image_url: None,
                preview_url: None,
            }
        }
        async fn expand(&self, id: &str) -> Result<Vec<spotifylarped_engine::Track>, EngineError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(self.delay).await;
            if self.fail_id.as_deref() == Some(id) {
                return Err(EngineError::Api {
                    status: 403,
                    body: "Forbidden".to_string(),
                    retry_after_secs: None,
                });
            }
            Ok(vec![Self::track(&format!("{id}-a")), Self::track(&format!("{id}-b"))])
        }
    }

    impl SpotifyEngine for SlowEngine {
        fn backend_name(&self) -> &str {
            "slow-fake"
        }
        async fn search_artists(
            &self,
            _q: &str,
            _l: u32,
            _o: u32,
        ) -> Result<SearchPage<Artist>, EngineError> {
            Err(EngineError::Unsupported("fake".into()))
        }
        async fn search_tracks(
            &self,
            _q: &str,
            _l: u32,
            _o: u32,
        ) -> Result<SearchPage<spotifylarped_engine::Track>, EngineError> {
            Err(EngineError::Unsupported("fake".into()))
        }
        async fn search_albums(
            &self,
            _q: &str,
            _l: u32,
            _o: u32,
        ) -> Result<SearchPage<Album>, EngineError> {
            Err(EngineError::Unsupported("fake".into()))
        }
        async fn artist_top_tracks(
            &self,
            artist_id: &str,
            _market: &str,
        ) -> Result<Vec<spotifylarped_engine::Track>, EngineError> {
            self.expand(artist_id).await
        }
        async fn album_tracks(
            &self,
            album_id: &str,
            _l: u32,
            _o: u32,
        ) -> Result<SearchPage<spotifylarped_engine::Track>, EngineError> {
            let items = self.expand(album_id).await?;
            Ok(SearchPage {
                total: items.len() as u32,
                limit: 50,
                offset: 0,
                items,
            })
        }
    }

    fn pick(kind: &str, id: &str, name: &str) -> PickDto {
        PickDto {
            kind: kind.to_string(),
            id: id.to_string(),
            name: name.to_string(),
            subtitle: "Artist - Album".to_string(),
            image_url: None,
            duration_ms: Some(200_000),
            preview_url: None,
            artist: None,
        }
    }

    fn sample_picks() -> Vec<PickDto> {
        // His 2026-12-10 shape: five tracks, four albums, five artists.
        let mut v: Vec<PickDto> = (0..5)
            .map(|i| pick("track", &format!("track{i}"), &format!("Track {i}")))
            .collect();
        v.extend((0..4).map(|i| pick("album", &format!("album{i}"), &format!("Album {i}"))));
        v.extend((0..5).map(|i| pick("artist", &format!("artist{i}"), &format!("Artist {i}"))));
        v
    }

    #[tokio::test]
    async fn expansion_is_parallel_then_cached() {
        let engine = Arc::new(SlowEngine {
            delay: std::time::Duration::from_millis(300),
            calls: AtomicUsize::new(0),
            fail_id: None,
        });
        let cache: ExpansionCache = Mutex::new(HashMap::new());
        let picks = sample_picks();

        // Cold: nine network picks at 300ms each. Sequential was
        // 2.7s of pure delay (six seconds live with the refused
        // top-tracks round trips); parallel is one delay deep.
        let started = std::time::Instant::now();
        let cold = expand_picks(engine.clone(), &picks, "US", &cache).await;
        let cold_ms = started.elapsed().as_millis();
        assert!(cold.failed.is_empty(), "failed: {:?}", cold.failed);
        assert_eq!(cold.fetched, 9);
        assert_eq!(cold.cached, 0);
        assert_eq!(cold.picks.len(), 5 + 9 * 2);
        assert!(cold_ms < 1200, "cold expansion took {cold_ms}ms");
        assert_eq!(engine.calls.load(Ordering::SeqCst), 9);

        // Warm: repeat flip skips the network entirely.
        let started = std::time::Instant::now();
        let warm = expand_picks(engine.clone(), &picks, "US", &cache).await;
        let warm_ms = started.elapsed().as_millis();
        assert_eq!(warm.cached, 9);
        assert_eq!(warm.fetched, 0);
        assert_eq!(warm.picks.len(), cold.picks.len());
        assert!(warm_ms < 200, "warm expansion took {warm_ms}ms");
        assert_eq!(engine.calls.load(Ordering::SeqCst), 9, "warm flip hit network");
        eprintln!("expansion timing: cold {cold_ms}ms, warm {warm_ms}ms");
    }

    #[tokio::test]
    async fn expansion_failure_still_names_the_pick() {
        let engine = Arc::new(SlowEngine {
            delay: std::time::Duration::from_millis(10),
            calls: AtomicUsize::new(0),
            fail_id: Some("artist1".to_string()),
        });
        let cache: ExpansionCache = Mutex::new(HashMap::new());
        let out = expand_picks(engine, &sample_picks(), "US", &cache).await;
        assert_eq!(out.failed, vec!["Artist 1".to_string()]);
        assert_eq!(
            out.reasons,
            vec!["Spotify will not serve that endpoint for this app"]
        );
        assert_eq!(out.picks.len(), 5 + 8 * 2);
    }

    #[test]
    fn active_hours_window_crosses_midnight() {
        // The shipped shape: 20:00 for 480 minutes, ends 04:00.
        let inside = |m: u32| window_state(m, 20 * 60, 480);
        assert_eq!(
            inside(20 * 60),
            WindowState::Inside { remaining_minutes: 480 }
        );
        assert_eq!(
            inside(23 * 60),
            WindowState::Inside { remaining_minutes: 300 }
        );
        assert_eq!(
            inside(2 * 60),
            WindowState::Inside { remaining_minutes: 120 }
        );
        assert_eq!(
            inside(3 * 60 + 59),
            WindowState::Inside { remaining_minutes: 1 }
        );
        assert_eq!(
            inside(4 * 60),
            WindowState::Before { wait_minutes: 960 }
        );
        assert_eq!(
            inside(19 * 60),
            WindowState::Before { wait_minutes: 60 }
        );
        // A plain daytime window behaves the same way.
        assert_eq!(
            window_state(10 * 60, 9 * 60, 120),
            WindowState::Inside { remaining_minutes: 60 }
        );
        assert_eq!(
            window_state(8 * 60, 9 * 60, 120),
            WindowState::Before { wait_minutes: 60 }
        );
    }

    struct LibraryFake {
        library: Result<Vec<spotifylarped_engine::Track>, &'static str>,
        top: Vec<spotifylarped_engine::Track>,
    }

    impl SpotifyEngine for LibraryFake {
        fn backend_name(&self) -> &str {
            "library-fake"
        }
        async fn search_artists(
            &self,
            _q: &str,
            _l: u32,
            _o: u32,
        ) -> Result<SearchPage<Artist>, EngineError> {
            Err(EngineError::Unsupported("fake".into()))
        }
        async fn search_tracks(
            &self,
            _q: &str,
            _l: u32,
            _o: u32,
        ) -> Result<SearchPage<spotifylarped_engine::Track>, EngineError> {
            Err(EngineError::Unsupported("fake".into()))
        }
        async fn search_albums(
            &self,
            _q: &str,
            _l: u32,
            _o: u32,
        ) -> Result<SearchPage<Album>, EngineError> {
            Err(EngineError::Unsupported("fake".into()))
        }
        async fn artist_top_tracks(
            &self,
            _a: &str,
            _m: &str,
        ) -> Result<Vec<spotifylarped_engine::Track>, EngineError> {
            Err(EngineError::Unsupported("fake".into()))
        }
        async fn album_tracks(
            &self,
            _a: &str,
            _l: u32,
            _o: u32,
        ) -> Result<SearchPage<spotifylarped_engine::Track>, EngineError> {
            Err(EngineError::Unsupported("fake".into()))
        }
        async fn library_tracks(
            &self,
            _l: u32,
        ) -> Result<Vec<spotifylarped_engine::Track>, EngineError> {
            self.library
                .clone()
                .map_err(|e| EngineError::Api { status: 403, body: e.into(), retry_after_secs: None })
        }
        async fn top_tracks(
            &self,
            _l: u32,
        ) -> Result<Vec<spotifylarped_engine::Track>, EngineError> {
            Ok(self.top.clone())
        }
    }

    #[tokio::test]
    async fn library_mix_source_falls_back_honestly() {
        let liked = vec![SlowEngine::track("liked1")];
        let top = vec![SlowEngine::track("top1"), SlowEngine::track("top2")];
        // Liked songs answer: they are the mix source.
        let (tracks, source) = fetch_library(&LibraryFake {
            library: Ok(liked.clone()),
            top: top.clone(),
        })
        .await;
        assert_eq!(source, "liked songs");
        assert_eq!(tracks.len(), 1);
        // Old login without the library scope: most played stand in.
        let (tracks, source) = fetch_library(&LibraryFake {
            library: Err("insufficient scope"),
            top: top.clone(),
        })
        .await;
        assert_eq!(source, "most played");
        assert_eq!(tracks.len(), 2);
        // Nothing answers: no mix, and the source says so.
        let (tracks, source) = fetch_library(&LibraryFake {
            library: Err("insufficient scope"),
            top: Vec::new(),
        })
        .await;
        assert_eq!(source, "none");
        assert!(tracks.is_empty());
    }
}
