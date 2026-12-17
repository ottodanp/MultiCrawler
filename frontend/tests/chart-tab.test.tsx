import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { AppShell } from "@/components/app-shell";
import { Providers } from "@/components/providers";
import { ChartTab } from "@/features/runs/ChartTab";
import {
  fixtureLinkPage,
  fixtureLinkRow,
  fixtureRunIds,
} from "@/lib/ipc/fixtures";
import { MockApi } from "@/lib/ipc/mock-api";
import type { LinkPage, LinkQuery, LinkRow } from "@/lib/ipc/types";
import { parseHash, routeToHash } from "@/lib/routing/hash-route";

function row(overrides: Partial<LinkRow>): LinkRow {
  return { ...fixtureLinkRow, ...overrides };
}

const pageA = row({
  target_url: "https://docs.example.test/page-a",
  anchor_text: "Page A",
});
const pageB = row({
  source_url: "https://docs.example.test/page-a",
  target_url: "https://docs.example.test/page-b",
  anchor_text: "Page B",
  source_depth: 2,
});
const pageC = row({
  source_url: "https://docs.example.test/page-b",
  target_url: "https://docs.example.test/page-c",
  anchor_text: "Page C",
  source_depth: 3,
});
const blogRow = row({
  target_url: "https://blog.example.test/news",
  target_host: "blog.example.test",
  anchor_text: "Blog",
});
const blogBackRow = row({
  source_url: "https://blog.example.test/news",
  target_url: "https://docs.example.test/guide",
  source_host: "blog.example.test",
  target_host: "docs.example.test",
  anchor_text: "Back to guide",
  source_depth: 2,
});
const externalRow = row({
  target_url: "https://external.example.test/docs",
  target_host: "external.example.test",
  anchor_text: "External docs",
});
const externalRowTwo = row({
  target_url: "https://external.example.test/changelog",
  target_host: "external.example.test",
  anchor_text: "External changelog",
});

type MockFn = ReturnType<typeof vi.fn>;
type MockCanvasContext = Record<string, MockFn>;
let canvasContext: MockCanvasContext;

function createMockContext(): MockCanvasContext {
  const methods = [
    "setTransform",
    "clearRect",
    "beginPath",
    "moveTo",
    "lineTo",
    "stroke",
    "fill",
    "arc",
    "fillText",
    "closePath",
    "save",
    "restore",
  ];
  const context: MockCanvasContext = {};
  for (const method of methods) {
    context[method] = vi.fn();
  }
  return context;
}

function installCanvasMock() {
  canvasContext = createMockContext();
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockImplementation(
    (() => canvasContext) as unknown as HTMLCanvasElement["getContext"],
  );
}

const originalGetBoundingClientRect =
  HTMLElement.prototype.getBoundingClientRect;

function installChartLayoutMock() {
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(
    function (this: HTMLElement) {
      if (this.classList?.contains("mc-chart-canvas-wrap")) {
        return {
          x: 0,
          y: 0,
          width: 800,
          height: 600,
          top: 0,
          left: 0,
          right: 800,
          bottom: 600,
          toJSON: () => ({}),
        } as DOMRect;
      }
      return originalGetBoundingClientRect.call(this);
    },
  );
}

function uniqueDrawnArcs(): string[] {
  const calls = canvasContext.arc.mock.calls as unknown as Array<
    [number, number, number]
  >;
  return [
    ...new Set(
      calls.map(
        ([x, y, radius]) =>
          `${x.toFixed(3)},${y.toFixed(3)},${radius.toFixed(3)}`,
      ),
    ),
  ].sort();
}

function installReducedMotionMatchMedia() {
  vi.spyOn(window, "matchMedia").mockImplementation((query: string) => ({
    matches: query.includes("prefers-reduced-motion"),
    media: query,
    onchange: null,
    addListener: vi.fn(),
    removeListener: vi.fn(),
    addEventListener: vi.fn(),
    removeEventListener: vi.fn(),
    dispatchEvent: vi.fn(),
  }) as unknown as MediaQueryList);
}

function renderChart(api: MockApi) {
  return render(
    <Providers api={api}>
      <ChartTab runId={fixtureRunIds.primary} />
    </Providers>,
  );
}

function summaryText(text: string): HTMLElement {
  const summary = screen.getByRole("group", { name: "Chart summary" });
  return within(summary).getByText(text);
}

describe("ChartTab", () => {
  beforeEach(() => {
    window.history.replaceState(null, "", "/");
    installCanvasMock();
    installChartLayoutMock();
    installReducedMotionMatchMedia();
    const globalWindow = window as unknown as Record<string, unknown>;
    delete globalWindow.__chart_xss;
  });

  it("adds the Chart tab to hash routing and Run Details navigation", async () => {
    expect(parseHash("#/runs/abc/chart")).toEqual({
      view: "run",
      runId: "abc",
      tab: "chart",
    });
    expect(routeToHash({ view: "run", runId: "abc", tab: "chart" })).toBe(
      "#/runs/abc/chart",
    );
    expect(parseHash("#/runs/abc/not-a-tab")).toEqual({
      view: "run",
      runId: "abc",
      tab: "overview",
    });

    const api = new MockApi();
    const listSpy = vi.spyOn(api, "listRunLinks");
    window.history.replaceState(
      null,
      "",
      `#/runs/${fixtureRunIds.primary}/links`,
    );
    render(
      <Providers api={api}>
        <AppShell />
      </Providers>,
    );

    const tablist = await screen.findByRole("tablist", {
      name: "Run sections",
    });
    const chartTab = within(tablist).getByRole("tab", { name: "Chart" });
    expect(chartTab.getAttribute("aria-selected")).toBe("false");
    fireEvent.click(chartTab);
    await waitFor(() => {
      expect(window.location.hash).toBe(
        `#/runs/${fixtureRunIds.primary}/chart`,
      );
    });
    expect(
      (await screen.findByRole("tab", { name: "Chart" })).getAttribute(
        "aria-selected",
      ),
    ).toBe("true");
    expect(await screen.findByText("Link chart")).toBeTruthy();
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledWith(fixtureRunIds.primary, {
        classification: "internal",
        limit: 1000,
      });
    });
  });

  it("follows internal link cursors, derives the root node, and shows node/edge counts", async () => {
    const api = new MockApi();
    const listSpy = vi
      .spyOn(api, "listRunLinks")
      .mockImplementation(async (_runId: string, query: LinkQuery): Promise<LinkPage> => {
        if (query.classification !== "internal") {
          return { items: [], next_cursor: null };
        }
        if (query.cursor === "cursor-2") {
          return { items: [pageC], next_cursor: null };
        }
        if (query.cursor === undefined) {
          return { items: [pageA, pageB], next_cursor: "cursor-2" };
        }
        throw new Error(`Unexpected cursor ${query.cursor}`);
      });
    renderChart(api);

    const pagesTable = await screen.findByRole("table", {
      name: "Chart pages",
    });
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledWith(fixtureRunIds.primary, {
        classification: "internal",
        limit: 1000,
      });
      expect(listSpy).toHaveBeenCalledWith(fixtureRunIds.primary, {
        classification: "internal",
        cursor: "cursor-2",
        limit: 1000,
      });
    });
    expect(listSpy).toHaveBeenCalledTimes(2);
    expect(
      listSpy.mock.calls.every(([, query]) => query.limit === 1000),
    ).toBe(true);

    await waitFor(() => {
      expect(summaryText("5 pages")).toBeTruthy();
    });
    expect(summaryText("3 edges")).toBeTruthy();
    expect(summaryText("3 link rows")).toBeTruthy();
    expect(summaryText("1 host")).toBeTruthy();

    const rootRow = (
      await within(pagesTable).findByText("https://docs.example.test/")
    ).closest("tr");
    expect(rootRow).not.toBeNull();
    expect(within(rootRow!).getByText("Root")).toBeTruthy();
    expect(within(pagesTable).getByText(pageC.target_url)).toBeTruthy();

    const linksTable = screen.getByRole("table", { name: "Chart links" });
    expect(within(linksTable).getByText("Page A")).toBeTruthy();
    expect(within(linksTable).getByText("Page B")).toBeTruthy();
    expect(within(linksTable).getByText("Page C")).toBeTruthy();
  });

  it("shows loading, empty, and terminal empty states", async () => {
    const api = new MockApi();
    let resolveLinks!: (page: LinkPage) => void;
    const deferred = new Promise<LinkPage>((resolve) => {
      resolveLinks = resolve;
    });
    const listSpy = vi.spyOn(api, "listRunLinks").mockReturnValueOnce(deferred);
    renderChart(api);

    expect(screen.getByText("Loading chart…")).toBeTruthy();
    await act(async () => {
      resolveLinks({ items: [], next_cursor: null });
    });
    expect(
      await screen.findByRole("heading", {
        level: 3,
        name: "No links to chart yet",
      }),
    ).toBeTruthy();
    expect(
      screen.getByText(/No links have been recorded for this run yet/),
    ).toBeTruthy();
    expect(screen.queryByRole("table", { name: "Chart pages" })).toBeNull();
    expect(listSpy).toHaveBeenCalledTimes(1);

    await act(async () => {
      api.emit({
        type: "run_state_changed",
        run_id: fixtureRunIds.primary,
        seq: 100,
        state: "completed",
        at: "2026-01-15T12:30:00.000Z",
        pause_reason: null,
        error_summary: null,
      });
    });
    expect(
      await screen.findByText(/finished without recorded links/),
    ).toBeTruthy();
  });

  it("loads the root URL from getRun/getRunConfig when the run list omits the run", async () => {
    const api = new MockApi();
    vi.spyOn(api, "listRuns").mockResolvedValue({ items: [], next_cursor: null });
    const getRunSpy = vi.spyOn(api, "getRun");
    const getConfigSpy = vi.spyOn(api, "getRunConfig");
    window.history.replaceState(
      null,
      "",
      `#/runs/${fixtureRunIds.primary}/chart`,
    );
    render(
      <Providers api={api}>
        <AppShell />
      </Providers>,
    );

    await waitFor(() => {
      const pagesTable = screen.getByRole("table", { name: "Chart pages" });
      expect(
        within(pagesTable).getByText("https://docs.example.test/"),
      ).toBeTruthy();
    });
    expect(getRunSpy).toHaveBeenCalledWith(fixtureRunIds.primary);
    expect(getConfigSpy).toHaveBeenCalledWith(fixtureRunIds.primary);
  });

  it("shows an error with Retry and recovers after a failed internal link fetch", async () => {
    const api = new MockApi();
    const listSpy = vi
      .spyOn(api, "listRunLinks")
      .mockRejectedValueOnce({
        code: "transient_error",
        message: "link page failed",
        field: null,
      })
      .mockResolvedValueOnce(structuredClone(fixtureLinkPage));
    renderChart(api);

    expect(await screen.findByText("Could not load chart links")).toBeTruthy();
    expect(screen.getByText("link page failed")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));

    expect(
      await screen.findByRole("table", { name: "Chart pages" }),
    ).toBeTruthy();
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledTimes(2);
    });
    expect(screen.queryByText("Could not load chart links")).toBeNull();
  });

  it("stops on a repeated pagination cursor and reports an error instead of looping", async () => {
    const api = new MockApi();
    const listSpy = vi.spyOn(api, "listRunLinks").mockResolvedValue({
      items: [pageA],
      next_cursor: "stuck-cursor",
    });
    renderChart(api);

    expect(await screen.findByText("Could not load chart links")).toBeTruthy();
    expect(
      screen.getByText(/repeated cursor/),
    ).toBeTruthy();
    expect(listSpy).toHaveBeenCalledTimes(2);
    expect(
      listSpy.mock.calls.every(([, query]) => query.limit === 1000),
    ).toBe(true);
  });

  it("loads more than 500 pages with limit 1000 and the repeated-cursor guard intact", async () => {
    const api = new MockApi();
    const listSpy = vi
      .spyOn(api, "listRunLinks")
      .mockImplementation(
        async (_runId: string, query: LinkQuery): Promise<LinkPage> => {
          if (query.classification !== "internal") {
            return { items: [], next_cursor: null };
          }
          if (query.cursor === undefined) {
            return { items: [], next_cursor: "cursor-1" };
          }
          if (query.cursor === "cursor-500") {
            return { items: [pageA], next_cursor: null };
          }
          const pageNumber = Number.parseInt(query.cursor.slice("cursor-".length), 10);
          if (Number.isFinite(pageNumber) && pageNumber >= 1 && pageNumber < 500) {
            return {
              items: [],
              next_cursor: `cursor-${pageNumber + 1}`,
            };
          }
          throw new Error(`Unexpected cursor ${query.cursor}`);
        },
      );
    renderChart(api);

    const pagesTable = await screen.findByRole("table", {
      name: "Chart pages",
    });
    expect(
      await within(screen.getByRole("table", { name: "Chart links" })).findByText(
        "Page A",
      ),
    ).toBeTruthy();
    expect(listSpy).toHaveBeenCalledTimes(501);
    expect(
      listSpy.mock.calls.every(([, query]) => query.limit === 1000),
    ).toBe(true);
    expect(listSpy).toHaveBeenLastCalledWith(fixtureRunIds.primary, {
      classification: "internal",
      cursor: "cursor-500",
      limit: 1000,
    });
    expect(screen.queryByText("Could not load chart links")).toBeNull();
    await waitFor(() => {
      expect(summaryText("3 pages")).toBeTruthy();
    });
    expect(summaryText("1 edge")).toBeTruthy();
    expect(
      within(pagesTable).getByText(pageA.target_url),
    ).toBeTruthy();
  });

  it("groups hosts in the legend and toggles host visibility for nodes and links", async () => {
    const api = new MockApi();
    vi.spyOn(api, "listRunLinks").mockResolvedValue({
      items: [row({}), blogRow, blogBackRow],
      next_cursor: null,
    });
    renderChart(api);

    await screen.findByRole("table", { name: "Chart pages" });
    await waitFor(() => {
      expect(summaryText("4 pages")).toBeTruthy();
    });
    expect(summaryText("3 edges")).toBeTruthy();
    expect(summaryText("2 hosts")).toBeTruthy();

    const hostGroup = screen.getByRole("group", { name: "Host filters" });
    const docsButton = within(hostGroup).getByRole("button", {
      name: /docs\.example\.test/,
    });
    const blogButton = within(hostGroup).getByRole("button", {
      name: /blog\.example\.test/,
    });
    expect(docsButton.textContent).toContain("· root");
    expect(blogButton.getAttribute("aria-pressed")).toBe("true");

    fireEvent.click(blogButton);
    await waitFor(() => {
      expect(blogButton.getAttribute("aria-pressed")).toBe("false");
    });
    await waitFor(() => {
      expect(
        within(screen.getByRole("table", { name: "Chart pages" }))
          .queryByText("https://blog.example.test/news"),
      ).toBeNull();
    });
    expect(summaryText("3 pages")).toBeTruthy();
    expect(summaryText("1 edge")).toBeTruthy();
    expect(summaryText("1 host")).toBeTruthy();
    expect(
      screen.getByRole("img", { name: /Page link graph with 3 pages and 1 link/ }),
    ).toBeTruthy();

    fireEvent.click(
      screen.getByRole("button", { name: "Show all hosts" }),
    );
    await waitFor(() => {
      expect(
        within(screen.getByRole("table", { name: "Chart pages" }))
          .getByText("https://blog.example.test/news"),
      ).toBeTruthy();
    });
  });

  it("searches by anchor text, selects a node, shows details/outbound links, and highlights edge endpoints", async () => {
    const api = new MockApi();
    const detailRow = row({
      target_url: "https://docs.example.test/reference",
      anchor_text: "API Reference",
      source_depth: 2,
    });
    const redirectRow = row({
      target_url: "https://blog.example.test/news",
      target_host: "blog.example.test",
      anchor_text: "Release Notes",
      kind: "redirect",
      source_depth: 2,
    });
    vi.spyOn(api, "listRunLinks").mockResolvedValue({
      items: [detailRow, redirectRow],
      next_cursor: null,
    });
    renderChart(api);

    await screen.findByRole("table", { name: "Chart pages" });
    const search = screen.getByLabelText("Search pages and links");
    fireEvent.change(search, { target: { value: "API Reference" } });
    expect(
      await screen.findByText(
        '2 pages match "API Reference". Press Enter to focus the first match.',
      ),
    ).toBeTruthy();
    // Search filters the accessible list to matching pages only.
    expect(
      within(screen.getByRole("table", { name: "Chart pages" })).queryByText(
        "https://docs.example.test/",
      ),
    ).toBeNull();

    fireEvent.keyDown(search, { key: "Enter" });
    const details = screen.getByRole("complementary", {
      name: "Chart details",
    });
    expect(await within(details).findByText("Page details")).toBeTruthy();
    expect(within(details).getByText("https://docs.example.test/guide")).toBeTruthy();
    const statsText = details.textContent ?? "";
    expect(statsText).toContain("Host");
    expect(statsText).toContain("docs.example.test");
    expect(statsText).toContain("Depth");
    expect(statsText).toContain("Degree");
    expect(statsText).toContain("Inbound");
    expect(statsText).toContain("Outbound");
    expect(within(details).getByText("Outbound links (2)")).toBeTruthy();
    const outboundButtons = within(details).getAllByRole("button", {
      name: /Anchor:/,
    });
    expect(outboundButtons).toHaveLength(2);
    expect(outboundButtons[0].textContent).toContain("Anchor: API Reference · Kind: link");
    expect(outboundButtons[1].textContent).toContain(
      "Anchor: Release Notes · Kind: redirect",
    );

    fireEvent.click(outboundButtons[0]);
    expect(await within(details).findByText("Link details")).toBeTruthy();
    expect(within(details).getByText("Recorded links")).toBeTruthy();
    expect(
      within(details).getByRole("button", { name: "Inspect source page" }),
    ).toBeTruthy();
    expect(
      within(details).getByRole("button", { name: "Inspect target page" }),
    ).toBeTruthy();

    // Clearing search restores the full list; the link highlight button reflects selection.
    fireEvent.change(search, { target: { value: "" } });
    const linksTable = await screen.findByRole("table", {
      name: "Chart links",
    });
    const highlightButtons = within(linksTable).getAllByRole("button", {
      name: /Highlight link from/,
    });
    expect(highlightButtons).toHaveLength(2);
    expect(
      highlightButtons.some(
        (button) => button.getAttribute("aria-pressed") === "true",
      ),
    ).toBe(true);

    fireEvent.click(highlightButtons[1]);
    expect(await within(details).findByText("Link details")).toBeTruthy();
    expect(within(details).getByText("redirect")).toBeTruthy();
  });

  it("fetches paginated external links only when Include external links is enabled", async () => {
    const api = new MockApi();
    const listSpy = vi
      .spyOn(api, "listRunLinks")
      .mockImplementation(async (_runId: string, query: LinkQuery): Promise<LinkPage> => {
        if (query.classification === "external") {
          if (query.cursor === "external-2") {
            return { items: [externalRowTwo], next_cursor: null };
          }
          return { items: [externalRow], next_cursor: "external-2" };
        }
        return { items: [row({})], next_cursor: null };
      });
    renderChart(api);

    const pagesTable = await screen.findByRole("table", {
      name: "Chart pages",
    });
    expect(within(pagesTable).getByText("https://docs.example.test/reference")).toBeTruthy();
    expect(
      listSpy.mock.calls.some(
        ([, query]) => query.classification === "external",
      ),
    ).toBe(false);

    const toggle = screen.getByRole("button", {
      name: "Include external links",
    });
    expect(toggle.getAttribute("aria-pressed")).toBe("false");
    fireEvent.click(toggle);
    await waitFor(() => {
      expect(toggle.getAttribute("aria-pressed")).toBe("true");
    });

    expect(
      await within(
        screen.getByRole("table", { name: "Chart pages" }),
      ).findByText("https://external.example.test/docs"),
    ).toBeTruthy();
    expect(
      within(screen.getByRole("table", { name: "Chart pages" })).getByText(
        "https://external.example.test/changelog",
      ),
    ).toBeTruthy();
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledWith(fixtureRunIds.primary, {
        classification: "external",
        limit: 1000,
      });
      expect(listSpy).toHaveBeenCalledWith(fixtureRunIds.primary, {
        classification: "external",
        cursor: "external-2",
        limit: 1000,
      });
    });
    expect(
      listSpy.mock.calls
        .filter(([, query]) => query.classification === "external")
        .every(([, query]) => query.limit === 1000),
    ).toBe(true);
    expect(summaryText("5 pages")).toBeTruthy();
    expect(summaryText("3 edges")).toBeTruthy();

    fireEvent.click(toggle);
    await waitFor(() => {
      expect(
        within(screen.getByRole("table", { name: "Chart pages" }))
          .queryByText("https://external.example.test/docs"),
      ).toBeNull();
    });
    expect(summaryText("3 pages")).toBeTruthy();
    expect(summaryText("1 edge")).toBeTruthy();
  });

  it("renders hostile URLs and anchor text as literal text and exposes canvas instructions plus keyboard controls", async () => {
    const api = new MockApi();
    const imgXss = '<img src=x onerror="window.__chart_xss=1">';
    const scriptXss = "<script>window.__chart_xss=2</script>";
    const anchorXss = '<a href="javascript:window.__chart_xss=3">anchor</a>';
    const hostileRow = row({
      source_url: `https://docs.example.test/${imgXss}`,
      target_url: `https://docs.example.test/${scriptXss}`,
      anchor_text: `${imgXss} ${anchorXss}`,
    });
    vi.spyOn(api, "listRunLinks").mockResolvedValue({
      items: [hostileRow],
      next_cursor: null,
    });
    const { container } = renderChart(api);

    const pagesTable = await screen.findByRole("table", {
      name: "Chart pages",
    });
    expect(container.textContent).toContain(hostileRow.source_url);
    expect(container.textContent).toContain(hostileRow.target_url);
    expect(container.textContent).toContain(hostileRow.anchor_text);
    expect(container.querySelector("img")).toBeNull();
    expect(container.querySelector("script")).toBeNull();
    expect(container.querySelector("[onerror]")).toBeNull();
    expect(container.querySelectorAll("a")).toHaveLength(0);
    expect(
      (window as unknown as Record<string, unknown>).__chart_xss,
    ).toBeUndefined();

    const canvas = screen.getByRole("img", {
      name: /Page link graph with 3 pages and 1 link/,
    });
    expect(canvas.getAttribute("aria-describedby")).toBe(
      "mc-chart-canvas-instructions",
    );
    expect(
      document.getElementById("mc-chart-canvas-instructions")?.textContent,
    ).toMatch(/Drag the background to pan/);
    expect(screen.getByText("Page and link list")).toBeTruthy();

    const controls = screen.getByRole("group", {
      name: "Graph view controls",
    });
    for (const label of ["Zoom in", "Zoom out", "Fit view", "Reset layout"]) {
      expect(within(controls).getByRole("button", { name: label })).toBeTruthy();
    }
    fireEvent.click(within(controls).getByRole("button", { name: "Zoom in" }));
    fireEvent.click(within(controls).getByRole("button", { name: "Fit view" }));
    fireEvent.click(within(controls).getByRole("button", { name: "Reset layout" }));
    fireEvent.keyDown(canvas, { key: "ArrowRight" });
    fireEvent.keyDown(canvas, { key: "+" });
    fireEvent.keyDown(canvas, { key: "0" });

    const hostileSourceRow = within(pagesTable)
      .getByText(hostileRow.source_url)
      .closest("tr");
    expect(hostileSourceRow).not.toBeNull();
    const focusButton = within(hostileSourceRow!).getByRole("button", {
      name: /Focus page/,
    });
    fireEvent.click(focusButton);
    const details = screen.getByRole("complementary", {
      name: "Chart details",
    });
    expect(await within(details).findByText("Page details")).toBeTruthy();
    expect(details.textContent).toContain(hostileRow.source_url);
  });

  it("refetches after a debounced run_data_changed links event while preserving selection", async () => {
    const api = new MockApi();
    const listSpy = vi.spyOn(api, "listRunLinks");
    renderChart(api);

    const pagesTable = await screen.findByRole("table", {
      name: "Chart pages",
    });
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledTimes(1);
    });
    const focusButton = within(pagesTable).getAllByRole("button", {
      name: /Focus page/,
    })[0];
    fireEvent.click(focusButton);
    const details = screen.getByRole("complementary", {
      name: "Chart details",
    });
    expect(await within(details).findByText("Page details")).toBeTruthy();
    const selectedText = details.textContent;

    act(() => {
      api.emit({
        type: "run_data_changed",
        run_id: fixtureRunIds.primary,
        seq: 50,
        kinds: ["links"],
      });
    });
    await waitFor(
      () => {
        expect(listSpy).toHaveBeenCalledTimes(2);
      },
      { timeout: 1500 },
    );
    expect(details.textContent).toBe(selectedText);
    expect(
      screen.getByRole("table", { name: "Chart pages" }),
    ).toBeTruthy();
  });

  it("keeps node positions and view stable across identical refetch and host hide/show", async () => {
    const api = new MockApi();
    const listSpy = vi.spyOn(api, "listRunLinks").mockResolvedValue({
      items: [row({}), blogRow],
      next_cursor: null,
    });
    renderChart(api);

    const pagesTable = await screen.findByRole("table", {
      name: "Chart pages",
    });
    await waitFor(() => {
      expect(within(pagesTable).getByText("https://docs.example.test/")).toBeTruthy();
    });
    await waitFor(() => {
      expect(uniqueDrawnArcs().length).toBeGreaterThan(0);
    });
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 40));
    });
    canvasContext.arc.mockClear();
    fireEvent.click(screen.getByRole("button", { name: "Fit view" }));
    await waitFor(() => {
      expect(uniqueDrawnArcs().length).toBeGreaterThan(0);
    });
    const initialArcs = uniqueDrawnArcs();
    expect(initialArcs.length).toBeGreaterThan(0);

    // Identical refetch keeps topology, positions, and view unchanged.
    canvasContext.arc.mockClear();
    act(() => {
      api.emit({
        type: "run_data_changed",
        run_id: fixtureRunIds.primary,
        seq: 60,
        kinds: ["links"],
      });
    });
    await waitFor(
      () => {
        expect(listSpy).toHaveBeenCalledTimes(2);
      },
      { timeout: 1500 },
    );
    await waitFor(() => {
      expect(uniqueDrawnArcs().length).toBeGreaterThan(0);
    });
    expect(uniqueDrawnArcs()).toEqual(initialArcs);

    // Host hide/show does not reheat or move the remaining visible nodes.
    const hostGroup = screen.getByRole("group", { name: "Host filters" });
    canvasContext.arc.mockClear();
    fireEvent.click(
      within(hostGroup).getByRole("button", { name: /blog\.example\.test/ }),
    );
    await waitFor(() => {
      expect(uniqueDrawnArcs().length).toBeGreaterThan(0);
    });
    expect(
      within(screen.getByRole("table", { name: "Chart pages" })).queryByText(
        "https://blog.example.test/news",
      ),
    ).toBeNull();
    canvasContext.arc.mockClear();
    fireEvent.click(screen.getByRole("button", { name: "Show all hosts" }));
    await waitFor(() => {
      expect(uniqueDrawnArcs().length).toBeGreaterThan(0);
    });
    expect(uniqueDrawnArcs()).toEqual(initialArcs);
  });

  it("keeps the chart mounted and preserves view/selection when retrying a refresh error", async () => {
    const api = new MockApi();
    const listSpy = vi
      .spyOn(api, "listRunLinks")
      .mockResolvedValueOnce(structuredClone(fixtureLinkPage))
      .mockRejectedValueOnce({
        code: "transient_error",
        message: "refresh failed",
        field: null,
      })
      .mockResolvedValueOnce(structuredClone(fixtureLinkPage));
    renderChart(api);

    const pagesTable = await screen.findByRole("table", {
      name: "Chart pages",
    });
    await waitFor(() => {
      expect(uniqueDrawnArcs().length).toBeGreaterThan(0);
    });
    fireEvent.click(
      within(pagesTable).getAllByRole("button", { name: /Focus page/ })[0],
    );
    const details = screen.getByRole("complementary", {
      name: "Chart details",
    });
    expect(await within(details).findByText("Page details")).toBeTruthy();
    const canvas = screen.getByRole("img", { name: /Page link graph/ });
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 40));
    });
    canvasContext.arc.mockClear();
    fireEvent.click(
      within(pagesTable).getAllByRole("button", { name: /Focus page/ })[0],
    );
    await waitFor(() => {
      expect(uniqueDrawnArcs().length).toBeGreaterThan(0);
    });
    const initialArcs = uniqueDrawnArcs();

    act(() => {
      api.emit({
        type: "run_data_changed",
        run_id: fixtureRunIds.primary,
        seq: 61,
        kinds: ["links"],
      });
    });
    expect(await screen.findByText("Could not refresh chart links")).toBeTruthy();
    expect(screen.getByText("refresh failed")).toBeTruthy();
    expect(screen.getByRole("table", { name: "Chart pages" })).toBeTruthy();
    expect(screen.getByRole("img", { name: /Page link graph/ })).toBe(canvas);

    canvasContext.arc.mockClear();
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    await waitFor(() => {
      expect(screen.queryByText("Could not refresh chart links")).toBeNull();
      expect(listSpy).toHaveBeenCalledTimes(3);
    });
    await waitFor(() => {
      expect(uniqueDrawnArcs().length).toBeGreaterThan(0);
    });
    expect(screen.getByRole("img", { name: /Page link graph/ })).toBe(canvas);
    expect(within(details).getByText("Page details")).toBeTruthy();
    expect(details.textContent).toContain("https://docs.example.test/");
    expect(uniqueDrawnArcs()).toEqual(initialArcs);
  });

  it("re-reads the computed label color when theme attributes change", async () => {
    const api = new MockApi();
    const originalGetComputedStyle = window.getComputedStyle.bind(window);
    let themeColor = "rgb(171, 205, 239)";
    vi.spyOn(window, "getComputedStyle").mockImplementation(
      (element: Element) => {
        if (
          element instanceof HTMLElement &&
          element.classList.contains("mc-chart-canvas-wrap")
        ) {
          return { color: themeColor } as CSSStyleDeclaration;
        }
        return originalGetComputedStyle(element);
      },
    );
    renderChart(api);

    await screen.findByRole("table", { name: "Chart pages" });
    await waitFor(() => {
      expect(canvasContext.fillStyle).toBe("rgb(171, 205, 239)");
    });
    themeColor = "rgb(18, 52, 86)";
    act(() => {
      document.documentElement.setAttribute("data-theme", "light");
    });
    await waitFor(() => {
      expect(canvasContext.fillStyle).toBe("rgb(18, 52, 86)");
    });
  });

  it("cleans up pointer interactions on cancel, lost capture, window blur, and window pointerup", async () => {
    const api = new MockApi();
    renderChart(api);
    await screen.findByRole("table", { name: "Chart pages" });
    const canvas = screen.getByRole("img", { name: /Page link graph/ });

    fireEvent.pointerDown(canvas, {
      pointerId: 1,
      pointerType: "mouse",
      button: 0,
      clientX: 10,
      clientY: 10,
    });
    fireEvent.pointerMove(canvas, { pointerId: 1, clientX: 20, clientY: 20 });
    fireEvent.pointerCancel(canvas, { pointerId: 1 });
    fireEvent.pointerDown(canvas, {
      pointerId: 2,
      pointerType: "mouse",
      button: 0,
      clientX: 10,
      clientY: 10,
    });
    fireEvent.lostPointerCapture(canvas, { pointerId: 2 });
    fireEvent.pointerDown(canvas, {
      pointerId: 3,
      pointerType: "mouse",
      button: 0,
      clientX: 10,
      clientY: 10,
    });
    fireEvent(window, new Event("pointerup"));
    fireEvent.pointerDown(canvas, {
      pointerId: 4,
      pointerType: "mouse",
      button: 0,
      clientX: 10,
      clientY: 10,
    });
    fireEvent(window, new Event("blur"));

    fireEvent.click(screen.getByRole("button", { name: "Zoom in" }));
    expect(screen.getByRole("img", { name: /Page link graph/ })).toBe(canvas);
  });

  it("allows zooming in beyond the previous 4x limit", async () => {
    const api = new MockApi();
    renderChart(api);
    await screen.findByRole("table", { name: "Chart pages" });
    await waitFor(() => {
      expect(uniqueDrawnArcs().length).toBeGreaterThan(0);
    });
    const canvas = screen.getByRole("img", { name: /Page link graph/ });

    // Start from the minimum zoom, then confirm zoom-in keeps moving past 4x.
    canvasContext.arc.mockClear();
    fireEvent.wheel(canvas, { deltaY: 10000 });
    await waitFor(() => {
      expect(uniqueDrawnArcs().length).toBeGreaterThan(0);
    });

    const zoomIn = screen.getByRole("button", { name: "Zoom in" });
    canvasContext.arc.mockClear();
    for (let index = 0; index < 20; index += 1) {
      fireEvent.click(zoomIn);
    }
    await waitFor(() => {
      expect(uniqueDrawnArcs().length).toBeGreaterThan(0);
    });
    const zoomedAtOldLimit = uniqueDrawnArcs();

    canvasContext.arc.mockClear();
    for (let index = 0; index < 5; index += 1) {
      fireEvent.click(zoomIn);
    }
    await waitFor(() => {
      expect(uniqueDrawnArcs().length).toBeGreaterThan(0);
    });
    expect(uniqueDrawnArcs()).not.toEqual(zoomedAtOldLimit);
  });
});
