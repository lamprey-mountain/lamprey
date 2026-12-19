//! One binary websocket message per envelope: opcode (u8), stream id (u32,
//! big endian), then the payload. Clients open streams (0). Data (1) carries
//! arbitrary chunks of the same byte stream as WebTransport, *not* necessarily
//! whole codec frames. Close (2) has no payload. Use a fresh id until both
//! ends have closed the stream. Up to 64 streams may be open, with up to
//! 64 KiB of data per message and 16 queued messages per stream. There is
//! no per-stream flow control, so exceeding a limit closes the connection.

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::io::{self, ErrorKind};
use std::pin::Pin;
use std::task::{Context, Poll, ready};

use axum::extract::ws::{CloseFrame, Message, WebSocket, close_code};
use bytes::{Buf, BufMut, Bytes, BytesMut};
use futures::{FutureExt, Sink, SinkExt, Stream, StreamExt};
use lamprey::v2::types::sync::transport::websocket::Envelope;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::{mpsc, oneshot};

use super::Transport;

const OPEN: u8 = 0;
const DATA: u8 = 1;
const CLOSE: u8 = 2;
const HEADER: usize = 5;
const MAX_STREAMS: usize = 64;
const INBOX_SIZE: usize = 16;

/// Set `WebSocketUpgrade::max_message_size` to this limit before upgrading.
pub const MAX_MESSAGE_SIZE: usize = HEADER + 64 * 1024;

/// Multiplex client-initiated v2 streams over an upgraded websocket.
pub struct WebsocketTransport {
    incoming: mpsc::Receiver<WebsocketStream>,
}

/// One ordered, bidirectional sync stream. Shutdown or drop sends Close.
pub struct WebsocketStream {
    id: u32,
    inbox: mpsc::Receiver<Bytes>,
    chunk: Bytes,
    outgoing: Option<mpsc::Sender<Write>>,
    pending: Option<oneshot::Receiver<()>>,
}

struct Write {
    id: u32,
    message: Message,
    close: bool,
    flushed: oneshot::Sender<()>,
}

impl WebsocketTransport {
    pub fn new(socket: WebSocket) -> Self {
        let (sink, source) = socket.split();
        Self::start(sink, source)
    }

    fn start(
        sink: impl Sink<Message, Error = axum::Error> + Unpin + Send + 'static,
        source: impl Stream<Item = Result<Message, axum::Error>> + Unpin + Send + 'static,
    ) -> Self {
        let (tx, incoming) = mpsc::channel(MAX_STREAMS);
        // Drive the socket even when the caller is using an accepted stream
        // and isn't polling for the next one. Dropping the transport cancels
        // the driver, including a blocked socket write.
        tokio::spawn(async move {
            tokio::select! {
                _ = tx.closed() => {}
                result = drive(sink, source, &tx) => {
                    if let Err(err) = result {
                        tracing::debug!(%err, "sync websocket closed");
                    }
                }
            }
        });
        Self { incoming }
    }
}

impl Transport for WebsocketTransport {
    type TransportStream = WebsocketStream;
}

impl Stream for WebsocketTransport {
    type Item = WebsocketStream;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.incoming.poll_recv(cx)
    }
}

impl AsyncRead for WebsocketStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        if self.chunk.is_empty() {
            let Some(chunk) = ready!(self.inbox.poll_recv(cx)) else {
                return Poll::Ready(Ok(()));
            };
            self.chunk = chunk;
        }
        let len = buf.remaining().min(self.chunk.len());
        buf.put_slice(&self.chunk.split_to(len));
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for WebsocketStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        ready!(self.as_mut().poll_flush(cx))?;
        if self.inbox.is_closed() || self.outgoing.is_none() {
            return Poll::Ready(Err(ErrorKind::BrokenPipe.into()));
        }
        let len = buf.len().min(MAX_MESSAGE_SIZE - HEADER);
        if len != 0 {
            self.enqueue(DATA, &buf[..len])?;
        }
        Poll::Ready(Ok(len))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if let Some(rx) = &mut self.pending {
            let result = ready!(rx.poll_unpin(cx));
            self.pending = None;
            result.map_err(|_| ErrorKind::BrokenPipe)?;
        }
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(self.as_mut().poll_flush(cx))?;
        if self.outgoing.is_some() {
            self.enqueue(CLOSE, &[])?;
        }
        self.poll_flush(cx)
    }
}

impl WebsocketStream {
    fn enqueue(&mut self, op: u8, data: &[u8]) -> io::Result<()> {
        let tx = self.outgoing.as_ref().ok_or(ErrorKind::BrokenPipe)?;
        let mut bytes = BytesMut::with_capacity(HEADER + data.len());
        bytes.put_u8(op);
        bytes.put_u32(self.id);
        bytes.extend_from_slice(data);
        let (flushed, rx) = oneshot::channel();
        tx.try_send(Write {
            id: self.id,
            message: Message::Binary(bytes.freeze()),
            close: op == CLOSE,
            flushed,
        })
        .map_err(|_| ErrorKind::BrokenPipe)?;
        self.pending = Some(rx);
        if op == CLOSE {
            self.outgoing = None;
        }
        Ok(())
    }
}

impl Drop for WebsocketStream {
    fn drop(&mut self) {
        if self.outgoing.is_some() {
            let _ = self.enqueue(CLOSE, &[]);
        }
    }
}

async fn drive(
    mut sink: impl Sink<Message, Error = axum::Error> + Unpin,
    mut source: impl Stream<Item = Result<Message, axum::Error>> + Unpin,
    incoming: &mpsc::Sender<WebsocketStream>,
) -> Result<(), axum::Error> {
    // One unflushed write and one (possibly implicit) Close per live id.
    // Keep a slot after peer Close until the local Close has been sent so
    // queued writes can never reach a different stream reusing that id.
    let (outgoing, mut writes) = mpsc::channel::<Write>(2 * MAX_STREAMS);
    let mut streams = HashMap::new();
    let (code, reason) = loop {
        let message = tokio::select! {
            Some(write) = writes.recv() => {
                if write.close {
                    streams.remove(&write.id);
                } else if !matches!(streams.get(&write.id), Some(Some(_))) {
                    continue;
                }
                sink.send(write.message).await?;
                let _ = write.flushed.send(());
                continue;
            }
            message = source.next() => message.transpose()?,
        };
        let bytes = match message {
            Some(Message::Binary(bytes)) => bytes,
            Some(Message::Ping(_) | Message::Pong(_)) => continue, // handled by axum
            Some(Message::Text(_)) => break (close_code::UNSUPPORTED, "expected binary envelope"),
            Some(Message::Close(_)) => return sink.flush().await, // flush axum's reply
            None => return Ok(()),
        };
        if bytes.len() > MAX_MESSAGE_SIZE {
            break (close_code::SIZE, "envelope too large");
        }
        match decode(bytes) {
            Some(Envelope::Open(id)) => {
                if streams.contains_key(&id) {
                    break (close_code::PROTOCOL, "duplicate stream id");
                }
                if streams.len() >= MAX_STREAMS {
                    break (close_code::POLICY, "too many streams");
                }
                let (tx, inbox) = mpsc::channel(INBOX_SIZE);
                streams.insert(id, Some(tx));
                let stream = WebsocketStream {
                    id,
                    inbox,
                    chunk: Bytes::new(),
                    outgoing: Some(outgoing.clone()),
                    pending: None,
                };
                if incoming.try_send(stream).is_err() {
                    return Ok(());
                }
            }
            Some(Envelope::Data(id, data)) => {
                // Data may cross a locally initiated Close. Don't let an
                // unread stream stall the socket or silently lose bytes.
                if let Some(Some(tx)) = streams.get(&id)
                    && !data.is_empty()
                    && let Err(mpsc::error::TrySendError::Full(data)) = tx.try_send(data)
                {
                    // A burst of small envelopes can fit in a single socket
                    // read. Give the consumer a turn before enforcing the cap.
                    tokio::task::yield_now().await;
                    if let Err(mpsc::error::TrySendError::Full(_)) = tx.try_send(data) {
                        break (close_code::POLICY, "stream receive buffer full");
                    }
                }
            }
            Some(Envelope::Close(id)) => {
                if let Some(tx) = streams.get_mut(&id) {
                    tx.take();
                }
            }
            None => break (close_code::PROTOCOL, "invalid envelope"),
        }
    };
    sink.send(Message::Close(Some(CloseFrame {
        code,
        reason: reason.into(),
    })))
    .await
}

fn decode(mut bytes: Bytes) -> Option<Envelope> {
    if bytes.len() < HEADER {
        return None;
    }
    let op = bytes.get_u8();
    let id = bytes.get_u32();
    match op {
        OPEN if bytes.is_empty() => Some(Envelope::Open(id)),
        DATA => Some(Envelope::Data(id, bytes)),
        CLOSE if bytes.is_empty() => Some(Envelope::Close(id)),
        _ => None,
    }
}
