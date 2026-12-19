use super::*;
use crate::database::SqliteDatabase;
use sqlx::sqlite::SqlitePoolOptions;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::mpsc,
    time::{Duration, timeout},
};
use uuid::Uuid;

#[tokio::test]
async fn rejected_profile_media_is_retried_without_clearing_the_previous_url() -> Result<()> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base: Url = format!("http://{}/", listener.local_addr()?).parse()?;
    let sdk = sdk::Client::builder()
        .api_url(base.clone())
        .sync_url(base.clone())
        .cdn_url(base)
        .token("test-token".to_owned().into())
        .without_cache()
        .build()
        .await?;
    let db = SqliteDatabase::new(SqlitePoolOptions::new().connect_lazy("sqlite::memory:")?);
    let (tx, _rx) = mpsc::channel(1);
    let client = LampreyClient::new(
        sdk.http(),
        BridgeHandle::new(Arc::new(db), tx),
        ChannelId::from(Uuid::now_v7()),
    );
    let user = UserId::from(Uuid::now_v7());
    let old = Some("https://example.org/old".to_owned());
    let mut cached = old.clone();
    let next = Some("https://example.org/new".to_owned());
    let reject = async {
        for _ in 0..2 {
            let (mut socket, _) = listener.accept().await?;
            let mut request = [0; 4096];
            let n = socket.read(&mut request).await?;
            assert!(String::from_utf8_lossy(&request[..n]).contains("/media"));
            socket.write_all(b"HTTP/1.1 413 Content Too Large\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await?;
        }
        Ok::<_, anyhow::Error>(())
    };
    let sync = async {
        for _ in 0..2 {
            let patch = client
                .sync_profile_media(user, "avatar", &mut cached, next.clone())
                .await;
            assert_eq!(patch, None);
            assert_eq!(cached, old);
        }
        Ok::<_, anyhow::Error>(())
    };
    timeout(Duration::from_secs(5), async {
        tokio::try_join!(reject, sync)
    })
    .await??;
    assert_eq!(
        client
            .sync_profile_media(user, "banner", &mut cached, old)
            .await,
        None
    );
    assert_eq!(
        client
            .sync_profile_media(user, "banner", &mut cached, None)
            .await,
        Some(None)
    );
    assert_eq!(cached, None);
    Ok(())
}
