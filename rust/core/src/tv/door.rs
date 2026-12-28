//! Where a TV fetches the film: open to the home network only while a film is there, and only for who knows its address.
use super::film::Film;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tiny_http::{Header, Method, Request, Response, Server};

pub(crate) struct Door {
    server: Arc<Server>,
    shut: Arc<AtomicBool>,
    came: Arc<AtomicBool>,
    port: u16,
    secret: String,
}

/// As many as a TV asks at once.
const WORKERS: usize = 4;

impl Door {
    pub fn open(film: Arc<Film>, secret: String) -> Option<Door> {
        let server = Arc::new(Server::http("0.0.0.0:0").ok()?);
        let port = server.server_addr().to_ip()?.port();
        let (shut, came) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        for _ in 0..WORKERS {
            let (server, shut, came, film, begins) = (server.clone(), shut.clone(), came.clone(), film.clone(), format!("/{secret}/"));
            std::thread::spawn(move || {
                while !shut.load(Ordering::Acquire) {
                    if let Ok(Some(request)) = server.recv_timeout(Duration::from_millis(500)) {
                        if shut.load(Ordering::Acquire) {
                            break;
                        }
                        let name = request.url().strip_prefix(&begins).map(str::to_string);
                        came.fetch_or(name.is_some(), Ordering::AcqRel);
                        // One bad part must not take a worker along.
                        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| answer(&film, request, name)));
                    }
                }
            });
        }
        Some(Door { server, shut, came, port, secret })
    }

    pub fn address(&self, here: IpAddr) -> String {
        format!("http://{}/{}/tv.m3u8", std::net::SocketAddr::new(here, self.port), self.secret)
    }

    /// Whether the TV ever asked for the film: one behind a firewall never does.
    pub fn was_visited(&self) -> bool {
        self.came.load(Ordering::Acquire)
    }
}

impl Drop for Door {
    fn drop(&mut self) {
        self.shut.store(true, Ordering::Release);
        self.server.unblock();
    }
}

fn answer(film: &Film, request: Request, name: Option<String>) {
    const LIST: &str = "application/vnd.apple.mpegurl";
    // A TV plays in a page of Google's, which may read only what says that every page may.
    let headers = |kind: &str| {
        [("Content-Type", kind), ("Access-Control-Allow-Origin", "*"), ("Access-Control-Allow-Methods", "GET, HEAD, OPTIONS"), ("Access-Control-Allow-Headers", "Range, Content-Type, Accept-Encoding"), ("Cache-Control", "no-store")]
            .into_iter().filter_map(|(k, v)| Header::from_bytes(k, v).ok()).collect::<Vec<_>>()
    };
    let numbered = |a: &str, z: &str| name.as_deref()?.strip_prefix(a)?.strip_suffix(z)?.parse::<usize>().ok();
    let found = match name.as_deref() {
        None => None,
        Some(_) if *request.method() == Method::Options => Some(Ok(("text/plain", vec![]))),
        Some("tv.m3u8") => Some(Ok((LIST, film.front().into_bytes()))),
        Some("film.m3u8") => Some(Ok((LIST, film.list(false).into_bytes()))),
        Some("words.m3u8") => Some(Ok((LIST, film.list(true).into_bytes()))),
        Some("init.mp4") => Some(Ok(("video/mp4", film.opening()))),
        _ => match (numbered("p", ".m4s"), numbered("w", ".vtt")) {
            (Some(i), _) => Some(film.part(i).map(|b| ("video/mp4", b.to_vec()))),
            (_, Some(i)) => Some(film.words(i).map(|w| ("text/vtt; charset=utf-8", w.into_bytes()))),
            _ => None,
        },
    };
    let (status, kind, body) = match found {
        Some(Ok((kind, body))) => (200, kind, body),
        Some(Err(why)) => {
            eprintln!("tv: {} couldn't be made: {why:?}", name.as_deref().unwrap_or(""));
            (503, "text/plain", vec![])
        }
        None => (404, "text/plain", vec![]),
    };
    let mut reply = Response::from_data(body).with_status_code(status);
    headers(kind).into_iter().for_each(|h| reply.add_header(h));
    let _ = request.respond(reply);
}
