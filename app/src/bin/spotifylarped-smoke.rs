//! Smoke binary: proves config loading and PKCE material generation without
//! touching a real Spotify account. It never performs a login; it only prints
//! the authorize URL a real login WOULD open, when a client ID is configured.

use spotifylarped_engine::auth;
use spotifylarped_engine::config::{Config, CLIENT_ID_ENV};
use spotifylarped_engine::loopback::redirect_uri_for;

fn main() {
    println!("spotifylarped-engine smoke");
    let verifier = auth::generate_verifier();
    let challenge = auth::challenge_s256(&verifier);
    println!("pkce verifier: {} chars, valid = {}", verifier.len(), auth::validate_verifier(&verifier));
    println!("pkce challenge (S256): {challenge}");
    println!("scopes: {}", auth::scope_string());

    match Config::from_env() {
        Ok(cfg) => {
            println!("client id: configured ({}...)", &cfg.client_id[..cfg.client_id.len().min(6)]);
            println!("redirect uri: {}", cfg.redirect_uri());
            println!("state dir: {}", cfg.state_dir.display());
            let state = auth::generate_state();
            match auth::build_authorize_url(&cfg.client_id, &cfg.redirect_uri(), &state, &challenge) {
                Ok(url) => println!("authorize url (not opened): {url}"),
                Err(e) => println!("authorize url error: {e}"),
            }
        }
        Err(e) => {
            println!("config: {e}");
            println!("hint: set {CLIENT_ID_ENV} to the client ID of your own Spotify app,");
            println!("and register {} in its dashboard.", redirect_uri_for(spotifylarped_engine::config::DEFAULT_REDIRECT_PORT));
        }
    }
    println!("keyring backend: service = {}", spotifylarped_engine::token_store::KEYRING_SERVICE);
}
