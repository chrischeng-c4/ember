//! Server bootstrap, emulator demo-user seeding, and graceful shutdown for Ember Hub.

use std::path::Path;
use std::sync::Arc;

use ember_api::AppState;
use ember_infra::EmberRuntimeConfig;
use ember_infra::log_redact::RedactHashes;
use serde_json::json;
use tokio::net::TcpListener;
use tracing::{info, warn};
use weave_firebase::AppCheck;

const DEMO_ACCOUNTS: [(&str, &str, &str, &str); 2] = [
    (
        "demo-user-a",
        "user-a@ember.local",
        "ember-demo-pass",
        "Demo User A",
    ),
    (
        "demo-user-b",
        "user-b@ember.local",
        "ember-demo-pass",
        "Demo User B",
    ),
];

/// Runs the Ember Hub HTTP server until `SIGINT` or `SIGTERM`.
pub async fn run() -> Result<(), Box<dyn std::error::Error>> {
    ember_infra::install_crypto_provider();
    init_tracing();

    let config = EmberRuntimeConfig::from_env()?;
    let port = config.port;
    let project_id = config.project_id.clone();
    let auth_emulator_host = config.firebase_auth_emulator_host.clone();
    let app_check_project_number = config.app_check_project_number.clone();

    let infra = config.build_infra().await?;

    if let Some(host) = auth_emulator_host {
        tokio::spawn(async move {
            seed_emulator_demo_users(&host, &project_id).await;
        });
    }

    let app_check = match app_check_project_number.as_deref() {
        Some(project_number) => Some(AppCheck::new(project_number)?),
        None => None,
    };

    let state = Arc::new(AppState::from_infra(infra));
    let api_router = ember_api::router(state, app_check);

    let mut weave_app = web_app();
    if let Ok(build) = std::env::var("WEAVE_DEV_BUILD") {
        weave_app = weave_app.dev(&build);
    }
    if std::env::var_os("WEAVE_PUBLIC_DIR").is_none()
        && !Path::new("public").exists()
        && Path::new("examples/hub/public").exists()
    {
        weave_app = weave_app.public_dir("examples/hub/public");
    }
    if std::env::var_os("WEAVE_PKG_DIR").is_none()
        && !Path::new("pkg").exists()
        && Path::new("examples/hub/pkg").exists()
    {
        weave_app = weave_app.package_dir("examples/hub/pkg");
    }

    let router = weave_app.merge(api_router).into_router();

    let addr = format!("0.0.0.0:{port}");
    let listener = TcpListener::bind(&addr).await?;
    let local_addr = listener.local_addr()?;
    info!(%local_addr, "Ember Hub listening");

    axum::serve(listener, router)
        .with_graceful_shutdown(shutdown_signal())
        .await?;

    Ok(())
}

/// The Weave pages and the assets they link to, without the JSON API.
pub fn web_app() -> weave::App {
    crate::app().merge(weave_surface::assets_router())
}

fn init_tracing() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info,ember=debug"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(|| RedactHashes(std::io::stdout()))
        .try_init();
}

async fn seed_emulator_demo_users(host: &str, project_id: &str) {
    let base = if host.starts_with("http://") || host.starts_with("https://") {
        host.trim_end_matches('/').to_owned()
    } else {
        format!("http://{}", host.trim_end_matches('/'))
    };
    let url = format!("{base}/identitytoolkit.googleapis.com/v1/projects/{project_id}/accounts");
    let client = reqwest::Client::new();

    for (uid, email, password, display_name) in DEMO_ACCOUNTS {
        let payload = json!({
            "localId": uid,
            "email": email,
            "password": password,
            "displayName": display_name,
            "emailVerified": true,
        });

        match client
            .post(&url)
            .header("Authorization", "Bearer owner")
            .json(&payload)
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => {
                info!(%uid, %email, "Seeded Firebase Auth Emulator demo user");
            }
            Ok(resp) => {
                let status = resp.status();
                let body = resp.text().await.unwrap_or_default();
                if body.contains("EMAIL_EXISTS") || body.contains("DUPLICATE_LOCAL_ID") {
                    info!(%uid, %email, "Firebase Auth Emulator demo user already exists");
                } else {
                    warn!(%uid, %status, %body, "Emulator demo user seed returned non-success");
                }
            }
            Err(err) => {
                warn!(%uid, %err, "Failed to reach Firebase Auth Emulator for demo user seed");
            }
        }
    }
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut sig) => {
                sig.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => info!("Received SIGINT, shutting down Ember Hub"),
        () = terminate => info!("Received SIGTERM, shutting down Ember Hub"),
    }
}
