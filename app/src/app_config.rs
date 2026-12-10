//! App-level configuration: which backend the engine runs, plus the librespot
//! backend's own settings.
//!
//! The backend is selectable by config - `SPOTIFYLARPED_BACKEND` env var
//! or a `backend = ...` line in the same config file the Web API client
//! ID lives in. Three modes: `librespot` (playback + track search, no
//! client ID), `webapi`, and `hybrid` (librespot plays, the Web API picks artists
//! and albums - see hybrid.rs).
//!
//! Default selection: when a client ID is configured
//! (env or config file), the default is **hybrid** - the full product.
//! When none is configured, the default is **librespot-only**: playback
//! and track search work with zero setup, and artist/album picking
//! reports the typed CatalogSetupRequired error until the one-time
//! client ID setup is done.

use crate::config::{resolve_state_dir, Config, CONFIG_FILE_ENV};
use crate::error::{EngineError, Result};
use std::collections::HashMap;
use std::path::PathBuf;

pub const BACKEND_ENV: &str = "SPOTIFYLARPED_BACKEND";
pub const LIBRESPOT_CACHE_DIR_ENV: &str = "SPOTIFYLARPED_LIBRESPOT_CACHE_DIR";
pub const DEVICE_NAME_ENV: &str = "SPOTIFYLARPED_DEVICE_NAME";
pub const INITIAL_VOLUME_ENV: &str = "SPOTIFYLARPED_INITIAL_VOLUME_PERCENT";
pub const SINK_TARGET_ENV: &str = "SPOTIFYLARPED_SINK_TARGET";

pub const DEFAULT_DEVICE_NAME: &str = "Spotifylarped";
/// Low on purpose: the product must never blast audio unexpectedly. The
/// default sink is the pipe sink to /dev/null anyway (see below).
pub const DEFAULT_INITIAL_VOLUME_PERCENT: u32 = 25;
/// The pipe sink target used unless configured otherwise. /dev/null is
/// the product's natural state: Spotifylarped plays while the user
/// sleeps or is away; audible output is an explicit opt-in via config.
pub const DEFAULT_SINK_TARGET: &str = "/dev/null";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BackendKind {
    /// librespot (Door 1): the app itself is the Spotify Connect device.
    /// No client ID, no developer app, no 5-user cap.
    #[default]
    Librespot,
    /// Web API + rspotify (Door 2, increments 1-5): remote control of the
    /// official Spotify app. Needs the user's own client ID (BYO).
    WebApi,
    /// Hybrid: librespot plays, the Web API
    /// picks artists/albums. The client ID is optional in this mode -
    /// without one the composition runs librespot-only and catalog
    /// picking reports CatalogSetupRequired.
    Hybrid,
}

impl BackendKind {
    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "librespot" => Ok(Self::Librespot),
            "webapi" | "web-api" | "web_api" | "rspotify" => Ok(Self::WebApi),
            "hybrid" => Ok(Self::Hybrid),
            other => Err(EngineError::InvalidConfig(format!(
                "bad {BACKEND_ENV}: {other} (expected librespot, webapi or hybrid)"
            ))),
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Librespot => "librespot",
            Self::WebApi => "webapi",
            Self::Hybrid => "hybrid",
        }
    }
}

/// Settings for the librespot backend. Everything has a safe default;
/// every value can be overridden from the environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibrespotSettings {
    /// librespot cache directory (credentials.json + system/audio cache,
    /// the same single-dir shape the Door 1 probe used). Lives under the
    /// app state dir unless overridden: this is the engine's one declared
    /// credential location for this backend. Never print its contents.
    pub cache_dir: PathBuf,
    /// The Connect device name other Spotify apps show for this app.
    pub device_name: String,
    /// Volume the device starts at, percent. Kept low by default.
    pub initial_volume_percent: u32,
    /// Pipe-sink target. /dev/null = silent by design.
    pub sink_target: String,
}

impl LibrespotSettings {
    pub fn from_map(env: &HashMap<String, String>, state_dir: &std::path::Path) -> Result<Self> {
        let cache_dir = match env.get(LIBRESPOT_CACHE_DIR_ENV) {
            Some(v) if !v.trim().is_empty() => PathBuf::from(v.trim()),
            _ => state_dir.join("librespot-cache"),
        };
        let device_name = match env.get(DEVICE_NAME_ENV) {
            Some(v) if !v.trim().is_empty() => v.trim().to_string(),
            _ => DEFAULT_DEVICE_NAME.to_string(),
        };
        let initial_volume_percent = match env.get(INITIAL_VOLUME_ENV) {
            Some(v) => {
                let parsed: u32 = v.trim().parse().map_err(|_| {
                    EngineError::InvalidConfig(format!("bad {INITIAL_VOLUME_ENV}: {v}"))
                })?;
                if parsed > 100 {
                    return Err(EngineError::InvalidConfig(format!(
                        "{INITIAL_VOLUME_ENV} must be 0-100, got {parsed}"
                    )));
                }
                parsed
            }
            None => DEFAULT_INITIAL_VOLUME_PERCENT,
        };
        let sink_target = match env.get(SINK_TARGET_ENV) {
            Some(v) if !v.trim().is_empty() => v.trim().to_string(),
            _ => DEFAULT_SINK_TARGET.to_string(),
        };
        Ok(Self {
            cache_dir,
            device_name,
            initial_volume_percent,
            sink_target,
        })
    }
}

#[derive(Debug, Clone)]
pub struct AppConfig {
    pub backend: BackendKind,
    pub state_dir: PathBuf,
    /// The Web API backend's config. In WebApi mode it is always Some
    /// (the client ID is required there). In Hybrid mode it is Some
    /// exactly when a client ID is configured. In Librespot mode None.
    pub webapi: Option<Config>,
    pub librespot: LibrespotSettings,
}

impl AppConfig {
    pub fn from_env() -> Result<Self> {
        let map: HashMap<String, String> = std::env::vars().collect();
        let home = std::env::var_os("HOME").map(PathBuf::from);
        Self::from_map(&map, home.as_deref())
    }

    /// Testable core: build from an explicit env map.
    pub fn from_map(env: &HashMap<String, String>, home: Option<&std::path::Path>) -> Result<Self> {
        let state_dir = resolve_state_dir(env, home);

        // Is a client ID configured (env or config file)? Probed once:
        // it drives both the default backend and whether the Web API
        // config exists in hybrid mode. A MissingConfig probe result
        // just means "not configured"; any other config error is real
        // and propagates.
        let probed_webapi = match Config::from_map(env, home) {
            Ok(cfg) => Some(cfg),
            Err(EngineError::MissingConfig(_)) => None,
            Err(e) => return Err(e),
        };

        // Backend selection: env var wins, then the config file's
        // `backend = ...` line, then the default rule - hybrid when a
        // client ID is configured, librespot-only when none is.
        let backend = match env.get(BACKEND_ENV) {
            Some(v) if !v.trim().is_empty() => BackendKind::parse(v)?,
            _ => match read_config_file_backend(env, home) {
                Some(raw) => BackendKind::parse(&raw)?,
                None => {
                    if probed_webapi.is_some() {
                        BackendKind::Hybrid
                    } else {
                        BackendKind::default()
                    }
                }
            },
        };

        let webapi = match backend {
            // Web API alone: the client ID is required, as always.
            BackendKind::WebApi => Some(match probed_webapi {
                Some(cfg) => cfg,
                None => Config::from_map(env, home)?,
            }),
            // Hybrid: the config exists only when a client ID is
            // configured; absent is a supported state (librespot-only
            // operation + CatalogSetupRequired on artist/album picking).
            BackendKind::Hybrid => probed_webapi,
            BackendKind::Librespot => None,
        };
        let librespot = LibrespotSettings::from_map(env, &state_dir)?;
        Ok(Self {
            backend,
            state_dir,
            webapi,
            librespot,
        })
    }
}

/// Read the `backend = ...` line (if any) out of the shared config file:
/// SPOTIFYLARPED_CONFIG_FILE, else ~/.config/spotifylarped/config.
/// A missing file is not an error here - the env/default decide.
fn read_config_file_backend(
    env: &HashMap<String, String>,
    home: Option<&std::path::Path>,
) -> Option<String> {
    let path = match env.get(CONFIG_FILE_ENV) {
        Some(p) => PathBuf::from(p),
        None => home?.join(".config").join("spotifylarped").join("config"),
    };
    let contents = std::fs::read_to_string(path).ok()?;
    parse_backend(&contents)
}

/// Parse a `backend` value out of a simple config file body. Accepts
/// `backend = librespot`, `backend: webapi`, optional surrounding quotes.
pub fn parse_backend(contents: &str) -> Option<String> {
    for line in contents.lines() {
        let line = line.trim();
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("backend") {
            let rest = rest.trim_start_matches(['=', ':', ' ']).trim();
            let v = rest.trim_matches('"').trim_matches('\'').trim();
            if !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::CLIENT_ID_ENV;

    fn map(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn default_backend_is_librespot_and_needs_no_client_id() {
        let cfg = AppConfig::from_map(&map(&[]), Some(std::path::Path::new("/home/x"))).unwrap();
        assert_eq!(cfg.backend, BackendKind::Librespot);
        assert!(cfg.webapi.is_none());
        assert_eq!(
            cfg.librespot.cache_dir,
            cfg.state_dir.join("librespot-cache")
        );
        assert_eq!(cfg.librespot.device_name, DEFAULT_DEVICE_NAME);
        assert_eq!(
            cfg.librespot.initial_volume_percent,
            DEFAULT_INITIAL_VOLUME_PERCENT
        );
        assert_eq!(cfg.librespot.sink_target, DEFAULT_SINK_TARGET);
    }

    #[test]
    fn webapi_backend_requires_and_uses_client_id() {
        let env = map(&[(BACKEND_ENV, "webapi"), (CLIENT_ID_ENV, "abc123")]);
        let cfg = AppConfig::from_map(&env, Some(std::path::Path::new("/home/x"))).unwrap();
        assert_eq!(cfg.backend, BackendKind::WebApi);
        assert_eq!(cfg.webapi.as_ref().unwrap().client_id, "abc123");

        // And without a client ID the Web API selection fails like before.
        let env = map(&[(BACKEND_ENV, "webapi")]);
        let err = AppConfig::from_map(&env, Some(std::path::Path::new("/nonexistent-home-xyz")));
        assert!(matches!(err, Err(EngineError::MissingConfig(_))));
    }

    #[test]
    fn bad_backend_value_errors() {
        let env = map(&[(BACKEND_ENV, "carrier-pigeon")]);
        assert!(matches!(
            AppConfig::from_map(&env, None),
            Err(EngineError::InvalidConfig(_))
        ));
    }

    #[test]
    fn librespot_settings_from_env() {
        let env = map(&[
            (LIBRESPOT_CACHE_DIR_ENV, "/tmp/ls-cache"),
            (DEVICE_NAME_ENV, "Kitchen Larp"),
            (INITIAL_VOLUME_ENV, "40"),
            (SINK_TARGET_ENV, "/tmp/larp.pcm"),
        ]);
        let cfg = AppConfig::from_map(&env, None).unwrap();
        assert_eq!(cfg.librespot.cache_dir, PathBuf::from("/tmp/ls-cache"));
        assert_eq!(cfg.librespot.device_name, "Kitchen Larp");
        assert_eq!(cfg.librespot.initial_volume_percent, 40);
        assert_eq!(cfg.librespot.sink_target, "/tmp/larp.pcm");

        let env = map(&[(INITIAL_VOLUME_ENV, "140")]);
        assert!(matches!(
            AppConfig::from_map(&env, None),
            Err(EngineError::InvalidConfig(_))
        ));
    }

    #[test]
    fn default_with_client_id_is_hybrid() {
        let env = map(&[(CLIENT_ID_ENV, "abc123")]);
        let cfg = AppConfig::from_map(&env, Some(std::path::Path::new("/home/x"))).unwrap();
        assert_eq!(cfg.backend, BackendKind::Hybrid);
        assert_eq!(cfg.webapi.as_ref().unwrap().client_id, "abc123");
    }

    #[test]
    fn explicit_hybrid_without_client_id_is_librespot_only_config() {
        let env = map(&[(BACKEND_ENV, "hybrid")]);
        let cfg = AppConfig::from_map(&env, Some(std::path::Path::new("/nonexistent-home-xyz"))).unwrap();
        assert_eq!(cfg.backend, BackendKind::Hybrid);
        assert!(cfg.webapi.is_none());
    }

    #[test]
    fn explicit_hybrid_with_client_id() {
        let env = map(&[(BACKEND_ENV, "hybrid"), (CLIENT_ID_ENV, "abc123")]);
        let cfg = AppConfig::from_map(&env, Some(std::path::Path::new("/home/x"))).unwrap();
        assert_eq!(cfg.backend, BackendKind::Hybrid);
        assert!(cfg.webapi.is_some());
        assert_eq!(BackendKind::parse(" Hybrid ").unwrap(), BackendKind::Hybrid);
        assert_eq!(BackendKind::Hybrid.as_str(), "hybrid");
    }

    #[test]
    fn parse_backend_variants() {
        assert_eq!(parse_backend("backend = librespot\n"), Some("librespot".into()));
        assert_eq!(parse_backend("# c\nbackend: \"webapi\"\n"), Some("webapi".into()));
        assert_eq!(parse_backend("client_id = abc\n"), None);
        assert_eq!(
            BackendKind::parse(" WebAPI ").unwrap(),
            BackendKind::WebApi
        );
    }
}
