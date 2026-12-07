use common::v1::types::SERVER_ROOM_ID;
use common::v1::types::document::DocumentStateVector;
use common::v2::types::{DocumentId, RoomId};
use std::collections::{HashMap, HashSet};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use common::v1::types::{
    ChannelId, ConnectionId, MessageSync, Permission, UserId, sync::SyncSubscription,
};

use crate::prelude::*;
use crate::services::member_lists::util::MemberListTarget;

/// manager for all the subscriptions for a connection
pub struct ConnectionSubscriptions {
    globals: Globals,
    conn_id: ConnectionId,

    // multiplex all events into a single stream
    event_tx: mpsc::UnboundedSender<Result<MessageSync>>,
    event_rx: mpsc::UnboundedReceiver<Result<MessageSync>>,

    documents: HashMap<DocumentId, JoinHandle<()>>,
    scripts: HashMap<ChannelId, JoinHandle<()>>,
    member_lists: HashMap<String, (JoinHandle<()>, Vec<(u64, u64)>)>, // store ranges to detect when ranges are updated
}

impl ConnectionSubscriptions {
    pub fn new(globals: Globals, conn_id: ConnectionId) -> Self {
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        Self {
            globals,
            conn_id,
            event_tx,
            event_rx,
            documents: HashMap::new(),
            scripts: HashMap::new(),
            member_lists: HashMap::new(),
        }
    }

    pub fn is_document_subscribed(&self, document_id: DocumentId) -> bool {
        self.documents.contains_key(&document_id)
    }

    pub async fn add_document_subscription(
        &mut self,
        document_id: DocumentId,
        state_vector: Option<DocumentStateVector>,
        user_id: UserId,
    ) -> Result<()> {
        if !self.documents.contains_key(&document_id) {
            self.subscribe_document(document_id, state_vector, user_id)
                .await?;
        }
        Ok(())
    }

    pub async fn remove_document_subscription(&mut self, document_id: DocumentId, user_id: UserId) {
        if let Some(handle) = self.documents.remove(&document_id) {
            handle.abort();
            let _ = self
                .globals
                .services()
                .documents
                .remove_presence(document_id, user_id, self.conn_id)
                .await;
        }
    }

    pub fn remove_member_list_subscription(
        &mut self,
        room_id: Option<RoomId>,
        channel_id: Option<ChannelId>,
    ) {
        let key = if let Some(room_id) = room_id {
            format!("room:{}", room_id)
        } else if let Some(channel_id) = channel_id {
            format!("channel:{}", channel_id)
        } else {
            return;
        };

        if let Some((handle, _)) = self.member_lists.remove(&key) {
            handle.abort();
        }
    }

    pub fn remove_script_subscription(&mut self, channel_id: ChannelId) {
        if let Some(handle) = self.scripts.remove(&channel_id) {
            handle.abort();
        }
    }

    async fn subscribe_document(
        &mut self,
        document_id: DocumentId,
        state_vector: Option<DocumentStateVector>,
        user_id: UserId,
    ) -> Result<()> {
        let srv = self.globals.services();
        srv.documents
            .authorize_document(user_id, document_id, false)
            .await?;

        let mut syncer = srv.documents.create_syncer(self.conn_id);
        syncer.set_user_id(Some(user_id)).await;
        syncer.set_document_id(document_id, state_vector).await?;

        let tx = self.event_tx.clone();
        let handle = tokio::spawn(async move {
            loop {
                match syncer.poll().await {
                    Ok(msg) => {
                        if tx.send(Ok(msg)).is_err() {
                            // connection closed
                            break;
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(Err(e));
                        break;
                    }
                }
            }
        });
        self.documents.insert(document_id, handle);
        Ok(())
    }

    pub async fn disconnect(&mut self, user_id: UserId) {
        let srv = self.globals.services();

        for (key, _) in self.documents.iter() {
            let _ = srv
                .documents
                .remove_presence(*key, user_id, self.conn_id)
                .await;
        }

        for handle in self.documents.values() {
            handle.abort();
        }
        for handle in self.scripts.values() {
            handle.abort();
        }
        for (handle, _) in self.member_lists.values() {
            handle.abort();
        }

        self.documents.clear();
        self.scripts.clear();
        self.member_lists.clear();
    }

    pub async fn set_subscription(
        &mut self,
        subscription: SyncSubscription,
        user_id: UserId,
    ) -> Result<()> {
        self.set_subscription2(subscription, Some(user_id)).await
    }

    pub async fn set_subscription2(
        &mut self,
        subscription: SyncSubscription,
        user_id: Option<UserId>,
    ) -> Result<()> {
        let srv = self.globals.services();

        // document subscriptions
        if let Some(docs) = subscription.documents {
            let user_id = user_id.ok_or(Error::UnauthSession)?;
            let mut new_keys: HashSet<DocumentId> = HashSet::new();

            for doc in docs {
                let key = doc.document_id;
                new_keys.insert(key);

                if !self.documents.contains_key(&key) {
                    self.subscribe_document(key, doc.state_vector, user_id)
                        .await?;
                }
            }

            let removed: Vec<DocumentId> = self
                .documents
                .keys()
                .copied()
                .filter(|k| !new_keys.contains(k))
                .collect();
            for key in removed {
                self.remove_document_subscription(key, user_id).await;
            }
        }

        // script subscriptions
        if let Some(scripts) = subscription.scripts {
            let mut new_keys = HashSet::new();

            for script in scripts {
                let key = script.channel_id;
                new_keys.insert(key);

                if !self.scripts.contains_key(&key) {
                    let perms = srv.perms.for_channel2(user_id, script.channel_id).await?;
                    perms.ensure(Permission::ChannelView)?;

                    let mut syncer = srv.scripts.create_syncer(self.conn_id);
                    syncer.set_user_id(user_id).await;
                    syncer.set_context_id(script.channel_id).await?;

                    let tx = self.event_tx.clone();
                    let handle = tokio::spawn(async move {
                        loop {
                            match syncer.poll().await {
                                Ok(msg) => {
                                    if tx.send(Ok(msg)).is_err() {
                                        break;
                                    }
                                }
                                Err(e) => {
                                    let _ = tx.send(Err(e));
                                    break;
                                }
                            }
                        }
                    });
                    self.scripts.insert(key, handle);
                }
            }

            self.scripts.retain(|k, handle| {
                if new_keys.contains(k) {
                    true
                } else {
                    handle.abort();
                    false
                }
            });
        }

        // member list subscriptions
        if let Some(member_lists) = subscription.member_lists {
            let mut new_keys = HashSet::new();

            for ml in member_lists {
                // PERF: don't use strings for keys
                let key = if let Some(room_id) = ml.room_id {
                    format!("room:{}", room_id)
                } else if let Some(channel_id) = ml.channel_id {
                    format!("channel:{}", channel_id)
                } else {
                    continue;
                };

                new_keys.insert(key.clone());

                // PERF: see if i can reuse subscriptions when ranges change
                if let Some((handle, old_ranges)) = self.member_lists.get(&key) {
                    if old_ranges != &ml.ranges {
                        handle.abort();
                        self.member_lists.remove(&key);
                    }
                }

                if !self.member_lists.contains_key(&key) {
                    let target = if let Some(room_id) = ml.room_id {
                        let perms = srv.perms.for_room2(user_id, room_id).await?;
                        if room_id == SERVER_ROOM_ID {
                            perms.ensure(Permission::ServerOversee)?;
                        }
                        Some(MemberListTarget::Room(room_id))
                    } else if let Some(channel_id) = ml.channel_id {
                        let perms = srv.perms.for_channel2(user_id, channel_id).await?;
                        perms.ensure(Permission::ChannelView)?;
                        Some(MemberListTarget::Channel(channel_id))
                    } else {
                        None
                    };

                    if let Some(t) = target {
                        let mut syncer = srv.member_lists.create_syncer(self.conn_id);
                        syncer.set_user_id(user_id).await;
                        syncer.set_query(t, &ml.ranges).await?;

                        let tx = self.event_tx.clone();
                        let handle = tokio::spawn(async move {
                            loop {
                                match syncer.poll().await {
                                    Ok(msg) => {
                                        if tx.send(Ok(msg)).is_err() {
                                            break;
                                        }
                                    }
                                    Err(e) => {
                                        let _ = tx.send(Err(e));
                                        break;
                                    }
                                }
                            }
                        });
                        self.member_lists.insert(key, (handle, ml.ranges));
                    }
                }
            }

            self.member_lists.retain(|k, (handle, _)| {
                if new_keys.contains(k) {
                    true
                } else {
                    handle.abort();
                    false
                }
            });
        }

        Ok(())
    }

    pub async fn poll(&mut self) -> Result<MessageSync> {
        match self.event_rx.recv().await {
            Some(res) => res,
            None => std::future::pending().await,
        }
    }
}

impl Drop for ConnectionSubscriptions {
    fn drop(&mut self) {
        for handle in self.documents.values() {
            handle.abort();
        }
        for handle in self.scripts.values() {
            handle.abort();
        }
        for (handle, _) in self.member_lists.values() {
            handle.abort();
        }
    }
}
