//! Standalone entry point for the Java Edition server.

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    atoll_server::run().await
}
