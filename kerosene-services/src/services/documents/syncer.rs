use std::collections::VecDeque;

use common::v1::types::{
    ConnectionId, DocumentId, MessageSync, UserId,
    document::{DocumentStateVector, DocumentUpdate},
};
use tokio::sync::broadcast;
use tokio::sync::broadcast::error::RecvError;
use tracing::{error, warn};

use crate::{
    prelude::*,
    services::documents::{DocumentEvent, ServiceDocuments},
};

/// Handles document synchronization for a single client connection.
///
/// This struct manages the lifecycle of document subscriptions for a connection,
/// including subscribing/unsubscribing from documents, broadcasting updates,
/// and tracking presence information.
pub struct DocumentSyncer {
    /// Reference to the server state for accessing document services
    pub(super) s: Globals,

    /// Sends subscription requests to switch to a different document.
    pub(super) query_tx: tokio::sync::watch::Sender<Option<(DocumentId, Option<Vec<u8>>)>>,

    /// Receives subscription requests from `query_tx`.
    pub(super) query_rx: tokio::sync::watch::Receiver<Option<(DocumentId, Option<Vec<u8>>)>>,

    /// The active document subscription.
    pub(super) current_rx: Option<(DocumentId, broadcast::Receiver<DocumentEvent>)>,

    /// The connection ID associated with this syncer, used to filter out
    /// self-originated events and track presence.
    pub(super) conn_id: ConnectionId,

    /// Queue of pending sync messages to be sent to the client.
    pub(super) pending_sync: VecDeque<MessageSync>,

    /// The user ID of the authenticated user.
    pub(super) user_id: Option<UserId>,
}

impl DocumentSyncer {
    pub async fn set_user_id(&mut self, user_id: Option<UserId>) {
        self.user_id = user_id;
    }

    /// set document id for this syncer
    pub async fn set_document_id(
        &self,
        document_id: DocumentId,
        state_vector: Option<DocumentStateVector>,
    ) -> Result<()> {
        self.query_tx
            .send(Some((document_id, state_vector.map(|sv| sv.0))))
            .map_err(|_| Error::Internal("query channel closed".to_string()))?;
        Ok(())
    }

    /// Check if client is actively subscribed to a document.
    pub fn is_subscribed(&self, document_id: &DocumentId) -> bool {
        self.current_rx
            .as_ref()
            .map(|(current_id, _)| current_id == document_id)
            .unwrap_or(false)
    }

    pub async fn handle_disconnect(&self, user_id: UserId) -> Result<()> {
        if let Some((document_id, _)) = &self.current_rx {
            self.s
                .services()
                .documents
                .remove_presence(*document_id, user_id, self.conn_id)
                .await?;
        }
        Ok(())
    }

    pub async fn poll(&mut self) -> Result<MessageSync> {
        loop {
            if let Some(msg) = self.pending_sync.pop_front() {
                return Ok(msg);
            }

            if self.query_rx.has_changed().unwrap_or(false) {
                let _ = self.query_rx.borrow_and_update();
                let query = self.query_rx.borrow().clone();

                match query {
                    Some((document_id, state_vector)) => {
                        let srv = self.s.services();
                        let rx = srv.documents.subscribe(document_id).await?;
                        self.current_rx = Some((document_id, rx));

                        let update = if let Some(sv) = state_vector {
                            srv.documents.diff(document_id, &sv).await?
                        } else {
                            srv.documents.get_snapshot(document_id).await?
                        };

                        let presences = srv.documents.get_presence(document_id).await?;
                        for (user_id, cursor_head, cursor_tail, conn_id) in presences {
                            if conn_id != self.conn_id {
                                self.pending_sync.push_back(MessageSync::DocumentPresence {
                                    document_id,
                                    user_id,
                                    cursor_head,
                                    cursor_tail,
                                });
                            }
                        }

                        // Queue DocumentSubscribed to be sent after the initial DocumentEdit
                        self.pending_sync
                            .push_back(MessageSync::DocumentSubscribed {
                                document_id,
                                connection_id: self.conn_id,
                            });

                        let user_id = self.user_id.unwrap_or_else(|| UserId::from(Uuid::nil()));
                        return Ok(MessageSync::DocumentEdit {
                            document_id,
                            user_id,
                            update: DocumentUpdate(update),
                        });
                    }
                    None => {
                        self.current_rx = None;
                        continue;
                    }
                }
            }

            if let Some((document_id, rx)) = &mut self.current_rx {
                tokio::select! {
                    res = rx.recv() => {
                        match res {
                            Ok(event) => match event {
                                DocumentEvent::Update {
                                    user_id,
                                    origin_conn_id,
                                    update,
                                } => {
                                    if origin_conn_id == Some(self.conn_id) {
                                        continue;
                                    }
                                    return Ok(MessageSync::DocumentEdit {
                                        document_id: *document_id,
                                        user_id,
                                        update: DocumentUpdate(update),
                                    });
                                }
                                DocumentEvent::Presence {
                                    user_id,
                                    origin_conn_id,
                                    cursor_head,
                                    cursor_tail,
                                } => {
                                    if origin_conn_id == Some(self.conn_id) {
                                        continue;
                                    }
                                    return Ok(MessageSync::DocumentPresence {
                                        document_id: *document_id,
                                        user_id,
                                        cursor_head,
                                        cursor_tail,
                                    });
                                }
                                DocumentEvent::PresenceRemove {
                                    user_id,
                                    origin_conn_id,
                                } => {
                                    if origin_conn_id == Some(self.conn_id) {
                                        continue;
                                    }
                                    return Ok(MessageSync::DocumentPresenceRemove {
                                        document_id: *document_id,
                                        user_id,
                                    });
                                }
                            },
                            Err(RecvError::Closed) => {
                                error!("document broadcast sender closed, unsubscribing");
                                self.current_rx = None;
                                continue;
                            }
                            Err(RecvError::Lagged(n)) => {
                                warn!("document receiver lagged and skipped {n} messages");
                                continue;
                            }
                        }
                    }
                    _ = self.query_rx.changed() => continue,
                }
            } else {
                self.query_rx
                    .changed()
                    .await
                    .map_err(|_| Error::Internal("query channel closed".to_string()))?;
                continue;
            }
        }
    }
}

impl ServiceDocuments {
    /// create a new DocumentSyncer for a session
    pub fn create_syncer(&self, conn_id: ConnectionId) -> DocumentSyncer {
        let (query_tx, query_rx) = tokio::sync::watch::channel(None);
        DocumentSyncer {
            s: self.globals.clone(),
            query_tx,
            query_rx,
            current_rx: None,
            conn_id,
            pending_sync: VecDeque::new(),
            user_id: None,
        }
    }
}
