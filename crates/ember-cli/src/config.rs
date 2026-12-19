use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use reqwest::Url;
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
                // The serde message can quote file content, so report the position only.
                CliError::Config(format!(
                    "failed to parse config file {} at line {}, column {}",
                    path.display(),
                    err.line(),
                    err.column()
                ))
            })?;
            Ok(Some(cfg))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(CliError::Io(err)),
    }
}

/// Saves configuration as pretty JSON.
///
/// The file is replaced atomically by a new file that only the owner can read and write
/// (`0600` on Unix). A symlink at `path` is replaced too: its target is not changed.
/// Directories that this function creates get `0700`; existing ones are not changed.
pub fn save_config(path: &Path, config: &EmberConfig) -> Result<(), CliError> {
    let normalized = EmberConfig {
        url: normalize_url(&config.url)?,
        api_key: config.api_key.trim().to_owned(),
    };
    if normalized.api_key.is_empty() {
        return Err(CliError::InvalidInput("api_key must not be empty".into()));
    }
    let json = serde_json::to_string_pretty(&normalized)?;

    let file_name = path
        .file_name()
        .ok_or_else(|| CliError::InvalidInput("config path must name a file".into()))?;
    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    create_private_dirs(parent)?;

    let mut temp_name = std::ffi::OsString::from(".");
    temp_name.push(file_name);
    temp_name.push(format!(".{}.tmp", uuid::Uuid::new_v4().simple()));
    let temp = parent.join(temp_name);

    let file = create_private_file(&temp)?;
    let result = write_all_and_sync(file, format!("{json}\n").as_bytes())
        .and_then(|()| fs::rename(&temp, path));
    if result.is_err() {
        // Best effort: the write error is the one to report.
        let _ = fs::remove_file(&temp);
    }
    Ok(result?)
}

fn create_private_dirs(dir: &Path) -> std::io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)
}

/// Creates a new file. It fails if anything, a symlink included, already has this name.
fn create_private_file(path: &Path) -> std::io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

fn write_all_and_sync(mut file: fs::File, bytes: &[u8]) -> std::io::Result<()> {
    // The umask can remove bits from the mode at creation; set the exact mode.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(bytes)?;
    file.sync_all()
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

/// Checks a hub base URL and returns it in canonical form without trailing slashes.
///
/// `https` is accepted for every host, `http` for loopback hosts only. User info, a query
/// and a fragment are rejected. The error messages never repeat the input, because a
/// wrong value can be a secret.
pub fn normalize_url(raw: &str) -> Result<String, CliError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CliError::InvalidInput("URL must not be empty".into()));
    }
    let url = Url::parse(trimmed).map_err(|err| {
        CliError::InvalidInput(format!(
            "invalid URL ({err}): use https://<host>, or http:// for this machine only"
        ))
    })?;
    match url.scheme() {
        "https" => {}
        "http" if is_loopback(&url) => {}
        "http" => {
            return Err(CliError::InvalidInput(
                "http:// is allowed only for localhost, 127.0.0.0/8 and [::1]; \
                 use https:// for other hosts"
                    .into(),
            ));
        }
        _ => {
            return Err(CliError::InvalidInput(
                "URL must start with http:// or https://".into(),
            ));
        }
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(CliError::InvalidInput(
            "URL must not contain a user name or password".into(),
        ));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(CliError::InvalidInput(
            "URL must not contain a query or a fragment".into(),
        ));
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

/// Whether the host of `url` is this machine: `localhost` or a loopback IP address.
pub(crate) fn is_loopback(url: &Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    let address = host.trim_start_matches('[').trim_end_matches(']');
    host == "localhost"
        || address
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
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
