//! The lower renditions: H.264 High and AAC made with ffmpeg from the parts already cut, never from the source again.
//! The encoder is behind a trait so everything else is tested without ffmpeg. Hardware encoders are tried first and
//! libx264 last; which one works is found once and remembered.
use crate::rooms::relay::Material;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Preset {
    P1080,
    P720,
    P480,
}

impl Preset {
    pub fn from_id(id: &str) -> Option<Preset> {
        match id {
            "1080" => Some(Preset::P1080),
            "720" => Some(Preset::P720),
            "480" => Some(Preset::P480),
            _ => None,
        }
    }
    pub fn height(self) -> u32 {
        match self { Preset::P1080 => 1080, Preset::P720 => 720, Preset::P480 => 480 }
    }
    pub fn bps(self) -> u64 {
        match self { Preset::P1080 => 5_000_000, Preset::P720 => 2_500_000, Preset::P480 => 1_000_000 }
    }
    /// H.264 High, at the level the size needs.
    pub fn codec(self) -> &'static str {
        match self { Preset::P1080 => "avc1.640028,mp4a.40.2", Preset::P720 => "avc1.64001f,mp4a.40.2", Preset::P480 => "avc1.64001e,mp4a.40.2" }
    }
}

/// One rendition of a stretch: its opening (the same each time) and a part for each source part.
pub(crate) struct Made {
    pub preset: Preset,
    pub init: Vec<u8>,
    pub parts: Vec<Vec<u8>>,
}

pub(crate) trait Maker: Send {
    /// All of `presets` made at once from `init` and `parts` (source parts that each begin with a key frame).
    fn make(&mut self, presets: &[Preset], source: &dyn Material, parts: &[Arc<Vec<u8>>]) -> Result<Vec<Made>, String>;
    /// What ends a running encode now; called when the room ends.
    fn killer(&self) -> Box<dyn Fn() + Send + Sync>;
    /// Whether a renditions can be made at all, in words when it can't.
    fn ready(&self, hdr: bool) -> Result<(), String>;
}

const HARDWARE: [&str; 5] = ["h264_nvenc", "h264_amf", "h264_qsv", "h264_mf", "h264_vaapi"];
const TONEMAP: &str = "zscale=t=linear:npl=100,format=gbrpf32le,zscale=p=bt709,tonemap=tonemap=hable:desat=0,zscale=t=bt709:m=bt709:r=tv,format=yuv420p";

/// (before the input, added to the filter chain, codec options) for an encoder.
fn encoder_args(enc: &str) -> (Vec<&'static str>, &'static str, Vec<&'static str>) {
    match enc {
        "h264_vaapi" => (vec!["-vaapi_device", "/dev/dri/renderD128"], ",format=nv12,hwupload", vec!["-c:v", "h264_vaapi", "-profile:v", "high"]),
        "h264_nvenc" => (vec![], "", vec!["-c:v", "h264_nvenc", "-preset", "p4", "-profile:v", "high"]),
        "h264_amf" => (vec![], "", vec!["-c:v", "h264_amf", "-profile:v", "high"]),
        "h264_qsv" => (vec![], "", vec!["-c:v", "h264_qsv", "-profile:v", "high"]),
        "h264_mf" => (vec![], "", vec!["-c:v", "h264_mf"]),
        _ => (vec![], "", vec!["-c:v", "libx264", "-preset", "veryfast", "-profile:v", "high", "-pix_fmt", "yuv420p"]),
    }
}

/// The ffmpeg arguments to make `presets` from stdin, one file each in `dir`. Key frames only at the start of a part
/// (parts begin on key frames and are cut at the same times as the Original's), timestamps as they were.
pub(crate) fn args(enc: &str, presets: &[Preset], hdr: bool, dir: &Path) -> Vec<String> {
    let (before, hw, codec) = encoder_args(enc);
    let mut a: Vec<String> = ["-hide_banner", "-loglevel", "error", "-y"].iter().map(|s| s.to_string()).collect();
    a.extend(before.iter().map(|s| s.to_string()));
    a.extend(["-copyts", "-f", "mp4", "-i", "pipe:0"].iter().map(|s| s.to_string()));
    for p in presets {
        let tone = if hdr { format!("{TONEMAP},") } else { String::new() };
        a.extend(["-map", "0:v:0", "-map", "0:a:0?", "-vf"].iter().map(|s| s.to_string()));
        a.push(format!("{tone}scale=-2:{}{hw}", p.height()));
        a.extend(codec.iter().map(|s| s.to_string()));
        let b = p.bps();
        a.extend(["-b:v".to_string(), b.to_string(), "-maxrate".into(), b.to_string(), "-bufsize".into(), (b * 2).to_string()]);
        a.extend(["-g", "100000", "-sc_threshold", "0", "-force_key_frames", "0"].iter().map(|s| s.to_string()));
        a.extend(["-c:a", "aac", "-b:a", "128k", "-ac", "2", "-movflags", "frag_keyframe+empty_moov+default_base_moof", "-f", "mp4"].iter().map(|s| s.to_string()));
        a.push(dir.join(format!("r{}.mp4", p.height())).to_string_lossy().into_owned());
    }
    a
}

/// A fragmented MP4 as its opening (ftyp, moov) and parts (each moof with its mdat).
pub(crate) fn split(b: &[u8]) -> (Vec<u8>, Vec<Vec<u8>>) {
    let (mut init, mut parts) = (Vec::new(), Vec::<Vec<u8>>::new());
    let mut at = 0usize;
    while at + 8 <= b.len() {
        let size = u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]) as usize;
        let end = if size == 0 { b.len() } else { at.saturating_add(size).min(b.len()) };
        if size != 0 && size < 8 {
            break;
        }
        let whole = &b[at..end];
        match &b[at + 4..at + 8] {
            b"ftyp" | b"moov" => init.extend_from_slice(whole),
            b"moof" => parts.push(whole.to_vec()),
            b"mdat" => {
                if let Some(p) = parts.last_mut() {
                    p.extend_from_slice(whole);
                }
            }
            _ => {}
        }
        at = end;
    }
    (init, parts)
}

pub(crate) struct Ffmpeg {
    exe: String,
    child: Arc<Mutex<Option<Child>>>,
}

impl Ffmpeg {
    pub fn new() -> Option<Ffmpeg> {
        crate::skips::tools().map(|(f, _)| Ffmpeg { exe: f.clone(), child: Arc::default() })
    }

    fn command(&self, args: &[String]) -> Command {
        let mut c = Command::new(&self.exe);
        c.args(args).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            c.creation_flags(0x0800_0000);
        }
        c
    }

    /// The first encoder that really encodes a test picture here; libx264 when none of the others does.
    fn encoder(&self) -> &'static str {
        static FOUND: OnceLock<&'static str> = OnceLock::new();
        FOUND.get_or_init(|| {
            for enc in HARDWARE {
                let (before, hw, codec) = encoder_args(enc);
                let mut c = Command::new(&self.exe);
                c.args(["-hide_banner", "-loglevel", "error"]).args(before).args(["-f", "lavfi", "-i", "color=c=black:s=640x360:d=0.2", "-vf"]);
                c.arg(format!("scale=-2:360{hw}")).args(codec).args(["-frames:v", "2", "-f", "null", "-"]);
                c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
                #[cfg(windows)]
                {
                    use std::os::windows::process::CommandExt;
                    c.creation_flags(0x0800_0000);
                }
                if c.status().is_ok_and(|s| s.success()) {
                    return enc;
                }
            }
            "libx264"
        })
    }

    fn has_filters(&self, names: &[&str]) -> bool {
        let mut c = Command::new(&self.exe);
        c.args(["-hide_banner", "-filters"]).stdin(Stdio::null()).stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            c.creation_flags(0x0800_0000);
        }
        let Ok(out) = c.output() else { return false };
        let text = String::from_utf8_lossy(&out.stdout);
        names.iter().all(|n| text.lines().any(|l| l.split_whitespace().nth(1) == Some(n)))
    }
}

fn scratch() -> Option<PathBuf> {
    let dir = std::env::temp_dir().join(format!("zedtv-relay-{}-{}", std::process::id(), jasktv_engine::random_hex(4)));
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

impl Maker for Ffmpeg {
    fn ready(&self, hdr: bool) -> Result<(), String> {
        if hdr && !self.has_filters(&["zscale", "tonemap"]) {
            return Err("This film is HDR and the ffmpeg on this device can't tone-map it, so only the Original can be sent.".into());
        }
        Ok(())
    }

    fn killer(&self) -> Box<dyn Fn() + Send + Sync> {
        let child = self.child.clone();
        Box::new(move || {
            if let Some(c) = child.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                let _ = c.kill();
            }
        })
    }

    fn make(&mut self, presets: &[Preset], source: &dyn Material, parts: &[Arc<Vec<u8>>]) -> Result<Vec<Made>, String> {
        let dir = scratch().ok_or("No room to make the lower renditions.")?;
        let result = (|| {
            let argv = args(self.encoder(), presets, source.hdr(), &dir);
            let mut child = self.command(&argv).spawn().map_err(|_| "ffmpeg didn't start.".to_string())?;
            let mut stdin = child.stdin.take().ok_or("ffmpeg has no input.")?;
            *self.child.lock().unwrap_or_else(|e| e.into_inner()) = Some(child);
            let mut input = source.opening();
            for p in parts {
                input.extend_from_slice(p);
            }
            // Fed from a thread: ffmpeg writes files while it reads, and a full pipe must not stop either.
            let feeder = std::thread::spawn(move || stdin.write_all(&input));
            let good = loop {
                {
                    let mut g = self.child.lock().unwrap_or_else(|e| e.into_inner());
                    match g.as_mut().map(|c| c.try_wait()) {
                        None => break false,
                        Some(Ok(Some(s))) => {
                            *g = None;
                            break s.success();
                        }
                        Some(Ok(None)) => {}
                        Some(Err(_)) => {
                            *g = None;
                            break false;
                        }
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(30));
            };
            let _ = feeder.join();
            if !good {
                return Err("ffmpeg couldn't make the lower renditions.".to_string());
            }
            presets
                .iter()
                .map(|p| {
                    let bytes = std::fs::read(dir.join(format!("r{}.mp4", p.height()))).map_err(|_| "ffmpeg made nothing.".to_string())?;
                    let (init, made) = split(&bytes);
                    if init.is_empty() || made.len() != parts.len() {
                        return Err("ffmpeg's parts don't line up with the film's.".to_string());
                    }
                    Ok(Made { preset: *p, init, parts: made })
                })
                .collect()
        })();
        let _ = std::fs::remove_dir_all(&dir);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut v = ((8 + body.len()) as u32).to_be_bytes().to_vec();
        v.extend_from_slice(kind);
        v.extend_from_slice(body);
        v
    }

    #[test]
    fn a_fragmented_file_splits_into_opening_and_parts() {
        let mut f = boxed(b"ftyp", b"iso6");
        f.extend(boxed(b"moov", b"m"));
        f.extend(boxed(b"moof", b"1"));
        f.extend(boxed(b"mdat", b"aaa"));
        f.extend(boxed(b"moof", b"2"));
        f.extend(boxed(b"mdat", b"bb"));
        f.extend(boxed(b"mfra", b"x"));
        let (init, parts) = split(&f);
        assert_eq!(init.len(), 12 + 9);
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].len(), 9 + 11);
        assert!(split(b"\0\0\0\x04junk").1.is_empty());
    }

    #[test]
    fn the_arguments_make_every_wanted_rendition_from_one_input() {
        let a = args("libx264", &[Preset::P720, Preset::P480], false, Path::new("/t"));
        assert_eq!(a.iter().filter(|s| s.as_str() == "pipe:0").count(), 1);
        assert!(a.iter().any(|s| s == "scale=-2:720") && a.iter().any(|s| s == "scale=-2:480"));
        assert!(a.iter().any(|s| s == "libx264") && a.iter().any(|s| s.ends_with("r480.mp4")));
        assert!(a.windows(2).any(|w| w[0] == "-force_key_frames" && w[1] == "0"));
        let h = args("h264_nvenc", &[Preset::P1080], true, Path::new("/t"));
        assert!(h.iter().any(|s| s.starts_with("zscale=t=linear") && s.ends_with("scale=-2:1080")));
        assert!(h.iter().any(|s| s == "h264_nvenc"));
    }
}
