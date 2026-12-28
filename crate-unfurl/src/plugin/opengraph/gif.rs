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

    // Offline fixtures. Omit GIPHY's per-request tracking segment.
    const TADPOLE: &str = "https://media4.giphy.com/media/gw3UuzvDEYyjG4q4/giphy.gif";

    #[test]
    fn pick_the_animation_not_the_first_image_or_twitter_still() {
        let page = Url::parse(
            "https://giphy.com/gifs/usfws-lamprey-pacific-can-i-hang-out-Bh6UZtLrIUJY7OWZHl",
        )
        .unwrap();
        let mut data = ExtractedData::default();
        for name in ["giphy.webp", "giphy.gif?ct=g", "giphy_s.gif"] {
            data.images.handle_meta(
                "",
                format!("https://media4.giphy.com/media/Bh6UZtLrIUJY7OWZHl/{name}"),
            );
        }
        let provider = Provider::page(&page).unwrap();
        let gif = provider.source(&page, &data).unwrap();
        assert_eq!(
            gif.as_str(),
            "https://media4.giphy.com/media/Bh6UZtLrIUJY7OWZHl/giphy.gif?ct=g"
        );
        data.robots_max_image_preview = Some(RobotsImagePreview::None);
        assert!(provider.source(&page, &data).is_none());
    }

    #[test]
    fn a_tadpole_still_is_not_an_animation() {
        let page = Url::parse(
            "https://giphy.com/gifs/pbsnature-tadpole-fabulous-frogs-pbs-nature-gw3UuzvDEYyjG4q4",
        )
        .unwrap();
        let provider = Provider::page(&page).unwrap();
        let mut data = ExtractedData::default();
        data.images.handle_meta("", TADPOLE.replace(".gif", "_s.gif"));
        assert!(provider.source(&page, &data).is_none());
        data.images.handle_meta("", TADPOLE.to_owned());
        assert_eq!(provider.source(&page, &data).unwrap().as_str(), TADPOLE);
    }

    #[test]
    fn only_promote_an_item_on_its_own_cdn() {
        for (page, asset) in [
            (
                "https://tenor.com/en-GB/view/madotsuki-yume-nikki-dancing-celebrate-celebration-gif-17792740",
                "https://media1.tenor.com/m/pPYhZuIQtFgAAAAC/madotsuki-yume-nikki.gif",
            ),
            (
                "https://klipy.com/gifs/bumbur95-gamba",
                "https://static2.klipy.com/ii/4493325008d34b7bf8cd6813cd5c1619/19/5e/nKAw7B8ULYqxPU4cYjQr.gif",
            ),
            (
                "https://klipy.com/gifs/transmission-transmit",
                "https://static2.klipy.com/ii/4e7bea9f7a3371424e6c16ebc93252fe/c4/7f/3NLc1vtMasL0I0.gif",
            ),
        ] {
            let page = Url::parse(page).unwrap();
            let provider = Provider::page(&page).unwrap();
            let mut data = ExtractedData {
                image_src: Some(asset.to_owned()),
                ..Default::default()
            };
            data.images.handle_meta("", TADPOLE.to_owned());
            assert_eq!(provider.source(&page, &data).unwrap().as_str(), asset);
            for other in [
                "https://media.tenor.com.example.org/id.gif",
                TADPOLE,
                "https://static.klipy.com/poster.jpg?name=transmission.gif",
                "https://media.tenor.com/id.mp4",
            ] {
                assert!(!provider.accepts(&Url::parse(other).unwrap()));
            }
        }
        for other in [
            "https://tenor.com/search/madotsuki",
            "https://klipy.example.org/gifs/transmission-transmit",
        ] {
            assert!(Provider::page(&Url::parse(other).unwrap()).is_none());
        }
    }
}
