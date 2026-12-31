#!/usr/bin/env python3
"""Acceptance for the inbound-text keyword filter + user-editable defaults (kanban t_87fed105).

WHAT IT PROVES — on a COPY of the live database, the DEPLOYED image (missedcallrespondr:latest),
a STUB Telnyx endpoint and signed message.received webhooks; the LIVE container and database are
untouched and nothing is sent to a real phone:

  1. A workspace session sets a keyword filter and placeholder defaults on its own inbound-text
     campaign through the real API, and reads them back (PUT then GET).
  2. Validation refuses a STOP word, an empty keyword and a too-long keyword as campaign keywords.
  3. A first text that does NOT match the keywords does not start the campaign (no run row).
  4. A first text that matches ("  Guide! " -> keyword "GUIDE") starts a run; a phrase keyword
     ("price list") starts a run too.
  5. STOP still goes to consent first: no run, a suppression row and a consent record.
  6. Master templates stay admin-only: the workspace token gets 401 on
     /respondr/admin/campaign-templates, a platform-admin token gets 200.
  7. The campaign text uses the campaign's own placeholder default ({service}).

Usage: python3 scripts/verify-keyword-filter-acceptance.py [--keep]
Exit 0 only if every check passes.
"""

import base64
import hmac
import hashlib
import json
import os
import re
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

from cryptography.hazmat.primitives import serialization
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey

LIVE_CONTAINER = "missedcallrespondr"
IMAGE = "missedcallrespondr:latest"
GOOD_SID = "AC" + "0123456789abcdef" * 2
GOOD_TOKEN = "probe-auth-token-0123456789"
TELNYX_API_KEY = "probe-telnyx-api-key"
STUB_PORT = 8981
APP_PORT = 8982

# Reserved shapes only — no real subscriber is ever dialled or texted.
CALLER_NO_MATCH = "+1" + "5550101201"
CALLER_KEYWORD = "+1" + "5550101202"
CALLER_PHRASE = "+1" + "5550101203"
CALLER_STOP = "+1" + "5550101204"
WORKSPACE_EMAIL = "swiftimpactsolutions@gmail.com"
ADMIN_EMAIL = "swiftsoftware143@yahoo.com"

checks = []


def check(name, ok, detail=None):
    checks.append((name, bool(ok), detail))
    print(("PASS  " if ok else "FAIL  ") + name + ((" -- " + str(detail)) if detail else ""))
    return bool(ok)


def run(cmd, **kw):
    return subprocess.run(cmd, shell=isinstance(cmd, str), capture_output=True, text=True, **kw)


def docker_env(container):
    out = run(["docker", "inspect", "-f", "{{range .Config.Env}}{{println .}}{{end}}", container])
    if out.returncode != 0:
        raise SystemExit("cannot read the container env: " + out.stderr)
    return [line for line in out.stdout.splitlines() if line.strip()]


def psql(url, sql, tuple_only=True):
    args = ["psql", url, "-v", "ON_ERROR_STOP=1"] + (["-tAc", sql] if tuple_only else ["-c", sql])
    out = run(args)
    if out.returncode != 0:
        raise RuntimeError(f"psql failed: {out.stderr.strip()}\nSQL: {sql[:200]}")
    return out.stdout.strip()


def http(method, url, body=None, headers=None, timeout=25):
    data = None
    hdrs = dict(headers or {})
    if body is not None:
        data = json.dumps(body).encode()
        hdrs.setdefault("Content-Type", "application/json")
    req = urllib.request.Request(url, data=data, headers=hdrs, method=method)
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            return resp.status, resp.read().decode("utf-8", "replace")
    except urllib.error.HTTPError as e:
        return e.code, e.read().decode("utf-8", "replace")
    except (urllib.error.URLError, ConnectionError, OSError):
        return 0, ""


def jbody(text):
    try:
        return json.loads(text)
    except Exception:
        return {}


def b64url(raw):
    return base64.urlsafe_b64encode(raw).rstrip(b"=").decode()


def mint_jwt(secret, sub, email, aid, role):
    now = int(time.time())
    header = b64url(json.dumps({"alg": "HS256", "typ": "JWT"}, separators=(",", ":")).encode())
    claims = b64url(
        json.dumps(
            {
                "sub": sub,
                "email": email,
                "aid": aid,
                "role": role,
                "pwd_minted": False,
                "exp": now + 3600,
                "iat": now,
                "wsid": None,
                "via_api_key": False,
            },
            separators=(",", ":"),
        ).encode()
    )
    sig = b64url(hmac.new(secret.encode(), f"{header}.{claims}".encode(), hashlib.sha256).digest())
    return f"{header}.{claims}.{sig}"


class Stub:
    def __init__(self):
        self.telnyx = []
        self.lock = threading.Lock()


STUB = Stub()


class StubHandler(BaseHTTPRequestHandler):
    def log_message(self, *a, **kw):
        pass

    def _send(self, code, payload):
        raw = json.dumps(payload).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def do_POST(self):
        path = self.path.split("?")[0]
        length = int(self.headers.get("Content-Length") or 0)
        raw = self.rfile.read(length).decode("utf-8", "replace") if length else ""
        if path == "/v2/messages":
            form = json.loads(raw or "{}")
            with STUB.lock:
                STUB.telnyx.append(form)
                n = len(STUB.telnyx)
            return self._send(200, {"data": {"id": f"msg_probe_{n}", "to": [{"status": "queued"}]}})
        return self._send(404, {"message": "not found"})


def telnyx_signed(key, body: bytes):
    ts = str(int(time.time()))
    sig = base64.b64encode(key.sign(ts.encode() + b"|" + body)).decode()
    return {
        "Content-Type": "application/json",
        "telnyx-signature-ed25519": sig,
        "telnyx-timestamp": ts,
    }


def post_raw(url, raw, headers):
    req = urllib.request.Request(url, data=raw, headers=headers, method="POST")
    try:
        with urllib.request.urlopen(req, timeout=25) as resp:
            return resp.status, resp.read().decode("utf-8", "replace")
    except urllib.error.HTTPError as e:
        return e.code, e.read().decode("utf-8", "replace")
    except (urllib.error.URLError, ConnectionError, OSError):
        return 0, ""


def inbound(key, app_url, to_number, from_number, text):
    event = {
        "data": {
            "event_type": "message.received",
            "payload": {
                "to": [{"phone_number": to_number}],
                "from": {"phone_number": from_number},
                "text": text,
            },
        }
    }
    body = json.dumps(event).encode()
    return post_raw(f"{app_url}/api/v1/telnyx/webhook", body, telnyx_signed(key, body))


def main():
    keep = "--keep" in sys.argv
    stamp = time.strftime("%Y%m%d%H%M%S")
    probe_db = f"probe_kw_{stamp}"
    probe_container = f"probe_kw_{stamp}"

    env = docker_env(LIVE_CONTAINER)
    live_url = next((e.split("=", 1)[1] for e in env if e.startswith("DATABASE_URL=")), "")
    jwt_secret = next((e.split("=", 1)[1] for e in env if e.startswith("JWT_SECRET=")), "")
    if not live_url or not jwt_secret:
        raise SystemExit("the live container is missing DATABASE_URL or JWT_SECRET")
    # The container's DATABASE_URL is the restricted app role (no CREATEDB); the migration URL in
    # the env file is the owner role, used only to create/copy/drop the probe database.
    owner = ""
    if os.path.exists("/etc/swift/env/missedcall.env"):
        for line in open("/etc/swift/env/missedcall.env"):
            if line.startswith("MIGRATION_DATABASE_URL="):
                owner = line.split("=", 1)[1].strip()
    m = re.match(r"(postgres://[^/]+)/([^?]+)", owner or live_url)
    base_url, live_db = m.group(1), m.group(2)
    live_url = owner or live_url
    probe_owner_url = f"{base_url}/{probe_db}"
    # The app's request role must stay the restricted role (its tenant-isolation gate refuses a
    # superuser / table owner), so the probe container connects as the container's own role.
    probe_url = re.sub(r"/[^/?]+(\?|$)", f"/{probe_db}\\1", next(e.split("=", 1)[1] for e in env if e.startswith("DATABASE_URL=")))
    print(f"live db: {live_db}   probe db: {probe_db}")

    psql(live_url, f'CREATE DATABASE "{probe_db}"', tuple_only=False)
    dump = run(["bash", "-lc", f'pg_dump "{live_url}" | psql -q "{probe_owner_url}"'])
    if dump.returncode != 0:
        raise SystemExit("copy failed: " + dump.stderr[-800:])

    row = psql(probe_owner_url, f"SELECT id, tenant_id, role FROM users WHERE lower(email)='{WORKSPACE_EMAIL}'")
    user_id, tenant_id, role = row.split("|")
    row = psql(probe_owner_url, f"SELECT id, tenant_id FROM users WHERE lower(email)='{ADMIN_EMAIL}'")
    admin_id, _admin_tid = row.split("|")
    sending_number = psql(probe_owner_url, f"SELECT sending_number FROM respondr_tenants WHERE id='{tenant_id}'")
    if not sending_number:
        raise SystemExit("the probe tenant has no sending number")
    print(f"workspace tenant {tenant_id} ({role}) number {sending_number[:5]}...{sending_number[-4:]}")

    # Provider stub credentials and credits — probe copy only.
    psql(probe_owner_url, "DELETE FROM twilio_config", tuple_only=False)
    psql(probe_owner_url, f"UPDATE tenant_plans SET credit_balance = 100 WHERE tenant_id = '{tenant_id}'", tuple_only=False)
    psql(probe_owner_url, "DELETE FROM tenant_settings WHERE key = 'coreswift_sync'", tuple_only=False)
    psql(probe_owner_url, "DELETE FROM coreswift_push_queue", tuple_only=False)

    telnyx_key = Ed25519PrivateKey.generate()
    telnyx_public_b64 = base64.b64encode(
        telnyx_key.public_key().public_bytes(
            encoding=serialization.Encoding.Raw, format=serialization.PublicFormat.Raw
        )
    ).decode()

    stub = ThreadingHTTPServer(("127.0.0.1", STUB_PORT), StubHandler)
    threading.Thread(target=stub.serve_forever, daemon=True).start()

    env_file = f"/tmp/probe_kw_{stamp}.env"
    fd = os.open(env_file, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, "w") as fh:
        for line in env:
            if line.startswith((
                "DATABASE_URL=", "MIGRATION_DATABASE_URL=", "PORT=", "TWILIO_API_BASE=", "TELNYX_API_BASE=", "TELNYX_PUBLIC_KEY=",
            )):
                continue
            fh.write(line + "\n")

    run(["docker", "rm", "-f", probe_container])
    started = run([
        "docker", "run", "-d", "--name", probe_container, "--network", "host",
        "--env-file", env_file,
        "-e", f"DATABASE_URL={probe_url}",
        "-e", f"MIGRATION_DATABASE_URL={probe_owner_url}",
        "-e", f"PORT={APP_PORT}",
        "-e", f"TELNYX_API_BASE=http://127.0.0.1:{STUB_PORT}",
        "-e", f"TWILIO_API_BASE=http://127.0.0.1:{STUB_PORT}",
        "-e", f"TELNYX_PUBLIC_KEY={telnyx_public_b64}",
        "-e", "EMAIL_SENDING_PAUSED=1",
        "-e", "RESPONDR_USE_ENABLED=1",
        IMAGE,
    ])
    if started.returncode != 0:
        raise SystemExit("probe container did not start: " + started.stderr)
    app_url = f"http://127.0.0.1:{APP_PORT}"

    try:
        ready = False
        for _ in range(60):
            st, _b = http("GET", f"{app_url}/api/v1/health")
            if st == 200:
                ready = True
                break
            time.sleep(1)
        if not ready:
            logs = run(["docker", "logs", "--tail", "30", probe_container]).stdout
            raise SystemExit("probe app never became healthy\n" + logs)

        ws_token = mint_jwt(jwt_secret, user_id, WORKSPACE_EMAIL, tenant_id, role)
        admin_token = mint_jwt(jwt_secret, admin_id, ADMIN_EMAIL, _admin_tid, "super_admin")
        ws_h = {"Authorization": f"Bearer {ws_token}"}
        adm_h = {"Authorization": f"Bearer {admin_token}"}
        base = f"{app_url}/respondr/app/tenants/{tenant_id}"

        # 1. workspace reads the library, starts an inbound-text campaign from the template
        st, lib = http("GET", f"{base}/library", headers=ws_h)
        libj = jbody(lib)
        templates = libj if isinstance(libj, list) else libj.get("templates", [])
        tpl = next((t for t in templates if t.get("id") == "inbound-text"), None)
        check("workspace session reads the template library (200, inbound-text present)", st == 200 and "inbound-text" in lib, st)
        st, created = http("POST", f"{base}/campaigns", body={"template_id": "inbound-text", "name": "Keyword probe"}, headers=ws_h)
        cj = jbody(created)
        campaign = cj if isinstance(cj, dict) and "id" in cj else cj.get("campaign", {})
        cid = campaign.get("id")
        check("workspace starts an inbound-text campaign from the template", st == 200 and bool(cid), st)
        flow = campaign.get("flow", {})

        # 2. keyword filter + defaults saved by the workspace session, read back
        flow["trigger_keywords"] = ["GUIDE", "price list"]
        st, saved = http("PUT", f"{base}/campaigns/{cid}", body={"flow": flow, "vars": {"service": "water heater repair"}}, headers=ws_h)
        check("PUT keyword filter + placeholder default (200)", st == 200, st)
        st, got = http("GET", f"{base}/campaigns/{cid}", headers=ws_h)
        gc = jbody(got).get("campaign", {})
        check("GET reads the keywords back", gc.get("flow", {}).get("trigger_keywords") == ["GUIDE", "price list"], gc.get("flow", {}).get("trigger_keywords"))
        check("GET reads the placeholder default back", gc.get("vars", {}).get("service") == "water heater repair", gc.get("vars"))

        # 3. validation refusals
        for label, kws in (("STOP word", ["stop"]), ("empty keyword", [""]), ("too-long keyword", ["x" * 41])):
            bad_flow = json.loads(json.dumps(flow))
            bad_flow["trigger_keywords"] = kws
            st, body = http("PUT", f"{base}/campaigns/{cid}", body={"flow": bad_flow}, headers=ws_h)
            check(f"validation refuses a {label} (400/422)", st in (400, 422), f"{st} {body[:120]}")

        # restore the good filter, go live, bind the number
        http("PUT", f"{base}/campaigns/{cid}", body={"flow": flow, "vars": {"service": "water heater repair"}}, headers=ws_h)
        st, _b = http("PUT", f"{base}/campaigns/{cid}/status", body={"status": "live"}, headers=ws_h)
        check("campaign goes live", st == 200, st)
        st, planb = http(
            "PUT",
            f"{base}/numbers/{urllib.parse.quote(sending_number)}/plan",
            body={"slots": [], "default_target": {"type": "campaign", "campaign_id": cid}},
            headers=ws_h,
        )
        check("number plan binds the campaign as the default", st == 200, f"{st} {planb[:120]}")

        # 4. signed inbound texts
        def tail7(phone):
            return phone[-7:]

        def runs(phone):
            return int(psql(probe_owner_url, f"SELECT count(*) FROM respondr_campaign_runs WHERE tenant_id='{tenant_id}' AND phone LIKE '%{tail7(phone)}'") or 0)

        st, _b = inbound(telnyx_key, app_url, sending_number, CALLER_NO_MATCH, "hello there, just checking")
        time.sleep(3)
        check("webhook accepted (public key matches)", st in (200, 202, 204), st)
        check("a non-matching first text does NOT start the campaign", runs(CALLER_NO_MATCH) == 0, runs(CALLER_NO_MATCH))

        st, _b = inbound(telnyx_key, app_url, sending_number, CALLER_KEYWORD, "  Guide! ")
        time.sleep(3)
        check("a matching keyword (GUIDE, capitals/punctuation ignored) starts the campaign", runs(CALLER_KEYWORD) == 1, runs(CALLER_KEYWORD))

        st, _b = inbound(telnyx_key, app_url, sending_number, CALLER_PHRASE, "price list")
        time.sleep(3)
        check("a phrase keyword (price list) starts the campaign", runs(CALLER_PHRASE) == 1, runs(CALLER_PHRASE))

        st, _b = inbound(telnyx_key, app_url, sending_number, CALLER_STOP, "STOP")
        time.sleep(3)
        suppressed = int(psql(probe_owner_url, f"SELECT count(*) FROM respondr_suppressions WHERE tenant_id='{tenant_id}' AND phone LIKE '%{tail7(CALLER_STOP)}'") or 0)
        consents = int(psql(probe_owner_url, f"SELECT count(*) FROM respondr_consents WHERE tenant_id='{tenant_id}' AND phone LIKE '%{tail7(CALLER_STOP)}'") or 0)
        check("STOP still goes to consent first (no run, suppression + consent row)", runs(CALLER_STOP) == 0 and suppressed >= 1 and consents >= 1, {"runs": runs(CALLER_STOP), "suppressed": suppressed, "consents": consents})

        # 5. the matched run carries the campaign's own placeholder default and its campaign id
        vars_json = psql(probe_owner_url, f"SELECT data->'vars' FROM respondr_campaign_runs WHERE tenant_id='{tenant_id}' AND phone LIKE '%{tail7(CALLER_KEYWORD)}' LIMIT 1")
        cid_in_run = psql(probe_owner_url, f"SELECT data->>'campaign_id' FROM respondr_campaign_runs WHERE tenant_id='{tenant_id}' AND phone LIKE '%{tail7(CALLER_KEYWORD)}' LIMIT 1")
        check("the matched run belongs to the keyword campaign", cid_in_run == cid, cid_in_run)
        check("the run carries the campaign's placeholder default (service)", "water heater repair" in vars_json, vars_json[:200])
        with STUB.lock:
            stub_targets = [str(t.get("to", "")) for t in STUB.telnyx]
        probe_tails = {tail7(CALLER_NO_MATCH), tail7(CALLER_KEYWORD), tail7(CALLER_PHRASE), tail7(CALLER_STOP)}
        check("every provider call the stub saw was addressed to a probe caller (no real phone)", all(any(p in t for p in probe_tails) for t in stub_targets), stub_targets)

        # 6. master templates stay admin-only
        st, _b = http("GET", f"{app_url}/respondr/admin/campaign-templates", headers=ws_h)
        check("workspace token is refused on master templates (401)", st == 401, st)
        st, _b = http("GET", f"{app_url}/respondr/admin/campaign-templates", headers=adm_h)
        check("platform admin token reads master templates (200)", st == 200, st)
    finally:
        if not keep:
            run(["docker", "rm", "-f", probe_container])
            run(["psql", live_url, "-c", f'DROP DATABASE IF EXISTS "{probe_db}"'])
            if os.path.exists(env_file):
                os.unlink(env_file)
        stub.shutdown()

    failed = [n for n, ok, _ in checks if not ok]
    print(f"\n{len(checks) - len(failed)}/{len(checks)} checks passed")
    if failed:
        print("FAILED: " + " | ".join(failed))
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
