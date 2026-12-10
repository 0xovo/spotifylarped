//! Search-route probe. NOT a product
//! binary: it settles, live, which internal channel can give the
//! librespot backend full catalog search (artists + albums + tracks).
//! It never prints credential material: only statuses, counts, names
//! and response shapes are logged.
//!
//! Routes, tried in order, stopping at the first that returns real
//! artist AND album results:
//!   1. login5 session token -> Web API GET /search, patient backoff
//!      honoring Retry-After.
//!   2. anonymous web-player token -> api-partner Pathfinder
//!      searchDesktop persisted query (hash via SPOTIFYLARPED_PF_HASH).
//!   3. spclient searchview endpoint variants on the session itself.
//!
//! Env: SPOTIFYLARPED_LIBRESPOT_CACHE_DIR points at the cache holding
//! the session credentials. The raw JSON of any successful search
//! response is written under /tmp for fixture/DTO work.

use librespot_core::cache::Cache;
use librespot_core::config::SessionConfig;
use librespot_core::session::Session;
use spotifylarped_engine::raw::build_search_url;
use spotifylarped_engine::search::SearchResponseDto;
use std::path::PathBuf;
use std::time::Duration;

const QUERY: &str = "Drake";
const BROWSER_UA: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

fn snippet(body: &str) -> String {
    body.chars().take(180).collect::<String>().replace(char::from(10), " ")
}

fn save_fixture(route: &str, body: &str) {
    let path = format!("/tmp/larp-search-{route}.json");
    match std::fs::write(&path, body) {
        Ok(()) => println!("[probe] fixture saved: {path} ({} bytes)", body.len()),
        Err(e) => println!("[probe] fixture save failed: {e}"),
    }
}

async fn connect_session() -> Result<Session, String> {
    let dir = std::env::var("SPOTIFYLARPED_LIBRESPOT_CACHE_DIR")
        .map_err(|_| "SPOTIFYLARPED_LIBRESPOT_CACHE_DIR not set".to_string())?;
    let cache = Cache::new(
        Some(PathBuf::from(&dir)),
        Some(PathBuf::from(&dir)),
        Some(PathBuf::from(&dir)),
        None::<u64>,
    )
    .map_err(|e| format!("cache init: {e}"))?;
    let credentials = cache
        .credentials()
        .ok_or_else(|| "no cached credentials in cache dir".to_string())?;
    let session = Session::new(SessionConfig::default(), Some(cache));
    session
        .connect(credentials, false)
        .await
        .map_err(|e| format!("session connect: {e}"))?;
    println!("[probe] session connected (country {})", session.country());
    Ok(session)
}

/// Route 1: login5-minted token against the official Web API search,
/// patiently: honor Retry-After, otherwise exponential backoff, for
/// up to ~5 minutes total.
async fn route1(session: &Session) -> bool {
    println!("[probe] route 1: login5 token -> Web API /search");
    let tok = match session.login5().auth_token().await {
        Ok(t) => t,
        Err(e) => {
            println!("[probe] route 1: login5 auth_token failed: {e}");
            return false;
        }
    };
    println!(
        "[probe] route 1: login5 token obtained (type {}, {} scopes listed)",
        tok.token_type,
        tok.scopes.len()
    );
    let url = match build_search_url(QUERY, &["artist", "album", "track"], 3, 0) {
        Ok(u) => u,
        Err(e) => {
            println!("[probe] route 1: url build failed: {e}");
            return false;
        }
    };
    let http = reqwest::Client::new();
    let mut backoff = 10u64;
    for attempt in 1..=7u32 {
        let resp = match http
            .get(&url)
            .header("Accept", "application/json")
            .bearer_auth(&tok.access_token)
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                println!("[probe] route 1 attempt {attempt}: transport error: {e}");
                return false;
            }
        };
        let status = resp.status().as_u16();
        let retry_after = resp
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok());
        let body = resp.text().await.unwrap_or_default();
        println!(
            "[probe] route 1 attempt {attempt}: HTTP {status} retry_after={retry_after:?} body: {}",
            snippet(&body)
        );
        if status == 200 {
            save_fixture("route1-webapi", &body);
            return report_webapi(&body, "route 1");
        }
        if status == 429 && attempt < 7 {
            let wait = retry_after.unwrap_or(backoff).min(120);
            backoff = (backoff * 2).min(120);
            println!("[probe] route 1: waiting {wait}s before retry");
            tokio::time::sleep(Duration::from_secs(wait)).await;
            continue;
        }
        return false;
    }
    false
}

fn report_webapi(body: &str, label: &str) -> bool {
    match serde_json::from_str::<SearchResponseDto>(body) {
        Ok(dto) => {
            let na = dto.artists.as_ref().map(|p| p.items.len()).unwrap_or(0);
            let nb = dto.albums.as_ref().map(|p| p.items.len()).unwrap_or(0);
            let nt = dto.tracks.as_ref().map(|p| p.items.len()).unwrap_or(0);
            let first_artist = dto
                .artists
                .as_ref()
                .and_then(|p| p.items.first())
                .map(|a| a.name.clone());
            let first_album = dto
                .albums
                .as_ref()
                .and_then(|p| p.items.first())
                .map(|a| a.name.clone());
            println!(
                "[probe] {label}: parsed artists={na} albums={nb} tracks={nt} first_artist={first_artist:?} first_album={first_album:?}"
            );
            na > 0 && nb > 0
        }
        Err(e) => {
            println!("[probe] {label}: DTO parse failed: {e}");
            false
        }
    }
}

/// Route 2: anonymous web-player token from open.spotify.com, then the
/// api-partner Pathfinder GraphQL searchDesktop persisted query - the
/// route the current web player itself uses. The persisted-query hash
/// comes from SPOTIFYLARPED_PF_HASH (extracted from the live web
/// player bundle; it rotates when Spotify ships a new player).
async fn route2() -> bool {
    println!("[probe] route 2: web-player token -> Pathfinder searchDesktop");
    let hash = match std::env::var("SPOTIFYLARPED_PF_HASH") {
        Ok(h) if !h.trim().is_empty() => h.trim().to_string(),
        _ => {
            println!("[probe] route 2: SPOTIFYLARPED_PF_HASH not set, cannot run");
            return false;
        }
    };
    let http = reqwest::Client::new();
    let anon = match http
        .get("https://open.spotify.com/get_access_token?reason=transport&productType=web_player")
        .header("User-Agent", BROWSER_UA)
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            println!("[probe] route 2: get_access_token transport error: {e}");
            return false;
        }
    };
    let astatus = anon.status().as_u16();
    let abody = anon.text().await.unwrap_or_default();
    println!("[probe] route 2: get_access_token HTTP {astatus} body: {}", snippet(&abody));
    if astatus != 200 {
        return false;
    }
    let aj: serde_json::Value = match serde_json::from_str(&abody) {
        Ok(v) => v,
        Err(e) => {
            println!("[probe] route 2: get_access_token JSON parse failed: {e}");
            return false;
        }
    };
    let token = match aj.get("accessToken").and_then(|v| v.as_str()) {
        Some(t) => t.to_string(),
        None => {
            println!("[probe] route 2: no accessToken field in response");
            return false;
        }
    };
    let is_anon = aj.get("isAnonymous").and_then(|v| v.as_bool());
    println!("[probe] route 2: web token obtained (anonymous={is_anon:?})");

    let payload = serde_json::json!({
        "variables": {
            "searchTerm": QUERY,
            "offset": 0,
            "limit": 3,
            "numberOfTopResults": 3,
            "includeAudiobooks": true,
            "includePreReleases": true,
            "includeLocalConcertsField": false,
            "includeAuthors": false,
            "includeArtistHasConcertsField": false,
            "includePreReleasesInTopResults": false
        },
        "operationName": "searchDesktop",
        "extensions": {
            "persistedQuery": { "version": 1, "sha256Hash": hash }
        }
    });
    let resp = match http
        .post("https://api-partner.spotify.com/pathfinder/v1/query")
        .header("User-Agent", BROWSER_UA)
        .header("app-platform", "WebPlayer")
        .header("Accept", "application/json")
        .bearer_auth(&token)
        .json(&payload)
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            println!("[probe] route 2: pathfinder transport error: {e}");
            return false;
        }
    };
    let status = resp.status().as_u16();
    let body = resp.text().await.unwrap_or_default();
    println!("[probe] route 2: pathfinder HTTP {status} body: {}", snippet(&body));
    if status != 200 {
        return false;
    }
    save_fixture("route2-pathfinder", &body);
    report_pathfinder(&body)
}

fn report_pathfinder(body: &str) -> bool {
    let v: serde_json::Value = match serde_json::from_str(body) {
        Ok(v) => v,
        Err(e) => {
            println!("[probe] route 2: response JSON parse failed: {e}");
            return false;
        }
    };
    if let Some(errs) = v.get("errors") {
        println!("[probe] route 2: graphql errors present: {}", snippet(&errs.to_string()));
    }
    let search = v
        .get("data")
        .and_then(|d| d.get("searchV2"))
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    if search.is_null() {
        println!("[probe] route 2: no data.searchV2 in response");
        return false;
    }
    let count = |key: &str| {
        search
            .get(key)
            .and_then(|s| s.get("items"))
            .and_then(|i| i.as_array())
            .map(|a| a.len())
            .unwrap_or(0)
    };
    let first_name = |key: &str| {
        search
            .get(key)
            .and_then(|s| s.get("items"))
            .and_then(|i| i.as_array())
            .and_then(|a| a.first())
            .and_then(|it| it.get("data"))
            .and_then(|d| d.get("profile").and_then(|p| p.get("name")).or_else(|| d.get("name")))
            .and_then(|n| n.as_str())
            .map(|s| s.to_string())
    };
    let na = count("artists");
    let nb = count("albumsV2");
    let nt = count("tracksV2");
    println!(
        "[probe] route 2: parsed artists={na} albums={nb} tracks={nt} first_artist={:?} first_album={:?}",
        first_name("artists"),
        first_name("albumsV2")
    );
    na > 0 && nb > 0
}

/// Route 3: spclient searchview endpoint variants, on the session
/// (spclient requests carry the login5 token + client token already).
async fn route3(session: &Session) -> bool {
    println!("[probe] route 3: spclient searchview variants");
    use http::Method;
    let sp = session.spclient();
    let encoded = QUERY;
    let variants = [
        format!("/searchview/km/v4/search/{encoded}"),
        format!("/searchview/km/v4/search/{encoded}?catalogue=premium&count=10&page=0"),
        format!("/searchview/km/v4/search/{encoded}?count=10&page=0"),
    ];
    for ep in &variants {
        match sp.request_as_json(&Method::GET, ep, None, None).await {
            Ok(bytes) => {
                let body = String::from_utf8_lossy(&bytes).to_string();
                println!(
                    "[probe] route 3: GET {ep} -> {} bytes, body: {}",
                    body.len(),
                    snippet(&body)
                );
                if body.len() > 2 {
                    save_fixture("route3-searchview", &body);
                }
            }
            Err(e) => {
                println!("[probe] route 3: GET {ep} -> error: {e}");
            }
        }
    }
    // searchview answers protobuf or an error status inside the error;
    // a non-empty saved fixture is inspected by hand before any wiring.
    std::path::Path::new("/tmp/larp-search-route3-searchview.json").exists()
}

#[tokio::main]
async fn main() {
    let which = std::env::var("SPOTIFYLARPED_PROBE_ROUTE").unwrap_or_else(|_| "all".to_string());
    let session = match connect_session().await {
        Ok(s) => s,
        Err(e) => {
            eprintln!("[probe] FATAL: {e}");
            std::process::exit(1);
        }
    };
    let mut winner: Option<&str> = None;
    if which == "all" || which == "1" {
        if route1(&session).await {
            winner = Some("route1-webapi-login5");
        }
    }
    if winner.is_none() && (which == "all" || which == "2") {
        if route2().await {
            winner = Some("route2-pathfinder-anon-web");
        }
    }
    if winner.is_none() && (which == "all" || which == "3") {
        if route3(&session).await {
            winner = Some("route3-spclient-searchview (fixture needs manual shape check)");
        }
    }
    match winner {
        Some(w) => println!("[probe] VERDICT: {w}"),
        None => println!("[probe] VERDICT: no route returned artist+album results"),
    }
    session.shutdown();
}
