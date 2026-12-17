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
  fixtureRunIds,
  fixtureRunSummary,
} from "@/lib/ipc/fixtures";
import { MockApi } from "@/lib/ipc/mock-api";
import type {
  ListRunsQuery,
  RunPage,
  RunSummary,
} from "@/lib/ipc/types";
import {
  parseHash,
  routeNavKey,
  routeTitle,
  routeToHash,
} from "@/lib/routing/hash-route";

type MockFn = ReturnType<typeof vi.fn>;
type MockCanvasContext = Record<string, MockFn>;
let canvasContext: MockCanvasContext;

function createMockContext(): MockCanvasContext {
  const context: MockCanvasContext = {};
  for (const method of [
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
  ]) {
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

function renderAppAt(api: MockApi, hash: string) {
  window.history.replaceState(null, "", hash);
  return render(
    <Providers api={api}>
      <AppShell />
    </Providers>,
  );
}

function makeRun(
  api: MockApi,
  overrides: Partial<RunSummary>,
): RunSummary {
  return api.seedRun({
    batch_id: "batch-chooser",
    root_url: "https://chooser.example.test/",
    registrable_domain: "chooser.example.test",
    started_at: "2026-01-15T12:00:00.000Z",
    ...overrides,
  });
}

function interceptChooserRuns(
  api: MockApi,
  handler: (query: ListRunsQuery) => Promise<RunPage> | RunPage,
) {
  const original = api.listRuns.bind(api);
  const calls: ListRunsQuery[] = [];
  const spy = vi
    .spyOn(api, "listRuns")
    .mockImplementation(async (query?: ListRunsQuery): Promise<RunPage> => {
      if (query?.limit === 200 && query.state === undefined) {
        calls.push(query);
        return handler(query);
      }
      return original(query);
    });
  return { spy, calls };
}

describe("Chart fullscreen and run chooser", () => {
  beforeEach(() => {
    window.history.replaceState(null, "", "/");
    installCanvasMock();
    installChartLayoutMock();
    installReducedMotionMatchMedia();
  });

  it("parses and generates the fullscreen chart route with title and null nav key", () => {
    expect(parseHash("#/runs/abc/chart/fullscreen")).toEqual({
      view: "chart-fullscreen",
      runId: "abc",
    });
    expect(
      routeToHash({ view: "chart-fullscreen", runId: "abc" }),
    ).toBe("#/runs/abc/chart/fullscreen");
    expect(routeTitle({ view: "chart-fullscreen", runId: "abc" })).toBe(
      "Chart",
    );
    expect(routeNavKey({ view: "chart-fullscreen", runId: "abc" })).toBeNull();
    expect(parseHash("#/runs/abc/chart/other")).toEqual({
      view: "dashboard",
    });
    expect(parseHash("#/runs/abc/chart/fullscreen/extra")).toEqual({
      view: "dashboard",
    });
  });

  it("direct-loads a completed run fullscreen without the normal shell and exits back to the chart tab", async () => {
    const api = new MockApi();
    vi.spyOn(api, "listRuns").mockResolvedValue({
      items: [],
      next_cursor: null,
    });
    const getRunSpy = vi.spyOn(api, "getRun");
    const getConfigSpy = vi.spyOn(api, "getRunConfig");
    const view = renderAppAt(
      api,
      `#/runs/${fixtureRunIds.completed}/chart/fullscreen`,
    );

    await waitFor(() => {
      expect(document.querySelector(".mc-chart-fullscreen")).toBeTruthy();
    });
    expect(
      screen.queryByRole("navigation", { name: "Workspace" }),
    ).toBeNull();
    expect(document.getElementById("mc-chart-fullscreen-header")).toBeTruthy();
    expect(document.getElementById("mc-chart-fullscreen-exit")).toBeTruthy();
    expect(document.getElementById("mc-chart-canvas")).toBeTruthy();
    expect(document.getElementById("chart-run-chooser")).toBeTruthy();
    expect(
      await screen.findByRole("heading", { level: 1, name: "Link chart" }),
    ).toBeTruthy();
    expect(await screen.findByText(fixtureRunSummary.site_name)).toBeTruthy();
    expect(screen.getByText("Completed")).toBeTruthy();
    expect(screen.getAllByText("https://docs.example.test/").length).toBeGreaterThan(
      0,
    );
    expect(
      screen.getByText(`Run ID: ${fixtureRunIds.completed}`),
    ).toBeTruthy();
    const chooser = (await screen.findByLabelText(
      "Run chooser",
    )) as HTMLSelectElement;
    expect(chooser.value).toBe(fixtureRunIds.completed);
    const pagesTable = await screen.findByRole("table", {
      name: "Chart pages",
    });
    expect(document.getElementById("mc-chart-pages-table")).toBe(pagesTable);
    await waitFor(() => {
      expect(
        within(pagesTable).getByText("https://docs.example.test/"),
      ).toBeTruthy();
    });
    expect(document.getElementById("mc-chart-links-table")).toBeTruthy();
    expect(getRunSpy).toHaveBeenCalledWith(fixtureRunIds.completed);
    expect(getConfigSpy).toHaveBeenCalledWith(fixtureRunIds.completed);
    expect(view.container.querySelector(".mc-chart-tab-fullscreen")).toBeTruthy();

    fireEvent.click(
      screen.getByRole("button", { name: "Exit full screen" }),
    );
    await waitFor(() => {
      expect(window.location.hash).toBe(
        `#/runs/${fixtureRunIds.completed}/chart`,
      );
    });
    expect(
      await screen.findByRole("navigation", { name: "Workspace" }),
    ).toBeTruthy();
    expect(
      await screen.findByRole("heading", { level: 1, name: "Run details" }),
    ).toBeTruthy();
  });

  it("opens fullscreen from the Chart tab and preserves chart content", async () => {
    const api = new MockApi();
    renderAppAt(api, `#/runs/${fixtureRunIds.primary}/chart`);
    await screen.findByRole("table", { name: "Chart pages" });
    expect(document.getElementById("mc-chart-fullscreen-open")).toBeTruthy();
    expect(document.getElementById("mc-chart-include-external")).toBeTruthy();
    expect(document.getElementById("mc-chart-canvas")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Full screen" }));
    await waitFor(() => {
      expect(window.location.hash).toBe(
        `#/runs/${fixtureRunIds.primary}/chart/fullscreen`,
      );
    });
    expect(document.querySelector(".mc-chart-fullscreen")).toBeTruthy();
    expect(
      screen.queryByRole("navigation", { name: "Workspace" }),
    ).toBeNull();
    expect(
      screen.getByRole("img", { name: /Page link graph with/ }),
    ).toBeTruthy();
    expect(
      await screen.findByRole("table", { name: "Chart links" }),
    ).toBeTruthy();
    expect(
      screen.getByRole("button", { name: "Exit full screen" }),
    ).toBeTruthy();
  });

  it("shows a fullscreen run load error with Retry and recovers", async () => {
    const api = new MockApi();
    const originalGetRun = api.getRun.bind(api);
    const getRunSpy = vi
      .spyOn(api, "getRun")
      .mockRejectedValueOnce({
        code: "transient_error",
        message: "run snapshot failed",
        field: null,
      })
      .mockImplementation((runId) => originalGetRun(runId));
    renderAppAt(api, `#/runs/${fixtureRunIds.primary}/chart/fullscreen`);

    expect(await screen.findByText("Could not load run")).toBeTruthy();
    expect(screen.getByText("run snapshot failed")).toBeTruthy();
    expect(
      screen.getByRole("button", { name: "Retry run" }),
    ).toBeTruthy();
    expect(document.getElementById("mc-chart-fullscreen-retry")).toBeTruthy();
    expect(
      screen.getByRole("button", { name: "Exit full screen" }),
    ).toBeTruthy();
    expect(screen.queryByRole("navigation", { name: "Workspace" })).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Retry run" }));
    expect(
      await screen.findByText(fixtureRunSummary.site_name),
    ).toBeTruthy();
    await waitFor(() => {
      expect(screen.queryByText("Could not load run")).toBeNull();
    });
    expect(getRunSpy).toHaveBeenCalledTimes(2);
  });

  it("loads paginated chooser runs, dedupes, includes the current run, and navigates on selection", async () => {
    const api = new MockApi();
    const runB = makeRun(api, {
      run_id: "run-chooser-bravo",
      site_name: "Chooser Bravo Site",
      state: "completed",
      created_at: "2026-01-15T12:10:00.000Z",
      started_at: "2026-01-15T12:01:00.000Z",
      root_url: "https://bravo.example.test/",
      registrable_domain: "bravo.example.test",
    });
    const runC = makeRun(api, {
      run_id: "run-chooser-charlie",
      site_name: "Chooser Charlie Site",
      state: "completed",
      created_at: "2026-01-15T12:09:00.000Z",
      started_at: "2026-01-15T12:02:00.000Z",
      root_url: "https://charlie.example.test/",
      registrable_domain: "charlie.example.test",
    });
    const runD = makeRun(api, {
      run_id: "run-chooser-delta",
      site_name: "Chooser Delta Site",
      state: "completed_with_errors",
      created_at: "2026-01-15T12:08:00.000Z",
      started_at: "2026-01-15T12:03:00.000Z",
      root_url: "https://delta.example.test/",
      registrable_domain: "delta.example.test",
    });
    const { calls } = interceptChooserRuns(api, (query) => {
      if (query.cursor === undefined) {
        return {
          items: [runB, runC],
          next_cursor: "runs-chooser-2",
        };
      }
      if (query.cursor === "runs-chooser-2") {
        return {
          items: [runC, runD],
          next_cursor: null,
        };
      }
      throw new Error(`Unexpected chooser cursor ${query.cursor}`);
    });
    renderAppAt(api, `#/runs/${fixtureRunIds.primary}/chart`);
    await screen.findByRole("table", { name: "Chart pages" });
    const select = (await screen.findByLabelText(
      "Run chooser",
    )) as HTMLSelectElement;
    await waitFor(() => {
      expect(calls).toContainEqual({ limit: 200 });
      expect(calls).toContainEqual({
        cursor: "runs-chooser-2",
        limit: 200,
      });
    });
    expect(select.value).toBe(fixtureRunIds.primary);
    await waitFor(() => {
      expect(
        within(select).getAllByRole("option").some(
          (option) => option.getAttribute("value") === runD.run_id,
        ),
      ).toBe(true);
    });
    const options = within(select).getAllByRole("option");
    expect(
      options.filter(
        (option) => option.getAttribute("value") === runC.run_id,
      ),
    ).toHaveLength(1);
    const currentOption = options.find(
      (option) => option.getAttribute("value") === fixtureRunIds.primary,
    );
    expect(currentOption).toBeTruthy();
    const deltaOption = options.find(
      (option) => option.getAttribute("value") === runD.run_id,
    );
    expect(deltaOption?.textContent).toContain("Chooser Delta Site");
    expect(deltaOption?.textContent).toContain("delta.example.test");
    expect(deltaOption?.textContent).toContain("Completed with errors");
    expect(deltaOption?.textContent).toContain("2026-01-15T12:03:00.000Z");
    expect(deltaOption?.textContent).toContain("https://delta.example.test/");

    fireEvent.change(select, { target: { value: runD.run_id } });
    await waitFor(() => {
      expect(window.location.hash).toBe(`#/runs/${runD.run_id}/chart`);
    });
  });

  it("navigates to the fullscreen route when choosing a run in fullscreen", async () => {
    const api = new MockApi();
    const otherRun = makeRun(api, {
      run_id: "run-chooser-fullscreen",
      site_name: "Chooser Fullscreen Site",
      state: "completed",
      root_url: "https://fullscreen.example.test/",
      registrable_domain: "fullscreen.example.test",
    });
    interceptChooserRuns(api, () => ({
      items: [otherRun],
      next_cursor: null,
    }));
    renderAppAt(api, `#/runs/${fixtureRunIds.primary}/chart/fullscreen`);
    const select = (await screen.findByLabelText(
      "Run chooser",
    )) as HTMLSelectElement;
    await waitFor(() => {
      expect(
        within(select).getAllByRole("option").some(
          (option) => option.getAttribute("value") === otherRun.run_id,
        ),
      ).toBe(true);
    });
    fireEvent.change(select, { target: { value: otherRun.run_id } });
    await waitFor(() => {
      expect(window.location.hash).toBe(
        `#/runs/${otherRun.run_id}/chart/fullscreen`,
      );
    });
  });

  it("shows an inline chooser error with Retry and keeps the current run selectable", async () => {
    const api = new MockApi();
    const runB = makeRun(api, {
      run_id: "run-chooser-retry",
      site_name: "Chooser Retry Site",
      state: "completed",
    });
    let chooserCalls = 0;
    interceptChooserRuns(api, () => {
      chooserCalls += 1;
      if (chooserCalls === 1) {
        throw {
          code: "backend_error",
          message: "runs listing failed",
          field: null,
        };
      }
      return { items: [runB], next_cursor: null };
    });
    renderAppAt(api, `#/runs/${fixtureRunIds.primary}/chart`);
    await screen.findByRole("table", { name: "Chart pages" });
    expect(await screen.findByText("runs listing failed")).toBeTruthy();
    const select = screen.getByLabelText("Run chooser") as HTMLSelectElement;
    expect(select.value).toBe(fixtureRunIds.primary);
    fireEvent.click(screen.getByRole("button", { name: "Retry runs" }));
    await waitFor(() => {
      expect(screen.queryByText("runs listing failed")).toBeNull();
    });
    await waitFor(() => {
      expect(
        within(select).getAllByRole("option").some(
          (option) => option.getAttribute("value") === runB.run_id,
        ),
      ).toBe(true);
    });
    expect(chooserCalls).toBe(2);
  });

  it("does not let a stale chooser response override a newer selected run", async () => {
    const api = new MockApi();
    const runB = makeRun(api, {
      run_id: "run-chooser-stale",
      site_name: "Chooser Stale Site",
      state: "completed",
    });
    let resolveChooser!: (page: RunPage) => void;
    const deferred = new Promise<RunPage>((resolve) => {
      resolveChooser = resolve;
    });
    interceptChooserRuns(api, () => deferred);
    const view = render(
      <Providers api={api}>
        <ChartTab runId={fixtureRunIds.primary} />
      </Providers>,
    );
    const select = (await screen.findByLabelText(
      "Run chooser",
    )) as HTMLSelectElement;
    await waitFor(() => {
      expect(select.value).toBe(fixtureRunIds.primary);
    });

    view.rerender(
      <Providers api={api}>
        <ChartTab runId={fixtureRunIds.completed} />
      </Providers>,
    );
    await waitFor(() => {
      expect(
        (screen.getByLabelText("Run chooser") as HTMLSelectElement).value,
      ).toBe(fixtureRunIds.completed);
    });
    await act(async () => {
      resolveChooser({ items: [runB], next_cursor: null });
    });
    await waitFor(() => {
      expect(
        within(screen.getByLabelText("Run chooser"))
          .getAllByRole("option")
          .some(
            (option) => option.getAttribute("value") === runB.run_id,
          ),
      ).toBe(true);
    });
    expect(
      (screen.getByLabelText("Run chooser") as HTMLSelectElement).value,
    ).toBe(fixtureRunIds.completed);
  });

  it("includes the current run in the chooser even when absent from fetched and store runs", async () => {
    const api = new MockApi();
    vi.spyOn(api, "listRuns").mockResolvedValue({
      items: [],
      next_cursor: null,
    });
    vi.spyOn(api, "listRunLinks").mockResolvedValue({
      items: [],
      next_cursor: null,
    });
    render(
      <Providers api={api}>
        <ChartTab runId="run-not-in-store" />
      </Providers>,
    );
    const select = (await screen.findByLabelText(
      "Run chooser",
    )) as HTMLSelectElement;
    expect(select.value).toBe("run-not-in-store");
    expect(
      within(select).getByRole("option", { name: /run-not-in-store/ }),
    ).toBeTruthy();
  });

  it("works for a completed run loaded directly in the normal chart tab with external links", async () => {
    const api = new MockApi();
    vi.spyOn(api, "listRuns").mockResolvedValue({
      items: [],
      next_cursor: null,
    });
    renderAppAt(api, `#/runs/${fixtureRunIds.completed}/chart`);
    const pagesTable = await screen.findByRole("table", {
      name: "Chart pages",
    });
    await waitFor(() => {
      expect(
        within(pagesTable).getByText("https://docs.example.test/"),
      ).toBeTruthy();
    });
    expect(screen.getByText("Completed")).toBeTruthy();
    fireEvent.click(
      screen.getByRole("button", { name: "Include external links" }),
    );
    expect(
      await within(
        screen.getByRole("table", { name: "Chart pages" }),
      ).findByText("https://external.example.test/docs"),
    ).toBeTruthy();
    expect(canvasContext.arc).toBeDefined();
  });
});
