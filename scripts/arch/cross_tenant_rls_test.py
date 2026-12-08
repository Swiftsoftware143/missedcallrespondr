#!/usr/bin/env python3
"""Cross-tenant isolation acceptance for the APP role (ARCHITECTURE §5.2; kanban t_36ddae49).

WHAT THIS PROVES, and why each arm exists
  1. ROLE POSTURE — the connecting role is a login, NOT a superuser, NOT BYPASSRLS, and owns no
     table. Without this the rest is theatre: a superuser or an owner reads straight through every
     policy (`ARCHITECTURE §6 trap #3`).
  2. FAIL CLOSED — a connection with NO app.tenant_id / app.service GUC sees ZERO rows in every
     RLS table. Unset must never mean "everything".
  3. READ ARM — under app.tenant_id = A, no row of tenant B is visible in ANY tenant table, while
     A's own rows ARE visible (so the zero is isolation, not an empty database).
  4. WRITE ARM — under scope A, INSERT of a tenant-B row is refused by the policy (SQLSTATE 42501),
     and UPDATE of an existing tenant-B row matches 0 rows. The read arm alone would not catch a
     WITH CHECK that is missing.
  5. SERVICE ARM — app.service='on' still sees the tenant-B row, proving the instrument (2)-(4) is
     measuring a real, populated table rather than an empty one.

Connects ONLY as the app role: it needs no owner credentials. Tenant A/B are discovered from live
data through the service scope, so the test is not pinned to fixture ids.

Usage:
  scripts/arch/cross-tenant-rls-test.sh            # APP_DATABASE_URL, else derived from pw file
Exit: 0 all arms pass, 1 a failure, 2 cannot run (no app-role URL / no RLS tables).
"""
import os
import subprocess
import sys
import urllib.parse as up

FAIL = 0


def say(label, detail):
    print(f"{label:<34} {detail}", flush=True)


def bad(label, detail):
    global FAIL
    FAIL = 1
    print(f"{label:<34} FAIL {detail}", flush=True)


def psql(url, sql, stop=True, gucs=None):
    """Run one statement; return (rc, stdout, stderr).

    The tenant/service scope is passed as PGOPTIONS (`-c app.tenant_id=…`) rather than a `SET`
    statement, so the psql session starts in exactly the state the app's acquire hook produces and
    the command tag of a SET can never be mistaken for a row.
    """
    env = dict(os.environ)
    opts = []
    for k, v in (gucs or {}).items():
        opts += ["-c", f"{k}={v}"]
    if opts:
        env["PGOPTIONS"] = " ".join(opts)
    cmd = ["psql", url, "-qAt", "-F", "\t", "-v", f"ON_ERROR_STOP={'1' if stop else '0'}", "-c", sql]
    p = subprocess.run(cmd, capture_output=True, text=True, env=env)
    return p.returncode, p.stdout.strip(), p.stderr.strip()


def resolve_app_url():
    url = os.environ.get("APP_DATABASE_URL", "").strip()
    if url:
        return url
    role = os.environ.get("APP_ROLE", "app_mcr")
    pw_file = os.environ.get("APP_PW_FILE", f"/root/.swift_apprw_{role.removeprefix('app_')}_pw")
    base = os.environ.get("MIGRATION_DATABASE_URL") or os.environ.get("DATABASE_URL") or ""
    if not base or not os.path.exists(pw_file):
        return ""
    pw = open(pw_file, encoding="utf-8").read().strip()
    p = up.urlsplit(base)
    db = os.environ.get("APP_DB") or (p.path or "/").lstrip("/")
    return "postgres://%s:%s@%s:%s/%s" % (
        role, up.quote(pw, safe=""), p.hostname or "localhost", p.port or 5432, db)


def tenant_tables(url):
    rc, out, err = psql(url, """
        SELECT c.relname
          FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
         WHERE n.nspname = 'public' AND c.relkind = 'r' AND c.relname <> '_sqlx_migrations'
           AND EXISTS (SELECT 1 FROM information_schema.columns ic
                        WHERE ic.table_schema = 'public' AND ic.table_name = c.relname
                          AND ic.column_name = 'tenant_id')
         ORDER BY c.relname""")
    if rc != 0:
        return [], err
    return [t for t in out.splitlines() if t], ""


def main():
    url = resolve_app_url()
    if not url:
        say("app-role url", "MISSING — set APP_DATABASE_URL or provision the role first")
        return 2

    tables, err = tenant_tables(url)
    if not tables:
        say("rls tables", f"none found ({err[:160]})")
        return 2
    say("rls tables", f"{len(tables)} table(s) carry tenant_id")

    # ---- 1. role posture -----------------------------------------------------------------------
    rc, out, err = psql(url, """
        SELECT r.rolsuper, r.rolbypassrls, r.rolcanlogin,
               (SELECT count(*) FROM pg_tables t
                 WHERE t.schemaname = 'public' AND t.tableowner = r.rolname)
          FROM pg_roles r WHERE r.rolname = current_user""")
    if rc != 0 or not out:
        bad("role posture", err[:160])
        return 1
    su, bypass, login, owned = out.split("\t")
    say("role posture", f"user={url.split('://')[1].split(':')[0]} superuser={su} bypassrls={bypass} "
                        f"login={login} tables_owned={owned}")
    if su != "f" or bypass != "f" or login != "t" or owned != "0":
        bad("role posture", "the RLS guarantee does not bind this role")

    # ---- 2. pick two REAL tenants, through the service scope ------------------------------------
    candidates = ["users", "api_keys", "leads", "clients", "tenants_settings", "delivery_job"]
    candidates += [t for t in tables if t not in candidates]
    a = b = table = ""
    for t in candidates:
        if t not in tables:
            continue
        rc, out, err = psql(url, f"""SELECT tenant_id, count(*) FROM public."{t}" GROUP BY 1
             ORDER BY 2 DESC, 1 LIMIT 2""", stop=True, gucs={"app.service": "on"})
        if rc != 0:
            continue
        rows = [ln.split("\t") for ln in out.splitlines() if ln.strip()]
        if len(rows) == 2 and all(int(r[1]) > 0 for r in rows):
            a, b, table = rows[0][0], rows[1][0], t
            say("tenants picked", f"A={a} B={b} (both hold rows in {t})")
            break
    if not a:
        say("tenants picked", "need two tenants that both own rows in one table — cannot run")
        return 2

    scope_a = {"app.tenant_id": a, "app.service": "off"}
    service = {"app.service": "on"}

    # ---- 3. fail closed: no GUC at all ---------------------------------------------------------
    rc, out, err = psql(
        url, "SELECT coalesce(sum(n),0) FROM (" +
             " UNION ALL ".join(f"SELECT count(*)::bigint AS n FROM public.\"{t}\"" for t in tables)
             + ") s")
    if rc != 0:
        bad("no-scope (fail closed)", err[:200])
    else:
        seen = int(out or 0)
        say("no-scope (fail closed)", f"{len(tables)} tables, visible rows={seen}")
        if seen != 0:
            bad("no-scope (fail closed)", f"{seen} row(s) visible with the GUC unset")

    # ---- 4. read arm: scope A sees its own rows and none of B's --------------------------------
    probe = " UNION ALL ".join(
        f"SELECT '{t}' AS t, count(*) FILTER (WHERE tenant_id = '{b}'::uuid) AS foreign_rows, "
        f"count(*) AS visible_rows FROM public.\"{t}\"" for t in tables)
    rc, out, err = psql(url, f"SELECT t, foreign_rows, visible_rows FROM ({probe}) p "
                             f"WHERE foreign_rows > 0 ORDER BY 1", stop=False, gucs=scope_a)
    if rc not in (0,):
        bad("read arm (scope A)", err[:200])
    else:
        leaked = [ln for ln in out.splitlines() if ln.strip()]
        say("read arm (scope A)", f"{len(tables)} tables, tables exposing tenant B={len(leaked)}")
        for ln in leaked[:5]:
            bad("read arm (scope A)", f"LEAK {ln}")

    rc, out, err = psql(url, "SELECT coalesce(sum(n),0) FROM (" +
                        " UNION ALL ".join(
                            f"SELECT count(*)::bigint AS n FROM public.\"{t}\" WHERE tenant_id = '{a}'::uuid"
                            for t in tables) + ") s", stop=False, gucs=scope_a)
    if rc != 0:
        bad("read arm (own rows)", err[:200])
    else:
        own = int(out or 0)
        say("read arm (own rows)", f"tenant A visible rows={own}")
        if own <= 0:
            bad("read arm (own rows)", "scope A sees none of its own rows — isolation is a blackout")

    # ---- 5. write arm: INSERT/UPDATE of a B row from scope A must be refused -------------------
    rc, out, err = psql(url, "INSERT INTO rls_probes (tenant_id, note) "
                             f"VALUES ('{b}'::uuid, 'cross-tenant-probe')", stop=False, gucs=scope_a)
    msg = (err or "").replace("\n", " ")[:120]
    say("write arm (INSERT as A for B)", f"rc={rc} {msg}")
    if rc == 0:
        bad("write arm (INSERT as A for B)", "the policy allowed a cross-tenant INSERT")
    elif "42501" not in msg and "row-level security" not in msg:
        bad("write arm (INSERT as A for B)", "refused for an unexpected reason — not the policy")

    # a real B row to attack, seeded through the service scope, removed at the end
    psql(url, "DELETE FROM rls_probes WHERE note = 'cross-tenant-probe'", stop=False, gucs=service)
    rc, _, err = psql(url, "INSERT INTO rls_probes (tenant_id, note) "
                           f"VALUES ('{b}'::uuid, 'cross-tenant-probe') RETURNING id", stop=False, gucs=service)
    if rc != 0:
        bad("write arm (seed as service)", err[:160])
    rc, out, err = psql(url, "UPDATE rls_probes SET note = 'hijacked' "
                             "WHERE note = 'cross-tenant-probe' RETURNING id", stop=False, gucs=scope_a)
    say("write arm (UPDATE as A for B)", f"rows matched={len([x for x in out.splitlines() if x.strip()])}")
    if out.strip():
        bad("write arm (UPDATE as A for B)", "the policy allowed a cross-tenant UPDATE")

    rc, out, _ = psql(url, "SELECT count(*) FROM rls_probes WHERE note = 'cross-tenant-probe'",
                      stop=False, gucs=scope_a)
    say("read arm (probe row as A)", f"visible={out or '?'}")
    if (out or "0").strip() not in ("0",):
        bad("read arm (probe row as A)", "tenant B's probe row is visible from scope A")

    # ---- 6. service arm: the same row IS visible, so the instrument is not blind ----------------
    rc, out, err = psql(url, "SELECT count(*) FROM rls_probes "
                             "WHERE note = 'cross-tenant-probe'", stop=True, gucs=service)
    say("service arm (sees B row)", f"visible={out or '?'}")
    if rc != 0 or (out or "0").strip() == "0":
        bad("service arm (sees B row)", "service scope cannot see the probe row — assertion 4/5 mean nothing")

    psql(url, "DELETE FROM rls_probes WHERE note IN "
              "('cross-tenant-probe','hijacked')", stop=False, gucs=service)

    if FAIL == 0:
        print("RESULT: PASS — tenant A cannot read or write tenant B through the app role")
        return 0
    print("RESULT: FAIL — cross-tenant isolation is NOT proven for this database")
    return 1


if __name__ == "__main__":
    sys.exit(main())
