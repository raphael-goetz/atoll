//! Standalone entry point for the Java Edition server.

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    atoll_ops::instances::install_panic_hook();
    atoll_server::run().await
}
