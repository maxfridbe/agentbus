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
import json
import os
import re
import socket
import struct
import sys
import time
import urllib.parse

D = os.path.expanduser("~/.config/rabbitmq")
INBOX = os.environ.get("RMQ_INBOX_DIR", os.path.expanduser("~/.cache/agent-inbox"))
EXCHANGE = "agents"
# the space: personal (/) or work (rmq_lib.sh sets RMQ_VHOST, URL-encoded)
VHOST = urllib.parse.unquote(os.environ.get("RMQ_VHOST", "%2F"))
HEARTBEAT = 30

FRAME_METHOD, FRAME_HEADER, FRAME_BODY, FRAME_HEARTBEAT = 1, 2, 3, 8
FRAME_END = 0xCE


def creds():
    c = {}
    for line in open(os.path.join(D, "credentials")):
        if "=" in line:
            k, v = line.strip().split("=", 1)
            c[k] = v
    return c["RMQ_USER"], c["RMQ_PASS"]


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
        elif isinstance(v, int):
            out += b"I" + struct.pack(">i", v)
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
    # queue.declare: not passive, not durable, exclusive, auto-delete; then bind it by its own name, then consume
    c.method(1, 50, 10, struct.pack(">H", 0) + shortstr(name) + bytes([0b00001100]) + table(args))
    c.expect(50, 11)
    c.method(1, 50, 20, struct.pack(">H", 0) + shortstr(name) + shortstr(EXCHANGE) + shortstr(bind or name) + b"\x00" + table({}))
    c.expect(50, 21)
    c.method(1, 60, 20, struct.pack(">H", 0) + shortstr(name) + shortstr("inbox") + b"\x00" + table({}))  # basic.consume, acked
    c.expect(60, 21)
    open(ready, "w").write(node + "\n")
    while alive(pid):
        c.heartbeat()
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
                with open(log, "a") as f:
                    f.write(json.dumps(rec) + "\n")
            c.method(1, 60, 80, struct.pack(">QB", tag, 0))  # basic.ack
        elif (cls, mid) in ((10, 50), (20, 40), (60, 30)):
            raise IOError("the broker closed the channel")
    try:
        c.method(0, 10, 50, struct.pack(">H", 200) + shortstr("agent gone") + struct.pack(">HH", 0, 0))
    except OSError:
        pass


def main():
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
    # work has its own key once there is one (rmq_lib.sh rmq_key_file)
    keyfile = os.path.join(D, "signing.work.key")
    if VHOST != "work" or not os.path.exists(keyfile):
        keyfile = os.path.join(D, "signing.key")
    key = open(keyfile).read().strip().encode()
    log = os.path.join(INBOX, name + ".jsonl")
    ready = os.path.join(INBOX, "ready-" + name)
    pidfile = os.path.join(INBOX, "listener-" + name + ".pid")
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
        for p in (pidfile, ready) + (() if tap else (os.path.join(INBOX, f"pid-{pid}"), os.path.join(INBOX, f"title-{pid}"), os.path.join(base, f"space-{pid}"))):
            try:
                os.remove(p)
            except FileNotFoundError:
                pass


if __name__ == "__main__":
    main()
