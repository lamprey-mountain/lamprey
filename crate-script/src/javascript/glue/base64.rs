use base64::{
    Engine as _, alphabet,
    engine::general_purpose::{self, GeneralPurpose, STANDARD},
};
use rquickjs::{Ctx, Result, prelude::Func};

// The binary strings used by these APIs map each byte to a single code point,
// not to the UTF-8 bytes of its representation in Rust.
pub fn setup(ctx: &Ctx<'_>) -> Result<()> {
    let install: rquickjs::Function = ctx.eval(
        r#"
        ((encode, decode) => {
            function checked(result) {
                if (result != null) return result;
                const error = new Error("Invalid character");
                error.name = "InvalidCharacterError";
                throw error;
            }
            globalThis.btoa = value => checked(encode(String(value)));
            globalThis.atob = value => checked(decode(String(value)));
        })
    "#,
    )?;
    install.call((Func::from(encode), Func::from(decode)))
}

fn encode(input: String) -> Option<String> {
    let binary = input
        .chars()
        .map(|c| u8::try_from(c).ok())
        .collect::<Option<Vec<_>>>()?;
    Some(STANDARD.encode(binary))
}

fn decode(mut input: String) -> Option<String> {
    input.retain(|c| !c.is_ascii_whitespace());
    if input.len() % 4 == 0 {
        for _ in 0..2 {
            if input.ends_with('=') {
                input.pop();
            }
        }
    }
    let decoder = GeneralPurpose::new(
        &alphabet::STANDARD,
        general_purpose::NO_PAD.with_decode_allow_trailing_bits(true),
    );
    Some(
        decoder
            .decode(input)
            .ok()?
            .into_iter()
            .map(char::from)
            .collect(),
    )
}
