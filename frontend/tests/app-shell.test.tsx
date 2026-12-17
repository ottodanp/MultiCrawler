import { readFileSync, readdirSync, statSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it } from "vitest";
import { AppShell } from "@/components/app-shell";
import { Providers } from "@/components/providers";
import {
  FIXTURE_XSS_NAME,
  fixtureSiteDocs,
  fixtureSiteXss,
} from "@/lib/ipc/fixtures";
import { MockApi } from "@/lib/ipc/mock-api";
import {
  parseHash,
  routeToHash,
  type Route,
} from "@/lib/routing/hash-route";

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
    } else if (/\.(ts|tsx)$/.test(entry)) {
      files.push(fullPath);
    }
  }
  return files;
}

describe("hash routing", () => {
  it("parses run tabs and every top-level route", () => {
    expect(parseHash("#/runs/abc/links")).toEqual({
      view: "run",
      runId: "abc",
      tab: "links",
    });
    expect(parseHash("#/runs/run-1")).toEqual({
      view: "run",
      runId: "run-1",
      tab: "overview",
    });
    expect(parseHash("#/runs/run-1/not-a-tab")).toEqual({
      view: "run",
      runId: "run-1",
      tab: "overview",
    });
    expect(parseHash("#/history")).toEqual({ view: "history" });
    expect(parseHash("#/sites")).toEqual({ view: "sites" });
    expect(parseHash("#/sites/new")).toEqual({ view: "site-new" });
    expect(parseHash("#/sites/site-42")).toEqual({
      view: "site",
      siteId: "site-42",
    });
    expect(parseHash("#/batches/batch-9")).toEqual({
      view: "batch",
      batchId: "batch-9",
    });
    expect(parseHash("#/patterns")).toEqual({ view: "patterns" });
    expect(parseHash("#/settings")).toEqual({ view: "settings" });
    expect(parseHash("#/")).toEqual({ view: "dashboard" });
    expect(parseHash("")).toEqual({ view: "dashboard" });
  });

  it("falls back to the Dashboard for unknown or malformed hashes", () => {
    expect(parseHash("#/unknown")).toEqual({ view: "dashboard" });
    expect(parseHash("#/sites/one/two")).toEqual({ view: "dashboard" });
    expect(parseHash("#/batches")).toEqual({ view: "dashboard" });
    expect(parseHash("#/runs/%E0%A4%A")).toEqual({ view: "dashboard" });
  });

  it("builds the hash for every route and round-trips it", () => {
    const routes: Route[] = [
      { view: "dashboard" },
      { view: "sites" },
      { view: "site-new" },
      { view: "site", siteId: "site 1" },
      { view: "batch", batchId: "batch-1" },
      { view: "run", runId: "run-1", tab: "findings" },
      { view: "history" },
      { view: "patterns" },
      { view: "settings" },
    ];
    expect(routes.map(routeToHash)).toEqual([
      "#/",
      "#/sites",
      "#/sites/new",
      "#/sites/site%201",
      "#/batches/batch-1",
      "#/runs/run-1/findings",
      "#/history",
      "#/patterns",
      "#/settings",
    ]);
    for (const route of routes) {
      expect(parseHash(routeToHash(route))).toEqual(route);
    }
  });
});

describe("AppShell", () => {
  beforeEach(() => {
    window.history.replaceState(null, "", "/");
  });

  it("renders the navigation rail, Once UI components, and ops theme attributes", async () => {
    const api = new MockApi();
    const { container } = render(
      <Providers api={api}>
        <AppShell />
      </Providers>,
    );

    expect(
      await screen.findByRole("heading", { level: 1, name: "Dashboard" }),
    ).toBeTruthy();

    for (const label of ["Dashboard", "Sites", "Pattern Sets", "History", "Settings"]) {
      expect(screen.getByRole("button", { name: label })).toBeTruthy();
    }
    expect(screen.getByRole("main")).toBeTruthy();
    expect(screen.getByText("Local only")).toBeTruthy();
    expect(screen.getByText("Verification: 0 pending")).toBeTruthy();
    expect(container.textContent).toContain("MultiCrawler");

    await waitFor(() => {
      expect(document.documentElement.getAttribute("data-theme")).toBe("dark");
      expect(document.documentElement.getAttribute("data-density")).toBe("compact");
      expect(document.documentElement.getAttribute("data-solid")).toBe("color");
      expect(document.documentElement.getAttribute("data-brand")).toBe("cyan");
      expect(document.documentElement.getAttribute("data-neutral")).toBe("slate");
    });
  });

  it("updates the hash and view on navigation and responds to hash changes", async () => {
    const api = new MockApi();
    render(
      <Providers api={api}>
        <AppShell />
      </Providers>,
    );

    fireEvent.click(screen.getByRole("button", { name: "Sites" }));
    expect(window.location.hash).toBe("#/sites");
    expect(
      await screen.findByRole("heading", { level: 1, name: "Sites" }),
    ).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "History" }));
    expect(window.location.hash).toBe("#/history");
    expect(
      await screen.findByRole("heading", { level: 1, name: "History" }),
    ).toBeTruthy();

    act(() => {
      window.location.hash = "#/runs/run-abc/links";
      window.dispatchEvent(new HashChangeEvent("hashchange"));
    });
    expect(
      await screen.findByRole("heading", { level: 1, name: "Run details" }),
    ).toBeTruthy();
    expect(screen.getByText("Run ID: run-abc")).toBeTruthy();
    expect(screen.getByText("links")).toBeTruthy();
  });

  it("reopens the view named in the initial hash after mount", async () => {
    window.history.replaceState(null, "", "#/runs/run-initial/log");
    const api = new MockApi();
    render(
      <Providers api={api}>
        <AppShell />
      </Providers>,
    );

    expect(
      await screen.findByRole("heading", { level: 1, name: "Run details" }),
    ).toBeTruthy();
    expect(screen.getByText("Run ID: run-initial")).toBeTruthy();
    expect(screen.getByText("log")).toBeTruthy();
  });

  it("falls back to the Dashboard for an unknown hash", async () => {
    window.history.replaceState(null, "", "#/not-a-view");
    const api = new MockApi();
    render(
      <Providers api={api}>
        <AppShell />
      </Providers>,
    );

    expect(
      await screen.findByRole("heading", { level: 1, name: "Dashboard" }),
    ).toBeTruthy();
    await waitFor(() => {
      expect(window.location.hash).toBe("#/");
    });
  });

  it("renders XSS fixture strings as literal text instead of markup", async () => {
    const api = new MockApi();
    const { container } = render(
      <Providers api={api}>
        <AppShell />
      </Providers>,
    );

    fireEvent.click(screen.getByRole("button", { name: "Sites" }));
    const literal = await screen.findByText(FIXTURE_XSS_NAME);
    expect(literal.textContent).toBe(FIXTURE_XSS_NAME);
    expect(await screen.findByText(fixtureSiteDocs.name)).toBeTruthy();

    expect(container.querySelector("img")).toBeNull();
    expect(container.querySelector("script")).toBeNull();
    expect(container.querySelector("[onerror]")).toBeNull();
    const globalWindow = window as unknown as Record<string, unknown>;
    expect(globalWindow.__multicrawler_xss).toBeUndefined();
    expect(fixtureSiteXss.name).toBe(FIXTURE_XSS_NAME);
  });

  it("keeps Tauri API imports inside tauri-api.ts and avoids HTML injection sinks", () => {
    const files = listSourceFiles(srcRoot);
    const tauriImporters = files
      .filter((file) => readFileSync(file, "utf8").includes("@tauri-apps/api"))
      .map((file) => path.relative(srcRoot, file).replace(/\\/g, "/"));
    expect(tauriImporters).toEqual(["lib/ipc/tauri-api.ts"]);

    const dangerousSinks = files
      .filter((file) =>
        /dangerouslySetInnerHTML|\binnerHTML\b|\beval\s*\(/.test(
          readFileSync(file, "utf8"),
        ),
      )
      .map((file) => path.relative(srcRoot, file).replace(/\\/g, "/"));
    expect(dangerousSinks).toEqual([]);
  });
});
