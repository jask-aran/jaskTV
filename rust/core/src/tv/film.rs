//! A film made ready for a TV: a list of all its parts, and each part when it is asked for. The picture goes as it is. The
//! sound does too when every TV plays it, and is made into stereo AAC when not.
use super::bytes::Bytes;
use super::mkv::{is_mkv, Cue, Mkv};
use super::mp4::{is_mp4, opening, part, picture_entry, sound_entry, Mp4, Out, Outlet};
use super::sound::{self, Maker};
use super::Trouble;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum Kind { Video, Sound, Words, #[default] Other }

#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum Codec { H264, H265, Aac, Ac3, Eac3, Srt, Ass, Other(String) }

impl Default for Codec {
    fn default() -> Self { Codec::Other(String::new()) }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Track {
    pub number: u64,
    pub kind: Kind,
    pub codec: Codec,
    /// What a decoder has to know before the first frame.
    pub setup: Vec<u8>,
    pub entry: Vec<u8>,
    pub language: String,
    pub name: String,
    pub default: bool,
    pub forced: bool,
    pub width: u32,
    pub height: u32,
    pub rate: u32,
    pub channels: u32,
}

impl Track {
    /// How many samples a packet of this sound has, where that is always the same.
    pub fn packet(&self) -> Option<u32> {
        match &self.codec {
            Codec::Ac3 | Codec::Eac3 => Some(1536),
            Codec::Aac => Some(1024),
            Codec::Other(c) if c == "A_MPEG/L3" && self.rate >= 32000 => Some(1152),
            Codec::Other(c) if c == "A_MPEG/L2" => Some(1152),
            _ => None,
        }
    }

    pub fn packet_ns(&self) -> Option<i64> {
        Some(self.packet()? as i64 * 1_000_000_000 / self.rate.max(1) as i64)
    }

    /// AAC in stereo, of the plain kind, is what every TV plays.
    pub fn goes_as_it_is(&self) -> bool {
        self.codec == Codec::Aac && self.channels <= 2 && self.setup.len() >= 2 && self.setup[0] >> 3 == 2 && self.rate <= 48000
    }
}

pub(crate) struct Frame {
    pub track: u64,
    /// When it is shown, in ns of the film.
    pub ns: i64,
    pub long: Option<i64>,
    pub key: bool,
    pub data: Vec<u8>,
}

/// A line of the subtitles.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Line { pub from: i64, pub to: i64, pub text: String }

enum File { Mkv(Mkv), Mp4(Mp4) }

struct Part { from: i64, to: i64, cue: Cue }

pub(crate) struct Film {
    bytes: Bytes,
    file: File,
    parts: Vec<Part>,
    picture: Track,
    sound: Option<Track>,
    words: Option<Track>,
    /// The first picture, where that is a key frame a TV can begin with: see `part`.
    starter: Option<Vec<u8>>,
    maker: Arc<dyn Maker>,
    made: Mutex<Made>,
    pub length_ns: i64,
}

#[derive(Default)]
struct Made {
    parts: VecDeque<(usize, Arc<Vec<u8>>)>,
    lines: HashMap<usize, Vec<Line>>,
    /// The last sound of a part, which the next one needs to begin without a click.
    tails: HashMap<usize, Vec<Frame>>,
    /// The part that was asked for last.
    asked: Option<usize>,
    /// Where the packets of the sound begin, so that times rounded to a millisecond don't move them.
    grid: Option<i64>,
}

/// A part begins at the first key frame after this much.
const PART: i64 = 4_000_000_000;
/// So many parts back a full key frame is looked for.
const BACK: usize = 3;
/// How much of the sound before a part is kept for the next.
const TAIL: i64 = 250_000_000;

/// Which sound and subtitles to take: a language, or the place among its kind in the file.
#[derive(Default, Clone, Debug)]
pub(crate) struct Choice { pub sound: Option<usize>, pub language: String, pub words: Option<usize> }

impl Film {
    pub fn open(bytes: Bytes, choice: &Choice, maker: Arc<dyn Maker>) -> Result<Film, Trouble> {
        let first = bytes.read(0, 16)?;
        let file = if is_mkv(&first) { File::Mkv(Mkv::open(&bytes)?) } else if is_mp4(&first) { File::Mp4(Mp4::open(&bytes)?) } else { return Err(Trouble::Format("only MKV and MP4 can go to a TV")) };
        let (tracks, cues): (&[Track], Vec<Cue>) = match &file {
            File::Mkv(m) => (&m.tracks, m.cues.clone()),
            File::Mp4(m) => {
                let i = m.tracks.iter().position(|t| t.kind == Kind::Video).ok_or(Trouble::Format("there is no picture in it"))?;
                (&m.tracks, m.samples[i].iter().filter(|s| s.key).map(|s| Cue { ns: s.ns, cluster: 0 }).collect())
            }
        };
        let picture = tracks.iter().find(|t| t.kind == Kind::Video).ok_or(Trouble::Format("there is no picture in it"))?.clone();
        if !matches!(picture.codec, Codec::H264 | Codec::H265) || picture.setup.len() < 7 {
            return Err(Trouble::Format("its picture isn't H.264 or H.265"));
        }
        let sounds: Vec<&Track> = tracks.iter().filter(|t| t.kind == Kind::Sound).collect();
        let speaks = |t: &&&Track| !choice.language.is_empty() && super::same_language(&t.language, &choice.language);
        let sound = choice.sound.and_then(|i| sounds.get(i)).or_else(|| sounds.iter().find(speaks)).or_else(|| sounds.iter().find(|t| t.default)).or(sounds.first()).map(|t| sound::readable(t, &sounds, &*maker).clone());
        let words = choice.words.and_then(|i| tracks.iter().filter(|t| t.kind == Kind::Words).nth(i)).filter(|t| matches!(t.codec, Codec::Srt | Codec::Ass)).cloned();
        let ends = match &file {
            File::Mkv(m) => m.length_ns,
            File::Mp4(m) => m.samples.iter().flatten().map(|s| s.ns + s.long).max().unwrap_or(0),
        };
        let mut parts: Vec<Part> = vec![];
        for cue in cues {
            match parts.last_mut() {
                Some(p) if cue.ns - p.from < PART => {}
                Some(p) => { p.to = cue.ns; parts.push(Part { from: cue.ns, to: cue.ns, cue }); }
                None => parts.push(Part { from: 0, to: 0, cue }),
            }
        }
        let last = parts.last_mut().ok_or(Trouble::Format("it doesn't say where it can be started"))?;
        last.to = ends.max(last.from + 1_000_000_000);
        let length_ns = last.to;
        let mut film = Film { bytes, file, parts, picture, sound, words, starter: None, maker, made: Mutex::default(), length_ns };
        let first = match &film.file {
            _ if film.picture.codec != Codec::H264 => None,
            // It lies right behind what was just read.
            File::Mkv(m) => { let at = film.parts[0].cue.cluster; m.frames(&film.bytes.read(at, at + (4 << 20))?, &[film.picture.number]).into_iter().next() }
            File::Mp4(m) => match m.tracks.iter().position(|t| t.number == film.picture.number).and_then(|i| m.samples[i].first()) {
                Some(s) => Some(Frame { track: film.picture.number, ns: s.ns, long: None, key: s.key, data: film.bytes.read(s.at, s.at + s.size as u64)? }),
                None => None,
            },
        };
        film.starter = first.filter(|f| film.is_key(f)).map(|f| f.data);
        Ok(film)
    }

    fn outlets(&self) -> Vec<Outlet> {
        let mut out = vec![Outlet { id: 1, scale: 90_000, entry: picture_entry(&self.picture), shape: Some((self.picture.width, self.picture.height)) }];
        if let Some(t) = &self.sound {
            let (setup, rate, channels) = if t.goes_as_it_is() { (t.setup.clone(), t.rate, t.channels) } else { (sound::SETUP.to_vec(), 48_000, 2) };
            out.push(Outlet { id: 2, scale: rate, entry: sound_entry(&setup, rate, channels), shape: None });
        }
        out
    }

    /// The TV is sent somewhere else: the next part it asks for begins anew, also when it is the one after the last.
    pub fn jumps(&self) {
        self.made.lock().unwrap().asked = None;
    }

    /// Makes the part at `ms` ready, which also tells whether this device can.
    pub fn warm(&self, ms: i64) -> Result<(), Trouble> {
        let i = self.parts.iter().rposition(|p| p.from / 1_000_000 <= ms).unwrap_or(0);
        self.part(i).map(|_| ())
    }

    /// When the part after the one at `ms` begins, if there is one.
    pub fn next_part(&self, ms: i64) -> Option<i64> {
        self.parts.iter().map(|p| p.from / 1_000_000).find(|from| *from > ms)
    }

    pub fn opening(&self) -> Vec<u8> { opening(&self.outlets()) }

    /// What the relay needs to know of the parts: how many, when each begins and how long it is (ms), the picture's
    /// codec as a browser names it (with the sound's), its size, and its average bit rate.
    pub fn count(&self) -> usize { self.parts.len() }
    pub fn span_ms(&self, i: usize) -> (i64, i64) { self.parts.get(i).map_or((0, 0), |p| (p.from / 1_000_000, (p.to - p.from) / 1_000_000)) }
    pub fn codec_words(&self) -> String { picture_words(&self.picture) + if self.sound.is_some() { ",mp4a.40.2" } else { "" } }
    pub fn shape(&self) -> (u32, u32) { (self.picture.width, self.picture.height) }
    pub fn average_bps(&self) -> u64 { (self.bytes.size as f64 * 8.0 / (self.length_ns as f64 / 1e9).max(1.0)) as u64 }

    /// The list that a TV begins with, which says what is in the film.
    pub fn front(&self) -> String {
        let kbit = (self.bytes.size as f64 * 8.0 / (self.length_ns as f64 / 1e9).max(1.0)) as u64;
        let mut out = String::from("#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-INDEPENDENT-SEGMENTS\n");
        let words = self.words.as_ref().map_or("", |t| {
            let safe = |s: &str| s.replace(['"', '\n', '\r'], " ");
            let name = if t.name.is_empty() { "Subtitles" } else { &t.name };
            out.push_str(&format!("#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"words\",NAME=\"{}\",LANGUAGE=\"{}\",DEFAULT=YES,AUTOSELECT=YES,URI=\"words.m3u8\"\n", safe(name), safe(&t.language)));
            ",SUBTITLES=\"words\""
        });
        let sound = if self.sound.is_some() { ",mp4a.40.2" } else { "" };
        out.push_str(&format!("#EXT-X-STREAM-INF:BANDWIDTH={},AVERAGE-BANDWIDTH={},CODECS=\"{}{sound}\",RESOLUTION={}x{}{words}\nfilm.m3u8\n", kbit * 2, kbit, picture_words(&self.picture), self.picture.width, self.picture.height));
        out
    }

    /// The list of all parts, whole from the start, so that a TV can go to any of them.
    pub fn list(&self, words: bool) -> String {
        let longest = self.parts.iter().map(|p| (p.to - p.from + 999_999_999) / 1_000_000_000).max().unwrap_or(1);
        let mut out = format!("#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:{longest}\n#EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-PLAYLIST-TYPE:VOD\n");
        if !words {
            out.push_str("#EXT-X-INDEPENDENT-SEGMENTS\n#EXT-X-MAP:URI=\"init.mp4\"\n");
        }
        for (i, p) in self.parts.iter().enumerate() {
            let name = if words { format!("w{i}.vtt") } else { format!("p{i}.m4s") };
            out.push_str(&format!("#EXTINF:{:.6},\n{name}\n", (p.to - p.from) as f64 / 1e9));
        }
        out + "#EXT-X-ENDLIST\n"
    }

    /// The frames of part `i`, and some around it. The first number says how many of the picture's belong to it.
    fn read(&self, i: usize) -> Result<Vec<Frame>, Trouble> {
        let p = &self.parts[i];
        let last = i + 1 == self.parts.len();
        let wanted: Vec<u64> = [Some(&self.picture), self.sound.as_ref(), self.words.as_ref()].into_iter().flatten().map(|t| t.number).collect();
        let picture = self.picture.number;
        match &self.file {
            File::Mkv(m) => {
                // What is heard at the end of a part can lie behind the key frame of the next.
                let to = if last { self.bytes.size } else { m.cluster_end(&self.bytes, self.parts[i + 1].cue.cluster)? };
                let mut frames = m.frames(&self.bytes.read(p.cue.cluster, to)?, &wanted);
                // The pictures from this key frame on, and up to the next part's, in the order of the file.
                let at = |ns: i64| frames.iter().position(|f| f.track == picture && f.key && f.ns >= ns - 1_000_000);
                let begin = at(p.cue.ns).ok_or(Trouble::Format("a key frame isn't where the file says"))?;
                let end = if last { frames.len() } else { at(self.parts[i + 1].cue.ns).unwrap_or(frames.len()) };
                let mut k = 0;
                frames.retain(|f| { let keep = f.track != picture || k >= begin && k < end; k += 1; keep });
                Ok(frames)
            }
            File::Mp4(m) => {
                let (from, to) = (p.from - TAIL, if last { i64::MAX } else { p.to + TAIL });
                let mut todo = vec![];
                for (t, all) in m.tracks.iter().zip(&m.samples).filter(|(t, _)| wanted.contains(&t.number)) {
                    if t.number == picture {
                        let key = |ns: i64| all.iter().position(|s| s.key && s.ns >= ns);
                        let begin = key(p.cue.ns).unwrap_or(0);
                        let end = if last { all.len() } else { key(self.parts[i + 1].cue.ns).unwrap_or(all.len()) };
                        todo.extend(all[begin..end].iter().map(|s| (t.number, *s)));
                    } else {
                        todo.extend(all.iter().filter(|s| s.ns + s.long > from && s.ns < to).map(|s| (t.number, *s)));
                    }
                }
                let mut order: Vec<usize> = (0..todo.len()).collect();
                order.sort_by_key(|k| todo[*k].1.at);
                let mut data: Vec<Vec<u8>> = vec![vec![]; todo.len()];
                for k in order {
                    let s = &todo[k].1;
                    data[k] = self.bytes.read(s.at, s.at + s.size as u64)?;
                }
                Ok(todo.into_iter().zip(data).map(|((track, s), data)| Frame { track, ns: s.ns, long: Some(s.long), key: s.key, data }).collect())
            }
        }
    }

    /// Whether a TV can begin with this picture. Files call more of them key frames than are: after some in H.264 come
    /// pictures that need those before it, and a TV that begins there fails.
    fn is_key(&self, f: &Frame) -> bool {
        let wide = (self.picture.setup[4] & 3) as usize + 1;
        f.key && (self.picture.codec != Codec::H264 || units(&f.data, wide).any(|u| u.first().is_some_and(|b| b & 31 == 5)))
    }

    fn begins_anew(&self, frames: &[Frame]) -> bool {
        frames.iter().find(|f| f.track == self.picture.number).is_none_or(|f| self.is_key(f))
    }

    pub fn part(&self, i: usize) -> Result<Arc<Vec<u8>>, Trouble> {
        let p = self.parts.get(i).ok_or(Trouble::Away)?;
        // One at a time: there is one connection to read from.
        let mut made = self.made.lock().unwrap();
        let goes_on = made.asked.is_some_and(|a| a == i || a + 1 == i) || i == 0;
        made.asked = Some(i);
        if let Some((_, b)) = made.parts.iter().find(|(k, _)| *k == i) {
            return Ok(b.clone());
        }
        let mut frames = self.read(i)?;
        // How many pictures go first for nobody to see, only so that the TV can make out the others.
        let mut unseen = 0;
        if !goes_on && !self.begins_anew(&frames) {
            // Best are those since the last full key frame, when that isn't far.
            let mut before: Vec<Frame> = vec![];
            for k in (i.saturating_sub(BACK)..i).rev() {
                let mut more = self.read(k)?;
                more.retain(|f| f.track == self.picture.number);
                let found = self.begins_anew(&more);
                more.append(&mut before);
                before = more;
                if found {
                    unseen = before.len();
                    before.append(&mut frames);
                    frames = before;
                    break;
                }
            }
        }
        if let Some(first) = self.starter.as_ref().filter(|_| !goes_on && unseen == 0 && !self.begins_anew(&frames)) {
            // Else the film's first picture, and then this key frame. What comes after that and is shown before it
            // needs pictures that a TV doesn't have after a jump: the key frame stands in for them.
            let mut pictures = frames.iter().filter(|f| f.track == self.picture.number);
            let key = pictures.next().map_or(p.from, |f| f.ns);
            let from = pictures.map(|f| f.ns).filter(|ns| *ns < key).min().unwrap_or(key);
            frames.retain(|f| f.track != self.picture.number || f.ns >= key);
            if let Some(f) = frames.iter_mut().find(|f| f.track == self.picture.number) {
                f.ns = from;
            }
            frames.insert(0, Frame { track: self.picture.number, ns: from, long: None, key: true, data: first.clone() });
            unseen = 1;
        }
        // A lesser key frame can carry a note that one may begin there, which Chrome believes and then fails. It goes without.
        if self.picture.codec == Codec::H264 {
            let wide = (self.picture.setup[4] & 3) as usize + 1;
            let lesser: Vec<usize> = (0..frames.len()).filter(|k| frames[*k].track == self.picture.number && frames[*k].key && !self.is_key(&frames[*k])).collect();
            for k in lesser {
                let kept: Vec<u8> = units(&frames[k].data, wide).filter(|u| u.first().is_none_or(|b| b & 31 != 6))
                    .flat_map(|u| [&(u.len() as u32).to_be_bytes()[4 - wide..], u].concat()).collect();
                frames[k].data = kept;
            }
        }
        let ticks = |ns: i64| (ns.max(0) as i128 * 90_000 / 1_000_000_000) as i64;
        let pictures: Vec<&Frame> = frames.iter().filter(|f| f.track == self.picture.number).collect();
        // The file says when a picture is shown. It is read in the order of the file, at the times that they are shown, sorted.
        let mut shown: Vec<i64> = pictures.iter().map(|f| ticks(f.ns)).collect();
        // They pass in an instant right before the part, since a TV puts a part where the list says, whatever its times are.
        if let Some(from) = shown[unseen..].iter().min().copied() {
            let mut order: Vec<usize> = (0..unseen).collect();
            order.sort_by_key(|k| shown[*k]);
            for (rank, k) in order.into_iter().enumerate() {
                shown[k] = from - (unseen - rank) as i64;
            }
        }
        let mut times = shown.clone();
        times.sort_unstable();
        let begins = *times.first().ok_or(Trouble::Format("a part has no picture"))?;
        let usual = times[unseen..].windows(2).map(|w| w[1] - w[0]).filter(|d| *d > 0).min().unwrap_or(3750);
        let end = if i + 1 == self.parts.len() { times[times.len() - 1] + usual } else { ticks(p.to) };
        let out: Vec<Out> = pictures.iter().enumerate().map(|(k, f)| {
            let long = times.get(k + 1).map_or_else(|| if end > times[k] { end - times[k] } else { usual }, |n| n - times[k]);
            Out { data: &f.data, long: long as u32, later: (shown[k] - times[k]) as i32, key: self.is_key(f) }
        }).collect();
        let mut tracks = vec![(1, begins as u64, out)];
        let mut heard = vec![];
        if let Some(t) = &self.sound {
            let had = made.tails.remove(&i).unwrap_or_default();
            let known = had.last().map_or(i64::MIN, |f| f.ns);
            let packets: Vec<&Frame> = had.iter().chain(frames.iter().filter(|f| f.track == t.number && f.ns > known)).collect();
            let last = i + 1 == self.parts.len();
            let (begins, sound) = sound::part(t, &packets, (p.from, if last { i64::MAX } else { p.to }), t.goes_as_it_is(), &mut made.grid, &*self.maker)?;
            heard = sound;
            if !heard.is_empty() {
                tracks.push((2, begins, heard.iter().map(|d| Out { data: d, long: 1024, later: 0, key: true }).collect()));
            }
        }
        let out = Arc::new(part(i as u32 + 1, &tracks));
        drop(tracks);
        drop(heard);
        if let Some(t) = &self.words {
            let lines = lines_of(&frames, t);
            made.lines.insert(i, lines);
        }
        if let Some(t) = &self.sound {
            let tail = frames.into_iter().filter(|f| f.track == t.number && f.ns > p.to - TAIL && f.ns <= p.to).collect();
            made.tails.clear();
            made.tails.insert(i + 1, tail);
        }
        if made.parts.len() >= 4 {
            made.parts.pop_front();
        }
        made.parts.push_back((i, out.clone()));
        Ok(out)
    }

    /// The subtitles of part `i`, as a file of their own.
    pub fn words(&self, i: usize) -> Result<String, Trouble> {
        let p = self.parts.get(i).ok_or(Trouble::Away)?;
        if !self.made.lock().unwrap().lines.contains_key(&i) {
            self.part(i)?;
        }
        let made = self.made.lock().unwrap();
        let mut out = String::from("WEBVTT\n\n");
        // A line from before can still be on screen.
        let mut lines: Vec<&Line> = (i.saturating_sub(2)..=i).filter_map(|k| made.lines.get(&k)).flatten().filter(|l| l.from < p.to && l.to > p.from).collect();
        lines.sort_by_key(|l| l.from);
        lines.dedup();
        for l in lines {
            out.push_str(&format!("{} --> {}\n{}\n\n", clock(l.from), clock(l.to), l.text));
        }
        Ok(out)
    }
}

/// The units that a picture is made of, each with its length in `wide` bytes before it.
fn units(mut b: &[u8], wide: usize) -> impl Iterator<Item = &[u8]> {
    std::iter::from_fn(move || {
        let n = b.get(..wide)?.iter().fold(0usize, |v, x| v << 8 | *x as usize);
        let unit = b.get(wide..wide.checked_add(n)?)?;
        b = &b[wide + n..];
        Some(unit)
    })
}

fn clock(ns: i64) -> String {
    let ms = ns.max(0) / 1_000_000;
    format!("{:02}:{:02}:{:02}.{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
}

fn lines_of(frames: &[Frame], t: &Track) -> Vec<Line> {
    frames.iter().filter(|f| f.track == t.number).filter_map(|f| {
        let text = String::from_utf8_lossy(&f.data);
        let text = if t.codec == Codec::Ass { plain_ass(&text) } else { text.trim().to_string() };
        // An empty line or an arrow would end the line for a TV, or begin another.
        let text = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n").replace("-->", "→");
        (!text.is_empty()).then(|| Line { from: f.ns, to: f.ns + f.long.unwrap_or(4_000_000_000), text })
    }).collect()
}

/// The words of a line of ASS: what comes after its eighth comma, without its styles.
fn plain_ass(s: &str) -> String {
    let text = s.splitn(9, ',').nth(8).unwrap_or_default();
    let (mut out, mut inside) = (String::new(), false);
    for c in text.chars() {
        match c {
            '{' => inside = true,
            '}' if inside => inside = false,
            _ if !inside => out.push(c),
            _ => {}
        }
    }
    out.replace("\\N", "\n").replace("\\n", "\n").replace("\\h", " ").replace('&', "&amp;").replace('<', "&lt;")
}

/// What a picture is, as a list for a TV says it.
fn picture_words(t: &Track) -> String {
    let s = &t.setup;
    if t.codec == Codec::H264 {
        return format!("avc1.{:02x}{:02x}{:02x}", s[1], s[2], s[3]);
    }
    if s.len() < 13 {
        return "hvc1".into();
    }
    let space = ["", "A", "B", "C"][(s[1] >> 6) as usize];
    let fits = u32::from_be_bytes([s[2], s[3], s[4], s[5]]).reverse_bits();
    let limits: String = s[6..12].iter().rev().skip_while(|b| **b == 0).collect::<Vec<_>>().iter().rev().map(|b| format!(".{b:X}")).collect();
    format!("hvc1.{space}{}.{fits:X}.{}{}{limits}", s[1] & 31, if s[1] & 0x20 != 0 { 'H' } else { 'L' }, s[12])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_says_what_it_is() {
        let t = |codec, setup: &[u8]| Track { codec, setup: setup.to_vec(), ..Track::default() };
        assert_eq!(picture_words(&t(Codec::H264, &[1, 0x64, 0, 0x29, 0xFF, 0xE1, 0])), "avc1.640029");
        assert_eq!(picture_words(&t(Codec::H265, &[1, 0x22, 0x20, 0, 0, 0, 0x90, 0, 0, 0, 0, 0, 153])), "hvc1.2.4.H153.90");
        assert_eq!(picture_words(&t(Codec::H265, &[1, 0x01, 0x60, 0, 0, 0, 0xB0, 0, 0, 0, 0, 0, 93])), "hvc1.1.6.L93.B0");
    }

    #[test]
    fn subtitles_are_plain() {
        assert_eq!(plain_ass(r"1,0,Default,,0,0,0,,{\an8}Yes, {\i1}you{\i0}\NNow"), "Yes, you\nNow");
        assert_eq!(clock(3_723_004_000_000), "01:02:03.004");
    }

    /// Cuts the film JASKTV_FILM into the folder JASKTV_OUT as a TV would get it, for tools/tv-check.py to look at.
    #[test]
    #[ignore = "needs a film"]
    fn cut_a_film() {
        let env = |k: &str| std::env::var(k).unwrap_or_default();
        let out = std::path::PathBuf::from(env("JASKTV_OUT"));
        let choice = Choice { sound: env("JASKTV_SOUND").parse().ok(), words: env("JASKTV_WORDS").parse().ok(), ..Choice::default() };
        let f = Film::open(Bytes::open(super::super::bytes::Place::File(env("JASKTV_FILM").into())).unwrap(), &choice, Arc::new(sound::Program)).unwrap();
        std::fs::write(out.join("tv.m3u8"), f.front()).unwrap();
        std::fs::write(out.join("film.m3u8"), f.list(false)).unwrap();
        std::fs::write(out.join("words.m3u8"), f.list(true)).unwrap();
        std::fs::write(out.join("init.mp4"), f.opening()).unwrap();
        for i in 0..f.parts.len() {
            std::fs::write(out.join(format!("p{i}.m4s")), &*f.part(i).unwrap()).unwrap();
            std::fs::write(out.join(format!("w{i}.vtt")), f.words(i).unwrap()).unwrap();
        }
        // The same as it goes out after a jump, for a TV that asks so: see .local/tv-tests/browser.mjs.
        for i in (1..f.parts.len()).rev() {
            f.made.lock().unwrap().parts.clear();
            std::fs::write(out.join(format!("j{i}.m4s")), &*f.part(i).unwrap()).unwrap();
        }
    }
}
