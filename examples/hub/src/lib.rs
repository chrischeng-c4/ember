//! Ember Hub Weave SSR + WASM Islands application.

#[cfg(feature = "ssr")]
pub mod command;
#[cfg(feature = "ssr")]
pub mod server;

weave::app!();
