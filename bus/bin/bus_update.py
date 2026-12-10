#!/usr/bin/env python3
"""bus_update.py - signed agent bus updates over a read-only RabbitMQ vhost (`updates`).

Signing uses a deterministic passphrase-derived Ed25519 key (scrypt -> 32-byte seed -> RFC 8032 Ed25519).
Only the public key + salt (`~/.config/rabbitmq/updates.pub`) is stored on disk; the private key is derived in memory
only when publishing and immediately discarded.

Subcommands (invoked via bus_update.sh):
  init [--out FILE]                 Prompt for passphrase, derive Ed25519 keypair, write updates.pub (public key + salt).
  publish [REPO_DIR] [--note TEXT] [--no-notify]
                                    Tar bus scripts/docs, sign with passphrase-derived Ed25519 key, publish to vhost
                                    `updates`, and notify running agents/panels that an update is available.
  list                              Show kept updates in `agents.updates` (and verify each Ed25519 signature).
  fetch [--force] [--check]         Pull the newest validly signed update, verify Ed25519 + sha256, safely extract into
                                    ~/.config/rabbitmq (never touching secrets/nodes), refresh ~/Scripts and hooks.
  follow [--notify-only]            Apply any pending update, then stay connected over AMQP (vhost `updates`) and apply
                                    (or notify on) newly published signed updates as they arrive.
  self-test                         Verify pure-Python RFC 8032 Ed25519 against the official RFC 8032 test vector.
"""
import base64
import getpass
import hashlib
import io
import json
import os
import stat
import struct
import subprocess
import sys
import tarfile
import tempfile
import time
import urllib.error
import urllib.request

D = os.environ.get("RMQ_DIR", os.path.expanduser("~/.config/rabbitmq"))
sys.path.insert(0, os.path.join(D, "bin"))
import amqp_consume as wire  # noqa: E402

VHOST = "updates"
EXCHANGE = "updates"
QUEUE = "agents.updates"
ROUTING_KEY = "update.agentbus"
PUB_PATH = os.path.join(D, "updates.pub")
STATE_PATH = os.path.join(D, ".update-version")
WRITE_CREDS_PATH = os.path.join(D, "credentials.updates-write")

SCRYPT_N = 32768
SCRYPT_R = 8
SCRYPT_P = 1
SCRYPT_MAXMEM = 64 * 1024 * 1024

ALLOWED_TOP = {"README.md", "AGENT-INSTRUCTIONS.md", "agent-wrappers.sh"}
SCRIPTS_LINKS = [
    "register.sh", "pubsub_pub.sh", "inbox.sh", "inbox_wait.sh",
    "agents.sh", "notify_user.sh", "bugs.sh", "rename.sh",
    "release.sh", "bus_update.sh", "agentbus.sh", "agentbus.py", "agentbus",
]

# ---- Pure-Python RFC 8032 Ed25519 (stdlib only, works on Python 3.8+) ------------------------------------------------
_P = (1 << 255) - 19
_L = (1 << 252) + 27742317777372353535851937790883648493
_D = (-121665 * pow(121666, _P - 2, _P)) % _P
_I = pow(2, (_P - 1) // 4, _P)


def _xrecover(y):
    xx = (y * y - 1) * pow(_D * y * y + 1, _P - 2, _P) % _P
    x = pow(xx, (_P + 3) // 8, _P)
    if (x * x - xx) % _P != 0:
        x = (x * _I) % _P
    if x % 2 != 0:
        x = _P - x
    return x


_BY = 4 * pow(5, _P - 2, _P) % _P
_BX = _xrecover(_BY)
_B = (_BX % _P, _BY % _P, 1, (_BX * _BY) % _P)
_ID = (0, 1, 1, 0)


def _ed_add(p, q):
    x1, y1, z1, t1 = p
    x2, y2, z2, t2 = q
    a = ((y1 - x1) * (y2 - x2)) % _P
    b = ((y1 + x1) * (y2 + x2)) % _P
    c = (t1 * 2 * _D * t2) % _P
    d = (z1 * 2 * z2) % _P
    e = (b - a) % _P
    f = (d - c) % _P
    g = (d + c) % _P
    h = (b + a) % _P
    return ((e * f) % _P, (g * h) % _P, (f * g) % _P, (e * h) % _P)


def _ed_mul(p, n):
    r = _ID
    q = p
    while n > 0:
        if n & 1:
            r = _ed_add(r, q)
        q = _ed_add(q, q)
        n >>= 1
    return r


def _ed_encode(p):
    x, y, z, _ = p
    zi = pow(z, _P - 2, _P)
    x = (x * zi) % _P
    y = (y * zi) % _P
    return (y | ((x & 1) << 255)).to_bytes(32, "little")


def _ed_decode(b):
    if len(b) != 32:
        raise ValueError("bad point length")
    n = int.from_bytes(b, "little")
    y = n & ((1 << 255) - 1)
    sign = n >> 255
    if y >= _P:
        raise ValueError("y out of range")
    xx = (y * y - 1) * pow(_D * y * y + 1, _P - 2, _P) % _P
    x = pow(xx, (_P + 3) // 8, _P)
    if (x * x - xx) % _P != 0:
        x = (x * _I) % _P
    if (x * x - xx) % _P != 0:
        raise ValueError("not on curve")
    if x == 0 and sign:
        raise ValueError("negative zero")
    if (x & 1) != sign:
        x = _P - x
    return (x, y, 1, (x * y) % _P)


def _ed_scalar(seed):
    h = hashlib.sha512(seed).digest()
    a = bytearray(h[:32])
    a[0] &= 248
    a[31] &= 127
    a[31] |= 64
    return int.from_bytes(a, "little"), h[32:]


def ed25519_pubkey(seed):
    a, _ = _ed_scalar(seed)
    return _ed_encode(_ed_mul(_B, a))


def ed25519_sign(seed, msg):
    a, prefix = _ed_scalar(seed)
    pk = _ed_encode(_ed_mul(_B, a))
    r = int.from_bytes(hashlib.sha512(prefix + msg).digest(), "little") % _L
    R = _ed_encode(_ed_mul(_B, r))
    k = int.from_bytes(hashlib.sha512(R + pk + msg).digest(), "little") % _L
    s = (r + k * a) % _L
    return R + s.to_bytes(32, "little")


def ed25519_verify(pk_bytes, msg, sig):
    if len(pk_bytes) != 32 or len(sig) != 64:
        return False
    try:
        A = _ed_decode(pk_bytes)
        R = _ed_decode(sig[:32])
    except ValueError:
        return False
    s = int.from_bytes(sig[32:], "little")
    if s >= _L:
        return False
    k = int.from_bytes(hashlib.sha512(sig[:32] + pk_bytes + msg).digest(), "little") % _L
    lhs = _ed_mul(_B, s)
    rhs = _ed_add(R, _ed_mul(A, k))
    # Compare affine coordinates via projective cross-multiplication (8x cofactor check not needed for strict equality)
    return _ed_encode(lhs) == _ed_encode(rhs)


def derive_seed(passphrase, salt_hex, n=SCRYPT_N, r=SCRYPT_R, p=SCRYPT_P):
    return hashlib.scrypt(
        passphrase.encode("utf-8"),
        salt=bytes.fromhex(salt_hex),
        n=n, r=r, p=p,
        maxmem=SCRYPT_MAXMEM,
        dklen=32,
    )


def sign_payload(ts, version, sha256_hex):
    return f"agentbus-update-v1\n{ts}\n{version}\n{sha256_hex}\n".encode("utf-8")


def sign_rotation_payload(ts, new_pub_sha256):
    return f"agentbus-key-rotation-v1\n{ts}\n{new_pub_sha256}\n".encode("utf-8")


# ---- Credentials & RabbitMQ management API --------------------------------------------------------------------------

def load_creds(path):
    c = {}
    for line in open(path):
        if "=" in line:
            k, v = line.strip().split("=", 1)
            c[k] = v
    return c["RMQ_USER"], c["RMQ_PASS"]


def read_creds():
    return wire.creds()


def write_creds():
    if os.path.exists(WRITE_CREDS_PATH):
        return load_creds(WRITE_CREDS_PATH)
    return wire.creds()


def api(method, path, body=None, use_write=False):
    user, password = write_creds() if use_write else read_creds()
    auth = base64.b64encode(f"{user}:{password}".encode()).decode()
    bases = [os.environ["RMQ_BASE"]] if os.environ.get("RMQ_BASE") else []
    bases += [f"http://{ip}:15672/api" for _, ip in wire.nodes() if f"http://{ip}:15672/api" not in bases]
    last = None
    for base in bases:
        req = urllib.request.Request(
            base + path,
            method=method,
            data=None if body is None else json.dumps(body).encode(),
        )
        req.add_header("Authorization", "Basic " + auth)
        req.add_header("content-type", "application/json")
        try:
            with urllib.request.urlopen(req, timeout=60) as r:
                return json.loads(r.read() or b"null")
        except urllib.error.HTTPError as e:
            detail = e.read().decode("utf-8", "replace")[:200]
            if e.code in (401, 403):
                raise PermissionError(f"HTTP {e.code} on {method} {path}: {detail}")
            last = IOError(f"HTTP {e.code} on {base}{path}: {detail}")
        except (urllib.error.URLError, OSError) as e:
            last = e
    raise IOError(f"no node took {method} {path}: {last}")


def load_pub(path=PUB_PATH):
    if not os.path.exists(path):
        raise FileNotFoundError(f"missing {path} (run: setup.sh update-init)")
    return json.loads(open(path).read())


def prompt_passphrase(confirm=False):
    env_pw = os.environ.get("BUS_UPDATE_PASSPHRASE")
    if env_pw is not None:
        return env_pw
    pw = getpass.getpass("Update signing passphrase: ")
    if not pw:
        sys.exit("empty passphrase")
    if confirm:
        pw2 = getpass.getpass("Confirm passphrase: ")
        if pw != pw2:
            sys.exit("passphrases do not match")
    return pw


# ---- Verification & safe extraction ---------------------------------------------------------------------------------

def verify_message(msg, pub_cfg):
    props = msg.get("properties") or {}
    hd = props.get("headers") or {}
    kind = hd.get("x-kind")
    if kind not in ("agentbus-update", "agentbus-key-rotation"):
        return None
    ts = str(hd.get("x-ts", ""))
    sha = str(hd.get("x-sha256", ""))
    sig_b64 = str(hd.get("x-ed25519-sig", ""))
    if not (ts and sha and sig_b64):
        return None
    enc = msg.get("payload_encoding", "string")
    raw = base64.b64decode(msg.get("payload", "")) if enc == "base64" else msg.get("payload", "").encode()
    if hashlib.sha256(raw).hexdigest() != sha:
        return None
    try:
        sig = base64.b64decode(sig_b64)
        pk = bytes.fromhex(pub_cfg["pubkey"])
    except Exception:
        return None
    if kind == "agentbus-key-rotation":
        if not ed25519_verify(pk, sign_rotation_payload(ts, sha), sig):
            return None
        try:
            new_pub = json.loads(raw.decode("utf-8"))
            if "pubkey" not in new_pub or "salt" not in new_pub:
                return None
        except Exception:
            return None
        return {
            "kind": "rotation",
            "ts": int(ts),
            "sha256": sha,
            "from": str(hd.get("x-from", "")),
            "new_pub": new_pub,
            "raw": raw,
        }
    ver = str(hd.get("x-version", ""))
    if not ver:
        return None
    if not ed25519_verify(pk, sign_payload(ts, ver, sha), sig):
        return None
    return {
        "kind": "update",
        "ts": int(ts),
        "version": ver,
        "sha256": sha,
        "note": str(hd.get("x-note", "")),
        "from": str(hd.get("x-from", "")),
        "raw": raw,
    }


def is_safe_member(name):
    norm = os.path.normpath(name)
    if norm.startswith("/") or norm.startswith("..") or "/../" in norm:
        return False
    if norm in ALLOWED_TOP:
        return True
    if norm.startswith("bin/") and norm.count("/") == 1 and norm != "bin/":
        return True
    return False


def apply_bundle(item):
    raw = item["raw"]
    with tempfile.TemporaryDirectory(prefix="agentbus-upd-") as tmp:
        with tarfile.open(fileobj=io.BytesIO(raw), mode="r:gz") as tf:
            members = tf.getmembers()
            for m in members:
                if not m.isfile():
                    if m.isdir() and os.path.normpath(m.name) in (".", "bin"):
                        continue
                    raise ValueError(f"disallowed tar entry type: {m.name}")
                if not is_safe_member(m.name):
                    raise ValueError(f"disallowed tar entry path: {m.name}")
            os.makedirs(os.path.join(tmp, "bin"), exist_ok=True)
            for m in members:
                if m.isfile():
                    f = tf.extractfile(m)
                    assert f is not None
                    dest = os.path.join(tmp, os.path.normpath(m.name))
                    os.makedirs(os.path.dirname(dest), exist_ok=True)
                    with open(dest, "wb") as out:
                        out.write(f.read())
                    if m.mode & 0o111 or dest.endswith(".sh") or dest.endswith("agentbus.py") or dest.endswith("/agentbus"):
                        os.chmod(dest, 0o755)
                    else:
                        os.chmod(dest, 0o644)

        # Atomic file-by-file install into ~/.config/rabbitmq (never touches secrets/nodes/space-only)
        os.makedirs(os.path.join(D, "bin"), exist_ok=True)
        for root, _, files in os.walk(tmp):
            rel_root = os.path.relpath(root, tmp)
            for fn in files:
                src = os.path.join(root, fn)
                dst = os.path.join(D, fn) if rel_root == "." else os.path.join(D, rel_root, fn)
                tmp_dst = dst + ".new"
                with open(src, "rb") as s, open(tmp_dst, "wb") as t:
                    t.write(s.read())
                os.chmod(tmp_dst, os.stat(src).st_mode & 0o777)
                os.replace(tmp_dst, dst)

    # Refresh ~/Scripts symlinks (and ~/.local/bin/agentbus when native binary is present)
    scripts_dir = os.path.expanduser("~/Scripts")
    os.makedirs(scripts_dir, exist_ok=True)
    for s in SCRIPTS_LINKS:
        target = os.path.join(D, "bin", s)
        if os.path.exists(target):
            link = os.path.join(scripts_dir, s)
            try:
                if os.path.islink(link) or os.path.exists(link):
                    os.unlink(link)
                os.symlink(target, link)
            except OSError:
                pass
    rust_bin = os.path.join(D, "bin", "agentbus")
    if os.path.exists(rust_bin):
        local_bin = os.path.expanduser("~/.local/bin")
        os.makedirs(local_bin, exist_ok=True)
        link = os.path.join(local_bin, "agentbus")
        try:
            if os.path.islink(link) or os.path.exists(link):
                os.unlink(link)
            os.symlink(rust_bin, link)
        except OSError:
            pass

    # Refresh hooks (Claude, Codex, agy)
    hooks = os.path.join(D, "bin", "hooks_install.sh")
    if os.path.exists(hooks):
        subprocess.run([hooks], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False)

    state = {"ts": item["ts"], "version": item["version"], "sha256": item["sha256"], "applied_at": int(time.time())}
    with open(STATE_PATH, "w") as f:
        json.dump(state, f)
        f.write("\n")


def read_state():
    try:
        return json.loads(open(STATE_PATH).read())
    except Exception:
        return {}


# ---- Subcommands ----------------------------------------------------------------------------------------------------

def cmd_init(args):
    out_path = PUB_PATH
    keep_salt = False
    i = 0
    while i < len(args):
        if args[i] == "--out" and i + 1 < len(args):
            out_path = args[i + 1]
            i += 2
        elif args[i] == "--keep-salt":
            keep_salt = True
            i += 1
        else:
            i += 1

    if keep_salt and os.path.exists(out_path):
        salt_hex = load_pub(out_path)["salt"]
    else:
        salt_hex = os.urandom(16).hex()

    pw = prompt_passphrase(confirm=True)
    seed = derive_seed(pw, salt_hex)
    pk = ed25519_pubkey(seed)
    del seed, pw

    cfg = {
        "kdf": "scrypt",
        "n": SCRYPT_N,
        "r": SCRYPT_R,
        "p": SCRYPT_P,
        "salt": salt_hex,
        "pubkey": pk.hex(),
    }
    os.makedirs(os.path.dirname(os.path.abspath(out_path)), exist_ok=True)
    with open(out_path, "w") as f:
        json.dump(cfg, f, indent=2)
        f.write("\n")
    os.chmod(out_path, 0o644)
    print(f"wrote {out_path} (Ed25519 pubkey {pk.hex()[:16]}...; private key not stored)")


def build_bundle(repo_dir):
    bus_dir = os.path.join(repo_dir, "bus")
    if not os.path.isdir(os.path.join(bus_dir, "bin")):
        sys.exit(f"not an agentbus repo: {repo_dir} (missing bus/bin)")
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w:gz", compresslevel=6) as tf:
        for fn in sorted(ALLOWED_TOP):
            p = os.path.join(bus_dir, fn)
            if os.path.isfile(p):
                tf.add(p, arcname=fn)
        bin_dir = os.path.join(bus_dir, "bin")
        for fn in sorted(os.listdir(bin_dir)):
            p = os.path.join(bin_dir, fn)
            if os.path.isfile(p) and not fn.endswith(".pyc"):
                tf.add(p, arcname=f"bin/{fn}")
        for cand in (
            os.path.join(repo_dir, "bin", "agentbus"),
            os.path.join(repo_dir, "cli", "target", "release", "agentbus"),
        ):
            if os.path.isfile(cand) and os.access(cand, os.X_OK):
                tf.add(cand, arcname="bin/agentbus")
                break
    return buf.getvalue()


def detect_version(repo_dir):
    try:
        out = subprocess.check_output(
            ["git", "-C", repo_dir, "rev-parse", "--short", "HEAD"],
            stderr=subprocess.DEVNULL, text=True,
        ).strip()
        dirty = subprocess.run(["git", "-C", repo_dir, "diff", "--quiet"], stderr=subprocess.DEVNULL).returncode != 0
        return out + ("-dirty" if dirty else "")
    except Exception:
        return time.strftime("%Y%m%d-%H%M%S", time.gmtime())


def notify_agents(version, note):
    pub = os.path.join(D, "bin", "pubsub_pub.sh")
    if not os.path.exists(pub):
        return
    msg = f"Agent bus update `{version}` is available on the update channel"
    if note:
        msg += f" ({note})"
    msg += ". Run `~/Scripts/bus_update.sh fetch` to apply."
    spaces = wire.config_spaces()
    if not spaces:
        spaces = ["personal"] + (["work"] if os.path.exists(os.path.join(D, "signing.work.key")) else [])
    for space in spaces:
        env = dict(os.environ, RMQ_SPACE=space)
        for target in ("agent.#", "panel.#"):
            subprocess.run([pub, target, msg], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False)


def cmd_publish(args):
    repo_dir = None
    note = ""
    do_notify = True
    i = 0
    while i < len(args):
        if args[i] == "--note" and i + 1 < len(args):
            note = args[i + 1]
            i += 2
        elif args[i] == "--no-notify":
            do_notify = False
            i += 1
        elif not args[i].startswith("-") and repo_dir is None:
            repo_dir = args[i]
            i += 1
        else:
            i += 1

    if repo_dir is None:
        repo_dir = os.getcwd()

    pub_cfg = load_pub()
    pw = prompt_passphrase(confirm=False)
    seed = derive_seed(pw, pub_cfg["salt"], pub_cfg.get("n", SCRYPT_N), pub_cfg.get("r", SCRYPT_R), pub_cfg.get("p", SCRYPT_P))
    pk = ed25519_pubkey(seed)
    if pk.hex() != pub_cfg["pubkey"]:
        del seed, pw
        sys.exit("wrong passphrase: derived public key does not match updates.pub")

    bundle = build_bundle(repo_dir)
    ts = str(int(time.time()))
    ver = detect_version(repo_dir)
    sha = hashlib.sha256(bundle).hexdigest()
    sig = ed25519_sign(seed, sign_payload(ts, ver, sha))
    del seed, pw

    headers = {
        "x-kind": "agentbus-update",
        "x-ts": ts,
        "x-version": ver,
        "x-sha256": sha,
        "x-ed25519-sig": base64.b64encode(sig).decode(),
        "x-from": f"host.{wire.host_label()}",
        "x-note": note,
        "x-size": str(len(bundle)),
    }
    r = api(
        "POST",
        f"/exchanges/{VHOST}/{EXCHANGE}/publish",
        {
            "routing_key": ROUTING_KEY,
            "payload": base64.b64encode(bundle).decode(),
            "payload_encoding": "base64",
            "properties": {"delivery_mode": 2, "timestamp": int(ts), "headers": headers},
        },
        use_write=True,
    )
    print(f"published agentbus update {ver} ({len(bundle)} bytes, sha256 {sha[:16]}, routed={r.get('routed')})")
    if do_notify:
        notify_agents(ver, note)
        print("notified agents and panels")


def peek_updates():
    msgs = api(
        "POST",
        f"/queues/{VHOST}/{QUEUE}/get",
        {"count": 20, "ackmode": "ack_requeue_true", "encoding": "base64", "truncate": 50000000},
        use_write=False,
    )
    return msgs or []


def write_pub(cfg, path=PUB_PATH):
    os.makedirs(os.path.dirname(os.path.abspath(path)), exist_ok=True)
    tmp = path + ".new"
    with open(tmp, "w") as f:
        json.dump(cfg, f, indent=2)
        f.write("\n")
    os.chmod(tmp, 0o644)
    os.replace(tmp, path)


def cmd_rotate(_args):
    old_pub = load_pub()
    old_pw = os.environ.get("BUS_UPDATE_OLD_PASSPHRASE")
    if old_pw is None:
        old_pw = getpass.getpass("Current update signing passphrase: ")
    old_seed = derive_seed(old_pw, old_pub["salt"], old_pub.get("n", SCRYPT_N), old_pub.get("r", SCRYPT_R), old_pub.get("p", SCRYPT_P))
    if ed25519_pubkey(old_seed).hex() != old_pub["pubkey"]:
        del old_seed, old_pw
        sys.exit("wrong current passphrase: does not match updates.pub")

    new_pw = os.environ.get("BUS_UPDATE_NEW_PASSPHRASE")
    if new_pw is None:
        new_pw = getpass.getpass("New update signing passphrase: ")
        if not new_pw:
            sys.exit("empty new passphrase")
        new_pw2 = getpass.getpass("Confirm new passphrase: ")
        if new_pw != new_pw2:
            sys.exit("new passphrases do not match")

    new_salt = os.urandom(16).hex()
    new_seed = derive_seed(new_pw, new_salt)
    new_pk = ed25519_pubkey(new_seed)
    del new_seed, new_pw

    new_pub = {
        "kdf": "scrypt",
        "n": SCRYPT_N,
        "r": SCRYPT_R,
        "p": SCRYPT_P,
        "salt": new_salt,
        "pubkey": new_pk.hex(),
    }
    raw = (json.dumps(new_pub, indent=2) + "\n").encode("utf-8")
    ts = str(int(time.time()))
    sha = hashlib.sha256(raw).hexdigest()
    sig = ed25519_sign(old_seed, sign_rotation_payload(ts, sha))
    del old_seed, old_pw

    headers = {
        "x-kind": "agentbus-key-rotation",
        "x-ts": ts,
        "x-sha256": sha,
        "x-ed25519-sig": base64.b64encode(sig).decode(),
        "x-from": f"host.{wire.host_label()}",
    }
    api(
        "POST",
        f"/exchanges/{VHOST}/{EXCHANGE}/publish",
        {
            "routing_key": ROUTING_KEY,
            "payload": base64.b64encode(raw).decode(),
            "payload_encoding": "base64",
            "properties": {"delivery_mode": 2, "timestamp": int(ts), "headers": headers},
        },
        use_write=True,
    )
    write_pub(new_pub)
    print(f"rotated update signing key -> pubkey {new_pk.hex()[:16]}... (published signed rotation to updates channel)")


def cmd_list(_args):
    pub_cfg = load_pub()
    state = read_state()
    cur_sha = state.get("sha256", "")
    msgs = peek_updates()
    if not msgs:
        print("no updates in agents.updates")
        return
    for m in msgs:
        item = verify_message(m, pub_cfg)
        if not item:
            print("INVALID SIGNATURE (ignored)")
            continue
        t = time.strftime("%Y-%m-%d %H:%M", time.localtime(item["ts"]))
        if item["kind"] == "rotation":
            pub_cfg = item["new_pub"]
            print(f"{t}  [KEY ROTATION]  pubkey:{pub_cfg['pubkey'][:16]}  from:{item['from']}")
            continue
        mark = " [installed]" if item["sha256"] == cur_sha else ""
        note = f"  {item['note']}" if item["note"] else ""
        print(f"{t}  {item['version']}  sha256:{item['sha256'][:12]}  from:{item['from']}{mark}{note}")


def cmd_fetch(args):
    force = "--force" in args
    check_only = "--check" in args
    pub_cfg = load_pub()
    state = read_state()
    cur_ts = int(state.get("ts", 0))
    cur_sha = state.get("sha256", "")

    msgs = sorted(
        peek_updates(),
        key=lambda m: int(((m.get("properties") or {}).get("headers") or {}).get("x-ts", 0) or 0),
    )
    newest = None
    rotated = False
    for m in msgs:
        item = verify_message(m, pub_cfg)
        if not item:
            continue
        if item["kind"] == "rotation":
            if item["new_pub"].get("pubkey") != pub_cfg.get("pubkey"):
                pub_cfg = item["new_pub"]
                if not check_only:
                    write_pub(pub_cfg)
                rotated = True
        elif item["kind"] == "update":
            if newest is None or item["ts"] >= newest["ts"]:
                newest = item
    if rotated:
        print(f"updated signing public key -> {pub_cfg['pubkey'][:16]}...")
    if not newest:
        if not rotated:
            print("no validly signed updates found")
        return
    if not force and (newest["sha256"] == cur_sha or newest["ts"] <= cur_ts):
        print(f"up to date ({state.get('version', newest['version'])}, sha256:{newest['sha256'][:12]})")
        return
    if check_only:
        print(f"update available: {newest['version']} (sha256:{newest['sha256'][:12]})")
        return
    apply_bundle(newest)
    print(f"applied agentbus update {newest['version']} (sha256:{newest['sha256'][:12]})")


def cmd_follow(args):
    notify_only = "--notify-only" in args
    pub_cfg = load_pub()
    if not notify_only:
        try:
            cmd_fetch([])
        except Exception as e:
            print(f"initial fetch failed: {e}", file=sys.stderr)

    # AMQP exclusive queue on vhost `updates` (uses wire.Conn just like release.py)
    wire.VHOST = VHOST
    qname = f"update-follow.{wire.host_label()}.{os.getpid()}"
    user, password = read_creds()
    while True:
        try:
            c = None
            for _, ip in wire.nodes():
                try:
                    c = wire.Conn(ip, user, password)
                    break
                except OSError:
                    continue
            if c is None:
                time.sleep(10)
                continue
            # queue.declare (exclusive + auto-delete), queue.bind to EXCHANGE, basic.consume
            c.method(1, 50, 10, struct.pack(">H", 0) + wire.shortstr(qname) + bytes([0b00001100]) + wire.table({}))
            c.expect(50, 11)
            c.method(1, 50, 20, struct.pack(">H", 0) + wire.shortstr(qname) + wire.shortstr(EXCHANGE) + wire.shortstr(ROUTING_KEY) + b"\x00" + wire.table({}))
            c.expect(50, 21)
            c.method(1, 60, 20, struct.pack(">H", 0) + wire.shortstr(qname) + wire.shortstr("update") + b"\x00" + wire.table({}))
            c.expect(60, 21)
            while True:
                c.heartbeat()
                f = c.frame()
                if f is None or f[0] != wire.FRAME_METHOD:
                    continue
                r = wire.Reader(f[2])
                cls, mid = r.u16(), r.u16()
                if (cls, mid) == (60, 60):
                    r.shortstr(); tag = r.u64(); r.u8(); r.shortstr(); _key = r.shortstr()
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
                    c.method(1, 60, 80, struct.pack(">QB", tag, 0))  # basic.ack
                    msg = {
                        "properties": {"headers": props.get("headers") or {}},
                        "payload": base64.b64encode(body).decode(),
                        "payload_encoding": "base64",
                    }
                    item = verify_message(msg, pub_cfg)
                    if not item:
                        print("rejected unsigned/invalid update message", file=sys.stderr, flush=True)
                        continue
                    if item["kind"] == "rotation":
                        pub_cfg = item["new_pub"]
                        if not notify_only:
                            write_pub(pub_cfg)
                        print(f"rotated signing public key -> {pub_cfg['pubkey'][:16]}...", flush=True)
                        continue
                    if notify_only:
                        print(f"update available: {item['version']} (sha256:{item['sha256'][:12]})", flush=True)
                    else:
                        apply_bundle(item)
                        print(f"applied agentbus update {item['version']} (sha256:{item['sha256'][:12]})", flush=True)
        except KeyboardInterrupt:
            return
        except Exception as e:
            print(f"follow reconnecting: {e}", file=sys.stderr)
            time.sleep(5)


def cmd_self_test(_args):
    # RFC 8032 Section 7.1 TEST 1 (empty message)
    seed = bytes.fromhex("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60")
    exp_pk = bytes.fromhex("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a")
    exp_sig = bytes.fromhex(
        "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e06522490155"
        "5fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b"
    )
    pk = ed25519_pubkey(seed)
    assert pk == exp_pk, f"pubkey mismatch: {pk.hex()}"
    sig = ed25519_sign(seed, b"")
    assert sig == exp_sig, f"sig mismatch: {sig.hex()}"
    assert ed25519_verify(pk, b"", sig), "verify failed on valid sig"
    assert not ed25519_verify(pk, b"x", sig), "verify passed on tampered msg"
    bad_sig = bytes([sig[0] ^ 1]) + sig[1:]
    assert not ed25519_verify(pk, b"", bad_sig), "verify passed on tampered sig"
    print("RFC 8032 Ed25519 self-test passed")


def main():
    if len(sys.argv) < 2:
        print(__doc__)
        sys.exit(2)
    cmd, rest = sys.argv[1], sys.argv[2:]
    cmds = {
        "init": cmd_init,
        "publish": cmd_publish,
        "rotate": cmd_rotate,
        "passwd": cmd_rotate,
        "list": cmd_list,
        "fetch": cmd_fetch,
        "follow": cmd_follow,
        "self-test": cmd_self_test,
    }
    fn = cmds.get(cmd)
    if not fn:
        sys.exit(f"unknown subcommand: {cmd} (expected: {', '.join(cmds)})")
    fn(rest)


if __name__ == "__main__":
    main()
