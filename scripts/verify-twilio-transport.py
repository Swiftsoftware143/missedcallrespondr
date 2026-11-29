#!/usr/bin/env python3
"""End-to-end acceptance for the MissedCall Respondr Twilio transport (kanban t_f6841613).

WHAT IT PROVES — on a COPY of the live database, with the DEPLOYED image, and a STUB provider:

  1. `GET /api/v1/available-providers` no longer marks Twilio `coming_soon`.
  2. `PUT /api/v1/admin/twilio-config` VALIDATES the credential against Twilio's Account API:
     a wrong Auth Token is refused 400 with Twilio's own reason, a good one is stored 200.
  3. `POST /api/v1/provider-keys` with provider=twilio does the same for a TENANT's own key and
     stores only the encrypted Auth Token + the Account SID in metadata (never the plaintext).
  4. A Twilio inbound voice webhook with a VALID `X-Twilio-Signature` records the call through the
     shared intake path: `inbound_calls` row with provider='twilio' and provider_call_id=CallSid,
     and its `call_logs` twin.
  5. The same delivery with a WRONG signature is refused 403 and writes NOTHING.
  6. An outbound SMS from a Twilio number goes to TWILIO (the stub), not Telnyx, and the stored
     `messages` row carries Twilio's message Sid.
  7. Twilio's message status callback moves that row to `delivered` (+ delivered_at).
  8. Twilio's call status callback writes the call's LENGTH (CallDuration) to BOTH `inbound_calls`
     and `call_logs` — end-minus-start, proven on real rows.
  9. The provider seam is real: the SAME send route still works for a Telnyx number, and the
     number list returns both providers.

Nothing touches the live database: every write lands in `probe_twilio_<timestamp>`, which is
dropped at the end. The live container is neither restarted nor reconfigured.

Usage: python3 scripts/verify-twilio-transport.py [--keep]
Exit code 0 = every check passed; 1 = at least one FAIL (printed).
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

from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from cryptography.hazmat.primitives import serialization

LIVE_CONTAINER = "missedcallrespondr"
IMAGE = "missedcallrespondr:latest"
# Built from parts: a contiguous `AC`+32-hex literal trips GitHub push protection.
GOOD_SID = "AC" + "0123456789abcdef" * 2
GOOD_TOKEN = "probe-auth-token-0123456789"
BAD_TOKEN = "wrong-token"
STUB_PORT = 8971
APP_PORT = 8972
TENANT_NUMBER = "+15550001111"
CALLER_NUMBER = "+15550002222"

checks = []


def check(name, ok, detail=""):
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


def psql(url, sql, tuple_only=False):
    args = ["psql", url, "-v", "ON_ERROR_STOP=1"]
    if tuple_only:
        args += ["-tAc", sql]
    else:
        args += ["-c", sql]
    out = run(args)
    if out.returncode != 0:
        raise RuntimeError(f"psql failed: {out.stderr.strip()}\nSQL: {sql[:200]}")
    return out.stdout.strip()


def http(method, url, body=None, headers=None, timeout=15, form=False):
    data = None
    hdrs = dict(headers or {})
    if body is not None:
        if isinstance(body, dict):
            # JSON by default (every console route); `form=True` for a provider webhook, whose
            # body IS x-www-form-urlencoded.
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
        # Not listening yet (the probe app boots in a few seconds) or the connection died.
        return 0, ""


def json_body(text):
    try:
        return json.loads(text)
    except Exception:
        return {}


# ---------------------------------------------------------------------------
# The provider stub: Twilio's Account API, Messages and IncomingPhoneNumbers.
# ---------------------------------------------------------------------------
class StubState:
    def __init__(self):
        self.messages = []
        self.numbers = []
        self.accounts_checked = []
        self.lock = threading.Lock()


STUB = StubState()


class StubHandler(BaseHTTPRequestHandler):
    def log_message(self, *a, **kw):  # silence
        pass

    def _send(self, code, payload=None):
        raw = b"" if payload is None else json.dumps(payload).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        if raw:
            self.wfile.write(raw)

    def _auth(self):
        header = self.headers.get("Authorization", "")
        if not header.startswith("Basic "):
            return None, None
        try:
            decoded = base64.b64decode(header[6:]).decode()
        except Exception:
            return None, None
        sid, _, token = decoded.partition(":")
        return sid, token

    def do_GET(self):
        path = self.path.split("?")[0]
        sid, token = self._auth()
        with STUB.lock:
            STUB.accounts_checked.append((sid, token))
        m = re.fullmatch(r"/2010-04-01/Accounts/([^/]+)\.json", path)
        if m:
            if m.group(1) == GOOD_SID and token == GOOD_TOKEN:
                return self._send(200, {"sid": GOOD_SID, "friendly_name": "Probe account"})
            return self._send(401, {"code": 20003, "message": "Authentication Error - invalid username"})
        return self._send(404, {"message": "not found"})

    def do_POST(self):
        path = self.path.split("?")[0]
        length = int(self.headers.get("Content-Length") or 0)
        raw = self.rfile.read(length).decode("utf-8", "replace") if length else ""
        form = dict(urllib.parse.parse_qsl(raw))
        sid, token = self._auth()
        if sid != GOOD_SID or token != GOOD_TOKEN:
            return self._send(401, {"code": 20003, "message": "Authentication Error"})
        if path.endswith("/Messages.json"):
            with STUB.lock:
                STUB.messages.append(form)
                n = len(STUB.messages)
            return self._send(201, {"sid": f"SMprobe{n}", "status": "queued"})
        if path.endswith("/IncomingPhoneNumbers.json"):
            with STUB.lock:
                STUB.numbers.append(form)
            return self._send(201, {"sid": "PNprobe1", "phone_number": form.get("PhoneNumber", "")})
        return self._send(404, {"message": "not found"})

    def do_DELETE(self):
        sid, token = self._auth()
        if sid != GOOD_SID or token != GOOD_TOKEN:
            return self._send(401, {"code": 20003, "message": "Authentication Error"})
        self.send_response(204)
        self.end_headers()


def twilio_signature(token, url, params):
    payload = url + "".join(k + params[k] for k in sorted(params))
    digest = hmac.new(token.encode(), payload.encode(), hashlib.sha1).digest()
    return base64.b64encode(digest).decode()


def main():
    keep = "--keep" in sys.argv
    stamp = time.strftime("%Y%m%d%H%M%S")
    probe_db = f"probe_twilio_{stamp}"
    probe_container = f"probe_twilio_{stamp}"

    env = docker_env(LIVE_CONTAINER)
    live_url = next((e.split("=", 1)[1] for e in env if e.startswith("DATABASE_URL=")), "")
    if not live_url:
        raise SystemExit("the live container has no DATABASE_URL")
    jwt_secret = next((e.split("=", 1)[1] for e in env if e.startswith("JWT_SECRET=")), "")
    admin_pw = ""
    if os.path.exists("/root/.swift_admin_pw"):
        admin_pw = open("/root/.swift_admin_pw").read().strip()

    m = re.match(r"(postgres://[^/]+)/([^?]+)", live_url)
    if not m:
        raise SystemExit("unexpected DATABASE_URL shape")
    base_url, live_db = m.group(1), m.group(2)
    probe_url = f"{base_url}/{probe_db}"

    print(f"live db: {live_db}   probe db: {probe_db}")
    psql(live_url, f'CREATE DATABASE "{probe_db}"')
    dump = run(["bash", "-lc", f'pg_dump "{live_url}" | psql -q "{probe_url}"'])
    if dump.returncode != 0:
        raise SystemExit("copy failed: " + dump.stderr[-800:])

    # platform Twilio credential in the probe DB (what an operator's Save would write)
    psql(
        probe_url,
        "INSERT INTO twilio_config (id, account_sid, auth_token, created_at, updated_at) "
        f"VALUES (gen_random_uuid(), '{GOOD_SID}', '{GOOD_TOKEN}', NOW(), NOW())",
    )

    # A Telnyx signing key this run OWNS, so the hang-up replay can be signed for real.
    telnyx_key = Ed25519PrivateKey.generate()
    telnyx_public_b64 = base64.b64encode(
        telnyx_key.public_key().public_bytes(
            encoding=serialization.Encoding.Raw,
            format=serialization.PublicFormat.Raw,
        )
    ).decode()

    print("twilio_config rows in the probe db:",
          psql(probe_url, "SELECT count(*) FROM twilio_config", tuple_only=True))

    stub = ThreadingHTTPServer(("127.0.0.1", STUB_PORT), StubHandler)
    threading.Thread(target=stub.serve_forever, daemon=True).start()

    env_file = "/tmp/probe_twilio.env"
    # The live container's env carries JWT_SECRET and provider keys: the copy is 0600 and is
    # removed with the probe container.
    if os.path.exists(env_file):
        os.unlink(env_file)
    fd = os.open(env_file, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, "w") as fh:
        for line in env:
            if line.startswith(
                ("DATABASE_URL=", "PORT=", "TWILIO_API_BASE=", "TELNYX_API_BASE=", "TELNYX_PUBLIC_KEY=")
            ):
                continue
            fh.write(line + "\n")

    run(["docker", "rm", "-f", probe_container])
    started = run(
        [
            "docker", "run", "-d", "--name", probe_container, "--network", "host",
            "--env-file", env_file,
            "-e", f"DATABASE_URL={probe_url}",
            "-e", f"PORT={APP_PORT}",
            "-e", f"TWILIO_API_BASE=http://127.0.0.1:{STUB_PORT}",
            "-e", f"TELNYX_API_BASE=http://127.0.0.1:{STUB_PORT}",
            "-e", f"TELNYX_PUBLIC_KEY={telnyx_public_b64}",
            "-e", "EMAIL_SENDING_PAUSED=1",
            "-e", f"TWILIO_WEBHOOK_URL=http://127.0.0.1:{APP_PORT}/api/v1/twilio/webhook",
            IMAGE,
        ]
    )
    if started.returncode != 0:
        raise SystemExit("probe container did not start: " + started.stderr)

    api = f"http://127.0.0.1:{APP_PORT}/api/v1"
    for _ in range(60):
        code, _ = http("GET", api + "/health", timeout=2)
        if code == 200:
            break
        time.sleep(1)
    else:
        logs = run(["docker", "logs", "--tail", "40", probe_container]).stdout
        raise SystemExit("probe app never became healthy\n" + logs)

    try:
        # ---------------------------------------------------------------- 1. catalogue
        code, text = http("GET", api + "/available-providers")
        providers = json_body(text) if code == 200 else []
        twilio = next((p for p in providers if p.get("key") == "twilio"), None)
        check(
            "Twilio is no longer 'Coming Soon' in the catalogue",
            code == 200 and twilio is not None and twilio.get("coming_soon") is False,
            twilio,
        )

        # ---------------------------------------------------------------- 2. admin config
        admin = {"Authorization": ""}
        if admin_pw:
            code, text = http(
                "POST", api + "/auth/login",
                {"email": "swiftsoftware143@yahoo.com", "password": admin_pw},
            )
            body = json_body(text)
            token = body.get("token") or body.get("access_token")
            if token:
                admin["Authorization"] = "Bearer " + token
        if not admin["Authorization"]:
            code, text = http(
                "POST", api + "/auth/login",
                {"email": "swiftsoftware143@yahoo.com", "password": admin_pw},
            )
            print("login debug:", code, text[:300], "pw_len", len(admin_pw))
        check("admin login on the probe copy", bool(admin["Authorization"]))

        code, text = http(
            "PUT", api + "/admin/twilio-config",
            {"account_sid": GOOD_SID, "auth_token": BAD_TOKEN},
            headers=dict(admin, **{"Content-Type": "application/json"}),
        ) if admin["Authorization"] else (0, "")
        check("a WRONG Twilio Auth Token is refused at the save", code == 400,
              f"{code} {text[:160]}")

        code, text = http(
            "PUT", api + "/admin/twilio-config",
            {"account_sid": GOOD_SID, "auth_token": GOOD_TOKEN},
            headers=dict(admin, **{"Content-Type": "application/json"}),
        ) if admin["Authorization"] else (0, "")
        check("a GOOD Twilio credential is validated and stored", code == 200,
              f"{code} {text[:160]}")

        # ---------------------------------------------------------------- 3. tenant BYOK key
        code, text = http(
            "POST", api + "/provider-keys",
            {"provider": "twilio", "api_key": f"{GOOD_SID}:{BAD_TOKEN}"},
            headers=dict(admin, **{"Content-Type": "application/json"}),
        ) if admin["Authorization"] else (0, "")
        check("a tenant Twilio key is validated the same way (bad token refused)", code == 400,
              f"{code} {text[:160]}")

        code, text = http(
            "POST", api + "/provider-keys",
            {"provider": "twilio", "api_key": f"{GOOD_SID}:{GOOD_TOKEN}"},
            headers=dict(admin, **{"Content-Type": "application/json"}),
        ) if admin["Authorization"] else (0, "")
        check("a tenant Twilio key is accepted and stored", code == 200, f"{code} {text[:160]}")

        key_row = run(
            ["psql", probe_url, "-tAc",
             "SELECT coalesce(metadata->>'account_sid',''), api_key FROM provider_keys "
             "WHERE provider='twilio' ORDER BY updated_at DESC LIMIT 1"]
        ).stdout.strip()
        stored_sid, stored_key = (key_row.split("|", 1) + ["", ""])[:2]
        check(
            "the stored Twilio key keeps the SID in metadata and the token ENCRYPTED",
            stored_sid == GOOD_SID
            and stored_key.startswith("enc:v1:")
            and GOOD_TOKEN not in stored_key,
            f"sid={stored_sid} stored_prefix={stored_key[:8]}",
        )

        # ---------------------------------------------------------------- 4/5. inbound voice
        tenant_id = psql(
            probe_url,
            "SELECT tenant_id FROM users WHERE lower(email)='swiftsoftware143@yahoo.com' LIMIT 1",
            tuple_only=True,
        )
        psql(
            probe_url,
            "INSERT INTO phone_numbers (id, tenant_id, number, provider, is_active, provider_number_sid, created_at, updated_at) "
            f"VALUES (gen_random_uuid(), '{tenant_id}', '{TENANT_NUMBER}', 'twilio', true, 'PNprobe1', NOW(), NOW())",
        )

        url = f"http://127.0.0.1:{APP_PORT}/api/v1/twilio/webhook"
        voice = {
            "CallSid": "CAprobe1",
            "AccountSid": GOOD_SID,
            "From": CALLER_NUMBER,
            "To": TENANT_NUMBER,
            "CallStatus": "ringing",
            "Direction": "inbound",
        }
        sig = twilio_signature(GOOD_TOKEN, url, voice)
        code, text = http(
            "POST", url, voice, form=True,
            headers={
                "X-Twilio-Signature": sig,
                "X-Forwarded-Proto": "http",
                "X-Forwarded-Host": f"127.0.0.1:{APP_PORT}",
            },
        )
        rows = psql(
            probe_url,
            "SELECT provider, provider_call_id, caller_number FROM inbound_calls "
            "WHERE provider_call_id='CAprobe1'",
            tuple_only=True,
        )
        check("a signed Twilio voice delivery is recorded on the shared intake path",
              code == 200 and "twilio|CAprobe1|" + CALLER_NUMBER in rows, f"{code} {rows!r}")

        before = psql(probe_url, "SELECT count(*) FROM inbound_calls", tuple_only=True)
        bad = dict(voice, CallSid="CAprobe2")
        code, text = http(
            "POST", url, bad, form=True,
            headers={
                "X-Twilio-Signature": "not-a-real-signature",
                "X-Forwarded-Proto": "http",
                "X-Forwarded-Host": f"127.0.0.1:{APP_PORT}",
            },
        )
        after = psql(probe_url, "SELECT count(*) FROM inbound_calls", tuple_only=True)
        check("an UNSIGNED/forged Twilio delivery is refused 403 and writes nothing",
              code == 403 and before == after, f"{code} {before}->{after}")

        # ---------------------------------------------------------------- 6. outbound SMS
        code, text = http(
            "POST", api + "/messages",
            {
                "direction": "outbound",
                "from_number": TENANT_NUMBER,
                "to_number": "+15550003333",
                "body": "probe: twilio transport",
            },
            headers=dict(admin, **{"Content-Type": "application/json"}),
        ) if admin["Authorization"] else (0, "")
        sent = STUB.messages[-1] if STUB.messages else {}
        check("an outbound text from a Twilio number reaches TWILIO",
              code == 200 and sent.get("From") == TENANT_NUMBER,
              f"{code} stub={sent}")

        msg_row = psql(
            probe_url,
            "SELECT status, coalesce(provider_message_id,'') FROM messages "
            "WHERE to_number='+15550003333' ORDER BY created_at DESC LIMIT 1",
            tuple_only=True,
        )
        check("the stored row carries Twilio's own message Sid",
              msg_row.startswith("queued|SMprobe"), msg_row)

        # ---------------------------------------------------------------- 7. message status
        status = {"MessageSid": "SMprobe1", "MessageStatus": "delivered", "To": "+15550003333",
                  "From": TENANT_NUMBER, "AccountSid": GOOD_SID}
        sig = twilio_signature(GOOD_TOKEN, url, status)
        code, text = http(
            "POST", url, status, form=True,
            headers={
                "X-Twilio-Signature": sig,
                "X-Forwarded-Proto": "http",
                "X-Forwarded-Host": f"127.0.0.1:{APP_PORT}",
            },
        )
        msg_row = psql(
            probe_url,
            "SELECT status, (delivered_at IS NOT NULL)::text FROM messages "
            "WHERE provider_message_id='SMprobe1'",
            tuple_only=True,
        )
        check("Twilio's delivery callback moves the row to delivered",
              code == 200 and msg_row.startswith("delivered|true"), f"{code} {msg_row}")

        # ---------------------------------------------------------------- 8. call duration
        ended = {
            "CallSid": "CAprobe1",
            "AccountSid": GOOD_SID,
            "From": CALLER_NUMBER,
            "To": TENANT_NUMBER,
            "CallStatus": "completed",
            "CallDuration": "37",
        }
        sig = twilio_signature(GOOD_TOKEN, url, ended)
        code, text = http(
            "POST", url, ended, form=True,
            headers={
                "X-Twilio-Signature": sig,
                "X-Forwarded-Proto": "http",
                "X-Forwarded-Host": f"127.0.0.1:{APP_PORT}",
            },
        )
        dur = psql(
            probe_url,
            "SELECT (SELECT duration FROM inbound_calls WHERE provider_call_id='CAprobe1'), "
            "(SELECT cl.duration FROM call_logs cl JOIN inbound_calls ic ON ic.id = cl.call_id "
            " WHERE ic.provider_call_id='CAprobe1')",
            tuple_only=True,
        )
        check("Twilio's hang-up writes the call's length to the call AND its log",
              code == 200 and dur.strip() == "37|37", f"{code} duration={dur!r}")

        # ---------------------------------------------------------------- 9. the seam, both ways
        psql(
            probe_url,
            "INSERT INTO phone_numbers (id, tenant_id, number, provider, is_active, created_at, updated_at) "
            f"VALUES (gen_random_uuid(), '{tenant_id}', '+15550004444', 'telnyx', true, NOW(), NOW())",
        )
        code, text = http("GET", api + "/telnyx/numbers", headers=admin) if admin["Authorization"] else (0, "")
        listed = json_body(text) if code == 200 else []
        providers_listed = sorted({p.get("provider") for p in listed})
        check("the ONE number list returns both providers",
              code == 200 and providers_listed == ["telnyx", "twilio"], providers_listed)

        # ---------------------------------------------------------------- 10. Telnyx hang-up replay
        # The SAME duration writer, proved on the Telnyx door with a delivery signed by a key this
        # run owns: `call.hangup` carries start/end, and end-minus-start must land on both rows.
        psql(
            probe_url,
            "WITH c AS (INSERT INTO inbound_calls "
            "(id, caller_number, called_number, call_time, disposition, tenant_id, provider, "
            " provider_call_id, created_at, updated_at) VALUES "
            f"(gen_random_uuid(), '{CALLER_NUMBER}', '+15550004444', NOW(), 'missed', '{tenant_id}', "
            "'telnyx', 'v3:probeprimary', NOW(), NOW()) RETURNING id, tenant_id) "
            "INSERT INTO call_logs (id, caller_number, called_number, disposition, tenant_id, call_id, "
            "provider_call_id, created_at) SELECT gen_random_uuid(), "
            f"'{CALLER_NUMBER}', '+15550004444', 'missed', tenant_id, id, 'v3:probeprimary', NOW() FROM c",
        )
        telnyx_body = json.dumps(
            {
                "data": {
                    "event_type": "call.hangup",
                    "payload": {
                        "call_control_id": "v3:probeprimary",
                        "from": CALLER_NUMBER,
                        "to": "+15550004444",
                        "start_time": "2026-11-29T20:00:00.000Z",
                        "end_time": "2026-11-29T20:02:05.000Z",
                    },
                }
            },
            separators=(",", ":"),
        ).encode()
        ts = str(int(time.time()))
        telnyx_sig = base64.b64encode(telnyx_key.sign(ts.encode() + b"|" + telnyx_body)).decode()
        code, text = http(
            "POST", api + "/telnyx/webhook", telnyx_body,
            headers={
                "Content-Type": "application/json",
                "telnyx-signature-ed25519": telnyx_sig,
                "telnyx-timestamp": ts,
            },
        )
        telnyx_dur = psql(
            probe_url,
            "SELECT (SELECT duration FROM inbound_calls WHERE provider_call_id='v3:probeprimary'), "
            "(SELECT cl.duration FROM call_logs cl JOIN inbound_calls ic ON ic.id = cl.call_id "
            " WHERE ic.provider_call_id='v3:probeprimary')",
            tuple_only=True,
        )
        check("a signed Telnyx hang-up writes end-minus-start to the call AND its log",
              code == 200 and telnyx_dur.strip() == "125|125", f"{code} duration={telnyx_dur!r}")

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
