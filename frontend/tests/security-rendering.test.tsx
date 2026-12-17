import { readFileSync, readdirSync, statSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { AppShell } from "@/components/app-shell";
import { Providers } from "@/components/providers";
import { FindingsTab } from "@/features/runs/FindingsTab";
import { FilesTab } from "@/features/runs/FilesTab";
import { LinksTab } from "@/features/runs/LinksTab";
import { LogPanel } from "@/features/logs/LogPanel";
import { SettingsView } from "@/features/settings/SettingsView";
import {
  FIXTURE_XSS_NAME,
  fixtureRunConfigSnapshot,
  fixtureRunIds,
  fixtureSiteDocs,
} from "@/lib/ipc/fixtures";
import { MockApi } from "@/lib/ipc/mock-api";
import type {
  FileListing,
  LinkRow,
  MatchPage,
  MatchRow,
  SiteSummary,
} from "@/lib/ipc/types";

const IMG_XSS = '<img src=x onerror="window.__mc_xss_img=1">';
const SCRIPT_XSS = "<script>window.__mc_xss_script=1</script>";
const JS_URL_XSS =
  '<a href="javascript:window.__mc_xss_js=1">canary link</a>';
const CANARY_SECRET =
  "Cookie: session=mc_canary_secret_7f3a9c; __Host-canary=do_not_leak_4b2e";
const ADVERSARIAL_PAYLOAD = `${IMG_XSS} ${SCRIPT_XSS} ${JS_URL_XSS} ${CANARY_SECRET}`;

const srcRoot = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  "../src",
);

function listSourceFiles(directory: string): string[] {
  const files: string[] = [];
  for (const entry of readdirSync(directory)) {
    const fullPath = path.join(directory, entry);
    if (statSync(fullPath).isDirectory()) {
      files.push(...listSourceFiles(fullPath));
    } else if (/\.(ts|tsx|js|mjs|css)$/.test(entry)) {
      files.push(fullPath);
    }
  }
  return files.sort();
}

function expectInert(container: HTMLElement, payload: string) {
  expect(container.textContent).toContain(payload);
  expect(container.querySelector("img")).toBeNull();
  expect(container.querySelector("script")).toBeNull();
  expect(container.querySelector("[onerror]")).toBeNull();
  expect(container.querySelector('a[href^="javascript:"]')).toBeNull();
  expect(container.querySelector("iframe")).toBeNull();
  const globalWindow = window as unknown as Record<string, unknown>;
  expect(globalWindow.__mc_xss_img).toBeUndefined();
  expect(globalWindow.__mc_xss_script).toBeUndefined();
  expect(globalWindow.__mc_xss_js).toBeUndefined();
  // Any anchors that exist must only be internal hash routes, never
  // crawl-derived URLs or javascript: targets.
  for (const anchor of Array.from(container.querySelectorAll("a"))) {
    const href = anchor.getAttribute("href") ?? "";
    expect(href.startsWith("#/")).toBe(true);
  }
}

describe("security rendering regressions", () => {
  beforeEach(() => {
    window.history.replaceState(null, "", "/");
    const globalWindow = window as unknown as Record<string, unknown>;
    delete globalWindow.__mc_xss_img;
    delete globalWindow.__mc_xss_script;
    delete globalWindow.__mc_xss_js;
  });

  it("renders adversarial site names, root URLs, and links as literal text with non-clickable URLs", async () => {
    const api = new MockApi();
    const adversarialSite: SiteSummary = {
      ...fixtureSiteDocs,
      site_id: "site-adversarial-0001",
      name: ADVERSARIAL_PAYLOAD,
      root_url: `https://docs.example.test/${ADVERSARIAL_PAYLOAD}`,
    };
    vi.spyOn(api, "listSites").mockResolvedValue([adversarialSite]);

    window.history.replaceState(null, "", "#/sites");
    const { container } = render(
      <Providers api={api}>
        <AppShell />
      </Providers>,
    );

    const siteName = await screen.findByText(adversarialSite.name);
    expect(siteName.textContent).toBe(adversarialSite.name);
    expect(container.textContent).toContain(adversarialSite.root_url);
    expectInert(container, adversarialSite.root_url);

    const maliciousLink: LinkRow = {
      source_url: `https://docs.example.test/${IMG_XSS}`,
      target_url: `https://external.example.test/${SCRIPT_XSS}`,
      anchor_text: `${JS_URL_XSS} ${CANARY_SECRET}`,
      kind: "link",
      source_host: "docs.example.test",
      target_host: "external.example.test",
      source_depth: 1,
      exclusion_reason: null,
    };
    vi.spyOn(api, "listRunLinks").mockResolvedValue({
      items: [maliciousLink],
      next_cursor: null,
    });

    const links = render(
      <Providers api={api}>
        <LinksTab runId={fixtureRunIds.primary} />
      </Providers>,
    );
    const anchorCell = await links.findByText(maliciousLink.anchor_text);
    expect(anchorCell.textContent).toBe(maliciousLink.anchor_text);
    expect(links.container.textContent).toContain(maliciousLink.source_url);
    expect(links.container.textContent).toContain(maliciousLink.target_url);
    expectInert(links.container, maliciousLink.anchor_text);
    expect(links.container.querySelectorAll("a")).toHaveLength(0);
  });

  it("renders adversarial findings, log lines, and file names as literal text with a canary secret", async () => {
    const api = new MockApi();
    const maliciousMatch: MatchRow = {
      pattern_set: ADVERSARIAL_PAYLOAD,
      pattern: IMG_XSS,
      kind: "regex",
      url: `https://docs.example.test/${JS_URL_XSS}`,
      host: `docs.example.test${CANARY_SECRET}`,
      match: SCRIPT_XSS,
      context: `context ${CANARY_SECRET} ${IMG_XSS}`,
    };
    const maliciousPage: MatchPage = {
      items: [maliciousMatch],
      next_cursor: null,
      coverage: {
        pages_scanned: 1,
        pages_partial: 0,
        non_text_skipped: 0,
        scan_failed: 0,
        matches_truncated: 0,
      },
    };
    vi.spyOn(api, "getRunConfig").mockResolvedValue(fixtureRunConfigSnapshot);
    vi.spyOn(api, "listRunMatches").mockResolvedValue(maliciousPage);

    const findings = render(
      <Providers api={api}>
        <FindingsTab runId={fixtureRunIds.primary} />
      </Providers>,
    );
    const table = await findings.findByRole("table", { name: "Findings" });
    expect(table.textContent).toContain(maliciousMatch.match);
    expect(table.textContent).toContain(maliciousMatch.context);
    expect(table.textContent).toContain(CANARY_SECRET);
    expectInert(findings.container, CANARY_SECRET);
    expect(within(table).queryByRole("link")).toBeNull();

    const logPayload = `Failed request ${IMG_XSS} ${SCRIPT_XSS} ${JS_URL_XSS} ${CANARY_SECRET}`;
    const logs = render(
      <Providers api={api}>
        <LogPanel
          entries={[
            {
              seq: 1,
              at: "2026-01-15T12:00:00.000Z",
              level: "error",
              message: logPayload,
            },
          ]}
        />
      </Providers>,
    );
    const log = await logs.findByRole("log", { name: "Run log" });
    expect(log.textContent).toContain(logPayload);
    expectInert(logs.container, logPayload);

    const maliciousListing: FileListing = {
      directory: "saved",
      entries: [
        {
          name: `${IMG_XSS}${SCRIPT_XSS}${CANARY_SECRET}.html`,
          kind: "file",
          size_bytes: 42,
          excluded: false,
        },
        {
          name: `${JS_URL_XSS}-assets`,
          kind: "directory",
          size_bytes: null,
          excluded: false,
        },
      ],
      total_files: 1,
      total_bytes: 42,
      missing: false,
    };
    vi.spyOn(api, "listRunFiles").mockResolvedValue(maliciousListing);
    const files = render(
      <Providers api={api}>
        <FilesTab runId={fixtureRunIds.primary} />
      </Providers>,
    );
    const filesTable = await files.findByRole("table", {
      name: "Files in run folder",
    });
    expect(filesTable.textContent).toContain(maliciousListing.entries[0].name);
    expect(filesTable.textContent).toContain(maliciousListing.entries[1].name);
    expectInert(files.container, maliciousListing.entries[0].name);
    expect(within(filesTable).queryByRole("link")).toBeNull();
  });

  it("renders adversarial backend error messages literally without markup execution", async () => {
    const api = new MockApi();
    const errorMessage = `Backend failed: ${ADVERSARIAL_PAYLOAD}`;
    vi.spyOn(api, "getAppSettings").mockRejectedValue({
      code: "storage_error",
      message: errorMessage,
      field: null,
    });
    const { container } = render(
      <Providers api={api}>
        <SettingsView />
      </Providers>,
    );
    await waitFor(() => {
      expect(container.textContent).toContain(errorMessage);
    });
    expectInert(container, errorMessage);
  });

  it("keeps existing XSS fixtures literal in the app shell", async () => {
    const api = new MockApi();
    const { container } = render(
      <Providers api={api}>
        <AppShell />
      </Providers>,
    );
    await screen.findByRole("heading", { level: 1, name: "Dashboard" });
    fireEvent.click(screen.getByRole("button", { name: "Sites" }));
    expect(await screen.findByText(FIXTURE_XSS_NAME)).toBeTruthy();
    expect(container.querySelector("img")).toBeNull();
    expect(container.querySelector("script")).toBeNull();
    expect(container.querySelector("[onerror]")).toBeNull();
    const globalWindow = window as unknown as Record<string, unknown>;
    expect(globalWindow.__multicrawler_xss).toBeUndefined();
  });

  it("contains no HTML injection sinks, dynamic code execution, network APIs, or navigation escapes in src", () => {
    const files = listSourceFiles(srcRoot);
    expect(files.length).toBeGreaterThan(20);

    const forbiddenSinks: Array<{ label: string; pattern: RegExp }> = [
      { label: "dangerouslySetInnerHTML", pattern: /dangerouslySetInnerHTML/ },
      { label: "innerHTML", pattern: /\binnerHTML\b/ },
      { label: "outerHTML", pattern: /\bouterHTML\b/ },
      { label: "eval", pattern: /\beval\s*\(/ },
      { label: "new Function", pattern: /\bnew\s+Function\s*\(/ },
      { label: "window.open", pattern: /\bwindow\.open\s*\(/ },
      { label: "document.write", pattern: /\bdocument\.write\s*\(/ },
      { label: "srcdoc", pattern: /\bsrcdoc\b/ },
      { label: "fetch", pattern: /\bfetch\s*\(/ },
      { label: "XMLHttpRequest", pattern: /\bXMLHttpRequest\b/ },
      { label: "WebSocket", pattern: /\bnew\s+WebSocket\b/ },
      { label: "EventSource", pattern: /\bnew\s+EventSource\b/ },
      { label: "sendBeacon", pattern: /\bsendBeacon\b/ },
      { label: "importScripts", pattern: /\bimportScripts\b/ },
    ];

    const violations: string[] = [];
    for (const file of files) {
      const content = readFileSync(file, "utf8");
      const relative = path.relative(srcRoot, file).replace(/\\/g, "/");
      for (const { label, pattern } of forbiddenSinks) {
        if (pattern.test(content)) {
          violations.push(`${relative}: ${label}`);
        }
      }
    }
    expect(violations).toEqual([]);
  });

  it("contains no remote asset URLs or remote resource/font references in src", () => {
    const files = listSourceFiles(srcRoot);
    const violations: string[] = [];
    const remoteAssetPatterns: Array<{ label: string; pattern: RegExp }> = [
      {
        label: "remote script/img/link src",
        pattern:
          /<(?:script|img|iframe|audio|video|source|embed|link)\b[^>]*\b(?:src|href)\s*=\s*["'](?:https?:)?\/\//i,
      },
      {
        label: "remote JSX asset prop",
        pattern:
          /\b(?:src|poster)\s*=\s*["'`](?:https?:)?\/\/[^"'`]+["'`]/i,
      },
      {
        label: "remote CSS url()",
        pattern: /url\(\s*["']?(?:https?:)?\/\//i,
      },
      {
        label: "remote CSS @import",
        pattern: /@import\s+(?:url\()?\s*["']?(?:https?:)?\/\//i,
      },
      {
        label: "remote dynamic import/require",
        pattern:
          /\b(?:import|require)\s*(?:\(\s*|\s+from\s+)["'`](?:https?:)?\/\//i,
      },
      {
        label: "remote font host",
        pattern:
          /fonts\.googleapis\.com|fonts\.gstatic\.com|use\.typekit\.net|fonts\.bunny\.net|cdn\.jsdelivr\.net|unpkg\.com|cdnjs\.cloudflare\.com/i,
      },
      { label: "next/font/google", pattern: /next\/font\/google/ },
      {
        label: "javascript URL literal in source",
        pattern: /["'`]javascript:/i,
      },
    ];

    for (const file of files) {
      const content = readFileSync(file, "utf8");
      const relative = path.relative(srcRoot, file).replace(/\\/g, "/");
      for (const { label, pattern } of remoteAssetPatterns) {
        if (pattern.test(content)) {
          violations.push(`${relative}: ${label}`);
        }
      }
    }
    expect(violations).toEqual([]);
  });

  it("imports Tauri APIs only in lib/ipc/tauri-api.ts", () => {
    const files = listSourceFiles(srcRoot);
    const tauriImporters = files
      .filter((file) => readFileSync(file, "utf8").includes("@tauri-apps/"))
      .map((file) => path.relative(srcRoot, file).replace(/\\/g, "/"));
    expect(tauriImporters).toEqual(["lib/ipc/tauri-api.ts"]);

    const pluginImporters = files.filter((file) =>
      /@tauri-apps\/plugin-/.test(readFileSync(file, "utf8")),
    );
    expect(pluginImporters).toEqual([]);
  });
});
