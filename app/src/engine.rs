//! The SpotifyEngine seam. Everything above this layer (scheduler, UI in
//! the desktop shell) talks to this trait only, so the backend can be swapped
//! (rspotify today, raw HTTP or a mock in tests) without touching callers.

use crate::error::Result;
use serde::{Deserialize, Serialize};

/// Spotify dev-mode search is capped at limit=10; the engine clamps to it.
pub const MAX_SEARCH_LIMIT: u32 = 10;

pub fn clamp_limit(limit: u32) -> u32 {
    limit.clamp(1, MAX_SEARCH_LIMIT)
}

/// Bare base62 id from whatever shape a pick was stored in. Search
/// results, share links, and older state files variously carry
/// `spotify:album:<id>` URIs or open.spotify.com URLs; the Web API
/// endpoints want the bare id and answer 400 "Invalid base62 id"
/// for anything else (album picks stored as full URIs).
pub fn normalize_spotify_id(id: &str) -> String {
    let id = id.trim();
    if let Some(rest) = id.split("open.spotify.com/").nth(1) {
        let tail = rest.split(['?', '#']).next().unwrap_or(rest);
        if let Some(last) = tail.rsplit('/').next() {
            if !last.is_empty() {
                return last.to_string();
            }
        }
    }
    if let Some(rest) = id.strip_prefix("spotify:") {
        if let Some(last) = rest.rsplit(':').next() {
            if !last.is_empty() {
                return last.to_string();
            }
        }
    }
    id.to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artist {
    pub id: String,
    pub name: String,
    pub genres: Vec<String>,
    pub popularity: Option<u32>,
    pub followers: Option<u64>,
    pub image_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Track {
    pub id: String,
    pub name: String,
    pub artists: Vec<String>,
    pub album_name: Option<String>,
    pub duration_ms: u64,
    pub explicit: bool,
    pub popularity: Option<u32>,
    /// Album cover URL when the backend hands one back (the Web API
    /// always does; librespot builds it from the album cover file id).
    /// None means the backend genuinely had no artwork, and the UI
    /// shows its placeholder tile rather than a made-up image.
    #[serde(default)]
    pub image_url: Option<String>,
    /// The 30 second preview clip URL when the catalog side hands one
    /// back. Spotify returns null for plenty of tracks (and for most
    /// development-mode apps), and the librespot side never has one,
    /// so None is a normal answer, not an error. The UI plays these
    /// public sample files locally; they never touch the listening
    /// engine and never count as plays.
    #[serde(default)]
    pub preview_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Album {
    pub id: String,
    pub name: String,
    pub artists: Vec<String>,
    pub release_date: Option<String>,
    pub total_tracks: Option<u32>,
    pub image_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchPage<T> {
    pub items: Vec<T>,
    pub total: u32,
    pub limit: u32,
    pub offset: u32,
}

impl<T> SearchPage<T> {
    pub fn empty(limit: u32, offset: u32) -> Self {
        Self {
            items: Vec::new(),
            total: 0,
            limit,
            offset,
        }
    }
}

/// The backend seam. Implementations: RspotifyEngine (production), plus
/// whatever a test or a future swap needs.
#[allow(async_fn_in_trait)]
pub trait SpotifyEngine: Send + Sync {
    /// Short backend name for logs/diagnostics ("rspotify", "mock", ...).
    fn backend_name(&self) -> &str;

    async fn search_artists(
        &self,
        query: &str,
        limit: u32,
        offset: u32,
    ) -> Result<SearchPage<Artist>>;

    async fn search_tracks(
        &self,
        query: &str,
        limit: u32,
        offset: u32,
    ) -> Result<SearchPage<Track>>;

    async fn search_albums(
        &self,
        query: &str,
        limit: u32,
        offset: u32,
    ) -> Result<SearchPage<Album>>;

    /// Detail lookup for the picking flow: picking an
    /// artist in the UI means choosing from their songs, so the catalog
    /// side needs the artist's top tracks. `market` is the ISO 3166-1
    /// alpha-2 country code Spotify requires for this endpoint (the
    /// caller passes the account's country); rankings are per-market.
    async fn artist_top_tracks(&self, artist_id: &str, market: &str) -> Result<Vec<Track>>;

    /// Whether this backend has learned that Spotify refuses the
    /// top-tracks endpoint for this app (development tier
    /// answers 403). Once known, artist expansion goes straight to
    /// albums instead of paying a refused round trip per artist per
    /// flip. The shell persists the flag across restarts.
    fn top_tracks_refused(&self) -> bool {
        false
    }

    /// Restore the remembered refusal at startup.
    fn set_top_tracks_refused(&self, _refused: bool) {}

    /// Detail lookup for the picking flow: the track list
    /// of one album, paged like search.
    async fn album_tracks(
        &self,
        album_id: &str,
        limit: u32,
        offset: u32,
    ) -> Result<SearchPage<Track>>;

    /// The account's own most-played artists, long term (the Web API's
    /// /me/top/artists). Only the catalog backend can do this; other
    /// backends inherit the Unsupported default. `limit` clamps to 50,
    /// the endpoint's own maximum.
    async fn top_artists(&self, _limit: u32) -> Result<Vec<Artist>> {
        Err(crate::error::EngineError::Unsupported(
            "top artists needs the Web API catalog login".into(),
        ))
    }

    /// The account's own most-played tracks, long term (/me/top/tracks).
    /// Same deal as top_artists.
    async fn top_tracks(&self, _limit: u32) -> Result<Vec<Track>> {
        Err(crate::error::EngineError::Unsupported(
            "top tracks needs the Web API catalog login".into(),
        ))
    }

    /// The account's liked songs (/me/tracks), newest first. Needs
    /// the user-library-read scope; a login from before that scope
    /// existed answers 403 and the caller falls back honestly.
    async fn library_tracks(&self, _limit: u32) -> Result<Vec<Track>> {
        Err(crate::error::EngineError::Unsupported(
            "library tracks need the Web API catalog login".into(),
        ))
    }
}


/// A Spotify Connect device: some copy of the official Spotify app signed
/// into the account. Playback control is remote control of one of these;
/// the engine never plays audio itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    pub id: Option<String>,
    pub name: String,
    pub device_type: String,
    pub is_active: bool,
    pub is_restricted: bool,
    pub volume_percent: Option<u32>,
}

/// A snapshot of what the account is currently playing, as reported by
/// GET /me/player.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaybackState {
    pub device_id: Option<String>,
    pub is_playing: bool,
    pub progress_ms: Option<u64>,
    pub track_id: Option<String>,
    pub track_uri: Option<String>,
    pub context_uri: Option<String>,
    /// When Spotify says this playback state was true (epoch ms, the
    /// Web API's `timestamp` field). Lets callers tell live listening
    /// from a stale snapshot of something stopped minutes ago. The
    /// librespot backend has no account-wide view and returns None.
    pub timestamp_ms: Option<i64>,
    /// Whether the account is in a Spotify Private Session.
    ///
    /// IMPORTANT: the Web API does not expose this. GET /me/player has no
    /// private_session field (checked against the API reference and
    /// rspotify's models, Dec 2026), so real backends return None
    /// ("unknown") here. Callers must surface it as unknown and warn the
    /// user to check the official app themselves; never treat None as
    /// "private session is off".
    pub private_session: Option<bool>,
    /// Name of the device playback is on, when the backend knows it
    /// (cluster device map, Web API device object). The UI names
    /// where the user is playing when the engine yields.
    #[serde(default)]
    pub device_name: Option<String>,
    /// Name of the current track, when the backend knows it without
    /// a catalog lookup. Lets the yield wording say what he is
    /// playing, not just that something is.
    #[serde(default)]
    pub track_name: Option<String>,
    /// The current track was reached by skipping the previous one
    /// (it loaded without the previous track ending), not by the
    /// previous track finishing. A user skipping queue tracks from
    /// Spotify is respected, never read as a skip storm.
    #[serde(default)]
    pub skipped_to_current: bool,
}

/// What to start playing: an explicit list of track URIs, or a context
/// (album/playlist/artist URI) with an optional offset into it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PlayRequest {
    pub uris: Option<Vec<String>>,
    pub context_uri: Option<String>,
    pub offset_index: Option<usize>,
    pub position_ms: u64,
}

impl PlayRequest {
    pub fn uris(uris: Vec<String>) -> Self {
        Self {
            uris: Some(uris),
            ..Default::default()
        }
    }

    pub fn context(context_uri: String, offset_index: Option<usize>) -> Self {
        Self {
            uris: None,
            context_uri: Some(context_uri),
            offset_index,
            position_ms: 0,
        }
    }
}

/// Playback half of the seam (Spotify Connect remote control). Splits
/// from `SpotifyEngine` so catalog-only consumers never see it, but it is
/// the same seam family: one backend implements both, tests mock both.
/// Best device to hand the user's own playback back to: any of his
/// devices that is not ours and not restricted, in the order Spotify
/// listed them (its list only carries recently seen devices, so the
/// first entries are the ones he just touched, phone, desktop or
/// web alike). None when he has no other device Spotify can see.
pub fn pick_hand_back_device<'a>(devices: &'a [Device], own_device_id: Option<&str>) -> Option<&'a Device> {
    devices.iter().find(|d| {
        !d.is_restricted
            && d.id.as_deref().map(|id| Some(id) != own_device_id).unwrap_or(false)
    })
}

#[allow(async_fn_in_trait)]
pub trait PlaybackEngine: SpotifyEngine {
    async fn devices(&self) -> Result<Vec<Device>>;
    async fn transfer_playback(&self, device_id: &str, force_play: bool) -> Result<()>;

    /// Hand playback that landed on our device back to one of the
    /// user's own devices, playing. He tapped a song on his phone
    /// (or desktop, or web) while our device held the seat, so
    /// Spotify loaded his song here, into the silent sink. Yielding
    /// alone leaves it playing silently; this moves it to his
    /// device. Ok(None) when no other device is visible: the yield
    /// stands as before. Backends whose devices() only knows itself
    /// (librespot) override this through a side that can see the
    /// account's devices (the hybrid's Web API catalog side).
    async fn hand_back_playback(&self, own_device_id: Option<&str>) -> Result<Option<Device>> {
        let devices = self.devices().await?;
        let Some(target) = pick_hand_back_device(&devices, own_device_id) else {
            return Ok(None);
        };
        let target = target.clone();
        self.transfer_playback(target.id.as_deref().unwrap(), true).await?;
        Ok(Some(target))
    }
    /// Ok(None) when nothing is playing anywhere on the account.
    async fn current_playback(&self) -> Result<Option<PlaybackState>>;
    async fn play(&self, request: &PlayRequest, device_id: Option<&str>) -> Result<()>;
    async fn pause(&self, device_id: Option<&str>) -> Result<()>;
    /// Give up the active Connect seat, not just pause on it.
    /// Pausing alone leaves Spotify naming this device as the
    /// player ("Playing on Spotifylarped") while the Switch is
    /// off. Backends with a real disconnect override this; the
    /// default is the plain pause.
    async fn deactivate(&self) -> Result<()> {
        self.pause(None).await
    }
    async fn next_track(&self, device_id: Option<&str>) -> Result<()>;
    async fn previous_track(&self, device_id: Option<&str>) -> Result<()>;
    async fn seek(&self, position_ms: u64, device_id: Option<&str>) -> Result<()>;
    async fn set_volume(&self, percent: u32, device_id: Option<&str>) -> Result<()>;
    /// Append a track to Spotify's own playback queue on the device.
    async fn enqueue(&self, uri: &str, device_id: Option<&str>) -> Result<()>;

    /// Swap the access token after a 401 refresh, so a session can keep
    /// running on the fresh token. Backends that cannot swap at runtime
    /// return Err and the caller rebuilds the engine instead.
    fn set_access_token(&self, _token: &str) -> Result<()> {
        Err(crate::error::EngineError::Backend(
            "backend cannot swap access token at runtime".into(),
        ))
    }
}

#[cfg(test)]
mod normalize_tests {
    use super::normalize_spotify_id;

    #[test]
    fn strips_uri_prefixes_and_urls() {
        // Stored shapes seen in the wild: full URIs and bare ids.
        assert_eq!(
            normalize_spotify_id("spotify:album:0OAv7DCME2AV4q1KPO95HY"),
            "0OAv7DCME2AV4q1KPO95HY"
        );
        assert_eq!(
            normalize_spotify_id("spotify:artist:3TVXtAsR1Inumwj472S9r4"),
            "3TVXtAsR1Inumwj472S9r4"
        );
        assert_eq!(
            normalize_spotify_id("spotify:track:11pEKMLmavDu8fxOB5QjbQ"),
            "11pEKMLmavDu8fxOB5QjbQ"
        );
        assert_eq!(
            normalize_spotify_id("https://open.spotify.com/album/0OAv7DCME2AV4q1KPO95HY?si=x"),
            "0OAv7DCME2AV4q1KPO95HY"
        );
        // Bare ids pass through untouched.
        assert_eq!(normalize_spotify_id("3qiHUAX7zY4Qnjx8TNUzVx"), "3qiHUAX7zY4Qnjx8TNUzVx");
        assert_eq!(normalize_spotify_id("  3qiHUAX7zY4Qnjx8TNUzVx "), "3qiHUAX7zY4Qnjx8TNUzVx");
    }
}
