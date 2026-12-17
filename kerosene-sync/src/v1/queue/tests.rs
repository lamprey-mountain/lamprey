use std::mem::size_of_val;

use lamprey::v1::types::{MessageEnvelope, MessagePayload, MessageSync, RoomId, User};

use super::ConnectionQueue;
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
