use core::ops::Deref;
use std::{fmt::Display, str::FromStr};

use crate::util::registry::export_models;

use mediatype::{MediaTypeBuf, MediaTypeError};
#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

/// A mime/media type
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct Mime(String);

impl Mime {
    pub fn parse(&self) -> Result<MediaTypeBuf, MediaTypeError> {
        self.0.parse()
    }

    /// The GIFV route accepts GIFs regardless of filename or MIME parameters.
    pub fn is_gif(&self) -> bool {
        self.parse()
            .is_ok_and(|mime| mime.essence().to_string().eq_ignore_ascii_case("image/gif"))
    }
}

impl FromStr for Mime {
    type Err = MediaTypeError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        // Validate the string can be parsed into a MediaTypeBuf
        s.parse::<MediaTypeBuf>()?;
        Ok(Self(s.to_string()))
    }
}

impl Deref for Mime {
    type Target = String;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Display for Mime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[cfg(feature = "utoipa")]
mod schema {
    use utoipa::{
        PartialSchema, ToSchema,
        openapi::{RefOr, Schema},
        schema,
    };

    use super::Mime;

    impl PartialSchema for Mime {
        fn schema() -> RefOr<Schema> {
            let schema = schema!(String)
                .title(Some("Mime"))
                .description(Some("a mime/media type"))
                .examples([
                    serde_json::json!("application/json"),
                    serde_json::json!("image/png"),
                    serde_json::json!("text/plain"),
                ])
                .build();
            RefOr::T(Schema::Object(schema))
        }
    }

    impl ToSchema for Mime {}
}

export_models!(Mime);
