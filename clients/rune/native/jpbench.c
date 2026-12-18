// jpbench: times the player's engine (jp.c) on one file with each FFmpeg build, the way the app drives it, so the stock
// FFmpeg and Deckard's fork can be compared on the same file and the same GPU. Built by build.rs beside jasktv.exe when
// DECKARD_FFMPEG_DIR is set, with the engines it loads (jasktv-jp-stock.dll, jasktv-jp-deckard.dll).
//
//   jpbench FILE [-n RUNS] [-s SECONDS] [ENGINE.dll ...]
//
// For each run and engine: time from opening to the first picture, then decoding as fast as it can for SECONDS of
// video (default 30; 0 for the whole file), with each picture handled as the app does (a GPU picture copied once on the
// GPU and released two pictures later, a picture in memory written out as NV12/P010). Engines alternate within a run so
// warm caches favour neither. Sound is off: only the picture is timed.
#define COBJMACROS
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <initguid.h>
#include <d3d11.h>
#include <d3d11_4.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdint.h>

typedef struct { double duration; int width, height; int transfer, primaries, matrix, full_range; int audio_stream; long long bit_rate; char vcodec[32]; } JpInfo;
typedef struct { void *texture; int slice, width, height, serial; double pts; void *frame; int transfer, primaries, matrix, full_range; float peak_nits; int kind, wide; } JpVideo;

typedef struct {
    const char *path;
    void *(*open)(const char *, double, void *, int (*)(void *), void *, JpInfo *, char *, int);
    int (*start)(void *, int);
    int (*next_video)(void *, JpVideo *, int);
    void (*release_video)(void *);
    int (*copy_planes)(void *, uint8_t *, uint8_t *, int, int, int);
    int (*decoder)(void *, int *);
    void (*close)(void *);
    const char *(*version)(void);
} Engine;

typedef struct { double open_ms, fps, avg_ms, worst_ms; int frames, path, threads; } Result;

static int no_cancel(void *token) { (void)token; return 0; }
static double now(void) { static LARGE_INTEGER f; LARGE_INTEGER t; if (!f.QuadPart) QueryPerformanceFrequency(&f); QueryPerformanceCounter(&t); return (double)t.QuadPart / f.QuadPart; }

static int load(Engine *e, const char *path) {
    HMODULE lib = LoadLibraryA(path);
    if (!lib) { fprintf(stderr, "%s didn't load (error %lu)\n", path, GetLastError()); return 0; }
    e->path = path;
#define GET(field, name) { FARPROC f = GetProcAddress(lib, name); if (!f) { fprintf(stderr, "%s has no %s\n", path, name); return 0; } memcpy(&e->field, &f, sizeof f); }
    GET(open, "jp_open") GET(start, "jp_start") GET(next_video, "jp_next_video") GET(release_video, "jp_release_video")
    GET(copy_planes, "jp_copy_planes") GET(decoder, "jp_decoder") GET(close, "jp_close") GET(version, "jp_ffmpeg_version")
#undef GET
    return 1;
}

// The app's D3D11 device: hardware, video support, safe to use from the decoding and presenting threads.
static ID3D11Device *make_device(ID3D11DeviceContext **context) {
    ID3D11Device *device = NULL;
    D3D_FEATURE_LEVEL levels[] = { D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0 };
    if (FAILED(D3D11CreateDevice(NULL, D3D_DRIVER_TYPE_HARDWARE, NULL, D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                                 levels, 2, D3D11_SDK_VERSION, &device, NULL, context))) return NULL;
    ID3D11Multithread *mt = NULL;
    if (SUCCEEDED(ID3D11Device_QueryInterface(device, &IID_ID3D11Multithread, (void **)&mt))) { ID3D11Multithread_SetMultithreadProtected(mt, TRUE); ID3D11Multithread_Release(mt); }
    return device;
}

// Waits until the GPU has done everything submitted so far, so a run's time includes its GPU copies.
static void gpu_finish(ID3D11Device *device, ID3D11DeviceContext *context) {
    if (!device) return;
    D3D11_QUERY_DESC desc = { D3D11_QUERY_EVENT, 0 };
    ID3D11Query *query = NULL;
    if (FAILED(ID3D11Device_CreateQuery(device, &desc, &query))) return;
    ID3D11DeviceContext_End(context, (ID3D11Asynchronous *)query);
    BOOL done = FALSE;
    while (ID3D11DeviceContext_GetData(context, (ID3D11Asynchronous *)query, &done, sizeof done, 0) == S_FALSE) SwitchToThread();
    ID3D11Query_Release(query);
}

static int run(const Engine *e, const char *file, double seconds, ID3D11Device *device, ID3D11DeviceContext *context, Result *r) {
    memset(r, 0, sizeof *r);
    JpInfo info; char err[256] = {0};
    double t0 = now();
    void *j = e->open(file, 0, device, no_cancel, NULL, &info, err, sizeof err);
    if (!j) { fprintf(stderr, "%s: open failed: %s\n", e->path, err); return 0; }
    e->start(j, -1);
    ID3D11Texture2D *copy = NULL;
    void *held[2] = {0};
    uint8_t *y = NULL, *uv = NULL;
    double first_pts = -1, last = 0, decode_start = 0, total = 0;
    int serial = -1;
    for (;;) {
        JpVideo v = {0};
        double a = now();
        int got = e->next_video(j, &v, 50);
        if (got == 0) continue;
        if (got < 0) { if (got == -1 && (serial < 0 || v.serial == serial)) break; if (got == -1) continue; fprintf(stderr, "%s: decode error %d\n", e->path, got); break; }
        serial = v.serial;
        if (v.kind == 0) {
            if (!copy) {
                D3D11_TEXTURE2D_DESC desc;
                ID3D11Texture2D_GetDesc((ID3D11Texture2D *)v.texture, &desc);
                desc.ArraySize = 1; desc.Usage = D3D11_USAGE_DEFAULT; desc.BindFlags = D3D11_BIND_SHADER_RESOURCE; desc.CPUAccessFlags = 0; desc.MiscFlags = 0;
                ID3D11Device_CreateTexture2D(device, &desc, NULL, &copy);
            }
            if (copy) { ID3D11DeviceContext_CopySubresourceRegion(context, (ID3D11Resource *)copy, 0, 0, 0, 0, (ID3D11Resource *)v.texture, v.slice, NULL); ID3D11DeviceContext_Flush(context); }
            if (held[1]) e->release_video(held[1]);
            held[1] = held[0]; held[0] = v.frame;
        } else {
            int w = v.width & ~1, h = v.height & ~1;
            if (!y) { y = malloc((size_t)w * h * 2); uv = malloc((size_t)w * h); }
            e->copy_planes(v.frame, y, uv, w, h, v.wide);
            e->release_video(v.frame);
        }
        double b = now();
        if (first_pts < 0) { first_pts = v.pts; r->open_ms = (b - t0) * 1000; decode_start = b; }
        else { double ms = (b - a) * 1000; total += ms; if (ms > r->worst_ms) r->worst_ms = ms; r->frames++; }
        last = v.pts;
        if (seconds > 0 && last - first_pts >= seconds) break;
    }
    for (int i = 0; i < 2; i++) if (held[i]) e->release_video(held[i]);
    gpu_finish(device, context);
    double wall = now() - decode_start;
    r->path = e->decoder(j, &r->threads);
    if (r->frames) { r->fps = r->frames / wall; r->avg_ms = total / r->frames; }
    if (copy) ID3D11Texture2D_Release(copy);
    free(y); free(uv);
    e->close(j);
    return r->frames > 0;
}

static const char *path_name(int path) {
    switch (path) { case 1: return "D3D11VA"; case 2: return "NVDEC copied back"; case 4: return "NVDEC on GPU"; case 3: return "software"; default: return "?"; }
}

int main(int argc, char **argv) {
    const char *file = NULL, *paths[8]; int engines = 0, runs = 1; double seconds = 30;
    for (int i = 1; i < argc; i++) {
        if (!strcmp(argv[i], "-n") && i + 1 < argc) runs = atoi(argv[++i]);
        else if (!strcmp(argv[i], "-s") && i + 1 < argc) seconds = atof(argv[++i]);
        else if (!file) file = argv[i];
        else if (engines < 8) paths[engines++] = argv[i];
    }
    if (!file) { fprintf(stderr, "usage: jpbench FILE [-n RUNS] [-s SECONDS] [ENGINE.dll ...]\n"); return 2; }
    // Default engines: both, from the folder jpbench runs from.
    static char stock[MAX_PATH], deckard[MAX_PATH];
    if (!engines) {
        char dir[MAX_PATH]; DWORD n = GetModuleFileNameA(NULL, dir, MAX_PATH); char *slash = strrchr(dir, '\\');
        if (n && slash) *slash = 0; else strcpy(dir, ".");
        snprintf(stock, sizeof stock, "%s\\jasktv-jp-stock.dll", dir); snprintf(deckard, sizeof deckard, "%s\\jasktv-jp-deckard.dll", dir);
        paths[engines++] = stock; paths[engines++] = deckard;
    }
    Engine e[8]; Result best[8]; int ok[8] = {0};
    for (int i = 0; i < engines; i++) { ok[i] = load(&e[i], paths[i]); memset(&best[i], 0, sizeof best[i]); }
    ID3D11DeviceContext *context = NULL;
    ID3D11Device *device = make_device(&context);
    if (!device) fprintf(stderr, "no D3D11 device: GPU decoding off\n");
    for (int r = 0; r < runs; r++) {
        for (int k = 0; k < engines; k++) {
            int i = (r % 2) ? engines - 1 - k : k;
            Result x;
            if (!ok[i] || !run(&e[i], file, seconds, device, context, &x)) continue;
            printf("run %d  %-24s FFmpeg %-18s %-18s open %6.0f ms  %6.1f fps  %5.2f ms/picture  worst %5.1f ms  (%d pictures)\n",
                   r + 1, strrchr(e[i].path, '\\') ? strrchr(e[i].path, '\\') + 1 : e[i].path, e[i].version(), path_name(x.path), x.open_ms, x.fps, x.avg_ms, x.worst_ms, x.frames);
            if (!best[i].frames || x.fps > best[i].fps) { double open = best[i].frames && best[i].open_ms < x.open_ms ? best[i].open_ms : x.open_ms; best[i] = x; best[i].open_ms = open; }
            else if (x.open_ms < best[i].open_ms) best[i].open_ms = x.open_ms;
        }
    }
    if (runs > 1) {
        printf("best of %d:\n", runs);
        for (int i = 0; i < engines; i++) if (best[i].frames)
            printf("  %-24s open %6.0f ms  %6.1f fps  %5.2f ms/picture\n", strrchr(e[i].path, '\\') ? strrchr(e[i].path, '\\') + 1 : e[i].path, best[i].open_ms, best[i].fps, best[i].avg_ms);
    }
    if (context) ID3D11DeviceContext_Release(context);
    if (device) ID3D11Device_Release(device);
    return 0;
}
