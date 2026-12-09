#!/usr/bin/env python3
"""
verify-campaign-crm-mapping.py — proof for kanban t_b15aa058: each campaign names the CoreSwift LIST
it lands in, and the workspace's tag map carries local tags down to CRM tag names (CONFIG, not code).

Nothing here touches the live databases: BOTH sides run from a COPY.

  * hub   = a copy of `coreswift_crm`, booted with the REAL CoreSwift release binary on a free port
            (EMAIL_SENDING_PAUSED=1, portfolio outbox emptied, INTERNAL_SYNC_KEY randomised),
  * spoke = a copy of `missedcallrespondr`, booted with this app's release binary on a free port, its
            copied CoreSwift credentials deactivated and the retry queue emptied BEFORE the first arm.

Scenarios (each prints PASS/FAIL, exit 0 only if every check passes):
  CONFIG   — GET /api/v1/campaigns/:id/mapping answers the campaign's destination, the hub's lists
             (so the picker is real), the workspace's tags and which of them are UNMAPPED.
  ACCEPT   — map 'URGENT' -> 'Urgent Enquiry', enable the campaign against a real hub list; a lead
             carrying URGENT + NIGHT arrives in that list carrying 'Urgent Enquiry' and NIGHT (the
             unmapped tag rides through UNCHANGED under its own name) — read back from the CRM.
  NO-DEPLOY— change the mapping on the same running binary; the NEXT lead arrives with the new CRM
             tag. Nothing was rebuilt or restarted.
  IDEMPOT  — one crm_push_events row per (lead, campaign, stage) with state 'sent', and the claim
             statement answers ZERO rows when replayed, so a retry cannot double-apply.
  REFUSALS — enabling without a list is refused in words; a list the hub does not know is refused;
             a FOREIGN workspace's key cannot read or write this campaign (not_found).
  MCP      — missedcall_get_campaign_mapping / missedcall_set_campaign_mapping answer over /mcp, and
             a foreign key gets no campaign out of them.

Usage: python3 scripts/verify-campaign-crm-mapping.py
Run from the app repo root. Always drops its scratch DBs.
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

PROCS = []
DBS = []  # (db_name, admin_dsn)
RESULTS = []


def sh(cmd, **kw):
    return subprocess.run(cmd, capture_output=True, text=True, **kw)


def container_env(container):
    # /proc/1/environ is not readable in every container (the postgres container denies it), so
    # fall back to the container's own config, which `docker inspect` always answers.
    out = sh(["docker", "exec", container, "sh", "-c", 'tr "\\0" "\\n" < /proc/1/environ'])
    if out.returncode != 0:
        out = sh(["docker", "inspect", container, "--format",
                  "{{range .Config.Env}}{{println .}}{{end}}"])
    out.check_returncode()
    env = {}
    for line in out.stdout.splitlines():
        if "=" in line:
            k, _, v = line.partition("=")
            env[k] = v
    return env


def dsn_for(base_dsn, db):
    p = urllib.parse.urlparse(base_dsn)
    return p._replace(path="/" + db).geturl()


def psql(dsn, sql):
    r = subprocess.run(["psql", dsn, "-tA", "-v", "ON_ERROR_STOP=1", "-c", sql],
                       capture_output=True, text=True)
    if r.returncode != 0:
        raise RuntimeError(f"SQL failed: {r.stderr.strip()[:600]}\n-- {sql[:300]}")
    # psql -tA still appends the command tag for a RETURNING statement ("INSERT 0 1"), which is not
    # data: drop tag lines so a captured id is the id.
    lines = [ln for ln in r.stdout.strip().splitlines()
             if not re.fullmatch(r"(INSERT|UPDATE|DELETE|SELECT)\s+\d+(\s+\d+)?", ln.strip())]
    return "\n".join(lines).strip()


def psql_try(dsn, sql):
    """Like psql but returns (ok, stdout_or_stderr) — used where an error IS the evidence."""
    r = subprocess.run(["psql", dsn, "-tA", "-c", sql], capture_output=True, text=True)
    return r.returncode == 0, (r.stdout.strip() if r.returncode == 0 else r.stderr.strip())


def copy_db(target, source_dsn, admin_dsn):
    psql(admin_dsn, f'DROP DATABASE IF EXISTS "{target}" WITH (FORCE)')
    psql(admin_dsn, f'CREATE DATABASE "{target}"')
    # Dump as the ADMIN role on the source database: the app role is RLS-bound, and FORCE RLS makes
    # pg_dump of a tenant table fail ("query would be affected by row-level security policy").
    src_db = urllib.parse.urlparse(source_dsn).path.lstrip("/")
    dump = subprocess.run(["pg_dump", dsn_for(admin_dsn, src_db)], capture_output=True, text=True)
    if dump.returncode != 0:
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


def http(method, url, token=None, body=None, timeout=30, headers=None):
    data = json.dumps(body).encode() if body is not None else None
    req = urllib.request.Request(url, data=data, method=method)
    req.add_header("Content-Type", "application/json")
    for k, v in (headers or {}).items():
        req.add_header(k, v)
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
    hub_db = f"cs_camp_hub_{tag}"
    spoke_db = f"cs_camp_spoke_{tag}"
    hub_admin = dsn_for(hub_dsn, "postgres")
    # The spoke's own DSN user (app_mcr) cannot CREATE DATABASE; the migration role (superuser,
    # MIGRATION_DATABASE_URL) can. The postgres container's POSTGRES_PASSWORD is stale relative to
    # the role's actual password, so prefer the credential the app itself boots with.
    spoke_admin = dsn_for(spoke_live["MIGRATION_DATABASE_URL"], "postgres")
    if not psql_try(spoke_admin, "SELECT 1")[0]:
        _pg = container_env("swift-postgres")
        spoke_admin = (
            "postgres://"
            + urllib.parse.quote(_pg.get("POSTGRES_USER", "postgres"), safe="")
            + ":"
            + urllib.parse.quote(_pg.get("POSTGRES_PASSWORD", ""), safe="")
            + "@127.0.0.1:5432/postgres"
        )
    hub_copy = dsn_for(hub_dsn, hub_db)
    spoke_copy = dsn_for(spoke_dsn, spoke_db)
    # Direct DB reads/seed go through the ADMIN role on the copy: the app role is FORCE-RLS bound, so
    # with no app.tenant_id set it legitimately sees ZERO rows (fail closed) and every read below
    # would prove nothing. The app itself still boots with spoke_copy.
    spoke_admin_copy = dsn_for(spoke_admin, spoke_db)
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
        "INTERNAL_SYNC_KEY": f"probe-not-a-key-{uuid.uuid4()}",
        "RUST_LOG": "warn",
    })
    hub_log = open(f"/tmp/{hub_db}.boot.log", "w")
    PROCS.append(subprocess.Popen([HUB_BIN], env=hub_env, cwd=os.path.dirname(HUB_BIN),
                                  stdout=hub_log, stderr=subprocess.STDOUT))
    if not wait_ready(hub_url):
        bail("probe hub did not become ready: " + open(hub_log.name).read()[-2000:])
    print(f"probe hub ready on {hub_url} (real CoreSwift release binary)")

    # ── the probe spoke must not push with any copied credential ──────────────
    psql(spoke_admin_copy, "UPDATE provider_keys SET is_active=false WHERE provider='coreswift'")
    psql(spoke_admin_copy, "DELETE FROM coreswift_push_queue")
    psql(spoke_admin_copy, "DELETE FROM crm_push_events")

    # Scratch hub workspace (a copy of the hub DB: no mail can leave).
    code, reg = http("POST", f"{hub_url}/api/auth/register", body={
        "name": "Probe Campaign",
        "email": f"probe-t-b15aa058-hub@{'swiftsoftware.dev'}",
        "account_name": f"probe-campaign-{tag}",
        "password": f"Probe-Camp-{tag}-Aa1",
    })
    if code != 201 or not reg.get("api_key"):
        bail(f"probe hub workspace could not be created: {code} {reg}")
    hub_key = reg["api_key"]["key"] if isinstance(reg["api_key"], dict) else reg["api_key"]
    hub_tenant = reg["account"]["id"]
    print(f"probe hub workspace {hub_tenant} minted")

    # A real hub LIST for this workspace, inserted in the hub copy (the external contact writer and
    # GET /api/external/lists both read this table).
    hub_list = psql(hub_copy,
                    "INSERT INTO lists (tenant_id, name, list_type, is_active, created_at, updated_at) "
                    f"VALUES ('{hub_tenant}', 'Probe Campaign List', 'static', true, now(), now()) "
                    "RETURNING id")
    check("probe hub workspace owns a real list", bool(hub_list), hub_list)

    # Probe spoke identities: tenant A (campaign owner) and tenant B (the FOREIGN workspace).
    rows = psql(spoke_admin_copy,
                "SELECT u.tenant_id || '|' || u.id || '|' || coalesce(u.email,'') "
                "FROM users u JOIN tenants t ON t.id = u.tenant_id "
                "ORDER BY u.created_at").splitlines()
    if len(rows) < 2:
        bail("the spoke copy needs at least two tenants to prove the foreign-key refusal")
    aid_a, user_a, email_a = rows[0].split("|", 2)
    aid_b, user_b, email_b = [r for r in rows if not r.startswith(aid_a)][0].split("|", 2)

    spoke_env = dict(spoke_live)
    scratch = os.environ.get("TMPDIR") or "/tmp"
    spoke_env.update({
        "DATABASE_URL": spoke_copy,
        "HOST": "127.0.0.1",
        "PORT": str(spoke_port),
        "EMAIL_SENDING_PAUSED": "1",
        "CORESWIFT_URL": hub_url,
        "MCP_AUDIT_PATH": os.path.join(scratch, f"mcp-audit-camp-{tag}.log"),
        "RUST_LOG": "warn",
    })
    spoke_log = open(f"/tmp/{spoke_db}.boot.log", "w")
    PROCS.append(subprocess.Popen(["stdbuf", "-oL", "-eL", SPOKE_BIN], env=spoke_env, cwd=REPO,
                                  stdout=spoke_log, stderr=subprocess.STDOUT))
    if not wait_ready(spoke_base):
        bail("probe spoke did not become ready: " + open(spoke_log.name).read()[-2000:])
    print(f"probe spoke ready on {spoke_base} (this app's release binary)")

    # ── helpers ──────────────────────────────────────────────────────────────
    def b64url(b):
        return base64.urlsafe_b64encode(b).rstrip(b"=").decode()

    def make_jwt(sub, aid_, email, role="account_owner"):
        header = {"alg": "HS256", "typ": "JWT"}
        now = int(time.time())
        payload = {"sub": sub, "email": email, "aid": aid_, "role": role,
                   "iat": now, "exp": now + 7200}
        enc = lambda d: b64url(json.dumps(d, separators=(",", ":")).encode())
        signing = f"{enc(header)}.{enc(payload)}"
        sig = hmac.new(spoke_live["JWT_SECRET"].encode(), signing.encode(), hashlib.sha256).digest()
        return f"{signing}.{b64url(sig)}"

    token_a = make_jwt(user_a, aid_a, email_a)
    token_b = make_jwt(user_b, aid_b, email_b)

    # The key is stored through the app's own encrypt path, pointed at the PROBE hub.
    code, resp = http("POST", f"{spoke_base}/api/v1/provider-keys", token_a, {
        "provider": "coreswift", "api_key": hub_key, "base_url": hub_url,
    })
    check("spoke stores the scratch hub key for tenant A", code in (200, 201),
          f"code={code} {str(resp)[:160]}")

    # Workspace tags (the mapper's left column) + the campaign, linked to tag 'URGENT'.
    for name in ("URGENT", "NIGHT"):
        psql(spoke_admin_copy,
             "INSERT INTO tags (id, tenant_id, name, created_at, updated_at) VALUES "
             f"(gen_random_uuid(), '{aid_a}', '{name}', now(), now()) ON CONFLICT DO NOTHING")
    code, camp = http("POST", f"{spoke_base}/api/v1/campaigns", token_a, {
        "name": f"Probe Campaign {tag}", "kind": "manual",
        "metadata": {"coreswift": {"tag_id": "URGENT"}},
    })
    if code not in (200, 201):
        bail(f"campaign create failed: {code} {camp}")
    campaign_id = camp["id"]
    check("campaign created with a linked tag and CRM fields present",
          camp.get("crm_enabled") is False and camp.get("crm_list_id") is None,
          f"id={campaign_id}")

    # ── CONFIG ────────────────────────────────────────────────────────────────
    code, doc = http("GET", f"{spoke_base}/api/v1/campaigns/{campaign_id}/mapping", token_a)
    ok = code == 200 and doc.get("hub", {}).get("connected") is True
    check("GET mapping: the campaign, the hub's lists and the workspace's tags",
          ok and any(l["id"] == hub_list for l in doc.get("lists", []))
          and "URGENT" in doc.get("local_tags", []),
          f"code={code} lists={len(doc.get('lists', []))} "
          f"wanted={hub_list} in_lists={any(l.get('id') == hub_list for l in doc.get('lists', []))} "
          f"unmapped={doc.get('unmapped')} hub={doc.get('hub')}")
    check("GET mapping: every tag starts UNMAPPED (nothing is invented)",
          set(doc.get("unmapped", [])) >= {"URGENT", "NIGHT"}, f"{doc.get('unmapped')}")

    # ── ACCEPTANCE: URGENT -> Urgent Enquiry on a real list ───────────────────
    code, doc = http("PUT", f"{spoke_base}/api/v1/campaigns/{campaign_id}/mapping", token_a, {
        "crm_list_id": hub_list,
        "crm_enabled": True,
        "tags": [{"local_tag": "URGENT", "crm_tag": "Urgent Enquiry"}],
    })
    ok = code == 200 and doc["campaign"]["crm_enabled"] and doc["campaign"]["crm_list_id"] == hub_list
    check("PUT mapping: 'URGENT' -> 'Urgent Enquiry' on the chosen list",
          ok and any(r["local_tag"].lower() == "urgent" and r["crm_tag"] == "Urgent Enquiry"
                     for r in doc.get("rows", [])),
          f"code={code} rows={doc.get('rows')} unmapped={doc.get('unmapped')} body={str(doc)[:400]}")

    probe_email = f"probe-campaign-{tag}@swiftsoftware.dev"
    code, lead = http("POST", f"{spoke_base}/api/v1/leads", token_a, {
        "name": "Probe Urgent Lead", "phone": f"+1305{tag:07d}"[:12],
        "email": probe_email, "tags": ["URGENT", "NIGHT"], "source": "call",
    })
    check("probe lead captured with URGENT + NIGHT", code in (200, 201), f"code={code}")

    def hub_contact():
        return psql(hub_copy,
                    "SELECT id FROM contacts WHERE tenant_id = "
                    f"'{hub_tenant}' AND lower(email) = '{probe_email}' LIMIT 1") or None

    contact_id = wait_for(hub_contact, 45)
    check("the lead arrived in the CoreSwift CRM", bool(contact_id), f"contact={contact_id or '-'}")
    if not contact_id:
        finish()

    tags = psql(hub_copy,
                "SELECT string_agg(t.name, ' | ' ORDER BY t.name) FROM tag_assignments a "
                "JOIN tags t ON t.id = a.tag_id "
                f"WHERE a.entity_type = 'contact' AND a.entity_id = '{contact_id}' "
                f"AND a.tenant_id = '{hub_tenant}'")
    check("CRM contact carries the MAPPED tag 'Urgent Enquiry'", "Urgent Enquiry" in tags.split(" | "),
          tags)
    check("the UNMAPPED tag arrived UNCHANGED under its own name (NIGHT)",
          "NIGHT" in tags.split(" | "), tags)
    check("the local-only name 'URGENT' did NOT leak to the CRM", "URGENT" not in tags.split(" | "),
          tags)
    in_list = psql(hub_copy,
                   f"SELECT count(*) FROM list_members WHERE list_id = '{hub_list}' "
                   f"AND contact_id = '{contact_id}'")
    check("CRM contact is IN the campaign's chosen list", in_list == "1", f"members={in_list}")

    # ── IDEMPOTENCY: one event per (lead, campaign, stage) ───────────────────
    events = psql(spoke_admin_copy,
                  "SELECT state || '|' || count(*) FROM crm_push_events "
                  f"WHERE lead_id = '{lead['id']}' AND campaign_id = '{campaign_id}' "
                  "GROUP BY state")
    check("exactly ONE sent event for (lead, campaign, capture)", events == "sent|1", events)
    ok, claim = psql_try(spoke_admin_copy,
                         "INSERT INTO crm_push_events (tenant_id, lead_id, campaign_id, stage, state, crm_list_id) "
                         f"VALUES ('{aid_a}', '{lead['id']}', '{campaign_id}', 'capture', 'pending', '{hub_list}') "
                         "ON CONFLICT ON CONSTRAINT crm_push_events_once "
                         "DO UPDATE SET attempt = crm_push_events.attempt + 1 "
                         "WHERE crm_push_events.state <> 'sent' RETURNING id")
    check("replaying the claim returns ZERO rows (a retry cannot double-apply)",
          ok and claim == "", f"returned={claim!r}")
    contacts_now = psql(hub_copy, f"SELECT count(*) FROM contacts WHERE tenant_id = '{hub_tenant}' "
                                  f"AND lower(email) = '{probe_email}'")
    check("still exactly ONE CRM contact for the person", contacts_now == "1", f"n={contacts_now}")

    # ── NO DEPLOY: change the map, the NEXT lead follows it ──────────────────
    code, doc = http("PUT", f"{spoke_base}/api/v1/campaigns/{campaign_id}/mapping", token_a, {
        "tags": [{"local_tag": "URGENT", "crm_tag": "Urgent Enquiry (VIP)"}],
    })
    check("mapping changed on the RUNNING binary (no deploy)",
          code == 200 and any(r["crm_tag"] == "Urgent Enquiry (VIP)" for r in doc.get("rows", [])),
          f"code={code}")
    probe_email2 = f"probe-campaign2-{tag}@probe-campaign.test"
    code, lead2 = http("POST", f"{spoke_base}/api/v1/leads", token_a, {
        "name": "Probe Urgent Lead 2", "phone": f"+1306{tag:07d}"[:12],
        "email": probe_email2, "tags": ["URGENT"], "source": "call",
    })
    contact2 = wait_for(lambda: psql(hub_copy,
                                     "SELECT id FROM contacts WHERE tenant_id = "
                                     f"'{hub_tenant}' AND lower(email) = '{probe_email2}' LIMIT 1")
                        or None, 45) if code in (200, 201) else None
    tags2 = psql(hub_copy,
                 "SELECT string_agg(t.name, ' | ' ORDER BY t.name) FROM tag_assignments a "
                 "JOIN tags t ON t.id = a.tag_id "
                 f"WHERE a.entity_type = 'contact' AND a.entity_id = '{contact2}' "
                 f"AND a.tenant_id = '{hub_tenant}'") if contact2 else ""
    check("the NEXT lead carries the NEW CRM tag", "Urgent Enquiry (VIP)" in tags2.split(" | "),
          tags2 or "no contact")

    # ── REFUSALS ─────────────────────────────────────────────────────────────
    code, resp = http("PUT", f"{spoke_base}/api/v1/campaigns/{campaign_id}/mapping", token_a, {
        "crm_list_id": str(uuid.uuid4()),
    })
    check("a list the hub does not know is REFUSED in words",
          code == 400 and "no list" in json.dumps(resp).lower(),
          f"code={code} {json.dumps(resp)[:160]}")

    code, camp_b = http("POST", f"{spoke_base}/api/v1/campaigns", token_b, {"name": f"B {tag}"})
    if code in (200, 201):
        code, resp = http("PUT", f"{spoke_base}/api/v1/campaigns/{camp_b['id']}/mapping", token_b,
                          {"crm_enabled": True})
        check("enabling a campaign with NO list is refused in words",
              code == 400 and "list" in json.dumps(resp).lower(),
              f"code={code} {json.dumps(resp)[:160]}")

    code, _ = http("GET", f"{spoke_base}/api/v1/campaigns/{campaign_id}/mapping", token_b)
    check("a FOREIGN workspace's session cannot read this mapping", code == 404, f"code={code}")
    code, _ = http("PUT", f"{spoke_base}/api/v1/campaigns/{campaign_id}/mapping", token_b,
                   {"source_app": "hijack"})
    check("a FOREIGN workspace's session cannot write this mapping", code == 404, f"code={code}")

    # ── MCP DOOR ─────────────────────────────────────────────────────────────
    def mcp_call(key, method, params):
        req = urllib.request.Request(f"{spoke_base}/mcp",
                                     data=json.dumps({"jsonrpc": "2.0", "id": 1,
                                                      "method": method, "params": params}).encode(),
                                     method="POST")
        req.add_header("Content-Type", "application/json")
        req.add_header("Accept", "application/json, text/event-stream")
        req.add_header("Authorization", f"Bearer {key}")
        try:
            with urllib.request.urlopen(req, timeout=25) as r:
                raw = r.read().decode(errors="replace")
        except urllib.error.HTTPError as e:
            raw = e.read().decode(errors="replace")
        for line in reversed(raw.splitlines()):
            line = line.strip()
            if line.startswith("data:"):
                line = line[5:].strip()
            if line.startswith("{"):
                try:
                    return json.loads(line)
                except json.JSONDecodeError:
                    continue
        return {"raw": raw}

    def mint_key(token, label):
        code, body = http("POST", f"{spoke_base}/api/v1/api-keys", token, {"name": label})
        if code != 201 or not body.get("token"):
            return None
        return body["token"]

    key_a = mint_key(token_a, f"probe-campaign-{tag}")
    key_b = mint_key(token_b, f"probe-foreign-{tag}")
    if key_a:
        res = mcp_call(key_a, "tools/call",
                       {"name": "missedcall_get_campaign_mapping", "arguments": {"id": campaign_id}})
        blob = json.dumps(res)
        check("MCP get_campaign_mapping answers this campaign's map",
              "Urgent Enquiry (VIP)" in blob and hub_list in blob, blob[:200])
        res = mcp_call(key_a, "tools/call",
                       {"name": "missedcall_set_campaign_mapping",
                        "arguments": {"id": campaign_id,
                                      "tags": [{"local_tag": "NIGHT", "crm_tag": "After Hours"}]}})
        blob = json.dumps(res)
        check("MCP set_campaign_mapping writes the map",
              "After Hours" in blob, blob[:200])
        after = psql(spoke_admin_copy,
                     "SELECT crm_tag FROM campaign_tag_map WHERE campaign_id = "
                     f"'{campaign_id}' AND lower(local_tag) = 'night'")
        check("the MCP write landed in the database (config, per workspace)", after == "After Hours",
              after or "no row")
    else:
        check("MCP key minted for the workspace", False, "mint failed")

    if key_b:
        res = mcp_call(key_b, "tools/call",
                       {"name": "missedcall_get_campaign_mapping", "arguments": {"id": campaign_id}})
        blob = json.dumps(res)
        check("MCP: a FOREIGN workspace's key gets NO campaign out of the mapper",
              "Urgent Enquiry" not in blob and hub_list not in blob, blob[:200])
    else:
        check("MCP key minted for the foreign workspace", False, "mint failed")

    # ── the console screen's data contract ───────────────────────────────────
    code, listing = http("GET", f"{spoke_base}/api/v1/campaigns", token_a)
    row = next((c for c in (listing if isinstance(listing, list) else [])
                if c.get("id") == campaign_id), None)
    check("campaigns list carries crm_enabled/crm_list_id for the screen",
          bool(row) and "crm_enabled" in row and row.get("crm_list_id") == hub_list,
          json.dumps(row)[:160] if row else f"code={code}")
    code, usage = http("GET", f"{spoke_base}/api/v1/campaigns/usage", token_a)
    check("campaigns usage answers the plan's allowance", code == 200 and "used" in (usage or {}),
          json.dumps(usage)[:160])

    finish()


def finish():
    print()
    passed = sum(1 for _, ok, _ in RESULTS if ok)
    print(f"RESULT: {passed}/{len(RESULTS)} checks passed")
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
                        f'DROP DATABASE IF EXISTS "{db}" WITH (FORCE)'], capture_output=True, text=True)
    sys.exit(0 if passed == len(RESULTS) and RESULTS else 1)


if __name__ == "__main__":
    main()
