use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::CliError;

/// Persistent configuration stored at `~/.config/ember/config.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmberConfig {
    pub url: String,
    pub api_key: String,
}

/// Returns the default configuration file path (`~/.config/ember/config.json`).
pub fn default_config_path() -> Result<PathBuf, CliError> {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .ok_or_else(|| {
            CliError::Config("cannot determine home directory (HOME is not set)".into())
        })?;
    Ok(PathBuf::from(home)
        .join(".config")
        .join("ember")
        .join("config.json"))
}

/// Resolves the config path from an optional `--config` flag or the default location.
pub fn resolve_config_path(explicit: Option<&Path>) -> Result<PathBuf, CliError> {
    match explicit {
        Some(path) => Ok(path.to_path_buf()),
        None => default_config_path(),
    }
}

/// Loads configuration from `path`. Returns `Ok(None)` if the file does not exist.
pub fn load_config(path: &Path) -> Result<Option<EmberConfig>, CliError> {
    match fs::read_to_string(path) {
        Ok(raw) => {
            let cfg: EmberConfig = serde_json::from_str(&raw).map_err(|err| {
                CliError::Config(format!(
                    "failed to parse config file {}: {err}",
                    path.display()
                ))
            })?;
            Ok(Some(cfg))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(CliError::Io(err)),
    }
}

/// Saves configuration as pretty JSON and restricts permissions to `0600` on Unix.
pub fn save_config(path: &Path, config: &EmberConfig) -> Result<(), CliError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let normalized = EmberConfig {
        url: normalize_url(&config.url)?,
        api_key: config.api_key.trim().to_owned(),
    };
    if normalized.api_key.is_empty() {
        return Err(CliError::InvalidInput("api_key must not be empty".into()));
    }

    let json = serde_json::to_string_pretty(&normalized)?;
    fs::write(path, format!("{json}\n"))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }

    Ok(())
}

/// Resolves credentials by preferring CLI flags/env vars and falling back to the config file.
pub fn resolve_credentials(
    url_override: Option<&str>,
    api_key_override: Option<&str>,
    config_path: Option<&Path>,
) -> Result<EmberConfig, CliError> {
    let file_cfg = if url_override.is_none() || api_key_override.is_none() {
        let path = resolve_config_path(config_path)?;
        load_config(&path)?
    } else {
        None
    };

    let url = url_override
        .map(str::to_owned)
        .or_else(|| file_cfg.as_ref().map(|c| c.url.clone()))
        .ok_or_else(|| {
            CliError::Config(
                "missing Ember URL: pass --url, set EMBER_URL, or run `ember init --url <url> --api-key <key>`"
                    .into(),
            )
        })?;

    let api_key = api_key_override
        .map(str::to_owned)
        .or_else(|| file_cfg.as_ref().map(|c| c.api_key.clone()))
        .ok_or_else(|| {
            CliError::Config(
                "missing API key: pass --api-key, set EMBER_API_KEY, or run `ember init --url <url> --api-key <key>`"
                    .into(),
            )
        })?;

    let url = normalize_url(&url)?;
    let api_key = api_key.trim().to_owned();
    if api_key.is_empty() {
        return Err(CliError::Config("API key must not be empty".into()));
    }

    Ok(EmberConfig { url, api_key })
}

/// Trims whitespace and trailing slashes from a base URL.
pub fn normalize_url(raw: &str) -> Result<String, CliError> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(CliError::InvalidInput("URL must not be empty".into()));
    }
    if !trimmed.starts_with("http://") && !trimmed.starts_with("https://") {
        return Err(CliError::InvalidInput(format!(
            "URL must start with http:// or https://, got: {trimmed}"
        )));
    }
    Ok(trimmed.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_and_load_config_roundtrip() {
        let dir = std::env::temp_dir().join(format!("ember-cli-cfg-{}", uuid::Uuid::new_v4()));
        let path = dir.join("nested").join("config.json");

        let cfg = EmberConfig {
            url: "http://127.0.0.1:8080/".into(),
            api_key: "emb_12345678_0123456789abcdef0123456789abcdef".into(),
        };
        save_config(&path, &cfg).expect("save config");

        let loaded = load_config(&path).expect("load config").expect("some");
        assert_eq!(loaded.url, "http://127.0.0.1:8080");
        assert_eq!(loaded.api_key, cfg.api_key);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).expect("meta").permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_credentials_prefers_overrides_over_file() {
        let dir = std::env::temp_dir().join(format!("ember-cli-cred-{}", uuid::Uuid::new_v4()));
        let path = dir.join("config.json");
        save_config(
            &path,
            &EmberConfig {
                url: "https://file.local".into(),
                api_key: "emb_file".into(),
            },
        )
        .expect("save");

        let resolved =
            resolve_credentials(Some("https://flag.local/"), None, Some(&path)).expect("resolve");
        assert_eq!(resolved.url, "https://flag.local");
        assert_eq!(resolved.api_key, "emb_file");

        let _ = fs::remove_dir_all(&dir);
    }
}
