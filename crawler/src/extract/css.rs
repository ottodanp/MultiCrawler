//! CSS asset reference extraction for `url()` and `@import` using `cssparser`.

use cssparser::{ParseError, Parser, Token};

/// Maximum CSS `url()`/`@import` discovery depth through linked stylesheets.
pub const MAX_CSS_RECURSION_DEPTH: u32 = 4;

/// Extract raw URL/string references from `url()` functions and `@import`
/// rules in a stylesheet or inline CSS fragment.
///
/// Returned strings are unresolved references in source order. Callers resolve
/// them against the document or stylesheet base URL and ignore non-HTTP(S)
/// schemes and external hosts.
#[must_use]
pub fn extract_css_urls(css: &str) -> Vec<String> {
    let mut parser = Parser::new(css);
    let mut urls = Vec::new();
    collect_stylesheet(&mut parser, &mut urls, 0);
    urls
}

fn collect_stylesheet(parser: &mut Parser<'_>, urls: &mut Vec<String>, depth: usize) {
    if depth > 32 {
        return;
    }
    loop {
        let Ok(token) = parser.next().cloned() else {
            break;
        };
        match token {
            Token::UnquotedUrl(value) => push_url(urls, &value),
            Token::Function(name) => {
                if name.eq_ignore_ascii_case("url") {
                    parse_url_function(parser, urls);
                } else {
                    let _ = parser.parse_nested_block(|nested| {
                        collect_stylesheet(nested, urls, depth + 1);
                        Ok::<(), ParseError<()>>(())
                    });
                }
            }
            Token::AtKeyword(name) => {
                if name.eq_ignore_ascii_case("import") {
                    collect_import_target(parser, urls);
                }
            }
            Token::CurlyBracketBlock | Token::ParenthesisBlock | Token::SquareBracketBlock => {
                let _ = parser.parse_nested_block(|nested| {
                    collect_stylesheet(nested, urls, depth + 1);
                    Ok::<(), ParseError<()>>(())
                });
            }
            _ => {}
        }
    }
}

fn parse_url_function(parser: &mut Parser<'_>, urls: &mut Vec<String>) {
    let _ = parser.parse_nested_block(|nested| {
        if let Ok(token) = nested.next().cloned() {
            match token {
                Token::QuotedString(value) | Token::UnquotedUrl(value) => push_url(urls, &value),
                Token::BadString(_) | Token::BadUrl(_) => {}
                _ => {}
            }
        }
        Ok::<(), ParseError<()>>(())
    });
}

fn collect_import_target(parser: &mut Parser<'_>, urls: &mut Vec<String>) {
    let Ok(token) = parser.next().cloned() else {
        return;
    };
    match token {
        Token::QuotedString(value) | Token::UnquotedUrl(value) => push_url(urls, &value),
        Token::Function(name) if name.eq_ignore_ascii_case("url") => {
            parse_url_function(parser, urls);
        }
        _ => {}
    }
}

fn push_url(urls: &mut Vec<String>, value: &str) {
    let value = value.trim();
    if !value.is_empty() {
        urls.push(value.to_owned());
    }
}

#[cfg(test)]
mod tests {
    use super::extract_css_urls;

    #[test]
    fn extracts_url_functions_imports_and_nested_blocks() {
        let css = r#"
            @import "base.css";
            @import url(other.css) screen;
            body { background: url("/img/bg.png") no-repeat; }
            div { background-image: image-set(url(bg-2x.webp) 2x, url('bg-3x.png') 3x); }
            @media screen { .x { src: url(data:font/woff2;base64,AAAA); } }
        "#;
        assert_eq!(
            extract_css_urls(css),
            vec![
                "base.css".to_owned(),
                "other.css".to_owned(),
                "/img/bg.png".to_owned(),
                "bg-2x.webp".to_owned(),
                "bg-3x.png".to_owned(),
                "data:font/woff2;base64,AAAA".to_owned(),
            ]
        );
    }

    #[test]
    fn malformed_css_does_not_panic() {
        let _ = extract_css_urls("body { background: url('unterminated");
        let _ = extract_css_urls("@import ; .a { color: red }");
    }
}
