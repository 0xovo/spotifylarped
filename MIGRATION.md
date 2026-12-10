# Migration note

How to move this project to another machine. Config comes from the
environment and the app's own state file, state lives in one directory,
and the only secrets sit in the OS keyring and the librespot cache.

## Copy

- The whole repo: `app/` (engine), `desktop/` (Tauri shell), `assets/`,
  `probe/` (reference only), README, this file.
- The app state directory if you want to keep picks, plan, and history:
  `$XDG_STATE_HOME/spotifylarped` or `~/.local/state/spotifylarped`
  (override with `SPOTIFYLARPED_STATE_DIR`). It holds
  `scheduler_state.json`, `app_state.json`, `librespot-cache/`, and
  `artwork/` (the downloaded cover cache; safe to delete, it refills
  itself from Spotify's image CDN on demand).
- Do not copy `target/` folders. Rebuild on the new machine.

## Re-set

- Nothing in the code is tied to a machine or account. The Spotify client
  ID is not a secret and is entered in the setup wizard (or with
  `SPOTIFYLARPED_CLIENT_ID`); it is stored in `app_state.json`.
- In the Spotify dashboard, the redirect URI on your app must be exactly
  `http://127.0.0.1:8973/callback`.
- Linux builds need the Tauri system packages (webkit2gtk 4.1, gtk3,
  libsoup 3 development files). The GitHub Actions workflow installs
  them on its runners.

## Re-issue

- The Web API login. The refresh token lives only in the OS keyring
  (service `spotifylarped`) and does not travel. Log in again on the new
  machine through the wizard.
- The playback login, if you did not copy `librespot-cache/`. Run the
  playback sign-in in the wizard and the cache is rebuilt.
