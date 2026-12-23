use std::sync::Arc;

use common::v1::types::MediaId;
use dashmap::DashMap;
use tokio::sync::{Mutex, OwnedMappedMutexGuard, OwnedMutexGuard};

use super::Upload;

pub(super) struct Uploads<T = Upload>(DashMap<MediaId, Arc<Mutex<Option<T>>>>);

impl<T> Uploads<T> {
    pub(super) fn new() -> Self {
        Self(DashMap::new())
    }

    pub(super) fn insert(&self, id: MediaId, upload: T) {
        self.0.insert(id, Arc::new(Mutex::new(Some(upload))));
    }

    async fn lock(&self, id: MediaId) -> Option<OwnedMutexGuard<Option<T>>> {
        // other imports in join_all may need this shard, so drop the guard before awaiting
        let slot = Arc::clone(self.0.get(&id)?.value());
        Some(slot.lock_owned().await)
    }

    pub(super) async fn get(&self, id: MediaId) -> Option<OwnedMappedMutexGuard<Option<T>, T>> {
        let slot = self.lock(id).await?;
        OwnedMutexGuard::try_map(slot, Option::as_mut).ok()
    }

    pub(super) async fn take(&self, id: MediaId) -> Option<T> {
        self.take_if(id, |_| true).await
    }

    pub(super) async fn take_if(&self, id: MediaId, take: impl FnOnce(&T) -> bool) -> Option<T> {
        let mut slot = self.lock(id).await?;
        if !take(slot.as_ref()?) {
            return None;
        }
        self.0.remove_if(&id, |_, entry| {
            Arc::ptr_eq(entry, OwnedMutexGuard::mutex(&slot))
        })?;
        // writers already waiting on this slot will see None
        slot.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn finish_waits_for_the_writer_and_invalidates_queued_writes() {
        let uploads = Uploads::new();
        let id = MediaId::new();
        uploads.insert(id, 1);
        let mut write = uploads.get(id).await.unwrap();
        assert!(uploads.0.try_get_mut(&id).is_present());

        let finish = uploads.take(id);
        let queued = uploads.get(id);
        tokio::pin!(finish, queued);
        assert!(futures::poll!(&mut finish).is_pending());
        assert!(futures::poll!(&mut queued).is_pending());
        assert!(uploads.0.try_get_mut(&id).is_present());
        *write = 2;
        drop(write);

        assert_eq!(finish.await, Some(2));
        assert!(queued.await.is_none());
        assert!(!uploads.0.contains_key(&id));
    }

    #[tokio::test]
    async fn stale_expiry_leaves_the_current_upload_alone() {
        let uploads = Uploads::new();
        let id = MediaId::new();
        uploads.insert(id, 1);
        assert_eq!(uploads.take_if(id, |timer| *timer == 0).await, None);

        let write = uploads.get(id).await.unwrap();
        let expire = uploads.take_if(id, |timer| *timer == 1);
        tokio::pin!(expire);
        assert!(futures::poll!(&mut expire).is_pending());
        uploads.insert(id, 2);
        drop(write);
        assert_eq!(expire.await, None);
        assert_eq!(uploads.take(id).await, Some(2));
    }
}
