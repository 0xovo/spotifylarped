//! First-run setup state: is there a client ID, does the catalog login
//! actually work, is playback signed in. The wizard reads these and the
//! Test button runs the one real check in run_catalog_test.

use crate::app_config::{AppConfig, LibrespotSettings};
use crate::auth;
use crate::config::Config;
use crate::engine::SpotifyEngine;
use crate::error::{EngineError, Result};
use crate::loopback;
use crate::rspotify_engine::RspotifyEngine;
use crate::token_store::{TokenSet, TokenStore};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientIdState {
    Missing,
    Malformed,
    Present,
}

/// Dashboard client IDs are 32 hex characters. Anything else got pasted wrong.
pub fn client_id_shape_ok(raw: &str) -> bool {
    let v = raw.trim();
    v.len() == 32 && v.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn client_id_state(app: &AppConfig) -> ClientIdState {
    match &app.webapi {
        None => ClientIdState::Missing,
        Some(cfg) if client_id_shape_ok(&cfg.client_id) => ClientIdState::Present,
        Some(_) => ClientIdState::Malformed,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackLoginState {
    SignedIn,
    SignedOut,
}

/// Cached librespot credentials sit in credentials.json in the cache
/// dir. The file existing is not a login: an empty or corrupt file
/// must read signed out, with the sign-in path offered again, instead
/// of Connected with only Sign out beside it.
pub fn playback_login_state(settings: &LibrespotSettings) -> PlaybackLoginState {
    let path = settings.cache_dir.join("credentials.json");
    let Ok(body) = std::fs::read_to_string(&path) else {
        return PlaybackLoginState::SignedOut;
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&body) else {
        return PlaybackLoginState::SignedOut;
    };
    let has = |key: &str| {
        v.get(key)
            .and_then(|x| x.as_str())
            .map(|s| !s.is_empty())
            .unwrap_or(false)
    };
    if has("username") && has("auth_data") {
        PlaybackLoginState::SignedIn
    } else {
        PlaybackLoginState::SignedOut
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatalogState {
    NotConfigured,
    LoginNeeded,
    Ready,
    /// The token store itself failed (locked keyring, corrupt data).
    /// Distinct from LoginNeeded: signing in again lands in the same
    /// broken store, and the row must not pretend otherwise.
    Error,
}

pub fn catalog_state(app: &AppConfig, store: &dyn TokenStore) -> CatalogState {
    match &app.webapi {
        None => return CatalogState::NotConfigured,
        Some(cfg) if !client_id_shape_ok(&cfg.client_id) => {
            return CatalogState::NotConfigured;
        }
        Some(_) => {}
    }
    match store.load() {
        Ok(Some(token)) => {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            // Any token existing is not Connected: an expired token
            // with no refresh token behind it cannot search.
            if token.is_expired(now, 60) && token.refresh_token.as_deref().map(|t| t.trim().is_empty()).unwrap_or(true) {
                CatalogState::LoginNeeded
            } else {
                CatalogState::Ready
            }
        }
        Ok(None) => CatalogState::LoginNeeded,
        Err(e) => {
            eprintln!("catalog-login: token store load failed: {e}");
            CatalogState::Error
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SetupStatus {
    pub client_id: ClientIdState,
    pub catalog: CatalogState,
    pub playback: PlaybackLoginState,
}

pub fn setup_status(app: &AppConfig, store: &dyn TokenStore) -> SetupStatus {
    SetupStatus {
        client_id: client_id_state(app),
        catalog: catalog_state(app, store),
        playback: playback_login_state(&app.librespot),
    }
}

/// One catalog login in flight: open authorize_url in a browser, then call
/// finish when the user is through.
pub struct PendingLogin {
    pub authorize_url: String,
    /// The client ID this login was begun under. Finishing under a
    /// different one exchanges the code against the wrong app.
    client_id: String,
    state: String,
    verifier: String,
    /// The loopback wait and the paste path can both arrive with the same
    /// code; only one of them may spend it at Spotify.
    exchange_started: AtomicBool,
}

pub fn begin_login(config: &Config) -> Result<PendingLogin> {
    let verifier = auth::generate_verifier();
    let state = auth::generate_state();
    let challenge = auth::challenge_s256(&verifier);
    let authorize_url = auth::build_authorize_url(
        &config.client_id,
        &config.redirect_uri(),
        &state,
        &challenge,
    )?;
    eprintln!("catalog-login: sign-in link created");
    Ok(PendingLogin {
        authorize_url,
        client_id: config.client_id.clone(),
        state,
        verifier,
        exchange_started: AtomicBool::new(false),
    })
}

impl PendingLogin {
    /// Wait for the browser to come back to the loopback listener, swap
    /// the code for tokens, stash them in the store.
    pub async fn finish(&self, config: &Config, store: Arc<dyn TokenStore>) -> Result<TokenSet> {
        let port = config.redirect_port;
        let state = self.state.clone();
        let code = tokio::task::spawn_blocking(move || {
            loopback::wait_for_callback(port, &state, Duration::from_secs(300))
        })
        .await
        .map_err(|e| EngineError::Auth(format!("login task died: {e}")))??;
        self.exchange_and_save(config, store, &code).await
    }

    /// The fallback when the browser never comes back to the loopback (a
    /// sandboxed browser, a browser on another machine): the user pastes
    /// the full address from the browser tab, we take the code out of it
    /// and run the same exchange and save as the loopback path.
    pub async fn submit_redirect(
        &self,
        config: &Config,
        store: Arc<dyn TokenStore>,
        pasted: &str,
    ) -> Result<TokenSet> {
        let code = match self.code_from_pasted(pasted) {
            Ok(code) => code,
            Err(e) => {
                eprintln!("catalog-login: pasted address rejected: {e}");
                return Err(e);
            }
        };
        eprintln!("catalog-login: pasted address carried the callback, state matched");
        self.exchange_and_save(config, store, &code).await
    }

    /// Pull the auth code out of a pasted redirect address. Accepts the
    /// full URL or a bare query string; the state check is the same one
    /// the loopback listener runs.
    fn code_from_pasted(&self, pasted: &str) -> Result<String> {
        let trimmed = pasted.trim();
        let query = match trimmed.find('?') {
            Some(i) => &trimmed[i + 1..],
            None => trimmed,
        };
        let query = query.split('#').next().unwrap_or(query);
        if query.is_empty() {
            return Err(EngineError::Auth(
                "that pasted address has no sign-in answer in it".into(),
            ));
        }
        auth::parse_callback_query(query, &self.state)
    }

    /// Swap the code for tokens and stash them. Whichever path arrives
    /// second finds the exchange already claimed and waits for the
    /// winner's token to land in the store instead of spending the
    /// same code twice (Spotify refuses a code the second time).
    async fn exchange_and_save(
        &self,
        config: &Config,
        store: Arc<dyn TokenStore>,
        code: &str,
    ) -> Result<TokenSet> {
        if config.client_id != self.client_id {
            return Err(EngineError::Auth(
                "the client ID changed while signing in; start the sign-in again".into(),
            ));
        }
        if self.exchange_started.swap(true, Ordering::SeqCst) {
            eprintln!("catalog-login: the other sign-in path is already exchanging");
            // Wait for the winner's token to land. A token that was
            // already in the store before this login began is not the
            // winner's: returning it would call a re-login a success
            // with the previous account's token.
            let before = store.load().ok().flatten();
            for _ in 0..50 {
                if let Ok(Some(token)) = store.load() {
                    if Some(&token) != before.as_ref() {
                        return Ok(token);
                    }
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            return Err(EngineError::Auth(
                "sign-in finished on the other path but no token was saved".into(),
            ));
        }
        let http = reqwest::Client::new();
        let token = auth::exchange_code(
            &http,
            &config.client_id,
            code,
            &self.verifier,
            &config.redirect_uri(),
        )
        .await?;
        match store.save(&token) {
            Ok(()) => eprintln!("catalog-login: token saved"),
            Err(e) => {
                eprintln!("catalog-login: token save failed: {e}");
                return Err(e);
            }
        }
        // A save that reports success proves nothing on its own: this
        // exact flow once ran on a store that silently kept nothing
        // (the keyring crate compiled without a platform backend, so
        // every save landed in a throwaway in-memory mock). Read the
        // token back and only then call the login landed.
        let read_back = match store.load() {
            Ok(Some(back)) => back == token,
            Ok(None) => false,
            Err(e) => {
                eprintln!("catalog-login: token read-back failed: {e}");
                false
            }
        };
        if !read_back {
            eprintln!("catalog-login: token save could not be verified");
            return Err(EngineError::TokenStore(
                "login token could not be stored: the save reported success \
                 but the token cannot be read back from the keyring"
                    .into(),
            ));
        }
        eprintln!("catalog-login: token save verified by read-back");
        Ok(token)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CatalogTest {
    Passed { sample_artist: String, total: u32 },
    Failed { reason: String },
}

/// The wizard Test button: one real artist search on the stored login.
/// Passing means artist and album picking will work.
pub async fn run_catalog_test(config: &Config, store: &dyn TokenStore) -> CatalogTest {
    let mut token = match store.load() {
        Ok(Some(t)) => t,
        Ok(None) => {
            eprintln!("catalog-login: test ran with no token in the store");
            return CatalogTest::Failed {
                reason: "no catalog login yet".into(),
            }
        }
        Err(e) => {
            return CatalogTest::Failed {
                reason: format!("token store: {e}"),
            }
        }
    };
    // A stale access token would fail the search for the wrong reason.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    if token.is_expired(now, 60) && token.refresh_token.is_some() {
        let http = reqwest::Client::new();
        match auth::refresh_access_token(&http, &config.client_id, &token).await {
            Ok(fresh) => {
                let _ = store.save(&fresh);
                token = fresh;
            }
            Err(e) => {
                return CatalogTest::Failed {
                    reason: format!("login refresh failed: {e}"),
                }
            }
        }
    }
    let engine = RspotifyEngine::new(config, &token);
    let result = test_with_engine(&engine).await;
    match &result {
        CatalogTest::Passed { .. } => eprintln!("catalog-login: test passed"),
        CatalogTest::Failed { reason } => {
            eprintln!("catalog-login: test failed: {reason}")
        }
    }
    result
}

async fn test_with_engine<E: SpotifyEngine>(engine: &E) -> CatalogTest {
    match engine.search_artists("a", 5, 0).await {
        Ok(page) => {
            let total = page.total;
            match page.items.into_iter().next() {
                Some(first) => CatalogTest::Passed {
                    sample_artist: first.name,
                    total,
                },
                None => CatalogTest::Failed {
                    reason: "search came back empty".into(),
                },
            }
        }
        Err(e) => CatalogTest::Failed {
            reason: e.to_string(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::CLIENT_ID_ENV;
    use crate::engine::Artist;
    use crate::player::mock::{MockEngine, ScriptedFailure};
    use crate::token_store::InMemoryTokenStore;
    use std::collections::HashMap;

    fn map(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    const GOOD_ID: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn client_id_shape() {
        assert!(client_id_shape_ok(GOOD_ID));
        assert!(client_id_shape_ok(&format!("  {GOOD_ID} ")));
        assert!(!client_id_shape_ok("abc123"));
        assert!(!client_id_shape_ok("not-a-real-client-id-at-all-nope"));
        assert!(!client_id_shape_ok(""));
    }

    #[test]
    fn states_without_anything_configured() {
        let app = AppConfig::from_map(&map(&[]), Some(std::path::Path::new("/nonexistent-home-xyz"))).unwrap();
        let store = InMemoryTokenStore::default();
        let status = setup_status(&app, &store);
        assert_eq!(status.client_id, ClientIdState::Missing);
        assert_eq!(status.catalog, CatalogState::NotConfigured);
        assert_eq!(status.playback, PlaybackLoginState::SignedOut);
    }

    #[test]
    fn states_with_client_id_and_login() {
        let env = map(&[(CLIENT_ID_ENV, GOOD_ID)]);
        let app = AppConfig::from_map(&env, Some(std::path::Path::new("/home/x"))).unwrap();
        let store = InMemoryTokenStore::default();
        assert_eq!(catalog_state(&app, &store), CatalogState::LoginNeeded);
        store
            .save(&TokenSet {
                access_token: "x".into(),
                refresh_token: Some("y".into()),
                expires_at_unix: i64::MAX,
                scopes: String::new(),
            })
            .unwrap();
        let status = setup_status(&app, &store);
        assert_eq!(status.client_id, ClientIdState::Present);
        assert_eq!(status.catalog, CatalogState::Ready);
    }

    #[test]
    fn expired_token_without_refresh_is_not_connected() {
        let env = map(&[(CLIENT_ID_ENV, GOOD_ID)]);
        let app = AppConfig::from_map(&env, Some(std::path::Path::new("/home/x"))).unwrap();
        let store = InMemoryTokenStore::default();
        store
            .save(&TokenSet {
                access_token: "dead".into(),
                refresh_token: None,
                expires_at_unix: 1,
                scopes: String::new(),
            })
            .unwrap();
        assert_eq!(catalog_state(&app, &store), CatalogState::LoginNeeded);
        // Expired but refreshable is still connected.
        store
            .save(&TokenSet {
                access_token: "dead".into(),
                refresh_token: Some("refresh".into()),
                expires_at_unix: 1,
                scopes: String::new(),
            })
            .unwrap();
        assert_eq!(catalog_state(&app, &store), CatalogState::Ready);
    }

    #[test]
    fn broken_token_store_is_its_own_state() {
        struct BrokenStore;
        impl TokenStore for BrokenStore {
            fn save(&self, _t: &TokenSet) -> Result<()> {
                Err(EngineError::TokenStore("locked".into()))
            }
            fn load(&self) -> Result<Option<TokenSet>> {
                Err(EngineError::TokenStore("locked".into()))
            }
            fn clear(&self) -> Result<()> {
                Err(EngineError::TokenStore("locked".into()))
            }
        }
        let env = map(&[(CLIENT_ID_ENV, GOOD_ID)]);
        let app = AppConfig::from_map(&env, Some(std::path::Path::new("/home/x"))).unwrap();
        assert_eq!(catalog_state(&app, &BrokenStore), CatalogState::Error);
    }

    #[test]
    fn playback_state_follows_the_cache_file() {
        let dir = std::env::temp_dir().join(format!("larp-setup-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let settings = LibrespotSettings {
            cache_dir: dir.clone(),
            device_name: "test".into(),
            initial_volume_percent: 25,
            sink_target: "/dev/null".into(),
        };
        assert_eq!(playback_login_state(&settings), PlaybackLoginState::SignedOut);
        std::fs::write(dir.join("credentials.json"), "{}").unwrap();
        assert_eq!(
            playback_login_state(&settings),
            PlaybackLoginState::SignedOut,
            "an empty credentials file is not a login"
        );
        std::fs::write(
            dir.join("credentials.json"),
            r#"{"username":"someone","auth_type":"AUTHENTICATION_STORED_SPOTIFY_CREDENTIALS","auth_data":"x"}"#,
        )
        .unwrap();
        assert_eq!(playback_login_state(&settings), PlaybackLoginState::SignedIn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn catalog_test_passes_on_canned_artists() {
        let mock = MockEngine::new();
        mock.set_artists(vec![Artist {
            id: "1".into(),
            name: "Someone".into(),
            genres: vec![],
            popularity: None,
            followers: None,
            image_url: None,
        }]);
        match test_with_engine(&mock).await {
            CatalogTest::Passed { sample_artist, total } => {
                assert_eq!(sample_artist, "Someone");
                assert_eq!(total, 1);
            }
            other => panic!("expected pass, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn catalog_test_reports_failures() {
        let mock = MockEngine::new();
        mock.set_artists(vec![]);
        assert!(matches!(
            test_with_engine(&mock).await,
            CatalogTest::Failed { .. }
        ));
        mock.push_failure("search_artists", ScriptedFailure::new(401, "bad token", None));
        match test_with_engine(&mock).await {
            CatalogTest::Failed { reason } => assert!(reason.contains("401")),
            other => panic!("expected failure, got {other:?}"),
        }
    }

    #[test]
    fn pasted_redirect_yields_the_code() {
        let env = map(&[(CLIENT_ID_ENV, GOOD_ID)]);
        let cfg = Config::from_map(&env, Some(std::path::Path::new("/home/x"))).unwrap();
        let pending = begin_login(&cfg).unwrap();
        let state = pending.state.clone();
        let full = format!("http://127.0.0.1:8973/callback?code=CODE9&state={state}");
        assert_eq!(pending.code_from_pasted(&full).unwrap(), "CODE9");
        let bare = format!("code=CODE9&state={state}");
        assert_eq!(pending.code_from_pasted(&bare).unwrap(), "CODE9");
        let wrong = "http://127.0.0.1:8973/callback?code=CODE9&state=WRONG";
        assert!(pending
            .code_from_pasted(wrong)
            .unwrap_err()
            .to_string()
            .contains("state mismatch"));
        let denied = format!("http://127.0.0.1:8973/callback?error=access_denied&state={state}");
        assert!(pending
            .code_from_pasted(&denied)
            .unwrap_err()
            .to_string()
            .contains("access_denied"));
        assert!(pending.code_from_pasted("hello").is_err());
        assert!(pending.code_from_pasted("").is_err());
    }

    #[tokio::test]
    async fn catalog_test_needs_a_login_first() {
        let env = map(&[(CLIENT_ID_ENV, GOOD_ID)]);
        let cfg = Config::from_map(&env, Some(std::path::Path::new("/home/x"))).unwrap();
        let store = InMemoryTokenStore::default();
        assert!(matches!(
            run_catalog_test(&cfg, &store).await,
            CatalogTest::Failed { .. }
        ));
    }
}
