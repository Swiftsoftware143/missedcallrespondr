use axum::{
    body::{to_bytes, Body},
    extract::Request,
    http::{header, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Json,
};
use serde_json::json;

#[derive(Debug)]
pub enum AppError {
    BadRequest(String),
    Unauthorized(String),
    /// 403 — the credential is VALID, it just does not carry the authority this action needs (e.g. a
    /// workspace member trying to add or remove a teammate). Deliberately NOT `Unauthorized`: the
    /// tenant console ends the session on any 401 that carried a token, so answering 401 here would
    /// sign a perfectly good member out instead of telling them who may do this.
    Forbidden(String),
    NotFound(String),
    Internal(String),
    Conflict(String),
    UpgradeRequired(String),
    /// 413 — the upload is bigger than the envelope. Carries the sentence the file picker shows, so
    /// an operator who chose a large photo is told what to do instead of being handed the body
    /// reader's words ("length limit exceeded").
    PayloadTooLarge(String),
    /// Well-formed JSON whose *content* is invalid — the one refusal the request-body layer cannot
    /// make for us. Added by kanban t_54b1ffab for the email-format boundary: 422 with
    /// `{"error": "email: …"}`. The distinction from `BadRequest` is deliberate and narrow: the
    /// extractor rejections collapsed onto 400 by [`rejection_as_json`] are *malformed requests*
    /// (unparsable JSON, wrong field type); this variant is a request that parsed fine and named a
    /// field whose value is semantically impossible. Never return it with a `text/plain` body —
    /// every frontend does `await r.json()` before checking `r.ok`.
    Unprocessable(String),
    /// 503 — the service is deployable but a piece of OPERATOR configuration this route depends on
    /// is missing, so nothing was attempted. Added by kanban t_2ed95642 for the outbound SMS path:
    /// with `telnyx_config` empty there is nothing to send with, and the honest answer is a refusal
    /// that names the missing configuration — not a 500, and not a stored row implying an attempt.
    /// Fleet precedent: the unconfigured payment receivers answer 503.
    ServiceUnavailable(String),
    /// 424 — the PROVIDER was reached and refused (or could not be reached). Added by kanban
    /// t_2ed95642: the send path stores the failure from the provider's own answer first, then
    /// answers the caller with the provider's words.
    ///
    /// WHY 424 AND NOT 502: this app sits behind Cloudflare, and CF REPLACES an origin 502 (and
    /// 504) with its own error page — measured live 2026-10-02, `POST /api/v1/messages` through
    /// `app.missedcallrespondr.com` came back `content-type: text/plain` (16 bytes) while the origin
    /// answered the same request `application/json` with Telnyx's reason. A 502 would therefore
    /// deliver the operator a JavaScript parse error instead of the provider's sentence, so the
    /// failure uses 424 Failed Dependency — the exact HTTP meaning (the action depended on another
    /// action and that action failed), and a 4xx, which the edge passes through verbatim. Verified
    /// through the edge after deploy: the browser sees this JSON body.
    UpstreamRefused(String),
    /// 429 — too many failed sign-ins from one client address (`crate::login_throttle`).
    /// Carries the seconds left on the pause so the answer can put it in a header as well
    /// as in the sentence.
    TooManyAttempts {
        retry_after_secs: u64,
    },
    // ── Variants the ported private-inbox + workspaces module brings with it (kanban
    // t_44028656). They are the ADASwift/CoreSwift spellings of answers this file already gives
    // under other names, added because ~150 call sites in that module name them directly, and
    // rewriting those sites would be churn in code that is otherwise byte-for-byte the proven
    // original. Each maps onto a status this app already uses elsewhere:
    /// 409 — the row already exists (a duplicate workspace name, a mailbox already provisioned).
    Duplicate(String),
    /// 422 — well-formed input that names something impossible (a colour that is not a colour).
    /// Distinct from [`AppError::Unprocessable`] only in provenance: this is the ported module's
    /// spelling of the same status.
    Validation(String),
    /// 401 that carries the server's own sentence, safe to show because it names a missing or
    /// expired credential the caller already holds. Same status as [`AppError::Unauthorized`].
    UnauthorizedReason(String),
    /// 500 from a database failure, logged in full and answered generically — byte-identical in
    /// behaviour to the [`From<sqlx::Error>`] mapping below, which is what every other handler
    /// uses. The ported module writes `map_err(AppError::Database)` explicitly.
    Database(sqlx::Error),
}

/// The ported private-inbox module's spelling of `Result<T, AppError>` (kanban t_44028656).
/// Every handler in this app returns the same thing; the alias exists because that module was
/// written against it.
pub type ApiResult<T> = Result<T, AppError>;

/// The fleet-canonical `integration_schema` module's spelling of the same result type. The alias
/// exists because that module names `AppResult` directly (byte-identical across apps).
pub type AppResult<T> = Result<T, AppError>;

/// A one-line rendering of the refusal, for logs only (kanban t_44028656).
///
/// It is deliberately the same sentence the client is given and NEVER a wrapped driver error: a
/// `Database` variant prints the generic text and its detail goes to the log at the point the error
/// is created. Code that needs the message for a body should keep matching on the variant (see
/// `handlers::admin_handler::refusal_message`), which is why this impl exists for `tracing` and not
/// as a second source of truth.
impl std::fmt::Display for AppError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AppError::BadRequest(m)
            | AppError::Unauthorized(m)
            | AppError::Duplicate(m)
            | AppError::Validation(m)
            | AppError::UnauthorizedReason(m)
            | AppError::Forbidden(m)
            | AppError::NotFound(m)
            | AppError::Internal(m)
            | AppError::Conflict(m)
            | AppError::UpgradeRequired(m)
            | AppError::PayloadTooLarge(m)
            | AppError::Unprocessable(m)
            | AppError::ServiceUnavailable(m)
            | AppError::UpstreamRefused(m) => f.write_str(m),
            AppError::Database(e) => write!(f, "Database error: {e}"),
            AppError::TooManyAttempts { retry_after_secs } => {
                write!(f, "too many failed sign-in attempts ({retry_after_secs}s)")
            }
        }
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        // The paused-sign-in answer carries its retry budget in a header as well as in the
        // sentence, so a client (and a log reader) can obey the pause without parsing prose.
        let retry_after_secs = match &self {
            AppError::TooManyAttempts { retry_after_secs } => Some(*retry_after_secs),
            _ => None,
        };
        let (status, message) = match self {
            AppError::BadRequest(msg) => (StatusCode::BAD_REQUEST, msg),
            AppError::Unauthorized(msg) => (StatusCode::UNAUTHORIZED, msg),
            AppError::Forbidden(msg) => (StatusCode::FORBIDDEN, msg),
            AppError::NotFound(msg) => (StatusCode::NOT_FOUND, msg),
            AppError::Internal(msg) => (StatusCode::INTERNAL_SERVER_ERROR, msg),
            AppError::Conflict(msg) => (StatusCode::CONFLICT, msg),
            AppError::UpgradeRequired(msg) => (StatusCode::PAYMENT_REQUIRED, msg),
            AppError::PayloadTooLarge(msg) => (StatusCode::PAYLOAD_TOO_LARGE, msg),
            AppError::Unprocessable(msg) => (StatusCode::UNPROCESSABLE_ENTITY, msg),
            AppError::Duplicate(msg) => (StatusCode::CONFLICT, msg),
            AppError::Validation(msg) => (StatusCode::UNPROCESSABLE_ENTITY, msg),
            AppError::UnauthorizedReason(msg) => (StatusCode::UNAUTHORIZED, msg),
            AppError::Database(e) => {
                tracing::error!("Database error: {:?}", e);
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Database error".to_string(),
                )
            }
            AppError::ServiceUnavailable(msg) => (StatusCode::SERVICE_UNAVAILABLE, msg),
            AppError::UpstreamRefused(msg) => (StatusCode::FAILED_DEPENDENCY, msg),
            AppError::TooManyAttempts { retry_after_secs } => {
                let minutes = retry_after_secs.div_ceil(60).max(1);
                // THE FLEET SENTENCE (kanban t_11498084, standard set by t_3c249820): the same
                // shape the edge backstop answers with — no hint about whether the address
                // exists, and the way out (a password reset) named in the same breath.
                (
                    StatusCode::TOO_MANY_REQUESTS,
                    format!(
                        "Too many attempts. Try again in {minutes} minute{}, or reset your \
                         password.",
                        if minutes == 1 { "" } else { "s" }
                    ),
                )
            }
        };
        let mut response = (status, Json(json!({"error": message}))).into_response();
        if let Some(value) = retry_after_secs
            .and_then(|secs| axum::http::HeaderValue::from_str(&secs.to_string()).ok())
        {
            response
                .headers_mut()
                .insert(axum::http::header::RETRY_AFTER, value);
        }
        response
    }
}

impl From<sqlx::Error> for AppError {
    /// A database failure is an OPERATOR problem, never the caller's — so the real error (with its
    /// constraint name, column names, SQLSTATE) is logged and the client gets a sentence that names
    /// nothing about the schema.
    ///
    /// This used to interpolate the sqlx error straight into the 500 body, which is how
    /// `duplicate key value violates unique constraint "phone_numbers_number_key"` reached a tenant
    /// on `POST /api/v1/telnyx/numbers` (kanban t_4c15d597, measured live). The fleet answers this
    /// class generically everywhere else (FunnelSwift/ADASwift/multi-directory/WorkflowSwift all log
    /// and return `"Database error"`); this app now does too. The specific path that produced the
    /// leak is fixed at its source as well — see `telnyx_handler::purchase_number` (a released row is
    /// revived, not re-inserted), so this mapping is the class-wide backstop, not the only fix.
    fn from(e: sqlx::Error) -> Self {
        tracing::error!("Database error: {}", e);
        AppError::Internal("Database error".to_string())
    }
}

impl From<anyhow::Error> for AppError {
    fn from(e: anyhow::Error) -> Self {
        AppError::Internal(format!("Error: {}", e))
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// axum extractor rejections → this app's own error shape
// ─────────────────────────────────────────────────────────────────────────────

/// Server refusals that axum's own extractors produce with a **`text/plain`** body:
/// 415 (wrong content type), 400 (body is not JSON at all), 422 (JSON that does not
/// deserialize into the target type), and 413 (a body over axum's `DefaultBodyLimit`).
///
/// `www-admin/index.html`'s fetch helper is
/// `const handle = async (r) => { const d = await r.json(); if (!r.ok) throw ... }` —
/// `await r.json()` runs *before* the `!r.ok` check, so a plain-text body throws a
/// `SyntaxError` and the caller's generic `catch (e) { console.error(e) }` swallows it.
/// The admin then sees **nothing at all** for a plain client-side mistake.
///
/// 413 was added for the profile-picture upload (kanban t_9cd2c8f2): the body IS the image, and a
/// picture over axum's own 2 MiB limit is refused by the body-read deadline middleware (which
/// buffers through the same `Bytes` extractor) BEFORE any handler runs — text/plain, unreadable by
/// the console. Rewriting it here is what makes "your picture is too big" a sentence the account
/// screen can show.
const REJECTION_STATUSES: [StatusCode; 4] = [
    StatusCode::BAD_REQUEST,
    StatusCode::UNSUPPORTED_MEDIA_TYPE,
    StatusCode::UNPROCESSABLE_ENTITY,
    StatusCode::PAYLOAD_TOO_LARGE,
];

/// Framing axum puts around the part the caller actually needs (the offending field, and
/// the byte position for malformed JSON). Dropped so `error` reads like every other message
/// this app returns; anything unrecognised is passed through untouched.
const EXTRACTOR_PREFIXES: [&str; 2] = [
    "Failed to deserialize the JSON body into the target type: ",
    "Failed to parse the request body as JSON: ",
];

/// The prefix axum's `PathRejection` body carries. A malformed id in the URL is not a bad
/// request: it addresses a row that cannot exist, so it answers 404 rather than 400 with the
/// framework's sentence ("Invalid URL: UUID parsing failed: invalid character: found `n` at 0")
/// — measured live 2026-10-26 on nine id routes of this app.
const PATH_PARSER_PREFIX: &str = "Invalid URL: UUID parsing failed";

/// Largest rejection body we will buffer before giving up and answering generically.
const REJECTION_BODY_LIMIT: usize = 64 * 1024;

/// Rewrite every extractor rejection into `400 application/json {"error":"…"}`.
///
/// One layer on the shared router, so all handlers (and every future one) inherit it and
/// nothing per-handler has to remember. Two deliberate choices:
///  * **400 for every listed status.** A 422 is not produced by any handler in this repo —
///    it is the extractor's, and this app's bad-request convention is
///    `400 {"error": "<field> is required"}` (see `handlers/email_templates_handler.rs`).
///    Collapsing 415/422 onto 400 gives the whole API one readable bad-request shape.
///  * **Nothing else is touched.** Only a 400/415/422 whose `Content-Type` is neither JSON nor
///    `text/html` is rewritten, so handler-written errors (already JSON), handler-written PAGES
///    (already HTML) and every successful response pass through byte-identical, with no body
///    buffering on the success path.
pub async fn rejection_as_json(req: Request, next: Next) -> Response {
    let res = next.run(req).await;

    // A 4xx is a candidate only while it is still an EXTRACTOR refusal. A handler that already
    // wrote a page has nothing to reformat: the public unsubscribe link answers `400 text/html`
    // ("That link did not work"), and wrapping that body in `{"error": "<!doctype html>…"}` is
    // what showed a customer raw markup instead of the sentence to copy the whole link
    // (kanban t_54c1d7fb, measured live 2026-11-22 on :8088).
    if !REJECTION_STATUSES.contains(&res.status())
        || is_json_response(&res)
        || is_page_response(&res)
    {
        return res;
    }

    let status = res.status();
    let (_, body) = res.into_parts();
    let bytes = match to_bytes(body, REJECTION_BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(_) => {
            let msg = format!("request body could not be read (HTTP {})", status.as_u16());
            return (StatusCode::BAD_REQUEST, Json(json!({ "error": msg }))).into_response();
        }
    };

    // A malformed path id is not a bad REQUEST — the URL names a row that cannot exist. Answer
    // the same 404 an id that parses to nothing gets, instead of repeating axum's grammar
    // lesson back to the caller ("found `n` at 0"). Measured live 2026-10-26: nine id routes
    // (/tags/{id}, /leads/{id}, /tickets/{id}, /lists/{id}/leads, /messages/{id},
    // /import-logs/{id}, /tag-groups/{id}, /portfolio-companies/{id}, /triggers/*/{id}).
    if is_path_parser_refusal(&bytes) {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "Not found" }))).into_response();
    }

    let message = extractor_message(&bytes, status);

    (StatusCode::BAD_REQUEST, Json(json!({ "error": message }))).into_response()
}

/// Is this rejection body axum's path-parser refusal (a URL segment that is not a uuid)?
fn is_path_parser_refusal(bytes: &[u8]) -> bool {
    bytes.starts_with(PATH_PARSER_PREFIX.as_bytes())
}

fn is_json_response(res: &Response<Body>) -> bool {
    res.headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.trim_start()
                .to_ascii_lowercase()
                .starts_with("application/json")
        })
}

/// Did the handler answer a PAGE? An HTML body is a finished response to a person, not the
/// framework's plain-text complaint about their request, so it is never rewritten.
fn is_page_response(res: &Response<Body>) -> bool {
    res.headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim_start().to_ascii_lowercase().starts_with("text/html"))
}

fn extractor_message(bytes: &[u8], status: StatusCode) -> String {
    let raw = String::from_utf8_lossy(bytes);
    let raw = raw.trim();

    if raw.is_empty() {
        return match status {
            StatusCode::UNSUPPORTED_MEDIA_TYPE => {
                "Send this form as JSON with a Content-Type of application/json.".to_string()
            }
            _ => "The request body could not be read.".to_string(),
        };
    }

    match EXTRACTOR_PREFIXES
        .iter()
        .find_map(|prefix| raw.strip_prefix(prefix))
    {
        Some(rest) if !rest.trim().is_empty() => plain_english(rest.trim(), status),
        // Not the extractor's sentence — the caller's own words, left exactly as they arrived.
        _ => raw.to_string(),
    }
}

/// Turn the extractor's words into a sentence a person can act on: specific about WHICH field is
/// at fault, silent about struct names, byte offsets and JSON grammar.
///
/// Before this, the layer above stripped the framing and handed the REST through, so the account
/// screen showed the customer `email: invalid type: integer `12345`, expected a string at line 1
/// column 15` (measured live 2026-10-26). Every sibling app answers a plain sentence; this one was
/// the last leak. Grammar never reaches a caller — it only tells them our parser's opinion of
/// their JSON.
fn plain_english(raw: &str, status: StatusCode) -> String {
    let lower = raw.to_ascii_lowercase();

    if status == StatusCode::PAYLOAD_TOO_LARGE || lower.contains("length limit") {
        return "That upload is too large. Choose a smaller file.".to_string();
    }
    if status == StatusCode::UNSUPPORTED_MEDIA_TYPE {
        return "Send this form as JSON with a Content-Type of application/json.".to_string();
    }

    if let Some(rest) = lower.split("missing field").nth(1) {
        let field = rest
            .trim_start_matches(|c: char| !c.is_alphanumeric() && c != '_')
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .next()
            .unwrap_or("")
            .to_string();
        return match field.as_str() {
            "email" | "to" => "Enter an email address.".to_string(),
            "name" | "first_name" => "Enter a name.".to_string(),
            "phone" | "phone_number" => "Enter a phone number.".to_string(),
            "password" => "Enter your password.".to_string(),
            "message" | "body" => "Enter the message text.".to_string(),
            "" => "A required field is missing from this form.".to_string(),
            other => format!("The form is missing {other}."),
        };
    }

    if lower.contains("invalid type")
        || lower.contains("invalid value")
        || lower.contains("invalid length")
    {
        let shape = lower.contains("expected struct")
            || lower.starts_with("invalid type: null")
            || lower.contains("invalid length");
        return match leading_field(raw) {
            Some(field) => format!("{field}: that value is not valid for this form."),
            None if shape => "Send the form's fields as a JSON object.".to_string(),
            None => "One of the values in this form is not valid.".to_string(),
        };
    }

    if lower.contains("eof while parsing")
        || lower.contains("expected value")
        || lower.contains("invalid unicode")
        || lower.contains("key must be a string")
        || lower.contains("control character")
        || lower.contains("expected `,`")
        || lower.contains("expected ident")
    {
        return "The request body was not valid JSON.".to_string();
    }

    if let Some(field) = leading_field(raw) {
        return format!("{field}: that value is not valid for this form.");
    }

    "The request body could not be read.".to_string()
}

/// The framework prefixes a field-scoped complaint with `field: `. Only take a token that looks
/// like a field name, so an unrecognised sentence never becomes `Failed to: that value is not…`.
fn leading_field(raw: &str) -> Option<String> {
    let (head, _) = raw.split_once(':')?;
    let head = head.trim();
    let looks_like_field = !head.is_empty()
        && head.len() <= 40
        && head
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.');
    looks_like_field.then(|| head.replace('_', " "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_malformed_path_id_is_recognised_as_a_not_found_not_a_bad_request() {
        // The exact body axum 0.7 produces for `Path<Uuid>` (measured live 2026-10-26).
        assert!(is_path_parser_refusal(
            b"Invalid URL: UUID parsing failed: invalid character: found `n` at 0"
        ));
        // A body-shaped rejection must NOT be reclassified: those really are bad requests.
        assert!(!is_path_parser_refusal(
            b"Failed to deserialize the JSON body into the target type: name: missing field"
        ));
        assert!(!is_path_parser_refusal(b""));
        // A handler's own sentence that merely mentions a uuid stays a 400.
        assert!(!is_path_parser_refusal(b"invalid uuid in payload"));
    }

    #[test]
    fn a_wrong_type_names_the_field_but_never_the_json_grammar() {
        assert_eq!(
            extractor_message(
                b"Failed to deserialize the JSON body into the target type: template_type: \
                  invalid type: integer `123`, expected a string at line 1 column 45",
                StatusCode::UNPROCESSABLE_ENTITY
            ),
            "template type: that value is not valid for this form."
        );
        // The leak this mapping was added for, measured live 2026-10-26 on /api/v1/auth/login.
        let msg = extractor_message(
            b"Failed to deserialize the JSON body into the target type: email: invalid type: \
              integer `12345`, expected a string at line 1 column 15",
            StatusCode::UNPROCESSABLE_ENTITY,
        );
        for leak in ["invalid type", "expected a string", "at line", "column"] {
            assert!(!msg.contains(leak), "leaked {leak}: {msg}");
        }
    }

    #[test]
    fn broken_json_says_so_instead_of_quoting_the_parser() {
        assert_eq!(
            extractor_message(
                b"Failed to parse the request body as JSON: name: EOF while parsing a value \
                  at line 1 column 8",
                StatusCode::BAD_REQUEST
            ),
            "The request body was not valid JSON."
        );
    }

    #[test]
    fn unknown_and_empty_bodies_still_answer_something_useful() {
        assert_eq!(
            extractor_message(
                b"Something axum changed its mind about",
                StatusCode::BAD_REQUEST
            ),
            "Something axum changed its mind about"
        );
        assert_eq!(
            extractor_message(b"  ", StatusCode::UNSUPPORTED_MEDIA_TYPE),
            "Send this form as JSON with a Content-Type of application/json."
        );
        assert_eq!(
            extractor_message(b"", StatusCode::BAD_REQUEST),
            "The request body could not be read."
        );
    }

    /// The re-acquire 500 (kanban t_4c15d597) put the driver's own text in the response body,
    /// constraint name included. Whatever the database says, the client must get a sentence that
    /// names nothing about the schema — measured live before this mapping changed, pinned here.
    #[test]
    fn a_database_error_names_no_constraint_in_the_body() {
        let raw = "error returned from database: duplicate key value violates unique constraint \
                   \"phone_numbers_number_key\"";
        match AppError::from(sqlx::Error::Protocol(raw.to_string())) {
            AppError::Internal(msg) => {
                assert_eq!(msg, "Database error");
                assert!(!msg.contains("constraint"), "{msg}");
                assert!(!msg.contains("phone_numbers"), "{msg}");
            }
            other => panic!("a database failure must map to Internal, got {other:?}"),
        }
    }

    /// The unsubscribe page is a 400 by design; what must never happen again is that the
    /// rejection layer rewrites its body. Pin the classification that decides it.
    #[test]
    fn a_handler_written_page_is_never_reformatted_as_json() {
        let html = (
            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
            "<!doctype html><h1>That link did not work</h1>",
        )
            .into_response();
        assert!(is_page_response(&html));
        assert!(!is_json_response(&html));

        // The console's extractor refusal is still the layer's business: text/plain is rewritten.
        let plain = (
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            "Failed to parse the request body as JSON",
        )
            .into_response();
        assert!(!is_page_response(&plain));
        assert!(!is_json_response(&plain));

        let json = (
            [(header::CONTENT_TYPE, "application/json")],
            "{\"error\":\"x\"}",
        )
            .into_response();
        assert!(!is_page_response(&json));
        assert!(is_json_response(&json));
    }

    #[test]
    fn only_the_listed_extractor_statuses_are_candidates() {
        for status in REJECTION_STATUSES {
            assert!([400, 413, 415, 422].contains(&status.as_u16()), "{status}");
        }
        // 413 is deliberate (kanban t_9cd2c8f2): the profile-picture upload's body IS the image, and
        // axum refuses one over `DefaultBodyLimit` as text/plain before any handler runs — rewriting
        // it here is what makes "your picture is too big" a sentence the console can read.
        assert!(REJECTION_STATUSES.contains(&StatusCode::PAYLOAD_TOO_LARGE));
        assert!(!REJECTION_STATUSES.contains(&StatusCode::NOT_FOUND));
        assert!(!REJECTION_STATUSES.contains(&StatusCode::UNAUTHORIZED));
        assert!(!REJECTION_STATUSES.contains(&StatusCode::METHOD_NOT_ALLOWED));
        assert!(!REJECTION_STATUSES.contains(&StatusCode::OK));
    }
}
