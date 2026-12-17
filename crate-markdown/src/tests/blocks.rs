use crate::parser::Parser;

#[test]
fn test_headers() {
    let source = "# h1\n## h2\n###### h6";
    let parser = Parser::new();
    let parsed = parser.parse(source);

    assert_eq!(parsed.to_html(), "<h1>h1</h1><h2>h2</h2><h6>h6</h6>");
}

#[test]
fn test_header_no_space() {
    let source = "#not a header";
    let parser = Parser::new();
    let parsed = parser.parse(source);

    assert_eq!(parsed.to_html(), "<p>#not a header</p>");
}

#[test]
fn test_codeblocks() {
    let source = "```rust\nfn main() {}\n```\n```\nno lang\n```";
    let parser = Parser::new();
    let parsed = parser.parse(source);

    assert_eq!(
        parsed.to_html(),
        "<pre><code class=\"language-rust\">fn main() {}</code></pre><br /><pre><code>no lang</code></pre>"
    );
}

#[test]
fn test_quotes() {
    let source = "> quote\n> line 2\n\n> another quote";
    let parser = Parser::new();
    let parsed = parser.parse(source);

    assert_eq!(
        parsed.to_html(),
        "<blockquote><p>quote</p><p>line 2</p></blockquote><br /><blockquote><p>another quote</p></blockquote>"
    );
}

#[test]
fn blank_code_line_preserves_following_markup() {
    let source = "```\n\n```\n*x*";
    let doc = Parser::new().parse(source);
    assert_eq!(doc.to_markdown(), source);
    assert!(doc.to_html().ends_with("<p><em>x</em></p>"));
}
