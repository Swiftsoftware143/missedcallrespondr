#!/usr/bin/env python3
"""
verify-coreswift-mapping.py — proof for MissedCall Respondr's Zapier-style field mapping on the
CoreSwift lead push (kanban t_5bd8a3ab; the feature itself shipped under t_25b9a7b8).

Nothing here touches the live databases: BOTH sides run from a COPY.

  * hub   = a copy of `coreswift_crm`, booted with the REAL CoreSwift release binary on a free port
            (EMAIL_SENDING_PAUSED=1, portfolio outbox emptied, INTERNAL_SYNC_KEY randomised so no
            background tick can reach a live sibling app),
  * spoke = a copy of `missedcallrespondr`, booted with this app's release binary on a free port, its
            copied CoreSwift credentials deactivated and the retry queue emptied BEFORE the first arm
            (a copied key would otherwise push probe traffic into the live hub).

Scenarios (each prints PASS/FAIL):
  ROUND-TRIP — PUT /api/v1/integrations/coreswift/sync accepts list_id:"" (the console's "No list"),
               stores the mapping, status returns it, a duplicate rule is collapsed, a rule naming an
               unknown source is dropped, a non-array `mapping` is refused in words, the 30-rule cap
               and the 80-char side cap hold, and a PUT that omits `mapping` does not wipe it.
  MANUAL     — a manual push carrying fields.company_size=999 lands on the hub as the auto-created
               custom field "Employee Count" = 999, while the rule aimed at `company` does NOT
               overwrite the company the caller supplied.
  CAPTURE_LEADS    — POST /api/v1/leads with custom_fields {"company_size":6363} lands the hub
                     contact's "Employee Count" = 6363 AND the lead row's jsonb holds 6363.
  CAPTURE_CONTACTS — POST /api/v1/contacts with custom_fields {"company_size":6464} lands the hub
                     field = 6464 AND auto-creates the company_size definition + value (the editor's
                     `field:` dropdown will list it).
  REFUSAL          — a non-object custom_fields answers 400 in words; an unknown key is accepted.

The capture doors skip reserved/harness addresses, so the capture arms use non-harness proof
domains.

Usage: python3 scripts/verify-coreswift-mapping.py
Run from the app repo root. Exit 0 only if every check passes; always drops its scratch DBs.
"""

import json
import os
import re
import signal
import socket
import subprocess
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
import uuid

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SPOKE_BIN = os.path.join(REPO, "target", "release", "missedcallrespondr")
HUB_BIN = "/opt/swift/apps/CoreSwift-CRM/target/release/crm-swift"
SPOKE_CONTAINER = "missedcallrespondr"
HUB_CONTAINER = "coreswiftcrm"
PROBE_EMAIL_PREFIX = "probe-t-5bd8a3ab"

PROCS = []
DBS = []  # (db_name, admin_dsn)
RESULTS = []


def sh(cmd, **kw):
    return subprocess.run(cmd, capture_output=True, text=True, **kw)


def container_env(container):
    out = subprocess.run(
        ["docker", "exec", container, "sh", "-c", 'tr "\\0" "\\n" < /proc/1/environ'],
        capture_output=True, text=True, check=True,
    ).stdout
    env = {}
    for line in out.splitlines():
        if "=" in line:
            k, _, v = line.partition("=")
            env[k] = v
    return env


def dsn_for(base_dsn, db):
    """postgres://user:pass@host:port/name -> same DSN pointed at `db`."""
    p = urllib.parse.urlparse(base_dsn)
    return p._replace(path="/" + db).geturl()


def psql(dsn, sql):
    r = subprocess.run(["psql", dsn, "-tA", "-v", "ON_ERROR_STOP=1", "-c", sql],
                       capture_output=True, text=True)
    if r.returncode != 0:
        print("FATAL: SQL failed:", r.stderr.strip()[:800])
        print("--", sql[:300])
        bail("SQL failure")
    return r.stdout.strip()


def copy_db(target, source_dsn, admin_dsn):
    psql(admin_dsn, f'DROP DATABASE IF EXISTS "{target}" WITH (FORCE)')
    psql(admin_dsn, f'CREATE DATABASE "{target}"')
    dump = subprocess.run(["pg_dump", source_dsn], capture_output=True, text=True)
    if dump.returncode != 0:
        bail("pg_dump failed: " + dump.stderr[-1500:])
    load = subprocess.run(["psql", dsn_for(admin_dsn, target), "-q", "-v", "ON_ERROR_STOP=1"],
                          input=dump.stdout, capture_output=True, text=True)
    if load.returncode != 0:
        bail("restore failed: " + load.stderr[-1500:])
    DBS.append((target, admin_dsn))


def bail(msg):
    print("FATAL:", msg)
    for p in PROCS:
        try:
            p.send_signal(signal.SIGTERM)
            p.wait(timeout=10)
        except Exception:
            try:
                p.kill()
            except Exception:
                pass
    for db, admin in DBS:
        subprocess.run(["psql", admin, "-tA", "-c",
                        f'DROP DATABASE IF EXISTS "{db}" WITH (FORCE)'],
                       capture_output=True, text=True)
    sys.exit(2)


def free_port():
    s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    s.bind(("127.0.0.1", 0))
    p = s.getsockname()[1]
    s.close()
    return p


def http(method, url, token=None, body=None, timeout=30):
    data = json.dumps(body).encode() if body is not None else None
    req = urllib.request.Request(url, data=data, method=method)
    req.add_header("Content-Type", "application/json")
    if token:
        req.add_header("Authorization", f"Bearer {token}")
    try:
        with urllib.request.urlopen(req, timeout=timeout) as r:
            return r.status, json.loads(r.read().decode() or "{}")
    except urllib.error.HTTPError as e:
        raw = e.read().decode(errors="replace")
        try:
            return e.code, json.loads(raw or "{}")
        except json.JSONDecodeError:
            return e.code, {"raw": raw}
    except urllib.error.URLError as e:
        bail(f"cannot reach {url}: {e}")


def check(name, ok, detail=""):
    RESULTS.append((name, ok, detail))
    print(f"  [{'PASS' if ok else 'FAIL'}] {name}" + (f" — {detail}" if detail else ""))


def wait_ready(base, timeout=90):
    t0 = time.time()
    while time.time() - t0 < timeout:
        for path in ("/api/v1/health", "/api/health", "/health"):
            try:
                with urllib.request.urlopen(f"{base}{path}", timeout=3) as r:
                    if r.status < 500:
                        return True
            except urllib.error.HTTPError as e:
                if e.code < 500:
                    return True
            except Exception:
                pass
        time.sleep(1)
    return False


def wait_for(fn, timeout, interval=1.0):
    t0 = time.time()
    while time.time() - t0 < timeout:
        v = fn()
        if v:
            return v
        time.sleep(interval)
    return None


def main():
    import base64
    import hashlib
    import hmac

    spoke_live = container_env(SPOKE_CONTAINER)
    hub_live = container_env(HUB_CONTAINER)
    spoke_dsn = spoke_live["DATABASE_URL"]
    hub_dsn = hub_live["DATABASE_URL"]

    tag = os.getpid()
    hub_db = f"cs_map_hub_{tag}"
    spoke_db = f"cs_map_spoke_{tag}"
    hub_admin = dsn_for(hub_dsn, "postgres")
    spoke_admin = dsn_for(spoke_dsn, "postgres")
    hub_copy = dsn_for(hub_dsn, hub_db)
    spoke_copy = dsn_for(spoke_dsn, spoke_db)
    hub_port, spoke_port = free_port(), free_port()
    hub_url = f"http://127.0.0.1:{hub_port}"
    spoke_base = f"http://127.0.0.1:{spoke_port}"

    print(f"hub db {hub_db} / spoke db {spoke_db} (both COPIES of the live databases)")
    copy_db(hub_db, hub_dsn, hub_admin)
    copy_db(spoke_db, spoke_dsn, spoke_admin)

    # ── the probe hub must not act on the live world ──────────────────────────
    psql(hub_copy, "DELETE FROM portfolio_sync_outbox")
    hub_env = dict(hub_live)
    hub_env.update({
        "DATABASE_URL": hub_copy,
        "APP_HOST": "127.0.0.1",
        "APP_PORT": str(hub_port),
        "EMAIL_SENDING_PAUSED": "1",
        # A copied outbox row must never reach a live sibling app: the key it would present is wrong.
        "INTERNAL_SYNC_KEY": f"probe-not-a-key-{uuid.uuid4()}",
        "RUST_LOG": "warn",
    })
    hub_log = open(f"/tmp/{hub_db}.boot.log", "w")
    hub_proc = subprocess.Popen([HUB_BIN], env=hub_env, cwd=os.path.dirname(HUB_BIN),
                                stdout=hub_log, stderr=subprocess.STDOUT)
    PROCS.append(hub_proc)
    if not wait_ready(hub_url):
        bail("probe hub did not become ready: " + open(hub_log.name).read()[-2000:])
    print(f"probe hub ready on {hub_url} (real CoreSwift release binary)")

    # ── the probe spoke must not push with any copied credential ──────────────
    psql(spoke_copy, "UPDATE provider_keys SET is_active=false WHERE provider='coreswift'")
    psql(spoke_copy, "DELETE FROM coreswift_push_queue")

    # Scratch hub workspace (a copy of the hub DB: no mail can leave, EMAIL_SENDING_PAUSED=1).
    code, reg = http("POST", f"{hub_url}/api/auth/register", body={
        "name": "Probe Mapping",
        "email": f"{PROBE_EMAIL_PREFIX}-hub@swiftsoftware.com",
        "account_name": f"probe-mapping-{PROBE_EMAIL_PREFIX}-{tag}",
        "password": f"Probe-Map-{tag}-Aa1",
    })
    if code != 201 or not reg.get("api_key"):
        bail(f"probe hub workspace could not be created: {code} {reg}")
    hub_key = reg["api_key"]["key"] if isinstance(reg["api_key"], dict) else reg["api_key"]
    if not isinstance(hub_key, str) or not hub_key:
        bail(f"probe hub workspace returned no usable key: {reg}")
    print(f"probe hub workspace {reg['account']['id']} minted")

    # Probe spoke identity: a real (user, tenant) pair from the copy.
    row = psql(spoke_copy,
               "SELECT u.id || '|' || u.tenant_id || '|' || coalesce(u.email,'') "
               "FROM users u JOIN tenants t ON t.id = u.tenant_id "
               "ORDER BY u.created_at LIMIT 1")
    if not row or "|" not in row:
        bail("no user/tenant pair in the spoke copy")
    user, aid, user_email = row.split("|", 2)

    spoke_env = dict(spoke_live)
    scratch = os.environ.get("TMPDIR") or "/tmp"
    spoke_env.update({
        "DATABASE_URL": spoke_copy,
        "HOST": "127.0.0.1",
        "PORT": str(spoke_port),
        "EMAIL_SENDING_PAUSED": "1",
        "CORESWIFT_URL": hub_url,
        "MCP_AUDIT_PATH": os.path.join(scratch, f"mcp-audit-{tag}.log"),
        "RUST_LOG": "warn",
    })
    spoke_log = open(f"/tmp/{spoke_db}.boot.log", "w")
    spoke_proc = subprocess.Popen(["stdbuf", "-oL", "-eL", SPOKE_BIN], env=spoke_env, cwd=REPO,
                                  stdout=spoke_log, stderr=subprocess.STDOUT)
    PROCS.append(spoke_proc)
    if not wait_ready(spoke_base):
        bail("probe spoke did not become ready: " + open(spoke_log.name).read()[-2000:])
    print(f"probe spoke ready on {spoke_base} (this app's release binary)")

    # ── helpers ──────────────────────────────────────────────────────────────
    def b64url(b):
        return base64.urlsafe_b64encode(b).rstrip(b"=").decode()

    def make_jwt(secret, sub, aid_, email, role="account_owner"):
        header = {"alg": "HS256", "typ": "JWT"}
        now = int(time.time())
        payload = {"sub": sub, "email": email, "aid": aid_, "role": role,
                   "iat": now, "exp": now + 3600}
        enc = lambda d: b64url(json.dumps(d, separators=(",", ":")).encode())
        signing = f"{enc(header)}.{enc(payload)}"
        sig = hmac.new(secret.encode(), signing.encode(), hashlib.sha256).digest()
        return f"{signing}.{b64url(sig)}"

    token = make_jwt(spoke_live["JWT_SECRET"], user, aid, user_email)

    # The key is stored through the app's own encrypt path, pointed at the PROBE hub.
    code, resp = http("POST", f"{spoke_base}/api/v1/provider-keys", token, {
        "provider": "coreswift",
        "api_key": hub_key,
        "base_url": hub_url,
    })
    check("probe: spoke stores the scratch hub key", code in (200, 201),
          f"code={code} resp={resp}")
    if code not in (200, 201):
        bail("no probe credential on the spoke; nothing further can be proved")

    def hub_company(email):
        return psql(hub_copy,
                    f"SELECT coalesce(company,'') FROM contacts "
                    f"WHERE lower(email)=lower('{email}') LIMIT 1")

    def hub_field(email, label):
        # The hub lower-cases the custom field LABEL before provisioning, so read case-insensitively.
        return psql(hub_copy,
                    "SELECT coalesce(v.value,'') FROM contacts c "
                    "JOIN contact_field_values v ON v.contact_id = c.id "
                    "JOIN contact_custom_fields f ON f.id = v.field_id "
                    f"WHERE lower(c.email)=lower('{email}') AND lower(f.label)=lower('{label}') "
                    "LIMIT 1")

    def stored_mapping():
        raw = psql(spoke_copy,
                   "SELECT coalesce(value->'mapping','[]')::text FROM tenant_settings "
                   f"WHERE tenant_id='{aid}' AND key='coreswift_sync'")
        try:
            return json.loads(raw or "[]")
        except Exception:
            return None

    sync_url = f"{spoke_base}/api/v1/integrations/coreswift/sync"

    # ── ROUND-TRIP ───────────────────────────────────────────────────────────
    mapping = [
        {"from": "field:company_size", "to": "Employee Count"},
        {"from": "field:company_size", "to": "company"},
        {"from": "field:company_size", "to": "Employee Count"},  # duplicate -> collapsed
        {"from": "not-a-source", "to": "Ignored"},               # unknown source -> dropped
    ]
    code, resp = http("PUT", sync_url, token, {
        "enabled": True, "list_id": "", "tags": [], "mapping": mapping,
    })
    sync = (resp or {}).get("sync", {}) if isinstance(resp, dict) else {}
    want = [{"from": "field:company_size", "to": "Employee Count"},
            {"from": "field:company_size", "to": "company"}]
    check("ROUND-TRIP: switch write with list_id:\"\" answers 200 (the console's No list)", code == 200,
          f"code={code} resp={resp}")
    check("ROUND-TRIP: duplicate collapsed, unknown source dropped",
          sync.get("mapping") == want, f"mapping={sync.get('mapping')}")
    code, status = http("GET", f"{spoke_base}/api/v1/integrations/coreswift/status", token)
    check("ROUND-TRIP: status returns the saved mapping",
          code == 200 and status.get("sync", {}).get("mapping") == sync.get("mapping"),
          f"status.sync={status.get('sync')}")
    check("ROUND-TRIP: mapping persisted in tenant_settings",
          stored_mapping() == sync.get("mapping"), f"stored={stored_mapping()}")

    code, resp = http("PUT", sync_url, token, {
        "enabled": True, "list_id": "", "tags": [], "mapping": "not-a-list",
    })
    err = json.dumps(resp)
    check("ROUND-TRIP: a non-array mapping is refused in words",
          code == 400 and "mapping" in err, f"code={code} resp={resp}")

    code, _ = http("PUT", sync_url, token, {"enabled": True, "list_id": "", "tags": []})
    code2, status = http("GET", f"{spoke_base}/api/v1/integrations/coreswift/status", token)
    check("ROUND-TRIP: a PUT that omits mapping does not wipe it",
          code == 200 and status.get("sync", {}).get("mapping") == want,
          f"mapping={status.get('sync', {}).get('mapping')}")

    # Caps: the two over-long rules sit FIRST so the 80-char clamp is actually exercised, then 33 more
    # rules push the list past the 30-rule ceiling.
    many = [
        {"from": "name", "to": "x" * 100},
        {"from": "field:" + "y" * 100, "to": "Long Source"},
    ] + [{"from": "field:company_size", "to": f"Field {i}"} for i in range(33)]
    code, resp = http("PUT", sync_url, token, {
        "enabled": True, "list_id": "", "tags": [], "mapping": many,
    })
    capped = (resp or {}).get("sync", {}).get("mapping") if isinstance(resp, dict) else None
    check("ROUND-TRIP: 30-rule cap holds", code == 200 and len(capped or []) == 30,
          f"code={code} rules={len(capped or [])}")
    check("ROUND-TRIP: 80-char side cap holds",
          code == 200 and bool(capped)
          and len(capped[0].get("to", "")) == 80 and len(capped[1].get("from", "")) == 80,
          f"to={len(capped[0].get('to', '')) if capped else 0} "
          f"from={len(capped[1].get('from', '')) if capped and len(capped) > 1 else 0}")

    # Re-arm the mapping the scenario arms read.
    code, resp = http("PUT", sync_url, token, {
        "enabled": True, "list_id": "", "tags": [], "mapping": mapping,
    })
    check("ROUND-TRIP: mapping re-armed for the push arms", code == 200, f"code={code}")

    # ── MANUAL ───────────────────────────────────────────────────────────────
    manual_email = f"{PROBE_EMAIL_PREFIX}-manual@swiftsoftware.com"
    code, resp = http("POST", f"{spoke_base}/api/v1/integrations/coreswift/push", token, {
        "name": "Probe Mapping",
        "email": manual_email,
        "phone": "+1 305 555 0142",
        "company": "Captured Co",
        "fields": {"company_size": 999},
    })
    check("MANUAL: push answers 200", code == 200, f"code={code} resp={resp}")
    got = wait_for(lambda: hub_field(manual_email, "Employee Count"), 20)
    check("MANUAL: field:company_size landed as a hub custom field 'Employee Count' = 999",
          got == "999", f"value={got!r}")
    check("MANUAL: company kept the capture's own value (mapping never overwrites)",
          hub_company(manual_email) == "Captured Co", f"company={hub_company(manual_email)!r}")

    # ── CAPTURE (the one-shot doors) ─────────────────────────────────────────
    # Arm a single mapping so the capture arms prove field:company_size -> "Employee Count".
    code, resp = http("PUT", sync_url, token, {
        "enabled": True, "list_id": "", "tags": [], "mapping": [
            {"from": "field:company_size", "to": "Employee Count"},
        ],
    })
    check("CAPTURE: single-rule mapping armed", code == 200, f"code={code}")

    # CAPTURE_LEADS: POST /api/v1/leads with custom_fields {"company_size":6363}.
    lead_email = f"{PROBE_EMAIL_PREFIX}-lead@probe-t-19e2157f-proof.com"
    code, lead = http("POST", f"{spoke_base}/api/v1/leads", token, {
        "name": "Probe Lead One-Shot",
        "phone": "+13055550144",
        "email": lead_email,
        "source": "probe",
        "custom_fields": {"company_size": 6363},
    })
    lead_id = lead.get("id") if isinstance(lead, dict) else None
    check("CAPTURE_LEADS: lead create with custom_fields answers 200", code == 200 and lead_id,
          f"code={code} resp={lead}")
    got = wait_for(lambda: hub_field(lead_email, "Employee Count"), 40)
    check("CAPTURE_LEADS: field:company_size landed as hub field 'Employee Count' = 6363",
          got == "6363", f"value={got!r}")
    lead_jsonb = psql(spoke_copy,
                      f"SELECT coalesce(custom_fields->>'company_size','') FROM leads WHERE id = '{lead_id}'") if lead_id else ""
    check("CAPTURE_LEADS: the lead row's jsonb holds the answer", lead_jsonb == "6363",
          f"jsonb={lead_jsonb!r}")

    # CAPTURE_CONTACTS: POST /api/v1/contacts with custom_fields {"company_size":6464}.
    # Make the auto-create assertion deterministic: remove any pre-existing company_size definition
    # from the scratch copy (this is a COPY, never the live database).
    psql(spoke_copy,
         "DELETE FROM contact_field_values WHERE field_id IN "
         f"(SELECT id FROM contact_custom_fields WHERE tenant_id='{aid}' AND lower(field_name)='company_size')")
    psql(spoke_copy,
         f"DELETE FROM contact_custom_fields WHERE tenant_id='{aid}' AND lower(field_name)='company_size'")
    pre = psql(spoke_copy,
               f"SELECT count(*) FROM contact_custom_fields WHERE tenant_id='{aid}' AND lower(field_name)='company_size'")
    cap_email = f"{PROBE_EMAIL_PREFIX}-contact@probe-t-19e2157f-proof.com"
    code, contact = http("POST", f"{spoke_base}/api/v1/contacts", token, {
        "name": "Probe Contact One-Shot",
        "phone": "+13055550145",
        "email": cap_email,
        "company": "One-Shot Co",
        "custom_fields": {"company_size": 6464},
    })
    contact_id = contact.get("id") if isinstance(contact, dict) else None
    check("CAPTURE_CONTACTS: contact create with custom_fields answers 200", code == 200 and contact_id,
          f"code={code} resp={contact}")
    got = wait_for(lambda: hub_field(cap_email, "Employee Count"), 40)
    check("CAPTURE_CONTACTS: field:company_size landed as hub field 'Employee Count' = 6464",
          got == "6464", f"value={got!r}")
    post_def = psql(spoke_copy,
                    f"SELECT count(*) FROM contact_custom_fields WHERE tenant_id='{aid}' AND lower(field_name)='company_size'")
    check("CAPTURE_CONTACTS: company_size definition auto-created",
          pre == "0" and post_def == "1", f"pre={pre} post={post_def}")
    if contact_id:
        val = psql(spoke_copy,
                   "SELECT coalesce(v.value,'') FROM contact_field_values v "
                   "JOIN contact_custom_fields f ON f.id = v.field_id "
                   f"WHERE v.contact_id = '{contact_id}' AND lower(f.field_name) = 'company_size'")
    else:
        val = ""
    check("CAPTURE_CONTACTS: contact_field_values holds the answer", val == "6464", f"value={val!r}")

    # REFUSAL: a non-object custom_fields is a 400 in words; unknown keys are data, not an error.
    code, resp = http("POST", f"{spoke_base}/api/v1/leads", token, {
        "name": "Probe Refusal",
        "phone": "+13055550146",
        "custom_fields": [1, 2],
    })
    check("REFUSAL: a non-object custom_fields answers 400 in words",
          code == 400 and "custom_fields" in json.dumps(resp), f"code={code} resp={resp}")
    code, resp = http("POST", f"{spoke_base}/api/v1/leads", token, {
        "name": "Probe Unknown Key",
        "phone": "+13055550147",
        "custom_fields": {"totally_new_key": "x"},
    })
    check("REFUSAL: an unknown key is accepted (data, not an error)", code == 200,
          f"code={code} resp={resp}")

    # ── teardown ─────────────────────────────────────────────────────────────
    for proc in (spoke_proc, hub_proc):
        proc.send_signal(signal.SIGTERM)
        try:
            proc.wait(timeout=15)
        except subprocess.TimeoutExpired:
            proc.kill()
    spoke_log.close()
    hub_log.close()
    psql(spoke_admin, f'DROP DATABASE IF EXISTS "{spoke_db}" WITH (FORCE)')
    psql(hub_admin, f'DROP DATABASE IF EXISTS "{hub_db}" WITH (FORCE)')
    DBS.clear()
    print("teardown: both binaries stopped, both scratch databases dropped")

    fails = [n for n, ok, _ in RESULTS if not ok]
    print()
    for n, ok, d in RESULTS:
        print(f"{'PASS' if ok else 'FAIL'}  {n}" + (f"  ({d})" if d else ""))
    print(f"RESULT: {'PASS' if not fails else 'FAIL'} ({len(RESULTS) - len(fails)}/{len(RESULTS)} checks)")
    sys.exit(0 if not fails else 1)


if __name__ == "__main__":
    main()
