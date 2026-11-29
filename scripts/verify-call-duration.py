#!/usr/bin/env python3
"""Focused proof for MissedCall Respondr FIX 3 — call duration on hang-up (bus seq 3483).

Proves THREE behaviours on a COPY of the live DB, driving the REAL handler path:

  A. call start (intake-equivalent row, provider_call_id stored, duration NULL)
     then a signed Telnyx `call.hangup` -> end-minus-start lands on inbound_calls AND call_logs.
  B. the SAME hang-up replayed as a fresh signed delivery -> the value is UNCHANGED (idempotent).
  C. a hang-up carrying NO start_time -> duration stays NULL (never a negative).

The live app has 0 real calls; nothing here touches the live DB: every write lands in
probe_dur_<stamp>, dropped at the end. The probe runs the DEPLOYED image
(missedcallrespondr:latest) against that copy with a Telnyx signing key this run owns.
"""
import base64
import json
import re
import subprocess
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from cryptography.hazmat.primitives import serialization

LIVE_CONTAINER = "missedcallrespondr"
IMAGE = "missedcallrespondr:latest"
APP_PORT = 8973
CALLER = "+15555550222"
CALLED = "+15555550111"

checks = []


def check(name, ok, detail=""):
    checks.append((name, bool(ok), detail))
    print(("PASS  " if ok else "FAIL  ") + name + ((" — " + str(detail)) if detail else ""))
    return bool(ok)


def run(cmd, **kw):
    return subprocess.run(cmd, shell=isinstance(cmd, str), capture_output=True, text=True, **kw)


def psql(url, sql, tuple_only=False):
    args = ["psql", url, "-v", "ON_ERROR_STOP=1"]
    args += ["-tAc", sql] if tuple_only else ["-c", sql]
    out = run(args)
    if out.returncode != 0:
        raise RuntimeError(f"psql failed: {out.stderr.strip()}\nSQL: {sql[:200]}")
    return out.stdout.strip()


def http(method, url, body=None, headers=None, timeout=15):
    data = None
    hdrs = dict(headers or {})
    if isinstance(body, bytes):
        data = body
        hdrs.setdefault("Content-Type", "application/json")
    elif body is not None:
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


def docker_env(container):
    out = run(["docker", "inspect", "-f", "{{range .Config.Env}}{{println .}}{{end}}", container])
    if out.returncode != 0:
        raise SystemExit("cannot read container env: " + out.stderr)
    return [line for line in out.stdout.splitlines() if line.strip()]


def sign_telnyx(key, body_bytes, ts=None):
    ts = ts or str(int(time.time()))
    sig = base64.b64encode(key.sign(ts.encode() + b"|" + body_bytes)).decode()
    return ts, sig


def telnyx_post(api, key, payload, ts=None):
    body = json.dumps(payload, separators=(",", ":")).encode()
    ts, sig = sign_telnyx(key, body, ts=ts)
    return http(
        "POST", api + "/telnyx/webhook", body,
        headers={
            "Content-Type": "application/json",
            "telnyx-signature-ed25519": sig,
            "telnyx-timestamp": ts,
        },
    )


def intake_row(probe_url, tenant_id, provider_call_id):
    psql(
        probe_url,
        "WITH c AS (INSERT INTO inbound_calls "
        "(id, caller_number, called_number, call_time, disposition, tenant_id, provider, "
        " provider_call_id, created_at, updated_at) VALUES "
        f"(gen_random_uuid(), '{CALLER}', '{CALLED}', NOW(), 'missed', '{tenant_id}', 'telnyx', "
        f" '{provider_call_id}', NOW(), NOW()) RETURNING id, tenant_id) "
        "INSERT INTO call_logs (id, caller_number, called_number, disposition, tenant_id, call_id, "
        "provider_call_id, created_at) SELECT gen_random_uuid(), "
        f"'{CALLER}', '{CALLED}', 'missed', tenant_id, id, '{provider_call_id}', NOW() FROM c",
    )


def durations(probe_url, provider_call_id):
    return psql(
        probe_url,
        "SELECT (SELECT duration FROM inbound_calls WHERE provider_call_id="
        f"'{provider_call_id}'), "
        "(SELECT cl.duration FROM call_logs cl JOIN inbound_calls ic ON ic.id = cl.call_id "
        f"WHERE ic.provider_call_id='{provider_call_id}')",
        tuple_only=True,
    )


def main():
    keep = "--keep" in sys.argv
    stamp = time.strftime("%Y%m%d%H%M%S")
    probe_db = f"probe_dur_{stamp}"
    probe_container = f"probe_dur_{stamp}"

    env = docker_env(LIVE_CONTAINER)
    live_url = next((e.split("=", 1)[1] for e in env if e.startswith("DATABASE_URL=")), "")
    if not live_url:
        raise SystemExit("live container has no DATABASE_URL")
    m = re.match(r"(postgres://[^/]+)/([^?]+)", live_url)
    if not m:
        raise SystemExit("unexpected DATABASE_URL shape")
    base_url, live_db = m.group(1), m.group(2)
    probe_url = f"{base_url}/{probe_db}"

    print(f"live db: {live_db}   probe db: {probe_db}")
    psql(live_url, f'CREATE DATABASE "{probe_db}"')
    dmp = run(["bash", "-lc", f'pg_dump "{live_url}" | psql -q "{probe_url}"'])
    if dmp.returncode != 0:
        raise SystemExit("copy failed: " + dmp.stderr[-800:])

    telnyx_key = Ed25519PrivateKey.generate()
    telnyx_public_b64 = base64.b64encode(
        telnyx_key.public_key().public_bytes(
            encoding=serialization.Encoding.Raw, format=serialization.PublicFormat.Raw
        )
    ).decode()

    # Probe env: dead outbound channels (never a real send), probe DB, probe port, our signing key.
    env_file = f"/tmp/{probe_db}.env"
    fd = os_open = None
    import os
    if os.path.exists(env_file):
        os.unlink(env_file)
    fd = os.open(env_file, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, "w") as fh:
        for line in env:
            if line.startswith(("DATABASE_URL=", "PORT=", "TELNYX_PUBLIC_KEY=")):
                continue
            fh.write(line + "\n")

    run(["docker", "rm", "-f", probe_container])
    started = run([
        "docker", "run", "-d", "--name", probe_container, "--network", "host",
        "--env-file", env_file,
        "-e", f"DATABASE_URL={probe_url}",
        "-e", f"PORT={APP_PORT}",
        "-e", f"TELNYX_PUBLIC_KEY={telnyx_public_b64}",
        "-e", "TELNYX_API_BASE=http://127.0.0.1:9/",
        "-e", "TWILIO_API_BASE=http://127.0.0.1:9/",
        "-e", "EMAIL_API_URL=http://127.0.0.1:9/",
        "-e", "CORESWIFT_URL=http://127.0.0.1:9/",
        "-e", "FUNNELSWIFT_URL=http://127.0.0.1:9/",
        "-e", "EMAIL_SENDING_PAUSED=1",
        IMAGE,
    ])
    if started.returncode != 0:
        raise SystemExit("probe container did not start: " + started.stderr)

    api = f"http://127.0.0.1:{APP_PORT}/api/v1"
    for _ in range(60):
        code, _ = http("GET", api + "/health", timeout=2)
        if code == 200:
            break
        time.sleep(1)
    else:
        raise SystemExit("probe never healthy\n" + run(["docker", "logs", "--tail", "40", probe_container]).stdout)

    bin_sha = run(["docker", "exec", probe_container, "sha256sum", "/app/missedcallrespondr"]).stdout.split()[0]
    print("probe binary sha256:", bin_sha[:16])

    tenant_id = psql(probe_url, "SELECT tenant_id FROM users WHERE lower(email)='swiftsoftware143@yahoo.com' LIMIT 1", tuple_only=True)
    if not tenant_id:
        raise SystemExit("no owner tenant in the probe copy")

    try:
        # ---------------------------------------------------------------- A. start -> end -> duration
        intake_row(probe_url, tenant_id, "dur:A1")
        before = durations(probe_url, "dur:A1")
        check("A. intake-equivalent row stored provider_call_id and duration NULL",
              before.strip() == "|", f"durations='{before}'")

        code, _ = telnyx_post(api, telnyx_key, {
            "data": {"event_type": "call.hangup", "payload": {
                "call_control_id": "dur:A1",
                "start_time": "2026-11-29T20:00:00.000Z",
                "end_time": "2026-11-29T20:02:05.000Z"}}})
        after = durations(probe_url, "dur:A1")
        check("A. a signed Telnyx hang-up writes end-minus-start (125s) to the call AND its log",
              code == 200 and after.strip() == "125|125", f"http={code} durations='{after}'")

        # ---------------------------------------------------------------- B. idempotent replay
        # A RETRY: same logical callback, re-signed with a FRESH timestamp (Telnyx re-signs on every
        # retry), so it passes the replay guard and reaches finish_call a second time.
        code, _ = telnyx_post(api, telnyx_key, {
            "data": {"event_type": "call.hangup", "payload": {
                "call_control_id": "dur:A1",
                "start_time": "2026-11-29T20:00:00.000Z",
                "end_time": "2026-11-29T20:02:05.000Z"}}}, ts=str(int(time.time()) + 2))
        replay = durations(probe_url, "dur:A1")
        rows = psql(probe_url, "SELECT count(*) FROM inbound_calls WHERE provider_call_id='dur:A1'", tuple_only=True)
        check("B. replaying the SAME hang-up leaves the duration UNCHANGED (idempotent)",
              code == 200 and replay.strip() == "125|125" and rows.strip() == "1",
              f"http={code} durations='{replay}' rows={rows}")

        # ---------------------------------------------------------------- C. no start -> null
        intake_row(probe_url, tenant_id, "dur:C1")
        code, _ = telnyx_post(api, telnyx_key, {
            "data": {"event_type": "call.hangup", "payload": {
                "call_control_id": "dur:C1",
                "end_time": "2026-11-29T20:02:05.000Z"}}})
        nostart = durations(probe_url, "dur:C1")
        check("C. a hang-up with NO start_time leaves duration NULL (never negative)",
              code == 200 and nostart.strip() == "|", f"http={code} durations='{nostart}'")
    finally:
        if not keep:
            run(["docker", "rm", "-f", probe_container])
            run(["psql", live_url, "-c", f'DROP DATABASE IF EXISTS "{probe_db}"'])
            import os
            if os.path.exists(env_file):
                os.unlink(env_file)
        else:
            print(f"kept: container {probe_container}, db {probe_db}")

    failed = [c for c in checks if not c[1]]
    print(f"\n{len(checks) - len(failed)}/{len(checks)} checks passed")
    for name, _, detail in failed:
        print("FAILED:", name, detail)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
