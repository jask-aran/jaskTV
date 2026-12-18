// jaskTV's video engine for the Rune client on Windows: FFmpeg reads the file straight from its URL,
// decodes the picture on the GPU (D3D11VA, into the app's D3D11 device) and the sound to 48 kHz stereo float. The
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
#include <libavformat/avformat.h>
#include <libavcodec/avcodec.h>
#include <libavutil/hwcontext.h>
#include <libavutil/hwcontext_d3d11va.h>
#include <libavutil/log.h>
#include <libavutil/mastering_display_metadata.h>
#include <libswresample/swresample.h>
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
} JpVideo;

typedef struct JpTrack {
    int index, kind, channels, is_default;  // kind: 0 video, 1 audio, 2 subtitle
    int original, forced, text_subtitle;
    char codec[32], lang[16], title[96];
} JpTrack;

typedef struct Node { AVPacket *pkt; struct Node *next; } Node;
typedef struct Queue { Node *head, *tail; int count; int64_t bytes; int eof; } Queue;

#define MAX_CUES 128
typedef struct Cue {
    double start, end;
    char text[2048];
} Cue;

typedef struct Jp {
    AVFormatContext *ic;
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
    // Playback speed in thousandths (set from the UI thread); the audio worker's atempo graph runs at tempo_milli,
    // and only while that isn't 1000.
    volatile LONG speed_milli;
    // Read-ahead, for the stats and the seek bar: bytes read from the source, and the latest video time read.
    volatile LONG64 bytes_read;
    double read_to;
    int tempo_milli;
    AVFilterGraph *tgraph;
    AVFilterContext *tsrc, *tsink;
    AVFrame *tframe;
    float *tbuf;
    int tbuf_cap;
    SRWLOCK lock;
    CONDITION_VARIABLE moved;
    Queue vq, aq;
    int selected_subtitle;
    unsigned subtitle_generation, cue_count, cue_next;
    Cue cues[MAX_CUES];
    HANDLE thread;
    volatile LONG quit;
    int serial, seek_req, selected_audio, forward;
    double seek_to;
    int vserial, aserial, failed;
    double start;
} Jp;

static void q_put(Jp *j, Queue *q, const AVPacket *p) {
    Node *n = (Node *)av_malloc(sizeof(Node));
    if (!n) { j->failed = 1; return; }
    n->pkt = p ? av_packet_clone(p) : NULL;
    if (p && !n->pkt) { av_free(n); j->failed = 1; return; }
    n->next = NULL;
    if (q->tail) q->tail->next = n; else q->head = n;
    q->tail = n; q->count++; q->bytes += p ? p->size : 0;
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

static enum AVPixelFormat pick_d3d11(AVCodecContext *c, const enum AVPixelFormat *fmts) {
    for (const enum AVPixelFormat *p = fmts; *p != AV_PIX_FMT_NONE; p++) if (*p == AV_PIX_FMT_D3D11) return *p;
    return AV_PIX_FMT_NONE;
}

static void err_text(char *err, int len, const char *what, int code) {
    char e[128] = {0};
    if (code) av_strerror(code, e, sizeof e);
    snprintf(err, (size_t)len, "%s%s%s", what, code ? ": " : "", e);
}

static int open_audio(Jp *j, int index, char *err, int errlen) {
    if (j->adec) avcodec_free_context(&j->adec);
    if (j->swr) swr_free(&j->swr);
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

static int seek_keyframe(Jp *j, double at, int forward) {
    ULONGLONG start = GetTickCount64();
    int64_t ts = (int64_t)((at + j->start) * AV_TIME_BASE);
    int r = avformat_seek_file(j->ic, -1, forward ? ts : INT64_MIN, ts, forward ? INT64_MAX : ts, 0);
    if (r < 0) r = avformat_seek_file(j->ic, -1, INT64_MIN, ts, INT64_MAX, 0);
    timing(start, "keyframe seek");
    return r;
}

static int text_subtitle(enum AVCodecID id) {
    switch (id) {
    case AV_CODEC_ID_SUBRIP: case AV_CODEC_ID_SRT: case AV_CODEC_ID_TEXT:
    case AV_CODEC_ID_ASS: case AV_CODEC_ID_SSA: case AV_CODEC_ID_MOV_TEXT: case AV_CODEC_ID_WEBVTT:
        return avcodec_find_decoder(id) != NULL;
    default: return 0;
    }
}

__declspec(dllexport) void jp_select_subtitle(Jp *j, int index) {
    AcquireSRWLockExclusive(&j->lock);
    if (index != j->selected_subtitle) {
        j->selected_subtitle = index;
        j->subtitle_generation++;
        j->cue_count = j->cue_next = 0;
        WakeAllConditionVariable(&j->moved);
    }
    ReleaseSRWLockExclusive(&j->lock);
}

__declspec(dllexport) int jp_subtitle_at(Jp *j, double at, Cue *out) {
    int found = 0;
    AcquireSRWLockShared(&j->lock);
    for (unsigned i = 0; i < j->cue_count; i++) {
        const Cue *c = &j->cues[i];
        if (at >= c->start && at < c->end && (!found || c->start >= out->start)) {
            *out = *c;
            found = 1;
        }
    }
    ReleaseSRWLockShared(&j->lock);
    return found;
}

// The demuxer alone changes discard flags and owns the decoder.
static AVCodecContext *subtitle_decoder(Jp *j, int index) {
    if ((unsigned)index >= j->stream_count) return NULL;
    AVStream *st = j->ic->streams[index];
    if (!text_subtitle(st->codecpar->codec_id)) return NULL;
    const AVCodec *codec = avcodec_find_decoder(st->codecpar->codec_id);
    AVCodecContext *ctx = avcodec_alloc_context3(codec);
    if (!ctx) return NULL;
    ctx->pkt_timebase = st->time_base;
    if (avcodec_parameters_to_context(ctx, st->codecpar) < 0 || avcodec_open2(ctx, codec, NULL) < 0) {
        avcodec_free_context(&ctx);
        return NULL;
    }
    st->discard = AVDISCARD_DEFAULT;
    return ctx;
}

static void append_rect(Cue *cue, const AVSubtitleRect *rect) {
    const char *p = rect->text;
    if (!p && rect->ass) {
        // FFmpeg ASS events have eight fields before Text, which may itself contain commas.
        p = rect->ass;
        for (int i = 0; i < 8; i++) {
            p = strchr(p, ',');
            if (!p) return;
            p++;
        }
    }
    if (!p) return;
    size_t n = strlen(cue->text);
    if (n && n + 1 < sizeof cue->text) cue->text[n++] = '\n';
    while (*p && n + 1 < sizeof cue->text) {
        if (*p == '{') {
            const char *end = strchr(p, '}');
            if (end) { p = end + 1; continue; }
        }
        if (*p == '\\' && (p[1] == 'N' || p[1] == 'n' || p[1] == 'h')) {
            cue->text[n++] = p[1] == 'h' ? ' ' : '\n';
            p += 2;
        } else cue->text[n++] = *p++;
    }
    cue->text[n] = 0;
}

static void decode_subtitle(Jp *j, AVCodecContext *ctx, AVPacket *pkt, unsigned generation) {
    AVSubtitle sub = {0};
    int got = 0;
    if (avcodec_decode_subtitle2(ctx, &sub, &got, pkt) < 0 || !got) return;
    double unit = av_q2d(ctx->pkt_timebase);
    if (pkt->pts != AV_NOPTS_VALUE || sub.pts != AV_NOPTS_VALUE) {
        double base = (pkt->pts != AV_NOPTS_VALUE ? pkt->pts * unit : (double)sub.pts / AV_TIME_BASE) - j->start;
        Cue cue = {0};
        cue.start = base + sub.start_display_time / 1000.0;
        cue.end = sub.end_display_time > sub.start_display_time && sub.end_display_time != UINT32_MAX
            ? base + sub.end_display_time / 1000.0
            : pkt->duration > 0 ? base + pkt->duration * unit : cue.start + 4.0;
        for (unsigned i = 0; i < sub.num_rects; i++) append_rect(&cue, sub.rects[i]);
        AcquireSRWLockExclusive(&j->lock);
        if (cue.text[0] && generation == j->subtitle_generation) {
            j->cues[j->cue_next] = cue;
            j->cue_next = (j->cue_next + 1) % MAX_CUES;
            if (j->cue_count < MAX_CUES) j->cue_count++;
        }
        ReleaseSRWLockExclusive(&j->lock);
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
            if (subs) {
                j->ic->streams[subtitle]->discard = AVDISCARD_ALL;
                avcodec_free_context(&subs);
            }
            subtitle = next;
            subs = subtitle_decoder(j, subtitle);
            continue;
        }
        if (j->seek_req) {
            double t = j->seek_to;
            int forward = j->forward, serial = j->serial;
            j->seek_req = 0; j->read_to = 0;
            ReleaseSRWLockExclusive(&j->lock);
            int r = seek_keyframe(j, t, forward);
            AcquireSRWLockExclusive(&j->lock);
            if (serial == j->serial) j->failed = r < 0;
            WakeAllConditionVariable(&j->moved);
            ReleaseSRWLockExclusive(&j->lock);
            continue;
        }
        // Read ahead up to ~96 MB, or 900 video packets, whichever comes first.
        int full = j->vq.bytes + j->aq.bytes > (96 << 20) || j->vq.count > 900 || (j->vq.eof && j->aq.eof);
        if (full) { SleepConditionVariableSRW(&j->moved, &j->lock, 20, 0); ReleaseSRWLockExclusive(&j->lock); continue; }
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
            } else if (r != AVERROR(EAGAIN)) { j->failed = 1; }
            SleepConditionVariableSRW(&j->moved, &j->lock, 50, 0);
            ReleaseSRWLockExclusive(&j->lock);
            continue;
        }
        InterlockedAdd64(&j->bytes_read, pkt->size);
        if (pkt->stream_index == j->vi) {
            int64_t ts = pkt->pts != AV_NOPTS_VALUE ? pkt->pts : pkt->dts;
            if (ts != AV_NOPTS_VALUE) { double t = ts * av_q2d(j->time_bases[j->vi]) - j->start; if (t > j->read_to) j->read_to = t; }
            q_put(j, &j->vq, pkt); WakeAllConditionVariable(&j->moved);
        }
        else if (pkt->stream_index == j->selected_audio) { q_put(j, &j->aq, pkt); WakeAllConditionVariable(&j->moved); }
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
    q_clear(&j->vq); q_clear(&j->aq);
    av_frame_free(&j->vframe); av_frame_free(&j->aframe);
    if (j->swr) swr_free(&j->swr);
    av_free(j->abuf);
    avfilter_graph_free(&j->tgraph); av_frame_free(&j->tframe); av_free(j->tbuf);
    if (j->adec) avcodec_free_context(&j->adec);
    if (j->vdec) avcodec_free_context(&j->vdec);
    if (j->hwdev) av_buffer_unref(&j->hwdev);
    if (j->audio_params) {
        for (unsigned i = 0; i < j->stream_count; i++) avcodec_parameters_free(&j->audio_params[i]);
    }
    free(j->audio_params);
    free(j->time_bases);
    free(j);
}

__declspec(dllexport) void *jp_open(const char *url, double at, void *d3d11_device, int (*cancel)(void *), void *token, JpInfo *info, char *err, int errlen) {
    Jp *j = (Jp *)calloc(1, sizeof(Jp));
    if (!j) { err_text(err, errlen, "no player memory", 0); return NULL; }
    j->vi = j->ai = j->selected_subtitle = -1;
    av_log_set_level(AV_LOG_QUIET);
    j->ic = avformat_alloc_context();
    if (!j->ic) { err_text(err, errlen, "no demuxer memory", 0); free(j); return NULL; }
    j->ic->interrupt_callback.callback = cancel;
    j->ic->interrupt_callback.opaque = token;
    InitializeSRWLock(&j->lock); InitializeConditionVariable(&j->moved);
    avformat_network_init();
    AVDictionary *opts = NULL;
    av_dict_set(&opts, "reconnect", "1", 0);
    av_dict_set(&opts, "reconnect_on_network_error", "1", 0);
    av_dict_set(&opts, "reconnect_delay_max", "4", 0);
    av_dict_set(&opts, "rw_timeout", "15000000", 0);
    if (getenv("JASKTV_KEEPALIVE")) av_dict_set(&opts, "multiple_requests", "1", 0);
    ULONGLONG t0 = GetTickCount64();
    int r = avformat_open_input(&j->ic, url, NULL, &opts);
    timing(t0, "avformat_open_input");
    av_dict_free(&opts);
    if (r < 0) { err_text(err, errlen, "FFmpeg couldn't read the file", r); goto fail; }
    // TS can announce its tracks only after the first packets. HLS also needs the
    // timestamp origin before the playback clock starts.
    if (!strcmp(j->ic->iformat->name, "mpegts") || !strcmp(j->ic->iformat->name, "hls")) {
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
    for (unsigned i = 0; i < j->ic->nb_streams; i++)
        if ((int)i != j->vi && j->ic->streams[i]->codecpar->codec_type != AVMEDIA_TYPE_AUDIO) j->ic->streams[i]->discard = AVDISCARD_ALL;
    // The container's header says what we need for MKV/MP4; a short look fills in the rest (TS, frame rates).
    j->ic->probesize = 2 << 20;
    j->ic->max_analyze_duration = AV_TIME_BASE / 2;
    AVStream *vs = j->ic->streams[j->vi];
    if (vs->codecpar->width == 0 || (ai >= 0 && j->ic->streams[ai]->codecpar->sample_rate == 0)) { avformat_find_stream_info(j->ic, NULL); timing(t0, "find_stream_info"); }
    j->start = j->ic->start_time != AV_NOPTS_VALUE ? (double)j->ic->start_time / AV_TIME_BASE : 0.0;

    const AVCodec *vc = avcodec_find_decoder(vs->codecpar->codec_id);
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
    j->vdec->get_format = pick_d3d11;
    // Pictures the app holds (queued to show, on screen) on top of the decoder's own references.
    j->vdec->extra_hw_frames = 10;
    r = avcodec_open2(j->vdec, vc, NULL);
    if (r < 0) { err_text(err, errlen, "the picture decoder didn't open", r); goto fail; }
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

// Rust has picked a track from the metadata snapshot. Open only that decoder.
__declspec(dllexport) int jp_start(Jp *j, int audio) {
    char err[128];
    if (open_audio(j, audio, err, sizeof err) < 0) return -1;
    j->selected_audio = audio;
    j->thread = CreateThread(NULL, 0, demux, j, 0, NULL);
    return j->thread != NULL;
}

// Waits up to `ms` for a packet from `q`; 1 with *out (NULL marks the end), 0 on timeout.
static int take(Jp *j, Queue *q, int ms, AVPacket **out, int serial) {
    AcquireSRWLockExclusive(&j->lock);
    if (!q->head && ms > 0) SleepConditionVariableSRW(&j->moved, &j->lock, (DWORD)ms, 0);
    int got = q->head != NULL && serial == j->serial;
    if (got) { *out = q_take(q); WakeAllConditionVariable(&j->moved); }
    ReleaseSRWLockExclusive(&j->lock);
    return got;
}

// The next picture: 1 (fills *out), 0 (none yet), -1 (the end), -2 (decoder error).
__declspec(dllexport) int jp_next_video(Jp *j, JpVideo *out, int ms) {
    for (int spins = 0; spins < 64; spins++) {
        AcquireSRWLockShared(&j->lock);
        int serial = j->serial, failed = j->failed;
        ReleaseSRWLockShared(&j->lock);
        out->serial = serial;
        if (failed) return -2;
        if (serial != j->vserial) { avcodec_flush_buffers(j->vdec); j->vserial = serial; }
        int r = avcodec_receive_frame(j->vdec, j->vframe);
        if (r == 0) {
            int64_t ts = j->vframe->best_effort_timestamp != AV_NOPTS_VALUE ? j->vframe->best_effort_timestamp : j->vframe->pts;
            double pts = ts == AV_NOPTS_VALUE ? 0.0 : ts * av_q2d(j->time_bases[j->vi]) - j->start;
            if (j->vframe->format != AV_PIX_FMT_D3D11) { av_frame_unref(j->vframe); return -2; }
            out->texture = j->vframe->data[0];
            out->slice = (int)(intptr_t)j->vframe->data[1];
            out->width = j->vframe->width; out->height = j->vframe->height;
            out->pts = pts;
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
            out->frame = av_frame_clone(j->vframe);
            av_frame_unref(j->vframe);
            return out->frame ? 1 : -2;
        }
        if (r == AVERROR_EOF) return -1;
        if (r != AVERROR(EAGAIN)) return -2;
        AVPacket *p = NULL;
        if (!take(j, &j->vq, ms, &p, serial)) return 0;
        r = avcodec_send_packet(j->vdec, p);
        av_packet_free(&p);
        if (r < 0) return -2;
    }
    return 0;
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

// Bytes read so far, the latest video time read (seconds), and the video's frame rate.
__declspec(dllexport) void jp_stats(Jp *j, long long *bytes, double *read_to, double *fps) {
    *bytes = j->bytes_read;
    AcquireSRWLockShared(&j->lock); *read_to = j->read_to; ReleaseSRWLockShared(&j->lock);
    AVRational r = j->ic->streams[j->vi]->avg_frame_rate;
    *fps = r.den ? av_q2d(r) : 0.0;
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
            if (serial != j->aserial) { avcodec_flush_buffers(adec); swr_free(&j->swr); }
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
    j->subtitle_generation++;
    j->cue_count = j->cue_next = 0;
    j->seek_req = 1;
    j->seek_to = seconds;
    j->forward = forward;
    j->selected_audio = audio;
    j->failed = 0;
    q_clear(&j->vq); q_clear(&j->aq);
    WakeAllConditionVariable(&j->moved);
    ReleaseSRWLockExclusive(&j->lock);
    return serial;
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
            t->text_subtitle = kind == 2 && text_subtitle(s->codecpar->codec_id);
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
__declspec(dllexport) int jp_local_minutes(int seconds) {
    time_t when = time(NULL) + seconds;
    struct tm local;
    if (localtime_s(&local, &when)) return -1;
    return local.tm_hour * 60 + local.tm_min;
}
