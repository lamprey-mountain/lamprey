use core::fmt;
use lamprey_backend_core::config::{Config, ConfigBlobs};
use lamprey_backend_core::types::media::MediaPaths;
use std::sync::Arc;
use url::Url;

use async_tempfile::TempFile;
use common::v1::types::federation::Remote;
use common::v1::types::misc::hashes::Hashes;
use common::v1::types::{MediaId, Mime, SessionId, UserId};
use common::v2::types::media::{Media, MediaCreate, MediaCreateSource, MediaMetadata, MediaStatus};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{OnceCell, watch};
use tokio_util::compat::FuturesAsyncReadCompatExt;

use crate::prelude::*;
use crate::routes::util::multipart::MultipartFile;

/// upload chunk size for streaming multipart uploads (5 MiB, S3 minimum part size)
const UPLOAD_CHUNK_SIZE: usize = 5 * 1024 * 1024;

pub fn get_s3_url(config: &Config, path: &str) -> Result<Url> {
    let mut u = Url::parse("s3://")?;
    match &config.blobs {
        ConfigBlobs::S3(s3) => {
            u.set_host(Some(&s3.bucket))?;
        }
        ConfigBlobs::Fs(_) => {
            u.set_host(Some("localhost"))?;
        }
    }
    u.set_path(path);
    Ok(u)
}

// TODO: remove created media after 5 minutes, reset timer after any update
// TODO: remove uploaded media after 5 minutes

// NOTE: if i end up presigning media, i should do it in MediaItem

/// a piece of media on this server
#[derive(Clone)]
pub struct MediaItem {
    inner: Arc<MediaItemInner>,
    ready: watch::Receiver<bool>,
}

/// utility to edit a media item's state
pub struct MediaItemWriter {
    tx_media: watch::Sender<Arc<Media>>,
    tx_state: watch::Sender<MediaItemState>,
    // TODO: maybe use tx_state.wait_for instead and remove this field? low priority
    tx_ready: watch::Sender<bool>,
    inner: Arc<MediaItemInner>,
}

pub struct MediaItemInner {
    s: Globals,
    media: watch::Receiver<Arc<Media>>,
    state: watch::Receiver<MediaItemState>,
    tempfile: OnceCell<Arc<TempFile>>,
}

/// a piece of media on this server
#[derive(Debug, Clone)]
pub enum MediaItemState {
    /// the media's bytes are being transferred to the server
    ///
    /// either the media is being uploaded by the user or the server is downloading the media from elsewhere
    Transferring { import: Import },

    /// the media is being processed
    Processing { import: Import },

    /// the media is ready to use
    Ready,

    /// an error occurred with the media
    Errored { error: MediaError },
}

#[derive(Debug, Clone)]
pub enum MediaError {
    NotFound,
    Corrupted,
    Processing,
    Timeout,

    /// unknown/other error
    // TODO: remove, i should be able to get the actual error from the Media itself
    Unknown,
}

impl From<MediaItemState> for MediaStatus {
    fn from(value: MediaItemState) -> Self {
        match value {
            MediaItemState::Transferring { .. } => MediaStatus::Transferring,
            MediaItemState::Processing { .. } => MediaStatus::Processing,
            MediaItemState::Ready => MediaStatus::Uploaded,
            MediaItemState::Errored { .. } => MediaStatus::Errored,
        }
    }
}

impl MediaItem {
    /// create a new `MediaItemWriter` from `Media`
    pub fn new_writer(s: Globals, media: Media) -> MediaItemWriter {
        let state = match media.status {
            MediaStatus::Transferring => MediaItemState::Transferring {
                import: Import::from(media.clone()),
            },
            MediaStatus::Processing => MediaItemState::Processing {
                import: Import::from(media.clone()),
            },
            MediaStatus::Uploaded | MediaStatus::Consumed => MediaItemState::Ready,
            MediaStatus::Errored => MediaItemState::Errored {
                error: MediaError::Unknown,
            },
        };

        let (tm, rm) = watch::channel(Arc::new(media));
        let (ts, rs) = watch::channel(state);
        let (tr, _rr) = watch::channel(false);

        let inner = MediaItemInner {
            media: rm,
            state: rs,
            tempfile: OnceCell::new(),
            s,
        };
        let writer = MediaItemWriter {
            tx_media: tm,
            tx_state: ts,
            tx_ready: tr,
            inner: Arc::new(inner),
        };
        writer
    }

    /// create a new ready `MediaItem` from `Media`
    pub fn new_ready(s: Globals, media: Media) -> Result<MediaItem> {
        let state = match media.status {
            MediaStatus::Uploaded | MediaStatus::Consumed => MediaItemState::Ready,
            // TODO: better error
            _status => return Err(Error::BadStatic("wrong media status")),
        };

        let (_tm, rm) = watch::channel(Arc::new(media));
        let (_ts, rs) = watch::channel(state);
        let (_tr, rr) = watch::channel(true);

        let inner = MediaItemInner {
            media: rm,
            state: rs,
            tempfile: OnceCell::new(),
            s,
        };

        Ok(MediaItem {
            inner: Arc::new(inner),
            ready: rr,
        })
    }

    /// get the piece of media so far
    pub fn media(&self) -> Arc<Media> {
        Arc::clone(&*self.inner.media.borrow())
    }

    pub fn state(&self) -> MediaItemState {
        self.inner.state.borrow().clone()
    }

    /// return a future that resolves when this media is ready to use
    pub async fn ready(&mut self) -> Arc<Media> {
        let _ = self.ready.wait_for(|r| r == &true).await;
        self.media()
    }

    /// return the media if it is ready, waiting for it if `wait` is true
    ///
    /// returns `None` if the media is not ready and `wait` is false
    pub async fn ready_opt(&mut self, wait: bool) -> Option<Arc<Media>> {
        if wait {
            return Some(self.ready().await);
        }

        match self.state() {
            MediaItemState::Ready => Some(self.media()),
            _ => None,
        }
    }

    /// download a file from the cdn to in-memory bytes without pinning it in the item cache
    pub async fn download_bytes(&self) -> Result<Bytes> {
        // if a tempfile was already downloaded, read from it instead of refetching
        if let Some(tf) = self.inner.tempfile.get() {
            let mut buf = Vec::new();
            tokio::fs::File::open(tf.file_path())
                .await?
                .read_to_end(&mut buf)
                .await?;
            return Ok(Bytes::from(buf));
        }

        // fetch from cdn
        let media = self.media();
        let url = get_s3_url(self.inner.s.config(), &format!("media/{}/file", media.id))?;
        let data = self.inner.s.blobs().read(url.path()).await?;
        Ok(data.to_bytes())
    }

    /// download a file from the cdn to a tempfile
    pub async fn download_tempfile(&self) -> Result<Arc<TempFile>> {
        self.inner
            .tempfile
            .get_or_try_init(|| async {
                let file = TempFile::new().await?;
                let mut writer = file.open_rw().await?;

                // fetch from cdn
                let media = self.media();
                let paths = MediaPaths::new("media/");
                let url = get_s3_url(self.inner.s.config(), &paths.file(media.id))?;
                let reader = self.inner.s.blobs().reader_with(url.path()).await?;
                let mut reader = reader.into_futures_async_read(0..).await?.compat();
                tokio::io::copy(&mut reader, &mut writer).await?;
                writer.flush().await?;
                Result::Ok(Arc::new(file))
            })
            .await
            .cloned()
    }

    /// makes sure a thumbnail is available for this piece of media, generating one if not
    // TODO: add error logging
    /// Return the generated WebP path so readers use the same cache key.
    pub async fn generate_thumb(&self, width: u32, height: u32, animate: bool) -> Result<String> {
        let media = self.media();
        // FFmpeg can decode auxiliary still images (e.g. a JPEG gain map) as
        // extra frames. Only loop formats that can contain a timed sequence.
        let mime = media.content_type.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
        let animate = animate
            && (mime.starts_with("video/")
                || matches!(
                    mime.as_str(),
                    "image/gif" | "image/png" | "image/apng" | "image/webp" | "image/avif"
                        | "image/avif-sequence" | "image/heif-sequence" | "image/heic-sequence"
                        | "image/jxl"
                ));
        let paths = MediaPaths::new("media/");
        let thumb_path = if animate {
            paths.thumb(media.id, width, "webp")
        } else {
            paths.thumb_static(media.id, width, "webp")
        };
        let key = ThumbnailKey {
            media_id: media.id,
            width,
            height,
            animate,
        };

        let globals = self.inner.s.clone();
        self.inner
            .s
            .services()
            .media
            .pending_thumbnails
            .try_get_with(key, async {
                if globals.blobs().exists(&thumb_path).await? {
                    return Result::Ok(());
                }

                let source_tempfile = self.download_tempfile().await?;
                let output_tempfile = TempFile::new().await?;

                globals
                    .services()
                    .media
                    .ffmpeg
                    .generate_thumbnail(
                        source_tempfile.file_path(),
                        output_tempfile.file_path(),
                        &mime,
                        width,
                        animate,
                    )
                    .await?;

                upload_tempfile_to_blobs(
                    globals.blobs(),
                    &thumb_path,
                    &output_tempfile,
                    None,
                    None,
                )
                .await?;

                Result::Ok(())
            })
            .await
            .map_err(|err| err.fake_clone())?;

        Ok(thumb_path)
    }

    /// makes sure a transcoded gifv is available for this piece of media, generating one if not
    pub async fn generate_gifv(&self) -> Result<()> {
        let media = self.media();
        let globals = self.inner.s.clone();

        globals
            .services()
            .media
            .pending_gifv
            .try_get_with(media.id, async move {
                let paths = MediaPaths::new("media/");
                let gifv_path = paths.gifv(media.id);

                if globals.blobs().exists(&gifv_path).await? {
                    return Result::Ok(());
                }

                let source_tempfile = self.download_tempfile().await?;
                let output_tempfile = TempFile::new().await?;

                globals
                    .services()
                    .media
                    .ffmpeg
                    .transcode_to_webm(source_tempfile.file_path(), output_tempfile.file_path())
                    .await?;

                upload_tempfile_to_blobs(
                    globals.blobs(),
                    &gifv_path,
                    &output_tempfile,
                    Some("video/webm"),
                    None,
                )
                .await?;

                Result::Ok(())
            })
            .await
            .map_err(|err| err.fake_clone())
    }
}

impl MediaItemWriter {
    pub fn reader(&self) -> MediaItem {
        MediaItem {
            inner: Arc::clone(&self.inner),
            ready: self.tx_ready.subscribe(),
        }
    }

    pub fn set_media(&self, media: Arc<Media>) {
        let _ = self.tx_media.send(media);
    }

    pub fn set_state(&self, state: MediaItemState) {
        let _ = self.tx_state.send(state);
    }

    pub fn set_ready(&self) {
        self.set_state(MediaItemState::Ready);
        let _ = self.tx_ready.send(true);
    }
}

impl fmt::Debug for MediaItem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MediaItem")
            .field("id", &self.inner.media.borrow().id)
            .field("state", &self.inner.state)
            .field("downloaded", &self.inner.tempfile.initialized())
            .field("ready", &*self.ready.borrow())
            .finish()
    }
}

/// a piece of media being imported
#[derive(Debug, Clone)]
pub struct Import {
    /// the user who created this media
    pub user_id: UserId,

    /// the session that created this media, if any
    ///
    /// used to send a `MediaProcessed` event to that session
    pub session_id: Option<SessionId>,

    /// id of this this piece of media
    pub media_id: MediaId,

    pub strip_exif: bool,
    pub alt: Option<String>,
    pub filename: Option<String>,
    pub max_size: Option<u64>,

    pub remote: Option<Remote<MediaId>>,
}

impl Import {
    pub fn new(user_id: UserId) -> Self {
        Self::new_with_id(MediaId::new(), user_id)
    }

    pub fn new_with_id(media_id: MediaId, user_id: UserId) -> Self {
        Self {
            user_id,
            session_id: None,
            media_id,
            strip_exif: false,
            alt: None,
            filename: None,
            max_size: None,
            remote: None,
        }
    }

    pub fn merge_multipart(mut self, file: MultipartFile) -> Self {
        if self.filename.is_none() {
            self.filename = file.filename;
        }
        self.max_size = Some(file.data.len() as u64);
        self
    }

    pub fn merge(mut self, create: MediaCreate) -> Self {
        self.strip_exif = create.strip_exif;
        self.alt = create.alt;
        match create.source {
            MediaCreateSource::Download { filename, size, .. } => {
                self.filename = filename;
                self.max_size = size;
            }
            MediaCreateSource::Upload { filename, size } => {
                self.filename = Some(filename);
                self.max_size = size;
            }
        }
        self
    }

    // most of these files *should* be ignored, but it still feels sketchy
    pub fn to_media(
        self,
        filename: String,
        size: u64,
        content_type: Mime,
        metadata: MediaMetadata,
    ) -> Media {
        Media {
            id: self.media_id,
            version_id: (*self.media_id).into(),
            status: MediaStatus::Processing,
            filename,
            size,
            content_type,
            metadata,
            alt: self.alt,
            strip_exif: self.strip_exif,
            user_id: Some(self.user_id),
            remote: self.remote,

            source_url: None,
            deleted_at: None,
            quarantine: None,
            scans: vec![],
            has_thumbnail: false,
            has_gifv: false,
            links: vec![],
            room_id: None,
            channel_id: None,
            hashes: Hashes::new(),
        }
    }
}

impl From<Media> for Import {
    fn from(value: Media) -> Self {
        Self {
            user_id: value.user_id.unwrap_or_default(),
            session_id: None,
            media_id: value.id,
            strip_exif: value.strip_exif,
            alt: value.alt,
            filename: Some(value.filename),
            max_size: Some(value.size),
            remote: value.remote,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ThumbnailKey {
    pub media_id: MediaId,
    pub width: u32,
    pub height: u32,
    pub animate: bool,
}

/// stream a `TempFile` to object storage in bounded chunks so the full file is
/// never buffered in memory.
pub(super) async fn upload_tempfile_to_blobs(
    blobs: &opendal::Operator,
    remote_path: &str,
    file: &TempFile,
    content_type: Option<&str>,
    cache_control: Option<&str>,
) -> Result<()> {
    let mut reader = file.open_ro().await?;
    let mut remaining = reader.metadata().await?.len() as usize;

    let mut builder = blobs
        .writer_with(remote_path)
        .chunk(UPLOAD_CHUNK_SIZE)
        .concurrent(1);
    if let Some(ct) = content_type {
        builder = builder.content_type(ct);
    }
    if let Some(cc) = cache_control {
        builder = builder.cache_control(cc);
    }

    let mut writer = builder.await?;
    while remaining > 0 {
        let chunk_len = remaining.min(UPLOAD_CHUNK_SIZE);
        let mut buf = vec![0u8; chunk_len];
        reader.read_exact(&mut buf).await?;
        remaining -= chunk_len;
        writer.write(buf).await?;
    }
    writer.close().await?;
    Ok(())
}
