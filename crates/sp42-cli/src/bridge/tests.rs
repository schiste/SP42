use super::*;
use sp42_core::routes;

const BASE: &str = "http://127.0.0.1:8788/";

fn reply(authenticated: bool, csrf: Option<&str>) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "authenticated": authenticated,
        "token_present": true, "bridge_mode": "local", "csrf_token": csrf
    }))
    .expect("session response")
}

#[test]
fn gated_routes_share_the_checked_credentials() {
    let mut headers = HeaderMap::new();
    headers.append(SET_COOKIE, HeaderValue::from_static("other=value"));
    headers.append(
        SET_COOKIE,
        HeaderValue::from_static("sp42_dev_session=fixture; HttpOnly"),
    );
    let cookie = session_cookie(StatusCode::OK, &headers).expect("session cookie");
    let bridge = session(
        Client::new(),
        BASE,
        cookie,
        &reply(true, Some("form-value")),
    )
    .expect("session");
    assert!(bridge.status.csrf_token.is_none());
    for path in [
        routes::DEV_ACTION_EXECUTE_PATH,
        routes::DEV_CITATION_BARE_URL_APPLY_PATH,
        routes::DEV_CITATION_VERIFY_PAGE_PATH,
    ] {
        let request = bridge.post(path).build().expect("authenticated request");
        assert_eq!(request.url().path(), path);
        assert_eq!(request.headers()[COOKIE], "sp42_dev_session=fixture");
        assert_eq!(request.headers()[CSRF_HEADER_NAME], "form-value");
        assert!(request.headers()[COOKIE].is_sensitive());
        assert!(request.headers()[CSRF_HEADER_NAME].is_sensitive());
    }
}

#[test]
fn missing_or_rejected_credentials_never_create_a_session() {
    let mut headers = HeaderMap::new();
    assert!(session_cookie(StatusCode::OK, &headers).is_err());
    headers.insert(
        SET_COOKIE,
        HeaderValue::from_static("sp42_dev_session=; Path=/"),
    );
    assert!(session_cookie(StatusCode::OK, &headers).is_err());
    headers.insert(
        SET_COOKIE,
        HeaderValue::from_static("sp42_dev_session=fixture"),
    );
    assert!(session_cookie(StatusCode::FORBIDDEN, &headers).is_err());
    let cookie = session_cookie(StatusCode::OK, &headers).unwrap();
    for body in [
        reply(false, Some("x")),
        reply(true, None),
        reply(true, Some(" ")),
        reply(true, Some("bad\nvalue")),
    ] {
        assert!(session(Client::new(), BASE, cookie.clone(), &body).is_err());
    }
}
