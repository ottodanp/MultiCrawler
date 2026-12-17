import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { AppShell } from "@/components/app-shell";
import { Providers } from "@/components/providers";
import {
  fixtureRunIds,
  fixtureRunProgress,
  fixtureRunSummary,
  fixtureSiteDocs,
} from "@/lib/ipc/fixtures";
import { MockApi } from "@/lib/ipc/mock-api";
import type { AppEvent, LogEntry, SiteSummary } from "@/lib/ipc/types";
import {
  appStoreReducer,
  describeError,
  initialAppStoreState,
  selectRunLogs,
  useAppStore,
} from "@/lib/store/app-store";
import { LOG_RING_CAPACITY } from "@/lib/store/event-reducer";

function logEntry(seq: number): LogEntry {
  return {
    seq,
    at: `2026-01-15T12:00:${String(seq % 60).padStart(2, "0")}.000Z`,
    level: "info",
    message: `line ${seq}`,
  };
}

describe("AppStore bootstrap", () => {
  beforeEach(() => {
    window.history.replaceState(null, "", "/");
  });

  it("loads app info, settings, and sites when optional Stage 3/4 commands reject (C1)", async () => {
    const api = new MockApi();
    vi.spyOn(api, "listPatternSets").mockRejectedValue(
      "Command list_pattern_sets not found",
    );
    vi.spyOn(api, "listRuns").mockRejectedValue(
      "Command list_runs not found",
    );
    window.history.replaceState(null, "", "#/settings");
    render(
      <Providers api={api}>
        <AppShell />
      </Providers>,
    );

    expect(
      await screen.findByText(/Output root: C:\\Users\\demo\\Documents\\MultiCrawler/),
    ).toBeTruthy();
    expect(screen.getByText(/Global concurrency: 8/)).toBeTruthy();
    expect(screen.queryByText("Could not load backend state")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Sites" }));
    expect(await screen.findByText(fixtureSiteDocs.name)).toBeTruthy();
  });

  it("still surfaces required command failures as a load error", async () => {
    const api = new MockApi();
    vi.spyOn(api, "listSites").mockRejectedValue({
      code: "storage_error",
      message: "app database unavailable",
      field: null,
    });
    render(
      <Providers api={api}>
        <AppShell />
      </Providers>,
    );

    expect(
      await screen.findByText("Could not load backend state"),
    ).toBeTruthy();
    expect(screen.getByText("app database unavailable")).toBeTruthy();
  });

  it("buffers events until the initial snapshot resolves and replays terminal events", async () => {
    const api = new MockApi();
    let resolveSites!: (sites: SiteSummary[]) => void;
    vi.spyOn(api, "listSites").mockImplementationOnce(
      () =>
        new Promise<SiteSummary[]>((resolve) => {
          resolveSites = resolve;
        }),
    );
    function Probe() {
      const { state } = useAppStore();
      const run = state.runs.find(
        (candidate) => candidate.run_id === fixtureRunIds.primary,
      );
      return <div data-testid="run-state">{run?.state ?? "missing"}</div>;
    }
    render(
      <Providers api={api}>
        <Probe />
      </Providers>,
    );

    // The terminal event arrives before the snapshot resolves; the stale
    // snapshot still says "running".
    act(() => {
      api.emit({
        type: "run_finished",
        run_id: fixtureRunIds.primary,
        seq: 7,
        state: "completed",
        output_dir: "C:\\runs\\done",
        progress: { ...fixtureRunProgress, queued: 0 },
      });
    });
    expect(screen.getByTestId("run-state").textContent).toBe("missing");

    await act(async () => {
      resolveSites([fixtureSiteDocs]);
    });
    await waitFor(() => {
      expect(screen.getByTestId("run-state").textContent).toBe("completed");
    });
  });

  it("replays buffered events in seq order before applying later live events", async () => {
    const api = new MockApi();
    let resolveSites!: (sites: SiteSummary[]) => void;
    vi.spyOn(api, "listSites").mockImplementationOnce(
      () =>
        new Promise<SiteSummary[]>((resolve) => {
          resolveSites = resolve;
        }),
    );
    function Probe() {
      const { state } = useAppStore();
      const run = state.runs.find(
        (candidate) => candidate.run_id === fixtureRunIds.primary,
      );
      return (
        <div data-testid="probe">
          {run?.state ?? "missing"}:{run?.progress.done ?? 0}
        </div>
      );
    }
    render(
      <Providers api={api}>
        <Probe />
      </Providers>,
    );

    const progressEvent: AppEvent = {
      type: "run_progress",
      run_id: fixtureRunIds.primary,
      seq: 5,
      state: "running",
      queued: 0,
      in_flight: 0,
      done: 12,
      failed: 0,
      skipped: 0,
      excluded: 0,
      pages_per_second: null,
      active_hosts: 1,
    };
    const finishedEvent: AppEvent = {
      type: "run_finished",
      run_id: fixtureRunIds.primary,
      seq: 6,
      state: "completed",
      output_dir: "C:\\runs\\done",
      progress: { ...fixtureRunProgress, queued: 0, done: 12 },
    };
    act(() => {
      // Deliberately emit out of order to prove replay sorts by seq.
      api.emit(finishedEvent);
      api.emit(progressEvent);
    });
    await act(async () => {
      resolveSites([fixtureSiteDocs]);
    });
    await waitFor(() => {
      expect(screen.getByTestId("probe").textContent).toBe("completed:12");
    });
  });

  it("exposes subscription failures and clears them after an awaited retry", async () => {
    const api = new MockApi();
    const subscribeSpy = vi
      .spyOn(api, "subscribeEvents")
      .mockRejectedValueOnce("Command subscribe_events not found");
    render(
      <Providers api={api}>
        <AppShell />
      </Providers>,
    );

    expect(
      await screen.findByText("Live updates are unavailable"),
    ).toBeTruthy();
    expect(
      screen.getByText(/Command subscribe_events not found/),
    ).toBeTruthy();

    subscribeSpy.mockRestore();
    fireEvent.click(
      screen.getByRole("button", { name: "Retry live updates" }),
    );
    await waitFor(() => {
      expect(screen.queryByText("Live updates are unavailable")).toBeNull();
    });
  });
});

describe("AppStore log retention", () => {
  it("retains explicitly loaded older pages alongside a full live ring", () => {
    const runId = fixtureRunSummary.run_id;
    const liveEntries = Array.from(
      { length: LOG_RING_CAPACITY + 1 },
      (_, index) => logEntry(1000 + index),
    );
    let state = appStoreReducer(initialAppStoreState, {
      type: "event_received",
      event: {
        type: "run_log",
        run_id: runId,
        seq: 1,
        entries: liveEntries,
      },
    });
    expect(state.runLogs[runId]).toHaveLength(LOG_RING_CAPACITY);
    expect(state.runLogs[runId]?.[0]?.seq).toBe(1001);

    state = appStoreReducer(state, {
      type: "run_log_page_loaded",
      runId,
      items: [logEntry(1), logEntry(2)],
      nextCursor: "logs:1",
    });
    const combined = selectRunLogs(state, runId);
    expect(combined.some((entry) => entry.seq === 1)).toBe(true);
    expect(combined.some((entry) => entry.seq === 2)).toBe(true);
    expect(combined.at(-1)?.seq).toBe(1000 + LOG_RING_CAPACITY);

    // More live events must not evict the explicitly loaded older page.
    state = appStoreReducer(state, {
      type: "event_received",
      event: {
        type: "run_log",
        run_id: runId,
        seq: 2,
        entries: Array.from({ length: 10 }, (_, index) =>
          logEntry(2000 + index),
        ),
      },
    });
    const afterLive = selectRunLogs(state, runId);
    expect(afterLive.some((entry) => entry.seq === 1)).toBe(true);
    expect(afterLive.at(-1)?.seq).toBe(2009);
  });
});

describe("describeError", () => {
  it("handles plain-string Tauri command and deserialization errors", () => {
    expect(describeError("Command list_runs not found")).toBe(
      "Command list_runs not found",
    );
    expect(
      describeError("invalid args `siteId` for command `start_run`: missing field"),
    ).toBe("invalid args `siteId` for command `start_run`: missing field");
    expect(describeError("   ")).toBe("Unexpected backend error");
    expect(describeError({ code: "not_found", message: "Run missing", field: null })).toBe(
      "Run missing",
    );
  });
});
