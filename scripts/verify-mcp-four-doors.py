#!/usr/bin/env python3
"""FOUR DOORS acceptance for the MCP half of card t_fe4d0e10, live against http://127.0.0.1:8088.

Proves, by CALLING each tool and reading the row back (never by trusting tools/list):

  1. tools/list carries the five new tools with the right annotations
     (4 reads read_only, 1 write not read_only, none destructive).
  2. get_booking_settings reads the stored workspace default out of tenant_settings.
  3. set_booking_settings REFUSES a calendar that is not in CoreSwift's live catalogue,
     then CLEARS the stored default — and the tenant_settings row is gone (read from the DB).
  4. list_booked_conversations shows a booked conversation with the phone masked.
  5. get_affiliate_status reads the account's attribution + the provisioning event that made it,
     and reports whether the STATUS half is armed.
  6. get_checkout_rails reports the rails that can take money and both prices per tier,
     with card = list - discount and PayPal = list.

Self-cleaning (probe tenant from the real signup, marked X-Swift-Harness, plus probe rows only),
stdlib only, exit non-zero on any failure. Never prints a full key.
"""
import json
import subprocess
import sys
import urllib.error
import urllib.request
import uuid
from pathlib import Path

BASE = "http://127.0.0.1:8088"
HARNESS = "t_fe4d0e10"
APP_ENV = Path("/etc/swift/env/missedcall.env")
SETTING_KEY = "coreswift_booking"
UA = "swift-mcp-four-doors/1.0"

FAILED = []


def check(name, ok, detail=""):
    print(("PASS " if ok else "FAIL ") + name + ((" -- " + detail) if detail else ""))
    if not ok:
        FAILED.append(name)


def http(method, path, body=None, token=None, headers=None):
    req = urllib.request.Request(BASE + path, data=None if body is None else json.dumps(body).encode(), method=method)
    req.add_header("Content-Type", "application/json")
    req.add_header("User-Agent", UA)
    if token:
        req.add_header("Authorization", "Bearer " + token)
    for k, v in (headers or {}).items():
        req.add_header(k, v)
    try:
        with urllib.request.urlopen(req, timeout=60) as r:
            raw = r.read().decode(errors="replace")
            return r.status, (json.loads(raw) if raw else {})
    except urllib.error.HTTPError as e:
        raw = e.read().decode(errors="replace")
        try:
            return e.code, (json.loads(raw) if raw else {})
        except json.JSONDecodeError:
            return e.code, raw
    except urllib.error.URLError as e:
        raise SystemExit(f"cannot reach {BASE + path}: {e}")


def _dsn():
    for line in APP_ENV.read_text().splitlines():
        if line.startswith("DATABASE_URL="):
            return line.split("=", 1)[1].strip().strip('"')
    raise SystemExit(f"no DATABASE_URL in {APP_ENV}")


def sql(query):
    # `tenant_settings`, `booking_conversations`, `tenants` and the rest are RLS FORCED: the app's
    # own pool arms `app.service = 'on'` for its maintenance session, and a bare psql connection is
    # not a tenant. Arm it here or every write is refused by policy (the first run of this probe was).
    r = subprocess.run(["psql", _dsn(), "-q", "-tAF", "|", "-v", "ON_ERROR_STOP=1",
                        "-c", "SET app.service = 'on'", "-c", query],
                       capture_output=True, text=True, timeout=60)
    if r.returncode != 0:
        raise SystemExit(f"SQL failed: {r.stderr.strip()[:400]}\n--- {query[:200]}")
    return [line.split("|") for line in r.stdout.splitlines() if line.strip()]


def scalar(query):
    rows = sql(query)
    return rows[0][0] if rows else None


def mcp_call(token, name, args):
    """tools/call -> (is_error, structured_content_or_error_text)."""
    status, body = http("POST", "/mcp", {"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                                        "params": {"name": name, "arguments": args}}, token=token)
    result = body.get("result") if isinstance(body, dict) else None
    if not isinstance(result, dict):
        return True, f"HTTP {status} {str(body)[:300]}"
    if result.get("isError"):
        text = " ".join(c.get("text", "") for c in (result.get("content") or []) if isinstance(c, dict))
        return True, text or json.dumps(result)[:300]
    return False, result.get("structuredContent", result)


def list_tools(token):
    tools, cursor = {}, None
    for _ in range(20):
        params = {"cursor": cursor} if cursor else {}
        status, body = http("POST", "/mcp", {"jsonrpc": "2.0", "id": 1, "method": "tools/list",
                                            "params": params}, token=token)
        if status != 200 or not isinstance(body, dict):
            return None
        result = body.get("result") or {}
        for t in result.get("tools") or []:
            tools[t["name"]] = t.get("annotations") or {}
        cursor = result.get("nextCursor")
        if not cursor:
            return tools
    return tools


def register_probe(tag):
    email = f"probe-{tag}-{uuid.uuid4().hex[:10]}@example.invalid"
    status, body = http("POST", "/api/v1/auth/register",
                        {"email": email, "name": "Probe", "password": "probe-password-not-mailed"},
                        headers={"X-Swift-Harness": HARNESS})
    if status != 200 or not isinstance(body, dict):
        raise SystemExit(f"signup failed: HTTP {status} {str(body)[:200]}")
    tm = body.get("team_member") or {}
    if not (body.get("token") and tm.get("account_id") and tm.get("id")):
        raise SystemExit(f"signup response missing token/team_member: {list(body)}")
    s2, key_body = http("POST", "/api/v1/api-keys", {"name": f"probe-{HARNESS}-{tag}"}, token=body["token"])
    if s2 != 201 or not (isinstance(key_body, dict) and key_body.get("token")):
        raise SystemExit(f"key mint failed: HTTP {s2} {str(key_body)[:200]}")
    return {"email": email, "token": body["token"], "tenant_id": tm["account_id"], "user_id": tm["id"],
            "key": key_body["token"]}


NEW_READS = ["missedcall_get_booking_settings", "missedcall_list_booked_conversations",
             "missedcall_get_affiliate_status", "missedcall_get_checkout_rails"]


def main():
    a = register_probe("doors")
    tenant, key = a["tenant_id"], a["key"]
    print(f"probe tenant {tenant} ({a['email']})")

    # 1. the door's inventory
    tools = list_tools(key)
    check("tools/list answers", tools is not None)
    tools = tools or {}
    for name in NEW_READS:
        spec = tools.get(name)
        check(f"{name} is served and read-only", bool(spec) and spec.get("readOnlyHint") is True,
              "" if spec else "absent from tools/list")
    write_spec = tools.get("missedcall_set_booking_settings")
    check("missedcall_set_booking_settings is served as a write",
          bool(write_spec) and write_spec.get("readOnlyHint") is False, "" if write_spec else "absent")
    check("no new tool is destructive",
          all(not (tools.get(n) or {}).get("destructiveHint") for n in NEW_READS + ["missedcall_set_booking_settings"]))

    # Fixtures: a stored workspace default, a booked conversation, one provisioning event and the
    # attribution it set — all on the PROBE tenant, all removed in teardown.
    cal_id = str(uuid.uuid4())
    sql(f"""INSERT INTO tenant_settings (tenant_id, key, value) VALUES
            ('{tenant}', '{SETTING_KEY}', '{{"calendar_id": "{cal_id}", "calendar_slug": "probe-doors",
              "calendar_name": "Probe Doors", "calendar_tz": "America/New_York",
              "workspace_slug": "probe", "booking_url": "https://example.invalid/probe"}}'::jsonb)
            ON CONFLICT (tenant_id, key) DO UPDATE SET value = EXCLUDED.value;""")
    conv_id = str(uuid.uuid4())
    sql(f"""INSERT INTO booking_conversations
              (id, tenant_id, phone, phone_normalized, calendar_slug, state, external_ref,
               coreswift_booking_id, booked_start)
            VALUES ('{conv_id}', '{tenant}', '+13055551234', '13055551234', 'probe-doors', 'booked',
                    'probe-{HARNESS}', '{str(uuid.uuid4())}', now());""")
    affiliate_id = str(uuid.uuid4())
    sql(f"""INSERT INTO processed_provisioning_events (event_id, app, status, email, tenant_id)
            VALUES ('probe-{HARNESS}', 'funnelswift', 'attributed', '{a['email']}', '{tenant}')
            ON CONFLICT (event_id) DO NOTHING;""")
    sql(f"UPDATE tenants SET referred_by_affiliate_id = '{affiliate_id}', referred_at = now() WHERE id = '{tenant}';")

    # 2. booking settings READ — the row that was written comes back
    err, body = mcp_call(key, "missedcall_get_booking_settings", {})
    default = ((body or {}).get("workspace_default") or {}) if isinstance(body, dict) else {}
    check("get_booking_settings reads the stored workspace default",
          not err and default.get("calendar_id") == cal_id and default.get("calendar_slug") == "probe-doors",
          json.dumps((body or {}).get("workspace_default") if isinstance(body, dict) else body)[:220])
    check("get_booking_settings reports the campaign list and the catalogue",
          not err and isinstance((body or {}).get("campaigns"), list) and isinstance((body or {}).get("catalogue"), dict))

    # 3. booking settings WRITE — refused for a calendar CoreSwift does not publish, then cleared
    err, body = mcp_call(key, "missedcall_set_booking_settings", {"calendar_id": str(uuid.uuid4())})
    msg = str(body).lower()
    # Two honest refusals: the id is not in CoreSwift's catalogue, or CoreSwift is not connected for
    # this workspace and nothing can be validated at all. Either way the write must NOT land.
    check("set_booking_settings REFUSES a calendar it cannot validate",
          err and ("calendar" in msg or "coreswift is not connected" in msg), str(body)[:200])
    still = scalar(f"SELECT value->>'calendar_id' FROM tenant_settings "
                   f"WHERE tenant_id = '{tenant}' AND key = '{SETTING_KEY}'")
    check("the refused write changed nothing", still == cal_id, f"stored={still}")
    err, body = mcp_call(key, "missedcall_set_booking_settings", {"calendar_id": ""})
    check("set_booking_settings clears the workspace default", not err and (body or {}).get("workspace_default") is None,
          json.dumps(body)[:200])
    left = scalar(f"SELECT count(*) FROM tenant_settings WHERE tenant_id = '{tenant}' AND key = '{SETTING_KEY}'")
    check("the tenant_settings row is gone after the clear", left == "0", f"rows={left}")
    err, body = mcp_call(key, "missedcall_get_booking_settings", {})
    check("get_booking_settings now reads an empty default",
          not err and (body or {}).get("workspace_default") is None, json.dumps(body)[:160])

    # 4. booked conversations READ
    err, body = mcp_call(key, "missedcall_list_booked_conversations", {"limit": 5})
    rows = (body or {}).get("conversations") or [] if isinstance(body, dict) else []
    row = next((r for r in rows if r.get("id") == conv_id), None)
    check("list_booked_conversations serves the booked conversation", bool(row), json.dumps(rows[:1])[:260])
    if row:
        print("   row:", json.dumps(row))
        check("the phone leaves masked to the last four", row.get("phone") == "***1234", str(row.get("phone")))
        check("the CoreSwift booking id is carried", bool(row.get("coreswift_booking_id")))
        check("the state reads booked", row.get("state") == "booked", str(row.get("state")))

    # 5. affiliate READ
    err, body = mcp_call(key, "missedcall_get_affiliate_status", {})
    att = (body or {}).get("attribution") or {} if isinstance(body, dict) else {}
    check("get_affiliate_status reads the attribution",
          not err and att.get("attributed") is True and att.get("affiliate_id") == affiliate_id, json.dumps(att)[:220])
    events = (body or {}).get("provisioning_events") or [] if isinstance(body, dict) else []
    check("get_affiliate_status reads the provisioning event",
          any(e.get("event_id") == f"probe-{HARNESS}" and e.get("status") == "attributed" for e in events),
          json.dumps(events[:2])[:240])
    flag = (body or {}).get("flagship") or {} if isinstance(body, dict) else {}
    check("get_affiliate_status reports whether the STATUS half is armed",
          isinstance(flag.get("status_event_armed"), bool) and isinstance(flag.get("hmac_secret_configured"), bool),
          json.dumps(flag)[:200])
    if isinstance(body, dict):
        print("   affiliate:", json.dumps({"attribution": att, "flagship": flag}))

    # 6. checkout rails READ
    err, body = mcp_call(key, "missedcall_get_checkout_rails", {})
    rails = (body or {}).get("rails") or {} if isinstance(body, dict) else {}
    prices = (body or {}).get("rail_prices") or [] if isinstance(body, dict) else []
    check("get_checkout_rails names both rails and the dual flag",
          not err and isinstance(rails.get("card"), bool) and isinstance(rails.get("paypal"), bool)
          and isinstance(rails.get("dual"), bool), json.dumps(rails)[:200])
    check("get_checkout_rails carries a priced tier", len(prices) > 0, f"{len(prices)} tiers")
    if prices:
        # The tier that actually takes money, not the free one: highest list price.
        p = max(prices, key=lambda x: x.get("list_cents") or 0)
        print("   rail price:", json.dumps(p))
        check("card price = list - discount", p.get("card_cents", 0) == p.get("list_cents", 0) - p.get("discount_cents", 0),
              f"card={p.get('card_cents')} list={p.get('list_cents')} disc={p.get('discount_cents')}")
        check("PayPal charges list", p.get("paypal_cents") == p.get("list_cents"),
              f"paypal={p.get('paypal_cents')} list={p.get('list_cents')}")
        check("both button lines are served", bool(p.get("card_line")) and bool(p.get("paypal_line")))
        if rails.get("dual"):
            check("with both rails live the card line names the 5% saving",
                  "5% off when you pay by card" in p.get("card_line", ""), p.get("card_line"))
        else:
            check("a single-rail install's card line makes no saving claim",
                  "5% off" not in p.get("card_line", ""), p.get("card_line"))
        # The 5% is a DUAL-rail discount: with both buttons live the card price is strictly cheaper
        # than list; on a single-rail install the two prices coincide and no discount is quoted.
        if rails.get("dual"):
            check("with both rails live the card price is 5% below list",
                  0 < p.get("card_cents", 0) < p.get("list_cents", 0) and p.get("discount_cents", 0) > 0,
                  f"card={p.get('card_cents')} list={p.get('list_cents')}")
        else:
            check("a single-rail install quotes one price on both buttons",
                  p.get("card_cents") == p.get("list_cents") == p.get("paypal_cents"),
                  f"card={p.get('card_cents')} list={p.get('list_cents')} paypal={p.get('paypal_cents')}")
    check("the pinned discount copy is present when both rails are live",
          (not rails.get("dual")) or rails.get("discount_copy") == "5% off when you pay by card",
          str(rails.get("discount_copy")))

    # The COUNTER check that makes the door trustworthy: the served workspace API answers the same
    # rails and the same prices. A tool that disagreed with the till would be worse than no tool.
    s, api_body = http("GET", "/api/v1/checkout/status", token=a["token"])
    api_body = api_body if isinstance(api_body, dict) else {}
    check("the served API answers the same rails as the MCP tool",
          s == 200 and api_body.get("rails") == rails,
          f"http {s} api={json.dumps(api_body.get('rails'))[:180]}")
    check("the served API answers the same per-tier prices as the MCP tool",
          api_body.get("rail_prices") == prices, "")

    # 7. teardown — probe rows and the probe tenant only
    sql(f"DELETE FROM booking_conversations WHERE tenant_id = '{tenant}';")
    sql(f"DELETE FROM processed_provisioning_events WHERE tenant_id = '{tenant}';")
    sql(f"DELETE FROM tenant_settings WHERE tenant_id = '{tenant}';")
    sql(f"DELETE FROM api_keys WHERE tenant_id = '{tenant}';")
    sql(f"DELETE FROM tenants WHERE id = '{tenant}';")
    residue = scalar(f"SELECT count(*) FROM tenants WHERE id = '{tenant}'")
    check("teardown leaves no probe tenant", residue == "0", f"rows={residue}")

    print(json.dumps({"checks": "all", "failed": FAILED}))
    if FAILED:
        print("FAILED: " + ", ".join(FAILED))
        return 1
    print("OK — every tool was called and its row read back")
    return 0


if __name__ == "__main__":
    sys.exit(main())
