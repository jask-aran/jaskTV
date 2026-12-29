//! Who holds the app's memory: a build of its own (`tools/rune.sh heapprof`) whose allocator notes the call stack of one piece in
//! every 16 KB asked for, and forgets it when that is given back. With `JASKTV_HEAPPROF=<file>` set, making `<file>.go` writes
//! what is still held to `<file>`: a line per stack, "bytes<tab>pieces<tab>function<function<...", the innermost first.
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU16, Ordering};

const STEP: usize = 16 << 10;
const DEEP: usize = 48;
type Stack = [usize; DEEP];

struct Watched;
#[global_allocator]
static HEAP: Watched = Watched;

thread_local! {
    /// Inside its own bookkeeping, which isn't noted.
    static OWN: Cell<bool> = const { Cell::new(false) };
    static LEFT: Cell<usize> = const { Cell::new(STEP) };
}
static HELD: Mutex<Option<HashMap<usize, (usize, Stack)>>> = Mutex::new(None);
/// How many noted pieces share this place, so that nearly every free is told from here that it isn't one.
static NOTED: [AtomicU16; 1 << 20] = [const { AtomicU16::new(0) }; 1 << 20];
fn place(p: usize) -> &'static AtomicU16 { &NOTED[(p >> 4).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 44] }

#[link(name = "kernel32")]
unsafe extern "system" {
    fn RtlCaptureStackBackTrace(skip: u32, n: u32, out: *mut usize, hash: *mut u32) -> u16;
    fn GetCurrentProcess() -> *mut c_void;
}
#[link(name = "dbghelp")]
unsafe extern "system" {
    fn SymSetOptions(o: u32) -> u32;
    fn SymInitialize(p: *mut c_void, path: *const u8, invade: i32) -> i32;
    fn SymFromAddr(p: *mut c_void, at: u64, off: *mut u64, info: *mut u8) -> i32;
}

// SAFETY: the system's allocator, and notes beside it.
unsafe impl GlobalAlloc for Watched {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(l) };
        let due = LEFT.try_with(|left| if left.get() > l.size() { left.set(left.get() - l.size()); false } else { left.set(STEP); true }).unwrap_or(false);
        if due && !p.is_null() && !OWN.try_with(|o| o.replace(true)).unwrap_or(true) {
            let mut stack = [0; DEEP];
            unsafe { RtlCaptureStackBackTrace(1, DEEP as u32, stack.as_mut_ptr(), std::ptr::null_mut()) };
            HELD.lock().unwrap().get_or_insert_default().insert(p as usize, (l.size().max(STEP), stack));
            place(p as usize).fetch_add(1, Ordering::Relaxed);
            OWN.with(|o| o.set(false));
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        if place(p as usize).load(Ordering::Relaxed) > 0 && !OWN.try_with(|o| o.replace(true)).unwrap_or(true) {
            if HELD.lock().unwrap().as_mut().is_some_and(|h| h.remove(&(p as usize)).is_some()) { place(p as usize).fetch_sub(1, Ordering::Relaxed); }
            OWN.with(|o| o.set(false));
        }
        unsafe { System.dealloc(p, l) }
    }
}

pub fn start() {
    let Ok(file) = std::env::var("JASKTV_HEAPPROF") else { return };
    std::thread::spawn(move || {
        OWN.with(|o| o.set(true));
        let go = format!("{file}.go");
        loop {
            std::thread::sleep(std::time::Duration::from_millis(300));
            if !std::path::Path::new(&go).exists() { continue; }
            let _ = std::fs::remove_file(&go);
            let mut stacks: HashMap<Stack, (usize, usize)> = HashMap::new();
            for (bytes, stack) in HELD.lock().unwrap().iter().flat_map(|h| h.values()) {
                let s = stacks.entry(*stack).or_default();
                (s.0, s.1) = (s.0 + bytes, s.1 + 1);
            }
            let mut names: HashMap<usize, String> = HashMap::new();
            // SAFETY: only this thread uses dbghelp.
            let me = unsafe { GetCurrentProcess() };
            unsafe { SymSetOptions(0x2 | 0x4); SymInitialize(me, std::ptr::null(), 1); }
            let mut out = String::new();
            for (stack, (bytes, n)) in &stacks {
                let named: Vec<&str> = stack.iter().take_while(|a| **a != 0).map(|a| *a).collect::<Vec<_>>().into_iter().map(|a| {
                    let name: &String = names.entry(a).or_insert_with(|| {
                        let mut info = [0u8; 88 + 1024];
                        info[0..4].copy_from_slice(&88u32.to_ne_bytes());
                        info[80..84].copy_from_slice(&1000u32.to_ne_bytes());
                        let mut off = 0;
                        if unsafe { SymFromAddr(me, a as u64, &mut off, info.as_mut_ptr()) } == 0 { return "?".into(); }
                        let len = u32::from_ne_bytes(info[76..80].try_into().unwrap()) as usize;
                        String::from_utf8_lossy(&info[84..84 + len.min(1000)]).into_owned()
                    });
                    // SAFETY: the map isn't changed until these are written out, below.
                    unsafe { &*(name.as_str() as *const str) }
                }).collect();
                out.push_str(&format!("{bytes}\t{n}\t{}\n", named.join("<")));
            }
            let _ = std::fs::write(&file, out);
        }
    });
}
