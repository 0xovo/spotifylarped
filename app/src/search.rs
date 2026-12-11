//! Serde DTOs mirroring the Spotify Web API `GET /search` response shape,
//! plus conversion into the engine's typed results. This layer is what the
//! fixture tests pin down, and it backs the raw-HTTP search path.

use crate::engine::{Album, Artist, SearchPage, Track};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
pub struct PageDto<T> {
    pub items: Vec<T>,
    pub total: u32,
    pub limit: u32,
    pub offset: u32,
}

#[derive(Debug, Deserialize)]
pub struct ImageDto {
    pub url: String,
}

#[derive(Debug, Deserialize)]
pub struct FollowersDto {
    pub total: u64,
}

#[derive(Debug, Deserialize)]
pub struct ArtistDto {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub genres: Vec<String>,
    #[serde(default)]
    pub popularity: Option<u32>,
    #[serde(default)]
    pub followers: Option<FollowersDto>,
    #[serde(default)]
    pub images: Vec<ImageDto>,
}

#[derive(Debug, Deserialize)]
pub struct SimplifiedArtistDto {
    pub name: String,
}

#[derive(Debug, Deserialize)]
pub struct SimplifiedAlbumDto {
    pub name: String,
    #[serde(default)]
    pub images: Vec<ImageDto>,
}

#[derive(Debug, Deserialize)]
pub struct TrackDto {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub artists: Vec<SimplifiedArtistDto>,
    #[serde(default)]
    pub album: Option<SimplifiedAlbumDto>,
    pub duration_ms: u64,
    #[serde(default)]
    pub explicit: bool,
    #[serde(default)]
    pub popularity: Option<u32>,
    #[serde(default)]
    pub preview_url: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct AlbumDto {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub artists: Vec<SimplifiedArtistDto>,
    #[serde(default)]
    pub release_date: Option<String>,
    #[serde(default)]
    pub total_tracks: Option<u32>,
    #[serde(default)]
    pub images: Vec<ImageDto>,
}

/// `GET /me/tracks` (liked songs) shape: each item wraps a track,
/// and the track can be null for a song that left the catalog.
#[derive(Debug, Deserialize)]
pub struct SavedTracksDto {
    #[serde(default)]
    pub items: Vec<SavedTrackDto>,
}

#[derive(Debug, Deserialize)]
pub struct SavedTrackDto {
    #[serde(default)]
    pub track: Option<TrackDto>,
}

/// `GET /artists/{id}/top-tracks` response shape: a bare tracks array,
/// no paging envelope.
#[derive(Debug, Deserialize)]
pub struct TopTracksDto {
    pub tracks: Vec<TrackDto>,
}

#[derive(Debug, Default, Deserialize)]
pub struct SearchResponseDto {
    #[serde(default)]
    pub artists: Option<PageDto<ArtistDto>>,
    #[serde(default)]
    pub tracks: Option<PageDto<TrackDto>>,
    #[serde(default)]
    pub albums: Option<PageDto<AlbumDto>>,
}

impl From<ArtistDto> for Artist {
    fn from(d: ArtistDto) -> Self {
        Artist {
            id: d.id,
            name: d.name,
            genres: d.genres,
            popularity: d.popularity,
            followers: d.followers.map(|f| f.total),
            image_url: d.images.into_iter().next().map(|i| i.url),
        }
    }
}

impl From<TrackDto> for Track {
    fn from(d: TrackDto) -> Self {
        // The cover lives on the track's album in the API shape.
        let (album_name, image_url) = match d.album {
            Some(a) => (
                Some(a.name),
                a.images.into_iter().next().map(|i| i.url),
            ),
            None => (None, None),
        };
        Track {
            id: d.id,
            name: d.name,
            artists: d.artists.into_iter().map(|a| a.name).collect(),
            album_name,
            duration_ms: d.duration_ms,
            explicit: d.explicit,
            popularity: d.popularity,
            image_url,
            preview_url: d.preview_url,
        }
    }
}

impl From<AlbumDto> for Album {
    fn from(d: AlbumDto) -> Self {
        Album {
            id: d.id,
            name: d.name,
            artists: d.artists.into_iter().map(|a| a.name).collect(),
            release_date: d.release_date,
            total_tracks: d.total_tracks,
            image_url: d.images.into_iter().next().map(|i| i.url),
        }
    }
}

pub fn page_into<T, U>(page: Option<PageDto<T>>, limit: u32, offset: u32) -> SearchPage<U>
where
    U: From<T>,
{
    match page {
        Some(p) => SearchPage {
            items: p.items.into_iter().map(U::from).collect(),
            total: p.total,
            limit: p.limit,
            offset: p.offset,
        },
        None => SearchPage::empty(limit, offset),
    }
}
