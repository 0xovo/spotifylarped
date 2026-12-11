// Track previews, played natively.
//
// A preview is a public 30 second sample. It used to play through a
// webview audio element, which put WebKitGTK's GStreamer media
// pipeline on the path. On the machine this was built for that froze
// the whole desktop twice, mouse included, while CPU and RAM looked
// innocent. So previews never touch the webview now: the backend
// downloads and caches the clip, decodes it with rodio/symphonia,
// and plays it on the default output device from a dedicated
// thread. The frontend only sends play/stop and paints state.
//
// One preview at a time. A generation counter makes stop win over
// any play still downloading, so leaving Picks or flipping the
// Switch can never leave orphan audio behind.

use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::Mutex;

use rodio::Source as _;

enum Cmd {
    Play(Vec<u8>, mpsc::Sender<Result<u64, String>>),
    Stop,
}

/// Playback state machine, kept pure so the stop-wins rules are
/// testable without an audio device.
#[derive(Default)]
pub struct PreviewGate {
    generation: AtomicU64,
    current: Mutex<Option<String>>,
}

impl PreviewGate {
    /// Start a play for `track_id`. Returns its generation; any
    /// earlier play is superseded.
    pub fn begin(&self, track_id: &str) -> u64 {
        *self.current.lock().unwrap() = Some(track_id.to_string());
        self.generation.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Stop whatever is playing or loading. Bumping the generation
    /// is what makes a late download lose.
    pub fn stop(&self) {
        *self.current.lock().unwrap() = None;
        self.generation.fetch_add(1, Ordering::SeqCst);
    }

    pub fn is_current(&self, generation: u64, track_id: &str) -> bool {
        self.generation.load(Ordering::SeqCst) == generation
            && self.current.lock().unwrap().as_deref() == Some(track_id)
    }
}

pub struct PreviewPlayer {
    tx: Mutex<Option<mpsc::Sender<Cmd>>>,
    pub gate: PreviewGate,
}

impl Default for PreviewPlayer {
    fn default() -> Self {
        Self { tx: Mutex::new(None), gate: PreviewGate::default() }
    }
}

impl PreviewPlayer {
    fn sender(&self) -> mpsc::Sender<Cmd> {
        let mut guard = self.tx.lock().unwrap();
        if let Some(tx) = guard.as_ref() {
            return tx.clone();
        }
        let (tx, rx) = mpsc::channel::<Cmd>();
        std::thread::Builder::new()
            .name("preview-audio".into())
            .spawn(move || audio_thread(rx))
            .expect("preview audio thread spawns");
        *guard = Some(tx.clone());
        tx
    }

    /// Play clip bytes now. Returns the clip length in ms so the
    /// frontend can retire its playing state on time.
    pub fn play_bytes(&self, bytes: Vec<u8>) -> Result<u64, String> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.sender()
            .send(Cmd::Play(bytes, reply_tx))
            .map_err(|_| "preview player is gone".to_string())?;
        reply_rx.recv().map_err(|_| "preview player is gone".to_string())?
    }

    pub fn stop(&self) {
        self.gate.stop();
        if let Some(tx) = self.tx.lock().unwrap().as_ref() {
            let _ = tx.send(Cmd::Stop);
        }
    }
}

fn audio_thread(rx: mpsc::Receiver<Cmd>) {
    // The output stream opens lazily on first play and stays open;
    // reopening per clip is where device churn and pops come from.
    let mut stream: Option<rodio::OutputStream> = None;
    let mut sink: Option<rodio::Sink> = None;
    while let Ok(cmd) = rx.recv() {
        match cmd {
            Cmd::Stop => {
                if let Some(s) = sink.take() {
                    s.stop();
                }
            }
            Cmd::Play(bytes, reply) => {
                if let Some(s) = sink.take() {
                    s.stop();
                }
                let result = (|| -> Result<u64, String> {
                    if stream.is_none() {
                        stream = Some(
                            rodio::OutputStreamBuilder::open_default_stream()
                                .map_err(|e| format!("no audio output: {e}"))?,
                        );
                    }
                    let mixer = stream.as_ref().unwrap().mixer();
                    let decoder = rodio::Decoder::new(Cursor::new(bytes))
                        .map_err(|e| format!("preview decode failed: {e}"))?;
                    let duration_ms = decoder
                        .total_duration()
                        .map(|d| d.as_millis() as u64)
                        .unwrap_or(30_000);
                    let new_sink = rodio::Sink::connect_new(mixer);
                    new_sink.set_volume(0.7);
                    new_sink.append(decoder);
                    sink = Some(new_sink);
                    Ok(duration_ms)
                })();
                let _ = reply.send(result);
            }
        }
    }
}

/// Cache file for a track's clip. The track id is hashed so nothing
/// from the network ever becomes a path.
pub fn cache_path(state_dir: &std::path::Path, track_id: &str) -> PathBuf {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(track_id.as_bytes());
    let name = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect::<String>() + ".clip";
    state_dir.join("previews").join(name)
}

/// Download a clip once and keep it. Warming and playing share this,
/// so a warmed row plays from disk with no network on the tap.
pub async fn fetch_clip(
    state_dir: &std::path::Path,
    track_id: &str,
    url: &str,
) -> Result<Vec<u8>, String> {
    let path = cache_path(state_dir, track_id);
    if let Ok(bytes) = std::fs::read(&path) {
        if !bytes.is_empty() {
            return Ok(bytes);
        }
    }
    if !url.starts_with("https://") {
        return Err("preview url is not https".into());
    }
    let bytes = reqwest::get(url)
        .await
        .map_err(|e| format!("preview download failed: {e}"))?
        .error_for_status()
        .map_err(|e| format!("preview download failed: {e}"))?
        .bytes()
        .await
        .map_err(|e| format!("preview download failed: {e}"))?;
    if bytes.is_empty() || bytes.len() > 8 * 1024 * 1024 {
        return Err("preview clip size looks wrong".into());
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    // Write-then-rename so a killed download never leaves a
    // truncated clip in the cache to fail decode forever.
    let tmp = path.with_extension("part");
    if std::fs::write(&tmp, &bytes).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
    Ok(bytes.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stop_wins_over_a_loading_play() {
        let gate = PreviewGate::default();
        let gen = gate.begin("track-a");
        assert!(gate.is_current(gen, "track-a"));
        gate.stop();
        assert!(!gate.is_current(gen, "track-a"));
    }

    #[test]
    fn a_new_play_supersedes_the_old_one() {
        let gate = PreviewGate::default();
        let first = gate.begin("track-a");
        let second = gate.begin("track-b");
        assert!(!gate.is_current(first, "track-a"));
        assert!(gate.is_current(second, "track-b"));
    }

    #[test]
    fn cache_path_never_uses_the_raw_id() {
        let path = cache_path(std::path::Path::new("/state"), "../../etc/passwd");
        assert!(path.starts_with("/state/previews"));
        assert!(!path.to_string_lossy().contains("passwd"));
    }
}
