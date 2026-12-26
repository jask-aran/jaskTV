//! Streams a torrent's file from TorrServer to a device. TorrServer has no sign-in and lets anyone who reaches it
//! change its settings, so it listens on this machine only and core passes its streams on to those with the secret.

use std::time::Duration;
use tiny_http::{Header, Request, Response, StatusCode};

/// Answers `request` with what `url` (TorrServer's stream) sends.
pub fn relay(request: Request, url: String) {
    crate::library::on_its_own(request, move |request| {
        static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
        let agent = AGENT.get_or_init(|| {
            ureq::AgentBuilder::new()
                .redirects(0)
                .timeout_connect(Duration::from_secs(4))
                // A torrent can take a while to find its first peers.
                .timeout_read(Duration::from_secs(120))
                .build()
        });
        let mut outgoing = agent
            .request(request.method().as_str(), &url)
            .set("Accept-Encoding", "identity");
        for name in ["Range", "If-Range"] {
            if let Some(h) = request.headers().iter().find(|h| h.field.equiv(name)) {
                outgoing = outgoing.set(name, h.value.as_str());
            }
        }
        let upstream = match outgoing.call() {
            Ok(r) | Err(ureq::Error::Status(_, r)) => r,
            Err(_) => {
                let _ = request.respond(Response::empty(502));
                return;
            }
        };
        let status = upstream.status();
        if !matches!(status, 200 | 206 | 416) {
            let _ = request.respond(Response::empty(if status == 404 { 404 } else { 502 }));
            return;
        }
        let length = upstream
            .header("Content-Length")
            .and_then(|v| v.parse::<usize>().ok());
        let headers = ["Content-Type", "Content-Range", "Accept-Ranges", "ETag", "Last-Modified"]
            .into_iter()
            .filter_map(|name| Header::from_bytes(name, upstream.header(name)?).ok())
            .collect();
        let _ = request.respond(Response::new(
            StatusCode(status),
            headers,
            upstream.into_reader(),
            length,
            None,
        ));
    });
}
