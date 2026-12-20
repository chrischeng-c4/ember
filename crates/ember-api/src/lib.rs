//! HTTP API routes, extractors, and handlers for Ember Hub.

pub mod auth;
mod enrollment;
pub mod error;
pub mod handlers_agent;
pub mod handlers_human;
pub mod handlers_shared;
mod input;
mod presence;
mod projects;
pub mod router;
pub mod state;

pub use error::ApiError;
pub use router::router;
pub use state::AppState;
