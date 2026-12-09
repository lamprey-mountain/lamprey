use crate::prelude::*;

use common::v1::types::voice::messages::{SfuCommand, SfuEvent};
use futures_util::{SinkExt, StreamExt};
use lamprey_backend_core::config::{Config, ConfigVoice};
use std::time::{Duration, Instant};
use tokio::sync::{
    broadcast,
    mpsc::{self, UnboundedSender},
};
use tokio_stream::wrappers::{BroadcastStream, errors::BroadcastStreamRecvError};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, protocol::Message},
};
use tracing::{debug, error, info, trace, warn};
use url::Url;

/// minimum connection lifetime before resetting reconnect backoff
const MIN_HEALTHY_CONNECTION: Duration = Duration::from_secs(5);

/// a connection to the api server
pub struct BackendConnection {
    rpc_url: Url,
    voice: ConfigVoice,
    event_rx: mpsc::UnboundedReceiver<SfuEvent>,
    command_broadcast: broadcast::Sender<SfuCommand>,
}

/// a way to send events to the api server
#[derive(Clone)]
pub struct BackendHandle {
    event_tx: UnboundedSender<SfuEvent>,
    command_broadcast: broadcast::Sender<SfuCommand>,
}

enum ConnectionExit {
    Disconnected,
    Shutdown,
}

impl BackendConnection {
    /// prepare a backend connection and its handle without dialing yet
    ///
    /// callers should subscribe to [`BackendHandle::subscribe`] and initialize shards before
    /// calling [`Self::spawn`] so initial backend commands are not dropped.
    pub fn new(config: Config) -> Result<(Self, BackendHandle)> {
        let voice = config
            .voice
            .ok_or_else(|| Error::Config("voice config required".into()))?;
        let rpc_url = build_rpc_url(&config.api_url)?;

        let (event_tx, event_rx) = mpsc::unbounded_channel::<SfuEvent>();
        let (command_broadcast, _) = broadcast::channel(1024);

        let me = Self {
            rpc_url,
            voice,
            event_rx,
            command_broadcast: command_broadcast.clone(),
        };

        let handle = BackendHandle {
            event_tx,
            command_broadcast,
        };

        Ok((me, handle))
    }

    /// spawn the background reconnect loop for this backend connection
    pub fn spawn(self) -> tokio::task::JoinHandle<()> {
        tokio::spawn(self.run())
    }

    pub async fn connect(config: Config) -> Result<BackendHandle> {
        let (me, handle) = Self::new(config)?;
        me.spawn();
        Ok(handle)
    }

    async fn run(mut self) {
        let mut backoff = 1u64;
        loop {
            match self.reconnect(&mut backoff).await {
                Ok(ConnectionExit::Shutdown) => break,
                Ok(ConnectionExit::Disconnected) => {
                    warn!("Disconnected from backend. Reconnecting with backoff.");
                }
                Err(e) => error!("Backend connection error: {}. Retrying with backoff.", e),
            }

            let jitter = rand::random::<u64>() % 3;
            tokio::time::sleep(Duration::from_secs(backoff + jitter)).await;
            backoff = std::cmp::min(backoff * 2, 30);
        }
    }

    async fn reconnect(&mut self, backoff: &mut u64) -> Result<ConnectionExit> {
        let mut request = self.rpc_url.as_str().into_client_request()?;
        let auth_header = format!(
            "Server {}",
            self.voice
                .token
                .load()
                .map_err(|err| Error::InvalidAuthToken(err.to_string()))?
        )
        .try_into()
        .map_err(|e| Error::InvalidAuthToken(format!("{e}")))?;
        request.headers_mut().insert("Authorization", auth_header);

        info!("Connecting to backend websocket...");
        let (ws_stream, _) = connect_async(request).await?;
        let connected_at = Instant::now();
        info!("Connected to backend websocket");

        let (mut ws_tx, mut ws_rx) = ws_stream.split();

        let result = loop {
            tokio::select! {
                event = self.event_rx.recv() => {
                    let Some(event) = event else {
                        info!("Backend event channel closed, stopping backend connection");
                        break Ok(ConnectionExit::Shutdown);
                    };
                    let json = match serde_json::to_string(&event) {
                        Ok(j) => j,
                        Err(e) => { error!("Failed to serialize event: {}", e); continue; }
                    };
                    if let Err(e) = ws_tx.send(Message::text(json)).await {
                        error!("Failed to send message to backend: {}", e);
                        break Err(Error::Channel(format!("Failed to send message to backend: {e}")));
                    }
                }
                msg = ws_rx.next() => {
                    let Some(msg) = msg else {
                        info!("Backend websocket stream ended");
                        break Ok(ConnectionExit::Disconnected);
                    };
                    match msg {
                        Ok(Message::Text(t)) => {
                            match serde_json::from_str::<SfuCommand>(&t) {
                                Ok(cmd) => {
                                    trace!("got SfuCommand: {cmd:#?}");
                                    let _ = self.command_broadcast.send(cmd);
                                }
                                Err(e) => error!("Failed to deserialize command: {}", e),
                            }
                        }
                        Ok(Message::Ping(payload)) => {
                            if let Err(e) = ws_tx.send(Message::Pong(payload)).await {
                                error!("Failed to send pong to backend: {}", e);
                                break Err(Error::Channel(format!("Failed to send pong to backend: {e}")));
                            }
                        }
                        Ok(Message::Close(_)) => {
                            info!("Backend websocket closed");
                            break Ok(ConnectionExit::Disconnected);
                        }
                        Ok(_) => {}
                        Err(e) => break Err(e.into()),
                    }
                }
            }
        };

        if connected_at.elapsed() >= MIN_HEALTHY_CONNECTION {
            *backoff = 1;
        }

        result
    }
}

impl BackendHandle {
    #[cfg(test)]
    pub(crate) fn test_pair() -> (Self, mpsc::UnboundedReceiver<SfuEvent>) {
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let (command_broadcast, _) = broadcast::channel(16);
        (
            Self {
                event_tx,
                command_broadcast,
            },
            event_rx,
        )
    }

    pub fn send(&self, event: SfuEvent) -> Result<()> {
        debug!("send sfu event {event:?}");
        self.event_tx
            .send(event)
            .map_err(|e| Error::Channel(format!("Failed to queue event: {e}")))
    }

    pub fn subscribe(&self) -> impl Stream<Item = SfuCommand> + Send + 'static {
        BroadcastStream::new(self.command_broadcast.subscribe()).filter_map(|r| async move {
            match r {
                Ok(cmd) => Some(cmd),
                Err(BroadcastStreamRecvError::Lagged(skipped)) => {
                    error!(
                        skipped,
                        "Backend command subscriber lagged and dropped commands"
                    );
                    None
                }
            }
        })
    }
}

fn build_rpc_url(api_url: &Url) -> Result<Url> {
    let mut url = api_url.clone();
    let ws_scheme = match url.scheme() {
        "http" | "ws" => "ws",
        "https" | "wss" => "wss",
        other => {
            return Err(Error::Config(format!(
                "unsupported api_url scheme for voice rpc: {other}"
            )));
        }
    };
    url.set_scheme(ws_scheme)
        .map_err(|()| Error::Config(format!("failed to set ws scheme on {api_url}")))?;

    {
        let mut segments = url
            .path_segments_mut()
            .map_err(|()| Error::Config(format!("api_url cannot be a base: {api_url}")))?;
        segments.pop_if_empty();
        segments.extend(["api", "v1", "internal", "rpc"]);
    }
    url.set_query(None);
    url.set_fragment(None);

    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_rpc_url_converts_schemes_without_corrupting_host() {
        let http = Url::parse("http://http-api.example.com:4000").unwrap();
        assert_eq!(
            build_rpc_url(&http).unwrap().as_str(),
            "ws://http-api.example.com:4000/api/v1/internal/rpc"
        );

        let https = Url::parse("https://https.example.com/").unwrap();
        assert_eq!(
            build_rpc_url(&https).unwrap().as_str(),
            "wss://https.example.com/api/v1/internal/rpc"
        );
    }

    #[test]
    fn build_rpc_url_preserves_path_prefix_with_or_without_trailing_slash() {
        let no_slash = Url::parse("https://example.com/lamprey").unwrap();
        assert_eq!(
            build_rpc_url(&no_slash).unwrap().as_str(),
            "wss://example.com/lamprey/api/v1/internal/rpc"
        );

        let with_slash = Url::parse("https://example.com/lamprey/").unwrap();
        assert_eq!(
            build_rpc_url(&with_slash).unwrap().as_str(),
            "wss://example.com/lamprey/api/v1/internal/rpc"
        );
    }

    #[test]
    fn build_rpc_url_rejects_unsupported_schemes() {
        let ftp = Url::parse("ftp://example.com/").unwrap();
        assert!(build_rpc_url(&ftp).is_err());
    }
}
