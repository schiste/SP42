//! Process configuration for the native inference adapter.

use sp42_types::{EndpointMode, ModelEndpointConfig, ModelRef};
use std::env;

use super::GenaiModelClient;

fn setting(name: &str) -> Result<Option<String>, String> {
    match env::var(name) {
        Ok(value) => Ok(Some(value)),
        Err(env::VarError::NotPresent) => Ok(None),
        Err(env::VarError::NotUnicode(_)) => Err(format!("{name} must be valid Unicode")),
    }
}

/// Parse the optional `SP42_INFERENCE_MODE` env value. Defaults to `local`; the mode is
/// recorded on the endpoint config as advisory metadata (the adapter sends the bearer
/// whenever a token is present, regardless of mode, in this CLI MVP).
///
/// # Errors
///
/// Returns an error if the mode value is not one of `local`, `direct`, `sponsor_proxy`, or `sponsor-proxy`.
pub fn parse_endpoint_mode(value: Option<&str>) -> Result<EndpointMode, String> {
    match value {
        None | Some("local") => Ok(EndpointMode::Local),
        Some("direct") => Ok(EndpointMode::Direct),
        Some("sponsor_proxy" | "sponsor-proxy") => Ok(EndpointMode::SponsorProxy),
        Some(_) => Err(
            "unsupported SP42_INFERENCE_MODE (expected local, direct or sponsor_proxy)".to_string(),
        ),
    }
}

/// Build the model panel from `SP42_INFERENCE_MODELS` (+ `SP42_INFERENCE_PROVIDER`).
///
/// # Errors
///
/// Returns an error if `SP42_INFERENCE_MODELS` is not set or is empty.
pub fn panel_from_env() -> Result<Vec<ModelRef>, String> {
    panel_from_env_with_override(None)
}

/// Use the configured provider and prefer a caller's explicit model list.
///
/// # Errors
///
/// Returns an error if no model IDs were specified or the settings are invalid.
pub fn panel_from_env_with_override(models: Option<&str>) -> Result<Vec<ModelRef>, String> {
    let provider = setting("SP42_INFERENCE_PROVIDER")?.unwrap_or_else(|| "configured".to_string());
    if let Some(models) = models {
        return panel_from_models(&provider, models);
    }
    let models = setting("SP42_INFERENCE_MODELS")?.ok_or_else(|| {
        "set SP42_INFERENCE_MODELS to a comma-separated list of model ids".to_string()
    })?;
    panel_from_models(&provider, &models)
}

/// Build a model panel from an explicit comma-separated id list (the `--models` override),
/// using `provider` for every `ModelRef`. Blank entries are skipped; an all-blank list errors.
///
/// # Errors
///
/// Returns an error if `models` contains no non-empty model id.
pub fn panel_from_models(provider: &str, models: &str) -> Result<Vec<ModelRef>, String> {
    let panel: Vec<ModelRef> = models
        .split(',')
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .map(|m| ModelRef::new(provider.to_string(), m, m))
        .collect();
    if panel.is_empty() {
        return Err("model panel is empty (no model ids given)".to_string());
    }
    Ok(panel)
}

fn validate_base_url(raw: &str) -> Result<(), String> {
    if url::Url::parse(raw).is_ok_and(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.has_host()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
    }) {
        Ok(())
    } else {
        Err(
            "SP42_INFERENCE_URL must be an HTTP(S) base URL without credentials, query or fragment"
                .to_string(),
        )
    }
}

/// Build a genai model client from the endpoint settings, independently of panel selection.
///
/// # Errors
///
/// Returns an error if the endpoint is missing or the settings are invalid.
pub fn client_from_env() -> Result<GenaiModelClient, String> {
    let base_url = setting("SP42_INFERENCE_URL")?.ok_or_else(|| {
        "set SP42_INFERENCE_URL to the model's OpenAI-compatible base URL".to_string()
    })?;
    validate_base_url(&base_url)?;
    let mode = parse_endpoint_mode(setting("SP42_INFERENCE_MODE")?.as_deref())?;
    Ok(GenaiModelClient::new(ModelEndpointConfig {
        mode,
        base_url,
        auth_token: setting("SP42_INFERENCE_TOKEN")?,
        capability_tag: setting("SP42_INFERENCE_CAPABILITY")?,
    }))
}

#[cfg(test)]
mod tests {
    use super::{parse_endpoint_mode, validate_base_url};

    #[test]
    fn accepts_local_and_remote_model_endpoints() {
        for url in [
            "http://localhost:11434/v1",
            "https://example.org/v1/chat/completions",
        ] {
            assert!(validate_base_url(url).is_ok());
        }
    }

    #[test]
    fn invalid_configuration_does_not_echo_input() {
        for url in [
            "",
            "private-input",
            "file:///private-input",
            "https://private-input@example.org",
            "https://example.org/v1?token=private-input",
            "https://example.org/v1#private-input",
        ] {
            let error = validate_base_url(url).expect_err("invalid inference URL");
            assert!(error.contains("SP42_INFERENCE_URL"));
            assert!(!error.contains("private-input"));
        }
        let error = parse_endpoint_mode(Some("private-input")).expect_err("invalid mode");
        assert!(!error.contains("private-input"));
    }
}
