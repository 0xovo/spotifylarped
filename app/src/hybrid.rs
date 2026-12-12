//! Hybrid composition: librespot plays, the Web API picks.
//!
//! Playback and login work best on
//! librespot. Artist and album search, though,
//! cannot be had on the librespot session by any honest route
//! (context-resolve is track-only; the login5 token is 429-saturated
//! against the Web API; searchview answers 400; the web-player route
//! needs Spotify's embedded TOTP secret, which we do not extract).
//! The Web API backend has the full catalog but needs the user's own
//! client ID. Hybrid composes the two behind the same trait seam:
//!
//! - search_artists / search_albums / artist_top_tracks / album_tracks
//!   -> the Web API backend (rspotify + PKCE + keyring)
//! - search_tracks -> librespot (context-resolve)
//! - every PlaybackEngine method -> librespot
//!
//! The two auths are fully independent. Librespot runs on its cached
//! credentials; the catalog runs on the PKCE token in the keyring.
//! Neither is consulted by the other: a missing or expired catalog
//! token can never stop playback, and a librespot failure can never
//! break catalog search. Catalog calls pass through the same policy
//! choke point the player runner uses (player::policy::ApiPolicy: 401
//! refresh-once, 429 cooldown, restriction-403 halt), with the
//! catalog's own policy instance and the Web API token refresher.
//!
//! When no client ID is configured, the composition still builds,
//! with the catalog side absent: artist/album operations return
//! EngineError::CatalogSetupRequired (NOT Unsupported - the operation
//! exists, a one-time setup unlocks it, and the UI wizard keys off
//! this variant) while tracks and playback run librespot-only.

use crate::app_config::AppConfig;
use crate::engine::{
    Album, Artist, Device, PlayRequest, PlaybackEngine, PlaybackState, SearchPage, SpotifyEngine,
    Track,
};
use crate::error::{EngineError, Result};
use crate::librespot_engine::LibrespotEngine;
use crate::player::policy::{ApiPolicy, PolicyAction};
use crate::player::{AuthTokenRefresher, TokenRefresher};
use crate::rspotify_engine::RspotifyEngine;
use crate::token_store::TokenStore;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// Setup message when no client ID is configured at all.
pub const SETUP_MESSAGE_NO_CLIENT_ID: &str = "artist and album picking needs the one-time Spotify client ID setup: register a free app at developer.spotify.com, then set SPOTIFYLARPED_CLIENT_ID (or add client_id to the config file) and log in once; playback and track search keep working without it";

/// Setup message when a client ID is configured but the one-time Web
/// API login has not been completed (or its token is unavailable).
pub const SETUP_MESSAGE_LOGIN_REQUIRED: &str = "artist and album picking needs the one-time Web API login for the configured client ID to be completed; playback and track search keep working without it";

enum CatalogSide<C> {
    Ready(C),
    SetupRequired(String),
}

/// The hybrid engine: one catalog backend + one playback backend
/// behind the single SpotifyEngine + PlaybackEngine seam, so the
/// scheduler, session runner and future UI see exactly one engine.
///
/// Generic over both sides and the catalog token refresher, mirroring
/// the session runner's generics; production wiring is
/// `ProductionHybridEngine` via `build_hybrid_engine` below.
pub struct HybridEngine<C, P, R> {
    catalog: CatalogSide<C>,
    playback: P,
    refresher: Option<R>,
    policy: Mutex<ApiPolicy>,
    started: Instant,
}

impl<C, P, R> HybridEngine<C, P, R>
where
    C: PlaybackEngine,
    P: PlaybackEngine,
    R: TokenRefresher,
{
    /// Full hybrid: catalog present, playback present.
    pub fn new(playback: P, catalog: C, refresher: Option<R>) -> Self {
        Self {
            catalog: CatalogSide::Ready(catalog),
            playback,
            refresher,
            policy: Mutex::new(ApiPolicy::default()),
            started: Instant::now(),
        }
    }

    /// Librespot-only operation: no catalog backend exists yet.
    /// Artist/album operations return CatalogSetupRequired carrying
    /// `setup_message`; tracks and playback are unaffected.
    pub fn without_catalog(playback: P, setup_message: impl Into<String>) -> Self {
        Self {
            catalog: CatalogSide::SetupRequired(setup_message.into()),
            playback,
            refresher: None,
            policy: Mutex::new(ApiPolicy::default()),
            started: Instant::now(),
        }
    }

    /// The playback side, for diagnostics (device name, backend name).
    pub fn playback_engine(&self) -> &P {
        &self.playback
    }

    /// The catalog side when it exists.
    pub fn catalog_engine(&self) -> Option<&C> {
        match &self.catalog {
            CatalogSide::Ready(c) => Some(c),
            CatalogSide::SetupRequired(_) => None,
        }
    }

    /// The setup message when the catalog side is absent.
    pub fn catalog_setup_message(&self) -> Option<&str> {
        match &self.catalog {
            CatalogSide::Ready(_) => None,
            CatalogSide::SetupRequired(msg) => Some(msg),
        }
    }

    fn now_secs(&self) -> u64 {
        self.started.elapsed().as_secs()
    }

    /// The catalog choke point: the runner's with_policy rules (401
    /// refresh-once via the catalog refresher + token swap, 429
    /// cooldown gated locally, restriction-403 halt) applied to
    /// catalog calls, with a catalog-private policy instance. A halt
    /// surfaces as the typed Restricted error - there is no session
    /// here to end - and nothing in here touches the playback side.
    async fn with_catalog_policy<'a, T, F, Fut>(&'a self, mut f: F) -> Result<T>
    where
        F: FnMut(&'a C) -> Fut,
        Fut: Future<Output = Result<T>> + 'a,
    {
        let catalog = match &self.catalog {
            CatalogSide::Ready(c) => c,
            CatalogSide::SetupRequired(msg) => {
                return Err(EngineError::CatalogSetupRequired(msg.clone()));
            }
        };
        let now_secs = self.now_secs();
        self.policy.lock().unwrap().gate(now_secs)?;
        let mut refreshed = false;
        loop {
            match f(catalog).await {
                Ok(value) => {
                    self.policy.lock().unwrap().on_success();
                    return Ok(value);
                }
                Err(err) => {
                    let action = self.policy.lock().unwrap().on_error(&err, now_secs);
                    match action {
                        PolicyAction::RetryAfterRefresh if !refreshed => {
                            refreshed = true;
                            let refresher = self.refresher.as_ref().ok_or_else(|| {
                                EngineError::Auth(
                                    "spotify catalog returned 401 and no token refresher is configured"
                                        .into(),
                                )
                            })?;
                            let token = refresher.refresh_access_token().await?;
                            catalog.set_access_token(&token)?;
                        }
                        PolicyAction::RetryAfterRefresh => return Err(err),
                        PolicyAction::Cooldown { until_secs } => {
                            return Err(EngineError::RateLimited {
                                retry_after_secs: Some(until_secs.saturating_sub(now_secs)),
                            });
                        }
                        PolicyAction::Halt(reason) => {
                            return Err(EngineError::Restricted(reason));
                        }
                        PolicyAction::Fail => return Err(err),
                    }
                }
            }
        }
    }
}

impl<C, P, R> SpotifyEngine for HybridEngine<C, P, R>
where
    C: PlaybackEngine,
    P: PlaybackEngine,
    R: TokenRefresher,
{
    fn backend_name(&self) -> &str {
        "hybrid"
    }

    async fn search_artists(
        &self,
        query: &str,
        limit: u32,
        offset: u32,
    ) -> Result<SearchPage<Artist>> {
        self.with_catalog_policy(|c| {
            let query = query.to_string();
            async move { c.search_artists(&query, limit, offset).await }
        })
        .await
    }

    async fn search_tracks(
        &self,
        query: &str,
        limit: u32,
        offset: u32,
    ) -> Result<SearchPage<Track>> {
        // Tracks stay on the playback side (librespot context-resolve):
        // no catalog policy, no catalog auth, ever.
        let mut page = self.playback.search_tracks(query, limit, offset).await?;
        // Artwork and previews only: when the playback side came back
        // without a cover (or a preview clip) for a track and the
        // catalog side is connected, borrow what the catalog has for
        // the same track id from its answer to the same query. Best
        // effort by design: any catalog trouble leaves the results
        // exactly as they were, and a search never fails over a
        // picture or a preview.
        if page
            .items
            .iter()
            .any(|t| t.image_url.is_none() || t.preview_url.is_none())
        {
            if let CatalogSide::Ready(catalog) = &self.catalog {
                if let Ok(cat) = catalog.search_tracks(query, limit, offset).await {
                    let covers: std::collections::HashMap<&str, &str> = cat
                        .items
                        .iter()
                        .filter_map(|t| t.image_url.as_deref().map(|u| (t.id.as_str(), u)))
                        .collect();
                    let previews: std::collections::HashMap<&str, &str> = cat
                        .items
                        .iter()
                        .filter_map(|t| t.preview_url.as_deref().map(|u| (t.id.as_str(), u)))
                        .collect();
                    for t in &mut page.items {
                        if t.image_url.is_none() {
                            if let Some(u) = covers.get(t.id.as_str()) {
                                t.image_url = Some(u.to_string());
                            }
                        }
                        if t.preview_url.is_none() {
                            if let Some(u) = previews.get(t.id.as_str()) {
                                t.preview_url = Some(u.to_string());
                            }
                        }
                    }
                }
            }
        }
        Ok(page)
    }

    async fn search_albums(
        &self,
        query: &str,
        limit: u32,
        offset: u32,
    ) -> Result<SearchPage<Album>> {
        self.with_catalog_policy(|c| {
            let query = query.to_string();
            async move { c.search_albums(&query, limit, offset).await }
        })
        .await
    }

    async fn top_artists(&self, limit: u32) -> Result<Vec<Artist>> {
        self.with_catalog_policy(|c| async move { c.top_artists(limit).await })
            .await
    }

    async fn top_tracks(&self, limit: u32) -> Result<Vec<Track>> {
        self.with_catalog_policy(|c| async move { c.top_tracks(limit).await })
            .await
    }

    async fn library_tracks(&self, limit: u32) -> Result<Vec<Track>> {
        self.with_catalog_policy(|c| async move { c.library_tracks(limit).await })
            .await
    }

    fn top_tracks_refused(&self) -> bool {
        self.catalog_engine()
            .map(|c| c.top_tracks_refused())
            .unwrap_or(false)
    }

    fn set_top_tracks_refused(&self, refused: bool) {
        if let Some(c) = self.catalog_engine() {
            c.set_top_tracks_refused(refused);
        }
    }

    async fn artist_top_tracks(&self, artist_id: &str, market: &str) -> Result<Vec<Track>> {
        self.with_catalog_policy(|c| {
            let artist_id = artist_id.to_string();
            let market = market.to_string();
            async move { c.artist_top_tracks(&artist_id, &market).await }
        })
        .await
    }

    async fn album_tracks(
        &self,
        album_id: &str,
        limit: u32,
        offset: u32,
    ) -> Result<SearchPage<Track>> {
        self.with_catalog_policy(|c| {
            let album_id = album_id.to_string();
            async move { c.album_tracks(&album_id, limit, offset).await }
        })
        .await
    }
}

impl<C, P, R> PlaybackEngine for HybridEngine<C, P, R>
where
    C: PlaybackEngine,
    P: PlaybackEngine,
    R: TokenRefresher,
{
    async fn devices(&self) -> Result<Vec<Device>> {
        self.playback.devices().await
    }

    async fn transfer_playback(&self, device_id: &str, force_play: bool) -> Result<()> {
        self.playback.transfer_playback(device_id, force_play).await
    }

    /// The librespot side only ever sees its own device and refuses
    /// transfers to any other, so handing his song back to his
    /// phone/desktop/web goes through the catalog side's Web API
    /// device list and transfer endpoint. No catalog login means
    /// no visible target: Ok(None), the plain yield stands.
    async fn hand_back_playback(
        &self,
        own_device_id: Option<&str>,
    ) -> Result<Option<crate::engine::Device>> {
        let devices = match self
            .with_catalog_policy(|catalog| catalog.devices())
            .await
        {
            Ok(devices) => devices,
            Err(err) => {
                eprintln!("session: hand-back device list unavailable: {err}");
                return Ok(None);
            }
        };
        let Some(target) = crate::engine::pick_hand_back_device(&devices, own_device_id) else {
            return Ok(None);
        };
        let target = target.clone();
        let id = target.id.clone().unwrap();
        self.with_catalog_policy(|catalog| catalog.transfer_playback(&id, true))
            .await?;
        Ok(Some(target))
    }

    async fn current_playback(&self) -> Result<Option<PlaybackState>> {
        self.playback.current_playback().await
    }

    async fn play(&self, request: &PlayRequest, device_id: Option<&str>) -> Result<()> {
        self.playback.play(request, device_id).await
    }

    async fn pause(&self, device_id: Option<&str>) -> Result<()> {
        self.playback.pause(device_id).await
    }

    async fn deactivate(&self) -> Result<()> {
        self.playback.deactivate().await
    }

    async fn next_track(&self, device_id: Option<&str>) -> Result<()> {
        self.playback.next_track(device_id).await
    }

    async fn previous_track(&self, device_id: Option<&str>) -> Result<()> {
        self.playback.previous_track(device_id).await
    }

    async fn seek(&self, position_ms: u64, device_id: Option<&str>) -> Result<()> {
        self.playback.seek(position_ms, device_id).await
    }

    async fn set_volume(&self, percent: u32, device_id: Option<&str>) -> Result<()> {
        self.playback.set_volume(percent, device_id).await
    }

    async fn enqueue(&self, uri: &str, device_id: Option<&str>) -> Result<()> {
        self.playback.enqueue(uri, device_id).await
    }

    fn set_access_token(&self, token: &str) -> Result<()> {
        // The runner's refresh path targets playback; the catalog side
        // has its own refresher + swap inside with_catalog_policy.
        self.playback.set_access_token(token)
    }
}

/// The production composition: rspotify catalog + librespot playback +
/// the keyring-backed Web API token refresher.
pub type ProductionHybridEngine =
    HybridEngine<RspotifyEngine, LibrespotEngine, AuthTokenRefresher>;

/// Build the production hybrid engine from app config.
///
/// Playback side: librespot from cached credentials only. If none
/// exist this returns an Auth error, because the librespot login is a
/// human step the caller (today the smoke bin, later the UI) runs
/// first; silently blocking on stdin here would be wrong.
///
/// Catalog side: present exactly when AppConfig carries a Web API
/// config AND the token store holds a token. Client ID configured but
/// no login yet - or the store cannot be read - yields the typed
/// CatalogSetupRequired state instead of failing the build: playback
/// must never depend on catalog setup.
pub async fn build_hybrid_engine(
    app: &AppConfig,
    store: Arc<dyn TokenStore>,
) -> Result<ProductionHybridEngine> {
    let playback = LibrespotEngine::connect_cached(&app.librespot)
        .await?
        .ok_or_else(|| {
            EngineError::Auth(
                "no cached librespot credentials: run the librespot login first (playback sign-in is independent of catalog setup)"
                    .into(),
            )
        })?;

    let Some(webapi) = &app.webapi else {
        return Ok(HybridEngine::without_catalog(
            playback,
            SETUP_MESSAGE_NO_CLIENT_ID,
        ));
    };
    let refresher = AuthTokenRefresher::new(webapi.clone(), store.clone());
    match store.load() {
        Ok(Some(token)) => Ok(HybridEngine::new(
            playback,
            RspotifyEngine::new(webapi, &token),
            Some(refresher),
        )),
        Ok(None) => Ok(HybridEngine::without_catalog(
            playback,
            SETUP_MESSAGE_LOGIN_REQUIRED,
        )),
        Err(e) => Ok(HybridEngine::without_catalog(
            playback,
            format!("{SETUP_MESSAGE_LOGIN_REQUIRED} (token store: {e})"),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::player::mock::{device, MockEngine, ScriptedFailure};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct StubRefresher {
        token: String,
        fail: bool,
        calls: AtomicUsize,
    }

    impl StubRefresher {
        fn ok(token: &str) -> Self {
            Self {
                token: token.to_string(),
                fail: false,
                calls: AtomicUsize::new(0),
            }
        }
    }

    impl TokenRefresher for StubRefresher {
        async fn refresh_access_token(&self) -> Result<String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self.fail {
                Err(EngineError::Auth("stub refresh failed".into()))
            } else {
                Ok(self.token.clone())
            }
        }
    }

    fn artist(id: &str, name: &str) -> Artist {
        Artist {
            id: id.to_string(),
            name: name.to_string(),
            genres: Vec::new(),
            popularity: None,
            followers: None,
            image_url: None,
        }
    }

    fn album(id: &str, name: &str) -> Album {
        Album {
            id: id.to_string(),
            name: name.to_string(),
            artists: Vec::new(),
            release_date: None,
            total_tracks: None,
            image_url: None,
        }
    }

    fn track(id: &str, name: &str) -> Track {
        Track {
            id: id.to_string(),
            name: name.to_string(),
            artists: vec!["someone".to_string()],
            album_name: None,
            duration_ms: 60_000,
            explicit: false,
            popularity: None,
            image_url: None,
            preview_url: None,
        }
    }

    type TestHybrid = HybridEngine<MockEngine, MockEngine, StubRefresher>;

    fn full_hybrid() -> TestHybrid {
        let catalog = MockEngine::new();
        catalog.set_artists(vec![artist("a1", "Catalog Artist")]);
        catalog.set_albums(vec![album("al1", "Catalog Album")]);
        catalog.set_tracks(vec![track("tX", "Catalog Side Track")]);
        catalog.set_top_tracks(vec![track("t9", "Top Track")]);
        catalog.set_album_tracks(vec![track("t8", "Album Track")]);
        let playback = MockEngine::new();
        playback.set_artists(vec![artist("aX", "Playback Side Artist")]);
        playback.set_tracks(vec![track("t1", "Playback Side Track")]);
        playback.set_devices(vec![device("d1", true)]);
        HybridEngine::new(playback, catalog, None)
    }

    #[tokio::test]
    async fn artists_and_albums_route_to_catalog() {
        let engine = full_hybrid();
        let artists = engine.search_artists("x", 10, 0).await.unwrap();
        assert_eq!(artists.items, vec![artist("a1", "Catalog Artist")]);
        let albums = engine.search_albums("x", 10, 0).await.unwrap();
        assert_eq!(albums.items, vec![album("al1", "Catalog Album")]);
        let catalog = engine.catalog_engine().unwrap();
        assert!(catalog
            .calls()
            .iter()
            .any(|c| c.starts_with("search_artists")));
        assert!(catalog
            .calls()
            .iter()
            .any(|c| c.starts_with("search_albums")));
        assert!(engine
            .playback_engine()
            .calls()
            .iter()
            .all(|c| !c.starts_with("search_artists") && !c.starts_with("search_albums")));
    }

    #[tokio::test]
    async fn tracks_and_playback_route_to_playback_side() {
        let engine = full_hybrid();
        let tracks = engine.search_tracks("x", 10, 0).await.unwrap();
        assert_eq!(tracks.items, vec![track("t1", "Playback Side Track")]);
        let devices = engine.devices().await.unwrap();
        assert_eq!(devices.len(), 1);
        engine
            .play(&PlayRequest::uris(vec!["spotify:track:t1".into()]), None)
            .await
            .unwrap();
        // Playback never touches the catalog. Track search may consult
        // it for artwork only (both sides carry no covers in this test,
        // so nothing changes hands).
        assert!(engine
            .catalog_engine()
            .unwrap()
            .calls()
            .iter()
            .all(|c| c.starts_with("search_tracks")));
        assert!(engine
            .playback_engine()
            .calls()
            .iter()
            .any(|c| c.starts_with("play:")));
    }

    #[tokio::test]
    async fn detail_lookups_route_to_catalog() {
        let engine = full_hybrid();
        let top = engine.artist_top_tracks("a1", "SA").await.unwrap();
        assert_eq!(top, vec![track("t9", "Top Track")]);
        let album_tracks = engine.album_tracks("al1", 10, 0).await.unwrap();
        assert_eq!(album_tracks.items, vec![track("t8", "Album Track")]);
        assert!(engine.playback_engine().calls().is_empty());
    }

    #[tokio::test]
    async fn missing_client_id_yields_setup_error_and_playback_unaffected() {
        let playback = MockEngine::new();
        playback.set_tracks(vec![track("t1", "Playback Side Track")]);
        playback.set_devices(vec![device("d1", true)]);
        let engine: TestHybrid =
            HybridEngine::without_catalog(playback, SETUP_MESSAGE_NO_CLIENT_ID);
        assert_eq!(
            engine.catalog_setup_message(),
            Some(SETUP_MESSAGE_NO_CLIENT_ID)
        );
        for result in [
            engine.search_artists("x", 10, 0).await.map(|_| ()),
            engine.search_albums("x", 10, 0).await.map(|_| ()),
            engine.album_tracks("al1", 10, 0).await.map(|_| ()),
        ] {
            match result {
                Err(EngineError::CatalogSetupRequired(msg)) => {
                    assert!(msg.contains("client ID"), "message: {msg}");
                }
                other => panic!("expected CatalogSetupRequired, got {other:?}"),
            }
        }
        match engine.artist_top_tracks("a1", "SA").await {
            Err(EngineError::CatalogSetupRequired(_)) => {}
            other => panic!("expected CatalogSetupRequired, got {other:?}"),
        }
        // Librespot-only operation keeps working.
        assert_eq!(engine.search_tracks("x", 10, 0).await.unwrap().items.len(), 1);
        assert_eq!(engine.devices().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn catalog_failure_does_not_poison_playback() {
        let engine = full_hybrid();
        engine
            .catalog_engine()
            .unwrap()
            .push_failure("search_artists", ScriptedFailure::new(500, "boom", None));
        match engine.search_artists("x", 10, 0).await {
            Err(EngineError::Api { status: 500, .. }) => {}
            other => panic!("expected Api 500, got {other:?}"),
        }
        // Playback and track search are untouched by the catalog failure.
        engine
            .play(&PlayRequest::uris(vec!["spotify:track:t1".into()]), None)
            .await
            .unwrap();
        assert_eq!(engine.devices().await.unwrap().len(), 1);
        assert_eq!(engine.search_tracks("x", 10, 0).await.unwrap().items.len(), 1);
    }

    #[tokio::test]
    async fn catalog_401_refreshes_once_and_retries() {
        let catalog = MockEngine::new();
        catalog.set_artists(vec![artist("a1", "Catalog Artist")]);
        catalog.push_failure(
            "search_artists",
            ScriptedFailure::new(401, "token expired", None),
        );
        let playback = MockEngine::new();
        let refresher = StubRefresher::ok("fresh-token");
        let engine = HybridEngine::new(playback, catalog, Some(refresher));
        let artists = engine.search_artists("x", 10, 0).await.unwrap();
        assert_eq!(artists.items, vec![artist("a1", "Catalog Artist")]);
        let catalog = engine.catalog_engine().unwrap();
        assert_eq!(catalog.token_swaps(), vec!["fresh-token".to_string()]);
        assert_eq!(
            catalog
                .calls()
                .iter()
                .filter(|c| c.starts_with("search_artists"))
                .count(),
            2
        );
    }

    #[tokio::test]
    async fn catalog_429_cooldown_gates_locally_and_playback_continues() {
        let engine = full_hybrid();
        engine.catalog_engine().unwrap().push_failure(
            "search_artists",
            ScriptedFailure::new(429, "slow down", Some(3600)),
        );
        match engine.search_artists("x", 10, 0).await {
            Err(EngineError::RateLimited { .. }) => {}
            other => panic!("expected RateLimited, got {other:?}"),
        }
        // Second call is refused by the local gate: the catalog backend
        // is not hit again.
        match engine.search_artists("x", 10, 0).await {
            Err(EngineError::RateLimited { .. }) => {}
            other => panic!("expected gated RateLimited, got {other:?}"),
        }
        assert_eq!(
            engine
                .catalog_engine()
                .unwrap()
                .calls()
                .iter()
                .filter(|c| c.starts_with("search_artists"))
                .count(),
            1
        );
        // The cooldown is catalog-private: playback keeps working.
        assert_eq!(engine.devices().await.unwrap().len(), 1);
        assert_eq!(engine.search_tracks("x", 10, 0).await.unwrap().items.len(), 1);
    }

    #[tokio::test]
    async fn track_artwork_falls_back_to_the_catalog_cover() {
        let catalog = MockEngine::new();
        let mut covered = track("t1", "Catalog Side Track");
        covered.image_url = Some("https://i.scdn.co/image/cover-1".to_string());
        catalog.set_tracks(vec![covered]);
        let playback = MockEngine::new();
        playback.set_tracks(vec![track("t1", "Playback Side Track")]);
        let engine: TestHybrid = HybridEngine::new(playback, catalog, None);
        let page = engine.search_tracks("x", 10, 0).await.unwrap();
        // Still the playback side's result, now wearing the catalog cover.
        assert_eq!(page.items[0].name, "Playback Side Track");
        assert_eq!(
            page.items[0].image_url.as_deref(),
            Some("https://i.scdn.co/image/cover-1")
        );
    }

    #[tokio::test]
    async fn track_artwork_stays_empty_without_a_catalog() {
        let playback = MockEngine::new();
        playback.set_tracks(vec![track("t1", "Playback Side Track")]);
        let engine: TestHybrid =
            HybridEngine::without_catalog(playback, SETUP_MESSAGE_NO_CLIENT_ID);
        let page = engine.search_tracks("x", 10, 0).await.unwrap();
        assert_eq!(page.items[0].image_url, None);
    }

    #[tokio::test]
    async fn top_lists_route_to_catalog() {
        let engine = full_hybrid();
        engine
            .catalog_engine()
            .unwrap()
            .set_my_top_artists(vec![artist("a7", "Most Played")]);
        engine
            .catalog_engine()
            .unwrap()
            .set_my_top_tracks(vec![track("t7", "Most Played Song")]);
        assert_eq!(engine.top_artists(20).await.unwrap()[0].name, "Most Played");
        assert_eq!(engine.top_tracks(20).await.unwrap()[0].name, "Most Played Song");
        assert!(engine.playback_engine().calls().is_empty());
    }

    #[tokio::test]
    async fn top_lists_without_catalog_are_setup_required() {
        let playback = MockEngine::new();
        let engine: TestHybrid =
            HybridEngine::without_catalog(playback, SETUP_MESSAGE_NO_CLIENT_ID);
        match engine.top_tracks(20).await {
            Err(EngineError::CatalogSetupRequired(_)) => {}
            other => panic!("expected CatalogSetupRequired, got {other:?}"),
        }
    }
}
