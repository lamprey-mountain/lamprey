use rquickjs::{Ctx, Exception, Result, Value, prelude::Func};
use urlpattern::{RegexSyntax, UrlPatternOptions, quirks};

pub fn setup(ctx: &Ctx<'_>) -> Result<()> {
    let install: rquickjs::Function = ctx.eval(include_str!("url_pattern.js"))?;
    install.call((Func::from(compile), Func::from(match_input)))
}

// Keep the compiled regular expressions in QuickJS, under the eval's heap and
// interrupt limits. urlpattern handles parsing and component canonicalization.
fn compile<'js>(
    ctx: Ctx<'js>,
    input: Value<'js>,
    base: Option<String>,
    ignore_case: bool,
) -> Result<Value<'js>> {
    let init = quirks::process_construct_pattern_input(input_value(&ctx, input)?, base.as_deref())
        .map_err(|err| Exception::throw_type(&ctx, &err.to_string()))?;
    let options = UrlPatternOptions {
        ignore_case,
        regex_syntax: RegexSyntax::EcmaScript,
    };
    let pattern = quirks::parse_pattern::<quirks::EcmaRegexp>(init, options)
        .map_err(|err| Exception::throw_type(&ctx, &err.to_string()))?;
    rquickjs_serde::to_value(ctx.clone(), pattern)
        .map_err(|err| Exception::throw_type(&ctx, &err.to_string()))
}

fn match_input<'js>(ctx: Ctx<'js>, input: Value<'js>, base: Option<String>) -> Result<Value<'js>> {
    let parsed = quirks::process_match_input(input_value(&ctx, input)?, base.as_deref())
        .map_err(|err| Exception::throw_type(&ctx, &err.to_string()))?
        .and_then(|(input, _)| quirks::parse_match_input(input));
    rquickjs_serde::to_value(ctx.clone(), parsed)
        .map_err(|err| Exception::throw_type(&ctx, &err.to_string()))
}

fn input_value<'js>(ctx: &Ctx<'js>, input: Value<'js>) -> Result<quirks::StringOrInit<'static>> {
    rquickjs_serde::from_value(input).map_err(|err| Exception::throw_type(ctx, &err.to_string()))
}
