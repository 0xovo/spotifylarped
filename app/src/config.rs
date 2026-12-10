//! Configuration from the environment only. Nothing is hardcoded to a host,
//! account, or provider. The Spotify client ID is NOT a secret (PKCE flow, no
//! client secret), but it still comes from env/config, never from source.

use crate::error::{EngineError, Result};
use std::collections::HashMap;
use std::path::PathBuf;

/// Exact env var name for the Spotify client ID (set from the Spotify
/// developer dashboard app the user registers themselves).
pub const CLIENT_ID_ENV: &str = "SPOTIFYLARPED_CLIENT_ID";
pub const CONFIG_FILE_ENV: &str = "SPOTIFYLARPED_CONFIG_FILE";
pub const REDIRECT_PORT_ENV: &str = "SPOTIFYLARPED_REDIRECT_PORT";
pub const STATE_DIR_ENV: &str = "SPOTIFYLARPED_STATE_DIR";

/// Fixed loopback redirect port. The redirect URI registered in the Spotify
/// dashboard must be exactly `http://127.0.0.1:8973/callback`.
pub const DEFAULT_REDIRECT_PORT: u16 = 8973;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub client_id: String,
    pub redirect_port: u16,
    /// The single declared place for app state (token metadata cache lives in
    /// the OS keyring; files, if any ever appear, go here and only here).
    pub state_dir: PathBuf,
}

impl Config {
    pub fn redirect_uri(&self) -> String {
        format!("http://127.0.0.1:{}/callback", self.redirect_port)
    }

    /// Build from the real process environment.
    pub fn from_env() -> Result<Self> {
        let map: HashMap<String, String> = std::env::vars().collect();
        let home = std::env::var_os("HOME").map(PathBuf::from);
        Self::from_map(&map, home.as_deref())
    }

    /// Testable core: build from an explicit env map.
    pub fn from_map(env: &HashMap<String, String>, home: Option<&std::path::Path>) -> Result<Self> {
        let client_id = match env.get(CLIENT_ID_ENV) {
            Some(v) if !v.trim().is_empty() => v.trim().to_string(),
            _ => {
                // Fall back to the config file (default: ~/.config/spotifylarped/config).
                let path = match env.get(CONFIG_FILE_ENV) {
                    Some(p) => PathBuf::from(p),
                    None => match home {
                        Some(h) => h.join(".config").join("spotifylarped").join("config"),
                        None => {
                            return Err(EngineError::MissingConfig(format!(
                                "{CLIENT_ID_ENV} is not set and no home dir for config file"
                            )))
                        }
                    },
                };
                let contents = std::fs::read_to_string(&path).map_err(|_| {
                    EngineError::MissingConfig(format!(
                        "{CLIENT_ID_ENV} is not set and no config file at {}",
                        path.display()
                    ))
                })?;
                parse_client_id(&contents).ok_or_else(|| {
                    EngineError::MissingConfig(format!(
                        "no client_id entry in config file {}",
                        path.display()
                    ))
                })?
            }
        };

        let redirect_port = match env.get(REDIRECT_PORT_ENV) {
            Some(v) => v
                .trim()
                .parse::<u16>()
                .map_err(|_| EngineError::InvalidConfig(format!("bad {REDIRECT_PORT_ENV}: {v}")))?,
            None => DEFAULT_REDIRECT_PORT,
        };

        let state_dir = resolve_state_dir(env, home);

        Ok(Config {
            client_id,
            redirect_port,
            state_dir,
        })
    }
}


/// The one declared state location, shared by every backend: explicit
/// SPOTIFYLARPED_STATE_DIR, else $XDG_STATE_HOME/spotifylarped, else
/// ~/.local/state/spotifylarped.
pub fn resolve_state_dir(env: &HashMap<String, String>, home: Option<&std::path::Path>) -> PathBuf {
    match env.get(STATE_DIR_ENV) {
        Some(v) if !v.trim().is_empty() => PathBuf::from(v.trim()),
        _ => match env.get("XDG_STATE_HOME") {
            Some(v) if !v.trim().is_empty() => PathBuf::from(v.trim()).join("spotifylarped"),
            _ => match home {
                Some(h) => h.join(".local").join("state").join("spotifylarped"),
                None => PathBuf::from(".spotifylarped-state"),
            },
        },
    }
}

/// Parse a `client_id` value out of a simple config file body. Accepts
/// `client_id = abc`, `client_id: abc`, optional surrounding quotes.
pub fn parse_client_id(contents: &str) -> Option<String> {
    for line in contents.lines() {
        let line = line.trim();
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("client_id") {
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

    fn map(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn client_id_from_env_and_redirect_uri() {
        let env = map(&[(CLIENT_ID_ENV, "abc123")]);
        let cfg = Config::from_map(&env, Some(std::path::Path::new("/home/x"))).unwrap();
        assert_eq!(cfg.client_id, "abc123");
        assert_eq!(cfg.redirect_port, DEFAULT_REDIRECT_PORT);
        assert_eq!(cfg.redirect_uri(), "http://127.0.0.1:8973/callback");
    }

    #[test]
    fn missing_client_id_errors() {
        let env = map(&[]);
        let err = Config::from_map(&env, Some(std::path::Path::new("/nonexistent-home-xyz")));
        assert!(matches!(err, Err(EngineError::MissingConfig(_))));
    }

    #[test]
    fn custom_port_and_state_dir() {
        let env = map(&[
            (CLIENT_ID_ENV, "id"),
            (REDIRECT_PORT_ENV, "9999"),
            (STATE_DIR_ENV, "/tmp/state-x"),
        ]);
        let cfg = Config::from_map(&env, None).unwrap();
        assert_eq!(cfg.redirect_uri(), "http://127.0.0.1:9999/callback");
        assert_eq!(cfg.state_dir, PathBuf::from("/tmp/state-x"));
    }

    #[test]
    fn bad_port_errors() {
        let env = map(&[(CLIENT_ID_ENV, "id"), (REDIRECT_PORT_ENV, "nope")]);
        assert!(matches!(
            Config::from_map(&env, None),
            Err(EngineError::InvalidConfig(_))
        ));
    }

    #[test]
    fn parse_client_id_variants() {
        assert_eq!(parse_client_id("client_id = abc\n"), Some("abc".into()));
        assert_eq!(parse_client_id("# c\nclient_id: \"xyz\"\n"), Some("xyz".into()));
        assert_eq!(parse_client_id("other = 1\n"), None);
    }
}
