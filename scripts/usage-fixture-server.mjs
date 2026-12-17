// Local fixture site for scripts/usage-smoke.ps1. Binds only to loopback.
import http from "node:http";

const requestedPort = Number.parseInt(process.argv[2] ?? "0", 10);
const slowDelayMs = Number.parseInt(process.argv[3] ?? "8000", 10);

function htmlPage(title, links, body) {
  const anchors = links
    .map(([href, text]) => `<li><a href="${href}">${text}</a></li>`)
    .join("");
  return `<!doctype html>
<html>
<head>
  <meta charset="utf-8">
  <title>${title}</title>
  <link rel="stylesheet" href="/assets/site.css">
</head>
<body>
  <main>
    <h1>${title}</h1>
    ${body}
    <ul>${anchors}</ul>
  </main>
</body>
</html>`;
}

const requestLog = [];

const server = http.createServer((request, response) => {
  const url = new URL(request.url ?? "/", "http://127.0.0.1");
  const path = url.pathname;

  if (path === "/__requests") {
    response.writeHead(200, {
      "content-type": "application/json; charset=utf-8",
      "cache-control": "no-store",
    });
    response.end(JSON.stringify({ requests: requestLog }));
    return;
  }

  requestLog.push({
    method: request.method ?? "GET",
    path: url.pathname + url.search,
    userAgent: request.headers["user-agent"] ?? null,
    at: new Date().toISOString(),
  });

  if (path === "/robots.txt") {
    response.writeHead(200, { "content-type": "text/plain; charset=utf-8" });
    response.end("User-agent: *\nAllow: /\n");
    return;
  }

  if (path === "/assets/site.css") {
    response.writeHead(200, { "content-type": "text/css; charset=utf-8" });
    response.end("body { font-family: sans-serif; color: #222; }\n");
    return;
  }

  if (path === "/challenged") {
    response.writeHead(403, {
      "content-type": "text/html; charset=utf-8",
      "cf-mitigated": "challenge",
    });
    response.end(
      "<!doctype html><html><head><title>Just a moment...</title></head><body>" +
        "<p>Checking your browser before accessing the fixture.</p>" +
        "<p>flag{challenge_page_should_not_be_scanned}</p></body></html>",
    );
    return;
  }

  if (path === "/very-slow") {
    setTimeout(() => {
      response.writeHead(200, { "content-type": "text/html; charset=utf-8" });
      response.end(
        htmlPage(
          "Very slow fixture page",
          [["/", "Home"]],
          "<p>Slow fixture body with flag{slow_page}.</p>",
        ),
      );
    }, slowDelayMs);
    return;
  }

  if (path === "/slow-start") {
    response.writeHead(200, { "content-type": "text/html; charset=utf-8" });
    response.end(
      htmlPage(
        "Slow start",
        [["/very-slow", "Very slow page"]],
        "<p>Links to a slow page for pause/resume/cancel checks.</p>",
      ),
    );
    return;
  }

  if (path === "/about") {
    response.writeHead(200, { "content-type": "text/html; charset=utf-8" });
    response.end(
      htmlPage(
        "About the fixture",
        [
          ["/", "Home"],
          ["/blog/post", "Blog post"],
          ["/contact", "Contact"],
        ],
        "<p>About page with flag{about_page}.</p>",
      ),
    );
    return;
  }

  if (path === "/blog/post") {
    response.writeHead(200, { "content-type": "text/html; charset=utf-8" });
    response.end(
      htmlPage(
        "Fixture blog post",
        [
          ["/", "Home"],
          ["/about", "About"],
        ],
        "<p>Blog post with flag{blog_page} and an anchor token.</p>",
      ),
    );
    return;
  }

  if (path === "/contact") {
    response.writeHead(200, { "content-type": "text/html; charset=utf-8" });
    response.end(
      htmlPage(
        "Contact fixture",
        [
          ["/about", "About"],
          [
            "https://external.example.test/outside",
            "External fixture link",
          ],
        ],
        "<p>Contact page with flag{contact_page}.</p>",
      ),
    );
    return;
  }

  if (path === "/") {
    response.writeHead(200, { "content-type": "text/html; charset=utf-8" });
    response.end(
      htmlPage(
        "MultiCrawler usage smoke fixture",
        [
          ["/about", "About page"],
          ["/blog/post", "Blog post"],
          ["https://external.example.test/home", "External home"],
        ],
        "<p>Home page with flag{usage_smoke_home}.</p>",
      ),
    );
    return;
  }

  if (path === "/missing-page") {
    response.writeHead(404, { "content-type": "text/html; charset=utf-8" });
    response.end(
      "<!doctype html><html><head><title>Not found</title></head><body>" +
        "<p>Missing fixture page.</p></body></html>",
    );
    return;
  }

  response.writeHead(404, { "content-type": "text/plain; charset=utf-8" });
  response.end("not found");
});

server.listen(requestedPort, "127.0.0.1", () => {
  const address = server.address();
  const port = typeof address === "object" && address ? address.port : requestedPort;
  console.log(JSON.stringify({ port }));
});

function shutdown() {
  server.close(() => process.exit(0));
  setTimeout(() => process.exit(0), 500).unref();
}

process.on("SIGINT", shutdown);
process.on("SIGTERM", shutdown);
