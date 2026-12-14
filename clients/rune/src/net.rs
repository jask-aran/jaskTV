//! Talking to the jaskTV server: JSON from /api and image bytes from /img. Natively a small pool of threads does the
//! requests (blocking HTTP, nothing on the UI thread); in the browser, `fetch`. Either way the answer lands in the
//! app's state through its `AppHandle`.

use rune::{AppHandle, Tx};
use serde::de::DeserializeOwned;

use crate::State;

/// The server's address. Natively the server on this PC (or `JASKTV_SERVER`); in the browser, the page's own origin
/// (the server serves the web client).
pub fn base() -> String {
    #[cfg(not(target_arch = "wasm32"))]
    { std::env::var("JASKTV_SERVER").unwrap_or_else(|_| "http://127.0.0.1:7000".into()).trim_end_matches('/').to_string() }
    #[cfg(target_arch = "wasm32")]
    { String::new() }
}

/// A server path or an absolute URL, as a full URL.
pub fn url(path: &str) -> String {
    if path.starts_with("http://") || path.starts_with("https://") { path.to_string() } else { format!("{}{}", base(), path) }
}

/// A TMDB image through the server's cache, at `size` ("w342", "w780", "original"). Other URLs stay as they are.
pub fn image(src: &str, size: &str) -> String {
    let path = if let Some(rest) = src.strip_prefix("https://image.tmdb.org") { rest.to_string() }
        else if src.starts_with('/') && !src.starts_with("/img/") && !src.starts_with("/media/") { format!("/t/p/w500{src}") }
        else { return url(src) };
    // "/t/p/w500/abc.jpg" → "/t/p/<size>/abc.jpg"
    let mut parts = path.splitn(5, '/').collect::<Vec<_>>();
    if parts.len() == 5 && parts[1] == "t" && parts[2] == "p" { parts[3] = size; }
    url(&format!("/img{}", parts.join("/")))
}

#[cfg(not(target_arch = "wasm32"))]
mod pool {
    use std::sync::mpsc::{Sender, channel};
    use std::sync::{Mutex, OnceLock};
    type Job = Box<dyn FnOnce() + Send>;
    static JOBS: OnceLock<Mutex<Sender<Job>>> = OnceLock::new();
    static IMAGES: OnceLock<Mutex<Sender<Job>>> = OnceLock::new();

    fn start(threads: usize) -> Mutex<Sender<Job>> {
        let (tx, rx) = channel::<Job>();
        let rx = std::sync::Arc::new(Mutex::new(rx));
        for _ in 0..threads {
            let rx = rx.clone();
            std::thread::spawn(move || loop {
                let job = { let r = rx.lock().unwrap(); r.recv() };
                match job { Ok(job) => job(), Err(_) => break }
            });
        }
        Mutex::new(tx)
    }
    /// API requests: few, small, never queued behind images.
    pub fn api(job: Job) { let _ = JOBS.get_or_init(|| start(4)).lock().unwrap().send(job); }
    pub fn image(job: Job) { let _ = IMAGES.get_or_init(|| start(8)).lock().unwrap().send(job); }

    pub fn agent() -> &'static ureq::Agent {
        static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
        AGENT.get_or_init(|| ureq::Agent::config_builder().timeout_global(Some(std::time::Duration::from_secs(30))).build().into())
    }
}

/// GETs `path` from the server and hands the parsed answer to `apply` on the UI thread.
pub fn get<T: DeserializeOwned + Send + 'static>(handle: &AppHandle<State>, path: &str,
    apply: impl FnOnce(&mut State, Result<T, String>, &mut Tx) + Send + 'static) {
    let target = url(path);
    let handle = handle.clone();
    #[cfg(not(target_arch = "wasm32"))]
    pool::api(Box::new(move || {
        let result = pool::agent().get(&target).call().map_err(|e| e.to_string())
            .and_then(|mut r| r.body_mut().with_config().limit(64 << 20).read_to_vec().map_err(|e| e.to_string()))
            .and_then(|b| serde_json::from_slice::<T>(&b).map_err(|e| e.to_string()));
        handle.update(move |s, tx| apply(s, result, tx));
    }));
    #[cfg(target_arch = "wasm32")]
    wasm_bindgen_futures::spawn_local(async move {
        let result = web::fetch_bytes(&target, None).await.and_then(|b| serde_json::from_slice::<T>(&b).map_err(|e| e.to_string()));
        handle.update(move |s, tx| apply(s, result, tx));
    });
}

/// POSTs a JSON body to `path`; the answer is ignored.
pub fn post(path: &str, body: String) {
    let target = url(path);
    #[cfg(not(target_arch = "wasm32"))]
    pool::api(Box::new(move || { let _ = pool::agent().post(&target).header("Content-Type", "text/plain").send(body.as_bytes()); }));
    #[cfg(target_arch = "wasm32")]
    wasm_bindgen_futures::spawn_local(async move { let _ = web::fetch_bytes(&target, Some(body)).await; });
}

/// Any bytes from the server (natively on the image threads; in the browser with fetch).
pub fn bytes(handle: &AppHandle<State>, target: String, apply: impl FnOnce(&mut State, Option<Vec<u8>>) + Send + 'static) {
    #[cfg(not(target_arch = "wasm32"))]
    image_bytes(handle, target, apply);
    #[cfg(target_arch = "wasm32")]
    {
        let handle = handle.clone();
        wasm_bindgen_futures::spawn_local(async move {
            let bytes = web::fetch_bytes(&target, None).await.ok();
            handle.update(move |s, _| apply(s, bytes));
        });
    }
}

/// Image bytes (natively; the browser loads images itself through `ImageCache::url`).
#[cfg(not(target_arch = "wasm32"))]
pub fn image_bytes(handle: &AppHandle<State>, target: String, apply: impl FnOnce(&mut State, Option<Vec<u8>>) + Send + 'static) {
    let handle = handle.clone();
    pool::image(Box::new(move || {
        let bytes = pool::agent().get(&target).call().ok()
            .and_then(|mut r| r.body_mut().with_config().limit(16 << 20).read_to_vec().ok());
        handle.update(move |s, _| apply(s, bytes));
    }));
}

#[cfg(target_arch = "wasm32")]
mod web {
    use wasm_bindgen::JsCast;
    use wasm_bindgen_futures::JsFuture;
    pub async fn fetch_bytes(url: &str, body: Option<String>) -> Result<Vec<u8>, String> {
        let window = web_sys::window().ok_or("no window")?;
        let init = web_sys::RequestInit::new();
        if let Some(b) = body {
            init.set_method("POST");
            init.set_body(&wasm_bindgen::JsValue::from_str(&b));
        }
        let resp: web_sys::Response = JsFuture::from(window.fetch_with_str_and_init(url, &init)).await
            .map_err(|e| format!("{e:?}"))?.dyn_into().map_err(|_| "bad response".to_string())?;
        if !resp.ok() { return Err(format!("HTTP {}", resp.status())); }
        let buf = JsFuture::from(resp.array_buffer().map_err(|e| format!("{e:?}"))?).await.map_err(|e| format!("{e:?}"))?;
        Ok(js_sys::Uint8Array::new(&buf).to_vec())
    }
}
