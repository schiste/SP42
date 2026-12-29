use std::fmt;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use sp42_core::{LocalOAuthConfigStatus, LocalOAuthSourceReport};

use crate::runtime_status::file_lock::{require_regular_or_missing, try_lock};

#[cfg(test)]
mod credentials_tests;

const LOCAL_ENV_FILE_NAME: &str = ".env.wikimedia.local";
const FALLBACK_ENV_FILE_NAME: &str = ".env";

#[derive(Clone, Default, PartialEq, Eq)]
pub struct LocalOAuthConfig {
    source_path: Option<PathBuf>,
    client_application_key: Option<String>,
    client_application_secret: Option<String>,
    access_token: Option<String>,
}

impl fmt::Debug for LocalOAuthConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalOAuthConfig")
            .field("status", &self.status())
            .finish_non_exhaustive()
    }
}

impl LocalOAuthConfig {
    pub fn load() -> io::Result<Self> {
        let mut config = Self::load_from_candidates(candidate_paths()?)?;
        config.apply_env_overrides();
        Ok(config)
    }

    pub fn load_from_candidates<I>(candidates: I) -> io::Result<Self>
    where
        I: IntoIterator<Item = PathBuf>,
    {
        for candidate in candidates {
            match fs::read_to_string(&candidate) {
                Ok(contents) => return Ok(parse_local_env(&contents, Some(candidate))),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }

        Ok(Self::default())
    }

    pub fn access_token(&self) -> Option<&str> {
        self.access_token.as_deref()
    }

    pub fn client_id(&self) -> Option<&str> {
        self.client_application_key.as_deref()
    }

    pub fn client_secret(&self) -> Option<&str> {
        self.client_application_secret.as_deref()
    }

    pub fn has_confidential_oauth_client(&self) -> bool {
        self.client_id().is_some_and(|value| !value.is_empty())
            && self.client_secret().is_some_and(|value| !value.is_empty())
    }

    pub fn status(&self) -> LocalOAuthConfigStatus {
        LocalOAuthConfigStatus {
            client_id_present: self
                .client_application_key
                .as_ref()
                .is_some_and(|value| !value.is_empty()),
            client_secret_present: self
                .client_application_secret
                .as_ref()
                .is_some_and(|value| !value.is_empty()),
            access_token_present: self
                .access_token
                .as_ref()
                .is_some_and(|value| !value.is_empty()),
        }
    }

    pub fn source_report(&self) -> LocalOAuthSourceReport {
        let any_credential_present = self.status().client_id_present
            || self.status().client_secret_present
            || self.status().access_token_present;
        let source_file_name = self
            .source_path
            .as_ref()
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy().to_string())
            .or_else(|| any_credential_present.then_some("environment".to_string()))
            .unwrap_or_else(|| LOCAL_ENV_FILE_NAME.to_string());

        LocalOAuthSourceReport {
            file_name: source_file_name,
            source_path: None,
            loaded_from_source: self.source_path.is_some(),
        }
    }

    fn apply_env_overrides(&mut self) {
        self.apply_env_overrides_from_iter(std::env::vars());
    }

    fn apply_env_overrides_from_iter<I>(&mut self, pairs: I)
    where
        I: IntoIterator<Item = (String, String)>,
    {
        for (key, value) in pairs {
            if value.trim().is_empty() {
                continue;
            }

            match key.as_str() {
                "WIKIMEDIA_CLIENT_APPLICATION_KEY" => {
                    self.client_application_key = Some(value);
                }
                "WIKIMEDIA_CLIENT_APPLICATION_SECRET" => {
                    self.client_application_secret = Some(value);
                }
                "WIKIMEDIA_ACCESS_TOKEN" => {
                    self.access_token = Some(value);
                }
                _ => {}
            }
        }
    }
}

/// The credential keys the local-setup window may write.
pub const WRITABLE_CREDENTIAL_KEYS: [&str; 3] = [
    "WIKIMEDIA_ACCESS_TOKEN",
    "WIKIMEDIA_CLIENT_APPLICATION_KEY",
    "WIKIMEDIA_CLIENT_APPLICATION_SECRET",
];

/// Write/update credential `(key, value)` pairs in `.env.wikimedia.local`
/// (local-dev onboarding, ADR-0014). Existing lines and comments are preserved;
/// only [`WRITABLE_CREDENTIAL_KEYS`] are accepted. Returns the file name written.
///
/// # Errors
///
/// Returns an error if a key is not writable or the file cannot be read or written.
pub fn write_local_credentials(updates: &[(String, String)]) -> std::io::Result<String> {
    for (key, _) in updates {
        if !WRITABLE_CREDENTIAL_KEYS.contains(&key.as_str()) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("refusing to write unknown credential key `{key}`"),
            ));
        }
    }

    let target = target_env_path()?;
    merge_credentials_at(&target, updates)?;

    Ok(target.file_name().map_or_else(
        || LOCAL_ENV_FILE_NAME.to_string(),
        |name| name.to_string_lossy().to_string(),
    ))
}

fn lock_credentials(target: &Path) -> io::Result<fs::File> {
    let path = target.with_file_name(".env.wikimedia.lock.local");
    let start = Instant::now();
    loop {
        match try_lock(&path) {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                if start.elapsed() >= Duration::from_secs(5) {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            result => return result,
        }
    }
}

fn merge_credentials_at(target: &Path, updates: &[(String, String)]) -> io::Result<()> {
    let _lease = lock_credentials(target)?;
    let existing = read_credential_file(target)?;
    write_credential_file(target, &merge_env(&existing, updates))
}

fn read_credential_file(target: &Path) -> io::Result<String> {
    require_regular_or_missing(target)?;
    let mut file = match fs::File::open(target) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(String::new()),
        Err(error) => return Err(error),
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // A replaced name must not let an unrelated file enter the merge.
        let opened = file.metadata()?;
        let named = fs::symlink_metadata(target)?;
        if !named.is_file() || opened.dev() != named.dev() || opened.ino() != named.ino() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "credential file changed during open",
            ));
        }
    }
    let mut contents = String::new();
    file.read_to_string(&mut contents)?;
    Ok(contents)
}

/// Use the existing local file or create one in the working directory.
fn target_env_path() -> io::Result<PathBuf> {
    for candidate in candidate_paths()? {
        if candidate.file_name().and_then(|name| name.to_str()) == Some(LOCAL_ENV_FILE_NAME) {
            require_regular_or_missing(&candidate)?;
            if candidate.try_exists()? {
                return Ok(candidate);
            }
        }
    }
    Ok(std::env::current_dir()?.join(LOCAL_ENV_FILE_NAME))
}

fn merge_env(existing: &str, updates: &[(String, String)]) -> String {
    let mut applied = vec![false; updates.len()];
    let mut out = String::new();

    for line in existing.lines() {
        let mut replaced = false;
        if let Some((raw_key, _)) = line.split_once('=') {
            let key = raw_key.trim();
            for (index, (update_key, update_value)) in updates.iter().enumerate() {
                if key == update_key {
                    push_env_line(&mut out, update_key, update_value);
                    applied[index] = true;
                    replaced = true;
                    break;
                }
            }
        }
        if !replaced {
            out.push_str(line);
            out.push('\n');
        }
    }

    for (index, (update_key, update_value)) in updates.iter().enumerate() {
        if !applied[index] {
            push_env_line(&mut out, update_key, update_value);
        }
    }

    out
}

fn push_env_line(out: &mut String, key: &str, value: &str) {
    out.push_str(key);
    out.push('=');
    out.push_str(value);
    out.push('\n');
}

fn write_credential_file(path: &Path, contents: &str) -> io::Result<()> {
    #[cfg(unix)]
    use std::os::unix::fs::OpenOptionsExt;

    let mut options = fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    options.mode(0o600);

    let temp = path.with_file_name(format!(
        ".env.wikimedia.{:032x}.local",
        rand::random::<u128>()
    ));
    let mut file = options.open(&temp)?;
    let result = file
        .write_all(contents.as_bytes())
        .and_then(|()| file.sync_all());
    drop(file);
    let result = result
        .and_then(|()| require_regular_or_missing(path))
        .and_then(|()| fs::rename(&temp, path));
    if result.is_err()
        && let Err(error) = fs::remove_file(&temp)
        && error.kind() != io::ErrorKind::NotFound
    {
        tracing::error!(kind = ?error.kind(), "failed to remove private credential temporary");
    }
    result
}

fn parse_local_env(contents: &str, source_path: Option<PathBuf>) -> LocalOAuthConfig {
    let mut config = LocalOAuthConfig {
        source_path,
        ..LocalOAuthConfig::default()
    };

    for raw_line in contents.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }

        let Some((raw_key, raw_value)) = line.split_once('=') else {
            continue;
        };
        let key = raw_key.trim();
        let value = parse_value(raw_value.trim());

        match key {
            "WIKIMEDIA_CLIENT_APPLICATION_KEY" => {
                config.client_application_key = (!value.is_empty()).then_some(value);
            }
            "WIKIMEDIA_CLIENT_APPLICATION_SECRET" => {
                config.client_application_secret = (!value.is_empty()).then_some(value);
            }
            "WIKIMEDIA_ACCESS_TOKEN" => {
                config.access_token = (!value.is_empty()).then_some(value);
            }
            _ => {}
        }
    }

    config
}

fn parse_value(raw_value: &str) -> String {
    let trimmed = raw_value.trim();

    if trimmed.len() >= 2 {
        let first = trimmed.as_bytes()[0];
        let last = trimmed.as_bytes()[trimmed.len() - 1];
        if (first == b'"' && last == b'"') || (first == b'\'' && last == b'\'') {
            return trimmed[1..trimmed.len() - 1].to_string();
        }
    }

    trimmed.to_string()
}

fn candidate_paths() -> io::Result<Vec<PathBuf>> {
    let mut candidates = Vec::new();

    let current_dir = std::env::current_dir()?;
    extend_unique(
        &mut candidates,
        ancestor_paths(&current_dir, LOCAL_ENV_FILE_NAME),
    );
    extend_unique(
        &mut candidates,
        ancestor_paths(&current_dir, FALLBACK_ENV_FILE_NAME),
    );

    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    extend_unique(
        &mut candidates,
        ancestor_paths(manifest_dir, LOCAL_ENV_FILE_NAME),
    );
    extend_unique(
        &mut candidates,
        ancestor_paths(manifest_dir, FALLBACK_ENV_FILE_NAME),
    );

    Ok(candidates)
}

fn ancestor_paths(start: &Path, file_name: &str) -> Vec<PathBuf> {
    start.ancestors().map(|path| path.join(file_name)).collect()
}

fn extend_unique(target: &mut Vec<PathBuf>, paths: Vec<PathBuf>) {
    for path in paths {
        if !target.iter().any(|existing| existing == &path) {
            target.push(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use super::{LocalOAuthConfig, parse_local_env};

    #[test]
    fn only_a_missing_credential_file_is_treated_as_new() -> std::io::Result<()> {
        let dir =
            std::env::temp_dir().join(format!("sp42-invalid-credentials-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let file = dir.join("config");
        assert_eq!(super::read_credential_file(&file)?, "");
        fs::write(&file, [0xff])?;
        let result = super::read_credential_file(&file);
        let fallback = dir.join("fallback");
        fs::write(&fallback, "WIKIMEDIA_ACCESS_TOKEN=other")?;
        let load = LocalOAuthConfig::load_from_candidates([file.clone(), fallback.clone()]);
        fs::remove_file(file)?;
        fs::remove_file(fallback)?;
        assert_eq!(
            load.expect_err("cannot switch identities").kind(),
            std::io::ErrorKind::InvalidData
        );
        fs::remove_dir(dir)?;
        assert_eq!(
            result.expect_err("invalid UTF-8").kind(),
            std::io::ErrorKind::InvalidData
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn new_and_existing_credential_files_are_private() -> std::io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let dir =
            std::env::temp_dir().join(format!("sp42-private-credentials-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let file = dir.join("config");
        super::write_credential_file(&file, "first")?;
        assert_eq!(fs::metadata(&file)?.permissions().mode() & 0o777, 0o600);
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644))?;
        super::write_credential_file(&file, "new")?;
        assert_eq!(fs::metadata(&file)?.permissions().mode() & 0o777, 0o600);
        assert_eq!(fs::read_to_string(&file)?, "new");
        fs::remove_file(file)?;
        fs::remove_dir(dir)
    }

    #[test]
    fn debug_exposes_presence_only() {
        let marker = "private-config-canary";
        let config = LocalOAuthConfig {
            source_path: Some(PathBuf::from(marker)),
            client_application_key: Some(marker.into()),
            client_application_secret: Some(marker.into()),
            access_token: Some(marker.into()),
        };
        let log = format!("{config:?}");
        assert!(log.contains("access_token_present: true"));
        assert!(!log.contains(marker));
    }

    #[test]
    fn parses_local_env_values() {
        let config = parse_local_env(
            r#"
            # local only
            WIKIMEDIA_CLIENT_APPLICATION_KEY=client-key
            WIKIMEDIA_CLIENT_APPLICATION_SECRET='client-secret'
            WIKIMEDIA_ACCESS_TOKEN="token-value"
            "#,
            Some(PathBuf::from("/tmp/.env.wikimedia.local")),
        );

        assert_eq!(
            config,
            LocalOAuthConfig {
                source_path: Some(PathBuf::from("/tmp/.env.wikimedia.local")),
                client_application_key: Some("client-key".to_string()),
                client_application_secret: Some("client-secret".to_string()),
                access_token: Some("token-value".to_string()),
            }
        );
    }

    #[test]
    fn reports_presence_status() {
        let config = LocalOAuthConfig {
            source_path: None,
            client_application_key: Some("client-key".to_string()),
            client_application_secret: None,
            access_token: Some("token-value".to_string()),
        };

        let status = config.status();

        assert!(status.client_id_present);
        assert!(!status.client_secret_present);
        assert!(status.access_token_present);
    }

    #[test]
    fn reports_source_information() {
        let config = LocalOAuthConfig {
            source_path: Some(PathBuf::from("/tmp/.env.wikimedia.local")),
            client_application_key: None,
            client_application_secret: None,
            access_token: None,
        };

        let report = config.source_report();

        assert_eq!(report.file_name, super::LOCAL_ENV_FILE_NAME);
        assert!(report.source_path.is_none());
        assert!(report.loaded_from_source);
    }

    #[test]
    fn load_from_candidates_reads_first_available_file() {
        let temp_dir =
            std::env::temp_dir().join(format!("sp42-local-env-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&temp_dir);
        let config_path = temp_dir.join(super::LOCAL_ENV_FILE_NAME);
        fs::write(
            &config_path,
            "WIKIMEDIA_ACCESS_TOKEN=token-from-file\nWIKIMEDIA_CLIENT_APPLICATION_KEY=client-key\n",
        )
        .expect("config file should write");

        let config = LocalOAuthConfig::load_from_candidates([config_path.clone()])
            .expect("load local credential fixture");

        assert_eq!(config.access_token(), Some("token-from-file"));
        assert_eq!(config.source_report().file_name, super::LOCAL_ENV_FILE_NAME);
        assert!(config.source_report().loaded_from_source);

        let _ = fs::remove_file(&config_path);
        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn load_from_candidates_falls_back_to_dot_env() {
        let temp_dir = std::env::temp_dir().join(format!(
            "sp42-local-env-fallback-test-{}",
            std::process::id()
        ));
        let _ = fs::create_dir_all(&temp_dir);
        let config_path = temp_dir.join(super::FALLBACK_ENV_FILE_NAME);
        fs::write(
            &config_path,
            "WIKIMEDIA_ACCESS_TOKEN=token-from-dot-env\nWIKIMEDIA_CLIENT_APPLICATION_KEY=client-key\n",
        )
        .expect("config file should write");

        let config = LocalOAuthConfig::load_from_candidates([
            temp_dir.join(super::LOCAL_ENV_FILE_NAME),
            config_path.clone(),
        ])
        .expect("load local credential fixture");

        assert_eq!(config.access_token(), Some("token-from-dot-env"));
        assert_eq!(
            config.source_report().file_name,
            super::FALLBACK_ENV_FILE_NAME
        );
        assert!(config.source_report().loaded_from_source);

        let _ = fs::remove_file(&config_path);
        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn source_report_uses_environment_label_without_leaking_path() {
        let config = LocalOAuthConfig {
            source_path: None,
            client_application_key: Some("client-key".to_string()),
            client_application_secret: None,
            access_token: Some("token-value".to_string()),
        };

        let report = config.source_report();

        assert_eq!(report.file_name, "environment");
        assert!(report.source_path.is_none());
        assert!(!report.loaded_from_source);
    }

    #[test]
    fn merge_env_updates_existing_preserves_others_and_appends_new() {
        let existing = "# local only\n\
            WIKIMEDIA_ACCESS_TOKEN=old-token\n\
            UNRELATED=keepme\n";
        let merged = super::merge_env(
            existing,
            &[
                (
                    "WIKIMEDIA_ACCESS_TOKEN".to_string(),
                    "new-token".to_string(),
                ),
                (
                    "WIKIMEDIA_CLIENT_APPLICATION_KEY".to_string(),
                    "ck".to_string(),
                ),
            ],
        );

        assert!(merged.contains("# local only"));
        assert!(merged.contains("UNRELATED=keepme"));
        assert!(merged.contains("WIKIMEDIA_ACCESS_TOKEN=new-token"));
        assert!(!merged.contains("old-token"));
        assert!(merged.contains("WIKIMEDIA_CLIENT_APPLICATION_KEY=ck"));
        // round-trips back through the parser
        let parsed = super::parse_local_env(&merged, None);
        assert_eq!(parsed.access_token(), Some("new-token"));
        assert_eq!(parsed.client_id(), Some("ck"));
    }

    #[test]
    fn write_local_credentials_rejects_unknown_keys() {
        let error = super::write_local_credentials(&[("EVIL_KEY".to_string(), "x".to_string())])
            .expect_err("unknown key should be rejected");
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    }

    #[test]
    fn load_prefers_process_environment_over_file_values() {
        let mut config = LocalOAuthConfig::load_from_candidates(Vec::<PathBuf>::new())
            .expect("load local credential fixture");
        config.apply_env_overrides_from_iter([
            (
                "WIKIMEDIA_ACCESS_TOKEN".to_string(),
                "env-token".to_string(),
            ),
            (
                "WIKIMEDIA_CLIENT_APPLICATION_KEY".to_string(),
                "env-key".to_string(),
            ),
        ]);

        assert_eq!(config.access_token(), Some("env-token"));
        assert_eq!(config.client_id(), Some("env-key"));
    }
}
