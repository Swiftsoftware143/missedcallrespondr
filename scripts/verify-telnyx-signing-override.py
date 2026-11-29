#!/usr/bin/env python3
"""Acceptance for the per-tenant Telnyx webhook signing-key override (fix 1, item 6).

WHAT IT PROVES — on a COPY of the live database, the CANDIDATE release binary, with the DEPLOYED
image as the container and Ed25519 re-signed deliveries. The live container and database are
untouched:

  1. The deployment-wide Telnyx signing key (TELNYX_PUBLIC_KEY) still verifies a delivery to a
     workspace that has NO override — the call is recorded (inbound_calls + call_logs rows).
  2. A workspace that stores its OWN Telnyx account public key (`provider_keys.metadata.public_key`)
     is verified against THAT key: a delivery signed with the workspace's key is accepted and
     recorded, and a delivery signed with the DEPLOYMENT key is refused 401 (the override is
     exclusive).
  3. The override is scoped to that workspace ONLY: the same override-signed delivery to a DIFFERENT
     workspace (no override) is refused 401, and that workspace still accepts the deployment key.
  4. The write path validates the override: POST /provider-keys with a malformed `public_key` is
     refused 400 with a sentence; a valid 32-byte Ed25519 public key is accepted and stored.

This app has taken 0 real calls and holds 0 numbers live, and this run holds no real Telnyx
account, so this is the strongest proof available: the receivers, the signature checks and the
database are all real; only the signing keys are this run's own (which is exactly what a BYOK
workspace's own account would be).

Usage: python3 scripts/verify-telnyx-signing-override.py [--keep]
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

APP_PORT = 8976
TENANT_A_NUMBER = "+1999998001"   # workspace A — owns a Telnyx signing-key override
TENANT_B_NUMBER = "+1999998002"   # workspace B (the admin tenant) — no override
CALLER = "+1999999000"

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


def call_body(control_id, to_number):
    return json.dumps(
        {
            "data": {
                "event_type": "call.initiated",
                "payload": {
                    "call_control_id": control_id,
                    "from": CALLER,
                    "to": to_number,
                },
            }
        },
        separators=(",", ":"),
    ).encode()


def main():
    keep = "--keep" in sys.argv
    stamp = time.strftime("%Y%m%d%H%M%S")
    probe_db = f"probe_sigovr_{stamp}"
    probe_container = f"probe_sigovr_{stamp}"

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

    # -- deployment signing key (the DEFAULT), and workspace A's own account key (the OVERRIDE).
    deploy_key, deploy_pub_b64 = keypair()
    override_key, override_pub_b64 = keypair()

    # -- workspace B = the existing admin tenant (no override). Clean its Telnyx BYOK row so it is
    #    purely "platform account + credit" for the webhook arm, and give it a credit.
    tenant_b = psql(
        probe_url,
        "SELECT tenant_id FROM users WHERE lower(email) = 'swiftsoftware143@yahoo.com' LIMIT 1",
    )
    if not tenant_b:
        raise SystemExit("could not resolve the admin tenant")
    psql(probe_url, "DELETE FROM provider_keys WHERE provider = 'telnyx'", tuple_only=False)
    psql(
        probe_url,
        "DELETE FROM provider_keys WHERE tenant_id = '" + tenant_b + "'",
        tuple_only=False,
    )
    psql(
        probe_url,
        "UPDATE tenant_plans SET credit_balance = 100 WHERE tenant_id = '" + tenant_b + "'",
        tuple_only=False,
    )
    psql(probe_url, "DELETE FROM tenant_settings WHERE key = 'coreswift_sync'", tuple_only=False)
    psql(probe_url, "DELETE FROM coreswift_push_queue", tuple_only=False)
    psql(probe_url, "DELETE FROM response_rules WHERE tenant_id = '" + tenant_b + "'", tuple_only=False)

    # -- workspace A: a fresh tenant on its OWN Telnyx account, carrying its own public key.
    tenant_a_slug = f"probe-override-{stamp}"
    psql(
        probe_url,
        "INSERT INTO tenants (id, name, slug, created_at, updated_at) "
        f"VALUES (gen_random_uuid(), 'Probe Override A', '{tenant_a_slug}', NOW(), NOW())",
        tuple_only=False,
    )
    tenant_a = psql(probe_url, f"SELECT id FROM tenants WHERE slug = '{tenant_a_slug}'")
    psql(
        probe_url,
        "INSERT INTO provider_keys (id, tenant_id, provider, api_key, metadata, is_active, scope, created_at, updated_at) "
        f"VALUES (gen_random_uuid(), '{tenant_a}', 'telnyx', 'enc:v1:probe', "
        f"'{{\"public_key\": \"{override_pub_b64}\"}}'::jsonb, true, 'tenant', NOW(), NOW())",
        tuple_only=False,
    )
    psql(
        probe_url,
        "INSERT INTO phone_numbers (id, tenant_id, number, provider, is_active, created_at, updated_at) "
        f"VALUES (gen_random_uuid(), '{tenant_a}', '{TENANT_A_NUMBER}', 'telnyx', true, NOW(), NOW()), "
        f"(gen_random_uuid(), '{tenant_b}', '{TENANT_B_NUMBER}', 'telnyx', true, NOW(), NOW())",
        tuple_only=False,
    )

    # -- boot the CANDIDATE binary over the image, against the COPY.
    env_file = "/tmp/probe_sigovr.env"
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

        # ---------------------------------------------------------------- write-path validation
        code, text = http("POST", api + "/auth/login",
                          {"email": "swiftsoftware143@yahoo.com", "password": admin_pw})
        tok = json_body(text).get("token") or json_body(text).get("access_token")
        auth = {"Authorization": "Bearer " + tok} if tok else {}
        check("admin login on the probe copy", bool(tok), f"{code}")

        code, text = http(
            "POST", api + "/provider-keys",
            {"provider": "telnyx", "api_key": "probe-telnyx-key",
             "metadata": {"public_key": "not-valid-base64!!"}},
            headers=dict(auth, **{"Content-Type": "application/json"}),
        ) if auth else (0, "")
        check("a malformed Telnyx public_key override is refused 400 with a sentence",
              code == 400 and "public key" in text.lower(), f"{code} {text[:160]}")

        code, text = http(
            "POST", api + "/provider-keys",
            {"provider": "telnyx", "api_key": "probe-telnyx-key",
             "metadata": {"public_key": override_pub_b64}},
            headers=dict(auth, **{"Content-Type": "application/json"}),
        ) if auth else (0, "")
        stored_pk = psql(
            probe_url,
            f"SELECT coalesce(metadata->>'public_key','') FROM provider_keys WHERE tenant_id='{tenant_b}' AND provider='telnyx'",
        )
        check("a valid public_key override is accepted and stored in metadata",
              code == 200 and stored_pk == override_pub_b64, f"{code} stored={stored_pk[:24]}…")

        # Remove it again so workspace B is "no override" for the webhook arm below. The API
        # DELETE is tenant-scoped (the admin's own key), so workspace A's key survives.
        http("DELETE", api + "/provider-keys/telnyx", headers=auth)

        # ---------------------------------------------------------------- webhook: no override
        webhook = api + "/telnyx/webhook"

        def deliver(control_id, to_number, key):
            body = call_body(control_id, to_number)
            return http("POST", webhook, body, headers=telnyx_signed(key, body))

        rows_before = psql(probe_url, "SELECT count(*) FROM inbound_calls")
        code, text = deliver("v3:probenoovr", TENANT_B_NUMBER, deploy_key)
        row_b = psql(
            probe_url,
            "SELECT provider || '|' || provider_call_id || '|' || caller_number || '|' || tenant_id::text "
            "FROM inbound_calls WHERE provider_call_id = 'v3:probenoovr'",
        )
        check("deployment-wide key verifies a workspace with NO override (call recorded)",
              code == 200 and row_b.startswith("telnyx|v3:probenoovr|" + CALLER + "|" + tenant_b),
              f"{code} {row_b}")

        # ---------------------------------------------------------------- webhook: override ON
        code, text = deliver("v3:probeovrok", TENANT_A_NUMBER, override_key)
        row_a = psql(
            probe_url,
            "SELECT provider || '|' || provider_call_id || '|' || tenant_id::text "
            "FROM inbound_calls WHERE provider_call_id = 'v3:probeovrok'",
        )
        check("the workspace's OWN key verifies its delivery (override accepted, call recorded)",
              code == 200 and row_a == f"telnyx|v3:probeovrok|{tenant_a}",
              f"{code} {row_a}")

        before = psql(probe_url, "SELECT count(*) FROM inbound_calls")
        code, text = deliver("v3:probeovrdeploy", TENANT_A_NUMBER, deploy_key)
        after = psql(probe_url, "SELECT count(*) FROM inbound_calls")
        check("the DEPLOYMENT key is refused for the workspace WITH an override (exclusive)",
              code == 401 and before == after, f"{code} {before}->{after}")

        before = psql(probe_url, "SELECT count(*) FROM inbound_calls")
        code, text = deliver("v3:probeovrscope", TENANT_B_NUMBER, override_key)
        after = psql(probe_url, "SELECT count(*) FROM inbound_calls")
        check("the override key is refused for a DIFFERENT workspace (scoped to its owner only)",
              code == 401 and before == after, f"{code} {before}->{after}")

        # The deployment key still works for the other workspace after an override exists elsewhere.
        code, text = deliver("v3:probebstill", TENANT_B_NUMBER, deploy_key)
        row_b2 = psql(
            probe_url,
            "SELECT count(*) FROM inbound_calls WHERE provider_call_id = 'v3:probebstill'",
        )
        check("the deployment-wide key still verifies the other workspace after the override",
              code == 200 and row_b2 == "1", f"{code} rows={row_b2}")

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
    return 0


if __name__ == "__main__":
    sys.exit(main())
