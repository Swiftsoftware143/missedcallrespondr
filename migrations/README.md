# migrations/ — the schema install path

This directory IS how this application's database gets its schema, and the deploy refuses to ship
when it cannot (`deploy-app.sh` step 0b, `/opt/swift/scripts/fromzero-baseline.sh missedcall`).

## How it runs

* **Runner:** `src/db.rs::run_migrations`, called from `src/main.rs` at boot, before the payment
  provider seal and before any backfill. It is `sqlx::migrate!("./migrations")` — the files are
  embedded in the binary at COMPILE time.
* **Order:** version order (the integer prefix of the filename).
* **Ledger:** `_sqlx_migrations`. A version already recorded is not re-applied; a recorded version
  whose CHECKSUM changed aborts the run; a file with no ledger row is applied once.
* **Failure:** logged with the sqlx error variant (`VersionMismatch`, `VersionMissing`, `Dirty`, …)
  and the process REFUSES to serve (exit 1). There is deliberately no `MIGRATIONS_FATAL` escape
  hatch — a schema behind the binary must fail the deploy, not be served with a warning.

**History (kanban t_bb329b9f, 2026-12-07):** until this commit the runner replayed all 76 files on
EVERY boot through `raw_sql` (`src/db.rs`). That is banned by ARCHITECTURE.md rule 14 and was the
reason this repo was RED on §5 criterion 3. The cutover to the ledger ran **zero DDL against
production**: replaying all 76 files on a full copy of live was first proved byte-identical by
whole-catalog + row-count fingerprint (`/opt/swift/audits/t_bb329b9f/out/m2-missedcall/`), and the
ledger was then baselined with `scripts/arch/baseline-ledger.py`, which writes the rows a normal
apply would have written (sha384 per file). The new binary on a copy of live applied nothing, and a
tampered checksum made it exit 1 (`out/m3-missedcall/`).

## Rules for a new change

1. **Never edit an applied file.** sqlx compares checksums and will refuse to boot. A change is a
   NEW file with the next integer.
2. **Naming:** `<version>_<description>.sql`, e.g. `000078_add_widget_table.sql`. Two files with the
   same version are rejected by sqlx at compile time and by `scripts/arch/arch-gate.sh --static`.
3. **One file = one batch**, sent as one simple query; a failure rolls the whole file back. No
   `psql` meta-commands.
4. **Add-only-when-absent** (`CREATE TABLE IF NOT EXISTS`, `ADD COLUMN IF NOT EXISTS`, guarded `DO`
   blocks for constraints) so a restore of an older dump can be converged by a re-run.
5. **No destructive DDL in the release that uses it** (ARCHITECTURE.md rule 15): expand → migrate →
   contract over ≥2 releases.
6. **Before you push:** `scripts/arch/arch-gate.sh --static` must pass and, with `DATABASE_URL` set,
   the full gate must report `ledger: files=N ledger_rows=N problems=0`.
