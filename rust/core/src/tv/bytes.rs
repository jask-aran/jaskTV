//! The bytes of a film, wherever it is: a file here, or an address read over one connection at a time, since a playlist
//! may allow no more than one.
use super::Trouble;
use std::collections::VecDeque;
use std::io::{Read, Seek, SeekFrom};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub(crate) enum Place {
    File(std::path::PathBuf),
    Web { url: String, agent: Option<String> },
    /// What the player here had open: its memory and its connection.
    Held(Arc<dyn Reader>),
}

/// A film the app's own player has been reading. A TV that is given it goes on with the same connection: a provider that
/// allows one goes on counting a closed one for minutes, and refuses the next.
pub trait Reader: Send + Sync {
    fn size(&self) -> Option<u64>;
    /// Some of what is at `at`, waited for. None: it can't be had.
    fn read(&self, at: u64, buf: &mut [u8]) -> Option<usize>;
}

const BLOCK: u64 = 1 << 20;
/// What was read lately, in blocks: a part's end is the next one's beginning.
const KEPT: usize = if cfg!(target_os = "android") { 24 } else { 64 };
/// Reading on over a short gap is quicker than a new connection.
const GAP: u64 = 6 * BLOCK;

pub(crate) struct Bytes {
    place: Place,
    pub size: u64,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// The open connection, and where it is in the file.
    open: Option<(u64, Box<dyn Read + Send>)>,
    kept: VecDeque<(u64, Arc<Vec<u8>>)>,
}

impl Bytes {
    pub fn open(place: Place) -> Result<Bytes, Trouble> {
        let mut b = Bytes { place, size: 0, state: Mutex::default() };
        if let Place::Held(film) = &b.place {
            b.size = film.size().filter(|s| *s > 0).ok_or(Trouble::Away)?;
            return Ok(b);
        }
        let (size, from) = b.connect(0)?;
        if size == 0 {
            return Err(Trouble::Away);
        }
        b.size = size;
        b.state.get_mut().unwrap().open = Some((0, from));
        Ok(b)
    }

    /// The size of the whole, and what comes from `at` on.
    fn connect(&self, at: u64) -> Result<(u64, Box<dyn Read + Send>), Trouble> {
        match &self.place {
            Place::Held(_) => Err(Trouble::Away),
            Place::File(path) => {
                let mut f = std::fs::File::open(path).map_err(|_| Trouble::Away)?;
                let size = f.metadata().map_err(|_| Trouble::Away)?.len();
                f.seek(SeekFrom::Start(at)).map_err(|_| Trouble::Away)?;
                Ok((size, Box::new(f)))
            }
            Place::Web { url, agent } => {
                let mut b = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(8)).timeout_read(Duration::from_secs(25));
                if let Some(a) = agent {
                    b = b.user_agent(a);
                }
                let r = b.build().get(url).set("Range", &format!("bytes={at}-")).set("Accept-Encoding", "identity").call().map_err(|_| Trouble::Away)?;
                let size = match r.header("Content-Range").and_then(|c| c.rsplit('/').next()?.parse().ok()) {
                    Some(size) => size,
                    // One that can't begin in the middle would hand out the beginning as if it were the rest.
                    None if at > 0 => return Err(Trouble::Format("it can't be started from the middle")),
                    None => r.header("Content-Length").and_then(|l| l.parse().ok()).unwrap_or(0),
                };
                Ok((size, r.into_reader()))
            }
        }
    }

    pub fn read(&self, from: u64, to: u64) -> Result<Vec<u8>, Trouble> {
        let to = to.min(self.size);
        if let Place::Held(film) = &self.place {
            let mut out = vec![0; to.saturating_sub(from) as usize];
            let mut n = 0;
            while n < out.len() {
                n += film.read(from + n as u64, &mut out[n..]).filter(|n| *n > 0).ok_or(Trouble::Away)?;
            }
            return Ok(out);
        }
        let mut out = Vec::with_capacity(to.saturating_sub(from) as usize);
        let mut at = from;
        while at < to {
            let n = at / BLOCK;
            let block = self.block(n)?;
            let (a, b) = ((at - n * BLOCK) as usize, ((to - n * BLOCK).min(BLOCK)) as usize);
            out.extend_from_slice(block.get(a..b.min(block.len())).ok_or(Trouble::Away)?);
            at = n * BLOCK + b as u64;
        }
        Ok(out)
    }

    fn block(&self, n: u64) -> Result<Arc<Vec<u8>>, Trouble> {
        let mut s = self.state.lock().unwrap();
        for attempt in 0..3 {
            if let Some((_, b)) = s.kept.iter().find(|(k, _)| *k == n) {
                return Ok(b.clone());
            }
            let want = n * BLOCK;
            let near = s.open.as_ref().is_some_and(|(at, _)| *at <= want && want - *at <= GAP);
            if !near {
                // The one before has to be gone first.
                s.open = None;
                if attempt > 0 {
                    std::thread::sleep(Duration::from_millis(400 * attempt));
                }
                match self.connect(want) {
                    Ok((_, from)) => s.open = Some((want, from)),
                    Err(e @ Trouble::Format(_)) => return Err(e),
                    Err(_) => continue,
                }
            }
            while let Some((at, from)) = s.open.as_mut().filter(|(at, _)| *at <= want) {
                let k = *at / BLOCK;
                let mut block = vec![0; BLOCK.min(self.size - *at) as usize];
                if from.read_exact(&mut block).is_err() {
                    s.open = None;
                    break;
                }
                *at += block.len() as u64;
                if s.kept.len() >= KEPT {
                    s.kept.pop_front();
                }
                s.kept.push_back((k, Arc::new(block)));
            }
        }
        let found = s.kept.iter().find(|(k, _)| *k == n).map(|(_, b)| b.clone());
        found.ok_or(Trouble::Away)
    }
}
