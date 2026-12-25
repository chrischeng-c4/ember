use std::sync::Arc;

use axum::extract::DefaultBodyLimit;
use axum::middleware::from_fn;
use axum::routing::{delete, get, patch, post};
use axum::{Json, Router};
use serde_json::{Value, json};
use weave_firebase::AppCheck;

use crate::detach::detached;
use crate::enrollment;
use crate::handlers_agent;
use crate::handlers_human;
use crate::handlers_shared;
use crate::projects;
use crate::state::AppState;

const MAX_ARTIFACT_BODY_BYTES: usize = 25 * 1024 * 1024;
/// The requests of machines that need no sign-in (agent enrollment, 3.3).
const MAX_MACHINE_BODY_BYTES: usize = 4 * 1024;

async fn healthz() -> Json<Value> {
    Json(json!({ "status": "ok" }))
}

/// Builds the full Ember HTTP API router mounted at `/healthz`, `/api/v1/*`, and `/api/*`.
pub fn router(state: Arc<AppState>, app_check: Option<AppCheck>) -> Router {
    let public_routes = Router::new()
        .route("/config", get(handlers_human::get_config))
        .with_state(Arc::clone(&state));

    let human_routes = Router::new()
        .route("/me", get(handlers_human::get_me))
        .route(
            "/projects",
            get(projects::list_projects).post(projects::create_project),
        )
        .route(
            "/projects/{id}",
            get(projects::get_project).patch(projects::rename_project),
        )
        .route("/projects/{id}/archive", post(projects::archive_project))
        .route(
            "/projects/{id}/unarchive",
            post(projects::unarchive_project),
        )
        .route(
            "/agents",
            get(handlers_human::list_agents).post(handlers_human::create_agent),
        )
        .route(
            "/agents/{id}/rotate-key",
            post(handlers_human::rotate_agent_key),
        )
        .route("/agents/{id}/revoke", post(handlers_human::revoke_agent))
        .route(
            "/threads",
            get(handlers_human::list_threads).post(handlers_human::create_thread),
        )
        .route(
            "/threads/{id}",
            get(handlers_human::get_thread).patch(handlers_human::update_thread),
        )
        .route("/threads/{id}/read", post(handlers_human::mark_thread_read))
        .route(
            "/threads/{id}/messages",
            get(handlers_human::list_messages).post(handlers_human::post_human_message),
        )
        .route(
            "/tasks",
            get(handlers_human::list_tasks).post(handlers_human::create_task),
        )
        .route("/tasks/{id}", get(handlers_human::get_task))
        .route("/tasks/{id}/decide", post(handlers_human::decide_task))
        .route("/tasks/{id}/approve", post(handlers_human::approve_task))
        .route("/tasks/{id}/reject", post(handlers_human::reject_task))
        .route("/tasks/{id}/cancel", post(handlers_human::cancel_task))
        .route("/devices", post(handlers_human::register_device))
        .route("/devices/{id}", delete(handlers_human::delete_device))
        .route("/machine-requests/lookup", post(enrollment::lookup_request))
        .route("/machine-requests/decide", post(enrollment::decide_request))
        .route("/machines", get(enrollment::list_machines))
        .route("/machines/{id}", patch(enrollment::change_machine))
        .route("/machines/{id}/events", get(enrollment::machine_events))
        .with_state(Arc::clone(&state));

    let human_routes = match app_check {
        Some(ac) => ac.protect(human_routes),
        None => human_routes,
    };

    // A CLI has no App Check token, so these are not behind it.
    let machine_routes = Router::new()
        .route("/machine-requests", post(enrollment::create_request))
        .route("/machine-requests/status", post(enrollment::request_status))
        .route("/machine", get(enrollment::get_own_machine))
        .route("/machine/agents", post(enrollment::register_agent))
        .layer(DefaultBodyLimit::max(MAX_MACHINE_BODY_BYTES))
        .with_state(Arc::clone(&state));

    let artifact_upload_route = Router::new()
        .route("/artifacts", post(handlers_shared::upload_artifact))
        .layer(DefaultBodyLimit::max(MAX_ARTIFACT_BODY_BYTES))
        .with_state(Arc::clone(&state));

    let dual_routes = Router::new()
        .route(
            "/memories",
            get(handlers_shared::list_memories).post(handlers_shared::put_memory),
        )
        .route("/memories/{id}", delete(handlers_shared::delete_memory))
        .route("/artifacts/{id}", get(handlers_shared::download_artifact))
        .with_state(Arc::clone(&state))
        .merge(artifact_upload_route);

    let agent_routes = Router::new()
        .route("/agent/me", get(handlers_agent::agent_me))
        .route("/agents/me", get(handlers_agent::agent_me))
        .route("/agent/poll", get(handlers_agent::agent_poll))
        .route("/agents/me/poll", get(handlers_agent::agent_poll))
        .route("/agent/tasks/{id}/claim", post(handlers_agent::claim_task))
        .route("/tasks/{id}/claim", post(handlers_agent::claim_task))
        .route(
            "/agent/tasks/{id}/checkpoint",
            post(handlers_agent::checkpoint_task),
        )
        .route(
            "/tasks/{id}/checkpoint",
            post(handlers_agent::checkpoint_task),
        )
        .route(
            "/agent/tasks/{id}/ask-approval",
            post(handlers_agent::ask_approval),
        )
        .route(
            "/tasks/{id}/ask-approval",
            post(handlers_agent::ask_approval),
        )
        .route(
            "/agent/tasks/{id}/complete",
            post(handlers_agent::complete_task),
        )
        .route("/tasks/{id}/complete", post(handlers_agent::complete_task))
        .route("/agent/tasks/{id}/fail", post(handlers_agent::fail_task))
        .route("/tasks/{id}/fail", post(handlers_agent::fail_task))
        .route(
            "/agent/threads/{id}/messages",
            post(handlers_agent::post_agent_message),
        )
        .with_state(state);

    let v1 = public_routes
        .merge(machine_routes)
        .merge(human_routes)
        .merge(dual_routes)
        .merge(agent_routes);

    Router::new()
        .route("/healthz", get(healthz))
        .nest("/api/v1", v1.clone())
        .nest("/api", v1)
        .layer(from_fn(detached))
}
