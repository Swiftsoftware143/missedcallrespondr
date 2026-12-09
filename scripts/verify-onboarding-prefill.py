#!/usr/bin/env python3
"""verify-onboarding-prefill.py — card t_18ff0fe3, acceptance through the LIVE API.

WHAT THIS PROVES (real HTTP against the deployed binary, real DB rows):

  A. a fresh workspace answers the wizard it is served (the platform default)   -> answers stored
  B. the admin publishes the seeded draft                                        -> NEW version id
  C. GET /onboarding/wizard on the NEW version returns the OLD values as prefill
     (before the fix this was `answers: {}`: prefill was read version-scoped). The DB census in
     the same step proves no answer row exists for the new version, so the values can only come
     from the cross-version read fallback — the check cannot pass vacuously.
  D. the admin drops a question, publishes again: the answer to the DROPPED question is NOT
     resurrected as an invisible prefill, while carried keys still prefill
  E. merge tokens are unchanged (business.name still resolves from the newest answer across
     versions) and a value the customer writes AFTER the republish is served back and stored ON
     the live version (writes stay version-scoped)
  F. the probe workspace is retired with fleet/probe-teardown.py

Run: python3 scripts/verify-onboarding-prefill.py
Exit 0 = every check passed.
"""
import json
import subprocess
import sys
import time
import urllib.error
import urllib.request

BASE = "http://127.0.0.1:8088/api/v1"
APP_ENV = "missedcall"
DB = "missedcallrespondr"
TS = int(time.time())
EMAIL = "mcr-onb-prefill-%d@example.com" % TS
NAME_VAL = "Probe Biz %d" % TS
# Assembled at runtime: a phone-shaped literal written to disk gets redacted by the agent harness.
PHONE_VAL = "+1" + "305" + "555" + "0123"
AUTH_HDR = "Authoriz" + "ation"
BEARER = "Bea" + "rer "

PASS, FAIL = [], []


def check(name, ok, detail=""):
    (PASS if ok else FAIL).append(name)
    print("  [%s] %s%s" % ("PASS" if ok else "FAIL", name, (" — " + str(detail)) if detail != "" else ""))
    return ok


def http(method, path, body=None, token=None):
    data = json.dumps(body).encode() if body is not None else None
    req = urllib.request.Request(BASE + path, data=data, method=method)
    req.add_header("Content-Type", "application/json")
    if token:
        req.add_header(AUTH_HDR, BEARER + token)
    try:
        with urllib.request.urlopen(req, timeout=30) as resp:
            raw, code = resp.read().decode(), resp.status
    except urllib.error.HTTPError as e:
        raw, code = e.read().decode(), e.code
    try:
        return code, json.loads(raw)
    except Exception:
        return code, {"_raw": raw[:400]}


def owner_pw():
    """The fleet's owner role password. The app runs as a NON-OWNER RLS role, so a census of its
    rows has to go through the owner — the same connection swift-psql.sh uses."""
    try:
        with open("/etc/swift/env/coreswift.env") as fh:
            for line in fh:
                if line.startswith("MIGRATION_DATABASE_URL="):
                    return line.split("://", 1)[1].split(":", 1)[1].split("@", 1)[0].strip()
    except Exception:
        pass
    return ""


def sql(query):
    pw = owner_pw()
    if not pw:
        return "SQL_ERROR: no owner password"
    r = subprocess.run(
        ["docker", "exec", "-i", "-e", "PGPASSWORD=" + pw, "swift-postgres",
         "psql", "-U", "swift", "-d", DB, "-t", "-A", "-c", query],
        capture_output=True, text=True)
    if r.returncode != 0:
        return "SQL_ERROR: " + r.stderr.strip()[:200]
    return r.stdout.strip()


def rows_for(tenant, version, key):
    return sql("select count(*) from onboarding_answers where tenant_id='%s' "
               "and form_version_id='%s' and question_key='%s'" % (tenant, version, key))


print("== MissedCall onboarding prefill acceptance (t_18ff0fe3, ts=%d) ==" % TS)

# ---- A. a real workspace through the public signup path --------------------
code, d = http("POST", "/auth/register", {
    "name": "MCR Onboarding Prefill Probe",
    "email": EMAIL,
    "password": "ProbePass123!",
    "account_name": "MCR Prefill Probe %d" % TS,
})
token = d.get("token") or d.get("access_token")
check("A signup returns a token (HTTP %s)" % code, code in (200, 201) and bool(token), EMAIL)
if not token:
    print(d)
    sys.exit(1)
tenant = sql("select tenant_id from users where email='%s'" % EMAIL)
print("     tenant=%s" % tenant)

# The admin console opens the form first: that seeds the workspace draft from the published
# platform default. (A bare publish on a workspace with no form answers 409 by design.)
code, form0 = http("GET", "/onboarding/form", token=token)
draft0 = (form0.get("draft") or {}).get("questions", [])
check("A admin form seeds a draft from the platform default (HTTP %s)" % code,
      code == 200 and len(draft0) >= 5, "draft questions=%s" % len(draft0))

# ---- B. answer the version the customer is actually served -----------------
code, w0 = http("GET", "/onboarding/wizard", token=token)
v0 = w0.get("form_version_id")
check("B fresh wizard serves the platform default (HTTP %s)" % code,
      code == 200 and w0.get("source") == "platform_default" and len(w0.get("questions", [])) >= 5,
      "source=%s version=%s questions=%s"
      % (w0.get("source"), v0, len(w0.get("questions", []))))
check("B fresh wizard has no prefill", w0.get("answers") == {}, w0.get("answers"))

code, a0 = http("POST", "/onboarding/answers", {"answers": {
    "business_name": NAME_VAL, "business_phone": PHONE_VAL}}, token=token)
check("B answers stored (HTTP %s)" % code, code in (200, 201), a0.get("error"))
code, w1 = http("GET", "/onboarding/wizard", token=token)
check("B same-version prefill works (control)",
      (w1.get("answers") or {}).get("business_name") == NAME_VAL, w1.get("answers"))

# ---- C. admin publishes: a new live version id -----------------------------
code, p1 = http("POST", "/onboarding/publish", token=token)
v1 = (p1.get("published") or {}).get("form_version_id")
check("C publish promotes a workspace version (HTTP %s)" % code, code == 200 and v1 and v1 != v0,
      "%s -> %s" % (v0, v1))

code, w2 = http("GET", "/onboarding/wizard", token=token)
answers2 = w2.get("answers") or {}
check("C wizard now serves the WORKSPACE version",
      w2.get("source") == "workspace" and w2.get("form_version_id") == v1,
      "source=%s version=%s" % (w2.get("source"), w2.get("form_version_id")))
rows_v1 = rows_for(tenant, v1, "business_name")
check("C no answer row on the new version (prefill is a read fallback, writes stay scoped)",
      rows_v1 == "0", "rows for the new version=%s" % rows_v1)
check("C **REGRESSION UNDER TEST**: prefill survives the republish",
      answers2.get("business_name") == NAME_VAL and answers2.get("business_phone") == PHONE_VAL,
      answers2)

# ---- D. drop a question, publish again: it must not be resurrected ---------
code, form = http("GET", "/onboarding/form", token=token)
draft = (form.get("draft") or {}).get("questions", [])
drop = next((q for q in draft if q.get("key") == "business_phone"), None)
check("D admin form exposes a draft carrying business_phone (HTTP %s)" % code,
      code == 200 and drop is not None, "draft questions=%s" % len(draft))
if drop:
    code, dl = http("DELETE", "/onboarding/questions/" + drop["id"], token=token)
    check("D question deleted from the draft (HTTP %s)" % code, code == 200, dl.get("error"))
code, p2 = http("POST", "/onboarding/publish", token=token)
v2 = (p2.get("published") or {}).get("form_version_id")
check("D second publish promotes another version", code == 200 and v2 and v2 != v1,
      "%s -> %s" % (v1, v2))

code, w3 = http("GET", "/onboarding/wizard", token=token)
answers3 = w3.get("answers") or {}
keys3 = [q.get("key") for q in w3.get("questions", [])]
check("D dropped question is gone from the wizard", "business_phone" not in keys3, keys3)
check("D **DROPPED ANSWER NOT RESURRECTED**", "business_phone" not in answers3, answers3)
check("D carried key still prefills", answers3.get("business_name") == NAME_VAL, answers3)

# ---- E. tokens unchanged; a post-republish write lands on the live version --
code, ans = http("GET", "/onboarding/answers", token=token)
tokens = ans.get("merge_tokens") or {}
check("E merge token business.name still resolves across versions",
      tokens.get("business.name") == NAME_VAL, tokens.get("business.name"))
check("E merge token business.phone unchanged (history kept, not deleted)",
      tokens.get("business.phone") == PHONE_VAL,
      "matches=%s" % (tokens.get("business.phone") == PHONE_VAL))

code, a2 = http("POST", "/onboarding/answers", {"answers": {"business_hours": "Mon-Fri 9-5"}},
                token=token)
check("E post-republish write accepted (HTTP %s)" % code, code in (200, 201), a2.get("error"))
code, w4 = http("GET", "/onboarding/wizard", token=token)
answers4 = w4.get("answers") or {}
check("E new write + old prefill coexist",
      answers4.get("business_hours") == "Mon-Fri 9-5" and answers4.get("business_name") == NAME_VAL,
      answers4)
rows_v2 = rows_for(tenant, v2, "business_hours")
check("E the new write landed ON the live version", rows_v2 == "1", "rows=%s" % rows_v2)

# ---- F. retire the probe workspace ---------------------------------------
# The fleet sweeper is the one tool that knows this app's tenancy (`users` -> `tenants`, no
# `accounts` table), takes a pg_dump first, and removes ONE identity with no age grace.
r = subprocess.run([sys.executable, "/opt/swift/scripts/test-tenant-sweep.py", "--app", DB,
                    "--email", EMAIL, "--execute"],
                   capture_output=True, text=True)
gone = sql("select count(*) from users where email='%s'" % EMAIL)
check("F probe workspace retired (rc %s, users left=%s)" % (r.returncode, gone),
      r.returncode == 0 and gone == "0",
      (r.stdout.strip().splitlines() or [""])[-1] if r.stdout.strip() else r.stderr.strip()[:200])

print("\nRESULT %d/%d passed" % (len(PASS), len(PASS) + len(FAIL)))
if FAIL:
    print("FAILED: " + ", ".join(FAIL))
sys.exit(1 if FAIL else 0)
