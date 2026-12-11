//! Librespot smoke bin: exercises the librespot backend end
//! to end - connect, search all three categories, one short silent play
//! through the pipe sink - without touching the Web API backend.
//!
//! Usage:
//!   spotifylarped-librespot-smoke           cached credentials only;
//!                                            exits quietly if none.
//!   spotifylarped-librespot-smoke --login   run the librespot OAuth
//!                                            stdin flow if no cached
//!                                            credentials exist.
//!
//! Audio goes to the configured sink (default pipe -> /dev/null): this
//! bin can never make a sound. Playback is stopped before exit.

use spotifylarped_engine::app_config::{AppConfig, BackendKind};
use spotifylarped_engine::engine::{PlayRequest, PlaybackEngine, SpotifyEngine};
use spotifylarped_engine::librespot_engine::LibrespotEngine;
use std::time::Duration;

// Fallback if search comes back empty: the probe's fixed test track.
const FALLBACK_TRACK_ID: &str = "4cOdK2wGLETKBW3PvgPWqT";

#[tokio::main]
async fn main() {
    let _ = env_logger::try_init();
    let login = std::env::args().any(|a| a == "--login");
    let cfg = match AppConfig::from_env() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("config error: {e}");
            std::process::exit(2);
        }
    };
    if cfg.backend != BackendKind::Librespot {
        eprintln!(
            "backend is {} - this bin only exercises librespot",
            cfg.backend.as_str()
        );
        std::process::exit(2);
    }
    println!("backend: librespot (device name: {})", cfg.librespot.device_name);
    println!("cache dir: {}", cfg.librespot.cache_dir.display());

    let engine = if login {
        match LibrespotEngine::connect(&cfg.librespot).await {
            Ok(e) => e,
            Err(e) => {
                eprintln!("connect failed: {e}");
                std::process::exit(1);
            }
        }
    } else {
        match LibrespotEngine::connect_cached(&cfg.librespot).await {
            Ok(Some(e)) => e,
            Ok(None) => {
                println!("no cached librespot credentials - re-run with --login to sign in");
                return;
            }
            Err(e) => {
                eprintln!("connect failed: {e}");
                std::process::exit(1);
            }
        }
    };
    println!("connected via {}", engine.backend_name());

    let devices = engine.devices().await.expect("devices");
    for d in &devices {
        println!("device: {} ({}) active={}", d.name, d.device_type, d.is_active);
    }

    // Search: track search works via context-resolve; artist/album
    // search is typed-Unsupported on this backend (engine module docs).
    match engine.search_artists("Drake", 3, 0).await {
        Err(spotifylarped_engine::EngineError::Unsupported(msg)) => {
            println!("artist search: unsupported as documented ({msg})")
        }
        Ok(page) => println!("artist search unexpectedly worked: {} items", page.items.len()),
        Err(e) => panic!("search artists: {e}"),
    }
    match engine.search_albums("Drake", 3, 0).await {
        Err(spotifylarped_engine::EngineError::Unsupported(msg)) => {
            println!("album search: unsupported as documented ({msg})")
        }
        Ok(page) => println!("album search unexpectedly worked: {} items", page.items.len()),
        Err(e) => panic!("search albums: {e}"),
    }
    let tracks = engine
        .search_tracks("Never Gonna Give You Up", 3, 0)
        .await
        .expect("search tracks");
    println!("tracks: {} total", tracks.total);
    let track_id = tracks
        .items
        .first()
        .map(|t| t.id.clone())
        .unwrap_or_else(|| FALLBACK_TRACK_ID.to_string());
    let track_uri = format!("spotify:track:{track_id}");
    println!("playing (silently): {track_uri}");

    let device_id = devices.first().and_then(|d| d.id.clone());
    engine
        .play(&PlayRequest::uris(vec![track_uri.clone()]), device_id.as_deref())
        .await
        .expect("play");

    // The pipe sink races through the track at decode speed (no
    // realtime pacing into /dev/null), so the verdict accepts the
    // FIRST observed is_playing poll, then watches a few more polls
    // before pausing. Every poll is printed for diagnosis.
    let deadline = std::time::Instant::now() + Duration::from_secs(25);
    let mut saw_playing = false;
    let mut polls_after_playing = 0u32;
    loop {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let pb = engine.current_playback().await.expect("current_playback");
        match &pb {
            Some(pb) => println!(
                "  poll: is_playing={} progress_ms={:?} track={}",
                pb.is_playing,
                pb.progress_ms,
                pb.track_uri.as_deref().unwrap_or("?")
            ),
            None => println!("  poll: no playback state"),
        }
        if matches!(&pb, Some(pb) if pb.is_playing) {
            saw_playing = true;
            polls_after_playing += 1;
            if polls_after_playing >= 4 {
                println!("verdict: OK - streaming via librespot engine");
                break;
            }
        }
        if std::time::Instant::now() > deadline {
            println!(
                "verdict: FAIL - playback never started within 25s (saw_playing={saw_playing})"
            );
            engine.shutdown();
            std::process::exit(1);
        }
    }

    engine.pause(device_id.as_deref()).await.expect("pause");
    engine.shutdown();
    println!("stopped; nothing left playing");
}
