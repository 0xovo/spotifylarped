//! rspotify-backed SpotifyEngine implementation (rspotify pinned =0.16.1).
//! The client is built from our own TokenSet (auth + keyring layers own the
//! token lifecycle); rspotify is used for typed API calls. Where rspotify is
//! thin, callers can drop to RawSpotifyClient (raw.rs) with the same token.

use crate::config::Config;
use crate::engine::{
    clamp_limit, normalize_spotify_id, Album, Artist, SearchPage, SpotifyEngine, Track,
};
use crate::error::{EngineError, Result};
use crate::raw::RawSpotifyClient;
use crate::token_store::TokenSet;
use rspotify::model::{SearchResult, SearchType};
use rspotify::prelude::*;
use rspotify::{AuthCodePkceSpotify, Credentials, OAuth, Token};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};

pub struct RspotifyEngine {
    client: AuthCodePkceSpotify,
    raw: RawSpotifyClient,
    /// Set the first time top-tracks answers 403: the tier refusal
    /// does not heal between flips, so stop asking.
    top_tracks_refused: AtomicBool,
}

impl RspotifyEngine {
    pub fn new(config: &Config, token: &TokenSet) -> Self {
        let expires_at = chrono::DateTime::from_timestamp(token.expires_at_unix, 0);
        let remaining = expires_at
            .map(|e| e.signed_duration_since(chrono::Utc::now()).num_seconds())
            .unwrap_or(0)
            .max(0);
        let rspotify_token = Token {
            access_token: token.access_token.clone(),
            expires_in: chrono::Duration::seconds(remaining),
            expires_at,
            refresh_token: token.refresh_token.clone(),
            scopes: token
                .scopes
                .split(' ')
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
                .collect::<HashSet<String>>(),
        };
        let mut client = AuthCodePkceSpotify::from_token(rspotify_token);
        client.creds = Credentials::new_pkce(&config.client_id);
        client.oauth = OAuth {
            redirect_uri: config.redirect_uri(),
            scopes: crate::auth::SCOPES
                .iter()
                .map(|s| s.to_string())
                .collect(),
            ..Default::default()
        };
        Self {
            client,
            raw: RawSpotifyClient::new(token.access_token.clone()),
            top_tracks_refused: AtomicBool::new(false),
        }
    }

    /// Escape hatch: the raw HTTP client sharing this engine's access token.
    pub fn raw_client(&self) -> &RawSpotifyClient {
        &self.raw
    }

    /// Artist expansion for tiers where top-tracks is refused:
    /// the artist's three most recent albums/singles, their track
    /// lists merged and deduped, capped at 30. Recent releases
    /// first is what the albums endpoint returns.
    async fn artist_tracks_via_albums(
        &self,
        artist_id: &str,
        market: &str,
    ) -> Result<Vec<Track>> {
        let page: crate::search::PageDto<crate::search::AlbumDto> = self
            .raw
            .get_json(&format!(
                "/artists/{artist_id}/albums?limit=3&include_groups=album,single&market={market}"
            ))
            .await?;
        let mut seen: HashSet<String> = HashSet::new();
        let mut out: Vec<Track> = Vec::new();
        for album in page.items {
            let tracks = self.album_tracks(&album.id, 50, 0).await?;
            for mut t in tracks.items {
                if t.id.is_empty() || !seen.insert(t.id.clone()) {
                    continue;
                }
                // Simplified album-track DTOs carry no album block;
                // the cover lives on the album we came from.
                if t.album_name.is_none() {
                    t.album_name = Some(album.name.clone());
                }
                if t.image_url.is_none() {
                    t.image_url = album.images.first().map(|i| i.url.clone());
                }
                out.push(t);
                if out.len() >= 30 {
                    return Ok(out);
                }
            }
        }
        Ok(out)
    }

    async fn search(
        &self,
        query: &str,
        kind: SearchType,
        limit: u32,
        offset: u32,
    ) -> Result<SearchResult> {
        self.client
            .search(query, kind, None, None, Some(clamp_limit(limit)), Some(offset))
            .await
            .map_err(|e| EngineError::Backend(e.to_string()))
    }
}

#[allow(deprecated)] // Spotify/rspotify deprecated artist genres + followers; still returned today.
fn convert_artist(a: rspotify::model::FullArtist) -> Artist {
    Artist {
        id: a.id.to_string(),
        name: a.name,
        genres: a.genres,
        popularity: Some(a.popularity),
        followers: Some(a.followers.total as u64),
        image_url: a.images.into_iter().next().map(|i| i.url),
    }
}

fn convert_track(t: rspotify::model::FullTrack) -> Track {
    Track {
        id: t.id.map(|i| i.to_string()).unwrap_or_default(),
        name: t.name,
        artists: t.artists.into_iter().map(|a| a.name).collect(),
        image_url: t.album.images.into_iter().next().map(|i| i.url),
        album_name: Some(t.album.name),
        duration_ms: t.duration.num_milliseconds().max(0) as u64,
        explicit: t.explicit,
        popularity: Some(t.popularity),
        preview_url: t.preview_url,
    }
}

fn convert_album(a: rspotify::model::SimplifiedAlbum) -> Album {
    Album {
        id: a.id.map(|i| i.to_string()).unwrap_or_default(),
        name: a.name,
        artists: a.artists.into_iter().map(|x| x.name).collect(),
        release_date: a.release_date,
        // SimplifiedAlbum carries no total_tracks; the raw path fills it.
        total_tracks: None,
        image_url: a.images.into_iter().next().map(|i| i.url),
    }
}

impl SpotifyEngine for RspotifyEngine {
    fn backend_name(&self) -> &str {
        "rspotify"
    }

    async fn search_artists(
        &self,
        query: &str,
        limit: u32,
        offset: u32,
    ) -> Result<SearchPage<Artist>> {
        match self.search(query, SearchType::Artist, limit, offset).await? {
            SearchResult::Artists(page) => Ok(SearchPage {
                items: page.items.into_iter().map(convert_artist).collect(),
                total: page.total,
                limit: page.limit,
                offset: page.offset,
            }),
            _ => Ok(SearchPage::empty(clamp_limit(limit), offset)),
        }
    }

    async fn search_tracks(
        &self,
        query: &str,
        limit: u32,
        offset: u32,
    ) -> Result<SearchPage<Track>> {
        match self.search(query, SearchType::Track, limit, offset).await? {
            SearchResult::Tracks(page) => Ok(SearchPage {
                items: page.items.into_iter().map(convert_track).collect(),
                total: page.total,
                limit: page.limit,
                offset: page.offset,
            }),
            _ => Ok(SearchPage::empty(clamp_limit(limit), offset)),
        }
    }

    async fn search_albums(
        &self,
        query: &str,
        limit: u32,
        offset: u32,
    ) -> Result<SearchPage<Album>> {
        match self.search(query, SearchType::Album, limit, offset).await? {
            SearchResult::Albums(page) => Ok(SearchPage {
                items: page.items.into_iter().map(convert_album).collect(),
                total: page.total,
                limit: page.limit,
                offset: page.offset,
            }),
            _ => Ok(SearchPage::empty(clamp_limit(limit), offset)),
        }
    }

    async fn artist_top_tracks(&self, artist_id: &str, market: &str) -> Result<Vec<Track>> {
        // The endpoint requires an ISO 3166-1 alpha-2 market; validate
        // the shape here because the raw client builds the URL by
        // concatenation and a malformed market would corrupt it.
        let market = market.trim().to_ascii_uppercase();
        if market.len() != 2 || !market.bytes().all(|b| b.is_ascii_alphabetic()) {
            return Err(EngineError::InvalidConfig(format!(
                "artist_top_tracks needs a 2-letter market code, got {market:?}"
            )));
        }
        let artist_id = normalize_spotify_id(artist_id);
        if self.top_tracks_refused.load(Ordering::Relaxed) {
            return self.artist_tracks_via_albums(&artist_id, &market).await;
        }
        // Raw path, not rspotify: the response is a bare tracks array
        // (no paging envelope), which the DTO layer already models.
        let dto: std::result::Result<crate::search::TopTracksDto, EngineError> = self
            .raw
            .get_json(&format!("/artists/{artist_id}/top-tracks?market={market}"))
            .await;
        match dto {
            Ok(dto) => Ok(dto.tracks.into_iter().map(Track::from).collect()),
            // Development-tier apps get 403 on top-tracks
            // (probed live 2026-12-10: 403 with market US, SA, and
            // none; artist albums and album tracks answer 200).
            // Expand through the artist's recent albums instead of
            // failing the pick.
            Err(EngineError::Api { status: 403, .. }) => {
                self.top_tracks_refused.store(true, Ordering::Relaxed);
                eprintln!(
                    "catalog: top-tracks refused (403) for artist {artist_id}, expanding via albums"
                );
                self.artist_tracks_via_albums(&artist_id, &market).await
            }
            Err(e) => Err(e),
        }
    }

    fn top_tracks_refused(&self) -> bool {
        self.top_tracks_refused.load(Ordering::Relaxed)
    }

    fn set_top_tracks_refused(&self, refused: bool) {
        self.top_tracks_refused.store(refused, Ordering::Relaxed);
    }

    async fn top_artists(&self, limit: u32) -> Result<Vec<Artist>> {
        // /me/top wants its own limit range (1-50), not the search clamp.
        let limit = limit.clamp(1, 50);
        let page: crate::search::PageDto<crate::search::ArtistDto> = self
            .raw
            .get_json(&format!("/me/top/artists?time_range=long_term&limit={limit}"))
            .await?;
        Ok(page.items.into_iter().map(Artist::from).collect())
    }

    async fn top_tracks(&self, limit: u32) -> Result<Vec<Track>> {
        let limit = limit.clamp(1, 50);
        let page: crate::search::PageDto<crate::search::TrackDto> = self
            .raw
            .get_json(&format!("/me/top/tracks?time_range=long_term&limit={limit}"))
            .await?;
        Ok(page.items.into_iter().map(Track::from).collect())
    }

    async fn library_tracks(&self, limit: u32) -> Result<Vec<Track>> {
        let limit = limit.clamp(1, 50);
        let page: crate::search::SavedTracksDto = self
            .raw
            .get_json(&format!("/me/tracks?limit={limit}"))
            .await?;
        Ok(page
            .items
            .into_iter()
            .filter_map(|i| i.track)
            .map(Track::from)
            .collect())
    }

    async fn album_tracks(
        &self,
        album_id: &str,
        limit: u32,
        offset: u32,
    ) -> Result<SearchPage<Track>> {
        // Album tracks is not search: the endpoint takes limit up
        // to 50 (probed live 2026-12-10, 21 items back), so the
        // dev-mode search clamp must not truncate an album to 10.
        let limit = limit.clamp(1, 50);
        let album_id = normalize_spotify_id(album_id);
        let page: crate::search::PageDto<crate::search::TrackDto> = self
            .raw
            .get_json(&format!(
                "/albums/{album_id}/tracks?limit={limit}&offset={offset}"
            ))
            .await?;
        Ok(crate::search::page_into(Some(page), limit, offset))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use std::collections::HashMap;

    fn engine() -> RspotifyEngine {
        let mut env = HashMap::new();
        env.insert(
            crate::config::CLIENT_ID_ENV.to_string(),
            "test-client-id".to_string(),
        );
        let config = Config::from_map(&env, None).unwrap();
        let token = TokenSet {
            access_token: "test-access".to_string(),
            refresh_token: Some("test-refresh".to_string()),
            expires_at_unix: 4_102_444_800,
            scopes: crate::auth::scope_string(),
        };
        RspotifyEngine::new(&config, &token)
    }

    #[tokio::test]
    async fn artist_top_tracks_rejects_bad_market_before_any_http() {
        let e = engine();
        for bad in ["S", "SAU", "S1", ""] {
            match e.artist_top_tracks("some-artist", bad).await {
                Err(EngineError::InvalidConfig(_)) => {}
                other => panic!("market {bad:?}: expected InvalidConfig, got {other:?}"),
            }
        }
    }
}
