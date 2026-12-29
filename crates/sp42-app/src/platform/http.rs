#[cfg(target_arch = "wasm32")]
use std::{cell::RefCell, rc::Rc};

#[cfg(target_arch = "wasm32")]
use gloo_net::http::{Request, RequestBuilder, Response};
use wasm_bindgen_futures::JsFuture;
#[cfg(target_arch = "wasm32")]
use web_sys::RequestCredentials;

#[cfg(target_arch = "wasm32")]
use sp42_core::routes::CSRF_HEADER_NAME;

#[cfg(target_arch = "wasm32")]
thread_local! {
    static CSRF_TOKEN: RefCell<Option<String>> = const { RefCell::new(None) };
    // Single re-gate trigger: invoked whenever any API call receives HTTP 401,
    // so the auth gate drops to login regardless of which call detected the
    // expired session — the server session is the one authority. Codex review #90.
    static ON_UNAUTHORIZED: RefCell<Option<Rc<dyn Fn()>>> = const { RefCell::new(None) };
}

pub(crate) struct UnauthorizedHandler(Rc<dyn Fn()>);

impl Drop for UnauthorizedHandler {
    fn drop(&mut self) {
        ON_UNAUTHORIZED.with_borrow_mut(|current| {
            if current
                .as_ref()
                .is_some_and(|active| Rc::ptr_eq(active, &self.0))
            {
                *current = None;
            }
        });
    }
}

/// A retiring owner must never revoke a newer mount's session handler.
#[must_use]
pub(crate) fn set_unauthorized_handler(handler: impl Fn() + 'static) -> UnauthorizedHandler {
    let handler: Rc<dyn Fn()> = Rc::new(handler);
    ON_UNAUTHORIZED.set(Some(handler.clone()));
    UnauthorizedHandler(handler)
}

fn notify_unauthorized() {
    // Release the borrow before the callback can replace or revoke itself.
    if let Some(handler) = ON_UNAUTHORIZED.with_borrow(Clone::clone) {
        handler();
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Origin {
    SessionProbe,
    Api,
}

/// Dropping an unfinished read also cancels the underlying fetch and body
/// consumption. A write may already have reached the server and is never
/// automatically aborted or retried here.
struct ReadGuard(Option<web_sys::AbortController>);

impl Drop for ReadGuard {
    fn drop(&mut self) {
        if let Some(controller) = self.0.take() {
            controller.abort();
        }
    }
}

/// Turn a completed response into bytes-or-error. A `401` means the server
/// session is gone, so it re-gates to login through the single registered
/// handler rather than each call site sniffing the error string. Codex review #90.
#[cfg(target_arch = "wasm32")]
fn finish_response(
    origin: Origin,
    status: u16,
    bytes: Vec<u8>,
    context: &str,
) -> Result<Vec<u8>, String> {
    if is_success_status(status) {
        return Ok(bytes);
    }
    if status == 401 && origin == Origin::Api {
        notify_unauthorized();
    }
    Err(format_http_error(context, status, &bytes))
}

/// Returns `true` when the status code is a successful HTTP response.
#[must_use]
pub(crate) fn is_success_status(status: u16) -> bool {
    (200..300).contains(&status)
}

/// Keep known public refusal codes. Arbitrary strings, upstream bodies and
/// error details may contain credentials, private URLs or editor input.
pub(crate) fn public_code(code: &str) -> Option<&str> {
    match code {
        "invalid-input"
        | "text-not-found"
        | "text-ambiguous"
        | "node-drift"
        | "bare-url-repair-not-enabled"
        | "citation-concern-anchor-not-implemented"
        | "citation-concern-not-enabled"
        | "citation-needed-not-enabled"
        | "editor-missing-target"
        | "editor-not-configured"
        | "editor-unsupported"
        | "editor-unavailable"
        | "ref-not-found"
        | "review-session-not-found"
        | "review-session-operator-ended"
        | "review-session-ended"
        | "review-findings-revision-mismatch"
        | "badtoken"
        | "editconflict"
        | "maxlag"
        | "permissiondenied"
        | "assertuserfailed"
        | "assertnameduserfailed"
        | "blocked"
        | "protectedpage"
        | "ratelimited"
        | "readonly"
        | "alreadyrolled"
        | "alreadyreviewed"
        | "already_patrolled"
        | "missingtitle"
        | "abusefilter-disallowed"
        | "abusefilter-warning" => Some(code),
        _ => None,
    }
}

#[must_use]
pub(crate) fn format_http_error(context: &str, status: u16, body: &[u8]) -> String {
    #[derive(serde::Deserialize)]
    struct Refusal {
        code: Option<String>,
        #[serde(default)]
        retryable: bool,
    }

    let mut message = format!("{context}: HTTP {status}");
    if let Ok(refusal) = serde_json::from_slice::<Refusal>(body) {
        if let Some(code) = refusal.code.as_deref().and_then(public_code) {
            message.push_str(": ");
            message.push_str(code);
        }
        if refusal.retryable {
            message.push_str(": retry later");
        }
    }
    message
}

/// Extract only the numeric status from a formatted HTTP failure for public
/// diagnostics. The request context, response body and transport errors can
/// contain sensitive details and must stay with the original caller.
pub(crate) fn diagnostic_status(error: &str) -> Option<u16> {
    let (_, response) = error.split_once(": HTTP ")?;
    let status = response.split(':').next()?;
    if status.len() != 3 || !status.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    status
        .parse()
        .ok()
        .filter(|code| (100..=599).contains(code))
}

#[cfg(target_arch = "wasm32")]
async fn request_bytes(builder: RequestBuilder, context: &str) -> Result<Vec<u8>, String> {
    let request = include_credentials(builder)
        .build()
        .map_err(|_| format!("{context}: could not build request"))?;
    send_request(request, context, Origin::Api).await
}

const RESPONSE_LIMIT: usize = 32 * 1024 * 1024;
const REFUSAL_LIMIT: usize = 64 * 1024;
const UNREADABLE: &str = "could not read response";
const TOO_LARGE: &str = "response exceeds byte limit";

struct BodyReader(web_sys::ReadableStreamDefaultReader);

impl Drop for BodyReader {
    fn drop(&mut self) {
        self.0.release_lock();
    }
}

impl BodyReader {
    async fn collect(&self, limit: usize) -> Result<Vec<u8>, &'static str> {
        let mut bytes = Vec::new();
        loop {
            let item = JsFuture::from(self.0.read())
                .await
                .map_err(|_| UNREADABLE)?;
            let done = js_sys::Reflect::get(&item, &"done".into())
                .map_err(|_| UNREADABLE)?
                .as_bool()
                .ok_or(UNREADABLE)?;
            if done {
                return Ok(bytes);
            }
            let chunk = js_sys::Reflect::get(&item, &"value".into())
                .and_then(wasm_bindgen::JsCast::dyn_into::<js_sys::Uint8Array>)
                .map_err(|_| UNREADABLE)?;
            let len = usize::try_from(chunk.length()).map_err(|_| TOO_LARGE)?;
            let start = bytes.len();
            if len > limit - start {
                return Err(TOO_LARGE);
            }
            bytes.resize(start + len, 0);
            chunk.copy_to(&mut bytes[start..]);
        }
    }
}

/// Check the decoded stream even when Content-Length is missing, understated
/// or describes compressed bytes. Never return a partial JSON document.
pub(super) async fn response_body(response: &Response) -> Result<Vec<u8>, &'static str> {
    let Some(stream) = response.body() else {
        return Ok(Vec::new());
    };
    let limit = if response.ok() {
        RESPONSE_LIMIT
    } else {
        REFUSAL_LIMIT
    };
    let reader =
        BodyReader(web_sys::ReadableStreamDefaultReader::new(&stream).map_err(|_| UNREADABLE)?);
    let oversize = response
        .headers()
        .get("content-length")
        .and_then(|length| length.parse::<u64>().ok())
        .is_some_and(|length| length > limit as u64);
    let result = if oversize {
        Err(TOO_LARGE)
    } else {
        reader.collect(limit).await
    };
    if result == Err(TOO_LARGE) {
        if JsFuture::from(reader.0.cancel()).await.is_err() {
            super::console::warn("[SP42] Could not cancel oversized response.");
        }
        // A refusal remains authoritative even without its optional details.
        if !response.ok() {
            return Ok(Vec::new());
        }
    }
    result
}

#[cfg(target_arch = "wasm32")]
async fn send_request(request: Request, context: &str, origin: Origin) -> Result<Vec<u8>, String> {
    let response = request
        .send()
        .await
        .map_err(|_| format!("{context}: network request failed"))?;
    let status = response.status();
    match response_body(&response).await {
        Ok(bytes) => finish_response(origin, status, bytes, context),
        // A missing error body still carries a status and may need to re-gate.
        Err(_) if !is_success_status(status) => {
            finish_response(origin, status, Vec::new(), context)
        }
        Err(reason) => Err(format!("{context}: HTTP {status}: {reason}")),
    }
}

#[cfg(target_arch = "wasm32")]
async fn request_bytes_with_csrf(
    builder: RequestBuilder,
    context: &str,
) -> Result<Vec<u8>, String> {
    request_bytes(include_csrf_token(builder), context).await
}

#[cfg(target_arch = "wasm32")]
fn include_credentials(request: RequestBuilder) -> RequestBuilder {
    request.credentials(RequestCredentials::Include)
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn remember_csrf_token(token: Option<&str>) {
    CSRF_TOKEN.with(|cell| {
        *cell.borrow_mut() = token
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToString::to_string);
    });
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn include_csrf_token(request: RequestBuilder) -> RequestBuilder {
    match csrf_token_header_value() {
        Some(token) => request.header(CSRF_HEADER_NAME, &token),
        None => request,
    }
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn csrf_token_header_value() -> Option<String> {
    CSRF_TOKEN.with(|cell| cell.borrow().clone())
}

#[cfg(target_arch = "wasm32")]
pub(crate) async fn get_bytes(url: &str, context: &str) -> Result<Vec<u8>, String> {
    read_bytes(Request::get(url), None, context, Origin::Api).await
}

/// GET a typed API resource through the same authentication and cancellation
/// path as the adapters that need their own decoders.
pub(super) async fn get_json<T: serde::de::DeserializeOwned>(
    path: &str,
    request_label: &str,
    parse_label: Option<&str>,
) -> Result<T, String> {
    let bytes = get_bytes(&super::config::api_url(path), request_label).await?;
    decode_json(&bytes, parse_label)
}

fn decode_json<T: serde::de::DeserializeOwned>(
    bytes: &[u8],
    label: Option<&str>,
) -> Result<T, String> {
    serde_json::from_slice(bytes).map_err(|error| match label {
        Some(label) => format!("{label}: {error}"),
        None => error.to_string(),
    })
}

pub(super) async fn session_bytes(url: &str) -> Result<Vec<u8>, String> {
    read_bytes(
        Request::get(url),
        None,
        "fetch auth session",
        Origin::SessionProbe,
    )
    .await
}

pub(super) async fn post_query_bytes(
    url: &str,
    body: String,
    context: &str,
) -> Result<Vec<u8>, String> {
    let builder = include_csrf_token(Request::post(url)).header("content-type", "application/json");
    read_bytes(builder, Some(body), context, Origin::Api).await
}

async fn read_bytes(
    builder: RequestBuilder,
    body: Option<String>,
    context: &str,
    origin: Origin,
) -> Result<Vec<u8>, String> {
    let controller = web_sys::AbortController::new()
        .map_err(|_| format!("{context}: cannot create abort controller"))?;
    let builder = include_credentials(builder).abort_signal(Some(&controller.signal()));
    let mut guard = ReadGuard(Some(controller));
    let request = match body {
        Some(data) => builder.body(data),
        None => builder.build(),
    }
    .map_err(|_| format!("{context}: could not build request"))?;
    let result = send_request(request, context, origin).await;
    guard.0 = None;
    result
}

#[cfg(target_arch = "wasm32")]
pub(crate) async fn delete_bytes(url: &str, context: &str) -> Result<Vec<u8>, String> {
    request_bytes_with_csrf(Request::delete(url), context).await
}

#[cfg(target_arch = "wasm32")]
pub(crate) async fn post_json_bytes(
    url: &str,
    body: String,
    context: &str,
) -> Result<Vec<u8>, String> {
    let request = include_csrf_token(include_credentials(Request::post(url)))
        .header("content-type", "application/json")
        .body(body)
        .map_err(|_| format!("{context}: could not build request"))?;
    send_request(request, context, Origin::Api).await
}

#[cfg(test)]
mod tests {
    use super::{format_http_error, is_success_status};
    use wasm_bindgen_test::wasm_bindgen_test;

    #[wasm_bindgen_test]
    fn typed_reads_preserve_optional_values_and_error_context() {
        assert_eq!(
            super::decode_json::<Option<u64>>(b"null", Some("parse diff")),
            Ok(None)
        );
        let malformed = br#"{"id":7}"#;
        let plain = super::decode_json::<u64>(malformed, None).unwrap_err();
        let labeled = super::decode_json::<u64>(malformed, Some("parse diff")).unwrap_err();
        assert_eq!(labeled, format!("parse diff: {plain}"));
    }

    #[wasm_bindgen_test]
    fn success_status_only_matches_2xx() {
        assert!(is_success_status(200));
        assert!(is_success_status(204));
        assert!(is_success_status(299));
        assert!(!is_success_status(199));
        assert!(!is_success_status(300));
    }

    #[wasm_bindgen_test]
    fn formats_http_error_with_status_and_only_public_refusal_details() {
        for body in [
            b"private-canary".as_slice(),
            br#"{"code":"private-canary","error":"private text"}"#,
        ] {
            assert_eq!(
                format_http_error("fetch demo", 418, body),
                "fetch demo: HTTP 418"
            );
        }
        let message = format_http_error(
            "edit",
            409,
            br#"{"code":"editconflict","retryable":true,"error":"private-canary"}"#,
        );
        assert_eq!(message, "edit: HTTP 409: editconflict: retry later");
        assert_eq!(super::diagnostic_status(&message), Some(409));
    }

    #[wasm_bindgen_test]
    fn public_diagnostics_extract_only_http_status() {
        let message = format_http_error("fetch canary", 403, b"private body: HTTP 404");
        assert_eq!(super::diagnostic_status(&message), Some(403));
        assert_eq!(super::diagnostic_status("transport failure"), None);
        assert_eq!(super::diagnostic_status("request: HTTP 403canary"), None);
        assert_eq!(super::diagnostic_status("request: HTTP 999"), None);
    }

    // Only a 401 invokes the single re-gate handler; other errors and successes
    // leave auth state untouched. Codex review #90.
    #[cfg(target_arch = "wasm32")]
    #[wasm_bindgen_test]
    fn only_401_triggers_the_unauthorized_handler() {
        use std::cell::Cell;
        use std::rc::Rc;

        let fired = Rc::new(Cell::new(0u32));
        let counter = fired.clone();
        let previous = super::set_unauthorized_handler(|| panic!("obsolete handler"));
        let current = super::set_unauthorized_handler(move || counter.set(counter.get() + 1));
        drop(previous);

        assert!(super::finish_response(super::Origin::SessionProbe, 401, vec![], "ctx").is_err());
        assert_eq!(
            fired.get(),
            0,
            "a session 401 must not dispatch another probe"
        );
        assert!(super::finish_response(super::Origin::Api, 401, b"gone".to_vec(), "ctx").is_err());
        assert_eq!(fired.get(), 1);

        assert!(super::finish_response(super::Origin::Api, 500, b"boom".to_vec(), "ctx").is_err());
        assert_eq!(fired.get(), 1, "non-401 errors must not re-gate");

        assert_eq!(
            super::finish_response(super::Origin::Api, 200, b"ok".to_vec(), "ctx")
                .expect("success"),
            b"ok"
        );
        assert_eq!(fired.get(), 1, "success must not re-gate");

        drop(current);
        assert!(super::finish_response(super::Origin::Api, 401, vec![], "ctx").is_err());
        assert_eq!(fired.get(), 1, "a disposed owner cannot be re-gated");
    }
}
