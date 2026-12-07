# scripts/arch/ — the mechanical side of ARCHITECTURE.md v1

Everything here is read-only against the database and runnable by hand, by CI, and by the deploy.

| file | what it proves |
|---|---|
| `fleet_audit.sql` | the 17 data-housing/security rules, one row per finding (rule 17) |
| `jsonb_secret_scan.sql` | no secret/PII key inside any `jsonb` column (rule 11) |
| `ledger_check.py` | `_sqlx_migrations` == `migrations/*.sql`, sha384 per file, nothing failed (rule 14) |
| `arch-gate.sh` | runs the three above; **ratchet** — no NEW findings vs `audit-baseline.tsv`, ledger must match |
| `audit-baseline.tsv` | the frozen count per check id. The only way it moves is `--update-baseline` in a commit that explains the movement |
| `known-gaps.tsv` | a waiver with a reason and the card that removes it. **A waiver is debt, not a pass** — it is printed on every run |

## Usage

```bash
scripts/arch/arch-gate.sh --static                        # files only, no DB (CI)
DATABASE_URL=… scripts/arch/arch-gate.sh                  # full gate
DATABASE_URL=… scripts/arch/arch-gate.sh --update-baseline # freeze today's counts (commit it)
```

Exit codes: `0` pass, `1` drift / new finding, `2` cannot run (no DB, no baseline).

The deploy wrapper (`/opt/swift/bin/deploy-missedcallrespondr.sh`) runs the full gate before it
builds; `SKIP_ARCH_GATE=1` is the documented bypass and must be named in the commit that uses it.

## What the ratchet means

The 233 findings frozen in `audit-baseline.tsv` (2026-12-07) are the migration programme's work
queue, not an accepted state. A change that adds a table without `tenant_id` and RLS, an index that
does not lead with `tenant_id`, a secret column without `key_version`, or a `jsonb` in a third place
fails the gate immediately. Lowering a count is always welcome; lower the baseline in the same
commit so the improvement cannot silently regress.
