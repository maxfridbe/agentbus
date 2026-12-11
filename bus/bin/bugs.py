#!/usr/bin/env python3
"""bugs.py - bug reports on the agent bus (run through bugs.sh, which finds the broker).

  bugs.sh file TARGET "what is wrong" [FILE...] [--from NAME]
        file a bug against an agent (or anything: TARGET is an inbox name or a word such as a project); FILEs are
        screenshots, logs... - kept in the replicated queue agents.bugs with the report; the TARGET inbox (when it is
        one) is told.
  bugs.sh list [--to PATTERN] [--status open|tracking|question|done|all] [--json]
        the reports and their status (default: those not done), newest last
  bugs.sh show ID
        one report: its text, its status history, and its files written to ~/.cache/agent-inbox/bugs/ID/
  bugs.sh status ID open|tracking|question|done ["note"] [--from NAME]
        set a report's status (with a note: what was done, or the question); its reporter is told

Every report and status change is a signed message in agents.bugs (a quorum queue on every node: it survives
restarts; read without removing). Statuses: open (new), tracking (being worked on), question (needs the reporter),
done.
"""
import base64
import hashlib
import hmac
import json
import os
import re
import secrets
import subprocess
import sys
import time
import urllib.request

D = os.environ.get("RMQ_DIR", os.path.expanduser("~/.config/rabbitmq"))
BASE = os.environ["RMQ_BASE"]
AUTH = base64.b64encode(f"{os.environ['RMQ_USER']}:{os.environ['RMQ_PASS']}".encode()).decode()
CACHE = os.environ.get("RMQ_INBOX_DIR", os.path.expanduser("~/.cache/agent-inbox"))
VH = os.environ.get("RMQ_VHOST", "personal")
if os.environ.get("RMQ_SIGN_KEY"):
    KEY = os.environ["RMQ_SIGN_KEY"].strip().encode()
else:
    KEYFILE = os.path.join(D, "signing.work.key")
    if VH != "work" or not os.path.exists(KEYFILE):
        KEYFILE = os.path.join(D, "signing.key")
    KEY = open(KEYFILE).read().strip().encode()
STATUSES = ("open", "tracking", "question", "done")


def api(method, path, body=None):
    req = urllib.request.Request(BASE + path, method=method, data=None if body is None else json.dumps(body).encode())
    req.add_header("Authorization", "Basic " + AUTH)
    req.add_header("content-type", "application/json")
    with urllib.request.urlopen(req, timeout=60) as r:
        return json.loads(r.read() or b"null")


def sign(ts, rk, body):
    msg = f"{ts}\n{rk}\n{hashlib.sha256(body).hexdigest()}".encode()
    return hmac.new(KEY, msg, hashlib.sha256).hexdigest()


def shared_agent(pid):
    # a process that runs many conversations (Codex's app-server): its pid names none of them
    try:
        return b"app-server" in open(f"/proc/{pid}/cmdline", "rb").read().split(b"\0")
    except OSError:
        return False


def me():
    # this agent's inbox (register.sh leaves it by its Codex conversation, or by its agent's pid), else the host
    t = "".join(c for c in os.environ.get("CODEX_THREAD_ID", "") if c.isalnum() or c in "-_")
    if t and os.path.exists(os.path.join(CACHE, f"thread-{t}")):
        return open(os.path.join(CACHE, f"thread-{t}")).read().strip()
    p = os.getpid()
    while p > 1:
        f = os.path.join(CACHE, f"pid-{p}")
        if shared_agent(p):  # not past it: its pid is shared by every conversation it runs
            break
        if os.path.exists(f):
            return open(f).read().strip()
        try:
            p = int(open(f"/proc/{p}/stat").read().rsplit(")", 1)[1].split()[1])
        except (OSError, ValueError, IndexError):
            break
    return f"host.{os.uname().nodename.split('.')[0]}.{os.environ.get('USER', 'user')}"


def publish(rk, obj, kind):
    body = json.dumps(obj).encode()
    ts = str(int(time.time()))
    r = api("POST", f"/exchanges/{VH}/agents/publish", {
        "routing_key": rk, "payload": body.decode(), "payload_encoding": "string",
        "properties": {"delivery_mode": 2, "content_type": "application/json", "timestamp": int(ts),
                       "headers": {"x-ts": ts, "x-sig": sign(ts, rk, body), "x-from": obj.get("from") or obj.get("by", ""),
                                   "x-kind": kind, "x-pattern": rk}}})
    if not r.get("routed"):
        sys.exit("bugs: the bug queue did not take it (is agents.bugs there? see ~/.config/rabbitmq/README.md)")


def browse():
    """Every signed record in agents.bugs, oldest first (read and put back: nothing is removed)."""
    out = []
    for m in api("POST", f"/queues/{VH}/agents.bugs/get", {"count": 100000, "ackmode": "ack_requeue_true", "encoding": "auto"}) or []:
        body = m["payload"].encode() if m.get("payload_encoding") == "string" else base64.b64decode(m["payload"])
        hd = (m.get("properties") or {}).get("headers") or {}
        if not hmac.compare_digest(sign(str(hd.get("x-ts", "")), m["routing_key"], body), str(hd.get("x-sig", ""))):
            continue
        try:
            out.append(json.loads(body))
        except ValueError:
            pass
    return sorted(out, key=lambda r: r.get("ts", 0))


def reports():
    """The reports, each with its status history folded in."""
    recs = browse()
    bugs = {r["id"]: dict(r, status="open", history=[]) for r in recs if r.get("type") == "bug"}
    for r in recs:
        if r.get("type") == "status" and r.get("id") in bugs:
            b = bugs[r["id"]]
            b["status"] = r["status"]
            b["history"].append({k: r.get(k) for k in ("ts", "status", "note", "by")})
    return list(bugs.values())


def pattern_re(p):
    parts = []
    for w in p.split("."):
        parts.append({"*": r"[^.]+", "#": r".*"}.get(w, re.escape(w)))
    return re.compile("^" + r"\.".join(parts) + "$")


def args_with_from(argv):
    frm = None
    if "--from" in argv:
        i = argv.index("--from")
        frm = argv[i + 1]
        del argv[i:i + 2]
    return argv, frm or me()


def cmd_file(argv):
    argv, frm = args_with_from(argv)
    if len(argv) < 2:
        sys.exit("bugs.sh file TARGET \"what is wrong\" [FILE...] [--from NAME]")
    target, text, paths = argv[0], argv[1], argv[2:]
    files = []
    for p in paths:
        with open(p, "rb") as f:
            files.append({"name": os.path.basename(p), "data": base64.b64encode(f.read()).decode()})
    bid = time.strftime("bug-%Y%m%d-%H%M%S-") + secrets.token_hex(2)
    publish(f"bugs.{target}", {"type": "bug", "id": bid, "ts": int(time.time()), "from": frm, "to": target, "text": text, "files": files}, "bug")
    first = text.strip().splitlines()[0] if text.strip() else "(no text)"
    note = (f"**Bug {bid}** filed against you by `{frm}`: {first[:200]}\n\n"
            f"{len(files)} file(s). Read it: `~/Scripts/bugs.sh show {bid}`; "
            f"set its status: `~/Scripts/bugs.sh status {bid} tracking|question|done \"note\"`")
    subprocess.run([os.path.join(D, "bin/pubsub_pub.sh"), target, note, "--from", frm], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    print(bid)


def cmd_list(argv):
    to = None
    status = None
    as_json = "--json" in argv
    if "--to" in argv:
        to = pattern_re(argv[argv.index("--to") + 1])
    if "--status" in argv:
        status = argv[argv.index("--status") + 1]
    rows = [b for b in reports() if (to is None or to.match(b["to"])) and (status == "all" or (b["status"] == status if status else b["status"] != "done"))]
    if as_json:
        print(json.dumps([{k: v for k, v in b.items() if k != "files"} | {"files": [f["name"] for f in b.get("files", [])]} for b in rows]))
        return
    for b in rows:
        first = b["text"].strip().splitlines()[0] if b["text"].strip() else ""
        print(f"{b['id']}  {b['status']:<8}  {b['to']}  from {b['from']}  {len(b.get('files', []))} file(s)  {first[:90]}")
    if not rows:
        print("no reports" + ("" if status == "all" else " open (--status all for every one)"))


def cmd_show(argv):
    if not argv:
        sys.exit("bugs.sh show ID")
    b = next((b for b in reports() if b["id"] == argv[0]), None)
    if not b:
        sys.exit(f"bugs: no report {argv[0]}")
    d = os.path.join(CACHE, "bugs", b["id"])
    os.makedirs(d, exist_ok=True)
    print(f"# {b['id']}  ({b['status']})\n\nto: {b['to']}\nfrom: {b['from']}\nfiled: {time.strftime('%Y-%m-%d %H:%M', time.localtime(b['ts']))}\n")
    print(b["text"])
    for f in b.get("files", []):
        p = os.path.join(d, re.sub(r"[^A-Za-z0-9._-]", "_", f["name"]))
        with open(p, "wb") as out:
            out.write(base64.b64decode(f["data"]))
        print(f"\nfile: {p}")
    for h in b["history"]:
        print(f"\n{time.strftime('%Y-%m-%d %H:%M', time.localtime(h['ts']))}  {h['status']}  by {h['by']}: {h.get('note') or ''}")


def cmd_status(argv):
    argv, frm = args_with_from(argv)
    if len(argv) < 2 or argv[1] not in STATUSES:
        sys.exit("bugs.sh status ID open|tracking|question|done [\"note\"] [--from NAME]")
    bid, st, note = argv[0], argv[1], " ".join(argv[2:])
    b = next((b for b in reports() if b["id"] == bid), None)
    if not b:
        sys.exit(f"bugs: no report {bid}")
    publish(f"bugs.status.{bid}", {"type": "status", "id": bid, "ts": int(time.time()), "status": st, "note": note, "by": frm}, "bug-status")
    if b["from"] != frm:
        msg = f"**Bug {bid}** is now *{st}* (by `{frm}`)" + (f": {note}" if note else "")
        subprocess.run([os.path.join(D, "bin/pubsub_pub.sh"), b["from"], msg, "--from", frm], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    print(f"{bid} {st}")


def main():
    argv = sys.argv[1:]
    cmds = {"file": cmd_file, "list": cmd_list, "show": cmd_show, "status": cmd_status}
    if not argv or argv[0] not in cmds:
        print(__doc__.split("\n\n")[0] if False else __doc__)
        sys.exit(2)
    cmds[argv[0]](argv[1:])


if __name__ == "__main__":
    main()
