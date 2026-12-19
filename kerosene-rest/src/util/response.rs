use axum::{
    body::Body,
    extract::Request,
    http::{HeaderValue, header},
    middleware::Next,
    response::Response,
};
use common::util::{body::Body as CommonBody, routes::EncodableResponse};
use headers::Vary;

use crate::util::headers::{Accept, add_vary};

/// encode an endpoint response in the format preferred by the request
pub fn encode<R>(response: R, accept: Accept) -> http::Response<CommonBody>
where
    R: EncodableResponse,
    R::Body: serde::Serialize,
{
    let content_type = match accept {
        Accept::Msgpack => "application/msgpack",
        Accept::Json => "application/json",
    };
    // Raw downloads and bodyless responses bypass the serializer. They don't
    // vary by Accept, even if the uploaded file happens to be JSON.
    let mut negotiated = false;
    let mut response = response.encode_with(content_type, |body| {
        negotiated = true;
        match accept {
            Accept::Msgpack => rmp_serde::to_vec_named(body).unwrap(),
            Accept::Json => serde_json::to_vec(body).unwrap(),
        }
    });
    if negotiated {
        add_vary(response.headers_mut(), Vary::from(header::ACCEPT));
    }
    response
}

/// middleware that converts json error responses to msgpack when the client
/// prefers it.
///
/// successful responses are encoded directly from their typed json body by
/// [`encode`], so they keep the correct serde representation (for example,
/// binary values are sent as msgpack bytes instead of base64).
pub async fn msgpack_errors(req: Request, next: Next) -> Response {
    let accept = Accept::from_headers(req.headers());
    let mut res = next.run(req).await;

    if res.status().is_success() {
        return res;
    }

    let is_json = res
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("application/json"));

    if !is_json {
        return res;
    }

    add_vary(res.headers_mut(), Vary::from(header::ACCEPT));
    if accept != Accept::Msgpack {
        return res;
    }
    let (mut parts, body) = res.into_parts();

    let Ok(bytes) = axum::body::to_bytes(body, usize::MAX).await else {
        return Response::from_parts(parts, Body::empty());
    };

    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return Response::from_parts(parts, Body::from(bytes));
    };

    let Ok(msgpack) = rmp_serde::to_vec_named(&value) else {
        return Response::from_parts(parts, Body::from(bytes));
    };

    parts.headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/msgpack"),
    );

    Response::from_parts(parts, Body::from(msgpack))
}

#[cfg(test)]
mod tests {
    use common::v1::routes::{
        automod::automod_rule_list, flume::flume_ping, media_proxy::media_get,
    };

    use super::*;

    #[test]
    fn only_negotiated_responses_vary_on_accept() {
        for (accept, mime) in [
            (Accept::Json, "application/json"),
            (Accept::Msgpack, "application/msgpack"),
        ] {
            let response = encode(automod_rule_list::Response { rules: vec![] }, accept);
            assert_eq!(response.headers()[header::VARY], "accept");
            assert_eq!(response.headers()[header::CONTENT_TYPE], mime);
        }
        let raw = media_get::Response {
            status: http::StatusCode::OK,
            headers: [(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            )]
            .into_iter()
            .collect(),
            body: CommonBody::empty(),
        };
        let empty = flume_ping::Response {};
        for response in [encode(raw, Accept::Msgpack), encode(empty, Accept::Json)] {
            assert!(!response.headers().contains_key(header::VARY));
        }
    }
}
