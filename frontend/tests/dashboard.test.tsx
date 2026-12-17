import { act, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it } from "vitest";
import { Providers } from "@/components/providers";
import { Dashboard } from "@/features/dashboard/Dashboard";
import {
  fixtureAppInfo,
  fixtureAppSettings,
  fixtureRunSummary,
} from "@/lib/ipc/fixtures";
import { MockApi } from "@/lib/ipc/mock-api";
import type { RunProgress, RunSummary } from "@/lib/ipc/types";
import { formatBytes } from "@/lib/format-bytes";
import {
  appStoreReducer,
  initialAppStoreState,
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

function dashboardTileValue(label: string): string {
  const labelNode = screen.getByText(label);
  const tile = labelNode.parentElement;
  if (!tile) {
    throw new Error(`No dashboard tile for ${label}`);
  }
  return (tile.textContent ?? "").replace(label, "").trim();
}

describe("Dashboard downloaded-this-session stat", () => {
  beforeEach(() => {
    window.history.replaceState(null, "", "/");
  });

  it("formats byte boundaries as B/KB/MB/GB", () => {
    expect(formatBytes(0)).toBe("0 B");
    expect(formatBytes(-5)).toBe("0 B");
    expect(formatBytes(Number.NaN)).toBe("0 B");
    expect(formatBytes(512)).toBe("512 B");
    expect(formatBytes(1023)).toBe("1023 B");
    expect(formatBytes(1024)).toBe("1.0 KB");
    expect(formatBytes(1536)).toBe("1.5 KB");
    expect(formatBytes(1024 * 1024)).toBe("1.0 MB");
    expect(formatBytes(1024 * 1024 * 1.5)).toBe("1.5 MB");
    expect(formatBytes(1024 * 1024 * 1024)).toBe("1.0 GB");
  });

  it("shows zero with helper copy and sums live progress bytes across runs without lowering on later zero/lower updates", async () => {
    const api = new MockApi();
    const runA = api.seedRun({
      run_id: "run-download-a",
      site_name: "Download A",
      state: "running",
      batch_id: "batch-download",
      progress: progress({ downloaded_bytes: 0 }),
    });
    const runB = api.seedRun({
      run_id: "run-download-b",
      site_name: "Download B",
      state: "running",
      batch_id: "batch-download",
      progress: progress({ downloaded_bytes: 0 }),
    });
    render(
      <Providers api={api}>
        <Dashboard />
      </Providers>,
    );
    await screen.findByRole("heading", { level: 1, name: "Dashboard" });
    await waitFor(() => {
      expect(dashboardTileValue("Downloaded this session")).toBe("0 B");
    });
    expect(
      screen.getByText(/counts decoded HTTP response bodies fetched by the crawler/),
    ).toBeTruthy();
    expect(
      screen.getByText(/browser-rendered document and asset traffic is excluded/),
    ).toBeTruthy();

    act(() => {
      api.emit({
        type: "run_progress",
        run_id: runA.run_id,
        seq: 1,
        state: "running",
        queued: 0,
        in_flight: 1,
        done: 1,
        failed: 0,
        skipped: 0,
        excluded: 0,
        pages_per_second: 1,
        active_hosts: 1,
        downloaded_bytes: 1500,
      });
      api.emit({
        type: "run_progress",
        run_id: runB.run_id,
        seq: 1,
        state: "running",
        queued: 0,
        in_flight: 1,
        done: 1,
        failed: 0,
        skipped: 0,
        excluded: 0,
        pages_per_second: 1,
        active_hosts: 1,
        downloaded_bytes: 2500,
      });
    });
    await waitFor(() => {
      expect(dashboardTileValue("Downloaded this session")).toBe("3.9 KB");
    });

    act(() => {
      api.emit({
        type: "run_progress",
        run_id: runA.run_id,
        seq: 2,
        state: "running",
        queued: 0,
        in_flight: 1,
        done: 2,
        failed: 0,
        skipped: 0,
        excluded: 0,
        pages_per_second: 1,
        active_hosts: 1,
        downloaded_bytes: 4000,
      });
    });
    await waitFor(() => {
      expect(dashboardTileValue("Downloaded this session")).toBe("6.3 KB");
    });

    act(() => {
      api.emit({
        type: "run_progress",
        run_id: runA.run_id,
        seq: 3,
        state: "running",
        queued: 0,
        in_flight: 1,
        done: 2,
        failed: 0,
        skipped: 0,
        excluded: 0,
        pages_per_second: 1,
        active_hosts: 1,
        downloaded_bytes: 1000,
      });
    });
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    expect(dashboardTileValue("Downloaded this session")).toBe("6.3 KB");

    act(() => {
      api.emit({
        type: "run_finished",
        run_id: runA.run_id,
        seq: 4,
        state: "completed",
        output_dir: "C:\\Runs\\download-a",
        progress: progress({
          queued: 0,
          in_flight: 0,
          downloaded_bytes: 0,
        }),
      });
    });
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    expect(dashboardTileValue("Downloaded this session")).toBe("6.3 KB");
  });

  it("keeps max downloaded bytes across snapshots, active queries, and zero stored refreshes", () => {
    const base = makeRun({ run_id: "run-telemetry-max" }, { downloaded_bytes: 0 });
    let state = appStoreReducer(initialAppStoreState, {
      type: "snapshot_loaded",
      appInfo: fixtureAppInfo,
      settings: fixtureAppSettings,
      sites: [],
      patternSets: [],
      patternSetsError: null,
      patternSetsBaseRevision: 0,
      runs: [
        makeRun(
          { run_id: "run-telemetry-max", state: "running" },
          { downloaded_bytes: 1024 },
        ),
      ],
    });
    expect(state.sessionDownloadedBytes["run-telemetry-max"]).toBe(1024);

    state = appStoreReducer(state, {
      type: "run_snapshot_loaded",
      run: { ...base, state: "running", progress: { ...base.progress, downloaded_bytes: 512 } },
    });
    expect(state.sessionDownloadedBytes["run-telemetry-max"]).toBe(1024);

    state = appStoreReducer(state, {
      type: "run_snapshot_loaded",
      run: { ...base, state: "running", progress: { ...base.progress, downloaded_bytes: 2048 } },
    });
    expect(state.sessionDownloadedBytes["run-telemetry-max"]).toBe(2048);

    state = appStoreReducer(state, {
      type: "runs_refreshed",
      requestId: 1,
      baseEpochs: state.runEpochs,
      runs: [
        {
          ...base,
          state: "completed",
          progress: { ...base.progress, downloaded_bytes: 0 },
        },
      ],
    });
    expect(state.sessionDownloadedBytes["run-telemetry-max"]).toBe(2048);

    state = appStoreReducer(state, {
      type: "active_runs_query_started",
      requestId: 1,
    });
    state = appStoreReducer(state, {
      type: "active_runs_loaded",
      requestId: 1,
      complete: true,
      runs: [
        {
          ...base,
          state: "running",
          progress: { ...base.progress, downloaded_bytes: 4096 },
        },
      ],
    });
    expect(state.sessionDownloadedBytes["run-telemetry-max"]).toBe(4096);

    state = appStoreReducer(state, {
      type: "event_received",
      event: {
        type: "run_progress",
        run_id: "run-telemetry-max",
        seq: 1,
        state: "running",
        queued: 0,
        in_flight: 1,
        done: 1,
        failed: 0,
        skipped: 0,
        excluded: 0,
        pages_per_second: 1,
        active_hosts: 1,
        downloaded_bytes: 4096,
      },
    });
    expect(state.sessionDownloadedBytes["run-telemetry-max"]).toBe(4096);
  });
});
