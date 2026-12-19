use std::net::IpAddr;

use crate::prelude::*;
use axum::response::{IntoResponseParts, ResponseParts};
use common::v1::types::{UserId, util::Time};
use headers::{
    AcceptRanges, Authorization, CacheControl, ContentLength, ETag, HeaderMapExt, IfMatch,
    IfModifiedSince, IfNoneMatch, IfRange, LastModified, Vary, authorization::Bearer,
};
use http::{HeaderMap, HeaderValue, header, request::Parts};
use kerosene_core::error::ErrorCode;
use typed_headers::{
    Accept as TypedAccept, HeaderMapExt as TypedHeaderMapExt,
    http::{HeaderMap as TypedHeaderMap, HeaderValue as TypedHeaderValue, header as typed_header},
};

/// raw request headers for a request
// PERF: find some way to make this struct smaller?
#[derive(Debug, Default)]
pub struct HeadersRequest {
    /// authorization
    pub authorization: Option<Authorization<Bearer>>,

    /// x-reason
    pub reason: Option<String>,

    /// idempotency-key
    pub idempotency_key: Option<String>,

    /// x-puppet-id
    pub puppet_id: Option<UserId>,

    /// x-timestamp
    pub timestamp: Option<Time>,

    /// if-match
    pub if_match: Option<IfMatch>,

    /// if-none-match
    pub if_none_match: Option<IfNoneMatch>,

    /// if-modified-since
    pub if_modified_since: Option<IfModifiedSince>,

    /// if-range
    pub if_range: Option<IfRange>,

    /// content-type
    pub content_type: ContentType,

    /// accept
    pub accept: Accept,

    /// user-agent
    pub user_agent: Option<String>,

    /// x-forwarded-for
    pub ip_addr: Option<IpAddr>,

    /// range
    pub range: Option<headers::Range>,
    // TODO: handle these headers
    // accept-encoding (probably not, this should be handled by the reverse proxy?)
    // origin
}

/// raw response headers for a request
#[derive(Debug, Default)]
pub struct HeadersResponse {
    pub etag: Option<ETag>,
    pub last_modified: Option<LastModified>,
    pub accept_ranges: Option<AcceptRanges>,
    pub cache_control: Option<CacheControl>,
    pub content_disposition: Option<HeaderValue>,
    pub content_length: Option<ContentLength>,
    pub content_type: Option<headers::ContentType>,
    pub content_range: Option<headers::ContentRange>,
    pub vary: Option<Vary>,
}

/// parsed accept header
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Accept {
    /// prefer json responses
    #[default]
    Json,

    /// prefer msgpack responses
    ///
    /// - `application/vnd.msgpack`
    /// - `application/msgpack`
    /// - `application/x-msgpack`
    Msgpack,
}

impl Accept {
    /// parse the accept header, preferring msgpack when it is at least as
    /// preferred as json
    pub(crate) fn from_headers(headers: &HeaderMap) -> Self {
        // HACK: typed-headers 0.2 depends on http 0.2, so its typed HeaderMap
        // cannot be used directly with our http 1 HeaderMap
        let mut typed = TypedHeaderMap::new();
        for value in headers.get_all(http::header::ACCEPT) {
            let Ok(value) = TypedHeaderValue::from_bytes(value.as_bytes()) else {
                continue;
            };
            typed.append(typed_header::ACCEPT, value);
        }

        let Ok(Some(accept)) = TypedHeaderMapExt::typed_get::<TypedAccept>(&typed) else {
            return Self::Json;
        };

        let (mut json_q, mut msgpack_q) = (None::<u16>, None::<u16>);

        for item in accept.iter() {
            let q = item.quality.as_u16();
            if q == 0 {
                continue;
            }

            let slot = match item.item.essence_str() {
                "application/json" => &mut json_q,
                "application/msgpack" | "application/vnd.msgpack" | "application/x-msgpack" => {
                    &mut msgpack_q
                }
                _ => continue,
            };

            let current = slot.unwrap_or(0);
            *slot = Some(current.max(q));
        }

        match (msgpack_q, json_q) {
            (Some(msgpack), Some(json)) if msgpack < json => Self::Json,
            (Some(_), _) => Self::Msgpack,
            _ => Self::Json,
        }
    }
}

/// parsed content type header
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum ContentType {
    /// json body
    ///
    /// - `application/json`
    Json,

    /// form encoded body
    ///
    /// - `application/x-www-form-urlencoded`
    Form,

    /// msgpack request body
    ///
    /// - `application/vnd.msgpack`
    /// - `application/msgpack`
    /// - `application/x-msgpack`
    Msgpack,

    /// multipart request body
    ///
    /// - `multipart/form-data`
    Multipart,

    /// invalid or unknown content type
    Invalid,

    /// missing content type header
    #[default]
    Missing,
}

impl ContentType {
    /// parse a content-type header value, ignoring any parameters
    pub(crate) fn from_header_value(value: &str) -> Self {
        let essence = value
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();

        let suffix = essence.rsplit_once('+').map(|(_, suffix)| suffix);

        match essence.as_str() {
            "application/json" => Self::Json,
            "application/x-www-form-urlencoded" => Self::Form,
            "application/msgpack" | "application/vnd.msgpack" | "application/x-msgpack" => {
                Self::Msgpack
            }
            "multipart/form-data" => Self::Multipart,
            // structured syntax suffix, e.g. `application/foo+json`
            _ => match suffix {
                Some("json") => Self::Json,
                Some("msgpack") => Self::Msgpack,
                _ => Self::Invalid,
            },
        }
    }
}

impl HeadersRequest {
    pub fn from_parts(parts: &Parts) -> Result<Self> {
        let accept = Accept::from_headers(&parts.headers);

        let content_type = parts
            .headers
            .get(http::header::CONTENT_TYPE)
            .and_then(|h| h.to_str().ok())
            .map(ContentType::from_header_value)
            .unwrap_or(ContentType::Missing);

        let reason = parts
            .headers
            .get("x-reason")
            .and_then(|h| h.to_str().ok())
            .map(|h| h.to_string());

        if let Some(ref reason) = reason {
            if reason.chars().count() > 1024 {
                return Err(ApiError::with_message(
                    ErrorCode::BadHeader,
                    "X-Audit-Reason must be 1024 characters or less".to_string(),
                )
                .into());
            }
        }

        // TODO: handle x-real-ip
        let ip_addr = client_ip(&parts.headers);

        Ok(Self {
            authorization: parts.headers.typed_get(),
            reason,
            idempotency_key: parts
                .headers
                .get("idempotency-key")
                .and_then(|h| h.to_str().ok())
                .map(|h| h.to_string()),
            puppet_id: parts
                .headers
                .get("x-puppet-id")
                .and_then(|h| h.to_str().ok())
                .and_then(|h| h.parse().ok()),
            timestamp: parts
                .headers
                .get("x-timestamp")
                .and_then(|h| h.to_str().ok())
                .and_then(|h| h.parse::<i64>().ok())
                .and_then(|secs| time::OffsetDateTime::from_unix_timestamp(secs).ok())
                .map(Time::from),
            if_match: parts.headers.typed_get(),
            if_none_match: parts.headers.typed_get(),
            if_modified_since: parts.headers.typed_get(),
            if_range: parts.headers.typed_get(),
            content_type,
            accept,
            user_agent: parts
                .headers
                .get("user-agent")
                .and_then(|h| h.to_str().ok())
                .map(|s| s.to_string()),
            ip_addr,
            range: parts.headers.typed_get(),
        })
    }
}

impl HeadersResponse {
    fn apply(self, headers: &mut HeaderMap) {
        if let Some(etag) = self.etag {
            headers.typed_insert(etag);
        }
        if let Some(last_modified) = self.last_modified {
            headers.typed_insert(last_modified);
        }
        if let Some(accept_ranges) = self.accept_ranges {
            headers.typed_insert(accept_ranges);
        }
        if let Some(cache_control) = self.cache_control {
            headers.typed_insert(cache_control);
        }
        if let Some(content_disposition) = self.content_disposition {
            headers.insert(http::header::CONTENT_DISPOSITION, content_disposition);
        }
        if let Some(content_length) = self.content_length {
            headers.typed_insert(content_length);
        }
        if let Some(content_type) = self.content_type {
            headers.typed_insert(content_type);
        }
        if let Some(content_range) = self.content_range {
            headers.typed_insert(content_range);
        }
        if let Some(vary) = self.vary {
            add_vary(headers, vary);
        }
    }
}

impl IntoResponseParts for HeadersResponse {
    type Error = Error;

    fn into_response_parts(self, mut res: ResponseParts) -> Result<ResponseParts> {
        self.apply(res.headers_mut());
        Ok(res)
    }
}

impl From<HeadersResponse> for HeaderMap {
    fn from(value: HeadersResponse) -> Self {
        let mut headers = HeaderMap::new();
        value.apply(&mut headers);
        headers
    }
}

/// Preserve other cache keys (e.g. CORS), including multiple Vary lines.
pub(super) fn add_vary(headers: &mut HeaderMap, vary: Vary) {
    let Some(current) = headers.typed_get::<Vary>() else {
        headers.typed_insert(vary);
        return;
    };
    if vary.is_any() {
        headers.typed_insert(vary);
    } else if !current.is_any() {
        for name in vary.iter_strs() {
            if !current
                .iter_strs()
                .any(|key| key.eq_ignore_ascii_case(name))
            {
                headers.append(
                    header::VARY,
                    HeaderValue::from_str(name).expect("valid Vary token"),
                );
            }
        }
    }
}

/// get the first client address from `X-Forwarded-For`
pub fn client_ip(headers: &HeaderMap) -> Option<IpAddr> {
    headers
        .get("x-forwarded-for")
        .and_then(|h| h.to_str().ok())
        .and_then(|s| s.split(',').next())
        .map(|s| s.trim())
        .and_then(|s| s.parse().ok())
}

#[cfg(test)]
mod tests {
    use axum::response::IntoResponse;

    use super::*;

    #[test]
    fn vary_preserves_existing_fields_and_wildcards() {
        let accept = || HeadersResponse {
            vary: Some(Vary::from(header::ACCEPT)),
            ..Default::default()
        };
        assert_eq!(HeaderMap::from(accept())[header::VARY], "accept");
        let mut headers = HeaderMap::new();
        headers.append(header::VARY, HeaderValue::from_static("Origin"));
        headers.append(
            header::VARY,
            HeaderValue::from_static("Accept-Encoding, User-Agent"),
        );
        let response = (accept(), (headers, ()).into_response()).into_response();
        let mut headers = response.into_parts().0.headers;
        add_vary(&mut headers, Vary::from(header::ORIGIN));
        let vary = headers.typed_get::<Vary>().unwrap();
        assert_eq!(
            vary.iter_strs().collect::<Vec<_>>(),
            ["Origin", "Accept-Encoding", "User-Agent", "accept"]
        );

        add_vary(&mut headers, Vary::any());
        add_vary(&mut headers, Vary::from(header::ACCEPT));
        assert_eq!(headers.get_all(header::VARY).iter().count(), 1);
        assert_eq!(headers[header::VARY], "*");
    }
}
