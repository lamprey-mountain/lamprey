use unicode_segmentation::UnicodeSegmentation;

use crate::lexer::Token;
use crate::parser::ParseContext;
use crate::prelude::*;
use crate::util::is_valid_url;

impl<'a> ParseContext<'a> {
    /// parse inline markdown
    ///
    /// the provided `stop` function can return `true` to stop inline parsing
    // PERF: is creating/nesting lots of functions ok or will it cause problems?
    pub(crate) fn parse_inline(&mut self, stop: &dyn Fn(&Token) -> bool) {
        'a: while let Some(tok) = self.tokenizer.peek() {
            if stop(&tok) {
                break;
            }

            if tok.kind == TokenKind::BracketClose && self.url_bracket_depth > 0 {
                self.url_bracket_depth -= 1;
                if self.url_bracket_depth == 0 {
                    // reached the end of the link text
                    break;
                }
            }

            self.tokenizer.advance();

            match tok.kind {
                // Code is opaque, including mentions and formatting delimiters.
                TokenKind::Backticks(n) => {
                    self.builder
                        .start_node(NodeKind::Inline(InlineKind::Code).into());
                    self.builder.token(
                        NodeKind::Text(TextKind::Syntax).into(),
                        self.tokenizer.text(tok.span),
                    );
                    let mut end = tok.span.end;
                    while let Some(next) = self.tokenizer.peek() {
                        if next.kind == TokenKind::Backticks(n) || next.kind == TokenKind::Newline {
                            break;
                        }
                        end = next.span.end;
                        self.tokenizer.advance();
                    }
                    if end != tok.span.end {
                        self.builder.token(
                            NodeKind::Text(TextKind::Text).into(),
                            self.tokenizer.text((tok.span.end, end).into()),
                        );
                    }
                    self.consume(TokenKind::Backticks(n), TextKind::Syntax);
                    self.builder.finish_node();
                }

                // parse strong/emphasis
                TokenKind::Asterisk1 => {
                    self.builder
                        .start_node(NodeKind::Inline(InlineKind::Emphasis).into());
                    self.builder
                        .token(NodeKind::Text(TextKind::Syntax).into(), "*");
                    self.parse_inline(&|t| t.kind == TokenKind::Asterisk1 || stop(t));
                    if let Some(tok) = self.tokenizer.peek() {
                        if tok.kind == TokenKind::Asterisk1 {
                            self.tokenizer.advance();
                            self.builder
                                .token(NodeKind::Text(TextKind::Syntax).into(), "*");
                        }
                    }
                    self.builder.finish_node();
                }
                TokenKind::Asterisk2 => {
                    self.builder
                        .start_node(NodeKind::Inline(InlineKind::Strong).into());
                    self.builder
                        .token(NodeKind::Text(TextKind::Syntax).into(), "**");
                    self.parse_inline(&|t| t.kind == TokenKind::Asterisk2 || stop(t));
                    if let Some(tok) = self.tokenizer.peek() {
                        if tok.kind == TokenKind::Asterisk2 {
                            self.tokenizer.advance();
                            self.builder
                                .token(NodeKind::Text(TextKind::Syntax).into(), "**");
                        }
                    }
                    self.builder.finish_node();
                }
                TokenKind::Asterisk3 => {
                    self.builder
                        .start_node(NodeKind::Inline(InlineKind::Strong).into());
                    self.builder
                        .start_node(NodeKind::Inline(InlineKind::Emphasis).into());
                    self.builder
                        .token(NodeKind::Text(TextKind::Syntax).into(), "***");
                    self.parse_inline(&|t| t.kind == TokenKind::Asterisk3 || stop(t));
                    if let Some(tok) = self.tokenizer.peek() {
                        if tok.kind == TokenKind::Asterisk3 {
                            self.tokenizer.advance();
                            self.builder
                                .token(NodeKind::Text(TextKind::Syntax).into(), "***");
                        }
                    }
                    self.builder.finish_node();
                    self.builder.finish_node();
                }

                // handle escape
                TokenKind::Backslash => {
                    if let Some(next) = self.tokenizer.advance() {
                        // backslash is syntax, escaped char is text
                        let text = self.tokenizer.text(next.span).to_string();
                        self.builder
                            .token(NodeKind::Text(TextKind::Syntax).into(), "\\");
                        self.builder
                            .token(NodeKind::Text(TextKind::Text).into(), &text);
                    } else {
                        // if theres nothing to escape, the backslash becomes text
                        let text = self.tokenizer.text(tok.span).to_string();
                        self.builder
                            .token(NodeKind::Text(TextKind::Text).into(), &text);
                    };
                }

                // strikethrough
                TokenKind::Tilde2 => {
                    self.builder
                        .start_node(NodeKind::Inline(InlineKind::Strikethrough).into());
                    self.builder
                        .token(NodeKind::Text(TextKind::Syntax).into(), "~~");
                    self.parse_inline(&|t| t.kind == TokenKind::Tilde2 || stop(t));
                    if let Some(tok) = self.tokenizer.peek() {
                        if tok.kind == TokenKind::Tilde2 {
                            self.tokenizer.advance();
                            self.builder
                                .token(NodeKind::Text(TextKind::Syntax).into(), "~~");
                        }
                    }
                    self.builder.finish_node();
                }

                // spoiler
                TokenKind::Pipe2 => {
                    self.builder
                        .start_node(NodeKind::Inline(InlineKind::Spoiler).into());
                    self.builder
                        .token(NodeKind::Text(TextKind::Syntax).into(), "||");
                    self.parse_inline(&|t| t.kind == TokenKind::Pipe2 || stop(t));
                    if let Some(tok) = self.tokenizer.peek() {
                        if tok.kind == TokenKind::Pipe2 {
                            self.tokenizer.advance();
                            self.builder
                                .token(NodeKind::Text(TextKind::Syntax).into(), "||");
                        }
                    }
                    self.builder.finish_node();
                }

                // Url link (automatic)
                TokenKind::Url if self.url_bracket_depth == 0 => {
                    self.builder
                        .start_node(NodeKind::Inline(InlineKind::Autolink).into());
                    self.builder.token(
                        NodeKind::Text(TextKind::LinkUrl).into(),
                        self.tokenizer.text(tok.span),
                    );
                    self.builder.finish_node();
                }

                // link
                TokenKind::BracketOpen if self.url_bracket_depth == 0 => {
                    let checkpoint = self.builder.checkpoint();

                    // parse brackets
                    self.builder
                        .token(NodeKind::Text(TextKind::LinkSyntax).into(), "[");
                    self.url_bracket_depth += 1;
                    self.parse_inline(&|tok| stop(tok) || tok.kind == TokenKind::Newline);
                    self.url_bracket_depth = 0;

                    // match closing bracket
                    if let Some(tok) = self.tokenizer.peek() {
                        match tok.kind {
                            TokenKind::Newline => {
                                // stopped because of newline, but links can't have newlines
                                break 'a;
                            }
                            TokenKind::BracketClose => {
                                self.builder
                                    .token(NodeKind::Text(TextKind::LinkSyntax).into(), "]");
                                self.tokenizer.advance();
                            }
                            _ => {
                                // stopped by `stop(tok)`
                                break 'a;
                            }
                        }
                    } else {
                        // stopped because of unexpected eof
                        return;
                    }

                    // match open paren
                    if let Some(tok) = self.tokenizer.peek()
                        && tok.kind == TokenKind::ParenOpen
                    {
                        self.tokenizer.advance();
                        self.builder
                            .token(NodeKind::Text(TextKind::LinkSyntax).into(), "(");
                    } else {
                        // parse as plain text
                        break 'a;
                    }

                    // match url
                    let mut buffer = String::new();
                    let mut paren_depth = 1;
                    while let Some(tok) = self.tokenizer.peek() {
                        if stop(&tok) {
                            // abort url parsing
                            self.builder
                                .token(NodeKind::Text(TextKind::Text).into(), &buffer);
                            return;
                        }

                        match tok.kind {
                            // A URL token includes opening parentheses but stops before `)`.
                            TokenKind::Url => {
                                paren_depth += self.tokenizer.text(tok.span).matches('(').count();
                            }
                            TokenKind::Newline => {
                                // links can't span multiple lines
                                self.builder
                                    .token(NodeKind::Text(TextKind::Text).into(), &buffer);
                                self.builder
                                    .token(NodeKind::Text(TextKind::Newline).into(), "\n");
                                break 'a;
                            }
                            TokenKind::ParenOpen => paren_depth += 1,
                            TokenKind::ParenClose => {
                                paren_depth -= 1;
                                if paren_depth == 0 {
                                    // finished parsing link
                                    break;
                                }
                            }
                            _ => {}
                        }

                        buffer.push_str(self.tokenizer.text(tok.span));
                        self.tokenizer.advance();
                    }

                    if is_valid_url(&buffer) && paren_depth == 0 {
                        self.tokenizer.advance();
                        self.builder
                            .start_node_at(checkpoint, NodeKind::Inline(InlineKind::Link).into());
                        self.builder
                            .token(NodeKind::Text(TextKind::LinkUrl).into(), &buffer);
                        self.builder
                            .token(NodeKind::Text(TextKind::LinkSyntax).into(), ")");
                        self.builder.finish_node();
                    } else {
                        // fallback to text
                        self.builder
                            .token(NodeKind::Text(TextKind::Text).into(), &buffer);
                        if paren_depth == 0 {
                            self.tokenizer.advance();
                            self.builder
                                .token(NodeKind::Text(TextKind::LinkSyntax).into(), ")");
                        }
                    }
                }

                TokenKind::BracketOpen => {
                    self.url_bracket_depth += 1;
                    self.builder
                        .token(NodeKind::Text(TextKind::Text).into(), "[");
                }

                // link with angle brackets, mention, or custom emoji
                TokenKind::AngleOpen => {
                    let mut temp = self.tokenizer.clone();
                    let mut tokens = Vec::new();
                    let mut close_token = None;

                    // read until the closing angle bracket
                    while let Some(nt) = temp.advance() {
                        if nt.kind == TokenKind::AngleClose {
                            close_token = Some(nt);
                            break;
                        }
                        if nt.kind == TokenKind::Whitespace
                            || nt.kind == TokenKind::Newline
                            || stop(&nt)
                        {
                            break;
                        }
                        tokens.push(nt);
                    }

                    if let Some(close) = close_token {
                        if self.is_mention(&tokens) {
                            let span = Span {
                                start: tok.span.start,
                                end: close.span.end,
                            };
                            let text = self.tokenizer.text(span);
                            self.builder
                                .token(NodeKind::Text(TextKind::Mention).into(), text);
                            for _ in 0..tokens.len() + 1 {
                                self.tokenizer.advance();
                            }
                        } else if self.is_emoji(&tokens) {
                            let span = Span {
                                start: tok.span.start,
                                end: close.span.end,
                            };
                            let text = self.tokenizer.text(span);
                            self.builder
                                .token(NodeKind::Text(TextKind::CustomEmoji).into(), text);
                            for _ in 0..tokens.len() + 1 {
                                self.tokenizer.advance();
                            }
                        } else if self.is_autolinkable(&tokens) && self.url_bracket_depth == 0 {
                            self.builder
                                .start_node(NodeKind::Inline(InlineKind::Autolink).into());
                            self.builder
                                .token(NodeKind::Text(TextKind::Syntax).into(), "<");
                            let t = self.tokenizer.advance().expect("token exists");
                            self.builder.token(
                                NodeKind::Text(TextKind::LinkUrl).into(),
                                self.tokenizer.text(t.span),
                            );
                            self.tokenizer.advance(); // consume >
                            self.builder
                                .token(NodeKind::Text(TextKind::Syntax).into(), ">");
                            self.builder.finish_node();
                        } else if self.is_timestamp(&tokens) {
                            self.builder
                                .start_node(NodeKind::Inline(InlineKind::Timestamp).into());
                            self.builder
                                .token(NodeKind::Text(TextKind::Syntax).into(), "<");

                            let last = tokens.len() - 1;
                            for (i, t) in tokens.iter().enumerate() {
                                let s = self.tokenizer.text(t.span);
                                let k = match t.kind {
                                    TokenKind::AngleOpen
                                    | TokenKind::AngleClose
                                    | TokenKind::Colon => TextKind::Syntax,
                                    TokenKind::Number => TextKind::TimestampTime,
                                    // only the trailing `Text` token is a style, the
                                    // leading one is the `t` marker
                                    TokenKind::Text if i == last => TextKind::TimestampStyle,
                                    TokenKind::Text => TextKind::Syntax,
                                    _ => unreachable!(),
                                };
                                self.builder.token(NodeKind::Text(k).into(), s);
                            }

                            self.builder
                                .token(NodeKind::Text(TextKind::Syntax).into(), ">");
                            self.builder.finish_node();

                            for _ in 0..tokens.len() + 1 {
                                self.tokenizer.advance();
                            }
                        } else {
                            self.builder
                                .token(NodeKind::Text(TextKind::Text).into(), "<");
                        }
                    } else {
                        self.builder
                            .token(NodeKind::Text(TextKind::Text).into(), "<");
                    }
                }

                // otherwise try to parse the token as text
                _ => {
                    let text = self.tokenizer.text(tok.span);
                    if tok.kind == TokenKind::UnicodeEmoji {
                        for emoji in text.graphemes(true) {
                            self.builder
                                .token(NodeKind::Text(TextKind::UnicodeEmoji).into(), emoji);
                        }
                    } else {
                        self.builder
                            .token(NodeKind::Text(TextKind::Text).into(), text);
                    }
                }
            }
        }
    }

    // TODO: parse and return tokens instead of only validating
    fn is_timestamp(&self, tokens: &[Token]) -> bool {
        match tokens {
            [t1, t2, t3] => {
                self.tokenizer.text(t1.span) == "t"
                    && t2.kind == TokenKind::Colon
                    && t3.kind == TokenKind::Number
            }
            [t1, t2, t3, t4, t5] => {
                self.tokenizer.text(t1.span) == "t"
                    && t2.kind == TokenKind::Colon
                    && t3.kind == TokenKind::Number
                    && t4.kind == TokenKind::Colon
                    && t5.kind == TokenKind::Text
            }
            _ => false,
        }
    }

    fn is_mention(&self, tokens: &[Token]) -> bool {
        match tokens {
            [t1, t2] => match t1.kind {
                TokenKind::At | TokenKind::Ampersand | TokenKind::Hash => {
                    t2.kind == TokenKind::Uuid
                        || (t1.kind == TokenKind::At && self.tokenizer.text(t2.span) == "everyone")
                }
                _ => false,
            },
            // legacy `<@&id>` form; canonical is `<&id>`
            [t1, t2, t3] => {
                t1.kind == TokenKind::At
                    && t2.kind == TokenKind::Ampersand
                    && t3.kind == TokenKind::Uuid
            }
            _ => false,
        }
    }

    // TODO: macros for matching token patterns?
    fn is_emoji(&self, tokens: &[Token]) -> bool {
        match tokens {
            [
                Token {
                    kind: TokenKind::Colon,
                    ..
                },
                Token {
                    kind: TokenKind::Text,
                    ..
                },
                Token {
                    kind: TokenKind::Colon,
                    ..
                },
                Token {
                    kind: TokenKind::Uuid,
                    ..
                },
            ] => true,
            [
                t1,
                Token {
                    kind: TokenKind::Colon,
                    ..
                },
                Token {
                    kind: TokenKind::Text,
                    ..
                },
                Token {
                    kind: TokenKind::Colon,
                    ..
                },
                Token {
                    kind: TokenKind::Uuid,
                    ..
                },
            ] if t1.kind == TokenKind::Text && self.tokenizer.text(t1.span) == "a" => true,
            _ => false,
        }
    }

    fn is_autolinkable(&self, tokens: &[Token]) -> bool {
        matches!(
            tokens,
            [Token {
                kind: TokenKind::Url,
                ..
            }]
        )
    }
}
