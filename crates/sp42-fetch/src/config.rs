//! Process configuration for untrusted source fetches.

use super::{GuardedHttpClient, build_source_client};

/// Build the source fetch client with the ADR-0015 dev/test exception.
/// Only an exact `1` may relax the default private-address protection.
///
/// # Errors
///
/// Returns an error if the underlying HTTP client fails to build.
pub fn source_client_from_env(user_agent: &str) -> Result<GuardedHttpClient, String> {
    let setting = std::env::var("SP42_FETCH_ALLOW_PRIVATE");
    build_source_client(user_agent, allows_private(setting.as_deref().ok()))
}

fn allows_private(value: Option<&str>) -> bool {
    value == Some("1")
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_explicit_opt_in_allows_private_hosts() {
        for value in [
            None,
            Some(""),
            Some("0"),
            Some("false"),
            Some("true"),
            Some(" 1"),
        ] {
            assert!(!super::allows_private(value));
        }
        assert!(super::allows_private(Some("1")));
    }
}
