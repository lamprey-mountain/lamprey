use clap::Parser;
use figment::{
    Figment,
    providers::{Env, Format, Toml},
};
use kerosene::cli::Args;
use kerosene_core::{
    config::Config,
    error::{InternalError, ServerResult},
};
use kerosene_rest::{Routes, ratelimit};
use tracing::info;

#[cfg(target_os = "linux")]
#[global_allocator]
static ALLOC: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

#[tokio::main]
async fn main() -> ServerResult<()> {
    let args = Args::parse();

    let config: Config = Figment::new()
        .merge(Toml::file(args.config))
        .merge(Env::raw())
        .extract()
        .map_err(InternalError::new)?;

    kerosene_core::observability::init(&config);

    info!("booting up with config: {:#?}", config);

    // TODO: set up crypto
    // rustls::crypto::ring::default_provider()
    //     .install_default()
    //     .expect("Failed to install rustls crypto provider");

    // TODO: copy crate-backend/src/serve/mod.rs
    let globals = todo!();

    ratelimit::init(&config.ratelimit);
    ratelimit::spawn_gc();

    let router: axum::Router = Routes::new_api()
        .with_ratelimiting()
        .into_axum()
        // #[cfg(feature = "frontend")]
        // .layer(frontend) // or .nest? or .fallback?
        // .layer(one)
        // .layer(two)
        // .layer(three)
        .with_state(globals);
    // axum::serve(listener, router)

    // let server = Server::init_from_config(config).await?;
    // server.serve().await?;

    Ok(())
}
