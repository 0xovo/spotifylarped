use thiserror::Error;

#[derive(Debug, Error)]
pub enum EngineError {
    #[error("missing config: {0}")]
    MissingConfig(String),
    #[error("invalid config: {0}")]
    InvalidConfig(String),
    #[error("auth error: {0}")]
    Auth(String),
    #[error("token store error: {0}")]
    TokenStore(String),
    #[error("backend error: {0}")]
    Backend(String),
    #[error("http error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("spotify api error (status {status}): {body}")]
    Api {
        status: u16,
        body: String,
        /// Parsed Retry-After header (seconds) on 429 responses, when sent.
        retry_after_secs: Option<u64>,
    },
    /// No usable playback device. Spotify Connect can only remote-control
    /// the official Spotify app, so a device exists only while that app is
    /// running (and signed into the account) on some machine or phone.
    #[error("no active Spotify device: open the official Spotify app on any device signed into the account")]
    NoActiveDevice,
    /// Spotify restricted the request (403 with a restriction reason, e.g.
    /// the account or app was flagged). The halt rule: sessions stop and
    /// surface this instead of retrying.
    #[error("spotify restricted the request, session halted: {0}")]
    Restricted(String),
    /// The shared API policy is inside a 429 cooldown window; callers must
    /// wait it out rather than hammering the API.
    #[error("rate limited by spotify, in cooldown (retry after {retry_after_secs:?}s)")]
    RateLimited { retry_after_secs: Option<u64> },
    /// Playback is under a Spotify Private Session. Private Session plays
    /// count minutes but NOT top artists/songs, so automation under it
    /// would burn the caps without moving Wrapped at all.
    #[error("private session is active: automated plays would count minutes but not top artists or songs")]
    PrivateSession,
    /// The backend honestly cannot do this operation (as opposed to
    /// failing at it): e.g. the librespot backend's internal channels
    /// resolve search contexts to tracks only, so artist/album search
    /// does not exist there. Callers should surface this as a backend
    /// limitation, not an error to retry.
    #[error("unsupported by this backend: {0}")]
    Unsupported(String),
    /// The operation exists, but a one-time setup step has not been done
    /// yet - in hybrid mode, artist/album picking needs the user's own
    /// Spotify client ID configured (and the one-time Web API login
    /// completed) before the catalog backend exists. Distinct from
    /// `Unsupported` on purpose: Unsupported means "this backend can
    /// never do it", this means "do the setup and it works". The future
    /// UI setup wizard keys off this variant.
    #[error("catalog setup required: {0}")]
    CatalogSetupRequired(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
}

pub type Result<T> = std::result::Result<T, EngineError>;
