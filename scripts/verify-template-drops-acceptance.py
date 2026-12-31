#!/usr/bin/env python3
"""Acceptance for admin assign per plan + monthly template drops (kanban t_65baf3de, bus 12377).

WHAT IT PROVES — on a COPY of the live database, against the DEPLOYED image
(missedcallrespondr:latest); the live container and database are untouched and nothing is sent:

  1. A workspace token is refused (401) on the admin plan-assign and template-drop routes; a
     platform-admin token reads/writes them.
  2. Admin assign per plan: a template assigned to a plan the account is not on disappears from
     that account's library; assigned to the account's own plan it appears (the library reads the
     account's real active plan, not a query-string hint).
  3. Monthly drop: a queued drop holds its templates out of every library; Release now delivers
     one row per (drop, template, account) to matching plans; the account sees the template marked
     New this month and a second release does not duplicate the delivery.

Usage: python3 scripts/verify-template-drops-acceptance.py [--keep]
Exit 0 only if every check passes.
"""

import base64
import hashlib
import hmac
import json
import os
import re
import subprocess
import sys
import time
import urllib.error
import urllib.request

LIVE_CONTAINER = "missedcallrespondr"
IMAGE = "missedcallrespondr:latest"
APP_PORT = 8983
WORKSPACE_EMAIL = "swiftimpactsolutions@gmail.com"
ADMIN_EMAIL = "swiftsoftware143@yahoo.com"
TID = "voice-receptionist"

checks = []


def check(name, ok, detail=None):
    checks.append((name, bool(ok), detail))
    print(("PASS  " if ok else "FAIL  ") + name + ((" -- " + str(detail)) if detail else ""))
    return bool(ok)


def run(cmd, **kw):
    return subprocess.run(cmd, shell=isinstance(cmd, str), capture_output=True, text=True, **kw)


def docker_env(container):
    out = run(["docker", "inspect", "-f", "{{range .Config.Env}}{{println .}}{{end}}", container])
    if out.returncode != 0:
        raise SystemExit("cannot read the container env: " + out.stderr)
    return [line for line in out.stdout.splitlines() if line.strip()]


def psql(url, sql, tuple_only=True):
    args = ["psql", url, "-v", "ON_ERROR_STOP=1"] + (["-tAc", sql] if tuple_only else ["-c", sql])
    out = run(args)
    if out.returncode != 0:
        raise RuntimeError(f"psql failed: {out.stderr.strip()}\nSQL: {sql[:200]}")
    return out.stdout.strip()


def http(method, url, body=None, headers=None, timeout=25):
    data = None
    hdrs = dict(headers or {})
    if body is not None:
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


def jbody(text):
    try:
        return json.loads(text)
    except Exception:
        return {}


def b64url(raw):
    return base64.urlsafe_b64encode(raw).rstrip(b"=").decode()


def mint_jwt(secret, sub, email, aid, role):
    now = int(time.time())
    header = b64url(json.dumps({"alg": "HS256", "typ": "JWT"}, separators=(",", ":")).encode())
    claims = b64url(
        json.dumps(
            {
                "sub": sub,
                "email": email,
                "aid": aid,
                "role": role,
                "pwd_minted": False,
                "exp": now + 3600,
                "iat": now,
                "wsid": None,
                "via_api_key": False,
            },
            separators=(",", ":"),
        ).encode()
    )
    sig = b64url(hmac.new(secret.encode(), f"{header}.{claims}".encode(), hashlib.sha256).digest())
    return f"{header}.{claims}.{sig}"


def items_of(body):
    v = jbody(body)
    if isinstance(v, list):
        return v
    if isinstance(v, dict) and isinstance(v.get("templates"), list):
        return v["templates"]
    return []


def has_template(items, tid):
    for it in items:
        t = it.get("template", it) if isinstance(it, dict) else {}
        if t.get("id") == tid:
            return it
    return None


def main():
    keep = "--keep" in sys.argv
    stamp = time.strftime("%Y%m%d%H%M%S")
    probe_db = f"probe_td_{stamp}"
    probe_container = f"probe_td_{stamp}"

    env = docker_env(LIVE_CONTAINER)
    live_url = next((e.split("=", 1)[1] for e in env if e.startswith("DATABASE_URL=")), "")
    jwt_secret = next((e.split("=", 1)[1] for e in env if e.startswith("JWT_SECRET=")), "")
    if not live_url or not jwt_secret:
        raise SystemExit("the live container is missing DATABASE_URL or JWT_SECRET")
    owner = ""
    if os.path.exists("/etc/swift/env/missedcall.env"):
        for line in open("/etc/swift/env/missedcall.env"):
            if line.startswith("MIGRATION_DATABASE_URL="):
                owner = line.split("=", 1)[1].strip()
    m = re.match(r"(postgres://[^/]+)/([^?]+)", owner or live_url)
    base_url, live_db = m.group(1), m.group(2)
    live_url = owner or live_url
    probe_owner_url = f"{base_url}/{probe_db}"
    probe_url = re.sub(
        r"/[^/?]+(\?|$)", f"/{probe_db}\\1",
        next(e.split("=", 1)[1] for e in env if e.startswith("DATABASE_URL=")),
    )
    print(f"live db: {live_db}   probe db: {probe_db}")

    psql(live_url, f'CREATE DATABASE "{probe_db}"', tuple_only=False)
    dump = run(["bash", "-lc", f'pg_dump "{live_url}" | psql -q "{probe_owner_url}"'])
    if dump.returncode != 0:
        raise SystemExit("copy failed: " + dump.stderr[-800:])

    row = psql(probe_owner_url, f"SELECT id, tenant_id, role FROM users WHERE lower(email)='{WORKSPACE_EMAIL}'")
    user_id, tenant_id, role = row.split("|")
    row = psql(probe_owner_url, f"SELECT id, tenant_id FROM users WHERE lower(email)='{ADMIN_EMAIL}'")
    admin_id, _admin_tid = row.split("|")
    tenant_plan = psql(
        probe_owner_url,
        "SELECT COALESCE((SELECT p.slug FROM tenant_plans tp JOIN plans p ON p.id = tp.plan_id "
        f"WHERE tp.tenant_id = '{tenant_id}' AND tp.status = 'active' "
        "ORDER BY tp.created_at DESC LIMIT 1), 'free')",
    )
    other_plan = psql(
        probe_owner_url,
        "SELECT slug FROM plans WHERE is_active ORDER BY slug",
    ).splitlines()
    other_plan = next((s for s in other_plan if s and s != tenant_plan), "")
    print(f"workspace tenant {tenant_id} ({role}) plan={tenant_plan}  other plan={other_plan}")

    env_file = f"/tmp/probe_td_{stamp}.env"
    fd = os.open(env_file, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, "w") as fh:
        for line in env:
            if line.startswith(("DATABASE_URL=", "MIGRATION_DATABASE_URL=", "PORT=")):
                continue
            fh.write(line + "\n")

    run(["docker", "rm", "-f", probe_container])
    started = run([
        "docker", "run", "-d", "--name", probe_container, "--network", "host",
        "--env-file", env_file,
        "-e", f"DATABASE_URL={probe_url}",
        "-e", f"MIGRATION_DATABASE_URL={probe_owner_url}",
        "-e", f"PORT={APP_PORT}",
        "-e", "EMAIL_SENDING_PAUSED=1",
        IMAGE,
    ])
    if started.returncode != 0:
        raise SystemExit("probe container did not start: " + started.stderr)
    app_url = f"http://127.0.0.1:{APP_PORT}"

    try:
        ready = False
        for _ in range(60):
            st, _b = http("GET", f"{app_url}/api/v1/health")
            if st == 200:
                ready = True
                break
            time.sleep(1)
        if not ready:
            logs = run(["docker", "logs", "--tail", "30", probe_container]).stdout
            raise SystemExit("probe app never became healthy\n" + logs)

        ws_token = mint_jwt(jwt_secret, user_id, WORKSPACE_EMAIL, tenant_id, role)
        admin_token = mint_jwt(jwt_secret, admin_id, ADMIN_EMAIL, _admin_tid, "super_admin")
        ws_h = {"Authorization": f"Bearer {ws_token}"}
        adm_h = {"Authorization": f"Bearer {admin_token}"}
        base = f"{app_url}/respondr/app/tenants/{tenant_id}"

        # 1. admin routes stay admin-only
        st, _ = http("GET", f"{app_url}/respondr/admin/template-drops", headers=ws_h)
        check("workspace token is refused on template drops (401)", st == 401, st)
        st, _ = http(
            "PUT",
            f"{app_url}/respondr/admin/campaign-templates/{TID}/plans",
            body={"plan_slugs": [other_plan]},
            headers=ws_h,
        )
        check("workspace token is refused on plan assignment (401)", st == 401, st)
        st, body = http("GET", f"{app_url}/respondr/admin/template-drops", headers=adm_h)
        check("platform admin reads template drops (200, empty list)", st == 200 and jbody(body) == [], st)

        # 2. admin assign per plan — read against the account's real plan
        st, _ = http(
            "PUT",
            f"{app_url}/respondr/admin/campaign-templates/{TID}/plans",
            body={"plan_slugs": [other_plan]},
            headers=adm_h,
        )
        check(f"admin assigns {TID} to the '{other_plan}' plan (200)", st == 200, st)
        st, body = http("GET", f"{base}/library", headers=ws_h)
        check(
            f"an account on '{tenant_plan}' does not see a template limited to '{other_plan}'",
            st == 200 and has_template(items_of(body), TID) is None,
            st,
        )
        st, _ = http(
            "PUT",
            f"{app_url}/respondr/admin/campaign-templates/{TID}/plans",
            body={"plan_slugs": [tenant_plan]},
            headers=adm_h,
        )
        check(f"admin assigns {TID} to the account's own plan '{tenant_plan}' (200)", st == 200, st)
        st, body = http("GET", f"{base}/library", headers=ws_h)
        check(
            f"the account now sees it (no ?plan= hint sent)",
            st == 200 and has_template(items_of(body), TID) is not None,
            st,
        )

        # 3. monthly drop — held out while queued, delivered once on release
        st, body = http(
            "POST",
            f"{app_url}/respondr/admin/template-drops",
            body={
                "name": "Probe monthly drop",
                "release_month": time.strftime("%Y-%m", time.gmtime(time.time() + 32 * 86400)),
                "plan_slugs": [tenant_plan],
                "template_ids": [TID],
            },
            headers=adm_h,
        )
        dj = jbody(body)
        drop = dj.get("drop", {})
        drop_id = drop.get("id")
        check("admin queues a monthly drop for a future month", st == 200 and drop.get("status") == "queued", st)
        st, body = http("GET", f"{base}/library", headers=ws_h)
        check("a template in a queued drop is held out of the library", st == 200 and has_template(items_of(body), TID) is None, st)
        st, body = http("POST", f"{app_url}/respondr/admin/template-drops/{drop_id}/release", headers=adm_h)
        rel = jbody(body)
        check("Release now delivers the drop (>= 1 delivery)", st == 200 and rel.get("delivered", 0) >= 1, rel.get("delivered"))
        st, body = http("POST", f"{app_url}/respondr/admin/template-drops/{drop_id}/release", headers=adm_h)
        rel2 = jbody(body)
        check("a second release never duplicates a delivery", st == 200 and rel2.get("delivered") == 0, rel2.get("delivered"))
        st, body = http("GET", f"{base}/library", headers=ws_h)
        item = has_template(items_of(body), TID)
        check(
            "the account sees the delivered template marked New this month",
            st == 200 and item is not None and item.get("delivered") and item.get("new_this_month"),
            item and {k: item.get(k) for k in ("delivered", "new_this_month")},
        )
        st, body = http("GET", f"{app_url}/respondr/admin/template-drops", headers=adm_h)
        lst = jbody(body)
        first = lst[0] if isinstance(lst, list) and lst else {}
        check(
            "the admin drop list shows it released with the delivery count",
            st == 200 and first.get("drop", {}).get("status") == "released" and first.get("delivered", 0) >= 1,
            first.get("delivered"),
        )
        n = psql(
            probe_owner_url,
            f"SELECT count(*) FROM respondr_template_deliveries WHERE drop_id='{drop_id}' AND template_id='{TID}' AND tenant_id='{tenant_id}'",
        )
        check("exactly one delivery row for (drop, template, account)", n == "1", n)
    finally:
        if not keep:
            run(["docker", "rm", "-f", probe_container])
            run(["psql", live_url, "-c", f'DROP DATABASE IF EXISTS "{probe_db}"'])
            if os.path.exists(env_file):
                os.unlink(env_file)

    failed = [n for n, ok, _ in checks if not ok]
    print(f"\n{len(checks) - len(failed)}/{len(checks)} checks passed")
    if failed:
        print("FAILED: " + " | ".join(failed))
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
