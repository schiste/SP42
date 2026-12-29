//! Transport payload contracts shared by SP42 runtimes.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};
use url::Url;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum HttpMethod {
    Get,
    Post,
    Put,
    Patch,
    Delete,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HttpRequest {
    pub method: HttpMethod,
    pub url: Url,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub body: Vec<u8>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HttpResponse {
    pub status: u16,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub body: Vec<u8>,
}

// Credentials can appear in the URL, headers or body. Only expose metadata.
impl fmt::Debug for HttpRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpRequest")
            .field("method", &self.method)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for HttpResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpResponse")
            .field("status", &self.status)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerSentEvent {
    pub event_type: Option<String>,
    pub id: Option<String>,
    pub data: String,
    pub retry_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WebSocketFrame {
    Text(String),
    Binary(Vec<u8>),
    Close,
}

#[cfg(test)]
mod tests {
    use super::{HttpRequest, HttpResponse};

    #[test]
    fn http_debug_hides_payloads_but_serde_preserves_them() {
        let marker = "private-http-canary";
        let request_wire = serde_json::json!({
            "method": "Post",
            "url": format!("https://example.org/?code={marker}"),
            "headers": {"authorization": marker},
            "body": [246, 247, 248],
        });
        let response_wire = serde_json::json!({
            "status": 401,
            "headers": {"set-cookie": marker},
            "body": [246, 247, 248],
        });
        let request: HttpRequest = serde_json::from_value(request_wire.clone()).unwrap();
        let response: HttpResponse = serde_json::from_value(response_wire.clone()).unwrap();
        let log = format!("{request:?} {response:#?}");
        assert!(log.contains("Post"));
        assert!(log.contains("401"));
        assert!(!log.contains(marker));
        assert!(!log.contains("246"));
        assert_eq!(serde_json::to_value(request).unwrap(), request_wire);
        assert_eq!(serde_json::to_value(response).unwrap(), response_wire);
    }
}
