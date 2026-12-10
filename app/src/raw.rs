//! Raw reqwest escape hatch against the Spotify Web API, for endpoints where
//! rspotify is thin or its models lag the API. Also implements typed search
//! directly on top of the DTO layer.

use crate::engine::{clamp_limit, Album, Artist, SearchPage, Track};
use crate::error::{EngineError, Result};
use crate::search::{page_into, SearchResponseDto};
use serde::de::DeserializeOwned;

pub const API_BASE: &str = "https://api.spotify.com/v1";

/// Build a `GET /search` URL. Pure function, unit-tested.
pub fn build_search_url(query: &str, types: &[&str], limit: u32, offset: u32) -> Result<String> {
    let mut url = url::Url::parse(&format!("{API_BASE}/search"))
        .map_err(|e| EngineError::InvalidConfig(format!("bad api base: {e}")))?;
    url.query_pairs_mut()
        .append_pair("q", query)
        .append_pair("type", &types.join(","))
        .append_pair("limit", &clamp_limit(limit).to_string())
        .append_pair("offset", &offset.to_string());
    Ok(url.to_string())
}

#[derive(Clone)]
pub struct RawSpotifyClient {
    http: reqwest::Client,
    access_token: std::sync::Arc<std::sync::RwLock<String>>,
}

impl RawSpotifyClient {
    pub fn new(access_token: String) -> Self {
        Self {
            http: reqwest::Client::new(),
            access_token: std::sync::Arc::new(std::sync::RwLock::new(access_token)),
        }
    }

    pub fn with_http(http: reqwest::Client, access_token: String) -> Self {
        Self { http, access_token: std::sync::Arc::new(std::sync::RwLock::new(access_token)) }
    }

    /// GET an arbitrary `/v1` path (leading slash included) as JSON.
    pub async fn get_json<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        let url = format!("{API_BASE}{path}");
        let resp = self
            .http
            .get(&url)
            .bearer_auth(self.token())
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
        Ok(resp.json().await?)
    }

    async fn search_typed(
        &self,
        query: &str,
        types: &[&str],
        limit: u32,
        offset: u32,
    ) -> Result<SearchResponseDto> {
        let url = build_search_url(query, types, limit, offset)?;
        let resp = self
            .http
            .get(&url)
            .bearer_auth(self.token())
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
        Ok(resp.json().await?)
    }

    pub async fn search_artists(
        &self,
        query: &str,
        limit: u32,
        offset: u32,
    ) -> Result<SearchPage<Artist>> {
        let dto = self.search_typed(query, &["artist"], limit, offset).await?;
        Ok(page_into(dto.artists, clamp_limit(limit), offset))
    }

    pub async fn search_tracks(
        &self,
        query: &str,
        limit: u32,
        offset: u32,
    ) -> Result<SearchPage<Track>> {
        let dto = self.search_typed(query, &["track"], limit, offset).await?;
        Ok(page_into(dto.tracks, clamp_limit(limit), offset))
    }

    pub async fn search_albums(
        &self,
        query: &str,
        limit: u32,
        offset: u32,
    ) -> Result<SearchPage<Album>> {
        let dto = self.search_typed(query, &["album"], limit, offset).await?;
        Ok(page_into(dto.albums, clamp_limit(limit), offset))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_url_contents() {
        let u = build_search_url("Daft Punk", &["artist"], 10, 0).unwrap();
        let parsed = url::Url::parse(&u).unwrap();
        assert_eq!(parsed.host_str(), Some("api.spotify.com"));
        assert_eq!(parsed.path(), "/v1/search");
        let q: std::collections::HashMap<_, _> = parsed.query_pairs().into_owned().collect();
        assert_eq!(q["q"], "Daft Punk");
        assert_eq!(q["type"], "artist");
        assert_eq!(q["limit"], "10");
        assert_eq!(q["offset"], "0");
    }

    #[test]
    fn search_url_clamps_limit_and_joins_types() {
        let u = build_search_url("x", &["artist", "track", "album"], 50, 20).unwrap();
        let parsed = url::Url::parse(&u).unwrap();
        let q: std::collections::HashMap<_, _> = parsed.query_pairs().into_owned().collect();
        assert_eq!(q["limit"], "10");
        assert_eq!(q["type"], "artist,track,album");
        assert_eq!(q["offset"], "20");
    }
}


/// Raw HTTP response for endpoints where the caller (not this client)
/// decides what a status means: 204 is a valid "nothing playing", a 403
/// can carry a restriction reason, and a 429 carries Retry-After for the
/// shared cooldown policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawResponse {
    pub status: u16,
    pub retry_after_secs: Option<u64>,
    pub body: String,
}

impl RawResponse {
    /// Ok(body) on any 2xx; otherwise the typed Api error with the
    /// Retry-After value preserved for the player policy choke point.
    pub fn into_result(self) -> Result<String> {
        if (200..300).contains(&self.status) {
            Ok(self.body)
        } else {
            Err(EngineError::Api {
                status: self.status,
                body: self.body,
                retry_after_secs: self.retry_after_secs,
            })
        }
    }
}

impl RawSpotifyClient {
    fn token(&self) -> String {
        self.access_token
            .read()
            .map(|t| t.clone())
            .unwrap_or_default()
    }

    /// Swap the access token after a 401 refresh. Clones of this client
    /// share the same underlying token, so one swap updates every user.
    pub fn set_access_token(&self, token: &str) {
        if let Ok(mut t) = self.access_token.write() {
            *t = token.to_string();
        }
    }

    /// One HTTP call against the Web API that does NOT fail on HTTP
    /// status: transport errors are Err, every status is reported.
    pub async fn request(
        &self,
        method: &str,
        path: &str,
        query: &[(&str, String)],
        body: Option<serde_json::Value>,
    ) -> Result<RawResponse> {
        let mut url = url::Url::parse(&format!("{API_BASE}{path}"))
            .map_err(|e| EngineError::InvalidConfig(format!("bad api path: {e}")))?;
        if !query.is_empty() {
            let mut pairs = url.query_pairs_mut();
            for (k, v) in query {
                pairs.append_pair(k, v);
            }
        }
        let method = reqwest::Method::from_bytes(method.as_bytes())
            .map_err(|e| EngineError::InvalidConfig(format!("bad http method: {e}")))?;
        let mut req = self.http.request(method, url).bearer_auth(self.token());
        if let Some(body) = body {
            req = req.json(&body);
        }
        let resp = req.send().await?;
        let status = resp.status().as_u16();
        let retry_after_secs = resp
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok());
        let body = resp.text().await.unwrap_or_default();
        Ok(RawResponse {
            status,
            retry_after_secs,
            body,
        })
    }
}
