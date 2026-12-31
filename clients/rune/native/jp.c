// jaskTV's video engine for the Rune client on Windows: FFmpeg reads the file straight from its URL,
// decodes the picture and the sound to 48 kHz stereo float. The picture takes the fastest path the GPU and FFmpeg
// allow, chosen per file in pick_format: D3D11VA into the app's D3D11 device (no copies), else NVIDIA's NVDEC (the
// only one of FFmpeg's Windows decoders that takes 12-bit HEVC and VP9; its pictures are copied on the GPU into a
// texture of ours, gpu_picture, else back to memory), else FFmpeg's software decoders on every core. Pictures in
// memory reach Rust as plain 4:2:0 planes (jp_copy_planes). The
// app keeps the clock, shows the pictures and plays the sound. One thread here reads packets ahead into two bounded
// queues; the app's video and audio threads pull decoded frames. A seek bumps a serial: queued packets and decoder
// state from before it are dropped. The first decoded keyframe anchors playback.
//
// Built by build.rs against FFmpeg's headers (FFMPEG_DIR). No Rune types: plain C structs across the boundary.

#define COBJMACROS
#include <windows.h>
#include <d3d11.h>
#include <stdint.h>
#include <string.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>
#include <math.h>
#include <libavformat/avformat.h>
#include <libavcodec/avcodec.h>
#include <libavutil/hwcontext.h>
#include <libavutil/hwcontext_d3d11va.h>
#include <libavutil/pixdesc.h>
#include <libavutil/log.h>
#include <libavutil/mastering_display_metadata.h>
#include <libswresample/swresample.h>
#if defined(__SSE2__) || defined(_M_X64) || defined(_M_AMD64)
#include <emmintrin.h>
#define JP_SSE2 1
#endif
#include <libavfilter/avfilter.h>
#include <libavfilter/buffersrc.h>
#include <libavfilter/buffersink.h>

typedef struct JpInfo {
    double duration;
    int width, height;
    int transfer, primaries, matrix, full_range;
    int audio_stream;
    long long bit_rate;
    char vcodec[32];
} JpInfo;

typedef struct JpVideo {
    void *texture;
    int slice, width, height, serial;
    double pts;
    void *frame;
    // The picture's own colour tags (FFmpeg's AVCOL_* numbers; the stream's when the frame has none) and HDR
    // content peak in cd/m² (MaxCLL, else the mastering display's peak; 0 unknown).
    int transfer, primaries, matrix, full_range;
    float peak_nits;
    // 0: `texture`/`slice` is a D3D11 picture. 1: a picture in memory or on NVDEC; jp_copy_planes writes it out as
    // NV12 (`wide` 0) or as P010's layout (`wide` 1: 16-bit samples, high bits; 10- and 12-bit alike).
    int kind, wide;
    // Width of one pixel over its height: not 1 on DVDs and some broadcasts, whose pictures are stored squeezed.
    float pixel_ratio;
} JpVideo;

typedef struct JpTrack {
    int index, kind, channels, is_default;  // kind: 0 video, 1 audio, 2 subtitle
    int original, forced, subtitle;  // subtitle: 1 text, 2 pictures, 0 one that can't be read
    char codec[32], lang[16], title[96];
} JpTrack;

typedef struct Node { AVPacket *pkt; struct Node *next; } Node;
typedef struct Queue { Node *head, *tail; int count; int64_t bytes; int eof; } Queue;

#define MAX_CUES 512
// How much is kept unless jp_set_memory says otherwise.
#define AHEAD_BYTES (192LL << 20)
#define AHEAD_SECONDS 60.0
#define BACK_BYTES (256LL << 20)
#define BACK_SECONDS 180.0
#define SUBTITLE_BYTES (16LL << 20)
#define SUBTITLE_PACKETS 8192
// One ASS event, as FFmpeg makes of every kind of text. subs.rs reads what is in it.
typedef struct Cue {
    double start, end;
    char text[2048];
} Cue;

// A subtitle that is a picture. None (`count` 0) is the word to take the last one away.
#define MAX_PICTURES 96
#define PICTURE_PARTS 4
typedef struct JpPicture {
    int id, wide, tall, count;  // the size of the picture its places are for
    int x[PICTURE_PARTS], y[PICTURE_PARTS], w[PICTURE_PARTS], h[PICTURE_PARTS];
} JpPicture;
typedef struct Picture {
    double start, end;
    JpPicture at;
    uint8_t *data[PICTURE_PARTS];  // 256 colours, then a byte a pixel
} Picture;

// A bounded, persistent cache is owned by Rust. These callbacks are used only by the opening/demux thread.
#define CACHE_BLOCK (512 * 1024)
typedef struct CacheHooks {
    void *context;
    int (*configure)(void *, int64_t, const uint8_t *, int);
    int (*lookup)(void *, int64_t, uint8_t *, int);
    void (*store)(void *, int64_t, const uint8_t *, int, int64_t, int64_t);
    int (*has)(void *, int64_t);
    int (*can_prefetch)(void *, int64_t, int64_t, int64_t);
    int64_t (*bytes)(void *);
    // The file over one connection (remote.rs): see CacheHooks in disk_cache.rs.
    int (*remote_open)(void *, const char *);
    int64_t (*remote_head)(void *);
    int (*remote_read)(void *, int64_t, uint8_t *, int);
} CacheHooks;
typedef struct CacheIO CacheIO;

typedef struct Jp {
    AVFormatContext *ic;
    CacheIO *cache;
    volatile LONG paused;
    volatile LONG64 network_bytes, cached_bytes;
    // Only the demux thread touches ic once started. Track changes use immutable copies.
    AVCodecParameters **audio_params;
    AVRational *time_bases;
    unsigned stream_count;
    int vi, ai;
    AVCodecContext *vdec, *adec;
    AVBufferRef *hwdev;
    SwrContext *swr;
    AVFrame *vframe, *aframe;
    float *abuf;
    int abuf_cap;
    // Fingerprint tap: every decoded audio frame (pre-tempo) also lands here downmixed to 8 kHz mono
    // s16 in a ring, so Rust can fingerprint the intro/credits from audio already decoded for playback
    // (no second stream). tap_gen bumps on seek/track change; segments restart there.
    int tap_enabled; // configured before jp_start; live channels do not use fingerprints
    SwrContext *tap_swr;
    short *tap_out;
    int tap_out_cap;
    short *tap;
    unsigned long long tap_total;
    unsigned tap_gen;
    double tap_pts;
    SRWLOCK tap_lock;
    // Second tap at 32 kHz mono s16 (the embedding model's frontend rate), same generation & lock as tap.
    SwrContext *tap32_swr;
    short *tap32_out;
    int tap32_out_cap;
    short *tap32;
    unsigned long long tap32_total;
    // Playback speed in thousandths (set from the UI thread); the audio worker's atempo graph runs at tempo_milli,
    // and only while that isn't 1000.
    volatile LONG speed_milli;
    // Read-ahead, for the stats and the seek bar: bytes read from the source, and the latest video time read.
    volatile LONG64 bytes_read;
    double read_to;
    // Baseline for the measured average bitrate the disk-prefetch budget derives from (demux
    // thread only; -1 until the first packet after an open/seek rebases it).
    double avg_base_time;
    int64_t avg_base_bytes;
    int tempo_milli;
    AVFilterGraph *tgraph;
    AVFilterContext *tsrc, *tsink;
    AVFrame *tframe;
    float *tbuf;
    int tbuf_cap;
    SRWLOCK lock;
    CONDITION_VARIABLE moved;
    Queue vq, aq;
    // Recently consumed video/audio packets retain their demux order for short rewinds.
    Queue video_history, audio_history;
    // Packets of all the subtitles that can be read, so selecting one never waits for the read-ahead to drain.
    Queue subtitle_packets;
    int selected_subtitle;
    unsigned subtitle_generation, cue_count, cue_next;
    Cue cues[MAX_CUES];
    Picture pictures[MAX_PICTURES];
    unsigned picture_count, picture_next;
    int picture_id;
    HANDLE thread;
    volatile LONG quit;
    int serial, seek_req, selected_audio, forward;
    // The read packets held, ahead and behind (jp_set_memory). Little of either when the film itself is in memory.
    int64_t ahead_bytes, back_bytes;
    double ahead_seconds;
    // A live stream goes on arriving while its viewer has gone back in it, and what has passed can't be asked for again:
    // both share one amount of memory, and it is moved about in only by what is held.
    int live;
    double seek_to;
    int vserial, aserial, failed;
    // `failed` is only that reading stopped, which a later read may undo.
    int read_failed;
    int black_watch, black_seen, black_missed; ULONGLONG black_at; volatile LONG black;
    double start;
    // The picture decoder. vpar/vtb rebuild it in software. Until it gives its first picture (`decided`), the
    // packets sent to it are kept in `replay`, so a switch to software (want_sw, set by pick_format) starts the
    // new decoder from the same keyframe; `redo` holds those packets until they are sent again.
    ID3D11Device *d3d;
    AVCodecParameters *vpar;
    AVRational vtb;
    AVBufferRef *cuda;
    int cuda_tried, want_sw, is_sw, decided;
    Queue replay, redo;
    // How pictures are being decoded, for the stats: 0 not yet, 1 D3D11VA, 2 NVDEC, 3 software on `threads` threads.
    volatile LONG path, threads;
    // Behind: the player is dropping late pictures, so the decoder skips the ones nothing refers to. The presenting
    // thread sets it; skipping (what the decoder was last told) belongs to the decoding thread.
    volatile LONG behind;
    int skipping;
    // winmm, holding Windows' timer at 1 ms while the player is open (timeBeginPeriod).
    HMODULE winmm;
    // NVDEC pictures copied on the GPU into D3D11 textures (see gpu_picture); NULL until the first one.
    struct Gpu *gpu;
} Jp;

struct CacheIO {
    Jp *j;
    CacheHooks hooks;
    AVIOContext *source, *io;
    char *source_url;
    AVDictionary *source_options;
    AVIOInterruptCB original_interrupt;
    int speculative, interrupted;
    // Going to a place in the film, and a read for it was refused: see seek_keyframe.
    int seeking, broke;
    // `source` reads through hooks.remote_read: jumping keeps the connection, and closing `source` does too.
    int remote;
    int64_t remote_at, remote_size;
    int64_t position, size, block, prefetch_block;
    int length, enabled;
    // Fetch budget (see fetch_gate): tokens refill at FETCH_RATE_BYTES/s up to the burst cap.
    int64_t fetch_tokens;
    ULONGLONG fetch_last_ms;
    uint8_t *scratch;
    // Contiguous cached run containing the last served block: [run_start, ahead_block), maintained on
    // the demux thread (the cache map is only touched there); ahead_end is its byte end for jp_stats.
    // The run is only ever extended at ahead_block, never rescanned from the served block.
    int64_t run_start, ahead_block;
    volatile LONG64 ahead_end;
};

// The fingerprint tap (see Jp): a ring of the last ~16 minutes at 8 kHz mono, written by the audio
// worker in jp_next_audio, read from Rust under tap_lock.
#define TAP_CAP 8000000
#define TAP_RATE 8000

static void tap_reset(Jp *j) {
    AcquireSRWLockExclusive(&j->tap_lock);
    j->tap_total = 0;
    j->tap32_total = 0;
    j->tap_pts = -1.0;
    j->tap_gen++;
    ReleaseSRWLockExclusive(&j->tap_lock);
}

static void tap_append(Jp *j, const short *src, int n, double t) {
    // Allocate outside the lock: only this thread (the audio worker) ever writes
    // `tap`, and readers dereference it under tap_lock, so publishing under the
    // lock below is enough. The 16 MB malloc must not stall a tap read.
    if (!j->tap) {
        short *buf = av_malloc((size_t)TAP_CAP * sizeof(short));
        if (!buf) return;
        AcquireSRWLockExclusive(&j->tap_lock);
        if (j->tap) av_free(buf);
        else {
            j->tap = buf;
            if (getenv("JASKTV_PLAYLOG")) fprintf(stderr, "jasktv tap ring allocated %llu bytes (8 kHz)\n", (unsigned long long)TAP_CAP * sizeof(short));
        }
    } else {
        AcquireSRWLockExclusive(&j->tap_lock);
    }
    if (j->tap_pts < 0.0 && t >= 0.0) j->tap_pts = t;
    // More than the ring holds (a sound track that claims a tiny sample rate): only the end of it stays.
    if (n > TAP_CAP) { j->tap_total += (unsigned long long)(n - TAP_CAP); src += n - TAP_CAP; n = TAP_CAP; }
    int pos = (int)(j->tap_total % TAP_CAP);
    int first = TAP_CAP - pos < n ? TAP_CAP - pos : n;
    memcpy(j->tap + pos, src, (size_t)first * sizeof(short));
    if (n > first) memcpy(j->tap, src + first, (size_t)(n - first) * sizeof(short));
    j->tap_total += (unsigned long long)n;
    ReleaseSRWLockExclusive(&j->tap_lock);
}

// Resamples the frame just converted for output into the tap (still valid: before av_frame_unref).
static void tap_frame(Jp *j, double t) {
    if (!j->tap_swr) {
        AVChannelLayout mono;
        av_channel_layout_default(&mono, 1);
        swr_alloc_set_opts2(&j->tap_swr, &mono, AV_SAMPLE_FMT_S16, TAP_RATE, &j->aframe->ch_layout, (enum AVSampleFormat)j->aframe->format, j->aframe->sample_rate, 0, NULL);
        if (!j->tap_swr || swr_init(j->tap_swr) < 0) { if (j->tap_swr) swr_free(&j->tap_swr); return; }
    }
    int cap = swr_get_out_samples(j->tap_swr, j->aframe->nb_samples) + 32;
    if (cap <= 0) return;
    if (cap > j->tap_out_cap) {
        short *buf = av_malloc((size_t)cap * sizeof(short));
        if (!buf) return;
        av_free(j->tap_out);
        j->tap_out = buf;
        j->tap_out_cap = cap;
    }
    uint8_t *outp[1] = { (uint8_t *)j->tap_out };
    int n = swr_convert(j->tap_swr, outp, cap, (const uint8_t **)j->aframe->extended_data, j->aframe->nb_samples);
    if (n > 0) tap_append(j, j->tap_out, n, t);
}

// The 32 kHz tap's ring (last ~250 s), same discipline as the 8 kHz tap.
#define TAP32_CAP 8000000

static void tap32_append(Jp *j, const short *src, int n, double t) {
    // Allocate outside the lock, as in tap_append.
    if (!j->tap32) {
        short *buf = av_malloc((size_t)TAP32_CAP * sizeof(short));
        if (!buf) return;
        AcquireSRWLockExclusive(&j->tap_lock);
        if (j->tap32) av_free(buf);
        else {
            j->tap32 = buf;
            if (getenv("JASKTV_PLAYLOG")) fprintf(stderr, "jasktv tap32 ring allocated %llu bytes (32 kHz)\n", (unsigned long long)TAP32_CAP * sizeof(short));
        }
    } else {
        AcquireSRWLockExclusive(&j->tap_lock);
    }
    if (j->tap_pts < 0.0 && t >= 0.0) j->tap_pts = t;
    if (n > TAP32_CAP) { j->tap32_total += (unsigned long long)(n - TAP32_CAP); src += n - TAP32_CAP; n = TAP32_CAP; } // as in tap_append
    int pos = (int)(j->tap32_total % TAP32_CAP);
    int first = TAP32_CAP - pos < n ? TAP32_CAP - pos : n;
    memcpy(j->tap32 + pos, src, (size_t)first * sizeof(short));
    if (n > first) memcpy(j->tap32, src + first, (size_t)(n - first) * sizeof(short));
    j->tap32_total += (unsigned long long)n;
    ReleaseSRWLockExclusive(&j->tap_lock);
}

static void tap32_frame(Jp *j, double t) {
    if (!j->tap32_swr) {
        AVChannelLayout mono;
        av_channel_layout_default(&mono, 1);
        swr_alloc_set_opts2(&j->tap32_swr, &mono, AV_SAMPLE_FMT_S16, 32000, &j->aframe->ch_layout, (enum AVSampleFormat)j->aframe->format, j->aframe->sample_rate, 0, NULL);
        if (!j->tap32_swr || swr_init(j->tap32_swr) < 0) { if (j->tap32_swr) swr_free(&j->tap32_swr); return; }
    }
    int cap = swr_get_out_samples(j->tap32_swr, j->aframe->nb_samples) + 32;
    if (cap <= 0) return;
    if (cap > j->tap32_out_cap) {
        short *buf = av_malloc((size_t)cap * sizeof(short));
        if (!buf) return;
        av_free(j->tap32_out);
        j->tap32_out = buf;
        j->tap32_out_cap = cap;
    }
    uint8_t *outp[1] = { (uint8_t *)j->tap32_out };
    int n = swr_convert(j->tap32_swr, outp, cap, (const uint8_t **)j->aframe->extended_data, j->aframe->nb_samples);
    if (n > 0) tap32_append(j, j->tap32_out, n, t);
}

// Extend the contiguous cached run from ahead_block, publishing its byte end for jp_stats.
// Demux thread only (the cache map is touched only there).
static void cache_extend_run(CacheIO *c) {
    int64_t blocks = (c->size + CACHE_BLOCK - 1) / CACHE_BLOCK;
    if (c->ahead_block < c->run_start) c->ahead_block = c->run_start;
    while (c->ahead_block < blocks && c->hooks.has(c->hooks.context, c->ahead_block)) c->ahead_block++;
    int64_t end = c->ahead_block * (int64_t)CACHE_BLOCK;
    if (end > c->size) end = c->size;
    InterlockedExchange64(&c->ahead_end, end);
}

// Disk-prefetch budget: the RAM packet queues (demand fills) run unthrottled, so the in-memory
// buffer fills as fast as the source gives; only ahead-of-playback disk fetching is rationed, to
// 2x the stream's measured average bitrate (demuxed bytes per media second over a rolling
// ~2-minute window, with a 1 MiB/s floor while unknown), playing or paused: while playing the
// runway builds at ~1x bitrate net (a useful disk buffer within minutes); while paused the
// remaining file fills at twice realtime instead of hammering the link. Once the runway target
// is reached prefetch stops, so steady-state download tracks the bitrate itself. The disk
// runway therefore builds up steadily instead of
// hammering the connection at whatever speed the provider will give, while playback itself is
// never budget-starved. Demux thread only (like the cache map), so the bucket needs no lock.
#define FETCH_BURST_BYTES (4LL << 20)
static int64_t prefetch_rate(Jp *j) {
    int64_t now_bytes = j->bytes_read;
    double now_t = j->read_to;
    if (j->avg_base_time < 0) {
        if (now_t <= 0) return 1LL << 20;
        j->avg_base_time = now_t;
        j->avg_base_bytes = now_bytes;
        return 1LL << 20;
    }
    double dt = now_t - j->avg_base_time;
    if (dt > 120.0) {
        j->avg_base_time = now_t;
        j->avg_base_bytes = now_bytes;
        return 1LL << 20;
    }
    if (dt < 5.0) return 1LL << 20;
    int64_t rate = (int64_t)((double)(now_bytes - j->avg_base_bytes) / dt * 2.0);
    if (rate < (1LL << 20)) rate = 1LL << 20;
    return rate;
}
static int fetch_gate(CacheIO *c, int64_t bytes) {
    ULONGLONG now = GetTickCount64();
    ULONGLONG dt = now - c->fetch_last_ms;
    if (dt > 1000) dt = 1000;
    c->fetch_last_ms = now;
    c->fetch_tokens += (int64_t)dt * prefetch_rate(c->j) / 1000;
    if (c->fetch_tokens > FETCH_BURST_BYTES) c->fetch_tokens = FETCH_BURST_BYTES;
    if (c->fetch_tokens < bytes) return 0;
    c->fetch_tokens -= bytes;
    return 1;
}

// FFmpeg can block inside an HTTP read or range seek. Interrupt only speculative
// I/O when a demand seek arrives; reopen the source lazily if a later cache miss needs it.
static int cache_interrupt(void *opaque) {
    CacheIO *c = opaque;
    if (c->original_interrupt.callback && c->original_interrupt.callback(c->original_interrupt.opaque)) return 1;
    if (!c->speculative) return 0;
    AcquireSRWLockShared(&c->j->lock);
    int cancelled = c->j->seek_req || c->j->quit;
    ReleaseSRWLockShared(&c->j->lock);
    if (cancelled) c->interrupted = 1;
    return cancelled;
}

static int remote_read(void *opaque, uint8_t *buf, int size) {
    CacheIO *c = opaque;
    for (;;) {
        if (cache_interrupt(c)) return AVERROR_EXIT;
        int n = c->hooks.remote_read(c->hooks.context, c->remote_at, buf, size);
        if (n > 0) { c->remote_at += n; return n; }
        if (n == -1) return AVERROR_EOF;
        if (n < 0) return AVERROR(EIO);
    }
}

static int64_t remote_seek(void *opaque, int64_t offset, int whence) {
    CacheIO *c = opaque;
    whence &= ~AVSEEK_FORCE;
    if (whence == AVSEEK_SIZE) return c->remote_size;
    if (whence == SEEK_CUR) offset += c->remote_at;
    else if (whence == SEEK_END) offset += c->remote_size;
    else if (whence != SEEK_SET) return AVERROR(EINVAL);
    if (offset < 0) return AVERROR(EINVAL);
    return c->remote_at = offset;
}

static void source_close(CacheIO *c) {
    if (c->remote && c->source) { av_freep(&c->source->buffer); avio_context_free(&c->source); }
    else avio_closep(&c->source);
}

static int source_remote(CacheIO *c) {
    uint8_t *buffer = av_malloc(64 * 1024);
    if (!buffer) return AVERROR(ENOMEM);
    c->remote_at = 0;
    c->source = avio_alloc_context(buffer, 64 * 1024, 0, c, remote_read, NULL, remote_seek);
    if (!c->source) { av_free(buffer); return AVERROR(ENOMEM); }
    c->source->seekable = AVIO_SEEKABLE_NORMAL;
    return 0;
}

// Finds the file over the one connection; 1 if it can be read so, 0 to go the ordinary way.
static int remote_find(CacheIO *c, const char *url) {
    if (!c->hooks.remote_open || getenv("JASKTV_NO_REMOTE") || !c->hooks.remote_open(c->hooks.context, url)) return 0;
    while (!cache_interrupt(c)) {
        int64_t size = c->hooks.remote_head(c->hooks.context);
        if (size < 0) return 0;
        if (size > 0) { c->remote_size = size; c->remote = 1; return 1; }
    }
    return AVERROR_EXIT;
}

static int cache_reopen(CacheIO *c) {
    if (c->source && !c->interrupted) return 0;
    source_close(c);
    c->interrupted = 0;
    if (c->remote) return source_remote(c);
    AVDictionary *options = NULL;
    av_dict_copy(&options, c->source_options, 0);
    AVIOInterruptCB interrupt = { cache_interrupt, c };
    int error = avio_open2(&c->source, c->source_url, AVIO_FLAG_READ, &interrupt, &options);
    av_dict_free(&options);
    return error;
}

// Read one source block, using the existing HTTP connection whenever its position already matches.
static int cache_fetch(CacheIO *c, int64_t block, int64_t prefetch_end) {
    int64_t offset = block * (int64_t)CACHE_BLOCK;
    if (offset >= c->size) return AVERROR_EOF;
    int want = (int)((c->size - offset < CACHE_BLOCK) ? c->size - offset : CACHE_BLOCK);
    // Disk prefetch is budgeted; demand fills (playback, seeks, probing) are not: the RAM queues
    // fill ahead as fast as the source gives, the disk runway beyond them builds up slowly.
    if (prefetch_end >= 0 && !fetch_gate(c, want)) return AVERROR(EAGAIN);
    if (cache_reopen(c) < 0) return AVERROR(EIO);
    if (avio_tell(c->source) != offset && avio_seek(c->source, offset, SEEK_SET) != offset)
        return AVERROR(EIO);
    // Any read overwrites the scratch block. A failed or cancelled read must not
    // leave its old block number pointing at the partially replaced bytes.
    c->block = -1;
    c->length = 0;
    int n = 0;
    if (prefetch_end >= 0) {
        // Demand seeks take precedence between speculative reads. Keep the same
        // HTTP connection and never publish a partially cancelled cache block.
        while (n < want) {
            AcquireSRWLockShared(&c->j->lock);
            int cancelled = c->j->seek_req || c->j->quit;
            ReleaseSRWLockShared(&c->j->lock);
            if (cancelled) return AVERROR(EAGAIN);
            int chunk = want - n < 64 * 1024 ? want - n : 64 * 1024;
            int got = avio_read(c->source, c->scratch + n, chunk);
            if (got <= 0) {
                if (n == 0) return got ? got : AVERROR_EOF;
                break;
            }
            n += got;
            InterlockedAdd64(&c->j->network_bytes, got);
        }
        AcquireSRWLockShared(&c->j->lock);
        int cancelled = c->j->seek_req || c->j->quit;
        ReleaseSRWLockShared(&c->j->lock);
        if (cancelled) return AVERROR(EAGAIN);
    } else {
        n = avio_read(c->source, c->scratch, want);
        if (n <= 0) return n ? n : AVERROR_EOF;
        InterlockedAdd64(&c->j->network_bytes, n);
    }
    c->block = block;
    c->length = n;
    if (n == want) {
        int64_t before = c->hooks.bytes(c->hooks.context);
        c->hooks.store(c->hooks.context, block, c->scratch, n,
            prefetch_end >= 0 ? c->position / CACHE_BLOCK : -1, prefetch_end);
        int64_t after = c->hooks.bytes(c->hooks.context);
        InterlockedExchange64(&c->j->cached_bytes, after);
        if (after < before) {
            // Rolling eviction can invalidate the previously published contiguous run.
            c->run_start = c->ahead_block = c->position / CACHE_BLOCK;
            cache_extend_run(c);
        }
        // A fetched block that continues the run extends the published runway at once, so
        // prefetching (which never passes through cache_read) still moves it.
        if (block == c->ahead_block) cache_extend_run(c);
    }
    return n;
}

static int cache_give(void *opaque, uint8_t *buf, int size) {
    CacheIO *c = opaque;
    if (!c->enabled) {
        int n = avio_read(c->source, buf, size);
        if (n > 0) { c->position += n; InterlockedAdd64(&c->j->network_bytes, n); }
        return n ? n : AVERROR_EOF;
    }
    if (c->position >= c->size) return AVERROR_EOF;
    int64_t block = c->position / CACHE_BLOCK;
    int skip = (int)(c->position % CACHE_BLOCK);
    if (c->block != block || skip >= c->length) {
        int n = c->hooks.lookup(c->hooks.context, block, c->scratch, CACHE_BLOCK);
        if (n > 0) { c->block = block; c->length = n; }
        else if ((n = cache_fetch(c, block, -1)) < 0) return n;
        if (skip >= c->length) return AVERROR(EIO);
        // A block inside the known run needs no rescan: the run's end is already published, and
        // rescanning from each new block reset it every block (O(run) has() calls per block).
        // Only a block outside the run (a seek, or past its end) restarts the scan, from itself.
        if (block < c->run_start || block >= c->ahead_block) {
            c->run_start = block;
            c->ahead_block = block;
            cache_extend_run(c);
        }
    }
    int n = c->length - skip;
    if (n > size) n = size;
    memcpy(buf, c->scratch + skip, n);
    c->position += n;
    return n;
}

static int cache_read(void *opaque, uint8_t *buf, int size) {
    CacheIO *c = opaque;
    if (c->seeking && c->broke) return AVERROR(EIO);
    int n = cache_give(opaque, buf, size);
    if (n < 0 && n != AVERROR_EOF && n != AVERROR_EXIT && n != AVERROR(EAGAIN)) c->broke = 1;
    return n;
}

static int64_t cache_seek(void *opaque, int64_t offset, int whence) {
    CacheIO *c = opaque;
    if (whence == AVSEEK_SIZE) return c->size;
    whence &= ~AVSEEK_FORCE;
    if (!c->enabled) {
        int64_t at = avio_seek(c->source, offset, whence);
        if (at >= 0) c->position = at;
        return at;
    }
    if (whence == SEEK_CUR) offset += c->position;
    else if (whence == SEEK_END) offset += c->size;
    else if (whence != SEEK_SET) return AVERROR(EINVAL);
    if (offset < 0) return AVERROR(EINVAL);
    c->position = offset;
    c->prefetch_block = offset / CACHE_BLOCK;
    // The old run says nothing about the seek target: drop it until the next read rescans from
    // there, so jp_stats cannot report the previous position's runway against the new one.
    c->run_start = c->ahead_block = offset / CACHE_BLOCK;
    int64_t end = c->ahead_block * (int64_t)CACHE_BLOCK;
    InterlockedExchange64(&c->ahead_end, end > c->size ? c->size : end);
    return offset;
}

static void cache_close(CacheIO *c) {
    if (!c) return;
    if (c->io) { av_freep(&c->io->buffer); avio_context_free(&c->io); }
    source_close(c);
    av_free(c->source_url);
    av_dict_free(&c->source_options);
    av_free(c->scratch);
    free(c);
}

static int cache_open(Jp *j, const char *url, AVDictionary **options, const CacheHooks *hooks) {
    CacheIO *c = calloc(1, sizeof(*c));
    if (!c) return AVERROR(ENOMEM);
    c->j = j;
    c->hooks = *hooks;
    c->block = -1;
    c->size = -1;
    c->fetch_tokens = FETCH_BURST_BYTES;
    c->fetch_last_ms = GetTickCount64();
    c->source_url = av_strdup(url);
    if (!c->source_url || av_dict_copy(&c->source_options, *options, 0) < 0) {
        cache_close(c); return AVERROR(ENOMEM);
    }
    c->original_interrupt = j->ic->interrupt_callback;
    AVIOInterruptCB interrupt = { cache_interrupt, c };
    int error = remote_find(c, url);
    if (error > 0) error = source_remote(c);
    else if (error == 0) error = avio_open2(&c->source, url, AVIO_FLAG_READ, &interrupt, options);
    if (error < 0) { cache_close(c); return error; }
    if (c->source->seekable & AVIO_SEEKABLE_NORMAL) {
        c->size = avio_size(c->source);
        if (c->size > 0) {
            c->scratch = av_malloc(CACHE_BLOCK);
            if (c->scratch) {
                int want = (int)(c->size < CACHE_BLOCK ? c->size : CACHE_BLOCK);
                int n = avio_read(c->source, c->scratch, want);
                if (n > 0) InterlockedAdd64(&j->network_bytes, n);
                if (n == want && hooks->configure(hooks->context, c->size, c->scratch, n)) {
                    c->enabled = 1;
                    c->block = 0;
                    c->length = n;
                    InterlockedExchange64(&j->cached_bytes, hooks->bytes(hooks->context));
                } else if (avio_seek(c->source, 0, SEEK_SET) < 0) {
                    cache_close(c); return AVERROR(EIO);
                }
            }
        }
    }
    uint8_t *buffer = av_malloc(64 * 1024);
    if (!buffer) { cache_close(c); return AVERROR(ENOMEM); }
    c->io = avio_alloc_context(buffer, 64 * 1024, 0, c, cache_read, NULL,
                              c->source->seekable ? cache_seek : NULL);
    if (!c->io) { av_free(buffer); cache_close(c); return AVERROR(ENOMEM); }
    c->io->seekable = c->source->seekable;
    j->cache = c;
    j->ic->pb = c->io;
    j->ic->flags |= AVFMT_FLAG_CUSTOM_IO;
    return 0;
}

// The demuxer invokes this when the compressed packet queues are full. It reads bytes
// directly into the disk cache, never adds decoder packets, and never opens a second provider connection.
// The 4 GiB entry includes the opening and recently watched bytes. Aim for 2 GiB of
// contiguous forward runway while playing, leaving room for both within the budget.
// A full cache can keep prefetching by recycling old blocks outside the protected runway.
#define PREFETCH_AHEAD_BYTES (2LL << 30)
static void cache_prefetch(CacheIO *c, int paused) {
    if (!c || !c->enabled) return;
    AcquireSRWLockShared(&c->j->lock);
    int cancelled = c->j->seek_req || c->j->quit;
    ReleaseSRWLockShared(&c->j->lock);
    if (cancelled) return;
    int64_t pos_block = c->position / CACHE_BLOCK;
    int64_t block = c->ahead_block;
    if (block < pos_block) block = pos_block;
    int64_t blocks = (c->size + CACHE_BLOCK - 1) / CACHE_BLOCK;
    int64_t limit = paused ? blocks : pos_block + PREFETCH_AHEAD_BYTES / CACHE_BLOCK;
    if (limit > blocks) limit = blocks;
    while (block < limit && c->hooks.has(c->hooks.context, block)) block++;
    if (block >= limit) { c->prefetch_block = block; return; } // keep the scan: don't redo it next call
    if (!c->hooks.can_prefetch(c->hooks.context, block, pos_block, limit)) return;
    // The fetch itself is budgeted (fetch_gate in cache_fetch): when the bucket is dry this
    // returns EAGAIN without touching the network, and the next call retries.
    c->speculative = 1;
    ULONGLONG start = GetTickCount64();
    int result = cache_fetch(c, block, limit);
    c->speculative = 0;
    if (c->interrupted) {
        // Keep cached bytes usable immediately. A new connection is needed only on a miss, and not then when
        // it is the one remote.rs holds.
        source_close(c);
        if (getenv("JASKTV_PLAYLOG")) fprintf(stderr, "jasktv cache prefetch interrupted after %llu ms\n", GetTickCount64() - start);
    }
    if (result > 0) c->prefetch_block = block + 1;
}

static void q_put(Jp *j, Queue *q, const AVPacket *p) {
    Node *n = (Node *)av_malloc(sizeof(Node));
    if (!n) { j->failed = 1; return; }
    n->pkt = p ? av_packet_clone(p) : NULL;
    if (p && !n->pkt) { av_free(n); j->failed = 1; return; }
    n->next = NULL;
    if (q->tail) q->tail->next = n; else q->head = n;
    q->tail = n; q->count++; q->bytes += p ? p->size : 0;
}

static void q_push_front(Queue *q, AVPacket *p) {
    Node *n = (Node *)av_malloc(sizeof(Node));
    if (!n) { av_packet_free(&p); return; }
    n->pkt = p; n->next = q->head; q->head = n;
    if (!q->tail) q->tail = n;
    q->count++; q->bytes += p ? p->size : 0;
}

static AVPacket *q_take(Queue *q) {
    Node *n = q->head;
    if (!n) return NULL;
    q->head = n->next; if (!q->head) q->tail = NULL;
    q->count--; AVPacket *p = n->pkt; q->bytes -= p ? p->size : 0;
    av_free(n);
    return p;
}

static void q_clear(Queue *q) {
    while (q->head) { AVPacket *p = q_take(q); av_packet_free(&p); }
    q->eof = 0;
}

// The packet's time on the player clock, or a negative sentinel when it has no timestamp.
static double packet_time(const Jp *j, const AVPacket *p) {
    if (!p) return -1.0;
    int64_t ts = p->pts != AV_NOPTS_VALUE ? p->pts : p->dts;
    return ts == AV_NOPTS_VALUE ? -1.0 : ts * av_q2d(j->time_bases[p->stream_index]) - j->start;
}

static void discard_head(Queue *q) {
    AVPacket *p = q_take(q);
    av_packet_free(&p);
}

static void trim_history(Jp *j) {
    Queue *v = &j->video_history, *a = &j->audio_history;
    if (j->live) {
        int64_t room = j->ahead_bytes + j->back_bytes - j->vq.bytes - j->aq.bytes;
        while ((v->head || a->head) && (v->bytes + a->bytes > room || v->count + a->count > 600000))
            discard_head(!a->head || (v->head && packet_time(j, v->head->pkt) <= packet_time(j, a->head->pkt)) ? v : a);
        return;
    }
    double latest = packet_time(j, v->tail ? v->tail->pkt : NULL);
    double audio_latest = packet_time(j, a->tail ? a->tail->pkt : NULL);
    if (audio_latest > latest) latest = audio_latest;
    Queue *queues[] = {v, a};
    for (int i = 0; i < 2; i++) {
        Queue *q = queues[i];
        while (q->head && latest >= 0 && packet_time(j, q->head->pkt) < latest - BACK_SECONDS)
            discard_head(q);
    }
    while (v->bytes + a->bytes > j->back_bytes || v->count + a->count > 18000) {
        Queue *oldest = !a->head || (v->head && packet_time(j, v->head->pkt) <= packet_time(j, a->head->pkt)) ? v : a;
        discard_head(oldest);
    }
}

// Move consumed history before the unread packets, retaining each packet's original decode order.
static void prepend_history(Queue *q, Queue *history) {
    if (!history->head) return;
    history->tail->next = q->head;
    if (!q->tail) q->tail = history->tail;
    q->head = history->head;
    q->bytes += history->bytes;
    q->count += history->count;
    memset(history, 0, sizeof *history);
}

// Move the skipped prefix into history without cloning packets or touching their payloads.
static void move_before(Queue *q, Queue *history, const Node *keep) {
    while (q->head && q->head != keep && q->head->pkt) {
        Node *n = q->head;
        q->head = n->next;
        if (!q->head) q->tail = NULL;
        q->count--; q->bytes -= n->pkt->size;
        n->next = NULL;
        if (history->tail) history->tail->next = n; else history->head = n;
        history->tail = n;
        history->count++; history->bytes += n->pkt->size;
    }
}

// A seek can reuse a keyframe from retained history or unread packets. Forward skips
// land at the next keyframe as before; rewinds land at the preceding keyframe.
// Check both streams first, then move the queues atomically under the demux lock.
static int seek_buffered(Jp *j, double target, int forward, int audio) {
    if (j->seek_req || j->failed || audio != j->selected_audio || target > j->read_to) return 0;
    Node *key = NULL, *sound = NULL;
    double landing = 0.0;
    Queue *video[] = {&j->video_history, &j->vq};
    for (int i = 0; i < 2; i++) {
        for (Node *n = video[i]->head; n && n->pkt; n = n->next) {
            if (!(n->pkt->flags & AV_PKT_FLAG_KEY)) continue;
            double at = packet_time(j, n->pkt);
            if (at < 0) continue;
            if (forward ? at >= target && (!key || at < landing) : at <= target && (!key || at > landing)) {
                key = n; landing = at;
            }
        }
    }
    if (!key) return 0;
    if (audio >= 0) {
        Queue *audio_queues[] = {&j->audio_history, &j->aq};
        double sound_time = -1.0;
        for (int i = 0; i < 2; i++) {
            for (Node *n = audio_queues[i]->head; n && n->pkt; n = n->next) {
                double at = packet_time(j, n->pkt);
                if (at >= 0 && at <= landing && at >= sound_time) { sound = n; sound_time = at; }
            }
        }
        if (!sound || landing - sound_time > 1.0) return 0;
    }
    prepend_history(&j->vq, &j->video_history);
    move_before(&j->vq, &j->video_history, key);
    if (sound) {
        prepend_history(&j->aq, &j->audio_history);
        move_before(&j->aq, &j->audio_history, sound);
    }
    trim_history(j);
    return 1;
}

// NVDEC on the NVIDIA GPU that drives the app's D3D11 adapter when the driver says which one that is, else on the
// first NVIDIA GPU (its pictures are copied back to memory either way). NULL without an NVIDIA driver.
typedef int (__stdcall *CuInit)(unsigned);
typedef int (__stdcall *CuD3D11GetDevice)(int *, IDXGIAdapter *);
static const GUID jp_iid_dxgi_device = {0x54ec77fa, 0x1377, 0x44e6, {0x8c, 0x32, 0x88, 0xfd, 0x5f, 0x44, 0xc8, 0x4c}};

static AVBufferRef *open_cuda(ID3D11Device *dev) {
    HMODULE cu = LoadLibraryA("nvcuda.dll");
    if (!cu) return NULL;
    CuInit init = (CuInit)(void *)GetProcAddress(cu, "cuInit");
    CuD3D11GetDevice get = (CuD3D11GetDevice)(void *)GetProcAddress(cu, "cuD3D11GetDevice");
    AVBufferRef *ref = NULL;
    if (init && init(0) == 0) {
        IDXGIDevice *dx = NULL; IDXGIAdapter *ad = NULL;
        int d = -1;
        char name[16] = "";
        if (get && SUCCEEDED(ID3D11Device_QueryInterface(dev, &jp_iid_dxgi_device, (void **)&dx))
            && SUCCEEDED(IDXGIDevice_GetAdapter(dx, &ad)) && get(&d, ad) == 0 && d >= 0) snprintf(name, sizeof name, "%d", d);
        if (ad) IDXGIAdapter_Release(ad);
        if (dx) IDXGIDevice_Release(dx);
        if (av_hwdevice_ctx_create(&ref, AV_HWDEVICE_TYPE_CUDA, name[0] ? name : NULL, NULL, 0) < 0) ref = NULL;
    }
    FreeLibrary(cu);  // FFmpeg holds its own reference while the device lives.
    return ref;
}

// NVDEC writes into frames of our own: the decoder's device is the D3D11 one, which FFmpeg would refuse for CUDA.
static int cuda_frames(Jp *j, AVCodecContext *c) {
    if (!j->cuda_tried) { j->cuda_tried = 1; j->cuda = open_cuda(j->d3d); }
    if (!j->cuda) return -1;
    AVBufferRef *frames = NULL;
    if (avcodec_get_hw_frames_parameters(c, j->cuda, AV_PIX_FMT_CUDA, &frames) < 0) return -1;
    // The decoder's own references plus a few in flight; each picture is copied out and freed straight away.
    ((AVHWFramesContext *)frames->data)->initial_pool_size += 4;
    if (av_hwframe_ctx_init(frames) < 0) { av_buffer_unref(&frames); return -1; }
    c->hw_frames_ctx = frames;
    return 0;
}

#ifndef JP_NO_GPU_COPY
// NVDEC pictures straight into D3D11 textures, so they never travel to system memory and back (two copies of 25 MB
// per 4K 12-bit picture, over PCIe each way). CUDA copies the picture's two planes into two plain textures it shares
// with D3D11 (CUDA can't share NV12 or P010 textures), then a small shader pass writes them into an NV12 or P010
// texture, which reaches Rune like a D3D11VA picture. Anything failing here falls back to the copy through memory for
// the rest of the file; JASKTV_NVDEC_COPY=1 asks for that copy from the start.
typedef int (__stdcall *CuRegister)(void **res, ID3D11Resource *tex, unsigned flags);
typedef int (__stdcall *CuMapFlags)(void *res, unsigned flags);
typedef int (__stdcall *CuMap)(unsigned n, void **res, void *stream);
typedef int (__stdcall *CuArray)(void **array, void *res, unsigned index, unsigned mip);
typedef int (__stdcall *CuUnregister)(void *res);
typedef int (__stdcall *CuPush)(void *ctx);
typedef int (__stdcall *CuPop)(void **ctx);
// CUDA_MEMCPY2D; memory types 2 (device) and 3 (array).
typedef struct {
    size_t src_x, src_y; int src_type; const void *src_host; unsigned long long src_device; void *src_array; size_t src_pitch;
    size_t dst_x, dst_y; int dst_type; void *dst_host; unsigned long long dst_device; void *dst_array; size_t dst_pitch;
    size_t width_bytes, height;
} CuCopy2D;
typedef int (__stdcall *CuCopy)(const CuCopy2D *copy, void *stream);
// AVCUDADeviceContext (libavutil/hwcontext_cuda.h needs CUDA's own headers).
typedef struct { void *ctx, *stream, *internal; } CuDevice;
typedef HRESULT (WINAPI *Compile)(const void *src, SIZE_T len, const char *name, const void *defines, void *include,
    const char *entry, const char *target, UINT flags1, UINT flags2, ID3DBlob **code, ID3DBlob **errors);

// Pictures written ahead of the one Rune copies: the app's queue (3), the one waiting for its time and the one
// being written.
#define GPU_OUT 6
typedef struct Gpu {
    int failed, w, h, sw_format, next;
    HMODULE cu;
    CuRegister reg; CuMapFlags map_flags; CuMap map, unmap; CuArray array; CuUnregister unreg; CuPush push; CuPop pop; CuCopy copy;
    CuDevice *dev;
    ID3D11DeviceContext *dc;
    ID3D11Texture2D *src[2]; ID3D11ShaderResourceView *srv[2]; void *res[2];
    ID3D11Texture2D *out[GPU_OUT]; ID3D11RenderTargetView *rtv[GPU_OUT][2];
    ID3D11VertexShader *vs; ID3D11PixelShader *ps;
} Gpu;

static const char gpu_hlsl[] =
    "struct V { float4 p : SV_Position; };\n"
    "V vs(uint i : SV_VertexID) { V o; float2 t = float2((i << 1) & 2, i & 2); o.p = float4(t * float2(2, -2) + float2(-1, 1), 0, 1); return o; }\n"
    "Texture2D<float4> t : register(t0);\n"
    "float4 ps(V i) : SV_Target { return t.Load(int3(i.p.xy, 0)); }\n";

// Textures and views for a w×h picture; the shaders, CUDA functions and context once.
static void gpu_release_sized(Gpu *g) {
    if (g->push && g->dev) g->push(g->dev->ctx);
    for (int i = 0; i < 2; i++) {
        if (g->res[i]) { g->unreg(g->res[i]); g->res[i] = NULL; }
        if (g->srv[i]) { ID3D11ShaderResourceView_Release(g->srv[i]); g->srv[i] = NULL; }
        if (g->src[i]) { ID3D11Texture2D_Release(g->src[i]); g->src[i] = NULL; }
    }
    if (g->pop && g->dev) { void *c; g->pop(&c); }
    for (int i = 0; i < GPU_OUT; i++) {
        for (int k = 0; k < 2; k++) if (g->rtv[i][k]) { ID3D11RenderTargetView_Release(g->rtv[i][k]); g->rtv[i][k] = NULL; }
        if (g->out[i]) { ID3D11Texture2D_Release(g->out[i]); g->out[i] = NULL; }
    }
    g->w = g->h = 0;
}

static void gpu_free(Gpu *g) {
    if (!g) return;
    gpu_release_sized(g);
    if (g->vs) ID3D11VertexShader_Release(g->vs);
    if (g->ps) ID3D11PixelShader_Release(g->ps);
    if (g->dc) ID3D11DeviceContext_Release(g->dc);
    if (g->cu) FreeLibrary(g->cu);
    free(g);
}

static int gpu_once(Jp *j, Gpu *g, AVFrame *f) {
    g->cu = LoadLibraryA("nvcuda.dll");
    if (!g->cu) return -1;
    g->reg = (CuRegister)(void *)GetProcAddress(g->cu, "cuGraphicsD3D11RegisterResource");
    g->map_flags = (CuMapFlags)(void *)GetProcAddress(g->cu, "cuGraphicsResourceSetMapFlags");
    g->map = (CuMap)(void *)GetProcAddress(g->cu, "cuGraphicsMapResources");
    g->unmap = (CuMap)(void *)GetProcAddress(g->cu, "cuGraphicsUnmapResources");
    g->array = (CuArray)(void *)GetProcAddress(g->cu, "cuGraphicsSubResourceGetMappedArray");
    g->unreg = (CuUnregister)(void *)GetProcAddress(g->cu, "cuGraphicsUnregisterResource");
    g->push = (CuPush)(void *)GetProcAddress(g->cu, "cuCtxPushCurrent_v2");
    g->pop = (CuPop)(void *)GetProcAddress(g->cu, "cuCtxPopCurrent_v2");
    g->copy = (CuCopy)(void *)GetProcAddress(g->cu, "cuMemcpy2DAsync_v2");
    if (!g->reg || !g->map || !g->unmap || !g->array || !g->unreg || !g->push || !g->pop || !g->copy) return -1;
    AVHWFramesContext *fc = (AVHWFramesContext *)f->hw_frames_ctx->data;
    g->dev = (CuDevice *)fc->device_ctx->hwctx;
    ID3D11Device_GetImmediateContext(j->d3d, &g->dc);
    HMODULE hc = LoadLibraryA("d3dcompiler_47.dll");
    Compile compile = hc ? (Compile)(void *)GetProcAddress(hc, "D3DCompile") : NULL;
    ID3DBlob *vb = NULL, *pb = NULL;
    int ok = compile && SUCCEEDED(compile(gpu_hlsl, sizeof gpu_hlsl - 1, "jp", NULL, NULL, "vs", "vs_4_0", 0, 0, &vb, NULL))
        && SUCCEEDED(compile(gpu_hlsl, sizeof gpu_hlsl - 1, "jp", NULL, NULL, "ps", "ps_4_0", 0, 0, &pb, NULL))
        && SUCCEEDED(ID3D11Device_CreateVertexShader(j->d3d, ID3D10Blob_GetBufferPointer(vb), ID3D10Blob_GetBufferSize(vb), NULL, &g->vs))
        && SUCCEEDED(ID3D11Device_CreatePixelShader(j->d3d, ID3D10Blob_GetBufferPointer(pb), ID3D10Blob_GetBufferSize(pb), NULL, &g->ps));
    if (vb) ID3D10Blob_Release(vb);
    if (pb) ID3D10Blob_Release(pb);
    if (hc) FreeLibrary(hc);
    return ok ? 0 : -1;
}

static int gpu_sized(Jp *j, Gpu *g, int w, int h, int sw_format) {
    int wide = sw_format != AV_PIX_FMT_NV12;
    DXGI_FORMAT out = wide ? DXGI_FORMAT_P010 : DXGI_FORMAT_NV12;
    DXGI_FORMAT plane[2] = { wide ? DXGI_FORMAT_R16_UNORM : DXGI_FORMAT_R8_UNORM, wide ? DXGI_FORMAT_R16G16_UNORM : DXGI_FORMAT_R8G8_UNORM };
    UINT support = 0;
    if (FAILED(ID3D11Device_CheckFormatSupport(j->d3d, out, &support)) || !(support & D3D11_FORMAT_SUPPORT_RENDER_TARGET)) return -1;
    for (int i = 0; i < 2; i++) {
        D3D11_TEXTURE2D_DESC d = { (UINT)(i ? w / 2 : w), (UINT)(i ? h / 2 : h), 1, 1, plane[i], {1, 0}, D3D11_USAGE_DEFAULT, D3D11_BIND_SHADER_RESOURCE, 0, 0 };
        if (FAILED(ID3D11Device_CreateTexture2D(j->d3d, &d, NULL, &g->src[i]))) return -1;
        if (FAILED(ID3D11Device_CreateShaderResourceView(j->d3d, (ID3D11Resource *)g->src[i], NULL, &g->srv[i]))) return -1;
    }
    for (int i = 0; i < GPU_OUT; i++) {
        D3D11_TEXTURE2D_DESC d = { (UINT)w, (UINT)h, 1, 1, out, {1, 0}, D3D11_USAGE_DEFAULT, D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE, 0, 0 };
        if (FAILED(ID3D11Device_CreateTexture2D(j->d3d, &d, NULL, &g->out[i]))) return -1;
        for (int k = 0; k < 2; k++) {
            // A planar texture's render target views pick their plane by format: R16 (or R8) the luma, R16G16 the chroma.
            D3D11_RENDER_TARGET_VIEW_DESC v;
            memset(&v, 0, sizeof v);
            v.Format = plane[k]; v.ViewDimension = D3D11_RTV_DIMENSION_TEXTURE2D;
            if (FAILED(ID3D11Device_CreateRenderTargetView(j->d3d, (ID3D11Resource *)g->out[i], &v, &g->rtv[i][k]))) return -1;
        }
    }
    if (g->push(g->dev->ctx) != 0) return -1;
    int r = 0;
    for (int i = 0; i < 2 && r == 0; i++) {
        r = g->reg(&g->res[i], (ID3D11Resource *)g->src[i], 0);
        // CUDA overwrites the whole texture each time.
        if (r == 0 && g->map_flags) g->map_flags(g->res[i], 2);
    }
    void *c; g->pop(&c);
    if (r != 0) return -1;
    g->w = w; g->h = h; g->sw_format = sw_format;
    return 0;
}

// The picture as an NV12 or P010 texture of ours, or NULL (the caller copies it through memory instead).
static ID3D11Texture2D *gpu_picture(Jp *j, AVFrame *f) {
    Gpu *g = j->gpu;
    if (!g) {
        g = j->gpu = (Gpu *)calloc(1, sizeof *g);
        if (!g) return NULL;
        const char *copy = getenv("JASKTV_NVDEC_COPY");
        if ((copy && !strcmp(copy, "1")) || gpu_once(j, g, f) < 0) g->failed = 1;
    }
    if (g->failed || !f->hw_frames_ctx) return NULL;
    int w = f->width & ~1, h = f->height & ~1, sw = ((AVHWFramesContext *)f->hw_frames_ctx->data)->sw_format;
    if (sw != AV_PIX_FMT_NV12 && sw != AV_PIX_FMT_P010 && sw != AV_PIX_FMT_P016) { g->failed = 1; return NULL; }
    if (w != g->w || h != g->h || sw != g->sw_format) {
        gpu_release_sized(g);
        if (gpu_sized(j, g, w, h, sw) < 0) { gpu_release_sized(g); g->failed = 1; return NULL; }
    }
    int bpc = sw == AV_PIX_FMT_NV12 ? 1 : 2;
    if (g->push(g->dev->ctx) != 0) { g->failed = 1; return NULL; }
    int r = g->map(2, g->res, g->dev->stream);
    for (int i = 0; i < 2 && r == 0; i++) {
        void *a = NULL;
        r = g->array(&a, g->res[i], 0, 0);
        if (r != 0) break;
        CuCopy2D c = {0};
        c.src_type = 2; c.src_device = (unsigned long long)(uintptr_t)f->data[i]; c.src_pitch = (size_t)f->linesize[i];
        c.dst_type = 3; c.dst_array = a;
        c.width_bytes = (size_t)w * bpc; c.height = (size_t)(i ? h / 2 : h);
        r = g->copy(&c, g->dev->stream);
    }
    // Unmapping orders the copies before any D3D11 work that follows.
    if (g->unmap(2, g->res, g->dev->stream) != 0) r = -1;
    void *c; g->pop(&c);
    if (r != 0) { g->failed = 1; return NULL; }
    ID3D11Texture2D *out = g->out[g->next];
    ID3D11DeviceContext *dc = g->dc;
    ID3D11DeviceContext_IASetPrimitiveTopology(dc, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    ID3D11DeviceContext_IASetInputLayout(dc, NULL);
    ID3D11DeviceContext_VSSetShader(dc, g->vs, NULL, 0);
    ID3D11DeviceContext_PSSetShader(dc, g->ps, NULL, 0);
    ID3D11DeviceContext_RSSetState(dc, NULL);
    ID3D11DeviceContext_OMSetBlendState(dc, NULL, NULL, 0xffffffff);
    for (int k = 0; k < 2; k++) {
        D3D11_VIEWPORT vp = { 0, 0, (float)(k ? w / 2 : w), (float)(k ? h / 2 : h), 0, 1 };
        ID3D11DeviceContext_RSSetViewports(dc, 1, &vp);
        ID3D11DeviceContext_OMSetRenderTargets(dc, 1, &g->rtv[g->next][k], NULL);
        ID3D11DeviceContext_PSSetShaderResources(dc, 0, 1, &g->srv[k]);
        ID3D11DeviceContext_Draw(dc, 3, 0);
    }
    // Leave nothing bound: the context is shared with the decoder and Rune's copies.
    ID3D11ShaderResourceView *no_srv = NULL;
    ID3D11DeviceContext_PSSetShaderResources(dc, 0, 1, &no_srv);
    ID3D11DeviceContext_OMSetRenderTargets(dc, 0, NULL, NULL);
    ID3D11DeviceContext_VSSetShader(dc, NULL, NULL, 0);
    ID3D11DeviceContext_PSSetShader(dc, NULL, NULL, 0);
    g->next = (g->next + 1) % GPU_OUT;
    return out;
}
#else
typedef struct Gpu Gpu;
static void gpu_free(Gpu *g) { (void)g; }
static ID3D11Texture2D *gpu_picture(Jp *j, AVFrame *f) { (void)j; (void)f; return NULL; }
#endif

// FFmpeg offers the formats it can decode this stream to, hardware first. FFmpeg 8.1's D3D11VA takes HEVC only
// up to Main10 and AV1 only Main (8/10-bit 4:2:0): 12-bit and 4:2:2/4:4:4 never offer it. If the chosen hardware
// fails to start, FFmpeg asks again without it. Software sets want_sw: jp_next_video then rebuilds the decoder
// with threads (this one was opened for hardware, single-threaded, and AV1's hardware decoder has no software
// fallback at all). It also refuses the picture, so this decoder stops there: taking software here had it decode
// the first picture alone on one thread before the rebuild decoded it again (about 0.45 s of a 0.95 s open, 4K 12-bit).
static enum AVPixelFormat pick_format(AVCodecContext *c, const enum AVPixelFormat *fmts) {
    Jp *j = (Jp *)c->opaque;
    const enum AVPixelFormat *p;
    av_buffer_unref(&c->hw_frames_ctx);
    for (p = fmts; *p != AV_PIX_FMT_NONE; p++) if (*p == AV_PIX_FMT_D3D11) return *p;
    for (p = fmts; *p != AV_PIX_FMT_NONE; p++) if (*p == AV_PIX_FMT_CUDA && cuda_frames(j, c) == 0) return *p;
    j->want_sw = 1;
    return AV_PIX_FMT_NONE;
}

// FFmpeg's software decoder for the picture, on every core (frame and slice threads; FFmpeg's default is one).
static int open_software(Jp *j) {
    const AVCodec *vc = j->vpar->codec_id == AV_CODEC_ID_AV1 ? avcodec_find_decoder_by_name("libdav1d") : NULL;
    if (!vc) vc = avcodec_find_decoder(j->vpar->codec_id);
    AVCodecContext *c = vc ? avcodec_alloc_context3(vc) : NULL;
    if (!c || avcodec_parameters_to_context(c, j->vpar) < 0) { avcodec_free_context(&c); return -1; }
    c->pkt_timebase = j->vtb;
    c->thread_count = 0;
    c->thread_type = FF_THREAD_FRAME | FF_THREAD_SLICE;
    if (avcodec_open2(c, vc, NULL) < 0) { avcodec_free_context(&c); return -1; }
    avcodec_free_context(&j->vdec);
    j->vdec = c;
    j->is_sw = 1; j->want_sw = 0; j->skipping = 0;
    InterlockedExchange(&j->threads, c->thread_count);
    return 0;
}

static void err_text(char *err, int len, const char *what, int code) {
    char e[128] = {0};
    if (code) av_strerror(code, e, sizeof e);
    snprintf(err, (size_t)len, "%s%s%s", what, code ? ": " : "", e);
}

static int open_audio(Jp *j, int index, char *err, int errlen) {
    if (j->adec) avcodec_free_context(&j->adec);
    if (j->swr) swr_free(&j->swr);
    if (j->tap_swr) swr_free(&j->tap_swr);
    if (j->tap32_swr) swr_free(&j->tap32_swr);
    tap_reset(j);
    j->ai = index;
    if (index < 0) return 0;
    if ((unsigned)index >= j->stream_count || !j->audio_params[index]) return -1;
    const AVCodecParameters *params = j->audio_params[index];
    const AVCodec *codec = avcodec_find_decoder(params->codec_id);
    if (!codec) { err_text(err, errlen, "no decoder for the sound", 0); j->ai = -1; return -1; }
    j->adec = avcodec_alloc_context3(codec);
    if (!j->adec || avcodec_parameters_to_context(j->adec, params) < 0) return -1;
    j->adec->pkt_timebase = j->time_bases[index];
    int r = avcodec_open2(j->adec, codec, NULL);
    if (r < 0) { err_text(err, errlen, "the sound decoder didn't open", r); avcodec_free_context(&j->adec); j->ai = -1; return -1; }
    return 0;
}

static void timing(ULONGLONG start, const char *step) {
    if (getenv("JASKTV_PLAYLOG"))
        fprintf(stderr, "jasktv ffmpeg %6llu ms  %s\n", GetTickCount64() - start, step);
}

// FFmpeg takes a read that was refused on the way for no index: it then reads the whole film to find the place, or
// says it got there and goes on from the start, which was then saved as where the film was left. So a refused read ends
// the jump here, and it has failed.
static int seek_keyframe(Jp *j, double at, int forward) {
    ULONGLONG start = GetTickCount64();
    int64_t network_before = j->network_bytes;
    int64_t ts = (int64_t)((at + j->start) * AV_TIME_BASE);
    CacheIO *c = j->cache;
    if (c) { c->broke = 0; c->seeking = 1; }
    int r = avformat_seek_file(j->ic, -1, forward ? ts : INT64_MIN, ts, forward ? INT64_MAX : ts, 0);
    if (r < 0) r = avformat_seek_file(j->ic, -1, INT64_MIN, ts, INT64_MAX, 0);
    if (c) { c->seeking = 0; if (c->broke) r = AVERROR(EIO); }
    timing(start, "keyframe seek");
    if (getenv("JASKTV_PLAYLOG"))
        fprintf(stderr, "jasktv seek target %.3f result %d network bytes %lld\n", at, r, (long long)(j->network_bytes - network_before));
    return r;
}

static int subtitle_kind(enum AVCodecID id) {
    switch (id) {
    case AV_CODEC_ID_SUBRIP: case AV_CODEC_ID_SRT: case AV_CODEC_ID_TEXT:
    case AV_CODEC_ID_ASS: case AV_CODEC_ID_SSA: case AV_CODEC_ID_MOV_TEXT: case AV_CODEC_ID_WEBVTT:
    case AV_CODEC_ID_DVB_TELETEXT:  // only an FFmpeg with libzvbi has a decoder for it
        return avcodec_find_decoder(id) ? 1 : 0;
    case AV_CODEC_ID_HDMV_PGS_SUBTITLE: case AV_CODEC_ID_DVB_SUBTITLE: case AV_CODEC_ID_DVD_SUBTITLE:
        return avcodec_find_decoder(id) ? 2 : 0;
    default: return 0;
    }
}

// Forgets what was read of the last track or place. The lock is held.
static void clear_cues(Jp *j) {
    j->subtitle_generation++;
    j->cue_count = j->cue_next = 0;
    for (int i = 0; i < MAX_PICTURES; i++)
        for (int k = 0; k < PICTURE_PARTS; k++) { free(j->pictures[i].data[k]); j->pictures[i].data[k] = NULL; }
    j->picture_count = j->picture_next = 0;
}

__declspec(dllexport) void jp_select_subtitle(Jp *j, int index) {
    AcquireSRWLockExclusive(&j->lock);
    if (index != j->selected_subtitle) {
        j->selected_subtitle = index;
        clear_cues(j);
        WakeAllConditionVariable(&j->moved);
    }
    ReleaseSRWLockExclusive(&j->lock);
}

// The text up at `at`: "start<tab>end<tab>event<newline>" for each, as many as fit whole. Returns the length.
__declspec(dllexport) int jp_subtitles_at(Jp *j, double at, char *out, int max) {
    int length = 0;
    if (max <= 0) return 0;
    out[0] = 0;
    AcquireSRWLockShared(&j->lock);
    unsigned oldest = j->cue_count == MAX_CUES ? j->cue_next : 0;
    for (unsigned i = 0; i < j->cue_count; i++) {
        const Cue *c = &j->cues[(oldest + i) % MAX_CUES];
        if (at < c->start || at >= c->end) continue;
        int n = snprintf(out + length, (size_t)(max - length), "%.3f\t%.3f\t%s\n", c->start, c->end, c->text);
        if (n < 0 || n >= max - length) { out[length] = 0; break; }
        length += n;
    }
    ReleaseSRWLockShared(&j->lock);
    return length;
}

// The one up at `at`: the last that began, unless it ended or was taken away. The lock is held.
static const Picture *picture_at(const Jp *j, double at) {
    const Picture *found = NULL;
    for (unsigned i = 0; i < j->picture_count; i++) {
        const Picture *p = &j->pictures[i];
        if (p->start <= at && (!found || p->start > found->start || (p->start == found->start && p->at.id > found->at.id))) found = p;
    }
    return found && found->at.count && at < found->end ? found : NULL;
}

__declspec(dllexport) int jp_picture_at(Jp *j, double at, JpPicture *out) {
    AcquireSRWLockShared(&j->lock);
    const Picture *p = picture_at(j, at);
    if (p) *out = p->at;
    ReleaseSRWLockShared(&j->lock);
    return p != NULL;
}

// One part of picture `id` as RGBA, `bytes` of it: 0 when it is gone or isn't that large.
__declspec(dllexport) int jp_picture_copy(Jp *j, int id, int part, uint8_t *rgba, int64_t bytes) {
    int done = 0;
    if (part < 0 || part >= PICTURE_PARTS) return 0;
    AcquireSRWLockShared(&j->lock);
    for (unsigned i = 0; i < j->picture_count; i++) {
        const Picture *p = &j->pictures[i];
        if (p->at.id != id) continue;
        int64_t n = (int64_t)p->at.w[part] * p->at.h[part];
        if (part >= p->at.count || !p->data[part] || n * 4 != bytes) break;
        uint32_t colours[256];
        memcpy(colours, p->data[part], sizeof colours);
        const uint8_t *from = p->data[part] + sizeof colours;
        for (int64_t k = 0; k < n; k++) {
            uint32_t c = colours[from[k]];  // 0xAARRGGBB
            rgba[k * 4] = (uint8_t)(c >> 16); rgba[k * 4 + 1] = (uint8_t)(c >> 8); rgba[k * 4 + 2] = (uint8_t)c; rgba[k * 4 + 3] = (uint8_t)(c >> 24);
        }
        done = 1;
        break;
    }
    ReleaseSRWLockShared(&j->lock);
    return done;
}

// When what is up next changes after `at`; below 0 when nothing read so far says.
__declspec(dllexport) double jp_subtitle_next(Jp *j, double at) {
    double next = -1.0;
    #define SOONER(t) do { double t_ = (t); if (t_ > at && (next < 0.0 || t_ < next)) next = t_; } while (0)
    AcquireSRWLockShared(&j->lock);
    for (unsigned i = 0; i < j->cue_count; i++) { SOONER(j->cues[i].start); SOONER(j->cues[i].end); }
    for (unsigned i = 0; i < j->picture_count; i++) { SOONER(j->pictures[i].start); SOONER(j->pictures[i].end); }
    ReleaseSRWLockShared(&j->lock);
    #undef SOONER
    return next;
}

// The head of an ASS track, with its styles: its length, and as much of it as fits. Before jp_start only.
__declspec(dllexport) int jp_subtitle_head(Jp *j, int index, char *out, int max) {
    if (index < 0 || (unsigned)index >= j->ic->nb_streams) return 0;
    const AVCodecParameters *p = j->ic->streams[index]->codecpar;
    if ((p->codec_id != AV_CODEC_ID_ASS && p->codec_id != AV_CODEC_ID_SSA) || p->extradata_size <= 0) return 0;
    int n = p->extradata_size < max - 1 ? p->extradata_size : max - 1;
    if (n > 0) { memcpy(out, p->extradata, (size_t)n); out[n] = 0; }
    return p->extradata_size;
}

// The demuxer alone changes discard flags and owns the decoder.
static AVCodecContext *subtitle_decoder(Jp *j, int index) {
    if ((unsigned)index >= j->stream_count) return NULL;
    AVStream *st = j->ic->streams[index];
    if (!subtitle_kind(st->codecpar->codec_id)) return NULL;
    const AVCodec *codec = avcodec_find_decoder(st->codecpar->codec_id);
    AVCodecContext *ctx = avcodec_alloc_context3(codec);
    if (!ctx) return NULL;
    ctx->pkt_timebase = st->time_base;
    AVDictionary *options = NULL;
    if (st->codecpar->codec_id == AV_CODEC_ID_DVB_TELETEXT) {
        av_dict_set(&options, "txt_format", "ass", 0);
        av_dict_set(&options, "txt_page", "subtitle", 0);
    }
    int r = avcodec_parameters_to_context(ctx, st->codecpar);
    if (r >= 0) r = avcodec_open2(ctx, codec, &options);
    av_dict_free(&options);
    if (r < 0) {
        avcodec_free_context(&ctx);
        return NULL;
    }
    st->discard = AVDISCARD_DEFAULT;
    return ctx;
}

// The event of a rect, on one line. 0 when it has none.
static int read_event(Cue *cue, const AVSubtitleRect *rect) {
    const char *p = rect->ass;
    size_t n = 0;
    if (!p && rect->text) { n = (size_t)snprintf(cue->text, sizeof cue->text, "0,0,Default,,0,0,0,,"); p = rect->text; }
    if (!p) return 0;
    for (; *p && n + 2 < sizeof cue->text; p++) {
        if (*p == '\r') continue;
        if (*p == '\n') { if (p[1]) { cue->text[n++] = '\\'; cue->text[n++] = 'N'; } }
        else cue->text[n++] = *p;
    }
    cue->text[n] = 0;
    return n > 0;
}

// What a bitmap subtitle shows, in memory of its own. Called without the lock.
static void read_picture(const Jp *j, const AVCodecContext *ctx, const AVSubtitle *sub, Picture *out) {
    const AVCodecParameters *video = j->ic->streams[j->vi]->codecpar;
    out->at.wide = ctx->width > 0 ? ctx->width : video->width;
    out->at.tall = ctx->height > 0 ? ctx->height : video->height;
    for (unsigned i = 0; i < sub->num_rects && out->at.count < PICTURE_PARTS; i++) {
        const AVSubtitleRect *r = sub->rects[i];
        if (r->type != SUBTITLE_BITMAP || r->w <= 0 || r->h <= 0 || r->w > 8192 || r->h > 8192 || !r->data[0] || !r->data[1]) continue;
        uint8_t *data = (uint8_t *)calloc(1, 1024 + (size_t)r->w * (size_t)r->h);
        if (!data) return;
        int colours = r->nb_colors > 0 && r->nb_colors < 256 ? r->nb_colors : 256;
        memcpy(data, r->data[1], (size_t)colours * 4);
        for (int y = 0; y < r->h; y++) memcpy(data + 1024 + (size_t)y * (size_t)r->w, r->data[0] + (ptrdiff_t)y * r->linesize[0], (size_t)r->w);
        int k = out->at.count++;
        out->data[k] = data;
        out->at.x[k] = r->x; out->at.y[k] = r->y; out->at.w[k] = r->w; out->at.h[k] = r->h;
    }
}

static void decode_subtitle(Jp *j, AVCodecContext *ctx, AVPacket *pkt, unsigned generation) {
    AVSubtitle sub = {0};
    int got = 0;
    if (avcodec_decode_subtitle2(ctx, &sub, &got, pkt) < 0 || !got) return;
    double unit = av_q2d(ctx->pkt_timebase);
    if (pkt->pts != AV_NOPTS_VALUE || sub.pts != AV_NOPTS_VALUE) {
        double base = (pkt->pts != AV_NOPTS_VALUE ? pkt->pts * unit : (double)sub.pts / AV_TIME_BASE) - j->start;
        double start = base + sub.start_display_time / 1000.0;
        double end = sub.end_display_time > sub.start_display_time && sub.end_display_time != UINT32_MAX
            ? base + sub.end_display_time / 1000.0 : -1.0;
        if (subtitle_kind(ctx->codec_id) == 2) {
            // Up until the next one, which may be none, when the subtitle doesn't say. A file's own word for it isn't gone by.
            Picture picture = {0};
            picture.start = start;
            picture.end = end > start ? end : HUGE_VAL;
            read_picture(j, ctx, &sub, &picture);
            AcquireSRWLockExclusive(&j->lock);
            if (generation == j->subtitle_generation) {
                Picture *slot = &j->pictures[j->picture_next];
                for (int k = 0; k < PICTURE_PARTS; k++) free(slot->data[k]);
                picture.at.id = ++j->picture_id;
                *slot = picture;
                j->picture_next = (j->picture_next + 1) % MAX_PICTURES;
                if (j->picture_count < MAX_PICTURES) j->picture_count++;
                memset(picture.data, 0, sizeof picture.data);
            }
            ReleaseSRWLockExclusive(&j->lock);
            for (int k = 0; k < PICTURE_PARTS; k++) free(picture.data[k]);
        } else {
            if (end <= start && pkt->duration > 0) end = base + pkt->duration * unit;
            // Teletext says when a page goes by sending the next, or an empty one.
            int open = end <= start && ctx->codec_id == AV_CODEC_ID_DVB_TELETEXT;
            AcquireSRWLockExclusive(&j->lock);
            if (generation == j->subtitle_generation) {
                if (ctx->codec_id == AV_CODEC_ID_DVB_TELETEXT)
                    for (unsigned i = 0; i < j->cue_count; i++) if (j->cues[i].start < start && j->cues[i].end > start) j->cues[i].end = start;
                for (unsigned i = 0; i < sub.num_rects; i++) {
                    Cue *cue = &j->cues[j->cue_next];
                    if (!read_event(cue, sub.rects[i])) continue;
                    cue->start = start;
                    cue->end = end > start ? end : start + (open ? 15.0 : 4.0);
                    j->cue_next = (j->cue_next + 1) % MAX_CUES;
                    if (j->cue_count < MAX_CUES) j->cue_count++;
                }
            }
            ReleaseSRWLockExclusive(&j->lock);
        }
    }
    avsubtitle_free(&sub);
}

static DWORD WINAPI demux(void *arg) {
    Jp *j = (Jp *)arg;
    AVPacket *pkt = av_packet_alloc();
    if (!pkt) {
        AcquireSRWLockExclusive(&j->lock);
        j->failed = 1;
        ReleaseSRWLockExclusive(&j->lock);
        return 0;
    }
    AVCodecContext *subs = NULL;
    int subtitle = -1;
    unsigned generation = 0;
    while (!j->quit) {
        AcquireSRWLockExclusive(&j->lock);
        if (generation != j->subtitle_generation) {
            int next = j->selected_subtitle;
            generation = j->subtitle_generation;
            ReleaseSRWLockExclusive(&j->lock);
            avcodec_free_context(&subs);
            subtitle = next;
            subs = subtitle_decoder(j, subtitle);
            if (subs) {
                // The demux head may be a minute ahead of the displayed picture.
                // Replay the selected track's cached packets before reading any more.
                Queue replay = {0};
                AcquireSRWLockExclusive(&j->lock);
                if (generation == j->subtitle_generation) {
                    for (Node *n = j->subtitle_packets.head; n; n = n->next)
                        if (n->pkt && n->pkt->stream_index == subtitle) q_put(j, &replay, n->pkt);
                }
                ReleaseSRWLockExclusive(&j->lock);
                while (replay.head && !j->quit) {
                    AVPacket *p = q_take(&replay);
                    decode_subtitle(j, subs, p, generation);
                    av_packet_free(&p);
                }
                q_clear(&replay);
            }
            continue;
        }
        if (j->seek_req) {
            double t = j->seek_to;
            int forward = j->forward, serial = j->serial;
            j->seek_req = 0; j->read_to = 0; j->avg_base_time = -1;
            ReleaseSRWLockExclusive(&j->lock);
            int r = seek_keyframe(j, t, forward);
            AcquireSRWLockExclusive(&j->lock);
            if (serial == j->serial) { j->failed = r < 0; j->read_failed = 0; }
            WakeAllConditionVariable(&j->moved);
            ReleaseSRWLockExclusive(&j->lock);
            continue;
        }
        // Bound by both compressed memory and time. The packet cap protects streams without timestamps.
        double first = j->vq.head ? packet_time(j, j->vq.head->pkt) : -1.0;
        int full = j->vq.bytes + j->aq.bytes >= j->ahead_bytes || j->vq.count >= 3600 ||
            (first >= 0.0 && j->read_to - first >= j->ahead_seconds) || (j->vq.eof && j->aq.eof);
        // Paused for longer than there is memory for: what comes after is missed, and playing goes on from there.
        if (j->live) full = j->vq.bytes + j->aq.bytes >= j->ahead_bytes + j->back_bytes || (j->vq.eof && j->aq.eof);
        if (full) {
            int paused = j->paused;
            SleepConditionVariableSRW(&j->moved, &j->lock, 20, 0);
            int prefetch = !j->seek_req && !j->quit;
            int still_paused = paused && j->paused;
            ReleaseSRWLockExclusive(&j->lock);
            if (prefetch) cache_prefetch(j->cache, still_paused);
            continue;
        }
        ReleaseSRWLockExclusive(&j->lock);
        int r = av_read_frame(j->ic, pkt);
        AcquireSRWLockExclusive(&j->lock);
        // A seek can arrive while av_read_frame blocks, including on the final read.
        if (j->seek_req || j->quit) {
            ReleaseSRWLockExclusive(&j->lock);
            av_packet_unref(pkt);
            continue;
        }
        if (r < 0) {
            if (r == AVERROR_EOF) {
                if (!j->vq.eof) { q_put(j, &j->vq, NULL); j->vq.eof = 1; }
                if (!j->aq.eof) { q_put(j, &j->aq, NULL); j->aq.eof = 1; }
                WakeAllConditionVariable(&j->moved);
            } else if (r != AVERROR(EAGAIN)) {
                if (!j->failed) {
                    char error[AV_ERROR_MAX_STRING_SIZE];
                    av_strerror(r, error, sizeof error);
                    fprintf(stderr, "jasktv: demux read failed (%s)\n", error);
                    j->read_failed = 1;
                }
                j->failed = 1;
            }
            SleepConditionVariableSRW(&j->moved, &j->lock, 50, 0);
            ReleaseSRWLockExclusive(&j->lock);
            continue;
        }
        // It comes again: what couldn't be read a moment ago was only the connection.
        if (j->read_failed) j->failed = j->read_failed = 0;
        InterlockedAdd64(&j->bytes_read, pkt->size);
        if (pkt->stream_index == j->vi) {
            int64_t ts = pkt->pts != AV_NOPTS_VALUE ? pkt->pts : pkt->dts;
            if (ts != AV_NOPTS_VALUE) { double t = ts * av_q2d(j->time_bases[j->vi]) - j->start; if (t > j->read_to) j->read_to = t; }
            q_put(j, &j->vq, pkt); WakeAllConditionVariable(&j->moved);
            if (j->live) trim_history(j);
        }
        else if (pkt->stream_index == j->selected_audio) { q_put(j, &j->aq, pkt); WakeAllConditionVariable(&j->moved); }
        else if (j->ic->streams[pkt->stream_index]->codecpar->codec_type == AVMEDIA_TYPE_SUBTITLE
                 && subtitle_kind(j->ic->streams[pkt->stream_index]->codecpar->codec_id)) {
            q_put(j, &j->subtitle_packets, pkt);
            Queue *q = &j->subtitle_packets;
            while (q->head && (q->bytes > SUBTITLE_BYTES || q->count > SUBTITLE_PACKETS ||
                   packet_time(j, q->head->pkt) < j->read_to - (BACK_SECONDS + AHEAD_SECONDS))) discard_head(q);
        }
        ReleaseSRWLockExclusive(&j->lock);
        if (subs && pkt->stream_index == subtitle) decode_subtitle(j, subs, pkt, generation);
        av_packet_unref(pkt);
    }
    avcodec_free_context(&subs);
    av_packet_free(&pkt);
    return 0;
}

__declspec(dllexport) void jp_close(Jp *j) {
    if (!j) return;
    InterlockedExchange(&j->quit, 1);
    AcquireSRWLockExclusive(&j->lock); WakeAllConditionVariable(&j->moved); ReleaseSRWLockExclusive(&j->lock);
    if (j->thread) { WaitForSingleObject(j->thread, INFINITE); CloseHandle(j->thread); }
    // No readers remain. Release the provider connection before decoder teardown.
    avformat_close_input(&j->ic);
    cache_close(j->cache);
    q_clear(&j->vq); q_clear(&j->aq);
    q_clear(&j->video_history); q_clear(&j->audio_history);
    q_clear(&j->subtitle_packets);
    clear_cues(j);
    av_frame_free(&j->vframe); av_frame_free(&j->aframe);
    if (j->swr) swr_free(&j->swr);
    if (j->tap_swr) swr_free(&j->tap_swr);
    if (j->tap32_swr) swr_free(&j->tap32_swr);
    av_free(j->tap);
    av_free(j->tap_out);
    av_free(j->tap32);
    av_free(j->tap32_out);
    av_free(j->abuf);
    avfilter_graph_free(&j->tgraph); av_frame_free(&j->tframe); av_free(j->tbuf);
    if (j->adec) avcodec_free_context(&j->adec);
    gpu_free(j->gpu);
    if (j->vdec) avcodec_free_context(&j->vdec);
    if (j->hwdev) av_buffer_unref(&j->hwdev);
    if (j->cuda) av_buffer_unref(&j->cuda);
    q_clear(&j->replay); q_clear(&j->redo);
    avcodec_parameters_free(&j->vpar);
    if (j->audio_params) {
        for (unsigned i = 0; i < j->stream_count; i++) avcodec_parameters_free(&j->audio_params[i]);
    }
    free(j->audio_params);
    free(j->time_bases);
    if (j->winmm) {
        UINT (WINAPI *end)(UINT) = (UINT (WINAPI *)(UINT))(void *)GetProcAddress(j->winmm, "timeEndPeriod");
        if (end) end(1);
        FreeLibrary(j->winmm);
    }
    free(j);
}

static void *jp_open_impl(const char *url, double at, void *d3d11_device, int (*cancel)(void *), void *token, JpInfo *info, char *err, int errlen, const CacheHooks *hooks) {
    Jp *j = (Jp *)calloc(1, sizeof(Jp));
    if (!j) { err_text(err, errlen, "no player memory", 0); return NULL; }
    j->vi = j->ai = j->selected_subtitle = -1;
    j->ahead_bytes = AHEAD_BYTES; j->back_bytes = BACK_BYTES; j->ahead_seconds = AHEAD_SECONDS;
    j->tap_pts = -1.0;
    j->tap_enabled = 1;
    av_log_set_level(AV_LOG_QUIET);
    j->ic = avformat_alloc_context();
    if (!j->ic) { err_text(err, errlen, "no demuxer memory", 0); free(j); return NULL; }
    j->ic->interrupt_callback.callback = cancel;
    j->ic->interrupt_callback.opaque = token;
    InitializeSRWLock(&j->lock); InitializeSRWLock(&j->tap_lock); InitializeConditionVariable(&j->moved);
    // Windows sleeps in 15.6 ms steps by default. FFmpeg's D3D11VA decoder waits 2 ms (av_usleep) each time the GPU
    // says a surface is still busy, which became a whole step; at 1 ms it is close to the 2 ms meant. mpv does the same.
    j->winmm = LoadLibraryA("winmm.dll");
    if (j->winmm) {
        UINT (WINAPI *begin)(UINT) = (UINT (WINAPI *)(UINT))(void *)GetProcAddress(j->winmm, "timeBeginPeriod");
        if (!begin || begin(1) != 0) { FreeLibrary(j->winmm); j->winmm = NULL; }
    }
    avformat_network_init();
    AVDictionary *opts = NULL;
    av_dict_set(&opts, "reconnect", "1", 0);
    av_dict_set(&opts, "reconnect_on_network_error", "1", 0);
    av_dict_set(&opts, "reconnect_delay_max", "4", 0);
    av_dict_set(&opts, "rw_timeout", "15000000", 0);
    if (getenv("JASKTV_KEEPALIVE")) av_dict_set(&opts, "multiple_requests", "1", 0);
    ULONGLONG t0 = GetTickCount64();
    int r = hooks ? cache_open(j, url, &opts, hooks) : 0;
    if (r >= 0) r = avformat_open_input(&j->ic, url, NULL, &opts);
    timing(t0, "avformat_open_input");
    av_dict_free(&opts);
    if (r < 0) { err_text(err, errlen, "FFmpeg couldn't read the file", r); goto fail; }
    // TS can announce its tracks only after the first packets. HLS also needs the
    // timestamp origin before the playback clock starts.
    int looked = !strcmp(j->ic->iformat->name, "mpegts") || !strcmp(j->ic->iformat->name, "hls");
    if (looked) {
        j->ic->probesize = 2 << 20;
        j->ic->max_analyze_duration = AV_TIME_BASE;
        avformat_find_stream_info(j->ic, NULL);
    }
    j->vi = av_find_best_stream(j->ic, AVMEDIA_TYPE_VIDEO, -1, -1, NULL, 0);
    if (j->vi < 0) { err_text(err, errlen, "no video in the file", 0); goto fail; }
    // The default sound track, else FFmpeg's pick.
    int ai = -1;
    for (unsigned i = 0; i < j->ic->nb_streams; i++) {
        AVStream *s = j->ic->streams[i];
        if (s->codecpar->codec_type == AVMEDIA_TYPE_AUDIO && (s->disposition & AV_DISPOSITION_DEFAULT)) { ai = (int)i; break; }
    }
    if (ai < 0) ai = av_find_best_stream(j->ic, AVMEDIA_TYPE_AUDIO, -1, j->vi, NULL, 0);
    for (unsigned i = 0; i < j->ic->nb_streams; i++) {
        AVCodecParameters *params = j->ic->streams[i]->codecpar;
        if ((int)i != j->vi && params->codec_type != AVMEDIA_TYPE_AUDIO &&
            !(params->codec_type == AVMEDIA_TYPE_SUBTITLE && subtitle_kind(params->codec_id)))
            j->ic->streams[i]->discard = AVDISCARD_ALL;
    }
    // The container's header says what we need for MKV/MP4; a short look fills in the rest (TS, frame rates).
    j->ic->probesize = 2 << 20;
    j->ic->max_analyze_duration = AV_TIME_BASE / 2;
    AVStream *vs = j->ic->streams[j->vi];
    // Once for a stream: FFmpeg drops what it looks with at the end, and a second look at one it learnt nothing of reads
    // that and takes the whole app down.
    if (!looked && (vs->codecpar->width == 0 || (ai >= 0 && j->ic->streams[ai]->codecpar->sample_rate == 0))) { avformat_find_stream_info(j->ic, NULL); timing(t0, "find_stream_info"); }
    if (cancel && cancel(token)) { err_text(err, errlen, "closed", 0); goto fail; }
    if (vs->codecpar->width == 0) { err_text(err, errlen, "no picture in the stream", 0); goto fail; }
    j->start = j->ic->start_time != AV_NOPTS_VALUE ? (double)j->ic->start_time / AV_TIME_BASE : 0.0;

    j->vpar = avcodec_parameters_alloc();
    if (!j->vpar || avcodec_parameters_copy(j->vpar, vs->codecpar) < 0) goto fail;
    j->vtb = vs->time_base;
    j->d3d = (ID3D11Device *)d3d11_device;
    // JASKTV_DECODER=software skips the GPU, to compare.
    const char *want = getenv("JASKTV_DECODER");
    if (want && !strcmp(want, "software")) {
        if (open_software(j) < 0) { err_text(err, errlen, "the picture decoder didn't open", 0); goto fail; }
        goto decoder_ready;
    }
    // FFmpeg's own AV1 decoder is the one with D3D11VA; avcodec_find_decoder returns libdav1d (software) first.
    const AVCodec *vc = vs->codecpar->codec_id == AV_CODEC_ID_AV1 ? avcodec_find_decoder_by_name("av1") : NULL;
    if (!vc) vc = avcodec_find_decoder(vs->codecpar->codec_id);
    if (!vc) { err_text(err, errlen, "no decoder for the picture", 0); goto fail; }
    j->vdec = avcodec_alloc_context3(vc);
    if (!j->vdec || avcodec_parameters_to_context(j->vdec, vs->codecpar) < 0) goto fail;
    j->vdec->pkt_timebase = vs->time_base;
    j->hwdev = av_hwdevice_ctx_alloc(AV_HWDEVICE_TYPE_D3D11VA);
    if (!j->hwdev) goto fail;
    AVD3D11VADeviceContext *hw = (AVD3D11VADeviceContext *)((AVHWDeviceContext *)j->hwdev->data)->hwctx;
    hw->device = (ID3D11Device *)d3d11_device;
    ID3D11Device_AddRef(hw->device);
    r = av_hwdevice_ctx_init(j->hwdev);
    if (r < 0) { err_text(err, errlen, "the GPU decoder didn't start", r); goto fail; }
    j->vdec->hw_device_ctx = av_buffer_ref(j->hwdev);
    if (!j->vdec->hw_device_ctx) goto fail;
    j->vdec->opaque = j;
    j->vdec->get_format = pick_format;
    // Pictures the app holds on top of the decoder's own references: three decoded ahead, one waiting for its time
    // and two just copied out (freed late so the decoder doesn't reuse a surface the GPU is still reading).
    j->vdec->extra_hw_frames = 10;
    r = avcodec_open2(j->vdec, vc, NULL);
    if (r < 0) { err_text(err, errlen, "the picture decoder didn't open", r); goto fail; }
decoder_ready:
    timing(t0, "video decoder open");
    j->stream_count = j->ic->nb_streams;
    j->audio_params = calloc(j->stream_count, sizeof *j->audio_params);
    j->time_bases = calloc(j->stream_count, sizeof *j->time_bases);
    if (!j->audio_params || !j->time_bases) goto fail;
    for (unsigned i = 0; i < j->stream_count; i++) {
        AVStream *st = j->ic->streams[i];
        j->time_bases[i] = st->time_base;
        if (st->codecpar->codec_type != AVMEDIA_TYPE_AUDIO) continue;
        j->audio_params[i] = avcodec_parameters_alloc();
        if (!j->audio_params[i] || avcodec_parameters_copy(j->audio_params[i], st->codecpar) < 0) goto fail;
    }
    j->vframe = av_frame_alloc(); j->aframe = av_frame_alloc();

    if (!j->vframe || !j->aframe) goto fail;
    memset(info, 0, sizeof *info);
    // An MP4's length is only added up from its tracks by the look at its packets, which it is opened without.
    if (j->ic->duration <= 0) {
        int64_t longest = 0;
        for (unsigned i = 0; i < j->ic->nb_streams; i++) {
            AVStream *st = j->ic->streams[i];
            if (st->codecpar->codec_type != AVMEDIA_TYPE_VIDEO && st->codecpar->codec_type != AVMEDIA_TYPE_AUDIO) continue;
            if (st->disposition & AV_DISPOSITION_ATTACHED_PIC || st->duration <= 0) continue;
            int64_t end = av_rescale_q(st->duration, st->time_base, AV_TIME_BASE_Q);
            if (end > longest) longest = end;
        }
        if (longest > 0) j->ic->duration = longest;
    }
    info->duration = j->ic->duration > 0 ? (double)j->ic->duration / AV_TIME_BASE : 0.0;
    info->width = vs->codecpar->width; info->height = vs->codecpar->height;
    info->transfer = vs->codecpar->color_trc; info->primaries = vs->codecpar->color_primaries;
    info->matrix = vs->codecpar->color_space; info->full_range = vs->codecpar->color_range == AVCOL_RANGE_JPEG;
    info->audio_stream = ai >= 0 ? ai : -1;
    info->bit_rate = j->ic->bit_rate;
    snprintf(info->vcodec, sizeof info->vcodec, "%s", avcodec_get_name(vs->codecpar->codec_id));
    if (at > 0 && seek_keyframe(j, at, 0) < 0) {
        err_text(err, errlen, "couldn't resume playback", 0);
        goto fail;
    }
    return j;
fail:
    if (!err[0]) err_text(err, errlen, "couldn't allocate player resources", 0);
    jp_close(j);
    return NULL;
}

__declspec(dllexport) void *jp_open(const char *url, double at, void *device, int (*cancel)(void *), void *token, JpInfo *info, char *err, int errlen) {
    return jp_open_impl(url, at, device, cancel, token, info, err, errlen, NULL);
}

__declspec(dllexport) void *jp_open_cached(const char *url, double at, void *device, int (*cancel)(void *), void *token, JpInfo *info, char *err, int errlen, const CacheHooks *hooks) {
    return jp_open_impl(url, at, device, cancel, token, info, err, errlen, hooks);
}

// Rust has picked a track from the metadata snapshot. Open only that decoder.
__declspec(dllexport) void jp_set_tap_enabled(Jp *j, int enabled) {
    j->tap_enabled = enabled;
}

// Before jp_start or later for a Multiview memory rebalance; lock against the demux thread reading these limits.
__declspec(dllexport) void jp_set_memory(Jp *j, long long ahead, long long back, double seconds) {
    AcquireSRWLockExclusive(&j->lock);
    j->ahead_bytes = ahead; j->back_bytes = back; j->ahead_seconds = seconds;
    ReleaseSRWLockExclusive(&j->lock);
}

__declspec(dllexport) void jp_set_live(Jp *j) { j->live = 1; }

// From when to when a live stream is held. 0 when there's nothing to go back to.
__declspec(dllexport) int jp_held(Jp *j, double *from, double *to) {
    double first = -1.0;
    AcquireSRWLockShared(&j->lock);
    Queue *video[] = {&j->video_history, &j->vq};
    for (int i = 0; i < 2 && first < 0; i++)
        for (Node *n = video[i]->head; n && n->pkt; n = n->next)
            if ((n->pkt->flags & AV_PKT_FLAG_KEY) && (first = packet_time(j, n->pkt)) >= 0) break;
    *from = first; *to = j->read_to;
    ReleaseSRWLockShared(&j->lock);
    return first >= 0 && *to > first;
}

__declspec(dllexport) int jp_start(Jp *j, int audio) {
    char err[128];
    if (open_audio(j, audio, err, sizeof err) < 0) return -1;
    j->selected_audio = audio;
    j->avg_base_time = -1;
    j->avg_base_bytes = 0;
    j->thread = CreateThread(NULL, 0, demux, j, 0, NULL);
    return j->thread != NULL;
}

// Waits up to `ms` for a packet from `q`; 1 with *out (NULL marks the end), 0 on timeout.
static int take(Jp *j, Queue *q, int ms, AVPacket **out, int serial) {
    AcquireSRWLockExclusive(&j->lock);
    if (!q->head && ms > 0) SleepConditionVariableSRW(&j->moved, &j->lock, (DWORD)ms, 0);
    int got = q->head != NULL && serial == j->serial;
    if (got) {
        *out = q_take(q);
        if (*out) {
            q_put(j, q == &j->vq ? &j->video_history : &j->audio_history, *out);
            trim_history(j);
        }
        WakeAllConditionVariable(&j->moved);
    }
    ReleaseSRWLockExclusive(&j->lock);
    return got;
}

// A picture jp_copy_planes can write out: planar or two-plane YUV in memory, 8 to 16 bits, any chroma subsampling.
static int writable(const AVFrame *f, int *wide) {
    const AVPixFmtDescriptor *d = av_pix_fmt_desc_get(f->format);
    if (f->format == AV_PIX_FMT_CUDA && f->hw_frames_ctx) d = av_pix_fmt_desc_get(((AVHWFramesContext *)f->hw_frames_ctx->data)->sw_format);
    if (!d || (d->flags & (AV_PIX_FMT_FLAG_RGB | AV_PIX_FMT_FLAG_BE | AV_PIX_FMT_FLAG_PAL | AV_PIX_FMT_FLAG_BITSTREAM))) return 0;
    if ((d->flags & AV_PIX_FMT_FLAG_HWACCEL) || d->nb_components < 3 || d->comp[0].depth < 8 || d->comp[0].depth > 16) return 0;
    if (d->comp[0].plane != 0 || d->comp[1].plane == 0 || d->log2_chroma_w > 1 || d->log2_chroma_h > 1) return 0;
    *wide = d->comp[0].depth > 8;
    return 1;
}

// Keep a COM reference until the presentation thread releases this picture, including
// when a stream changes size and gpu_release_sized drops the pool's references.
static void release_texture(void *opaque, uint8_t *data) {
    (void)opaque;
    ID3D11Texture2D_Release((ID3D11Texture2D *)data);
}

static AVFrame *retain_texture(ID3D11Texture2D *texture) {
    AVFrame *frame = av_frame_alloc();
    if (!frame) return NULL;
    ID3D11Texture2D_AddRef(texture);
    frame->buf[0] = av_buffer_create((uint8_t *)texture, 1, release_texture, NULL, 0);
    if (!frame->buf[0]) {
        ID3D11Texture2D_Release(texture);
        av_frame_free(&frame);
    }
    return frame;
}

// Whether a picture is one flat colour. A channel can be "on" and send black, picture after picture, which nothing about
// its bytes tells for sure; a real one, however dark, varies across the screen. -1: it couldn't be looked at.
static int one_colour(const AVFrame *f) {
    AVFrame *copy = NULL;
    if (f->hw_frames_ctx) {
        copy = av_frame_alloc();
        if (!copy || av_hwframe_transfer_data(copy, f, 0) < 0) { av_frame_free(&copy); return -1; }
        f = copy;
    }
    const AVPixFmtDescriptor *d = av_pix_fmt_desc_get(f->format);
    int flat = -1;
    if (d && f->data[0] && !(d->flags & AV_PIX_FMT_FLAG_HWACCEL) && d->comp[0].plane == 0 && f->width >= 64 && f->height >= 36) {
        int bits = d->comp[0].depth + d->comp[0].shift - 8;
        double sum = 0, squares = 0;
        for (int y = 0; y < 36; y++) for (int x = 0; x < 64; x++) {
            const uint8_t *row = f->data[0] + (ptrdiff_t)((2 * y + 1) * f->height / 72) * f->linesize[0];
            int at = (2 * x + 1) * f->width / 128;
            double v = d->comp[0].depth > 8 ? ((const uint16_t *)row)[at] >> bits : row[at * d->comp[0].step];
            sum += v; squares += v * v;
        }
        double n = 64.0 * 36.0, mean = sum / n;
        flat = squares / n - mean * mean < 4.0;
    }
    av_frame_free(&copy);
    return flat;
}

// A live stream's first pictures are looked at, one a second: a picture settles it, five of one colour are black.
static void look_for_black(Jp *j) {
    ULONGLONG now = GetTickCount64();
    if (j->black || now < j->black_at) return;
    j->black_at = now + 1000;
    int flat = one_colour(j->vframe);
    if (flat == 0) InterlockedExchange(&j->black, 1);
    else if (flat < 0 ? ++j->black_missed >= 5 : ++j->black_seen >= 5) InterlockedExchange(&j->black, flat < 0 ? 1 : 2);
}
__declspec(dllexport) void jp_watch_black(Jp *j) { j->black_watch = 1; }
// 0: not settled, 1: there's a picture (or no telling), 2: black.
__declspec(dllexport) int jp_black(Jp *j) { return (int)j->black; }

// Whether pictures ended because nothing more could be read.
__declspec(dllexport) int jp_read_failed(Jp *j) { return j->read_failed; }

// The next picture: 1 (fills *out), 0 (none yet), -1 (the end), -2 (decoder error, or jp_read_failed).
__declspec(dllexport) int jp_next_video(Jp *j, JpVideo *out, int ms) {
    for (int spins = 0; spins < 64; spins++) {
        AcquireSRWLockShared(&j->lock);
        int serial = j->serial, failed = j->failed;
        ReleaseSRWLockShared(&j->lock);
        out->serial = serial;
        if (serial != j->vserial) {
            avcodec_flush_buffers(j->vdec); j->vserial = serial;
            q_clear(&j->replay); q_clear(&j->redo);
            InterlockedExchange(&j->behind, 0);
        }
        int r = avcodec_receive_frame(j->vdec, j->vframe);
        if (r == 0) {
            if (!j->decided) { j->decided = 1; q_clear(&j->replay); }
            if (j->black_watch) look_for_black(j);
            int64_t ts = j->vframe->best_effort_timestamp != AV_NOPTS_VALUE ? j->vframe->best_effort_timestamp : j->vframe->pts;
            double pts = ts == AV_NOPTS_VALUE ? 0.0 : ts * av_q2d(j->time_bases[j->vi]) - j->start;
            int wide = 0;
            ID3D11Texture2D *copied = NULL;
            if (j->vframe->format == AV_PIX_FMT_D3D11) {
                out->kind = 0;
                out->texture = j->vframe->data[0];
                out->slice = (int)(intptr_t)j->vframe->data[1];
                InterlockedExchange(&j->path, 1);
            } else if (j->vframe->format == AV_PIX_FMT_CUDA && writable(j->vframe, &wide) && (copied = gpu_picture(j, j->vframe))) {
                // Copied on the GPU: the frame can go back to the decoder now.
                out->kind = 0; out->wide = wide;
                out->texture = copied; out->slice = 0;
                InterlockedExchange(&j->path, 4);
            } else if (writable(j->vframe, &wide)) {
                out->kind = 1; out->wide = wide;
                out->texture = NULL; out->slice = 0;
                InterlockedExchange(&j->path, j->vframe->format == AV_PIX_FMT_CUDA ? 2 : 3);
            } else { av_frame_unref(j->vframe); return -2; }
            out->width = j->vframe->width; out->height = j->vframe->height;
            out->pts = pts;
            {
                AVRational sar = av_guess_sample_aspect_ratio(j->ic, j->ic->streams[j->vi], j->vframe);
                out->pixel_ratio = sar.num > 0 && sar.den > 0 ? (float)av_q2d(sar) : 1.0f;
            }
            {
                AVFrame *f = j->vframe; AVCodecContext *d = j->vdec;
                out->transfer = f->color_trc != AVCOL_TRC_UNSPECIFIED ? f->color_trc : d->color_trc;
                out->primaries = f->color_primaries != AVCOL_PRI_UNSPECIFIED ? f->color_primaries : d->color_primaries;
                out->matrix = f->colorspace != AVCOL_SPC_UNSPECIFIED ? f->colorspace : d->colorspace;
                out->full_range = (f->color_range != AVCOL_RANGE_UNSPECIFIED ? f->color_range : d->color_range) == AVCOL_RANGE_JPEG;
                out->peak_nits = 0;
                AVFrameSideData *sd = av_frame_get_side_data(f, AV_FRAME_DATA_CONTENT_LIGHT_LEVEL);
                if (sd) out->peak_nits = (float)((AVContentLightMetadata *)sd->data)->MaxCLL;
                if (out->peak_nits <= 0 && (sd = av_frame_get_side_data(f, AV_FRAME_DATA_MASTERING_DISPLAY_METADATA))) {
                    AVMasteringDisplayMetadata *m = (AVMasteringDisplayMetadata *)sd->data;
                    if (m->has_luminance) out->peak_nits = (float)av_q2d(m->max_luminance);
                }
            }
            if (copied) {
                out->frame = retain_texture(copied);
                av_frame_unref(j->vframe);
                return out->frame ? 1 : -2;
            }
            out->frame = av_frame_clone(j->vframe);
            av_frame_unref(j->vframe);
            return out->frame ? 1 : -2;
        }
        if (r == AVERROR_EOF) return -1;
        if (r != AVERROR(EAGAIN)) return -2;
        // Packets the old decoder saw first, after a switch to software.
        AVPacket *p = NULL;
        if (j->redo.head) p = q_take(&j->redo);
        // Reading has stopped: only when all that was read has been shown.
        else if (!take(j, &j->vq, failed ? 0 : ms, &p, serial)) return failed ? -2 : 0;
        int behind = (int)j->behind;
        if (behind != j->skipping) {
            j->vdec->skip_frame = behind ? AVDISCARD_NONREF : AVDISCARD_DEFAULT;
            j->skipping = behind;
        }
        r = avcodec_send_packet(j->vdec, p);
        if (j->want_sw && !j->is_sw) {
            if (open_software(j) < 0) { av_packet_free(&p); return -2; }
            // Send it all again: the kept packets, this one, then any still waiting.
            q_push_front(&j->redo, p);
            if (j->replay.head) {
                j->replay.tail->next = j->redo.head;
                j->replay.tail = j->redo.tail;
                j->replay.count += j->redo.count; j->replay.bytes += j->redo.bytes;
                j->redo = j->replay;
                memset(&j->replay, 0, sizeof j->replay);
            }
            continue;
        }
        if (r == AVERROR(EAGAIN)) { q_push_front(&j->redo, p); continue; }
        if (!j->decided && !j->is_sw) {
            if (j->replay.count < 600) q_put(j, &j->replay, p);
            else { j->decided = 1; q_clear(&j->replay); }
        }
        av_packet_free(&p);
        if (r < 0) return -2;
    }
    return 0;
}

// Row helpers for write_planes. With SSE2 (every x64 CPU) they move 8 or 16 samples at a time; the plain loops after
// each block finish the row, and are the whole job elsewhere. A 4K 12-bit picture is about 25 MB in and 25 MB out.
#define JP_PUT(at, v) _mm_storeu_si128((__m128i *)(at), (v))
// o[i] = s[i] << up (10/12-bit samples to P010's high bits).
static void row_shl16(const uint16_t *s, uint16_t *o, int n, int up) {
    int i = 0;
#ifdef JP_SSE2
    __m128i k = _mm_cvtsi32_si128(up);
    for (; i + 16 <= n; i += 16) {
        __m128i a = _mm_loadu_si128((const __m128i *)(s + i)), b = _mm_loadu_si128((const __m128i *)(s + i + 8));
        JP_PUT(o + i, _mm_sll_epi16(a, k));
        JP_PUT(o + i + 8, _mm_sll_epi16(b, k));
    }
#endif
    for (; i < n; i++) o[i] = (uint16_t)(s[i] << up);
}

// o = u0 v0 u1 v1 … shifted up: n pairs from separate Cb and Cr rows.
static void row_weave16(const uint16_t *u, const uint16_t *v, uint16_t *o, int n, int up) {
    int i = 0;
#ifdef JP_SSE2
    __m128i k = _mm_cvtsi32_si128(up);
    for (; i + 8 <= n; i += 8) {
        __m128i a = _mm_sll_epi16(_mm_loadu_si128((const __m128i *)(u + i)), k);
        __m128i b = _mm_sll_epi16(_mm_loadu_si128((const __m128i *)(v + i)), k);
        JP_PUT(o + 2 * i, _mm_unpacklo_epi16(a, b));
        JP_PUT(o + 2 * i + 8, _mm_unpackhi_epi16(a, b));
    }
#endif
    for (; i < n; i++) { o[2 * i] = (uint16_t)(u[i] << up); o[2 * i + 1] = (uint16_t)(v[i] << up); }
}

static void row_weave8(const uint8_t *u, const uint8_t *v, uint8_t *o, int n) {
    int i = 0;
#ifdef JP_SSE2
    for (; i + 16 <= n; i += 16) {
        __m128i a = _mm_loadu_si128((const __m128i *)(u + i)), b = _mm_loadu_si128((const __m128i *)(v + i));
        JP_PUT(o + 2 * i, _mm_unpacklo_epi8(a, b));
        JP_PUT(o + 2 * i + 16, _mm_unpackhi_epi8(a, b));
    }
#endif
    for (; i < n; i++) { o[2 * i] = u[i]; o[2 * i + 1] = v[i]; }
}

// 4:2:2 to 4:2:0: the rounded mean of two chroma rows, n samples, shifted up (exactly (a + b + 1) >> 1).
static void row_mean2_16(const uint16_t *a, const uint16_t *b, uint16_t *o, int n) {
    int i = 0;
#ifdef JP_SSE2
    for (; i + 8 <= n; i += 8)
        _mm_storeu_si128((__m128i *)(o + i), _mm_avg_epu16(_mm_loadu_si128((const __m128i *)(a + i)), _mm_loadu_si128((const __m128i *)(b + i))));
#endif
    for (; i < n; i++) o[i] = (uint16_t)((a[i] + b[i] + 1) >> 1);
}

static void row_mean2_8(const uint8_t *a, const uint8_t *b, uint8_t *o, int n) {
    int i = 0;
#ifdef JP_SSE2
    for (; i + 16 <= n; i += 16)
        _mm_storeu_si128((__m128i *)(o + i), _mm_avg_epu8(_mm_loadu_si128((const __m128i *)(a + i)), _mm_loadu_si128((const __m128i *)(b + i))));
#endif
    for (; i < n; i++) o[i] = (uint8_t)((a[i] + b[i] + 1) >> 1);
}

// 4:4:4 to 4:2:0: the rounded mean of each 2×2 block, n outputs from 2n samples of two rows. Samples of at most 14
// bits, so the sums fit.
static void row_box16(const uint16_t *a, const uint16_t *b, uint16_t *o, int n) {
    int i = 0;
#ifdef JP_SSE2
    __m128i one = _mm_set1_epi16(1), two = _mm_set1_epi32(2);
    for (; i + 8 <= n; i += 8) {
        __m128i lo = _mm_add_epi16(_mm_loadu_si128((const __m128i *)(a + 2 * i)), _mm_loadu_si128((const __m128i *)(b + 2 * i)));
        __m128i hi = _mm_add_epi16(_mm_loadu_si128((const __m128i *)(a + 2 * i + 8)), _mm_loadu_si128((const __m128i *)(b + 2 * i + 8)));
        lo = _mm_srai_epi32(_mm_add_epi32(_mm_madd_epi16(lo, one), two), 2);
        hi = _mm_srai_epi32(_mm_add_epi32(_mm_madd_epi16(hi, one), two), 2);
        _mm_storeu_si128((__m128i *)(o + i), _mm_packs_epi32(lo, hi));
    }
#endif
    for (; i < n; i++) o[i] = (uint16_t)((a[2 * i] + a[2 * i + 1] + b[2 * i] + b[2 * i + 1] + 2) >> 2);
}

static void keep_buffer(void *opaque, uint8_t *data) { (void)opaque; (void)data; }

// Writes a kind-1 picture out as tight 4:2:0 planes at w×h (even, at most the picture's size): NV12 (y w×h bytes, uv
// w×h/2) or, for `wide`, P010's layout (twice that, 16-bit samples in the high bits).
static void write_planes(const AVFrame *f, uint8_t *y, uint8_t *uv, int w, int h, int wide) {
    const AVPixFmtDescriptor *d = av_pix_fmt_desc_get(f->format);
    const AVComponentDescriptor *cy = &d->comp[0], *cu = &d->comp[1], *cv = &d->comp[2];
    int bits = cy->depth, up = wide ? 16 - bits : 0, cw = d->log2_chroma_w, ch = d->log2_chroma_h;
    // Separate Cb and Cr planes of whole samples (the yuv4xxp formats software decoders give): the fast rows.
    int planar = cu->plane != cv->plane && !cu->offset && !cv->offset && !cu->shift && !cv->shift
        && cu->step == (wide ? 2 : 1) && cv->step == cu->step;
    int fast = planar && ((cw == 1 && ch == 1) || (cw == 1 && ch == 0) || (cw == 0 && ch == 0 && (!wide || bits <= 14)));
    uint8_t *scratch = fast && !(cw == 1 && ch == 1) ? av_malloc((size_t)w * 2 * (wide ? 2 : 1)) : NULL;
    if (fast && !(cw == 1 && ch == 1) && !scratch) fast = 0;
    // Samples are 1 or 2 bytes (step); some formats keep them in high bits already (shift).
    if (!wide) {
        for (int r = 0; r < h; r++) {
            const uint8_t *s = f->data[0] + (size_t)r * f->linesize[0];
            uint8_t *o = y + (size_t)r * w;
            if (cy->step == 1) memcpy(o, s, (size_t)w);
            else for (int c = 0; c < w; c++) o[c] = s[c * cy->step + cy->offset];
        }
    } else {
        for (int r = 0; r < h; r++) {
            const uint16_t *s = (const uint16_t *)(f->data[0] + (size_t)r * f->linesize[0]) + cy->offset / 2;
            uint16_t *o = (uint16_t *)y + (size_t)r * w;
            int st = cy->step / 2;
            if (cy->shift + bits == 16 && st == 1) memcpy(o, s, (size_t)w * 2);
            else if (st == 1 && cy->shift == 0) row_shl16(s, o, w, up);
            else for (int c = 0; c < w; c++) o[c] = (uint16_t)((s[c * st] >> cy->shift) << up);
        }
    }
    // Chroma: each 2×2 block of the picture gets the mean of the source chroma samples it covers (one for 4:2:0).
    for (int r = 0; r < h / 2; r++) {
        int r0 = (2 * r) >> ch, r1 = (2 * r + 1) >> ch;
        const uint8_t *u0 = f->data[cu->plane] + (size_t)r0 * f->linesize[cu->plane], *u1 = f->data[cu->plane] + (size_t)r1 * f->linesize[cu->plane];
        const uint8_t *v0 = f->data[cv->plane] + (size_t)r0 * f->linesize[cv->plane], *v1 = f->data[cv->plane] + (size_t)r1 * f->linesize[cv->plane];
        int n = w / 2;
        if (fast && !wide) {
            uint8_t *o = uv + (size_t)r * w, *mu = scratch, *mv = scratch + n;
            if (cw == 1 && ch == 1) row_weave8(u0, v0, o, n);
            else if (ch == 0 && cw == 1) { row_mean2_8(u0, u1, mu, n); row_mean2_8(v0, v1, mv, n); row_weave8(mu, mv, o, n); }
            else {
                for (int c = 0; c < n; c++) {
                    mu[c] = (uint8_t)((u0[2 * c] + u0[2 * c + 1] + u1[2 * c] + u1[2 * c + 1] + 2) >> 2);
                    mv[c] = (uint8_t)((v0[2 * c] + v0[2 * c + 1] + v1[2 * c] + v1[2 * c + 1] + 2) >> 2);
                }
                row_weave8(mu, mv, o, n);
            }
            continue;
        }
        if (fast) {
            uint16_t *o = (uint16_t *)uv + (size_t)r * w, *mu = (uint16_t *)scratch, *mv = mu + n;
            const uint16_t *a = (const uint16_t *)u0, *b = (const uint16_t *)u1, *c = (const uint16_t *)v0, *e = (const uint16_t *)v1;
            if (cw == 1 && ch == 1) row_weave16(a, c, o, n, up);
            else {
                if (ch == 0 && cw == 1) { row_mean2_16(a, b, mu, n); row_mean2_16(c, e, mv, n); }
                else { row_box16(a, b, mu, n); row_box16(c, e, mv, n); }
                row_weave16(mu, mv, o, n, up);
            }
            continue;
        }
        if (!wide) {
            uint8_t *o = uv + (size_t)r * w;
            if (cw == 1 && ch == 1 && cu->plane == cv->plane && cu->step == 2 && cu->offset == 0 && cv->offset == 1) memcpy(o, u0, (size_t)w);
            else if (cw == 1 && ch == 1) {
                for (int c = 0; c < n; c++) { o[2 * c] = u0[c * cu->step + cu->offset]; o[2 * c + 1] = v0[c * cv->step + cv->offset]; }
            } else for (int c = 0; c < n; c++) {
                int a = (2 * c) >> cw, b = (2 * c + 1) >> cw;
                o[2 * c] = (uint8_t)((u0[a * cu->step + cu->offset] + u0[b * cu->step + cu->offset] + u1[a * cu->step + cu->offset] + u1[b * cu->step + cu->offset] + 2) >> 2);
                o[2 * c + 1] = (uint8_t)((v0[a * cv->step + cv->offset] + v0[b * cv->step + cv->offset] + v1[a * cv->step + cv->offset] + v1[b * cv->step + cv->offset] + 2) >> 2);
            }
        } else {
            uint16_t *o = (uint16_t *)uv + (size_t)r * w;
            #define S(row, comp, i) ((((const uint16_t *)((row) + (comp)->offset))[(i) * ((comp)->step / 2)]) >> (comp)->shift)
            if (cw == 1 && ch == 1) {
                if (cu->plane == cv->plane && cu->step == 4 && cu->shift + bits == 16) memcpy(o, u0, (size_t)w * 2);
                else for (int c = 0; c < n; c++) { o[2 * c] = (uint16_t)(S(u0, cu, c) << up); o[2 * c + 1] = (uint16_t)(S(v0, cv, c) << up); }
            } else for (int c = 0; c < n; c++) {
                int a = (2 * c) >> cw, b = (2 * c + 1) >> cw;
                o[2 * c] = (uint16_t)(((S(u0, cu, a) + S(u0, cu, b) + S(u1, cu, a) + S(u1, cu, b) + 2) >> 2) << up);
                o[2 * c + 1] = (uint16_t)(((S(v0, cv, a) + S(v0, cv, b) + S(v1, cv, a) + S(v1, cv, b) + 2) >> 2) << up);
            }
            #undef S
        }
    }
    av_free(scratch);
}

__declspec(dllexport) int jp_copy_planes(void *frame, uint8_t *y, uint8_t *uv, int w, int h, int wide) {
    AVFrame *f = (AVFrame *)frame;
    if (f->format != AV_PIX_FMT_CUDA) { write_planes(f, y, uv, w, h, wide); return 0; }
    AVFrame *t = av_frame_alloc();
    if (!t) return -1;
    enum AVPixelFormat sw = ((AVHWFramesContext *)f->hw_frames_ctx->data)->sw_format;
    int r;
    // NVDEC's NV12/P010/P016 is already the layout Rust wants: copy straight into its buffers.
    if ((sw == AV_PIX_FMT_NV12 || sw == AV_PIX_FMT_P010 || sw == AV_PIX_FMT_P016) && f->width == w && f->height == h) {
        int bpc = sw == AV_PIX_FMT_NV12 ? 1 : 2;
        t->format = sw; t->width = w; t->height = h;
        t->data[0] = y; t->linesize[0] = w * bpc;
        t->data[1] = uv; t->linesize[1] = w * bpc;
        t->buf[0] = av_buffer_create(y, (size_t)w * h * bpc, keep_buffer, NULL, 0);
        r = t->buf[0] ? av_hwframe_transfer_data(t, f, 0) : -1;
    } else {
        r = av_hwframe_transfer_data(t, f, 0);
        if (r >= 0) write_planes(t, y, uv, w, h, wide);
    }
    av_frame_free(&t);
    return r < 0 ? -1 : 0;
}

// While `on`, the decoder skips pictures no other picture refers to (mpv's decoder frame drop): when the player keeps
// dropping late pictures, decoding fewer lets it catch up instead of falling further behind. Any thread.
__declspec(dllexport) void jp_behind(Jp *j, int on) { InterlockedExchange(&j->behind, on != 0); }

// How pictures are being decoded: 0 not yet, 1 D3D11VA, 2 NVDEC copied through memory, 3 software (*threads),
// 4 NVDEC copied on the GPU.
__declspec(dllexport) int jp_decoder(Jp *j, int *threads) {
    *threads = (int)j->threads;
    return (int)j->path;
}

__declspec(dllexport) void jp_release_video(void *frame) {
    AVFrame *f = (AVFrame *)frame;
    av_frame_free(&f);
}

// The next stretch of sound as 48 kHz stereo float (*data valid until the next call): its frame count, 0 (none
// yet), -1 (the end) or -2 (no sound). *pts is its start, *serial the seek it belongs to.

// An atempo graph for 48 kHz stereo float at j->tempo_milli: speed without changing pitch.
static int open_tempo(Jp *j) {
    avfilter_graph_free(&j->tgraph);
    j->tsrc = j->tsink = NULL;
    if (j->tempo_milli == 1000) return 0;
    char args[160], tempo[32];
    j->tgraph = avfilter_graph_alloc();
    if (!j->tgraph) return -1;
    snprintf(args, sizeof args, "sample_rate=48000:sample_fmt=flt:channel_layout=stereo:time_base=1/48000");
    snprintf(tempo, sizeof tempo, "tempo=%.3f", j->tempo_milli / 1000.0);
    AVFilterContext *at = NULL;
    if (avfilter_graph_create_filter(&j->tsrc, avfilter_get_by_name("abuffer"), "in", args, NULL, j->tgraph) < 0
        || avfilter_graph_create_filter(&at, avfilter_get_by_name("atempo"), "tempo", tempo, NULL, j->tgraph) < 0
        || avfilter_graph_create_filter(&j->tsink, avfilter_get_by_name("abuffersink"), "out", NULL, NULL, j->tgraph) < 0
        || avfilter_link(j->tsrc, 0, at, 0) < 0 || avfilter_link(at, 0, j->tsink, 0) < 0
        || avfilter_graph_config(j->tgraph, NULL) < 0) { avfilter_graph_free(&j->tgraph); return -1; }
    if (!j->tframe) j->tframe = av_frame_alloc();
    return j->tframe ? 0 : -1;
}

// Runs n resampled frames in j->abuf through atempo; returns the frames now in j->tbuf (0 while it fills).
static int run_tempo(Jp *j, int n) {
    AVFrame *in = av_frame_alloc();
    if (!in) return -1;
    in->format = AV_SAMPLE_FMT_FLT; in->sample_rate = 48000; in->nb_samples = n;
    av_channel_layout_default(&in->ch_layout, 2);
    if (av_frame_get_buffer(in, 0) < 0) { av_frame_free(&in); return -1; }
    memcpy(in->data[0], j->abuf, (size_t)n * 2 * sizeof(float));
    int r = av_buffersrc_add_frame(j->tsrc, in);
    av_frame_free(&in);
    if (r < 0) return -1;
    int got = 0;
    while (av_buffersink_get_frame(j->tsink, j->tframe) >= 0) {
        int k = j->tframe->nb_samples;
        if (got + k > j->tbuf_cap) {
            int cap = (got + k) * 2;
            float *b = av_realloc(j->tbuf, (size_t)cap * 2 * sizeof(float));
            if (!b) { av_frame_unref(j->tframe); return -1; }
            j->tbuf = b; j->tbuf_cap = cap;
        }
        memcpy(j->tbuf + (size_t)got * 2, j->tframe->data[0], (size_t)k * 2 * sizeof(float));
        got += k;
        av_frame_unref(j->tframe);
    }
    return got;
}

// Bytes read so far, the latest video time read (seconds), the video's frame rate, and an estimate of
// the seconds of contiguous cached media ahead of the demuxer's byte position (the disk runway beyond
// RAM). The byte-to-seconds conversion assumes a constant bitrate, so callers must not show it as exact.
__declspec(dllexport) void jp_stats(Jp *j, long long *bytes, double *read_to, double *fps, double *disk_ahead, long long *ram_bytes) {
    *bytes = j->bytes_read;
    AcquireSRWLockShared(&j->lock);
    *read_to = j->read_to;
    *ram_bytes = j->vq.bytes + j->aq.bytes;
    ReleaseSRWLockShared(&j->lock);
    AVRational r = j->ic->streams[j->vi]->avg_frame_rate;
    *fps = r.den ? av_q2d(r) : 0.0;
    *disk_ahead = 0.0;
    CacheIO *c = j->cache;
    if (c && c->enabled && c->size > 0 && j->ic->duration != AV_NOPTS_VALUE) {
        // Snapshot both ends atomically: ahead_end is maintained on the demux thread.
        int64_t ahead_end = (int64_t)InterlockedCompareExchange64(&c->ahead_end, 0, 0);
        int64_t ahead_bytes = ahead_end - c->position;
        if (ahead_bytes > 0) {
            double dur = (double)j->ic->duration / (double)AV_TIME_BASE;
            if (dur > 0.0) *disk_ahead = (double)ahead_bytes * dur / (double)c->size;
        }
    }
}

__declspec(dllexport) void jp_set_paused(Jp *j, int paused) {
    InterlockedExchange(&j->paused, paused);
    WakeAllConditionVariable(&j->moved);
}

__declspec(dllexport) void jp_cache_stats(Jp *j, long long *network, long long *cached, long long *size) {
    *network = j->cache ? j->network_bytes : -1;
    *cached = j->cached_bytes;
    *size = j->cache && j->cache->enabled ? j->cache->size : 0;
}

// The fingerprint tap: segment generation, samples written in it, and a copy-out.
__declspec(dllexport) unsigned jp_tap_gen(Jp *j) {
    AcquireSRWLockShared(&j->tap_lock);
    unsigned g = j->tap_gen;
    ReleaseSRWLockShared(&j->tap_lock);
    return g;
}

__declspec(dllexport) long long jp_tap_total(Jp *j) {
    AcquireSRWLockShared(&j->tap_lock);
    long long t = (long long)j->tap_total;
    ReleaseSRWLockShared(&j->tap_lock);
    return t;
}

// Copies n held samples starting at segment offset `from` out of a ring: at most two
// memcpy runs (to the ring end, then from its start), identical bytes to indexing
// sample-by-sample with a modulo. Callers hold tap_lock and have clamped `from` to
// the held range, so `ring` is allocated whenever n > 0 (append allocates before
// publishing any sample). The copy stays under the lock: the writer must not
// overwrite a sample half-read.
static void tap_copy(const short *ring, unsigned long long cap, unsigned long long from, short *out, long long n) {
    unsigned long long pos = from % cap;
    unsigned long long first = cap - pos < (unsigned long long)n ? cap - pos : (unsigned long long)n;
    memcpy(out, ring + pos, (size_t)first * sizeof(short));
    if ((unsigned long long)n > first) memcpy(out + first, ring, (size_t)((unsigned long long)n - first) * sizeof(short));
}

// Copies up to `max` samples from segment offset `from`. Samples overwritten by the ring are skipped:
// the caller resyncs from jp_tap_total when `from` falls behind what the ring still holds.
__declspec(dllexport) long long jp_tap_read(Jp *j, long long from, short *out, long long max) {
    if (!out || max <= 0) return 0;
    AcquireSRWLockShared(&j->tap_lock);
    unsigned long long total = j->tap_total;
    unsigned long long first = total > TAP_CAP ? total - TAP_CAP : 0;
    if ((unsigned long long)from < first) from = (long long)first;
    if ((unsigned long long)from > total) from = (long long)total;
    long long avail = (long long)(total - (unsigned long long)from);
    long long n = avail < max ? avail : max;
    if (n > 0) tap_copy(j->tap, TAP_CAP, (unsigned long long)from, out, n);
    ReleaseSRWLockShared(&j->tap_lock);
    return n;
}

// The fingerprint tap: atomic snapshot of generation, 8 kHz & 32 kHz totals, and first-sample PTS.
__declspec(dllexport) void jp_tap_state(Jp *j, unsigned *gen, long long *total, long long *total32, double *pts) {
    AcquireSRWLockShared(&j->tap_lock);
    if (gen) *gen = j->tap_gen;
    if (total) *total = (long long)j->tap_total;
    if (total32) *total32 = (long long)j->tap32_total;
    if (pts) *pts = j->tap_pts;
    ReleaseSRWLockShared(&j->tap_lock);
}

// The 32 kHz tap (same generation as jp_tap_gen): its total, and a copy-out.
__declspec(dllexport) long long jp_tap32_total(Jp *j) {
    AcquireSRWLockShared(&j->tap_lock);
    long long t = (long long)j->tap32_total;
    ReleaseSRWLockShared(&j->tap_lock);
    return t;
}

__declspec(dllexport) long long jp_tap32_read(Jp *j, long long from, short *out, long long max) {
    if (!out || max <= 0) return 0;
    AcquireSRWLockShared(&j->tap_lock);
    unsigned long long total = j->tap32_total;
    unsigned long long first = total > TAP32_CAP ? total - TAP32_CAP : 0;
    if ((unsigned long long)from < first) from = (long long)first;
    if ((unsigned long long)from > total) from = (long long)total;
    long long avail = (long long)(total - (unsigned long long)from);
    long long n = avail < max ? avail : max;
    if (n > 0) tap_copy(j->tap32, TAP32_CAP, (unsigned long long)from, out, n);
    ReleaseSRWLockShared(&j->tap_lock);
    return n;
}

__declspec(dllexport) void jp_set_speed(Jp *j, double speed) {
    InterlockedExchange(&j->speed_milli, (LONG)(speed * 1000.0 + 0.5));
}

__declspec(dllexport) int jp_next_audio(Jp *j, const float **data, double *pts, int *serial_out, int ms) {
    for (int spins = 0; spins < 64; spins++) {
        AcquireSRWLockShared(&j->lock);
        int serial = j->serial, ai = j->selected_audio;
        ReleaseSRWLockShared(&j->lock);
        *serial_out = serial;
        // Only the audio worker ever replaces or uses the decoder and resampler.
        if (ai != j->ai) {
            char err[128];
            if (open_audio(j, ai, err, sizeof err) < 0) return -2;
        }
        AVCodecContext *adec = j->adec;
        if (!adec) return -2;
        LONG want = j->speed_milli ? j->speed_milli : 1000;
        if (serial != j->aserial || want != j->tempo_milli) {
            if (serial != j->aserial) {
                avcodec_flush_buffers(adec); swr_free(&j->swr);
                if (j->tap_swr) swr_free(&j->tap_swr);
                if (j->tap32_swr) swr_free(&j->tap32_swr);
                tap_reset(j);
            }
            j->aserial = serial;
            j->tempo_milli = (int)want;
            if (open_tempo(j) < 0) return -2;
        }
        int r = avcodec_receive_frame(adec, j->aframe);
        if (r == 0) {
            int64_t ts = j->aframe->best_effort_timestamp != AV_NOPTS_VALUE ? j->aframe->best_effort_timestamp : j->aframe->pts;
            double t = ts == AV_NOPTS_VALUE ? 0.0 : ts * av_q2d(j->time_bases[ai]) - j->start;
            if (!j->swr) {
                AVChannelLayout stereo; av_channel_layout_default(&stereo, 2);
                swr_alloc_set_opts2(&j->swr, &stereo, AV_SAMPLE_FMT_FLT, 48000, &j->aframe->ch_layout, (enum AVSampleFormat)j->aframe->format, j->aframe->sample_rate, 0, NULL);
                if (!j->swr || swr_init(j->swr) < 0) { av_frame_unref(j->aframe); return -2; }
            }
            int cap = swr_get_out_samples(j->swr, j->aframe->nb_samples) + 32;
            if (cap <= 0) return -2;
            if (cap > j->abuf_cap) {
                float *buf = av_malloc((size_t)cap * 2 * sizeof(float));
                if (!buf) return -2;
                av_free(j->abuf);
                j->abuf = buf;
                j->abuf_cap = cap;
            }
            uint8_t *outp[1] = { (uint8_t *)j->abuf };
            int n = swr_convert(j->swr, outp, cap, (const uint8_t **)j->aframe->extended_data, j->aframe->nb_samples);
            if (j->tap_enabled) {
                tap_frame(j, t);
                tap32_frame(j, t);
            }
            av_frame_unref(j->aframe);
            if (n < 0) return -2;
            if (!n) continue;
            if (j->tgraph) {
                n = run_tempo(j, n);
                if (n < 0) return -2;
                if (!n) continue;
                *data = j->tbuf;
                *pts = t;
                return n;
            }
            *data = j->abuf;
            *pts = t;
            return n;
        }
        if (r == AVERROR_EOF) return -1;
        if (r != AVERROR(EAGAIN)) return -2;
        AVPacket *p = NULL;
        if (!take(j, &j->aq, ms, &p, serial)) return 0;
        r = avcodec_send_packet(adec, p);
        av_packet_free(&p);
        if (r < 0) return -2;
    }
    return 0;
}

// Invalidate both decoders immediately, even when multiple requests coalesce during network I/O.
__declspec(dllexport) int jp_seek(Jp *j, double seconds, int forward, int audio) {
    AcquireSRWLockExclusive(&j->lock);
    int serial = ++j->serial;
    if (j->live) {
        if (seconds > j->read_to) seconds = j->read_to;
        // The picture before it, or after it at the very start of what is held. Nothing else is there to go to.
        if (!seek_buffered(j, seconds, 0, audio)) seek_buffered(j, seconds, 1, audio);
        WakeAllConditionVariable(&j->moved);
        ReleaseSRWLockExclusive(&j->lock);
        return serial;
    }
    if (seek_buffered(j, seconds, forward, audio)) {
        // The demuxer continues from its existing position. Future subtitle cues were
        // decoded while reading ahead and remain valid.
        WakeAllConditionVariable(&j->moved);
        ReleaseSRWLockExclusive(&j->lock);
        timing(GetTickCount64(), "buffered keyframe seek");
        return serial;
    }
    clear_cues(j);
    j->seek_req = 1;
    j->seek_to = seconds;
    j->forward = forward;
    j->selected_audio = audio;
    j->failed = 0;
    q_clear(&j->vq); q_clear(&j->aq);
    q_clear(&j->video_history); q_clear(&j->audio_history);
    q_clear(&j->subtitle_packets);
    WakeAllConditionVariable(&j->moved);
    ReleaseSRWLockExclusive(&j->lock);
    return serial;
}

// Chapters are immutable once the demuxer is open. They are read before jp_start.
__declspec(dllexport) int jp_chapter(Jp *j, int index, double *start, double *end, char *title, int max) {
    if (index < 0 || (unsigned)index >= j->ic->nb_chapters) return 0;
    AVChapter *c = j->ic->chapters[index];
    *start = c->start * av_q2d(c->time_base) - j->start;
    *end = c->end * av_q2d(c->time_base) - j->start;
    AVDictionaryEntry *name = av_dict_get(c->metadata, "title", NULL, 0);
    if (max > 0) snprintf(title, (size_t)max, "%s", name ? name->value : "");
    return 1;
}

// The file's tracks, up to `max`; returns how many there are.
__declspec(dllexport) int jp_tracks(Jp *j, JpTrack *out, int max) {
    int n = 0;
    for (unsigned i = 0; i < j->ic->nb_streams; i++) {
        AVStream *s = j->ic->streams[i];
        int kind = s->codecpar->codec_type == AVMEDIA_TYPE_VIDEO ? 0 : s->codecpar->codec_type == AVMEDIA_TYPE_AUDIO ? 1 : s->codecpar->codec_type == AVMEDIA_TYPE_SUBTITLE ? 2 : -1;
        if (kind < 0) continue;
        if (n < max) {
            JpTrack *t = &out[n];
            memset(t, 0, sizeof *t);
            t->index = (int)i; t->kind = kind; t->channels = s->codecpar->ch_layout.nb_channels;
            t->original = (s->disposition & AV_DISPOSITION_ORIGINAL) != 0;
            t->forced = (s->disposition & AV_DISPOSITION_FORCED) != 0;
            t->subtitle = kind == 2 ? subtitle_kind(s->codecpar->codec_id) : 0;
            t->is_default = (s->disposition & AV_DISPOSITION_DEFAULT) != 0;
            snprintf(t->codec, sizeof t->codec, "%s", avcodec_get_name(s->codecpar->codec_id));
            AVDictionaryEntry *e = av_dict_get(s->metadata, "language", NULL, 0);
            if (e) snprintf(t->lang, sizeof t->lang, "%s", e->value);
            e = av_dict_get(s->metadata, "title", NULL, 0);
            if (e) snprintf(t->title, sizeof t->title, "%s", e->value);
        }
        n++;
    }
    return n;
}

// Local time at a playback offset, including any daylight saving transition.
// The FFmpeg build this engine runs on (e.g. "n8.1" or "9.1-deckard"), for the player's stats.
__declspec(dllexport) const char *jp_ffmpeg_version(void) { return av_version_info(); }

__declspec(dllexport) int jp_local_minutes(int seconds) {
    time_t when = time(NULL) + seconds;
    struct tm local;
    if (localtime_s(&local, &when)) return -1;
    return local.tm_hour * 60 + local.tm_min;
}
