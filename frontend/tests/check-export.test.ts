import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";

interface ScanResult {
  errors: string[];
  stats: {
    htmlFiles: number;
    cssFiles: number;
    jsFiles: number;
    localReferences: number;
    remoteReferences: number;
  };
}

async function loadScanner(): Promise<
  (targetDir: string) => ScanResult
> {
  const mod = await import("../scripts/check-export.mjs");
  return mod.scanExport as (targetDir: string) => ScanResult;
}

const tempDirs: string[] = [];

function makeExport(files: Record<string, string>): string {
  const dir = mkdtempSync(path.join(tmpdir(), "mc-check-export-"));
  tempDirs.push(dir);
  for (const [relative, content] of Object.entries(files)) {
    const fullPath = path.join(dir, relative);
    mkdirSync(path.dirname(fullPath), { recursive: true });
    writeFileSync(fullPath, content, "utf8");
  }
  return dir;
}

function baseFiles(extra: Record<string, string> = {}): Record<string, string> {
  return {
    "index.html":
      '<!doctype html><html><head><link rel="stylesheet" href="./_next/static/app.css"></head><body><script src="./_next/static/app.js"></script></body></html>',
    "_next/static/app.css": "body { color: #fff; background-image: url('./bg.svg'); }",
    "_next/static/bg.svg": "<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>",
    "_next/static/app.js": 'console.log("local export");',
    ...extra,
  };
}

afterEach(() => {
  for (const dir of tempDirs.splice(0)) {
    rmSync(dir, { recursive: true, force: true });
  }
});

describe("check-export scanner", () => {
  it("passes a local-only HTML/CSS/JS export and scans every file type", async () => {
    const scanExport = await loadScanner();
    const result = scanExport(makeExport(baseFiles()));
    expect(result.errors).toEqual([]);
    expect(result.stats.htmlFiles).toBe(1);
    expect(result.stats.cssFiles).toBe(1);
    expect(result.stats.jsFiles).toBe(1);
    expect(result.stats.localReferences).toBeGreaterThanOrEqual(2);
  });

  it("reports remote HTML, CSS, and JS resource and network references", async () => {
    const scanExport = await loadScanner();
    const dir = makeExport(
      baseFiles({
        "index.html":
          '<!doctype html><html><head><link rel="stylesheet" href="./_next/static/app.css"><link rel="preload" href="https://cdn.remote-host.com/font.woff2"></head><body><img src="http://images.remote-host.com/a.png"><script src="./_next/static/app.js"></script></body></html>',
        "_next/static/app.css":
          '@import url("https://fonts.remote-host.com/css"); body { background-image: image-set("https://images.remote-host.com/bg.png" 1x); }',
        "_next/static/app.js":
          'fetch("https://api.remote-host.com/data"); const x = new XMLHttpRequest(); x.open("GET", "https://api.remote-host.com/xhr"); const s = document.createElement("script"); s.src = "https://cdn.remote-host.com/s.js"; new Image("https://images.remote-host.com/pixel.png");',
      }),
    );
    const result = scanExport(dir);
    const joined = result.errors.join("\n");
    expect(joined).toMatch(/index\.html.*cdn\.remote-host\.com/);
    expect(joined).toMatch(/index\.html.*images\.remote-host\.com/);
    expect(joined).toMatch(/app\.css.*(?:fonts\.remote-host\.com|images\.remote-host\.com)/);
    expect(joined).toMatch(/app\.js.*(?:api\.remote-host\.com|cdn\.remote-host\.com|images\.remote-host\.com)/);
    expect(result.stats.remoteReferences).toBeGreaterThanOrEqual(7);
  });

  it("reports missing local assets and escaping local references", async () => {
    const scanExport = await loadScanner();
    const result = scanExport(
      makeExport(
        baseFiles({
          "_next/static/app.css":
            'body { background-image: url("../missing.png"); }',
          "index.html":
            '<!doctype html><html><head><link rel="stylesheet" href="./_next/static/app.css"></head><body><img src="./missing-local.png"><script src="./_next/static/app.js"></script></body></html>',
        }),
      ),
    );
    const joined = result.errors.join("\n");
    expect(joined).toContain("missing-local.png");
    expect(joined).toContain("missing.png");

    const escaping = scanExport(
      makeExport(
        baseFiles({
          "index.html":
            '<!doctype html><html><head><link rel="stylesheet" href="../outside.css"><link rel="stylesheet" href="./_next/static/app.css"></head><body><script src="./_next/static/app.js"></script></body></html>',
        }),
      ),
    );
    expect(escaping.errors.join("\n")).toContain(
      "local asset escapes export directory",
    );
  });

  it("reports every newly pinned JS network pattern and CSS/HTML lazy-load edge", async () => {
    const scanExport = await loadScanner();
    const jsCases: Array<{ label: string; snippet: string }> = [
      {
        label: "new Request",
        snippet:
          'const req = new Request("https://api.remote-host.com/req");',
      },
      {
        label: "new Audio",
        snippet:
          'const audio = new Audio("https://cdn.remote-host.com/sound.mp3");',
      },
      {
        label: "export from",
        snippet:
          'export { value } from "https://cdn.remote-host.com/mod.js";',
      },
      {
        label: "dynamic import",
        snippet:
          'const mod = import("https://cdn.remote-host.com/dynamic.js");',
      },
      {
        label: "require",
        snippet:
          'const cjs = require("https://cdn.remote-host.com/common.js");',
      },
      {
        label: "new Worker",
        snippet:
          'const worker = new Worker("https://cdn.remote-host.com/worker.js");',
      },
      {
        label: "XMLHttpRequest open",
        snippet:
          'const xhr = new XMLHttpRequest(); xhr.open("GET", "https://api.remote-host.com/xhr");',
      },
    ];
    for (const testCase of jsCases) {
      const result = scanExport(
        makeExport(
          baseFiles({
            "_next/static/app.js": testCase.snippet,
          }),
        ),
      );
      expect(
        result.errors.join("\n"),
        `${testCase.label} should be reported`,
      ).toMatch(/_next[\\/]static[\\/]app\.js/);
    }

    const css = scanExport(
      makeExport(
        baseFiles({
          "_next/static/app.css":
            '@import "https://fonts.remote-host.com/css"; /* url(https://images.remote-host.com/bg.png) */ body { color: #fff; }',
        }),
      ),
    );
    expect(css.errors.join("\n")).toMatch(/_next[\\/]static[\\/]app\.css/);

    const lazyAttributes = scanExport(
      makeExport(
        baseFiles({
          "index.html":
            '<!doctype html><html><head><link rel="stylesheet" href="./_next/static/app.css"></head><body><img data-src="https://cdn.remote-host.com/lazy.png" data-srcset="//cdn.remote-host.com/a.png 1x, //cdn.remote-host.com/b.png 2x"><img data-srcset="./not-required-local.png 1x"><script src="./_next/static/app.js"></script></body></html>',
        }),
      ),
    );
    const lazyErrors = lazyAttributes.errors.join("\n");
    expect(lazyErrors).toContain("cdn.remote-host.com/lazy.png");
    expect(lazyErrors).toContain("//cdn.remote-host.com/a.png");
    expect(lazyErrors).not.toContain("not-required-local.png");
  });

  it("keeps the documented inert framework/doc URL allowlist narrow", async () => {
    const scanExport = await loadScanner();
    const allowed = scanExport(
      makeExport(
        baseFiles({
          "_next/static/app.js":
            'const docs = "https://nextjs.org/docs/app"; const err = "https://react.dev/errors/418";',
        }),
      ),
    );
    expect(allowed.errors).toEqual([]);

    const denied = scanExport(
      makeExport(
        baseFiles({
          "_next/static/app.js":
            'const docs = "https://evil.remote-host.com/remote";',
        }),
      ),
    );
    expect(denied.errors.join("\n")).toContain("evil.remote-host.com");
  });
});
