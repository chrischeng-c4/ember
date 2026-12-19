//! Binary entry point for the Ember Hub server.

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    ember_hub::server::run().await
}
