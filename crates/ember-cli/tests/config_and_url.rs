//! 設定檔寫入方式、hub 網址檢查、重新導向與輸出內容。

#[path = "support/run.rs"]
mod run;

use std::fs;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};

use run::output_within_limit;

use axum::Router;
use axum::extract::Request;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use clap::Parser;
use ember_cli::cli::Cli;
use ember_cli::client::EmberClient;
use ember_cli::config::{
    EmberConfig, load_config, normalize_url, resolve_credentials, save_config,
};
use tokio::net::TcpListener;

const KEY: &str = "emb_12345678_0123456789abcdef0123456789abcdef";

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("ember-cli-sec-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&path).expect("temp dir");
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn config(url: &str) -> EmberConfig {
    EmberConfig {
        url: url.into(),
        api_key: KEY.into(),
    }
}

// --- save_config ---

#[cfg(unix)]
mod files {
    use super::*;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    use std::path::Path;

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).expect("metadata").permissions().mode() & 0o777
    }

    fn set_mode(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("chmod");
    }

    fn entries(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .expect("read dir")
            .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn replaces_the_file_and_never_writes_into_the_old_one() {
        let tmp = TempDir::new();
        let path = tmp.0.join("config.json");
        fs::write(&path, "old").expect("seed");
        set_mode(&path, 0o644);
        let other_name = tmp.0.join("hardlink");
        fs::hard_link(&path, &other_name).expect("hard link");
        let old_ino = fs::metadata(&path).expect("meta").ino();

        save_config(&path, &config("https://hub.example.com")).expect("save");

        assert_eq!(fs::read_to_string(&other_name).expect("old"), "old");
        assert_ne!(fs::metadata(&path).expect("meta").ino(), old_ino);
        assert_eq!(mode(&path), 0o600);
        assert_eq!(entries(&tmp.0), ["config.json", "hardlink"]);
    }

    #[test]
    fn new_directories_are_private_and_existing_ones_are_unchanged() {
        let tmp = TempDir::new();
        set_mode(&tmp.0, 0o755);
        let path = tmp.0.join("a").join("b").join("config.json");

        save_config(&path, &config("https://hub.example.com")).expect("save");

        assert_eq!(mode(&tmp.0), 0o755);
        assert_eq!(mode(&tmp.0.join("a")), 0o700);
        assert_eq!(mode(&tmp.0.join("a").join("b")), 0o700);
        assert_eq!(mode(&path), 0o600);
    }

    #[test]
    fn a_symlink_is_replaced_and_its_target_is_left_alone() {
        let tmp = TempDir::new();
        let target = tmp.0.join("target");
        fs::write(&target, "untouched").expect("seed");
        set_mode(&target, 0o644);
        let path = tmp.0.join("config.json");
        symlink(&target, &path).expect("symlink");

        save_config(&path, &config("https://hub.example.com")).expect("save");

        assert_eq!(fs::read_to_string(&target).expect("target"), "untouched");
        assert_eq!(mode(&target), 0o644);
        assert!(
            fs::symlink_metadata(&path)
                .expect("meta")
                .file_type()
                .is_file()
        );
        assert_eq!(mode(&path), 0o600);
    }

    #[test]
    fn a_failed_replace_removes_the_temporary_file() {
        let tmp = TempDir::new();
        let path = tmp.0.join("config.json");
        fs::create_dir(&path).expect("a directory blocks the rename");
        fs::write(path.join("keep"), "keep").expect("seed");

        save_config(&path, &config("https://hub.example.com")).expect_err("must fail");

        assert_eq!(entries(&tmp.0), ["config.json"]);
        assert_eq!(entries(&path), ["keep"]);
    }

    #[test]
    fn the_original_is_unchanged_when_no_temporary_file_can_be_made() {
        let tmp = TempDir::new();
        let path = tmp.0.join("config.json");
        fs::write(&path, "old").expect("seed");
        set_mode(&tmp.0, 0o500);

        let result = save_config(&path, &config("https://hub.example.com"));
        set_mode(&tmp.0, 0o700);

        result.expect_err("must fail");
        assert_eq!(fs::read_to_string(&path).expect("read"), "old");
        assert_eq!(entries(&tmp.0), ["config.json"]);
    }
}

// --- URL check ---

#[test]
fn http_is_accepted_for_loopback_only() {
    for url in [
        "http://127.0.0.1",
        "http://127.0.0.1:3000/",
        "http://127.255.255.254:8080",
        "http://[::1]:3000",
        "http://localhost:3000",
        "HTTP://LocalHost:3000",
        "https://hub.example.com",
        "HTTPS://Hub.Example.com:8443/base/",
    ] {
        normalize_url(url).unwrap_or_else(|e| panic!("{url} must be accepted: {e}"));
    }
}

#[test]
fn other_urls_are_rejected() {
    for url in [
        "http://hub.example.com",
        "HTTP://hub.example.com:443",
        "http://127.0.0.1.evil.example",
        "http://localhost.evil.example",
        "http://localhost@evil.example",
        "http://127.0.0.1:3000@evil.example",
        "http://evil.example\\@localhost",
        "http://10.0.0.1:3000",
        "http://0.0.0.0:3000",
        "http://[::ffff:127.0.0.1]:3000",
        "http://[2001:db8::1]",
        "https://user:secret@hub.example.com",
        "https://hub.example.com/?x=1",
        "https://hub.example.com/#x",
        "ftp://localhost",
        "localhost:3000",
        "https://",
        "",
    ] {
        assert!(normalize_url(url).is_err(), "{url:?} must be rejected");
    }
}

#[test]
fn the_message_says_what_to_do_and_does_not_repeat_the_input() {
    let message = normalize_url("http://hub.example.com")
        .expect_err("reject")
        .to_string();
    assert!(message.contains("https://"), "{message}");
    assert!(message.contains("localhost"), "{message}");

    for url in [
        KEY.to_owned(),
        format!("http://{KEY}"),
        format!("http://{KEY}@evil.example"),
        format!("ftp://{KEY}"),
        format!("https://[{KEY}"),
    ] {
        let message = normalize_url(&url).expect_err("reject").to_string();
        assert!(!message.contains(KEY), "{message}");
    }
}

#[test]
fn an_existing_config_file_and_an_override_are_both_checked() {
    let tmp = TempDir::new();
    let path = tmp.0.join("config.json");
    let raw = format!(r#"{{"url":"http://hub.example.com","api_key":"{KEY}"}}"#);
    fs::write(&path, raw).expect("old config");

    let err = resolve_credentials(None, None, Some(&path)).expect_err("file URL");
    assert!(err.to_string().contains("https://"), "{err}");
    resolve_credentials(Some("http://hub.example.com"), Some(KEY), Some(&path))
        .expect_err("override URL");
    resolve_credentials(Some("https://hub.example.com"), None, Some(&path))
        .expect("override replaces the file URL");
}

#[test]
fn the_environment_url_is_checked() {
    let tmp = TempDir::new();
    let output = output_within_limit(
        Command::new(env!("CARGO_BIN_EXE_ember"))
            .arg("whoami")
            .arg("--config")
            .arg(tmp.0.join("config.json"))
            .env("EMBER_URL", "http://hub.example.invalid")
            .env("EMBER_API_KEY", KEY),
    );

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("https://"), "{stderr}");
    assert!(!stderr.contains(KEY), "{stderr}");
}

// --- redirects ---

type Seen = Arc<Mutex<Vec<(String, Option<String>)>>>;

/// Starts a server that records (path, Authorization) and answers with `reply`.
async fn serve<F>(reply: F) -> (SocketAddr, Seen)
where
    F: Fn(&str, Option<&str>) -> Response + Clone + Send + Sync + 'static,
{
    let seen = Seen::default();
    let record = seen.clone();
    let app = Router::new().fallback(move |req: Request| {
        let record = record.clone();
        let reply = reply.clone();
        async move {
            let path = req.uri().path().to_owned();
            let auth = req
                .headers()
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            record.lock().unwrap().push((path.clone(), auth.clone()));
            reply(&path, auth.as_deref())
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve");
    });
    (addr, seen)
}

fn redirect_to(location: String) -> Response {
    (
        StatusCode::TEMPORARY_REDIRECT,
        [(header::LOCATION, location)],
    )
        .into_response()
}

#[tokio::test]
async fn a_redirect_to_another_origin_is_not_followed() {
    // "localhost" is another host; the second server is also another port.
    let (other, other_seen) = serve(|path, _| {
        if path == "/again" {
            StatusCode::OK.into_response()
        } else {
            redirect_to("/again".into())
        }
    })
    .await;

    for target in [
        format!("http://{other}/first"),
        format!("http://localhost:{}/first", other.port()),
    ] {
        let (hub, _) = serve(move |_, _| redirect_to(target.clone())).await;
        let client = EmberClient::new(format!("http://{hub}"), KEY).expect("client");
        let err = client.whoami().await.expect_err("redirect is an error");
        let message = err.to_string();
        assert!(message.contains("307"), "{message}");
        assert!(message.contains("redirect"), "{message}");
        assert!(!message.contains(KEY), "{message}");
    }

    let seen = other_seen.lock().unwrap();
    assert!(seen.is_empty(), "the other origin was contacted: {seen:?}");
}

#[tokio::test]
async fn a_redirect_on_the_same_origin_is_followed_with_the_key() {
    let (hub, seen) = serve(|path, _| {
        if path == "/moved" {
            StatusCode::OK.into_response()
        } else {
            redirect_to("/moved".into())
        }
    })
    .await;
    let client = EmberClient::new(format!("http://{hub}"), KEY).expect("client");

    let bytes = client.download_artifact("art-1").await.expect("download");

    assert!(bytes.is_empty());
    let seen = seen.lock().unwrap();
    assert_eq!(
        seen[1],
        ("/moved".to_owned(), Some(format!("Bearer {KEY}")))
    );
}

#[tokio::test]
async fn loopback_requests_do_not_go_through_a_proxy() {
    let (proxy, proxy_seen) = serve(|_, _| StatusCode::BAD_GATEWAY.into_response()).await;
    let (hub, hub_seen) = serve(|_, _| StatusCode::NOT_FOUND.into_response()).await;
    let tmp = TempDir::new();
    let config_path = tmp.0.join("config.json");

    tokio::task::spawn_blocking(move || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ember"));
        command
            .arg("whoami")
            .arg("--config")
            .arg(config_path)
            .env("EMBER_URL", format!("http://{hub}"))
            .env("EMBER_API_KEY", KEY)
            .env_remove("NO_PROXY")
            .env_remove("no_proxy")
            .env_remove("REQUEST_METHOD");
        for name in ["HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"] {
            command.env(name, format!("http://{proxy}"));
        }
        output_within_limit(&mut command)
    })
    .await
    .expect("join");

    assert!(proxy_seen.lock().unwrap().is_empty(), "sent to the proxy");
    assert_eq!(hub_seen.lock().unwrap().len(), 1);
}

// --- output ---

#[tokio::test]
async fn a_server_that_echoes_the_key_does_not_put_it_in_the_message() {
    let (hub, _) = serve(|_, auth| {
        let auth = auth.unwrap_or_default().to_owned();
        (StatusCode::BAD_REQUEST, format!("bad header: {auth}")).into_response()
    })
    .await;
    let (hub_json, _) = serve(|_, auth| {
        let auth = auth.unwrap_or_default();
        let body = format!(r#"{{"code":"{auth}","message":"{auth}"}}"#);
        (StatusCode::BAD_REQUEST, body).into_response()
    })
    .await;

    for addr in [hub, hub_json] {
        let client = EmberClient::new(format!("http://{addr}"), KEY).expect("client");
        let message = client.whoami().await.expect_err("error").to_string();
        assert!(!message.contains(KEY), "{message}");
    }
}

#[test]
fn a_broken_config_file_is_not_quoted_in_the_message() {
    let tmp = TempDir::new();
    let path = tmp.0.join("config.json");
    fs::write(&path, format!("\"{KEY}\"")).expect("seed");

    let message = load_config(&path).expect_err("parse").to_string();

    assert!(!message.contains(KEY), "{message}");
}

#[test]
fn help_does_not_print_the_key_from_the_environment() {
    for args in [&["--help"][..], &["whoami", "--help"]] {
        let output = output_within_limit(
            Command::new(env!("CARGO_BIN_EXE_ember"))
                .args(args)
                .env("EMBER_API_KEY", KEY),
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("EMBER_API_KEY"), "{stdout}");
        assert!(!stdout.contains(KEY), "the help text shows the key");
    }
}

#[tokio::test]
async fn init_rejects_a_remote_http_url_and_writes_nothing() {
    let tmp = TempDir::new();
    let path = tmp.0.join("config.json");
    let path_arg = path.to_string_lossy().into_owned();
    let cli = Cli::try_parse_from([
        "ember",
        "init",
        "--config",
        &path_arg,
        "--url",
        "http://hub.example.com",
        "--api-key",
        KEY,
    ])
    .expect("parse");

    ember_cli::run(cli).await.expect_err("reject");

    assert!(!path.exists());
}
