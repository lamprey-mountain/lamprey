use rquickjs::{
    Class, Coerced, Ctx, Exception, FromJs, IntoJs, Iterable, JsLifetime, Result as JsResult,
    Value,
    class::Trace,
    prelude::{List, Opt},
};

use super::super::blob::{Blob, File, now_millis};

#[derive(Clone, JsLifetime, Trace)]
struct Entry<'js> {
    name: String,
    value: Value<'js>,
}

#[derive(Clone, Default, JsLifetime, Trace)]
#[rquickjs::class]
pub struct FormData<'js> {
    // Keep the original JS File so get() preserves object identity.
    fields: Vec<Entry<'js>>,
}

fn field<'js>(
    ctx: &Ctx<'js>,
    value: Value<'js>,
    filename: Opt<Option<String>>,
) -> JsResult<Value<'js>> {
    let filename = filename.0.flatten();
    let file = if let Ok(mut file) = File::from_js(ctx, value.clone()) {
        let Some(name) = filename else {
            return Ok(value);
        };
        file.name = name;
        file
    } else if let Ok(blob) = Blob::from_js(ctx, value.clone()) {
        File {
            blob,
            name: filename.unwrap_or_else(|| "blob".into()),
            last_modified: now_millis(),
        }
    } else if filename.is_some() {
        return Err(Exception::throw_type(ctx, "Expected a Blob"));
    } else {
        return Coerced::<String>::from_js(ctx, value)?.0.into_js(ctx);
    };
    file.into_js(ctx)
}

#[rquickjs::methods]
#[qjs(rename_all = "camelCase")]
impl<'js> FormData<'js> {
    #[qjs(constructor)]
    fn new() -> Self {
        Self { fields: Vec::new() }
    }

    /// append a value to a field
    fn append(
        &mut self,
        ctx: Ctx<'js>,
        name: String,
        value: Value<'js>,
        filename: Opt<Option<String>>,
    ) -> JsResult<()> {
        self.fields.push(Entry {
            name,
            value: field(&ctx, value, filename)?,
        });
        Ok(())
    }

    /// remove a field
    fn delete(&mut self, name: String) {
        self.fields.retain(|entry| entry.name != name);
    }

    /// get a field value
    fn get(&self, name: String) -> Option<Value<'js>> {
        self.fields
            .iter()
            .find(|entry| entry.name == name)
            .map(|entry| entry.value.clone())
    }

    /// get all field values
    fn get_all(&self, name: String) -> Vec<Value<'js>> {
        self.fields
            .iter()
            .filter(|entry| entry.name == name)
            .map(|entry| entry.value.clone())
            .collect()
    }

    /// check if a field exists
    fn has(&self, name: String) -> bool {
        self.fields.iter().any(|entry| entry.name == name)
    }

    /// set a field value
    fn set(
        &mut self,
        ctx: Ctx<'js>,
        name: String,
        value: Value<'js>,
        filename: Opt<Option<String>>,
    ) -> JsResult<()> {
        let value = field(&ctx, value, filename)?;
        let index = self
            .fields
            .iter()
            .position(|entry| entry.name == name)
            .unwrap_or(self.fields.len());
        self.fields.retain(|entry| entry.name != name);
        self.fields.insert(index, Entry { name, value });
        Ok(())
    }

    /// iterate over all field entries
    fn entries(&self, ctx: Ctx<'js>) -> JsResult<Value<'js>> {
        Iterable::from(
            self.fields
                .clone()
                .into_iter()
                .map(|entry| List((entry.name, entry.value))),
        )
        .into_js(&ctx)
    }
}

pub(super) async fn decode<'js>(
    ctx: Ctx<'js>,
    body: Class<'js, Blob>,
    ty: String,
) -> JsResult<FormData<'js>> {
    let bytes = body.try_borrow()?.data.clone();
    let mut result = FormData::new();
    let mime = ty.split(';').next().unwrap_or_default().trim();
    if mime.eq_ignore_ascii_case("application/x-www-form-urlencoded") {
        for (key, value) in
            url::form_urlencoded::parse(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))
        {
            result.fields.push(Entry {
                name: key.into_owned(),
                value: value.as_ref().into_js(&ctx)?,
            });
        }
        return Ok(result);
    }

    let invalid = || Exception::throw_type(&ctx, "Invalid multipart form data");
    let boundary = multer::parse_boundary(&ty).map_err(|_| invalid())?;
    if !(1..=70).contains(&boundary.len()) {
        return Err(invalid());
    }
    let stream = futures::stream::once(async move { Ok::<_, std::convert::Infallible>(bytes) });
    let mut form = multer::Multipart::new(stream, boundary);
    while let Some(part) = form.next_field().await.map_err(|_| invalid())? {
        let disposition = part
            .headers()
            .get(http::header::CONTENT_DISPOSITION)
            .and_then(|v| std::str::from_utf8(v.as_bytes()).ok())
            .ok_or_else(invalid)?;
        let (kind, params) = disposition.split_once(';').ok_or_else(invalid)?;
        if !kind.trim().eq_ignore_ascii_case("form-data") {
            return Err(invalid());
        }
        let name = quoted(params, "name")
            .or_else(|| part.name())
            .ok_or_else(invalid)?
            .to_owned();
        let filename = quoted(params, "filename")
            .or_else(|| part.file_name())
            .map(str::to_owned);
        let ty = part
            .content_type()
            .map_or_else(|| "text/plain".into(), ToString::to_string);
        let data = part.bytes().await.map_err(|_| invalid())?;
        let value = if let Some(filename) = filename {
            File::from_bytes(data, filename, ty, now_millis()).into_js(&ctx)?
        } else {
            let text = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&data);
            String::from_utf8_lossy(text).as_ref().into_js(&ctx)?
        };
        result.fields.push(Entry { name, value });
    }
    Ok(result)
}

// Browsers escape quotes as %22, so a trailing backslash in a name is
// literal. multer interprets it as escaping the closing quote instead.
fn quoted<'a>(params: &'a str, key: &str) -> Option<&'a str> {
    let mut chunks = params.split('"');
    while let (Some(prefix), Some(value)) = (chunks.next(), chunks.next()) {
        let parameter = prefix.rsplit(';').next()?.trim().strip_suffix('=');
        if parameter.is_some_and(|k| k.trim().eq_ignore_ascii_case(key)) {
            return Some(value);
        }
    }
    None
}
