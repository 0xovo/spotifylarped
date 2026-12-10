//! Loopback redirect listener for the PKCE flow. Binds 127.0.0.1 only and
//! waits for the Spotify callback. Browsers throw stray requests at a local
//! port (preconnects, favicons, a tab restoring itself), so only a request
//! that is actually shaped like the login callback may end the wait:
//! anything else gets the waiting page and the wait goes on. Blocking:
//! call from a thread / spawn_blocking.

use crate::auth::parse_callback_query;
use crate::error::{EngineError, Result};
use std::time::{Duration, Instant};

pub fn redirect_uri_for(port: u16) -> String {
    format!("http://127.0.0.1:{port}/callback")
}

const SUCCESS_HTML: &str = "<html><head><title>Spotifylarped</title></head><body style=\"font-family:sans-serif;background:#121212;color:#1ED760;text-align:center;padding-top:4em\"><h2>Login complete.</h2><p style=\"color:#eee\">You can close this tab and go back to Spotifylarped.</p></body></html>";

fn respond(request: tiny_http::Request, status: u16, body: &str) {
    let response = tiny_http::Response::from_string(body).with_status_code(status);
    let _ = request.respond(response);
}

/// A query counts as the login callback only when it carries at least one
/// of the parameters Spotify answers with. A stray request may have a
/// query of its own; that does not make it the callback.
fn looks_like_callback(query: &str) -> bool {
    url::form_urlencoded::parse(query.as_bytes())
        .any(|(k, _)| matches!(k.as_ref(), "code" | "state" | "error"))
}

pub fn wait_for_callback(port: u16, expected_state: &str, timeout: Duration) -> Result<String> {
    let server = tiny_http::Server::http(("127.0.0.1", port))
        .map_err(|e| EngineError::Auth(format!("loopback bind failed on port {port}: {e}")))?;
    eprintln!("catalog-login: listener bound on 127.0.0.1:{port}");
    let deadline = Instant::now() + timeout;
    loop {
        let now = Instant::now();
        if now >= deadline {
            eprintln!("catalog-login: wait timed out, no callback arrived");
            return Err(EngineError::Auth(
                "timed out waiting for the browser to come back".into(),
            ));
        }
        match server.recv_timeout(deadline - now) {
            Ok(Some(mut request)) => {
                let url = request.url().to_string();
                let (path, query) = match url.find('?') {
                    Some(i) => (&url[..i], &url[i + 1..]),
                    None => (url.as_str(), ""),
                };
                // Path only in the log: the query carries the auth code.
                eprintln!("catalog-login: request {path}");
                if path != "/callback" || !looks_like_callback(query) {
                    eprintln!("catalog-login: not the callback, still waiting");
                    respond(request, 404, "Waiting for Spotify login...");
                    continue;
                }
                match parse_callback_query(query, expected_state) {
                    Ok(code) => {
                        eprintln!("catalog-login: callback arrived, state matched");
                        let mut body = String::new();
                        let _ = request.as_reader().read_to_string(&mut body);
                        let response = tiny_http::Response::from_string(SUCCESS_HTML)
                            .with_header(
                                tiny_http::Header::from_bytes(
                                    &b"Content-Type"[..],
                                    &b"text/html; charset=utf-8"[..],
                                )
                                .expect("static header"),
                            );
                        let _ = request.respond(response);
                        return Ok(code);
                    }
                    Err(e) => {
                        eprintln!("catalog-login: callback refused: {e}");
                        respond(request, 400, "Login failed. Go back to the app.");
                        return Err(e);
                    }
                }
            }
            Ok(None) => {
                eprintln!("catalog-login: wait timed out, no callback arrived");
                return Err(EngineError::Auth(
                    "timed out waiting for the browser to come back".into(),
                ));
            }
            Err(e) => {
                return Err(EngineError::Auth(format!("loopback recv failed: {e}")));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read as _;
    use std::io::Write as _;

    fn send_get(port: u16, path: &str) -> String {
        for _ in 0..50 {
            match std::net::TcpStream::connect(("127.0.0.1", port)) {
                Ok(mut stream) => {
                    stream
                        .write_all(
                            format!(
                                "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
                            )
                            .as_bytes(),
                        )
                        .unwrap();
                    let mut resp = String::new();
                    let _ = stream.read_to_string(&mut resp);
                    return resp;
                }
                Err(_) => std::thread::sleep(Duration::from_millis(100)),
            }
        }
        panic!("could not connect to the listener on {port}");
    }

    #[test]
    fn callback_roundtrip_over_real_socket() {
        let port = 18973u16;
        let handle = std::thread::spawn(move || {
            wait_for_callback(port, "state-1", Duration::from_secs(15))
        });
        let resp = send_get(port, "/callback?code=CODE42&state=state-1");
        assert!(resp.contains("200"), "unexpected response: {resp}");
        let code = handle.join().unwrap().unwrap();
        assert_eq!(code, "CODE42");
    }

    #[test]
    fn stray_requests_do_not_end_the_wait() {
        let port = 18974u16;
        let handle = std::thread::spawn(move || {
            wait_for_callback(port, "state-1", Duration::from_secs(15))
        });
        // A favicon with a query, login-shaped parameters on the wrong
        // path, and the callback path with no answer in it: none of these
        // is the callback, the wait must survive all three.
        assert!(send_get(port, "/favicon.ico?x=1").contains("404"));
        assert!(send_get(port, "/?code=nope&state=nope").contains("404"));
        assert!(send_get(port, "/callback").contains("404"));
        let resp = send_get(port, "/callback?code=REAL1&state=state-1");
        assert!(resp.contains("200"), "unexpected response: {resp}");
        assert_eq!(handle.join().unwrap().unwrap(), "REAL1");
    }

    #[test]
    fn wrong_state_ends_the_wait_with_its_own_error() {
        let port = 18975u16;
        let handle = std::thread::spawn(move || {
            wait_for_callback(port, "state-1", Duration::from_secs(15))
        });
        let resp = send_get(port, "/callback?code=X&state=WRONG");
        assert!(resp.contains("400"), "unexpected response: {resp}");
        let err = handle.join().unwrap().unwrap_err();
        assert!(
            err.to_string().contains("state mismatch"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn provider_error_ends_the_wait_with_its_own_error() {
        let port = 18976u16;
        let handle = std::thread::spawn(move || {
            wait_for_callback(port, "state-1", Duration::from_secs(15))
        });
        let resp = send_get(port, "/callback?error=access_denied&state=state-1");
        assert!(resp.contains("400"), "unexpected response: {resp}");
        let err = handle.join().unwrap().unwrap_err();
        assert!(
            err.to_string().contains("access_denied"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn redirect_uri_shape() {
        assert_eq!(redirect_uri_for(8973), "http://127.0.0.1:8973/callback");
    }
}
