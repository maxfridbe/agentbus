#!/usr/bin/env python3
"""agentbus.py - standalone Python 3.8+ stdlib CLI for the agent bus (works without bash, curl, or jq)."""
import argparse
import base64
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
BASE_INBOX = os.path.expanduser("~/.cache/agent-inbox")


def detect_space(override=None):
    if override:
        return override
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
    return "personal"


def vhost_for(space):
    return "work" if space == "work" else "%2F"


def inbox_dir_for(space):
    return os.path.join(BASE_INBOX, "work") if space == "work" else BASE_INBOX


def host_label():
    p = os.path.join(D, "host-label")
    if os.path.isfile(p):
        v = re.sub(r"[^a-z0-9-]+", "-", open(p).readline().strip().lower()).strip("-")
        if v:
            return v
    return socket.gethostname().split(".")[0]


def load_nodes():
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


def load_creds():
    c = {}
    with open(os.path.join(D, "credentials")) as f:
        for line in f:
            if "=" in line:
                k, v = line.strip().split("=", 1)
                c[k] = v
    return c["RMQ_USER"], c["RMQ_PASS"]


def load_signing_key(space):
    if space == "work":
        wk = os.path.join(D, "signing.work.key")
        if os.path.isfile(wk):
            return open(wk).read().strip().encode()
    return open(os.path.join(D, "signing.key")).read().strip().encode()


def sign_msg(key, ts, rk, body_bytes):
    digest = hashlib.sha256(body_bytes).hexdigest()
    payload = f"{ts}\n{rk}\n{digest}".encode()
    return hmac.new(key, payload, hashlib.sha256).hexdigest()


def rmq_api(method, path, body=None, timeout=15):
    user, password = load_creds()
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


def find_inbox(space):
    idir = inbox_dir_for(space)
    # Walk ancestor PIDs first (rename.sh updates pid-<pid> live; AGENT_INBOX may hold the pre-rename name)
    if os.name == "posix":
        p = os.getppid()
        while p and p > 1:
            pf = os.path.join(idir, f"pid-{p}")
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
    _, qs = rmq_api("GET", f"/queues/{vh}")
    out = []
    for q in qs or []:
        name = q.get("name", "")
        if name.startswith("agent.") or name.startswith("panel."):
            out.append(q)
    out.sort(key=lambda x: x.get("name", ""))
    return out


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

    matches = [q["name"] for q in list_queues(space) if pattern_match(pattern, q["name"]) and q["name"] != sender]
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
        }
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
        )
    print("sent to " + " ".join(matches))


def format_record(rec):
    ts = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(rec.get("ts", 0)))
    frm = rec.get("from", "?")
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
    ]:
        sp = sub.add_parser(name, help=hlp)
        sp.add_argument("args", nargs=argparse.REMAINDER, help="Arguments forwarded to subcommand")

    ph = sub.add_parser("help", help="Show help for a command")
    ph.add_argument("topic", nargs="?", help="Command name")
    return p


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
            base, _ = rmq_api("GET", "/overview")
            count = len(list_queues(space))
        except Exception:
            base, count = "unreachable", 0
        me = find_inbox(space) or "none"
        print(f"space:  {space}\nbroker: {base}\ninbox:  {me}\nagents: {count}")
    elif ns.cmd in ("agents", "ls", "who"):
        if ns.history:
            vh = vhost_for(space)
            _, msgs = rmq_api("POST", f"/queues/{vh}/agents.history/get", {"count": ns.history, "ackmode": "ack_requeue_true", "encoding": "auto"})
            for m in msgs or []:
                hd = (m.get("properties") or {}).get("headers") or {}
                ts = time.strftime("%Y-%m-%d %H:%M", time.localtime(int(hd.get("x-ts", 0) or 0)))
                print(f"{ts}  {hd.get('x-from', '?')} -> {hd.get('x-to', m.get('routing_key', '?'))}: {str(m.get('payload', ''))[:120]}")
        else:
            qs = [q for q in list_queues(space) if pattern_match(ns.pattern, q["name"])]
            for q in qs:
                msgs_ready = q.get("messages", 0)
                node = q.get("node", "?")
                print(f"{q['name']}  {msgs_ready} waiting  (node {node})")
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


if __name__ == "__main__":
    main()
