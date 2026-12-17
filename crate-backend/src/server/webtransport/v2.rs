use super::*;
use common::v2::types::sync::dispatch::channel::{
    ChannelCreate, ChannelTyping, ChannelUpdate, DispatchChannel, MessageCreate,
};
use common::v2::types::sync::dispatch::client::{DispatchClient, ReadState, ReadStateUpdate};
use common::v2::types::sync::dispatch::global::{Ambient, DispatchGlobal};
use common::v2::types::sync::dispatch::redex::{
    DispatchRedex, RedexCreate as DispatchRedexCreate, RedexDelete as DispatchRedexDelete,
    RedexUpdate as DispatchRedexUpdate,
};
use common::v2::types::sync::dispatch::room::RoomCreate;
use common::v2::types::sync::dispatch::{Dispatch, Ready};
use futures::SinkExt;
use kerosene_services::globals::messaging::Broadcast;
use kerosene_sync::util::Timeout;
use tokio::sync::{broadcast, watch};

use common::v1::types::ack::AckType;
use common::v1::types::document::DocumentUpdate;
use common::v1::types::oauth::{Scope, Scopes};
use common::v1::types::presence::Presence;
use common::v1::types::util::Time;
use common::v1::types::voice::messages::SignallingCommand;
use common::v1::types::{
    ChannelId, ChannelType, MemberListOp, MessageSync, Permission, RoomFeature, SERVER_ROOM_ID,
    Session, UserId,
};
use common::v2::types::ConnectionId;
use common::v2::types::sync::stream::{
    channel, document, flume, hello, member_list, redex, repo, room, voice,
};
use common::v2::types::sync::transport::webtransport::Params;
use kerosene_services::compat::routes::util::auth::Auth4;
use kerosene_services::services::Services;
use kerosene_services::services::documents::DocumentEvent;
use kerosene_services::services::member_lists::util::MemberListTarget as ServiceMemberListTarget;
use kerosene_services::services::redexes::RedexStreamEvent;
use kerosene_sync::v2::codec::Codec;
use kerosene_sync::v2::transport::TransportStream;
use kerosene_sync::v2::transport::webtransport::WebtransportTransport;
use lamprey_backend_core::types::auth::Identity;
use tokio::io::AsyncReadExt;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);

async fn has_redex_inspect_perm(srv: &Services, user_id: UserId, channel_id: ChannelId) -> bool {
    srv.perms
        .for_channel3(Some(user_id), channel_id)
        .await
        .ok()
        .and_then(|p| p.ensure_view().ok())
        .and_then(|mut p| p.needs(Permission::ScriptInspect).check().ok())
        .is_some()
}

/// check whether a user may receive redex lifecycle dispatches for a channel
async fn can_view_redex_channel(
    globals: &Globals,
    user_id: Option<UserId>,
    channel_id: ChannelId,
) -> bool {
    if !globals.config().scripts.enabled {
        return false;
    }
    let Some(user_id) = user_id else {
        return false;
    };
    let srv = globals.services();
    let Ok(perms) = srv.perms.for_channel3(Some(user_id), channel_id).await else {
        return false;
    };
    if perms.ensure_view().is_err() {
        return false;
    }
    let Ok(chan) = srv.channels.get(channel_id, None).await else {
        return false;
    };
    let Some(room_id) = chan.room_id else {
        return false;
    };
    let Ok(room) = srv.rooms.load_snapshot(room_id, false).await else {
        return false;
    };
    room.ensure_feature(&RoomFeature::Scripts).is_ok()
}

/// map authorized redex lifecycle events onto global dispatches; never forwards live eval events
fn redex_sync_to_dispatch(msg: MessageSync, authorized: bool) -> Option<Dispatch> {
    if !authorized {
        return None;
    }
    match msg {
        MessageSync::ScriptCreate { script } => Some(
            DispatchRedex::RedexCreate(DispatchRedexCreate {
                redex: Box::new(script),
            })
            .into(),
        ),
        MessageSync::ScriptUpdate { script } => Some(
            DispatchRedex::RedexUpdate(DispatchRedexUpdate {
                redex: Box::new(script),
            })
            .into(),
        ),
        MessageSync::ScriptDelete {
            channel_id,
            redex_id,
        } => Some(
            DispatchRedex::RedexDelete(DispatchRedexDelete {
                channel_id,
                redex_id,
            })
            .into(),
        ),
        _ => None,
    }
}

fn cast_sync_error(err: kerosene_sync::error::Error) -> Error {
    match err {
        kerosene_sync::error::Error::Sync(code) => Error::SyncError(code),
        err => Error::from(kerosene_core::error::ServerError::from(err)),
    }
}

// rename to struct Connection?
struct StateInner {
    globals: Globals,
    id: ConnectionId,
    params: Params,
    session: watch::Sender<Option<Arc<Session>>>,
}

type State = Arc<StateInner>;

impl StateInner {
    pub async fn session(&self) -> Result<Arc<Session>> {
        let mut rx = self.session.subscribe();
        // Wait until a session is set
        loop {
            if let Some(session) = rx.borrow().clone() {
                return Ok(session);
            }
            if rx.changed().await.is_err() {
                return Err(Error::BadStatic("transport closed"));
            }
        }
    }
}

#[tracing::instrument(
    name = "sync.webtransport.v2.session",
    skip_all,
    fields(
        sync.version = ?params.version,
        sync.compression = ?params.compression,
        sync.encoding = ?params.format,
        connection_id = tracing::field::Empty,
    ),
    err,
)]
pub async fn accept(globals: Globals, connection: Connection, params: SyncParams) -> Result<()> {
    let (session_tx, _) = watch::channel(None);
    let state = Arc::new(StateInner {
        globals,
        id: ConnectionId::new(),
        params: Params {
            version: params.version,
            compression: params.compression,
            encoding: params.format,
        },
        session: session_tx,
    });

    tracing::Span::current().record("connection_id", tracing::field::display(&state.id));

    let mut transport = WebtransportTransport::new(connection);
    let mut stream_tasks = JoinSet::new();

    // try to authenticate the client
    let mut timeout = Box::pin(tokio::time::sleep(HANDSHAKE_TIMEOUT));
    loop {
        tokio::select! {
            result = state.session() => {
                result?;
                break;
            }
            _ = &mut timeout => {
                // took too long without authenticating, close the connection
                debug!("handshake timed out before identify; disconnecting");
                transport.into_inner().close(
                    wtransport::VarInt::from_u32(SyncErrorCode::AuthTimeout.code() as u32),
                    b"handshake timeout",
                );
                return Ok(());
            }
            s = transport.next() => {
                let Some(s) = s else {
                    // connection closed
                    return Ok(());
                };

                let state = state.clone();
                let span = tracing::Span::current();
                stream_tasks.spawn(async move {
                    if let Err(err) = handle_stream(s, state).await {
                        debug!("error while handling stream: {err}");
                    }
                }.instrument(span));
            }
        }
    }

    // handle streams
    while let Some(s) = transport.next().await {
        let state = state.clone();
        let span = tracing::Span::current();
        stream_tasks.spawn(
            async move {
                if let Err(err) = handle_stream(s, state).await {
                    debug!("error while handling stream: {err}");
                }
            }
            .instrument(span),
        );
    }

    // TODO: somehow get connection closed reason here?
    // debug!("connection closed: {reason}");

    // TODO: clean up connection?

    // TODO: use proper close code (maybe make close() a part of Transport)
    // transport
    //     .into_inner()
    //     .close(SyncErrorCode::Unauthorized, &[]);

    Ok(())
}

#[tracing::instrument(
    name = "sync.webtransport.v2.stream",
    skip_all,
    fields(
        sync.version = ?state.params.version,
        connection_id = %state.id,
        stream.header = tracing::field::Empty,
    ),
    err,
)]
async fn handle_stream<S: TransportStream>(mut stream: S, state: State) -> Result<()> {
    let srv = state.globals.services();

    // read stream header
    let header = StreamHeader::try_from(stream.read_u8().await?).map_err(
        // TODO: better error types? (eg. dedicated sync error type)
        |_| ApiError::with_message(ErrorCode::InvalidData, "unknown header byte".to_string()),
    )?;
    tracing::Span::current().record("stream.header", tracing::field::debug(header));

    match header {
        StreamHeader::Hello => {
            type Proto = hello::Protocol;
            let codec = Codec::<Proto>::new(state.params.clone());
            let (init, mut framed) = codec.accept(stream).await.map_err(cast_sync_error)?;
            match init {
                hello::Initial::Identify(identify) => {
                    // authenticate session
                    let session = srv.sessions.get_by_token(identify.token).await?;

                    // a session waiting on its second factor is not authenticated yet
                    if session.status.is_bound() {
                        return Err(ApiError::with_message(
                            ErrorCode::MissingAuth,
                            "second factor required".to_owned(),
                        )
                        .into());
                    }
                    let _ = state.session.send(Some(session.clone()));

                    // set presence
                    if let (presence, Some(user_id)) = (identify.presence, session.user_id()) {
                        let user = srv.users.get(user_id, Some(user_id)).await?;
                        if !user.is_suspended() {
                            let presence = presence.unwrap_or_else(Presence::online);
                            srv.presence.set(state.id, user_id, presence);
                        }
                    }

                    // send ready payload
                    let user = if let Some(uid) = session.user_id() {
                        Some(Box::new(srv.users.get(uid, Some(uid)).await?))
                    } else {
                        None
                    };

                    let application = if let Some(application_id) = session.app_id {
                        let mut d = state.globals.begin_read().await?;
                        Some(Box::new(d.application_get(application_id).await?))
                    } else {
                        None
                    };

                    framed
                        .send(hello::Event::Ready(Ready {
                            user,
                            application,
                            session: Box::new((*session).clone()),
                            conn: state.id,
                        }))
                        .await
                        .map_err(cast_sync_error)?;

                    // send initial ambient state for the user
                    if let Some(user_id) = session.user_id() {
                        if let MessageSync::Ambient {
                            rooms,
                            roles,
                            channels,
                            threads,
                            room_members,
                            config,
                            ..
                        } = srv.cache.generate_ambient_message(user_id).await?
                        {
                            framed
                                .send(hello::Event::Dispatch(hello::Dispatch {
                                    inner: Box::new(
                                        DispatchGlobal::Ambient(Ambient {
                                            config,
                                            rooms,
                                            roles,
                                            channels,
                                            threads,
                                            room_members,
                                        })
                                        .into(),
                                    ),
                                    seq: 0,
                                }))
                                .await
                                .map_err(cast_sync_error)?;
                        }
                    }

                    // start main loop
                    let mut timeout = Timeout::for_ping();
                    let mut broadcast_stream = state.globals.messaging().subscribe().await?;
                    loop {
                        tokio::select! {
                            _ = tokio::time::sleep_until(timeout.get_instant()) => match timeout {
                                Timeout::Ping(_) => {
                                    framed.send(hello::Event::Ping).await.map_err(cast_sync_error)?;
                                    timeout = Timeout::for_close();
                                }
                                Timeout::Close(_) => {
                                    // TODO: use SyncErrorCode::Timeout
                                    return Err(Error::BadStatic("ping timeout"));
                                }
                            },
                            broadcast = broadcast_stream.next() => {
                                if let Some(msg) = broadcast {
                                    if let Some(msg) = broadcast_to_dispatch(state.globals.clone(), session.user_id(), msg).await {
                                        framed.send(hello::Event::Dispatch(hello::Dispatch {
                                            inner: Box::new(msg),
                                            seq: 0, // TODO: populate seq
                                        })).await.map_err(cast_sync_error)?;
                                    }
                                }
                            },
                            command = framed.next() => {
                                match command.transpose().map_err(cast_sync_error)? {
                                    Some(hello::Command::Pong) => {
                                        timeout = Timeout::for_ping();
                                    }
                                    Some(hello::Command::Presence { presence }) => {
                                        if let Some(user_id) = session.user_id() {
                                            srv.presence.set(state.id, user_id, presence);
                                        }
                                    }
                                    Some(hello::Command::Close) | None => {
                                        break;
                                    }
                                }
                            },
                        }
                    }

                    Ok(())
                }
                // TODO: handle these later
                // hello::Initial::Resume(resume) => todo!(),
                // hello::Initial::Shard(shard) => todo!(),
                _ => Err(Error::Unimplemented),
            }
        }
        StreamHeader::Room => {
            let session = state.session().await?;
            let codec = Codec::<room::Protocol>::new(state.params.clone());
            let (init, mut framed) = codec.accept(stream).await.map_err(cast_sync_error)?;

            let srv = state.globals.services();
            srv.perms
                .for_room3(session.user_id(), init.room_id)
                .await?
                .ensure_view()?;

            // send typing states that were set before subscribing
            // PERF: this is terrible
            for (channel_id, user_id, until) in srv.channels.typing_list() {
                let Ok(channel) = srv.channels.get(channel_id, session.user_id()).await else {
                    continue;
                };
                if channel.room_id != Some(init.room_id) {
                    continue;
                }
                if !srv
                    .perms
                    .for_channel3(session.user_id(), channel_id)
                    .await
                    .map(|perms| perms.visible)
                    .unwrap_or(false)
                {
                    continue;
                }
                framed
                    .send(room::Event::Typing {
                        channel_id,
                        user_id,
                        until: until.into(),
                    })
                    .await
                    .map_err(cast_sync_error)?;
            }

            // we're tailing live events
            framed
                .send(room::Event::Subscribed)
                .await
                .map_err(cast_sync_error)?;

            // forward live typing events for channels in this room
            let mut broadcast_stream = state.globals.messaging().subscribe().await?;
            loop {
                tokio::select! {
                    broadcast = broadcast_stream.next() => {
                        let Some(Broadcast::Sync(sync)) = broadcast else {
                            continue;
                        };
                        let MessageSync::ChannelTyping {
                            channel_id,
                            user_id,
                            until,
                            room_id,
                        } = sync.message
                        else {
                            continue;
                        };
                        if room_id != Some(init.room_id) {
                            continue;
                        }
                        framed
                            .send(room::Event::Typing {
                                channel_id,
                                user_id,
                                until,
                            })
                            .await.map_err(cast_sync_error)?;
                    }
                    _ = framed.next() => {
                        // room stream has no commands so this must be None (stream close)
                        break;
                    }
                }
            }

            Ok(())
        }
        StreamHeader::Channel => {
            let session = state.session().await?;
            let codec = Codec::<channel::Protocol>::new(state.params.clone());
            let (init, mut framed) = codec.accept(stream).await.map_err(cast_sync_error)?;

            let srv = state.globals.services();
            srv.perms
                .for_channel3(session.user_id(), init.channel_id)
                .await?
                .ensure_view()?;

            // send initial snapshots for active flumes in this channel
            for entry in &srv.messages.flumes {
                let flume = entry.value();
                if flume.channel_id != init.channel_id {
                    continue;
                }
                let delta = srv.messages.flume_initial(flume).await?;
                framed
                    .send(channel::Event::FlumeInit {
                        channel_id: flume.channel_id,
                        message_id: *entry.key(),
                        delta,
                    })
                    .await
                    .map_err(cast_sync_error)?;
            }

            // we're tailing live events
            framed
                .send(channel::Event::Subscribed)
                .await
                .map_err(cast_sync_error)?;

            // forward live flume deltas for this channel
            let mut broadcast_stream = state.globals.messaging().subscribe().await?;
            loop {
                tokio::select! {
                    broadcast = broadcast_stream.next() => {
                        let Some(Broadcast::Sync(sync)) = broadcast else {
                            continue;
                        };
                        let MessageSync::FlumeDelta {
                            channel_id,
                            message_id,
                            delta,
                        } = sync.message
                        else {
                            continue;
                        };
                        if channel_id != init.channel_id {
                            continue;
                        }
                        framed
                            .send(channel::Event::FlumeDelta {
                                channel_id,
                                message_id,
                                delta,
                            })
                            .await.map_err(cast_sync_error)?;
                    }
                    _ = framed.next() => {
                        // channel stream has no commands so this must be None (stream close)
                        break;
                    }
                }
            }

            Ok(())
        }
        StreamHeader::Flume => {
            let session = state.session().await?;
            let user_id = session.user_id().ok_or(Error::UnauthSession)?;
            let codec = Codec::<flume::Protocol>::new(state.params.clone());
            let (init, mut framed) = codec.accept(stream).await.map_err(cast_sync_error)?;

            let srv = state.globals.services();
            srv.perms
                .for_channel3(Some(user_id), init.channel_id)
                .await?
                .ensure_view()?;

            let user = srv.users.get(user_id, Some(user_id)).await?;
            user.ensure_unsuspended()?;

            // TODO: handle puppets
            let auth = Auth4::temp_wrap(Identity::User {
                user,
                session: (*session).clone(),
                scopes: Scopes(vec![Scope::Auth]),
            });

            // PERF: maybe inline logic here
            while let Some(command) = framed.next().await.transpose().map_err(cast_sync_error)? {
                match command {
                    flume::Command::Ping => {
                        srv.messages
                            .flume_ping(init.channel_id, init.message_id, &auth)
                            .await?;
                    }
                    flume::Command::Delta { delta, seq } => {
                        srv.messages
                            .flume_update(init.channel_id, init.message_id, &auth, delta)
                            .await?;
                        framed
                            .send(flume::Event::Ack { seq })
                            .await
                            .map_err(cast_sync_error)?;
                    }
                    flume::Command::Commit => {
                        let message = srv
                            .messages
                            .flume_commit(init.channel_id, init.message_id)
                            .await?;
                        framed
                            .send(flume::Event::Committed {
                                message: Box::new(message),
                            })
                            .await
                            .map_err(cast_sync_error)?;
                        // the flume is committed and can no longer be controlled
                        break;
                    }
                }
            }

            Ok(())
        }
        StreamHeader::Voice => {
            let session = state.session().await?;
            let user_id = session.user_id().ok_or(Error::UnauthSession)?;
            let codec = Codec::<voice::Protocol>::new(state.params.clone());
            let (init, mut framed) = codec.accept(stream).await.map_err(cast_sync_error)?;

            let srv = state.globals.services();
            let channel_id = init.0.channel_id;

            srv.perms
                .for_channel3(Some(user_id), channel_id)
                .await?
                .ensure_view()?;

            // subscribe before connecting so we don't miss the initial signalling events
            let mut broadcast_stream = state.globals.messaging().subscribe().await?;

            srv.voice
                .handle_voice_connect((*session).clone(), state.id, init.0, None)
                .await?;

            let mut disconnected = false;
            loop {
                tokio::select! {
                    broadcast = broadcast_stream.next() => {
                        let Some(Broadcast::Sync(sync)) = broadcast else {
                            continue;
                        };
                        let MessageSync::VoiceDispatch {
                            user_id: target_user_id,
                            channel_id: event_channel_id,
                            payload,
                        } = sync.message
                        else {
                            continue;
                        };
                        // voice dispatches are targeted at a single user
                        if target_user_id != user_id || event_channel_id != channel_id {
                            continue;
                        }
                        framed.send(voice::Event(payload)).await.map_err(cast_sync_error)?;
                    }
                    command = framed.next() => {
                        match command.transpose().map_err(cast_sync_error)? {
                            Some(voice::Command(command)) => {
                                if matches!(command, SignallingCommand::Disconnect) {
                                    disconnected = true;
                                }
                                srv.voice
                                    .handle_voice_dispatch(
                                        (*session).clone(),
                                        channel_id,
                                        None,
                                        command,
                                    )
                                    .await?;
                                if disconnected {
                                    break;
                                }
                            }
                            None => break,
                        }
                    }
                }
            }

            // the stream closed without an explicit disconnect, so clean up the voice state
            if !disconnected {
                let _ = srv
                    .voice
                    .handle_voice_dispatch(
                        (*session).clone(),
                        channel_id,
                        None,
                        SignallingCommand::Disconnect,
                    )
                    .await;
            }

            Ok(())
        }
        StreamHeader::Document => {
            let session = state.session().await?;
            let user_id = session.user_id().ok_or(Error::UnauthSession)?;
            let codec = Codec::<document::Protocol>::new(state.params.clone());
            let (init, mut framed) = codec.accept(stream).await.map_err(cast_sync_error)?;

            let srv = state.globals.services();
            let document_id = init.document_id;

            // verify document exists, bookmark visibility, and channel view permission
            srv.documents
                .authorize_document(user_id, document_id, false)
                .await?;

            // subscribe before computing the initial snapshot so we don't miss updates
            let mut document_rx = srv.documents.subscribe(document_id).await?;

            // send the initial document state
            let update = if let Some(sv) = &init.state_vector {
                srv.documents.diff(document_id, &sv.0).await?
            } else {
                srv.documents.get_snapshot(document_id).await?
            };
            framed
                .send(document::Event::Edit {
                    user_id,
                    update: DocumentUpdate(update),
                })
                .await
                .map_err(cast_sync_error)?;

            // send active cursor presences
            for (presence_user_id, cursor_head, cursor_tail, conn_id) in
                srv.documents.get_presence(document_id).await?
            {
                if conn_id == state.id {
                    continue;
                }
                framed
                    .send(document::Event::Presence {
                        user_id: presence_user_id,
                        cursor_head,
                        cursor_tail,
                    })
                    .await
                    .map_err(cast_sync_error)?;
            }

            framed
                .send(document::Event::Subscribed)
                .await
                .map_err(cast_sync_error)?;

            loop {
                tokio::select! {
                    event = document_rx.recv() => {
                        match event {
                            Ok(DocumentEvent::Update {
                                user_id: author_id,
                                origin_conn_id,
                                update,
                            }) => {
                                if origin_conn_id == Some(state.id) {
                                    continue;
                                }
                                framed
                                    .send(document::Event::Edit {
                                        user_id: author_id,
                                        update: DocumentUpdate(update),
                                    })
                                    .await
                                    .map_err(cast_sync_error)?;
                            }
                            Ok(DocumentEvent::Presence {
                                user_id: presence_user_id,
                                origin_conn_id,
                                cursor_head,
                                cursor_tail,
                            }) => {
                                if origin_conn_id == Some(state.id) {
                                    continue;
                                }
                                framed
                                    .send(document::Event::Presence {
                                        user_id: presence_user_id,
                                        cursor_head,
                                        cursor_tail,
                                    })
                                    .await
                                    .map_err(cast_sync_error)?;
                            }
                            Ok(DocumentEvent::PresenceRemove {
                                user_id: presence_user_id,
                                origin_conn_id,
                            }) => {
                                if origin_conn_id == Some(state.id) {
                                    continue;
                                }
                                framed
                                    .send(document::Event::PresenceRemove {
                                        user_id: presence_user_id,
                                    })
                                    .await
                                    .map_err(cast_sync_error)?;
                            }
                            Err(broadcast::error::RecvError::Closed) => break,
                            Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        }
                    }
                    command = framed.next() => {
                        match command.transpose().map_err(cast_sync_error)? {
                            Some(document::Command::Edit { update }) => {
                                srv.documents
                                    .authorize_document(user_id, document_id, true)
                                    .await?;

                                srv.documents
                                    .apply_update(document_id, user_id, Some(state.id), &update.0)
                                    .await?;
                            }
                            Some(document::Command::Presence {
                                cursor_head,
                                cursor_tail,
                            }) => {
                                srv.documents
                                    .authorize_document(user_id, document_id, false)
                                    .await?;

                                srv.documents
                                    .broadcast_presence(
                                        document_id,
                                        user_id,
                                        Some(state.id),
                                        cursor_head,
                                        cursor_tail,
                                    )
                                    .await?;
                            }
                            None => break,
                        }
                    }
                }
            }

            let _ = srv
                .documents
                .remove_presence(document_id, user_id, state.id)
                .await;

            Ok(())
        }
        StreamHeader::Redex => {
            let session = state.session().await?;
            let user_id = session.user_id().ok_or(Error::UnauthSession)?;
            let codec = Codec::<redex::Protocol>::new(state.params.clone());
            let (init, mut framed) = codec.accept(stream).await.map_err(cast_sync_error)?;

            if !state.globals.config().scripts.enabled {
                return Err(Error::ApiError(ApiError::from_code(
                    ErrorCode::Unimplemented,
                )));
            }

            let srv = state.globals.services();
            let rx_model = state
                .globals
                .begin_read()
                .await?
                .script_get(init.redex_id)
                .await?
                .ok_or_else(|| Error::ApiError(ApiError::from_code(ErrorCode::UnknownRedex)))?;

            let mut perms = srv
                .perms
                .for_channel3(Some(user_id), rx_model.channel_id)
                .await
                .map_err(|err| match err {
                    Error::ApiError(api)
                        if matches!(
                            api.code.status(),
                            http::StatusCode::NOT_FOUND | http::StatusCode::FORBIDDEN
                        ) =>
                    {
                        Error::ApiError(ApiError::from_code(ErrorCode::UnknownRedex))
                    }
                    Error::NotFound | Error::MissingPermissions => {
                        Error::ApiError(ApiError::from_code(ErrorCode::UnknownRedex))
                    }
                    other => other,
                })?
                .ensure_view()
                .map_err(|_| Error::ApiError(ApiError::from_code(ErrorCode::UnknownRedex)))?;

            let chan = srv.channels.get(rx_model.channel_id, None).await?;
            let room_id = chan
                .room_id
                .ok_or_else(|| Error::ApiError(ApiError::from_code(ErrorCode::UnknownRedex)))?;
            let room = srv.rooms.load_snapshot(room_id, false).await?;
            room.ensure_feature(&RoomFeature::Scripts)?;

            perms.needs(Permission::ScriptInspect).check()?;

            let mut redex_rx = srv.redexes.subscribe_redex(init.redex_id);
            let mut broadcast_stream = state.globals.messaging().subscribe().await?;

            framed
                .send(redex::Event::Subscribed)
                .await
                .map_err(cast_sync_error)?;

            loop {
                tokio::select! {
                    event = redex_rx.recv() => {
                        match event {
                            Ok(RedexStreamEvent::EvalCreate { eval }) => {
                                framed
                                    .send(redex::Event::EvalCreate { eval })
                                    .await
                                    .map_err(cast_sync_error)?;
                            }
                            Ok(RedexStreamEvent::EvalUpdate { eval }) => {
                                framed
                                    .send(redex::Event::EvalUpdate { eval })
                                    .await
                                    .map_err(cast_sync_error)?;
                            }
                            Ok(RedexStreamEvent::LogCreate { eval_id, entry }) => {
                                framed
                                    .send(redex::Event::LogCreate { eval_id, entry })
                                    .await
                                    .map_err(cast_sync_error)?;
                            }
                            Err(broadcast::error::RecvError::Closed) => break,
                            Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        }
                    }
                    broadcast = broadcast_stream.next() => {
                        let Some(Broadcast::Sync(sync)) = broadcast else {
                            continue;
                        };
                        match sync.message {
                            MessageSync::ScriptDelete { redex_id, .. }
                                if redex_id == init.redex_id =>
                            {
                                break;
                            }
                            MessageSync::RoomDelete { room_id: r } if r == room_id => {
                                break;
                            }
                            MessageSync::UserDelete { id } if id == user_id => {
                                break;
                            }
                            MessageSync::BanCreate { room_id: r, ban }
                                if r == room_id && ban.user_id == user_id =>
                            {
                                break;
                            }
                            MessageSync::RoomMemberDelete {
                                room_id: r,
                                user_id: u,
                            } if r == room_id && u == user_id => {
                                break;
                            }
                            MessageSync::RoomUpdate { room } if room.id == room_id => {
                                if !room.features.0.contains(&RoomFeature::Scripts) {
                                    break;
                                }
                            }
                            MessageSync::ChannelUpdate { channel }
                                if channel.id == rx_model.channel_id && channel.is_removed() =>
                            {
                                break;
                            }
                            MessageSync::ChannelUpdate { channel }
                                if channel.id == rx_model.channel_id =>
                            {
                                if !has_redex_inspect_perm(&srv, user_id, rx_model.channel_id).await {
                                    break;
                                }
                            }
                            MessageSync::RoomMemberUpdate { member, .. }
                                if member.room_id == room_id && member.user_id == user_id =>
                            {
                                if !has_redex_inspect_perm(&srv, user_id, rx_model.channel_id).await {
                                    break;
                                }
                            }
                            MessageSync::RoleUpdate { role } if role.room_id == room_id => {
                                if !has_redex_inspect_perm(&srv, user_id, rx_model.channel_id).await {
                                    break;
                                }
                            }
                            MessageSync::RoleDelete { room_id: r, .. } if r == room_id => {
                                if !has_redex_inspect_perm(&srv, user_id, rx_model.channel_id).await {
                                    break;
                                }
                            }
                            _ => {}
                        }
                    }
                    _ = framed.next() => {
                        break;
                    }
                }
            }

            Ok(())
        }
        StreamHeader::Repo => {
            let session = state.session().await?;
            let user_id = session.user_id().ok_or(Error::UnauthSession)?;
            let codec = Codec::<repo::Protocol>::new(state.params.clone());
            let (init, mut framed) = codec.accept(stream).await.map_err(cast_sync_error)?;

            let srv = state.globals.services();
            srv.documents
                .authorize_repo_view(user_id, init.repo_id)
                .await?;

            let mut repo_rx = srv.documents.subscribe_repo(init.repo_id);

            framed
                .send(repo::Event::Subscribed)
                .await
                .map_err(cast_sync_error)?;

            loop {
                tokio::select! {
                    event = repo_rx.recv() => {
                        match event {
                            Ok(ev) => {
                                // private bookmark events are only delivered to the bookmark creator
                                if ev.private_owner.is_some_and(|owner_id| owner_id != user_id) {
                                    continue;
                                }
                                framed
                                    .send(repo::Event::Dispatch {
                                        inner: Box::new(ev.dispatch),
                                    })
                                    .await
                                    .map_err(cast_sync_error)?;
                            }
                            Err(broadcast::error::RecvError::Closed) => break,
                            Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        }
                    }
                    _ = framed.next() => {
                        // repo stream has no commands so this must be None (stream close)
                        break;
                    }
                }
            }

            Ok(())
        }
        StreamHeader::MemberList => {
            let session = state.session().await?;
            let codec = Codec::<member_list::Protocol>::new(state.params.clone());
            let (init, mut framed) = codec.accept(stream).await.map_err(cast_sync_error)?;

            let srv = state.globals.services();
            let user_id = session.user_id();

            let target = match init.target {
                member_list::MemberListTarget::Room { room_id } => {
                    let mut perms = srv.perms.for_room3(user_id, room_id).await?.ensure_view()?;
                    if room_id == SERVER_ROOM_ID {
                        perms.needs(Permission::ServerOversee);
                    }
                    perms.check()?;
                    ServiceMemberListTarget::Room(room_id)
                }
                member_list::MemberListTarget::Channel { channel_id, .. } => {
                    srv.perms
                        .for_channel3(user_id, channel_id)
                        .await?
                        .ensure_view()?;
                    ServiceMemberListTarget::Channel(channel_id)
                }
            };

            let ranges = member_list_ranges(&init.ranges);

            let mut syncer = srv.member_lists.create_syncer(state.id);
            syncer.set_user_id(user_id).await;
            syncer.set_query(target.clone(), &ranges).await?;

            loop {
                tokio::select! {
                    msg = syncer.poll() => {
                        let msg = msg?;
                        if let Some(event) = member_list_event(msg) {
                            framed.send(event).await.map_err(cast_sync_error)?;
                        }
                    }
                    command = framed.next() => {
                        match command.transpose().map_err(cast_sync_error)? {
                            Some(member_list::Command::Ranges { ranges }) => {
                                syncer
                                    .set_query(target.clone(), &member_list_ranges(&ranges))
                                    .await?;
                            }
                            None => break,
                        }
                    }
                }
            }

            Ok(())
        }
        _ => {
            let _session = state.session().await?;
            // TODO: do stuff with session
            Err(Error::Unimplemented)
        }
    }
}

/// convert member list ranges into service ranges
fn member_list_ranges(ranges: &[member_list::MemberListRange]) -> Vec<(u64, u64)> {
    ranges
        .iter()
        .map(|range| match range {
            member_list::MemberListRange::Static(start, end) => (*start, *end),
        })
        .collect()
}

/// convert a member list sync message into a member list stream event
fn member_list_event(msg: MessageSync) -> Option<member_list::Event> {
    let MessageSync::MemberListSync { ops, groups, .. } = msg else {
        return None;
    };

    let mut room_members = Vec::new();
    let mut thread_members = Vec::new();
    let mut users = Vec::new();
    let mut new_ops = Vec::with_capacity(ops.len());

    for op in ops {
        match op {
            MemberListOp::Sync {
                position,
                items,
                room_members: rm,
                thread_members: tm,
                users: us,
            } => {
                new_ops.push(member_list::Operation::Sync { position, items });
                room_members.extend(rm.into_iter().flatten());
                thread_members.extend(tm.into_iter().flatten());
                users.extend(us.into_iter().flatten());
            }
            MemberListOp::Insert {
                position,
                user_id,
                room_member,
                thread_member,
                user,
            } => {
                new_ops.push(member_list::Operation::Insert { position, user_id });
                room_members.extend(room_member);
                thread_members.extend(thread_member);
                users.extend(user.map(|user| *user));
            }
            MemberListOp::Delete { position, count } => {
                new_ops.push(member_list::Operation::Delete { position, count });
            }
        }
    }

    Some(member_list::Event {
        ops: new_ops,
        groups,
        room_members,
        thread_members,
        users,
    })
}

// TODO: implement this, slowly and painfully
async fn broadcast_to_dispatch(
    globals: Globals,
    user_id: Option<UserId>,
    broadcast: Broadcast,
) -> Option<Dispatch> {
    let Broadcast::Sync(sync) = broadcast else {
        return None;
    };

    if let Some(target_user_id) = sync.target_user_id {
        if user_id != Some(target_user_id) {
            return None;
        }
    }

    let dispatch: Dispatch = match sync.message {
        MessageSync::RoomCreate { mut room } => {
            let srv = globals.services();
            let room_id = room.id;
            let snapshot = srv
                .rooms
                .load_snapshot(room_id, user_id.is_some())
                .await
                .ok()?;
            let data = snapshot.get_data()?;

            let roles = snapshot.get_roles().unwrap_or_default();
            let mut channels: Vec<_> = data.channels.values().map(|c| c.inner.clone()).collect();
            let mut threads: Vec<_> = data
                .threads
                .iter()
                .flat_map(|threads| threads.values())
                .filter_map(|thread| {
                    let channel = &thread.thread;
                    if channel.archived_at.is_some() {
                        return None;
                    }

                    if channel.ty == ChannelType::ThreadPrivate {
                        let user_id = user_id?;
                        let perms = data
                            .permissions()
                            .query(Some(user_id), Some(&channel.clone().into()));
                        if !perms.visible {
                            return None;
                        }
                    }

                    Some(channel.clone())
                })
                .collect();

            let mut room_member = None;
            if let Some(user_id) = user_id {
                srv.rooms
                    .populate_private(std::slice::from_mut(&mut room), user_id)
                    .await
                    .ok()?;
                srv.channels
                    .populate_private(&mut channels, user_id)
                    .await
                    .ok()?;
                srv.channels
                    .populate_private(&mut threads, user_id)
                    .await
                    .ok()?;
                room_member = snapshot
                    .get_member(&user_id)
                    .map(|member| Box::new(member.member.clone()));
            }

            DispatchGlobal::RoomCreate(RoomCreate {
                room: Box::new(room),
                roles,
                channels,
                threads,
                room_member,
                seq: 0.into(), // TODO: room sequences are not implemented yet
            })
            .into()
        }
        MessageSync::ChannelCreate { channel } => {
            let seq = channel.latest_seq;
            DispatchGlobal::ChannelCreate(ChannelCreate { channel, seq }).into()
        }
        MessageSync::ChannelUpdate { channel } => {
            let seq = channel.latest_seq;
            DispatchGlobal::ChannelUpdate(ChannelUpdate { channel, seq }).into()
        }
        MessageSync::MessageCreate { message } => {
            DispatchChannel::MessageCreate(MessageCreate {
                message: Box::new(message),
                seq: 0.into(), // TODO: use actual channel seq
            })
            .into()
        }
        MessageSync::PassiveAck { ack_states, .. } => {
            let now = Time::now_utc();
            let read_states = ack_states
                .into_iter()
                .filter_map(|state| match state.ty {
                    AckType::Message {
                        channel_id,
                        message_id,
                        mention_count,
                    } => Some(ReadState {
                        channel_id,
                        last_read_id: Some(message_id),
                        last_read_at: Some(now),
                        mention_count: Some(mention_count),
                        unread: Some(state.unread),
                        pins_read_at: None,
                    }),
                    AckType::Pins { channel_id } => Some(ReadState {
                        channel_id,
                        last_read_id: None,
                        last_read_at: None,
                        mention_count: None,
                        unread: Some(state.unread),
                        pins_read_at: Some(now),
                    }),
                })
                .collect::<Vec<_>>();

            if read_states.is_empty() {
                return None;
            }

            DispatchClient::ReadStateUpdate(ReadStateUpdate {
                read_states,
                seq: 0.into(),
            })
            .into()
        }
        MessageSync::ChannelTyping {
            channel_id,
            user_id: typing_user_id,
            until,
            room_id,
        } => {
            // typing in room channels requires a room subscription
            if room_id.is_some() {
                return None;
            }
            if let Some(uid) = user_id {
                if let Ok(chan) = globals.services().channels.get(channel_id, Some(uid)).await {
                    if chan.hidden == Some(true) {
                        return None;
                    }
                }
            }

            DispatchChannel::ChannelTyping(ChannelTyping {
                channel_id,
                user_id: typing_user_id,
                until,
                room_id,
            })
            .into()
        }
        msg @ (MessageSync::ScriptCreate { .. }
        | MessageSync::ScriptUpdate { .. }
        | MessageSync::ScriptDelete { .. }) => {
            let channel_id = match &msg {
                MessageSync::ScriptCreate { script } | MessageSync::ScriptUpdate { script } => {
                    script.channel_id
                }
                MessageSync::ScriptDelete { channel_id, .. } => *channel_id,
                _ => unreachable!(),
            };
            let authorized = can_view_redex_channel(&globals, user_id, channel_id).await;
            redex_sync_to_dispatch(msg, authorized)?
        }
        // live eval updates belong exclusively on authorized StreamHeader::Redex streams
        MessageSync::ScriptRunCreate { .. } | MessageSync::ScriptRunUpdate { .. } => return None,
        _ => return None,
    };

    Some(dispatch)
}

#[cfg(test)]
mod tests {
    use super::*;
    use common::v1::types::redex::{Eval, EvalInputSummary, Redex, RedexFormat};
    use common::v1::types::{BookmarkId, DeployId, EvalId, RedexId, RepoId};

    fn sample_redex() -> Redex {
        Redex {
            id: RedexId::new(),
            shortname: "demo".to_string(),
            channel_id: ChannelId::new(),
            repo_id: RepoId::new(),
            default_bookmark_id: BookmarkId::new(),
            format: RedexFormat::Javascript,
            creator_id: UserId::new(),
            created_at: Time::now_utc(),
            deleted_at: None,
            latest_deploy: None,
            permissions: vec![],
            handlers: vec![],
        }
    }

    fn sample_eval(redex_id: RedexId) -> Eval {
        let now = Time::now_utc();
        Eval {
            id: EvalId::new(),
            redex_id,
            deploy_id: DeployId::new(),
            created_at: now,
            started_at: Some(now),
            result: None,
            input: EvalInputSummary::Extraction,
        }
    }

    #[test]
    fn redex_broadcast_gating_drops_unauthorized_and_never_forwards_runs() {
        let redex = sample_redex();
        let channel_id = redex.channel_id;
        let redex_id = redex.id;
        let eval = sample_eval(redex_id);

        assert!(
            redex_sync_to_dispatch(
                MessageSync::ScriptCreate {
                    script: redex.clone()
                },
                false
            )
            .is_none()
        );
        assert!(
            redex_sync_to_dispatch(
                MessageSync::ScriptUpdate {
                    script: redex.clone()
                },
                false
            )
            .is_none()
        );
        assert!(
            redex_sync_to_dispatch(
                MessageSync::ScriptDelete {
                    channel_id,
                    redex_id
                },
                false
            )
            .is_none()
        );

        assert!(matches!(
            redex_sync_to_dispatch(
                MessageSync::ScriptCreate {
                    script: redex.clone()
                },
                true
            ),
            Some(Dispatch::Redex(DispatchRedex::RedexCreate(_)))
        ));
        assert!(matches!(
            redex_sync_to_dispatch(MessageSync::ScriptUpdate { script: redex }, true),
            Some(Dispatch::Redex(DispatchRedex::RedexUpdate(_)))
        ));
        assert!(matches!(
            redex_sync_to_dispatch(
                MessageSync::ScriptDelete {
                    channel_id,
                    redex_id
                },
                true
            ),
            Some(Dispatch::Redex(DispatchRedex::RedexDelete(_)))
        ));

        assert!(
            redex_sync_to_dispatch(
                MessageSync::ScriptRunCreate {
                    channel_id,
                    run: eval.clone()
                },
                true,
            )
            .is_none()
        );
        assert!(
            redex_sync_to_dispatch(
                MessageSync::ScriptRunUpdate {
                    channel_id,
                    run: eval
                },
                true,
            )
            .is_none()
        );
    }
}
