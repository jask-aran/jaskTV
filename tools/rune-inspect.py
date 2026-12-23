#!/usr/bin/env python3
"""Fast stdlib-only CLI client for Rune's ``--inspect-socket`` JSON-RPC 2.0 server.

Talks newline-delimited JSON-RPC 2.0 over one persistent TCP connection, e.g. an
``adb forward tcp:9222 localabstract:rune-inspect`` tunnel to the Fire TV. The Rune
``rune`` binary is not needed. Protocol verified against the pinned Rune checkout
(``.local/rune-android``, default pin in ``tools/rune-android.sh``):

* Framing: one JSON object per line, ``{"jsonrpc":"2.0","id":<int>,"method":...,
  "params":{...}}``; server replies one line per request, in order, and processes a
  connection strictly sequentially (no pipelining) --
  ``crates/rune-devtools/src/tooling/inspect_socket/transport.rs``
  (``serve_client_dyn``) and ``transport/loopback.rs``. Requests over 1 MiB are rejected.
* No greeting and no mandatory ``hello`` first: the server just reads lines
  (``protocol.rs: parse_line``). ``hello`` is an ordinary method whose result carries
  ``protocol``/``version``/``methods``/``defaultWindow``/``windows``/``frame``
  (``protocol.rs: hello_result_for_transport``). The desktop ``rune inspect`` probes it
  for diagnostics only.
* Methods: ``hello windows tree tree.diff a11y.audit find action capture.save snap
  input wait clock window.resize window.appearance window.foreground record.start
  record.stop quit`` (``protocol.rs: SUPPORTED_METHODS``). Mobile hosts reject
  ``window.resize``/``window.foreground``/``record.*``/``quit``
  (``inspect_socket/mobile.rs: dispatch_one``) -- use ``raw`` to see the exact error.
* ``tree`` result: ``{frame, revision, window, idle, tree:{elements:[...], ...}}``
  where each element has ``path``, ``role``, ``rect`` ([x, y, width, height]),
  ``focusable``, ``focused``, and optional ``key``/``testId``/``label``/``text``/
  ``help``/``description``/``selected`` (``tooling/trace/tree.rs: tree_json_core``).
* ``find`` is server-side with predicates ``role`` (case-insensitive), ``key``,
  ``testId``, ``label``, ``text`` (substring), ``within``, ``nth``, ``limit``
  (1..100, default 20); result ``{frame, revision, window, total, matched,
  ambiguous, match, candidates}`` (``inspect_socket/query.rs: parse_find/eval_find``).
  There is no server ``help`` predicate -- ``find --help-text`` below scans ``tree``
  client-side instead.
* ``input`` params: ``{events:[<script event>...], awaitFrame?:bool=true,
  paced?:bool=false, timeout?:<0..300s, default 10>, window?}``; a single ``event``
  object or a bare event object as params also works (``protocol.rs: parse_input``).
  Script key events are ``{"type":"key","name":"Down"}``; valid names are the DOM or
  script names from ``crates/rune-el/src/input/key_table.rs`` (``Down``/``ArrowDown``,
  ``Enter`` -- note: *not* ``Return``, ``Escape``, ``Tab``, ``F1``..``F24``, or any
  single character) plus boolean mods ``shift``/``ctrl``/``alt``/``logo``/``cmd``
  (``tooling/script.rs`` "key" step). With ``awaitFrame`` on a shown window the reply
  is deferred until a later frame is presented and the runtime settles:
  ``{frame, window, dispatched, presented:true}`` (mobile:
  ``inspect_socket/mobile/dispatch.rs: dispatch_input``). Distinct event ``"t"``
  timestamps are paced by splitting into per-timestamp buckets sent sequentially,
  mirroring ``crates/rune-cli/src/inspect_mcp.rs: forward_input_rpc`` (mobile
  dispatch itself ignores ``paced`` and the timestamps).
* ``wait`` params: at least one of ``key``/``text``/``idle:true``/``frame`` plus
  ``timeout``/``window`` (``inspect_socket/query.rs: parse_wait``); reply
  ``{frame, window, idle, matched:true}``.
* ``snap`` params: ``{path:<device-side .png path>, rect?:[x,y,w,h], window?}``
  (``protocol.rs: parse_snap``). The PNG is written *on the device* by Rune's
  off-thread writer to that guarded path (must not already exist, no symlink
  components, inside the app process's cwd or temp dir --
  ``inspect_socket/writer.rs: handle_snap_job``,
  ``inspect_socket/recording/path_guard.rs``); the reply is only
  ``{frame, window, path, width, height, scale, bytes}`` -- never inline image
  bytes. ``snap`` also requires the window to be currently shown on mobile hosts.
  So this client's ``snap OUT.png`` picks a device path, prints the server-reported
  path, and can ``adb pull`` it with ``--pull``; otherwise pull it yourself.
* Read timeouts mirror the Rune CLI: ``clamp(params.timeout + 5, 30, 310)`` seconds
  (``inspect_mcp.rs: rpc_read_timeout``); override with ``--io-timeout``.

Examples (after ``adb forward tcp:9222 localabstract:rune-inspect``)::

    tools/rune-inspect.py hello
    tools/rune-inspect.py tree --focused
    tools/rune-inspect.py find --key play_button
    tools/rune-inspect.py keys Down Down Enter --delay 0.12 --tree-after
    tools/rune-inspect.py input --file events.json
    echo '[{"type":"key","name":"Down"},{"type":"key","name":"Enter"}]' | tools/rune-inspect.py input
    tools/rune-inspect.py wait --text "Now playing" --timeout 20
    tools/rune-inspect.py snap .local/shots/rune.png --pull
    tools/rune-inspect.py raw tree '{}'

Connection options (``--host``/``--port``/``--addr``/``--io-timeout``) may appear
before or after the subcommand. Exit codes: 0 ok, 1 RPC/transport error (``find``
with no matches also exits 1), 2 usage error.
"""

import argparse
import base64
import json
import os
import shutil
import socket
import subprocess
import sys
import time
from pathlib import Path

DEFAULT_HOST = "127.0.0.1"
DEFAULT_PORT = 9222
CONNECT_TIMEOUT_S = 5.0
DEFAULT_IO_TIMEOUT_S = 30.0
MAX_REPLY_BYTES = 8 * 1024 * 1024  # mirrors rune-cli MAX_RPC_REPLY_BYTES
MAX_REQUEST_BYTES = 1024 * 1024  # server MAX_REQUEST_BYTES; longer lines are rejected
MAX_SCRIPT_SECS = 86400.0
DEFAULT_DEVICE_PACKAGE = "app.jasktv.rune"  # clients/rune/android/AndroidManifest.xml
WINDOWS_ADB = "/mnt/c/Users/jaska/AppData/Local/Android/Sdk/platform-tools/adb.exe"

# Shorthand-only aliases -> exact script key names accepted by the server
# (key_table.rs NAMED_KEYS dom_name/script_name; case-sensitive). JSON payloads
# given to `input` are sent verbatim and NOT passed through this table.
KEY_ALIASES = {
    "enter": "Enter", "return": "Enter",
    "escape": "Escape", "esc": "Escape",
    "tab": "Tab",
    "backspace": "Backspace",
    "delete": "Delete", "del": "Delete",
    "insert": "Insert", "ins": "Insert",
    "home": "Home", "end": "End",
    "pageup": "PageUp", "pgup": "PageUp",
    "pagedown": "PageDown", "pgdn": "PageDown",
    "left": "Left", "arrowleft": "Left",
    "right": "Right", "arrowright": "Right",
    "up": "Up", "arrowup": "Up",
    "down": "Down", "arrowdown": "Down",
    "contextmenu": "ContextMenu", "menu": "ContextMenu",
    "printscreen": "PrintScreen",
    "capslock": "CapsLock", "numlock": "NumLock", "scrolllock": "ScrollLock",
    "pause": "Pause", "break": "Pause",
    "space": " ", "spacebar": " ",
    "browserback": "BrowserBack", "browserforward": "BrowserForward",
    "mediaplaypause": "MediaPlayPause", "playpause": "MediaPlayPause",
    "mediaplay": "MediaPlay", "mediapause": "MediaPause",
    "mediatracknext": "MediaTrackNext", "medianext": "MediaTrackNext",
    "mediatrackprevious": "MediaTrackPrevious", "mediaprevious": "MediaTrackPrevious",
    "mediastop": "MediaStop", "mediafastforward": "MediaFastForward",
    "mediarewind": "MediaRewind", "rewind": "MediaRewind",
}
MOD_ALIASES = {
    "ctrl": "ctrl", "control": "ctrl",
    "cmd": "cmd", "command": "cmd", "meta": "cmd", "super": "cmd", "logo": "cmd", "win": "cmd",
    "shift": "shift",
    "alt": "alt", "option": "alt", "opt": "alt",
}


class UsageError(Exception):
    """Client-side usage problem: exit 2, no request was sent (for this input)."""


class ConnError(Exception):
    """Transport problem: connect failed, EOF, timeout, oversized/garbled reply."""


class RpcError(Exception):
    def __init__(self, code, message, data=None):
        super().__init__(message)
        self.code = code
        self.message = message
        self.data = data


def eprint(*args):
    print(*args, file=sys.stderr)


def trunc(text, limit=100):
    s = str(text).replace("\n", " ")
    return s if len(s) <= limit else s[: limit - 1] + "…"


def fmt_rect(rect):
    if not isinstance(rect, (list, tuple)):
        return f"rect={rect!r}"
    return "rect=[" + ",".join(f"{float(v):g}" for v in rect) + "]"


def fmt_element(el):
    """One-line summary of a tree/find element dict: path, key, role, rect, flags, texts."""
    parts = []
    if el.get("focused"):
        parts.append("*FOCUSED*")
    parts.append(str(el.get("path", "?")))
    if el.get("key") is not None:
        parts.append(f"key={el['key']}")
    if el.get("testId") is not None:
        parts.append(f"testId={el['testId']}")
    if el.get("role") is not None:
        parts.append(f"role={el['role']}")
    if el.get("rect") is not None:
        parts.append(fmt_rect(el["rect"]))
    flags = [f for f in ("focusable", "focused", "focusVisible", "inert", "disabled", "selected", "secure")
             if el.get(f) is True]
    if flags:
        parts.append("flags=" + ",".join(flags))
    for field in ("text", "label", "help", "description"):
        if el.get(field):
            parts.append(f'{field}="{trunc(el[field])}"')
    return " ".join(parts)


def focused_elements(elements):
    return [e for e in elements if isinstance(e, dict) and e.get("focused")]


def print_json(value):
    print(json.dumps(value, indent=2, ensure_ascii=False))


def derived_io_timeout(params, override):
    if override is not None:
        return override
    t = params.get("timeout") if isinstance(params, dict) else None
    if isinstance(t, (int, float)) and t == t and t not in (float("inf"), float("-inf")) and t >= 0:
        return max(30.0, min(310.0, float(t) + 5.0))
    return DEFAULT_IO_TIMEOUT_S


class Client:
    """One persistent TCP connection; requests are sent strictly one at a time."""

    def __init__(self, host, port, io_timeout=None):
        self.host = host
        self.port = port
        self.io_timeout = io_timeout
        self._id = 0
        self._buf = bytearray()
        try:
            self.sock = socket.create_connection((host, port), timeout=CONNECT_TIMEOUT_S)
        except ConnectionRefusedError:
            raise ConnError(
                f"connection refused by {host}:{port}. Is the tunnel up?\n"
                f"  adb forward tcp:{port} localabstract:rune-inspect\n"
                "  (device side, once before launch: "
                "adb shell setprop debug.jasktv.inspect localabstract:rune-inspect)"
            ) from None
        except socket.gaierror as err:
            raise ConnError(f"cannot resolve {host}:{port}: {err}") from None
        except (socket.timeout, TimeoutError):
            raise ConnError(
                f"connection to {host}:{port} timed out. Is the tunnel up?\n"
                f"  adb forward tcp:{port} localabstract:rune-inspect\n"
                "  (device side, once before launch: "
                "adb shell setprop debug.jasktv.inspect localabstract:rune-inspect)"
            ) from None
        except OSError as err:
            raise ConnError(f"cannot connect to {host}:{port}: {err}") from None
        self.sock.settimeout(self.io_timeout or DEFAULT_IO_TIMEOUT_S)

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        self.close()

    def close(self):
        try:
            self.sock.close()
        except OSError:
            pass

    def _readline(self, timeout):
        self.sock.settimeout(timeout)
        while True:
            nl = self._buf.find(b"\n")
            if nl >= 0:
                line = bytes(self._buf[:nl])
                del self._buf[: nl + 1]
                return line
            if len(self._buf) > MAX_REPLY_BYTES:
                raise ConnError(f"reply exceeds {MAX_REPLY_BYTES}-byte limit")
            try:
                chunk = self.sock.recv(65536)
            except socket.timeout:
                raise ConnError(
                    f"timed out after {timeout:g}s waiting for a reply "
                    "(increase --io-timeout, or the server-side --timeout)"
                ) from None
            except OSError as err:
                raise ConnError(f"read failed: {err}") from None
            if not chunk:
                if self._buf:
                    line = bytes(self._buf)
                    self._buf.clear()
                    return line
                raise ConnError(
                    "server closed the connection before replying. If this port is an "
                    f"adb forward (tcp:{self.port} localabstract:rune-inspect), the forward "
                    "accepted the connection but the device side is not answering: check "
                    "the forward is active, the setprop was set before launch, and the "
                    "tooling app is running and presented a frame"
                )
            self._buf.extend(chunk)

    def call(self, method, params=None, io_timeout=None):
        if params is None:
            params = {}
        if not isinstance(params, dict):
            raise UsageError("params must be a JSON object")
        self._id += 1
        req = {"jsonrpc": "2.0", "id": self._id, "method": method, "params": params}
        line = json.dumps(req, ensure_ascii=False, separators=(",", ":"))
        if len(line.encode("utf-8")) > MAX_REQUEST_BYTES:
            raise UsageError(f"request line exceeds the server's {MAX_REQUEST_BYTES}-byte limit")
        timeout = derived_io_timeout(params, io_timeout if io_timeout is not None else self.io_timeout)
        self.sock.settimeout(timeout)
        try:
            self.sock.sendall(line.encode("utf-8") + b"\n")
        except OSError as err:
            raise ConnError(f"send failed: {err}") from None
        raw = self._readline(timeout)
        try:
            resp = json.loads(raw.decode("utf-8"))
        except (UnicodeDecodeError, json.JSONDecodeError) as err:
            raise ConnError(f"invalid reply from server: {err}") from None
        if not isinstance(resp, dict) or ("result" not in resp and "error" not in resp):
            raise ConnError(f"invalid JSON-RPC reply: {trunc(raw.decode('utf-8', 'replace'))}")
        if resp.get("id") != self._id:
            raise ConnError(f"protocol error: reply id {resp.get('id')!r} != request id {self._id}")
        if "error" in resp:
            err = resp["error"] if isinstance(resp["error"], dict) else {}
            raise RpcError(err.get("code", "unknown"), err.get("message", "unknown error"), err.get("data"))
        return resp["result"]


# --------------------------------------------------------------------------
# Shorthand key handling (`keys`, and bare tokens to `input`)

def key_events_for_token(token):
    """Expand one shorthand token to a list of script key events.

    Forms: ``Down``, ``Return`` (-> Enter), ``F1``, ``a``, ``ctrl+a``,
    ``cmd+shift+Left``, ``Down*3``. Unknown names pass through verbatim and the
    server rejects them with its own message.
    """
    name, repeat = token, 1
    if "*" in token:
        head, _, tail = token.rpartition("*")
        if head and tail.isdigit():
            name, repeat = head, int(tail)
    mods = {}
    key_name = name
    if "+" in name:
        parts = name.split("+")
        if all(p.strip().lower() in MOD_ALIASES for p in parts[:-1]) and parts[-1]:
            for mod in parts[:-1]:
                mods[MOD_ALIASES[mod.strip().lower()]] = True
            key_name = parts[-1]
    canonical = KEY_ALIASES.get(key_name.lower(), key_name)
    ev = {"type": "key", "name": canonical}
    ev.update(mods)
    return [dict(ev) for _ in range(repeat)]


def tokens_to_events(tokens):
    out = []
    for tok in tokens:
        out.extend(key_events_for_token(tok))
    return out


def describe_key_event(ev):
    mods = [m for m in ("ctrl", "cmd", "shift", "alt", "logo") if ev.get(m)]
    name = ev.get("name", "?")
    label = {" ": "Space"}.get(name, name)
    return "+".join(mods + [label]) if mods else label


# --------------------------------------------------------------------------
# `input` payload handling (mirrors rune-cli build_input_params/forward_input_rpc)

def parse_json_text(text, label):
    try:
        return json.loads(text)
    except json.JSONDecodeError as err:
        raise UsageError(f"invalid JSON in {label}: {err}") from None


def load_input_params(args):
    payload = None
    if args.file:
        try:
            payload = parse_json_text(Path(args.file).read_text(encoding="utf-8"), args.file)
        except OSError as err:
            raise UsageError(f"cannot read {args.file}: {err}") from None
    elif args.events:
        first = args.events[0].lstrip()
        if first.startswith("[") or first.startswith("{"):
            payload = parse_json_text(" ".join(args.events), "argument")
        else:
            payload = tokens_to_events(args.events)
    elif args.stdin_flag or not sys.stdin.isatty():
        payload = parse_json_text(sys.stdin.buffer.read().decode("utf-8"), "stdin")
    else:
        raise UsageError("input needs events: key names, a JSON array argument, --file, or stdin")

    extra = {}
    if isinstance(payload, list):
        events = payload
    elif isinstance(payload, dict):
        if "events" in payload or "event" in payload:
            extra = {k: v for k, v in payload.items() if k not in ("events", "event")}
            events = payload.get("events")
            if events is None:
                events = [payload["event"]]
        else:
            events = [payload]
    else:
        raise UsageError("input payload must be a JSON array of events or a JSON object")
    if not isinstance(events, list) or not all(isinstance(e, dict) for e in events):
        raise UsageError("input events must be an array of JSON objects")

    params = dict(extra)
    params["events"] = events
    if args.window is not None:
        params["window"] = args.window
    if args.await_frame is not None:
        params["awaitFrame"] = args.await_frame
    if args.paced:
        params["paced"] = True
    if args.timeout is not None:
        params["timeout"] = args.timeout
    return params


def split_paced_buckets(events):
    """Group events by equal "t" (stable order), or None for a single atomic send.

    Mirrors rune-cli forward_input_rpc: multi-timestamp batches are sent as
    sequential awaitFrame=true calls, one bucket per distinct timestamp.
    """
    if len(events) < 2:
        return None
    tagged = []
    for idx, ev in enumerate(events):
        if not isinstance(ev, dict):
            return None
        t = ev.get("t", 0)
        if t is None:
            t = 0
        if not isinstance(t, (int, float)) or t != t or t in (float("inf"), float("-inf")):
            return None
        if not (0.0 <= float(t) <= MAX_SCRIPT_SECS):
            return None
        tagged.append((float(t) + 0.0, idx, ev))  # +0.0 normalizes -0.0
    if all(t == tagged[0][0] for t, _, _ in tagged):
        return None
    tagged.sort(key=lambda item: (item[0], item[1]))
    buckets, current, current_t = [], [], None
    for t, _, ev in tagged:
        if current_t is None or t == current_t:
            current.append(ev)
            current_t = t
        else:
            buckets.append(current)
            current, current_t = [ev], t
    if current:
        buckets.append(current)
    return buckets if len(buckets) >= 2 else None


def send_input(client, params):
    events = params.get("events") or []
    await_frame = params.get("awaitFrame", True)
    buckets = split_paced_buckets(events) if await_frame is not False else None
    if not buckets:
        return client.call("input", params)
    start = time.monotonic()
    total, steps, last = 0, 0, None
    for bucket in buckets:
        step = {"events": bucket, "awaitFrame": True}
        if params.get("window") is not None:
            step["window"] = params["window"]
        if params.get("timeout") is not None:
            step["timeout"] = max(float(params["timeout"]) - (time.monotonic() - start), 0.0)
        last = client.call("input", step)
        steps += 1
        if isinstance(last, dict) and isinstance(last.get("dispatched"), int):
            total += last["dispatched"]
    out = dict(last) if isinstance(last, dict) else {"result": last}
    out["dispatched"] = total
    out["steps"] = steps
    return out


# --------------------------------------------------------------------------
# Subcommands

def add_window_arg(parser):
    parser.add_argument("--window", default=None, help="window key (default: server default window)")


def cmd_hello(args, client):
    result = client.call("hello", {})
    if result.get("protocol") not in (None, "rune-inspect"):
        eprint(f"warning: unexpected protocol {result.get('protocol')!r} (expected 'rune-inspect')")
    print_json(result)
    return 0


def cmd_windows(args, client):
    result = client.call("windows", {})
    if args.json:
        print_json(result)
        return 0
    default = result.get("defaultWindow")
    for win in result.get("windows", []):
        mark = "*" if win.get("key") == default else " "
        print(f"{mark} {win.get('key')} frame={win.get('frame')} revision={win.get('revision')} "
              f"idle={win.get('idle')} shown={win.get('shown')} clock={win.get('clockMode')}")
    print(f"defaultWindow={default} frame={result.get('frame')}")
    return 0


def fetch_tree(client, args):
    params = {}
    if args.window is not None:
        params["window"] = args.window
    return client.call("tree", params)


def tree_matches(el, args):
    if args.focused and not el.get("focused"):
        return False
    if args.focusable and not el.get("focusable"):
        return False
    if args.key and args.key not in str(el.get("key") or "") and args.key not in str(el.get("path") or ""):
        return False
    if args.role and str(el.get("role") or "").lower() != args.role.lower():
        return False
    if args.text:
        haystacks = [str(el.get(f) or "") for f in ("text", "label", "help", "description")]
        if not any(args.text in h for h in haystacks):
            return False
    return True


def cmd_tree(args, client):
    result = fetch_tree(client, args)
    if args.json:
        print_json(result)
        return 0
    tree = result.get("tree") or {}
    elements = [e for e in tree.get("elements", []) if isinstance(e, dict)]
    print(f"window={result.get('window')} frame={result.get('frame')} "
          f"revision={result.get('revision')} idle={result.get('idle')}")
    extras = []
    if tree.get("viewport") is not None:
        extras.append(f"viewport={tree['viewport']}")
    if tree.get("title"):
        extras.append(f"title={tree['title']!r}")
    if tree.get("animating"):
        extras.append("animating=true")
    if extras:
        print("  ".join(extras))
    for el in focused_elements(elements):
        print("focused: " + fmt_element(el))
    if not focused_elements(elements):
        print("focused: (none)")
    warnings = tree.get("warnings") or []
    for warn in warnings[:20]:
        print(f"warning: {trunc(warn)}")
    if len(warnings) > 20:
        print(f"warning: ... and {len(warnings) - 20} more")
    if args.summary:
        print(f"elements: {len(elements)}")
        return 0
    shown = [el for el in elements if tree_matches(el, args)]
    limit = args.max_lines
    for el in shown[:limit] if limit > 0 else shown:
        print(fmt_element(el))
    if limit > 0 and len(shown) > limit:
        print(f"... ({len(shown) - limit} more matching elements; --max-lines 0 shows all)")
    return 0


def cmd_find(args, client):
    if args.help_text is not None:
        # No server-side help predicate: scan the tree client-side.
        result = fetch_tree(client, args)
        tree = result.get("tree") or {}
        elements = [e for e in tree.get("elements", []) if isinstance(e, dict)]
        matched = []
        for el in elements:
            if args.help_text not in str(el.get("help") or ""):
                continue
            if args.key and args.key not in str(el.get("key") or "") and args.key not in str(el.get("path") or ""):
                continue
            if args.text and not any(args.text in str(el.get(f) or "") for f in ("text", "label", "help")):
                continue
            if args.role and str(el.get("role") or "").lower() != args.role.lower():
                continue
            matched.append(el)
        print(f"window={result.get('window')} frame={result.get('frame')} revision={result.get('revision')} "
              f"total={len(matched)} (client-side help scan of tree)")
        chosen = matched[args.nth] if args.nth is not None and args.nth < len(matched) else None
        if chosen is not None:
            print("match: " + fmt_element(chosen))
        elif args.nth is None and len(matched) == 1:
            print("match: " + fmt_element(matched[0]))
        elif len(matched) > 1 and args.nth is None:
            print("ambiguous: pass --nth to choose")
        for el in matched[: args.limit]:
            print(fmt_element(el))
        return 0 if matched else 1

    params = {}
    for field, attr in (("role", "role"), ("key", "key"), ("testId", "test_id"),
                        ("label", "label"), ("text", "text"), ("within", "within")):
        if getattr(args, attr) is not None:
            params[field] = getattr(args, attr)
    if not any(k in params for k in ("role", "key", "testId", "label", "text")):
        raise UsageError('find needs a selector: --role/--key/--test-id/--label/--text (or --help-text)')
    if args.window is not None:
        params["window"] = args.window
    if args.nth is not None:
        params["nth"] = args.nth
    params["limit"] = args.limit
    result = client.call("find", params)
    if args.json:
        print_json(result)
    else:
        print(f"window={result.get('window')} frame={result.get('frame')} revision={result.get('revision')} "
              f"total={result.get('total')} matched={result.get('matched')} ambiguous={result.get('ambiguous')}")
        if result.get("match"):
            print("match: " + fmt_element(result["match"]))
        for cand in result.get("candidates", []):
            print(fmt_element(cand))
    return 0 if result.get("total", 0) > 0 else 1


def cmd_input(args, client):
    result = send_input(client, load_input_params(args))
    print_json(result)
    return 0


def cmd_keys(args, client):
    events = tokens_to_events(args.keys)
    total = len(events)
    for index, ev in enumerate(events):
        params = {"events": [ev], "awaitFrame": not args.no_await_frame}
        if args.window is not None:
            params["window"] = args.window
        if args.timeout is not None:
            params["timeout"] = args.timeout
        try:
            result = client.call("input", params)
        except RpcError as err:
            eprint(f"step {index + 1}/{total} ({describe_key_event(ev)}) failed")
            raise err
        line = f"{index + 1}/{total} {describe_key_event(ev)}: dispatched={result.get('dispatched')} frame={result.get('frame')}"
        if result.get("presented"):
            line += " presented=true"
        print(line, flush=True)
        if args.tree_after:
            try:
                tres = fetch_tree(client, args)
            except (RpcError, ConnError) as err:
                eprint(f"  (tree-after failed: {err})")
            else:
                elements = (tres.get("tree") or {}).get("elements", [])
                foc = focused_elements(elements)
                rev = tres.get("revision")
                if foc:
                    print(f"  focused (revision={rev}): " + fmt_element(foc[0]), flush=True)
                else:
                    print(f"  focused (revision={rev}): (none)", flush=True)
        if index < total - 1 and args.delay > 0:
            time.sleep(args.delay)
    return 0


def cmd_wait(args, client):
    params = {}
    if args.window is not None:
        params["window"] = args.window
    if args.key is not None:
        params["key"] = args.key
    if args.text is not None:
        params["text"] = args.text
    if args.idle:
        params["idle"] = True
    if args.frame is not None:
        params["frame"] = args.frame
    if args.timeout is not None:
        params["timeout"] = args.timeout
    if not any(k in params for k in ("key", "text", "idle", "frame")):
        raise UsageError("wait needs a condition: --key, --text, --idle, or --frame")
    print_json(client.call("wait", params))
    return 0


def resolve_adb(args):
    candidates = [getattr(args, "adb", None), os.environ.get("ADB"),
                  shutil.which("adb"), shutil.which("adb.exe")]
    if WINDOWS_ADB and Path(WINDOWS_ADB).exists():
        candidates.append(WINDOWS_ADB)
    for cand in candidates:
        if cand:
            return cand
    return None


def pull_snap(args, device_path, local_out):
    adb = resolve_adb(args)
    if not adb:
        eprint("no adb found (try --adb PATH or set ADB); pull the device file yourself")
        return False
    base = [adb]
    if getattr(args, "serial", None):
        base += ["-s", args.serial]
    try:
        proc = subprocess.run(base + ["pull", device_path, local_out],
                              capture_output=True, text=True, timeout=120)
    except (OSError, subprocess.TimeoutExpired) as err:
        eprint(f"adb pull failed to run: {err}")
        proc = None
    if proc is not None and proc.returncode == 0 and Path(local_out).exists() and Path(local_out).stat().st_size > 0:
        print(f"pulled {device_path} -> {local_out} (adb pull)")
        return True
    if proc is not None:
        eprint(f"adb pull failed: {trunc((proc.stderr or proc.stdout or '').strip(), 300)}")
    # App-private cache files are not readable by shell on non-debuggable builds;
    # run-as works only when the app is debuggable. Try it before giving up.
    pkg = args.package
    try:
        proc = subprocess.run(base + ["exec-out", "run-as", pkg, "cat", device_path],
                              capture_output=True, timeout=120)
    except (OSError, subprocess.TimeoutExpired) as err:
        eprint(f"adb run-as cat failed to run: {err}")
        return False
    if proc.returncode == 0 and proc.stdout.startswith(b"\x89PNG"):
        Path(local_out).write_bytes(proc.stdout)
        print(f"pulled {device_path} -> {local_out} (adb exec-out run-as {pkg} cat)")
        return True
    eprint("adb run-as cat also failed (app not debuggable, or wrong --package/--device-path)")
    return False


def parse_rect(text):
    parts = text.split(",")
    if len(parts) != 4:
        raise UsageError(f"--rect needs x,y,width,height (got {text!r})")
    try:
        rect = [float(p) for p in parts]
    except ValueError:
        raise UsageError(f"--rect needs four numbers (got {text!r})") from None
    if rect[2] <= 0 or rect[3] <= 0:
        raise UsageError("--rect width and height must be positive")
    return rect


def cmd_snap(args, client):
    package = args.package or DEFAULT_DEVICE_PACKAGE
    device_path = args.device_path
    if not device_path:
        device_dir = (args.device_dir or f"/data/data/{package}/cache").rstrip("/")
        base = Path(args.out).name or "rune-snap.png"
        stem = base[:-4] if base.lower().endswith(".png") else base
        stamp = time.strftime("%Y%m%d-%H%M%S")
        device_path = f"{device_dir}/{stem}-{stamp}.png"
    params = {"path": device_path}
    if args.window is not None:
        params["window"] = args.window
    if args.rect is not None:
        params["rect"] = parse_rect(args.rect)
    try:
        result = client.call("snap", params, io_timeout=args.timeout)
    except RpcError as err:
        if err.code == -32001:
            eprint("hint: snap needs the window shown/presented on the device")
        elif err.code == -32003:
            eprint("hint: device path rejected by Rune's output guard (must be a new .png file "
                 "inside the app's cwd/temp dir, no symlinks); try --device-path/--device-dir")
        raise
    for field in ("pngBase64", "base64", "pngB64"):
        blob = result.get(field) if isinstance(result, dict) else None
        if isinstance(blob, str) and blob:
            Path(args.out).write_bytes(base64.b64decode(blob))
            print(f"saved inline snap -> {args.out}")
            return 0
    device_path = result.get("path", device_path) if isinstance(result, dict) else device_path
    print(f"snap written on device: {device_path}")
    if isinstance(result, dict):
        print(f"  window={result.get('window')} frame={result.get('frame')} "
              f"{result.get('width')}x{result.get('height')} scale={result.get('scale')} "
              f"bytes={result.get('bytes')}")
    if args.pull:
        return 0 if pull_snap(args, device_path, args.out) else 1
    print(f"pull it with: adb pull {device_path} {args.out}")
    return 0


def cmd_raw(args, client):
    if args.params_file:
        try:
            text = Path(args.params_file).read_text(encoding="utf-8")
        except OSError as err:
            raise UsageError(f"cannot read {args.params_file}: {err}") from None
        params = parse_json_text(text, args.params_file)
    elif args.params is not None:
        if args.params == "-":
            params = parse_json_text(sys.stdin.buffer.read().decode("utf-8"), "stdin")
        elif args.params.startswith("@"):
            try:
                params = parse_json_text(Path(args.params[1:]).read_text(encoding="utf-8"), args.params[1:])
            except OSError as err:
                raise UsageError(f"cannot read {args.params[1:]}: {err}") from None
        else:
            params = parse_json_text(args.params, "params")
    else:
        params = {}
    if params is None:
        params = {}
    if not isinstance(params, dict):
        raise UsageError("params must be a JSON object (the server rejects non-object params)")
    print_json(client.call(args.method, params))
    return 0


# --------------------------------------------------------------------------
# Argument parsing

def add_conn_args(parser):
    parser.add_argument("--host", default=argparse.SUPPRESS,
                        help=f"inspect host (default {DEFAULT_HOST})")
    parser.add_argument("--port", type=int, default=argparse.SUPPRESS,
                        help=f"inspect TCP port (default {DEFAULT_PORT})")
    parser.add_argument("--addr", default=argparse.SUPPRESS,
                        help="host:port or tcp://host:port (overrides --host/--port)")
    parser.add_argument("--io-timeout", type=float, default=argparse.SUPPRESS,
                        help="socket read timeout in seconds (default: derived from the "
                             "request timeout, min 30s)")


def build_parser():
    common = argparse.ArgumentParser(add_help=False)
    add_conn_args(common)

    parser = argparse.ArgumentParser(
        prog="rune-inspect.py",
        description="Drive Rune --inspect-socket JSON-RPC over adb-forwarded TCP "
                    "(adb forward tcp:9222 localabstract:rune-inspect).",
        epilog="Connection options may appear before or after the subcommand.",
    )
    add_conn_args(parser)
    sub = parser.add_subparsers(dest="cmd", required=True)

    p = sub.add_parser("hello", parents=[common], help="print the server hello result")
    p.set_defaults(func=cmd_hello)

    p = sub.add_parser("windows", parents=[common], help="list open windows")
    p.add_argument("--json", action="store_true", help="print raw JSON result")
    p.set_defaults(func=cmd_windows)

    p = sub.add_parser("tree", parents=[common], help="print a window's UI tree (human summary by default)")
    add_window_arg(p)
    p.add_argument("--key", default=None, help="only elements whose key/path contains this substring")
    p.add_argument("--text", default=None, help="only elements whose text/label/help/description contains this")
    p.add_argument("--role", default=None, help="only elements with this role (case-insensitive exact)")
    p.add_argument("--focused", action="store_true", help="only the focused element(s)")
    p.add_argument("--focusable", action="store_true", help="only focusable elements")
    p.add_argument("--summary", action="store_true", help="header + focused + element count only")
    p.add_argument("--json", action="store_true", help="print the raw JSON-RPC result")
    p.add_argument("--max-lines", type=int, default=1000,
                   help="max element lines in human mode (0 = all; default 1000)")
    p.set_defaults(func=cmd_tree)

    p = sub.add_parser("find", parents=[common],
                       help="find elements (server-side find; --help-text scans the tree client-side)")
    add_window_arg(p)
    p.add_argument("--key", default=None, help="exact element key or /-separated path suffix")
    p.add_argument("--text", default=None, help="substring of element text (case-sensitive)")
    p.add_argument("--label", default=None, help="substring of element label (case-sensitive)")
    p.add_argument("--role", default=None, help="accessibility role (case-insensitive exact)")
    p.add_argument("--test-id", dest="test_id", default=None, help="exact El::test_id")
    p.add_argument("--within", default=None, help="restrict to subtree of this key/path suffix")
    p.add_argument("--help-text", dest="help_text", default=None,
                   help="substring of element help (client-side tree scan; no server predicate)")
    p.add_argument("--nth", type=int, default=None, help="0-based match index")
    p.add_argument("--limit", type=int, default=20, help="max candidates (1..100; default 20)")
    p.add_argument("--json", action="store_true", help="print the raw JSON-RPC result")
    p.set_defaults(func=cmd_find)

    p = sub.add_parser("input", parents=[common],
                       help="send script events: key names, a JSON array argument, --file, or stdin JSON")
    p.add_argument("events", nargs="*", metavar="EVENT",
                   help="key names (Down Enter ctrl+a Down*3) or one JSON array/object argument")
    p.add_argument("--file", default=None, help="JSON file: array of events, one event, or {events:[...]}")
    p.add_argument("--stdin", dest="stdin_flag", action="store_true", help="read the JSON payload from stdin")
    add_window_arg(p)
    p.add_argument("--await-frame", dest="await_frame", action="store_true", default=None,
                   help="await a presented frame after dispatch (server default: true)")
    p.add_argument("--no-await-frame", dest="await_frame", action="store_false",
                   help="do not await a frame (immediate reply)")
    p.add_argument("--paced", action="store_true", help="send \"paced\": true (desktop hosts pace by event \"t\")")
    p.add_argument("--timeout", type=float, default=None,
                   help="server timeout in seconds for awaitFrame (0..300, default 10)")
    p.set_defaults(func=cmd_input)

    p = sub.add_parser("keys", parents=[common], aliases=["seq"],
                       help="press keys one at a time: keys Down Down Enter")
    p.add_argument("keys", nargs="+", metavar="KEY",
                   help="key names, e.g. Down, Return (=Enter), ctrl+a, Down*3")
    p.add_argument("--delay", type=float, default=0.12,
                   help="seconds to wait between key presses (default 0.12)")
    add_window_arg(p)
    p.add_argument("--timeout", type=float, default=None,
                   help="per-step server timeout in seconds for awaitFrame (0..300)")
    p.add_argument("--no-await-frame", action="store_true", help="do not await a frame after each key")
    p.add_argument("--tree-after", action="store_true", help="print the focused element after each key")
    p.set_defaults(func=cmd_keys)

    p = sub.add_parser("wait", parents=[common], help="wait for a key/text/idle/frame condition")
    add_window_arg(p)
    p.add_argument("--key", default=None, help="live element key or /-separated path suffix")
    p.add_argument("--text", default=None, help="case-sensitive substring of any element text/label")
    p.add_argument("--idle", action="store_true", help="wait until the window stops requesting redraws")
    p.add_argument("--frame", type=int, default=None, help="wait until presented frame >= this")
    p.add_argument("--timeout", type=float, default=None,
                   help="server timeout in seconds (0..300, default 10)")
    p.set_defaults(func=cmd_wait)

    p = sub.add_parser("snap", parents=[common],
                       help="capture a PNG on the device (path-guarded), optionally adb-pull it")
    p.add_argument("out", help="local output .png path (written only with --pull or inline replies)")
    add_window_arg(p)
    p.add_argument("--rect", default=None, help="crop rect x,y,width,height in logical points")
    p.add_argument("--device-path", default=None,
                   help="exact device-side .png path (must be new; default: app cache dir with a timestamp)")
    p.add_argument("--device-dir", default=None,
                   help=f"device directory for the default path (default: /data/data/<package>/cache)")
    p.add_argument("--package", default=None,
                   help=f"app package for the default device dir / run-as fallback (default {DEFAULT_DEVICE_PACKAGE})")
    p.add_argument("--pull", action="store_true", help="adb pull (or run-as cat) the PNG to OUT after capture")
    p.add_argument("--serial", default=None, help="adb -s serial for --pull")
    p.add_argument("--adb", default=None, help="adb binary for --pull (default: $ADB or PATH)")
    p.add_argument("--timeout", type=float, default=None,
                   help="socket read timeout in seconds for this capture (not a server param)")
    p.add_argument("--json", action="store_true", help="accepted for symmetry; snap prints a summary either way")
    p.set_defaults(func=cmd_snap)

    p = sub.add_parser("raw", parents=[common], help="send an arbitrary JSON-RPC method")
    p.add_argument("method", help="method name, e.g. tree.diff")
    p.add_argument("params", nargs="?", default=None,
                   help='params JSON object, @file, or - for stdin (default {})')
    p.add_argument("--params-file", default=None, help="read the params JSON object from a file")
    p.set_defaults(func=cmd_raw)

    return parser


def resolve_endpoint(args):
    host = getattr(args, "host", DEFAULT_HOST)
    port = getattr(args, "port", DEFAULT_PORT)
    addr = getattr(args, "addr", None)
    if addr:
        text = addr.removeprefix("tcp://")
        if text.startswith("["):
            end = text.find("]")
            if end < 0 or not text[end + 1:].startswith(":"):
                raise UsageError(f"--addr {addr!r} must look like host:port, [::1]:port, or tcp://host:port")
            host, port_text = text[1:end], text[end + 2:]
        else:
            host, sep, port_text = text.rpartition(":")
            if not sep or not host:
                raise UsageError(f"--addr {addr!r} must look like host:port or tcp://host:port")
        try:
            port = int(port_text)
        except ValueError:
            raise UsageError(f"--addr {addr!r} has a non-numeric port") from None
    if not (0 < int(port) < 65536):
        raise UsageError(f"port {port} out of range")
    return host, int(port), getattr(args, "io_timeout", None)


def main(argv=None):
    args = build_parser().parse_args(argv)
    try:
        host, port, io_timeout = resolve_endpoint(args)
        with Client(host, port, io_timeout) as client:
            return args.func(args, client)
    except UsageError as err:
        eprint(f"rune-inspect: {err}")
        return 2
    except RpcError as err:
        data = f" ({json.dumps(err.data, ensure_ascii=False)})" if err.data is not None else ""
        eprint(f"rune-inspect: {args.cmd} failed ({err.code}): {err.message}{data}")
        return 1
    except ConnError as err:
        eprint(f"rune-inspect: {err}")
        return 1
    except BrokenPipeError:
        return 1
    except KeyboardInterrupt:
        return 130


if __name__ == "__main__":
    sys.exit(main())
