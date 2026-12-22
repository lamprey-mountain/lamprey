use bytes::Bytes;
use http::{HeaderName, HeaderValue};
use rquickjs::{
    Class, Coerced, Ctx, Exception, JsLifetime, Object, Promise, Result as JsResult, Value,
    class::Trace, prelude::Opt,
};

use super::{clone_body, hook};
use crate::javascript::glue::{blob::Blob, http::Headers};

/// http response object
#[rquickjs::class(rename_all = "camelCase")]
#[derive(Clone, JsLifetime, Trace)]
pub struct Response<'js> {
    pub(crate) status: u16,
    pub(crate) url: String,
    #[qjs(get)]
    pub(crate) headers: Class<'js, Headers>,
    #[qjs(get)]
    pub(crate) body: Value<'js>,
    pub(crate) redirected: bool,
    #[qjs(get)]
    status_text: String,
}

impl<'js> Response<'js> {
    pub(crate) async fn into_http(self, ctx: &Ctx<'js>) -> JsResult<http::Response<Bytes>> {
        let status = http::StatusCode::from_u16(self.status)
            .map_err(|_| Exception::throw_type(ctx, "Invalid response status"))?;
        let headers = self.headers.try_borrow()?.clone().into_http(ctx)?;
        let body: Promise = hook(ctx, "consume")?.call((self.body,))?;
        let blob = body.into_future::<Class<Blob>>().await?;
        let mut response = http::Response::new(blob.try_borrow()?.data.clone());
        *response.status_mut() = status;
        *response.headers_mut() = headers;
        Ok(response)
    }
}

#[rquickjs::methods]
#[qjs(rename_all = "camelCase")]
impl<'js> Response<'js> {
    #[qjs(constructor)]
    fn new(ctx: Ctx<'js>, body: Opt<Value<'js>>, init: Opt<Option<Object<'js>>>) -> JsResult<Self> {
        let mut status = 200;
        let mut status_text = String::new();
        let mut headers = Headers::default();
        if let Some(init) = init.0.flatten() {
            if let Some(code) = init.get::<_, Option<Coerced<f64>>>("status")? {
                if !(200.0..=599.0).contains(&code.0) || code.0.fract() != 0.0 {
                    return Err(Exception::throw_range(&ctx, "Invalid response status"));
                }
                status = code.0 as u16;
            }
            status_text = init
                .get::<_, Option<String>>("statusText")?
                .unwrap_or_default();
            if !status_text
                .chars()
                .all(|c| matches!(c, '\t' | ' '..='~' | '\u{80}'..='\u{ff}'))
            {
                return Err(Exception::throw_type(&ctx, "Invalid status text"));
            }
            headers = Headers::from_init(&ctx, init.get("headers")?)?;
        }
        let headers = Class::instance(ctx.clone(), headers)?;
        let body = match body.0.filter(|v| !v.is_null() && !v.is_undefined()) {
            None => Value::new_null(ctx.clone()),
            Some(_) if matches!(status, 204 | 205 | 304) => {
                return Err(Exception::throw_type(&ctx, "Unexpected body"));
            }
            Some(input) => hook(&ctx, "extract")?.call((input, headers.clone()))?,
        };
        Ok(Self {
            status,
            headers,
            body,
            url: String::new(),
            redirected: false,
            status_text,
        })
    }

    /// http status code
    #[qjs(get)]
    fn status(&self, _ctx: Ctx<'_>) -> JsResult<u16> {
        Ok(self.status)
    }

    /// response url
    #[qjs(get)]
    fn url(&self, _ctx: Ctx<'_>) -> JsResult<String> {
        Ok(self.url.clone())
    }

    #[qjs(get, rename = "type")]
    fn ty(&self) -> &'static str {
        if self.status == 0 { "error" } else { "default" }
    }

    /// true if response status is a success
    ///
    /// (in the range 200-299)
    #[qjs(get)]
    fn ok(&self) -> JsResult<bool> {
        Ok((200..300).contains(&self.status))
    }

    /// true if response was redirected
    #[qjs(get)]
    fn redirected(&self, _ctx: Ctx<'_>) -> JsResult<bool> {
        Ok(self.redirected)
    }

    #[qjs(rename = "clone")]
    fn clone_response(&mut self, ctx: Ctx<'js>) -> JsResult<Self> {
        let headers = Class::instance(ctx.clone(), self.headers.try_borrow()?.clone())?;
        let body = clone_body(&ctx, &mut self.body)?;
        Ok(Self {
            headers,
            body,
            ..self.clone()
        })
    }

    #[qjs(static, rename = "json")]
    fn new_json(ctx: Ctx<'js>, data: Value<'js>, init: Opt<Option<Object<'js>>>) -> JsResult<Self> {
        let json = ctx
            .json_stringify(data)?
            .ok_or_else(|| Exception::throw_type(&ctx, "Value is not JSON"))?
            .to_string()?;
        let body = Blob::from_bytes(json.into(), "application/json");
        let body = Class::instance(ctx.clone(), body)?.into_value();
        Self::new(ctx, Opt(Some(body)), init)
    }

    /// create a new network error response
    #[qjs(static, rename = "error")]
    fn new_error(ctx: Ctx<'js>) -> JsResult<Self> {
        let mut response = Self::new(ctx, Opt(None), Opt(None))?;
        response.status = 0;
        Ok(response)
    }

    /// create a new redirect response
    #[qjs(static, rename = "redirect")]
    fn new_redirect(ctx: Ctx<'js>, url: Coerced<String>, status: Opt<u16>) -> JsResult<Self> {
        let status = status.0.unwrap_or(302);
        if !matches!(status, 301 | 302 | 303 | 307 | 308) {
            return Err(Exception::throw_range(&ctx, "Invalid redirect status code"));
        }
        let url = url::Url::parse(&url.0)
            .map_err(|_| Exception::throw_type(&ctx, "Invalid redirect URL"))?;
        let loc_val = HeaderValue::from_str(url.as_str())
            .map_err(|_| Exception::throw_type(&ctx, "Invalid redirect URL"))?;
        let mut response = Self::new(ctx, Opt(None), Opt(None))?;
        response.status = status;
        response
            .headers
            .try_borrow_mut()?
            .headers
            .insert(HeaderName::from_static("location"), loc_val);
        Ok(response)
    }
}
