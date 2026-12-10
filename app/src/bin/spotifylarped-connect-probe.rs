//! Connect probe: sign in with cached librespot credentials, sit
//! there as a Spotify Connect device for a few seconds, disconnect.
//! Plays nothing. Exists to prove server-side visibility: while it
//! runs, the device should show in Spotify's own device list (the
//! Connect picker, or GET /me/player/devices with a catalog token).
//! If it does not show, playback from this backend would stream
//! without ever registering as a play.
//!
//! Usage: spotifylarped-connect-probe [seconds]
//! Cache dir and device name come from the usual env config
//! (SPOTIFYLARPED_LIBRESPOT_CACHE_DIR, SPOTIFYLARPED_DEVICE_NAME).

use spotifylarped_engine::app_config::AppConfig;
use spotifylarped_engine::engine::PlaybackEngine;
use spotifylarped_engine::librespot_engine::LibrespotEngine;
use std::time::Duration;

#[tokio::main]
async fn main() {
    let _ = env_logger::try_init();
    let secs: u64 = std::env::args()
        .nth(1)
        .and_then(|a| a.parse().ok())
        .unwrap_or(20);
    let cfg = match AppConfig::from_env() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("config error: {e}");
            std::process::exit(2);
        }
    };
    let engine = match LibrespotEngine::connect_cached(&cfg.librespot).await {
        Ok(Some(e)) => e,
        Ok(None) => {
            eprintln!("no cached librespot credentials in {}", cfg.librespot.cache_dir.display());
            std::process::exit(1);
        }
        Err(e) => {
            eprintln!("connect failed: {e}");
            std::process::exit(1);
        }
    };
    for d in engine.devices().await.expect("devices") {
        println!("device: {} ({}) id={:?}", d.name, d.device_type, d.id);
    }
    println!("holding connect device for {secs}s, playing nothing");
    tokio::time::sleep(Duration::from_secs(secs)).await;
    engine.shutdown();
    // Give the disconnect a moment to reach Spotify before exit.
    tokio::time::sleep(Duration::from_secs(2)).await;
    println!("disconnected");
}
