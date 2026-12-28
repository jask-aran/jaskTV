#!/usr/bin/env python3
"""Checks films as core cuts them for a TV (rust/core/src/tv): every picture is the one in the file, at its time, and a
steady tone goes on over the joins. Usage: tv-check.py <core's test program> <film>...  (tone films only for the sound)."""
import array, concurrent.futures, math, os, subprocess, sys, tempfile

RATE = 48000


def run(*a, **k):
    return subprocess.run(a, capture_output=True, **k)


def pictures(path):
    """(when it is shown in ms, a sum over it) of every picture, in the order they are shown."""
    r = run('ffmpeg', '-v', 'error', '-threads', '2', '-copyts', '-i', path, '-map', '0:v:0', '-fps_mode', 'passthrough', '-enc_time_base', '1:90000', '-f', 'framemd5', '-')
    rows = [l.split(',') for l in r.stdout.decode().splitlines() if l and l[0] != '#']
    return [(int(x[2]) / 90, x[5].strip()) for x in rows], r.stderr.decode()


def times(path, scale=90000):
    """When the pictures are shown in ms, as the parts themselves say. (FFmpeg moves them all by the longest wait.)"""
    b, at, out = open(path, 'rb').read(), 0, []
    n = lambda i: int.from_bytes(b[i:i + 4], 'big')

    def boxes(i, end):
        while i + 8 <= end:
            yield b[i + 4:i + 8], i + 8, i + n(i)
            i += n(i)
    for name, i, end in boxes(0, len(b)):
        for name, i, end in boxes(i, end) if name == b'moof' else ():
            inside = {k: (i, e) for k, i, e in boxes(i, end)} if name == b'traf' else {}
            if inside and n(inside[b'tfhd'][0] + 4) == 1:
                t = int.from_bytes(b[inside[b'tfdt'][0] + 4:inside[b'tfdt'][0] + 12], 'big')
                i = inside[b'trun'][0]
                for k in range(n(i + 4)):
                    later = n(i + 24 + k * 16)
                    out.append((t + later - (later >> 31 << 32)) * 1000 / scale)
                    t += n(i + 12 + k * 16)
    return sorted(out)


def samples(path):
    r = run('ffmpeg', '-v', 'error', '-i', path, '-map', '0:a:0', '-ac', '1', '-ar', str(RATE), '-f', 's16le', '-')
    return array.array('h', r.stdout), r.stderr.decode()


def tone(s, f=440):
    """How far the sound is from a steady tone at its worst, of how loud the tone is. A click or a gap stands out."""
    s = s[RATE // 2:-RATE // 2]
    if not s:
        return 1, 0
    loud = max(1, sorted(abs(x) for x in s[::7])[len(s[::7]) * 95 // 100])
    c = 2 * math.cos(2 * math.pi * f / RATE)
    # A steady tone follows from its last two samples.
    worst = max(range(1, len(s) - 1), key=lambda i: abs(s[i + 1] - c * s[i] + s[i - 1]))
    return abs(s[worst + 1] - c * s[worst] + s[worst - 1]) / loud, worst / RATE + .5


def check(program, film):
    out = [os.path.basename(film)]
    with tempfile.TemporaryDirectory() as d:
        env = {**os.environ, 'JASKTV_FILM': film, 'JASKTV_OUT': d, 'JASKTV_WORDS': '0'}
        r = run(program, 'cut_a_film', '--ignored', env=env)
        if r.returncode:
            return False, out + [(r.stdout + r.stderr).decode()[-600:]]
        parts = sorted((f for f in os.listdir(d) if f[0] == 'p' and f.endswith('.m4s')), key=lambda f: int(f[1:-4]))
        whole = os.path.join(d, 'whole.mp4')
        with open(whole, 'wb') as w:
            for f in ['init.mp4'] + parts:
                w.write(open(os.path.join(d, f), 'rb').read())
        (a, _), (b, why) = pictures(film), pictures(whole)
        shown = times(whole)
        same = [x[1] for x in a] == [x[1] for x in b]
        late = max((abs(x[0] - y) for x, y in zip(a, shown)), default=99)
        s, why2 = samples(whole)
        jump, at = tone(s)
        length = len(s) / RATE
        # Every part has to begin with a picture that needs no other, and to play by itself.
        alone = 0
        for f in parts[1:]:
            one = os.path.join(d, 'one.mp4')
            with open(one, 'wb') as w:
                w.write(open(os.path.join(d, 'init.mp4'), 'rb').read() + open(os.path.join(d, f), 'rb').read())
            k = run('ffprobe', '-v', 'error', '-select_streams', 'v:0', '-read_intervals', '%+#1', '-show_entries', 'packet=flags', '-of', 'csv=p=0', one).stdout.decode()
            alone += k.startswith('K')
        lines = ''.join(open(os.path.join(d, f)).read() for f in os.listdir(d) if f.endswith('.vtt')).count('-->')
        front = [l for l in open(os.path.join(d, 'tv.m3u8')) if l.startswith('#EXT-X-STREAM')]
        good = same and late < 1.5 and not why and not why2 and (alone == len(parts) - 1 or 'open' in film or 'ac3' in film) and (jump < .2 or 'sintel' in film)
        out += [f'{len(parts)} parts, {len(b)} of {len(a)} pictures', 'the same' if same else 'DIFFERENT', f'times within {late:.2f} ms', f'parts that begin well: {alone}/{len(parts) - 1}',
                f'sound {length:.2f} s, worst step {jump:.3f} at {at:.2f} s', f'subtitle lines in parts: {lines}', front[0].split('CODECS=')[1].strip() if front else '', (why + why2)[:300]]
        return good, out


if __name__ == '__main__':
    with concurrent.futures.ThreadPoolExecutor(4) as pool:
        done = list(pool.map(lambda f: check(sys.argv[1], f), sys.argv[2:]))
    for good, out in done:
        print('ok ' if good else 'BAD', '; '.join(x for x in out if x))
    sys.exit(not all(g for g, _ in done))
