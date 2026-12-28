use std::{sync::Arc, time::Duration};

use common::v1::types::embed::Embed;
use common::v1::types::{MessageAttachmentType, MessageSync, MessageType, UserId, unfurl};
use common::v2::types::media::{MediaCreate, MediaCreateSource};
use lamprey_unfurl::util::EmbedMedia;
use lamprey_unfurl::{
    DirectMediaPlugin, JsonLdPlugin, MicrodataPlugin, OpengraphPlugin, Unfurler, WikipediaPlugin,
    YouTubePlugin,
};
use moka::future::Cache;
use tokio::sync::{Mutex, Notify, broadcast};
use tokio::task::JoinHandle;
use tracing::instrument::WithSubscriber;
use tracing::{debug, error, info, warn};
use tracing_subscriber::layer::SubscriberExt;
use url::Url;

use crate::prelude::*;
use crate::services::media::Import;
use crate::types::{DbMessageUpdate, MediaLinkType, MessageRef};

/// how long can embeds be reused for
const MAX_EMBED_AGE: Duration = Duration::from_secs(60 * 5);

/// fallback poll interval for worker 0 when idle
const IDLE_POLL_INTERVAL: Duration = Duration::from_secs(30);

/// backoff delay after a worker error
const ERROR_BACKOFF: Duration = Duration::from_secs(5);

pub struct ServiceEmbed {
    state: Globals,
    unfurler: Arc<Unfurler>,
    cache: Cache<Url, Embed>,
    stop: broadcast::Sender<()>,
    notify: Arc<Notify>,
    workers: Mutex<Vec<JoinHandle<()>>>,
}

impl ServiceEmbed {
    pub fn new(state: Globals) -> Self {
        let (tx, _) = broadcast::channel(1);
        let unfurler = Arc::new(
            Unfurler::builder()
                .client_config(|builder| {
                    builder
                        .timeout(std::time::Duration::from_secs(15))
                        .connect_timeout(std::time::Duration::from_secs(5))
                        .user_agent(
                            state
                                .config()
                                .user_agent_header_value()
                                .expect("should always be valid user agent"),
                        )
                })
                .add_plugin(WikipediaPlugin::default())
                .add_plugin(YouTubePlugin::default())
                .add_plugin(DirectMediaPlugin::default())
                .add_plugin(OpengraphPlugin::default())
                .add_plugin(JsonLdPlugin::default())
                .add_plugin(MicrodataPlugin::default())
                .build()
                .expect("failed to build unfurler"),
        );

        Self {
            state,
            unfurler,
            cache: Cache::builder()
                .max_capacity(1000)
                .time_to_live(MAX_EMBED_AGE)
                .build(),
            stop: tx,
            notify: Arc::new(Notify::new()),
            workers: Mutex::new(Vec::new()),
        }
    }

    pub async fn start_workers(&self) {
        let mut workers_guard = self.workers.lock().await;
        if !workers_guard.is_empty() {
            warn!("embed workers already started");
            return;
        }
        for i in 0..self.state.config().http.max_parallel_jobs {
            let state = self.state.clone();
            let notify = self.notify.clone();
            let mut stop = self.stop.subscribe();
            let is_primary = i == 0;
            workers_guard.push(tokio::spawn(async move {
                info!("starting embed worker {i}");
                loop {
                    if !matches!(stop.try_recv(), Err(broadcast::error::TryRecvError::Empty)) {
                        info!("stopping embed worker {i}");
                        break;
                    }

                    match Self::worker(&state).await {
                        Ok(true) => {
                            notify.notify_one();
                            continue;
                        }
                        Ok(false) => {}
                        Err(e) => {
                            error!("embed worker failed: {e:?}");
                            tokio::select! {
                                _ = stop.recv() => {
                                    info!("stopping embed worker {i}");
                                    break;
                                }
                                _ = tokio::time::sleep(ERROR_BACKOFF) => continue,
                            }
                        }
                    }

                    if is_primary {
                        tokio::select! {
                            _ = stop.recv() => {
                                info!("stopping embed worker {i}");
                                break;
                            }
                            _ = notify.notified() => {}
                            _ = tokio::time::sleep(IDLE_POLL_INTERVAL) => {}
                        }
                    } else {
                        tokio::select! {
                            _ = stop.recv() => {
                                info!("stopping embed worker {i}");
                                break;
                            }
                            _ = notify.notified() => {}
                        }
                    }
                }
            }));
        }
    }

    pub async fn stop(self) {
        if self.stop.send(()).is_err() {
            warn!("no embed workers to stop");
        }
        let workers = self.workers.into_inner();
        for worker in workers {
            if let Err(e) = worker.await {
                error!("failed to stop embed worker: {e:?}");
            }
        }
    }

    pub fn purge_cache(&self) {
        self.cache.invalidate_all();
    }

    #[tracing::instrument(name = "embed.worker", skip_all, err)]
    async fn worker(state: &Globals) -> Result<bool> {
        let mut txn = state.begin().await?;
        let Some(job) = txn.url_embed_queue_claim().await? else {
            txn.rollback().await?;
            return Ok(false);
        };

        let url: Url = job.url.parse()?;

        let embed = match state
            .services()
            .embed
            .cache
            .try_get_with(url.clone(), async {
                debug!("generating embed for {}", url);
                state
                    .services()
                    .embed
                    .generate_inner(job.user_id.into(), url)
                    .await
                    .map_err(Arc::new)
            })
            .await
        {
            Ok(embed) => embed,
            Err(e_arc) => {
                if let Err(e) = txn.url_embed_queue_finish(job.id, None).await {
                    error!("failed to finish url embed queue job with error: {e:?}");
                }
                txn.commit().await?;
                return Err(e_arc.fake_clone());
            }
        };

        if let Err(e) = txn.url_embed_queue_finish(job.id, Some(&embed)).await {
            error!("failed to finish url embed queue job: {e:?}");
        }
        txn.commit().await?;

        if let Err(e) = Self::attach_embed(
            state,
            job.message_ref.map(|v| serde_json::from_value(v).unwrap()),
            Some(job.user_id.into()),
            embed,
        )
        .await
        {
            error!("failed to attach embed: {e:?}");
        }
        Ok(true)
    }

    #[tracing::instrument(
        name = "embed.queue",
        skip_all,
        fields(
            url.host = url.host_str().unwrap_or(""),
            url.path = url.path(),
            user_id = ?user_id,
        ),
        err,
    )]
    pub async fn queue(
        &self,
        message_ref: Option<MessageRef>,
        user_id: Option<UserId>,
        url: Url,
    ) -> Result<()> {
        if let Some(embed) = self.cache.get(&url).await {
            if let Some(message_ref) = message_ref {
                info!(
                    "reuse embed message: version_id = {} url = {:?}",
                    message_ref.version_id,
                    url.as_str()
                );
                if let Err(e) =
                    Self::attach_embed(&self.state, Some(message_ref), user_id, embed).await
                {
                    error!("failed to attach embed from cache: {e:?}");
                }
            }
            return Ok(());
        }

        let mut txn = self.state.begin().await?;
        txn.url_embed_queue_insert(message_ref, user_id, url.to_string())
            .await?;
        txn.commit().await?;
        self.notify.notify_one();

        Ok(())
    }

    /// Unfurl a single URL without logging
    #[tracing::instrument(
        name = "embed.unfurl",
        skip_all,
        fields(url.host = url.host_str().unwrap_or(""), url.path = url.path()),
        err,
    )]
    pub async fn unfurl(
        &self,
        url: &Url,
    ) -> crate::Result<Vec<lamprey_unfurl::unfurler::EmbedGeneration>> {
        self.unfurler
            .unfurl(url)
            .await
            .map_err(|e| Error::UrlEmbedOther(e.to_string()))
    }

    /// Unfurl a single URL and return logs
    #[tracing::instrument(
        name = "embed.unfurl.with_logs",
        skip_all,
        fields(url.host = url.host_str().unwrap_or(""), url.path = url.path()),
        err,
    )]
    pub async fn unfurl_with_logs(
        &self,
        url: &Url,
    ) -> crate::Result<(
        Vec<lamprey_unfurl::unfurler::EmbedGeneration>,
        Vec<unfurl::log::Entry>,
    )> {
        // TODO: move log capturing logic into unfurling crate
        let layer = lamprey_unfurl::logging::DebugLayer::new();
        let subscriber = tracing_subscriber::Registry::default().with(layer.clone());

        let generations = self
            .unfurler
            .unfurl(url)
            .with_subscriber(subscriber)
            .await
            .map_err(|e| Error::UrlEmbedOther(e.to_string()))?;

        Ok((generations, layer.take_entries()))
    }

    #[tracing::instrument(
        name = "embed.generate",
        skip_all,
        fields(
            user_id = %user_id,
            url.host = url.host_str().unwrap_or(""),
            url.path = url.path(),
        ),
        err,
    )]
    pub(crate) async fn generate_inner(&self, user_id: UserId, url: Url) -> Result<Embed> {
        // Use unfurler to generate embed
        let mut generations = self.unfurl(&url).await?;

        // Take first generation (unfurler may return multiple)
        let mut generation = generations
            .pop()
            .ok_or(Error::UrlEmbedOther("No embed generated".into()))?;

        // Resolve pending media
        let srv = self.state.services();
        let futures = generation.pending_media().into_iter().map(|p| {
            let srv = srv.clone();
            async move {
                let import = Import::new(user_id).merge(MediaCreate {
                    alt: p.alt,
                    strip_exif: false,
                    source: MediaCreateSource::Download {
                        filename: None,
                        size: None,
                        source_url: p.url.clone(),
                    },
                });
                let mut item = srv.media.import_from_url(import, &p.url).await?;
                let media = item.ready().await;
                Result::Ok((
                    p.placeholder_media_id,
                    EmbedMedia::Finished((*media).clone()),
                ))
            }
        });

        for media in futures::future::join_all(futures).await {
            match media {
                Ok((id, media)) => {
                    generation.update_media(id, media);
                }
                Err(err) => {
                    debug!("failed to fetch media: {err}");
                }
            }
        }

        // Convert to final embed
        let embed = generation.into_embed();

        debug!("done! {:?}", embed);
        Ok(embed)
    }

    async fn attach_embed(
        state: &Globals,
        message_ref: Option<MessageRef>,
        user_id: Option<UserId>,
        embed: Embed,
    ) -> Result<()> {
        let Some(mref) = message_ref else {
            return Ok(());
        };
        let mut txn = state.begin().await?;
        let mut message = txn.message_get(mref.thread_id, mref.message_id).await?;
        let ver = txn
            .message_version_get(mref.thread_id, mref.version_id)
            .await?;
        message.latest_version = ver;

        let mut message_type = message.latest_version.message_type;
        let (embeds, attachments, components) = match &mut message_type {
            MessageType::DefaultMarkdown(m) | MessageType::ThreadInitial(m) => {
                if m.embeds
                    .iter()
                    .any(|e| e.url.as_ref() == embed.url.as_ref())
                {
                    info!(
                        "skip embed message: version_id = {} url = {:?}",
                        mref.version_id,
                        embed.url.as_ref().map(|u| u.as_str())
                    );
                    return Ok(());
                }

                if let Some(media) = &embed.media {
                    txn.media_link_insert(media.id, *mref.version_id, MediaLinkType::Embed)
                        .await?;
                }
                if let Some(media) = &embed.thumbnail {
                    txn.media_link_insert(media.id, *mref.version_id, MediaLinkType::Embed)
                        .await?;
                }
                if let Some(media) = &embed.author_avatar {
                    txn.media_link_insert(media.id, *mref.version_id, MediaLinkType::Embed)
                        .await?;
                }
                if let Some(media) = &embed.site_avatar {
                    txn.media_link_insert(media.id, *mref.version_id, MediaLinkType::Embed)
                        .await?;
                }

                info!(
                    "add embed message: version_id = {} url = {:?}",
                    mref.version_id,
                    embed.url.as_ref().map(|u| u.as_str())
                );

                m.embeds.push(embed);
                (
                    m.embeds.clone(),
                    m.attachments
                        .iter()
                        .filter_map(|a| match &a.ty {
                            MessageAttachmentType::Media { media } => {
                                Some(crate::types::DbMessageAttachment {
                                    media_id: media.id,
                                    spoiler: a.spoiler,
                                })
                            }
                            _ => None,
                        })
                        .collect(),
                    m.components.clone(),
                )
            }
            _ => return Ok(()),
        };

        txn.message_update_in_place(
            mref.thread_id,
            mref.version_id,
            DbMessageUpdate {
                attachments: attachments,
                author_id: message.author_id,
                embeds: embeds.into_iter().map(|e| e.into()).collect(),
                components: components.into_thin().inner,
                message_type,
                created_at: Some(message.latest_version.created_at.into()),
                mentions: message.latest_version.mentions,
            },
        )
        .await?;

        let message = txn.message_get(mref.thread_id, mref.message_id).await?;
        txn.commit().await?;

        if message.latest_version.version_id == mref.version_id {
            let _uid = user_id.expect("embed queue always has user_id");
            state
                .messaging()
                .broadcast_channel(mref.thread_id, MessageSync::MessageUpdate { message })
                .await?;
        } else {
            info!("not sending update because message is not latest");
        }
        Ok(())
    }
}
