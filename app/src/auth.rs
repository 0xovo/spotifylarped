//! Authorization Code with PKCE (RFC 7636), public-client flow: no client
//! secret anywhere. The user registers their own Spotify app and supplies its
//! client ID via config; the redirect is a loopback listener (see loopback.rs).

use crate::error::{EngineError, Result};
use crate::token_store::TokenSet;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use serde::Deserialize;
use sha2::{Digest, Sha256};

pub const AUTHORIZE_URL: &str = "https://accounts.spotify.com/authorize";
pub const TOKEN_URL: &str = "https://accounts.spotify.com/api/token";

/// The exact scope set for the whole app. Nothing more is ever requested.
pub const SCOPES: [&str; 6] = [
    "user-read-private",
    "user-read-playback-state",
    "user-read-currently-playing",
    "user-modify-playback-state",
    // The top lists in Picks (his own most-played artists and tracks).
    "user-top-read",
    // Liked songs, for the real library mix.
    "user-library-read",
];

pub fn scope_string() -> String {
    SCOPES.join(" ")
}

fn random_bytes(n: usize) -> Vec<u8> {
    #[cfg(unix)]
    {
        use std::io::Read;
        let mut buf = vec![0u8; n];
        if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
            if f.read_exact(&mut buf).is_ok() {
                return buf;
            }
        }
    }
    // Fallback (non-unix or urandom unavailable): xorshift seeded from time,
    // pid and a counter. Verifier entropy only gates a single loopback login.
    let seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9E3779B97F4A7C15)
        ^ (std::process::id() as u64) << 32
        ^ 0x2545F4914F6CDD1D;
    let mut state = seed | 1;
    (0..n)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 32) as u8
        })
        .collect()
}

/// Generate a PKCE code verifier: 64 chars (within the 43-128 RFC range),
/// base64url alphabet (a subset of the allowed unreserved characters).
pub fn generate_verifier() -> String {
    URL_SAFE_NO_PAD.encode(random_bytes(48))
}

/// Random anti-CSRF state value for the authorize request.
pub fn generate_state() -> String {
    URL_SAFE_NO_PAD.encode(random_bytes(24))
}

/// RFC 7636 validity: 43-128 chars of [A-Z a-z 0-9 - . _ ~].
pub fn validate_verifier(v: &str) -> bool {
    (43..=128).contains(&v.len())
        && v.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
}

/// S256 code challenge for a verifier.
pub fn challenge_s256(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(digest)
}

/// Build the Spotify authorize URL the user opens in their browser.
pub fn build_authorize_url(
    client_id: &str,
    redirect_uri: &str,
    state: &str,
    challenge: &str,
) -> Result<String> {
    let mut url = url::Url::parse(AUTHORIZE_URL)
        .map_err(|e| EngineError::Auth(format!("bad authorize base url: {e}")))?;
    url.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", client_id)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("scope", &scope_string())
        .append_pair("state", state)
        .append_pair("code_challenge_method", "S256")
        .append_pair("code_challenge", challenge);
    Ok(url.to_string())
}

/// Parse the loopback callback query string. Returns the auth code, verifying
/// the anti-CSRF state. Spotify errors and state mismatches are hard failures.
pub fn parse_callback_query(query: &str, expected_state: &str) -> Result<String> {
    let mut code: Option<String> = None;
    let mut state: Option<String> = None;
    for (k, v) in url::form_urlencoded::parse(query.as_bytes()) {
        match k.as_ref() {
            "code" => code = Some(v.into_owned()),
            "state" => state = Some(v.into_owned()),
            "error" => {
                return Err(EngineError::Auth(format!(
                    "spotify returned error: {v}"
                )))
            }
            _ => {}
        }
    }
    match state.as_deref() {
        Some(s) if s == expected_state => {}
        _ => return Err(EngineError::Auth("state mismatch in callback".into())),
    }
    code.ok_or_else(|| EngineError::Auth("no code in callback".into()))
}

#[derive(Debug, Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    expires_in: i64,
    #[serde(default)]
    scope: Option<String>,
}

impl TokenResponse {
    fn into_token_set(self, now_unix: i64, fallback_refresh: Option<String>) -> TokenSet {
        TokenSet {
            access_token: self.access_token,
            refresh_token: self.refresh_token.or(fallback_refresh),
            expires_at_unix: now_unix + self.expires_in,
            scopes: self.scope.unwrap_or_else(scope_string),
        }
    }
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Exchange an auth code for tokens (PKCE: verifier instead of a secret).
pub async fn exchange_code(
    http: &reqwest::Client,
    client_id: &str,
    code: &str,
    verifier: &str,
    redirect_uri: &str,
) -> Result<TokenSet> {
    let resp = http
        .post(TOKEN_URL)
        .form(&[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", redirect_uri),
            ("client_id", client_id),
            ("code_verifier", verifier),
        ])
        .send()
        .await?;
    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        let said = serde_json::from_str::<serde_json::Value>(&body)
            .ok()
            .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_string))
            .unwrap_or_else(|| format!("http {status}"));
        eprintln!("catalog-login: token exchange refused by spotify: {said}");
        return Err(EngineError::Api {
            status: status.as_u16(),
            body,
            retry_after_secs: None,
        });
    }
    eprintln!("catalog-login: token exchange ok");
    let parsed: TokenResponse = resp.json().await?;
    Ok(parsed.into_token_set(now_unix(), None))
}

/// Refresh an access token. Keeps the old refresh token when Spotify does
/// not rotate it.
pub async fn refresh_access_token(
    http: &reqwest::Client,
    client_id: &str,
    current: &TokenSet,
) -> Result<TokenSet> {
    let refresh = current
        .refresh_token
        .as_deref()
        .ok_or_else(|| EngineError::Auth("no refresh token stored".into()))?;
    let resp = http
        .post(TOKEN_URL)
        .form(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh),
            ("client_id", client_id),
        ])
        .send()
        .await?;
    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        return Err(EngineError::Api {
            status: status.as_u16(),
            body,
            retry_after_secs: None,
        });
    }
    let parsed: TokenResponse = resp.json().await?;
    Ok(parsed.into_token_set(now_unix(), current.refresh_token.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc7636_challenge_vector() {
        // RFC 7636 Appendix B test vector.
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(
            challenge_s256(verifier),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn generated_verifiers_are_valid() {
        for _ in 0..100 {
            let v = generate_verifier();
            assert!(validate_verifier(&v), "invalid verifier: {v}");
            assert_eq!(v.len(), 64);
        }
    }

    #[test]
    fn verifier_validation_bounds() {
        assert!(!validate_verifier(&"a".repeat(42)));
        assert!(validate_verifier(&"a".repeat(43)));
        assert!(validate_verifier(&"a".repeat(128)));
        assert!(!validate_verifier(&"a".repeat(129)));
        assert!(!validate_verifier(&format!("{}+", "a".repeat(50))));
    }

    #[test]
    fn authorize_url_contents() {
        let u = build_authorize_url(
            "cid42",
            "http://127.0.0.1:8973/callback",
            "stateX",
            "challengeY",
        )
        .unwrap();
        let parsed = url::Url::parse(&u).unwrap();
        assert_eq!(parsed.host_str(), Some("accounts.spotify.com"));
        let q: std::collections::HashMap<_, _> = parsed.query_pairs().into_owned().collect();
        assert_eq!(q["response_type"], "code");
        assert_eq!(q["client_id"], "cid42");
        assert_eq!(q["redirect_uri"], "http://127.0.0.1:8973/callback");
        assert_eq!(q["scope"], scope_string());
        assert_eq!(q["code_challenge_method"], "S256");
        assert_eq!(q["code_challenge"], "challengeY");
        assert_eq!(q["state"], "stateX");
        // Exactly the six agreed scopes, no more.
        assert_eq!(q["scope"].split(' ').count(), 6);
    }

    #[test]
    fn callback_parse_ok() {
        let code = parse_callback_query("code=CODE1&state=s1", "s1").unwrap();
        assert_eq!(code, "CODE1");
    }

    #[test]
    fn callback_parse_failures() {
        assert!(parse_callback_query("code=C&state=WRONG", "s1").is_err());
        assert!(parse_callback_query("error=access_denied&state=s1", "s1").is_err());
        assert!(parse_callback_query("state=s1", "s1").is_err());
    }
}
