#!/usr/bin/env python3
"""Fleet lead-capture contract acceptance for MissedCall Respondr (kanban t_2297a0df).

Proves, live against http://127.0.0.1:8088, the contract shipped in src/lead_capture.rs
(ARCHITECTURE.md 3.5): a capture whose answers are labelled "Name" / "Phone" / "Email" maps
itself into the standard columns with no explicit field, an unrecognised answer is preserved
under its own label, and a value that cannot pass its rule is refused with the exact sentence
a person sees — where before the same payload was stored as an empty name or a bounce-bound
address.

  1. REST lead from LABELS ONLY (name/phone/email absent; custom_fields carries them)
     -> name/phone/email populated and NORMALISED (email lower-cased, phone digits only),
        the unknown label preserved.
  2. REST lead with a bad email -> 422 carrying the contract sentence, NO row written.
  3. REST lead with no name anywhere -> 422 carrying the name sentence, NO row written.
  4. REST contact with an empty phone (captured by email only) -> created, phone stored empty.
  5. REST lead PUT normalises the email it carries (mixed case -> lower case).
  6. MCP create_contact with a mistyped phone -> Invalid carrying the same sentence a form shows.
  7. MCP create_lead maps labels out of custom_fields (business name kept under its label).
  8. teardown: probe tenant, keys and rows removed; residue 0.

Self-cleaning, stdlib only, exit non-zero on any failure. Never prints a full key.
"""
import json
import subprocess
import sys
import uuid
from pathlib import Path

BASE = "http://127.0.0.1:8088"
HARNESS = "t_2297a0df"
APP_ENV = Path("/etc/swift/env/missedcall.env")
UA = "swift-lead-capture-acceptance/1.0"

EMAIL_SENTENCE = "Please enter an email address like name@example.com."
NAME_SENTENCE = "Please enter your name."
PHONE_SENTENCE = "Please enter a phone number — a phone number can only contain digits."

FAILED = []


def check(name, ok, detail=""):
    print(("PASS " if ok else "FAIL ") + name + ((" -- " + detail) if detail else ""))
    if not ok:
        FAILED.append(name)


def http(method, path, body=None, token=None, headers=None):
    hdrs = {"User-Agent": UA, "Accept": "application/json"}
    data = None
    if body is not None:
        data = json.dumps(body).encode()
        hdrs["Content-Type"] = "application/json"
    if token:
        hdrs["Authorization"] = "Bearer " + token
    if headers:
        hdrs.update(headers)
    import urllib.error
    import urllib.request

    req = urllib.request.Request(BASE + path, data=data, headers=hdrs, method=method)
    try:
        with urllib.request.urlopen(req, timeout=30) as r:
            raw = r.read().decode()
            return r.status, (json.loads(raw) if raw.strip() else {})
    except urllib.error.HTTPError as e:
        raw = e.read().decode()
        try:
            return e.code, json.loads(raw) if raw.strip() else {}
        except json.JSONDecodeError:
            return e.code, {"raw": raw}


def _dsn():
    for line in APP_ENV.read_text().splitlines():
        if line.startswith("DATABASE_URL="):
            return line.split("=", 1)[1].strip().strip('"')
    raise SystemExit(f"no DATABASE_URL in {APP_ENV}")


def sql(query):
    r = subprocess.run(
        ["psql", _dsn(), "-tAF", "|", "-v", "ON_ERROR_STOP=1", "-c", query],
        capture_output=True, text=True, timeout=60,
    )
    if r.returncode != 0:
        raise SystemExit(f"SQL failed: {r.stderr.strip()[:400]}\n--- {query[:200]}")
    return [line.split("|") for line in r.stdout.splitlines() if line.strip()]


def scalar(query):
    rows = sql(query)
    return rows[0][0] if rows else None


def mcp_call(token, name, args):
    status, body = http(
        "POST", "/mcp",
        {"jsonrpc": "2.0", "id": 1, "method": "tools/call",
         "params": {"name": name, "arguments": args}},
        token=token,
    )
    result = body.get("result") if isinstance(body, dict) else {}
    if isinstance(result, dict) and "structuredContent" in result:
        return status, result.get("structuredContent")
    return status, result


def tool_error(payload):
    """The sentence a refusal carries, in whatever shape the door wraps it.

    The door answers a rule refusal as {"error": "invalid", "message": "<sentence>"} (the code
    and the sentence are siblings), and other failures as {"error": {"message": ...}}. Read the
    human sentence first, then the nested message, and only then fall back to the bare code.
    """
    if not isinstance(payload, dict):
        return ""
    msg = payload.get("message")
    if isinstance(msg, str) and msg:
        return msg
    err = payload.get("error")
    if isinstance(err, dict):
        return str(err.get("message") or err)
    return str(err or "")


def register_probe():
    email = f"probe-{HARNESS}-{uuid.uuid4().hex[:10]}@example.invalid"
    status, body = http(
        "POST", "/api/v1/auth/register",
        {"email": email, "name": "Probe", "password": "probe-password-not-mailed"},
        headers={"X-Swift-Harness": HARNESS},
    )
    if status != 200 or not isinstance(body, dict):
        raise SystemExit(f"signup failed: HTTP {status} {str(body)[:200]}")
    jwt = body.get("token")
    tm = body.get("team_member") or {}
    tenant_id, user_id = tm.get("account_id"), tm.get("id")
    if not (jwt and tenant_id and user_id):
        raise SystemExit(f"signup response missing token/team_member: {list(body)}")
    s2, key_body = http("POST", "/api/v1/api-keys", {"name": f"probe-{HARNESS}"}, token=jwt)
    if s2 != 201 or not isinstance(key_body, dict) or not key_body.get("token"):
        raise SystemExit(f"key mint failed: HTTP {s2} {str(key_body)[:200]}")
    return {"tenant_id": tenant_id, "user_id": user_id, "email": email, "key": key_body["token"]}


def main():
    p = register_probe()
    tid, key = p["tenant_id"], p["key"]

    # ── 1. labels only: the five standard fields map themselves ────────────────────────────────
    s, lead = http("POST", "/api/v1/leads", {
        "custom_fields": {
            "Name": "Sofia Alvarez",
            "Phone": "(305) 555-0142",
            "Email": "SOFIA@Example.COM",
            "What is your goal?": "Fix my roof",
        },
    }, token=key)
    check("1a labels-only capture accepted", s in (200, 201), f"HTTP {s} {str(lead)[:180]}")
    lead = lead if isinstance(lead, dict) else {}
    check("1b name mapped out of the answers", lead.get("name") == "Sofia Alvarez", repr(lead.get("name")))
    check("1c phone normalised to digits", lead.get("phone") == "3055550142", repr(lead.get("phone")))
    check("1d email mapped and lower-cased", lead.get("email") == "sofia@example.com", repr(lead.get("email")))
    cf = lead.get("custom_fields") or {}
    check("1e unrecognised answer preserved under its own label",
          cf.get("What is your goal?") == "Fix my roof", str(cf)[:180])
    lead_id = lead.get("id")

    # ── 2. a bad email refuses the capture with the contract sentence ──────────────────────────
    before = int(scalar(f"SELECT COUNT(*) FROM leads WHERE tenant_id = '{tid}'") or 0)
    s, err = http("POST", "/api/v1/leads", {"name": "Bad Email", "email": "not-an-email"}, token=key)
    check("2a bad email -> 422", s == 422, f"HTTP {s}")
    check("2b 422 carries the email sentence", EMAIL_SENTENCE in json.dumps(err), str(err)[:180])
    after = int(scalar(f"SELECT COUNT(*) FROM leads WHERE tenant_id = '{tid}'") or 0)
    check("2c no row written for a refused capture", before == after, f"{before} -> {after}")

    # ── 3. a capture with no name anywhere is refused, not stored blank ────────────────────────
    s, err = http("POST", "/api/v1/leads", {"phone": "3055550143"}, token=key)
    check("3a nameless capture -> 422", s == 422, f"HTTP {s}")
    check("3b 422 carries the name sentence", NAME_SENTENCE in json.dumps(err), str(err)[:180])
    check("3c no blank-named row",
          scalar(f"SELECT COUNT(*) FROM leads WHERE tenant_id = '{tid}' AND name = ''") == "0", "")

    # ── 4. a contact captured by email only (empty phone) stays legal ──────────────────────────
    s, contact = http("POST", "/api/v1/contacts", {
        "name": "Email Only", "phone": "", "email": "only@example.com",
    }, token=key)
    check("4a email-only contact accepted", s in (200, 201), f"HTTP {s} {str(contact)[:180]}")
    contact = contact if isinstance(contact, dict) else {}
    cid = contact.get("id")
    check("4b phone stored empty", contact.get("phone") in ("", None), repr(contact.get("phone")))
    if cid:
        # psql prints an empty field as an empty line and the row filter drops it, so bracket it.
        check("4c row exists with an empty phone",
              scalar(f"SELECT '[' || COALESCE(phone,'') || ']' FROM contacts WHERE id = '{cid}'") == "[]",
              "")

    # ── 5. an edit stores the normalised form it carries ───────────────────────────────────────
    if lead_id:
        s, upd = http("PUT", f"/api/v1/leads/{lead_id}", {"email": "NEW@Example.COM"}, token=key)
        check("5a lead edit accepted", s in (200, 201), f"HTTP {s} {str(upd)[:180]}")
        check("5b edit stored the lower-cased address",
              (upd or {}).get("email") == "new@example.com", repr((upd or {}).get("email")))

    # ── 6. the MCP door refuses a mistyped phone with the console's sentence ───────────────────
    s, res = mcp_call(key, "missedcall_create_contact",
                      {"name": "MCP Bad Phone", "phone": "not-a-phone"})
    msg = tool_error(res)
    check("6a MCP mistyped phone refused", bool(msg) and "required" not in msg, msg[:180])
    check("6b refusal carries the phone sentence", PHONE_SENTENCE in msg, msg[:180])

    # ── 7. the MCP door maps labels out of custom_fields too ──────────────────────────────────
    s, res = mcp_call(key, "missedcall_create_lead", {
        "name": "Agent Lead", "phone": "(305) 555-0199",
        "custom_fields": {"Company": "Alvarez Roofing", "What is your goal?": "Estimate"},
    })
    mlead = res if isinstance(res, dict) else {}
    check("7a MCP lead accepted", s == 200 and bool(mlead.get("id")), f"HTTP {s} {str(res)[:180]}")
    # The tool documents "Returns the lead's id" and returns exactly that, so the mapping contract
    # is proved on the STORED row, read back by the id the door handed us.
    mid = mlead.get("id")
    stored = [""]
    if mid:
        rows = sql(
            "SELECT COALESCE(phone,''), COALESCE(custom_fields->>'business_name',''), "
            "COALESCE(custom_fields->>'What is your goal?','') "
            f"FROM leads WHERE id = '{mid}' AND tenant_id = '{tid}'"
        )
        stored = rows[0] if rows else ["", "", ""]
    stored = (stored + ["", "", ""])[:3]
    check("7b MCP phone normalised", stored[0] == "3055550199", repr(stored[0]))
    check("7c business name kept under its canonical label",
          stored[1] == "Alvarez Roofing", repr(stored[1]))
    check("7d unknown answer preserved", stored[2] == "Estimate", repr(stored[2]))

    # ── 8. teardown + residue ──────────────────────────────────────────────────────────────────
    sql(
        f"DELETE FROM leads WHERE tenant_id = '{tid}';"
        f"DELETE FROM contacts WHERE tenant_id = '{tid}';"
        f"DELETE FROM api_keys WHERE tenant_id = '{tid}';"
        f"DELETE FROM users WHERE tenant_id = '{tid}';"
        f"DELETE FROM tenants WHERE id = '{tid}';"
    )
    check("8a probe tenant residue == 0",
          scalar(f"SELECT COUNT(*) FROM tenants WHERE id = '{tid}'") == "0", "")
    check("8b probe lead/contact residue == 0",
          scalar(f"SELECT (SELECT COUNT(*) FROM leads WHERE tenant_id = '{tid}')"
                 f" + (SELECT COUNT(*) FROM contacts WHERE tenant_id = '{tid}')") == "0", "")

    print()
    if FAILED:
        print(f"{len(FAILED)} CHECK(S) FAILED: " + "; ".join(FAILED))
        return 1
    print("ALL CHECKS PASSED")
    return 0


if __name__ == "__main__":
    sys.exit(main())
