//! Shared inference edge: the genai-backed `ModelClient` and env-driven
//! construction of an endpoint config + model panel.
//!
//! This crate does **not** export a guarded HTTP client builder for source
//! fetches. That lives in `sp42-fetch` (ADR-0015 for the SSRF guard, ADR-0032 for
//! the rendered-HTML allowlist); the guarded builders are
//! `sp42_fetch::build_source_client` and `sp42_fetch::source_client_from_env`.
//! This module previously claimed to re-export one, which it does not.
//!
//! Note for anyone adding a fetch here: `genai` pins its own `reqwest` version,
//! so a model call cannot be routed through this workspace's guarded client. The
//! inference endpoint is operator-supplied via `SP42_INFERENCE_URL` rather than
//! attacker-influenced, which is why that seam is acceptable; it is bounded by an
//! internal `MODEL_CALL_TIMEOUT`.

mod config;

pub use config::{
    client_from_env, panel_from_env, panel_from_env_with_override, panel_from_models,
    parse_endpoint_mode,
};

use std::time::Duration;

use async_trait::async_trait;
use genai::Client;
use genai::adapter::AdapterKind;
use genai::chat::{ChatMessage as GenaiChatMessage, ChatOptions, ChatRequest};
use genai::resolver::{AuthData, Endpoint};
use genai::{Headers, ModelIden, ServiceTarget};
use sp42_types::{
    ChatRole, ModelClient, ModelClientError, ModelCompletion, ModelCompletionRequest,
    ModelEndpointConfig, SamplingParams,
};

/// Header carrying SP42-specific capability tags on model requests.
const CAPABILITY_TAG_HEADER: &str = "X-SP42-Capability";

/// Wall-clock bound on a single model call so a hung inference endpoint can't wedge the CLI
/// (SP42#34). Applied via `tokio::time::timeout` because `genai` pins its own `reqwest`
/// version, so its client can't be built from the workspace's `reqwest`.
const MODEL_CALL_TIMEOUT: Duration = Duration::from_mins(1);

/// Genai-backed model client wrapping the genai `Client` and an endpoint config.
pub struct GenaiModelClient {
    client: Client,
    endpoint: ModelEndpointConfig,
}

impl GenaiModelClient {
    /// Create a new genai model client with the given endpoint config.
    #[must_use]
    pub fn new(endpoint: ModelEndpointConfig) -> Self {
        Self {
            client: Client::default(),
            endpoint,
        }
    }
}

#[async_trait]
impl ModelClient for GenaiModelClient {
    async fn complete(
        &self,
        request: &ModelCompletionRequest,
    ) -> Result<ModelCompletion, ModelClientError> {
        let messages = request
            .messages
            .iter()
            .map(|message| match message.role {
                ChatRole::System => GenaiChatMessage::system(message.content.clone()),
                ChatRole::User => GenaiChatMessage::user(message.content.clone()),
                ChatRole::Assistant => GenaiChatMessage::assistant(message.content.clone()),
            })
            .collect::<Vec<_>>();
        let chat_request = ChatRequest::new(messages);

        let target = ServiceTarget {
            endpoint: Endpoint::from_owned(normalize_base_url(&self.endpoint.base_url)),
            auth: genai_auth_for(&self.endpoint),
            model: ModelIden::new(AdapterKind::OpenAI, request.model.model.clone()),
        };
        let options = genai_chat_options(&request.params, self.endpoint.capability_tag.as_deref());

        let response = tokio::time::timeout(
            MODEL_CALL_TIMEOUT,
            self.client.exec_chat(target, chat_request, Some(&options)),
        )
        .await
        .map_err(|_| ModelClientError::Transport {
            message: format!("model request timed out after {MODEL_CALL_TIMEOUT:?}"),
        })?
        .map_err(|error| ModelClientError::Transport {
            message: safe_model_error(&error),
        })?;

        let text = response
            .into_first_text()
            .ok_or_else(|| ModelClientError::InvalidResponse {
                message: "model response contained no text".to_string(),
            })?;
        Ok(ModelCompletion {
            text,
            served_model: None,
        })
    }
}

// The SDK's Display includes raw HTTP bodies and, on some failures, prompts.
fn safe_model_error(error: &genai::Error) -> String {
    match error {
        genai::Error::HttpError { status, .. } => {
            format!("model request failed with HTTP {status}")
        }
        _ => "model request failed; check the inference endpoint and configuration".to_string(),
    }
}

/// Translate our neutral [`SamplingParams`] into `genai` `ChatOptions`, attaching the
/// capability tag as a transport header when present.
fn genai_chat_options(params: &SamplingParams, capability_tag: Option<&str>) -> ChatOptions {
    let mut options = ChatOptions::default();
    if let Some(temperature) = params.temperature {
        options = options.with_temperature(temperature);
    }
    if let Some(top_p) = params.top_p {
        options = options.with_top_p(top_p);
    }
    if let Some(max_tokens) = params.max_tokens {
        options = options.with_max_tokens(max_tokens);
    }
    if let Some(tag) = capability_tag {
        options =
            options.with_extra_headers([(CAPABILITY_TAG_HEADER.to_string(), tag.to_string())]);
    }
    options
}

/// Normalize an OpenAI-compatible base URL so `genai`'s adapter can join its
/// `chat/completions` suffix: drop any trailing slash, tolerate a URL that already points at
/// `.../chat/completions` by stripping that segment, then re-append a single trailing slash
/// (reqwest's URL join requires the trailing slash to preserve the base path).
fn normalize_base_url(raw: &str) -> String {
    let trimmed = raw.trim_end_matches('/');
    let base = trimmed.strip_suffix("/chat/completions").unwrap_or(trimmed);
    format!("{base}/")
}

/// The full OpenAI-compatible chat-completions URL `genai` would POST to, rebuilt here so the
/// tokenless [`genai_auth_for`] `RequestOverride` path (which bypasses genai's URL build)
/// targets the same endpoint. Mirrors genai's `base.join("chat/completions")` over our
/// normalized base (which already carries the single trailing slash that join requires).
fn chat_completions_url(base_url: &str) -> String {
    format!("{}chat/completions", normalize_base_url(base_url))
}

/// Build the `genai` `AuthData` for an endpoint, sending **no** `Authorization` header when
/// no token is configured (SP42#44).
///
/// With a (non-empty) token we use the standard `Authorization: Bearer <token>` path. Without
/// one we cannot simply pass an empty key: `genai` 0.6.5's `OpenAI` chat adapter always emits
/// `Authorization: Bearer {key}` built from the `ServiceTarget` key, so an absent token would
/// otherwise become a literal `Authorization: Bearer ` — which breaks local model servers and
/// sponsor proxies that expect a truly tokenless request. `AuthData::None` is not a way out:
/// it errors inside genai's `get_api_key` before any header is built. The only header-less
/// path is `AuthData::RequestOverride`, which replaces the request URL **and** headers
/// wholesale; we therefore rebuild the chat URL ([`chat_completions_url`]) and re-attach the
/// capability tag here, because the override also bypasses genai's URL construction and the
/// `ChatOptions::extra_headers` merge that normally carries it.
fn genai_auth_for(endpoint: &ModelEndpointConfig) -> AuthData {
    if let Some(token) = endpoint
        .auth_token
        .as_deref()
        .filter(|token| !token.is_empty())
    {
        AuthData::from_single(token.to_string())
    } else {
        let mut headers: Vec<(String, String)> = Vec::new();
        if let Some(tag) = endpoint.capability_tag.as_deref() {
            headers.push((CAPABILITY_TAG_HEADER.to_string(), tag.to_string()));
        }
        AuthData::RequestOverride {
            url: chat_completions_url(&endpoint.base_url),
            headers: Headers::from(headers),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sp42_types::EndpointMode;

    #[test]
    fn model_failure_keeps_status_without_upstream_payload() {
        let error = genai::Error::HttpError {
            status: "401".parse().expect("valid HTTP status"),
            canonical_reason: "private reason".to_string(),
            body: "private body".to_string(),
        };
        let message = safe_model_error(&error);
        assert!(message.contains("401"));
        assert!(!message.contains("private"));
    }

    #[test]
    fn normalize_base_url_ensures_single_trailing_slash() {
        assert_eq!(
            normalize_base_url("https://openrouter.ai/api/v1"),
            "https://openrouter.ai/api/v1/"
        );
        assert_eq!(
            normalize_base_url("https://openrouter.ai/api/v1/"),
            "https://openrouter.ai/api/v1/"
        );
    }

    #[test]
    fn normalize_base_url_strips_completions_suffix() {
        assert_eq!(
            normalize_base_url("https://openrouter.ai/api/v1/chat/completions"),
            "https://openrouter.ai/api/v1/"
        );
        assert_eq!(
            normalize_base_url("https://openrouter.ai/api/v1/chat/completions/"),
            "https://openrouter.ai/api/v1/"
        );
    }

    #[test]
    fn panel_from_models_builds_one_ref_per_trimmed_id() {
        let panel = panel_from_models("configured", "alpha, beta ,, gamma").expect("panel");
        assert_eq!(panel.len(), 3);
        assert_eq!(panel[0].provider, "configured");
        assert_eq!(panel[0].model, "alpha");
        assert_eq!(panel[0].version, "alpha");
        assert_eq!(panel[1].model, "beta");
        assert_eq!(panel[2].model, "gamma");
    }

    #[test]
    fn panel_from_models_rejects_an_all_blank_list() {
        assert!(panel_from_models("configured", "  , ,").is_err());
    }

    #[test]
    fn parse_endpoint_mode_defaults_to_local() {
        assert_eq!(parse_endpoint_mode(None), Ok(EndpointMode::Local));
        assert_eq!(parse_endpoint_mode(Some("local")), Ok(EndpointMode::Local));
    }

    #[test]
    fn parse_endpoint_mode_recognizes_variants() {
        assert_eq!(
            parse_endpoint_mode(Some("direct")),
            Ok(EndpointMode::Direct)
        );
        assert_eq!(
            parse_endpoint_mode(Some("sponsor_proxy")),
            Ok(EndpointMode::SponsorProxy)
        );
        assert_eq!(
            parse_endpoint_mode(Some("sponsor-proxy")),
            Ok(EndpointMode::SponsorProxy)
        );
    }

    #[test]
    fn parse_endpoint_mode_rejects_unknown() {
        assert!(parse_endpoint_mode(Some("unknown")).is_err());
    }

    fn endpoint_config(
        auth_token: Option<&str>,
        capability_tag: Option<&str>,
    ) -> ModelEndpointConfig {
        ModelEndpointConfig {
            mode: EndpointMode::Local,
            base_url: "http://localhost:11434/v1".to_string(),
            auth_token: auth_token.map(ToString::to_string),
            capability_tag: capability_tag.map(ToString::to_string),
        }
    }

    #[test]
    fn genai_auth_for_uses_bearer_key_when_token_present() {
        let auth = genai_auth_for(&endpoint_config(Some("secret-token"), None));
        // A present token must keep the standard `Authorization: Bearer <token>` path.
        assert!(matches!(auth, AuthData::Key(_)));
        assert_eq!(
            auth.single_key_value().ok().as_deref(),
            Some("secret-token")
        );
    }

    #[test]
    fn genai_auth_for_sends_no_authorization_header_when_token_absent() {
        // genai 0.6.5 always emits `Authorization: Bearer {key}` from a ServiceTarget key, so
        // a tokenless endpoint must use `RequestOverride` to omit the header entirely (#44).
        let auth = genai_auth_for(&endpoint_config(None, None));
        let AuthData::RequestOverride { url, headers } = auth else {
            panic!("tokenless endpoint must use RequestOverride, got {auth:?}");
        };
        assert_eq!(url, "http://localhost:11434/v1/chat/completions");
        assert!(
            !headers
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case("authorization")),
            "no Authorization header without a token"
        );
    }

    #[test]
    fn genai_auth_for_treats_an_empty_token_as_absent() {
        // `SP42_INFERENCE_TOKEN=` (set but empty) must not become `Authorization: Bearer `.
        let auth = genai_auth_for(&endpoint_config(Some(""), None));
        assert!(matches!(auth, AuthData::RequestOverride { .. }));
    }

    #[test]
    fn genai_auth_for_carries_capability_tag_in_override_headers() {
        // RequestOverride replaces all headers, so the capability tag must ride here, not via
        // the (discarded) ChatOptions extra_headers.
        let auth = genai_auth_for(&endpoint_config(None, Some("citation-verify")));
        let AuthData::RequestOverride { headers, .. } = auth else {
            panic!("expected RequestOverride");
        };
        assert!(
            headers
                .iter()
                .any(|(name, value)| name.as_str() == CAPABILITY_TAG_HEADER
                    && value.as_str() == "citation-verify")
        );
    }
}
