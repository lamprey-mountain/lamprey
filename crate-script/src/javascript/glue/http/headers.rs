use http::{HeaderMap, HeaderName, HeaderValue, header::SET_COOKIE};
use rquickjs::{
    Coerced, Ctx, Exception, FromJs, IntoJs, Iterable, JsIterator, JsLifetime, Result as JsResult,
    Value,
    atom::PredefinedAtom,
    class::{Trace, Tracer},
    prelude::Opt,
};

/// http headers
#[rquickjs::class]
#[derive(Clone, Default, JsLifetime)]
pub struct Headers {
    pub(crate) headers: HeaderMap,
}

impl<'js> Trace<'js> for Headers {
    fn trace<'a>(&self, _tracer: Tracer<'a, 'js>) {}
}

fn key(ctx: &Ctx<'_>, name: &str) -> JsResult<HeaderName> {
    HeaderName::from_bytes(name.as_bytes())
        .map_err(|_| Exception::throw_type(ctx, "Invalid header name"))
}

fn field(ctx: &Ctx<'_>, value: &str) -> JsResult<HeaderValue> {
    // Fetch headers are ByteStrings, not UTF-8 encoded strings.
    let invalid = || Exception::throw_type(ctx, "Invalid header value");
    let bytes = value
        .trim_matches([' ', '\t', '\r', '\n'])
        .chars()
        .map(u8::try_from)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| invalid())?;
    HeaderValue::from_bytes(&bytes).map_err(|_| invalid())
}

fn text(value: &HeaderValue) -> String {
    value.as_bytes().iter().copied().map(char::from).collect()
}

impl Headers {
    pub(super) fn from_init<'js>(ctx: &Ctx<'js>, init: Option<Value<'js>>) -> JsResult<Self> {
        let mut headers = Self::default();
        let Some(init) = init.filter(|v| !v.is_undefined()) else {
            return Ok(headers);
        };
        if let Ok(existing) = Self::from_js(ctx, init.clone()) {
            return Ok(existing);
        }
        let obj = init
            .as_object()
            .ok_or_else(|| Exception::throw_type(ctx, "Invalid headers"))?;
        if obj.contains_key(PredefinedAtom::SymbolIterator)? {
            for pair in JsIterator::<JsIterator<Coerced<String>>>::from_js(ctx, init)? {
                let mut pair = pair?;
                let bad_pair = || Exception::throw_type(ctx, "Expected a header pair");
                let name = pair.next().transpose()?.ok_or_else(bad_pair)?.0;
                let value = pair.next().transpose()?.ok_or_else(bad_pair)?.0;
                if pair.next().transpose()?.is_some() {
                    return Err(bad_pair());
                }
                headers.append(ctx.clone(), name, value)?;
            }
        } else {
            for pair in obj.props::<String, Coerced<String>>() {
                let (name, value) = pair?;
                headers.append(ctx.clone(), name, value.0)?;
            }
        }
        Ok(headers)
    }

    fn join(&self, name: &HeaderName) -> String {
        self.headers
            .get_all(name)
            .iter()
            .map(text)
            .collect::<Vec<_>>()
            .join(", ")
    }

    // Fold repeated values only when reading, never rebuild a growing string on append.
    pub(super) fn into_http(mut self, ctx: &Ctx<'_>) -> JsResult<HeaderMap> {
        let size: usize = self
            .headers
            .iter()
            .map(|(k, v)| k.as_str().len() + v.len() + 4)
            .sum();
        if size > 65536 {
            return Err(Exception::throw_type(ctx, "Headers too large"));
        }
        for name in self.headers.keys().cloned().collect::<Vec<_>>() {
            if name != SET_COOKIE && self.headers.get_all(&name).iter().nth(1).is_some() {
                let value = field(ctx, &self.join(&name))?;
                self.headers.insert(name, value);
            }
        }
        Ok(self.headers)
    }
}

#[rquickjs::methods]
#[qjs(rename_all = "camelCase")]
impl Headers {
    #[qjs(constructor)]
    fn new<'js>(ctx: Ctx<'js>, init: Opt<Value<'js>>) -> JsResult<Self> {
        Self::from_init(&ctx, init.0)
    }

    /// append a value to a header
    fn append(&mut self, ctx: Ctx<'_>, name: String, value: String) -> JsResult<()> {
        self.headers
            .try_append(key(&ctx, &name)?, field(&ctx, &value)?)
            .map_err(|_| Exception::throw_type(&ctx, "Too many headers"))?;
        Ok(())
    }

    /// remove a header
    fn delete(&mut self, ctx: Ctx<'_>, name: String) -> JsResult<()> {
        self.headers.remove(key(&ctx, &name)?);
        Ok(())
    }

    /// get a header value
    fn get(&self, ctx: Ctx<'_>, name: String) -> JsResult<Option<String>> {
        let name = key(&ctx, &name)?;
        Ok(self.headers.contains_key(&name).then(|| self.join(&name)))
    }

    /// check if a header exists
    fn has(&self, ctx: Ctx<'_>, name: String) -> JsResult<bool> {
        Ok(self.headers.contains_key(key(&ctx, &name)?))
    }

    /// set a header value
    fn set(&mut self, ctx: Ctx<'_>, name: String, value: String) -> JsResult<()> {
        self.headers
            .try_insert(key(&ctx, &name)?, field(&ctx, &value)?)
            .map_err(|_| Exception::throw_type(&ctx, "Too many headers"))?;
        Ok(())
    }

    /// iterate over all header entries
    fn entries<'js>(&self, ctx: Ctx<'js>) -> JsResult<Value<'js>> {
        let mut entries: Vec<_> = self
            .headers
            .keys()
            .filter(|name| *name != SET_COOKIE)
            .map(|name| vec![name.to_string(), self.join(name)])
            .collect();
        entries.extend(
            self.get_set_cookie()
                .into_iter()
                .map(|cookie| vec![SET_COOKIE.to_string(), cookie]),
        );
        entries.sort_by(|a, b| a[0].cmp(&b[0]));
        Iterable::from(entries).into_js(&ctx)
    }

    /// get the Set-Cookie header(s)
    fn get_set_cookie(&self) -> Vec<String> {
        self.headers.get_all(SET_COOKIE).iter().map(text).collect()
    }
}
