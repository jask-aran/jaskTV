//! The relay program. Caddy in front does TLS; this listens in plain text on the address it is given.
use std::path::PathBuf;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::sync::watch;
use zedtv_relay::limits::Limits;
use zedtv_relay::server::{serve, Config};

const USAGE: &str = "usage: zedtv-relay --keys FILE [--listen ADDR] [--origin ORIGIN]... [--max-conns N] [--max-per-addr N] [--max-rooms N]\n\
  --keys FILE        JSON list of host keys and plans (the SHA-256 of each key, never the key)\n\
  --listen ADDR      default 127.0.0.1:8095\n\
  --origin ORIGIN    a page address viewers may watch from, e.g. https://example.org; repeat for more";

struct Args {
    keys: PathBuf,
    listen: String,
    origins: Vec<String>,
    max_conns: Option<usize>,
    max_per_addr: Option<u32>,
    max_rooms: Option<usize>,
}

fn args() -> Result<Args, String> {
    let mut a = Args { keys: PathBuf::new(), listen: "127.0.0.1:8095".into(), origins: Vec::new(), max_conns: None, max_per_addr: None, max_rooms: None };
    let mut it = std::env::args().skip(1);
    let mut have_keys = false;
    while let Some(flag) = it.next() {
        let mut val = || it.next().ok_or_else(|| format!("{flag} needs a value"));
        match flag.as_str() {
            "--keys" => {
                a.keys = PathBuf::from(val()?);
                have_keys = true;
            }
            "--listen" => a.listen = val()?,
            "--origin" => a.origins.push(val()?.trim_end_matches('/').to_string()),
            "--max-conns" => a.max_conns = Some(val()?.parse().map_err(|_| "--max-conns is a number")?),
            "--max-per-addr" => a.max_per_addr = Some(val()?.parse().map_err(|_| "--max-per-addr is a number")?),
            "--max-rooms" => a.max_rooms = Some(val()?.parse().map_err(|_| "--max-rooms is a number")?),
            _ => return Err(format!("unknown argument {flag}")),
        }
    }
    if !have_keys {
        return Err("--keys is needed".into());
    }
    Ok(a)
}

async fn stop_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        if let Ok(mut term) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = term.recv() => {}
                _ = tokio::signal::ctrl_c() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

#[tokio::main]
async fn main() {
    let a = match args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}\n{USAGE}");
            std::process::exit(2);
        }
    };
    let limits = match Limits::load(&a.keys) {
        Ok(l) => Arc::new(l),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    let listener = match TcpListener::bind(&a.listen).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("cannot listen: {e}");
            std::process::exit(1);
        }
    };
    let mut cfg = Config::new(limits, a.origins);
    if let Some(n) = a.max_conns {
        cfg.max_conns = n;
    }
    if let Some(n) = a.max_per_addr {
        cfg.max_per_addr = n;
    }
    if let Some(n) = a.max_rooms {
        cfg.max_rooms = n;
    }
    eprintln!("relay: listening");
    let (stop, rx) = watch::channel(false);
    tokio::spawn(async move {
        stop_signal().await;
        let _ = stop.send(true);
    });
    serve(listener, cfg, rx).await;
    eprintln!("relay: stopped");
}
