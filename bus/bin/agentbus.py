#!/usr/bin/env python3
"""agentbus.py - standalone Python 3.8+ stdlib CLI for the agent bus (works without bash, curl, or jq)."""
import argparse
import base64
import getpass
import hashlib
import hmac
import json
import os
import re
import socket
import subprocess
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

D = os.environ.get("RMQ_DIR", os.path.expanduser("~/.config/rabbitmq"))
CONFIG_PATH = os.environ.get("AGENTBUS_CONFIG", os.path.join(D, "config.json"))
RESERVED_KEYS = {"rabbitmq", "name", "host", "host_label", "updates_pub"}
BASE_INBOX = os.path.expanduser("~/.cache/agent-inbox")


def load_json_config():
    try:
        data = json.loads(open(CONFIG_PATH).read())
        return data if isinstance(data, dict) else None
    except (OSError, ValueError):
        return None


def config_spaces(cfg=None):
    cfg = load_json_config() if cfg is None else cfg
    if not cfg:
        return []
    return [k for k, v in cfg.items() if k not in RESERVED_KEYS and isinstance(v, str) and v]


def parse_host(raw):
    h = str(raw).strip()
    if "://" in h:
        h = h.split("://", 1)[1]
    if "@" in h:
        h = h.rsplit("@", 1)[1]
    h = h.split("/", 1)[0]
    if ":" in h:
        h = h.split(":", 1)[0]
    return h.strip()


def detect_space(override=None):
    if override:
        return override
    cfg = load_json_config()
    if not cfg:
        so = os.path.join(D, "space-only")
        if os.path.isfile(so):
            v = open(so).read().strip()
            if v:
                return v
    env_sp = os.environ.get("RMQ_SPACE", "").strip()
    if env_sp:
        return env_sp
    # Walk up from cwd looking for .agent-space
    cur = os.getcwd()
    while True:
        f = os.path.join(cur, ".agent-space")
        if os.path.isfile(f):
            v = open(f).read().strip()
            if v:
                return v
        parent = os.path.dirname(cur)
        if parent == cur:
            break
        cur = parent
    if cfg:
        spaces = config_spaces(cfg)
        if "personal" in spaces:
            return "personal"
        return spaces[0] if spaces else "personal"
    return "personal"


def vhost_for(space):
    if load_json_config() is not None:
        return space
    return "work" if space == "work" else "%2F"


def inbox_dir_for(space):
    if load_json_config() is not None:
        return os.path.join(BASE_INBOX, space)
    return os.path.join(BASE_INBOX, "work") if space == "work" else BASE_INBOX


def host_label():
    p = os.path.join(D, "host-label")
    if os.path.isfile(p):
        v = re.sub(r"[^a-z0-9-]+", "-", open(p).readline().strip().lower()).strip("-")
        if v:
            return v
    return socket.gethostname().split(".")[0]


def load_nodes():
    cfg = load_json_config()
    if cfg and cfg.get("rabbitmq"):
        raw = cfg["rabbitmq"]
        items = raw if isinstance(raw, list) else re.split(r"[\s,]+", str(raw).strip())
        out = []
        for idx, item in enumerate(items, 1):
            h = parse_host(item)
            if h:
                out.append((f"node{idx}", h))
        if out:
            return out
    me = host_label()
    rows = []
    with open(os.path.join(D, "nodes")) as f:
        for line in f:
            line = line.strip()
            if not line or line.startswith("#"):
                continue
            parts = line.split()
            if len(parts) == 2:
                rows.append((parts[0], parts[1]))
    rows.sort(key=lambda r: 0 if r[0] in (me, me + "-1") else 1)
    return rows


KDF_CACHE_PATH = os.path.join(BASE_INBOX, ".kdf-v2-cache.json")


def derive_space_keys(space, password):
    """Combo crypto KDF (agentbus-kdf-v2):
    scrypt(N=32768, r=8, p=1, dklen=64) + dual-family (HMAC-SHA-512 XOR SHA3-512) with domain separation.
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


def load_creds(space=None):
    cfg = load_json_config()
    if cfg:
        sp = space or detect_space()
        if sp not in cfg or not isinstance(cfg[sp], str) or not cfg[sp]:
            spaces = config_spaces(cfg)
            if not spaces:
                raise RuntimeError(f"no spaces configured in {CONFIG_PATH}")
            sp = spaces[0]
        return f"agents-{sp}", derive_space_keys(sp, cfg[sp])[0]
    c = {}
    with open(os.path.join(D, "credentials")) as f:
        for line in f:
            if "=" in line:
                k, v = line.strip().split("=", 1)
                c[k] = v
    return c["RMQ_USER"], c["RMQ_PASS"]


def load_signing_key(space):
    cfg = load_json_config()
    if cfg:
        pw = cfg.get(space, "")
        if not isinstance(pw, str) or not pw:
            raise RuntimeError(f"space '{space}' not configured in {CONFIG_PATH}")
        return derive_space_keys(space, pw)[1].encode("utf-8")
    if space == "work":
        wk = os.path.join(D, "signing.work.key")
        if os.path.isfile(wk):
            return open(wk).read().strip().encode()
    return open(os.path.join(D, "signing.key")).read().strip().encode()


def sign_msg(key, ts, rk, body_bytes):
    digest = hashlib.sha256(body_bytes).hexdigest()
    payload = f"{ts}\n{rk}\n{digest}".encode()
    return hmac.new(key, payload, hashlib.sha256).hexdigest()


def rmq_api(method, path, body=None, timeout=15, space=None):
    user, password = load_creds(space)
    auth = base64.b64encode(f"{user}:{password}".encode()).decode()
    last_err = None
    for _, ip in load_nodes():
        url = f"http://{ip}:15672/api{path}"
        data = None if body is None else json.dumps(body).encode()
        req = urllib.request.Request(url, method=method, data=data)
        req.add_header("Authorization", "Basic " + auth)
        req.add_header("content-type", "application/json")
        try:
            with urllib.request.urlopen(req, timeout=timeout) as r:
                raw = r.read()
                return url.split("/api")[0] + "/api", (json.loads(raw) if raw else None)
        except (urllib.error.URLError, OSError) as e:
            last_err = e
    raise RuntimeError(f"no RabbitMQ node answered: {last_err}")


def shared_agent(pid):
    # a process that runs many conversations (Codex's app-server): its pid names none of them
    try:
        return b"app-server" in open(f"/proc/{pid}/cmdline", "rb").read().split(b"\0")
    except OSError:
        return False


def find_inbox(space):
    idir = inbox_dir_for(space)
    # A Codex conversation: by its thread (its app-server's pid is shared by every conversation it runs)
    t = "".join(c for c in os.environ.get("CODEX_THREAD_ID", "") if c.isalnum() or c in "-_")
    if t and os.path.isfile(os.path.join(idir, f"thread-{t}")):
        return open(os.path.join(idir, f"thread-{t}")).read().strip()
    # Walk ancestor PIDs first (rename.sh updates pid-<pid> live; AGENT_INBOX may hold the pre-rename name)
    if os.name == "posix":
        p = os.getppid()
        while p and p > 1:
            pf = os.path.join(idir, f"pid-{p}")
            if shared_agent(p):  # not past it: its pid is shared by every conversation it runs
                break
            if os.path.isfile(pf):
                return open(pf).read().strip()
            try:
                out = subprocess.check_output(["ps", "-o", "ppid=", "-p", str(p)], text=True).strip()
                p = int(out) if out else 0
            except Exception:
                break
    return os.environ.get("AGENT_INBOX", "").strip()


def pattern_match(pattern, name):
    # AMQP topic wildcard match: * = one dot-separated word, # = zero or more words
    pw = pattern.split(".")
    nw = name.split(".")

    def rec(pi, ni):
        if pi == len(pw) and ni == len(nw):
            return True
        if pi == len(pw):
            return False
        if pw[pi] == "#":
            return rec(pi + 1, ni) or (ni < len(nw) and rec(pi, ni + 1))
        if ni == len(nw):
            return False
        if pw[pi] == "*" or pw[pi] == nw[ni]:
            return rec(pi + 1, ni + 1)
        return False

    return rec(0, 0)


def list_queues(space):
    vh = vhost_for(space)
    _, qs = rmq_api("GET", f"/queues/{vh}", space=space)
    out = []
    for q in qs or []:
        name = q.get("name", "")
        if name.startswith("agent.") or name.startswith("panel."):
            out.append(q)
    out.sort(key=lambda x: x.get("name", ""))
    return out


def list_bindings(space):
    """v2: every inbox's bindings, (routing key, queue): by its id, and by its alias (<id>.alias.<name>)"""
    vh = vhost_for(space)
    _, bs = rmq_api("GET", f"/exchanges/{vh}/agents/bindings/source", space=space)
    return [(b.get("routing_key", ""), b.get("destination", "")) for b in bs or []
            if b.get("destination_type") == "queue" and b.get("destination", "").startswith(("agent.", "panel."))]


def targets(space, pattern):
    """The queues a pattern reaches, matched against the bindings; a plain v1 name is read as an alias (its last word)
    or a prefix (panel.<host>: that host's panels)"""
    bs = list_bindings(space)
    got = sorted({q for k, q in bs if pattern_match(pattern, k)})
    if not got and "*" not in pattern and "#" not in pattern:
        head, _, last = pattern.rpartition(".")
        got = sorted({q for k, q in bs if pattern_match(f"{head}.*.alias.{last}", k)})
        if not got:
            got = sorted({q for k, q in bs if pattern_match(f"{pattern}.*", k)})
    return got


def alias_of(space, queue):
    try:
        return open(os.path.join(inbox_dir_for(space), f"alias-{queue}")).read().strip()
    except OSError:
        pre = queue + ".alias."
        return next((k[len(pre):] for k, q in list_bindings(space) if q == queue and k.startswith(pre)), "")


def publish_to(space, pattern, text_or_file):
    vh = vhost_for(space)
    key = load_signing_key(space)
    sender = find_inbox(space) or f"host.{host_label()}"
    ts = str(int(time.time()))

    is_file = os.path.isfile(text_or_file)
    if is_file:
        body_bytes = open(text_or_file, "rb").read()
        payload = base64.b64encode(body_bytes).decode()
        enc = "base64"
        kind = "file"
        fname = os.path.basename(text_or_file)
    else:
        body_bytes = text_or_file.encode("utf-8")
        payload = text_or_file
        enc = "string"
        kind = "text"
        fname = ""

    matches = [q for q in targets(space, pattern) if q != sender]
    sender_alias = alias_of(space, sender) if sender.startswith(("agent.", "panel.")) else ""
    if not matches:
        all_names = " ".join(q["name"] for q in list_queues(space))
        sys.exit(f"no registered inbox matches {pattern} (agents now: {all_names})")

    for target in matches + [f"history.{pattern}"]:
        headers = {
            "x-ts": ts,
            "x-sig": sign_msg(key, ts, target, body_bytes),
            "x-from": sender,
            "x-kind": kind,
            "x-to": pattern,
            "x-pattern": pattern,
        }
        if sender_alias:
            headers["x-from-alias"] = sender_alias
        if fname:
            headers["x-filename"] = fname
        rmq_api(
            "POST",
            f"/exchanges/{vh}/agents/publish",
            {
                "routing_key": target,
                "payload": payload,
                "payload_encoding": enc,
                "properties": {"delivery_mode": 2, "timestamp": int(ts), "headers": headers},
            },
            space=space,
        )
    print("sent to " + " ".join(matches))


def format_record(rec):
    ts = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(rec.get("ts", 0)))
    frm = rec.get("from", "?") + (f" ({rec['alias']})" if rec.get("alias") else "")
    kind = rec.get("kind", "text")
    body = rec.get("body", "")
    if kind == "file" and rec.get("file"):
        body = f"[file: {rec['file']}]"
    return f"[{ts}] from {frm} ({kind}):\n{body}\n"


def read_inbox(space, only_new=False):
    me = find_inbox(space)
    if not me:
        sys.exit("no registered inbox for this session")
    idir = inbox_dir_for(space)
    jpath = os.path.join(idir, f"{me}.jsonl")
    cpath = os.path.join(idir, f"{me}.cursor")
    if not os.path.isfile(jpath):
        return
    lines = open(jpath).readlines()
    start = 0
    if only_new and os.path.isfile(cpath):
        try:
            start = int(open(cpath).read().strip())
        except ValueError:
            start = 0
    for line in lines[start:]:
        line = line.strip()
        if not line:
            continue
        try:
            print(format_record(json.loads(line)))
        except json.JSONDecodeError:
            print(line)
    with open(cpath, "w") as f:
        f.write(str(len(lines)))


def wait_inbox(space):
    me = find_inbox(space)
    if not me:
        sys.exit("no registered inbox for this session")
    idir = inbox_dir_for(space)
    jpath = os.path.join(idir, f"{me}.jsonl")
    cpath = os.path.join(idir, f"{me}.cursor")
    cur = 0
    if os.path.isfile(cpath):
        try:
            cur = int(open(cpath).read().strip())
        except ValueError:
            cur = 0
    elif os.path.isfile(jpath):
        cur = sum(1 for _ in open(jpath))
    while True:
        if os.path.isfile(jpath):
            lines = open(jpath).readlines()
            if len(lines) > cur:
                for line in lines[cur:]:
                    line = line.strip()
                    if not line:
                        continue
                    try:
                        print(format_record(json.loads(line)), end="")
                    except json.JSONDecodeError:
                        print(line)
                with open(cpath, "w") as f:
                    f.write(str(len(lines)))
                return
        time.sleep(0.25)


def exec_helper(script_name, extra_args, space):
    path = os.path.join(D, "bin", script_name)
    if not os.path.exists(path):
        sys.exit(f"missing helper: {path}")
    env = dict(os.environ, RMQ_SPACE=space)
    if script_name.endswith(".py"):
        os.execvpe(sys.executable, [sys.executable, path] + extra_args, env)
    os.execvpe(path, [path] + extra_args, env)


def build_parser():
    p = argparse.ArgumentParser(
        prog="agentbus.py",
        description="Unified standalone Python CLI for the agent bus.",
    )
    p.add_argument("-s", "--space", choices=["personal", "work"], help="Override bus space (personal or work)")
    sub = p.add_subparsers(dest="cmd", metavar="<command>")

    sub.add_parser("whoami", help="Print this session's inbox name")
    sub.add_parser("status", help="Show space, broker URL, inbox, and live agent count")

    pa = sub.add_parser("agents", aliases=["ls", "who"], help="List registered inboxes (or recent history)")
    pa.add_argument("pattern", nargs="?", default="#", help="Topic pattern filter (default: #)")
    pa.add_argument("--history", type=int, metavar="N", help="Show last N messages from agents.history")

    ps = sub.add_parser("send", aliases=["pub"], help="Send a signed message or file to matching inboxes")
    ps.add_argument("pattern", help="Target inbox or topic pattern (* one word, # any)")
    ps.add_argument("message", help="Text message or path to a file")

    pn = sub.add_parser("notify", help="Send a markdown message or file to every open user panel (panel.#)")
    pn.add_argument("message", help="Text message or path to a file")

    pi = sub.add_parser("inbox", help="Read messages in your inbox")
    pi.add_argument("--new", action="store_true", help="Show only unread messages")
    pi.add_argument("--all", action="store_true", help="Show all messages (default)")
    pi.add_argument("--whoami", action="store_true", help="Print this session's inbox name")

    sub.add_parser("wait", help="Block until a message arrives, print it, and exit")

    for name, hlp in [
        ("register", "Register an inbox for this shell/agent"),
        ("rename", "Move the current inbox to a new friendly name"),
        ("bugs", "Manage bug reports (agents.bugs)"),
        ("release", "Manage program builds (agents.releases)"),
        ("update", "Manage signed agentbus updates (updates vhost)"),
        ("updatepassword", "Rotate the update signing passphrase (signs new key with old key)"),
        ("space", "Manage spaces and combo-KDF passwords (list|add|passwd|rm|sync|export|derive)"),
    ]:
        sp = sub.add_parser(name, help=hlp)
        sp.add_argument("args", nargs=argparse.REMAINDER, help="Arguments forwarded to subcommand")

    ph = sub.add_parser("help", help="Show help for a command")
    ph.add_argument("topic", nargs="?", help="Command name")
    return p


def _clean_space_name(name):
    s = re.sub(r"[^a-z0-9_-]+", "-", name.strip().lower()).strip("-")
    if not s or s in RESERVED_KEYS:
        sys.exit(f"invalid or reserved space name: {name!r}")
    return s


def _write_json_config(cfg):
    os.makedirs(os.path.dirname(os.path.abspath(CONFIG_PATH)), exist_ok=True)
    tmp = CONFIG_PATH + ".new"
    fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "w") as f:
        json.dump(cfg, f, indent=2)
        f.write("\n")
    os.replace(tmp, CONFIG_PATH)


def _admin_api(method, path, body=None):
    creds_path = os.path.join(D, "credentials")
    if not os.path.exists(creds_path):
        sys.exit(f"broker admin credentials not found at {creds_path} (run on a broker node)")
    c = {}
    for line in open(creds_path):
        if "=" in line:
            k, v = line.strip().split("=", 1)
            c[k] = v
    auth = base64.b64encode(f"{c['RMQ_USER']}:{c['RMQ_PASS']}".encode()).decode()
    hosts = [ip for _, ip in load_nodes()]
    if not hosts:
        sys.exit("no RabbitMQ hosts configured")
    last = None
    for ip in hosts:
        url = f"http://{ip}:15672/api{path}"
        req = urllib.request.Request(url, method=method, data=None if body is None else json.dumps(body).encode())
        req.add_header("Authorization", "Basic " + auth)
        req.add_header("content-type", "application/json")
        try:
            with urllib.request.urlopen(req, timeout=15) as r:
                raw = r.read()
                return json.loads(raw) if raw else None
        except urllib.error.HTTPError as e:
            if e.code == 404 and method == "DELETE":
                return None
            last = f"{ip}: HTTP {e.code} {e.read().decode('utf-8', 'replace')[:160]}"
        except (urllib.error.URLError, OSError) as e:
            last = f"{ip}: {e}"
    sys.exit(f"broker API {method} {path} failed: {last}")


def _sync_space_broker(sp, pw):
    rmq_pass, _ = derive_space_keys(sp, pw)
    admin_user = ""
    for line in open(os.path.join(D, "credentials")):
        if line.startswith("RMQ_USER="):
            admin_user = line.strip().split("=", 1)[1]
            break
    _admin_api("PUT", "/vhosts/updates", {"description": "signed agentbus updates (read-only for agents)"})
    _admin_api("PUT", f"/vhosts/{sp}", {"description": f"agent bus space {sp}"})
    if admin_user:
        _admin_api("PUT", f"/permissions/{sp}/{admin_user}", {"configure": ".*", "write": ".*", "read": ".*"})
    _admin_api("PUT", f"/exchanges/{sp}/agents", {"type": "topic", "durable": True})
    _admin_api("PUT", f"/queues/{sp}/agents.history", {"durable": True, "arguments": {"x-queue-type": "quorum", "x-max-length": 5000, "x-overflow": "drop-head"}})
    _admin_api("POST", f"/bindings/{sp}/e/agents/q/agents.history", {"routing_key": "history.#"})
    _admin_api("PUT", f"/queues/{sp}/agents.bugs", {"durable": True, "arguments": {"x-queue-type": "quorum", "x-max-length": 20000, "x-overflow": "reject-publish"}})
    _admin_api("POST", f"/bindings/{sp}/e/agents/q/agents.bugs", {"routing_key": "bugs.#"})
    _admin_api("PUT", f"/queues/{sp}/agents.releases", {"durable": True, "arguments": {"x-queue-type": "quorum", "x-max-length": 12, "x-overflow": "drop-head"}})
    _admin_api("POST", f"/bindings/{sp}/e/agents/q/agents.releases", {"routing_key": "release.#"})
    _admin_api("PUT", f"/policies/{sp}/agents-keep", {"pattern": r"^agents\.(history|bugs|releases)$", "apply-to": "quorum_queues", "definition": {"delivery-limit": -1}, "priority": 10})
    _admin_api("PUT", f"/users/agents-{sp}", {"password": rmq_pass, "tags": "management,monitoring"})
    _admin_api("PUT", f"/permissions/{sp}/agents-{sp}", {"configure": ".*", "write": ".*", "read": ".*"})
    _admin_api("PUT", f"/permissions/updates/agents-{sp}", {"configure": r"^update-follow\.", "write": r"^update-follow\.", "read": r"^(updates|agents\.updates|update-follow\.)"})


def _kdf_fp(hex_str):
    return hashlib.sha3_512(hex_str.encode()).hexdigest()[:12]


def cmd_space(args):
    usage = (
        "Usage: agentbus.py space <list|add|passwd|rm|sync|push|export|derive> [args...]\n"
        "  list                              List spaces in config.json and their KDF-v2 fingerprints\n"
        "  add NAME [--password PW] [--no-sync]  Add a space and provision its RabbitMQ vhost/user\n"
        "  passwd NAME [--password PW] [--no-sync]  Rotate a space password in config.json and RabbitMQ\n"
        "  rm NAME [--broker]                Remove a space from config.json (and broker with --broker)\n"
        "  sync                              Provision/update RabbitMQ vhosts and users for all spaces\n"
        "  push [HOST...] [--spaces a,b] [--all]  Push config.json over SSH (preserves each host's space subset)\n"
        "  export [SPACE...]                 Print a clean config.json for sharing\n"
        "  derive NAME [--raw]               Inspect combo-KDF v2 fingerprints for a space password"
    )
    if not args or args[0] in ("-h", "--help", "help"):
        print(usage)
        return
    sub, rest = args[0], args[1:]
    if sub in ("list", "ls"):
        cfg = load_json_config()
        if not cfg:
            print(f"no {CONFIG_PATH} found")
            return
        spaces = config_spaces(cfg)
        if not spaces:
            print("no spaces configured")
            return
        for sp in spaces:
            rmq_p, sign_k = derive_space_keys(sp, cfg[sp])
            print(f"{sp:<16} user=agents-{sp:<16} kdf=v2(scrypt+sha512^sha3)  rmq:{_kdf_fp(rmq_p)}  sign:{_kdf_fp(sign_k)}")
    elif sub in ("add", "passwd", "password"):
        if not rest:
            sys.exit("usage: agentbus space add|passwd NAME [--password PW] [--no-sync]")
        sp = _clean_space_name(rest[0])
        pw = None
        no_sync = False
        i = 1
        while i < len(rest):
            if rest[i] == "--password" and i + 1 < len(rest):
                pw = rest[i + 1]
                i += 2
            elif rest[i] == "--no-sync":
                no_sync = True
                i += 1
            else:
                i += 1
        cfg = load_json_config()
        if cfg is None:
            hosts = [ip for _, ip in load_nodes()] if os.path.exists(os.path.join(D, "nodes")) else []
            cfg = {"rabbitmq": hosts}
        if sub in ("passwd", "password") and sp not in cfg:
            sys.exit(f"space '{sp}' not in {CONFIG_PATH} (use `agentbus space add {sp}`)")
        if pw is None:
            pw = getpass.getpass(f"Password for space '{sp}': ")
            if not pw:
                sys.exit("empty password")
            if pw != getpass.getpass("Confirm password: "):
                sys.exit("passwords do not match")
        rmq_p, sign_k = derive_space_keys(sp, pw)
        cfg[sp] = pw
        _write_json_config(cfg)
        print(f"updated {CONFIG_PATH}: space={sp} kdf=v2(scrypt+sha512^sha3) rmq:{_kdf_fp(rmq_p)} sign:{_kdf_fp(sign_k)}")
        if not no_sync and os.path.exists(os.path.join(D, "credentials")):
            _sync_space_broker(sp, pw)
            print(f"synced broker: vhost={sp}, user=agents-{sp}")
    elif sub in ("rm", "remove", "del"):
        if not rest:
            sys.exit("usage: agentbus space rm NAME [--broker]")
        sp = _clean_space_name(rest[0])
        rm_broker = "--broker" in rest[1:]
        cfg = load_json_config() or {}
        if sp in cfg:
            del cfg[sp]
            _write_json_config(cfg)
            print(f"removed '{sp}' from {CONFIG_PATH}")
        else:
            print(f"'{sp}' was not in {CONFIG_PATH}")
        if rm_broker:
            _admin_api("DELETE", f"/users/agents-{sp}")
            _admin_api("DELETE", f"/vhosts/{sp}")
            print(f"deleted broker vhost '{sp}' and user 'agents-{sp}'")
    elif sub == "sync":
        cfg = load_json_config()
        if not cfg:
            sys.exit(f"no {CONFIG_PATH} found")
        for sp in config_spaces(cfg):
            _sync_space_broker(sp, cfg[sp])
            print(f"synced space: {sp} (vhost={sp}, user=agents-{sp}, combo-kdf=v2)")
    elif sub == "push":
        cfg = load_json_config()
        if not cfg:
            sys.exit(f"no {CONFIG_PATH} found")
        hosts = []
        explicit_spaces = None
        push_all = False
        i = 0
        while i < len(rest):
            if rest[i] == "--spaces" and i + 1 < len(rest):
                explicit_spaces = [s.strip() for s in rest[i + 1].split(",") if s.strip()]
                i += 2
            elif rest[i] == "--all":
                push_all = True
                i += 1
            elif not rest[i].startswith("-"):
                hosts.append(rest[i])
                i += 1
            else:
                i += 1
        if not hosts:
            me = host_label()
            nodes_file = os.path.join(D, "nodes")
            if os.path.isfile(nodes_file):
                for line in open(nodes_file):
                    line = line.strip()
                    if not line or line.startswith("#"):
                        continue
                    parts = line.split()
                    if len(parts) == 2 and parts[0] not in (me, me + "-1"):
                        hosts.append(parts[0])
        if not hosts:
            sys.exit("no target hosts (pass HOST... or configure ~/.config/rabbitmq/nodes)")
        local_spaces = config_spaces(cfg)
        for h in hosts:
            if explicit_spaces is not None:
                keep = [s for s in local_spaces if s in explicit_spaces]
            elif push_all:
                keep = list(local_spaces)
            else:
                # Preserve remote host's existing space subset (or space-only) so personal secrets never leak
                probe = subprocess.run(
                    ["ssh", "-o", "ConnectTimeout=8", "-o", "BatchMode=yes", h,
                     "if [ -f ~/.config/rabbitmq/config.json ]; then cat ~/.config/rabbitmq/config.json; "
                     "elif [ -f ~/.config/rabbitmq/space-only ]; then printf '{\"%s\":\"x\"}' \"$(cat ~/.config/rabbitmq/space-only)\"; fi"],
                    capture_output=True, text=True,
                )
                if probe.returncode != 0:
                    print(f"could not reach {h} by ssh", file=sys.stderr)
                    continue
                if probe.stdout.strip():
                    try:
                        rcfg = json.loads(probe.stdout)
                        rspaces = config_spaces(rcfg) if isinstance(rcfg, dict) else []
                        keep = [s for s in local_spaces if s in rspaces] or list(local_spaces)
                    except ValueError:
                        keep = list(local_spaces)
                else:
                    keep = list(local_spaces)
            out = {"rabbitmq": cfg.get("rabbitmq", [])}
            for sp in keep:
                out[sp] = cfg[sp]
            payload = json.dumps(out, indent=2) + "\n"
            res = subprocess.run(
                ["ssh", "-o", "ConnectTimeout=8", "-o", "BatchMode=yes", h,
                 "umask 077; mkdir -p ~/.config/rabbitmq && cat > ~/.config/rabbitmq/config.json && chmod 600 ~/.config/rabbitmq/config.json"],
                input=payload, text=True,
            )
            if res.returncode == 0:
                print(f"pushed config.json -> {h} (spaces: {', '.join(keep)})")
            else:
                print(f"failed to push config.json -> {h}", file=sys.stderr)
    elif sub == "export":
        cfg = load_json_config()
        if not cfg:
            sys.exit(f"no {CONFIG_PATH} found")
        keep = set(rest) if rest else set(config_spaces(cfg))
        out = {"rabbitmq": cfg.get("rabbitmq", [])}
        for sp in config_spaces(cfg):
            if sp in keep:
                out[sp] = cfg[sp]
        print(json.dumps(out, indent=2))
    elif sub == "derive":
        if not rest:
            sys.exit("usage: agentbus space derive NAME [--raw]")
        sp = _clean_space_name(rest[0])
        raw = "--raw" in rest[1:]
        pw = getpass.getpass(f"Password for space '{sp}': ")
        rmq_p, sign_k = derive_space_keys(sp, pw)
        if raw:
            print(f"rmq_pass: {rmq_p}")
            print(f"sign_key: {sign_k}")
        else:
            print("kdf:      agentbus-kdf-v2 (scrypt N=32768 r=8 p=1 + HMAC-SHA512 XOR SHA3-512)")
            print(f"rmq_fp:   {_kdf_fp(rmq_p)}")
            print(f"sign_fp:  {_kdf_fp(sign_k)}")
    else:
        sys.exit(f"unknown space subcommand: {sub}\n{usage}")


def main():
    parser = build_parser()
    # Allow passing -h through to delegated subcommands cleanly
    if len(sys.argv) >= 2 and sys.argv[1] in ("register", "rename", "bugs", "release", "update"):
        pass
    ns = parser.parse_args()
    if not ns.cmd:
        parser.print_help()
        return
    if ns.cmd == "help":
        if ns.topic:
            parser.parse_args([ns.topic, "-h"])
        else:
            parser.print_help()
        return

    space = detect_space(ns.space)

    if ns.cmd == "whoami":
        me = find_inbox(space)
        if not me:
            sys.exit(1)
        print(me)
    elif ns.cmd == "status":
        try:
            base, _ = rmq_api("GET", "/overview", space=space)
            count = len(list_queues(space))
        except Exception:
            base, count = "unreachable", 0
        me = find_inbox(space) or "none"
        print(f"space:  {space}\nbroker: {base}\ninbox:  {me}\nagents: {count}")
    elif ns.cmd in ("agents", "ls", "who"):
        if ns.history:
            vh = vhost_for(space)
            _, msgs = rmq_api("POST", f"/queues/{vh}/agents.history/get", {"count": ns.history, "ackmode": "ack_requeue_true", "encoding": "auto"}, space=space)
            for m in msgs or []:
                hd = (m.get("properties") or {}).get("headers") or {}
                ts = time.strftime("%Y-%m-%d %H:%M", time.localtime(int(hd.get("x-ts", 0) or 0)))
                print(f"{ts}  {hd.get('x-from', '?')} -> {hd.get('x-to', m.get('routing_key', '?'))}: {str(m.get('payload', ''))[:120]}")
        else:
            hit = set(targets(space, ns.pattern))
            names = {q: k.split(".alias.", 1)[1] for k, q in list_bindings(space) if ".alias." in k}
            qs = [q for q in list_queues(space) if q["name"] in hit]
            for q in qs:
                msgs_ready = q.get("messages", 0)
                node = q.get("node", "?")
                print(f"{names.get(q['name'], '-')}  {q['name']}  {msgs_ready} waiting  (node {node})")
    elif ns.cmd in ("send", "pub"):
        publish_to(space, ns.pattern, ns.message)
    elif ns.cmd == "notify":
        publish_to(space, "panel.#", ns.message)
    elif ns.cmd == "inbox":
        if ns.whoami:
            me = find_inbox(space)
            if not me:
                sys.exit(1)
            print(me)
        else:
            read_inbox(space, only_new=ns.new)
    elif ns.cmd == "wait":
        wait_inbox(space)
    elif ns.cmd == "register":
        exec_helper("register.sh", ns.args, space)
    elif ns.cmd == "rename":
        exec_helper("rename.sh", ns.args, space)
    elif ns.cmd == "bugs":
        exec_helper("bugs.sh", ns.args, space)
    elif ns.cmd == "release":
        exec_helper("release.sh", ns.args, space)
    elif ns.cmd == "update":
        exec_helper("bus_update.sh", ns.args, space)
    elif ns.cmd == "updatepassword":
        exec_helper("bus_update.sh", ["rotate"] + ns.args, space)
    elif ns.cmd == "space":
        cmd_space(ns.args)


if __name__ == "__main__":
    main()
