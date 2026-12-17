use std::collections::HashSet;

use common::v1::types::{RoomId, UserId};
use dashmap::DashMap;

/// The outer map already synchronizes each user's set, so individual sets
/// don't need their own lock shards.
#[derive(Default)]
pub(super) struct UserRooms(DashMap<UserId, HashSet<RoomId>>);

impl UserRooms {
    pub(super) fn register(&self, user_id: UserId, room_id: RoomId) {
        self.0.entry(user_id).or_default().insert(room_id);
    }

    pub(super) fn unregister(&self, user_id: UserId, room_id: RoomId) {
        self.0.remove_if_mut(&user_id, |_, rooms| {
            rooms.remove(&room_id);
            rooms.is_empty()
        });
    }

    pub(super) fn snapshot(&self, user_id: UserId) -> Vec<RoomId> {
        self.0
            .get(&user_id)
            .map(|rooms| rooms.iter().copied().collect())
            .unwrap_or_default()
    }

    pub(super) fn retain(&self, is_loaded: impl Fn(&RoomId) -> bool) {
        self.0.retain(|_, rooms| {
            rooms.retain(&is_loaded);
            !rooms.is_empty()
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn membership_is_unique_and_last_removal_drops_the_set() {
        let index = UserRooms::default();
        let user = UserId::new();
        let first = RoomId::new();
        let second = RoomId::new();

        index.register(user, first);
        index.register(user, first);
        let snapshot = index.snapshot(user);
        index.register(user, second);
        index.unregister(user, first);
        index.unregister(user, first);

        assert_eq!(snapshot, [first]);
        assert_eq!(index.snapshot(user), [second]);
        index.unregister(user, second);
        assert!(!index.0.contains_key(&user));
        assert!(index.snapshot(user).is_empty());
    }

    #[test]
    fn pruning_preserves_loaded_rooms_and_drops_orphaned_users() {
        let index = UserRooms::default();
        let active = UserId::new();
        let orphan = UserId::new();
        let loaded = RoomId::new();
        let unloaded = RoomId::new();

        index.register(active, loaded);
        index.register(active, unloaded);
        index.register(orphan, unloaded);
        index.retain(|room_id| *room_id == loaded);

        assert_eq!(index.snapshot(active), [loaded]);
        assert!(!index.0.contains_key(&orphan));
        index.register(orphan, loaded);
        assert_eq!(index.snapshot(orphan), [loaded]);
    }
}
