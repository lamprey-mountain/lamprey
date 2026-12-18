use std::str::FromStr;
use std::time::Duration;

use axum::{
    body::to_bytes,
    extract::{Request, State, rejection::LengthLimitError},
    http::StatusCode,
    middleware::Next,
    response::{Html, IntoResponse, Response},
};
use axum_extra::TypedHeader;
use common::v1::types::{
    RoomFeature,
    error::{ApiError, ErrorCode},
    ids::{EvalId, RedexId},
    redex::{EvalInput, EvalOutcome, RedexFormat},
};
use headers::Host;
use lamprey_script::engine::ExecutionEvent;

use crate::prelude::*;

pub async fn redex_http(
    TypedHeader(host): TypedHeader<Host>,
    State(globals): State<Globals>,
    req: Request,
    next: Next,
) -> Result<Response> {
    let Some(suffix) = globals.config().scripts.public_suffix() else {
        return Ok(next.run(req).await);
    };

    let host = host.hostname().trim_end_matches('.').to_ascii_lowercase();
    let suffix = suffix.trim_matches('.').to_ascii_lowercase();
    if suffix.is_empty() {
        return Ok(next.run(req).await);
    }

    if host == suffix {
        if req.uri().path() == "/" {
            return redex_root(globals.config().html_url.as_str());
        }

        return Ok(next.run(req).await);
    }

    let Some(prefix) = host.strip_suffix(&suffix) else {
        return Ok(next.run(req).await);
    };
    let Some(prefix) = prefix.strip_suffix('.') else {
        return Ok(next.run(req).await);
    };

    if prefix.is_empty()
        || prefix.contains('.')
        || !prefix
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        return redex_not_found(globals.config().html_url.as_str());
    }

    let mut data = globals.begin_read().await?;
    let redex = if let Ok(redex_id) = RedexId::from_str(prefix) {
        data.redex_get(redex_id).await?
    } else {
        data.redex_get_by_shortname(prefix).await?
    };
    let Some(redex) = redex else {
        return redex_not_found(globals.config().html_url.as_str());
    };

    let srv = globals.services();
    let chan = srv.channels.get(redex.channel_id, None).await?;
    let Some(room_id) = chan.room_id else {
        return redex_not_found(globals.config().html_url.as_str());
    };
    let room = srv.rooms.load_snapshot(room_id, false).await?;
    room.ensure_feature(&RoomFeature::Scripts)?;

    let Some(deploy) = data.redex_deploy_get_latest_valid(redex.id).await? else {
        return Err(Error::ApiError(ApiError::from_code(
            ErrorCode::RedexNotDeployed,
        )));
    };
    drop(data);

    // Cap buffered request body well below the VM heap limit (default 8 MiB -> 1 MiB)
    let max_body_bytes = ((globals.config().scripts.limits.max_memory as usize) / 8)
        .clamp(64 * 1024, 2 * 1024 * 1024);
    let (parts, body) = req.into_parts();
    let body_bytes = to_bytes(body, max_body_bytes).await.map_err(|e| {
        if std::error::Error::source(&e).is_some_and(|s| s.is::<LengthLimitError>()) {
            Error::TooBig
        } else {
            Error::Internal(format!("Failed to read body: {}", e))
        }
    })?;
    let req_for_redex = Request::from_parts(parts, body_bytes);

    let outer_timeout = Duration::from_millis(globals.config().scripts.limits.max_cpu_wall)
        .saturating_add(Duration::from_secs(5));

    let mut handle = tokio::time::timeout(
        outer_timeout,
        srv.redexes.spawn(
            redex.id,
            deploy.id,
            EvalInput::Http {
                request: req_for_redex,
            },
        ),
    )
    .await
    .map_err(|_| {
        Error::ApiError(ApiError::with_message(
            ErrorCode::RedexError,
            "redex timed out while starting".to_string(),
        ))
    })??;

    let wait_result = tokio::time::timeout(outer_timeout, async {
        loop {
            match handle.poll().await {
                Ok(event) => match &*event {
                    ExecutionEvent::HttpResponse(res) => {
                        let (parts, bytes) = res.to_owned().into_parts();
                        let res = http::Response::from_parts(parts, axum::body::Body::from(bytes));
                        return Ok(res);
                    }
                    ExecutionEvent::Finished(EvalOutcome::Crashed) => {
                        return Err(Error::ApiError(ApiError::with_message(
                            ErrorCode::RedexError,
                            "redex crashed while generating a response".to_string(),
                        )));
                    }
                    ExecutionEvent::Finished(EvalOutcome::Timeout) => {
                        return Err(Error::ApiError(ApiError::with_message(
                            ErrorCode::RedexError,
                            "redex timed out while generating a response".to_string(),
                        )));
                    }
                    ExecutionEvent::Finished(_) => break,
                    _ => {}
                },
                Err(lamprey_script::Error::BroadcastLagged(_)) => continue,
                Err(_) => break,
            }
        }

        Err(Error::ApiError(ApiError::with_message(
            ErrorCode::RedexError,
            "redex failed to respond with a response".to_string(),
        )))
    })
    .await;

    let result = match wait_result {
        Ok(res) => res,
        Err(_) => {
            if deploy.format == RedexFormat::Javascript {
                handle.stop();
            }
            Err(Error::ApiError(ApiError::with_message(
                ErrorCode::RedexError,
                "redex timed out while generating a response".to_string(),
            )))
        }
    };
    // Include failures after spawn so a crash or timeout can be traced to its eval.
    let mut response = result.into_response();
    set_execution_headers(response.headers_mut(), redex.id, handle.eval().id);
    Ok(response)
}

fn set_execution_headers(headers: &mut http::HeaderMap, redex_id: RedexId, eval_id: EvalId) {
    // Replace all script-supplied values, including duplicates.
    for (name, id) in [
        ("lamprey-redex-id", redex_id.to_string()),
        ("lamprey-eval-id", eval_id.to_string()),
    ] {
        headers.insert(
            name,
            id.parse().expect("UUIDs are valid HTTP header values"),
        );
    }
}

fn render_page(name: &str, template: &str, html_url: &str, status: StatusCode) -> Result<Response> {
    let rendered = minijinja::Environment::new()
        .render_named_str(
            name,
            template,
            minijinja::context! {
                html_url => html_url,
            },
        )
        .map_err(|e| Error::Internal(format!("failed to render {name}: {e}")))?;

    Ok((status, Html(rendered)).into_response())
}

fn redex_root(html_url: &str) -> Result<Response> {
    render_page(
        "redex_root.html",
        include_str!("../../html/redex_root.html"),
        html_url,
        StatusCode::OK,
    )
}

fn redex_not_found(html_url: &str) -> Result<Response> {
    render_page(
        "redex_not_found.html",
        include_str!("../../html/redex_not_found.html"),
        html_url,
        StatusCode::NOT_FOUND,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn execution_headers_replace_script_values() {
        let mut headers = http::HeaderMap::new();
        let redex = RedexId::new();
        let eval = EvalId::new();
        for name in ["lamprey-redex-id", "lamprey-eval-id"] {
            headers.append(name, http::HeaderValue::from_static("wrong"));
            headers.append(name, http::HeaderValue::from_static("also-wrong"));
        }
        set_execution_headers(&mut headers, redex, eval);
        assert_eq!(headers.len(), 2);
        assert_eq!(
            headers["lamprey-redex-id"].to_str().unwrap(),
            redex.to_string()
        );
        assert_eq!(
            headers["lamprey-eval-id"].to_str().unwrap(),
            eval.to_string()
        );
    }
}
