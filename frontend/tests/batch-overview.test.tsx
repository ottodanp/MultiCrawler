import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { AppShell } from "@/components/app-shell";
import { Providers } from "@/components/providers";
import { fixtureRunProgress, fixtureSiteInput } from "@/lib/ipc/fixtures";
import { MockApi } from "@/lib/ipc/mock-api";
import type { BatchSummary, RunSummary } from "@/lib/ipc/types";

function tileValue(label: string): string {
  const labelNode = within(screen.getByRole("main")).getByText(label);
  const tile = labelNode.parentElement;
  if (!tile) {
    throw new Error(`No tile for ${label}`);
  }
  return tile.textContent ?? "";
}

async function saveSite(api: MockApi, name: string, rootUrl: string) {
  return api.saveSite({
    ...fixtureSiteInput,
    site_id: null,
    name,
    root_url: rootUrl,
  });
}

async function setupBatch(api: MockApi) {
  const alpha = await saveSite(api, "Alpha Site", "https://alpha.test/");
  const beta = await saveSite(api, "Beta Site", "https://beta.test/");
  const gamma = await saveSite(api, "Gamma Site", "https://gamma.test/");
  const delta = await saveSite(api, "Delta Site", "https://delta.test/");
  const batchA = await api.startBatch({
    site_ids: [alpha.site_id, beta.site_id],
    global_concurrency: 10,
  });
  const batchB = await api.startBatch({
    site_ids: [gamma.site_id, delta.site_id],
    global_concurrency: 4,
  });
  return { batchA, batchB };
}

function renderAt(api: MockApi, hash: string) {
  window.history.replaceState(null, "", hash);
  return render(
    <Providers api={api}>
      <AppShell />
    </Providers>,
  );
}

describe("Batch overview", () => {
  beforeEach(() => {
    window.history.replaceState(null, "", "/");
  });

  it("loads getBatch, shows header counts and member links, and reloads from the same hash", async () => {
    const api = new MockApi();
    const { batchA } = await setupBatch(api);
    const getBatchSpy = vi.spyOn(api, "getBatch");
    const view = renderAt(api, `#/batches/${batchA.batch_id}`);

    expect(
      await screen.findByRole("heading", { level: 1, name: "Batch overview" }),
    ).toBeTruthy();
    await waitFor(() => {
      expect(getBatchSpy).toHaveBeenCalledWith(batchA.batch_id);
    });
    expect(await screen.findByText("Global concurrency: 10")).toBeTruthy();
    await waitFor(() => {
      expect(tileValue("Total runs")).toContain("2");
      expect(tileValue("Active runs")).toContain("2");
      expect(tileValue("Queued runs")).toContain("2");
      expect(tileValue("Completed runs")).toContain("0");
      expect(tileValue("Failed runs")).toContain("0");
    });

    const alphaRow = screen.getByRole("group", {
      name: "Batch run Alpha Site",
    });
    expect(within(alphaRow).getByText("Queued")).toBeTruthy();
    expect(within(alphaRow).getByText(/Done 0/)).toBeTruthy();
    const alphaLink = within(alphaRow).getByRole("link", {
      name: "Open run",
    }) as HTMLAnchorElement;
    expect(alphaLink.getAttribute("href")).toBe(
      `#/runs/${batchA.runs[0]?.run_id}/overview`,
    );
    const betaRow = screen.getByRole("group", {
      name: "Batch run Beta Site",
    });
    const betaLink = within(betaRow).getByRole("link", {
      name: "Open run",
    }) as HTMLAnchorElement;
    expect(betaLink.getAttribute("href")).toBe(
      `#/runs/${batchA.runs[1]?.run_id}/overview`,
    );

    view.unmount();
    const callsBeforeReload = getBatchSpy.mock.calls.length;
    renderAt(api, `#/batches/${batchA.batch_id}`);
    expect(
      await screen.findByRole("heading", { level: 1, name: "Batch overview" }),
    ).toBeTruthy();
    await waitFor(() => {
      expect(getBatchSpy.mock.calls.length).toBeGreaterThan(callsBeforeReload);
    });
    expect(await screen.findByText("Global concurrency: 10")).toBeTruthy();
    expect(
      screen.getByRole("group", { name: "Batch run Alpha Site" }),
    ).toBeTruthy();
    expect(
      screen.getByRole("group", { name: "Batch run Beta Site" }),
    ).toBeTruthy();
  });

  it("applies batch_progress header counts and opens the active batch from the top-status shortcut", async () => {
    const api = new MockApi();
    const { batchA } = await setupBatch(api);
    renderAt(api, `#/batches/${batchA.batch_id}`);
    expect(
      await screen.findByRole("heading", { level: 1, name: "Batch overview" }),
    ).toBeTruthy();
    await waitFor(() => {
      expect(tileValue("Active runs")).toContain("2");
      expect(tileValue("Queued runs")).toContain("2");
    });

    act(() => {
      api.emit({
        type: "batch_progress",
        batch_id: batchA.batch_id,
        total_runs: 2,
        active_runs: 1,
        queued_runs: 0,
        completed_runs: 1,
        failed_runs: 0,
      });
    });
    await waitFor(() => {
      expect(tileValue("Active runs")).toContain("1");
      expect(tileValue("Queued runs")).toContain("0");
      expect(tileValue("Completed runs")).toContain("1");
    });

    const shortcut = await screen.findByRole("button", {
      name: "Open active batch",
    });
    fireEvent.click(screen.getByRole("button", { name: "Dashboard" }));
    await screen.findByRole("heading", { level: 1, name: "Dashboard" });
    expect(window.location.hash).toBe("#/");
    fireEvent.click(shortcut);
    await waitFor(() => {
      expect(window.location.hash).toBe(`#/batches/${batchA.batch_id}`);
    });
    expect(
      await screen.findByRole("heading", { level: 1, name: "Batch overview" }),
    ).toBeTruthy();
  });

  it("refreshes getBatch and member rows when a run finishes", async () => {
    const api = new MockApi();
    const { batchA } = await setupBatch(api);
    const getBatchSpy = vi.spyOn(api, "getBatch");
    renderAt(api, `#/batches/${batchA.batch_id}`);
    await screen.findByRole("heading", { level: 1, name: "Batch overview" });
    await waitFor(() => {
      expect(tileValue("Completed runs")).toContain("0");
    });
    const run = batchA.runs[0] as RunSummary;
    const callsBefore = getBatchSpy.mock.calls.length;

    act(() => {
      api.emit({
        type: "run_finished",
        run_id: run.run_id,
        seq: 1,
        state: "completed",
        output_dir: run.output_dir,
        progress: { ...fixtureRunProgress, queued: 0, in_flight: 0, done: 9 },
      });
    });

    await waitFor(() => {
      expect(getBatchSpy.mock.calls.length).toBeGreaterThan(callsBefore);
    });
    await waitFor(() => {
      expect(tileValue("Completed runs")).toContain("1");
      expect(tileValue("Active runs")).toContain("1");
    });
    const row = screen.getByRole("group", {
      name: "Batch run Alpha Site",
    });
    expect(await within(row).findByText("Completed")).toBeTruthy();
    expect(within(row).getByText(/Done 9/)).toBeTruthy();
  });

  it("keeps the visible batch and header unchanged when another batch updates", async () => {
    const api = new MockApi();
    const { batchA, batchB } = await setupBatch(api);
    const getBatchSpy = vi.spyOn(api, "getBatch");
    renderAt(api, `#/batches/${batchA.batch_id}`);
    await screen.findByRole("heading", { level: 1, name: "Batch overview" });
    await waitFor(() => {
      expect(tileValue("Active runs")).toContain("2");
      expect(tileValue("Queued runs")).toContain("2");
    });
    const callsBefore = getBatchSpy.mock.calls.length;

    act(() => {
      api.emit({
        type: "batch_progress",
        batch_id: batchB.batch_id,
        total_runs: 2,
        active_runs: 0,
        queued_runs: 0,
        completed_runs: 2,
        failed_runs: 0,
      });
    });
    act(() => {
      api.emit({
        type: "run_finished",
        run_id: batchB.runs[0]?.run_id ?? "",
        seq: 1,
        state: "completed",
        output_dir: batchB.runs[0]?.output_dir ?? "C:\\runs\\b",
        progress: { ...fixtureRunProgress, queued: 0, in_flight: 0, done: 4 },
      });
    });

    expect(window.location.hash).toBe(`#/batches/${batchA.batch_id}`);
    expect(tileValue("Active runs")).toContain("2");
    expect(tileValue("Queued runs")).toContain("2");
    expect(tileValue("Completed runs")).toContain("0");
    expect(
      screen.getByRole("group", { name: "Batch run Alpha Site" }),
    ).toBeTruthy();
    expect(
      screen.queryByRole("group", { name: "Batch run Gamma Site" }),
    ).toBeNull();
    expect(getBatchSpy.mock.calls.length).toBe(callsBefore);
  });

  it("fences a stale initial getBatch response against a verification event that arrives in flight", async () => {
    const api = new MockApi();
    const { batchA } = await setupBatch(api);
    const originalGetBatch = api.getBatch.bind(api);
    const staleBatch = await originalGetBatch(batchA.batch_id);
    const runA = batchA.runs[0] as RunSummary;
    let resolveBatch!: (batch: BatchSummary) => void;
    vi.spyOn(api, "getBatch")
      .mockImplementationOnce(
        () =>
          new Promise<BatchSummary>((resolve) => {
            resolveBatch = resolve;
          }),
      )
      .mockImplementation((batchId) => originalGetBatch(batchId));
    renderAt(api, `#/batches/${batchA.batch_id}`);
    await screen.findByRole("heading", { level: 1, name: "Batch overview" });
    await waitFor(() => {
      expect(api.getBatch).toHaveBeenCalled();
    });
    act(() => {
      api.emit({
        type: "verification_required",
        run_id: runA.run_id,
        seq: 1,
        host: "login.example.test",
        origin: "https://login.example.test",
        attempt: 1,
        reason: "challenge",
      });
    });
    expect(
      await screen.findByRole("button", { name: "Verification: 1 pending" }),
    ).toBeTruthy();

    await act(async () => {
      resolveBatch(staleBatch);
    });
    expect(await screen.findByText("Global concurrency: 10")).toBeTruthy();
    const row = screen.getByRole("group", {
      name: "Batch run Alpha Site",
    });
    expect(await within(row).findByText("Verification pending")).toBeTruthy();
    expect(
      screen.getByRole("button", { name: "Verification: 1 pending" }),
    ).toBeTruthy();
  });

  it("finishes the run_finished getBatch refresh despite concurrent sibling progress events", async () => {
    const api = new MockApi();
    const { batchA } = await setupBatch(api);
    const originalGetBatch = api.getBatch.bind(api);
    let calls = 0;
    let resolveRefresh!: (batch: BatchSummary) => void;
    vi.spyOn(api, "getBatch").mockImplementation((batchId) => {
      calls += 1;
      if (calls === 1) {
        return originalGetBatch(batchId);
      }
      return new Promise<BatchSummary>((resolve) => {
        resolveRefresh = resolve;
      });
    });
    renderAt(api, `#/batches/${batchA.batch_id}`);
    await screen.findByRole("heading", { level: 1, name: "Batch overview" });
    expect(await screen.findByText("Global concurrency: 10")).toBeTruthy();
    await waitFor(() => {
      expect(tileValue("Active runs")).toContain("2");
      expect(tileValue("Queued runs")).toContain("2");
    });
    const runA = batchA.runs[0] as RunSummary;
    const runB = batchA.runs[1] as RunSummary;

    act(() => {
      api.emit({
        type: "run_finished",
        run_id: runA.run_id,
        seq: 1,
        state: "completed",
        output_dir: runA.output_dir,
        progress: { ...fixtureRunProgress, queued: 0, in_flight: 0, done: 9 },
      });
    });
    await waitFor(() => {
      expect(calls).toBe(2);
    });
    act(() => {
      api.emit({
        type: "run_progress",
        run_id: runB.run_id,
        seq: 1,
        state: "running",
        queued: 1,
        in_flight: 1,
        done: 3,
        failed: 0,
        skipped: 0,
        excluded: 0,
        pages_per_second: null,
        active_hosts: 1,
      });
    });

    const fresh = await originalGetBatch(batchA.batch_id);
    fresh.global_concurrency = 77;
    const freshRunA = fresh.runs.find((run) => run.run_id === runA.run_id);
    if (freshRunA) {
      freshRunA.progress = { ...freshRunA.progress, done: 99 };
    }
    await act(async () => {
      resolveRefresh(fresh);
    });
    expect(await screen.findByText("Global concurrency: 77")).toBeTruthy();
    const row = screen.getByRole("group", {
      name: "Batch run Alpha Site",
    });
    expect(await within(row).findByText("Completed")).toBeTruthy();
    expect(within(row).getByText(/Done 99/)).toBeTruthy();
  });

  it("shows paused copy and Resume in paused member rows and handles missing batches", async () => {
    const api = new MockApi();
    const { batchA } = await setupBatch(api);
    const pausedRunId = batchA.runs[0]?.run_id ?? "";
    await api.pauseRun(pausedRunId);
    const view = renderAt(api, `#/batches/${batchA.batch_id}`);
    expect(
      await screen.findByRole("heading", { level: 1, name: "Batch overview" }),
    ).toBeTruthy();
    const row = await screen.findByRole("group", {
      name: "Batch run Alpha Site",
    });
    expect(within(row).getByText("Paused by you")).toBeTruthy();
    expect(within(row).getByRole("button", { name: "Resume" })).toBeTruthy();
    expect(within(row).getByText("Paused")).toBeTruthy();
    view.unmount();

    renderAt(api, "#/batches/does-not-exist");
    expect(
      await screen.findByText("Could not load batch"),
    ).toBeTruthy();
    expect(
      await screen.findByText("Batch not found: does-not-exist"),
    ).toBeTruthy();
    expect(screen.getByRole("button", { name: "Retry" })).toBeTruthy();
  });
});
