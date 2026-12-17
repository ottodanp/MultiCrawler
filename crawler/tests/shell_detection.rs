use multicrawler_crawler::extract::{classify_shell, is_js_shell};

#[test]
fn long_server_rendered_article_is_not_rendered() {
    let paragraph =
        "This is a long server-rendered article paragraph with plenty of visible content. ";
    let html = format!(
        "<html><body><article><h1>Article</h1><p>{}</p><p>{}</p><p>{}</p></article></body></html>",
        paragraph.repeat(4),
        paragraph.repeat(4),
        paragraph.repeat(4)
    );
    let classification = classify_shell(&html);
    assert!(!classification.is_shell, "{classification:?}");
    assert_eq!(classification.reason, "visible_content");
}

#[test]
fn sparse_static_article_with_noscript_notice_is_not_rendered() {
    let html = r#"<html><head><title>Docs</title></head><body>
        <noscript>Please enable JavaScript to view this page.</noscript>
        <article><p>Short but real static article content.</p></article>
    </body></html>"#;
    let classification = classify_shell(html);
    assert!(!classification.is_shell, "{classification:?}");
    assert_eq!(classification.reason, "semantic_content");
}

#[test]
fn empty_mount_node_with_app_bundle_is_rendered() {
    let html = r#"<html><head><script src="/static/app.bundle.js"></script></head>
        <body><div id="root"></div></body></html>"#;
    let classification = classify_shell(html);
    assert!(classification.is_shell, "{classification:?}");
    assert!(is_js_shell(html));
    assert_eq!(classification.reason, "empty_mount");
}

#[test]
fn inline_root_bootstrap_and_loading_text_are_rendered() {
    let inline = r#"<html><head><script>ReactDOM.createRoot(document.getElementById('root')).render(App);</script></head>
        <body><div id="root"></div></body></html>"#;
    assert!(is_js_shell(inline));
    let loading = r#"<html><body><div>Loading...</div></body></html>"#;
    let classification = classify_shell(loading);
    assert!(classification.is_shell, "{classification:?}");
    assert_eq!(classification.reason, "js_required_text");
    let js_required = r#"<html><body><p>Please enable JavaScript to continue.</p></body></html>"#;
    let classification = classify_shell(js_required);
    assert!(classification.is_shell, "{classification:?}");
}

#[test]
fn next_data_server_rendered_page_is_not_rendered() {
    let html = r#"<html><head><title>Next page</title></head><body>
        <div id="__next"><main><h1>Server rendered heading</h1><p>This content was rendered on the server and is clearly substantial.</p></main></div>
        <script id="__NEXT_DATA__" type="application/json">{"props":{"pageProps":{}}}</script>
        <script src="/_next/static/chunks/main.js"></script>
    </body></html>"#;
    let classification = classify_shell(html);
    assert!(!classification.is_shell, "{classification:?}");
    assert!(classification.semantic_blocks > 0);
}

#[test]
fn login_challenge_and_soft_404_are_never_render_candidates() {
    let empty_login = r#"<html><head><title>Sign in</title></head><body><div id="root"></div><script src="/app.bundle.js"></script></body></html>"#;
    assert!(!is_js_shell(empty_login));
    let password = r#"<html><body><form><input type="password" name="pw"></form><div id="root"></div></body></html>"#;
    assert!(!is_js_shell(password));
    let challenge = r#"<html><head><title>Just a moment...</title></head><body><div id="root"></div></body></html>"#;
    assert!(!is_js_shell(challenge));
    let soft_404 = r#"<html><head><title>404 Not Found</title></head><body><div id="root"></div><script src="/app.bundle.js"></script></body></html>"#;
    assert!(!is_js_shell(soft_404));
    let challenge_body =
        r#"<html><body>Checking your browser before accessing.<div id="root"></div></body></html>"#;
    assert!(!is_js_shell(challenge_body));
}
