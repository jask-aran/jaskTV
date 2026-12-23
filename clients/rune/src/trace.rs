//! Astra P0 sequence timing: one compact line per presented (Drawn) frame when
//! `JASKTV_TRACE=1` (Android: `adb shell setprop debug.jasktv.trace 1` before launch).
//! Off by default; every entry point checks `enabled()` (a `OnceLock` load) first and
//! touches neither the accumulator nor the clock when disabled. Keys in the emitted
//! line are ints/millis/micros/hash only — never URLs, key text or secrets.
//!
//! The accumulator is a single `thread_local!` (one bionic pthread key; allocating a
//! second TLS slot risks the 128-key exhaustion abort seen elsewhere). All hooks and
//! client wraps that feed it run on the UI thread; net-side counters from pool/batcher
//! threads go through process-wide atomics instead and are drained at each emit.
//!
//! Async samples (acquire / present-worker / presented-time) are matched to a frame
//! line by exact `seq` only: a sample that has not arrived when its frame reports
//! reads -1 on that line, and a sample that arrives after its frame's report was
//! processed is emitted as its own `seq=N async=...` line under its own seq. Samples
//! are never substituted across frames; join the lines on `seq=` when analysing.

use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use rune::time::{Instant, now};

/// Whether the sequence trace is on, read once. Android forwards
/// `debug.jasktv.trace` to `JASKTV_TRACE` before `App::new` (see `android::forward_diag_env`)
/// and `android::trace_enabled` also reads the property directly; other targets read the env.
pub(crate) fn enabled() -> bool {
    #[cfg(target_os = "android")]
    { crate::android::trace_enabled() }
    #[cfg(not(target_os = "android"))]
    {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| {
            #[cfg(target_arch = "wasm32")]
            { false }
            #[cfg(not(target_arch = "wasm32"))]
            { std::env::var("JASKTV_TRACE").is_ok_and(|v| v == "1") }
        })
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Net-side counters (pool/batcher threads). Drained (reset) at each presented frame;
// the `_last` samples are loaded, not drained.

static ART_REQUESTS: AtomicU64 = AtomicU64::new(0);
static ART_APPLIED_FG: AtomicU64 = AtomicU64::new(0);
static ART_APPLIED_SPEC: AtomicU64 = AtomicU64::new(0);
static ART_REQUEUED: AtomicU64 = AtomicU64::new(0);
static PRUNE_VICTIMS: AtomicU64 = AtomicU64::new(0);
static POOL_WAIT_LAST_US: AtomicU64 = AtomicU64::new(0);
static BATCH_WAIT_LAST_US: AtomicU64 = AtomicU64::new(0);
static BATCH_APPLY_LAST_US: AtomicU64 = AtomicU64::new(0);

fn drain(counter: &AtomicU64) -> u64 { counter.swap(0, Ordering::Relaxed) }

fn micros(d: Duration) -> u64 { u64::try_from(d.as_micros()).unwrap_or(u64::MAX) }

fn span_us(a: Instant, b: Instant) -> u64 { micros(b.saturating_duration_since(a)) }

/// An image request entered `net::image_core`.
pub(crate) fn note_image_request() {
    if enabled() { ART_REQUESTS.fetch_add(1, Ordering::Relaxed); }
}

/// A batcher flush applied `n` arrivals in one class.
pub(crate) fn note_applied(foreground: bool, n: u64) {
    if !enabled() || n == 0 { return; }
    if foreground { ART_APPLIED_FG.fetch_add(n, Ordering::Relaxed); } else { ART_APPLIED_SPEC.fetch_add(n, Ordering::Relaxed); }
}

/// A batcher flush requeued `n` arrivals past its time budget.
pub(crate) fn note_requeued(n: u64) {
    if enabled() && n > 0 { ART_REQUEUED.fetch_add(n, Ordering::Relaxed); }
}

/// A pool worker's queue wait for the job it just popped.
pub(crate) fn note_pool_wait(wait: Duration) {
    if enabled() { POOL_WAIT_LAST_US.store(micros(wait), Ordering::Relaxed); }
}

/// The oldest arrival in a drained batch had waited this long in the arrival queue.
pub(crate) fn note_batch_wait(wait: Duration) {
    if enabled() { BATCH_WAIT_LAST_US.store(micros(wait), Ordering::Relaxed); }
}

/// Duration of the last batcher apply pass on the UI thread.
pub(crate) fn note_batch_apply(elapsed: Duration) {
    if enabled() { BATCH_APPLY_LAST_US.store(micros(elapsed), Ordering::Relaxed); }
}

/// `Images::prune` dropped this many handles since the last presented frame.
pub(crate) fn note_prune(victims: u64) {
    if enabled() && victims > 0 { PRUNE_VICTIMS.fetch_add(victims, Ordering::Relaxed); }
}

// ---------------------------------------------------------------------------------------------------------------
// Pure helpers (tested below).

/// FNV-1a 64-bit over `bytes` (the focus hash: identifies a focused key over time
/// without ever logging the key text itself).
pub(crate) fn fnv64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Hash of a focused key, or 0 when nothing is focused.
pub(crate) fn focus_hash(key: Option<&str>) -> u64 {
    key.map_or(0, |k| fnv64(k.as_bytes()))
}

/// Whether a Rune `FrameExecPath` wire name is a rebuild (tree commit) rather than a
/// live-only pose/paint-keep path, per the canonical names in Rune's `encoded.rs`.
pub(crate) fn is_rebuild_exec(exec: &str) -> bool {
    matches!(exec, "commit" | "double_build_shape" | "cpu_first" | "retained_retry" | "drag_resize_sync")
}

/// The waves-only detector: the client poll said something changed, focus did not
/// move, no artwork was applied, and Rune never entered the `View` stage — the frame
/// is background-wave work, not page rebuild work.
pub(crate) fn waves_only(poll_changed: bool, focus_changed: bool, art_applied: u64, view_seen: bool) -> bool {
    poll_changed && !focus_changed && art_applied == 0 && !view_seen
}

// ---------------------------------------------------------------------------------------------------------------
// The single TLS accumulator (UI thread only).

/// Stage slots tracked per frame, in emit order.
const STAGES: usize = 14;
const S_REDRAW: usize = 0;
const S_VIEW: usize = 1;
const S_COMMIT: usize = 2;
const S_LAYOUT: usize = 3;
const S_TEXT: usize = 4;
const S_PAINT: usize = 5;
const S_UPLOAD: usize = 6;
const S_ENCODE: usize = 7;
const S_POLL: usize = 8;
const S_RUNTIME: usize = 9;
const S_ACQUIRE: usize = 10;
const S_PRESENT: usize = 11;
const S_SUBMIT: usize = 12;
const S_INPUT: usize = 13;

fn stage_index(stage: rune::FrameStage) -> Option<usize> {
    use rune::FrameStage::*;
    Some(match stage {
        Redraw => S_REDRAW,
        View => S_VIEW,
        Commit => S_COMMIT,
        Layout => S_LAYOUT,
        Text => S_TEXT,
        Paint => S_PAINT,
        Upload => S_UPLOAD,
        Encode => S_ENCODE,
        Poll => S_POLL,
        Runtime => S_RUNTIME,
        Acquire => S_ACQUIRE,
        Present => S_PRESENT,
        Submit => S_SUBMIT,
        Input => S_INPUT,
        _ => return None,
    })
}

struct Acc {
    begins: [Option<Instant>; STAGES],
    stage_us: [u64; STAGES],
    view_seen: bool,
    poll_start: Option<Instant>,
    poll_us: u64,
    poll_changed: bool,
    view_us: u64,
    view_calls: u64,
    key_us: u64,
    keys: u64,
    keyup_us: u64,
    keyups: u64,
    pending_input: Option<Instant>,
    focus: u64,
    focus_emitted: u64,
    vis_bytes: u64,
    // Async samples keyed by originating frame seq: (seq, value_a, value_b).
    // Consumed by exact seq at that frame's Encoded report, emitted standalone
    // (own seq) when they arrive after it, or flushed stale at a later report.
    pending_acquire: Vec<(u64, i64, i64)>,
    pending_worker: Vec<(u64, i64, i64)>,
    pending_present: Vec<(u64, i64, i64)>,
    /// Highest `seq` whose `Encoded` report (any outcome) has been processed.
    /// An async sample at or below it has missed its frame line.
    reported_through: Option<u64>,
}

impl Acc {
    fn new() -> Acc {
        Acc {
            begins: [None; STAGES],
            stage_us: [0; STAGES],
            view_seen: false,
            poll_start: None,
            poll_us: 0,
            poll_changed: false,
            view_us: 0,
            view_calls: 0,
            key_us: 0,
            keys: 0,
            keyup_us: 0,
            keyups: 0,
            pending_input: None,
            focus: 0,
            focus_emitted: 0,
            vis_bytes: 0,
            pending_acquire: Vec::new(),
            pending_worker: Vec::new(),
            pending_present: Vec::new(),
            reported_through: None,
        }
    }

    /// Per-frame stage totals reset at every `Encoded` (any outcome); client-wrap
    /// counters instead accumulate since the last *presented* frame (below).
    fn reset_frame(&mut self) {
        self.begins = [None; STAGES];
        self.stage_us = [0; STAGES];
        self.view_seen = false;
    }

    fn reset_since_presented(&mut self) {
        self.reset_frame();
        self.poll_us = 0;
        self.poll_changed = false;
        self.view_us = 0;
        self.view_calls = 0;
        self.key_us = 0;
        self.keys = 0;
        self.keyup_us = 0;
        self.keyups = 0;
        self.pending_input = None;
        self.focus_emitted = self.focus;
    }
}

thread_local! {
    static TRACE_ACC: RefCell<Acc> = RefCell::new(Acc::new());
}

fn with_acc<R>(f: impl FnOnce(&mut Acc) -> R) -> Option<R> {
    TRACE_ACC.try_with(|c| f(&mut c.borrow_mut())).ok()
}

/// Records the currently focused key by hash (from client `poll`, which already reads
/// `tx.focused()`; the key text itself is never stored or logged).
pub(crate) fn note_focus(key: Option<&str>) {
    if !enabled() { return; }
    let hash = focus_hash(key);
    let _ = with_acc(|a| a.focus = hash);
}

/// Estimated decoded bytes of visible-owned artwork at the latest build (from `ui::view`).
pub(crate) fn note_visible_bytes(bytes: u64) {
    if !enabled() { return; }
    let _ = with_acc(|a| a.vis_bytes = bytes);
}

// ---------------------------------------------------------------------------------------------------------------
// Client wraps: poll entry/exit (poll's many returns go through `poll_inner`), key
// handler durations and the view build guard. All no-ops when disabled.

pub(crate) fn poll_begin() {
    if !enabled() { return; }
    let t = now();
    let _ = with_acc(|a| a.poll_start = Some(t));
}

pub(crate) fn poll_end(changed: bool) {
    if !enabled() { return; }
    let t = now();
    let _ = with_acc(|a| {
        if let Some(start) = a.poll_start.take() { a.poll_us = a.poll_us.saturating_add(span_us(start, t)); }
        a.poll_changed |= changed;
    });
}

/// RAII duration guard for `ui::view` builds and the key handlers. Holds no clock
/// (and touches no TLS on drop) when disabled.
pub(crate) struct Guard {
    start: Option<Instant>,
    kind: u8, // 0 view, 1 key down, 2 key up
    input: Option<Instant>,
}

impl Guard {
    pub(crate) fn view() -> Guard {
        Guard { start: enabled().then(now), kind: 0, input: None }
    }

    pub(crate) fn key(input: Option<Instant>, up: bool) -> Guard {
        Guard { start: enabled().then(now), kind: if up { 2 } else { 1 }, input: if up { None } else { input } }
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        let Some(start) = self.start else { return };
        let dur = span_us(start, now());
        let kind = self.kind;
        let input = self.input;
        let _ = with_acc(|a| {
            match kind {
                0 => { a.view_us = a.view_us.saturating_add(dur); a.view_calls += 1; }
                1 => {
                    a.key_us = a.key_us.saturating_add(dur);
                    a.keys += 1;
                    if input.is_some() { a.pending_input = input; }
                }
                _ => { a.keyup_us = a.keyup_us.saturating_add(dur); a.keyups += 1; }
            }
        });
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Rune observation hooks, registered in `start()` only when enabled.

/// `App::on_window_key`: stamps the pending input time (platform arrival when Rune
/// has one, else host receipt) for `in_us` on the next presented frame.
pub(crate) fn on_window_key(ev: &rune::WindowKeyEvent) {
    if !enabled() { return; }
    let at = ev.input_time().unwrap_or_else(|| ev.at());
    let _ = with_acc(|a| a.pending_input = Some(at));
}

fn push_pending(v: &mut Vec<(u64, i64, i64)>, entry: (u64, i64, i64)) {
    if v.len() >= 16 { v.remove(0); }
    v.push(entry);
}

/// Removes and returns the pending sample tagged `seq`, if one has arrived.
/// Exact match only: async completions (present-worker, scanout presented-time)
/// routinely land after their own frame's report, so borrowing the oldest pending
/// sample would label one frame's wait with another frame's input/commit. A miss
/// reads -1 on the frame line; the sample is emitted under its own seq instead
/// (see `queue_async` / the stale flush in `on_encoded`).
fn take_exact(v: &mut Vec<(u64, i64, i64)>, seq: u64) -> Option<(u64, i64, i64)> {
    let i = v.iter().position(|e| e.0 == seq)?;
    Some(v.remove(i))
}

/// Removes queued samples whose frame report is already past (`entry_seq < seq`,
/// the report being processed): their frame went out non-Drawn without them or
/// its report never fired. Flushed standalone under their own seq by the caller
/// rather than stranded in the bounded pending queue.
fn take_stale(v: &mut Vec<(u64, i64, i64)>, seq: u64) -> Vec<(u64, i64, i64)> {
    let mut stale = Vec::new();
    let mut i = 0;
    while i < v.len() {
        if v[i].0 < seq {
            stale.push(v.remove(i));
        } else {
            i += 1;
        }
    }
    stale
}

/// Whether an async sample tagged `seq` arrived too late for its frame line: its
/// `Encoded` report was already processed (`seq <= reported_through`), so it is
/// emitted standalone under its own seq instead of queued for a later frame.
fn arrived_late(seq: u64, reported_through: Option<u64>) -> bool {
    reported_through.is_some_and(|done| seq <= done)
}

/// One standalone async-sample line, keyed by the sample's own seq (join on `seq=`
/// with the frame line). Keys mirror the frame line's async fields.
fn async_line(kind: &str, seq: u64, a: i64, b: i64) -> String {
    match kind {
        "acquire" => format!("seq={seq} async=acquire acqwait_us={a} imgwait_us={b}"),
        "worker" => format!("seq={seq} async=worker wsubmit_us={a} wpresent_us={b}"),
        _ => format!("seq={seq} async=presented presdt_us={a} lag_us={b}"),
    }
}

/// Queues an async sample for exact consumption at its frame's `Encoded` report,
/// or returns its standalone line when that report already went out.
fn queue_async(acc: &mut Acc, kind: &str, seq: u64, a: i64, b: i64) -> Option<String> {
    if arrived_late(seq, acc.reported_through) {
        return Some(async_line(kind, seq, a, b));
    }
    let v = match kind {
        "acquire" => &mut acc.pending_acquire,
        "worker" => &mut acc.pending_worker,
        _ => &mut acc.pending_present,
    };
    push_pending(v, (seq, a, b));
    None
}

fn span_of_us(span: Option<rune::ObservationSpan>) -> i64 {
    span.map_or(-1, |s| i64::try_from(micros(s.duration)).unwrap_or(i64::MAX))
}

/// The combined `on_frame_observation_when` hook: stage boundaries, acquire/present
/// breakdowns, async worker/present samples, and the finished-frame report that
/// triggers the one-line emit for Drawn frames.
pub(crate) fn on_observation(obs: rune::FrameObservation<'_>) {
    if !enabled() { return; }
    use rune::{FrameObservation, StageBoundary};
    match obs {
        FrameObservation::Stage(ev) => {
            let Some(i) = stage_index(ev.stage()) else { return };
            let at = ev.at();
            let _ = with_acc(|a| match ev.boundary() {
                StageBoundary::Begin => {
                    a.begins[i] = Some(at);
                    if i == S_VIEW { a.view_seen = true; }
                }
                StageBoundary::End => {
                    if let Some(begin) = a.begins[i].take() { a.stage_us[i] = a.stage_us[i].saturating_add(span_us(begin, at)); }
                }
            });
        }
        FrameObservation::Acquire(t) => {
            let (seq, wait, img) = (t.seq, span_of_us(t.prev_worker_wait), span_of_us(t.image_wait));
            let line = with_acc(|a| queue_async(a, "acquire", seq, wait, img));
            if let Some(line) = line.flatten() { emit(&line); }
        }
        FrameObservation::PresentWorker(t) => {
            let (seq, submit, present) = (t.seq, span_of_us(t.submit), span_of_us(t.present));
            let line = with_acc(|a| queue_async(a, "worker", seq, submit, present));
            if let Some(line) = line.flatten() { emit(&line); }
        }
        FrameObservation::PresentedTime(t) => {
            let dt = t.present_dt_us.map_or(-1, |v| i64::from(v));
            let lag = t.target_lag_us.map_or(-1, i64::from);
            let line = with_acc(|a| queue_async(a, "presented", t.seq, dt, lag));
            if let Some(line) = line.flatten() { emit(&line); }
        }
        FrameObservation::Encoded(f) => on_encoded(f),
        _ => {}
    }
}

fn on_encoded(f: &rune::FrameEncoded) {
    // Client counters accumulate since the last presented frame, so an Unchanged or
    // Skipped report only resets the per-frame stage totals (which belong to it).
    // Its async samples have no frame line to join, so any already queued for this
    // seq (or stranded from an earlier one) go out standalone under their own seq.
    if f.outcome() != rune::FrameOutcome::Drawn {
        let seq = f.seq();
        let lines = with_acc(|a| {
            a.reported_through = Some(seq);
            a.reset_frame();
            let mut lines = Vec::new();
            if let Some((s, x, y)) = take_exact(&mut a.pending_acquire, seq) { lines.push(async_line("acquire", s, x, y)); }
            if let Some((s, x, y)) = take_exact(&mut a.pending_worker, seq) { lines.push(async_line("worker", s, x, y)); }
            if let Some((s, x, y)) = take_exact(&mut a.pending_present, seq) { lines.push(async_line("presented", s, x, y)); }
            for (s, x, y) in take_stale(&mut a.pending_acquire, seq) { lines.push(async_line("acquire", s, x, y)); }
            for (s, x, y) in take_stale(&mut a.pending_worker, seq) { lines.push(async_line("worker", s, x, y)); }
            for (s, x, y) in take_stale(&mut a.pending_present, seq) { lines.push(async_line("presented", s, x, y)); }
            lines
        });
        if let Some(lines) = lines { for line in &lines { emit(line); } }
        return;
    }
    let seq = f.seq();
    let acc = with_acc(|a| {
        // Exact seq only: an async sample that has not landed yet reads -1 here
        // (aseq/wseq/pseq = -1) and is emitted under its own seq when it does.
        let (aseq, acqwait, imgwait) = take_exact(&mut a.pending_acquire, seq)
            .map_or((-1, -1, -1), |(s, x, y)| (s as i64, x, y));
        let (wseq, wsubmit, wpresent) = take_exact(&mut a.pending_worker, seq)
            .map_or((-1, -1, -1), |(s, x, y)| (s as i64, x, y));
        let (pseq, presdt, lag) = take_exact(&mut a.pending_present, seq)
            .map_or((-1, -1, -1), |(s, x, y)| (s as i64, x, y));
        let snap = (
            a.stage_us, a.view_seen, a.poll_us, a.poll_changed, a.view_us, a.view_calls,
            a.key_us, a.keys, a.keyup_us, a.keyups, a.pending_input, a.focus, a.focus_emitted,
            a.vis_bytes, aseq, acqwait, imgwait, wseq, wsubmit, wpresent, pseq, presdt, lag,
        );
        a.reported_through = Some(seq);
        a.reset_since_presented();
        snap
    });
    let Some((stage_us, view_seen, poll_us, poll_changed, view_us, view_calls, key_us, keys,
        keyup_us, keyups, pending_input, focus, focus_emitted, vis_bytes, aseq, acqwait,
        imgwait, wseq, wsubmit, wpresent, pseq, presdt, lag)) = acc else { return };
    // Samples still queued from earlier seqs missed their frame lines (non-Drawn
    // flush above normally takes them; this is the stranded remainder). Emit
    // them standalone after the frame line, under their own seqs.
    let stale = with_acc(|a| {
        let mut lines = Vec::new();
        for (s, x, y) in take_stale(&mut a.pending_acquire, seq) { lines.push(async_line("acquire", s, x, y)); }
        for (s, x, y) in take_stale(&mut a.pending_worker, seq) { lines.push(async_line("worker", s, x, y)); }
        for (s, x, y) in take_stale(&mut a.pending_present, seq) { lines.push(async_line("presented", s, x, y)); }
        lines
    });

    let upd_us = f.update_ms().map_or(-1, |v| (v * 1000.0) as i64);
    let enc_us = f.encode_ms().map_or(-1, |v| (v * 1000.0) as i64);
    let in_us = f.input_to_frame().map_or_else(
        || pending_input.map_or(-1, |t| span_us(t, f.at()) as i64),
        |d| micros(d) as i64,
    );
    let total_us = if stage_us[S_REDRAW] > 0 {
        stage_us[S_REDRAW] as i64
    } else if upd_us >= 0 && enc_us >= 0 { upd_us + enc_us } else { -1 };
    let (nodes, memo_h, memo_m) = match f.cache_counts() {
        Some(c) => (u64::from(c.paint_hits) + u64::from(c.paint_misses), c.memo_hits, c.memo_misses),
        None => (0, 0, 0),
    };
    let (gpu_us, draws, dmg) = match f.gpu_stats() {
        Some(g) => (g.gpu_us.map_or(-1, i64::from), i64::from(g.draw_calls), i64::from(g.damage_pct)),
        None => (-1, -1, -1),
    };
    let exec = f.exec_path().as_str();
    let focus_changed = focus != focus_emitted;
    let art_fg = drain(&ART_APPLIED_FG);
    let art_spec = drain(&ART_APPLIED_SPEC);
    let waves = waves_only(poll_changed, focus_changed, art_fg + art_spec, view_seen);
    let line = format!(
        "seq={seq} exec={exec} pacing={} upd_us={upd_us} enc_us={enc_us} in_us={in_us} total_us={total_us} \
         redraw_us={} viewstage_us={} commit_us={} layout_us={} text_us={} paint_us={} upload_us={} encode_us={} \
         pollstage_us={} runtime_us={} acqstage_us={} presentstage_us={} submit_us={} inputstage_us={} \
         aseq={aseq} acqwait_us={acqwait} imgwait_us={imgwait} wseq={wseq} wsubmit_us={wsubmit} wpresent_us={wpresent} pseq={pseq} presdt_us={presdt} lag_us={lag} \
         poll_us={poll_us} pollchg={} view_us={view_us} builds={view_calls} nodes={nodes} memo_h={memo_h} memo_m={memo_m} \
         rebuild={} vseen={} waves={} key_us={key_us} keys={keys} keyup_us={keyup_us} keyups={keyups} \
         focus={focus:016x} fchg={} vis_bytes={vis_bytes} \
         art_req={} art_fg={} art_spec={} requeue={} prune={} poolq_us={} batchq_us={} appl_us={} \
         gpu_us={gpu_us} draws={draws} dmg={dmg}",
        f.pacing_code().as_str(),
        stage_us[S_REDRAW], stage_us[S_VIEW], stage_us[S_COMMIT], stage_us[S_LAYOUT], stage_us[S_TEXT],
        stage_us[S_PAINT], stage_us[S_UPLOAD], stage_us[S_ENCODE], stage_us[S_POLL], stage_us[S_RUNTIME],
        stage_us[S_ACQUIRE], stage_us[S_PRESENT], stage_us[S_SUBMIT], stage_us[S_INPUT],
        poll_changed as u8,
        is_rebuild_exec(exec) as u8,
        view_seen as u8,
        waves as u8,
        focus_changed as u8,
        drain(&ART_REQUESTS),
        art_fg,
        art_spec,
        drain(&ART_REQUEUED),
        drain(&PRUNE_VICTIMS),
        POOL_WAIT_LAST_US.load(Ordering::Relaxed),
        BATCH_WAIT_LAST_US.load(Ordering::Relaxed),
        BATCH_APPLY_LAST_US.load(Ordering::Relaxed),
    );
    emit(&line);
    if let Some(lines) = stale { for l in &lines { emit(l); } }
}

fn emit(line: &str) {
    #[cfg(target_os = "android")]
    crate::android::trace_log(line);
    #[cfg(not(target_os = "android"))]
    eprintln!("jasktv-trace: {line}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv64_known_vectors() {
        // FNV-1a 64 offset basis for the empty input; the well-known vector for "a".
        assert_eq!(fnv64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv64(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_ne!(fnv64(b"nav-home"), fnv64(b"nav-live"));
        assert_eq!(focus_hash(None), 0);
        assert_eq!(focus_hash(Some("nav-home")), fnv64(b"nav-home"));
    }

    #[test]
    fn waves_only_truth_table() {
        assert!(waves_only(true, false, 0, false));
        assert!(!waves_only(false, false, 0, false)); // poll did not change
        assert!(!waves_only(true, true, 0, false)); // focus moved
        assert!(!waves_only(true, false, 1, false)); // artwork applied
        assert!(!waves_only(true, false, 0, true)); // View stage ran
    }

    #[test]
    fn rebuild_exec_names() {
        assert!(is_rebuild_exec("commit"));
        assert!(is_rebuild_exec("double_build_shape"));
        assert!(is_rebuild_exec("cpu_first"));
        assert!(!is_rebuild_exec("pose_only"));
        assert!(!is_rebuild_exec("loop_only"));
        assert!(!is_rebuild_exec("quiet_unchanged"));
        assert!(!is_rebuild_exec("unknown"));
    }

    #[test]
    fn stage_index_covers_tracked_stages() {
        use rune::FrameStage::*;
        for s in [Redraw, View, Commit, Layout, Text, Paint, Upload, Encode, Poll, Runtime, Acquire, Present, Submit, Input] {
            assert!(stage_index(s).is_some(), "{s:?}");
        }
        assert_eq!(stage_index(View), Some(S_VIEW));
        assert_eq!(stage_index(Commit), Some(S_COMMIT));
    }

    #[test]
    fn take_exact_never_substitutes_another_frame() {
        let mut v = vec![(7u64, 70i64, 71i64), (9, 90, 91)];
        // Frame 8 has no sample: nothing is borrowed from 7 or 9.
        assert_eq!(take_exact(&mut v, 8), None);
        assert_eq!(v.len(), 2);
        assert_eq!(take_exact(&mut v, 7), Some((7, 70, 71)));
        assert_eq!(take_exact(&mut v, 7), None); // consumed once
        assert_eq!(take_exact(&mut v, 9), Some((9, 90, 91)));
        assert!(v.is_empty());
    }

    #[test]
    fn take_stale_only_takes_past_frames() {
        let mut v = vec![(3u64, 1i64, 2i64), (5, 3, 4), (8, 5, 6)];
        assert_eq!(take_stale(&mut v, 5), vec![(3, 1, 2)]);
        assert_eq!(v, vec![(5, 3, 4), (8, 5, 6)]);
        assert!(take_stale(&mut v, 5).is_empty()); // == seq is not stale
    }

    #[test]
    fn arrived_late_after_report_only() {
        assert!(!arrived_late(10, None));
        assert!(!arrived_late(10, Some(9)));
        assert!(arrived_late(10, Some(10)));
        assert!(arrived_late(9, Some(10)));
    }

    #[test]
    fn async_line_carries_its_own_seq() {
        assert_eq!(async_line("acquire", 104, 12, 34), "seq=104 async=acquire acqwait_us=12 imgwait_us=34");
        assert_eq!(async_line("worker", 104, 56, 78), "seq=104 async=worker wsubmit_us=56 wpresent_us=78");
        assert_eq!(async_line("presented", 104, 90, 11), "seq=104 async=presented presdt_us=90 lag_us=11");
    }

    #[test]
    fn late_sample_is_standalone_not_queued() {
        let mut a = Acc::new();
        a.reported_through = Some(10);
        // Seq 11 has not reported yet: queued for exact consumption at its line.
        assert_eq!(queue_async(&mut a, "worker", 11, 1, 2), None);
        assert_eq!(a.pending_worker.len(), 1);
        // Seq 10 already reported: standalone line under its own seq, not queued.
        assert_eq!(
            queue_async(&mut a, "worker", 10, 3, 4).as_deref(),
            Some("seq=10 async=worker wsubmit_us=3 wpresent_us=4")
        );
        assert_eq!(a.pending_worker.len(), 1);
    }
}
