use std::{collections::HashMap, sync::Arc, time::Duration};

use async_tempfile::TempFile;
use common::{
    v1::types::{
        MessageSync, Mime,
        misc::hashes::{HashData, HashType, Hashes},
    },
    v2::types::media::{
        Media, MediaMetadata, MediaScan, MediaStatus,
        scanner::{MediaScanResponse, ScanRequest},
    },
};
use futures::stream::FuturesUnordered;
use image::{ImageDecoder, ImageReader};
use lamprey_backend_core::{
    ffmpeg::metadata::{MediaMetadata as FfprobeMetadata, MediaType},
    types::media::MediaPaths,
};
use mediatype::MediaTypeBuf;
use sha2::{Digest, Sha512_256};
use tokio::io::{AsyncReadExt, BufReader};
use tokio_stream::StreamExt;
use tracing::{Instrument, Level, debug, span, trace};

use crate::{
    prelude::*,
    services::media::{
        ServiceMedia,
        import::Upload,
        util::{Import, MediaItemState, get_s3_url, upload_tempfile_to_blobs},
    },
};

/// cache control header for immutable
const IMMUTABLE: &'static str = "public, max-age=604800, immutable, stale-while-revalidate=86400";

struct MediaPipeline {
    s: Globals,
    import: Import,
    file: TempFile,
    paths: MediaPaths,

    // cached stuff
    ffprobe_metadata: Option<Option<FfprobeMetadata>>,
    media_metadata: Option<MediaMetadata>,
    mime: Option<MediaTypeBuf>,
    hashes: Option<Hashes>,
    has_poster: Option<bool>,
}

// // TODO: split out context/cache into separate struct?
// #[derive(Default)]
// struct MediaPipelineContext {
//     ffprobe_metadata: Option<Option<ffprobe::Metadata>>,
//     media_metadata: Option<MediaMetadata>,
//     mime: Option<Mime>,
//     hashes: Option<Hashes>,
//     poster: Option<Option<Poster>>,
// }

impl MediaPipeline {
    fn from_upload(s: Globals, import: Import, file: TempFile) -> Self {
        let paths = MediaPaths::new("media/");
        Self {
            s,
            import,
            file,
            paths,
            ffprobe_metadata: None,
            media_metadata: None,
            mime: None,
            hashes: None,
            has_poster: None,
        }
    }

    /// run ffprobe on this media and get the metadata
    async fn get_ffprobe_metadata(&mut self) -> Result<Option<FfprobeMetadata>> {
        if let Some(meta) = &self.ffprobe_metadata {
            return Ok(meta.clone());
        };

        let ff = &self.s.services().media.ffmpeg;
        let meta = ff.extract_metadata(self.file.file_path()).await.ok();

        self.ffprobe_metadata = Some(meta.clone());
        Ok(meta)
    }

    /// get the mime type for this piece of media
    async fn sniff_mime(&mut self) -> Result<MediaTypeBuf> {
        if let Some(mime) = &self.mime {
            return Ok(mime.clone());
        }

        // TODO: get and cache true file len once (maybe store in Media)
        let file = self.file.open_ro().await?;
        let limit = file
            .metadata()
            .await
            .map(|m| std::cmp::min(m.len(), 8192) as usize + 1)
            .unwrap_or(0);
        let mut bytes = Vec::with_capacity(limit);
        file.take(8092).read_to_end(&mut bytes).await?;

        let mut mime_str = infer::get(&bytes).map(|t| t.mime_type());

        if let Some(filename) = &self.import.filename {
            let guess = mime_guess::from_path(filename).first_raw();
            if let Some(ext_mime) = guess {
                if let Some(infer_mime) = mime_str {
                    if infer_mime != ext_mime {
                        debug!(%infer_mime, %ext_mime, "spoofing detected or mismatch");
                    }
                } else {
                    mime_str = Some(ext_mime);
                }
            }
        }

        let mime_str = mime_str.unwrap_or("application/octet-stream");

        let mut mt: MediaTypeBuf = mime_str.parse()?;

        // HACK: fix webm
        let meta = self.get_ffprobe_metadata().await?;
        if let Some(meta) = meta {
            // PERF: dont convert to string
            if !meta.has_video() && mt.essence().to_string() == "video/webm" {
                mt = "audio/webm".parse()?;
            }
        }

        self.mime = Some(mt.clone());
        Ok(mt)
    }

    async fn get_metadata(&mut self) -> Result<MediaMetadata> {
        if let Some(meta) = &self.media_metadata {
            return Ok(meta.clone());
        };

        let mime = self.sniff_mime().await?;
        let ffmeta = self.get_ffprobe_metadata().await?;
        let meta = match mime.ty().as_str() {
            "image" => {
                let path = self.file.file_path().to_owned();
                let (width, height) = tokio::task::spawn_blocking(move || {
                    image_display_dimensions(&path)
                })
                .await
                .map_err(|err| Error::Internal(format!("failed to probe image: {err}")))?
                .or_else(|| {
                    let meta = ffmeta.as_ref()?;
                    Some((meta.width()?, meta.height()?))
                })
                .ok_or_else(|| Error::Internal("missing image dimensions".into()))?;
                MediaMetadata::Image { height, width }
            }
            "audio" | "video" => MediaMetadata::Video {
                height: ffmeta.as_ref().and_then(|m| m.height()).unwrap_or(0),
                width: ffmeta.as_ref().and_then(|m| m.width()).unwrap_or(0),
                duration: ffmeta
                    .as_ref()
                    .and_then(|m| m.duration().map(|d| d as u64))
                    .unwrap_or(0),
            },
            "text" => MediaMetadata::Text,
            _ => MediaMetadata::File,
        };

        self.media_metadata = Some(meta.clone());
        Ok(meta)
    }

    /// calculate all hashes for this piece of media
    async fn calculate_hashes(&mut self) -> Result<Hashes> {
        if let Some(hashes) = &self.hashes {
            return Ok(hashes.clone());
        }

        trace!("generating hashes");

        let mut hashes: HashMap<HashType, HashData> = HashMap::new();
        let file = self.file.open_ro().await?;
        let mut reader = BufReader::new(file);
        let mut buffer = [0u8; 8192];

        let mut hasher_blake3 = blake3::Hasher::new();
        let mut hasher_sha2 = Sha512_256::new();

        loop {
            let bytes_read = reader.read(&mut buffer).await?;
            if bytes_read == 0 {
                break;
            }

            hasher_blake3.update(&buffer[..bytes_read]);
            hasher_sha2.update(&buffer[..bytes_read]);
        }

        let result = hasher_sha2.finalize();
        let hash = result.to_vec().into();
        hashes.insert(HashType::Sha512_256, hash);

        let result = hasher_blake3.finalize();
        let hash = result.as_bytes().to_vec().into();
        hashes.insert(HashType::Blake3, hash);

        let hashes: Hashes = hashes.into();
        self.hashes = Some(hashes.clone());
        Ok(hashes)
    }

    /// extract and upload the poster
    ///
    /// returns `true` if there was a poster and `false` otherwise
    async fn process_poster(&mut self) -> Result<bool> {
        if let Some(has_poster) = self.has_poster {
            return Ok(has_poster);
        }

        // don't generate posters for images
        let mime = self.sniff_mime().await?;
        if mime.ty().as_str() == "image" {
            self.has_poster = Some(false);
            return Ok(false);
        }

        let meta = match self.get_ffprobe_metadata().await {
            Ok(Some(meta)) => meta,
            Ok(None) => {
                self.has_poster = Some(false);
                return Ok(false);
            }
            Err(err) => return Err(err),
        };

        let path = self.file.file_path();
        let ff = &self.s.services().media.ffmpeg;
        let mut poster = None;
        for thumb in [meta.get_cover_stream(), meta.get_poster_video()]
            .into_iter()
            .flatten()
        {
            // Never reuse bytes from a failed cover extraction for the video fallback.
            let poster_file = TempFile::new().await?;
            let out_path = poster_file.file_path();
            let result = if thumb.codec_type == MediaType::Attachment {
                ff.extract_attachment(path, out_path, thumb.index).await
            } else if thumb.disposition.attached_pic == 1 {
                ff.extract_stream(path, out_path, thumb.index).await
            } else {
                ff.extract_or_generate_video_thumbnail(path, out_path, thumb)
                    .await
            };
            if let Err(err) = result {
                debug!(stream = thumb.index, %err, "skipping unavailable poster candidate");
                continue;
            }

            // Attachment MIME tags are supplied by the container, not the decoder.
            let poster_path = out_path.to_owned();
            let format = tokio::task::spawn_blocking(move || {
                let reader = ImageReader::open(poster_path)?.with_guessed_format()?;
                let format = reader.format();
                std::io::Result::Ok(format.filter(|_| reader.into_dimensions().is_ok()))
            })
            .instrument(span!(Level::DEBUG, "probe thumbnail image mime"))
            .await
            .map_err(|err| Error::Internal(format!("failed to probe poster mime: {err}")))??;
            if let Some(format) = format {
                poster = Some((poster_file, format));
                break;
            }
        }

        let Some((poster_file, format)) = poster else {
            self.has_poster = Some(false);
            return Ok(false);
        };
        let mime: Mime = format.to_mime_type().parse()?;
        let url = get_s3_url(self.s.config(), &self.paths.poster(self.import.media_id))?;

        let span_upload = span!(Level::DEBUG, "upload thumb");
        async {
            upload_tempfile_to_blobs(
                self.s.blobs(),
                url.path(),
                &poster_file,
                Some(mime.as_str()),
                Some(IMMUTABLE),
            )
            .await
        }
        .instrument(span_upload)
        .await?;

        self.has_poster = Some(true);
        Ok(true)
    }

    async fn has_thumbnail(&mut self) -> Result<bool> {
        let has_poster = self.process_poster().await?;
        let mime = self.sniff_mime().await?;
        Ok(has_poster || mime.ty().as_str() == "image")
    }

    /// (re)generate thumbnails for this
    async fn generate_thumbnails(&mut self) -> Result<()> {
        // NOTE: thumbnails are generally generated in the media endpoint, not here
        Ok(())
    }

    // async fn generate_thumbnails(&mut self) -> Result<()> {
    //     let poster = self.process_poster().await?;
    //     let mime = self.get_mime().await?;

    //     let bytes = match poster {
    //         Some(p) => todo!("generate from poster"),
    //         None if mime.ty().as_str() == "image" => todo!("generate from file itself"),
    //         None => return Ok(()),
    //     };

    //     // whether this media can have an animated thumbnail
    //     let animated = match mime.ty().as_str() {
    //         "video" => true,
    //         "image" => todo!("check if gif, apng, webp is animated"),
    //         _ => false,
    //     };

    //     let mut fut =
    //         FuturesUnordered::<Pin<Box<dyn Future<Output = Result<(u32, bool)>> + Send>>>::new();
    //     for &size in &self.s.config.media.thumb_sizes {
    //         fut.push(Box::pin(async move {
    //             // TODO: generate thumbnail
    //             Result::Ok((size, false))
    //         }));

    //         if animated {
    //             fut.push(Box::pin(async move {
    //                 // TODO: generate animated thumbnail
    //                 Result::Ok((size, true))
    //             }));
    //         }
    //     }

    //     while let Some(_) = fut.next().await {}

    //     // TODO: tracing
    //     // while let Some(res) = fut.next().await {
    //     //     match res {
    //     //         Ok((size, animated)) => debug!(?size, ?animated, "generated thumbnail"),
    //     //         Err(err) => error!(?size, ?animated, "failed to generate thumbnail"),
    //     //     }
    //     // }

    //     Ok(())
    // }

    /// (re)upload media to s3
    async fn upload(&mut self) -> Result<()> {
        let mime = self.sniff_mime().await?;
        let url = get_s3_url(self.s.config(), &self.paths.file(self.import.media_id))?;

        upload_tempfile_to_blobs(
            self.s.blobs(),
            url.path(),
            &self.file,
            Some(mime.as_str()),
            Some(IMMUTABLE),
        )
        .await
    }

    /// Scan media with all configured scanners in parallel.
    async fn scan_media(&self) -> Result<Vec<MediaScan>> {
        let scanners = &self.s.config().media.scanners;
        if scanners.is_empty() {
            return Ok(vec![]);
        }

        debug!("scanning media with {} scanners", scanners.len());

        let path = match self.file.file_path().to_str() {
            Some(p) => p.to_string(),
            None => return Ok(vec![]),
        };

        // TODO: use ServiceHttp
        // note that ServiceHttp's client won't work here since it requires https
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .connect_timeout(Duration::from_secs(5))
            .redirect(reqwest::redirect::Policy::limited(10))
            .user_agent(
                self.s
                    .config()
                    .user_agent_header_value()
                    .expect("should always be valid user agent"),
            )
            .build()
            .expect("failed to build http client");

        let mut futs = FuturesUnordered::new();

        for scanner in scanners {
            let scan_url = scanner.scan_url.clone();
            let key = scanner.key.clone();
            let version = scanner.version;
            let path = path.clone();
            let client = client.clone();

            futs.push(async move {
                let req = ScanRequest { path };
                let res = client.post(scan_url).json(&req).send().await.ok()?;

                let scan_res: MediaScanResponse = res.json().await.ok()?;

                Some(MediaScan {
                    key,
                    result: scan_res.score as f32,
                    version,
                })
            });
        }

        let mut scans = Vec::new();
        while let Some(result) = futs.next().await {
            if let Some(scan) = result {
                debug!("got scan: {:?}", scan);
                scans.push(scan);
            }
        }

        Ok(scans)
    }

    /// strip exif metadata from an image file
    ///
    /// returns true if the file is modified and needs to be reuploaded
    async fn strip_exif(&mut self) -> Result<bool> {
        if !self.import.strip_exif {
            return Ok(false);
        }

        let mime = self.sniff_mime().await?;
        if mime.ty().as_str() != "image" {
            return Ok(false);
        }

        let format = match mime.essence().to_string().as_str() {
            "image/jpeg" => "mjpeg",
            "image/png" => "png",
            "image/webp" => "webp",
            "image/gif" => "gif",
            // TODO: return a warning/error/something if we can't strip exif for this image
            // TODO: support avif
            _ => return Ok(false),
        };

        let out_file = TempFile::new().await?;
        let ff = &self.s.services().media.ffmpeg;
        ff.strip_metadata(self.file.file_path(), out_file.file_path(), format)
            .await?;

        // replace the temp file with the stripped output directly on disk
        self.file = out_file;

        Ok(true)
    }
}

impl ServiceMedia {
    /// Run the media processing pipeine for an `Upload`
    #[tracing::instrument(skip(self, upload), fields(media_id = %upload.media_id()))]
    pub(super) async fn process_media(&self, upload: Upload) -> Result<()> {
        let writer = upload.writer;
        let mut pipe =
            MediaPipeline::from_upload(self.state.clone(), upload.import, upload.temp_file);

        writer.set_state(MediaItemState::Processing {
            import: pipe.import.clone(),
        });

        let _transformed = pipe.strip_exif().await?;

        let _ffprobe_metadata = pipe.get_ffprobe_metadata().await?;
        let mime = pipe.sniff_mime().await?;
        let hashes = pipe.calculate_hashes().await?;
        let scans = pipe.scan_media().await?;
        let metadata = pipe.get_metadata().await?;
        let _poster = pipe.process_poster().await?;
        let has_thumbnail = pipe.has_thumbnail().await?;

        pipe.generate_thumbnails().await?;
        pipe.upload().await?;

        let mut media: Media = (*writer.reader().media()).clone();
        media.status = MediaStatus::Uploaded;
        media.content_type = mime.as_str().parse()?;
        media.metadata = metadata;
        media.hashes = hashes;
        media.scans = scans;
        media.has_thumbnail = has_thumbnail;
        media.has_gifv = media.content_type.is_gif();
        media.size = pipe.file.metadata().await?.len();

        let mut txn = self.state.begin().await?;
        txn.media_replace(media.clone()).await?;
        txn.commit().await?;

        writer.set_media(Arc::new(media.clone()));
        writer.set_ready();

        if let Some(session_id) = upload.session_id {
            self.state
                .messaging()
                .broadcast_global(MessageSync::MediaProcessed { media, session_id })
                .await?;
        }

        Ok(())
    }
}

fn image_display_dimensions(path: &std::path::Path) -> Option<(u64, u64)> {
    // Upload tempfiles have no extension. Read the orientation from the image
    // header, since it may only appear on decoded frames in FFmpeg.
    let mut decoder = ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .into_decoder()
        .ok()?;
    let (width, height) = decoder.dimensions();
    // EXIF orientations 5 through 8 exchange axes, including the mirrored rotations.
    if decoder
        .orientation()
        .is_ok_and(|o| matches!(o.to_exif(), 5..=8))
    {
        Some((height.into(), width.into()))
    } else {
        Some((width.into(), height.into()))
    }
}
