use common::v1::types::error::{ApiError, ErrorCode};
use common::v1::types::voice::internal::SfuVoiceState;
use common::v1::types::voice::messages::{SfuCommand, SignallingCommand, SignallingEvent};
use dashmap::DashMap;
use lamprey_backend_core::Error;
use lamprey_backend_data_postgres::DbMessageUpdate;
use std::sync::Arc;
use tracing::error;

use crate::Result;
use crate::services::voice::ServiceVoice;
use common::v1::types::util::Time;
use common::v1::types::voice::{CallCreate, VoiceState, VoiceStateUpdate};
use common::v1::types::{
    ChannelId, ChannelType, ConnectionId, MessageCall, MessageSync, MessageType, Permission,
    SessionId, SfuId, UserId,
};

pub struct VoiceStateHandleInner {
    pub inner: VoiceState,
    pub state: VoiceStateState,
    pub sfu_id: SfuId,
}

pub type VoiceStateHandle = Arc<VoiceStateHandleInner>;

// yeah, i know the name sucks
#[derive(Debug, Clone)]
pub enum VoiceStateState {
    Connecting,
    Connected,
}

impl VoiceStateHandleInner {
    /// get the underlying voice state
    pub fn inner(&self) -> &VoiceState {
        &self.inner
    }

    /// get the current id of the sfu this user is on
    pub fn sfu_id(&self) -> SfuId {
        self.sfu_id
    }
}

fn remove_voice_state(
    states: &DashMap<UserId, VoiceStateHandle>,
    user_id: UserId,
    expected_connection: Option<ConnectionId>,
) -> Option<VoiceStateHandle> {
    states
        .remove_if(&user_id, |_, state| {
            expected_connection.is_none_or(|id| state.inner().connection_id == Some(id))
        })
        .map(|(_, state)| state)
}

impl ServiceVoice {
    /// create a new voice state
    pub async fn state_create(
        &self,
        user_id: UserId,
        update: VoiceStateUpdate,
        session_id: Option<SessionId>,
        connection_id: Option<ConnectionId>,
    ) -> Result<VoiceStateHandle> {
        self.state_create_inner(user_id, update, session_id, connection_id, Time::now_utc())
            .await
    }

    async fn state_create_inner(
        &self,
        user_id: UserId,
        update: VoiceStateUpdate,
        session_id: Option<SessionId>,
        connection_id: Option<ConnectionId>,
        joined_at: Time,
    ) -> Result<VoiceStateHandle> {
        let srv = self.state.services();

        // permission checks
        let user = srv.users.get(user_id, Some(user_id)).await?;
        user.ensure_unsuspended()?;

        let mut perms = srv
            .perms
            .for_channel3(Some(user_id), update.channel_id)
            .await?
            .ensure_view()?;
        perms.needs_unlocked().check()?;

        let chan = srv.channels.get(update.channel_id, Some(user_id)).await?;
        chan.ensure_unarchived()?;
        chan.ensure_unremoved()?;

        let old_states = srv.voice.state_list_by_user(user_id);
        if user.bot {
            // remove existing voice state for channel if it exists
            if let Some(state) = old_states
                .iter()
                .find(|s| s.inner().channel_id == update.channel_id)
            {
                self.state_destroy(state.inner().channel_id, user_id)
                    .await?;
            }
        } else {
            // remove all existing voice states
            for state in old_states {
                self.state_destroy(state.inner().channel_id, user_id)
                    .await?;
            }
        }

        // create call if it doesn't exist
        let call = if let Some(call) = self.call_get(update.channel_id) {
            call
        } else {
            self.call_create(update.channel_id, user_id, CallCreate { topic: None })
                .await?
        };

        // find sfu
        let sfu = self.sfu_alloc(update.channel_id, user_id).await?;
        let sfu_id = sfu.id();

        let mut mute = false;
        let mut deaf = false;
        let mut suppress = false;

        if let Some(room_id) = chan.room_id {
            let room_handle = srv.rooms.load(room_id);
            let room_data = room_handle.ready(true).await?;
            if let Some(member) = room_data.members.get(&user_id) {
                mute = member.member.mute;
                deaf = member.member.deaf;
            }

            if let Some(afk_id) = room_data.room.afk_channel_id {
                if update.channel_id == afk_id {
                    suppress = true;
                }
            }

            if chan.ty == ChannelType::Broadcast {
                suppress = true;
            }
        }

        // build voice state
        let state = VoiceState {
            user_id,
            channel_id: update.channel_id,
            room_id: chan.room_id,
            session_id,
            connection_id,
            joined_at,
            mute,
            deaf,
            self_mute: update.self_mute,
            self_deaf: update.self_deaf,
            self_video: update.self_video,
            screenshare: None,
            suppress,
            requested_to_speak_at: None,
        };

        let handle = Arc::new(VoiceStateHandleInner {
            inner: state,
            state: VoiceStateState::Connected,
            sfu_id,
        });
        call.voice_states.insert(user_id, Arc::clone(&handle));

        if let Some(message_id) = call.message_id {
            // TODO: split out this code
            let globals = self.state.clone();
            let channel_id = update.channel_id;
            tokio::spawn(async move {
                let result = async move {
                    let mut txn = globals.begin().await?;

                    // PERF: don't read message from db, store metadata in memory
                    let message = txn.message_get(channel_id, message_id).await?;

                    let MessageType::Call(message_call) = message.latest_version.message_type
                    else {
                        return Ok(());
                    };

                    let mut participants = message_call.participants;
                    if participants.contains(&user_id) {
                        return Ok(());
                    }

                    participants.push(user_id);

                    let update = DbMessageUpdate {
                        attachments: vec![],
                        author_id: message.author_id,
                        embeds: vec![],
                        components: vec![],
                        message_type: MessageType::Call(MessageCall {
                            ended_at: None,
                            participants,
                        }),
                        created_at: Some(message.created_at.into()),
                        mentions: Default::default(),
                    };

                    txn.message_update_in_place(channel_id, (*message_id).into(), update)
                        .await?;
                    let message = txn.message_get(channel_id, message_id).await?;
                    txn.commit().await?;

                    globals
                        .messaging()
                        .broadcast_channel(channel_id, MessageSync::MessageUpdate { message })
                        .await?;

                    Result::Ok(())
                }
                .await;
                if let Err(err) = result {
                    error!("couldn't update message: {err}");
                }
            });
        }

        sfu.send(SfuCommand::CreatePeer {
            channel_id: update.channel_id,
            state: SfuVoiceState::from_api_state(
                &handle.inner,
                perms.has(Permission::VoiceVideo),
                perms.has(Permission::VoicePriority),
            )
            .map_err(|err| Error::Internal(err.to_string()))?,
        });

        sfu.send(SfuCommand::Signalling {
            user_id,
            channel_id: update.channel_id,
            inner: SignallingCommand::VoiceState {
                state: update.clone(),
            },
        });

        self.state
            .messaging()
            .broadcast_channel(
                update.channel_id,
                MessageSync::VoiceState {
                    user_id,
                    state: Some(handle.inner.clone()),
                    old_state: None,
                },
            )
            .await?;

        if chan.ty == ChannelType::Broadcast {
            self.call_update_audience(update.channel_id).await?;
        }

        Ok(handle)
    }

    /// update a voice state by user_id
    pub async fn state_update(&self, user_id: UserId, update: VoiceStateUpdate) -> Result<()> {
        let call = self
            .call_get(update.channel_id)
            .ok_or_else(|| Error::ApiError(ApiError::from_code(ErrorCode::UnknownCall)))?;

        let mut entry = call
            .voice_states
            .get_mut(&user_id)
            .ok_or_else(|| Error::ApiError(ApiError::from_code(ErrorCode::UnknownVoiceState)))?;

        let handle = entry.value();
        let old_state = handle.inner.clone();
        let sfu_id = handle.sfu_id;

        let mut new_inner = handle.inner.clone();
        new_inner.self_mute = update.self_mute;
        new_inner.self_deaf = update.self_deaf;
        new_inner.self_video = update.self_video;

        // if channel changed, destroy and recreate voice state
        if new_inner.channel_id != update.channel_id {
            let old_channel_id = new_inner.channel_id;
            let user_id = handle.inner.user_id;

            self.state_destroy(old_channel_id, user_id).await?;

            let _new_state = self
                .state_create(
                    user_id,
                    update,
                    old_state.session_id.clone(),
                    old_state.connection_id.clone(),
                )
                .await?;

            return Ok(());
        }

        let new_handle = Arc::new(VoiceStateHandleInner {
            inner: new_inner,
            state: VoiceStateState::Connected,
            sfu_id: handle.sfu_id,
        });

        // replace in map
        *entry.value_mut() = Arc::clone(&new_handle);

        // notify sfu
        if let Some(sfu) = self.sfu_get(sfu_id) {
            sfu.send(SfuCommand::Signalling {
                user_id,
                channel_id: update.channel_id,
                inner: SignallingCommand::VoiceState { state: update },
            });
        }

        // broadcast sync
        self.state
            .messaging()
            .broadcast_channel(
                new_handle.inner.channel_id,
                MessageSync::VoiceState {
                    user_id: new_handle.inner.user_id,
                    state: Some(new_handle.inner.clone()),
                    old_state: Some(old_state),
                },
            )
            .await?;

        Ok(())
    }

    /// destroy (disconnect) a voice state
    pub async fn state_destroy(&self, channel_id: ChannelId, user_id: UserId) -> Result<()> {
        self.state_destroy_inner(channel_id, user_id, None).await
    }

    pub(in crate::services) async fn state_destroy_for_connection(
        &self,
        channel_id: ChannelId,
        user_id: UserId,
        connection_id: ConnectionId,
    ) -> Result<()> {
        self.state_destroy_inner(channel_id, user_id, Some(connection_id))
            .await
    }

    async fn state_destroy_inner(
        &self,
        channel_id: ChannelId,
        user_id: UserId,
        expected_connection: Option<ConnectionId>,
    ) -> Result<()> {
        let call = self
            .call_get(channel_id)
            .ok_or_else(|| Error::ApiError(ApiError::from_code(ErrorCode::UnknownCall)))?;

        let Some(handle) = remove_voice_state(&call.voice_states, user_id, expected_connection)
        else {
            return Ok(());
        };

        // notify sfu
        if let Some(sfu) = self.sfu_get(handle.sfu_id) {
            sfu.send(SfuCommand::Signalling {
                user_id,
                channel_id,
                inner: SignallingCommand::Disconnect,
            });
        }

        // broadcast removal
        self.state
            .messaging()
            .broadcast_channel(
                channel_id,
                MessageSync::VoiceDispatch {
                    user_id: handle.inner.user_id,
                    channel_id,
                    payload: SignallingEvent::Disconnected,
                },
            )
            .await?;
        self.state
            .messaging()
            .broadcast_channel(
                channel_id,
                MessageSync::VoiceState {
                    user_id: handle.inner.user_id,
                    state: None,
                    old_state: Some(handle.inner.clone()),
                },
            )
            .await?;

        let srv = self.state.services();
        let channel = srv.channels.get(channel_id, None).await?;
        if channel.ty == ChannelType::Broadcast {
            self.call_update_audience(channel_id).await?;
        } else if call.voice_states.is_empty() {
            Box::pin(self.call_delete(channel_id, false)).await;
        }

        Ok(())
    }

    /// get a voice state by channel_id and user_id
    pub fn state_get(&self, channel_id: ChannelId, user_id: UserId) -> Option<VoiceStateHandle> {
        self.call_get(channel_id).and_then(|call| {
            call.voice_states
                .get(&user_id)
                .map(|s| Arc::clone(s.value()))
        })
    }

    /// temp(?): list **all** known voice states
    pub fn state_list(&self) -> Vec<VoiceStateHandle> {
        self.calls
            .iter()
            .flat_map(|entry| {
                entry
                    .value()
                    .voice_states
                    .iter()
                    .map(|s| Arc::clone(s.value()))
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// list all voice states by user
    pub fn state_list_by_user(&self, user_id: UserId) -> Vec<VoiceStateHandle> {
        self.calls
            .iter()
            .flat_map(|call| {
                call.value()
                    .voice_states
                    .get(&user_id)
                    .map(|s| Arc::clone(s.value()))
            })
            .collect()
    }

    /// list all voice states by channel
    pub fn state_list_by_channel(&self, channel_id: ChannelId) -> Vec<VoiceStateHandle> {
        self.call_get(channel_id)
            .map(|call| {
                call.voice_states
                    .iter()
                    .map(|s| Arc::clone(s.value()))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// list all voice states by sfu
    pub fn state_list_by_sfu(&self, sfu_id: SfuId) -> Vec<VoiceStateHandle> {
        self.calls
            .iter()
            .flat_map(|entry| {
                entry
                    .value()
                    .voice_states
                    .iter()
                    .filter(|s| s.value().sfu_id == sfu_id)
                    .map(|s| Arc::clone(s.value()))
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    // pub async fn state_remove(&self, user_id: &UserId) {
    //     if let Some((_, state)) = self.voice_states.remove(user_id) {
    //         let channel_id = state.channel_id;

    //         let still_connected: Vec<_> = self
    //             .voice_states
    //             .iter()
    //             .filter(|s| s.channel_id == channel_id)
    //             .collect();

    //         if still_connected.is_empty() {
    //             let channel = self.state.services().channels.get(channel_id, None).await;
    //             if let Ok(channel) = channel {
    //                 match channel.ty {
    //                     ChannelType::Voice => {
    //                         self.calls.remove(&channel_id);
    //                     }
    //                     ChannelType::Dm | ChannelType::Gdm | ChannelType::Broadcast => {
    //                         self.spawn_call_cleanup(channel_id);
    //                     }
    //                     _ => {}
    //                 }
    //             }
    //         }
    //     }
    // }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_connection_cannot_remove_replacement_voice_state() {
        let states = DashMap::new();
        let user_id = UserId::new();
        let channel_id = ChannelId::new();
        let state = |connection_id| {
            Arc::new(VoiceStateHandleInner {
                inner: VoiceState {
                    user_id,
                    channel_id,
                    room_id: None,
                    session_id: None,
                    connection_id,
                    joined_at: Time::now_utc(),
                    mute: false,
                    deaf: false,
                    self_mute: false,
                    self_deaf: false,
                    self_video: false,
                    screenshare: None,
                    suppress: false,
                    requested_to_speak_at: None,
                },
                state: VoiceStateState::Connected,
                sfu_id: SfuId::new(),
            })
        };

        let old = ConnectionId::new();
        let new = ConnectionId::new();
        states.insert(user_id, state(Some(old)));
        let snapshot = states.get(&user_id).unwrap().value().clone();
        let replacement = state(Some(new));
        states.insert(user_id, Arc::clone(&replacement));

        assert!(remove_voice_state(&states, user_id, snapshot.inner().connection_id).is_none());
        let removed = remove_voice_state(&states, user_id, Some(new)).unwrap();
        assert!(Arc::ptr_eq(&removed, &replacement));

        states.insert(user_id, state(None));
        assert!(remove_voice_state(&states, user_id, Some(old)).is_none());
        assert!(remove_voice_state(&states, user_id, None).is_some());
    }
}
