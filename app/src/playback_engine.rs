//! PlaybackEngine for RspotifyEngine (Spotify Connect remote control).
//!
//! These endpoints go through the raw client, not rspotify: rspotify's
//! error type flattens HTTP responses, dropping the status code, the
//! restriction reason on a 403, and the Retry-After header on a 429 -
//! exactly the three things the player policy choke point (player::policy)
//! is built on. Search stays on rspotify; playback uses the documented
//! escape hatch with the same token. No method here is exercised live yet
//! (no client ID exists); all behavior is tested against the mock engine
//! in player::mock.

use crate::engine::{Device, PlayRequest, PlaybackEngine, PlaybackState};
use crate::error::Result;
use crate::raw::RawResponse;
use crate::rspotify_engine::RspotifyEngine;
use serde_json::{json, Value};

fn device_query(device_id: Option<&str>) -> Vec<(&'static str, String)> {
    match device_id {
        Some(id) => vec![("device_id", id.to_string())],
        None => Vec::new(),
    }
}

fn parse_device(v: &Value) -> Device {
    Device {
        id: v.get("id").and_then(|x| x.as_str()).map(|s| s.to_string()),
        name: v
            .get("name")
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_string(),
        device_type: v
            .get("type")
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_string(),
        is_active: v
            .get("is_active")
            .and_then(|x| x.as_bool())
            .unwrap_or(false),
        is_restricted: v
            .get("is_restricted")
            .and_then(|x| x.as_bool())
            .unwrap_or(false),
        volume_percent: v
            .get("volume_percent")
            .and_then(|x| x.as_u64())
            .map(|n| n as u32),
    }
}

fn parse_playback(body: &str) -> Result<Option<PlaybackState>> {
    let v: Value = serde_json::from_str(body)?;
    let item = v.get("item");
    Ok(Some(PlaybackState {
        device_id: v
            .get("device")
            .and_then(|d| d.get("id"))
            .and_then(|x| x.as_str())
            .map(|s| s.to_string()),
        is_playing: v
            .get("is_playing")
            .and_then(|x| x.as_bool())
            .unwrap_or(false),
        progress_ms: v.get("progress_ms").and_then(|x| x.as_u64()),
        timestamp_ms: v.get("timestamp").and_then(|x| x.as_i64()),
        track_id: item
            .and_then(|i| i.get("id"))
            .and_then(|x| x.as_str())
            .map(|s| s.to_string()),
        track_uri: item
            .and_then(|i| i.get("uri"))
            .and_then(|x| x.as_str())
            .map(|s| s.to_string()),
        context_uri: v
            .get("context")
            .and_then(|c| c.get("uri"))
            .and_then(|x| x.as_str())
            .map(|s| s.to_string()),
        // The Web API response carries no private-session field; see the
        // note on PlaybackState::private_session. Always None here.
        private_session: None,
        device_name: v
            .get("device")
            .and_then(|d| d.get("name"))
            .and_then(|x| x.as_str())
            .map(|s| s.to_string()),
        track_name: item
            .and_then(|i| i.get("name"))
            .and_then(|x| x.as_str())
            .map(|s| s.to_string()),
        skipped_to_current: false,
    }))
}

impl RspotifyEngine {
    async fn player_request(
        &self,
        method: &str,
        path: &str,
        query: &[(&str, String)],
        body: Option<Value>,
    ) -> Result<RawResponse> {
        self.raw_client().request(method, path, query, body).await
    }
}

impl PlaybackEngine for RspotifyEngine {
    async fn devices(&self) -> Result<Vec<Device>> {
        let resp = self
            .player_request("GET", "/me/player/devices", &[], None)
            .await?;
        let body = resp.into_result()?;
        let v: Value = serde_json::from_str(&body)?;
        Ok(v.get("devices")
            .and_then(|d| d.as_array())
            .map(|arr| arr.iter().map(parse_device).collect())
            .unwrap_or_default())
    }

    async fn transfer_playback(&self, device_id: &str, force_play: bool) -> Result<()> {
        let body = json!({ "device_ids": [device_id], "play": force_play });
        self.player_request("PUT", "/me/player", &[], Some(body))
            .await?
            .into_result()?;
        Ok(())
    }

    async fn current_playback(&self) -> Result<Option<PlaybackState>> {
        let resp = self.player_request("GET", "/me/player", &[], None).await?;
        // 204 No Content is Spotify's "nothing playing anywhere".
        if resp.status == 204 {
            return Ok(None);
        }
        let body = resp.into_result()?;
        if body.trim().is_empty() {
            return Ok(None);
        }
        parse_playback(&body)
    }

    async fn play(&self, request: &PlayRequest, device_id: Option<&str>) -> Result<()> {
        let mut body = json!({ "position_ms": request.position_ms });
        if let Some(uris) = &request.uris {
            body["uris"] = json!(uris);
        }
        if let Some(ctx) = &request.context_uri {
            body["context_uri"] = json!(ctx);
        }
        if let Some(offset) = request.offset_index {
            body["offset"] = json!({ "position": offset });
        }
        self.player_request("PUT", "/me/player/play", &device_query(device_id), Some(body))
            .await?
            .into_result()?;
        Ok(())
    }

    async fn pause(&self, device_id: Option<&str>) -> Result<()> {
        self.player_request("PUT", "/me/player/pause", &device_query(device_id), None)
            .await?
            .into_result()?;
        Ok(())
    }

    async fn next_track(&self, device_id: Option<&str>) -> Result<()> {
        self.player_request("POST", "/me/player/next", &device_query(device_id), None)
            .await?
            .into_result()?;
        Ok(())
    }

    async fn previous_track(&self, device_id: Option<&str>) -> Result<()> {
        self.player_request("POST", "/me/player/previous", &device_query(device_id), None)
            .await?
            .into_result()?;
        Ok(())
    }

    async fn seek(&self, position_ms: u64, device_id: Option<&str>) -> Result<()> {
        let mut query = device_query(device_id);
        query.push(("position_ms", position_ms.to_string()));
        self.player_request("PUT", "/me/player/seek", &query, None)
            .await?
            .into_result()?;
        Ok(())
    }

    async fn set_volume(&self, percent: u32, device_id: Option<&str>) -> Result<()> {
        let mut query = device_query(device_id);
        query.push(("volume_percent", percent.min(100).to_string()));
        self.player_request("PUT", "/me/player/volume", &query, None)
            .await?
            .into_result()?;
        Ok(())
    }

    async fn enqueue(&self, uri: &str, device_id: Option<&str>) -> Result<()> {
        let mut query = device_query(device_id);
        query.push(("uri", uri.to_string()));
        self.player_request("POST", "/me/player/queue", &query, None)
            .await?
            .into_result()?;
        Ok(())
    }

    fn set_access_token(&self, token: &str) -> Result<()> {
        // The raw client (every player call) picks the new token up
        // immediately. The rspotify search client keeps its
        // construction-time token until the engine is rebuilt, which the
        // app layer does on the next login/refresh cycle.
        self.raw_client().set_access_token(token);
        Ok(())
    }
}
