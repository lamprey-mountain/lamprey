use rquickjs::{
    Array, Class, Ctx, Exception, Function, JsLifetime, Object, Result, Value,
    prelude::{Async, Func},
};

pub mod form_data;
pub mod headers;
pub mod request;
pub mod response;

pub use form_data::FormData;
pub use headers::Headers;
pub use request::Request;
pub use response::Response;

// Keep the stream hooks private, like streams.js's disturbed and tee helpers.
#[derive(JsLifetime)]
struct Body<'js>(Object<'js>);

pub fn setup<'js>(ctx: &Ctx<'js>, streams: Object<'js>) -> Result<()> {
    let globals = ctx.globals();
    Class::<Headers>::define(&globals)?;
    Class::<FormData>::define(&globals)?;
    Class::<Request>::define(&globals)?;
    Class::<Response>::define(&globals)?;
    let install: Function = ctx.eval(include_str!("body.js"))?;
    let hooks = install.call((
        streams,
        Func::from(Async(form_data::decode)),
        Func::from(|| nanoid::nanoid!()),
    ))?;
    ctx.store_userdata(Body(hooks))
        .map_err(|_| Exception::throw_internal(ctx, "Failed to install HTTP body hooks"))?;
    Ok(())
}

fn hook<'js>(ctx: &Ctx<'js>, name: &str) -> Result<Function<'js>> {
    ctx.userdata::<Body>()
        .ok_or_else(|| Exception::throw_internal(ctx, "Missing HTTP body hooks"))?
        .0
        .get(name)
}

fn clone_body<'js>(ctx: &Ctx<'js>, body: &mut Value<'js>) -> Result<Value<'js>> {
    if body.is_null() {
        return Ok(body.clone());
    }
    let pair: Array = hook(ctx, "tee")?.call((body.clone(),))?;
    *body = pair.get(0)?;
    pair.get(1)
}
