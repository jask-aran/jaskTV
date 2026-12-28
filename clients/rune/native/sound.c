// The sound of a part of a film made ready for a TV (core's tv/sound.rs): packets to 48 kHz stereo samples, and samples to
// AAC. Built by build.rs with jp.c against the same FFmpeg. What comes out is given back with js_free.
#include <stdint.h>
#include <string.h>
#include <libavcodec/avcodec.h>
#include <libswresample/swresample.h>

#if defined(_WIN32)
#define OUT __declspec(dllexport)
#else
#define OUT
#endif

typedef struct Grown { uint8_t *data; size_t len, room; } Grown;

// Room for `more` bytes behind what is there.
static uint8_t *grow(Grown *g, size_t more) {
    if (g->len + more > g->room) {
        size_t room = (g->len + more) * 2;
        uint8_t *data = av_realloc(g->data, room);
        if (!data) return NULL;
        g->data = data; g->room = room;
    }
    return g->data + g->len;
}

// Matroska's names for sounds.
static enum AVCodecID named(const char *name) {
    static const struct { const char *name; enum AVCodecID id; } all[] = {
        {"A_AAC", AV_CODEC_ID_AAC}, {"A_AC3", AV_CODEC_ID_AC3}, {"A_EAC3", AV_CODEC_ID_EAC3}, {"A_DTS", AV_CODEC_ID_DTS},
        {"A_TRUEHD", AV_CODEC_ID_TRUEHD}, {"A_MLP", AV_CODEC_ID_MLP}, {"A_MPEG/L3", AV_CODEC_ID_MP3}, {"A_MPEG/L2", AV_CODEC_ID_MP2},
        {"A_FLAC", AV_CODEC_ID_FLAC}, {"A_OPUS", AV_CODEC_ID_OPUS}, {"A_VORBIS", AV_CODEC_ID_VORBIS}, {"A_ALAC", AV_CODEC_ID_ALAC},
    };
    for (size_t i = 0; i < sizeof all / sizeof *all; i++) if (!strncmp(name, all[i].name, strlen(all[i].name))) return all[i].id;
    return AV_CODEC_ID_NONE;
}

// Puts `f` (NULL: what is still held back) behind the samples in `g`. The sound may change on the way, as some broadcasts do.
static int mix(SwrContext **swr, AVChannelLayout *had, int *format, int *rate, const AVFrame *f, Grown *g) {
    AVChannelLayout stereo = AV_CHANNEL_LAYOUT_STEREO;
    if (f && (!*swr || *format != f->format || *rate != f->sample_rate || av_channel_layout_compare(had, &f->ch_layout))) {
        swr_free(swr);
        if (swr_alloc_set_opts2(swr, &stereo, AV_SAMPLE_FMT_S16, 48000, &f->ch_layout, f->format, f->sample_rate, 0, NULL) < 0 || swr_init(*swr) < 0) return -1;
        av_channel_layout_uninit(had);
        if (av_channel_layout_copy(had, &f->ch_layout) < 0) return -1;
        *format = f->format; *rate = f->sample_rate;
    }
    if (!*swr) return 0;
    int room = swr_get_out_samples(*swr, f ? f->nb_samples : 0) + 64;
    uint8_t *to = grow(g, (size_t)room * 4);
    if (!to) return -1;
    int n = swr_convert(*swr, &to, room, f ? (const uint8_t **)f->extended_data : NULL, f ? f->nb_samples : 0);
    if (n < 0) return -1;
    g->len += (size_t)n * 4;
    return 0;
}

// The samples of `count` packets. Returns how many there are for each ear, or -1.
OUT int js_decode(const char *codec, const uint8_t *setup, int setup_len, int rate, int channels, const uint8_t *const *data, const int *sizes, int count, int16_t **out) {
    const AVCodec *with = avcodec_find_decoder(named(codec));
    AVCodecContext *c = with ? avcodec_alloc_context3(with) : NULL;
    AVPacket *p = av_packet_alloc();
    AVFrame *f = av_frame_alloc();
    SwrContext *swr = NULL;
    AVChannelLayout had = {0};
    Grown g = {0};
    int format = -1, was = 0, ok = 0;
    if (!c || !p || !f) goto done;
    c->sample_rate = rate;
    av_channel_layout_default(&c->ch_layout, channels);
    c->pkt_timebase = (AVRational){1, 48000};
    if (setup_len > 0) {
        if (!(c->extradata = av_mallocz((size_t)setup_len + AV_INPUT_BUFFER_PADDING_SIZE))) goto done;
        memcpy(c->extradata, setup, (size_t)setup_len);
        c->extradata_size = setup_len;
    }
    if (avcodec_open2(c, with, NULL) < 0) goto done;
    for (int i = 0; i <= count; i++) {
        if (i < count) {
            if (av_new_packet(p, sizes[i]) < 0) goto done;
            memcpy(p->data, data[i], (size_t)sizes[i]);
            // A damaged packet is passed over: the sound goes on after it.
            int sent = avcodec_send_packet(c, p);
            av_packet_unref(p);
            if (sent < 0 && sent != AVERROR_INVALIDDATA) goto done;
        } else avcodec_send_packet(c, NULL);
        while (avcodec_receive_frame(c, f) >= 0) {
            int mixed = mix(&swr, &had, &format, &was, f, &g);
            av_frame_unref(f);
            if (mixed < 0) goto done;
        }
    }
    ok = mix(&swr, &had, &format, &was, NULL, &g) >= 0 && g.len > 0;
done:
    avcodec_free_context(&c); av_packet_free(&p); av_frame_free(&f); swr_free(&swr); av_channel_layout_uninit(&had);
    if (!ok) { av_free(g.data); return -1; }
    *out = (int16_t *)g.data;
    return (int)(g.len / 4);
}

// AAC of `count` samples for each ear: the frames one after another in `out`, how long each is in `sizes`. Returns how many, or -1.
OUT int js_encode(const int16_t *samples, int count, uint8_t **out, int **sizes) {
    const AVCodec *with = avcodec_find_encoder(AV_CODEC_ID_AAC);
    AVCodecContext *c = with ? avcodec_alloc_context3(with) : NULL;
    AVPacket *p = av_packet_alloc();
    AVFrame *f = av_frame_alloc();
    Grown g = {0}, n = {0};
    int ok = 0, frames = 0;
    if (!c || !p || !f) goto done;
    c->sample_rate = 48000; c->bit_rate = 256000; c->sample_fmt = AV_SAMPLE_FMT_FLTP; c->time_base = (AVRational){1, 48000};
    c->flags |= AV_CODEC_FLAG_GLOBAL_HEADER;
    av_channel_layout_default(&c->ch_layout, 2);
    if (avcodec_open2(c, with, NULL) < 0 || c->frame_size <= 0) goto done;
    for (int at = 0; at <= count; at += c->frame_size) {
        int here = count - at < c->frame_size ? count - at : c->frame_size;
        if (here > 0) {
            f->nb_samples = here; f->format = AV_SAMPLE_FMT_FLTP; f->sample_rate = 48000; f->pts = at;
            if (av_channel_layout_copy(&f->ch_layout, &c->ch_layout) < 0 || av_frame_get_buffer(f, 0) < 0) goto done;
            for (int e = 0; e < 2; e++) for (int i = 0; i < here; i++) ((float *)f->data[e])[i] = samples[(at + i) * 2 + e] / 32768.0f;
            int sent = avcodec_send_frame(c, f);
            av_frame_unref(f);
            if (sent < 0) goto done;
        }
        if (here < c->frame_size) avcodec_send_frame(c, NULL);
        while (avcodec_receive_packet(c, p) >= 0) {
            uint8_t *to = grow(&g, (size_t)p->size), *size = grow(&n, sizeof(int));
            if (!to || !size) goto done;
            memcpy(to, p->data, (size_t)p->size); g.len += (size_t)p->size;
            memcpy(size, &p->size, sizeof(int)); n.len += sizeof(int);
            frames++;
            av_packet_unref(p);
        }
        if (here < c->frame_size) break;
    }
    ok = frames > 0;
done:
    avcodec_free_context(&c); av_packet_free(&p); av_frame_free(&f);
    if (!ok) { av_free(g.data); av_free(n.data); return -1; }
    *out = g.data; *sizes = (int *)n.data;
    return frames;
}

OUT void js_free(void *p) { av_free(p); }
