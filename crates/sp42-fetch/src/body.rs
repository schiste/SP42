//! Byte budgets shared by the trusted adapters. The untrusted source client
//! keeps its own smaller budget and connection policy.
use sp42_types::HttpClientError;

/// Profile, capability, session, metadata and refusal responses.
pub const AUTH_BODY_BYTES: u64 = 1024 * 1024;
/// Large page reports and JSON-escaped pairs of Wikimedia revisions.
pub const DOCUMENT_BODY_BYTES: u64 = 32 * 1024 * 1024;

/// Read a response once, checking both declared and actual body size.
/// No allocation is based on the upstream's declared length.
///
/// # Errors
/// Returns a transport error for oversize, incomplete or unreadable bodies.
/// Does not retry. The response may belong to a mutation that already committed.
pub async fn read_bounded(
    mut response: reqwest::Response,
    max_bytes: u64,
) -> Result<Vec<u8>, HttpClientError> {
    let overflow = |source| HttpClientError::Transport {
        message: format!("response exceeds {max_bytes}-byte cap ({source})"),
    };
    if response.content_length().is_some_and(|n| n > max_bytes) {
        return Err(overflow("Content-Length"));
    }

    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| HttpClientError::Transport {
            message: error.without_url().to_string(),
        })?
    {
        // Each earlier extension was checked against the same budget.
        if chunk.len() as u64 > max_bytes - body.len() as u64 {
            return Err(overflow("streamed"));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}
