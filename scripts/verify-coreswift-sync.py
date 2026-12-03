#!/usr/bin/env python3
"""Scratch-DB proof of the missedcallrespondr CoreSwift lead-sync switch (kanban t_4b20c221).

Port of FunnelSwift's per-workspace switch. This proves, on a SCRATCH copy of the live database and
against a STUB hub (never the real CoreSwift), that:

  1. PUT /api/v1/integrations/coreswift/sync with `enabled:true` and NO resolvable CoreSwift key is
     REFUSED with the plain "Connect CoreSwift first …" sentence.
  2. ON  — the switch is written, a real capture door (POST /api/v1/contacts) fires exactly one
     hub POST with `list_id` top level and the capture's own tag present, and the row reads `pushed`.
  3. OFF — the switch is turned off, a capture fires NO hub POST and the row's status stays NULL.
  4. 5xx — the stub answers 503, the row reads `failed` and the queue holds a `pending` row; the stub
     flips to 200 and the boot-time sweep (≤ ~150 s) re-posts it: row `pushed`, queue `sent`, exactly
     one contact delivered.

Self-contained (stdlib only), self-cleaning (drops the scratch DB, kills the app), exit non-zero on
any failure. Never prints a credential. Never writes to the LIVE database.
"""
import base64
import hashlib
import hmac
import http.server
import json
import os
import re
import socket
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request
import uuid

APP = "missedcallrespondr"
BIN = "/opt/swift/apps/missedcallrespondr/target/release/missedcallrespondr"
ENVFILE = "/etc/swift/env/missedcall.env"
PID = os.getpid()
PROBE_DB = f"cs_sync_probe_{APP}_{PID}"

FAILED = []
SCRATCH = os.path.join(os.environ.get("TMPDIR", "/tmp"), f"verify-coreswift-sync-{PID}")
os.makedirs(SCRATCH, exist_ok=True)


def log(msg):
    print(msg, flush=True)


def check(name, ok, detail=""):
    print(("PASS " if ok else "FAIL ") + name + ((" -- " + detail) if detail else ""), flush=True)
    if not ok:
        FAILED.append(name)


# ── env / db plumbing ────────────────────────────────────────────────────────────────────────────

def load_env():
    env = {}
    with open(ENVFILE) as fh:
        for line in fh:
            line = line.strip()
            if not line or line.startswith("#") or "=" not in line:
                continue
            k, v = line.split("=", 1)
            env[k] = v.strip().strip('"').strip("'")
    return env


ENV = load_env()
JWT_SECRET = ENV["JWT_SECRET"]
ENC_SECRET = ENV["PROVIDER_KEY_ENC_SECRET"]
LIVE_DSN = ENV["DATABASE_URL"]


def dsn_for(db):
    # postgres://user:pw@host:port/db  →  swap the trailing database name
    return re.sub(r"/[^/]*$", "/" + db, LIVE_DSN)


# A probe must either finish or die (kanban t_6f595eae): on 2026-12-03 an unbounded
# `DROP DATABASE` waited on a held lock for 4 days 11 h and pinned the box's load at 19.6.
# Server-side ceilings fail a lock wait fast; the subprocess timeout caps the client itself.
PGOPTIONS = "-c lock_timeout=15s -c statement_timeout=600s"
PG_CLIENTS = ("psql", "createdb", "dropdb")


def run(cmd, stdin=None, timeout=900):
    env = dict(os.environ)
    if cmd and os.path.basename(cmd[0]) in PG_CLIENTS:
        env["PGOPTIONS"] = PGOPTIONS
    return subprocess.run(cmd, input=stdin, capture_output=True, text=True,
                          timeout=timeout, env=env)


def psql(db, sql):
    r = run(["psql", dsn_for(db), "-tA", "-v", "ON_ERROR_STOP=1", "-c", sql])
    if r.returncode != 0:
        raise SystemExit(f"SQL failed on {db}: {r.stderr.strip()[:500]}\n-- {sql[:200]}")
    return [ln.split("|") for ln in r.stdout.splitlines() if ln.strip()]


def scalar(db, sql):
    rows = psql(db, sql)
    return rows[0][0] if rows else None


def free_port():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    p = s.getsockname()[1]
    s.close()
    return p


# ── stub hub ────────────────────────────────────────────────────────────────────────────────────

class StubHub(http.server.BaseHTTPRequestHandler):
    bodies = []          # list of recorded POST bodies (dict)
    mode = "200"         # "200" or "503"

    def do_POST(self):
        if self.path == "/api/external/contacts":
            length = int(self.headers.get("Content-Length", 0))
            raw = self.rfile.read(length) if length else b"{}"
            try:
                body = json.loads(raw.decode())
            except json.JSONDecodeError:
                body = {"_raw": raw.decode(errors="replace")}
            StubHub.bodies.append(body)
            if StubHub.mode == "503":
                self.send_response(503)
                self.send_header("Content-Type", "application/json")
                self.end_headers()
                self.wfile.write(json.dumps({"error": "stub hub down"}).encode())
                return
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            self.wfile.write(json.dumps({"status": "ok", "id": str(uuid.uuid4())}).encode())
            return
        self.send_response(404)
        self.end_headers()

    def log_message(self, *a):
        pass


def start_stub():
    port = free_port()
    srv = http.server.ThreadingHTTPServer(("127.0.0.1", port), StubHub)
    th = threading.Thread(target=srv.serve_forever, daemon=True)
    th.start()
    return srv, port, th


# ── JWT ─────────────────────────────────────────────────────────────────────────────────────────

def b64url(data):
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode()


def make_jwt(sub, aid, email, role="account_owner"):
    now = int(time.time())
    header = {"alg": "HS256", "typ": "JWT"}
    payload = {"sub": sub, "email": email, "aid": aid, "role": role,
               "exp": now + 3600, "iat": now}
    enc = lambda d: b64url(json.dumps(d, separators=(",", ":")).encode())
    signing_input = enc(header) + "." + enc(payload)
    sig = hmac.new(JWT_SECRET.encode(), signing_input.encode(), hashlib.sha256).digest()
    return signing_input + "." + b64url(sig)


# ── HTTP ────────────────────────────────────────────────────────────────────────────────────────

def api_call(method, base, path, body=None, token=None):
    url = base + path
    data = None if body is None else json.dumps(body).encode()
    req = urllib.request.Request(url, data=data, method=method)
    req.add_header("Content-Type", "application/json")
    if token:
        req.add_header("Authorization", "Bearer " + token)
    try:
        with urllib.request.urlopen(req, timeout=30) as r:
            raw = r.read().decode(errors="replace")
            try:
                return r.status, (json.loads(raw) if raw else {})
            except json.JSONDecodeError:
                return r.status, raw
    except urllib.error.HTTPError as e:
        raw = e.read().decode(errors="replace")
        try:
            return e.code, (json.loads(raw) if raw else {})
        except json.JSONDecodeError:
            return e.code, raw
    except urllib.error.URLError as e:
        raise SystemExit(f"cannot reach {url}: {e}")


def wait_for(func, timeout, interval=2.0, desc=""):
    deadline = time.time() + timeout
    while time.time() < deadline:
        v = func()
        if v:
            return v
        time.sleep(interval)
    return None


# ── main flow ───────────────────────────────────────────────────────────────────────────────────

def main():
    app_port = free_port()
    stub_url_base = None

    log(f"scratch dir {SCRATCH}  probe db {PROBE_DB}  app port {app_port}")

    # 1. build the scratch DB from live (never write to live)
    log("creating scratch database from the live dump…")
    r = run(["psql", dsn_for("postgres"), "-tA", "-v", "ON_ERROR_STOP=1",
             "-c", f'DROP DATABASE IF EXISTS "{PROBE_DB}" WITH (FORCE)'])
    if r.returncode != 0:
        raise SystemExit(f"dropdb pre-check failed: {r.stderr.strip()[:400]}")
    r = run(["psql", dsn_for("postgres"), "-tA", "-v", "ON_ERROR_STOP=1",
             "-c", f'CREATE DATABASE "{PROBE_DB}"'])
    if r.returncode != 0:
        raise SystemExit(f"createdb failed: {r.stderr.strip()[:400]}")
    dump = run(["pg_dump", LIVE_DSN])
    if dump.returncode != 0:
        raise SystemExit(f"pg_dump failed: {dump.stderr.strip()[:400]}")
    r = run(["psql", dsn_for(PROBE_DB), "-v", "ON_ERROR_STOP=1", "-q"], stdin=dump.stdout)
    if r.returncode != 0:
        raise SystemExit(f"restore into probe failed: {r.stderr.strip()[:400]}")

    # 2. pick a real (user, tenant) pair from the copy and mint a session token
    row = psql(PROBE_DB,
               "SELECT u.id, u.tenant_id, u.email FROM users u JOIN tenants t ON t.id = u.tenant_id "
               "ORDER BY u.created_at LIMIT 1")
    if not row:
        raise SystemExit("no user/tenant pair in the probe database")
    sub_id, aid, email = row[0]
    token = make_jwt(sub_id, aid, email)
    log(f"probe tenant {aid}  user {sub_id}")

    # 3. start the stub hub, boot the freshly built binary on the scratch DB + scratch port
    stub, stub_port, _stub_thread = start_stub()
    stub_url_base = f"http://127.0.0.1:{stub_port}"
    log(f"stub hub on {stub_url_base}")

    app_env = dict(ENV)
    app_env.update({
        "DATABASE_URL": dsn_for(PROBE_DB),
        "PORT": str(app_port),
        "HOST": "127.0.0.1",
        "CORESWIFT_URL": stub_url_base,
        "MCP_AUDIT_PATH": os.path.join(SCRATCH, "mcp-audit.log"),
        "EMAIL_SENDING_PAUSED": "1",
    })
    app_log = open(os.path.join(SCRATCH, "app.log"), "w")
    app_proc = subprocess.Popen(["stdbuf", "-oL", "-eL", BIN], env=app_env, stdout=app_log, stderr=subprocess.STDOUT)
    base = f"http://127.0.0.1:{app_port}"

    # wait for the app to serve (migrations run on the probe DB at boot)
    def serving():
        try:
            with urllib.request.urlopen(base + "/api/v1/health", timeout=3) as r:
                return r.status == 200
        except Exception:
            return False

    if not wait_for(serving, 60, desc="app boot"):
        app_log.close()
        raise SystemExit("app did not serve in 60s — see " + os.path.join(SCRATCH, "app.log"))

    try:
        # ── scenario 0: no-credential refusal (writer validates before any key exists) ──────────
        code, body = api_call("PUT", base, "/api/v1/integrations/coreswift/sync",
                          {"enabled": True, "list_id": str(uuid.uuid4()), "tags": []}, token=token)
        refusal_ok = (code == 400 and isinstance(body, dict)
                      and body.get("error", "").startswith("Connect CoreSwift first:"))
        check("no-credential refusal (enabled:true with no key)",
              refusal_ok, f"HTTP {code}: {body.get('error', '') if isinstance(body, dict) else body}")

        # also prove the writer refuses a non-object / bad list id / bad tags shape
        code, _ = api_call("PUT", base, "/api/v1/integrations/coreswift/sync", "not-an-object", token=token)
        check("writer rejects non-object", code == 400, f"HTTP {code}")
        code, _ = api_call("PUT", base, "/api/v1/integrations/coreswift/sync",
                       {"enabled": True, "list_id": "not-a-uuid", "tags": []}, token=token)
        check("writer rejects non-UUID list_id", code == 400, f"HTTP {code}")
        code, _ = api_call("PUT", base, "/api/v1/integrations/coreswift/sync",
                       {"enabled": True, "list_id": str(uuid.uuid4()), "tags": "nope"}, token=token)
        check("writer rejects non-array tags", code == 400, f"HTTP {code}")

        # ── seed the probe tenant's CoreSwift key (encrypted at rest) pointed at the stub ────────
        plain_key = f"probe-key-{PID}"
        b64 = scalar(PROBE_DB,
                     f"SELECT replace(encode(pgp_sym_encrypt('{plain_key}', '{ENC_SECRET}', "
                     f"'cipher-algo=aes256, compress-algo=0, s2k-mode=3'), 'base64'), chr(10), '')")
        enc_key = "enc:v1:" + b64
        psql(PROBE_DB,
             "INSERT INTO provider_keys (id, tenant_id, provider, api_key, base_url, is_active, scope, created_at, updated_at) "
             f"VALUES (gen_random_uuid(), '{aid}', 'coreswift', '{enc_key}', '{stub_url_base}', true, 'tenant', now(), now()) "
             "ON CONFLICT (tenant_id, provider) DO UPDATE SET api_key = EXCLUDED.api_key, base_url = EXCLUDED.base_url, is_active = true")

        list_uuid = str(uuid.uuid4())
        product_tag = "MissedCall Prospect"

        # ── scenario 1: ON ───────────────────────────────────────────────────────────────────────
        before = len(StubHub.bodies)
        code, body = api_call("PUT", base, "/api/v1/integrations/coreswift/sync",
                          {"enabled": True, "list_id": list_uuid, "tags": []}, token=token)
        check("switch ON written", code == 200 and body.get("sync", {}).get("enabled") is True,
              f"HTTP {code}")
        code, _ = api_call("GET", base, "/api/v1/integrations/coreswift/status", token=token)
        # status is fetched separately below for the sync object assertion
        status_code, status_body = api_call("GET", base, "/api/v1/integrations/coreswift/status", token=token)
        check("status surfaces sync.enabled",
              status_code == 200 and status_body.get("sync", {}).get("enabled") is True,
              f"HTTP {status_code} sync={status_body.get('sync')}")

        on_email = f"probe-{PID}-on@swiftsoftware.com"
        code, contact = api_call("POST", base, "/api/v1/contacts",
                             {"name": "Probe On", "phone": "+15550001111",
                              "email": on_email, "tags": [product_tag]}, token=token)
        contact_id = contact.get("id") if isinstance(contact, dict) else None
        check("capture door answered 200 (ON)", code == 200 and contact_id, f"HTTP {code}")

        def pushed():
            return scalar(PROBE_DB,
                          f"SELECT coreswift_sync_status FROM contacts WHERE id = '{contact_id}'") == "pushed"

        check("row recorded pushed (ON)", bool(wait_for(pushed, 30)), f"contact {contact_id}")

        # assert the hub body shape
        delivered = StubHub.bodies[before:] if len(StubHub.bodies) >= before else []
        check("exactly one hub POST (ON)", len(delivered) == 1, f"got {len(delivered)}")
        if delivered:
            b = delivered[0]
            check("list_id is top level", b.get("list_id") == list_uuid, f"list_id={b.get('list_id')}")
            tags = b.get("tags") or []
            check("capture's own tag rides through verbatim", product_tag in tags, f"tags={tags}")
            check("source_app is missedcallrespondr", b.get("source_app") == "missedcallrespondr",
                  f"source_app={b.get('source_app')}")

        # ── scenario 2: OFF ──────────────────────────────────────────────────────────────────────
        before = len(StubHub.bodies)
        code, body = api_call("PUT", base, "/api/v1/integrations/coreswift/sync",
                          {"enabled": False, "list_id": list_uuid, "tags": []}, token=token)
        check("switch OFF written", code == 200 and body.get("sync", {}).get("enabled") is False,
              f"HTTP {code}")
        off_email = f"probe-{PID}-off@swiftsoftware.com"
        code, contact = api_call("POST", base, "/api/v1/contacts",
                             {"name": "Probe Off", "phone": "+15550002222",
                              "email": off_email, "tags": [product_tag]}, token=token)
        off_id = contact.get("id") if isinstance(contact, dict) else None
        check("capture door answered 200 (OFF)", code == 200 and off_id, f"HTTP {code}")
        time.sleep(3)  # let any (should-be-none) spawned push settle
        delivered = StubHub.bodies[before:]
        st = scalar(PROBE_DB, f"SELECT coreswift_sync_status FROM contacts WHERE id = '{off_id}'")
        check("NO hub POST (OFF)", len(delivered) == 0, f"got {len(delivered)}")
        check("row status NULL (OFF)", st is None, f"status={st}")

        # ── scenario 3: 5xx then retry ───────────────────────────────────────────────────────────
        code, _ = api_call("PUT", base, "/api/v1/integrations/coreswift/sync",
                       {"enabled": True, "list_id": list_uuid, "tags": []}, token=token)
        StubHub.mode = "503"
        before = len(StubHub.bodies)
        retry_email = f"probe-{PID}-retry@swiftsoftware.com"
        code, contact = api_call("POST", base, "/api/v1/contacts",
                             {"name": "Probe Retry", "phone": "+15550003333",
                              "email": retry_email, "tags": [product_tag]}, token=token)
        retry_id = contact.get("id") if isinstance(contact, dict) else None
        check("capture door answered 200 (5xx arm)", code == 200 and retry_id, f"HTTP {code}")

        def failed():
            return scalar(PROBE_DB,
                          f"SELECT coreswift_sync_status FROM contacts WHERE id = '{retry_id}'") == "failed"

        check("row recorded failed (503)", bool(wait_for(failed, 30)), f"contact {retry_id}")

        queued = scalar(PROBE_DB,
                        f"SELECT status FROM coreswift_push_queue WHERE lead_id = '{retry_id}' "
                        "ORDER BY created_at DESC LIMIT 1")
        check("queue row pending (503)", queued == "pending", f"queue status={queued}")

        # flip the stub healthy and wait for the sweep (60 s ticker; first due retry ≤ ~120 s)
        StubHub.mode = "200"
        before_retry = len(StubHub.bodies)
        t0 = time.time()

        def sent():
            return scalar(PROBE_DB,
                          f"SELECT status FROM coreswift_push_queue WHERE lead_id = '{retry_id}' "
                          "ORDER BY created_at DESC LIMIT 1") == "sent"

        check("sweep re-posts and marks queue sent", bool(wait_for(sent, 200)), f"waited {time.time()-t0:.0f}s")

        def repushed():
            return scalar(PROBE_DB,
                          f"SELECT coreswift_sync_status FROM contacts WHERE id = '{retry_id}'") == "pushed"

        check("row corrected to pushed (retry)", bool(wait_for(repushed, 30)), f"contact {retry_id}")

        retry_deliveries = [b for b in StubHub.bodies[before_retry:] if b.get("email") == retry_email]
        check("exactly one contact delivered (retry)", len(retry_deliveries) == 1,
              f"got {len(retry_deliveries)}")
        if retry_deliveries:
            check("retried body carries list_id", retry_deliveries[0].get("list_id") == list_uuid,
                  f"list_id={retry_deliveries[0].get('list_id')}")

        # ── scenario 4: Zapier-style field mapping (kanban t_25b9a7b8) ──────────────────────────
        # A custom-field answer must land on a CoreSwift field the workspace named, and a rule that
        # targets a column the capture already filled must NOT overwrite it.
        sync_url = "/api/v1/integrations/coreswift/sync"
        want_mapping = [
            {"from": "field:company_size", "to": "Employee Count"},
            {"from": "field:company_size", "to": "company"},
        ]
        code, body = api_call("PUT", base, sync_url, {
            "enabled": True, "list_id": list_uuid, "tags": [],
            "mapping": [
                {"from": "field:company_size", "to": "Employee Count"},
                {"from": "field:company_size", "to": "company"},
                {"from": "nonsense", "to": "Dropped"},                    # unknown source -> dropped
                {"from": "field:company_size", "to": "Employee Count"},   # duplicate -> collapsed
            ],
        }, token=token)
        got = (body.get("sync", {}).get("mapping") if isinstance(body, dict) else None)
        check("mapping saved: unknown source dropped, duplicate collapsed",
              code == 200 and got == want_mapping, f"HTTP {code} mapping={got}")

        code, sb = api_call("GET", base, "/api/v1/integrations/coreswift/status", token=token)
        sb_sync = (sb.get("sync") or {}) if isinstance(sb, dict) else {}
        check("status surfaces sync.mapping",
              code == 200 and sb_sync.get("mapping") == want_mapping,
              f"HTTP {code} mapping={sb_sync.get('mapping')}")

        code, _ = api_call("PUT", base, sync_url, {"enabled": True, "list_id": list_uuid, "tags": []},
                           token=token)
        code, sb = api_call("GET", base, "/api/v1/integrations/coreswift/status", token=token)
        sb_sync = (sb.get("sync") or {}) if isinstance(sb, dict) else {}
        check("a PUT that omits mapping does not wipe it",
              sb_sync.get("mapping") == want_mapping,
              f"mapping={sb_sync.get('mapping')}")

        code, _ = api_call("PUT", base, sync_url, {
            "enabled": True, "list_id": list_uuid, "tags": [], "mapping": "nope"}, token=token)
        check("writer rejects a non-list mapping", code == 400, f"HTTP {code}")

        map_email = f"probe-{PID}-map@swiftsoftware.com"
        code, contact = api_call("POST", base, "/api/v1/contacts",
                                 {"name": "Probe Map", "phone": "+155****4444",
                                  "email": map_email, "company": "Acme Captured",
                                  "tags": [product_tag]}, token=token)
        map_id = contact.get("id") if isinstance(contact, dict) else None
        check("mapping contact created", code == 200 and map_id, f"HTTP {code}")

        code, fld = api_call("POST", base, "/api/v1/contacts/custom-fields",
                             {"field_name": "company_size", "field_type": "text"}, token=token)
        field_id = fld.get("id") if isinstance(fld, dict) else None
        check("custom field company_size defined", code == 200 and field_id, f"HTTP {code}")

        before_map = len(StubHub.bodies)
        code, _ = api_call("PUT", base, f"/api/v1/contacts/{map_id}/fields/{field_id}",
                           {"value": "999"}, token=token)
        check("custom-field answer saved", code == 200, f"HTTP {code}")

        def mapped():
            hits = [b for b in StubHub.bodies[before_map:]
                    if b.get("email") == map_email
                    and (b.get("fields") or {}).get("Employee Count")]
            return hits or None

        hits = wait_for(mapped, 40)
        check("field answer reached the hub as the mapped field", bool(hits),
              f"delivered={len(StubHub.bodies[before_map:])}")
        if hits:
            b = hits[-1]
            check("mapped value is 999",
                  str((b.get("fields") or {}).get("Employee Count")) == "999",
                  f"fields={b.get('fields')}")
            check("column rule did NOT overwrite the capture's company",
                  b.get("company") == "Acme Captured", f"company={b.get('company')}")

        # the manual door feeds the same mapping with caller-supplied `fields`
        manual_email = f"probe-{PID}-map-manual@swiftsoftware.com"
        code, body = api_call("POST", base, "/api/v1/integrations/coreswift/push",
                              {"name": "Probe Map Manual", "email": manual_email,
                               "company": "Kept Co", "fields": {"company_size": "777"}},
                              token=token)
        manual = [b for b in StubHub.bodies
                  if b.get("email") == manual_email and (b.get("fields") or {}).get("Employee Count")]
        check("manual push maps caller-supplied fields",
              code == 200 and bool(manual) and str((manual[-1].get("fields") or {}).get("Employee Count")) == "777",
              f"HTTP {code} fields={(manual[-1].get('fields') if manual else None)}")
        if manual:
            check("manual push keeps the caller's company",
                  manual[-1].get("company") == "Kept Co", f"company={manual[-1].get('company')}")
    finally:
        log("teardown: stopping app + stub, dropping scratch DB")
        app_proc.terminate()
        try:
            app_proc.wait(timeout=15)
        except subprocess.TimeoutExpired:
            app_proc.kill()
        app_log.close()
        stub.shutdown()
        run(["psql", dsn_for("postgres"), "-tA", "-v", "ON_ERROR_STOP=1",
             "-c", f'DROP DATABASE IF EXISTS "{PROBE_DB}" WITH (FORCE)'])

    print()
    if FAILED:
        print(f"RESULT: FAIL ({len(FAILED)} failing check(s)): {FAILED}")
        sys.exit(1)
    print("RESULT: PASS — ON / OFF / 5xx-retry all proved on the scratch DB + stub hub")


if __name__ == "__main__":
    main()
