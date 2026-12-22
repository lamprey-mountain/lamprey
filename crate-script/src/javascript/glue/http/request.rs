use bytes::Bytes;
use http::Method;
use rquickjs::{
    Class, Coerced, Ctx, Exception, FromJs, JsLifetime, Object, Result as JsResult, Value,
    class::Trace, prelude::Opt,
};

use super::{clone_body, hook};
use crate::javascript::glue::{blob::Blob, http::Headers};

#[derive(Clone, Copy, Trace)]
enum Redirect {
    Follow,
    Manual,
    Error,
}

/// http request object
#[rquickjs::class]
#[derive(Clone, JsLifetime, Trace)]
pub struct Request<'js> {
    #[qjs(skip_trace)]
    pub(crate) method: Method,
    pub(crate) url: String,
    #[qjs(get)]
    pub(crate) headers: Class<'js, Headers>,
    #[qjs(get)]
    pub(crate) body: Value<'js>,
    redirect: Redirect,
    #[qjs(get)]
    signal: Value<'js>,
}

impl<'js> Request<'js> {
    // Incoming handler URLs may be paths like `/hook?event=push`, not absolute URLs.
    pub(crate) fn from_http(ctx: &Ctx<'js>, request: http::Request<Bytes>) -> JsResult<Self> {
        let (parts, bytes) = request.into_parts();
        let headers = Class::instance(
            ctx.clone(),
            Headers {
                headers: parts.headers,
            },
        )?;
        let body = if matches!(parts.method, Method::GET | Method::HEAD) {
            Value::new_null(ctx.clone())
        } else {
            hook(ctx, "extract")?.call((Blob::from_bytes(bytes, ""), headers.clone()))?
        };
        Ok(Self {
            method: parts.method,
            url: parts.uri.to_string(),
            headers,
            body,
            redirect: Redirect::Follow,
            signal: hook(ctx, "signal")?.call(())?,
        })
    }
}

#[rquickjs::methods]
#[qjs(rename_all = "camelCase")]
impl<'js> Request<'js> {
    #[qjs(constructor)]
    fn new(ctx: Ctx<'js>, input: Value<'js>, init: Opt<Option<Object<'js>>>) -> JsResult<Self> {
        let init = match init.0.flatten() {
            Some(init) => init,
            None => Object::new(ctx.clone())?,
        };
        let source = Self::from_js(&ctx, input.clone()).ok();
        let url = if let Some(req) = &source {
            req.url.clone()
        } else {
            let url = url::Url::parse(&Coerced::<String>::from_js(&ctx, input)?.0)
                .map_err(|_| Exception::throw_type(&ctx, "Invalid request URL"))?;
            if !url.username().is_empty() || url.password().is_some() {
                return Err(Exception::throw_type(&ctx, "Credentials in URL"));
            }
            url.to_string()
        };
        let method = init.get::<_, Option<String>>("method")?;
        // Handler inputs can carry arbitrary wire methods. Validate inherited ones too.
        let method = method
            .as_deref()
            .or_else(|| source.as_ref().map(|r| r.method.as_str()))
            .unwrap_or("GET");
        let method = match method.to_ascii_uppercase().as_str() {
            "GET" => Method::GET,
            "HEAD" => Method::HEAD,
            "POST" => Method::POST,
            "PUT" => Method::PUT,
            "DELETE" => Method::DELETE,
            "OPTIONS" => Method::OPTIONS,
            "CONNECT" | "TRACE" | "TRACK" => {
                return Err(Exception::throw_type(&ctx, "Forbidden request method"));
            }
            _ => Method::from_bytes(method.as_bytes())
                .map_err(|_| Exception::throw_type(&ctx, "Invalid request method"))?,
        };
        let redirect = match init.get::<_, Option<String>>("redirect")?.as_deref() {
            None => source.as_ref().map_or(Redirect::Follow, |r| r.redirect),
            Some("follow") => Redirect::Follow,
            Some("manual") => Redirect::Manual,
            Some("error") => Redirect::Error,
            Some(_) => return Err(Exception::throw_type(&ctx, "Invalid redirect mode")),
        };
        let signal: Value = init.get("signal")?;
        let signal =
            hook(&ctx, "signal")?.call((signal, source.as_ref().map(|r| r.signal.clone())))?;
        let headers = init
            .get::<_, Option<Value>>("headers")?
            .or_else(|| source.as_ref().map(|r| r.headers.clone().into_value()));
        let headers = Class::instance(ctx.clone(), Headers::from_init(&ctx, headers)?)?;
        // A null body still inherits the input stream, unlike a null signal.
        let supplied: Option<Value> = init.get("body")?;
        let transfer = supplied.is_none();
        let input = supplied
            .or_else(|| source.map(|r| r.body))
            .unwrap_or_else(|| Value::new_null(ctx.clone()));
        if !input.is_null() && matches!(method, Method::GET | Method::HEAD) {
            return Err(Exception::throw_type(&ctx, "Unexpected body"));
        }
        let body = hook(&ctx, "extract")?.call((input, headers.clone(), transfer))?;
        Ok(Self {
            method,
            url,
            headers,
            body,
            redirect,
            signal,
        })
    }

    /// the request url
    #[qjs(get)]
    fn url(&self, _ctx: Ctx<'_>) -> JsResult<String> {
        Ok(self.url.clone())
    }

    /// the http method
    #[qjs(get)]
    fn method(&self) -> &str {
        self.method.as_str()
    }

    #[qjs(get)]
    fn redirect(&self) -> &'static str {
        match self.redirect {
            Redirect::Follow => "follow",
            Redirect::Manual => "manual",
            Redirect::Error => "error",
        }
    }

    #[qjs(rename = "clone")]
    fn clone_request(&mut self, ctx: Ctx<'js>) -> JsResult<Self> {
        let headers = Class::instance(ctx.clone(), self.headers.try_borrow()?.clone())?;
        let body = clone_body(&ctx, &mut self.body)?;
        Ok(Self {
            headers,
            body,
            ..self.clone()
        })
    }
}
