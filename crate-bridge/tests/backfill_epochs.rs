use lamprey_bridge::{
    bridge_old::{
        BridgeHandle, PORTAL_CHANNEL_CAPACITY, Platform, PortalEvent, PortalEventEnvelope,
        PortalId, User,
    },
    database::SqliteDatabase,
    platform::lamprey,
};
use sqlx::sqlite::SqlitePoolOptions;
use std::{sync::Arc, time::Duration};
use tokio::sync::{Notify, broadcast::error::RecvError, mpsc};
use twilight_model::id::Id;
use uuid::Uuid;

fn test_bridge() -> BridgeHandle {
    let db = SqliteDatabase::new(
        SqlitePoolOptions::new()
            .connect_lazy("sqlite::memory:")
            .unwrap(),
    );
    let (cmd_tx, _cmd_rx) = mpsc::channel(16);
    BridgeHandle::new(Arc::new(db), cmd_tx)
}

fn dummy_user(id: u64) -> User {
    User {
        source_platform: Platform::Discord,
        lamprey_id: lamprey::UserId::from(Uuid::now_v7()),
        discord_id: Id::new(id),
        discord_avatar_url: None,
        discord_banner_url: None,
    }
}

#[tokio::test]
async fn send_backfill_waits_for_peer_and_never_overruns_slow_receiver() {
    let bridge = test_bridge();
    let handle = bridge.create_portal_handle(PortalId::new());

    let mut rx_sender = handle.subscribe();
    let total_backfill = PORTAL_CHANNEL_CAPACITY * 3;
    let total_live = 64usize;

    let waiting = Arc::new(Notify::new());
    let waiting_tx = waiting.clone();
    let prod_handle = handle.clone();
    let producer = tokio::spawn(async move {
        waiting_tx.notify_one();
        assert!(prod_handle.wait_for_peer().await);
        for i in 1..=(total_backfill as u64) {
            let ok = prod_handle
                .send_backfill(Arc::new(PortalEventEnvelope::backfill(
                    PortalEvent::Typing(dummy_user(i)),
                )))
                .await;
            assert!(
                ok,
                "send_backfill should succeed while both peers are alive"
            );
        }
    });

    // with only 1 subscriber, backfill must stay blocked rather than dropping messages
    waiting.notified().await;
    tokio::task::yield_now().await;
    tokio::task::yield_now().await;
    assert_eq!(handle.len(), 0);
    assert!(!producer.is_finished());

    // now peer subscribes -> producer wakes and paces against slow peer
    let mut rx_peer = handle.subscribe();

    let expected_total = total_backfill + total_live;
    let sender_drain = tokio::spawn(async move {
        let mut count = 0usize;
        while count < expected_total {
            match rx_sender.recv().await {
                Ok(_) => count += 1,
                Err(RecvError::Lagged(n)) => {
                    panic!("sender receiver lagged by {n} messages during backfill");
                }
                Err(RecvError::Closed) => break,
            }
        }
        count
    });

    let live_handle = handle.clone();
    let live_sender = tokio::spawn(async move {
        for i in 1..=(total_live as u64) {
            live_handle
                .send(Arc::new(PortalEventEnvelope::live(
                    PortalEvent::Typing(dummy_user(1_000_000 + i)),
                    None,
                )))
                .unwrap();
            tokio::task::yield_now().await;
        }
    });

    let mut peer_backfill_seen = 0usize;
    let mut peer_live_seen = 0usize;
    tokio::time::timeout(Duration::from_secs(5), async {
        while peer_backfill_seen + peer_live_seen < expected_total {
            match rx_peer.recv().await {
                Ok(env) => {
                    if let PortalEvent::Typing(user) = &env.event {
                        if user.discord_id.get() > 1_000_000 {
                            assert!(!env.backfill);
                            peer_live_seen += 1;
                        } else {
                            assert!(env.backfill);
                            peer_backfill_seen += 1;
                        }
                    }
                    tokio::task::yield_now().await;
                }
                Err(RecvError::Lagged(n)) => {
                    panic!("peer receiver lagged by {n} messages during backfill");
                }
                Err(RecvError::Closed) => break,
            }
        }
    })
    .await
    .expect("peer should receive all backfilled and live messages without deadlock");

    producer.await.unwrap();
    live_sender.await.unwrap();
    let sender_seen = sender_drain.await.unwrap();

    assert_eq!(peer_backfill_seen, total_backfill);
    assert_eq!(peer_live_seen, total_live);
    assert_eq!(sender_seen, expected_total);
}

#[tokio::test]
async fn wait_for_peer_unblocks_when_last_receiver_drops() {
    let bridge = test_bridge();
    let handle = bridge.create_portal_handle(PortalId::new());

    let rx = handle.subscribe();
    let waiting = Arc::new(Notify::new());
    let waiting_tx = waiting.clone();
    let waiter_handle = handle.clone();
    let waiter = tokio::spawn(async move {
        waiting_tx.notify_one();
        waiter_handle.wait_for_peer().await
    });

    waiting.notified().await;
    tokio::task::yield_now().await;
    drop(rx);

    let result = tokio::time::timeout(Duration::from_secs(2), waiter)
        .await
        .expect("wait_for_peer should unblock when last receiver drops")
        .unwrap();
    assert!(!result);
}

#[tokio::test]
async fn backfill_epoch_tracks_reconnects_and_lag_recovery() {
    let bridge = test_bridge();
    let handle = bridge.create_portal_handle(PortalId::new());
    let _rx = handle.subscribe();

    assert!(handle.is_backfill_active(Platform::Discord));
    assert!(handle.is_backfill_active(Platform::Lamprey));
    assert!(handle.has_unproduced_backfill(Platform::Discord));
    assert!(handle.has_unproduced_backfill(Platform::Lamprey));
    handle.mark_backfill_produced(Platform::Discord, 1);
    assert!(!handle.has_unproduced_backfill(Platform::Discord));
    assert!(handle.complete_backfill(Platform::Discord, 1));
    assert!(!handle.is_backfill_active(Platform::Discord));
    assert!(handle.is_backfill_active(Platform::Lamprey));

    // sending a reconnect Backfill(Discord) bumps only Discord's epoch
    handle
        .send(Arc::new(PortalEventEnvelope::live(
            PortalEvent::Backfill(Platform::Discord),
            None,
        )))
        .unwrap();
    assert!(handle.is_backfill_active(Platform::Discord));
    assert!(handle.has_unproduced_backfill(Platform::Discord));
    assert_eq!(handle.backfill_epoch(Platform::Discord), 2);
    assert_eq!(handle.backfill_epoch(Platform::Lamprey), 1);

    // stale epoch 1 completion must not clear epoch 2
    assert!(!handle.complete_backfill(Platform::Discord, 1));
    assert!(handle.is_backfill_active(Platform::Discord));

    // Production is not consumption. A lagged receiver must request a fresh epoch.
    handle.mark_backfill_produced(Platform::Discord, 2);
    assert!(!handle.has_unproduced_backfill(Platform::Discord));
    assert_eq!(handle.invalidate_backfill_on_lag(Platform::Discord), 3);
    assert!(!handle.is_backfill_epoch_valid(Platform::Discord, 2));
    assert!(!handle.complete_backfill(Platform::Discord, 2));
    assert!(handle.has_unproduced_backfill(Platform::Discord));
    handle.mark_backfill_produced(Platform::Discord, 3);
    assert!(handle.complete_backfill(Platform::Discord, 3));
    assert!(!handle.is_backfill_active(Platform::Discord));
}

#[tokio::test]
async fn concurrent_history_preserves_every_id_on_both_receivers() {
    use lamprey_bridge::bridge_old::BackfillSend;

    // 1,009 events before a read used to evict 881 entries from the shared ring.
    // Keep each side identifiable, and exercise the epoch-aware production path.
    let handle = test_bridge().create_portal_handle(PortalId::new());
    let discord = handle.subscribe();
    let lamprey = handle.subscribe();
    let publish = |source, start: u64, count: u64| {
        let handle = handle.clone();
        async move {
            let epoch = handle.ensure_backfill_active(source);
            for id in start..start + count {
                let env = PortalEventEnvelope::backfill_for_epoch(
                    PortalEvent::Typing(dummy_user(id)),
                    epoch,
                );
                assert_eq!(
                    handle
                        .send_backfill_for_epoch(source, epoch, Arc::new(env))
                        .await,
                    BackfillSend::Sent
                );
            }
        }
    };
    let consume = |mut rx: lamprey_bridge::bridge_old::PortalEventReceiver, slow: bool| async move {
        let mut next = [1, 501];
        for _ in 0..1009 {
            let env = rx.recv().await.unwrap();
            let PortalEvent::Typing(user) = &env.event else {
                panic!("unexpected payload")
            };
            let id = user.discord_id.get();
            let stream = usize::from(id > 500);
            assert_eq!(id, next[stream]);
            next[stream] += 1;
            if slow {
                tokio::task::yield_now().await;
            }
        }
        assert_eq!(next, [501, 1010]);
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(
            publish(Platform::Discord, 1, 500),
            publish(Platform::Lamprey, 501, 509),
            consume(discord, false),
            consume(lamprey, true),
        );
    })
    .await
    .expect("both directions should drain without deadlocking");
}
