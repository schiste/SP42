//! The SSRF-guarded source HTTP client used by the running server (PRD-0010, Phase 4).
//!
//! Reuses `sp42-fetch`'s shared source-fetch edge (SSRF resolver guard, redirect cap, streamed
//! body cap, timeouts, retry policy, and Wikimedia-compliant user agent). The MCP wrapper only
//! keeps the dev/test private-address flag visible for validating caller-supplied Parsoid
//! overrides; the verb logic above it is stub-tested in `probe`/`verify`.

use async_trait::async_trait;
use sp42_types::{HttpClient, HttpClientError, HttpRequest, HttpResponse};

/// SSRF-guarded, GET-only, size-capped source-fetch client for the running MCP server.
pub struct GuardedHttpClient {
    client: sp42_fetch::GuardedHttpClient,
}

impl GuardedHttpClient {
    /// Build from the environment, honoring `SP42_FETCH_ALLOW_PRIVATE=1` (the dev/test escape
    /// hatch that allows loopback/private source hosts).
    ///
    /// # Errors
    ///
    /// Returns an error string if the guarded reqwest client cannot be constructed.
    pub fn from_env() -> Result<Self, String> {
        Ok(Self {
            client: sp42_fetch::source_client_from_env(sp42_platform::branding::USER_AGENT)?,
        })
    }

    /// Whether the dev/test private-address escape hatch is active.
    #[must_use]
    pub fn allows_private_addresses(&self) -> bool {
        self.client.allows_private_addresses()
    }
}

#[async_trait]
impl HttpClient for GuardedHttpClient {
    async fn execute(&self, request: HttpRequest) -> Result<HttpResponse, HttpClientError> {
        self.client.execute(request).await
    }
}
