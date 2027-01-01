//! Share diagnostics are separate from metering logs. Only Router operators
//! can read across ownership changes. Renters see masked caller emails.
use super::{
    AppError, AppStore, Connection, DateTime, Duration, NewShareRequestErrorSnapshot,
    OptionalExtension, SHARE_REQUEST_ERROR_SNAPSHOT_BODY_LIMIT_BYTES, ShareRequestErrorSnapshot,
    Utc, Uuid, map_database_error, map_share_request_error_snapshot_row, params,
    truncate_error_snapshot_body,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

const PUBLIC_LIMIT: usize = 3;
const DEFAULT_LIMIT: usize = 10;
const MAX_LIMIT: usize = 50;
const CLEANUP_BATCH: usize = 500;

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Query {
    view: Option<String>,
    status_code: Option<u16>,
    cursor: Option<String>,
    limit: Option<usize>,
}

pub(crate) struct Viewer<'a> {
    pub user_id: &'a str,
    pub email: &'a str,
    pub operator: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Page {
    pub errors: Vec<ShareRequestErrorSnapshot>,
    pub can_view_error_history: bool,
    mode: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    retention_days: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    available_status_codes: Option<Vec<u16>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    page_cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    has_more: Option<bool>,
    #[serde(skip)]
    pub reveal_email: bool,
}

#[derive(Serialize, Deserialize)]
struct Cursor {
    share: String,
    scope: i64,
    code: Option<u16>,
    time: String,
    id: String,
}

fn db(error: crate::db::Error) -> AppError {
    map_database_error("Share error history", error)
}

fn invalid_cursor() -> AppError {
    AppError::BadRequest("invalid Share error history cursor".into())
}

impl Cursor {
    fn decode(raw: &str, share: &str, scope: i64, code: Option<u16>) -> Result<Self, AppError> {
        if raw.len() > 2048 {
            return Err(invalid_cursor());
        }
        let bytes = URL_SAFE_NO_PAD.decode(raw).map_err(|_| invalid_cursor())?;
        let cursor: Self = serde_json::from_slice(&bytes).map_err(|_| invalid_cursor())?;
        if cursor.share != share
            || cursor.scope != scope
            || cursor.code != code
            || cursor.id.is_empty()
            || DateTime::parse_from_rfc3339(&cursor.time).is_err()
        {
            return Err(invalid_cursor());
        }
        Ok(cursor)
    }
}

impl AppStore {
    pub async fn insert_share_request_error_snapshot(
        &self,
        snapshot: NewShareRequestErrorSnapshot,
    ) -> Result<(), AppError> {
        if snapshot.share_id.trim().is_empty() {
            return Err(AppError::BadRequest(
                "share request error snapshot requires share_id".into(),
            ));
        }
        let mut body = snapshot.body_text;
        let mut truncated = snapshot.body_truncated;
        sanitize_body(&mut body, &mut truncated);
        let conn = self.conn.lock().await;
        // One autocommit statement. Ignore a late response after deletion or
        // transfer instead of assigning it to a new incarnation of this ID.
        conn.execute(
            "INSERT INTO share_request_error_snapshots (
                id, share_id, request_id, captured_at, status_code, method, path,
                content_type, caller_email, body_text, body_truncated, body_capture_reason,
                request_source, history_scope
             ) SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14
               FROM shares WHERE share_id=?2 AND error_history_scope=?14",
            params![
                Uuid::new_v4().to_string(),
                snapshot.share_id,
                snapshot.request_id,
                Utc::now().to_rfc3339(),
                snapshot.status_code,
                snapshot.method,
                snapshot.path.as_deref().map(path_only),
                snapshot.content_type,
                snapshot.caller_email,
                body,
                truncated,
                snapshot.body_capture_reason,
                snapshot.request_source,
                snapshot.history_scope
            ],
        )
        .map_err(db)?;
        Ok(())
    }

    pub(super) async fn prune_share_errors(&self, days: u32) -> Result<usize, AppError> {
        let cutoff = (Utc::now() - Duration::days(i64::from(days))).to_rfc3339();
        let mut total = 0;
        // Bound each write lock and release it to other tasks between batches.
        loop {
            let deleted = self
                .conn
                .lock()
                .await
                .execute(
                    "DELETE FROM share_request_error_snapshots WHERE rowid IN (
                       SELECT rowid FROM share_request_error_snapshots
                       WHERE captured_at < ?1 ORDER BY captured_at LIMIT ?2)",
                    params![cutoff, CLEANUP_BATCH],
                )
                .map_err(db)?;
            total += deleted;
            if deleted < CLEANUP_BATCH {
                return Ok(total);
            }
            tokio::task::yield_now().await;
        }
    }

    pub(crate) async fn share_error_page(
        &self,
        share: &str,
        viewer: Option<Viewer<'_>>,
        days: u32,
        query: Query,
    ) -> Result<Page, AppError> {
        let mut page = {
            let conn = self.conn.lock().await;
            let tx = conn.transaction().map_err(db)?;
            let page = read(&tx, share, viewer, days, query)?;
            tx.commit().map_err(db)?;
            page
        };
        // Pre-migration snapshots may still contain query strings or secrets.
        for error in &mut page.errors {
            if let Some(path) = &mut error.path {
                path.truncate(path_only(path).len());
            }
            sanitize_body(&mut error.body_text, &mut error.body_truncated);
        }
        Ok(page)
    }

    #[cfg(test)]
    pub async fn list_share_request_error_snapshots(
        &self,
        share: &str,
    ) -> Result<Vec<ShareRequestErrorSnapshot>, AppError> {
        Ok(self
            .share_error_page(share, None, 3, Query::default())
            .await?
            .errors)
    }
}

fn read(
    conn: &Connection,
    share: &str,
    viewer: Option<Viewer<'_>>,
    days: u32,
    query: Query,
) -> Result<Page, AppError> {
    let now = Utc::now();
    let cutoff = (now - Duration::days(i64::from(days))).to_rfc3339();
    // The explicit terminal exclusions also match the partial index on
    // (renter_user_id, share_id). A public Share or manual grant is not a lease.
    let (owner, scope, tenant): (Option<String>, i64, bool) = conn
        .query_row(
            "SELECT s.owner_email, s.error_history_scope, EXISTS(
            SELECT 1 FROM share_market_subscriptions r
             WHERE r.share_id=s.share_id AND r.installation_id=s.installation_id
               AND r.renter_user_id=?2 AND lower(r.owner_email)=lower(s.owner_email)
               AND r.status NOT IN ('released','grant_failed')
               AND r.status IN ('active_free','active_postpaid','active_prepaid')
               AND r.released_at IS NULL
               AND (r.expires_at IS NULL OR julianday(r.expires_at)>julianday(?3))
         ) FROM shares s WHERE s.share_id=?1",
            params![share, viewer.as_ref().map(|v| v.user_id), now.to_rfc3339()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(db)?
        .ok_or_else(|| AppError::NotFound("share not found".into()))?;
    let operator = viewer.as_ref().is_some_and(|v| v.operator);
    let reveal_email = operator
        || crate::share_account_identity::is_share_owner(
            owner.as_deref(),
            viewer.as_ref().map(|v| v.email),
        );
    let can_view_error_history = reveal_email || tenant;
    let has_filters =
        query.status_code.is_some() || query.cursor.is_some() || query.limit.is_some();
    let history = match query.view.as_deref() {
        None if !has_filters => false, // Keep the original unparameterized endpoint at three.
        Some("auto") if !has_filters => can_view_error_history,
        Some("history" | "auto") | None => true,
        _ => return Err(AppError::BadRequest("invalid Share error view".into())),
    };
    if history && !can_view_error_history {
        return Err(if viewer.is_some() {
            AppError::Forbidden("Share error history access denied".into())
        } else {
            AppError::Unauthorized("login required".into())
        });
    }
    let limit = if history {
        query.limit.unwrap_or(DEFAULT_LIMIT)
    } else {
        PUBLIC_LIMIT
    };
    if !(1..=MAX_LIMIT).contains(&limit)
        || query
            .status_code
            .is_some_and(|c| !(100..=999).contains(&c) || (200..300).contains(&c))
    {
        return Err(AppError::BadRequest(
            "invalid Share error filter or limit".into(),
        ));
    }
    let cursor = query
        .cursor
        .as_deref()
        .map(|raw| Cursor::decode(raw, share, scope, query.status_code))
        .transpose()?;
    let current_scope = (!operator).then_some(scope);
    let scope_filter = scope_predicate(current_scope);
    // Choose constant predicates so both the unfiltered and exact-code
    // paths seek directly into their ordered index, even on deep pages.
    let code_filter = if query.status_code.is_some() {
        "status_code=?4"
    } else {
        "?4 IS NULL"
    };
    let sql = format!(
        "SELECT id, share_id, request_id, captured_at, status_code, method, path,
                content_type, caller_email, body_text, body_truncated, body_capture_reason, request_source
           FROM share_request_error_snapshots
          WHERE share_id=?1 AND captured_at>=?2 AND {scope_filter}
            AND {code_filter} AND (captured_at,id) <= (?5,?6)
          ORDER BY captured_at DESC, id DESC LIMIT ?7"
    );
    let mut errors = conn
        .prepare(&sql)
        .map_err(db)?
        .query_map(
            params![
                share,
                cutoff,
                current_scope,
                query.status_code,
                cursor.as_ref().map_or("9999", |c| c.time.as_str()),
                cursor.as_ref().map_or("", |c| c.id.as_str()),
                limit + usize::from(history)
            ],
            map_share_request_error_snapshot_row,
        )
        .map_err(db)?
        .collect::<crate::db::Result<Vec<_>>>()
        .map_err(db)?;
    let available_status_codes = if history && cursor.is_none() {
        Some(status_codes(conn, share, &cutoff, current_scope)?)
    } else {
        None
    };
    // Cursors point at the first row of each page (inclusive). Returning
    // the first page's anchor also stabilizes Previous during live inserts.
    let encode = |error: &ShareRequestErrorSnapshot| {
        let c = Cursor {
            share: share.into(),
            scope,
            code: query.status_code,
            time: error.captured_at.clone(),
            id: error.id.clone(),
        };
        serde_json::to_vec(&c)
            .map(|bytes| URL_SAFE_NO_PAD.encode(bytes))
            .map_err(|_| AppError::Internal("encode Share error cursor".into()))
    };
    let next_cursor = errors.get(limit).map(encode).transpose()?;
    errors.truncate(limit);
    let page_cursor = errors.first().filter(|_| history).map(encode).transpose()?;
    Ok(Page {
        mode: if history { "history" } else { "recent" },
        errors,
        reveal_email,
        can_view_error_history,
        retention_days: history.then_some(days),
        available_status_codes,
        page_cursor,
        has_more: history.then_some(next_cursor.is_some()),
        next_cursor,
    })
}

fn scope_predicate(scope: Option<i64>) -> &'static str {
    if scope.is_some() {
        "history_scope=?3"
    } else {
        "?3 IS NULL"
    }
}

// Seek to the next distinct code in the covering index. Do not scan a
// million identical 429s or read response bodies to populate the dropdown.
fn status_codes(
    conn: &Connection,
    share: &str,
    cutoff: &str,
    scope: Option<i64>,
) -> Result<Vec<u16>, AppError> {
    let scope_filter = scope_predicate(scope);
    conn.prepare(&format!(
        "WITH RECURSIVE codes(code) AS (
           VALUES(0)
           UNION ALL
           SELECT (SELECT status_code FROM share_request_error_snapshots
                    WHERE share_id=?1 AND status_code>codes.code AND {scope_filter}
                    ORDER BY status_code LIMIT 1)
             FROM codes WHERE code IS NOT NULL
         ) SELECT code FROM codes WHERE code>0 AND EXISTS(
                SELECT 1 FROM share_request_error_snapshots
                WHERE share_id=?1 AND {scope_filter}
                  AND status_code=codes.code AND captured_at>=?2
           ) ORDER BY code"
    ))
    .map_err(db)?
    .query_map(params![share, cutoff, scope], |r| {
        r.get::<_, i64>(0).map(|c| c as u16)
    })
    .map_err(db)?
    .collect::<crate::db::Result<Vec<_>>>()
    .map_err(db)
}

fn path_only(path: &str) -> &str {
    path.split(['?', '#']).next().unwrap_or_default()
}

// Known Router and Client error codes long enough to look like a key.
const ERROR_CODES: &[&str] = &[
    "tokenswitch_share_concurrency_limit_exceeded",
    "tokenswitch_user_concurrency_limit_exceeded",
    "tokenswitch_provider_account_concurrency_limit_exceeded",
    "tokenswitch_free_share_ip_concurrency_limit_exceeded",
    "tokenswitch_image_concurrency_limit_exceeded",
    "tokenswitch_provider_account_identity_stale",
    "tokenswitch_share_binding_integrity_failed",
    "tokenswitch_provider_idempotency_conflict",
    "tokenswitch_devin_content_policy_blocked",
    "tokenswitch_devin_tool_configuration_rejected",
    "tokenswitch_devin_upstream_unauthenticated",
];

fn request_uuid(value: &str) -> bool {
    value.len() == 36 && Uuid::try_parse(value).is_ok()
}

fn diagnostic_date(body: &str, date: regex::Match<'_>) -> bool {
    let adjacent = |c: char| c.is_alphanumeric() || matches!(c, '+' | '-');
    if body[..date.start()].ends_with(adjacent) || body[date.end()..].starts_with(adjacent) {
        return false;
    }
    DateTime::parse_from_rfc3339(date.as_str()).is_ok()
        || chrono::NaiveDateTime::parse_from_str(date.as_str(), "%Y-%m-%d %H:%M UTC").is_ok()
}

// Use the same credential patterns for JSON field names, text headers,
// and the partial JSON captured when the 8 KiB budget runs out.
fn mask_text(body: &str, partial: bool) -> String {
    static CREDENTIAL: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(concat!(
            r#"(?i)\bcookie\s*[:=][^\n]*|\b(?:(?:proxy[_-]?)?authorization|(?:set[_-]?)?cookie|"#,
            r#"(?:x[_-]?)?api[_-]?key|(?:access[_-]?|refresh[_-]?|id[_-]?|session[_-]?)?token|"#,
            r#"(?:client[_-]?)?secret|password|passwd|pwd|auth|sig(?:nature)?)"#,
            // Without a complete JSON tree we cannot locate the end of a secret object.
            r#"["']?\s*[:=]\s*(?:[\[{](?s:.*)|"(?:\\.|[^"\\])*"?|'[^']*'?|[^\n,;}]+)"#,
        ))
        .expect("credential pattern")
    });
    let redacted = CREDENTIAL.replace_all(body, |caps: &regex::Captures<'_>| {
        let field = &caps[0];
        let end = field.find([':', '=']).unwrap();
        format!("{}\"***\"", &field[..=end])
    });
    let mut masked = crate::request_moderation::redact::mask(&redacted);
    if masked == redacted {
        return masked;
    }
    static DIAGNOSTIC: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"(?P<date>[0-9]{4}-[0-9]{2}-[0-9]{2}(?: [0-9]{2}:[0-9]{2} UTC|",
            r"[Tt][0-9]{2}:[0-9]{2}:[0-9]{2}(?:\.[0-9]+)?(?:[Zz]|[+-][0-9]{2}:[0-9]{2})))",
            r"|\b(?P<code>tokenswitch_[a-z0-9_]{28,})\b",
            r#"|[,{]\s*"(?:request_id|requestId)"\s*:\s*"(?P<id>[0-9a-fA-F-]{36})""#,
        ))
        .expect("diagnostic pattern")
    });
    for caps in DIAGNOSTIC.captures_iter(&redacted) {
        let Some(value) = caps
            .name("date")
            .filter(|m| diagnostic_date(&redacted, *m))
            .or_else(|| {
                caps.name("code")
                    .filter(|m| ERROR_CODES.contains(&m.as_str()))
            })
            .or_else(|| {
                caps.name("id")
                    .filter(|m| partial && request_uuid(m.as_str()))
            })
        else {
            continue;
        };
        // mask preserves byte offsets. Never undo part of a wider mask, such
        // as a Bearer credential, URL, JWT or a longer unknown key.
        if masked[..value.start()].ends_with('*') || masked[value.end()..].starts_with('*') {
            continue;
        }
        masked.replace_range(value.range(), value.as_str());
    }
    masked
}

fn mask_json(value: &mut serde_json::Value) -> bool {
    use serde_json::Value;
    let mut changed = false;
    match value {
        Value::Object(fields) => {
            for (key, value) in fields {
                let normalized = key.to_ascii_lowercase().replace(['-', '_'], "");
                if matches!(
                    normalized.as_str(),
                    "authorization"
                        | "proxyauthorization"
                        | "cookie"
                        | "setcookie"
                        | "apikey"
                        | "xapikey"
                        | "accesstoken"
                        | "refreshtoken"
                        | "idtoken"
                        | "sessiontoken"
                        | "clientsecret"
                        | "secret"
                        | "password"
                        | "passwd"
                        | "pwd"
                        | "auth"
                        | "token"
                        | "sig"
                        | "signature"
                ) {
                    *value = Value::String("***".into());
                    changed = true;
                } else if matches!(key.as_str(), "request_id" | "requestId")
                    && value.as_str().is_some_and(request_uuid)
                {
                    continue;
                } else {
                    changed |= mask_json(value);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                changed |= mask_json(item);
            }
        }
        Value::String(text) => {
            let masked = mask_text(text, false);
            if masked != *text {
                *text = masked;
                changed = true;
            }
        }
        _ => {}
    }
    changed
}

fn sanitize_body(body: &mut String, truncated: &mut bool) {
    if body.is_empty() {
        return;
    }
    // Mask inside strings to preserve JSON quoting and adjacent fields,
    // including when a URL or cookie is followed by another diagnostic.
    match serde_json::from_str::<serde_json::Value>(body) {
        Ok(mut json) => {
            if mask_json(&mut json) {
                *body = json.to_string();
            }
        }
        Err(_) => *body = mask_text(body, body.trim_start().starts_with(['{', '['])),
    }
    if body.len() > SHARE_REQUEST_ERROR_SNAPSHOT_BODY_LIMIT_BYTES {
        *body = truncate_error_snapshot_body(body.as_bytes()).0;
        *truncated = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REQUEST: &str = "12345678-1234-4abc-8def-123456789012";
    const DATE: &str = "2027-01-06T01:39:16Z";
    const CODE: &str = "tokenswitch_share_concurrency_limit_exceeded";

    // Drop the closing brace to exercise the same fallback as a cut-off snapshot.
    fn snapshots(value: serde_json::Value) -> [String; 2] {
        [false, true].map(|mut truncated| {
            let mut body = value.to_string();
            if truncated {
                body.pop();
            }
            sanitize_body(&mut body, &mut truncated);
            body
        })
    }

    #[test]
    fn diagnostic_formats_never_expose_credentials_or_contact_details() {
        for text in [
            "13800138000",
            "138-0013-8000",
            "+86 138 0013 8000",
            "4111111111111111",
            "4111 1111 1111 1111",
            "4111-1111-1111-1111",
            "alice@example.org",
            "sk-1234567890abcdef",
            "eyJhbGciOiJIUzI1NiJ9.abcdefghijk.xyz01234",
            "tokenswitch_unknown_error_still_a_possible_secret",
        ] {
            for body in snapshots(serde_json::json!({"message":text})) {
                assert!(body.contains(&"*".repeat(text.len())), "{body}");
            }
        }
        for text in [
            format!("Bearer {REQUEST}"),
            format!("sk-{REQUEST}"),
            format!("token={DATE}"),
            format!("Bearer {DATE}"),
            format!("https://example.org/{DATE}"),
            format!("Bearer {CODE}"),
            format!("https://example.org/{CODE}"),
            format!("prefix_{CODE}"),
            format!("{CODE}_suffix"),
            format!("sk-{CODE}"),
            format!("eyJhbGciOiJIUzI1NiJ9.{CODE}.xyz01234"),
        ] {
            for body in snapshots(serde_json::json!({"message":text})) {
                assert!(
                    !body.contains("12345678")
                        && !body.contains("2027-01-06")
                        && !body.contains("tokenswitch"),
                    "{body}"
                );
            }
        }
        for key in [
            "password",
            "token",
            "cookie",
            "X-Api-Key",
            "client_secret",
            "Authorization",
        ] {
            for body in snapshots(serde_json::json!({key:format!("{DATE} {CODE} {REQUEST}")})) {
                assert!(
                    !body.contains("2027")
                        && !body.contains("tokenswitch")
                        && !body.contains("1234"),
                    "{body}"
                );
            }
        }
    }

    #[test]
    fn incomplete_invalid_and_adjacent_dates_keep_the_original_mask() {
        for text in [
            "2027-01-06",
            "2027-13-45T01:39:16Z",
            "2027-02-29T01:39:16Z",
            "2027-02-29 01:39 UTC",
            "2027-01-06 24:00 UTC",
            "2027-01-06 01:60 UTC",
            "2027-01-06T01:39:16+25:00",
            "2027-01-06T01:39:16",
            "2027-01-06T01:39:16Zx",
            "a2027-01-06 01:39 UTC",
            "+2027-01-06T01:39:16Z",
            "2027-01-06 01:39 UTC-",
            "138001380002027-01-06T01:39:16Z",
            "2027-01-06T01:39:16Z13800138000",
            "41111111111111112027-01-06 01:39 UTC",
            "2027-01-06 01:39 UTC4111111111111111",
        ] {
            let expected = crate::request_moderation::redact::mask(text);
            assert_ne!(text, expected);
            for body in snapshots(serde_json::json!({"message":text})) {
                assert!(body.contains(&expected), "{body}");
            }
        }
    }

    #[test]
    fn only_exact_request_id_fields_can_keep_a_whole_uuid() {
        for input in [
            serde_json::json!({"message":REQUEST}),
            serde_json::json!({"request-id":REQUEST}),
            serde_json::json!({"requestId":format!("Bearer {REQUEST}")}),
            serde_json::json!({"request_id":format!("{REQUEST}x")}),
            serde_json::json!({"request_id":"1234567812344abc8def123456789012"}),
            serde_json::json!({"requestId":"12345678-1234-4abc-8def-12345678901g"}),
            serde_json::json!({"requestId":[REQUEST]}),
            serde_json::json!({"message":format!(r#"{{"request_id":"{REQUEST}"}}"#)}),
            serde_json::json!({"password":{"other":"private", "request_id":REQUEST}}),
        ] {
            for body in snapshots(input) {
                assert!(!body.contains("12345678"), "{body}");
            }
        }
    }

    #[test]
    fn complete_and_truncated_snapshots_keep_only_recognized_diagnostics() {
        let message = "重置，2027-01-06 01:39 UTC（还有 5 天） 2028-02-29T14:59:59.123-05:00";
        for body in snapshots(serde_json::json!({
            "message":message, "resetsAt":DATE, "error":{"code":CODE, "request_id":REQUEST},
            "requestId":REQUEST, "secret":DATE, "token":REQUEST, "password":CODE,
            "user":"alice@example.org",
        })) {
            assert!(body.contains(message) && !body.contains("alice"), "{body}");
            assert_eq!(body.matches(DATE).count(), 1, "{body}");
            assert_eq!(body.matches(CODE).count(), 1, "{body}");
            assert_eq!(body.matches(REQUEST).count(), 2, "{body}");
        }
        for code in ERROR_CODES {
            assert!(code.len() >= 40);
            let text = format!("error: {code}.");
            for body in snapshots(serde_json::json!({"message":text})) {
                assert!(body.contains(&text), "{body}");
            }
        }
    }

    #[test]
    fn sensitive_fields_are_masked_without_destroying_diagnostics() {
        let mut text = r#"{"message":"see https://example.test/?key=private","nested":[{"apiKey":"private","x-api-key":"private"}],"code":"quota_exceeded"}"#.to_owned();
        let mut truncated = false;
        sanitize_body(&mut text, &mut truncated);
        assert!(!text.contains("private"));
        let parsed = serde_json::from_str::<serde_json::Value>(&text).unwrap();
        assert_eq!(parsed["code"], "quota_exceeded");
        for input in [
            r#"{"access_token":"private..."#,
            r#"{"client_secret":"private","sessionToken":"private... "#,
            r#"{"id_token":"private","auth":"private","pwd":"private"}"#,
            "Authorization: Bearer private",
            "Cookie: id=private; key=private",
        ] {
            let mut body = input.to_owned();
            sanitize_body(&mut body, &mut truncated);
            assert!(!body.contains("private"), "{body}");
        }
        let limit = SHARE_REQUEST_ERROR_SNAPSHOT_BODY_LIMIT_BYTES;
        let (body, cut) = truncate_error_snapshot_body(&vec![0xff; limit]);
        assert!(cut && body.len() <= limit + 3 && body.ends_with("..."));
    }

    async fn snapshot_fixture() -> (AppStore, NewShareRequestErrorSnapshot) {
        let store = AppStore::new_in_memory_for_tests().unwrap();
        let scope: i64 = {
            let conn = store.conn.lock().await;
            conn.execute(
                "INSERT INTO shares(share_id,capacity_pool_id,installation_id,share_name,owner_email,
                                    app_type,token_limit,tokens_used,requests_count,share_status,created_at,expires_at,updated_at)
                 VALUES('s','pool','install','s','owner@example.com','codex',-1,0,0,'active',?1,'2099-01-01T00:00:00Z',?1)",
                params![Utc::now().to_rfc3339()],
            ).unwrap();
            conn.query_row(
                "SELECT error_history_scope FROM shares WHERE share_id='s'",
                [],
                |r| r.get(0),
            )
            .unwrap()
        };
        let snapshot = NewShareRequestErrorSnapshot {
            history_scope: scope,
            share_id: "s".into(),
            request_id: None,
            status_code: 429,
            method: Some("POST".into()),
            path: Some("/v1/messages?key=private".into()),
            content_type: None,
            caller_email: Some("alice@example.com".into()),
            body_text: serde_json::json!({
                "error":"busy", "api_key":"private", "authorization":"Bearer private",
                "cookie":"private", "user":"alice@example.com",
            })
            .to_string(),
            body_truncated: false,
            body_capture_reason: "buffered".into(),
            request_source: "user".into(),
        };
        (store, snapshot)
    }

    fn owner() -> Option<Viewer<'static>> {
        Some(Viewer {
            user_id: "owner",
            email: "OWNER@example.com",
            operator: false,
        })
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_writes_survive_unfiltered_and_filtered_pagination() {
        let (store, snapshot) = snapshot_fixture().await;
        let mut tasks = tokio::task::JoinSet::new();
        for i in 0..201 {
            let store = store.clone();
            let mut row = snapshot.clone();
            row.request_id = Some(i.to_string());
            row.status_code = if i % 2 == 0 { 429 } else { 503 };
            tasks.spawn(async move { store.insert_share_request_error_snapshot(row).await });
        }
        while let Some(result) = tasks.join_next().await {
            result.unwrap().unwrap();
        }
        for status_code in [None, Some(429)] {
            let mut ids = std::collections::HashSet::new();
            let mut cursor = None;
            loop {
                let query = Query {
                    status_code,
                    cursor,
                    limit: Some(20),
                    ..Default::default()
                };
                let page = store
                    .share_error_page("s", owner(), 3, query)
                    .await
                    .unwrap();
                for row in page.errors {
                    assert!(status_code.is_none_or(|code| row.status_code == code));
                    assert!(ids.insert(row.request_id.unwrap()));
                }
                cursor = page.next_cursor;
                if cursor.is_none() {
                    break;
                }
            }
            assert_eq!(ids.len(), if status_code.is_some() { 101 } else { 201 });
        }
    }

    #[tokio::test]
    async fn share_error_history_expiry_and_late_writes() {
        let (store, snapshot) = snapshot_fixture().await;
        store.conn.lock().await.execute(
            "WITH RECURSIVE numbers(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM numbers WHERE n<505)
             INSERT INTO share_request_error_snapshots(id,share_id,history_scope,captured_at,status_code,body_text,body_capture_reason)
             SELECT n,share_id,error_history_scope,?1,503,'','empty_body' FROM shares,numbers",
            params![(Utc::now()-Duration::days(4)).to_rfc3339()],
        ).unwrap();
        store
            .insert_share_request_error_snapshot(snapshot.clone())
            .await
            .unwrap();
        let query = || Query {
            view: Some("auto".into()),
            ..Default::default()
        };
        let page = store
            .share_error_page("s", owner(), 3, query())
            .await
            .unwrap();
        assert_eq!(page.errors.len(), 1);
        assert_eq!(page.available_status_codes, Some(vec![429]));
        assert_eq!(
            store
                .share_error_page("s", owner(), 5, query())
                .await
                .unwrap()
                .available_status_codes,
            Some(vec![429, 503])
        );
        assert_eq!(store.prune_share_errors(3).await.unwrap(), 505);
        assert_eq!(store.prune_share_errors(3).await.unwrap(), 0);
        {
            let conn = store.conn.lock().await;
            let (path, body): (String, String) = conn
                .query_row(
                    "SELECT path,body_text FROM share_request_error_snapshots",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!(path, "/v1/messages");
            assert!(!body.contains("private") && !body.contains("alice") && body.contains("busy"));
            conn.execute("UPDATE shares SET installation_id='new-install'", [])
                .unwrap();
        }
        store
            .insert_share_request_error_snapshot(snapshot)
            .await
            .unwrap();
        assert!(
            store
                .share_error_page("s", owner(), 3, query())
                .await
                .unwrap()
                .errors
                .is_empty()
        );
        assert_eq!(
            store
                .conn
                .lock()
                .await
                .query_row(
                    "SELECT COUNT(*) FROM share_request_error_snapshots",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            1
        );
    }
}
