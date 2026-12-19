use std::time::Duration;

use futures::channel::mpsc::{self as wire, UnboundedReceiver, UnboundedSender};
use lamprey::v2::types::sync::{
    stream::hello,
    transport::{Encoding, Version, webtransport::Params},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::*;
use crate::v2::codec::Codec;

fn connect() -> (
    WebsocketTransport,
    UnboundedSender<Message>,
    UnboundedReceiver<Message>,
) {
    let (client, source) = wire::unbounded();
    let (sink, server) = wire::unbounded();
    let transport = WebsocketTransport::start(sink.sink_map_err(axum::Error::new), source.map(Ok));
    (transport, client, server)
}

fn binary(bytes: &[u8]) -> Message {
    Message::binary(bytes.to_vec())
}

#[tokio::test]
async fn interleaved_streams_read_and_close_independently() {
    let (mut transport, client, mut server) = connect();
    for packet in [
        binary(&[0, 0x80, 2, 3, 4]),
        binary(&[0, 0, 0, 0, 0]),
        Message::Ping(Bytes::new()),
        binary(&[1, 0x80, 2, 3, 4, 7, 8, 9]),
        binary(&[1, 0, 0, 0, 0, 5]),
        Message::Pong(Bytes::new()),
        binary(&[1, 0x80, 2, 3, 4]),
        binary(&[1, 0x80, 2, 3, 4, 10]),
        binary(&[2, 0x80, 2, 3, 4]),
    ] {
        client.unbounded_send(packet).unwrap();
    }
    let mut a = transport.next().await.unwrap();
    let mut b = transport.next().await.unwrap();
    assert_eq!(a.read_u8().await.unwrap(), 7);
    assert_eq!(b.read_u8().await.unwrap(), 5);
    let mut rest = Vec::new();
    a.read_to_end(&mut rest).await.unwrap();
    assert_eq!(rest, [8, 9, 10]);
    assert_eq!(
        a.write_u8(1).await.unwrap_err().kind(),
        ErrorKind::BrokenPipe
    );
    a.shutdown().await.unwrap();
    a.shutdown().await.unwrap();
    drop(a);
    assert_eq!(server.next().await.unwrap(), binary(&[2, 0x80, 2, 3, 4]));

    b.write_all(b"ab").await.unwrap();
    drop(b);
    assert_eq!(
        server.next().await.unwrap(),
        binary(&[1, 0, 0, 0, 0, b'a', b'b'])
    );
    assert_eq!(server.next().await.unwrap(), binary(&[2, 0, 0, 0, 0]));
    client.unbounded_send(Message::Close(None)).unwrap();
    assert!(transport.next().await.is_none());
}

#[tokio::test]
async fn carries_v2_frames_across_message_boundaries() {
    let (mut transport, client, mut server) = connect();
    client.unbounded_send(binary(&[0, 0, 0, 0, 1])).unwrap();
    let mut stream = transport.next().await.unwrap();
    // The header, a split Initial, and a Command in the same Data as its tail.
    let initial = br#"{"op":"Identify","token":"test","properties":{}}"#;
    let pong = br#"{"op":"Pong"}"#;
    client
        .unbounded_send(binary(&[1, 0, 0, 0, 1, 0, 0, 0]))
        .unwrap();
    let mut tail = vec![1, 0, 0, 0, 1, 0, initial.len() as u8];
    tail.extend(initial);
    tail.extend((pong.len() as u32).to_be_bytes());
    tail.extend(pong);
    client.unbounded_send(binary(&tail)).unwrap();
    assert_eq!(stream.read_u8().await.unwrap(), 0);
    let codec = Codec::<hello::Protocol>::new(Params {
        version: Version::V2,
        encoding: Encoding::Json,
        compression: None,
    });
    let (init, mut framed) = codec.accept(stream).await.unwrap();
    assert!(matches!(init, hello::Initial::Identify(_)));
    assert!(matches!(
        framed.next().await,
        Some(Ok(hello::Command::Pong))
    ));
    framed.send(hello::Event::Ping).await.unwrap();
    assert_eq!(
        server.next().await.unwrap(),
        binary(b"\x01\0\0\0\x01\0\0\0\x0d{\"op\":\"Ping\"}")
    );
}

#[tokio::test]
async fn split_large_writes_and_fail_pending_flush_on_disconnect() {
    let (mut transport, client, mut server) = connect();
    client.unbounded_send(binary(&[0, 0, 0, 0, 1])).unwrap();
    let mut stream = transport.next().await.unwrap();
    stream
        .write_all(&vec![42; MAX_MESSAGE_SIZE - HEADER + 1])
        .await
        .unwrap();
    stream.flush().await.unwrap();
    assert_eq!(
        server.next().await.unwrap().into_data().len(),
        MAX_MESSAGE_SIZE
    );
    assert_eq!(server.next().await.unwrap(), binary(&[1, 0, 0, 0, 1, 42]));
    drop(server);
    stream.write_u8(1).await.unwrap();
    assert_eq!(
        stream.flush().await.unwrap_err().kind(),
        ErrorKind::BrokenPipe
    );
    assert!(transport.next().await.is_none());
    assert_eq!(stream.read(&mut [0]).await.unwrap(), 0);
}

#[tokio::test]
async fn rejects_invalid_envelopes_and_duplicate_opens() {
    for (packet, expected) in [
        (binary(&[0, 1]), close_code::PROTOCOL),
        (binary(&[3, 0, 0, 0, 0]), close_code::PROTOCOL),
        (binary(&[0, 0, 0, 0, 0, 1]), close_code::PROTOCOL),
        (binary(&[2, 0, 0, 0, 0, 1]), close_code::PROTOCOL),
        (binary(&[0, 0, 0, 0, 1]), close_code::PROTOCOL),
        (Message::text("hi"), close_code::UNSUPPORTED),
        (
            Message::binary(vec![0; MAX_MESSAGE_SIZE + 1]),
            close_code::SIZE,
        ),
    ] {
        let (mut transport, client, mut server) = connect();
        client.unbounded_send(binary(&[0, 0, 0, 0, 1])).unwrap();
        let mut stream = transport.next().await.unwrap();
        client.unbounded_send(packet).unwrap();
        let Some(Message::Close(Some(frame))) = server.next().await else {
            panic!()
        };
        assert_eq!(frame.code, expected);
        assert!(transport.next().await.is_none());
        assert_eq!(stream.read(&mut [0]).await.unwrap(), 0);
    }
}

#[tokio::test]
async fn unread_stream_cannot_grow_without_bound_or_stall_the_driver() {
    let (mut transport, client, mut server) = connect();
    client.unbounded_send(binary(&[0, 0, 0, 0, 1])).unwrap();
    let _stream = transport.next().await.unwrap();
    for _ in 0..=INBOX_SIZE {
        client.unbounded_send(binary(&[1, 0, 0, 0, 1, 1])).unwrap();
    }
    let reply = tokio::time::timeout(Duration::from_secs(2), server.next())
        .await
        .unwrap();
    assert!(matches!(reply, Some(Message::Close(Some(frame))) if frame.code == close_code::POLICY));
}

#[tokio::test]
async fn dropping_transport_cancels_the_socket_and_accepted_streams() {
    let (mut transport, client, mut server) = connect();
    client.unbounded_send(binary(&[0, 0, 0, 0, 1])).unwrap();
    let mut stream = transport.next().await.unwrap();
    drop(transport);
    tokio::time::timeout(Duration::from_secs(2), async {
        assert!(server.next().await.is_none());
        assert_eq!(stream.read(&mut [0]).await.unwrap(), 0);
        assert_eq!(
            stream.write_u8(1).await.unwrap_err().kind(),
            ErrorKind::BrokenPipe
        );
    })
    .await
    .unwrap();
}
