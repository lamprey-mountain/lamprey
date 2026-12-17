use std::future::pending;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use async_trait::async_trait;
use common::v1::types::{
    MessageEnvelope, Session, SessionId, SessionImprint, SessionStatus, SessionType, util::Time,
};
use futures::stream;
use kerosene_sync::{
    error::Result,
    transport::{TransportEvent, TransportSink, TransportStream, WrapperTransport},
    util::{CLOSE_TIME, HEARTBEAT_TIME},
};
use tokio::sync::mpsc;
use tokio::time::{sleep, timeout};

use super::{Connection, ConnectionHandle};
use crate::globals::Globals;
use crate::services::Services;

fn services() -> Arc<Services> {
    let config = serde_json::from_value(serde_json::json!({
        "database_url": "postgres://localhost/lamprey",
        "rust_log": "info",
        "api_url": "https://api.example.com/",
        "cdn_url": "https://cdn.example.com/",
        "html_url": "https://app.example.com/",
        "blobs": { "type": "fs", "data_dir": "/tmp" },
        "oauth_provider": {},
        "http": { "contact": "admin@example.com" },
        "smtp": {
            "username": "system@example.com",
            "password": "secret",
            "host": "mail.example.com",
            "from": "system@example.com"
        }
    }))
    .unwrap();
    Globals::new_for_test(config).handle().services()
}

fn start(srv: &Services) -> ConnectionHandle {
    let session = Session {
        id: SessionId::new(),
        status: SessionStatus::Unauthorized,
        name: None,
        ty: SessionType::User,
        expires_at: None,
        app_id: None,
        imprint: SessionImprint {
            last_seen_at: Time::now_utc(),
            ip_addr: None,
            country_code: None,
            country_name: None,
            city_name: None,
            user_agent: None,
        },
        authorized_at: None,
        deauthorized_at: None,
    };
    let handle = Connection::create(srv.connections.globals.clone(), session);
    assert!(srv.connections.get(handle.id()).is_some());
    assert_eq!(
        srv.connections.stats().connections.load(Ordering::Relaxed),
        1
    );
    handle
}

struct Sink(mpsc::UnboundedSender<()>);

#[async_trait]
impl TransportSink for Sink {
    async fn send(&mut self, _: MessageEnvelope) -> Result<()> {
        let _ = self.0.send(());
        Ok(())
    }

    async fn close(&mut self) -> Result<()> {
        Ok(())
    }
}

fn attach(
    handle: &ConnectionHandle,
    stream: TransportStream,
    seq: u64,
) -> mpsc::UnboundedReceiver<()> {
    let (tx, rx) = mpsc::unbounded_channel();
    handle.attach(
        Box::new(WrapperTransport::new(Box::new(Sink(tx)), stream)),
        seq,
    );
    rx
}

async fn assert_exited(srv: &Services, handle: &ConnectionHandle) {
    // Removal alone doesn't prove the actor stopped polling its subscriptions.
    timeout(Duration::from_secs(2), handle.tx.closed())
        .await
        .expect("actor still running");
    assert!(srv.connections.get(handle.id()).is_none());
    let stats = srv.connections.stats();
    assert_eq!(stats.connections.load(Ordering::Relaxed), 0);
    assert_eq!(stats.connections_total.load(Ordering::Relaxed), 1);
}

#[tokio::test(start_paused = true)]
async fn clean_sync_close_exits() {
    let srv = services();
    let handle = start(&srv);
    attach(
        &handle,
        Box::pin(stream::iter([Ok(TransportEvent::Closed(true))])),
        0,
    );
    assert_exited(&srv, &handle).await;
}

#[tokio::test(start_paused = true)]
async fn invalid_sync_rewind_unregisters_actor() {
    let srv = services();
    let handle = start(&srv);
    attach(&handle, Box::pin(stream::pending()), u64::MAX);
    assert_exited(&srv, &handle).await;
}

#[tokio::test(start_paused = true)]
async fn shutdown_survives_full_attach_queue() {
    let srv = services();
    let handle = start(&srv);
    for _ in 0..handle.tx.max_capacity() {
        attach(&handle, Box::pin(stream::pending()), 0);
    }
    assert_eq!(handle.tx.capacity(), 0);
    handle.shutdown();
    assert_exited(&srv, &handle).await;
}

#[tokio::test(start_paused = true)]
async fn shutdown_interrupts_stalled_send_and_bounds_close() {
    struct StalledSink(mpsc::UnboundedSender<()>);

    #[async_trait]
    impl TransportSink for StalledSink {
        async fn send(&mut self, _: MessageEnvelope) -> Result<()> {
            self.0.send(()).unwrap();
            pending().await
        }

        async fn close(&mut self) -> Result<()> {
            pending().await
        }
    }

    let srv = services();
    let handle = start(&srv);
    let (tx, mut rx) = mpsc::unbounded_channel();
    handle.attach(
        Box::new(WrapperTransport::new(
            Box::new(StalledSink(tx)),
            Box::pin(stream::pending()),
        )),
        0,
    );
    assert_eq!(rx.recv().await, Some(()));
    handle.shutdown();
    sleep(CLOSE_TIME).await;
    assert_exited(&srv, &handle).await;
}

#[tokio::test(start_paused = true)]
async fn missing_pong_exits_after_close_timeout() {
    let srv = services();
    let handle = start(&srv);
    let mut sent = attach(&handle, Box::pin(stream::pending()), 0);
    assert_eq!(sent.recv().await, Some(())); // Ready
    sleep(HEARTBEAT_TIME).await;
    assert_eq!(sent.recv().await, Some(())); // Ping
    assert!(!handle.tx.is_closed());
    sleep(CLOSE_TIME).await;
    assert_exited(&srv, &handle).await;
}

#[tokio::test(start_paused = true)]
async fn unexpected_eof_expires_once_after_sixty_seconds() {
    let srv = services();
    let handle = start(&srv);
    let mut sent = attach(&handle, Box::pin(stream::empty()), 0);
    assert_eq!(sent.recv().await, Some(()));
    assert_eq!(sent.recv().await, None); // detached
    sleep(Duration::from_secs(59)).await;
    assert!(srv.connections.get(handle.id()).is_some());
    assert_eq!(
        srv.connections.stats().connections.load(Ordering::Relaxed),
        1
    );
    assert_exited(&srv, &handle).await;
}

#[tokio::test(start_paused = true)]
async fn reattaching_after_unclean_close_cancels_expiry() {
    let srv = services();
    let handle = start(&srv);
    let mut sent = attach(
        &handle,
        Box::pin(stream::iter([Ok(TransportEvent::Closed(false))])),
        0,
    );
    assert_eq!(sent.recv().await, Some(()));
    assert_eq!(sent.recv().await, None);
    sleep(Duration::from_secs(59)).await;
    let mut resumed = attach(&handle, Box::pin(stream::pending()), 0);
    assert_eq!(resumed.recv().await, Some(())); // replayed Ready
    sleep(Duration::from_secs(2)).await;
    assert!(srv.connections.get(handle.id()).is_some());
    assert!(!handle.tx.is_closed());
    handle.shutdown();
    assert_exited(&srv, &handle).await;
}
