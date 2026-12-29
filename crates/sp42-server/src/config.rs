//! Read and validate process settings before binding the server socket.

use std::env;
use std::path::PathBuf;
use std::sync::LazyLock;

use url::Url;

use crate::wikimedia_capabilities::CapabilityProbeTargets;

pub(crate) struct Startup {
    pub bind_addr: String,
    pub signal_sidecar: bool,
    pub poll_ms: u64,
    pub supervisor_wikis: Vec<String>,
    pub targets: CapabilityProbeTargets,
    pub verification: Option<std::sync::Arc<Verification>>,
}

pub(crate) struct Verification {
    pub panel: Vec<sp42_types::ModelRef>,
    pub model: sp42_inference::GenaiModelClient,
    pub http: sp42_fetch::GuardedHttpClient,
}

impl Verification {
    fn load() -> Result<Option<Self>, String> {
        if env::var_os("SP42_INFERENCE_MODELS").is_none()
            && env::var_os("SP42_INFERENCE_URL").is_none()
        {
            return Ok(None);
        }
        Ok(Some(Self {
            panel: sp42_inference::panel_from_env()?,
            model: sp42_inference::client_from_env()?,
            http: sp42_fetch::source_client_from_env(sp42_core::branding::USER_AGENT)?,
        }))
    }
}

fn setting(name: &str) -> Result<Option<String>, String> {
    match env::var(name) {
        Ok(value) => Ok(Some(value.trim().to_owned())),
        Err(env::VarError::NotPresent) => Ok(None),
        Err(env::VarError::NotUnicode(_)) => Err(format!("{name} must be UTF-8")),
    }
}

pub(crate) fn parse_http_url(label: &str, value: &str) -> Result<Url, String> {
    let url =
        Url::parse(value).map_err(|error| format!("{label} contains invalid URL: {error}"))?;
    if matches!(url.scheme(), "http" | "https")
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
    {
        Ok(url)
    } else {
        Err(format!(
            "{label} must use HTTP(S) without credentials, query or fragment"
        ))
    }
}

pub(crate) fn endpoint(name: &str) -> Result<Option<Url>, String> {
    setting(name)?
        .filter(|value| !value.is_empty())
        .map(|value| parse_http_url(name, &value))
        .transpose()
}

fn poll_interval(value: Option<&str>) -> Result<u64, String> {
    match value {
        None => Ok(15_000),
        Some(raw) => raw
            .parse::<u64>()
            .ok()
            .filter(|ms| *ms > 0)
            .ok_or_else(|| "SP42_INGESTION_POLL_MS must be a positive integer".to_owned()),
    }
}

fn wiki_ids(value: Option<&str>, default: &str) -> Result<Vec<String>, String> {
    let mut ids = Vec::new();
    for id in value
        .filter(|v| !v.trim().is_empty())
        .unwrap_or(default)
        .split(',')
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        if !ids.iter().any(|entry| entry == id) {
            ids.push(id.to_owned());
        }
    }
    if ids.is_empty() {
        return Err("SP42_SUPERVISOR_WIKIS must include at least one wiki".to_owned());
    }
    Ok(ids)
}

impl Startup {
    pub(crate) fn load(default_wiki: &str) -> Result<Self, String> {
        let mut targets = CapabilityProbeTargets::default();
        if let Some(profile) = endpoint("SP42_TEST_PROFILE_URL")? {
            targets.profile_url = profile.into();
        }
        targets.api_url = endpoint("SP42_TEST_API_URL")?.map(String::from);
        Ok(Self {
            verification: Verification::load()?.map(std::sync::Arc::new),
            signal_sidecar: match setting("SP42_SIDECAR_READY")?.as_deref() {
                None => false,
                Some("stdout-v1") => true,
                Some(_) => return Err("unsupported SP42_SIDECAR_READY mode".into()),
            },
            bind_addr: setting("SP42_BIND_ADDR")?.unwrap_or_else(|| "127.0.0.1:8788".to_owned()),
            poll_ms: poll_interval(setting("SP42_INGESTION_POLL_MS")?.as_deref())?,
            supervisor_wikis: wiki_ids(setting("SP42_SUPERVISOR_WIKIS")?.as_deref(), default_wiki)?,
            targets,
        })
    }
}

pub(crate) fn runtime_storage_root() -> PathBuf {
    env::var_os("SP42_RUNTIME_DIR").map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.sp42-runtime"),
        PathBuf::from,
    )
}

// The router and the individual asset handlers must serve the same directory.
pub(crate) static APP_DIST: LazyLock<PathBuf> = LazyLock::new(|| {
    env::var_os("SP42_APP_DIST_DIR").map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/dist/sp42-app"),
        PathBuf::from,
    )
});

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polling_defaults_only_when_absent() {
        assert_eq!(poll_interval(None), Ok(15_000));
        assert_eq!(poll_interval(Some("42")), Ok(42));
        for raw in ["0", "", "-1", "false", "18446744073709551616"] {
            assert!(poll_interval(Some(raw)).is_err());
        }
    }

    #[test]
    fn one_worker_per_configured_wiki() {
        assert_eq!(wiki_ids(None, "frwiki").unwrap(), ["frwiki"]);
        assert_eq!(wiki_ids(Some(" a ,b,a, "), "c").unwrap(), ["a", "b"]);
        assert!(wiki_ids(Some(", ,"), "c").is_err());
    }
}
