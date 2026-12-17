#!/usr/bin/env node
// Verifies the static export in frontend/out:
// - index.html exists and links local JS/CSS assets
// - no remote http(s) references in exported HTML, CSS, or JS
// - no remote font hosts (Google Fonts, etc.)
// - every referenced local asset exists inside the export directory
//
// Next.js, React, and core-js bundles contain a small number of inert URL
// strings (documentation/error links, XML namespace identifiers, and URL
// parser test literals). Those exact values are allowlisted below; anything
// else is treated as a remote reference. MockApi fixture origins use reserved
// non-routable test domains (.test/.example/.invalid); those are only allowed
// as inert data strings, never in a resource or network reference context.

import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const scriptDir = path.dirname(fileURLToPath(import.meta.url));
const defaultOutDir = path.resolve(scriptDir, "../out");
export const outDir = process.argv[2] ? path.resolve(process.argv[2]) : defaultOutDir;

const REMOTE_URL_RE = /^(?:https?:)?\/\//i;
const REMOTE_SUBSTRING_RE = /https?:\/\/[^\s"'<>`)]+/gi;
const SAFE_SCHEME_RE = /^(?:data|blob|about|mailto|tel):/i;
const URL_ATTRIBUTES = new Set([
  "src",
  "href",
  "poster",
  "data",
  "action",
  "formaction",
  "background",
  "cite",
  "manifest",
  "longdesc",
  "profile",
  "usemap",
  "xlink:href",
  "ping",
  "icon",
  "codebase",
  "archive",
]);
const SRCSET_ATTRIBUTES = new Set(["srcset", "imagesrcset"]);
const NAMESPACE_ATTRIBUTES = new Set(["xmlns", "xmlns:xlink"]);

const INERT_FRAMEWORK_URL_PREFIXES = [
  "https://nextjs.org/docs/",
  "https://react.dev/errors/",
  "https://github.com/zloirock/core-js",
  "http://www.w3.org/",
  "http://www%2Ew3%2Eorg/",
];
const INERT_FRAMEWORK_TEST_URLS = new Set([
  "http://n",
  "https://a",
  "https://a#б",
  "https://a/c%20d?a=1&c=3",
  "https://a@b",
  "https://x",
  "https://тест",
]);
const RESERVED_FIXTURE_URL_PATTERNS = [
  /^https?:\/\/(?:[a-z0-9-]+\.)*(?:test|example|invalid)(?::\d+)?(?:[/?#]|$)/i,
];

const REMOTE_FONT_HOSTS = [
  "fonts.googleapis.com",
  "fonts.gstatic.com",
  "use.typekit.net",
  "fonts.bunny.net",
  "cdn.jsdelivr.net/npm/@fontsource",
];

function isInertFrameworkUrl(url) {
  return (
    INERT_FRAMEWORK_TEST_URLS.has(url) ||
    INERT_FRAMEWORK_URL_PREFIXES.some((prefix) => url.startsWith(prefix))
  );
}

function isReservedFixtureUrl(url) {
  return RESERVED_FIXTURE_URL_PATTERNS.some((pattern) => pattern.test(url));
}

function walkFiles(directory) {
  const result = [];
  for (const entry of readdirSync(directory, { withFileTypes: true })) {
    const fullPath = path.join(directory, entry.name);
    if (entry.isDirectory()) {
      result.push(...walkFiles(fullPath));
    } else {
      result.push(fullPath);
    }
  }
  return result.sort();
}

function lineOf(content, index) {
  return content.slice(0, index).split("\n").length;
}

export function scanExport(targetDir = outDir) {
  const errors = [];
  const stats = {
    htmlFiles: 0,
    cssFiles: 0,
    jsFiles: 0,
    localReferences: 0,
    remoteReferences: 0,
  };

  if (!existsSync(targetDir) || !statSync(targetDir).isDirectory()) {
    return {
      errors: [`Export directory not found: ${targetDir}. Run "npm run build" first.`],
      stats,
    };
  }

  const indexPath = path.join(targetDir, "index.html");
  if (!existsSync(indexPath)) {
    errors.push("Missing exported entry file: out/index.html");
  }

  const files = walkFiles(targetDir);

  function reportRemote(file, content, index, url, reason = "remote URL reference") {
    stats.remoteReferences += 1;
    errors.push(
      `${path.relative(targetDir, file)}:${lineOf(content, index)}: ${reason}: ${url}`,
    );
  }

  function reportMissing(file, content, index, reference, resolved) {
    errors.push(
      `${path.relative(targetDir, file)}:${lineOf(content, index)}: missing local asset "${reference}" (resolved to ${path.relative(targetDir, resolved) || resolved})`,
    );
  }

  function checkRawRemoteScan(file, content, { allowFixtureData = true } = {}) {
    for (const host of REMOTE_FONT_HOSTS) {
      let from = 0;
      while (true) {
        const index = content.indexOf(host, from);
        if (index === -1) {
          break;
        }
        reportRemote(file, content, index, host, "remote font host");
        from = index + host.length;
      }
    }
    REMOTE_SUBSTRING_RE.lastIndex = 0;
    let match;
    while ((match = REMOTE_SUBSTRING_RE.exec(content)) !== null) {
      const raw = match[0];
      if (isInertFrameworkUrl(raw)) {
        continue;
      }
      if (allowFixtureData && isReservedFixtureUrl(raw)) {
        continue;
      }
      reportRemote(file, content, match.index, raw);
    }
  }

  function resolveLocal(file, reference) {
    const withoutSuffix = reference.split("#")[0].split("?")[0];
    if (!withoutSuffix) {
      return null;
    }
    let decoded = withoutSuffix;
    try {
      decoded = decodeURIComponent(withoutSuffix);
    } catch {
      // Keep the raw reference if it is not valid percent-encoding.
    }
    if (decoded.startsWith("/")) {
      return path.join(targetDir, decoded.slice(1));
    }
    return path.resolve(path.dirname(file), decoded);
  }

  function checkLocalReference(file, content, index, reference) {
    const candidate = resolveLocal(file, reference);
    if (!candidate) {
      return;
    }
    const relative = path.relative(targetDir, candidate);
    if (relative.startsWith("..") || path.isAbsolute(relative)) {
      errors.push(
        `${path.relative(targetDir, file)}:${lineOf(content, index)}: local asset escapes export directory: ${reference}`,
      );
      return;
    }
    let assetPath = candidate;
    if (existsSync(candidate) && statSync(candidate).isDirectory()) {
      assetPath = path.join(candidate, "index.html");
    }
    if (!existsSync(assetPath) || !statSync(assetPath).isFile()) {
      reportMissing(file, content, index, reference, candidate);
      return;
    }
    stats.localReferences += 1;
  }

  function checkUrlValue(file, content, index, rawValue, { checkLocal }) {
    // A srcset candidate may carry a width/density descriptor after the URL.
    const value = rawValue.trim().split(/\s+/)[0] ?? "";
    if (!value || value.startsWith("#")) {
      return;
    }
    if (/^javascript:/i.test(value)) {
      errors.push(
        `${path.relative(targetDir, file)}:${lineOf(content, index)}: unsafe javascript: URL: ${value}`,
      );
      return;
    }
    if (REMOTE_URL_RE.test(value)) {
      reportRemote(file, content, index, value, "remote asset/resource reference");
      return;
    }
    if (SAFE_SCHEME_RE.test(value)) {
      return;
    }
    if (/^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(value)) {
      reportRemote(file, content, index, value, "unsupported remote URL scheme");
      return;
    }
    if (checkLocal) {
      checkLocalReference(file, content, index, value);
    }
  }

  function checkCssFragment(file, content, css, baseOffset = 0) {
    const withoutComments = css.replace(/\/\*[\s\S]*?\*\//g, (comment) =>
      comment.replace(/[^\n]/g, " "),
    );
    let match;

    const importRe = /@import\s+(?:url\(\s*)?(?:"([^"]*)"|'([^']*)'|([^)\s;]+))/gi;
    while ((match = importRe.exec(withoutComments)) !== null) {
      const value = match[1] ?? match[2] ?? match[3] ?? "";
      checkUrlValue(file, content, baseOffset + match.index, value, {
        checkLocal: true,
      });
    }

    const urlRe = /url\(\s*(?:"([^"]*)"|'([^']*)'|([^)]*?))\s*\)/gi;
    while ((match = urlRe.exec(withoutComments)) !== null) {
      const value = match[1] ?? match[2] ?? match[3] ?? "";
      checkUrlValue(file, content, baseOffset + match.index, value, {
        checkLocal: true,
      });
    }

    const remoteRe = /https?:\/\/[^\s"'<>`)]+/gi;
    while ((match = remoteRe.exec(withoutComments)) !== null) {
      const raw = match[0];
      if (isInertFrameworkUrl(raw)) {
        continue;
      }
      if (isReservedFixtureUrl(raw)) {
        continue;
      }
      reportRemote(file, content, baseOffset + match.index, raw);
    }
  }

  function checkJsContent(file, content, js, baseOffset = 0, { inline = false } = {}) {
    if (inline) {
      // Raw scan of inline script text; the HTML document already ran the raw
      // scan, so only inspect resource/network reference contexts here.
    } else {
      checkRawRemoteScan(file, js, { allowFixtureData: true });
    }

    const networkPatterns = [
      /\bfetch\s*\(\s*["'`](https?:\/\/[^"'`]+)["'`]/g,
      /\bimport\s*\(\s*["'`](https?:\/\/[^"'`]+)["'`]/g,
      /\bimportScripts\s*\(\s*["'`](https?:\/\/[^"'`]+)["'`]/g,
      /\bnew\s+(?:WebSocket|EventSource|Worker|SharedWorker)\s*\(\s*["'`]((?:https?|wss?):\/\/[^"'`]+)["'`]/g,
      /\.open\s*\(\s*["'][A-Za-z]+["']\s*,\s*["'`](https?:\/\/[^"'`]+)["'`]/g,
      /\.sendBeacon\s*\(\s*["'`](https?:\/\/[^"'`]+)["'`]/g,
      /window\.open\s*\(\s*["'`](https?:\/\/[^"'`]+)["'`]/g,
      /document\.location(?:\.href)?\s*=\s*["'`](https?:\/\/[^"'`]+)["'`]/g,
      /location\.(?:replace|assign)\s*\(\s*["'`](https?:\/\/[^"'`]+)["'`]/g,
      /\b(?:src|href|srcSet|srcset|poster|action|formAction|data)\s*[:=]\s*["'`](https?:\/\/[^"'`]+)["'`]/g,
      /\bsetAttribute\s*\(\s*["'](?:src|href|srcset|poster|action|data)["']\s*,\s*["'`](https?:\/\/[^"'`]+)["'`]/g,
      /\b(?:backgroundImage|background)\s*[:=]\s*["'`][^"'`]*url\(\s*["']?(https?:\/\/[^"'`)\s]+)/g,
      /\burl\(\s*["']?(https?:\/\/[^"'`)\s]+)/g,
      /\bpublicPath\s*[:=]\s*["'`](https?:\/\/[^"'`]+)["'`]/g,
      /\bassetPrefix\s*[:=]\s*["'`](https?:\/\/[^"'`]+)["'`]/g,
      /\bnew\s+Request\s*\(\s*["'`](https?:\/\/[^"'`]+)["'`]/g,
      /\bnew\s+(?:Audio|Image)\s*\(\s*["'`](https?:\/\/[^"'`]+)["'`]/g,
      /\bXMLHttpRequest\b[\s\S]{0,200}?\.open\s*\(\s*["'][A-Z]+["']\s*,\s*["'`](https?:\/\/[^"'`]+)["'`]/g,
      /\b(?:import|export)\s+(?:[^"'`;]*?\s+from\s+)?["'`](https?:\/\/[^"'`]+)["'`]/g,
      /\brequire\s*\(\s*["'`](https?:\/\/[^"'`]+)["'`]\s*\)/g,
    ];

    for (const pattern of networkPatterns) {
      pattern.lastIndex = 0;
      let match;
      while ((match = pattern.exec(js)) !== null) {
        const url = match[1] ?? match[0];
        if (isInertFrameworkUrl(url) && /^https?:\/\/(?:nextjs\.org|react\.dev)\//.test(url)) {
          continue;
        }
        reportRemote(
          file,
          content,
          baseOffset + match.index,
          url,
          "remote network/resource target in script",
        );
      }
    }
  }

  function checkHtml(file, content) {
    const tagRe = /<([a-zA-Z][\w:-]*)((?:"[^"]*"|'[^']*'|[^>"'])*)>/g;
    const linkedJs = new Set();
    const linkedCss = new Set();
    let tagMatch;
    while ((tagMatch = tagRe.exec(content)) !== null) {
      const tagName = tagMatch[1].toLowerCase();
      const attrText = tagMatch[2] ?? "";
      const attrRe = /([^\s"'<>/=]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'=<>`]+)))?/g;
      const attrList = [];
      const attrs = new Map();
      let attrMatch;
      while ((attrMatch = attrRe.exec(attrText)) !== null) {
        const name = attrMatch[1].toLowerCase();
        const value = attrMatch[2] ?? attrMatch[3] ?? attrMatch[4] ?? "";
        attrList.push([name, value]);
        attrs.set(name, value);
      }
      const tagIndex = tagMatch.index;
      for (const [name, value] of attrList) {
        if (NAMESPACE_ATTRIBUTES.has(name)) {
          continue;
        }
        if (name.startsWith("data-")) {
          // Lazy-load style data attributes (data-src, data-srcset, etc.) can
          // still trigger remote requests once script reads them; report
          // remote or javascript values without requiring local placeholders
          // to exist on disk.
          const dataName = name.slice("data-".length);
          if (SRCSET_ATTRIBUTES.has(dataName)) {
            for (const candidate of value.split(",")) {
              const url = candidate.trim().split(/\s+/)[0];
              if (url) {
                checkUrlValue(file, content, tagIndex, url, { checkLocal: false });
              }
            }
            continue;
          }
          if (URL_ATTRIBUTES.has(dataName)) {
            checkUrlValue(file, content, tagIndex, value, { checkLocal: false });
            continue;
          }
        }
        if (name === "style") {
          checkCssFragment(file, content, value, tagIndex);
          continue;
        }
        if (SRCSET_ATTRIBUTES.has(name)) {
          for (const candidate of value.split(",")) {
            const url = candidate.trim().split(/\s+/)[0];
            if (url) {
              checkUrlValue(file, content, tagIndex, url, { checkLocal: true });
            }
          }
          continue;
        }
        if (URL_ATTRIBUTES.has(name)) {
          const checkLocal = !(tagName === "a" && name === "href");
          checkUrlValue(file, content, tagIndex, value, { checkLocal });
          if (tagName === "script" && name === "src") {
            const clean = value.trim();
            if (clean) {
              linkedJs.add(clean.split("?")[0].split("#")[0]);
            }
          }
          if (tagName === "link" && name === "href") {
            const rel = (attrs.get("rel") ?? "").toLowerCase();
            if (rel.split(/\s+/).includes("stylesheet")) {
              const clean = value.trim();
              if (clean) {
                linkedCss.add(clean.split("?")[0].split("#")[0]);
              }
            }
          }
          continue;
        }
        if (tagName === "meta" && name === "content") {
          const remote = value.match(/(?:https?:)?\/\/[^\s"']+/i);
          if (remote) {
            reportRemote(file, content, tagIndex, remote[0], "remote URL in meta content");
          }
        }
      }

      if (tagName === "style") {
        const closeIndex = content.indexOf("</style>", tagRe.lastIndex);
        if (closeIndex !== -1) {
          const css = content.slice(tagRe.lastIndex, closeIndex);
          checkCssFragment(file, content, css, tagRe.lastIndex);
          tagRe.lastIndex = closeIndex + "</style>".length;
        }
      }
      if (tagName === "script" && !attrs.has("src")) {
        const closeIndex = content.indexOf("</script>", tagRe.lastIndex);
        if (closeIndex !== -1) {
          const js = content.slice(tagRe.lastIndex, closeIndex);
          checkJsContent(file, content, js, tagRe.lastIndex, { inline: true });
          tagRe.lastIndex = closeIndex + "</script>".length;
        }
      }
    }

    if (path.resolve(file) === path.resolve(path.join(targetDir, "index.html"))) {
      if (linkedJs.size === 0 || linkedCss.size === 0) {
        errors.push(
          "out/index.html must link at least one local JS script and one local CSS stylesheet",
        );
      }
      for (const asset of [...linkedJs, ...linkedCss]) {
        checkLocalReference(file, content, 0, asset);
      }
    }
  }

  for (const file of files) {
    const extension = path.extname(file).toLowerCase();
    if (extension === ".html") {
      stats.htmlFiles += 1;
      const content = readFileSync(file, "utf8");
      checkRawRemoteScan(file, content, { allowFixtureData: true });
      checkHtml(file, content);
    } else if (extension === ".css") {
      stats.cssFiles += 1;
      const content = readFileSync(file, "utf8");
      checkCssFragment(file, content, content, 0);
    } else if (extension === ".js" || extension === ".mjs") {
      stats.jsFiles += 1;
      const content = readFileSync(file, "utf8");
      checkJsContent(file, content, content, 0, { inline: false });
    }
  }

  return { errors, stats };
}

function main() {
  const { errors, stats } = scanExport(outDir);
  if (errors.length > 0) {
    console.error(`check:export failed with ${errors.length} problem(s):`);
    for (const error of errors) {
      console.error(`  - ${error}`);
    }
    process.exitCode = 1;
    return;
  }
  console.log(
    `check:export passed: ${stats.htmlFiles} HTML, ${stats.cssFiles} CSS, ${stats.jsFiles} JS files; ` +
      `${stats.localReferences} local asset references verified; no remote references found.`,
  );
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main();
}
