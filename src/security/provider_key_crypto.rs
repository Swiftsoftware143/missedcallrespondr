//! At-rest encryption for BYOK provider credentials (`provider_keys.api_key`).
//!
//! Threat model
//! ------------
//! `provider_keys.api_key` holds CUSTOMER-SUPPLIED third-party credentials (OpenAI, CoreSwift
//! personal keys, Resend / SendGrid, Mailgun, social tokens). They are money-bearing: a database
//! dump, a leaked backup or a read-only SQL grant must not hand them over. The master key
//! therefore lives ONLY in the app environment (`PROVIDER_KEY_ENC_SECRET`) and never in the
//! database, so ciphertext at rest is useless without the process environment.
//!
//! Ciphertext format
//! -----------------
//!     enc:v1:<base64( pgp_sym_encrypt(plaintext, master_key) )>
//!
//! * AES-256 (pgcrypto PGP symmetric, `cipher-algo=aes256`), random salt per write, so the same
//!   key value encrypts differently every time. The base64 payload is single-line (the encoder's
//!   76-char line wrapping is stripped) so the column never holds a multi-line secret.
//! * The `enc:v1:` prefix is self-describing and is what the DB CHECK constraint enforces, so a
//!   future writer that forgets to encrypt FAILS CLOSED instead of silently storing a plaintext
//!   credential.
//! * A value without the prefix is a legacy plaintext row (pre-2026-09-21) and is read through
//!   unchanged so nothing breaks before the one-off backfill has run.
//!
//! Fail-closed rule
//! ----------------
//! A missing / too-short master key makes [`encrypt_for_storage`] return `NotConfigured`. It
//! NEVER falls back to storing the plaintext. Masking of read paths is unaffected: the ciphertext
//! is never returned to a client, only a `sk-...xyz` mask of the decrypted value.

use sqlx::PgPool;
use std::sync::OnceLock;

/// Marker that identifies an encrypted value inside `provider_keys.api_key`.
pub const ENC_PREFIX: &str = "enc:v1:";

/// pgcrypto options: AES-256, no compression (no compression side channels on secrets), s2k mode
/// 3 (iterated + salted, the OpenPGP default) so every write salts the key.
const PGP_OPTIONS: &str = "cipher-algo=aes256, compress-algo=0, s2k-mode=3";

/// Refuse weak master keys: anything shorter than this is treated as "not configured".
const MIN_MASTER_KEY_LEN: usize = 32;

const ENV_VAR: &str = "PROVIDER_KEY_ENC_SECRET";

static MASTER_KEY: OnceLock<Option<String>> = OnceLock::new();

/// Env var naming the generation the current master key belongs to (S5, t_bb329b9f M5).
const KEY_VERSION_VAR: &str = "PROVIDER_KEY_ENC_KEY_VERSION";

/// Env var holding the PREVIOUS master key during a rotation window — decrypt only.
const PREVIOUS_KEY_VAR: &str = "PROVIDER_KEY_ENC_SECRET_PREVIOUS";

static KEY_VERSION: OnceLock<String> = OnceLock::new();
static PREVIOUS_KEY: OnceLock<Option<String>> = OnceLock::new();

#[derive(Debug)]
pub enum CryptoError {
    /// `PROVIDER_KEY_ENC_SECRET` is missing or too weak — writes must fail rather than store a
    /// credential in the clear.
    NotConfigured,
    /// The database rejected the operation (e.g. decryption with a wrong master key).
    Database(sqlx::Error),
}

impl std::fmt::Display for CryptoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CryptoError::NotConfigured => write!(
                f,
                "provider key encryption is not configured ({} missing or shorter than {} chars)",
                ENV_VAR, MIN_MASTER_KEY_LEN
            ),
            CryptoError::Database(e) => write!(f, "provider key crypto database error: {}", e),
        }
    }
}

impl std::error::Error for CryptoError {}

impl From<sqlx::Error> for CryptoError {
    fn from(e: sqlx::Error) -> Self {
        CryptoError::Database(e)
    }
}

impl From<CryptoError> for crate::error::AppError {
    fn from(e: CryptoError) -> Self {
        match e {
            CryptoError::NotConfigured => {
                crate::error::AppError::Internal(format!("cannot store provider key: {}", e))
            }
            // AppError in this app has no Database variant, so database failures surface as the
            // generic 500 (which is what From<sqlx::Error> does here as well) — and, like that
            // mapping, the driver's own text is logged, never echoed (kanban t_4c15d597: a
            // constraint name in a response body is a schema leak).
            CryptoError::Database(e) => {
                tracing::error!("Database error: {}", e);
                crate::error::AppError::Internal("Database error".to_string())
            }
        }
    }
}

/// The master key, read from the environment once per process.
///
/// Returns `None` (and logs once) when the variable is missing or too short — callers must treat
/// that as fail-closed, never as "use no encryption".
pub fn master_key() -> Option<&'static str> {
    MASTER_KEY
        .get_or_init(|| match std::env::var(ENV_VAR) {
            Ok(v) if v.len() >= MIN_MASTER_KEY_LEN => Some(v),
            Ok(v) => {
                tracing::error!(
                    len = v.len(),
                    min = MIN_MASTER_KEY_LEN,
                    "{} is too short — provider key writes will fail closed",
                    ENV_VAR
                );
                None
            }
            Err(_) => {
                tracing::error!(
                    "{} is not set — provider key writes will fail closed (a plaintext credential is never stored)",
                    ENV_VAR
                );
                None
            }
        })
        .as_deref()
}

/// Whether at-rest encryption is configured (used for the boot-time log line).
pub fn is_configured() -> bool {
    master_key().is_some()
}

/// The key GENERATION the current `PROVIDER_KEY_ENC_SECRET` holds, from
/// `PROVIDER_KEY_ENC_KEY_VERSION` (default `v1`). Stamped into every credential table's
/// `key_version` column (ARCHITECTURE.md S5, t_bb329b9f M5).
///
/// The WRITE stamp is the column DEFAULT, not a per-handler bind: `scripts/arch/rotate-keys.sh`
/// re-seals the rows and flips `ALTER COLUMN key_version SET DEFAULT 'vN'` in the same
/// transaction that the operator switches the env to generation N. That keeps one source of truth
/// (the DB default) and means no release has to touch nine INSERT statements to rotate a key.
pub fn current_key_version() -> &'static str {
    KEY_VERSION
        .get_or_init(|| match std::env::var(KEY_VERSION_VAR) {
            Ok(v) if !v.trim().is_empty() => v.trim().to_string(),
            _ => "v1".to_string(),
        })
        .as_str()
}

/// The PREVIOUS master key, accepted for DECRYPT only during a rotation window
/// (`PROVIDER_KEY_ENC_SECRET_PREVIOUS`). Never used to seal.
fn previous_key() -> Option<&'static str> {
    PREVIOUS_KEY
        .get_or_init(|| match std::env::var(PREVIOUS_KEY_VAR) {
            Ok(v) if v.len() >= MIN_MASTER_KEY_LEN => Some(v),
            Ok(_) => {
                tracing::error!(
                    "{} is too short — rotation rows sealed under it will not be readable",
                    PREVIOUS_KEY_VAR
                );
                None
            }
            Err(_) => None,
        })
        .as_deref()
}

/// Whether a stored value carries the encrypted marker.
pub fn is_encrypted(stored: &str) -> bool {
    stored.starts_with(ENC_PREFIX)
}

/// True when a submitted credential is really the MASKED PREVIEW of a value already saved, rather
/// than a new credential — the "masked round-trip".
///
/// Measured live 2026-11-07 on FunnelSwift: saving a key and then re-saving the value the panel
/// displays replaced a 38-character credential with the 15-byte preview (the encrypted column shrank
/// 143 -> 115 bytes) and the payment provider was then handed the DISPLAY STRING
/// (`Invalid API Key provided: sk_test_***0000`). The screen looks unchanged, so the only symptom is
/// a cryptic provider refusal at checkout.
///
/// Recognition is by MARKER, never by length: `provider_keys_handler::mask_key` emits `abc...xyz`,
/// the payment pane's read-back emits an ellipsis, the mail-config panels use a bullet, and an
/// operator who copies a provider's own error text brings the provider's asterisks with it. A real
/// payment/integration credential is alphanumeric plus `_`/`-`, so none of these occur inside one.
pub fn is_mask_like(v: &str) -> bool {
    let t = v.trim();
    t.contains('…') || t.contains('•') || t.contains('*') || t.contains("...")
}

/// Encrypt a provider credential for storage. Fail-closed: without a master key this errors
/// instead of returning the plaintext.
pub async fn encrypt_for_storage(db: &PgPool, plaintext: &str) -> Result<String, CryptoError> {
    let key = master_key().ok_or(CryptoError::NotConfigured)?;
    if plaintext.is_empty() {
        // An empty slot is not a credential — keep it empty rather than encrypting nothing.
        return Ok(String::new());
    }

    // chr(10) is stripped because pgcrypto's base64 encoder line-wraps at 76 chars and the stored
    // value must stay a single line. decode() tolerates whitespace, so a value written before this
    // change still decrypts.
    let b64: String = sqlx::query_scalar(
        "SELECT replace(encode(pgp_sym_encrypt($1::text, $2::text, $3), 'base64'), chr(10), '')",
    )
    .bind(plaintext)
    .bind(key)
    .bind(PGP_OPTIONS)
    .fetch_one(db)
    .await?;

    Ok(format!("{}{}", ENC_PREFIX, b64))
}

/// Seal a plaintext on a SPECIFIC connection, so a caller that holds a transaction (the API-key
/// mint) can seal and INSERT on the same connection. Mirrors [`encrypt_for_storage`]: same
/// `enc:v1:` envelope, same master key, same fail-closed rule — only the executor differs.
pub async fn seal_in(
    conn: &mut sqlx::PgConnection,
    plaintext: &str,
) -> Result<String, CryptoError> {
    let key = master_key().ok_or(CryptoError::NotConfigured)?;
    if plaintext.is_empty() {
        return Ok(String::new());
    }
    let b64: String = sqlx::query_scalar(
        "SELECT replace(encode(pgp_sym_encrypt($1::text, $2::text, $3), 'base64'), chr(10), '')",
    )
    .bind(plaintext)
    .bind(key)
    .bind(PGP_OPTIONS)
    .fetch_one(&mut *conn)
    .await?;
    Ok(format!("{}{}", ENC_PREFIX, b64))
}

/// Decrypt a stored provider credential.
///
/// A value without [`ENC_PREFIX`] is a legacy plaintext row and is returned unchanged.
pub async fn decrypt_from_storage(db: &PgPool, stored: &str) -> Result<String, CryptoError> {
    if !is_encrypted(stored) {
        return Ok(stored.to_string());
    }

    let b64 = &stored[ENC_PREFIX.len()..];

    // ROTATION WINDOW (ARCHITECTURE.md S5, t_bb329b9f M5): try the current generation first, then
    // the previous one. A row sealed under generation N-1 is still readable while the operator
    // re-seals it; the `key_version` column says which rows are still behind, and
    // `scripts/arch/rotate-keys.sh` reports them. Only a row that neither key opens is an error —
    // and it is a DATABASE error, so the driver's text is logged and never echoed.
    let current = master_key().ok_or(CryptoError::NotConfigured)?;
    let mut candidates: Vec<&str> = vec![current];
    if let Some(prev) = previous_key() {
        candidates.push(prev);
    }

    let mut last: Option<sqlx::Error> = None;
    for key in candidates {
        match sqlx::query_scalar("SELECT pgp_sym_decrypt(decode($1, 'base64'), $2::text)")
            .bind(b64)
            .bind(key)
            .fetch_one(db)
            .await
        {
            Ok(plaintext) => return Ok(plaintext),
            Err(e) => last = Some(e),
        }
    }
    Err(CryptoError::Database(
        last.expect("at least the current key was tried"),
    ))
}

#[cfg(test)]
mod masked_round_trip_tests {
    use super::*;

    #[test]
    fn the_displayed_masks_are_recognised() {
        assert!(is_mask_like("abc...xyz"));
        assert!(is_mask_like("sk_test_***0000"));
        assert!(is_mask_like("sk_test_…0000"));
        assert!(is_mask_like("••••••••"));
        assert!(is_mask_like("****"));
    }

    #[test]
    fn real_credentials_and_blanks_are_not_masks() {
        assert!(!is_mask_like("key-PROBE_FAKE_0000000000000000"));
        assert!(!is_mask_like("key-1a2b3c4d5e6f7a8b9c0d"));
        assert!(!is_mask_like(""));
        assert!(!is_mask_like("   "));
    }
}
