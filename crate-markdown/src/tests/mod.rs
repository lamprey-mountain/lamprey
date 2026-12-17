use crate::parser::Parser;

mod basic;
mod blocks;
mod editing;
mod incomplete_lists;
mod inline_code;
mod invalid_links;
mod lexing;
mod lists;
mod server;
mod tables;
mod util;

// TODO: benchmark decorations, editing

#[test]
fn test() {
    let source = "hello *world* this [is](https://example.com) a **test**";
    let parser = Parser::new();
    let mut parsed = parser.parse(source);

    assert_eq!(
        parsed.to_html(),
        "<p>hello <em>world</em> this <a rel=\"noopener noreferrer nofollow ugc\" href=\"https://example.com\">is</a> a <strong>test</strong></p>"
    );
    assert_eq!(
        parsed.to_markdown(),
        "hello *world* this [is](https://example.com) a **test**"
    );
    assert_eq!(
        parsed.to_plain(),
        "hello world this is (https://example.com) a test"
    );

    parsed.edit((0, 5).into(), "goodbye");

    assert_eq!(
        parsed.to_html(),
        "<p>goodbye <em>world</em> this <a rel=\"noopener noreferrer nofollow ugc\" href=\"https://example.com\">is</a> a <strong>test</strong></p>"
    );
    assert_eq!(
        parsed.to_markdown(),
        "goodbye *world* this [is](https://example.com) a **test**"
    );
    assert_eq!(
        parsed.to_plain(),
        "goodbye world this is (https://example.com) a test"
    );
}
