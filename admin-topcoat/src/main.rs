mod app;
mod awg;
mod server;
mod ssh;
mod wizard;

#[tokio::main]
async fn main() -> std::io::Result<()> {
    app::enforce_loopback_bind()
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::PermissionDenied, e))?;
    // Slice hooks: every slice module (`awg`, later `server`/`wizard`) declares
    // its handlers with explicit absolute paths; `.discover()` in
    // `app::router()` collects them — slices only add their `mod` line above.
    // Never also call a slice's `routes()` builder here as well: that would
    // register the same handlers twice.
    let router = app::router()?;
    // Binds 127.0.0.1:3000 by default, HOST/PORT override (see enforce_loopback_bind).
    topcoat::start(router).await
}
