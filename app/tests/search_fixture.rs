//! Fixture tests: the canned Spotify /search response must deserialize into
//! the DTO layer and convert into typed engine results. No network, no account.

use spotifylarped_engine::search::{page_into, SearchResponseDto};

const FIXTURE: &str = include_str!("fixtures/search_response.json");

fn parsed() -> SearchResponseDto {
    serde_json::from_str(FIXTURE).expect("fixture must deserialize")
}

#[test]
fn fixture_artists_convert() {
    let dto = parsed();
    let page = page_into::<_, spotifylarped_engine::Artist>(dto.artists, 10, 0);
    assert_eq!(page.total, 2);
    assert_eq!(page.limit, 10);
    assert_eq!(page.items.len(), 2);
    let daft = &page.items[0];
    assert_eq!(daft.name, "Daft Punk");
    assert_eq!(daft.id, "4tZwfgrHOc3mvqYlEYSvVi");
    assert_eq!(daft.genres, vec!["electronic", "house"]);
    assert_eq!(daft.popularity, Some(78));
    assert_eq!(daft.followers, Some(5_123_456));
    assert_eq!(daft.image_url.as_deref(), Some("https://i.scdn.co/image/daft-640"));
    assert_eq!(page.items[1].image_url, None);
}

#[test]
fn fixture_tracks_convert() {
    let dto = parsed();
    let page = page_into::<_, spotifylarped_engine::Track>(dto.tracks, 10, 0);
    assert_eq!(page.total, 42);
    assert_eq!(page.items.len(), 2);
    let lucky = &page.items[0];
    assert_eq!(lucky.name, "Get Lucky");
    assert_eq!(lucky.artists, vec!["Daft Punk", "Pharrell Williams"]);
    assert_eq!(lucky.album_name.as_deref(), Some("Random Access Memories"));
    assert_eq!(lucky.duration_ms, 369_626);
    assert!(!lucky.explicit);
    assert_eq!(lucky.popularity, Some(82));
    // The cover comes off the track's album images.
    assert_eq!(lucky.image_url.as_deref(), Some("https://i.scdn.co/image/ram-640"));
    // The preview clip rides through with the track; the second
    // fixture track has none and keeps an honest None.
    assert_eq!(lucky.preview_url.as_deref(), Some("https://p.scdn.co/mp3-preview/get-lucky-clip"));
    assert_eq!(page.items[1].preview_url, None);
    assert!(page.items[1].explicit);
    // The second fixture track's album carries no images, and that
    // stays an honest None rather than a borrowed cover.
    assert_eq!(page.items[1].image_url, None);
}

#[test]
fn fixture_albums_convert() {
    let dto = parsed();
    let page = page_into::<_, spotifylarped_engine::Album>(dto.albums, 10, 0);
    assert_eq!(page.total, 2);
    let ram = &page.items[0];
    assert_eq!(ram.name, "Random Access Memories");
    assert_eq!(ram.release_date.as_deref(), Some("2013-05-17"));
    assert_eq!(ram.total_tracks, Some(13));
    assert_eq!(ram.artists, vec!["Daft Punk"]);
    assert_eq!(page.items[1].total_tracks, Some(14));
}

#[test]
fn missing_section_becomes_empty_page() {
    let dto: SearchResponseDto = serde_json::from_str("{}").unwrap();
    let page = page_into::<_, spotifylarped_engine::Artist>(dto.artists, 10, 5);
    assert_eq!(page.total, 0);
    assert_eq!(page.offset, 5);
    assert!(page.items.is_empty());
}
