use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use sp42_platform::WikiConfig;
use sp42_types::WikiRegistryView;

use crate::errors::WikiRegistryError;
use crate::parse_wiki_config;

pub const DEFAULT_WIKI_CONFIG_DIR: &str = "configs";
const EMBEDDED_FRWIKI_CONFIG: &str = include_str!("../../../configs/frwiki.yaml");
pub const SP42_DEFAULT_WIKI_ID: &str = "SP42_DEFAULT_WIKI_ID";
pub const SP42_WIKI_CONFIG_DIR: &str = "SP42_WIKI_CONFIG_DIR";

#[derive(Clone, Debug)]
pub struct WikiRegistry {
    inner: Arc<WikiRegistryInner>,
}

#[derive(Debug)]
struct WikiRegistryInner {
    configs: BTreeMap<String, WikiConfig>,
    default_wiki_id: String,
    /// The default wiki's resolved config, computed once at construction so it is
    /// available even when the default is a derived (unconfigured) project.
    default_config: WikiConfig,
    source: String,
}

impl WikiRegistry {
    /// Load wiki configs from `SP42_WIKI_CONFIG_DIR` or the repository
    /// `configs/` directory, falling back to the embedded frwiki fixture when
    /// no implicit directory is available.
    ///
    /// # Errors
    ///
    /// Returns [`WikiRegistryError`] for unreadable or malformed configs,
    /// empty explicit directories or an unavailable default wiki.
    pub fn load() -> Result<Self, WikiRegistryError> {
        let explicit_config_dir = env::var_os(SP42_WIKI_CONFIG_DIR).map(PathBuf::from);
        let config_dir = explicit_config_dir
            .clone()
            .unwrap_or_else(|| PathBuf::from(DEFAULT_WIKI_CONFIG_DIR));

        Self::load_directory(&config_dir, explicit_config_dir.is_some())
    }

    fn load_directory(config_dir: &Path, explicit: bool) -> Result<Self, WikiRegistryError> {
        let configs = load_configs_from_dir(config_dir)?;
        if configs.is_empty() {
            if explicit {
                return Err(WikiRegistryError::EmptyExplicitConfigDir {
                    env_var: SP42_WIKI_CONFIG_DIR,
                    path: config_dir.display().to_string(),
                });
            }
            return Self::embedded_default();
        }
        Self::from_configs(
            configs,
            configured_default_wiki_id(),
            format!("directory:{}", config_dir.display()),
        )
    }

    /// Build the fallback registry from the embedded frwiki config.
    ///
    /// # Errors
    ///
    /// Returns [`WikiRegistryError`] when the embedded config is invalid or an
    /// environment-provided default wiki ID does not match it.
    pub fn embedded_default() -> Result<Self, WikiRegistryError> {
        let config = parse_wiki_config(EMBEDDED_FRWIKI_CONFIG)
            .map_err(|source| WikiRegistryError::InvalidEmbeddedConfig { source })?;
        Self::from_configs(
            [config],
            configured_default_wiki_id(),
            "embedded:frwiki".to_string(),
        )
    }

    /// Build a registry from already parsed wiki configs.
    ///
    /// # Errors
    ///
    /// Returns [`WikiRegistryError`] when the config set is empty, contains a
    /// duplicate wiki ID, or the requested default is neither part of the set
    /// nor a derivable Wikimedia project (ADR-0014).
    pub fn from_configs(
        configs: impl IntoIterator<Item = WikiConfig>,
        default_wiki_id: Option<String>,
        source: String,
    ) -> Result<Self, WikiRegistryError> {
        let mut by_id = BTreeMap::new();
        for config in configs {
            let wiki_id = config.wiki_id.clone();
            if by_id.insert(wiki_id.clone(), config).is_some() {
                return Err(WikiRegistryError::DuplicateWikiId { wiki_id });
            }
        }

        let first_wiki_id = by_id
            .keys()
            .next()
            .cloned()
            .ok_or(WikiRegistryError::EmptyConfigSet)?;
        let default_wiki_id = default_wiki_id.unwrap_or(first_wiki_id);
        // The default may be a hand-configured wiki or any derivable Wikimedia
        // project, so the documented "any Wikimedia project" deployment can set
        // `SP42_DEFAULT_WIKI_ID` to e.g. `dewiki`. Resolve it once here; an id
        // that is neither configured nor derivable is rejected at startup.
        let default_config = match by_id.get(&default_wiki_id) {
            Some(config) => config.clone(),
            None => crate::sites::derive_wiki_config(&default_wiki_id).ok_or_else(|| {
                WikiRegistryError::UnknownDefaultWikiId {
                    env_var: SP42_DEFAULT_WIKI_ID,
                    wiki_id: default_wiki_id.clone(),
                }
            })?,
        };

        Ok(Self {
            inner: Arc::new(WikiRegistryInner {
                configs: by_id,
                default_wiki_id,
                default_config,
                source,
            }),
        })
    }

    /// Return a hand-configured wiki config by ID (no dynamic fallback).
    ///
    /// # Errors
    ///
    /// Returns [`WikiRegistryError::UnknownWikiId`] when the wiki is not
    /// loaded in the registry.
    pub fn config(&self, wiki_id: &str) -> Result<WikiConfig, WikiRegistryError> {
        self.inner
            .configs
            .get(wiki_id)
            .cloned()
            .ok_or_else(|| WikiRegistryError::UnknownWikiId {
                wiki_id: wiki_id.to_string(),
            })
    }

    /// Resolve a wiki config for **any** Wikimedia project: a hand-configured
    /// wiki wins, otherwise the config is derived from the embedded
    /// authoritative `SiteMatrix` snapshot (ADR-0014, [`crate::sites`]).
    ///
    /// # Errors
    ///
    /// Returns [`WikiRegistryError::UnknownWikiId`] only when `wiki_id` is
    /// neither configured nor a known Wikimedia `dbname`.
    pub fn resolve(&self, wiki_id: &str) -> Result<WikiConfig, WikiRegistryError> {
        if let Some(config) = self.inner.configs.get(wiki_id) {
            return Ok(config.clone());
        }
        crate::sites::derive_wiki_config(wiki_id).ok_or_else(|| WikiRegistryError::UnknownWikiId {
            wiki_id: wiki_id.to_string(),
        })
    }

    /// The default wiki's resolved config (hand-configured or derived), computed
    /// once at construction.
    ///
    /// Note the deliberate asymmetry with [`Self::resolve`]: this returns only
    /// explicitly registered wikis, because ADR-0026 §5 requires registration to
    /// be an explicit administrative action and forbids intake from acting on a
    /// wiki merely because an event referenced it. See [`WikiRegistryView`].
    #[must_use]
    pub fn default_config(&self) -> WikiConfig {
        self.inner.default_config.clone()
    }

    #[must_use]
    pub fn default_wiki_id(&self) -> &str {
        &self.inner.default_wiki_id
    }

    #[must_use]
    pub fn wiki_count(&self) -> usize {
        self.inner.configs.len()
    }

    #[must_use]
    pub fn source(&self) -> &str {
        &self.inner.source
    }

    #[must_use]
    pub fn wiki_ids(&self) -> Vec<String> {
        self.inner.configs.keys().cloned().collect()
    }
}

impl WikiRegistryView for WikiRegistry {
    /// Delegates to [`WikiRegistry::wiki_ids`] rather than reaching into
    /// `inner.configs`, so "resolvable" and "registered" cannot drift apart.
    fn registered_wiki_ids(&self) -> Vec<String> {
        self.wiki_ids()
    }

    fn is_registered(&self, wiki_id: &str) -> bool {
        self.inner.configs.contains_key(wiki_id)
    }
}

fn configured_default_wiki_id() -> Option<String> {
    env::var(SP42_DEFAULT_WIKI_ID)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// Load every top-level YAML wiki config in a directory.
///
/// # Errors
///
/// Returns [`WikiRegistryError`] when the directory cannot be read or any
/// config file cannot be read/parsed.
pub fn load_configs_from_dir(config_dir: &Path) -> Result<Vec<WikiConfig>, WikiRegistryError> {
    let entries = match fs::read_dir(config_dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(WikiRegistryError::ReadDir {
                path: config_dir.display().to_string(),
                message: error.to_string(),
            });
        }
    };
    let mut config_paths = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| WikiRegistryError::ReadEntry {
            path: config_dir.display().to_string(),
            message: error.to_string(),
        })?;
        let path = entry.path();
        if !is_yaml_path(&path) {
            continue;
        }
        let metadata = fs::metadata(&path).map_err(|error| WikiRegistryError::ReadEntry {
            path: path.display().to_string(),
            message: error.to_string(),
        })?;
        if metadata.is_file() {
            config_paths.push(path);
        }
    }
    config_paths.sort();

    config_paths
        .into_iter()
        .map(|path| {
            let source =
                fs::read_to_string(&path).map_err(|error| WikiRegistryError::ReadFile {
                    path: path.display().to_string(),
                    message: error.to_string(),
                })?;
            parse_wiki_config(&source).map_err(|source| WikiRegistryError::ParseConfigFile {
                path: path.display().to_string(),
                source,
            })
        })
        .collect()
}

fn is_yaml_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| matches!(extension, "yaml" | "yml"))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use sp42_types::WikiRegistryView;

    use crate::test_fixtures::frwiki_config;

    use super::WikiRegistry;

    fn temp_config_dir(label: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "sp42-wiki-{label}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("temp config directory should be created");
        path
    }

    #[test]
    fn implicit_directory_falls_back_only_for_missing_or_empty_configs() {
        let dir = temp_config_dir("implicit");
        let missing = dir.join("absent");
        for path in [&missing, &dir] {
            assert_eq!(
                WikiRegistry::load_directory(path, false)
                    .expect("fallback")
                    .source(),
                "embedded:frwiki"
            );
            assert!(matches!(
                WikiRegistry::load_directory(path, true),
                Err(super::WikiRegistryError::EmptyExplicitConfigDir { .. })
            ));
        }
        let file = dir.join("malformed.yaml");
        fs::write(&file, "broken: [").expect("invalid config");
        assert!(matches!(
            WikiRegistry::load_directory(&file, false),
            Err(super::WikiRegistryError::ReadDir { .. })
        ));
        assert!(matches!(
            WikiRegistry::load_directory(&dir, false),
            Err(super::WikiRegistryError::ParseConfigFile { .. })
        ));
        fs::remove_dir_all(dir).expect("remove fixtures");
    }

    #[test]
    fn embedded_default_loads_frwiki() {
        let registry = WikiRegistry::embedded_default().expect("embedded registry should load");

        assert_eq!(registry.default_wiki_id(), "frwiki");
        assert_eq!(registry.default_config().wiki_id, "frwiki");
        assert_eq!(registry.wiki_count(), 1);
    }

    #[test]
    fn resolve_prefers_configured_then_derives_then_errors() {
        let registry = WikiRegistry::embedded_default().expect("embedded registry should load");

        // configured wiki wins (frwiki is the embedded default)
        assert_eq!(
            registry
                .resolve("frwiki")
                .expect("frwiki configured")
                .wiki_id,
            "frwiki"
        );

        // unconfigured-but-real Wikimedia project derives dynamically
        let derived = registry.resolve("dewiki").expect("dewiki should derive");
        assert_eq!(
            derived.api_url.as_str(),
            "https://de.wikipedia.org/w/api.php"
        );

        // truly unknown still errors
        assert!(matches!(
            registry.resolve("not-a-real-wiki"),
            Err(super::WikiRegistryError::UnknownWikiId { .. })
        ));
    }

    #[test]
    fn registration_is_narrower_than_resolution() {
        let registry = WikiRegistry::embedded_default().expect("embedded registry should load");

        // Resolution may derive an unconfigured-but-real Wikimedia project, and
        // that behavior is deliberately preserved.
        assert!(
            registry.resolve("dewiki").is_ok(),
            "dynamic derivation is still supported"
        );

        // ...but an unconfigured wiki is NOT registered, so ADR-0026 §5's
        // "registration is an explicit administrative action" holds: intake must
        // not start filtering on a wiki just because an event referenced it.
        assert!(!registry.is_registered("dewiki"));
        assert!(!registry.is_registered("not-a-real-wiki"));

        // The configured default is registered.
        assert!(registry.is_registered("frwiki"));
        assert_eq!(registry.registered_wiki_ids(), vec!["frwiki".to_string()]);

        // A configured wiki is both resolvable and registered; an unconfigured one
        // is only resolvable. That asymmetry is the whole point of the split.
        assert!(registry.is_registered("frwiki") && registry.resolve("frwiki").is_ok());
    }

    #[test]
    fn rejects_duplicate_wiki_ids() {
        let config = frwiki_config();
        let error = WikiRegistry::from_configs(
            [config.clone(), config],
            Some("frwiki".to_string()),
            "test".to_string(),
        )
        .expect_err("duplicate wiki ids should fail");

        assert!(error.to_string().contains("duplicate wiki config id"));
    }

    #[test]
    fn rejects_unknown_default_wiki_id() {
        let config = frwiki_config();
        let error = WikiRegistry::from_configs(
            [config],
            Some("not-a-real-wiki".to_string()),
            "test".to_string(),
        )
        .expect_err("unknown default should fail");

        assert!(
            error
                .to_string()
                .contains("SP42_DEFAULT_WIKI_ID=not-a-real-wiki")
        );
    }

    #[test]
    fn accepts_derived_default_wiki_id() {
        // A known-but-unconfigured Wikimedia project is a valid default: the
        // "any Wikimedia project" deployment can point SP42 at e.g. dewiki
        // without a hand-written config (ADR-0014).
        let registry = WikiRegistry::from_configs(
            [frwiki_config()],
            Some("dewiki".to_string()),
            "test".to_string(),
        )
        .expect("derivable default should be accepted");

        assert_eq!(registry.default_wiki_id(), "dewiki");
        let default = registry.default_config();
        assert_eq!(default.wiki_id, "dewiki");
        assert_eq!(
            default.api_url.as_str(),
            "https://de.wikipedia.org/w/api.php"
        );
        // the derived default is not folded into the hand-configured set
        assert_eq!(registry.wiki_ids(), vec!["frwiki"]);
    }

    #[test]
    fn loads_multiple_wiki_configs_from_directory() {
        let temp_dir = temp_config_dir("multiwiki");
        fs::write(
            temp_dir.join("frwiki.yaml"),
            include_str!("../../../configs/frwiki.yaml"),
        )
        .expect("frwiki config should write");
        fs::write(
            temp_dir.join("testwiki.yaml"),
            include_str!("../../../fixtures/testwiki.yaml"),
        )
        .expect("testwiki config should write");

        let configs = super::load_configs_from_dir(&temp_dir).expect("configs should load");
        let registry = WikiRegistry::from_configs(
            configs,
            Some("testwiki".to_string()),
            "test-directory".to_string(),
        )
        .expect("registry should build");

        assert_eq!(registry.default_wiki_id(), "testwiki");
        assert_eq!(registry.wiki_ids(), vec!["frwiki", "testwiki"]);

        fs::remove_dir_all(temp_dir).expect("temp config directory should clean up");
    }
}
