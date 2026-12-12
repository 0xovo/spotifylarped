# Spotify Desktop App (Rust) - Engine Stack Research Report

> Note: this is the original Dec 7 engine research, kept as written. Playback later moved to a built-in player, so parts of the route discussion are history, not the current design.

Researched 2026-12-07. Mission: joke open-source desktop app (Rust, Windows/Linux/macOS) where the user searches Spotify's catalog in the app's own branded UI, picks artists/tracks/albums, and the app plays them back in a scheduled, paced way on the user's own account through official routes.

## Summary

**Verdict: buildable as a personal / bring-your-own-client-ID app, not buildable as a normal public app with one shared client ID.** The official route - Web API + Authorization Code with PKCE + Spotify Connect remote control of the official Spotify app - covers everything the mission needs (search, play/pause/skip/seek/queue/volume/transfer/devices/state, profile) with a small Rust engine. Two hard constraints dominate everything else:

1. **Playback control requires the *user's* Spotify Premium**, and a running Spotify client / Connect device to control. There is no official way to decode/play Spotify audio in a native Rust app.
2. **Since Feb-Mar 2026, Development Mode is capped at 5 allowlisted users per app (was 25), the app owner must have Premium, and search is capped at 10 results/request for new apps.** Extended Quota - the only way past 5 users - since 15 May 2025 is **organizations only** with a launched service and **≥250,000 MAU**. A solo open-source project cannot pass that. Therefore the only viable distribution model is: **every user registers their own Spotify Developer app and pastes in their own Client ID** (they are then the owner + 1 of their own 5 users). This is legal under the terms, commonly done, but it is a real onboarding cost and must be designed as a first-class setup wizard, not a footnote.

Do **not** build playback on the Web Playback SDK inside Tauri/wry (DRM/EME/Widevine is unreliable-to-absent in those webviews - see section 4) and do **not** build it on librespot (reverse-engineered, self-described as "probably forbidden", and currently broken for newer accounts - see section 5). Remote-controlling the user's official Spotify app via Connect is both the compliant and the reliable design, and it is also the *easiest* one.

Also flag the joke/scheduling concept against the Developer Policy before building features on top of it: no alarm/ringtone functionality, no games/trivia, no segue/mix/overlap, no non-interactive webcasting to multiple listeners, and no artificial play-count manipulation via bots/scripts (section 6). A personal, user-initiated, paced queue for one listener on their own account is the defensible framing; a "plays X on a schedule whether or not anyone is listening, to farm plays" framing is not.

---

## Findings

### 1. Spotify Web API: endpoints, OAuth PKCE, scopes, rate limits

Base URL `https://api.spotify.com/v1`. All endpoints below are the standard Web API reference paths; the scopes page is the authoritative scope-to-endpoint mapping.

**Catalog search & lookup**

| Need | Endpoint |
|---|---|
| Search artists/tracks/albums (+ playlists/shows/episodes/audiobooks) | `GET /search?q=…&type=artist,track,album&limit=…&offset=…&market=…` - `q` supports field filters (`artist:`, `track:`, `album:`, `year:`, `genre:`) |
| Artist / album / track detail | `GET /artists/{id}`, `GET /albums/{id}`, `GET /tracks/{id}` |
| Artist's albums, album's tracks | `GET /artists/{id}/albums`, `GET /albums/{id}/tracks` |
| Artist top tracks | `GET /artists/{id}/top-tracks` - **removed for new Development Mode apps in Feb 2026** (see section 3) |

**Playback control - all under `/me/player`**

| Action | Endpoint |
|---|---|
| Get playback state | `GET /me/player` |
| Currently playing | `GET /me/player/currently-playing` (204 when nothing playing) |
| List devices | `GET /me/player/devices` |
| Get queue | `GET /me/player/queue` |
| Recently played | `GET /me/player/recently-played` |
| Play / resume (with `context_uri` for album/playlist/artist, or `uris[]` for tracks, plus `offset`, `position_ms`; optional `?device_id=`) | `PUT /me/player/play` |
| Pause | `PUT /me/player/pause` |
| Skip next / previous | `POST /me/player/next`, `POST /me/player/previous` |
| Seek | `PUT /me/player/seek?position_ms=…` |
| Add to queue | `POST /me/player/queue?uri=spotify:track:…` |
| Volume | `PUT /me/player/volume?volume_percent=0..100` |
| Transfer playback | `PUT /me/player` with body `{"device_ids":["…"], "play":true}` |
| Repeat / shuffle | `PUT /me/player/repeat?state=track\|context\|off`, `PUT /me/player/shuffle?state=true\|false` |

**User profile:** `GET /me` - returns id, display name, images, country, and `product` (`premium`/`free`) - use `product` to gate playback features and to explain failures. Also the source of the email if `user-read-email` is granted.

Sources: Scopes page lists exactly these player endpoints under the playback scopes (official, opened 2026-12-07): https://developer.spotify.com/documentation/web-api/concepts/scopes - search endpoint shape corroborated by multiple secondary references.

**OAuth - Authorization Code with PKCE is the correct and recommended flow.** Spotify: PKCE is *"the recommended authorization flow if you're implementing authorization in a mobile app, single page web apps, or any other type of application where the client secret can't be safely stored"* (official, opened 2026-12-07): https://developer.spotify.com/documentation/web-api/tutorials/code-pkce-flow

Desktop implementation pattern:
- Generate a high-entropy code verifier (43-128 chars), challenge = base64url(SHA-256(verifier)), `code_challenge_method=S256`.
- Open the system browser (never an embedded webview login if you can avoid it) to `https://accounts.spotify.com/authorize?client_id=…&response_type=code&redirect_uri=…&scope=…&state=…&code_challenge=…`.
- Redirect URI: register a loopback address exactly, e.g. `http://127.0.0.1:8888/callback`. **`localhost` is no longer accepted** (2025 change, widely reported in Feb-2026 migration coverage); non-loopback redirects must be HTTPS. Run a tiny one-shot HTTP listener bound to `127.0.0.1` only, validate `state`, shut it down after the callback.
- Exchange code at `POST https://accounts.spotify.com/api/token` with `grant_type=authorization_code`, `client_id`, `code`, `redirect_uri`, `code_verifier` - **no client secret**. Access token lasts 1 hour; you also get a refresh token. On refresh, Spotify may return a new refresh token - if it does, replace the stored one; if it doesn't, keep the old one (per the official PKCE guide).
- Do not use Implicit Grant (removed) or plain Authorization Code with an embedded secret (a desktop binary cannot keep a secret), and Client Credentials cannot touch user playback at all (app-only/catalog-only).

**Scopes - ask for the minimum set:**

| Purpose | Scope(s) | Notes |
|---|---|---|
| Search | **None strictly required** for catalog search with a user token; the scopes page lists `user-read-private` against *Search for an Item* and *Get Current User's Profile* - request `user-read-private` anyway: you need it for `GET /me` / the `product` (Premium) check, and for `market=from_token` style usage | Search also works with a Client Credentials token, but you already have a user token, so don't run two flows |
| Profile / Premium detection | `user-read-private` (+ `user-read-email` only if you actually need/display email - skip it by default) | |
| Read playback state, devices, currently playing | `user-read-playback-state` | Covers Get Devices, Get Playback State, Get Currently Playing |
| Currently playing / queue read | `user-read-currently-playing` | Covers Currently Playing and Get Queue; overlap with the above is normal - request both |
| **All playback control** (play, pause, skip, seek, queue-add, volume, transfer, repeat, shuffle) | `user-modify-playback-state` | The single scope listed for every mutating player endpoint on the official scopes page |
| Web Playback SDK only | `streaming` (+ `user-read-private`, `user-read-email` per SDK docs) | Only if you go the section 4 route - recommended: don't |
| Not needed | `app-remote-control` (iOS/Android SDKs only), playlist/library scopes | Add `playlist-read-private` etc. only if a feature needs them |

Recommended request string: `user-read-private user-read-playback-state user-read-currently-playing user-modify-playback-state`.

**Rate limits:** Spotify publishes **no number**. Officially (opened 2026-12-07): *"Spotify's API rate limit is calculated based on the number of calls that your app makes to Spotify in a rolling 30 second window"*; the limit *"varies depending on whether your app is in development mode or extended quota mode"*; on breach you get **429**, whose header *"will normally include a `Retry-After` header with a value in seconds"* - wait that long, and build a backoff/retry strategy: https://developer.spotify.com/documentation/web-api/concepts/rate-limits
Separate from that, Development Mode has a **quota** (per developer account, endpoints grouped into unpublished buckets) that also returns 429, distinguishable by body `"reason": "QUOTA_EXCEEDED"` (section 3). Practical pacing for a single-user desktop app is trivially safe if you: debounce search (and cache results), poll playback state at ≥1-5 s intervals only while the window is focused/playing, never poll in a tight loop, and centralize all calls through one client that honors `Retry-After` globally. Community reports of multi-hour `Retry-After` values after aggressive bursting exist - treat 429 as "stop everything until the deadline", not "retry this one request".

### 2. Premium requirements & Spotify Connect

- **Mutating playback requires Premium.** Developer Policy IV.1: *"Streaming of music sound recordings through the Spotify Platform shall only be made available to subscribers to the Premium Spotify Service."* In practice every `user-modify-playback-state` action - play, pause, skip, seek, volume, queue-add, transfer, repeat/shuffle - fails for Free accounts (typically 403). The Web Playback SDK likewise requires Premium (its `streaming` scope page states *"The user must have a Spotify Premium account"*).
- **Read-only works on Free:** search, catalog lookup, `GET /me`, reading playback state / currently playing / device list work for Free users - so a Free user can browse in your UI but cannot be played *to* through the API. Detect via `GET /me` -> `product != "premium"` and disable the Play/schedule actions with an explanation, don't let them discover it via 403s.
- **Development Mode adds a second Premium gate:** the *app owner* must have Premium for a Development Mode app to function at all (section 3) - under BYO-client-ID, owner = the user themselves, so this collapses into the same requirement.
- **Spotify Connect model - yes, this is exactly how it works.** The Web API player endpoints are a remote control: they act on whatever Spotify Connect devices are on the user's account - the official desktop/mobile app, web player, speakers, TVs, consoles. Your app never touches audio. Start the official Spotify app on the target machine (or any device on the account), it appears in `GET /me/player/devices`, then `PUT /me/player` (transfer, `play:true`) and/or `PUT /me/player/play?…&device_id=…` plays through it. If the official app is running locally, audio comes out of that machine as normal. Caveats: devices disappear when the app is fully closed (background/minimized states vary by OS), `is_restricted` devices can't be controlled, and volume control is unsupported on some devices (notably iOS).

### 3. App status and quota: Development Mode, Extended Quota, BYO client ID

Official quota-modes page (opened 2026-12-07): https://developer.spotify.com/documentation/web-api/concepts/quota-modes

**Development Mode (every new app starts here):**
- **Up to 5 authenticated Spotify users** (lowered from 25 by the 6 Feb 2026 platform-security update; effective 11 Feb 2026 for new apps, 9 Mar 2026 for existing apps - the official page now states 5). Each user must be added by name + Spotify email in Dashboard -> Settings -> Users Management **before** use; a non-allowlisted user can complete login but *"API requests with an access token associated to that user and app will receive a 403 status code error."*
- **The app owner must have a Spotify Premium account** for the app to function.
- **Quota, distinct from rate limits:** requests from all Development Mode apps belonging to one developer account share endpoint-bucket quotas (groupings/limits unpublished, "subject to change"); breach -> `429` with `"reason": "QUOTA_EXCEEDED"`. July 2026 update: up to **25 Client IDs per developer account**, but they share that one quota pool - creating extra client IDs does not multiply quota.
- **Feb 2026 reduced API surface for new Development Mode apps** (secondary sources, consistent across the Feb 2026 migration-guide coverage; the official reference still documents the full API, so verify per-endpoint when building): search `limit` max **10** (default 5, was max 50); batch "Get Several…" endpoints, browse/categories, new releases, artist top-tracks, recommendations, audio-features/audio-analysis, and 30-second preview URLs unavailable. None of these block this mission - search + single-object gets + player endpoints survive - but design search UX for 10-result pages with `offset` paging, and don't design features on audio features/recommendations.

**Extended Quota Mode:**
- Unlimited users, no allowlist, higher rate limit. Approval is a two-stage partner + app review (compliance with the Developer Policy, working app tested by Spotify); *"This review process can take up to six weeks."*
- Since 15 May 2025, *"Spotify only accepts applications from organizations (not individuals)"*, application via company email, with all of: (1) legally registered business/organization, (2) active, launched service, (3) **at least 250k MAUs**, (4) availability in key Spotify markets, (5) commercial viability, (6) adherence to Terms. Secondary reporting puts rejection at >95%; regardless of the exact figure, a new solo open-source joke app meets none of criteria 1-3 and should plan as if Extended Quota is **unavailable**.

**What this means for a public open-source release - BYO client ID is the model:**
- Shipping one shared Client ID in the binary caps the entire userbase at **5 allowlisted users, total, forever** (and embedding a client *secret* would be both insecure and pointless - PKCE needs no secret). That is not a launch, it's a private beta.
- **Each user creating their own Developer app solves it cleanly:** they are the owner of their own app, they allowlist themselves (owner counts/works by default as the single user), the 5-user cap is per-app not global, and each app gets its own rate-limit window. Cost: a ~2-minute setup (Dashboard -> Create app -> add redirect URI `http://127.0.0.1:<port>/callback` -> paste Client ID into your app). This pattern is now standard for open-source Spotify tools post-2026. Build a first-run wizard with screenshots/exact strings, a "test connection" step that surfaces the classic errors (redirect URI mismatch, not allowlisted -> 403, owner not Premium), and store only the Client ID (not a secret - there is none in PKCE).
- Be honest in the README: "Spotify restricts unreviewed apps to 5 users, so this app can't offer one-click login; here's the 2-minute setup." Also note the residual platform risk: Spotify tightened these rules twice in ~15 months (Nov 2024 endpoint removals, May 2025 org-only extended quota, Feb 2026 caps) - a BYO-ID personal app is the most defensible posture, but Spotify can change Development Mode again.

### 4. Web Playback SDK: what it is, where it runs, Tauri/wry viability

Official (opened 2026-12-07): https://developer.spotify.com/documentation/web-playback-sdk - *"The Web Playback SDK is a client-side only JavaScript library designed to create a local Spotify Connect device in your browser, stream and control audio tracks from Spotify inside your website and get metadata about the current playback."* It loads from Spotify's CDN (`https://sdk.scdn.co/spotify-player.js`), creates a `Spotify.Player`, and that browser tab becomes a Connect device other clients (and your own Web API calls) can target. It is the **only** official way to get actual audio playback inside your own app surface - and:

- **Browser-only, EME-dependent.** Playback goes through Encrypted Media Extensions / Widevine DRM. Officially supported in Chrome, Firefox, Safari, Edge on desktop and mobile, with documented friction: iframes must allow `encrypted-media` and `autoplay`, iOS autoplay/transfer limitations, privacy extensions breaking it.
- **Premium required** (full Premium; mobile-only plans like Premium Mini/Lite don't count), scopes `streaming` + `user-read-private` + `user-read-email`.
- **Legal note on the SDK page itself:** *"This SDK must not be used in commercial projects without Spotify's prior written approval."* A free open-source app is not commercial, but this underlines it's a website feature, not a desktop-app building block.

**From a Rust desktop app via Tauri/wry - not viable as the primary playback path:**
- Tauri uses the OS webview: WKWebView (macOS), WebView2/Chromium (Windows), WebKitGTK (Linux). None ships a licensed Widevine CDM the way Chrome does; Electron has the same well-documented failure ("Failed to initialize player") for the same reason.
- A shipped Tauri v2 project's own design spec states the conclusion directly: *"Web Playback SDK (in-process streaming) is avoided: it requires EME/DRM in the webview, which Tauri's WKWebView cannot reliably provide. Playback uses Spotify Connect remote control instead."* Independent 2026 research on Tauri agrees: WebView2 has no Widevine, Linux WebKitGTK has no Widevine without a manually installed proprietary CDM blob - i.e. at best "works on one machine after hacks", never shippable cross-platform.
- Even where a webview happens to work today, you're betting the app's core feature on undocumented DRM behavior Spotify/Google can change unilaterally.

**Native approach:** there is no official native (non-web) playback SDK for desktop - the iOS/Android SDKs are mobile app-remote control, and `libspotify` is long deprecated. So "native" playback in Rust means librespot (section 5), with its terms/breakage risk. **Recommendation: skip in-app audio entirely. Remote-control the official Spotify app via Connect (section 2).** If a future experiment wants in-app playback, isolate it behind a feature flag, load the SDK in the user's *real browser* (not the webview), and treat it as a bonus.

### 5. Open-source Rust crates & libraries

| Library | What it is | Status / license | PKCE | Async | Verdict |
|---|---|---|---|---|---|
| **rspotify** (ramsayleung/rspotify) | Full Web API wrapper; typed models (`rspotify-model`), `scopes!` macro, all auth flows incl. `AuthCodePkceSpotify`, auto token refresh, WASM support | **Maintenance mode** (README notice); MIT; crates.io line at 0.15.x-0.16.1 (2025) while GitHub tagged releases lag (v0.14.0, Jan 2025) - usable, not dead, but don't expect Feb-2026 API changes to land promptly | ✅ first-class | ✅ async by default, blocking via `maybe_async` feature switch | **Best available Rust option.** Use it, but wrap it (see section 7) so you can fork/patch or drop to raw `reqwest` for endpoints it gets wrong post-Feb-2026 |
| **aspotify** | Async-only Web API client, different API design from rspotify | Effectively dead - repo archived (noted in Spotify Community thread on the libraries page); last docs.rs release 0.4.0 is years old | Partial (auth-code/refresh-token based) | ✅ async-only | ❌ Don't start on it |
| **spotify-rs** (georgecjl/spotify-rs) | Newer Web API wrapper, built on `oauth2` crate | Dual MIT/Apache-2.0; v0.4.1 (Jun 2025) is recent, but self-described as *"in its infancy and breaking changes will occur"*; docs conflict between versions (0.3.4: "only the player endpoints are missing" - the endpoints this app needs most; 0.3.9: "full API coverage… except implicit grant") | ✅ (via `oauth2`) | ✅ (tokio) | ⚠️ Watch it; too immature/uncertain on player coverage to bet the engine on without auditing the player module first |
| `spotify` crate (SpotifyWebHelper / Local API) | Controlled the old desktop client's local HTTP helper | **Deprecated by its own author**: *"Spotify has removed the Local API and SpotifyWebHelper from their desktop clients, so this library is no longer useful"* | n/a | n/a | ❌ Dead end - do not confuse with the Web API |
| `spotifyrs` | Small PKCE-only wrapper | Beta (0.3.0-beta.x), tiny | ✅ PKCE-only | - | ❌ Too small/beta |
| **librespot** (librespot-org/librespot) | Rust reimplementation of the Spotify client/Connect protocol - a real Connect *receiver* that decodes and plays audio (powers spotifyd, raspotify) | MIT code, actively community-maintained - **but**: its own README disclaimer: *"Using this code to connect to Spotify's API is probably forbidden by them. Use at your own risk."* Premium-only by design. Current README warning: Spotify changed audio DRM/key delivery; **accounts created after a cutoff can no longer obtain audio keys - playback fails with `audio key error 0 1`, no workaround known** (issue #1649) | n/a (uses its own auth/session, incl. stored auth blobs) | n/a | ❌ **Not for this app.** It's the only "native Rust playback" path and it's simultaneously (a) outside official routes, which the mission excludes, (b) a terms/account risk for users, and (c) presently broken for newer accounts. At most, an explicitly-warned, off-by-default experiment - recommended: omit entirely |

**Non-Rust references worth copying design from:**
- **spotipy** (Python) - MIT, actively maintained (2.26.0, Mar 2026), the library rspotify itself was inspired by. Copy: its auth-manager/cache-handler split, pagination helpers, and retry behavior. Best executable specification of "what the API actually returns".
- **@spotify/web-api-ts-sdk** (official Spotify TypeScript SDK) - Apache-2.0; PKCE + client-credentials strategies, auto-refresh, typed responses. Release cadence has slowed (1.2.0, Jan 2024) - note the mission's "spotify-web-api-js" is its predecessor (the old `spotify-web-api-js` wrapper is superseded by this). Copy: its auth-strategy interface design; and if the Tauri frontend ever needs to call Spotify directly, this is the only JS client to consider.
- Also worth reading: any maintained Tauri/CLI project that already migrated to the Feb-2026 rules (BYO-client-ID onboarding, 10-result search paging, loopback PKCE hardening) - several are cited in the sources; their setup wizards are the UX to emulate.

### 6. Displaying Spotify content in a third-party branded UI

Two documents govern this: the **Developer Policy** (effective 15 May 2025, official, opened 2026-12-07: https://developer.spotify.com/policy) and the **Design & Branding Guidelines** (https://developer.spotify.com/documentation/design). Requirements that directly shape this app's UI:

**Must do:**
- **Attribute everything.** Policy II.4: *"If you display any Spotify Content you must clearly attribute the content as being supplied and made available by Spotify, by using the Spotify Marks."* Guidelines: *"If you use any Spotify metadata (including artist, album and track names, album artwork, and audio playback) it must always be accompanied by the Spotify brand"* - use the **full logo (icon + wordmark)** in partner integrations (icon alone only for an app-icon context), unmodified, ≥70px wide digitally, with clear space of half the icon height; green logo only on black/white, otherwise monochrome black/white version.
- **Link back.** *"Metadata, cover art and Audio Preview Clips must be accompanied by a link back to the applicable album, content or playlist on the Spotify Service."* Practically: every track/album/artist row gets a "Open in Spotify" affordance (the item's `external_urls.spotify`), and each content set ends with a link to the Spotify app.
- **Show metadata + artwork during playback.** Policy II.5: *"there shall be no playback of Spotify Content without showing relevant cover art and metadata in your SDA"* - your now-playing view is mandatory, not decoration, whenever your app has started playback.
- **Artwork rules:** use only the artwork Spotify provides; keep it in original form - **no cropping, no overlays or text on top, no covering it with playback controls, no blurring/animating/distorting, no placing your logo on it**; round corners only (4px small/medium, 8px large); it's fine to omit artwork if space is tight. Metadata must be presented as provided and legible (design for ~25 chars playlist/album names, ~18 chars artist names before truncation).
- **Disconnect + privacy:** provide an easy in-app way to disconnect the Spotify account and delete the user's data/tokens on disconnect; publish a privacy policy describing data use; only request the data/scopes you need (Policy I).

**Must not do:**
- **No implied endorsement / naming traps.** Policy II.1 + VI: don't imply endorsement, tie-in or co-branding by Spotify (or by an artist - the app must not have a specific artist as its sole subject without permission); follow the Branding Guidelines when naming - the name **should not begin with "Spot"** or be confusing in sound/spelling to "Spotify"; your own logo must not include or resemble the Spotify logo/brand elements (no green circle-with-waves lookalike). A joke name is fine as long as it isn't a Spotify pun-name that reads as affiliation, and the README/UI should state "unofficial, not affiliated with Spotify" - standard practice.
- **No standalone metadata product:** don't offer metadata/artwork as a standalone service; don't seat Spotify content side-by-side/mixed with content from similar services in the same view (dedicate the row/shelf to Spotify content).
- **Prohibited-app list (Policy III) - read before finalizing the joke concept:** no **alarm/ringtone** functionality without written approval; no **games, including trivia quizzes**; no voice-control; no **non-interactive webcasting** (one source -> several simultaneous listeners); no integration with **streams/content from another service**; no **synchronizing recordings with visual media**; no **segue/mix/remix/overlap** of Spotify content with any audio (including other Spotify content - so no crossfades/DJ-style blending between tracks); no products that **mimic/replace a core Spotify experience** without permission (your app must add independent value - the scheduling/pacing concept is that value; a pixel-clone Spotify client is not); no business/public-playback targeting.
- **No artificial manipulation (Policy II.2):** *"Don't artificially increase… play counts… This includes: (i) using any bot, script or automated process…"* - a scheduler that plays content on the user's own account at the user's own direction is the normal remote-control use case, but design defensively: user-initiated schedules, one listener, no play-farming, no unattended infinite looping of the same track, and document that intent in the README.
- **Commercial limits (Policy IV):** streaming SDAs get essentially no commercial use (no selling the app/access, no ads/sponsorships on a streaming SDA, no in-app commerce) - a free open-source release fits; don't add donations-gating, ads, or paid tiers tied to the Spotify features. Also: don't use Spotify content to train ML/AI models, and don't build derived analytics/profiles from it (Policy III.13-14).

### 7. Recommended engine architecture (Rust) - with difficulty verdicts

Shape: **Tauri 2 shell (or a native Rust UI) + a pure-Rust `engine` crate that owns everything Spotify.** Keep all Spotify logic out of the frontend: the webview is untrusted-ish, hard to test, and (section 4) must not be in the playback path. The frontend renders state and sends intents (`Play(intent)`, `Schedule(job)`); the engine owns tokens, HTTP, pacing, and the scheduler.

```
┌─ Tauri app (Rust core + web frontend for UI only)
│ ├─ ui/ search results, now-playing (with artwork + Spotify logo + link-back), schedule editor
│ └─ engine/ (Rust crate, independently testable, could also ship as a CLI)
│ ├─ auth.rs PKCE flow, loopback callback server, token refresh
│ ├─ store.rs OS-keychain token storage
│ ├─ client.rs single Spotify HTTP client: auth header, 401-refresh, 429 handling, pacing
│ ├─ catalog.rs search + lookups, caching, paging (limit ≤10 in Dev Mode)
│ ├─ player.rs device discovery/selection, transfer, play/pause/skip/seek/queue/volume
│ └─ scheduler.rs job queue: timed, paced playback intents; state reconciliation
└─ Official Spotify app (desktop/mobile/speaker) = the actual audio device (Connect)
```

**Component-by-component:**

| Component | Design | Difficulty (solo dev) |
|---|---|---|
| **Auth (PKCE + loopback)** | `oauth2` crate or rspotify's `AuthCodePkceSpotify`; generate verifier/challenge, open system browser via `open`/`tauri-plugin-opener`, one-shot `tokio`/`axum`-lite listener on `127.0.0.1:<fixed port>` (fixed so the user registers one exact redirect URI), validate `state`, exchange code, schedule refresh at ~50 min (tokens last 1 h). Harden the callback page: bind loopback only, escape reflected params, no external assets, shut down after one request. | **Easy-Medium (2-4 days).** The flow is fully documented and rspotify does most of it; the fiddly parts are port/redirect-URI exactness and browser-open quirks per OS. |
| **Token storage** | Refresh token (+ client ID, granted scopes, expiry) in the **OS keychain** via the `keyring` crate (Windows Credential Manager / macOS Keychain / Linux Secret Service). Never plaintext JSON in the config dir; never log tokens. Handle "no keychain on headless Linux" with an encrypted-file fallback + warning. On disconnect: delete entry + revoke locally stored state (Policy I requirement). Note refresh tokens can rotate - always persist the newest one atomically. | **Easy (1 day)** with `keyring`; the Linux fallback is the only wart. |
| **API client** | One `reqwest` (rustls) client behind a trait (`SpotifyEngine`) so the UI and tests don't depend on rspotify types. Use rspotify for search/player/profile initially; drop to raw `reqwest` calls through the same client for anything rspotify mishandles after the Feb-2026 changes. Centralize: bearer injection, single-flight token refresh on 401 (refresh once, retry once), error taxonomy (see below). | **Medium (3-5 days).** Straightforward HTTP; the work is the error/refresh discipline and not letting rspotify's maintenance-mode gaps leak everywhere - hence the trait boundary. |
| **Catalog / search** | Debounced (300-500 ms) search-as-you-type, `type=track,album,artist` combined or tabbed, `limit=10` pages with `offset` "load more" (Dev Mode cap), in-memory LRU cache keyed by (query, type, market), cancel in-flight searches on new keystrokes. Render from Spotify's image URLs directly (don't cache artwork to disk - keeps you inside the artwork rules and saves work). | **Easy (2-3 days).** The 10-result cap actually simplifies paging. |
| **Scheduler / playback engine** | A single `tokio` task owning a priority queue of intents (`At(time, PlayContext)`, `Every(...)` etc. if the joke needs recurrence). Design principles: (1) **Pace through Spotify's own queue** where possible - enqueue upcoming tracks with `POST /me/player/queue` and let Spotify play through, rather than waking up per track; use timed `play` calls only for schedule boundaries (start/stop/switch context). (2) **Reconcile, don't assume:** poll `GET /me/player` every ~5 s while a job is active (cheap, well inside rate limits) and correct drift (user paused manually -> respect it or resume per job setting; track ended early -> advance). (3) Persist jobs (SQLite via `rusqlite`, or a JSON file) so a restart resumes the schedule; on startup, re-read player state before acting. (4) All times local, monotonic clock for pacing, wall clock only for "at 19:00" triggers. | **Medium-Hard (1-2 weeks) - the real project.** Not because Spotify is hard, but because "scheduled, paced" correctness is: sleep/wake, app restarts, user fighting the scheduler manually, device vanishing mid-job. Budget the testing time here, not in auth. |
| **Device handling (no active device)** | The #1 support issue for every Connect remote app. Flow: before any play command, `GET /me/player/devices`; if a device is `is_active`, use it; else if devices exist, `PUT /me/player {device_ids:[chosen], play:false}` then play; else **there is nothing to control** - the API cannot launch the Spotify app for you. UX: show a device picker (remember the last-used device ID), and when the list is empty show a first-class empty state: "Open Spotify on this computer or any device, play anything for a second, then hit Retry" - plus an OS-level convenience button that *launches the installed Spotify app* via normal OS mechanisms (it's your app launching another app, not an API call), waits, and re-polls devices. Expect intermittent 403/404 "No active device found" even when a device looks present (device asleep) - treat as retryable-with-user-prompt, never as a crash. Some devices are `is_restricted` or don't support volume - grey out controls per device capabilities. | **Medium (3-5 days)** for the logic; the UX copy and edge-case polish is ongoing. This, not auth, is where users will get stuck. |
| **Error & rate-limit handling** | One error enum mapped from status codes: `401` -> refresh once -> re-auth prompt if refresh fails; `403 PremiumRequired` (check the message / pre-empt via `product`) -> disable playback UI with explanation; `403 NotAllowlisted` (BYO-ID setup error) -> deep-link the setup wizard step; `404 NoActiveDevice` -> device flow above; `429` -> read `Retry-After`, **pause the whole client** (single global cooldown in `client.rs`, shared by search, polling and scheduler - per-caller retries multiply the problem), distinguish quota-429 (`reason: QUOTA_EXCEEDED` -> back off for hours, tell the user, don't retry soon); `5xx`/network -> exponential backoff with jitter, max ~3 tries. Scheduler jobs must tolerate a missed beat (skip to the correct position in the schedule on recovery rather than replaying missed tracks in a burst - also the behavior that keeps you clear of the play-manipulation policy). | **Medium (2-4 days).** Mostly discipline: one choke point for all HTTP makes this tractable. |
| **UI shell** | Tauri 2 + a small frontend (plain TS or Svelte - avoid a heavy framework for a joke app). Rust core exposes commands/events; frontend never holds the client secret (there is none) and ideally never even the access token (keep tokens in Rust, expose only data). This also keeps the Web Playback SDK question moot. | **Easy-Medium** depending on frontend ambitions; a native-only alternative (`egui`/`iced`) removes the webview entirely and is viable since no web tech is needed anywhere in the design - choose based on the author's UI taste, not Spotify constraints. |
| **Cross-platform packaging** | Tauri's bundler (MSI/dmg/AppImage/deb) or `cargo` + manual packaging for a native UI. Code-signing (macOS notarization, Windows signing) is the usual solo-dev pain and cost, unrelated to Spotify. | **Medium, mostly administrative.** Unsigned builds work for the GitHub-releases audience with the usual OS warnings. |

**Overall difficulty verdict: Medium - a realistic solo project in ~4-6 focused weeks**, of which the Spotify-specific parts (auth + client + player) are the *easy* half (~2 weeks). The hard half is scheduler correctness, device-state UX, and the BYO-client-ID onboarding polish. The existential risks are not technical: they're Spotify policy/quota changes (section 3) and the prohibited-applications list (section 6) - both mitigated by the personal-use, BYO-ID, remote-control-only posture.

---

## Recommended Stack & Architecture (concrete)

**Stack**
- **Language/runtime:** Rust, `tokio` async throughout.
- **Shell:** Tauri 2 (web frontend for UI only) - or `iced`/`egui` if the author prefers no webview; the engine design is identical either way. No Web Playback SDK, no Electron, no librespot.
- **Spotify client:** `rspotify` 0.15/0.16 (`AuthCodePkceSpotify`, async/reqwest features) **behind your own `SpotifyEngine` trait**, with raw `reqwest` escape hatches in the same module for post-Feb-2026 divergences. Pin the version; expect to vendor/patch it eventually given maintenance mode.
- **Auth:** PKCE (S256), system browser + one-shot loopback listener on a fixed `127.0.0.1` port, scopes `user-read-private user-read-playback-state user-read-currently-playing user-modify-playback-state`.
- **Storage:** `keyring` crate for refresh token/client ID; `rusqlite` (or plain JSON) for schedules and preferences (no user-content caching beyond session artwork URLs).
- **Playback:** Spotify Connect remote control of the official Spotify app/device only. Device picker + launch-and-retry empty state.
- **Distribution:** GitHub releases, **BYO Client ID** with a first-run wizard (create app -> redirect URI `http://127.0.0.1:<port>/callback` -> paste Client ID -> Connect -> Premium/allowlist self-checks via `GET /me`).
- **Compliance built into the UI:** full Spotify logo attribution wherever metadata/artwork appears, "Open in Spotify" link on every item, now-playing artwork+metadata always visible during app-initiated playback, artwork untouched (rounded corners only), app name/logo that don't borrow Spotify's identity, "unofficial" disclaimer, no ads/fees, no mixing/segue features, user-initiated schedules only.

**Architecture in one line:** `frontend (dumb) -> engine crate { auth | store | client (429/401 choke point) | catalog | player (device manager) | scheduler (reconciling tokio task) } -> Web API -> user's official Spotify app (Connect device)`.

## Could not verify / open questions

- **Exact current endpoint availability per app-creation date:** Spotify's Feb-2026 migration changes apply by app creation date and were partially postponed for existing apps (Mar 2026); the official reference documents the union. The endpoints this app needs (search, single-object gets, player, `/me`) are reported available in all cohorts, but the builder should verify against a freshly created Development Mode app before locking the feature list.
- **Refresh-token lifetime:** secondary sources report a ~6-month refresh-token lifetime introduced in 2026; not confirmed on an official page. Design for periodic re-auth prompts regardless.
- **rspotify's Feb-2026 compatibility** (e.g. search defaults, renamed playlist fields) was not audited in source; the trait-boundary recommendation exists precisely because of this gap.
- **spotify-rs player-endpoint coverage** is contradictory across its own published docs (0.3.4 vs 0.3.9); not resolved without reading its source.
- The mission doesn't specify the exact scheduling semantics of the joke (fixed times? intervals between tracks? recurrence?) - section 7 assumes user-defined timed jobs + paced queue playback; finer semantics may shift scheduler difficulty.

## Sources

Official (opened 2026-12-07):
- PKCE flow - https://developer.spotify.com/documentation/web-api/tutorials/code-pkce-flow
- Quota modes - https://developer.spotify.com/documentation/web-api/concepts/quota-modes
- Scopes - https://developer.spotify.com/documentation/web-api/concepts/scopes
- Rate limits - https://developer.spotify.com/documentation/web-api/concepts/rate-limits
- Web Playback SDK - https://developer.spotify.com/documentation/web-playback-sdk
- Developer Policy (eff. 15 May 2025) - https://developer.spotify.com/policy
- Design & Branding Guidelines (via search) - https://developer.spotify.com/documentation/design

Secondary / project sources (via search, 2026-12-07):
- Feb/Jul 2026 changes & quota analysis - https://scrapeio.com/blog/is-the-spotify-api-free , https://scrapeio.com/blog/spotify-api-rate-limits , https://developer.spotify.com/documentation/web-api/references/changes/july-2026
- rspotify status - https://github.com/ramsayleung/rspotify (via https://hysenlabs.com/projects/ramsayleung-rspotify and docs.rs)
- spotify-rs - https://docs.rs/crate/spotify-rs/0.3.9 ; deprecated local-API crate - https://docs.rs/crate/spotify/0.8.2 ; aspotify archival note - https://community.spotify.com/forum/discussion/5277126/add-rspotify-to-the-web-api-libraries-page
- librespot - https://github.com/librespot-org/librespot
- Tauri/Web Playback SDK DRM finding - https://github.com/factor8/tagdeck/blob/HEAD/Docs/superpowers/specs/2026-07-05-spotify-integration-design.md ; https://github.com/vossjona/buzz/blob/HEAD/docs/MUSIC-PROVIDER-RESEARCH.md
- spotipy - https://github.com/spotipy-dev/spotipy (2.26.0, MIT) ; official TS SDK - https://developer.spotify.com/blog/2023-07-03-typescript-sdk
