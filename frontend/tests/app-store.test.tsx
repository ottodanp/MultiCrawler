import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { AppShell } from "@/components/app-shell";
import { Providers } from "@/components/providers";
import {
  fixtureAppInfo,
  fixturePatternSet,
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

  it("keeps events flowing and labels a resubscribe failure as retained while a previous subscription is active", async () => {
    const api = new MockApi();
    const originalSubscribe = api.subscribeEvents.bind(api);
    let callCount = 0;
    const subscribeSpy = vi
      .spyOn(api, "subscribeEvents")
      .mockImplementation((handler) => {
        callCount += 1;
        if (callCount === 2) {
          return Promise.reject("Command subscribe_events not found");
        }
        return originalSubscribe(handler);
      });
    function Probe() {
      const { state, resubscribeEvents } = useAppStore();
      const run = state.runs.find(
        (candidate) => candidate.run_id === fixtureRunIds.primary,
      );
      return (
        <div>
          <span data-testid="error">{state.subscriptionError ?? ""}</span>
          <span data-testid="retained">{String(state.subscriptionRetained)}</span>
          <span data-testid="state">{run?.state ?? "missing"}</span>
          <button
            type="button"
            onClick={() => {
              void resubscribeEvents();
            }}
          >
            Resubscribe
          </button>
        </div>
      );
    }
    render(
      <Providers api={api}>
        <Probe />
      </Providers>,
    );
    await waitFor(() => {
      expect(screen.getByTestId("state").textContent).toBe("running");
    });

    fireEvent.click(screen.getByRole("button", { name: "Resubscribe" }));
    await waitFor(() => {
      expect(screen.getByTestId("error").textContent).toBe(
        "Command subscribe_events not found",
      );
    });
    expect(screen.getByTestId("retained").textContent).toBe("true");

    act(() => {
      api.emit({
        type: "run_state_changed",
        run_id: fixtureRunIds.primary,
        seq: 20,
        state: "paused",
        at: "2026-01-15T12:20:00.000Z",
        pause_reason: "user",
        error_summary: null,
      });
    });
    expect(screen.getByTestId("state").textContent).toBe("paused");

    subscribeSpy.mockRestore();
    fireEvent.click(screen.getByRole("button", { name: "Resubscribe" }));
    await waitFor(() => {
      expect(screen.getByTestId("error").textContent).toBe("");
    });
    expect(screen.getByTestId("retained").textContent).toBe("false");
  });

  it("replays buffered run events in seq order around interleaved batch_progress", async () => {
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
      return (
        <div data-testid="log-seqs">
          {(state.runLogs[fixtureRunIds.primary] ?? [])
            .map((entry) => entry.seq)
            .join(",")}
        </div>
      );
    }
    render(
      <Providers api={api}>
        <Probe />
      </Providers>,
    );
    act(() => {
      api.emit({
        type: "run_log",
        run_id: fixtureRunIds.primary,
        seq: 5,
        entries: [logEntry(5)],
      });
      api.emit({
        type: "batch_progress",
        batch_id: fixtureRunIds.primary,
        total_runs: 1,
        active_runs: 1,
        queued_runs: 0,
        completed_runs: 0,
        failed_runs: 0,
      });
      api.emit({
        type: "run_log",
        run_id: fixtureRunIds.primary,
        seq: 3,
        entries: [logEntry(3)],
      });
    });
    await act(async () => {
      resolveSites([fixtureSiteDocs]);
    });
    await waitFor(() => {
      expect(screen.getByTestId("log-seqs").textContent).toBe("3,5");
    });
  });

  it("keeps app info versions numeric in fixtures", () => {
    expect(typeof fixtureAppInfo.contract_version).toBe("number");
    expect(fixtureAppInfo.contract_version).toBe(1);
    expect(typeof fixtureAppInfo.schema_version).toBe("number");
    expect(fixtureAppInfo.schema_version).toBe(2);
  });

  it("shows the retained-subscription banner when a resubscribe fails on a run route", async () => {
    const api = new MockApi();
    const originalSubscribe = api.subscribeEvents.bind(api);
    let callCount = 0;
    const subscribeSpy = vi
      .spyOn(api, "subscribeEvents")
      .mockImplementation((handler) => {
        callCount += 1;
        if (callCount === 2) {
          return Promise.reject("Command subscribe_events not found");
        }
        return originalSubscribe(handler);
      });
    window.history.replaceState(
      null,
      "",
      `#/runs/${fixtureRunIds.primary}/overview`,
    );
    render(
      <Providers api={api}>
        <AppShell />
      </Providers>,
    );

    expect(
      await screen.findByText("Live updates could not be refreshed"),
    ).toBeTruthy();
    expect(
      screen.getByText(/existing subscription remains active/),
    ).toBeTruthy();

    subscribeSpy.mockRestore();
    fireEvent.click(
      screen.getByRole("button", { name: "Retry live updates" }),
    );
    await waitFor(() => {
      expect(
        screen.queryByText("Live updates could not be refreshed"),
      ).toBeNull();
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

  it("does not rewind the older log cursor when a newest page is refreshed after older pages were loaded", () => {
    const runId = fixtureRunSummary.run_id;
    let state = appStoreReducer(initialAppStoreState, {
      type: "run_log_page_loaded",
      runId,
      items: [logEntry(3), logEntry(4), logEntry(5)],
      nextCursor: "logs:2",
    });
    state = appStoreReducer(state, {
      type: "run_log_page_loaded",
      runId,
      items: [logEntry(1), logEntry(2)],
      nextCursor: null,
      older: true,
    });
    expect(state.runLogCursors[runId]).toBeNull();
    state = appStoreReducer(state, {
      type: "run_log_page_loaded",
      runId,
      items: [logEntry(5), logEntry(6)],
      nextCursor: "logs:2",
    });
    expect(state.runLogCursors[runId]).toBeNull();
    expect(
      (state.runFetchedLogs[runId] ?? []).map((entry) => entry.seq),
    ).toEqual([1, 2, 3, 4, 5, 6]);
  });
});

describe("AppStore Stage 3 actions", () => {
  it("replaces, upserts, and deletes pattern sets", () => {
    let state = appStoreReducer(initialAppStoreState, {
      type: "pattern_sets_loaded",
      patternSets: [fixturePatternSet],
      baseRevision: 0,
    });
    expect(state.patternSets).toEqual([fixturePatternSet]);

    const updated = { ...fixturePatternSet, name: "Edited set" };
    state = appStoreReducer(state, {
      type: "pattern_set_saved",
      patternSet: updated,
    });
    expect(state.patternSets).toEqual([updated]);

    const added = {
      ...fixturePatternSet,
      pattern_set_id: "0193f0c0-0000-7000-8000-000000000199",
      name: "New set",
    };
    state = appStoreReducer(state, {
      type: "pattern_set_saved",
      patternSet: added,
    });
    expect(state.patternSets.map((set) => set.name)).toEqual([
      "New set",
      "Edited set",
    ]);

    state = appStoreReducer(state, {
      type: "pattern_set_deleted",
      patternSetId: added.pattern_set_id,
    });
    expect(state.patternSets).toEqual([updated]);
  });

  it("ignores stale pattern-set list responses and failures after a local mutation", () => {
    let state = appStoreReducer(initialAppStoreState, {
      type: "pattern_sets_loaded",
      patternSets: [fixturePatternSet],
      baseRevision: 0,
    });
    state = appStoreReducer(state, {
      type: "pattern_set_saved",
      patternSet: { ...fixturePatternSet, name: "Fresh set" },
    });
    const revision = state.patternSetsRevision;
    expect(revision).toBeGreaterThan(0);

    const staleLoad = appStoreReducer(state, {
      type: "pattern_sets_loaded",
      patternSets: [fixturePatternSet],
      baseRevision: 0,
    });
    expect(staleLoad).toBe(state);
    expect(staleLoad.patternSets[0]?.name).toBe("Fresh set");

    const staleFailure = appStoreReducer(state, {
      type: "pattern_sets_load_failed",
      message: "old request failed",
      baseRevision: 0,
    });
    expect(staleFailure).toBe(state);
    expect(staleFailure.patternSetsError).toBeNull();

    const freshLoad = appStoreReducer(staleLoad, {
      type: "pattern_sets_loaded",
      patternSets: [{ ...fixturePatternSet, name: "After reload" }],
      baseRevision: revision,
    });
    expect(freshLoad.patternSets[0]?.name).toBe("After reload");
    expect(freshLoad.patternSetsLoading).toBe(false);
  });

  it("records run_data_changed seq per kind and ignores stale events", () => {
    const runId = fixtureRunSummary.run_id;
    let state = appStoreReducer(initialAppStoreState, {
      type: "event_received",
      event: {
        type: "run_data_changed",
        run_id: runId,
        seq: 5,
        kinds: ["matches", "files"],
      },
    });
    expect(state.runDataSeq[runId]).toEqual({ matches: 5, files: 5 });

    const stale = appStoreReducer(state, {
      type: "event_received",
      event: {
        type: "run_data_changed",
        run_id: runId,
        seq: 4,
        kinds: ["matches"],
      },
    });
    expect(stale).toBe(state);

    state = appStoreReducer(state, {
      type: "event_received",
      event: {
        type: "run_data_changed",
        run_id: runId,
        seq: 6,
        kinds: ["files"],
      },
    });
    expect(state.runDataSeq[runId]).toEqual({ matches: 5, files: 6 });
  });
});

describe("AppStore Stage 4 verification state", () => {
  it("clears pending verification, outcomes, and waiting state for an excluded host only", () => {
    const runId = fixtureRunSummary.run_id;
    const otherRunId = "0193f0c0-0000-7000-8000-000000000299";
    const run = structuredClone(fixtureRunSummary);
    const otherRun = {
      ...structuredClone(fixtureRunSummary),
      run_id: otherRunId,
      site_id: "0193f0c0-0000-7000-8000-000000000098",
      site_name: "Other pending site",
    };
    let state = appStoreReducer(initialAppStoreState, {
      type: "snapshot_loaded",
      appInfo: fixtureAppInfo,
      settings: { output_root: "C:\\Runs", global_concurrency: 8 },
      sites: [fixtureSiteDocs],
      patternSets: [fixturePatternSet],
      patternSetsError: null,
      patternSetsBaseRevision: 0,
      runs: [run, otherRun],
    });
    state = appStoreReducer(state, {
      type: "event_received",
      event: {
        type: "verification_required",
        run_id: runId,
        seq: 1,
        host: "blog.example.test",
        origin: "https://blog.example.test",
        attempt: 2,
        reason: "login",
      },
    });
    state = appStoreReducer(state, {
      type: "event_received",
      event: {
        type: "verification_required",
        run_id: otherRunId,
        seq: 1,
        host: "other.example.test",
        origin: "https://other.example.test",
        attempt: 1,
        reason: "challenge",
      },
    });
    state = appStoreReducer(state, {
      type: "event_received",
      event: {
        type: "verification_resolved",
        run_id: runId,
        seq: 2,
        host: "blog.example.test",
        outcome: "failed",
      },
    });
    state = appStoreReducer(state, {
      type: "verification_waiting_started",
      runId,
      host: "blog.example.test",
    });
    expect(state.verificationWaiting[runId]).toBe("blog.example.test");
    expect(state.verificationOutcomes[runId]?.["blog.example.test"]?.outcome).toBe(
      "failed",
    );

    state = appStoreReducer(state, {
      type: "host_excluded",
      runId,
      host: "blog.example.test",
    });
    expect(
      state.runs.find((candidate) => candidate.run_id === runId)
        ?.pending_verification,
    ).toBeNull();
    expect(state.verificationOutcomes[runId]).toBeUndefined();
    expect(state.verificationWaiting[runId]).toBeUndefined();
    expect(
      state.runs.find((candidate) => candidate.run_id === otherRunId)
        ?.pending_verification?.host,
    ).toBe("other.example.test");

    state = appStoreReducer(state, {
      type: "event_received",
      event: {
        type: "verification_resolved",
        run_id: runId,
        seq: 3,
        host: "blog.example.test",
        outcome: "skipped",
      },
    });
    expect(state.verificationOutcomes[runId]).toBeUndefined();
    expect(state.runSeq[runId]).toBe(2);
  });

  it("repairs pending verification from list_runs without replacing newer run snapshots", () => {
    const runId = fixtureRunSummary.run_id;
    const completedSnapshot = {
      ...structuredClone(fixtureRunSummary),
      state: "completed" as const,
      progress: {
        ...structuredClone(fixtureRunSummary.progress),
        done: 42,
        queued: 0,
        in_flight: 0,
      },
      pending_verification: null,
    };
    let state = appStoreReducer(initialAppStoreState, {
      type: "runs_refreshed",
      runs: [completedSnapshot],
    });
    expect(state.runs[0]?.state).toBe("completed");

    state = appStoreReducer(state, {
      type: "runs_refreshed",
      runs: [
        {
          ...structuredClone(fixtureRunSummary),
          state: "running",
          progress: structuredClone(fixtureRunSummary.progress),
          pending_verification: {
            host: "login.example.test",
            origin: "https://login.example.test",
            attempt: 1,
            reason: "challenge",
          },
        },
        {
          ...structuredClone(fixtureRunSummary),
          run_id: "0193f0c0-0000-7000-8000-000000000298",
          pending_verification: null,
        },
      ],
    });
    const kept = state.runs.find((candidate) => candidate.run_id === runId);
    expect(kept?.state).toBe("completed");
    expect(kept?.progress.done).toBe(42);
    expect(kept?.pending_verification?.host).toBe("login.example.test");
    expect(
      state.runs.some(
        (candidate) =>
          candidate.run_id === "0193f0c0-0000-7000-8000-000000000298",
      ),
    ).toBe(true);
    expect(state.runSeq).toEqual({});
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
