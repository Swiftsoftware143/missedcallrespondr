#!/usr/bin/env python3
"""Acceptance for response-rule personalisation (GAP-MCR-6, kanban t_db7d41ad).

WHAT IT PROVES — on a COPY of the live database, the CANDIDATE release binary, a STUB provider and
signed re-deliveries, with the LIVE container and database untouched:

  1. Telnyx path — a signed `call.initiated` from a caller the tenant holds a CONTACT for renders
     `{{Caller Name}}` from that contact, `{{Business Name}}` from `tenants.name` and
     `{{Business Number}}` from the number dialled. The text handed to the provider, and the
     `messages` row the console lists, both carry the rendered values.
  2. Twilio path — a signed voice webhook carrying `CallerName` stores that name on
     `inbound_calls.caller_name`, and the rule's text uses the PROVIDER'S name over a contact.
  3. A message with NO placeholders is transmitted byte-identically (no trimming, no rewrite).
  4. A caller with no name anywhere (no caller ID, no contact) gets `there`, never an empty gap and
     never the raw `{{Caller Name}}` token.
  5. `POST /api/v1/response-rules/preview` shows the same rendered text the send path produces
     (the preview must not promise something the send does not do).

The app has never taken a real call (0 calls, 0 numbers live) and this run holds no real provider
credential, so this is the strongest proof available before a test call: the receivers are the real
ones, the signature checks are real, the renderer is the shipped one, and the only stub is the
provider's HTTP endpoint. A live end-to-end check still needs one test call on a real number.

Usage: python3 scripts/verify-caller-name-personalisation.py [--keep]
Exit 0 only if every check passes; always drops its scratch DB/container unless --keep.
"""

import base64
import hashlib
import hmac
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
REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
CANDIDATE = os.path.join(REPO, "target", "release", "missedcallrespondr")

GOOD_SID = "AC" + "0123456789abcdef" * 2
GOOD_TOKEN = "probe-auth-token-0123456789"
TELNYX_API_KEY = "probe-telnyx-api-key"

STUB_PORT = 8973
APP_PORT = 8974

# Reserved-for-testing shapes (never a real subscriber), and deliberately NOT the NANP fiction
# block 555-01XX this app suppresses.
TELNYX_NUMBER = "+19990001001"
TWILIO_NUMBER = "+19990001002"
CALLER_CONTACT = "+19990002001"
CALLER_PLAIN = "+19990002002"
CALLER_UNKNOWN = "+19990002003"
CALLER_PROVIDER = "+19990002004"

checks = []


def check(name, ok, detail=None):
    checks.append((name, bool(ok), detail))
    print(("PASS  " if ok else "FAIL  ") + name + ((" — " + str(detail)) if detail else ""))
    return bool(ok)

def run(cmd, **kw):
    return subprocess.run(cmd, shell=isinstance(cmd, str), capture_output=True, text=True, **kw)


def docker_env(container):
    out = run(["docker", "inspect", "-f", "{{range .Config.Env}}{{println .}}{{end}}", container])
    if out.returncode != 0:
        raise SystemExit("cannot read the container env: " + out.stderr)
    return [line for line in out.stdout.splitlines() if line.strip()]


def psql(url, sql, tuple_only=True):
    args = ["psql", url, "-v", "ON_ERROR_STOP=1"]
    args += (["-tAc", sql] if tuple_only else ["-c", sql])
    out = run(args)
    if out.returncode != 0:
        raise RuntimeError(f"psql failed: {out.stderr.strip()}\nSQL: {sql[:200]}")
    return out.stdout.strip()


def http(method, url, body=None, headers=None, timeout=20, form=False):
    data = None
    hdrs = dict(headers or {})
    if body is not None:
        if isinstance(body, dict):
            if form:
                data = urllib.parse.urlencode(body).encode()
                hdrs.setdefault("Content-Type", "application/x-www-form-urlencoded")
            else:
                data = json.dumps(body).encode()
                hdrs.setdefault("Content-Type", "application/json")
        elif isinstance(body, bytes):
            data = body
        else:
            data = body.encode()
    req = urllib.request.Request(url, data=data, headers=hdrs, method=method)
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            return resp.status, resp.read().decode("utf-8", "replace")
    except urllib.error.HTTPError as e:
        return e.code, e.read().decode("utf-8", "replace")
    except (urllib.error.URLError, ConnectionError, OSError):
        return 0, ""


def json_body(text):
    try:
        return json.loads(text)
    except Exception:
        return {}


# ---------------------------------------------------------------------------
# Provider stub: Telnyx POST /v2/messages and Twilio POST .../Messages.json
# ---------------------------------------------------------------------------
class StubState:
    def __init__(self):
        self.telnyx = []
        self.twilio = []
        self.lock = threading.Lock()


STUB = StubState()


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
            auth = self.headers.get("Authorization", "")
            if auth != f"Bearer {TELNYX_API_KEY}":
                return self._send(401, {"errors": [{"detail": "bad key"}]})
            form = json.loads(raw or "{}")
            with STUB.lock:
                STUB.telnyx.append(form)
                n = len(STUB.telnyx)
            return self._send(
                200,
                {"data": {"id": f"msg_probe_{n}", "to": [{"status": "queued"}]}},
            )
        if path.endswith("/Messages.json"):
            form = dict(urllib.parse.parse_qsl(raw))
            auth = self.headers.get("Authorization", "")
            want = base64.b64encode(f"{GOOD_SID}:{GOOD_TOKEN}".encode()).decode()
            if auth != "Basic " + want:
                return self._send(401, {"code": 20003, "message": "Authentication Error"})
            with STUB.lock:
                STUB.twilio.append(form)
                n = len(STUB.twilio)
            return self._send(201, {"sid": f"SMprobe{n}", "status": "queued"})
        return self._send(404, {"message": "not found"})


def twilio_signature(token, url, params):
    payload = url + "".join(k + params[k] for k in sorted(params))
    return base64.b64encode(
        hmac.new(token.encode(), payload.encode(), hashlib.sha1).digest()
    ).decode()


def telnyx_signed(key, body: bytes):
    ts = str(int(time.time()))
    sig = base64.b64encode(key.sign(ts.encode() + b"|" + body)).decode()
    return {
        "Content-Type": "application/json",
        "telnyx-signature-ed25519": sig,
        "telnyx-timestamp": ts,
    }


def wait_for_message(url, to_number, timeout=25):
    deadline = time.time() + timeout
    last = ""
    while time.time() < deadline:
        last = psql(
            url,
            "SELECT body FROM messages WHERE to_number = "
            f"'{to_number}' ORDER BY created_at DESC LIMIT 1",
        )
        if last:
            return last
        time.sleep(1)
    return last


def main():
    keep = "--keep" in sys.argv
    stamp = time.strftime("%Y%m%d%H%M%S")
    probe_db = f"probe_render_{stamp}"
    probe_container = f"probe_render_{stamp}"

    if not os.path.exists(CANDIDATE):
        raise SystemExit(f"candidate binary missing: {CANDIDATE} (build it first)")

    env = docker_env(LIVE_CONTAINER)
    live_url = next((e.split("=", 1)[1] for e in env if e.startswith("DATABASE_URL=")), "")
    jwt_secret = next((e.split("=", 1)[1] for e in env if e.startswith("JWT_SECRET=")), "")
    if not live_url or not jwt_secret:
        raise SystemExit("the live container is missing DATABASE_URL or JWT_SECRET")
    admin_pw = ""
    if os.path.exists("/root/.swift_admin_pw"):
        admin_pw = open("/root/.swift_admin_pw").read().strip()

    m = re.match(r"(postgres://[^/]+)/([^?]+)", live_url)
    if not m:
        raise SystemExit("unexpected DATABASE_URL shape")
    base_url, live_db = m.group(1), m.group(2)
    probe_url = f"{base_url}/{probe_db}"

    print(f"live db: {live_db}   probe db: {probe_db}   binary: {CANDIDATE}")
    psql(live_url, f'CREATE DATABASE "{probe_db}"', tuple_only=False)
    dump = run(["bash", "-lc", f'pg_dump "{live_url}" | psql -q "{probe_url}"'])
    if dump.returncode != 0:
        raise SystemExit("copy failed: " + dump.stderr[-800:])

    tenant_id = psql(
        probe_url,
        "SELECT tenant_id FROM users WHERE lower(email) = 'swiftsoftware143@yahoo.com' LIMIT 1",
    )
    business_name = psql(probe_url, f"SELECT name FROM tenants WHERE id = '{tenant_id}'")
    if not tenant_id or not business_name:
        raise SystemExit("could not resolve the probe tenant")
    print(f"probe tenant: {tenant_id} ({business_name})")

    # -- credentials + credit: the platform rows an operator's Save would write, in the COPY only.
    # The copy carries the live operator rows (telnyx_config holds one row with an empty key), and
    # `get_telnyx_config` reads `SELECT * ... LIMIT 1` — so the copy's row is REPLACED, not joined
    # by a second one that may never be the row the send path reads.
    psql(probe_url, "DELETE FROM telnyx_config", tuple_only=False)
    psql(probe_url, "DELETE FROM twilio_config", tuple_only=False)
    psql(
        probe_url,
        "INSERT INTO telnyx_config (id, api_key, messaging_profile_id, created_at, updated_at) "
        f"VALUES (gen_random_uuid(), '{TELNYX_API_KEY}', 'probe-messaging-profile', NOW(), NOW())",
        tuple_only=False,
    )
    psql(
        probe_url,
        "INSERT INTO twilio_config (id, account_sid, auth_token, created_at, updated_at) "
        f"VALUES (gen_random_uuid(), '{GOOD_SID}', '{GOOD_TOKEN}', NOW(), NOW())",
        tuple_only=False,
    )
    psql(
        probe_url,
        f"UPDATE tenant_plans SET credit_balance = 100 WHERE tenant_id = '{tenant_id}'",
        tuple_only=False,
    )
    # Nothing in the copy may reach a sibling app or send mail.
    psql(probe_url, "DELETE FROM tenant_settings WHERE key = 'coreswift_sync'", tuple_only=False)
    psql(probe_url, "DELETE FROM coreswift_push_queue", tuple_only=False)

    # -- the one active number for the preview arm (a single line = a knowable business number).
    psql(
        probe_url,
        "INSERT INTO phone_numbers (id, tenant_id, number, provider, is_active, created_at, updated_at) "
        f"VALUES (gen_random_uuid(), '{tenant_id}', '{TELNYX_NUMBER}', 'telnyx', true, NOW(), NOW())",
        tuple_only=False,
    )

    # -- contacts: one for the Telnyx caller, one that the PROVIDER name must beat.
    psql(
        probe_url,
        "INSERT INTO contacts (id, name, phone, tenant_id, created_at, updated_at) "
        f"VALUES (gen_random_uuid(), 'Dana Whitfield', '{CALLER_CONTACT}', '{tenant_id}', NOW(), NOW()), "
        f"(gen_random_uuid(), 'Wrong Contact', '{CALLER_PROVIDER}', '{tenant_id}', NOW(), NOW())",
        tuple_only=False,
    )

    rules = [
        ("Probe provider name", "specific_numbers", 5,
         "Hi {{Caller Name}}, this is {{Business Name}}.",
         {"numbers": [CALLER_PROVIDER]}),
        ("Probe telnyx contact", "specific_numbers", 10,
         "Hi {{Caller Name}}, you reached {{Business Name}}. Call us back on {{Business Number}}.",
         {"numbers": [CALLER_CONTACT]}),
        ("Probe plain text", "specific_numbers", 20,
         "Sorry we missed you! We will call you back shortly.",
         {"numbers": [CALLER_PLAIN]}),
        ("Probe unknown caller", "all_missed_calls", 30, "Hi {{Caller Name}}.", None),
    ]
    for name, trigger, priority, text, schedule in rules:
        sched = "NULL" if schedule is None else f"'{json.dumps(schedule)}'::jsonb"
        psql(
            probe_url,
            "INSERT INTO response_rules (id, name, trigger_condition, response_type, "
            "response_content, schedule, tenant_id, is_active, priority, created_at, updated_at) "
            f"VALUES (gen_random_uuid(), '{name}', '{trigger}', 'sms', "
            f"'{json.dumps({'text': text})}'::jsonb, {sched}, '{tenant_id}', true, {priority}, NOW(), NOW())",
            tuple_only=False,
        )

    telnyx_key = Ed25519PrivateKey.generate()
    telnyx_public_b64 = base64.b64encode(
        telnyx_key.public_key().public_bytes(
            encoding=serialization.Encoding.Raw, format=serialization.PublicFormat.Raw
        )
    ).decode()

    stub = ThreadingHTTPServer(("127.0.0.1", STUB_PORT), StubHandler)
    threading.Thread(target=stub.serve_forever, daemon=True).start()

    env_file = "/tmp/probe_render.env"
    if os.path.exists(env_file):
        os.unlink(env_file)
    fd = os.open(env_file, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, "w") as fh:
        for line in env:
            if line.startswith((
                "DATABASE_URL=", "PORT=", "TWILIO_API_BASE=", "TELNYX_API_BASE=",
                "TELNYX_PUBLIC_KEY=",
            )):
                continue
            fh.write(line + "\n")

    run(["docker", "rm", "-f", probe_container])
    started = run([
        "docker", "run", "-d", "--name", probe_container, "--network", "host",
        "--env-file", env_file,
        # The container's binary is IMAGE-BAKED; the CANDIDATE is mounted over it so this run
        # proves the build under test, not whatever tag is live.
        "-v", f"{CANDIDATE}:/app/missedcallrespondr:ro",
        "-e", f"DATABASE_URL={probe_url}",
        "-e", f"PORT={APP_PORT}",
        "-e", f"TELNYX_API_BASE=http://127.0.0.1:{STUB_PORT}",
        "-e", f"TWILIO_API_BASE=http://127.0.0.1:{STUB_PORT}",
        "-e", f"TELNYX_PUBLIC_KEY={telnyx_public_b64}",
        "-e", "EMAIL_SENDING_PAUSED=1",
        "-e", f"TWILIO_WEBHOOK_URL=http://127.0.0.1:{APP_PORT}/api/v1/twilio/webhook",
        IMAGE,
    ])
    if started.returncode != 0:
        raise SystemExit("probe container did not start: " + started.stderr)

    api = f"http://127.0.0.1:{APP_PORT}/api/v1"
    try:
        for _ in range(60):
            code, _ = http("GET", api + "/health", timeout=2)
            if code == 200:
                break
            time.sleep(1)
        else:
            logs = run(["docker", "logs", "--tail", "40", probe_container]).stdout
            raise SystemExit("probe app never became healthy\n" + logs)

        # ---------------------------------------------------------------- 5. preview
        code, text = http("POST", api + "/auth/login",
                          {"email": "swiftsoftware143@yahoo.com", "password": admin_pw})
        tok = json_body(text).get("token") or json_body(text).get("access_token")
        auth = {"Authorization": "Bearer " + tok} if tok else {}
        check("admin login on the probe copy", bool(tok), f"{code}")

        code, text = http("POST", api + "/response-rules/preview",
                          {"caller": CALLER_CONTACT},
                          headers=dict(auth, **{"Content-Type": "application/json"}),
                          )
        winner = (json_body(text).get("would_fire") or {}) if code == 200 else {}
        expected_preview = (
            "Hi Dana Whitfield, you reached " + business_name + ". Call us back on " + TELNYX_NUMBER + "."
        )
        check("the Test-a-caller preview shows the SAME rendered text as a send",
              code == 200 and winner.get("rendered_text") == expected_preview,
              f"{code} {winner.get('rendered_text')!r}")
        check("the preview still returns the stored (unrendered) text",
              "{{Caller Name}}" in (winner.get("text") or ""), winner.get("text"))

        # ---------------------------------------------------------------- 2. Twilio path
        psql(
            probe_url,
            "INSERT INTO phone_numbers (id, tenant_id, number, provider, is_active, created_at, updated_at) "
            f"VALUES (gen_random_uuid(), '{tenant_id}', '{TWILIO_NUMBER}', 'twilio', true, NOW(), NOW())",
            tuple_only=False,
        )
        url = f"http://127.0.0.1:{APP_PORT}/api/v1/twilio/webhook"

        def twilio_call(vfrom, caller_name, sid):
            voice = {
                "CallSid": sid, "AccountSid": GOOD_SID, "From": vfrom, "To": TWILIO_NUMBER,
                "CallStatus": "ringing", "Direction": "inbound", "CallerName": caller_name,
            }
            sig = twilio_signature(GOOD_TOKEN, url, voice)
            return http("POST", url, voice, form=True, headers={
                "X-Twilio-Signature": sig,
                "X-Forwarded-Proto": "http",
                "X-Forwarded-Host": f"127.0.0.1:{APP_PORT}",
            })

        code, _ = twilio_call(CALLER_PROVIDER, "Priya Raman", "CAprobe1")
        stored = psql(probe_url,
                      "SELECT coalesce(caller_name, '') FROM inbound_calls "
                      "WHERE provider_call_id = 'CAprobe1'")
        check("Twilio's CallerName is stored on the call at arrival",
              code == 200 and stored == "Priya Raman", f"{code} {stored!r}")

        body = wait_for_message(probe_url, CALLER_PROVIDER)
        check("the PROVIDER'S caller name wins over a conflicting contact",
              body == f"Hi Priya Raman, this is {business_name}.", body)

        # ---------------------------------------------------------------- 1. Telnyx path
        telnyx_body = json.dumps({
            "data": {
                "event_type": "call.initiated",
                "payload": {
                    "call_control_id": "v3:proberender1",
                    "from": CALLER_CONTACT,
                    "to": TELNYX_NUMBER,
                },
            }
        }, separators=(",", ":")).encode()
        code, text = http("POST", api + "/telnyx/webhook", telnyx_body,
                          headers=telnyx_signed(telnyx_key, telnyx_body))
        check("a signed Telnyx call is accepted", code == 200, f"{code} {text[:120]}")

        # Poll: the rule runs from a spawned task, so the first read may precede the send.
        want = f"Hi Dana Whitfield, you reached {business_name}. Call us back on {TELNYX_NUMBER}."
        body = wait_for_message(probe_url, CALLER_CONTACT)
        check("Telnyx path: contact name + business name + dialled number are substituted", body == want, body)

        sent = STUB.telnyx[-1] if STUB.telnyx else {}
        check("the text handed to the PROVIDER carries the rendered values",
              sent.get("text") == want and sent.get("to") == CALLER_CONTACT, sent)

        # ---------------------------------------------------------------- 3. no placeholders
        code, _ = twilio_call(CALLER_PLAIN, "Marcus Reed", "CAprobe2")
        body = wait_for_message(probe_url, CALLER_PLAIN)
        check("a message with no placeholders is transmitted byte-identically",
              body == "Sorry we missed you! We will call you back shortly.", body)
        sent = STUB.twilio[-1] if STUB.twilio else {}
        check("the provider received that text unchanged too",
              sent.get("Body") == "Sorry we missed you! We will call you back shortly.", sent.get("Body"))

        # ---------------------------------------------------------------- 4. unknown caller
        telnyx_body = json.dumps({
            "data": {
                "event_type": "call.initiated",
                "payload": {
                    "call_control_id": "v3:proberender2",
                    "from": CALLER_UNKNOWN,
                    "to": TELNYX_NUMBER,
                },
            }
        }, separators=(",", ":")).encode()
        code, _ = http("POST", api + "/telnyx/webhook", telnyx_body,
                       headers=telnyx_signed(telnyx_key, telnyx_body))
        body = wait_for_message(probe_url, CALLER_UNKNOWN)
        check("an unknown caller gets 'there' — never an empty gap or a raw token",
              body == "Hi there.", body)

    finally:
        if not keep:
            run(["docker", "rm", "-f", probe_container])
            run(["psql", live_url, "-c", f'DROP DATABASE IF EXISTS "{probe_db}"'])
            if os.path.exists(env_file):
                os.unlink(env_file)
            stub.shutdown()
        else:
            print(f"kept: container {probe_container}, db {probe_db}")

    failed = [c for c in checks if not c[1]]
    print(f"\n{len(checks) - len(failed)}/{len(checks)} checks passed")
    if failed:
        for name, _, detail in failed:
            print("FAILED:", name, detail)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
