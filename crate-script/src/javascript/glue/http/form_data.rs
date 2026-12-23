use bytes::Bytes;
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

enum Decoded {
    Text(String),
    File(File),
}

#[derive(Clone, Copy)]
enum PartText {
    Name,
    Filename,
    Value,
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

// Snapshot the form at construction. Coalesce text and framing, but never
// copy file contents into the framing buffer or materialize them on the JS heap.
pub(super) fn encode<'js>(form: Class<'js, FormData<'js>>) -> JsResult<List<(String, Vec<Blob>)>> {
    let boundary = format!("----lamprey-{}", nanoid::nanoid!());
    let mut chunks = Vec::new();
    let mut buf = String::new();
    for entry in &form.try_borrow()?.fields {
        buf.push_str("--");
        buf.push_str(&boundary);
        buf.push_str("\r\nContent-Disposition: form-data; name=\"");
        append_text(&mut buf, &entry.name, PartText::Name);
        if let Some(text) = entry.value.as_string() {
            buf.push_str("\"\r\n\r\n");
            append_text(
                &mut buf,
                text.clone().to_cstring()?.as_str(),
                PartText::Value,
            );
        } else {
            let file = Class::<File>::from_value(&entry.value)?;
            let file = file.try_borrow()?;
            buf.push_str("\"; filename=\"");
            append_text(&mut buf, &file.name, PartText::Filename);
            buf.push_str("\"\r\nContent-Type: ");
            buf.push_str(if file.blob.ty.is_empty() {
                "application/octet-stream"
            } else {
                &file.blob.ty
            });
            buf.push_str("\r\n\r\n");
            chunks.push(Blob::from_bytes(std::mem::take(&mut buf).into(), ""));
            chunks.push(file.blob.clone());
        }
        buf.push_str("\r\n");
    }
    buf.push_str("--");
    buf.push_str(&boundary);
    buf.push_str("--\r\n");
    chunks.push(Blob::from_bytes(buf.into(), ""));
    Ok(List((
        format!("multipart/form-data; boundary={boundary}"),
        chunks,
    )))
}

// Normalize multipart line endings before escaping header parameters. File
// names are the exception: escape their original CR and LF individually.
fn append_text(buf: &mut String, text: &str, part: PartText) {
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match (part, c) {
            (PartText::Filename, '\r') => buf.push_str("%0D"),
            (PartText::Filename, '\n') => buf.push_str("%0A"),
            (PartText::Name | PartText::Filename, '"') => buf.push_str("%22"),
            (_, '\r' | '\n') => {
                if c == '\r' {
                    chars.next_if_eq(&'\n');
                }
                buf.push_str(if matches!(part, PartText::Name) {
                    "%0D%0A"
                } else {
                    "\r\n"
                });
            }
            _ => buf.push(c),
        }
    }
}

pub(super) async fn decode<'js>(
    ctx: Ctx<'js>,
    body: Class<'js, Blob>,
    ty: String,
) -> JsResult<FormData<'js>> {
    let bytes = body.try_borrow()?.data.clone();
    let fields = decode_inner(bytes, &ty)
        .await
        .ok_or_else(|| Exception::throw_type(&ctx, "Invalid multipart form data"))?;
    let mut result = FormData {
        fields: Vec::with_capacity(fields.len()),
    };
    for (name, value) in fields {
        let value = match value {
            Decoded::Text(text) => text.into_js(&ctx)?,
            Decoded::File(file) => file.into_js(&ctx)?,
        };
        result.fields.push(Entry { name, value });
    }
    Ok(result)
}

async fn decode_inner(bytes: Bytes, ty: &str) -> Option<Vec<(String, Decoded)>> {
    let mime = ty.split(';').next()?.trim();
    if mime.eq_ignore_ascii_case("application/x-www-form-urlencoded") {
        let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
        return Some(
            url::form_urlencoded::parse(bytes)
                .map(|(key, value)| (key.into_owned(), Decoded::Text(value.into_owned())))
                .collect(),
        );
    }

    let boundary = multer::parse_boundary(ty).ok()?;
    if !(1..=70).contains(&boundary.len()) {
        return None;
    }
    let mut fields = Vec::new();
    let stream = futures::stream::once(async move { Ok::<_, std::convert::Infallible>(bytes) });
    let mut form = multer::Multipart::new(stream, boundary);
    while let Some(part) = form.next_field().await.ok()? {
        let disposition = part
            .headers()
            .get(http::header::CONTENT_DISPOSITION)
            .and_then(|v| std::str::from_utf8(v.as_bytes()).ok())?;
        let (kind, params) = disposition.split_once(';')?;
        if !kind.trim().eq_ignore_ascii_case("form-data") {
            return None;
        }
        let name = quoted(params, "name").or_else(|| part.name())?.to_owned();
        let filename = quoted(params, "filename")
            .or_else(|| part.file_name())
            .map(str::to_owned);
        let value = if let Some(filename) = filename {
            let ty = part
                .content_type()
                .map_or_else(|| "text/plain".into(), ToString::to_string);
            let data = part.bytes().await.ok()?;
            Decoded::File(File::from_bytes(data, filename, ty, now_millis()))
        } else {
            let data = part.bytes().await.ok()?;
            let text = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&data);
            Decoded::Text(String::from_utf8_lossy(text).into_owned())
        };
        fields.push((name, value));
    }
    Some(fields)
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
