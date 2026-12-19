use anyhow::Result;
use figment::{
    Figment,
    providers::{Env, Format, Toml},
};
use lamprey_bridge::{
    actor::bridge::BridgeActor,
    bridge_old::{BridgeEvent, BridgeHandle},
    config::{Config, ConfigPlatform},
    database::SqliteDatabase,
    platform::{discord, lamprey},
};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use std::{str::FromStr, sync::Arc};
use tokio::task::JoinSet;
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
    let mut tasks = vec![];

    for (_name, s) in &config.platform {
        let p = match s {
            ConfigPlatform::Lamprey(c) => lamprey::spawn(bridge.clone(), c.clone()),
            ConfigPlatform::Discord(c) => discord::spawn(bridge.clone(), config.clone(), c.clone()),
        };

        readys.push(p.ready);
        tasks.push((p.name, p.task));
    }

    for ready in readys {
        ready.await?;
    }

    // init realms and portals
    let realms = bridge.db.realm_list().await?;
    let portals = bridge.db.portal_list().await?;

    for realm in realms {
        let realm_id = realm.id;
        let handle = bridge.create_realm_handle(realm.id);
        let event = BridgeEvent::RealmInit(realm, handle);
        bridge
            .events
            .send(Arc::new(event))
            .expect("TODO: better error handling");
        info!(%realm_id, "initialized realm actor");
    }

    for portal in portals {
        let portal_id = portal.id;
        let handle = bridge.create_portal_handle(portal.id);
        let event = BridgeEvent::PortalInit(portal, handle);
        bridge
            .events
            .send(Arc::new(event))
            .expect("TODO: better error handling");
        info!(%portal_id, "initialized portal actor");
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
        taskset.spawn(async move {
            let result = task.await;
            (name, result)
        });
    }

    while let Some(result) = taskset.join_next().await {
        let (name, res) = result?;
        match res {
            Ok(_) => warn!(name, "platform exited cleanly"),
            Err(err) => error!(name, ?err, "platform crashed"),
            // TODO: restart logic here
        }
    }

    // TODO: proper shutdown handling
    futures::future::pending::<()>().await;

    Ok(())
}
