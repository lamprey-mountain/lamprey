use crate::{ast::inline::MentionData, parser::Parser, query::QueryableExt};

#[test]
fn inline_code_does_not_notify_users() {
    let doc = Parser::new().parse("`<@01234567-89ab-cdef-0123-456789abcdef>` <@everyone>");
    let mentions: Vec<_> = doc.tree().iter_mentions().collect();
    assert_eq!(mentions.len(), 1);
    assert!(matches!(mentions[0].parse(), Some(MentionData::Everyone)));
}

#[test]
fn fenced_code_does_not_notify_users() {
    let doc = Parser::new().parse("```\n<@everyone>\n```\n");
    assert_eq!(doc.tree().iter_mentions().count(), 0);
}

#[test]
fn inline_code_does_not_generate_previews() {
    let doc = Parser::new().parse("`https://hidden.example` https://visible.example");
    let links: Vec<_> = doc.tree().iter_links().collect();
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].href(), "https://visible.example");
}

#[test]
fn inline_code_is_literal() {
    let doc = Parser::new().parse("`*x*`");
    assert_eq!(doc.to_html(), "<p><code>*x*</code></p>");
    assert_eq!(doc.to_plain(), "*x*");
}

#[test]
fn inline_code_respects_delimiter_width_and_escapes_html() {
    let source = "``a ` <b> & *x*``";
    let doc = Parser::new().parse(source);
    assert_eq!(doc.to_markdown(), source);
    assert_eq!(doc.to_html(), "<p><code>a ` &lt;b&gt; &amp; *x*</code></p>");
}
