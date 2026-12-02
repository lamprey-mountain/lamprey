use std::time::Duration;

use common::v1::types::error::{ApiError, ErrorCode};
use common::v1::types::federation::Hostname;
use common::v1::types::federation::signing::ServerKeySecret;
use moka::future::Cache;
use tokio::sync::RwLock;
use tracing::{debug, error};

use crate::prelude::*;
use crate::services::federation::signing::ValidatedKey;

pub mod import;
pub mod net;
pub mod signing;
pub mod sync;

#[derive(Debug, Clone)]
pub struct ServerInfo {
    pub api_url: url::Url,
    pub cdn_url: url::Url,
    pub keys: Vec<ValidatedKey>,
}

pub struct ServiceFederation {
    cache: Cache<Hostname, ServerInfo>,
    local_keys: RwLock<Vec<ServerKeySecret>>,
    globals: Globals,
}

impl ServiceFederation {
    pub fn new(globals: Globals) -> Self {
        let cache: Cache<Hostname, ServerInfo> = Cache::builder()
            .time_to_live(Duration::from_secs(3600))
            .time_to_idle(Duration::from_secs(1800))
            .max_capacity(1000) // NOTE: someone could theoretically spam subdomains and cause cache issues here
            .build();

        Self {
            cache,
            local_keys: RwLock::new(Vec::new()),
            globals,
        }
    }

    /// whether federation is enabled in config
    pub fn is_enabled(&self) -> bool {
        self.globals.config().federation.enabled
    }

    /// return an error if federation is disabled in config
    pub fn ensure_enabled(&self) -> Result<()> {
        if !self.is_enabled() {
            return Err(Error::ApiError(ApiError::with_message(
                ErrorCode::Unimplemented,
                "federation is disabled".to_string(),
            )));
        }
        Ok(())
    }

    /// start background tasks for key rotation
    pub fn start_background_tasks(&self) {
        if !self.is_enabled() {
            debug!("federation is disabled, skipping background tasks");
            return;
        }

        let state = self.globals.clone();
        tokio::spawn(async move {
            let srv = state.services();

            if let Err(err) = srv.federation.load_local_keys().await {
                error!("failed to load local federation keys: {err:?}");
            }
            if let Err(err) = srv.federation.regenerate_keys().await {
                error!("failed to regenerate federation keys: {err:?}");
            }

            let mut interval = tokio::time::interval(Duration::from_secs(10));
            loop {
                interval.tick().await;
                if let Err(err) = srv.federation.regenerate_keys().await {
                    error!("failed to regenerate federation keys: {err:?}");
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use common::v1::types::federation::{RemoteReq, ServerSyncRequest};
    use common::v1::types::{MediaId, UserId};
    use kerosene_core::config::Config;

    fn test_config(federation_enabled: bool) -> Config {
        serde_json::from_value(serde_json::json!({
            "rust_log": "info",
            "database_url": "postgres://user:pass@localhost:5432/chat",
            "api_url": "https://example.com",
            "cdn_url": "https://cdn.example.com",
            "html_url": "https://example.com",
            "federation": {
                "enabled": federation_enabled,
                "hostname": "example.com"
            },
            "blobs": { "type": "fs", "data_dir": "/tmp/blobs" },
            "oauth_provider": {},
            "http": { "contact": "admin@example.com" },
            "smtp": {
                "username": "system@example.com",
                "password": "secret",
                "host": "mail.example.com",
                "from": "system@example.com"
            }
        }))
        .expect("valid test config")
    }

    fn assert_disabled<T: std::fmt::Debug>(res: Result<T>) {
        match res {
            Err(Error::ApiError(err)) => {
                assert_eq!(err.code, ErrorCode::Unimplemented);
                assert_eq!(err.message, "federation is disabled");
            }
            other => panic!("expected federation disabled ApiError, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn disabled_federation_blocks_service_entrypoints_and_background_tasks() {
        let owned = Globals::new_for_test(test_config(false));
        let globals = owned.handle();
        let fed = &globals.services().federation;
        let host = Hostname::new("remote.example.com".to_string()).unwrap();

        assert!(!fed.is_enabled());
        assert_disabled(fed.ensure_enabled());
        assert_disabled(fed.fetch_server_info(&host).await);
        assert_disabled(fed.fetch_keys(&host).await);
        assert_disabled(fed.ping(host.clone()).await);
        assert_disabled(fed.connect(host.clone()).await);
        assert_disabled(fed.handle_sync(ServerSyncRequest { events: vec![] }).await);
        assert_disabled(fed.import_user(UserId::new(), &host).await);
        assert_disabled(
            fed.import_media(RemoteReq {
                origin_id: MediaId::new(),
                hostname: host,
            })
            .await,
        );
        assert_disabled(fed.load_local_keys().await);
        assert_disabled(fed.regenerate_keys().await);

        fed.start_background_tasks();
        tokio::task::yield_now().await;
        assert!(fed.get_all_local_keys().await.is_empty());
    }

    #[tokio::test]
    async fn enabled_federation_passes_enabled_check() {
        let owned = Globals::new_for_test(test_config(true));
        let globals = owned.handle();
        let fed = &globals.services().federation;

        assert!(fed.is_enabled());
        assert!(fed.ensure_enabled().is_ok());
    }
}
