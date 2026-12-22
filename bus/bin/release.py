#!/usr/bin/env python3
"""release.py - program builds handed out over the agent bus (run through release.sh, which finds the broker).

  release.sh publish NAME FILE
        a new build of NAME (e.g. agents-widget): gzipped, signed and kept in agents.releases (a quorum queue on every
        node, the last few builds of each program); every machine following NAME installs it - the ones online at once,
        the others when they start
  release.sh follow NAME DEST PID
        while PID lives: install the newest kept build of NAME at DEST (when it is newer than DEST), then each new one
        the moment it is published (an exclusive queue bound to release.NAME). agents-widget runs this for itself.
  release.sh fetch NAME DEST
        once: install the newest kept build of NAME at DEST if it is newer
  release.sh list
        the kept builds

Installing writes DEST.new beside DEST, checks its sha256 against the signed one, and renames it over DEST: only the
older build goes; a program running from it keeps running (agents-widget then shows UPDATE). A build is installed
only when it differs from DEST and was published after DEST was last written, so a newer local build is left alone.
Every build is a message signed with the bus key; anything unsigned or wrongly signed is ignored.

A build larger than one message (the broker takes 16 MiB) goes in parts: its gzip cut into pieces of PART bytes, each
a signed message on release.NAME.part, then a signed manifest on release.NAME.parts - the build's sha256 and size, and
each part's sha256 - the checksum the parts are put together by: a build is installed only when every part is there
and matches, and the whole matches its sha256. (Parts and manifests are on keys of their own: a follower from before
parts, bound to release.NAME alone, never sees them.)
"""
import base64
import gzip
import hashlib
import json
import os
import socket
import struct
import sys
import time
import urllib.error
import urllib.request

D = os.environ.get("RMQ_DIR", os.path.expanduser("~/.config/rabbitmq"))
sys.path.insert(0, os.path.join(D, "bin"))
import amqp_consume as wire  # noqa: E402  (the AMQP connection, signing, node list)

QUEUE = "agents.releases"
PART = int(os.environ.get("RMQ_RELEASE_PART", 12 * 1024 * 1024))  # a part's bytes (of the gzip): under the broker's 16 MiB with room for headers
MAX_PARTS = 10  # the queue keeps 12 messages: a build in parts (and its manifest) must fit, whole
INBOX = os.environ.get("RMQ_INBOX_DIR", os.path.expanduser("~/.cache/agent-inbox"))
VH = os.environ.get("RMQ_VHOST", "personal" if wire.load_config() else "%2F")
KEY = wire.signing_key()


def api(method, path, body=None):
    """the management API: the node release.sh found first, then every other node (one may be up but out of the
    cluster: node1 answered 'cluster_not_formed', 2026-12-07)"""
    user, password = wire.creds()
    auth = base64.b64encode(f"{user}:{password}".encode()).decode()
    bases = [os.environ["RMQ_BASE"]] if os.environ.get("RMQ_BASE") else []
    bases += [f"http://{ip}:15672/api" for _, ip in wire.nodes() if f"http://{ip}:15672/api" not in bases]
    last = None
    for base in bases:
        req = urllib.request.Request(base + path, method=method, data=None if body is None else json.dumps(body).encode())
        req.add_header("Authorization", "Basic " + auth)
        req.add_header("content-type", "application/json")
        try:
            with urllib.request.urlopen(req, timeout=120) as r:
                return json.loads(r.read() or b"null")
        except (urllib.error.URLError, OSError) as e:
            last = e
    raise IOError(f"no node took {method} {path}: {last}")


def ensure_queue():
    api("PUT", f"/queues/{VH}/" + QUEUE, {"durable": True, "arguments": {
        "x-queue-type": "quorum", "x-max-length": 12, "x-overflow": "drop-head"}})
    api("POST", f"/bindings/{VH}/e/agents/q/" + QUEUE, {"routing_key": "release.#"})


def log(msg):
    os.makedirs(INBOX, exist_ok=True)
    with open(os.path.join(INBOX, "release.log"), "a") as f:
        f.write(time.strftime("%Y-%m-%dT%H:%M:%S%z") + " " + msg + "\n")


def publish(name, path):
    raw = open(path, "rb").read()
    body = gzip.compress(raw, 9)
    ts = str(int(time.time()))
    rk = "release." + name
    sha = hashlib.sha256(raw).hexdigest()
    who = f"host.{wire.host_label()}"
    ensure_queue()
    if len(body) <= PART:
        headers = {"x-ts": ts, "x-sig": wire.sign(KEY, ts, rk, body), "x-from": who,
                   "x-kind": "release", "x-name": name, "x-sha256": sha, "x-size": str(len(raw))}
        amqp_publish(rk, body, headers, int(ts))
        print(f"published {name}: {len(raw)} bytes ({len(body)} gzipped), sha256 {sha[:16]}")
        return
    parts = [body[i:i + PART] for i in range(0, len(body), PART)]
    if len(parts) > MAX_PARTS:
        raise SystemExit(f"release: {name} is {len(body)} bytes gzipped: more than {MAX_PARTS} parts of {PART}")
    # the parts, then the manifest: the checksum they are put together by
    prk = rk + ".part"
    for i, p in enumerate(parts):
        amqp_publish(prk, p, {"x-ts": ts, "x-sig": wire.sign(KEY, ts, prk, p), "x-from": who, "x-kind": "release-part",
                              "x-name": name, "x-build": sha, "x-part": str(i), "x-parts": str(len(parts))}, int(ts))
        print(f"  part {i + 1}/{len(parts)}: {len(p)} bytes")
    manifest = json.dumps({"name": name, "sha256": sha, "size": len(raw), "gzip_sha256": hashlib.sha256(body).hexdigest(),
                           "parts": [hashlib.sha256(p).hexdigest() for p in parts]}).encode()
    mrk = rk + ".parts"
    amqp_publish(mrk, manifest, {"x-ts": ts, "x-sig": wire.sign(KEY, ts, mrk, manifest), "x-from": who, "x-kind": "release-manifest",
                                 "x-name": name, "x-sha256": sha, "x-size": str(len(raw)), "x-parts": str(len(parts))}, int(ts))
    print(f"published {name}: {len(raw)} bytes ({len(body)} gzipped) in {len(parts)} parts, sha256 {sha[:16]}")


def amqp_publish(rk, body, headers, ts):
    """Published over AMQP, with a publisher confirm: the gzip as it is (no base64, no HTTP body limit; the broker
    takes messages up to its max_message_size, 16 MiB by default)"""
    user, password = wire.creds()
    last = None
    for _, ip in wire.nodes():
        try:
            c = wire.Conn(ip, user, password)
        except OSError as e:
            last = e
            continue
        c.method(1, 85, 10, b"\x00")  # confirm.select
        c.expect(85, 11)
        c.method(1, 60, 40, struct.pack(">H", 0) + wire.shortstr(wire.EXCHANGE) + wire.shortstr(rk) + b"\x00")
        # content header: headers (bit 13), delivery_mode (12), timestamp (6)
        flags = (1 << 13) | (1 << 12) | (1 << 6)
        c.send(wire.FRAME_HEADER, 1, struct.pack(">HHQH", 60, 0, len(body), flags) + wire.table(headers) + bytes([2]) + struct.pack(">Q", ts))
        step = c.frame_max - 8
        for i in range(0, len(body), step):
            c.send(wire.FRAME_BODY, 1, body[i:i + step])
        c.s.settimeout(120)
        c.expect(60, 80)  # basic.ack: the broker has it
        try:
            c.method(0, 10, 50, struct.pack(">H", 200) + wire.shortstr("published") + struct.pack(">HH", 0, 0))
        except OSError:
            pass
        return
    raise IOError(f"no node took the build: {last}")


def signed(rk, hd, body):
    """a message signed with the bus key: its time, else None"""
    ts, sig = str(hd.get("x-ts", "")), str(hd.get("x-sig", ""))
    if not sig or not wire.hmac.compare_digest(wire.sign(KEY, ts, rk, body), sig):
        log(f"ignored an unsigned or badly signed message on {rk}")
        return None
    return int(ts)


def assemble(name, hd, manifest, parts):
    """a build put together from its parts by its manifest: (ts, raw), or None (a part missing or not matching)"""
    try:
        m = json.loads(manifest)
        want = list(m["parts"])
    except (ValueError, KeyError, TypeError):
        log(f"ignored a manifest of {name} that does not read")
        return None
    got = []
    for i, sha in enumerate(want):
        p = parts.get(i)
        if p is None or hashlib.sha256(p).hexdigest() != sha:
            log(f"{name}: part {i + 1} of {len(want)} {'missing' if p is None else 'does not match its checksum'}")
            return None
        got.append(p)
    body = b"".join(got)
    try:
        raw = gzip.decompress(body)
    except (OSError, EOFError):
        log(f"{name}: its parts together are not gzip")
        return None
    if hashlib.sha256(raw).hexdigest() != m.get("sha256") or m.get("sha256") != hd.get("x-sha256"):
        log(f"{name}: put together, its sha256 does not match the manifest's")
        return None
    return int(hd.get("x-ts")), raw


def newest_parts(name, rows):
    """the newest build of NAME kept in parts, put together: (ts, raw), or None"""
    rk = "release." + name
    best = None
    for k, hd, body in rows:
        if k == rk + ".parts" and signed(k, hd, body) is not None:
            if best is None or int(hd.get("x-ts", 0)) >= int(best[0].get("x-ts", 0)):
                best = (hd, body)
    if not best:
        return None
    hd, manifest = best
    parts = {}
    for k, phd, body in rows:
        if k == rk + ".part" and phd.get("x-build") == hd.get("x-sha256") and signed(k, phd, body) is not None:
            parts[int(phd.get("x-part", -1))] = body
    return assemble(name, hd, manifest, parts)


def check(rk, hd, body):
    """the build in a message, or None: signed with the bus key, and its sha256 as signed"""
    ts, sig = str(hd.get("x-ts", "")), str(hd.get("x-sig", ""))
    if not sig or not wire.hmac.compare_digest(wire.sign(KEY, ts, rk, body), sig):
        log(f"ignored an unsigned or badly signed build on {rk}")
        return None
    try:
        raw = gzip.decompress(body)
    except (OSError, EOFError):  # (EOFError: a gzip cut short)
        log(f"ignored a build on {rk} that is not gzip")
        return None
    if hashlib.sha256(raw).hexdigest() != hd.get("x-sha256"):
        log(f"ignored a build on {rk} whose sha256 does not match")
        return None
    return int(ts), raw


def install(name, dest, ts, raw):
    sha = hashlib.sha256(raw).hexdigest()
    try:
        have = hashlib.sha256(open(dest, "rb").read()).hexdigest()
        written = os.path.getmtime(dest)
    except FileNotFoundError:
        have, written = "", 0
    if have == sha:
        return False
    if ts <= written:
        log(f"{name}: kept the local build at {dest} (written after the published one, {sha[:12]})")
        return False
    tmp = dest + ".new"
    with open(tmp, "wb") as f:
        f.write(raw)
        f.flush()
        os.fsync(f.fileno())
    os.chmod(tmp, 0o755)
    if hashlib.sha256(open(tmp, "rb").read()).hexdigest() != sha:
        os.remove(tmp)
        log(f"{name}: {tmp} did not read back as written; not installed")
        return False
    # dated as published: a build installed from the bus is weighed by when it was published, so a newer one that came
    # while an older was read from the kept builds still goes in (a local build keeps when it was written)
    os.utime(tmp, (ts, ts))
    os.replace(tmp, dest)
    log(f"{name}: installed {sha[:12]} (published {time.strftime('%Y-%m-%d %H:%M', time.localtime(ts))}) at {dest}, replacing {have[:12] or 'nothing'}")
    return True


def kept():
    """the kept builds, oldest first: (rk, headers, body) - read without removing"""
    try:
        ensure_queue()  # (a queue made on one side of a split is gone once the cluster heals)
    except IOError:
        pass
    out = api("POST", f"/queues/{VH}/{QUEUE}/get", {"count": 100, "ackmode": "ack_requeue_true", "encoding": "base64", "truncate": 50000000})
    rows = []
    for m in out or []:
        hd = (m.get("properties") or {}).get("headers") or {}
        rows.append((m.get("routing_key", ""), hd, base64.b64decode(m.get("payload", ""))))
    return rows


def fetch(name, dest):
    rk = "release." + name
    newest = None
    rows = kept()
    for k, hd, body in rows:
        if k == rk:
            b = check(k, hd, body)
            if b and (newest is None or b[0] >= newest[0]):
                newest = b
    b = newest_parts(name, rows)
    if b and (newest is None or b[0] >= newest[0]):
        newest = b
    if newest:
        return install(name, dest, *newest)
    return False


def follow(name, dest, pid):
    rk = "release." + name
    qname = f"release.{name}.{wire.host_label()}.{os.getpid()}"
    parts = {}  # a build's parts as they come: {build sha256: {index: bytes}}
    user, password = wire.creds()
    while wire.alive(pid):
        try:
            for node, ip in wire.nodes():
                try:
                    c = wire.Conn(ip, user, password)
                    break
                except OSError:
                    continue
            else:
                time.sleep(30)
                continue
            c.method(1, 50, 10, struct.pack(">H", 0) + wire.shortstr(qname) + bytes([0b00001100]) + wire.table({}))
            c.expect(50, 11)
            for key in (rk, rk + ".part", rk + ".parts"):
                c.method(1, 50, 20, struct.pack(">H", 0) + wire.shortstr(qname) + wire.shortstr(wire.EXCHANGE) + wire.shortstr(key) + b"\x00" + wire.table({}))
                c.expect(50, 21)
            # the kept builds, read once the live queue is bound: one published meanwhile waits in it
            try:
                fetch(name, dest)
            except Exception as e:
                log(f"{name}: no kept builds read ({e})")
            c.method(1, 60, 20, struct.pack(">H", 0) + wire.shortstr(qname) + wire.shortstr("release") + b"\x00" + wire.table({}))
            c.expect(60, 21)
            while wire.alive(pid):
                c.heartbeat()
                f = c.frame()
                if f is None or f[0] != wire.FRAME_METHOD:
                    continue
                r = wire.Reader(f[2])
                cls, mid = r.u16(), r.u16()
                if (cls, mid) == (60, 60):
                    r.shortstr(); tag = r.u64(); r.u8(); r.shortstr(); key = r.shortstr()
                    ftype, _, hdr = c.frame() or (None, None, b"")
                    while ftype is None:
                        ftype, _, hdr = c.frame() or (None, None, b"")
                    h = wire.Reader(hdr)
                    h.u16(); h.u16(); size = h.u64(); flags = h.u16()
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
                        if f2 and f2[0] == wire.FRAME_BODY:
                            body += f2[2]
                    hd = props.get("headers", {})
                    if key == rk + ".part":
                        if signed(key, hd, body) is not None:
                            build = str(hd.get("x-build", ""))
                            for old in [k for k in parts if k != build]:
                                del parts[old]  # (a newer build began: an unfinished one is dropped)
                            parts.setdefault(build, {})[int(hd.get("x-part", -1))] = body
                    elif key == rk + ".parts":
                        if signed(key, hd, body) is not None:
                            got = parts.pop(str(hd.get("x-sha256", "")), {})
                            b = assemble(name, hd, body, got)
                            if b:
                                install(name, dest, *b)
                            else:
                                fetch(name, dest)  # (followed since part way through: the kept parts)
                    else:
                        b = check(key, hd, body)
                        if b:
                            install(name, dest, *b)
                    c.method(1, 60, 80, struct.pack(">QB", tag, 0))
                elif (cls, mid) in ((10, 50), (20, 40), (60, 30)):
                    raise IOError("the broker closed the channel")
        except (OSError, ValueError, struct.error, socket.error) as e:
            log(f"{name}: follow reconnecting ({e})")
            time.sleep(10)


def main():
    a = sys.argv[1:]
    if not a:
        print(__doc__)
        sys.exit(2)
    if a[0] == "publish" and len(a) == 3:
        publish(a[1], a[2])
    elif a[0] == "fetch" and len(a) == 3:
        print("installed" if fetch(a[1], os.path.abspath(a[2])) else "up to date")
    elif a[0] == "follow" and len(a) == 4:
        follow(a[1], os.path.abspath(a[2]), int(a[3]))
    elif a[0] == "list":
        for k, hd, body in kept():
            ts = int(hd.get("x-ts", 0) or 0)
            if k.endswith(".part"):
                continue
            print(f"{time.strftime('%Y-%m-%d %H:%M', time.localtime(ts))}  {k[8:]:<20} {hd.get('x-sha256', '')[:16]}  {hd.get('x-size', '?')} bytes  from {hd.get('x-from', '')}")
    else:
        print(__doc__)
        sys.exit(2)


if __name__ == "__main__":
    main()
