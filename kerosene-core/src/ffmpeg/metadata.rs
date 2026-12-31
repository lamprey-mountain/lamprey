use std::collections::HashMap;

use serde::Deserialize;

/// metadata about a piece of media taken from ffmrobe
#[derive(Debug, Clone, Default, Deserialize)]
pub struct MediaMetadata {
    pub streams: Vec<Stream>,
    pub format: Format,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Format {
    pub duration: Option<String>,

    #[serde(default)]
    pub tags: HashMap<String, String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Stream {
    pub index: u64,
    pub codec_name: Option<String>,
    pub codec_type: MediaType,
    pub nb_frames: Option<String>,
    pub width: Option<u64>,
    pub height: Option<u64>,
    pub disposition: Disposition,
    #[serde(default)]
    pub tags: HashMap<String, String>,
    #[serde(default)]
    pub side_data_list: Vec<SideData>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SideData {
    pub rotation: Option<f64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Disposition {
    pub default: u8,
    pub attached_pic: u8,
}

#[derive(Default, Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
// https://ffmpeg.org/doxygen/7.0/avutil_8h_source.html#l00199
pub enum MediaType {
    /// Usually treated as Data
    Unknown,

    Video,

    Audio,

    Data,

    /// Opaque data information usually continuous
    Subtitle,

    /// Opaque data information usually sparse
    Attachment,

    #[default]
    Nb,
}

#[cfg(test)]
mod avif_tests {
    use super::*;

    #[test]
    fn prefer_timed_av1_over_a_default_primary_still() {
        let mut meta: MediaMetadata = serde_json::from_value(serde_json::json!({
            "format": {}, "streams": [
                {"index": 0, "codec_type": "video", "codec_name": "av1", "nb_frames": "1",
                 "disposition": {"default": 1, "attached_pic": 0}},
                {"index": 3, "codec_type": "video", "codec_name": "av1", "nb_frames": "4",
                 "disposition": {"default": 1, "attached_pic": 0}}
            ]
        }))
        .unwrap();
        assert_eq!(meta.avif_sequence().unwrap().index, 3);
        meta.streams[1].nb_frames = None;
        assert!(meta.avif_sequence().is_none());
    }
}

#[cfg(test)]
mod rotation_tests {
    use super::*;

    #[test]
    fn prefer_display_matrix_to_legacy_rotation_tags() {
        let mut meta: MediaMetadata = serde_json::from_value(serde_json::json!({
            "format": {}, "streams": [
                {"index": 0, "codec_type": "video", "width": 192, "height": 96,
                 "disposition": {"default": 1, "attached_pic": 0},
                 "tags": {"rotate": "180"}, "side_data_list": [{"rotation": -90}]}
            ]
        }))
        .unwrap();
        assert_eq!((meta.width(), meta.height()), (Some(96), Some(192)));
        meta.streams[0].side_data_list.clear();
        assert_eq!((meta.width(), meta.height()), (Some(192), Some(96)));
    }
}

impl Stream {
    /// Should we swap width and height for display? For example, a 1920x1080
    /// video rotated 90 degrees is shown at 1080x1920. A 180-degree rotation
    /// leaves the dimensions alone. Use the `rotate` tag only if the display
    /// matrix does not specify a rotation.
    fn swaps_dimensions(&self) -> bool {
        self.side_data_list
            .iter()
            .find_map(|data| data.rotation)
            .or_else(|| self.tags.get("rotate")?.parse().ok())
            .is_some_and(|degrees| degrees.abs() % 180.0 == 90.0)
    }
}

impl MediaMetadata {
    pub fn get_main(&self, ty: MediaType) -> Option<&Stream> {
        self.streams
            .iter()
            .find(|i| i.codec_type == ty && i.disposition.default == 1)
            .or_else(|| self.streams.iter().find(|i| i.codec_type == ty))
    }

    /// An AVIF can mark both its primary still and its sequence as default.
    pub fn avif_sequence(&self) -> Option<&Stream> {
        self.streams
            .iter()
            .filter(|s| {
                s.codec_type == MediaType::Video
                    && s.codec_name.as_deref() == Some("av1")
                    && s.disposition.attached_pic == 0
                    && s.nb_frames
                        .as_deref()
                        .and_then(|n| n.parse::<u64>().ok())
                        .is_some_and(|n| n > 1)
            })
            .min_by_key(|s| s.disposition.default != 1)
    }

    /// get the default or first video stream
    pub fn get_main_video(&self) -> Option<&Stream> {
        self.get_main(MediaType::Video)
    }

    pub fn width(&self) -> Option<u64> {
        let video = self.get_main_video()?;
        if video.swaps_dimensions() {
            video.height
        } else {
            video.width
        }
    }

    pub fn height(&self) -> Option<u64> {
        let video = self.get_main_video()?;
        if video.swaps_dimensions() {
            video.width
        } else {
            video.height
        }
    }

    /// in milliseconds, for video/audio
    pub fn duration(&self) -> Option<f64> {
        match &self.format.duration {
            Some(s) => {
                let secs: f64 = s.parse().ok()?;
                Some(secs * 1000.)
            }
            None => None,
        }
    }

    pub fn has_video(&self) -> bool {
        self.get_main_video().is_some()
    }

    pub fn get_thumb_stream(&self) -> Option<&Stream> {
        self.streams
            .iter()
            .find(|i| i.disposition.attached_pic == 1)
            .or_else(|| self.get_main(MediaType::Attachment))
            .or_else(|| self.get_main(MediaType::Video))
    }
}
