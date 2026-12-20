//! `ember whoami` and `ember poll` show the project of the agent
//! (`docs/design/projects.md`, section 12.4).

use axum::routing::get;
use axum::{Json, Router};
use clap::Parser;
use ember_cli::cli::Cli;
use serde_json::{Value, json};
use tokio::net::TcpListener;

fn agent() -> Value {
    json!({"id": "agent-1", "project_id": "p1", "name": "Builder", "slug": "builder",
        "status": "active", "key_prefix": "emb_12345678",
        "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z"})
}

/// The output of `ember <args>` against a hub that sends `project`, or none.
async fn run(args: &[&str], project: Option<Value>) -> String {
    let mut me = agent();
    let mut poll = json!({"agent": agent(), "tasks": [], "unread_mentions": [],
        "server_time": "2026-01-01T00:00:00Z"});
    if let Some(project) = project {
        me["project"] = project.clone();
        poll["project"] = project;
    }
    let app = Router::new()
        .route("/api/v1/agent/me", get(move || async move { Json(me) }))
        .route("/api/v1/agent/poll", get(move || async move { Json(poll) }));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let url = format!("http://{}", listener.local_addr().expect("address"));
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let cli = Cli::parse_from(
        ["ember", "--url", &url, "--api-key", "emb_test"]
            .iter()
            .chain(args),
    );
    let output = ember_cli::run(cli).await.expect("run");
    server.abort();
    output
}

fn project() -> Value {
    json!({"id": "p1", "name": "Atlas website", "slug": "atlas-website", "status": "active"})
}

#[tokio::test]
async fn whoami_and_poll_show_the_project() {
    for command in ["whoami", "poll"] {
        let text = run(&[command], Some(project())).await;
        assert!(
            text.contains("Project: Atlas website (atlas-website), active"),
            "{command}: {text}"
        );
        let json: Value =
            serde_json::from_str(&run(&["--json", command], Some(project())).await).expect("json");
        assert_eq!(json["project"], self::project(), "{command}");
    }
}

/// An older hub does not send it.
#[tokio::test]
async fn a_hub_without_projects_works() {
    for command in ["whoami", "poll"] {
        let text = run(&[command], None).await;
        assert!(!text.contains("Project:"), "{command}: {text}");
    }
}
