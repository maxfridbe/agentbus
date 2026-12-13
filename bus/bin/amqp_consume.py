#!/usr/bin/env python3
"""amqp_consume.py NAME AGENT_PID [--bind KEY] [--tap] - an agent's inbox, pushed: one AMQP 0-9-1 connection (Python's standard library alone)
to the first node that answers, an exclusive queue NAME bound to the `agents` exchange by its own name, and
basic.consume - the broker pushes each message the moment it is published. Each is checked against the shared signing
key (anything unsigned or wrongly signed is dropped and logged), appended to ~/.cache/agent-inbox/NAME.jsonl, then
acknowledged. When AGENT_PID is gone the connection closes and the broker deletes the queue at once (exclusive): the
registration dies with the agent. A node that goes away: the next one is tried, and the queue declared there anew.

Writes ~/.cache/agent-inbox/listener-NAME.pid while it runs and ready-NAME once the queue is consuming (register.sh
waits for it). See ~/.config/rabbitmq/README.md."""

import hashlib
import hmac
import signal
import json
import os
import re
import socket
import struct
import sys
import time
import urllib.parse

D = os.environ.get("RMQ_DIR", os.path.expanduser("~/.config/rabbitmq"))
CONFIG_PATH = os.environ.get("AGENTBUS_CONFIG", os.path.join(D, "config.json"))
RESERVED_KEYS = {"rabbitmq", "name", "host", "host_label", "updates_pub"}
INBOX = os.environ.get("RMQ_INBOX_DIR", os.path.expanduser("~/.cache/agent-inbox"))
EXCHANGE = "agents"
HEARTBEAT = 30

FRAME_METHOD, FRAME_HEADER, FRAME_BODY, FRAME_HEARTBEAT = 1, 2, 3, 8
FRAME_END = 0xCE


def load_config():
    try:
        data = json.loads(open(CONFIG_PATH).read())
        return data if isinstance(data, dict) else None
    except (OSError, ValueError):
        return None


def config_spaces(cfg=None):
    cfg = load_config() if cfg is None else cfg
    if not cfg:
        return []
    return [k for k, v in cfg.items() if k not in RESERVED_KEYS and isinstance(v, str) and v]


KDF_CACHE_PATH = os.path.join(os.environ.get("RMQ_BASE_INBOX", os.path.expanduser("~/.cache/agent-inbox")), ".kdf-v2-cache.json")


def derive_space_keys(space, password):
    """Combo crypto KDF (agentbus-kdf-v2):
    scrypt(N=32768, r=8, p=1, dklen=64) + dual-family (HMAC-SHA-512 XOR SHA3-512) with domain separation.
    Returns (rmq_pass_64hex, sign_key_128hex). Cached locally (mode 0600) by SHA3-512(space\\0password).
    """
    cache_key = hashlib.sha3_512(f"{space}\x00{password}".encode("utf-8")).hexdigest()
    cache = {}
    try:
        cache = json.loads(open(KDF_CACHE_PATH).read())
        hit = cache.get(cache_key)
        if isinstance(hit, dict) and hit.get("rmq") and hit.get("sign"):
            return hit["rmq"], hit["sign"]
    except (OSError, ValueError):
        cache = {}

    salt = f"agentbus-kdf-v2:{space}".encode("utf-8")
    seed = hashlib.scrypt(
        password.encode("utf-8"),
        salt=salt,
        n=32768,
        r=8,
        p=1,
        maxmem=64 * 1024 * 1024,
        dklen=64,
    )

    def combo(domain):
        dom = domain.encode("utf-8")
        a = hmac.new(seed, dom, hashlib.sha512).digest()
        b = hashlib.sha3_512(seed + b"\x00" + dom).digest()
        return bytes(x ^ y for x, y in zip(a, b)).hex()

    rmq_pass = combo(f"rmq-v2:{space}")[:64]
    sign_key = combo(f"sign-v2:{space}")
    try:
        os.makedirs(os.path.dirname(KDF_CACHE_PATH), exist_ok=True)
        cache[cache_key] = {"rmq": rmq_pass, "sign": sign_key}
        tmp = KDF_CACHE_PATH + ".new"
        fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        with os.fdopen(fd, "w") as f:
            json.dump(cache, f)
        os.replace(tmp, KDF_CACHE_PATH)
    except OSError:
        pass
    return rmq_pass, sign_key


def derive_signing_key(space, password):
    return derive_space_keys(space, password)[1].encode("utf-8")


def derive_rmq_pass(space, password):
    return derive_space_keys(space, password)[0]


def default_space():
    cfg = load_config()
    if cfg:
        spaces = config_spaces(cfg)
        if "personal" in spaces:
            return "personal"
        return spaces[0] if spaces else "personal"
    return "work" if os.path.exists(os.path.join(D, "space-only")) else "personal"


def _current_space():
    sp = os.environ.get("RMQ_SPACE")
    if sp:
        return sp
    vh = urllib.parse.unquote(os.environ.get("RMQ_VHOST", ""))
    if vh and vh != "/":
        return vh
    return default_space()


# the space vhost (with config.json: personal, work, bob, ...; legacy fallback: / for personal)
VHOST = urllib.parse.unquote(os.environ.get("RMQ_VHOST", _current_space() if load_config() else "%2F"))


def _parse_host(raw):
    h = str(raw).strip()
    if "://" in h:
        h = h.split("://", 1)[1]
    if "@" in h:
        h = h.rsplit("@", 1)[1]
    h = h.split("/", 1)[0]
    if ":" in h:
        h = h.split(":", 1)[0]
    return h.strip()


def creds(space=None):
    cfg = load_config()
    if cfg:
        sp = space or _current_space()
        if sp not in cfg or not isinstance(cfg[sp], str) or not cfg[sp]:
            spaces = config_spaces(cfg)
            if spaces:
                sp = spaces[0]
        pw = cfg.get(sp, "")
        return f"agents-{sp}", derive_rmq_pass(sp, pw)
    if os.environ.get("RMQ_USER") and os.environ.get("RMQ_PASS"):
        return os.environ["RMQ_USER"], os.environ["RMQ_PASS"]
    c = {}
    for line in open(os.path.join(D, "credentials")):
        if "=" in line:
            k, v = line.strip().split("=", 1)
            c[k] = v
    return c["RMQ_USER"], c["RMQ_PASS"]


def signing_key(space=None):
    if os.environ.get("RMQ_SIGN_KEY"):
        return os.environ["RMQ_SIGN_KEY"].strip().encode("utf-8")
    cfg = load_config()
    if cfg:
        sp = space or _current_space()
        pw = cfg.get(sp, "")
        return derive_signing_key(sp, pw)
    sp = space or _current_space()
    keyfile = os.path.join(D, "signing.work.key")
    if sp != "work" or not os.path.exists(keyfile):
        keyfile = os.path.join(D, "signing.key")
    return open(keyfile).read().strip().encode("utf-8")


def host_label():
    # ~/.config/rabbitmq/host-label when there is one (rmq_lib.sh rmq_host_label), else the short hostname
    try:
        label = open(os.path.join(D, "host-label")).readline().strip().lower()
        label = re.sub(r"[^a-z0-9-]+", "-", label).strip("-")
        if label:
            return label
    except OSError:
        pass
    return socket.gethostname().split(".")[0]


def nodes():
    cfg = load_config()
    if cfg and cfg.get("rabbitmq"):
        raw = cfg["rabbitmq"]
        items = raw if isinstance(raw, list) else re.split(r"[\s,]+", str(raw).strip())
        out = []
        for idx, item in enumerate(items, 1):
            h = _parse_host(item)
            if h:
                out.append([f"node{idx}", h])
        if out:
            return out
    me = host_label()
    rows = [l.split() for l in open(os.path.join(D, "nodes")) if l.strip() and not l.lstrip().startswith("#")]
    rows = [r for r in rows if len(r) == 2]
    return sorted(rows, key=lambda r: 0 if r[0] in (me, me + "-1") else 1)


# ---- the wire: AMQP 0-9-1 encoding ----------------------------------------------------------------------------------

def shortstr(s):
    b = s.encode()
    return struct.pack("B", len(b)) + b


def longstr(b):
    if isinstance(b, str):
        b = b.encode()
    return struct.pack(">I", len(b)) + b


def table(d):
    out = b""
    for k, v in d.items():
        out += shortstr(k)
        if isinstance(v, bool):
            out += b"t" + struct.pack("B", 1 if v else 0)
        elif isinstance(v, int) and -2**31 <= v < 2**31:
            out += b"I" + struct.pack(">i", v)
        elif isinstance(v, int):
            out += b"l" + struct.pack(">q", v)
        elif isinstance(v, dict):
            out += b"F" + table(v)
        else:
            out += b"S" + longstr(str(v))
    return longstr(out)


class Reader:
    def __init__(self, b):
        self.b, self.i = b, 0

    def take(self, n):
        v = self.b[self.i:self.i + n]
        self.i += n
        return v

    def u8(self): return struct.unpack(">B", self.take(1))[0]
    def u16(self): return struct.unpack(">H", self.take(2))[0]
    def u32(self): return struct.unpack(">I", self.take(4))[0]
    def u64(self): return struct.unpack(">Q", self.take(8))[0]
    def shortstr(self): return self.take(self.u8()).decode("utf-8", "replace")
    def longstr(self): return self.take(self.u32())

    def value(self):
        t = self.take(1)
        if t == b"S": return self.longstr().decode("utf-8", "replace")
        if t == b"s": return self.shortstr()
        if t == b"t": return bool(self.u8())
        if t == b"b": return struct.unpack(">b", self.take(1))[0]
        if t == b"B": return self.u8()
        if t == b"U": return struct.unpack(">h", self.take(2))[0]
        if t == b"u": return self.u16()
        if t == b"I": return struct.unpack(">i", self.take(4))[0]
        if t == b"i": return self.u32()
        if t == b"L" or t == b"l": return struct.unpack(">q", self.take(8))[0]
        if t == b"f": return struct.unpack(">f", self.take(4))[0]
        if t == b"d": return struct.unpack(">d", self.take(8))[0]
        if t == b"D": self.take(5); return None
        if t == b"T": return self.u64()
        if t == b"F": return self.table()
        if t == b"A":
            end = self.i + 4 + self.u32()
            out = []
            while self.i < end:
                out.append(self.value())
            return out
        if t == b"x": return self.longstr()
        if t == b"V": return None
        raise ValueError(f"field type {t!r}")

    def table(self):
        end = self.i + 4 + self.u32()
        out = {}
        while self.i < end:
            k = self.shortstr()
            out[k] = self.value()
        return out


class Conn:
    def __init__(self, host, user, password):
        self.s = socket.create_connection((host, 5672), timeout=10)
        self.buf = b""
        self.last_sent = time.time()
        self.s.sendall(b"AMQP\x00\x00\x09\x01")
        self.expect(10, 10)  # connection.start
        auth = b"\x00" + user.encode() + b"\x00" + password.encode()
        props = {"product": "agent-bus amqp_consume.py", "capabilities": {"consumer_cancel_notify": True}, "connection_name": f"inbox {sys.argv[1]}"}
        self.method(0, 10, 11, table(props) + shortstr("PLAIN") + longstr(auth) + shortstr("en_US"))  # start-ok
        r = self.expect(10, 30)  # tune
        channel_max, frame_max, _ = r.u16(), r.u32(), r.u16()
        self.frame_max = frame_max or 131072
        self.method(0, 10, 31, struct.pack(">HIH", channel_max, self.frame_max, HEARTBEAT))  # tune-ok
        self.method(0, 10, 40, shortstr(VHOST) + shortstr("") + b"\x00")  # open
        self.expect(10, 41)
        self.method(1, 20, 10, shortstr(""))  # channel.open
        self.expect(20, 11)
        self.s.settimeout(1.0)

    def send(self, ftype, ch, payload):
        self.s.sendall(struct.pack(">BHI", ftype, ch, len(payload)) + payload + bytes([FRAME_END]))
        self.last_sent = time.time()

    def method(self, ch, cls, mid, args=b""):
        self.send(FRAME_METHOD, ch, struct.pack(">HH", cls, mid) + args)

    def frame(self):
        """The next frame (type, channel, payload), or None on a read timeout."""
        while True:
            if len(self.buf) >= 7:
                ftype, ch, size = struct.unpack(">BHI", self.buf[:7])
                if len(self.buf) >= 8 + size:
                    payload = self.buf[7:7 + size]
                    if self.buf[7 + size] != FRAME_END:
                        raise IOError("bad frame end")
                    self.buf = self.buf[8 + size:]
                    if ftype == FRAME_HEARTBEAT:
                        continue
                    return ftype, ch, payload
            try:
                data = self.s.recv(65536)
            except socket.timeout:
                return None
            if not data:
                raise IOError("the broker closed the connection")
            self.buf += data

    def expect(self, cls, mid):
        while True:
            f = self.frame()
            if f is None:
                continue
            ftype, ch, payload = f
            if ftype != FRAME_METHOD:
                continue
            r = Reader(payload)
            c, m = r.u16(), r.u16()
            if (c, m) == (cls, mid):
                return r
            if (c, m) in ((10, 50), (20, 40)):  # connection.close / channel.close
                code = r.u16()
                raise IOError(f"broker closed: {code} {r.shortstr()}")

    def heartbeat(self):
        if time.time() - self.last_sent > HEARTBEAT / 2:
            self.send(FRAME_HEARTBEAT, 0, b"")


# ---- the inbox ------------------------------------------------------------------------------------------------------

def sign(key, ts, rk, body):
    msg = f"{ts}\n{rk}\n{hashlib.sha256(body).hexdigest()}".encode()
    return hmac.new(key, msg, hashlib.sha256).hexdigest()


def alive(pid):
    try:
        os.kill(pid, 0)
        return True
    except ProcessLookupError:
        return False
    except PermissionError:
        return True


# rename.sh writes the new alias to alias-<name> and sends SIGUSR1: the listener moves the binding (an exclusive queue
# is bound only by the connection that owns it)
_realias = [False]
_prev_pidfile = [None]


def _on_usr1(signum, frame):
    _realias[0] = True


def consume(name, pid, key, log, ready, bind=None):
    user, password = creds()
    last = None
    for node, ip in nodes():
        try:
            c = Conn(ip, user, password)
            break
        except OSError as e:
            last = e
    else:
        raise IOError(f"no node answers: {last}")
    cwd = os.environ.get("AGENT_DIR", os.getcwd())
    args = {"agent-pid": str(pid), "agent-host": host_label(), "agent-dir": cwd, "agent-kind": os.environ.get("AGENT_KIND", "")}
    # the inbox this one replaces (a rename): senders to the old name are redirected here, panels show it
    if os.environ.get("AGENT_PREVIOUS"):
        args["agent-previous"] = os.environ["AGENT_PREVIOUS"]
    # v2: its alias now (rename.sh rewrites the file and moves the binding; read here so a redeclare binds the current one)
    alias = ""
    try:
        alias = open(os.path.join(INBOX, f"alias-{name}")).read().strip()
    except OSError:
        alias = os.environ.get("AGENT_ALIAS", "")
    if alias:
        args["agent-alias"] = alias
    # queue.declare: not passive, not durable, exclusive, auto-delete; then bind it by its own name, then consume.
    # A panel's inbox kept while it is closed (register.sh --keep-days): durable, not exclusive, gone only after
    # that long unread (x-expires), so what is sent while it is offline waits for it
    keep = 0 if bind else int(os.environ.get("AGENT_KEEP_MS", "0") or 0)
    if keep > 0:
        args.update({"x-expires": keep, "x-queue-type": "classic"})
    c.method(1, 50, 10, struct.pack(">H", 0) + shortstr(name) + bytes([0b00000010 if keep > 0 else 0b00001100]) + table(args))
    c.expect(50, 11)
    c.method(1, 50, 20, struct.pack(">H", 0) + shortstr(name) + shortstr(EXCHANGE) + shortstr(bind or name) + b"\x00" + table({}))
    c.expect(50, 21)
    # and by its alias: <id>.alias.<name> (not a tap's queue)
    if alias and not bind:
        c.method(1, 50, 20, struct.pack(">H", 0) + shortstr(name) + shortstr(EXCHANGE) + shortstr(f"{name}.alias.{alias}") + b"\x00" + table({}))
        c.expect(50, 21)
    # and by what it receives (a panel): <id>.receive.<kind-hash>
    for k in ([] if bind else os.environ.get("AGENT_RECEIVE", "").split()):
        c.method(1, 50, 20, struct.pack(">H", 0) + shortstr(name) + shortstr(EXCHANGE) + shortstr(f"{name}.receive.{k}") + b"\x00" + table({}))
        c.expect(50, 21)
    # basic.consume, acked; a kept inbox's (not exclusive) the one reader it may have: a second listener is refused
    c.method(1, 60, 20, struct.pack(">H", 0) + shortstr(name) + shortstr("inbox") + (b"\x04" if keep > 0 else b"\x00") + table({}))
    try:
        c.expect(60, 21)
    except IOError as e:
        if keep > 0 and " 403 " in str(e):
            # gone at once, touching nothing: the files beside the inbox are the live listener's
            if _prev_pidfile[0] is not None:
                open(os.path.join(INBOX, "listener-" + name + ".pid"), "w").write(_prev_pidfile[0])
            open(ready, "w").write("refused\n")
            with open(os.path.join(INBOX, "listener.log"), "a") as f:
                f.write(time.strftime("%Y-%m-%dT%H:%M:%S%z") + f" {name}: already has a live inbox ({e}); not listening\n")
            os._exit(3)
        raise
    # channel 2 asks every 30 s whether the inbox is still there (passive declare): a node lost with the queue on it
    # may leave this consumer connected to nothing, without a basic.cancel; a 404 closes channel 2 and we redeclare
    c.method(2, 20, 10, shortstr(""))
    c.expect(20, 11)
    open(ready, "w").write(node + "\n")
    checked = time.time()
    while alive(pid):
        c.heartbeat()
        if _realias[0] and not bind:
            _realias[0] = False
            try:
                new = open(os.path.join(INBOX, f"alias-{name}")).read().strip()
            except OSError:
                new = alias
            if new and new != alias:
                # not waited for (a delivery may come first, and expect() would pass it by): a failure closes the
                # channel, and the inbox is declared again, bound by the alias in the file
                c.method(1, 50, 20, struct.pack(">H", 0) + shortstr(name) + shortstr(EXCHANGE) + shortstr(f"{name}.alias.{new}") + b"\x00" + table({}))
                if alias:  # queue.unbind
                    c.method(1, 50, 50, struct.pack(">H", 0) + shortstr(name) + shortstr(EXCHANGE) + shortstr(f"{name}.alias.{alias}") + table({}))
                alias = new
        if time.time() - checked > 30:
            checked = time.time()
            c.method(2, 50, 10, struct.pack(">H", 0) + shortstr(name) + bytes([0b00000001]) + table({}))
        f = c.frame()
        if f is None:
            continue
        ftype, ch, payload = f
        if ftype != FRAME_METHOD:
            continue
        r = Reader(payload)
        cls, mid = r.u16(), r.u16()
        if (cls, mid) == (60, 60):  # basic.deliver: then a content header and its body
            r.shortstr()
            tag = r.u64()
            r.u8()
            r.shortstr()
            rk = r.shortstr()
            ftype, _, hdr = c.frame() or (None, None, b"")
            while ftype is None:
                ftype, _, hdr = c.frame() or (None, None, b"")
            h = Reader(hdr)
            h.u16(); h.u16()
            size = h.u64()
            flags = h.u16()
            props = {}
            names = ["content_type", "content_encoding", "headers", "delivery_mode", "priority", "correlation_id", "reply_to",
                     "expiration", "message_id", "timestamp", "type", "user_id", "app_id", "cluster_id"]
            for bit, n in zip(range(15, 1, -1), names):
                if flags & (1 << bit):
                    if n == "headers": props[n] = h.table()
                    elif n in ("delivery_mode", "priority"): props[n] = h.u8()
                    elif n == "timestamp": props[n] = h.u64()
                    else: props[n] = h.shortstr()
            body = b""
            while len(body) < size:
                f2 = c.frame()
                if f2 and f2[0] == FRAME_BODY:
                    body += f2[2]
            hd = props.get("headers", {})
            ts, sig = str(hd.get("x-ts", "")), str(hd.get("x-sig", ""))
            if not sig or not hmac.compare_digest(sign(key, ts, rk, body), sig):
                with open(os.path.join(INBOX, "rejected.log"), "a") as f:
                    f.write(time.strftime("%Y-%m-%dT%H:%M:%S%z") + f" dropped an unsigned or badly signed message to {name}\n")
            else:
                kind = str(hd.get("x-kind", "text"))
                rec = {"ts": int(ts or 0), "from": hd.get("x-from", ""), "kind": kind, "to": hd.get("x-pattern", "")}
                # v2: the sender's alias as it sent (from is its stable id)
                if hd.get("x-from-alias"):
                    rec["alias"] = str(hd["x-from-alias"])
                # a file (an image, ...) is kept as it came, under files/, and the record names it
                if kind.startswith("file:"):
                    base = re.sub(r"[^A-Za-z0-9._-]", "_", os.path.basename(kind[5:]))[-80:] or "file"
                    fdir = os.path.join(INBOX, "files")
                    os.makedirs(fdir, exist_ok=True)
                    fpath = os.path.join(fdir, f"{int(ts or 0)}-{hashlib.sha256(body).hexdigest()[:8]}-{base}")
                    if not os.path.exists(fpath):
                        with open(fpath, "wb") as f:
                            f.write(body)
                    rec["file"] = fpath
                try:
                    text = body.decode("utf-8")
                    if kind.startswith("file:") and len(text) > 20000:
                        text = text[:20000] + f"\n... (the whole file: {rec['file']})"
                except UnicodeDecodeError:
                    text = f"(file {kind[5:] or '?'}, {len(body)} bytes: {rec.get('file', 'not kept')})"
                rec["body"] = text
                # a name for this inbox, from the user's panel (only a panel names an agent): the binding moves
                # (in the loop, as for rename.sh), and the agent reads in its log what it is called now
                if kind == "set-alias" and str(rec["from"]).startswith("panel.") and not bind:
                    new = re.sub(r"-+", "-", re.sub(r"[^a-z0-9-]", "-", text.strip().lower())).strip("-")[:40].strip("-")
                    if new:
                        with open(os.path.join(INBOX, f"alias-{name}"), "w") as f:
                            f.write(new + "\n")
                        _realias[0] = True
                        rec["body"] = f"The user named this inbox {new} (from their panel); others reach you as 'agent.*.*.*.alias.{new}'."
                with open(log, "a") as f:
                    f.write(json.dumps(rec) + "\n")
            c.method(1, 60, 80, struct.pack(">QB", tag, 0))  # basic.ack
        elif (cls, mid) == (20, 40) and ch == 2:
            raise IOError(f"the inbox is gone ({r.u16()} {r.shortstr()}); declaring it again")
        elif (cls, mid) in ((10, 50), (20, 40), (60, 30)):
            raise IOError("the broker closed the channel")
    try:
        c.method(0, 10, 50, struct.pack(">H", 200) + shortstr("agent gone") + struct.pack(">HH", 0, 0))
    except OSError:
        pass


def main():
    signal.signal(signal.SIGUSR1, _on_usr1)
    if len(sys.argv) >= 2 and sys.argv[1] == "--kdf-env":
        sp = os.environ.get("RMQ_KDF_SPACE", "")
        pw = os.environ.get("RMQ_KDF_PASS", "")
        rmq_p, sign_k = derive_space_keys(sp, pw)
        print(f"{rmq_p}\t{sign_k}")
        return
    # --bind KEY: what the queue is bound by (default its name; history.# taps every message sent on the bus);
    # --tap: a watcher, not an inbox - it leaves the owner's registration (pid-*) alone
    args = sys.argv[1:]
    bind = None
    tap = "--tap" in args
    if "--bind" in args:
        i = args.index("--bind")
        bind = args[i + 1]
        del args[i:i + 2]
    args = [a for a in args if a != "--tap"]
    name, pid = args[0], int(args[1])
    os.makedirs(INBOX, exist_ok=True)
    key = signing_key()
    log = os.path.join(INBOX, name + ".jsonl")
    ready = os.path.join(INBOX, "ready-" + name)
    pidfile = os.path.join(INBOX, "listener-" + name + ".pid")
    try:  # (put back if this one is refused: a kept inbox's live listener has it)
        _prev_pidfile[0] = open(pidfile).read()
    except OSError:
        pass
    open(pidfile, "w").write(str(os.getpid()))
    open(log, "a").close()
    try:
        while alive(pid):
            try:
                consume(name, pid, key, log, ready, bind)
            except (OSError, ValueError, struct.error) as e:
                # a node gone, a dropped connection: the next node, the queue anew
                try:
                    os.remove(ready)
                except FileNotFoundError:
                    pass
                with open(os.path.join(INBOX, "listener.log"), "a") as f:
                    f.write(time.strftime("%Y-%m-%dT%H:%M:%S%z") + f" {name}: {e}; connecting again\n")
                time.sleep(3)
    finally:
        base = os.environ.get("RMQ_BASE_INBOX", os.path.expanduser("~/.cache/agent-inbox"))
        # the registration register.sh wrote: pid-<pid>, or thread-<id> for a conversation in a shared process
        reg = os.environ.get("AGENT_REG") or f"pid-{pid}"
        key = os.environ.get("AGENT_KEY") or str(pid)
        own = []
        if not tap:
            try:  # only while it still names this inbox (a rename has written the new name there)
                if open(os.path.join(INBOX, reg)).read().strip() == name:
                    own = [os.path.join(INBOX, reg), os.path.join(INBOX, f"title-{key}"), os.path.join(base, f"space-{key}")]
            except OSError:
                pass
        # (its alias goes with it: the queue is gone)
        if not tap:
            own.append(os.path.join(INBOX, f"alias-{name}"))
        for p in [pidfile, ready] + own:
            try:
                os.remove(p)
            except FileNotFoundError:
                pass


if __name__ == "__main__":
    main()
