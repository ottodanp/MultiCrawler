mod fixture_server;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use fixture_server::{FixtureServer, RouteSpec};
use multicrawler_crawler::outputs::RunManifest;
use multicrawler_crawler::store::Store;
use multicrawler_crawler::store::queries::{NewRun, PendingArtifact, PendingArtifactOutcome};
use multicrawler_crawler::{
    CrawlHandle, CrawlRun, CrawlRunSpec, FileKind, JsMode, RequestGate, RunEvent, RunReader,
    RunSecrets, RunState,
};
use rusqlite::OpenFlags;
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;
use uuid::Uuid;

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let path = std::env::temp_dir().join(format!("mc-{prefix}-{}", Uuid::now_v7()));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn run_dir(&self, name: &str) -> PathBuf {
        let dir = self.path.join(name);
        fs::create_dir_all(&dir).expect("create run dir");
        dir
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn base_url(fixture: &FixtureServer, host: &str, path: &str) -> String {
    format!("http://{host}:{}{path}", fixture.addr.port())
}

fn spec_for(root_url: &str) -> CrawlRunSpec {
    CrawlRunSpec {
        run_id: Some("01900000-0000-7000-8000-000000000701".to_owned()),
        site_id: Some("01900000-0000-7000-8000-000000000702".to_owned()),
        batch_id: Some("01900000-0000-7000-8000-000000000703".to_owned()),
        root_url: root_url.to_owned(),
        js_mode: JsMode::Never,
        ..CrawlRunSpec::default()
    }
}

async fn start_run(run_dir: &Path, spec: CrawlRunSpec) -> (CrawlHandle, mpsc::Receiver<RunEvent>) {
    let (events_tx, events_rx) = mpsc::channel(512);
    let handle = CrawlRun::start(
        run_dir,
        spec,
        RunSecrets::default(),
        RequestGate::new(4),
        events_tx,
    )
    .await
    .expect("start run");
    (handle, events_rx)
}

async fn wait_run(handle: &CrawlHandle, timeout: Duration) -> multicrawler_crawler::RunSnapshot {
    tokio::time::timeout(timeout, handle.wait())
        .await
        .expect("run wait timed out")
        .expect("run result")
}

fn read_manifest(run_dir: &Path) -> RunManifest {
    serde_json::from_slice(&fs::read(run_dir.join("run.json")).expect("read run.json"))
        .expect("parse manifest")
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::new();
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn mirror_host_dir(fixture: &FixtureServer, host: &str) -> String {
    format!("mirror/{host}~p{}", fixture.addr.port())
}

fn list_relative_files(root: &Path) -> Vec<String> {
    fn walk(root: &Path, current: &Path, out: &mut Vec<String>) {
        let Ok(entries) = fs::read_dir(current) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                let relative = path
                    .strip_prefix(root)
                    .expect("relative")
                    .to_string_lossy()
                    .replace('\\', "/");
                out.push(relative);
            }
        }
    }
    let mut files = Vec::new();
    walk(root, root, &mut files);
    files.sort();
    files
}

async fn wait_for_request(fixture: &FixtureServer, path: &str, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while fixture.request_count(path) == 0 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(fixture.request_count(path), 1, "expected request to {path}");
}

#[tokio::test]
async fn raw_only_run_saves_page_bodies_without_headers_or_mirror_or_assets() {
    let fixture = FixtureServer::start().await;
    let host = "out-raw.test";
    let root = base_url(&fixture, host, "/");
    let page_body =
        r#"<html><body>raw root body <a href="/page2">p2</a><img src="/img.png"></body></html>"#;
    fixture.set_route(
        host,
        "/",
        RouteSpec::html(page_body).header("set-cookie", "rawcanary=1; Path=/"),
    );
    let page2_body = "<html><body>raw page two</body></html>";
    fixture.set_page(host, "/page2", page2_body);
    fixture.set_route(
        host,
        "/img.png",
        RouteSpec {
            status: 200,
            body: b"PNGDATA".to_vec(),
            content_type: "image/png".to_owned(),
            headers: Vec::new(),
            delay_ms: 0,
        },
    );
    let mut spec = spec_for(&root);
    spec.save_raw_responses = true;
    let temp = TempDir::new("stage3-output-raw");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec).await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(
        fixture.request_count("/img.png"),
        0,
        "raw must not fetch assets"
    );

    let saved_dir = run_dir.join("saved");
    assert!(saved_dir.is_dir());
    assert!(
        !run_dir.join("mirror").exists(),
        "raw-only creates no mirror tree"
    );
    let files: Vec<String> = list_relative_files(&saved_dir)
        .into_iter()
        .map(|path| format!("saved/{path}"))
        .collect();
    assert_eq!(files.len(), 2, "saved files: {files:?}");
    assert!(files.iter().all(|path| path.starts_with("saved/")));
    assert!(files.iter().all(|path| !path.contains(".tmp-")));

    let manifest = read_manifest(&run_dir);
    assert_eq!(manifest.counts.saved_files, 2);
    assert_eq!(manifest.counts.mirrored_files, 0);
    assert_eq!(manifest.files.len(), 2);
    let mut saved_bodies: BTreeSet<Vec<u8>> = BTreeSet::new();
    for file in &manifest.files {
        assert_eq!(file.kind, "raw");
        assert!(!file.excluded);
        assert_eq!(file.host.as_deref(), Some(host));
        assert!(file.path.starts_with("saved/"));
        let bytes = fs::read(run_dir.join(&file.path)).expect("read saved raw file");
        assert_eq!(file.size_bytes, bytes.len() as u64);
        assert_eq!(file.sha256, sha256_hex(&bytes));
        let text = String::from_utf8_lossy(&bytes);
        assert!(!text.contains("HTTP/1.1"));
        assert!(!text.contains("Set-Cookie"));
        assert!(!text.contains("rawcanary"));
        saved_bodies.insert(bytes);
    }
    assert!(saved_bodies.contains(page_body.as_bytes()));
    assert!(saved_bodies.contains(page2_body.as_bytes()));

    let listing = handle.files(Some("saved")).await.expect("saved listing");
    let reader = RunReader::open(&run_dir).expect("reader");
    assert_eq!(
        listing,
        reader.files(Some("saved")).expect("reader saved listing")
    );
    assert!(!listing.missing);
    assert_eq!(listing.total_files, 2);
    assert_eq!(
        listing.total_bytes,
        (page_body.len() + page2_body.len()) as u64
    );
    assert_eq!(listing.entries.len(), 2);
    assert!(
        listing
            .entries
            .iter()
            .all(|entry| entry.kind == FileKind::File && entry.size_bytes.is_some())
    );
    let missing = handle.files(Some("mirror")).await.expect("mirror listing");
    assert!(missing.missing);
    assert!(missing.entries.is_empty());
    let root_listing = handle.files(None).await.expect("root listing");
    assert!(
        root_listing
            .entries
            .iter()
            .any(|entry| entry.name == "saved")
    );
    assert!(
        !root_listing
            .entries
            .iter()
            .any(|entry| entry.name == "mirror")
    );
    assert_eq!(root_listing.total_files, 2);
}

#[tokio::test]
async fn mirror_run_mirrors_pages_and_in_scope_assets_without_rewriting_links() {
    let fixture = FixtureServer::start().await;
    let host = "out-mirror.test";
    let root = base_url(&fixture, host, "/");
    let root_html = r#"<html><head>
            <link rel="stylesheet" href="/css/site.css">
            <style>.inline{background:url('/img/inline.png')}</style>
            <script src="/app.js"></script>
        </head><body>
            <a href="/about/">About</a>
            <div style="background:url('/img/styleattr.png')"></div>
            <img src="/img/logo.png">
            <img src="https://cdn.external.test/remote.png">
            <img srcset="/img/a.png 1x, /img/b.png 2x">
            <video poster="/img/poster.png"></video>
            <meta http-equiv="refresh" content="0; url=/meta-page">
        </body></html>"#
        .to_owned();
    fixture.set_page(host, "/", &root_html);
    let about_html = "<html><body><a href=\"/about/\">self</a>about page</body></html>";
    fixture.set_page(host, "/about/", about_html);
    fixture.set_page(host, "/meta-page", "<html><body>meta page</body></html>");
    fixture.set_route(
        host,
        "/css/site.css",
        RouteSpec {
            status: 200,
            body: br#"@import "nested/theme.css"; .bad{background:url('/img/bg.png')} .ext{background:url('https://cdn.external.test/ext.png')}"#.to_vec(),
            content_type: "text/css".to_owned(),
            headers: Vec::new(),
            delay_ms: 0,
        },
    );
    fixture.set_route(
        host,
        "/css/nested/theme.css",
        RouteSpec {
            status: 200,
            body: b".t{background:url('/img/theme.png')}".to_vec(),
            content_type: "text/css".to_owned(),
            headers: Vec::new(),
            delay_ms: 0,
        },
    );
    fixture.set_route(
        host,
        "/app.js",
        RouteSpec {
            status: 200,
            body: b"console.log('app');".to_vec(),
            content_type: "application/javascript".to_owned(),
            headers: Vec::new(),
            delay_ms: 0,
        },
    );
    for path in [
        "/img/logo.png",
        "/img/inline.png",
        "/img/styleattr.png",
        "/img/a.png",
        "/img/b.png",
        "/img/poster.png",
        "/img/bg.png",
        "/img/theme.png",
    ] {
        fixture.set_route(
            host,
            path,
            RouteSpec {
                status: 200,
                body: format!("PNG:{path}").into_bytes(),
                content_type: "image/png".to_owned(),
                headers: Vec::new(),
                delay_ms: 0,
            },
        );
    }
    let mut spec = spec_for(&root);
    spec.mirror_site = true;
    let temp = TempDir::new("stage3-output-mirror");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec).await;
    let snapshot = wait_run(&handle, Duration::from_secs(15)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert!(
        !run_dir.join("saved").exists(),
        "mirror-only creates no saved tree"
    );
    assert!(
        !fixture
            .requests()
            .iter()
            .any(|request| request.host == "cdn.external.test"),
        "external assets must never be requested"
    );

    let host_dir = mirror_host_dir(&fixture, host);
    let expected_files = [
        format!("{host_dir}/index.html"),
        format!("{host_dir}/about/index.html"),
        format!("{host_dir}/meta-page.html"),
        format!("{host_dir}/css/site.css"),
        format!("{host_dir}/css/nested/theme.css"),
        format!("{host_dir}/app.js"),
        format!("{host_dir}/img/logo.png"),
        format!("{host_dir}/img/inline.png"),
        format!("{host_dir}/img/styleattr.png"),
        format!("{host_dir}/img/a.png"),
        format!("{host_dir}/img/b.png"),
        format!("{host_dir}/img/poster.png"),
        format!("{host_dir}/img/bg.png"),
        format!("{host_dir}/img/theme.png"),
    ];
    let actual_files: Vec<String> = list_relative_files(&run_dir.join("mirror"))
        .into_iter()
        .map(|path| format!("mirror/{path}"))
        .collect();
    for expected in &expected_files {
        assert!(
            actual_files.contains(expected),
            "missing mirrored file {expected}; actual {actual_files:?}"
        );
    }
    let mirrored_root = fs::read_to_string(run_dir.join(&expected_files[0])).expect("root mirror");
    assert_eq!(mirrored_root, root_html, "mirror must not rewrite links");
    assert!(mirrored_root.contains(r#"href="/about/""#));
    assert!(mirrored_root.contains("https://cdn.external.test/remote.png"));
    assert_eq!(
        fs::read(run_dir.join(&expected_files[1])).expect("about"),
        about_html.as_bytes()
    );

    let manifest = read_manifest(&run_dir);
    assert_eq!(manifest.counts.saved_files, 0);
    assert_eq!(manifest.counts.mirrored_files, expected_files.len() as u64);
    assert_eq!(manifest.files.len(), expected_files.len());
    let kinds: BTreeSet<&str> = manifest
        .files
        .iter()
        .map(|file| file.kind.as_str())
        .collect();
    assert!(kinds.contains("mirror"));
    assert!(kinds.contains("asset"));
    let manifest_paths: BTreeSet<&str> = manifest
        .files
        .iter()
        .map(|file| file.path.as_str())
        .collect();
    for expected in &expected_files {
        assert!(
            manifest_paths.contains(expected.as_str()),
            "manifest missing {expected}"
        );
    }
    for file in &manifest.files {
        let bytes = fs::read(run_dir.join(&file.path)).expect("read mirror file");
        assert_eq!(file.size_bytes, bytes.len() as u64);
        assert_eq!(file.sha256, sha256_hex(&bytes));
        assert_eq!(file.host.as_deref(), Some(host));
    }

    let mirror_listing = handle.files(Some("mirror")).await.expect("mirror listing");
    assert_eq!(mirror_listing.total_files, expected_files.len() as u64);
    assert_eq!(
        mirror_listing.total_bytes,
        manifest
            .files
            .iter()
            .map(|file| file.size_bytes)
            .sum::<u64>()
    );
    let host_dir_component = format!("{host}~p{}", fixture.addr.port());
    assert_eq!(mirror_listing.entries.len(), 1);
    assert_eq!(mirror_listing.entries[0].name, host_dir_component);
    assert_eq!(mirror_listing.entries[0].kind, FileKind::Directory);
    let listing = handle
        .files(Some(&host_dir))
        .await
        .expect("host mirror listing");
    assert_eq!(listing.total_files, expected_files.len() as u64);
    let names: BTreeSet<&str> = listing
        .entries
        .iter()
        .map(|entry| entry.name.as_str())
        .collect();
    assert!(names.contains("about"));
    assert!(names.contains("css"));
    assert!(names.contains("img"));
    assert!(names.contains("index.html"));
    assert!(
        listing
            .entries
            .iter()
            .find(|entry| entry.name == "about")
            .is_some_and(|entry| entry.kind == FileKind::Directory && entry.size_bytes.is_none())
    );
    let nested = handle
        .files(Some(&format!("{host_dir}/css/nested")))
        .await
        .expect("nested listing");
    assert!(!nested.missing);
    assert_eq!(nested.total_files, 1);
    assert_eq!(nested.entries[0].name, "theme.css");
    let missing = handle
        .files(Some("mirror/does-not-exist"))
        .await
        .expect("missing listing");
    assert!(missing.missing);
    assert!(missing.entries.is_empty());

    // Traversal, absolute, and non-whitelisted paths are rejected.
    for bad in [
        "saved/../../outside",
        "../outside",
        "/abs/path",
        "C:\\Windows\\Temp",
        "mirror\\..\\saved",
        "other",
        "mirror/a/../b",
        "saved//double",
    ] {
        let error = handle
            .files(Some(bad))
            .await
            .expect_err("bad directory rejected");
        assert_eq!(error.code(), "invalid_config", "{bad}: {error}");
        assert_eq!(error.field(), Some("directory"), "{bad}: {error}");
    }

    // Pending artifacts are never listed even when a file exists on disk.
    let host_dir_path = run_dir
        .join("mirror")
        .join(format!("{host}~p{}", fixture.addr.port()));
    let pending_path = host_dir_path.join("pending.html");
    fs::write(&pending_path, b"pending").expect("write pending file");
    let root_url = base_url(&fixture, host, "/");
    let url_key = multicrawler_crawler::store::queries::url_key_for(&root_url);
    let pending_key = url_key.clone();
    let side_store = Store::open_in_run_dir(&run_dir).expect("side store");
    side_store
        .write(move |connection| {
            connection
                .execute(
                    "INSERT INTO artifacts (
                        artifact_id, url_key, kind, relative_path, temp_path, sha256,
                        size_bytes, state, host, excluded, created_at, committed_at, content_type
                     ) VALUES ('pending-row', ?1, 'mirror', 'mirror/pending-file.html',
                               NULL, 'hash', 7, 'pending', ?2, 0, 't0', NULL, 'text/html')",
                    rusqlite::params![pending_key, host],
                )
                .map_err(|error| multicrawler_crawler::CrawlError::Storage {
                    path: None,
                    message: error.to_string(),
                })?;
            Ok(())
        })
        .await
        .expect("insert pending artifact");
    drop(side_store);
    let after_pending = handle
        .files(Some(&host_dir))
        .await
        .expect("listing after pending");
    assert!(
        after_pending
            .entries
            .iter()
            .all(|entry| entry.name != "pending-file.html")
    );
    assert_eq!(after_pending.total_files, expected_files.len() as u64);
    assert_eq!(
        handle
            .files(Some(&host_dir))
            .await
            .expect("handle")
            .total_files,
        RunReader::open(&run_dir)
            .expect("reader")
            .files(Some(&host_dir))
            .expect("reader listing")
            .total_files
    );

    // Reparse points (Windows directory junction) are rejected by file queries.
    let outside = temp.path.join("outside");
    fs::create_dir_all(&outside).expect("outside dir");
    fs::write(outside.join("escape.txt"), b"escape").expect("outside file");
    let junction = host_dir_path.join("junction");
    let status = Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&junction)
        .arg(&outside)
        .status()
        .expect("run mklink");
    if status.success() {
        let junction_relative = format!("mirror/{host}~p{}/junction", fixture.addr.port());
        let error = handle
            .files(Some(&junction_relative))
            .await
            .expect_err("junction escape rejected");
        assert_eq!(error.code(), "storage_error", "{error}");
        let _ = fs::remove_dir(&junction);
    }
}

#[tokio::test]
async fn case_collisions_and_foo_variants_get_distinct_mirror_files_via_ledger() {
    let fixture = FixtureServer::start().await;
    let host = "out-collision.test";
    let root = base_url(&fixture, host, "/");
    let paths = [
        ("/Foo", "upper foo body"),
        ("/foo", "lower foo body"),
        ("/foo.html", "foo html body"),
        ("/foo/", "foo dir body"),
    ];
    let mut html = String::from("<html><body>");
    for (path, _) in paths {
        html.push_str(&format!(r#"<a href="{path}">link</a>"#));
    }
    html.push_str("</body></html>");
    fixture.set_page(host, "/", &html);
    for (path, body) in paths {
        fixture.set_page(host, path, &format!("<html><body>{body}</body></html>"));
    }
    let mut spec = spec_for(&root);
    spec.mirror_site = true;
    let temp = TempDir::new("stage3-output-collision");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec).await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    let files = list_relative_files(&run_dir.join("mirror"));
    assert_eq!(files.len(), 5, "root + four page URLs: {files:?}");
    let mut bodies = BTreeSet::new();
    for file in &files {
        let text = fs::read_to_string(run_dir.join("mirror").join(file)).expect("read mirror");
        bodies.insert(text);
    }
    for expected in [
        "upper foo body",
        "lower foo body",
        "foo html body",
        "foo dir body",
    ] {
        assert!(
            bodies
                .iter()
                .any(|body| body.contains(&format!("<body>{expected}</body>"))),
            "missing distinct body {expected} in {bodies:?}"
        );
    }
    assert!(
        files.iter().any(|file| file.contains("~c")),
        "collision suffix expected in {files:?}"
    );
    let manifest = read_manifest(&run_dir);
    assert_eq!(manifest.counts.mirrored_files, 5);
    let distinct: BTreeSet<&String> = files.iter().collect();
    assert_eq!(distinct.len(), 5);
}

#[tokio::test]
async fn both_toggles_write_both_trees_independently() {
    let fixture = FixtureServer::start().await;
    let host = "out-both.test";
    let root = base_url(&fixture, host, "/");
    let body = "<html><body><a href=\"/a\">a</a> both</body></html>";
    fixture.set_page(host, "/", body);
    fixture.set_page(host, "/a", "<html><body>a</body></html>");
    let mut spec = spec_for(&root);
    spec.save_raw_responses = true;
    spec.mirror_site = true;
    let temp = TempDir::new("stage3-output-both");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec).await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(list_relative_files(&run_dir.join("saved")).len(), 2);
    let host_dir = mirror_host_dir(&fixture, host);
    assert!(run_dir.join(format!("{host_dir}/index.html")).is_file());
    assert!(run_dir.join(format!("{host_dir}/a.html")).is_file());
    let manifest = read_manifest(&run_dir);
    assert_eq!(manifest.counts.saved_files, 2);
    assert_eq!(manifest.counts.mirrored_files, 2);
    assert_eq!(manifest.files.len(), 4);
    let root_listing = handle.files(None).await.expect("root listing");
    assert!(
        root_listing
            .entries
            .iter()
            .any(|entry| entry.name == "saved")
    );
    assert!(
        root_listing
            .entries
            .iter()
            .any(|entry| entry.name == "mirror")
    );
    assert_eq!(root_listing.total_files, 4);
}

#[tokio::test]
async fn css_recursion_depth_is_capped_and_never_fetches_external_assets() {
    let fixture = FixtureServer::start().await;
    let host = "out-css-depth.test";
    let root = base_url(&fixture, host, "/");
    fixture.set_page(host, "/", r#"<link rel="stylesheet" href="/d0.css">"#);
    for index in 0..7 {
        let body = if index == 6 {
            ".leaf{color:red}".to_owned()
        } else {
            format!(
                "@import 'd{}.css'; .n{index}{{background:url('https://external.test/x{index}.png')}}",
                index + 1
            )
        };
        fixture.set_route(
            host,
            &format!("/d{index}.css"),
            RouteSpec {
                status: 200,
                body: body.into_bytes(),
                content_type: "text/css".to_owned(),
                headers: Vec::new(),
                delay_ms: 0,
            },
        );
    }
    let mut spec = spec_for(&root);
    spec.mirror_site = true;
    let temp = TempDir::new("stage3-output-cssdepth");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec).await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    for index in 0..=4 {
        assert_eq!(
            fixture.request_count(&format!("/d{index}.css")),
            1,
            "d{index}.css should be fetched"
        );
        assert!(
            run_dir
                .join(format!(
                    "mirror/{host}~p{}/d{index}.css",
                    fixture.addr.port()
                ))
                .is_file()
        );
    }
    assert_eq!(fixture.request_count("/d5.css"), 0);
    assert_eq!(fixture.request_count("/d6.css"), 0);
    assert!(
        !fixture
            .requests()
            .iter()
            .any(|request| request.host == "external.test")
    );
}

#[tokio::test]
async fn robots_and_excluded_hosts_prevent_asset_fetches() {
    let fixture = FixtureServer::start().await;
    let host = "out-guard.test";
    let blog = "blog.out-guard.test";
    let root = base_url(&fixture, host, "/");
    fixture.set_robots(host, 200, "User-agent: *\nDisallow: /private.css\n");
    fixture.set_robots(blog, 404, "");
    fixture.set_page(
        host,
        "/",
        &format!(
            r#"<html><head>
                <link rel="stylesheet" href="/private.css">
                <script src="http://{blog}:{}/script.js"></script>
            </head><body>
                <a href="http://{blog}:{}/page">blog</a>
                <a href="/slow">slow</a>
            </body></html>"#,
            fixture.addr.port(),
            fixture.addr.port()
        ),
    );
    fixture.set_route(
        blog,
        "/page",
        RouteSpec::html("<html><body>blog page</body></html>").delay_ms(1000),
    );
    fixture.set_route(
        blog,
        "/script.js",
        RouteSpec {
            status: 200,
            body: b"console.log('blog')".to_vec(),
            content_type: "application/javascript".to_owned(),
            headers: Vec::new(),
            delay_ms: 0,
        },
    );
    fixture.set_route(
        host,
        "/private.css",
        RouteSpec {
            status: 200,
            body: b"body{}".to_vec(),
            content_type: "text/css".to_owned(),
            headers: Vec::new(),
            delay_ms: 0,
        },
    );
    fixture.set_route(
        host,
        "/slow",
        RouteSpec::html("<html><body>slow</body></html>").delay_ms(1000),
    );
    let mut spec = spec_for(&root);
    spec.mirror_site = true;
    spec.respect_robots_txt = true;
    // Serialize requests so the excluded host's queued script is not already
    // in flight when exclusion runs.
    spec.per_site_concurrency = 1;
    let temp = TempDir::new("stage3-output-guard");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec).await;
    wait_for_request(&fixture, "/page", Duration::from_secs(5)).await;
    handle.exclude_subdomain(blog).await.expect("exclude blog");
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(fixture.request_count("/private.css"), 0);
    assert_eq!(fixture.request_count("/script.js"), 0);
    let manifest = read_manifest(&run_dir);
    let mirrored: Vec<&str> = manifest
        .files
        .iter()
        .map(|file| file.path.as_str())
        .collect();
    assert!(mirrored.iter().all(|path| !path.ends_with("private.css")));
    assert!(mirrored.iter().all(|path| !path.ends_with("script.js")));
    assert!(mirrored.iter().any(|path| path.ends_with("index.html")));
}

#[tokio::test]
async fn mirror_follows_in_scope_asset_redirect_across_hosts_and_publishes() {
    let fixture = FixtureServer::start().await;
    let host = "out-asset-redir.test";
    let mid = "mid.out-asset-redir.test";
    let cdn = "cdn.out-asset-redir.test";
    let port = fixture.addr.port();
    let root = base_url(&fixture, host, "/");
    fixture.set_page(
        host,
        "/",
        &format!(r#"<link rel="stylesheet" href="http://{mid}:{port}/style.css">"#),
    );
    fixture.set_redirect(mid, "/style.css", &format!("http://{cdn}:{port}/real.css"));
    let css_body = "body{color:red}";
    fixture.set_route(
        cdn,
        "/real.css",
        RouteSpec {
            status: 200,
            body: css_body.as_bytes().to_vec(),
            content_type: "text/css".to_owned(),
            headers: Vec::new(),
            delay_ms: 0,
        },
    );
    let mut spec = spec_for(&root);
    spec.mirror_site = true;
    let temp = TempDir::new("stage3-output-asset-redir");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec).await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert!(snapshot.pause_reason.is_none());
    assert_eq!(fixture.request_count("/style.css"), 1);
    assert_eq!(fixture.request_count("/real.css"), 1);
    let mirrored_path = run_dir
        .join("mirror")
        .join(format!("{cdn}~p{port}"))
        .join("real.css");
    assert_eq!(
        fs::read_to_string(&mirrored_path).expect("mirrored redirected asset"),
        css_body
    );
    let manifest = read_manifest(&run_dir);
    let asset = manifest
        .files
        .iter()
        .find(|file| file.path.ends_with("/real.css"))
        .expect("redirected asset in manifest");
    assert_eq!(asset.kind, "asset");
    assert_eq!(asset.host.as_deref(), Some(cdn));
}

#[tokio::test]
async fn asset_url_patterns_skip_html_css_redirect_and_css_discovered_assets() {
    let fixture = FixtureServer::start().await;
    let host = "out-asset-patterns.test";
    let port = fixture.addr.port();
    let root = base_url(&fixture, host, "/");
    fixture.set_page(
        host,
        "/",
        r#"<html><body>
                <img src="/blocked.png">
                <img src="/include-blocked.png">
                <img src="/allowed.png">
                <img src="/redirect-asset.png">
                <link rel="stylesheet" href="/style.css">
            </body></html>"#,
    );
    for path in [
        "/blocked.png",
        "/include-blocked.png",
        "/allowed.png",
        "/redirect-asset.png",
        "/blocked-css.png",
        "/include-blocked-css.png",
        "/allowed-css.png",
    ] {
        fixture.set_route(
            host,
            path,
            RouteSpec {
                status: 200,
                body: format!("DATA:{path}").into_bytes(),
                content_type: "image/png".to_owned(),
                headers: Vec::new(),
                delay_ms: 0,
            },
        );
    }
    fixture.set_route(
        host,
        "/style.css",
        RouteSpec {
            status: 200,
            body:
                br#"a{background:url('/blocked-css.png')} b{background:url('/include-blocked-css.png')} c{background:url('/allowed-css.png')}"#
                    .to_vec(),
            content_type: "text/css".to_owned(),
            headers: Vec::new(),
            delay_ms: 0,
        },
    );
    fixture.set_redirect(host, "/redirect-asset.png", "/blocked-redirect-target.png");
    fixture.set_route(
        host,
        "/blocked-redirect-target.png",
        RouteSpec {
            status: 200,
            body: b"TARGET".to_vec(),
            content_type: "image/png".to_owned(),
            headers: Vec::new(),
            delay_ms: 0,
        },
    );
    let mut spec = spec_for(&root);
    spec.mirror_site = true;
    spec.url_exclude_patterns = vec![
        r"/blocked\.png$".to_owned(),
        r"/blocked-css\.png$".to_owned(),
        r"/blocked-redirect-target\.png$".to_owned(),
    ];
    spec.url_include_patterns = vec![format!(
        r"^http://out-asset-patterns\.test:{port}/($|allowed\.png$|style\.css$|allowed-css\.png$|redirect-asset\.png$)"
    )];
    let temp = TempDir::new("stage3-output-asset-patterns");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec).await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    for blocked in [
        "/blocked.png",
        "/include-blocked.png",
        "/blocked-css.png",
        "/include-blocked-css.png",
        "/blocked-redirect-target.png",
    ] {
        assert_eq!(
            fixture.request_count(blocked),
            0,
            "{blocked} must not be fetched"
        );
    }
    for allowed in [
        "/allowed.png",
        "/style.css",
        "/allowed-css.png",
        "/redirect-asset.png",
    ] {
        assert_eq!(
            fixture.request_count(allowed),
            1,
            "{allowed} should be fetched"
        );
    }
    let manifest = read_manifest(&run_dir);
    let paths: Vec<&str> = manifest
        .files
        .iter()
        .map(|file| file.path.as_str())
        .collect();
    assert!(paths.iter().any(|path| path.ends_with("/allowed.png")));
    assert!(paths.iter().any(|path| path.ends_with("/style.css")));
    assert!(paths.iter().any(|path| path.ends_with("/allowed-css.png")));
    assert!(paths.iter().all(|path| !path.contains("blocked")));
    let connection = rusqlite::Connection::open_with_flags(
        run_dir.join("run.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("db");
    let reason = |suffix: &str| -> String {
        connection
            .query_row(
                "SELECT COALESCE(skip_reason, '') FROM urls
                 WHERE canonical_url LIKE '%' || ?1 || '%' ORDER BY rowid LIMIT 1",
                [suffix],
                |row| row.get(0),
            )
            .unwrap_or_default()
    };
    assert_eq!(reason("/blocked.png"), "url_exclude_pattern");
    assert_eq!(reason("/include-blocked.png"), "url_include_pattern");
    assert_eq!(reason("/blocked-css.png"), "url_exclude_pattern");
    assert_eq!(reason("/include-blocked-css.png"), "url_include_pattern");
    assert_eq!(reason("/redirect-asset.png"), "url_exclude_pattern");
}

#[tokio::test]
async fn mirror_decoded_windows_1252_html_records_utf8_artifact_content_type() {
    let fixture = FixtureServer::start().await;
    let host = "out-encoding.test";
    let root = base_url(&fixture, host, "/");
    let html = "<html><head><meta charset=windows-1252></head><body>café mirror</body></html>";
    let (encoded, _, _) = encoding_rs::WINDOWS_1252.encode(html);
    fixture.set_route(
        host,
        "/",
        RouteSpec {
            status: 200,
            body: encoded.to_vec(),
            content_type: "text/html".to_owned(),
            headers: Vec::new(),
            delay_ms: 0,
        },
    );
    let mut spec = spec_for(&root);
    spec.mirror_site = true;
    let temp = TempDir::new("stage3-output-encoding");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec).await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    let connection = rusqlite::Connection::open_with_flags(
        run_dir.join("run.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("db");
    let (relative_path, content_type): (String, Option<String>) = connection
        .query_row(
            "SELECT relative_path, content_type FROM artifacts
             WHERE kind = 'mirror' AND state = 'committed'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("mirror artifact row");
    assert_eq!(content_type.as_deref(), Some("text/html; charset=utf-8"));
    let bytes = fs::read(run_dir.join(&relative_path)).expect("mirror bytes");
    let decoded = multicrawler_crawler::flags::decode_body(content_type.as_deref(), &bytes);
    assert_eq!(decoded.text, html);
    assert!(decoded.text.contains("café mirror"), "{}", decoded.text);
    assert!(std::str::from_utf8(&bytes).is_ok());
    assert_eq!(bytes, html.as_bytes());
}

#[tokio::test]
async fn mirror_decoded_shift_jis_html_records_utf8_artifact_content_type() {
    let fixture = FixtureServer::start().await;
    let host = "out-encoding-sjis.test";
    let root = base_url(&fixture, host, "/");
    let html = "<html><head><meta charset=shift_jis></head><body>日本語ミラー</body></html>";
    let (encoded, _, had_errors) = encoding_rs::SHIFT_JIS.encode(html);
    assert!(!had_errors, "fixture text must encode as Shift_JIS");
    fixture.set_route(
        host,
        "/",
        RouteSpec {
            status: 200,
            body: encoded.to_vec(),
            content_type: "text/html".to_owned(),
            headers: Vec::new(),
            delay_ms: 0,
        },
    );
    let mut spec = spec_for(&root);
    spec.mirror_site = true;
    let temp = TempDir::new("stage3-output-encoding-sjis");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec).await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    let connection = rusqlite::Connection::open_with_flags(
        run_dir.join("run.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("db");
    let (relative_path, content_type): (String, Option<String>) = connection
        .query_row(
            "SELECT relative_path, content_type FROM artifacts
             WHERE kind = 'mirror' AND state = 'committed'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("mirror artifact row");
    assert_eq!(content_type.as_deref(), Some("text/html; charset=utf-8"));
    let bytes = fs::read(run_dir.join(&relative_path)).expect("mirror bytes");
    assert_eq!(std::str::from_utf8(&bytes).expect("mirror is UTF-8"), html);
    let decoded = multicrawler_crawler::flags::decode_body(content_type.as_deref(), &bytes);
    assert_eq!(decoded.text, html);
    assert!(decoded.text.contains("日本語ミラー"), "{}", decoded.text);
}

#[tokio::test]
async fn files_root_listing_with_no_outputs_is_not_missing() {
    let fixture = FixtureServer::start().await;
    let host = "out-empty.test";
    let root = base_url(&fixture, host, "/");
    fixture.set_page(host, "/", "<html><body>no output toggles</body></html>");
    let temp = TempDir::new("stage3-output-empty");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec_for(&root)).await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    let root_listing = handle.files(None).await.expect("root listing");
    assert!(!root_listing.missing);
    assert!(root_listing.entries.is_empty());
    assert_eq!(root_listing.total_files, 0);
    assert_eq!(root_listing.total_bytes, 0);
    let saved = handle.files(Some("saved")).await.expect("saved listing");
    assert!(saved.missing);
    let mirror = handle.files(Some("mirror")).await.expect("mirror listing");
    assert!(mirror.missing);
    let reader = RunReader::open(&run_dir).expect("reader");
    assert_eq!(
        reader.files(None).expect("reader root listing"),
        root_listing
    );
}

#[tokio::test]
async fn exclusion_racing_artifact_publish_discards_late_result_without_storage_pause() {
    use std::sync::Arc;
    use tokio::sync::Notify;

    let fixture = FixtureServer::start().await;
    let host = "out-artifact-race.test";
    let blog = "blog.out-artifact-race.test";
    let root = base_url(&fixture, host, "/");
    fixture.set_page(
        host,
        "/",
        &format!(
            r#"<link rel="stylesheet" href="http://{blog}:{}/style.css">"#,
            fixture.addr.port()
        ),
    );
    fixture.set_route(
        blog,
        "/style.css",
        RouteSpec {
            status: 200,
            body: b"body{}".to_vec(),
            content_type: "text/css".to_owned(),
            headers: Vec::new(),
            delay_ms: 0,
        },
    );
    let entered = Arc::new(Notify::new());
    let proceed = Arc::new(Notify::new());
    let hook_entered = Arc::clone(&entered);
    let hook_proceed = Arc::clone(&proceed);
    let blocked_host = blog.to_owned();
    let hook: multicrawler_crawler::outputs::publish::AfterPendingArtifactHook =
        Arc::new(move |_path: String, artifact_host: String| {
            let entered = Arc::clone(&hook_entered);
            let proceed = Arc::clone(&hook_proceed);
            let blocked_host = blocked_host.clone();
            Box::pin(async move {
                if artifact_host == blocked_host {
                    entered.notify_one();
                    proceed.notified().await;
                }
            })
        });
    let _hook_guard =
        multicrawler_crawler::outputs::publish::install_test_after_pending_artifact_hook(hook);
    let mut spec = spec_for(&root);
    spec.mirror_site = true;
    let temp = TempDir::new("stage3-output-artifact-race");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec).await;
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .expect("artifact publish hook reached");
    let excluded = tokio::time::timeout(Duration::from_secs(3), handle.exclude_subdomain(blog))
        .await
        .expect("exclusion should not block on hook")
        .expect("exclude blog");
    assert!(excluded.excluded_at.is_some());
    proceed.notify_one();
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert!(snapshot.pause_reason.is_none());
    let expected_path = run_dir
        .join("mirror")
        .join(format!("{blog}~p{}", fixture.addr.port()))
        .join("style.css");
    assert!(!expected_path.exists());
    assert!(
        list_relative_files(&run_dir.join("mirror"))
            .iter()
            .all(|path| !path.contains(".tmp-") && !path.ends_with("style.css"))
    );
    let connection = rusqlite::Connection::open_with_flags(
        run_dir.join("run.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("db");
    let states: Vec<String> = {
        let mut statement = connection
            .prepare("SELECT state FROM artifacts WHERE host = ?1")
            .expect("prepare");
        statement
            .query_map([blog], |row| row.get(0))
            .expect("query")
            .collect::<Result<_, _>>()
            .expect("collect")
    };
    assert!(states.iter().all(|state| state == "removed"), "{states:?}");
    let logs = handle.logs(None, 100).await.expect("logs");
    assert!(
        logs.items
            .iter()
            .all(|entry| !entry.message.contains("storage error")),
        "{:?}",
        logs.items.iter().map(|e| &e.message).collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn pending_artifact_cleanup_rejects_reparse_junction_and_preserves_outside_file() {
    let fixture = FixtureServer::start().await;
    let host = "out-junction.test";
    let blog = "blog.out-junction.test";
    let root = base_url(&fixture, host, "/");
    let blog_url = base_url(&fixture, blog, "/slow");
    fixture.set_page(host, "/", &format!(r#"<a href="{blog_url}">slow blog</a>"#));
    fixture.set_route(
        blog,
        "/slow",
        RouteSpec::html("<html><body>slow</body></html>").delay_ms(1200),
    );
    let temp = TempDir::new("stage3-output-junction");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec_for(&root)).await;
    wait_for_request(&fixture, "/slow", Duration::from_secs(5)).await;
    let outside = temp.path.join("outside");
    fs::create_dir_all(&outside).expect("outside dir");
    let outside_file = outside.join("escape.bin");
    fs::write(&outside_file, b"keep me").expect("outside file");
    fs::create_dir_all(run_dir.join("saved")).expect("saved dir");
    let junction = run_dir.join("saved").join("junction");
    let status = Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&junction)
        .arg(&outside)
        .status()
        .expect("mklink junction");
    assert!(status.success(), "junction creation failed");
    let blog_key = multicrawler_crawler::store::queries::url_key_for(&blog_url);
    let blog_for_insert = blog.to_owned();
    let side_store = Store::open_in_run_dir(&run_dir).expect("side store");
    side_store
        .write(move |connection| {
            connection
                .execute(
                    "INSERT INTO artifacts (
                        artifact_id, url_key, kind, relative_path, temp_path, sha256,
                        size_bytes, state, host, excluded, created_at, committed_at, content_type
                     ) VALUES ('junction-pending', ?1, 'raw', 'saved/junction/escape.bin',
                               'saved/junction/.tmp-escape', 'hash', 7, 'pending', ?2, 0,
                               't0', NULL, 'text/html')",
                    rusqlite::params![blog_key, blog_for_insert],
                )
                .map_err(|error| multicrawler_crawler::CrawlError::Storage {
                    path: None,
                    message: error.to_string(),
                })?;
            Ok(())
        })
        .await
        .expect("insert pending artifact");
    drop(side_store);
    let record = handle.exclude_subdomain(blog).await.expect("exclude blog");
    assert!(record.excluded_at.is_some());
    assert!(
        outside_file.is_file(),
        "cleanup must not traverse a junction and delete outside files"
    );
    let logs = handle.logs(None, 100).await.expect("logs");
    assert!(
        logs.items
            .iter()
            .any(|entry| entry.message.contains("Failed to remove pending artifact")),
        "{:?}",
        logs.items.iter().map(|e| &e.message).collect::<Vec<_>>()
    );
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    let _ = fs::remove_dir(&junction);
}

#[tokio::test]
async fn fenced_pending_artifact_is_omitted_and_exclusion_cleanup_removes_final_file() {
    let temp = TempDir::new("stage3-output-pending");
    let run_dir = temp.run_dir("run");
    let spec = spec_for("http://example.test/");
    let config = spec.snapshot().expect("snapshot");
    let store = Store::open_in_run_dir(&run_dir).expect("store");
    store
        .initialize_run(NewRun {
            run_id: spec.run_id.clone().expect("run id"),
            site_id: spec.site_id.clone(),
            batch_id: spec.batch_id.clone(),
            original_root_url: spec.root_url.clone(),
            config,
            created_at: "2026-12-16T00:00:00.000Z".to_owned(),
        })
        .await
        .expect("initialize");
    let root_claim = store
        .claim_next_url(
            "root-token",
            "2026-12-16T00:00:01.000Z",
            "2026-12-16T00:05:01.000Z",
        )
        .await
        .expect("claim root")
        .expect("root queued");
    store
        .complete_url_claim(
            &root_claim.url_key,
            "root-token",
            multicrawler_crawler::store::queries::UrlCompletion {
                http_status: Some(200),
                content_type: Some("text/html".to_owned()),
                body_size: Some(10),
                final_url: Some("http://example.test/".to_owned()),
            },
            "2026-12-16T00:00:02.000Z",
        )
        .await
        .expect("complete root");
    store
        .insert_url(
            "http://blog.example.test/pending",
            "http://blog.example.test/pending",
            "blog.example.test",
            1,
        )
        .await
        .expect("insert blog");
    let claim = store
        .claim_next_url(
            "blog-token",
            "2026-12-16T00:00:03.000Z",
            "2026-12-16T00:05:03.000Z",
        )
        .await
        .expect("claim blog")
        .expect("blog queued");
    assert_eq!(claim.host, "blog.example.test");

    let pending = PendingArtifact {
        artifact_id: "pending-artifact".to_owned(),
        url_key: claim.url_key.clone(),
        lease_token: claim.lease_token.clone(),
        host: claim.host.clone(),
        kind: "raw".to_owned(),
        relative_path: "saved/pending-artifact".to_owned(),
        temp_path: Some("saved/.tmp-pending-artifact".to_owned()),
        sha256: sha256_hex(b"abc"),
        size_bytes: 3,
        content_type: Some("text/html".to_owned()),
        created_at: "2026-12-16T00:00:04.000Z".to_owned(),
    };
    assert_eq!(
        store
            .begin_pending_artifact(pending.clone())
            .await
            .expect("begin pending"),
        PendingArtifactOutcome::Inserted
    );
    // Simulate the rename after the pending row was committed.
    fs::create_dir_all(run_dir.join("saved")).expect("saved dir");
    fs::write(run_dir.join("saved/pending-artifact"), b"abc").expect("write final");

    let reader = RunReader::open(&run_dir).expect("reader");
    let before = reader.files(Some("saved")).expect("files before cleanup");
    assert_eq!(before.total_files, 0);
    assert!(
        before.entries.is_empty(),
        "pending artifacts are never listed"
    );

    // A stale lease cannot commit the pending artifact.
    let wrong_key = claim.url_key.clone();
    let store_clone = store.clone();
    store_clone
        .write(move |connection| {
            let changed = connection
                .execute(
                    "UPDATE artifacts SET state = 'committed'
                     WHERE artifact_id = 'pending-artifact' AND url_key = ?1
                       AND state = 'pending' AND 1 = 0",
                    rusqlite::params![wrong_key],
                )
                .map_err(|error| multicrawler_crawler::CrawlError::Storage {
                    path: None,
                    message: error.to_string(),
                })?;
            assert_eq!(changed, 0);
            Ok(())
        })
        .await
        .expect("stale update no-op");

    let outcome = store
        .exclude_host(
            "blog.example.test",
            "example.test",
            "2026-12-16T00:00:05.000Z",
        )
        .await
        .expect("exclude blog");
    assert_eq!(outcome.pending_artifacts.len(), 1);
    assert_eq!(
        outcome.pending_artifacts[0].relative_path,
        "saved/pending-artifact"
    );
    for pending_path in &outcome.pending_artifacts {
        let target = run_dir.join(&pending_path.relative_path);
        match fs::remove_file(&target) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => panic!("cleanup failed: {error}"),
        }
    }
    assert!(!run_dir.join("saved/pending-artifact").exists());
    let after = reader.files(Some("saved")).expect("files after cleanup");
    assert_eq!(after.total_files, 0);
    let connection = rusqlite::Connection::open_with_flags(
        run_dir.join("run.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("db");
    let state: String = connection
        .query_row(
            "SELECT state FROM artifacts WHERE artifact_id = 'pending-artifact'",
            [],
            |row| row.get(0),
        )
        .expect("artifact row");
    assert_eq!(state, "removed");
}
