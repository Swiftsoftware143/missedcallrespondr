// Seeded fixture for the legacy-tenant-column check (kanban t_6a8c7713).
//
// This file is NOT part of the build (it lives under scripts/arch/fixtures/, not src/).
// scripts/arch/arch-gate.sh runs check-legacy-tenant-columns.py against THIS directory and
// FAILS the gate if the checker passes: a detector that cannot fail is not a gate. The query
// below is the exact shape the fleet rename forbids — a bind site still naming the pre-rename
// column after the migration renamed it.
pub const KNOWN_BAD: &str = r#"SELECT id FROM tenants WHERE aid = $1"#;
