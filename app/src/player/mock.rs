//! Scripted PlaybackEngine for tests. No network, no clock: tests set the
//! device list and the playback state by hand, drive the runner tick by
//! tick, and assert on the recorded call log.
//!
//! Every playback method logs its call first, then applies a scripted
//! failure if one was queued for that method (so a failing call still
//! shows in the log, and failures can be aimed at a single method).

use crate::engine::{
    Album, Artist, Device, PlaybackEngine, PlaybackState, PlayRequest, SearchPage, SpotifyEngine,
    Track,
};
use crate::error::{EngineError, Result};
use std::collections::VecDeque;
use std::sync::Mutex;

#[derive(Debug, Clone)]
pub struct ScriptedFailure {
    pub status: u16,
    pub body: String,
    pub retry_after_secs: Option<u64>,
}

impl ScriptedFailure {
    pub fn new(status: u16, body: &str, retry_after_secs: Option<u64>) -> Self {
        Self {
            status,
            body: body.to_string(),
            retry_after_secs,
        }
    }
}

#[derive(Default)]
pub struct MockEngine {
    devices_list: Mutex<Vec<Device>>,
    playback: Mutex<Option<PlaybackState>>,
    calls: Mutex<Vec<String>>,
    failures: Mutex<VecDeque<(String, ScriptedFailure)>>,
    token_swaps: Mutex<Vec<String>>,
    artists: Mutex<Vec<Artist>>,
    albums: Mutex<Vec<Album>>,
    tracks: Mutex<Vec<Track>>,
    top_tracks: Mutex<Vec<Track>>,
    album_tracks: Mutex<Vec<Track>>,
    my_top_artists: Mutex<Vec<Artist>>,
    my_top_tracks: Mutex<Vec<Track>>,
    library: Mutex<Vec<Track>>,
}

/// Window a canned result list into a SearchPage, like a real backend.
fn page_of<T: Clone>(items: &[T], limit: u32, offset: u32) -> SearchPage<T> {
    let total = items.len() as u32;
    let start = (offset as usize).min(items.len());
    let end = ((offset as usize) + (limit as usize)).min(items.len());
    SearchPage {
        items: items[start..end].to_vec(),
        total,
        limit,
        offset,
    }
}

impl MockEngine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_devices(&self, devices: Vec<Device>) {
        *self.devices_list.lock().unwrap() = devices;
    }

    pub fn set_playback(&self, playback: Option<PlaybackState>) {
        *self.playback.lock().unwrap() = playback;
    }

    pub fn set_artists(&self, artists: Vec<Artist>) {
        *self.artists.lock().unwrap() = artists;
    }

    pub fn set_albums(&self, albums: Vec<Album>) {
        *self.albums.lock().unwrap() = albums;
    }

    pub fn set_tracks(&self, tracks: Vec<Track>) {
        *self.tracks.lock().unwrap() = tracks;
    }

    pub fn set_top_tracks(&self, tracks: Vec<Track>) {
        *self.top_tracks.lock().unwrap() = tracks;
    }

    pub fn set_album_tracks(&self, tracks: Vec<Track>) {
        *self.album_tracks.lock().unwrap() = tracks;
    }

    pub fn set_my_top_artists(&self, artists: Vec<Artist>) {
        *self.my_top_artists.lock().unwrap() = artists;
    }

    pub fn set_my_top_tracks(&self, tracks: Vec<Track>) {
        *self.my_top_tracks.lock().unwrap() = tracks;
    }

    pub fn set_library_tracks(&self, tracks: Vec<Track>) {
        *self.library.lock().unwrap() = tracks;
    }

    /// Queue a failure for one method ("play", "devices", ...). It fires
    /// on that method's next call, in queue order per method.
    pub fn push_failure(&self, method: &str, failure: ScriptedFailure) {
        self.failures
            .lock()
            .unwrap()
            .push_back((method.to_string(), failure));
    }

    pub fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    pub fn calls_starting_with(&self, prefix: &str) -> Vec<String> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c.starts_with(prefix))
            .cloned()
            .collect()
    }

    pub fn token_swaps(&self) -> Vec<String> {
        self.token_swaps.lock().unwrap().clone()
    }

    fn log(&self, call: String) {
        self.calls.lock().unwrap().push(call);
    }

    fn maybe_fail(&self, method: &str) -> Result<()> {
        let mut queue = self.failures.lock().unwrap();
        if matches!(queue.front(), Some((m, _)) if m == method) {
            let (_, f) = queue.pop_front().unwrap();
            return Err(EngineError::Api {
                status: f.status,
                body: f.body,
                retry_after_secs: f.retry_after_secs,
            });
        }
        Ok(())
    }
}

pub fn device(id: &str, active: bool) -> Device {
    Device {
        id: Some(id.to_string()),
        name: format!("device-{id}"),
        device_type: "Computer".to_string(),
        is_active: active,
        is_restricted: false,
        volume_percent: Some(50),
    }
}

pub fn playback(track_uri: Option<&str>, device_id: Option<&str>, is_playing: bool) -> PlaybackState {
    PlaybackState {
        device_id: device_id.map(|s| s.to_string()),
        is_playing,
        progress_ms: Some(1_000),
        track_id: track_uri
            .and_then(|u| u.rsplit(':').next())
            .map(|s| s.to_string()),
        track_uri: track_uri.map(|s| s.to_string()),
        context_uri: None,
        timestamp_ms: None,
        private_session: None,
        device_name: None,
        track_name: None,
        skipped_to_current: false,
    }
}

impl SpotifyEngine for MockEngine {
    fn backend_name(&self) -> &str {
        "mock"
    }

    async fn search_artists(
        &self,
        query: &str,
        limit: u32,
        offset: u32,
    ) -> Result<SearchPage<Artist>> {
        self.log(format!("search_artists:{query}"));
        self.maybe_fail("search_artists")?;
        Ok(page_of(&self.artists.lock().unwrap(), limit, offset))
    }

    async fn search_tracks(
        &self,
        query: &str,
        limit: u32,
        offset: u32,
    ) -> Result<SearchPage<Track>> {
        self.log(format!("search_tracks:{query}"));
        self.maybe_fail("search_tracks")?;
        Ok(page_of(&self.tracks.lock().unwrap(), limit, offset))
    }

    async fn search_albums(
        &self,
        query: &str,
        limit: u32,
        offset: u32,
    ) -> Result<SearchPage<Album>> {
        self.log(format!("search_albums:{query}"));
        self.maybe_fail("search_albums")?;
        Ok(page_of(&self.albums.lock().unwrap(), limit, offset))
    }

    async fn artist_top_tracks(&self, artist_id: &str, _market: &str) -> Result<Vec<Track>> {
        self.log(format!("artist_top_tracks:{artist_id}"));
        self.maybe_fail("artist_top_tracks")?;
        Ok(self.top_tracks.lock().unwrap().clone())
    }

    async fn album_tracks(
        &self,
        album_id: &str,
        limit: u32,
        offset: u32,
    ) -> Result<SearchPage<Track>> {
        self.log(format!("album_tracks:{album_id}"));
        self.maybe_fail("album_tracks")?;
        Ok(page_of(&self.album_tracks.lock().unwrap(), limit, offset))
    }

    async fn top_artists(&self, limit: u32) -> Result<Vec<Artist>> {
        self.log("top_artists".to_string());
        self.maybe_fail("top_artists")?;
        Ok(self
            .my_top_artists
            .lock()
            .unwrap()
            .iter()
            .take(limit as usize)
            .cloned()
            .collect())
    }

    async fn top_tracks(&self, limit: u32) -> Result<Vec<Track>> {
        self.log("top_tracks".to_string());
        self.maybe_fail("top_tracks")?;
        Ok(self
            .my_top_tracks
            .lock()
            .unwrap()
            .iter()
            .take(limit as usize)
            .cloned()
            .collect())
    }

    async fn library_tracks(&self, limit: u32) -> Result<Vec<Track>> {
        self.log("library_tracks".to_string());
        self.maybe_fail("library_tracks")?;
        Ok(self
            .library
            .lock()
            .unwrap()
            .iter()
            .take(limit as usize)
            .cloned()
            .collect())
    }
}

impl PlaybackEngine for MockEngine {
    async fn devices(&self) -> Result<Vec<Device>> {
        self.log("devices".to_string());
        self.maybe_fail("devices")?;
        Ok(self.devices_list.lock().unwrap().clone())
    }

    async fn transfer_playback(&self, device_id: &str, force_play: bool) -> Result<()> {
        self.log(format!("transfer:{device_id}:{force_play}"));
        self.maybe_fail("transfer")
    }

    async fn current_playback(&self) -> Result<Option<PlaybackState>> {
        self.log("current_playback".to_string());
        self.maybe_fail("current_playback")?;
        Ok(self.playback.lock().unwrap().clone())
    }

    async fn play(&self, request: &PlayRequest, device_id: Option<&str>) -> Result<()> {
        let what = request
            .uris
            .as_ref()
            .map(|u| u.join(","))
            .unwrap_or_else(|| request.context_uri.clone().unwrap_or_default());
        self.log(format!("play:{what}@{}", device_id.unwrap_or("-")));
        self.maybe_fail("play")
    }

    async fn pause(&self, device_id: Option<&str>) -> Result<()> {
        self.log(format!("pause@{}", device_id.unwrap_or("-")));
        self.maybe_fail("pause")
    }

    async fn deactivate(&self) -> Result<()> {
        self.log("deactivate".to_string());
        self.maybe_fail("deactivate")
    }

    async fn next_track(&self, device_id: Option<&str>) -> Result<()> {
        self.log(format!("next@{}", device_id.unwrap_or("-")));
        self.maybe_fail("next")
    }

    async fn previous_track(&self, device_id: Option<&str>) -> Result<()> {
        self.log(format!("previous@{}", device_id.unwrap_or("-")));
        self.maybe_fail("previous")
    }

    async fn seek(&self, position_ms: u64, device_id: Option<&str>) -> Result<()> {
        self.log(format!("seek:{position_ms}@{}", device_id.unwrap_or("-")));
        self.maybe_fail("seek")
    }

    async fn set_volume(&self, percent: u32, device_id: Option<&str>) -> Result<()> {
        self.log(format!("volume:{percent}@{}", device_id.unwrap_or("-")));
        self.maybe_fail("volume")
    }

    async fn enqueue(&self, uri: &str, device_id: Option<&str>) -> Result<()> {
        self.log(format!("enqueue:{uri}@{}", device_id.unwrap_or("-")));
        self.maybe_fail("enqueue")
    }

    fn set_access_token(&self, token: &str) -> Result<()> {
        self.log("set_token".to_string());
        self.token_swaps.lock().unwrap().push(token.to_string());
        Ok(())
    }
}
