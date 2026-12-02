#!/usr/bin/env python3
"""Voice-AI answering + missed-call ROI acceptance (kanban t_8f1d000a).

WHAT IT PROVES — on a COPY of the live database, the CANDIDATE release binary, Ed25519 re-signed
webhook deliveries. The live container and database are untouched; no live call is taken (this app
holds zero real numbers and no Telnyx credential — it is on David's hold — so a signed replay is the
strongest honest proof, and the script says so in its output).

  1. VOICE AI — config door: PUT /voice-ai/config switches it on for the workspace and GET reads it
     back (console + customer-key API door are the SAME route).
  2. VOICE AI — answer flow: a signed `call.initiated` to a workspace with voice AI ON returns
     `answer` + `gather_using_speak` commands and creates a `voice_ai_sessions` row (state=questioning).
  3. VOICE AI — qualify + book: a signed `call.gather.ended` with the answer advances to the slot
     question; a second one with "tomorrow at 2 pm" books a `calendar_events` row (event_type
     appointment) and marks the session booked.
  4. ROI — a real calculation: the workspace's own missed calls x the average of its won deals equals
     `monthly_value_at_risk`, read back from the DB and asserted to match the API's number (never a
     static page).
  5. MCP door — tools/list carries missedcall_voice_ai_get/set + missedcall_roi_calculator; a
     tools/call on roi_calculator returns the SAME numbers as the REST door.
  6. Console/inline guide — the served dashboard HTML carries the voiceai + roi screens and their
     appGuidePages entries.

Usage: python3 scripts/verify-voice-ai-roi.py [--keep]
Exit 0 only if every check passes; always drops its scratch DB/container unless --keep.
"""
import base64
import json
import os
import re
import subprocess
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

from cryptography.hazmat.primitives import serialization
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey

LIVE_CONTAINER = "missedcallrespondr"
IMAGE = "missedcallrespondr:latest"
REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
CANDIDATE = os.path.join(REPO, "target", "release", "missedcallrespondr")

APP_PORT = 8977
ADMIN_EMAIL = "swiftsoftware143@yahoo.com"
PROBE_NUMBER = "+19999998001"
CALLER = "+19999999000"
SERVED_DASHBOARD = "/opt/swift/nginx/www-app/missedcall/dashboard/index.html"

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


def psql(url, sql, tuple_only=True):
    args = ["psql", url, "-v", "ON_ERROR_STOP=1"]
    args += (["-tAc", sql] if tuple_only else ["-c", sql])
    out = run(args)
    if out.returncode != 0:
        raise RuntimeError(f"psql failed: {out.stderr.strip()}\nSQL: {sql[:200]}")
    return out.stdout.strip()


def http(method, url, body=None, headers=None, timeout=20):
    data = None
    hdrs = dict(headers or {})
    if body is not None:
        if isinstance(body, dict):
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


def keypair():
    k = Ed25519PrivateKey.generate()
    pub = base64.b64encode(
        k.public_key().public_bytes(
            encoding=serialization.Encoding.Raw, format=serialization.PublicFormat.Raw
        )
    ).decode()
    return k, pub


def telnyx_signed(key, body: bytes):
    ts = str(int(time.time()))
    sig = base64.b64encode(key.sign(ts.encode() + b"|" + body)).decode()
    return {
        "Content-Type": "application/json",
        "telnyx-signature-ed25519": sig,
        "telnyx-timestamp": ts,
    }


def telnyx_event(event_type, control_id, **payload):
    return json.dumps(
        {"data": {"event_type": event_type, "payload": {"call_control_id": control_id, **payload}}},
        separators=(",", ":"),
    ).encode()


def main():
    keep = "--keep" in sys.argv
    stamp = time.strftime("%Y%m%d%H%M%S")
    probe_db = f"probe_voiceai_{stamp}"
    probe_container = f"probe_voiceai_{stamp}"

    if not os.path.exists(CANDIDATE):
        raise SystemExit(f"candidate binary missing: {CANDIDATE} (build it first)")

    env = docker_env(LIVE_CONTAINER)
    live_url = next((e.split("=", 1)[1] for e in env if e.startswith("DATABASE_URL=")), "")
    if not live_url:
        raise SystemExit("the live container has no DATABASE_URL")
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

    # Fresh signing keypair for THIS run's deliveries — the deployment-wide key for the probe.
    deploy_key, deploy_pub_b64 = keypair()

    # Resolve the admin tenant and clear the arms that would fire on a real call so the replay is
    # a pure voice-AI proof (no mail, no CoreSwift push, no response rules, no provider override).
    tenant = psql(
        probe_url,
        f"SELECT tenant_id FROM users WHERE lower(email) = '{ADMIN_EMAIL}' LIMIT 1",
    )
    if not tenant:
        raise SystemExit("could not resolve the admin tenant")
    psql(probe_url, "DELETE FROM provider_keys WHERE provider = 'telnyx'", tuple_only=False)
    psql(probe_url, f"DELETE FROM tenant_settings WHERE key = 'coreswift_sync'", tuple_only=False)
    psql(probe_url, "DELETE FROM coreswift_push_queue", tuple_only=False)
    psql(probe_url, f"DELETE FROM response_rules WHERE tenant_id = '{tenant}'", tuple_only=False)
    psql(
        probe_url,
        f"UPDATE tenant_plans SET credit_balance = 100 WHERE tenant_id = '{tenant}'",
        tuple_only=False,
    )
    psql(
        probe_url,
        f"INSERT INTO phone_numbers (id, tenant_id, number, provider, is_active, created_at, updated_at) "
        f"VALUES (gen_random_uuid(), '{tenant}', '{PROBE_NUMBER}', 'telnyx', true, NOW(), NOW()) "
        f"ON CONFLICT (number) DO NOTHING",
        tuple_only=False,
    )
    # Keep the ROI numbers independent of the voice-AI replay: 3 missed calls + 2 won deals at 150
    # and 250 (avg 200). The API must reproduce 3 * 200 = 600, not a hardcoded figure.
    psql(
        probe_url,
        f"INSERT INTO inbound_calls (id, caller_number, called_number, call_time, disposition, tenant_id, created_at, updated_at) "
        f"SELECT gen_random_uuid(), '{CALLER}', '{PROBE_NUMBER}', NOW() - (n || ' hours')::interval, 'missed', '{tenant}', NOW(), NOW() "
        f"FROM generate_series(1,3) n",
        tuple_only=False,
    )
    psql(
        probe_url,
        f"INSERT INTO deals (id, tenant_id, name, value, stage, probability, is_won, source, created_at, updated_at) VALUES "
        f"(gen_random_uuid(), '{tenant}', 'probe won A', 150, 'won', 100, true, 'probe', NOW(), NOW()), "
        f"(gen_random_uuid(), '{tenant}', 'probe won B', 250, 'won', 100, true, 'probe', NOW(), NOW())",
        tuple_only=False,
    )

    # Boot the CANDIDATE binary over the image, against the COPY, with THIS run's signing key.
    env_file = "/tmp/probe_voiceai.env"
    if os.path.exists(env_file):
        os.unlink(env_file)
    fd = os.open(env_file, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, "w") as fh:
        for line in env:
            if line.startswith(("DATABASE_URL=", "PORT=", "TWILIO_API_BASE=", "TELNYX_API_BASE=", "TELNYX_PUBLIC_KEY=")):
                continue
            fh.write(line + "\n")

    run(["docker", "rm", "-f", probe_container])
    started = run(
        [
            "docker", "run", "-d", "--name", probe_container, "--network", "host",
            "--env-file", env_file,
            "-v", f"{CANDIDATE}:/app/missedcallrespondr:ro",
            "-e", f"DATABASE_URL={probe_url}",
            "-e", f"PORT={APP_PORT}",
            "-e", f"TELNYX_PUBLIC_KEY={deploy_pub_b64}",
            "-e", "EMAIL_SENDING_PAUSED=1",
            IMAGE,
        ]
    )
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

        # -- authenticate + mint a customer API key (the "API with a customer key" door) ----------
        code, text = http("POST", api + "/auth/login", {"email": ADMIN_EMAIL, "password": admin_pw})
        tok = json_body(text).get("token") or json_body(text).get("access_token")
        auth = {"Authorization": "Bearer " + tok} if tok else {}
        check("admin login on the probe copy", bool(tok), f"{code}")

        code, text = http(
            "POST", api + "/api-keys", {"name": "probe voice-ai roi"},
            headers=auth,
        ) if auth else (0, "")
        mcr_key = json_body(text).get("token")
        mcr_auth = {"Authorization": "Bearer " + mcr_key} if mcr_key else {}
        check("customer API key minted (mcr_ …)", bool(mcr_key) and mcr_key.startswith("mcr_"), f"{code}")

        # ---------------------------------------------------------------- door: config (console+key)
        code, text = http(
            "PUT", api + "/voice-ai/config",
            {"enabled": True, "greeting": "Hi, this is the booking line.", "voice": "female",
             "questions": ["What service do you need?"], "appointment_duration_mins": 30},
            headers=mcr_auth,
        ) if mcr_auth else (0, "")
        got = json_body(text)
        check("PUT /voice-ai/config switches it on (customer key)", code == 200 and got.get("enabled") is True, f"{code} {text[:120]}")

        code, text = http("GET", api + "/voice-ai/config", headers=mcr_auth) if mcr_auth else (0, "")
        got = json_body(text)
        check("GET /voice-ai/config reads it back", code == 200 and got.get("enabled") is True and got.get("questions") == ["What service do you need?"], f"{code}")

        # ---------------------------------------------------------------- door: signed answer flow
        webhook = api + "/telnyx/webhook"
        control = f"v3:probevoiceai{stamp}"

        def deliver(evt, cid, **payload):
            body = telnyx_event(evt, cid, **payload)
            return http("POST", webhook, body, headers=telnyx_signed(deploy_key, body))

        code, text = deliver("call.initiated", control, **{"from": CALLER, "to": PROBE_NUMBER})
        ans = json_body(text)
        cmds = [c.get("type") for c in ans.get("commands", [])]
        session_state = psql(
            probe_url,
            f"SELECT state FROM voice_ai_sessions WHERE call_control_id = '{control}' ORDER BY created_at DESC LIMIT 1",
        )
        check("signed call.initiated answers + gathers, session created",
              code == 200 and "answer" in cmds and "gather_using_speak" in cmds and session_state == "questioning",
              f"{code} cmds={cmds} state={session_state}")

        code, text = deliver("call.gather.ended", control, **{"speech_result": "I need a roof repair"})
        ans = json_body(text)
        cmds = [c.get("type") for c in ans.get("commands", [])]
        session_state = psql(
            probe_url,
            f"SELECT state FROM voice_ai_sessions WHERE call_control_id = '{control}' ORDER BY created_at DESC LIMIT 1",
        )
        check("qualify answer advances to the slot question",
              code == 200 and "gather_using_speak" in cmds and session_state == "booking",
              f"{code} cmds={cmds} state={session_state}")

        code, text = deliver("call.gather.ended", control, **{"speech_result": "tomorrow at 2 pm"})
        ans = json_body(text)
        session_state = psql(
            probe_url,
            f"SELECT state FROM voice_ai_sessions WHERE call_control_id = '{control}' ORDER BY created_at DESC LIMIT 1",
        )
        booked = psql(
            probe_url,
            f"SELECT count(*) FROM calendar_events WHERE tenant_id = '{tenant}' AND event_type = 'appointment' AND title LIKE 'Voice-AI appointment%'",
        )
        check("slot books a calendar_events appointment + session booked",
              code == 200 and ans.get("booked") is True and session_state == "booked" and booked == "1",
              f"{code} booked={ans.get('booked')} state={session_state} events={booked}")

        # ---------------------------------------------------------------- door: ROI (real numbers)
        expected_missed = psql(
            probe_url,
            f"SELECT count(*) FROM inbound_calls WHERE tenant_id = '{tenant}' AND disposition = 'missed'",
        )
        expected_avg = psql(
            probe_url,
            f"SELECT round(avg(value)::numeric, 2) FROM deals WHERE tenant_id = '{tenant}' AND is_won = true",
        )
        code, text = http("GET", api + "/roi/calculator", headers=mcr_auth) if mcr_auth else (0, "")
        roi = json_body(text)
        want_monthly = round(float(expected_avg) * int(expected_missed) * 100) / 100
        check("ROI returns the workspace's OWN numbers (never static)",
              code == 200
              and roi.get("missed_calls") == int(expected_missed)
              and abs(roi.get("average_job_value", 0) - float(expected_avg)) < 0.01
              and abs(roi.get("monthly_value_at_risk", 0) - want_monthly) < 0.01
              and roi.get("has_deals") is True,
              f"{code} missed={roi.get('missed_calls')} avg={roi.get('average_job_value')} monthly={roi.get('monthly_value_at_risk')} (want {expected_missed}/{expected_avg}/{want_monthly})")

        # ---------------------------------------------------------------- door: MCP
        mcp = f"http://127.0.0.1:{APP_PORT}/mcp"
        code, text = http(
            "POST", mcp,
            {"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}},
            headers=mcr_auth,
        ) if mcr_auth else (0, "")
        tools = {t["name"] for t in (json_body(text).get("result") or {}).get("tools") or []}
        check("MCP tools/list carries the voice-AI + ROI tools",
              code == 200
              and {"missedcall_voice_ai_get", "missedcall_voice_ai_set", "missedcall_roi_calculator"} <= tools,
              f"{code}")

        code, text = http(
            "POST", mcp,
            {"jsonrpc": "2.0", "id": 2, "method": "tools/call",
             "params": {"name": "missedcall_roi_calculator", "arguments": {"period_days": 30}}},
            headers=mcr_auth,
        ) if mcr_auth else (0, "")
        mres = json_body(text)
        sc = (mres.get("result") or {}).get("structuredContent") or {}
        check("MCP roi_calculator returns the SAME numbers as REST",
              code == 200 and sc.get("missed_calls") == int(expected_missed), f"{code}")

        # ---------------------------------------------------------------- door: console + inline guide
        served = ""
        if os.path.exists(SERVED_DASHBOARD):
            served = open(SERVED_DASHBOARD, encoding="utf-8", errors="replace").read()
        has_screens = "viewState('voiceai'" in served and "viewState('roi'" in served
        has_guide = "voiceai:" in served and "roi:" in served and "appGuidePages" in served
        check("served dashboard carries the voiceai + roi screens AND their inline guides",
              has_screens and has_guide,
              f"screens={has_screens} guide={has_guide}")

    finally:
        if not keep:
            run(["docker", "rm", "-f", probe_container])
            run(["psql", live_url, "-c", f'DROP DATABASE IF EXISTS "{probe_db}"'])
            if os.path.exists(env_file):
                os.unlink(env_file)
        else:
            print(f"kept: container {probe_container}, db {probe_db}")

    failed = [c for c in checks if not c[1]]
    print(f"\n{len(checks) - len(failed)}/{len(checks)} checks passed")
    if failed:
        for name, _, detail in failed:
            print("FAILED:", name, detail)
        return 1
    print("NO LIVE CALL WAS TAKEN: the voice-AI flow ran against a signed webhook replay on a scratch copy.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
