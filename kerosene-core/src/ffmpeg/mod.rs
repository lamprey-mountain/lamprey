use std::{
    path::{Path, PathBuf},
    process::Stdio,
};

use thiserror::Error;
use tokio::process::Command;
use tracing::error;

use crate::{config::Config, ffmpeg::metadata::MediaMetadata};

pub mod metadata;

#[derive(Debug, Default)]
pub struct Ffmpeg {
    ffmpeg_path: Option<PathBuf>,
    ffprobe_path: Option<PathBuf>,
}

#[derive(Debug, Clone, Error)]
pub enum FfmpegError {
    /// the command could not be found
    // #[error("command {0} not found")]
    #[error("command not found")]
    CommandNotFound,
    // NOTE: maybe Io(#[from] std::io::Error) would be good enough?
    /// timed out
    #[error("timed out")]
    TimedOut,

    // TODO: better errors
    /// other
    #[error("other")]
    Other,
}

impl From<std::io::Error> for FfmpegError {
    fn from(value: std::io::Error) -> Self {
        match value.kind() {
            std::io::ErrorKind::NotFound => Self::CommandNotFound,
            // TODO: support other error kinds
            // std::io::ErrorKind::PermissionDenied => todo!(),
            // std::io::ErrorKind::IsADirectory => todo!(),
            // std::io::ErrorKind::FilesystemLoop => todo!(),
            // std::io::ErrorKind::TimedOut => todo!(),
            // std::io::ErrorKind::QuotaExceeded => todo!(),
            // std::io::ErrorKind::InvalidFilename => todo!(),
            // std::io::ErrorKind::UnexpectedEof => todo!(),
            // std::io::ErrorKind::OutOfMemory => todo!(),
            // std::io::ErrorKind::Interrupted => todo!(),
            // std::io::ErrorKind::ArgumentListTooLong => todo!(),
            _ => Self::Other,
        }
    }
}

// TODO; add doc comments
// TODO: make args/parameters configurable (eg. codec, crf)
impl Ffmpeg {
    pub fn from_config(_config: &Config) -> Self {
        // TODO: use config
        Self::default()
    }

    pub fn resolved_ffmpeg_path(&self) -> &Path {
        self.ffmpeg_path.as_deref().unwrap_or(&Path::new("ffmpeg"))
    }

    pub fn resolved_ffprobe_path(&self) -> &Path {
        self.ffprobe_path
            .as_deref()
            .unwrap_or(&Path::new("ffprobe"))
    }

    /// transcode some media (usually a gif) to webm
    pub async fn transcode_to_webm(
        &self,
        in_path: &Path,
        out_path: &Path,
    ) -> Result<(), FfmpegError> {
        #[rustfmt::skip]
        let cmd = Command::new(self.resolved_ffmpeg_path())
            .args(["-y", "-i"])
            .arg(in_path)
            .args([
                // yuva420p needs even width/height, so round each dimension down to the nearest even number
                "-vf", "scale=trunc(iw/2)*2:trunc(ih/2)*2",

                // use vp9 as the codec
                "-c:v", "libvpx-vp9",

                // use a pixel format that libvpx-vp9 likes
                "-pix_fmt", "yuva420p",

                // constant quality level (0-63, lower is better quality/larger file)
                "-crf", "30",

                // set target bitrate to 0 so VP9 uses crf
                "-b:v", "0",

                // remove audio
                "-an",

                // use webm as the container format
                "-f", "webm",
            ])
            .arg(out_path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .output()
            .await?;

        if cmd.status.success() {
            Ok(())
        } else {
            // TODO: parse std{err,out} and return as error?
            error!(
                stderr = String::from_utf8_lossy(&cmd.stderr).to_string(),
                stdout = String::from_utf8_lossy(&cmd.stdout).to_string(),
                "transcode failed",
            );
            Err(FfmpegError::Other)
        }
    }

    pub async fn generate_thumbnail(
        &self,
        in_path: &Path,
        out_path: &Path,
        mime: &str,
        size: u32,
        animate: bool,
    ) -> Result<(), FfmpegError> {
        let mut cmd = Command::new(self.resolved_ffmpeg_path());
        if matches!(mime, "video/webm" | "video/x-matroska" | "video/matroska")
            && let Ok(meta) = self.extract_metadata(in_path).await
        {
            for stream in &meta.streams {
                set_vp9_alpha_decoder(&mut cmd, stream);
            }
        }
        cmd.args(["-y", "-i"]).arg(in_path);

        if animate {
            // Let the WebP muxer keep each frame's delay, including the final hold
            // that libwebp_anim would estimate from the preceding frames.
            if matches!(mime, "image/gif" | "image/png" | "image/apng" | "image/webp") {
                cmd.args([
                    "-c:v",
                    "libwebp",
                    "-fps_mode",
                    "passthrough",
                    "-enc_time_base",
                    "1:1000",
                ]);
            }
            cmd.args([
                "-vf",
                &format!("scale={size}:{size}:force_original_aspect_ratio=decrease"),
                "-loop",
                "0",
                "-f",
                "webp",
            ]);
        } else {
            // Generate static WebP (first frame)
            // WebP supports transparency natively, which avoids needing to extract a separate alpha stream for AVIF.
            cmd.args([
                "-vf",
                &format!("scale={size}:{size}:force_original_aspect_ratio=decrease"),
                "-frames:v",
                "1",
                "-f",
                "webp",
            ]);
        }

        if animate
            && matches!(mime, "image/avif" | "image/avif-sequence")
            && let Ok(meta) = self.extract_metadata(in_path).await
            && let Some(sequence) = meta.avif_sequence()
        {
            cmd.args(["-map", &format!("0:{}", sequence.index)]);
        }
        cmd.arg(out_path);

        let output = cmd
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .output()
            .await?;

        if output.status.success() {
            Ok(())
        } else {
            error!(
                stderr = String::from_utf8_lossy(&output.stderr).to_string(),
                stdout = String::from_utf8_lossy(&output.stdout).to_string(),
                "thumbnail generation failed",
            );
            Err(FfmpegError::Other)
        }
    }

    pub async fn extract_attachment(
        &self,
        in_path: &Path,
        out_path: &Path,
        index: u64,
    ) -> Result<(), FfmpegError> {
        let output = Command::new(self.resolved_ffmpeg_path())
            .arg(format!("-dump_attachment:{index}"))
            .arg(out_path)
            .args(["-y", "-i"])
            .arg(in_path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .await?;

        let wrote_bytes = std::fs::metadata(out_path)
            .map(|m| m.len() > 0)
            .unwrap_or(false);
        if output.status.success() || wrote_bytes {
            Ok(())
        } else {
            error!(
                stderr = String::from_utf8_lossy(&output.stderr).to_string(),
                "extract attachment failed",
            );
            Err(FfmpegError::Other)
        }
    }

    pub async fn extract_stream(
        &self,
        in_path: &Path,
        out_path: &Path,
        index: u64,
    ) -> Result<(), FfmpegError> {
        let output = Command::new(self.resolved_ffmpeg_path())
            .args(["-y", "-i"])
            .arg(in_path)
            .args([
                "-map",
                &format!("0:{index}"),
                "-frames:v",
                "1",
                "-f",
                "image2",
                "-update",
                "1",
                "-c:v",
                "copy",
            ])
            .arg(out_path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .await?;

        let wrote_bytes = std::fs::metadata(out_path)
            .map(|m| m.len() > 0)
            .unwrap_or(false);
        if output.status.success() || wrote_bytes {
            Ok(())
        } else {
            error!(
                stderr = String::from_utf8_lossy(&output.stderr).to_string(),
                "extract stream failed",
            );
            Err(FfmpegError::Other)
        }
    }

    pub async fn extract_or_generate_video_thumbnail(
        &self,
        in_path: &Path,
        out_path: &Path,
        stream: &metadata::Stream,
    ) -> Result<(), FfmpegError> {
        // TODO: better thumbnail generation logic for videos
        // eg. skip solid black/white frames at start of video, get thumb x% of the way through the video
        let mut cmd = Command::new(self.resolved_ffmpeg_path());
        set_vp9_alpha_decoder(&mut cmd, stream);
        let output = cmd
            .args(["-y", "-i"])
            .arg(in_path)
            .args(["-map", &format!("0:{}", stream.index)])
            .args(["-vf", "thumbnail", "-frames:v", "1", "-f", "webp"])
            .arg(out_path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .await?;

        let wrote_bytes = std::fs::metadata(out_path)
            .map(|m| m.len() > 0)
            .unwrap_or(false);
        if output.status.success() || wrote_bytes {
            Ok(())
        } else {
            error!(
                stderr = String::from_utf8_lossy(&output.stderr).to_string(),
                "generate thumb failed",
            );
            Err(FfmpegError::Other)
        }
    }

    pub async fn strip_metadata(
        &self,
        in_path: &Path,
        out_path: &Path,
        format: &str,
    ) -> Result<(), FfmpegError> {
        let output = Command::new(self.resolved_ffmpeg_path())
            .args(["-y", "-i"])
            .arg(in_path)
            .args(["-map_metadata", "-1"])
            .args(["-f", format])
            .arg(out_path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .await?;

        let wrote_bytes = std::fs::metadata(out_path)
            .map(|m| m.len() > 0)
            .unwrap_or(false);
        if output.status.success() || wrote_bytes {
            Ok(())
        } else {
            error!(
                stderr = String::from_utf8_lossy(&output.stderr).to_string(),
                "strip metadata failed",
            );
            Err(FfmpegError::Other)
        }
    }

    pub async fn extract_metadata(&self, path: &Path) -> Result<MediaMetadata, FfmpegError> {
        let out = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            Command::new("ffprobe")
                .args(["-of", "json", "-show_format", "-show_streams", "-i"])
                .arg(path)
                .output(),
        )
        .await
        .map_err(|_| FfmpegError::TimedOut)?
        .map_err(|_| FfmpegError::Other)?;
        if out.status.success() {
            // TODO: serde error variant
            let meta = serde_json::from_slice(&out.stdout).map_err(|_| FfmpegError::Other)?;
            Ok(meta)
        } else {
            Err(FfmpegError::Other)
        }
    }
}

/// The native VP9 decoder drops WebM's separate alpha plane. Select libvpx
/// before `-i`, scoped to the tagged stream so other tracks keep their decoder.
fn set_vp9_alpha_decoder(cmd: &mut Command, stream: &metadata::Stream) {
    if stream.codec_type == metadata::MediaType::Video
        && stream.codec_name.as_deref() == Some("vp9")
        && stream
            .tags
            .iter()
            .any(|(key, value)| key.eq_ignore_ascii_case("alpha_mode") && value == "1")
    {
        cmd.arg(format!("-c:{}", stream.index)).arg("libvpx-vp9");
    }
}
