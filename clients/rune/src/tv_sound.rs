//! Sound for a film on a TV receiver: core asks for it part by part, and the player's FFmpeg makes it (native/sound.c).
use std::ffi::{c_char, c_int, c_void, CString};

unsafe extern "C" {
    fn js_decode(codec: *const c_char, setup: *const u8, setup_len: c_int, rate: c_int, channels: c_int, data: *const *const u8, sizes: *const c_int, count: c_int, out: *mut *mut i16) -> c_int;
    fn js_encode(samples: *const i16, count: c_int, out: *mut *mut u8, sizes: *mut *mut c_int) -> c_int;
    fn js_free(p: *mut c_void);
}

pub(crate) struct Library;

impl jasktv_core::SoundMaker for Library {
    fn decode(&self, codec: &str, setup: &[u8], rate: u32, channels: u32, packets: &[&[u8]]) -> Option<Vec<i16>> {
        let codec = CString::new(codec).ok()?;
        let data: Vec<*const u8> = packets.iter().map(|p| p.as_ptr()).collect();
        let sizes: Vec<c_int> = packets.iter().map(|p| p.len() as c_int).collect();
        let mut out = std::ptr::null_mut();
        // SAFETY: every pointer is to a slice that outlives the call, with its own length beside it.
        let n = unsafe { js_decode(codec.as_ptr(), setup.as_ptr(), setup.len() as c_int, rate as c_int, channels as c_int, data.as_ptr(), sizes.as_ptr(), packets.len() as c_int, &mut out) };
        if n < 0 { return None; }
        // SAFETY: C hands over `n` samples for each of two ears, which are ours to give back.
        unsafe {
            let samples = std::slice::from_raw_parts(out, n as usize * 2).to_vec();
            js_free(out.cast());
            Some(samples)
        }
    }

    fn encode(&self, samples: &[i16]) -> Option<Vec<Vec<u8>>> {
        let (mut out, mut sizes) = (std::ptr::null_mut(), std::ptr::null_mut());
        // SAFETY: as above; `samples` has two for each that is counted.
        let n = unsafe { js_encode(samples.as_ptr(), (samples.len() / 2) as c_int, &mut out, &mut sizes) };
        if n < 0 { return None; }
        // SAFETY: C hands over `n` sizes and as many bytes as they add up to.
        unsafe {
            let sizes_of = std::slice::from_raw_parts(sizes, n as usize);
            let mut rest = std::slice::from_raw_parts(out, sizes_of.iter().map(|s| *s as usize).sum());
            let frames = sizes_of.iter().map(|s| { let (one, more) = rest.split_at(*s as usize); rest = more; one.to_vec() }).collect();
            js_free(out.cast());
            js_free(sizes.cast());
            Some(frames)
        }
    }
}

#[cfg(test)]
mod tests {
    use jasktv_core::SoundMaker;

    #[test]
    fn a_tone_goes_in_and_comes_back() {
        let tone: Vec<i16> = (0..48_000).flat_map(|i| { let v = ((i as f64 * 440.0 * std::f64::consts::TAU / 48_000.0).sin() * 9000.0) as i16; [v, v] }).collect();
        let frames = super::Library.encode(&tone).expect("AAC");
        assert_eq!(frames.len(), 48, "one for each 1024 samples, and the one before them");
        let packets: Vec<&[u8]> = frames.iter().map(Vec::as_slice).collect();
        let back = super::Library.decode("A_AAC", &[0x11, 0x90], 48_000, 2, &packets).expect("samples");
        let off = (4000..40_000).map(|i| (back[(i + 1024) * 2] as i32 - tone[i * 2] as i32).abs()).max().unwrap();
        assert!(off < 450, "the same tone, {off} off at most");
        assert!(super::Library.decode("A_NOTHING", &[], 48_000, 2, &packets).is_none());
    }
}
