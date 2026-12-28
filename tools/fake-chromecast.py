#!/usr/bin/env python3
"""A Chromecast that isn't there, on this machine alone, for trying what core does with one (rust/core/src/tv). A
build of core or of the app finds it through JASKTV_TRY_RECEIVER=127.0.0.1:8009.

  fake-chromecast.py [port] [times=N] [trouble]

It takes a film from whoever sends one, fetches its parts as a TV does, ahead of where it "plays", and prints what it saw.
times=N lets the film pass N times faster. Troubles: launch-error (its player doesn't open), load-failed (it can't play the
film), never-fetches (a firewall is in the way), never-begins (it takes the film and doesn't start), hangs-up (gone 3 s into
the film), gives-up (an error 3 s into it, once), taken (somebody starts another app 3 s into it), busy (another app is on it, and it opens slowly).

screen=N shows the film for real, in a browser: any device on the network opens http://<this computer>:N and is the TV's screen. It
plays with Shaka, the player inside a Chromecast (.local/tv-tests/shaka.js, or SHAKA=<file>), and gets the film from the
sender itself (from Windows' own Python: WSL answers nobody else on the network). LAN=<address> is this computer's, for a sender that knows only 127.0.0.1."""
import http.server, json, os, re, socket, ssl, struct, subprocess, sys, tempfile, threading, time, urllib.request
from urllib.parse import urljoin

ARGS = sys.argv[1:]
PORT = next((int(a) for a in ARGS if a.isdigit()), 8009)
TIMES = next((float(a[6:]) for a in ARGS if a.startswith('times=')), 1)
SCREEN = next((int(a[7:]) for a in ARGS if a.startswith('screen=')), 0)
HAS = set(ARGS).__contains__
CC = 'urn:x-cast:com.google.cast.'
T0 = time.time()


def tell(*a):
    print(f'{time.time() - T0:6.2f}', *a, flush=True)


def num(v):
    out = b''
    while v > 127:
        out += bytes([v & 127 | 128]); v >>= 7
    return out + bytes([v])


def seal(src, dst, about, what):
    b = b'\x08\0'
    for tag, s in ((0x12, src), (0x1a, dst), (0x22, about)):
        b += bytes([tag]) + num(len(s)) + s.encode()
    t = json.dumps(what).encode()
    b += b'\x28\0\x32' + num(len(t)) + t
    return struct.pack('>I', len(b)) + b


def unseal(b):
    out, i = {}, 0

    def n():
        nonlocal i
        v = s = 0
        while True:
            x = b[i]; i += 1; v |= (x & 127) << s; s += 7
            if x < 128: return v
    while i < len(b):
        tag = n()
        if tag & 7 == 0: n(); continue
        k = n(); out[tag >> 3] = b[i:i + k].decode(); i += k
    return out[2], out[3], out[4], json.loads(out.get(6) or 'null')


class TV:
    def __init__(s):
        s.lock, s.lines, s.app, s.film, s.volume, s.sessions = threading.RLock(), {}, None, None, 0.4, 0
        s.gave = False
        if HAS('busy'): s.app = {'appId': 'OTHER', 'sessionId': 'other', 'transportId': 'other', 'displayName': 'Another app'}

    def status(s, request=0):
        return {'type': 'RECEIVER_STATUS', 'requestId': request, 'status': {'applications': [s.app] if s.app else [], 'volume': {'level': s.volume, 'muted': False}}}

    def media(s, request=0):
        f = s.film
        if not f: return {'type': 'MEDIA_STATUS', 'requestId': request, 'status': []}
        m = {'mediaSessionId': f['id'], 'playerState': f['how'], 'currentTime': f['at'], 'activeTrackIds': f['on'], 'media': {'contentId': f['url'], 'duration': f['long'], 'tracks': [{'trackId': 7, 'type': 'TEXT'}] if f['words'] else []}}
        if f['how'] == 'IDLE' and f['why']: m['idleReason'] = f['why']
        return {'type': 'MEDIA_STATUS', 'requestId': request, 'status': [m]}

    def all(s, src, about, what):
        for line, open_ in list(s.lines.items()):
            if src in open_: line(src, '*', about, what)

    def came(s, line, src, dst, about, what):
        kind, request = what.get('type'), what.get('requestId', 0)
        back = lambda v: line(dst, src, about, v)
        if about == CC + 'tp.connection':
            if kind == 'CONNECT': s.lines[line].add(dst)
            return
        if dst not in s.lines[line]: tell('said without CONNECT:', dst, kind); return
        if about == CC + 'tp.heartbeat':
            if kind == 'PING': back({'type': 'PONG'})
            return
        if kind == 'GET_STATUS': return back(s.status(request) if about == CC + 'receiver' else s.media(request))
        tell(kind, {k: v for k, v in what.items() if k not in ('type', 'requestId', 'media', 'sessionId', 'textTrackStyle')})
        if kind == 'LAUNCH':
            if HAS('launch-error'): return back({'type': 'LAUNCH_ERROR', 'requestId': request, 'reason': 'CANCELLED'})
            def later():
                time.sleep(3 if HAS('busy') else .5)
                with s.lock:
                    s.sessions += 1; n = f'session-{s.sessions}'
                    s.app = {'appId': what['appId'], 'sessionId': n, 'transportId': n + '-t', 'displayName': 'Default Media Receiver'}
                    s.all('receiver-0', CC + 'receiver', s.status(request))
            threading.Thread(target=later, daemon=True).start()
        elif kind == 'STOP' and about == CC + 'receiver':
            if s.app and s.app['sessionId'] == what.get('sessionId'): s.app = s.film = None; tell('its player closed')
            s.all('receiver-0', CC + 'receiver', s.status(request))
        elif kind == 'SET_VOLUME':
            s.volume = what['volume'].get('level', s.volume); s.all('receiver-0', CC + 'receiver', s.status(request))
        elif kind == 'LOAD':
            m = what['media']
            s.film = f = {'id': s.sessions, 'url': m['contentId'], 'at': what.get('currentTime', 0), 'long': m.get('duration'), 'how': 'IDLE', 'why': '', 'on': [], 'words': False, 'goal': 0, 'have': 0, 'app': dst, 'request': request, 'paused': False, 'began': 0}
            tell('the film', re.sub(r'/\w{8,}/', '/<secret>/', f['url']), f'from {f["at"]:.1f} s of', f['long'])
            threading.Thread(target=s.show if SCREEN else s.play, args=(f,), daemon=True).start()
        elif s.film and kind in ('PLAY', 'PAUSE'):
            s.film['paused'] = kind == 'PAUSE'; s.film['how'] = 'PAUSED' if kind == 'PAUSE' else 'PLAYING'; s.all(dst, CC + 'media', s.media(request))
        elif s.film and kind == 'SEEK':
            s.film.update(at=what['currentTime'], goal=s.film['goal'] + 1, how='BUFFERING'); s.all(dst, CC + 'media', s.media(request))
        elif s.film and kind == 'EDIT_TRACKS_INFO':
            s.film['on'] = what['activeTrackIds']; s.all(dst, CC + 'media', s.media(request))
        else: back({'type': 'INVALID_REQUEST', 'requestId': request})

    def fetch(s, url):
        r = urllib.request.urlopen(urllib.request.Request(url, headers={'Origin': 'https://www.gstatic.com'}), timeout=60)
        if r.headers.get('Access-Control-Allow-Origin') not in ('*', 'https://www.gstatic.com'): raise ValueError('a page may not read it')
        return r.read()

    def fail(s, f, why):
        tell('gives up:', why)
        with s.lock:
            f.update(how='IDLE', why='ERROR'); s.all(f['app'], CC + 'media', {'type': 'LOAD_FAILED', 'requestId': f['request']})

    # ---- A browser as the screen ----
    def now(s):
        f = s.film
        if not f or f['how'] == 'IDLE' and f['why']: return {'id': 0}
        url = f['url'].replace('//127.0.0.1:', f'//{os.environ.get("LAN") or socket.gethostbyname(socket.gethostname())}:')
        return {'id': f['id'], 'url': url, 'at': f['at'], 'goal': f['goal'], 'paused': f['paused'], 'words': bool(f['on']), 'volume': s.volume}

    def show(s, f):
        time.sleep(20)
        if s.film is f and not f['began'] and not f['why']: s.fail(f, 'no browser shows it')

    def seen(s, what):
        """What the page says of its player: how it is, and how far."""
        with s.lock:
            f = s.film
            if not f or what.get('id') != f['id'] or f['why']: return
            if what.get('error'): tell('the browser:', what['error']); return s.fail(f, 'the browser') if not f['began'] else (f.update(how='IDLE', why='ERROR'), s.all(f['app'], CC + 'media', s.media()))
            if what.get('goal') != f['goal']: return
            f['words'] = f['words'] or bool(what.get('texts')); f['long'] = what.get('long') or f['long']
            how = what['how'] if what['how'] != 'PLAYING' or not f['paused'] else 'PAUSED'
            if how == 'FINISHED': f.update(how='IDLE', why='FINISHED'); tell('the end'); return s.all(f['app'], CC + 'media', s.media())
            if not f['began'] and how == 'BUFFERING': return
            f['at'] = what['at']
            if how != f['how']:
                first = not f['began']; f['began'] = f['began'] or time.time(); f['how'] = how
                tell(f'the browser: {how.lower()} at {f["at"]:.1f} s', what.get('picture', '')); s.all(f['app'], CC + 'media', s.media(f['request'] if first else 0))

    def play(s, f):
        if HAS('never-fetches'): time.sleep(8); return s.fail(f, 'nothing came')
        try:
            front = s.fetch(f['url']).decode()
            if HAS('load-failed'): return s.fail(f, 'load-failed')
            words = re.search(r'TYPE=SUBTITLES.*URI="([^"]+)"', front)
            film = urljoin(f['url'], [l for l in front.splitlines() if l and l[0] != '#'][0])
            text = s.fetch(film).decode()
            if '#EXT-X-ENDLIST' not in text: raise ValueError('the list is not whole')
            s.fetch(urljoin(film, re.search(r'MAP:URI="([^"]+)"', text)[1]))
            parts = [(float(a), urljoin(film, b)) for a, b in re.findall(r'#EXTINF:([\d.]+),\n(\S+)', text)]
            f['words'] = bool(words); f['long'] = sum(p[0] for p in parts)
            tell(f'{len(parts)} parts, {f["long"]:.1f} s;', re.search(r'CODECS="[^"]+"', front)[0], 'with subtitles' if words else '')
        except Exception as e: return s.fail(f, repr(e))
        if HAS('never-begins'): f['how'] = 'BUFFERING'; return
        subs = [urljoin(film, u) for u in re.findall(r'\n(w\S+)', s.fetch(urljoin(film, words[1])).decode())] if words else []
        goal, k, last = -1, 0, time.time()
        while s.film is f:
            if goal != f['goal']:
                goal, t, k = f['goal'], 0, 0
                while k < len(parts) - 1 and t + parts[k][0] <= f['at']: t += parts[k][0]; k += 1
                f['have'] = t
            if k < len(parts) and f['have'] < f['at'] + 30:
                began = time.time()
                try: b = s.fetch(parts[k][1])
                except Exception as e: return s.fail(f, f'part {k}: {e!r}')
                if f['on'] and k < len(subs):
                    w = s.fetch(subs[k]).decode()
                    if '-->' in w: tell(f'subtitles of part {k}:', w.split('\n')[3])
                if goal == f['goal']: f['have'] += parts[k][0]; k += 1
                tell(f'part {k - 1}: {len(b) / 1e6:.1f} MB in {(time.time() - began) * 1000:.0f} ms')
            now = time.time(); step, last = (now - last) * TIMES, now
            with s.lock:
                if not f['paused'] and f['have'] > f['at'] and f['how'] != 'PLAYING':
                    f['how'] = 'PLAYING'; f['began'] = f['began'] or now; tell(f'plays at {f["at"]:.1f} s'); s.all(f['app'], CC + 'media', s.media(f['request']))
                    step = 0
                if f['how'] == 'PLAYING': f['at'] = min(f['at'] + step, f['have'], f['long'])
                if f['how'] == 'PLAYING' and f['at'] >= f['long'] - .05:
                    f.update(how='IDLE', why='FINISHED'); tell('the end'); s.all(f['app'], CC + 'media', s.media()); return
                if f['began'] and now - f['began'] > 3:
                    if HAS('hangs-up'): tell('hangs up'); os._exit(0)
                    if HAS('gives-up') and not s.gave:
                        s.gave = True; f.update(how='IDLE', why='ERROR'); tell('gives up on this place'); s.all(f['app'], CC + 'media', s.media()); return
                    if HAS('taken'):
                        tell('another app is started there')
                        s.app = {'appId': 'OTHER', 'sessionId': 'other', 'transportId': 'other'}; s.film = None
                        s.all('receiver-0', CC + 'receiver', s.status()); return
            time.sleep(.05)


PAGE = """<!doctype html><meta name=viewport content="width=device-width"><title>Trial TV</title>
<style>html,body{margin:0;height:100%;background:#000;color:#fff;font:20px system-ui}video{width:100%;height:100%;display:block}
#say{position:fixed;inset:0;display:grid;place-items:center;text-align:center;background:#0b1626;border:0;color:#fff;font:inherit;width:100%}</style>
<div id=box><video playsinline></video></div><button id=say>Press to make this screen the TV</button><script src=shaka.js></script><script>
const v=document.querySelector('video'),say=document.getElementById('say'),show=t=>{say.textContent=t;say.style.display=t?'grid':'none'};
let p,id=0,goal=0,busy=false,on=false;
const tell=o=>fetch('/said',{method:'POST',body:JSON.stringify({id,goal,at:v.currentTime,...o})}).catch(()=>{});
const why=e=>e&&e.category?`Shaka ${e.category}/${e.code} ${JSON.stringify(e.data||'').slice(0,200)}`:String(e);
async function look(){ if(busy)return; busy=true; try{
  const n=await (await fetch('/now')).json();
  if(n.id!==id){ id=n.id; goal=n.goal||0; if(!id){await p.unload();show('Ready');} else { show('Opening…'); on=false;
    try{ await p.load(n.url,n.at); await v.play().catch(()=>{}); show(''); }catch(e){ show(why(e)); await tell({error:why(e)}); } } }
  else if(id){ v.volume=n.volume; if(n.goal!==goal){goal=n.goal;v.currentTime=n.at;} if(n.paused!==v.paused&&!v.ended) n.paused?v.pause():v.play().catch(()=>{});
    if(n.words!==on&&p.getTextTracks().length){on=n.words;p.selectTextTrack(p.getTextTracks()[0]);p.setTextTrackVisibility(on);}
    await tell({how:v.ended?'FINISHED':v.seeking||v.readyState<3?'BUFFERING':v.paused?'PAUSED':'PLAYING',long:v.duration||0,texts:p.getTextTracks().length,picture:v.videoWidth+'x'+v.videoHeight}); }
 }catch(e){show('The computer went away')} busy=false; }
say.onclick=async()=>{ say.onclick=null; shaka.polyfill.installAll(); if(!shaka.Player.isBrowserSupported())return show('This browser can’t play it');
  p=new shaka.Player(); await p.attach(v); p.setVideoContainer(document.getElementById('box')); p.addEventListener('error',e=>{show(why(e.detail));tell({error:why(e.detail)})}); show('Ready'); setInterval(look,300); };
if(location.hash==='#now')say.onclick();
</script>"""


def main():
    d = os.environ.get('CERT') or tempfile.mkdtemp()  # CERT=<folder> keeps the key, k and c: Windows has no openssl
    if not os.path.exists(d + '/c'):
        # Of the first version, as some receivers have: many programs won't read one.
        open(d + '/how', 'w').write('[req]\ndistinguished_name=d\nprompt=no\n[d]\nCN=trial\n')
        subprocess.run(['openssl', 'req', '-x509', '-x509v1', '-config', d + '/how', '-newkey', 'rsa:2048', '-nodes', '-keyout', d + '/k', '-out', d + '/c', '-days', '2'], check=True, capture_output=True)
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER); ctx.load_cert_chain(d + '/c', d + '/k')
    tv, server = TV(), socket.create_server(('127.0.0.1', PORT))
    tell('a Chromecast that isn’t there, on port', PORT)

    if SCREEN:
        class Page(http.server.BaseHTTPRequestHandler):
            def log_message(s, *a): pass
            def give(s, body, kind='application/json'):
                s.send_response(200); s.send_header('Content-Type', kind); s.send_header('Content-Length', str(len(body))); s.send_header('Cache-Control', 'no-store'); s.end_headers(); s.wfile.write(body)
            def do_GET(s):
                if s.path == '/now': return s.give(json.dumps(tv.now()).encode())
                if s.path == '/shaka.js': return s.give(open(os.environ.get('SHAKA') or os.path.join(os.path.dirname(__file__), '../.local/tv-tests/shaka.js'), 'rb').read(), 'text/javascript')
                tell('a screen:', s.headers.get('User-Agent', '')[:120]); s.give(PAGE.encode(), 'text/html; charset=utf-8')
            def do_POST(s):
                tv.seen(json.loads(s.rfile.read(int(s.headers['Content-Length'])))); s.give(b'{}')
        web = http.server.ThreadingHTTPServer(('0.0.0.0', SCREEN), Page); web.daemon_threads = True
        threading.Thread(target=web.serve_forever, daemon=True).start(); tell('its screen: port', SCREEN)

    def talk(c):
        try: c = ctx.wrap_socket(c, server_side=True)
        except (ssl.SSLError, OSError): return
        out = threading.Lock()

        def line(src, dst, about, what):
            try:
                with out: c.sendall(seal(src, dst, about, what))
            except OSError: pass
        tv.lines[line] = set(); b = b''
        try:
            while x := c.recv(65536):
                b += x
                while len(b) >= 4 and len(b) >= 4 + (n := struct.unpack('>I', b[:4])[0]):
                    said, b = b[4:4 + n], b[4 + n:]
                    with tv.lock: tv.came(line, *unseal(said))
        except OSError: pass
        del tv.lines[line]
    while True: threading.Thread(target=talk, args=(server.accept()[0],), daemon=True).start()


main()
