#!/usr/bin/env python3
"""
verify-booking-conversation.py — the acceptance conversation probe for kanban t_1c2d2314.

WHAT THIS PROVES (the card's ACCEPTANCE line, arm by arm)
  A BOOK   — with a connected calendar, an inbound text that asks for an appointment gets ONE
             question back ("what day works best?"), the answer produces REAL slots read from
             CoreSwift, choosing one books it, and the booking EXISTS IN CORESWIFT at exactly the
             offered time (external_ref carried back as the conversion).
  B EMPTY  — asking for a day with no availability gets an honest answer plus the booking link, and
             CoreSwift records nothing.
  C LINK   — a workspace with no calendar configured answers with the link only (today's
             behaviour), and no booking is invented.
  D HONEST — across every arm the number of bookings CoreSwift holds only moves for the arm that
             really booked: nothing is ever confirmed that CoreSwift did not record.

NOTHING HERE TOUCHES LIVE DATA. Both sides run from COPIES:
  hub   = a copy of `coreswift_crm` booted with the real CoreSwift release binary on a free port
          (EMAIL_SENDING_PAUSED=1, portfolio outbox emptied, INTERNAL_SYNC_KEY randomised).
  spoke = a copy of `missedcallrespondr` booted with this app's release binary on a free port, its
          copied CoreSwift credentials deactivated and re-pointed at the probe hub only.

The inbound texts are injected the way Twilio delivers them: a form POST to
/api/v1/twilio/webhook carrying a self-signed X-Twilio-Signature, computed with the probe's own
Auth Token. A 403 on the first delivery means the signature scheme drifted — the probe fails loudly
rather than simulating around the door.

Usage: python3 scripts/verify-booking-conversation.py [--keep]
Exit 0 only if every check passes; drops its scratch DBs and stops its processes on the way out.
"""

import base64
import hashlib
import hmac
import json
import os
import signal
import socket
import subprocess
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
import uuid
from datetime import date, datetime, timedelta, timezone

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SPOKE_BIN = os.path.join(REPO, "target", "release", "missedcallrespondr")
HUB_BIN = "/opt/swift/apps/CoreSwift-CRM/target/release/crm-swift"
SPOKE_CONTAINER = "missedcallrespondr"
HUB_CONTAINER = "coreswiftcrm"
KEEP = "--keep" in sys.argv

PROCS = []
DBS = []  # (db_name, admin_dsn)
RESULTS = []


# ── plumbing ─────────────────────────────────────────────────────────────────────────────────────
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
    p = urllib.parse.urlparse(base_dsn)
    return p._replace(path="/" + db).geturl()


def psql(dsn, sql):
    r = subprocess.run(["psql", dsn, "-tA", "-v", "ON_ERROR_STOP=1", "-c", sql],
                       capture_output=True, text=True)
    if r.returncode != 0:
        print("FATAL: SQL failed:", r.stderr.strip()[:800])
        print("--", sql[:400])
        bail("SQL failure")
    return r.stdout.strip()


def admin_dsn():
    """A role that may CREATE DATABASE: the host superuser from /root/.pgpass (never the app role,
    which is deliberately not allowed to create databases)."""
    override = os.environ.get("PROBE_ADMIN_DSN")
    if override:
        return override
    try:
        with open("/root/.pgpass") as fh:
            for line in fh:
                parts = line.strip().split(":")
                if len(parts) == 5 and parts[2] and parts[4]:
                    user, pw = parts[3], parts[4]
                    return f"postgres://{user}:{urllib.parse.quote(pw)}@127.0.0.1:5432/postgres"
    except OSError:
        pass
    bail("no admin DSN: set PROBE_ADMIN_DSN or provide /root/.pgpass")


def copy_db(target, source_dsn, admin):
    """Copy a live database into a scratch one, restored by the SUPERUSER so table ownership and
    GRANTs match production (the request role must NOT own tables — the app's tenant-isolation gate
    refuses to boot in that shape)."""
    src_db = urllib.parse.urlparse(source_dsn).path.lstrip("/")
    admin_src = urllib.parse.urlparse(admin)._replace(path="/" + src_db).geturl()
    psql(admin, f'DROP DATABASE IF EXISTS "{target}" WITH (FORCE)')
    psql(admin, f'CREATE DATABASE "{target}"')
    dump = subprocess.run(["pg_dump", admin_src], capture_output=True, text=True)
    if dump.returncode != 0:
        bail("pg_dump failed: " + dump.stderr[-1500:])
    load = subprocess.run(["psql", dsn_for(admin, target), "-q", "-v", "ON_ERROR_STOP=1"],
                          input=dump.stdout, capture_output=True, text=True)
    if load.returncode != 0:
        bail("restore failed: " + load.stderr[-1500:])
    DBS.append((target, admin))


def bail(msg):
    print("FATAL:", msg)
    cleanup()
    sys.exit(2)


def cleanup():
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
        subprocess.run(["psql", admin, "-tA", "-c", f'DROP DATABASE IF EXISTS "{db}" WITH (FORCE)'],
                       capture_output=True, text=True)


def free_port():
    s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    s.bind(("127.0.0.1", 0))
    p = s.getsockname()[1]
    s.close()
    return p


def http_json(method, url, body=None, headers=None, timeout=30):
    data = json.dumps(body).encode() if body is not None else None
    req = urllib.request.Request(url, data=data, method=method)
    req.add_header("Content-Type", "application/json")
    for k, v in (headers or {}).items():
        req.add_header(k, v)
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


def twilio_post(base, path, params, auth_token, extra_headers=None):
    """Deliver one signed Twilio form POST, exactly as the carrier would."""
    headers = {"X-Forwarded-Proto": "http",
               "X-Forwarded-Host": urllib.parse.urlparse(base).netloc}
    headers.update(extra_headers or {})
    signed_url = f"{base}{path}"
    payload = "".join(k + v for k, v in sorted(params.items()))
    sig = base64.b64encode(
        hmac.new(auth_token.encode(), (signed_url + payload).encode(), hashlib.sha1).digest()
    ).decode()
    headers["X-Twilio-Signature"] = sig
    data = urllib.parse.urlencode(params).encode()
    req = urllib.request.Request(signed_url, data=data, method="POST")
    req.add_header("Content-Type", "application/x-www-form-urlencoded")
    for k, v in headers.items():
        req.add_header(k, v)
    try:
        with urllib.request.urlopen(req, timeout=30) as r:
            return r.status, r.read().decode(errors="replace")
    except urllib.error.HTTPError as e:
        return e.code, e.read().decode(errors="replace")


def check(name, ok, detail=""):
    RESULTS.append((name, bool(ok), detail))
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


def main():
    spoke_live = container_env(SPOKE_CONTAINER)
    hub_live = container_env(HUB_CONTAINER)
    spoke_dsn = spoke_live["DATABASE_URL"]
    hub_dsn = hub_live["DATABASE_URL"]

    tag = os.getpid()
    hub_db = f"cs_book_hub_{tag}"
    spoke_db = f"mcr_book_spoke_{tag}"
    hub_admin = admin_dsn()
    spoke_admin = hub_admin
    app_hub = dsn_for(hub_dsn, hub_db)
    app_spoke = dsn_for(spoke_dsn, spoke_db)
    # seed/read through the superuser: these tables carry FORCE row-level security, and the probe's
    # SQL has no request context to set. The APPS still boot on their own roles (app_hub/app_spoke).
    hub_copy = dsn_for(hub_admin, hub_db)
    spoke_copy = dsn_for(hub_admin, spoke_db)
    hub_port, spoke_port = free_port(), free_port()
    hub_url = f"http://127.0.0.1:{hub_port}"
    spoke_base = f"http://127.0.0.1:{spoke_port}"

    print(f"hub db {hub_db} / spoke db {spoke_db} (both COPIES of the live databases)")
    copy_db(hub_db, hub_dsn, hub_admin)
    copy_db(spoke_db, spoke_dsn, spoke_admin)

    # ── hub: a copy of CoreSwift, booted with the real release binary ────────────────────────────
    psql(hub_copy, "DELETE FROM portfolio_sync_outbox")
    hub_env = dict(hub_live)
    hub_env.update({
        "DATABASE_URL": app_hub,
        # a probe boot must never migrate the LIVE database: the inherited env pointed there
        "MIGRATION_DATABASE_URL": dsn_for(hub_admin, hub_db),
        "APP_HOST": "127.0.0.1",
        "APP_PORT": str(hub_port),
        "EMAIL_SENDING_PAUSED": "1",
        "INTERNAL_SYNC_KEY": f"probe-not-a-key-{uuid.uuid4()}",
        "RUST_LOG": "warn",
    })
    hub_log = open(os.path.join(os.environ.get("TMPDIR", "/tmp"), f"{hub_db}.boot.log"), "w")
    hub_proc = subprocess.Popen([HUB_BIN], env=hub_env, cwd=os.path.dirname(HUB_BIN),
                                stdout=hub_log, stderr=subprocess.STDOUT)
    PROCS.append(hub_proc)
    if not wait_ready(hub_url):
        bail("probe hub did not become ready: " + open(hub_log.name).read()[-2000:])
    print(f"probe hub ready on {hub_url} (real CoreSwift release binary)")

    # ── a probe workspace + a calendar with weekly hours, seeded in the COPY ─────────────────────
    code, reg = http_json("POST", f"{hub_url}/api/auth/register", body={
        "name": "Probe Booking",
        "email": f"probe-t-1c2d2314-hub-{tag}@swiftsoftware.com",
        "account_name": f"probe-booking-t1c2d2314-{tag}",
        "password": f"Probe-Book-{tag}-Aa1",
    })
    if code != 201 or not reg.get("api_key"):
        bail(f"probe hub workspace could not be created: {code} {reg}")
    hub_key = reg["api_key"]["key"] if isinstance(reg["api_key"], dict) else reg["api_key"]
    hub_tenant = reg["account"]["id"]
    ws_slug = psql(hub_copy, f"SELECT coalesce(slug,'') FROM tenants WHERE id='{hub_tenant}'")
    if not ws_slug:
        ws_slug = f"probe-booking-{tag}"
        psql(hub_copy, f"UPDATE tenants SET slug='{ws_slug}' WHERE id='{hub_tenant}'")
    print(f"probe hub workspace {hub_tenant} (slug {ws_slug}) minted")

    cal_id = str(uuid.uuid4())
    res_id = str(uuid.uuid4())
    cal_slug = f"probe-booking-{tag}"
    psql(hub_copy,
         "INSERT INTO booking_calendars (id, tenant_id, name, slug, is_active, kind, timezone, "
         "currency, hold_minutes, settings, send_confirmation) VALUES "
         f"('{cal_id}','{hub_tenant}','Probe Booking Calendar','{cal_slug}',true,'appointment',"
         "'America/New_York','usd',30,'{}'::jsonb,false)")
    psql(hub_copy,
         "INSERT INTO booking_resources (id, calendar_id, name, duration_min, slot_interval_min, "
         "buffer_min, min_notice_min, capacity, price_cents, tenant_id) VALUES "
         f"('{res_id}','{cal_id}','Probe Session',30,30,0,0,1,0,'{hub_tenant}')")
    # Five consecutive weekdays 09:00-17:00: the probe then DISCOVERS an open day and an empty day
    # from CoreSwift itself rather than assuming which numeric weekday means Monday.
    for wd in range(1, 6):
        psql(hub_copy,
             "INSERT INTO booking_availability_rules (resource_id, weekday, start_time, end_time, "
             f"tenant_id) VALUES ('{res_id}',{wd},'09:00','17:00','{hub_tenant}')")

    def hub_availability(day):
        url = (f"{hub_url}/api/public/booking/c/{cal_slug}/availability"
               f"?from={day}&to={day}&w={urllib.parse.quote(ws_slug)}")
        c, body = http_json("GET", url)
        return c, body

    today_hub = datetime.now(timezone.utc).date()
    open_day = empty_day = None
    open_slots, synced_flag = [], None
    for delta in range(2, 11):
        day = today_hub + timedelta(days=delta)
        c, body = hub_availability(day)
        if c != 200:
            bail(f"hub availability answered {c}: {body}")
        if synced_flag is None:
            synced_flag = body.get("synced")
        slots = body.get("availability") or []
        if slots and open_day is None:
            open_day, open_slots = day, slots
        if not slots and empty_day is None and slots == [] and day != open_day:
            empty_day = day
    check("hub: the seeded calendar answers availability over the public route",
          bool(open_slots), f"open day {open_day} slots={len(open_slots)} synced={synced_flag}")
    check("hub: availability reports synced=true for a calendar with no external mirror",
          synced_flag is True, f"synced={synced_flag}")
    check("hub: a day with nothing open exists in the probe window", empty_day is not None,
          f"empty day {empty_day}")
    if not open_slots or not empty_day:
        bail("the probe calendar has no usable day pair; nothing further can be proved")

    def hub_bookings():
        out = psql(hub_copy,
                   "SELECT coalesce(string_agg(b.starts_at::text || '|' || coalesce(b.source,'') || "
                   "'|' || coalesce(b.external_ref,''), ';' ORDER BY b.starts_at), '') "
                   f"FROM booking_bookings b WHERE b.tenant_id='{hub_tenant}'")
        return out

    # ── spoke: this app, pointed at the PROBE hub only ───────────────────────────────────────────
    psql(spoke_copy, "UPDATE provider_keys SET is_active=false WHERE provider='coreswift'")
    psql(spoke_copy, "DELETE FROM coreswift_push_queue")
    spoke_env = dict(spoke_live)
    spoke_env.update({
        "DATABASE_URL": app_spoke,
        # never migrate the LIVE database from a probe boot
        "MIGRATION_DATABASE_URL": dsn_for(hub_admin, spoke_db),
        "HOST": "127.0.0.1",
        "PORT": str(spoke_port),
        "EMAIL_SENDING_PAUSED": "1",
        "CORESWIFT_URL": hub_url,
        "MCP_AUDIT_PATH": os.path.join(os.environ.get("TMPDIR", "/tmp"), f"mcp-audit-{tag}.log"),
        "RUST_LOG": "warn",
    })
    spoke_log = open(os.path.join(os.environ.get("TMPDIR", "/tmp"), f"{spoke_db}.boot.log"), "w")
    spoke_proc = subprocess.Popen(["stdbuf", "-oL", "-eL", SPOKE_BIN], env=spoke_env, cwd=REPO,
                                  stdout=spoke_log, stderr=subprocess.STDOUT)
    PROCS.append(spoke_proc)
    if not wait_ready(spoke_base):
        bail("probe spoke did not become ready: " + open(spoke_log.name).read()[-2000:])
    print(f"probe spoke ready on {spoke_base} (this app's release binary)")

    # identity + telephony + the booking setting, all in the copy
    tenant = psql(spoke_copy, "SELECT id FROM tenants WHERE is_active ORDER BY created_at LIMIT 1")
    if not tenant:
        bail("no active tenant in the spoke copy")
    biz_number = "+13055550137"
    caller_book = "+13055550191"
    caller_empty = "+13055550192"
    caller_link = "+13055550193"
    auth_token = uuid.uuid4().hex  # 32 chars, the length a real Twilio Auth Token has
    account_sid = "AC" + uuid.uuid4().hex[:32]

    psql(spoke_copy,
         "DELETE FROM phone_numbers WHERE number IN "
         f"('{biz_number}','{caller_book}','{caller_empty}','{caller_link}')")
    psql(spoke_copy,
         "INSERT INTO phone_numbers (id, tenant_id, number, friendly_name, provider, is_active) "
         f"VALUES ('{uuid.uuid4()}','{tenant}','{biz_number}','probe booking line','twilio',true)")
    enc_secret = spoke_env.get("PROVIDER_KEY_ENC_SECRET", "")
    if len(enc_secret) < 16:
        bail("the spoke has no PROVIDER_KEY_ENC_SECRET; a probe key could not be sealed")
    # The credential is stored SEALED, exactly as the app's own write path stores it (enc:v1: +
    # base64 of pgp_sym_encrypt under the process master key) — never as plaintext.
    sealed = ("'enc:v1:' || replace(encode(pgp_sym_encrypt('" + hub_key + "', $probe$"
              + enc_secret + "$probe$), 'base64'), chr(10), '')")
    psql(spoke_copy,
         "INSERT INTO provider_keys (id, tenant_id, provider, api_key, base_url, is_active, "
         "key_version) VALUES "
         f"('{uuid.uuid4()}','{tenant}','coreswift',{sealed},'{hub_url}',true,'v1') "
         "ON CONFLICT (tenant_id, provider) DO UPDATE SET api_key=EXCLUDED.api_key, "
         "base_url=EXCLUDED.base_url, is_active=true, key_version='v1'")
    setting = json.dumps({
        "calendar_id": cal_id, "calendar_slug": cal_slug, "calendar_name": "Probe Booking Calendar",
        "calendar_tz": "America/New_York", "workspace_slug": ws_slug,
        "booking_url": f"https://calendar.example.com/{ws_slug}/{cal_slug}",
    })
    psql(spoke_copy,
         "INSERT INTO tenant_settings (tenant_id, key, value) VALUES "
         f"('{tenant}','coreswift_booking','{setting}'::jsonb) "
         "ON CONFLICT (tenant_id, key) DO UPDATE SET value=EXCLUDED.value")
    psql(spoke_copy, "DELETE FROM twilio_config")
    psql(spoke_copy,
         "INSERT INTO twilio_config (id, account_sid, auth_token, default_from_number) VALUES "
         f"('{uuid.uuid4()}','{account_sid}','{auth_token}','{biz_number}')")
    # link-only mode reads the wizard's own answer, so seed it as the wizard would have: a published
    # form version of this tenant's own, holding business.booking_link.
    form_id, version_id = str(uuid.uuid4()), str(uuid.uuid4())
    psql(spoke_copy,
         "INSERT INTO onboarding_forms (id, tenant_id, name) VALUES "
         f"('{form_id}','{tenant}','Probe booking form')")
    psql(spoke_copy,
         "INSERT INTO onboarding_form_versions (id, form_id, tenant_id, version, status, published_at) "
         f"VALUES ('{version_id}','{form_id}','{tenant}',1,'published',now())")
    psql(spoke_copy,
         "DELETE FROM onboarding_answers WHERE tenant_id = "
         f"'{tenant}' AND question_key = 'booking_link'")
    psql(spoke_copy,
         "INSERT INTO onboarding_answers (id, tenant_id, form_version_id, question_key, maps_to, "
         f"value) VALUES ('{uuid.uuid4()}', '{tenant}', '{version_id}', 'booking_link', "
         "'business.booking_link', '\"https://book.example.com/probe-workspace\"'::jsonb)")

    def replies_to(caller):
        digits = caller[-10:]
        out = psql(spoke_copy,
                   "SELECT coalesce(string_agg(body, ' || ' ORDER BY created_at), '') FROM messages "
                   f"WHERE tenant_id='{tenant}' AND direction='outbound' "
                   "AND right(regexp_replace(to_number,'[^0-9]','','g'),10)="
                   f"'{digits}'")
        return out

    def conv_row(caller):
        digits = caller[-10:]
        return psql(spoke_copy,
                    "SELECT coalesce(state,'') || '|' || asks::text || '|' || "
                    "coalesce(array_length(offered_slots,1),0)::text || '|' || "
                    "coalesce(coreswift_booking_id::text,'') || '|' || "
                    "coalesce(external_ref,'') || '|' || coalesce(last_error,'') "
                    "FROM booking_conversations "
                    f"WHERE tenant_id='{tenant}' AND phone_normalized='{digits}' "
                    "ORDER BY created_at DESC LIMIT 1")

    sms_path = "/api/v1/twilio/webhook"
    seq = [0]

    def text(caller, body):
        seq[0] += 1
        params = {"SmsSid": f"SMprobe{tag}{seq[0]}", "From": caller, "To": biz_number,
                  "Body": body, "AccountSid": f"ACprobe{tag}"}
        code, raw = twilio_post(spoke_base, sms_path, params, auth_token)
        check(f"twilio delivery accepted (403 would mean the signature door drifted): '{body[:34]}'",
              code == 200, f"code={code} {raw[:120]}")
        time.sleep(0.6)

    # ── ARM A — a real conversation that books ──────────────────────────────────────────────────
    print("\nARM A — connected calendar: ask the day, offer real slots, book one")
    before = hub_bookings()
    # Card item 4: the booking is merged into the THREAD, and the extracted name/phone travel with
    # it. Seed the named lead a real inbound call would already have left behind.
    psql(spoke_copy,
         "INSERT INTO leads (tenant_id, phone, name, source, created_at, updated_at) "
         f"VALUES ('{tenant}', '{caller_book}', 'Dana Whitfield', 'call', now(), now())")
    text(caller_book, "Hi, I'd like to book an appointment please")
    conv = conv_row(caller_book)
    check("A1: the first text starts the conversation by asking the day",
          conv.split("|")[0] == "awaiting_day",
          f"state row={conv or '(none)'} reply='{replies_to(caller_book)[:120]}'")
    first_reply = replies_to(caller_book)
    check("A2: the reply asks ONE question (what day works best)",
          "day" in first_reply.lower() and "works best" in first_reply.lower(),
          f"reply='{first_reply[:160]}'")

    text(caller_book, open_day.isoformat())
    conv = conv_row(caller_book)
    state, asks, n_offered, _b, ext_ref, _err = (conv.split("|") + [""] * 6)[:6]
    offered_labels = psql(spoke_copy,
                          "SELECT coalesce(array_to_string(offered_labels,' ~ '),'') "
                          "FROM booking_conversations "
                          f"WHERE tenant_id='{tenant}' AND phone_normalized='{caller_book[-10:]}' "
                          "ORDER BY created_at DESC LIMIT 1")
    offered_slots = psql(spoke_copy,
                         "SELECT coalesce(array_to_string(offered_slots,' ~ '),'') "
                         "FROM booking_conversations "
                         f"WHERE tenant_id='{tenant}' AND phone_normalized='{caller_book[-10:]}' "
                         "ORDER BY created_at DESC LIMIT 1")
    offer_reply = replies_to(caller_book)
    check("A3: the day answer returns a slot question with 1-3 REAL offered times",
          state == "awaiting_slot" and 1 <= int(n_offered or 0) <= 3,
          f"state={state} offered={n_offered} labels='{offered_labels}'")
    def epoch_of(text):
        s = text.strip().replace(" ", "T")
        if s.endswith("Z"):
            s = s[:-1] + "+00:00"
        try:
            return int(datetime.fromisoformat(s).timestamp())
        except ValueError:
            return None

    hub_epochs = {epoch_of(s["starts_at"]) for s in open_slots}
    true_slots = [s.strip() for s in offered_slots.split(" ~ ") if s.strip()]
    offered_epochs = [epoch_of(s) for s in true_slots]
    check("A4: every offered time is a time CoreSwift actually returned (no invented slot)",
          bool(offered_epochs) and all(e is not None and e in hub_epochs for e in offered_epochs),
          f"offered={true_slots[:3]} hub_sample={sorted(hub_epochs)[:3]}")
    check("A5: the offer quotes those times in words",
          offered_labels.split(" ~ ")[0].strip()[:5] in offer_reply,
          f"labels='{offered_labels}' reply='{offer_reply[:180]}'")

    text(caller_book, "1")
    conv = conv_row(caller_book)
    state, asks, n_offered, booking_id, ext_ref, err = (conv.split("|") + [""] * 6)[:6]
    booked_reply = replies_to(caller_book)
    check("A6: choosing a slot books it (conversation state booked, CoreSwift id recorded)",
          state == "booked" and bool(booking_id),
          f"state={state} booking_id={booking_id or '-'} err={err or '-'}")
    check("A7: the confirmation names the exact time and only after CoreSwift answered",
          "booked:" in booked_reply.lower() and offered_labels.split(" ~ ")[0].strip() in booked_reply,
          f"reply='{booked_reply[:200]}'")
    after = hub_bookings()
    new_rows = [r for r in after.split(";") if r and r not in before.split(";")]
    first_offered = true_slots[0] if true_slots else ""
    check("A8: CoreSwift holds exactly one NEW booking, at the offered time, as a missed_call",
          len(new_rows) == 1 and first_offered[:19] in new_rows[0] and "missed_call" in new_rows[0],
          f"new={new_rows}")
    check("A9: the spoke carried its own external_ref back as the conversion",
          bool(ext_ref) and any(ext_ref in r for r in new_rows), f"external_ref={ext_ref}")
    # ── item 4 of the card: the booking is merged into the thread, not left beside it ───────────
    lead_row = psql(spoke_copy,
                    "SELECT coalesce(array_to_string(tags,' + '),'') || '|' || coalesce(name,'') "
                    "FROM leads "
                    f"WHERE tenant_id='{tenant}' "
                    "  AND right(regexp_replace(phone,'[^0-9]','','g'),10) "
                    f"    = right(regexp_replace('{caller_book}','[^0-9]','','g'),10) "
                    "ORDER BY updated_at DESC LIMIT 1")
    check("A10: the thread carries the lead as Booked, keeping the name the call gave",
          "Booked" in lead_row and "Dana Whitfield" in lead_row, f"lead={lead_row}")
    n_act = psql(spoke_copy,
                 "SELECT count(*) FROM activity_log "
                 f"WHERE tenant_id='{tenant}' AND action='booking.created' "
                 f"  AND entity_id='{booking_id}'")
    check("A11: the owner is notified — one booking.created feed row naming CoreSwift's booking id",
          n_act == "1", f"rows={n_act} booking_id={booking_id or '-'}")
    order_row = psql(hub_copy,
                     "SELECT o.customer_name || '|' || o.notes FROM booking_orders o "
                     f"WHERE o.tenant_id='{hub_tenant}' AND o.notes LIKE '%{caller_book[-4:]}%' "
                     "ORDER BY o.created_at DESC LIMIT 1")
    check("A12: CoreSwift's own order carries the extracted name and phone from the thread",
          "Dana Whitfield" in order_row and caller_book[-4:] in order_row, f"order={order_row}")
    if state != "booked":
        diag_epoch = offered_epochs[1] if len(offered_epochs) > 1 else offered_epochs[0]
        diag_ts = datetime.fromtimestamp(diag_epoch, timezone.utc).isoformat().replace("+00:00", "Z")
        dcode, dbody = http_json(
            "POST", f"{hub_url}/api/external/bookings",
            body={"external_ref": f"probe-diag-{tag}-{uuid.uuid4().hex[:8]}", "source": "missed_call",
                  "calendar": cal_slug, "starts_at": diag_ts,
                  "customer": {"phone": caller_book}, "confirm": True,
                  "notes": "probe diagnostic replay",
                  "metadata": {"app": "missedcallrespondr"}},
            headers={"Authorization": f"Bearer {hub_key}"})
        print(f"  DIAGNOSIS: a direct POST /api/external/bookings answered {dcode}: "
              f"{json.dumps(dbody)[:400]}")
        print(f"  hub log tail: {open(hub_log.name).read()[-700:]}")
        print(f"  spoke log tail: {open(spoke_log.name).read()[-700:]}")

    # ── ARM B — a day with nothing open ─────────────────────────────────────────────────────────
    print("\nARM B — a day with no availability: honest answer + the link, no booking")
    before_b = hub_bookings()
    text(caller_empty, "I need to book an appointment")
    text(caller_empty, empty_day.isoformat())
    conv = conv_row(caller_empty)
    state_b = conv.split("|")[0] if conv else "(none)"
    booking_id_b = (conv.split("|") + [""] * 6)[3] if conv else ""
    reply_b = replies_to(caller_empty)
    check("B1: the empty day is answered honestly (nothing open) — no invented time",
          "nothing is open" in reply_b.lower(), f"state={state_b} reply='{reply_b[-200:]}'")
    check("B2: the reply carries the booking link so the person can still act",
          "book.example.com" in reply_b or "calendar.example.com" in reply_b,
          f"reply='{reply_b[-200:]}'")
    check("B3: no booking id is claimed for the empty day", not booking_id_b,
          f"booking_id='{booking_id_b}'")
    check("B4: CoreSwift recorded nothing for the empty arm", hub_bookings() == before_b,
          f"bookings='{hub_bookings()}'")

    # ── ARM C — no calendar configured: link only (today's behaviour) ───────────────────────────
    print("\nARM C — no CoreSwift calendar: the bot sends the link only")
    before_c = hub_bookings()
    psql(spoke_copy, f"DELETE FROM tenant_settings WHERE tenant_id='{tenant}' AND key='coreswift_booking'")
    left = psql(spoke_copy,
                f"SELECT count(*) FROM campaigns WHERE tenant_id='{tenant}' "
                "AND coalesce(btrim(coreswift_calendar_slug),'')<>''")
    check("C0: the probe tenant really has no calendar configured", left == "0",
          f"campaigns with a slug={left}")
    text(caller_link, "Hi, can I book an appointment?")
    reply_c = replies_to(caller_link)
    conv_c = conv_row(caller_link)
    check("C1: with no calendar the reply is the link, in exactly today's words",
          "you can pick a time here" in reply_c.lower() and "book.example.com" in reply_c,
          f"reply='{reply_c[:200]}'")
    check("C2: link-only mode does not open a booking conversation",
          conv_c == "", f"conversation row='{conv_c}'")
    check("C3: CoreSwift recorded nothing for the link arm", hub_bookings() == before_c,
          f"bookings='{hub_bookings()}'")

    # ── summary ─────────────────────────────────────────────────────────────────────────────────
    failed = [n for n, ok, _ in RESULTS if not ok]
    print(f"\n{len(RESULTS) - len(failed)}/{len(RESULTS)} checks passed")
    if failed:
        print("FAILED:")
        for n in failed:
            print("  -", n)
    if not KEEP:
        cleanup()
    if failed:
        sys.exit(1)


if __name__ == "__main__":
    try:
        main()
    except KeyboardInterrupt:
        cleanup()
        raise
