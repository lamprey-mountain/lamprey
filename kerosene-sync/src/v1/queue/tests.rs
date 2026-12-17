use std::mem::size_of_val;

use async_trait::async_trait;
use lamprey::v1::types::{
    ConnectionId, MessageEnvelope, MessagePayload, MessageSync, RoomId, User,
};

use super::ConnectionQueue;
use crate::error::{Error, Result};
use crate::transport::TransportSink;
use crate::util::MAX_QUEUE_LEN;

fn sync_event() -> MessageSync {
    MessageSync::RoomDelete {
        room_id: RoomId::new(),
    }
}

/// Run `cargo test --locked -p kerosene-sync --lib replay_memory -- --ignored --nocapture`.
/// Deque backing includes spare slots. Boxed sync data is separate; neither count
/// includes allocator overhead or nested allocations. Ready's boxed User isn't
/// part of this sync-only workload.
#[test]
#[ignore = "developer memory probe"]
fn replay_memory() {
    println!(
        "inline bytes: MessageEnvelope={} MessagePayload={} MessageSync={} User={}",
        size_of::<MessageEnvelope>(),
        size_of::<MessagePayload>(),
        size_of::<MessageSync>(),
        size_of::<User>(),
    );
    let mut queue = ConnectionQueue::new(MAX_QUEUE_LEN);
    let mut pushed = 0;
    for target in [
        MAX_QUEUE_LEN - 1,
        MAX_QUEUE_LEN,
        MAX_QUEUE_LEN + 1,
        4 * MAX_QUEUE_LEN,
    ] {
        while pushed < target {
            queue.push_sync(sync_event(), None);
            pushed += 1;
        }
        let slot = size_of_val(&queue.queue[0]);
        let capacity = queue.queue.capacity();
        println!(
            "pushed={pushed} len={} capacity={capacity} slot_bytes={slot} backing_bytes={} boxed_sync_bytes={}",
            queue.len(),
            capacity * slot,
            queue.len() * size_of::<MessageSync>(),
        );
    }
}

#[derive(Default)]
struct SyncSink {
    sent: Vec<u64>,
    fail_once_at: Option<u64>,
}

#[async_trait]
impl TransportSink for SyncSink {
    async fn send(&mut self, msg: MessageEnvelope) -> Result<()> {
        let MessagePayload::Sync { seq, .. } = msg.payload else {
            panic!("expected a sync event");
        };
        if self.fail_once_at == Some(seq) {
            self.fail_once_at = None;
            return Err(Error::internal_message("test send failure"));
        }
        self.sent.push(seq);
        Ok(())
    }

    async fn close(&mut self) -> Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn full_queue_reuses_capacity_and_replays_in_order_after_failed_send() {
    let mut queue = ConnectionQueue::new(MAX_QUEUE_LEN);
    for _ in 0..MAX_QUEUE_LEN {
        queue.push_sync(sync_event(), None);
    }
    let capacity = queue.queue.capacity();
    queue.push_sync(sync_event(), None);
    assert_eq!(queue.len(), MAX_QUEUE_LEN);
    assert_eq!(queue.queue.capacity(), capacity);
    assert!(!queue.can_resume());
    assert!(queue.rewind(0).is_err());
    queue.rewind(1).unwrap();

    let id = ConnectionId::new();
    let mut sink = SyncSink {
        fail_once_at: Some(3),
        ..SyncSink::default()
    };
    assert!(queue.drain(&mut sink, id).await.is_err());
    assert_eq!(sink.sent, [2]);
    queue.drain(&mut sink, id).await.unwrap();
    let last = MAX_QUEUE_LEN as u64 + 1;
    assert!(sink.sent.iter().copied().eq(2..=last));

    sink.sent.clear();
    queue.rewind(last - 2).unwrap();
    queue.drain(&mut sink, id).await.unwrap();
    assert_eq!(sink.sent, [last - 1, last]);
}

#[test]
fn full_queue_reuses_capacity_for_ephemeral_events() {
    let mut queue = ConnectionQueue::new(4);
    for _ in 0..4 {
        queue.push_sync(sync_event(), None);
    }
    let capacity = queue.queue.capacity();
    queue.push_ephemeral(MessageEnvelope {
        payload: MessagePayload::Ping,
    });
    assert_eq!(queue.queue.capacity(), capacity);
    assert_eq!(queue.len(), 4);
    assert_eq!(queue.queue[0].0, None);
    assert_eq!(queue.queue[3].0, Some(2));
    assert_eq!(queue.seq_server, 4);
}

#[test]
fn zero_limit_tracks_sequence_without_retaining_events() {
    let mut queue = ConnectionQueue::new(0);
    queue.push_sync(sync_event(), None);
    queue.push_ephemeral(MessageEnvelope {
        payload: MessagePayload::Ping,
    });
    assert!(queue.is_empty());
    assert!(queue.rewind(0).is_err());
    queue.rewind(1).unwrap();
}
