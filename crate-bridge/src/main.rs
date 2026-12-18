use anyhow::{Result, anyhow};
use figment::{
    Figment,
    providers::{Env, Format, Toml},
};
use lamprey_bridge::{
    actor::bridge::BridgeActor,
    bridge_old::BridgeHandle,
    config::{Config, ConfigPlatform},
    database::SqliteDatabase,
    platform::{discord, lamprey},
};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use std::{str::FromStr, sync::Arc};
use tokio::task::{JoinHandle, JoinSet};
use tracing::{Instrument, error, info, warn};

#[tokio::main]
async fn main() -> Result<()> {
    let _ = dotenvy::dotenv();

    rustls::crypto::ring::default_provider()
        .install_default()
        .expect("Failed to install rustls crypto provider");

    let config: Config = Figment::new()
        .merge(Toml::file("config.toml"))
        .merge(Env::raw().only(&["RUST_LOG"]))
        .extract()?;

    let telemetry = kerosene_core::observability::init_standalone(
        &config.rust_log,
        config.otel.as_ref(),
        config.otel_trace_endpoint.as_deref(),
        "lamprey-bridge",
    )?;
    let result = tokio::select! {
        result = run(config) => result,
        result = shutdown_signal() => result,
    };
    info!("shutting down bridge");
    tokio::task::spawn_blocking(move || telemetry.shutdown()).await?;
    result
}

async fn shutdown_signal() -> Result<()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate())?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => result?,
            _ = term.recv() => (),
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await?;
    Ok(())
}

async fn run(config: Config) -> Result<()> {
    let db = async {
        let options = SqliteConnectOptions::from_str(&config.database_url)?.create_if_missing(true);
        let pool = SqlitePoolOptions::new().connect_with(options).await?;
        sqlx::migrate!("./migrations").run(&pool).await?;
        Ok::<_, anyhow::Error>(SqliteDatabase::new(pool))
    }
    .instrument(tracing::info_span!("bridge.database.init"))
    .await?;

    // create bridge actor
    let db = Arc::new(db);
    let (bridge_cmd_tx, bridge_cmd_rx) = tokio::sync::mpsc::channel(1024);
    let bridge = BridgeHandle::new(db.clone(), bridge_cmd_tx);

    let bridge_actor = BridgeActor::new(bridge_cmd_rx, bridge.events.clone(), db, bridge.clone());
    tokio::spawn(bridge_actor.run());

    // spawn connections to platforms
    let mut readys = vec![];
    let mut inits = vec![];
    let mut tasks = vec![];

    for (_name, s) in &config.platform {
        let p = match s {
            ConfigPlatform::Lamprey(c) => lamprey::spawn(bridge.clone(), c.clone()),
            ConfigPlatform::Discord(c) => discord::spawn(bridge.clone(), config.clone(), c.clone()),
        };

        readys.push((p.name, p.ready));
        inits.push((p.name, p.init));
        tasks.push((p.name, Some(p.task)));
    }

    for (idx, (name, ready)) in readys.into_iter().enumerate() {
        if ready.await.is_err() {
            let task = tasks[idx].1.take().expect("task present");
            return Err(platform_exit_error(name, "becoming ready", task).await);
        }
    }

    // load persisted realms and portals once and hand
    // them directly to each platform so startup cannot overflow bridge.events
    let init = bridge.load_initial_state().await?;
    info!(
        realms = init.realms.len(),
        portals = init.portals.len(),
        "loaded persisted realms and portals"
    );

    for (idx, (name, init_tx)) in inits.into_iter().enumerate() {
        if init_tx.send(init.clone()).is_err() {
            let task = tasks[idx].1.take().expect("task present");
            return Err(platform_exit_error(name, "receiving initial state", task).await);
        }
    }

    opentelemetry::global::meter("lamprey-bridge")
        .u64_counter("bridge.starts")
        .with_description("Completed bridge initializations")
        .build()
        .add(1, &[]);
    info!(platforms = tasks.len(), "bridge initialized");

    // supervise everything
    let mut taskset = JoinSet::new();
    for (name, task) in tasks {
        let task = task.expect("task present");
        taskset.spawn(async move {
            let result = task.await;
            (name, result)
        });
    }

    while let Some(result) = taskset.join_next().await {
        let (name, res) = result?;
        match res {
            Ok(Ok(())) => warn!(name, "platform exited cleanly"),
            Ok(Err(err)) => error!(name, %err, "platform failed"),
            Err(err) => error!(name, ?err, "platform crashed"),
            // TODO: restart logic here
        }
    }

    // TODO: proper shutdown handling
    futures::future::pending::<()>().await;

    Ok(())
}

async fn platform_exit_error(
    name: &str,
    stage: &str,
    task: JoinHandle<Result<()>>,
) -> anyhow::Error {
    match task.await {
        Ok(Err(err)) => err.context(format!("platform {name} failed before {stage}")),
        Ok(Ok(())) => anyhow!("platform {name} exited cleanly before {stage}"),
        Err(err) => anyhow!("platform {name} panicked before {stage}: {err}"),
    }
}
