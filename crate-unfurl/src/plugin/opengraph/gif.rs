//! Share pages often advertise a video player, a still and the original GIF.
//! Import just the GIF; the regular media pipeline supplies our own GIFV.
use url::Url;

use super::{ExtractedData, RobotsImagePreview};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Provider {
    Giphy,
    Tenor,
    Klipy,
}

impl Provider {
    pub(super) fn page(url: &Url) -> Option<Self> {
        let path = url.path().trim_end_matches('/');
        let (prefix, slug) = path.rsplit_once('/')?;
        let kind = prefix.rsplit('/').next()?;
        if slug.is_empty() || url.port().is_some() {
            return None;
        }
        // Match the resolved host and a single-item path (possibly localized),
        // not arbitrary search/results pages with an animated social image.
        match (url.host_str()?, kind) {
            ("giphy.com" | "www.giphy.com" | "m.giphy.com", "gifs" | "stickers" | "embed") => {
                Some(Self::Giphy)
            }
            ("tenor.com" | "www.tenor.com", "view") => Some(Self::Tenor),
            ("klipy.com" | "www.klipy.com", "gifs" | "stickers") => Some(Self::Klipy),
            _ => None,
        }
    }

    fn accepts(self, url: &Url) -> bool {
        if url.scheme() != "https"
            || url.port().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return false;
        }
        let Some((server, domain)) = url.host_str().and_then(|host| host.split_once('.')) else {
            return false;
        };
        let shard = server.trim_end_matches(|c: char| c.is_ascii_digit());
        let cdn = match self {
            Self::Giphy => domain == "giphy.com" && (shard == "media" || server == "i"),
            Self::Tenor => domain == "tenor.com" && (shard == "media" || server == "c"),
            Self::Klipy => domain == "klipy.com" && matches!(shard, "static" | "media"),
        };
        let path = url.path().to_ascii_lowercase();
        cdn && path.ends_with(".gif") && !(self == Self::Giphy && path.ends_with("_s.gif"))
    }

    pub(super) fn source(self, page: &Url, data: &ExtractedData) -> Option<Url> {
        if matches!(
            data.robots_max_image_preview,
            Some(RobotsImagePreview::None | RobotsImagePreview::Standard)
        ) {
            return None;
        }
        data.images
            .entries
            .iter()
            .flat_map(|image| [image.secure_url.as_deref(), image.url.as_deref()])
            .chain([data.image_src.as_deref(), data.og_url.as_deref()])
            .flatten()
            .filter_map(|src| page.join(src).ok())
            .find(|url| self.accepts(url))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pick_the_animation_not_the_first_image_or_twitter_still() {
        let page = Url::parse("https://giphy.com/gifs/a-cat-id").unwrap();
        let mut data = ExtractedData::default();
        for name in ["giphy.webp", "giphy.gif?x=1", "giphy_s.gif"] {
            data.images
                .handle_meta("", format!("https://media3.giphy.com/media/id/{name}"));
        }
        let provider = Provider::page(&page).unwrap();
        let gif = provider.source(&page, &data).unwrap();
        assert_eq!(
            gif.as_str(),
            "https://media3.giphy.com/media/id/giphy.gif?x=1"
        );
        data.robots_max_image_preview = Some(RobotsImagePreview::None);
        assert!(provider.source(&page, &data).is_none());
    }

    #[test]
    fn only_promote_an_item_on_its_own_cdn() {
        for (page, asset) in [
            (
                "https://tenor.com/en-GB/view/cat-123",
                "https://media1.tenor.com/m/id/cat.gif",
            ),
            (
                "https://klipy.com/gifs/dog-123",
                "https://static2.klipy.com/ii/id/dog.gif",
            ),
        ] {
            let page = Url::parse(page).unwrap();
            let provider = Provider::page(&page).unwrap();
            assert!(provider.accepts(&Url::parse(asset).unwrap()));
            for other in [
                "https://media.tenor.com.example.org/id.gif",
                "https://media.giphy.com/id.gif",
                "https://static.klipy.com/poster.jpg?name=cat.gif",
                "https://media.tenor.com/id.mp4",
            ] {
                assert!(!provider.accepts(&Url::parse(other).unwrap()));
            }
        }
        for other in [
            "https://tenor.com/search/dog",
            "https://notklipy.com/gifs/dog",
        ] {
            assert!(Provider::page(&Url::parse(other).unwrap()).is_none());
        }
    }
}
