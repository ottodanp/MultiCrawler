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
import { ActiveRunsView } from "@/features/runs/ActiveRunsView";
import { fixtureRunSummary } from "@/lib/ipc/fixtures";
import { MockApi } from "@/lib/ipc/mock-api";
import type {
  ListRunsQuery,
  RunPage,
  RunProgress,
  RunSummary,
} from "@/lib/ipc/types";
import {
  parseHash,
  routeNavKey,
  routeTitle,
  routeToHash,
} from "@/lib/routing/hash-route";
import {
  appStoreReducer,
  initialAppStoreState,
  useAppStore,
} from "@/lib/store/app-store";

function progress(
  overrides: Partial<RunProgress> = {},
): RunProgress {
  return {
    ...structuredClone(fixtureRunSummary.progress),
    ...overrides,
  };
}

function makeRun(
  overrides: Partial<RunSummary> = {},
  progressOverrides: Partial<RunProgress> = {},
): RunSummary {
  const base = structuredClone(fixtureRunSummary);
  return {
    ...base,
    ...overrides,
    progress: { ...base.progress, ...progressOverrides },
  };
}

function renderAt(api: MockApi, hash = "#/active") {
  window.history.replaceState(null, "", hash);
  return render(
    <Providers api={api}>
      <AppShell />
    </Providers>,
  );
}

function renderView(api: MockApi) {
  return render(
    <Providers api={api}>
      <ActiveRunsView />
    </Providers>,
  );
}

function summaryValue(label: string): string {
  const summary = screen.getByRole("group", { name: "Active run summary" });
  const labelNode = within(summary).getByText(label);
  const tile = labelNode.parentElement;
  if (!tile) {
    throw new Error(`No summary tile for ${label}`);
  }
  return (tile.textContent ?? "").replace(label, "").trim();
}

describe("Active runs", () => {
  beforeEach(() => {
    window.history.replaceState(null, "", "/");
  });

  it("parses/routes #/active and navigates from the sidebar and top status indicator", async () => {
    expect(parseHash("#/active")).toEqual({ view: "active" });
    expect(routeToHash({ view: "active" })).toBe("#/active");
    expect(routeTitle({ view: "active" })).toBe("Active runs");
    expect(routeNavKey({ view: "active" })).toBe("active");
    expect(parseHash("#/not-a-view")).toEqual({ view: "dashboard" });
    expect(parseHash("#/runs/run-1/not-a-tab")).toEqual({
      view: "run",
      runId: "run-1",
      tab: "overview",
    });

    const api = new MockApi();
    renderAt(api, "/");
    await screen.findByRole("heading", { level: 1, name: "Dashboard" });
    const nav = screen.getByRole("navigation", { name: "Workspace" });
    const activeNav = within(nav).getByRole("button", { name: "Active runs" });
    fireEvent.click(activeNav);
    await waitFor(() => {
      expect(window.location.hash).toBe("#/active");
    });
    expect(
      await screen.findByRole("heading", { level: 1, name: "Active runs" }),
    ).toBeTruthy();
    expect(
      within(nav).getByRole("button", { name: "Active runs" }).getAttribute(
        "aria-current",
      ),
    ).toBe("page");

    fireEvent.click(within(nav).getByRole("button", { name: "Dashboard" }));
    await screen.findByRole("heading", { level: 1, name: "Dashboard" });
    const statusButton = await screen.findByRole("button", {
      name: "1 active run",
    });
    fireEvent.click(statusButton);
    await waitFor(() => {
      expect(window.location.hash).toBe("#/active");
    });
    expect(
      await screen.findByRole("heading", { level: 1, name: "Active runs" }),
    ).toBeTruthy();
  });

  it("shows every non-terminal run across batches and states, excludes terminal runs, and renders all fields", async () => {
    const api = new MockApi();
    const running = api.seedRun({
      run_id: "run-active-running",
      site_name: "Running Site",
      batch_id: "batch-alpha",
      state: "running",
      root_url: "https://running.example.test/",
      registrable_domain: "running.example.test",
      output_dir: "C:\\Runs\\running",
      created_at: "2026-01-15T12:10:00.000Z",
      progress: progress({
        queued: 1,
        in_flight: 2,
        done: 5,
        failed: 1,
        skipped: 1,
        excluded: 0,
        active_hosts: 2,
        pages_per_second: 4.2,
      }),
    });
    api.seedRun({
      run_id: "run-active-awaiting",
      site_name: "Awaiting Site",
      batch_id: "batch-beta",
      state: "awaiting_verification",
      created_at: "2026-01-15T12:09:00.000Z",
      pending_verification: {
        host: "login.example.test",
        origin: "https://login.example.test",
        attempt: 2,
        reason: "login",
      },
    });
    api.seedRun({
      run_id: "run-active-queued",
      site_name: "Queued Site",
      batch_id: "batch-beta",
      state: "queued",
      created_at: "2026-01-15T12:08:00.000Z",
    });
    const paused = api.seedRun({
      run_id: "run-active-paused",
      site_name: "Paused Site",
      batch_id: "batch-alpha",
      state: "paused",
      pause_reason: "storage_error",
      error_summary: "disk full during manifest write",
      output_dir: "C:\\Broken\\Runs\\paused",
      created_at: "2026-01-15T12:07:00.000Z",
    });
    api.seedRun({
      run_id: "run-active-interrupted",
      site_name: "Interrupted Site",
      batch_id: "batch-beta",
      state: "interrupted",
      pause_reason: null,
      created_at: "2026-01-15T12:06:00.000Z",
    });
    const terminalCompleted = api.seedRun({
      run_id: "run-terminal-completed",
      site_name: "Completed Site",
      state: "completed",
      finished_at: "2026-01-15T12:30:00.000Z",
    });
    const terminalFailed = api.seedRun({
      run_id: "run-terminal-failed",
      site_name: "Failed Site",
      state: "failed",
      finished_at: "2026-01-15T12:30:00.000Z",
    });
    const terminalCancelled = api.seedRun({
      run_id: "run-terminal-cancelled",
      site_name: "Cancelled Site",
      state: "cancelled",
      finished_at: "2026-01-15T12:30:00.000Z",
    });

    renderAt(api);
    const table = await screen.findByRole("table", { name: "Active runs" });
    await waitFor(() => {
      expect(within(table).getByText("Running Site")).toBeTruthy();
    });

    expect(summaryValue("Total active")).toBe("6");
    expect(summaryValue("Running")).toBe("2");
    expect(summaryValue("Awaiting verification")).toBe("1");
    expect(summaryValue("Queued")).toBe("1");
    expect(summaryValue("Paused")).toBe("1");
    expect(summaryValue("Interrupted")).toBe("1");

    expect(within(table).queryByText("Completed Site")).toBeNull();
    expect(within(table).queryByText("Failed Site")).toBeNull();
    expect(within(table).queryByText("Cancelled Site")).toBeNull();

    const bodyRows = within(table).getAllByRole("row").slice(1);
    expect(bodyRows[0].textContent).toContain("Running Site");
    expect(bodyRows[1].textContent).toContain(fixtureRunSummary.site_name);
    expect(bodyRows[2].textContent).toContain("Awaiting Site");
    expect(bodyRows[3].textContent).toContain("Queued Site");
    expect(bodyRows[4].textContent).toContain("Paused Site");
    expect(bodyRows[5].textContent).toContain("Interrupted Site");

    const runningRow = within(table)
      .getByText("Running Site")
      .closest("tr");
    expect(runningRow).not.toBeNull();
    expect(within(runningRow!).getByText("Running")).toBeTruthy();
    expect(
      within(runningRow!).getByText("running.example.test"),
    ).toBeTruthy();
    expect(
      within(runningRow!).getByText("https://running.example.test/"),
    ).toBeTruthy();
    expect(runningRow!.textContent).toContain("Run ID: run-active-running");
    expect(runningRow!.textContent).toContain("Queued 1");
    expect(runningRow!.textContent).toContain("In flight 2");
    expect(runningRow!.textContent).toContain("Done 5");
    expect(runningRow!.textContent).toContain("Failed 1");
    expect(runningRow!.textContent).toContain("Skipped 1");
    expect(runningRow!.textContent).toContain("Excluded 0");
    expect(runningRow!.textContent).toContain("Active hosts 2");
    expect(runningRow!.textContent).toContain("Pages/s 4.2");
    expect(runningRow!.textContent).toContain("C:\\Runs\\running");
    const batchLink = within(runningRow!).getByRole("link", {
      name: "batch-alpha",
    });
    expect(batchLink.getAttribute("href")).toBe("#/batches/batch-alpha");
    const runLink = within(runningRow!).getByRole("link", {
      name: "Open run details",
    });
    expect(runLink.getAttribute("href")).toBe(
      `#/runs/${running.run_id}/overview`,
    );
    expect(
      within(runningRow!).getByRole("button", { name: "Pause" }),
    ).toBeTruthy();
    expect(
      within(runningRow!).queryByRole("button", { name: "Resume" }),
    ).toBeNull();
    expect(
      within(runningRow!).getByRole("button", { name: "Cancel run" }),
    ).toBeTruthy();

    const awaitingRow = within(table)
      .getByText("Awaiting Site")
      .closest("tr");
    expect(awaitingRow).not.toBeNull();
    expect(within(awaitingRow!).getByText("Verification pending")).toBeTruthy();
    expect(awaitingRow!.textContent).toContain("login.example.test");
    expect(awaitingRow!.textContent).toContain("attempt 2");
    expect(awaitingRow!.textContent).toContain("login");
    expect(
      within(awaitingRow!).getByRole("button", { name: "Pause" }),
    ).toBeTruthy();

    const pausedRow = within(table)
      .getByText("Paused Site")
      .closest("tr");
    expect(pausedRow).not.toBeNull();
    expect(within(pausedRow!).getByText("Paused: storage error")).toBeTruthy();
    expect(pausedRow!.textContent).toContain(
      "disk full during manifest write",
    );
    expect(pausedRow!.textContent).toContain("C:\\Broken\\Runs\\paused");
    expect(pausedRow!.textContent).toContain(
      "Fix the storage path before resuming.",
    );
    expect(
      within(pausedRow!).getByRole("button", { name: "Resume" }),
    ).toBeTruthy();
    expect(
      within(pausedRow!).queryByRole("button", { name: "Pause" }),
    ).toBeNull();
    expect(paused.run_id).toBe("run-active-paused");

    const queuedRow = within(table).getByText("Queued Site").closest("tr");
    expect(within(queuedRow!).queryByRole("button", { name: "Pause" })).toBeNull();
    expect(within(queuedRow!).queryByRole("button", { name: "Resume" })).toBeNull();
    expect(
      within(queuedRow!).getByRole("button", { name: "Cancel run" }),
    ).toBeTruthy();

    const interruptedRow = within(table)
      .getByText("Interrupted Site")
      .closest("tr");
    expect(
      within(interruptedRow!).getByRole("button", { name: "Resume" }),
    ).toBeTruthy();
    expect(terminalCompleted.state).toBe("completed");
    expect(terminalFailed.state).toBe("failed");
    expect(terminalCancelled.state).toBe("cancelled");
  });

  it("updates progress live from run_progress events", async () => {
    const api = new MockApi();
    const run = api.seedRun({
      run_id: "run-live-progress",
      site_name: "Live Progress Site",
      batch_id: "batch-live",
      state: "running",
      created_at: "2026-01-15T12:20:00.000Z",
      progress: progress({ done: 1, in_flight: 1 }),
    });
    renderAt(api);
    const table = await screen.findByRole("table", { name: "Active runs" });
    const row = within(table).getByText("Live Progress Site").closest("tr");
    expect(row).not.toBeNull();
    expect(row!.textContent).toContain("Done 1");

    act(() => {
      api.emit({
        type: "run_progress",
        run_id: run.run_id,
        seq: 50,
        state: "running",
        queued: 0,
        in_flight: 3,
        done: 11,
        failed: 2,
        skipped: 1,
        excluded: 0,
        pages_per_second: 6.5,
        active_hosts: 4,
      });
    });
    await waitFor(() => {
      expect(row!.textContent).toContain("Done 11");
    });
    expect(row!.textContent).toContain("In flight 3");
    expect(row!.textContent).toContain("Failed 2");
    expect(row!.textContent).toContain("Pages/s 6.5");
    expect(row!.textContent).toContain("Active hosts 4");
  });

  it("follows per-state cursors with limit 200 and dedupes runs by run_id", async () => {
    const api = new MockApi();
    const runA = makeRun({
      run_id: "run-page-a",
      site_name: "Page A Site",
      state: "running",
      batch_id: "batch-pages",
      created_at: "2026-01-15T12:03:00.000Z",
    });
    const runB = makeRun({
      run_id: "run-page-b",
      site_name: "Page B Site",
      state: "running",
      batch_id: "batch-pages",
      created_at: "2026-01-15T12:02:00.000Z",
    });
    const runC = makeRun({
      run_id: "run-page-c",
      site_name: "Page C Site",
      state: "running",
      batch_id: "batch-pages",
      created_at: "2026-01-15T12:01:00.000Z",
    });
    const runD = makeRun({
      run_id: "run-page-d",
      site_name: "Page D Site",
      state: "queued",
      batch_id: "batch-pages",
      created_at: "2026-01-15T12:00:00.000Z",
    });
    const listSpy = vi
      .spyOn(api, "listRuns")
      .mockImplementation(async (query?: ListRunsQuery): Promise<RunPage> => {
        if (!query?.state) {
          return { items: [], next_cursor: null };
        }
        if (query.state === "running") {
          if (query.cursor === "running-cursor-2") {
            return { items: [runB, runC], next_cursor: null };
          }
          if (query.cursor === undefined) {
            return { items: [runA, runB], next_cursor: "running-cursor-2" };
          }
          throw new Error(`Unexpected running cursor ${query.cursor}`);
        }
        if (query.state === "queued") {
          return { items: [runD], next_cursor: null };
        }
        return { items: [], next_cursor: null };
      });
    renderView(api);

    const table = await screen.findByRole("table", { name: "Active runs" });
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledWith({
        state: "running",
        limit: 200,
      });
      expect(listSpy).toHaveBeenCalledWith({
        state: "running",
        cursor: "running-cursor-2",
        limit: 200,
      });
    });
    for (const runState of [
      "running",
      "awaiting_verification",
      "queued",
      "paused",
      "interrupted",
    ]) {
      expect(listSpy).toHaveBeenCalledWith({
        state: runState,
        limit: 200,
      });
    }

    expect(await within(table).findByText("Page A Site")).toBeTruthy();
    expect(within(table).getAllByText("Page B Site")).toHaveLength(1);
    expect(within(table).getByText("Page C Site")).toBeTruthy();
    expect(within(table).getByText("Page D Site")).toBeTruthy();
    expect(summaryValue("Total active")).toBe("4");
  });

  it("stops on a repeated active-run pagination cursor and shows an error", async () => {
    const api = new MockApi();
    const run = makeRun({
      run_id: "run-stuck",
      site_name: "Stuck Site",
      state: "running",
    });
    const listSpy = vi
      .spyOn(api, "listRuns")
      .mockImplementation(async (query?: ListRunsQuery): Promise<RunPage> => {
        if (!query?.state) {
          return { items: [], next_cursor: null };
        }
        if (query.state === "running") {
          return { items: [run], next_cursor: "stuck-cursor" };
        }
        return { items: [], next_cursor: null };
      });
    renderView(api);

    expect(await screen.findByText("Could not load active runs")).toBeTruthy();
    expect(screen.getByText(/repeated cursor/)).toBeTruthy();
    expect(
      listSpy.mock.calls.filter(([query]) => query?.state === "running"),
    ).toHaveLength(2);
  });

  it("shows loading and empty states, and recovers from errors with Retry", async () => {
    const api = new MockApi();
    let resolveStates!: (page: RunPage) => void;
    const deferred = new Promise<RunPage>((resolve) => {
      resolveStates = resolve;
    });
    vi.spyOn(api, "listRuns").mockImplementation(
      async (query?: ListRunsQuery): Promise<RunPage> => {
        if (!query?.state) {
          return { items: [], next_cursor: null };
        }
        return deferred;
      },
    );
    const view = renderView(api);
    expect(await screen.findByText("Loading active runs…")).toBeTruthy();
    await act(async () => {
      resolveStates({ items: [], next_cursor: null });
    });
    expect(
      await screen.findByRole("heading", { level: 3, name: "No active runs" }),
    ).toBeTruthy();
    expect(
      screen.getByText(/Queued, running, awaiting verification, paused, and interrupted/),
    ).toBeTruthy();
    expect(screen.queryByRole("table", { name: "Active runs" })).toBeNull();
    view.unmount();

    const retryApi = new MockApi();
    const paused = retryApi.seedRun({
      run_id: "run-retry-paused",
      site_name: "Retry Paused Site",
      state: "paused",
      pause_reason: "user",
      batch_id: "batch-retry",
    });
    const originalListRuns = retryApi.listRuns.bind(retryApi);
    let failStates = true;
    vi.spyOn(retryApi, "listRuns").mockImplementation(
      async (query?: ListRunsQuery): Promise<RunPage> => {
        if (!query?.state) {
          return { items: [], next_cursor: null };
        }
        if (failStates) {
          throw {
            code: "backend_error",
            message: "state listing failed",
            field: null,
          };
        }
        return originalListRuns(query);
      },
    );
    renderView(retryApi);
    expect(await screen.findByText("Could not load active runs")).toBeTruthy();
    expect(screen.getByText(/state listing failed/)).toBeTruthy();
    expect(screen.queryByText("Retry Paused Site")).toBeNull();

    failStates = false;
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByText("Retry Paused Site")).toBeTruthy();
    await waitFor(() => {
      expect(screen.queryByText("Could not load active runs")).toBeNull();
    });
    expect(paused.run_id).toBe("run-retry-paused");
  });

  it("handles a per-state request error while still showing successful states and retrying", async () => {
    const api = new MockApi();
    api.seedRun({
      run_id: "run-partial-paused",
      site_name: "Partial Paused Site",
      state: "paused",
      pause_reason: "user",
      batch_id: "batch-partial",
    });
    const originalListRuns = api.listRuns.bind(api);
    let failRunning = true;
    vi.spyOn(api, "listRuns").mockImplementation(
      async (query?: ListRunsQuery): Promise<RunPage> => {
        if (query?.state === "running" && failRunning) {
          throw {
            code: "backend_error",
            message: "running query failed",
            field: null,
          };
        }
        return originalListRuns(query);
      },
    );
    renderView(api);
    expect(await screen.findByText("Partial Paused Site")).toBeTruthy();
    expect(await screen.findByText("Could not load active runs")).toBeTruthy();
    expect(screen.getByText(/Running: running query failed/)).toBeTruthy();
    expect(screen.getByRole("table", { name: "Active runs" })).toBeTruthy();

    failRunning = false;
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    await waitFor(() => {
      expect(screen.queryByText("Could not load active runs")).toBeNull();
    });
    expect(screen.getByText("Partial Paused Site")).toBeTruthy();
  });

  it("refreshes in place on state events without collapsing the table", async () => {
    const api = new MockApi();
    const run = api.seedRun({
      run_id: "run-refresh-live",
      site_name: "Refresh Live Site",
      state: "running",
      batch_id: "batch-refresh",
      created_at: "2026-01-15T12:20:00.000Z",
      progress: progress({ done: 3 }),
    });
    const originalListRuns = api.listRuns.bind(api);
    let deferStateQueries = false;
    let resolveRefresh!: (page: RunPage) => void;
    const deferred = new Promise<RunPage>((resolve) => {
      resolveRefresh = resolve;
    });
    const listSpy = vi
      .spyOn(api, "listRuns")
      .mockImplementation(async (query?: ListRunsQuery): Promise<RunPage> => {
        if (deferStateQueries && query?.state) {
          return deferred;
        }
        return originalListRuns(query);
      });
    renderAt(api);
    const table = await screen.findByRole("table", { name: "Active runs" });
    const row = within(table).getByText("Refresh Live Site").closest("tr");
    expect(row).not.toBeNull();
    expect(row!.textContent).toContain("Done 3");

    deferStateQueries = true;
    const callsBefore = listSpy.mock.calls.length;
    act(() => {
      api.emit({
        type: "run_state_changed",
        run_id: run.run_id,
        seq: 50,
        state: "running",
        at: "2026-01-15T12:21:00.000Z",
        pause_reason: null,
        error_summary: null,
      });
    });
    await waitFor(
      () => {
        expect(listSpy.mock.calls.length).toBeGreaterThan(callsBefore);
      },
      { timeout: 1500 },
    );
    expect(screen.getByRole("table", { name: "Active runs" })).toBe(table);
    expect(screen.queryByText("Loading active runs…")).toBeNull();
    expect(screen.getByText("Refreshing active runs…")).toBeTruthy();
    expect(within(table).getByText("Refresh Live Site")).toBeTruthy();

    const updated = {
      ...run,
      progress: { ...run.progress, done: 42, in_flight: 1 },
    };
    await act(async () => {
      resolveRefresh({ items: [updated], next_cursor: null });
    });
    await waitFor(() => {
      expect(within(table).getByText(/Done 42/)).toBeTruthy();
    });
    expect(screen.queryByText("Refreshing active runs…")).toBeNull();
    expect(screen.getByRole("table", { name: "Active runs" })).toBe(table);
  });

  it("pauses, resumes, and cancels rows through RunControls with row-local errors", async () => {
    const api = new MockApi();
    api.seedRun({
      run_id: "run-control-running",
      site_name: "Control Running Site",
      state: "running",
      pause_reason: null,
      batch_id: "batch-controls",
      created_at: "2026-01-15T12:20:00.000Z",
    });
    api.seedRun({
      run_id: "run-control-paused",
      site_name: "Control Paused Site",
      state: "paused",
      pause_reason: "user",
      batch_id: "batch-controls",
      created_at: "2026-01-15T12:19:00.000Z",
    });
    api.seedRun({
      run_id: "run-control-queued",
      site_name: "Control Queued Site",
      state: "queued",
      batch_id: "batch-controls",
      created_at: "2026-01-15T12:18:00.000Z",
    });
    const originalPause = api.pauseRun.bind(api);
    let pauseCalls = 0;
    vi.spyOn(api, "pauseRun").mockImplementation(async (runId: string) => {
      pauseCalls += 1;
      if (pauseCalls === 1) {
        throw {
          code: "invalid_state",
          message: "pause rejected",
          field: "run_id",
        };
      }
      return originalPause(runId);
    });

    renderAt(api);
    const table = await screen.findByRole("table", { name: "Active runs" });
    const runningRow = within(table)
      .getByText("Control Running Site")
      .closest("tr");
    const pausedRow = within(table)
      .getByText("Control Paused Site")
      .closest("tr");
    const queuedRow = within(table)
      .getByText("Control Queued Site")
      .closest("tr");
    expect(runningRow).not.toBeNull();
    expect(pausedRow).not.toBeNull();
    expect(queuedRow).not.toBeNull();

    fireEvent.click(within(runningRow!).getByRole("button", { name: "Pause" }));
    expect(
      await within(runningRow!).findByText("Run action failed"),
    ).toBeTruthy();
    expect(within(runningRow!).getByText("pause rejected")).toBeTruthy();
    expect(within(pausedRow!).queryByText("Run action failed")).toBeNull();
    expect(within(runningRow!).getByText("Running")).toBeTruthy();

    fireEvent.click(within(runningRow!).getByRole("button", { name: "Pause" }));
    await waitFor(() => {
      expect(within(runningRow!).getByText("Paused by you")).toBeTruthy();
    });
    expect(
      within(runningRow!).getByRole("button", { name: "Resume" }),
    ).toBeTruthy();
    expect(
      within(runningRow!).queryByRole("button", { name: "Pause" }),
    ).toBeNull();

    fireEvent.click(within(pausedRow!).getByRole("button", { name: "Resume" }));
    await waitFor(() => {
      expect(within(pausedRow!).getByText("Running")).toBeTruthy();
    });
    expect(
      within(pausedRow!).getByRole("button", { name: "Pause" }),
    ).toBeTruthy();

    fireEvent.click(
      within(queuedRow!).getByRole("button", { name: "Cancel run" }),
    );
    const dialog = await screen.findByRole("dialog");
    fireEvent.click(
      within(dialog).getByRole("button", { name: "Confirm cancel" }),
    );
    await waitFor(() => {
      expect(screen.queryByText("Control Queued Site")).toBeNull();
    });
    expect(within(table).getByText("Control Running Site")).toBeTruthy();
    expect(within(table).getByText("Control Paused Site")).toBeTruthy();
  });

  it("fences active_runs_loaded against newer events and stale request generations", () => {
    const run = makeRun({
      run_id: "run-fence",
      site_name: "Fence Site",
      state: "running",
    });
    let state = appStoreReducer(initialAppStoreState, {
      type: "run_snapshot_loaded",
      run,
    });
    state = appStoreReducer(state, {
      type: "active_runs_query_started",
      requestId: 1,
    });
    state = appStoreReducer(state, {
      type: "event_received",
      event: {
        type: "run_progress",
        run_id: run.run_id,
        seq: 5,
        state: "running",
        queued: 0,
        in_flight: 1,
        done: 9,
        failed: 0,
        skipped: 0,
        excluded: 0,
        pages_per_second: 2,
        active_hosts: 1,
      },
    });
    state = appStoreReducer(state, {
      type: "active_runs_loaded",
      requestId: 1,
      runs: [run],
      complete: false,
    });
    expect(
      state.runs.find((candidate) => candidate.run_id === run.run_id)?.progress
        .done,
    ).toBe(9);

    state = appStoreReducer(state, {
      type: "active_runs_query_started",
      requestId: 2,
    });
    state = appStoreReducer(state, {
      type: "active_runs_loaded",
      requestId: 2,
      runs: [
        makeRun(
          { run_id: run.run_id, site_name: "Fence Site", state: "running" },
          { done: 12 },
        ),
      ],
      complete: true,
    });
    expect(
      state.runs.find((candidate) => candidate.run_id === run.run_id)?.progress
        .done,
    ).toBe(12);
    state = appStoreReducer(state, {
      type: "active_runs_loaded",
      requestId: 1,
      runs: [
        makeRun(
          { run_id: run.run_id, site_name: "Fence Site", state: "running" },
          { done: 99 },
        ),
      ],
      complete: true,
    });
    expect(
      state.runs.find((candidate) => candidate.run_id === run.run_id)?.progress
        .done,
    ).toBe(12);

    const newRun = makeRun({
      run_id: "run-seeded-by-query",
      site_name: "Seeded Site",
      state: "paused",
      pause_reason: "user",
    });
    state = appStoreReducer(state, {
      type: "active_runs_query_started",
      requestId: 3,
    });
    state = appStoreReducer(state, {
      type: "active_runs_loaded",
      requestId: 3,
      runs: [newRun],
      complete: false,
    });
    expect(
      state.runs.some((candidate) => candidate.run_id === "run-seeded-by-query"),
    ).toBe(true);
  });

  it("removes stale active rows absent from a complete active-state query", async () => {
    const api = new MockApi();
    const stale = makeRun({
      run_id: "run-stale-ghost",
      site_name: "Stale Ghost Site",
      state: "running",
      batch_id: "batch-stale",
    });
    const listSpy = vi
      .spyOn(api, "listRuns")
      .mockImplementation(async (query?: ListRunsQuery): Promise<RunPage> => {
        if (!query?.state) {
          return { items: [stale], next_cursor: null };
        }
        return { items: [], next_cursor: null };
      });
    renderView(api);

    expect(
      await screen.findByRole("heading", { level: 3, name: "No active runs" }),
    ).toBeTruthy();
    expect(screen.queryByText("Stale Ghost Site")).toBeNull();
    expect(summaryValue("Total active")).toBe("0");
    expect(
      listSpy.mock.calls.filter(([query]) => query?.state !== undefined),
    ).toHaveLength(5);
  });

  it("keeps stale active rows when a per-state query fails on a partial snapshot", async () => {
    const api = new MockApi();
    const stale = makeRun({
      run_id: "run-stale-partial",
      site_name: "Stale Partial Site",
      state: "running",
      batch_id: "batch-stale-partial",
    });
    vi.spyOn(api, "listRuns").mockImplementation(
      async (query?: ListRunsQuery): Promise<RunPage> => {
        if (!query?.state) {
          return { items: [stale], next_cursor: null };
        }
        if (query.state === "running") {
          throw {
            code: "backend_error",
            message: "running unavailable",
            field: null,
          };
        }
        return { items: [], next_cursor: null };
      },
    );
    renderView(api);

    expect(await screen.findByText("Could not load active runs")).toBeTruthy();
    expect(screen.getByText(/Running: running unavailable/)).toBeTruthy();
    const table = await screen.findByRole("table", { name: "Active runs" });
    expect(within(table).getByText("Stale Partial Site")).toBeTruthy();
    expect(summaryValue("Total active")).toBe("1");
  });

  it("reconciles stale active cache entries only on complete snapshots and respects newer epochs", () => {
    const stale = makeRun({
      run_id: "run-reconcile-stale",
      site_name: "Reconcile Stale Site",
      state: "running",
    });
    const concurrent = makeRun({
      run_id: "run-reconcile-concurrent",
      site_name: "Reconcile Concurrent Site",
      state: "running",
    });
    let state = appStoreReducer(initialAppStoreState, {
      type: "run_snapshot_loaded",
      run: stale,
    });
    state = appStoreReducer(state, {
      type: "run_snapshot_loaded",
      run: concurrent,
    });

    state = appStoreReducer(state, {
      type: "active_runs_query_started",
      requestId: 1,
    });
    state = appStoreReducer(state, {
      type: "active_runs_loaded",
      requestId: 1,
      runs: [],
      complete: false,
      errors: ["Running: failed"],
    });
    expect(state.runs.map((run) => run.run_id)).toEqual(
      expect.arrayContaining(["run-reconcile-stale", "run-reconcile-concurrent"]),
    );
    expect(state.activeRunsError).toBe("Running: failed");
    expect(state.activeRunsQuerying).toBe(false);

    state = appStoreReducer(state, {
      type: "active_runs_query_started",
      requestId: 2,
    });
    state = appStoreReducer(state, {
      type: "event_received",
      event: {
        type: "run_progress",
        run_id: "run-reconcile-concurrent",
        seq: 10,
        state: "running",
        queued: 0,
        in_flight: 1,
        done: 5,
        failed: 0,
        skipped: 0,
        excluded: 0,
        pages_per_second: 1,
        active_hosts: 1,
      },
    });
    state = appStoreReducer(state, {
      type: "active_runs_loaded",
      requestId: 2,
      runs: [],
      complete: true,
    });
    expect(state.runs.some((run) => run.run_id === "run-reconcile-stale")).toBe(
      false,
    );
    expect(
      state.runs.some((run) => run.run_id === "run-reconcile-concurrent"),
    ).toBe(true);
    expect(state.activeRunsError).toBeNull();
    expect(state.activeRunsQuerying).toBe(false);
    expect(state.activeRunsLoadedRevision).toBeGreaterThanOrEqual(2);
  });

  it("inserts an incoming active run even when an event bumped its epoch before it was known", () => {
    const unknown = makeRun(
      {
        run_id: "run-unknown-event",
        site_name: "Unknown Event Site",
        state: "running",
      },
      { done: 7 },
    );
    let state = appStoreReducer(initialAppStoreState, {
      type: "active_runs_query_started",
      requestId: 1,
    });
    state = appStoreReducer(state, {
      type: "event_received",
      event: {
        type: "run_progress",
        run_id: "run-unknown-event",
        seq: 5,
        state: "running",
        queued: 0,
        in_flight: 1,
        done: 7,
        failed: 0,
        skipped: 0,
        excluded: 0,
        pages_per_second: 1,
        active_hosts: 1,
      },
    });
    expect(state.runs).toHaveLength(0);
    state = appStoreReducer(state, {
      type: "active_runs_loaded",
      requestId: 1,
      runs: [unknown],
      complete: false,
    });
    const stored = state.runs.find(
      (run) => run.run_id === "run-unknown-event",
    );
    expect(stored?.progress.done).toBe(7);
  });

  it("prefers the later summary when concurrent state results duplicate a run_id", async () => {
    const api = new MockApi();
    const first = makeRun(
      {
        run_id: "run-duplicate",
        site_name: "Duplicate Site",
        state: "running",
      },
      { done: 1 },
    );
    const later = makeRun(
      {
        run_id: "run-duplicate",
        site_name: "Duplicate Site",
        state: "awaiting_verification",
      },
      { done: 5 },
    );
    vi.spyOn(api, "listRuns").mockImplementation(
      async (query?: ListRunsQuery): Promise<RunPage> => {
        if (!query?.state) {
          return { items: [], next_cursor: null };
        }
        if (query.state === "running") {
          return { items: [first], next_cursor: null };
        }
        if (query.state === "awaiting_verification") {
          return { items: [later], next_cursor: null };
        }
        return { items: [], next_cursor: null };
      },
    );
    renderView(api);

    const table = await screen.findByRole("table", { name: "Active runs" });
    await waitFor(() => {
      expect(within(table).getByText(/Done 5/)).toBeTruthy();
    });
    expect(within(table).getAllByText("Duplicate Site")).toHaveLength(1);
    expect(within(table).getByText("Awaiting verification")).toBeTruthy();

    let state = appStoreReducer(initialAppStoreState, {
      type: "active_runs_query_started",
      requestId: 1,
    });
    state = appStoreReducer(state, {
      type: "active_runs_loaded",
      requestId: 1,
      runs: [first, later],
      complete: true,
    });
    expect(
      state.runs.find((run) => run.run_id === "run-duplicate")?.progress.done,
    ).toBe(5);
  });

  it("loads the complete active set at bootstrap so the top count includes runs beyond the first listRuns page", async () => {
    const api = new MockApi();
    for (let index = 0; index < 60; index += 1) {
      api.seedRun({
        run_id: `run-bulk-${index}`,
        site_name: `Bulk Active Site ${index}`,
        state: index % 2 === 0 ? "queued" : "running",
        batch_id: `batch-bulk-${index % 3}`,
        created_at: `2026-01-15T12:00:${String(index).padStart(2, "0")}.000Z`,
        registrable_domain: `bulk${index}.example.test`,
        root_url: `https://bulk${index}.example.test/`,
      });
    }
    renderAt(api, "/");
    await screen.findByRole("heading", { level: 1, name: "Dashboard" });

    // 60 seeded active runs + the fixture's running run; terminal fixture excluded.
    expect(
      await screen.findByRole("button", { name: "61 active runs" }),
    ).toBeTruthy();
  });

  it("reuses the bootstrap active snapshot when navigating to Active runs without duplicate state queries", async () => {
    const api = new MockApi();
    const listSpy = vi.spyOn(api, "listRuns");
    renderAt(api, "/");
    await screen.findByRole("heading", { level: 1, name: "Dashboard" });
    await screen.findByRole("button", { name: "1 active run" });
    const stateCallsBefore = listSpy.mock.calls.filter(
      ([query]) => query?.state !== undefined,
    ).length;
    expect(stateCallsBefore).toBe(5);

    const nav = screen.getByRole("navigation", { name: "Workspace" });
    fireEvent.click(within(nav).getByRole("button", { name: "Active runs" }));
    await screen.findByRole("heading", { level: 1, name: "Active runs" });
    const table = await screen.findByRole("table", { name: "Active runs" });
    expect(within(table).getByText(fixtureRunSummary.site_name)).toBeTruthy();
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 60));
    });
    const stateCallsAfter = listSpy.mock.calls.filter(
      ([query]) => query?.state !== undefined,
    ).length;
    expect(stateCallsAfter).toBe(stateCallsBefore);
  });

  it("refreshes active runs after Retry live updates succeeds following an initial subscription failure", async () => {
    const api = new MockApi();
    const originalSubscribe = api.subscribeEvents.bind(api);
    let subscribeCalls = 0;
    vi.spyOn(api, "subscribeEvents").mockImplementation((handler) => {
      subscribeCalls += 1;
      if (subscribeCalls === 1) {
        return Promise.reject("Command subscribe_events not found");
      }
      return originalSubscribe(handler);
    });
    const retryRun = makeRun({
      run_id: "run-after-resubscribe",
      site_name: "After Resubscribe Site",
      state: "queued",
      batch_id: "batch-resubscribe",
      created_at: "2026-01-15T12:30:00.000Z",
    });
    let includeRun = false;
    const listSpy = vi
      .spyOn(api, "listRuns")
      .mockImplementation(async (query?: ListRunsQuery): Promise<RunPage> => {
        if (!query?.state) {
          return { items: [], next_cursor: null };
        }
        if (includeRun && query.state === "queued") {
          return { items: [retryRun], next_cursor: null };
        }
        return { items: [], next_cursor: null };
      });
    renderAt(api, "#/active");

    expect(await screen.findByText("Live updates are unavailable")).toBeTruthy();
    expect(
      await screen.findByRole("heading", { level: 3, name: "No active runs" }),
    ).toBeTruthy();
    const stateCallsBefore = listSpy.mock.calls.filter(
      ([query]) => query?.state !== undefined,
    ).length;
    expect(stateCallsBefore).toBe(5);

    includeRun = true;
    fireEvent.click(
      screen.getByRole("button", { name: "Retry live updates" }),
    );
    expect(await screen.findByText("After Resubscribe Site")).toBeTruthy();
    await waitFor(() => {
      const stateCallsAfter = listSpy.mock.calls.filter(
        ([query]) => query?.state !== undefined,
      ).length;
      expect(stateCallsAfter).toBeGreaterThan(stateCallsBefore);
    });
    expect(
      await screen.findByRole("button", { name: "1 active run" }),
    ).toBeTruthy();
  });

  it("preserves newly started batch runs when a stale complete active snapshot arrives", () => {
    let state = appStoreReducer(initialAppStoreState, {
      type: "active_runs_query_started",
      requestId: 1,
    });
    const batchRun = makeRun({
      run_id: "run-new-batch",
      site_name: "New Batch Run",
      state: "queued",
      batch_id: "batch-new",
    });
    state = appStoreReducer(state, {
      type: "batch_started",
      batchId: "batch-new",
      runs: [batchRun],
      globalConcurrency: 4,
    });
    expect(state.runEpochs["run-new-batch"]).toBeGreaterThan(0);

    state = appStoreReducer(state, {
      type: "active_runs_loaded",
      requestId: 1,
      runs: [],
      complete: true,
    });
    expect(state.runs.some((run) => run.run_id === "run-new-batch")).toBe(true);
    expect(
      state.batches["batch-new"]?.runs.some(
        (run) => run.run_id === "run-new-batch",
      ),
    ).toBe(true);
  });

  it("does not let a stale complete active snapshot overwrite newer runs_refreshed progress", () => {
    let state = appStoreReducer(initialAppStoreState, {
      type: "run_snapshot_loaded",
      run: makeRun(
        {
          run_id: "run-refreshed-progress",
          site_name: "Refreshed Progress Site",
          state: "running",
        },
        { done: 1 },
      ),
    });
    state = appStoreReducer(state, {
      type: "active_runs_query_started",
      requestId: 1,
    });
    state = appStoreReducer(state, {
      type: "runs_refreshed",
      requestId: 1,
      runs: [
        makeRun(
          {
            run_id: "run-refreshed-progress",
            site_name: "Refreshed Progress Site",
            state: "running",
          },
          { done: 25 },
        ),
      ],
    });
    expect(
      state.runs.find((run) => run.run_id === "run-refreshed-progress")
        ?.progress.done,
    ).toBe(25);
    expect(state.runEpochs["run-refreshed-progress"]).toBeGreaterThan(1);

    state = appStoreReducer(state, {
      type: "active_runs_loaded",
      requestId: 1,
      runs: [
        makeRun(
          {
            run_id: "run-refreshed-progress",
            site_name: "Refreshed Progress Site",
            state: "running",
          },
          { done: 2 },
        ),
      ],
      complete: true,
    });
    expect(
      state.runs.find((run) => run.run_id === "run-refreshed-progress")
        ?.progress.done,
    ).toBe(25);
  });

  it("reconciles cached batch members and counts when a complete active snapshot removes stale runs", () => {
    const runA = makeRun({
      run_id: "run-cached-batch-a",
      site_name: "Cached Batch A",
      state: "running",
      batch_id: "batch-cached",
    });
    const runB = makeRun({
      run_id: "run-cached-batch-b",
      site_name: "Cached Batch B",
      state: "running",
      batch_id: "batch-cached",
    });
    let state = appStoreReducer(initialAppStoreState, {
      type: "batch_started",
      batchId: "batch-cached",
      runs: [runA, runB],
      globalConcurrency: 4,
    });
    expect(state.batches["batch-cached"]?.active_runs).toBe(2);
    expect(state.activeBatchId).toBe("batch-cached");

    state = appStoreReducer(state, {
      type: "active_runs_query_started",
      requestId: 1,
    });
    state = appStoreReducer(state, {
      type: "active_runs_loaded",
      requestId: 1,
      runs: [runB],
      complete: true,
    });
    expect(state.runs.some((run) => run.run_id === "run-cached-batch-a")).toBe(
      false,
    );
    const cachedAfterFirst = state.batches["batch-cached"];
    expect(
      cachedAfterFirst?.runs.some((run) => run.run_id === "run-cached-batch-a"),
    ).toBe(false);
    expect(
      cachedAfterFirst?.runs.some((run) => run.run_id === "run-cached-batch-b"),
    ).toBe(true);
    expect(cachedAfterFirst?.active_runs).toBe(1);
    expect(cachedAfterFirst?.total_runs).toBe(1);
    expect(state.activeBatchId).toBe("batch-cached");

    state = appStoreReducer(state, {
      type: "active_runs_query_started",
      requestId: 2,
    });
    state = appStoreReducer(state, {
      type: "active_runs_loaded",
      requestId: 2,
      runs: [],
      complete: true,
    });
    expect(state.runs.some((run) => run.run_id === "run-cached-batch-b")).toBe(
      false,
    );
    expect(state.batches["batch-cached"]?.runs).toHaveLength(0);
    expect(state.batches["batch-cached"]?.active_runs).toBe(0);
    expect(state.activeBatchId).toBeNull();
  });

  it("prefers a running duplicate summary over a paused duplicate with equal progress", async () => {
    const api = new MockApi();
    const paused = makeRun(
      {
        run_id: "run-paused-running-duplicate",
        site_name: "Paused Running Duplicate",
        state: "paused",
        pause_reason: "user",
      },
      { done: 4 },
    );
    const running = makeRun(
      {
        run_id: "run-paused-running-duplicate",
        site_name: "Paused Running Duplicate",
        state: "running",
        pause_reason: null,
      },
      { done: 4 },
    );
    vi.spyOn(api, "listRuns").mockImplementation(
      async (query?: ListRunsQuery): Promise<RunPage> => {
        if (!query?.state) {
          return { items: [], next_cursor: null };
        }
        if (query.state === "running") {
          return { items: [running], next_cursor: null };
        }
        if (query.state === "paused") {
          return { items: [paused], next_cursor: null };
        }
        return { items: [], next_cursor: null };
      },
    );
    renderView(api);

    const table = await screen.findByRole("table", { name: "Active runs" });
    await waitFor(() => {
      expect(within(table).getByText("Running")).toBeTruthy();
    });
    expect(within(table).queryByText("Paused")).toBeNull();
    expect(within(table).getAllByText("Paused Running Duplicate")).toHaveLength(
      1,
    );

    let state = appStoreReducer(initialAppStoreState, {
      type: "active_runs_query_started",
      requestId: 1,
    });
    state = appStoreReducer(state, {
      type: "active_runs_loaded",
      requestId: 1,
      runs: [paused, running],
      complete: true,
    });
    expect(
      state.runs.find(
        (run) => run.run_id === "run-paused-running-duplicate",
      )?.state,
    ).toBe("running");
  });

  it("tracks telemetry-only RunProgress changes as run mutations", () => {
    let state = appStoreReducer(initialAppStoreState, {
      type: "run_snapshot_loaded",
      run: makeRun({
        run_id: "run-telemetry-only",
        site_name: "Telemetry Site",
        state: "running",
      }),
    });
    const epochBefore = state.runEpochs["run-telemetry-only"];
    state = appStoreReducer(state, {
      type: "runs_refreshed",
      requestId: 1,
      runs: [
        makeRun(
          {
            run_id: "run-telemetry-only",
            site_name: "Telemetry Site",
            state: "running",
          },
          { downloaded_bytes: 1234, uploaded_bytes: 321, in_flight_requests: 2 },
        ),
      ],
    });
    const updated = state.runs.find(
      (run) => run.run_id === "run-telemetry-only",
    );
    expect(updated?.progress.downloaded_bytes).toBe(1234);
    expect(updated?.progress.uploaded_bytes).toBe(321);
    expect(updated?.progress.in_flight_requests).toBe(2);
    expect(state.runEpochs["run-telemetry-only"]).toBeGreaterThan(epochBefore);
  });

  it("queues one trailing active snapshot for requests during an in-flight query and coalesces same-tick callers", async () => {
    const api = new MockApi();
    const firstRun = makeRun({
      run_id: "run-snapshot-first",
      site_name: "First Snapshot Site",
      state: "running",
    });
    const secondRun = makeRun({
      run_id: "run-snapshot-second",
      site_name: "Second Snapshot Site",
      state: "running",
    });
    const thirdRun = makeRun({
      run_id: "run-snapshot-third",
      site_name: "Third Snapshot Site",
      state: "running",
    });
    let resolveFirst!: (page: RunPage) => void;
    let resolveSecond!: (page: RunPage) => void;
    let resolveThird!: (page: RunPage) => void;
    const firstDeferred = new Promise<RunPage>((resolve) => {
      resolveFirst = resolve;
    });
    const secondDeferred = new Promise<RunPage>((resolve) => {
      resolveSecond = resolve;
    });
    const thirdDeferred = new Promise<RunPage>((resolve) => {
      resolveThird = resolve;
    });
    let runningCalls = 0;
    vi.spyOn(api, "listRuns").mockImplementation(
      async (query?: ListRunsQuery): Promise<RunPage> => {
        if (!query?.state) {
          return { items: [], next_cursor: null };
        }
        if (query.state === "running") {
          runningCalls += 1;
          if (runningCalls === 1) return firstDeferred;
          if (runningCalls === 2) return secondDeferred;
          return thirdDeferred;
        }
        return { items: [], next_cursor: null };
      },
    );
    function RefreshProbe() {
      const { state, refreshActiveRuns } = useAppStore();
      return (
        <div>
          <span data-testid="sites">
            {state.runs
              .filter((run) => run.state === "running")
              .map((run) => run.site_name)
              .join(",")}
          </span>
          <button
            type="button"
            onClick={() => {
              void refreshActiveRuns();
              void refreshActiveRuns();
            }}
          >
            Refresh twice
          </button>
        </div>
      );
    }
    render(
      <Providers api={api}>
        <RefreshProbe />
      </Providers>,
    );
    await waitFor(() => {
      expect(runningCalls).toBe(1);
    });

    fireEvent.click(screen.getByRole("button", { name: "Refresh twice" }));
    await act(async () => {
      resolveFirst({ items: [firstRun], next_cursor: null });
    });
    await waitFor(() => {
      expect(runningCalls).toBe(2);
    });
    await act(async () => {
      resolveSecond({ items: [secondRun], next_cursor: null });
    });
    await waitFor(() => {
      expect(screen.getByTestId("sites").textContent).toBe(
        "Second Snapshot Site",
      );
    });
    expect(runningCalls).toBe(2);

    fireEvent.click(screen.getByRole("button", { name: "Refresh twice" }));
    await waitFor(() => {
      expect(runningCalls).toBe(3);
    });
    expect(runningCalls).toBe(3);
    await act(async () => {
      resolveThird({ items: [thirdRun], next_cursor: null });
    });
    await waitFor(() => {
      expect(screen.getByTestId("sites").textContent).toBe(
        "Third Snapshot Site",
      );
    });
    expect(runningCalls).toBe(3);
  });
});
