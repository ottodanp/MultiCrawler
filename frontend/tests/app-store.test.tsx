import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { AppShell } from "@/components/app-shell";
import { Providers } from "@/components/providers";
import {
  fixtureAppInfo,
  fixtureAppSettings,
  fixturePatternSet,
  fixtureRunIds,
  fixtureRunProgress,
  fixtureRunSummary,
  fixtureSiteDocs,
} from "@/lib/ipc/fixtures";
import type { PendingVerification } from "@/lib/ipc/types";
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

    const outputRoot = (await screen.findByLabelText(
      "Output root",
    )) as HTMLInputElement;
    expect(outputRoot.value).toBe(fixtureAppSettings.output_root);
    expect(
      (screen.getByLabelText("Global concurrency") as HTMLInputElement).value,
    ).toBe(String(fixtureAppSettings.global_concurrency));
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
    expect(fixtureAppInfo.schema_version).toBe(3);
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

  it("repairs a run paused/completed while disconnected on retry live updates", async () => {
    const api = new MockApi();
    vi.spyOn(api, "subscribeEvents").mockRejectedValueOnce(
      "Command subscribe_events not found",
    );
    function Probe() {
      const { state, resubscribeEvents } = useAppStore();
      const run = state.runs.find(
        (candidate) => candidate.run_id === fixtureRunIds.primary,
      );
      return (
        <div>
          <span data-testid="state">{run?.state ?? "missing"}</span>
          <span data-testid="pause">{run?.pause_reason ?? ""}</span>
          <span data-testid="error-summary">{run?.error_summary ?? ""}</span>
          <button
            type="button"
            onClick={() => {
              void resubscribeEvents();
            }}
          >
            Retry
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

    // No live subscription is active, so the store misses this event while the
    // mock backend's authoritative state advances.
    act(() => {
      api.emit({
        type: "run_state_changed",
        run_id: fixtureRunIds.primary,
        seq: 10,
        state: "paused",
        at: "2026-01-15T12:20:00.000Z",
        pause_reason: "storage_error",
        error_summary: "disk full",
      });
    });
    expect(screen.getByTestId("state").textContent).toBe("running");

    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    await waitFor(() => {
      expect(screen.getByTestId("state").textContent).toBe("paused");
    });
    expect(screen.getByTestId("pause").textContent).toBe("storage_error");
    expect(screen.getByTestId("error-summary").textContent).toBe("disk full");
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

  const pendingLogin: PendingVerification = {
    host: "login.example.test",
    origin: "https://login.example.test",
    attempt: 1,
    reason: "challenge",
  };

  function stateWithPrimaryRun(): ReturnType<typeof appStoreReducer> {
    return appStoreReducer(initialAppStoreState, {
      type: "snapshot_loaded",
      appInfo: fixtureAppInfo,
      settings: { output_root: "C:\\Runs", global_concurrency: 8 },
      sites: [fixtureSiteDocs],
      patternSets: [fixturePatternSet],
      patternSetsError: null,
      patternSetsBaseRevision: 0,
      runs: [structuredClone(fixtureRunSummary)],
    });
  }

  it("merges list_runs without resurrecting or attaching pending verification on completed runs", () => {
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
      requestId: 1,
      baseEpochs: {},
    });
    expect(state.runs[0]?.state).toBe("completed");

    state = appStoreReducer(state, {
      type: "runs_refreshed",
      requestId: 2,
      baseEpochs: state.runEpochs,
      runs: [
        {
          ...structuredClone(fixtureRunSummary),
          state: "running",
          progress: structuredClone(fixtureRunSummary.progress),
          pending_verification: pendingLogin,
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
    expect(kept?.pending_verification).toBeNull();
    expect(
      state.runs.some(
        (candidate) =>
          candidate.run_id === "0193f0c0-0000-7000-8000-000000000298",
      ),
    ).toBe(true);
    expect(state.runSeq).toEqual({});
  });

  it("drops pending verification from incoming terminal list_runs and promotes terminal state", () => {
    const runId = fixtureRunSummary.run_id;
    let state = stateWithPrimaryRun();
    const baseEpochs = state.runEpochs;
    state = appStoreReducer(state, {
      type: "runs_refreshed",
      requestId: 1,
      baseEpochs,
      runs: [
        {
          ...structuredClone(fixtureRunSummary),
          state: "completed",
          finished_at: "2026-01-15T12:10:00.000Z",
          output_dir: "C:\\Runs\\finished",
          progress: { ...structuredClone(fixtureRunProgress), done: 99 },
          pending_verification: pendingLogin,
        },
      ],
    });
    const run = state.runs.find((candidate) => candidate.run_id === runId);
    expect(run?.state).toBe("completed");
    expect(run?.progress.done).toBe(99);
    expect(run?.output_dir).toBe("C:\\Runs\\finished");
    expect(run?.finished_at).toBe("2026-01-15T12:10:00.000Z");
    expect(run?.pending_verification).toBeNull();
  });

  it("ignores a delayed list_runs response issued before verification_resolved", () => {
    const runId = fixtureRunSummary.run_id;
    let state = stateWithPrimaryRun();
    state = appStoreReducer(state, {
      type: "event_received",
      event: {
        type: "verification_required",
        run_id: runId,
        seq: 1,
        ...pendingLogin,
      },
    });
    const baseEpochs = state.runEpochs;
    expect(
      state.runs.find((candidate) => candidate.run_id === runId)
        ?.pending_verification?.host,
    ).toBe(pendingLogin.host);

    state = appStoreReducer(state, {
      type: "event_received",
      event: {
        type: "verification_resolved",
        run_id: runId,
        seq: 2,
        host: pendingLogin.host,
        outcome: "resumed",
      },
    });
    expect(
      state.runs.find((candidate) => candidate.run_id === runId)
        ?.pending_verification,
    ).toBeNull();

    state = appStoreReducer(state, {
      type: "runs_refreshed",
      requestId: 1,
      baseEpochs,
      runs: [
        {
          ...structuredClone(fixtureRunSummary),
          state: "awaiting_verification",
          pending_verification: pendingLogin,
        },
      ],
    });
    const run = state.runs.find((candidate) => candidate.run_id === runId);
    expect(run?.pending_verification).toBeNull();
    expect(run?.state).toBe("running");
  });

  it("drops excluded-host pending from list_runs even with fresh request epochs", () => {
    const runId = fixtureRunSummary.run_id;
    let state = stateWithPrimaryRun();
    state = appStoreReducer(state, {
      type: "host_excluded",
      runId,
      host: pendingLogin.host,
    });
    state = appStoreReducer(state, {
      type: "runs_refreshed",
      requestId: 1,
      baseEpochs: state.runEpochs,
      runs: [
        {
          ...structuredClone(fixtureRunSummary),
          state: "awaiting_verification",
          pending_verification: pendingLogin,
        },
      ],
    });
    const run = state.runs.find((candidate) => candidate.run_id === runId);
    expect(run?.pending_verification).toBeNull();
    expect(state.excludedHosts[runId]).toEqual([pendingLogin.host]);
  });

  it("applies overlapping refresh responses in request generation order", () => {
    const runId = fixtureRunSummary.run_id;
    let state = stateWithPrimaryRun();
    const baseEpochs = state.runEpochs;
    state = appStoreReducer(state, {
      type: "runs_refreshed",
      requestId: 2,
      baseEpochs,
      runs: [
        {
          ...structuredClone(fixtureRunSummary),
          progress: { ...structuredClone(fixtureRunProgress), done: 30 },
        },
      ],
    });
    expect(
      state.runs.find((candidate) => candidate.run_id === runId)?.progress.done,
    ).toBe(30);

    const afterOlder = appStoreReducer(state, {
      type: "runs_refreshed",
      requestId: 1,
      baseEpochs,
      runs: [
        {
          ...structuredClone(fixtureRunSummary),
          progress: { ...structuredClone(fixtureRunProgress), done: 5 },
        },
      ],
    });
    expect(afterOlder).toBe(state);

    const afterNewer = appStoreReducer(state, {
      type: "runs_refreshed",
      requestId: 3,
      baseEpochs,
      runs: [
        {
          ...structuredClone(fixtureRunSummary),
          progress: { ...structuredClone(fixtureRunProgress), done: 40 },
        },
      ],
    });
    expect(
      afterNewer.runs.find((candidate) => candidate.run_id === runId)?.progress
        .done,
    ).toBe(40);
  });

  it("repairs missed paused, resumed, and terminal fields from list_runs", () => {
    const runId = fixtureRunSummary.run_id;
    let state = stateWithPrimaryRun();

    state = appStoreReducer(state, {
      type: "runs_refreshed",
      requestId: 1,
      baseEpochs: state.runEpochs,
      runs: [
        {
          ...structuredClone(fixtureRunSummary),
          state: "paused",
          pause_reason: "storage_error",
          error_summary: "disk full",
          progress: { ...structuredClone(fixtureRunProgress), done: 20 },
          pending_verification: pendingLogin,
        },
      ],
    });
    let run = state.runs.find((candidate) => candidate.run_id === runId);
    expect(run?.state).toBe("paused");
    expect(run?.pause_reason).toBe("storage_error");
    expect(run?.error_summary).toBe("disk full");
    expect(run?.progress.done).toBe(20);
    expect(run?.pending_verification?.host).toBe(pendingLogin.host);

    state = appStoreReducer(state, {
      type: "runs_refreshed",
      requestId: 2,
      baseEpochs: state.runEpochs,
      runs: [
        {
          ...structuredClone(fixtureRunSummary),
          state: "running",
          pause_reason: null,
          error_summary: null,
          progress: { ...structuredClone(fixtureRunProgress), done: 30 },
          pending_verification: null,
        },
      ],
    });
    run = state.runs.find((candidate) => candidate.run_id === runId);
    expect(run?.state).toBe("running");
    expect(run?.pause_reason).toBeNull();
    expect(run?.error_summary).toBeNull();
    expect(run?.progress.done).toBe(30);
    expect(run?.pending_verification).toBeNull();

    state = appStoreReducer(state, {
      type: "runs_refreshed",
      requestId: 3,
      baseEpochs: state.runEpochs,
      runs: [
        {
          ...structuredClone(fixtureRunSummary),
          state: "completed",
          finished_at: "2026-01-15T12:30:00.000Z",
          output_dir: "C:\\Runs\\finished",
          progress: { ...structuredClone(fixtureRunProgress), done: 40 },
          pending_verification: pendingLogin,
        },
      ],
    });
    run = state.runs.find((candidate) => candidate.run_id === runId);
    expect(run?.state).toBe("completed");
    expect(run?.finished_at).toBe("2026-01-15T12:30:00.000Z");
    expect(run?.output_dir).toBe("C:\\Runs\\finished");
    expect(run?.progress.done).toBe(40);
    expect(run?.pending_verification).toBeNull();
  });

  it("does not let an older list_runs response overwrite a newer getRun snapshot", () => {
    const runId = fixtureRunSummary.run_id;
    let state = stateWithPrimaryRun();
    const baseEpochs = state.runEpochs;
    state = appStoreReducer(state, {
      type: "run_snapshot_loaded",
      run: {
        ...structuredClone(fixtureRunSummary),
        state: "paused",
        pause_reason: "user",
        progress: { ...structuredClone(fixtureRunProgress), done: 55 },
        pending_verification: pendingLogin,
      },
    });
    state = appStoreReducer(state, {
      type: "runs_refreshed",
      requestId: 1,
      baseEpochs,
      runs: [structuredClone(fixtureRunSummary)],
    });
    const run = state.runs.find((candidate) => candidate.run_id === runId);
    expect(run?.state).toBe("paused");
    expect(run?.pause_reason).toBe("user");
    expect(run?.progress.done).toBe(55);
    expect(run?.pending_verification?.host).toBe(pendingLogin.host);
  });

  it("clears stale outcomes and waiting state when a snapshot drops or changes the pending host", () => {
    const runId = fixtureRunSummary.run_id;
    let state = stateWithPrimaryRun();
    state = appStoreReducer(state, {
      type: "event_received",
      event: {
        type: "verification_required",
        run_id: runId,
        seq: 1,
        ...pendingLogin,
      },
    });
    state = appStoreReducer(state, {
      type: "event_received",
      event: {
        type: "verification_resolved",
        run_id: runId,
        seq: 2,
        host: pendingLogin.host,
        outcome: "failed",
      },
    });
    state = appStoreReducer(state, {
      type: "verification_waiting_started",
      runId,
      host: pendingLogin.host,
    });
    expect(state.verificationOutcomes[runId]?.[pendingLogin.host]?.outcome).toBe(
      "failed",
    );

    state = appStoreReducer(state, {
      type: "run_snapshot_loaded",
      run: {
        ...structuredClone(fixtureRunSummary),
        state: "running",
        pending_verification: null,
      },
    });
    expect(state.verificationOutcomes[runId]).toBeUndefined();
    expect(state.verificationWaiting[runId]).toBeUndefined();
    expect(
      state.runs.find((candidate) => candidate.run_id === runId)
        ?.pending_verification,
    ).toBeNull();

    state = appStoreReducer(state, {
      type: "event_received",
      event: {
        type: "verification_required",
        run_id: runId,
        seq: 3,
        ...pendingLogin,
      },
    });
    state = appStoreReducer(state, {
      type: "event_received",
      event: {
        type: "verification_resolved",
        run_id: runId,
        seq: 4,
        host: pendingLogin.host,
        outcome: "failed",
      },
    });
    state = appStoreReducer(state, {
      type: "verification_waiting_started",
      runId,
      host: pendingLogin.host,
    });
    const otherPending: PendingVerification = {
      host: "other.example.test",
      origin: "https://other.example.test",
      attempt: 2,
      reason: "login",
    };
    state = appStoreReducer(state, {
      type: "run_snapshot_loaded",
      run: {
        ...structuredClone(fixtureRunSummary),
        state: "awaiting_verification",
        pending_verification: otherPending,
      },
    });
    expect(state.verificationOutcomes[runId]).toBeUndefined();
    expect(state.verificationWaiting[runId]).toBeUndefined();
    expect(
      state.runs.find((candidate) => candidate.run_id === runId)
        ?.pending_verification?.host,
    ).toBe(otherPending.host);
  });

  it("ignores a query-origin getRun snapshot that resolves after verification_required", () => {
    const runId = fixtureRunSummary.run_id;
    let state = stateWithPrimaryRun();
    state = appStoreReducer(state, {
      type: "run_snapshot_query_started",
      requestId: 1,
      runId,
    });
    state = appStoreReducer(state, {
      type: "event_received",
      event: {
        type: "verification_required",
        run_id: runId,
        seq: 1,
        ...pendingLogin,
      },
    });
    const epochAfterEvent = state.runEpochs[runId];
    state = appStoreReducer(state, {
      type: "run_snapshot_loaded",
      requestId: 1,
      run: {
        ...structuredClone(fixtureRunSummary),
        state: "running",
        pending_verification: null,
      },
    });
    expect(
      state.runs.find((candidate) => candidate.run_id === runId)
        ?.pending_verification?.host,
    ).toBe(pendingLogin.host);
    expect(state.runEpochs[runId]).toBe(epochAfterEvent);
    expect(state.runSnapshotQueryBases[1]).toBeUndefined();
  });

  it("ignores a query-origin getRun snapshot that resolves after verification_resolved(failed)", () => {
    const runId = fixtureRunSummary.run_id;
    let state = stateWithPrimaryRun();
    state = appStoreReducer(state, {
      type: "event_received",
      event: {
        type: "verification_required",
        run_id: runId,
        seq: 1,
        ...pendingLogin,
      },
    });
    state = appStoreReducer(state, {
      type: "run_snapshot_query_started",
      requestId: 2,
      runId,
    });
    state = appStoreReducer(state, {
      type: "event_received",
      event: {
        type: "verification_resolved",
        run_id: runId,
        seq: 2,
        host: pendingLogin.host,
        outcome: "failed",
      },
    });
    state = appStoreReducer(state, {
      type: "verification_waiting_started",
      runId,
      host: pendingLogin.host,
    });
    const epochAfterEvents = state.runEpochs[runId];
    state = appStoreReducer(state, {
      type: "run_snapshot_loaded",
      requestId: 2,
      run: {
        ...structuredClone(fixtureRunSummary),
        state: "running",
        pending_verification: null,
      },
    });
    const run = state.runs.find((candidate) => candidate.run_id === runId);
    expect(run?.pending_verification?.host).toBe(pendingLogin.host);
    expect(state.verificationOutcomes[runId]?.[pendingLogin.host]?.outcome).toBe(
      "failed",
    );
    expect(state.verificationWaiting[runId]).toBe(pendingLogin.host);
    expect(state.runEpochs[runId]).toBe(epochAfterEvents);
  });

  it("ignores a query-origin getRun snapshot that resolves after run_state_changed", () => {
    const runId = fixtureRunSummary.run_id;
    let state = stateWithPrimaryRun();
    state = appStoreReducer(state, {
      type: "run_snapshot_query_started",
      requestId: 3,
      runId,
    });
    state = appStoreReducer(state, {
      type: "event_received",
      event: {
        type: "run_state_changed",
        run_id: runId,
        seq: 5,
        state: "paused",
        at: "2026-01-15T12:20:00.000Z",
        pause_reason: "user",
        error_summary: null,
      },
    });
    const epochAfterEvent = state.runEpochs[runId];
    state = appStoreReducer(state, {
      type: "run_snapshot_loaded",
      requestId: 3,
      run: structuredClone(fixtureRunSummary),
    });
    const run = state.runs.find((candidate) => candidate.run_id === runId);
    expect(run?.state).toBe("paused");
    expect(run?.pause_reason).toBe("user");
    expect(state.runEpochs[runId]).toBe(epochAfterEvent);
  });

  it("applies normal query-origin snapshots and cleans up failed query baselines", () => {
    const runId = fixtureRunSummary.run_id;
    let state = stateWithPrimaryRun();
    state = appStoreReducer(state, {
      type: "run_snapshot_query_started",
      requestId: 4,
      runId,
    });
    expect(state.runSnapshotQueryBases[4]).toEqual({ runId, epoch: 1 });
    state = appStoreReducer(state, {
      type: "run_snapshot_query_failed",
      requestId: 4,
    });
    expect(state.runSnapshotQueryBases[4]).toBeUndefined();

    state = appStoreReducer(state, {
      type: "run_snapshot_query_started",
      requestId: 5,
      runId,
    });
    state = appStoreReducer(state, {
      type: "run_snapshot_loaded",
      requestId: 5,
      run: {
        ...structuredClone(fixtureRunSummary),
        state: "awaiting_verification",
        progress: { ...structuredClone(fixtureRunProgress), done: 77 },
        pending_verification: pendingLogin,
      },
    });
    const run = state.runs.find((candidate) => candidate.run_id === runId);
    expect(run?.state).toBe("awaiting_verification");
    expect(run?.progress.done).toBe(77);
    expect(run?.pending_verification?.host).toBe(pendingLogin.host);
    expect(state.runSnapshotQueryBases[5]).toBeUndefined();
    expect(state.runEpochs[runId]).toBe(2);
  });

  it("keeps command-origin snapshots authoritative without query fencing", () => {
    const runId = fixtureRunSummary.run_id;
    let state = stateWithPrimaryRun();
    state = appStoreReducer(state, {
      type: "event_received",
      event: {
        type: "run_state_changed",
        run_id: runId,
        seq: 5,
        state: "paused",
        at: "2026-01-15T12:20:00.000Z",
        pause_reason: "user",
        error_summary: null,
      },
    });
    state = appStoreReducer(state, {
      type: "run_snapshot_loaded",
      run: {
        ...structuredClone(fixtureRunSummary),
        state: "completed",
        output_dir: "C:\\Runs\\command-finished",
        progress: { ...structuredClone(fixtureRunProgress), done: 88 },
        pending_verification: pendingLogin,
      },
    });
    const run = state.runs.find((candidate) => candidate.run_id === runId);
    expect(run?.state).toBe("completed");
    expect(run?.output_dir).toBe("C:\\Runs\\command-finished");
    expect(run?.progress.done).toBe(88);
    expect(run?.pending_verification).toBeNull();
    expect(state.runEpochs[runId]).toBe(3);
  });

  it("does not insert a stale list_runs summary over an event for an unknown run", () => {
    const unknownRunId = "0193f0c0-0000-7000-8000-000000000297";
    let state = stateWithPrimaryRun();
    state = appStoreReducer(state, {
      type: "runs_refresh_started",
      requestId: 1,
    });
    state = appStoreReducer(state, {
      type: "event_received",
      event: {
        type: "verification_required",
        run_id: unknownRunId,
        seq: 1,
        ...pendingLogin,
      },
    });
    state = appStoreReducer(state, {
      type: "runs_refreshed",
      requestId: 1,
      runs: [
        {
          ...structuredClone(fixtureRunSummary),
          run_id: unknownRunId,
          state: "running",
          pending_verification: null,
        },
      ],
    });
    expect(
      state.runs.some((candidate) => candidate.run_id === unknownRunId),
    ).toBe(false);

    state = appStoreReducer(state, {
      type: "runs_refresh_started",
      requestId: 2,
    });
    state = appStoreReducer(state, {
      type: "runs_refreshed",
      requestId: 2,
      runs: [
        {
          ...structuredClone(fixtureRunSummary),
          run_id: unknownRunId,
          state: "awaiting_verification",
          pending_verification: pendingLogin,
        },
      ],
    });
    expect(
      state.runs.find((candidate) => candidate.run_id === unknownRunId)
        ?.pending_verification?.host,
    ).toBe(pendingLogin.host);
  });

  it("refreshes terminal metadata from terminal list_runs without allowing pending", () => {
    const runId = fixtureRunSummary.run_id;
    let state = stateWithPrimaryRun();
    state = appStoreReducer(state, {
      type: "event_received",
      event: {
        type: "run_finished",
        run_id: runId,
        seq: 7,
        state: "completed",
        output_dir: "C:\\Runs\\first",
        progress: { ...structuredClone(fixtureRunProgress), done: 40 },
      },
    });
    state = appStoreReducer(state, {
      type: "runs_refresh_started",
      requestId: 1,
    });
    state = appStoreReducer(state, {
      type: "runs_refreshed",
      requestId: 1,
      runs: [
        {
          ...structuredClone(fixtureRunSummary),
          state: "completed_with_errors",
          output_dir: "C:\\Runs\\final",
          finished_at: "2026-01-15T12:45:00.000Z",
          progress: { ...structuredClone(fixtureRunProgress), done: 50 },
          pending_verification: pendingLogin,
        },
      ],
    });
    const run = state.runs.find((candidate) => candidate.run_id === runId);
    expect(run?.state).toBe("completed_with_errors");
    expect(run?.output_dir).toBe("C:\\Runs\\final");
    expect(run?.finished_at).toBe("2026-01-15T12:45:00.000Z");
    expect(run?.progress.done).toBe(50);
    expect(run?.pending_verification).toBeNull();
  });
});

describe("AppStore Stage 4 batch state", () => {
  it("tracks batch_started summaries, settings concurrency, and the active batch shortcut", () => {
    const runA = {
      ...structuredClone(fixtureRunSummary),
      run_id: "run-batch-a",
      batch_id: "batch-a",
      state: "queued" as const,
    };
    const runB = {
      ...structuredClone(fixtureRunSummary),
      run_id: "run-batch-b",
      batch_id: "batch-a",
      state: "queued" as const,
    };
    let state = appStoreReducer(initialAppStoreState, {
      type: "batch_started",
      batchId: "batch-a",
      runs: [runA, runB],
      globalConcurrency: 6,
    });
    expect(state.batches["batch-a"]).toMatchObject({
      total_runs: 2,
      active_runs: 2,
      queued_runs: 2,
      completed_runs: 0,
      failed_runs: 0,
      global_concurrency: 6,
    });
    expect(state.activeBatchId).toBe("batch-a");
    expect(state.settings).toBeNull();

    state = appStoreReducer(state, {
      type: "event_received",
      event: {
        type: "batch_progress",
        batch_id: "batch-a",
        total_runs: 2,
        active_runs: 1,
        queued_runs: 0,
        completed_runs: 1,
        failed_runs: 0,
      },
    });
    expect(state.batches["batch-a"]).toMatchObject({
      active_runs: 1,
      queued_runs: 0,
      completed_runs: 1,
    });
    expect(state.activeBatchId).toBe("batch-a");

    state = appStoreReducer(state, {
      type: "batch_loaded",
      batch: {
        ...state.batches["batch-a"]!,
        active_runs: 0,
        completed_runs: 2,
        runs: [
          { ...runA, state: "completed" },
          { ...runB, state: "completed" },
        ],
      },
    });
    expect(state.batches["batch-a"]?.active_runs).toBe(0);
    expect(state.activeBatchId).toBeNull();
  });

  it("syncs cached batch member rows and counts from run events and snapshots", () => {
    const runA = {
      ...structuredClone(fixtureRunSummary),
      run_id: "run-sync-a",
      batch_id: "batch-sync",
      state: "queued" as const,
      progress: {
        ...structuredClone(fixtureRunProgress),
        queued: 1,
        in_flight: 0,
        done: 0,
      },
    };
    const runB = {
      ...structuredClone(fixtureRunSummary),
      run_id: "run-sync-b",
      batch_id: "batch-sync",
      state: "queued" as const,
      progress: {
        ...structuredClone(fixtureRunProgress),
        queued: 1,
        in_flight: 0,
        done: 0,
      },
    };
    let state = appStoreReducer(initialAppStoreState, {
      type: "batch_started",
      batchId: "batch-sync",
      runs: [runA, runB],
      globalConcurrency: 4,
    });
    state = appStoreReducer(state, {
      type: "event_received",
      event: {
        type: "run_progress",
        run_id: runA.run_id,
        seq: 1,
        state: "running",
        queued: 0,
        in_flight: 1,
        done: 5,
        failed: 0,
        skipped: 0,
        excluded: 0,
        pages_per_second: null,
        active_hosts: 1,
      },
    });
    let cached = state.batches["batch-sync"];
    expect(
      cached?.runs.find((run) => run.run_id === runA.run_id)?.progress.done,
    ).toBe(5);
    expect(cached?.active_runs).toBe(2);

    state = appStoreReducer(state, {
      type: "event_received",
      event: {
        type: "run_finished",
        run_id: runA.run_id,
        seq: 2,
        state: "completed",
        output_dir: "C:\\runs\\sync-a",
        progress: { ...structuredClone(fixtureRunProgress), done: 9 },
      },
    });
    cached = state.batches["batch-sync"];
    expect(
      cached?.runs.find((run) => run.run_id === runA.run_id)?.state,
    ).toBe("completed");
    expect(cached?.completed_runs).toBe(1);
    expect(cached?.active_runs).toBe(1);
    expect(state.activeBatchId).toBe("batch-sync");

    state = appStoreReducer(state, {
      type: "run_snapshot_loaded",
      run: {
        ...runB,
        state: "cancelled",
        finished_at: "2026-01-15T12:10:00.000Z",
      },
    });
    cached = state.batches["batch-sync"];
    expect(
      cached?.runs.find((run) => run.run_id === runB.run_id)?.state,
    ).toBe("cancelled");
    expect(cached?.active_runs).toBe(0);
    expect(state.activeBatchId).toBeNull();
  });

  it("derives a known active batch from snapshot runs for the shell shortcut", () => {
    const state = appStoreReducer(initialAppStoreState, {
      type: "snapshot_loaded",
      appInfo: fixtureAppInfo,
      settings: { output_root: "C:\\Runs", global_concurrency: 8 },
      sites: [fixtureSiteDocs],
      patternSets: [fixturePatternSet],
      patternSetsError: null,
      patternSetsBaseRevision: 0,
      runs: [structuredClone(fixtureRunSummary)],
    });
    expect(state.activeBatchId).toBe(fixtureRunSummary.batch_id);
  });

  it("clears or redirects an uncached snapshot-derived active batch when its run finishes", () => {
    const runA = {
      ...structuredClone(fixtureRunSummary),
      run_id: "uncached-run-a",
      batch_id: "uncached-batch-a",
      state: "running" as const,
    };
    const runB = {
      ...structuredClone(fixtureRunSummary),
      run_id: "uncached-run-b",
      batch_id: "uncached-batch-b",
      state: "paused" as const,
      pause_reason: "user" as const,
    };
    const loadSnapshot = appStoreReducer(initialAppStoreState, {
      type: "snapshot_loaded",
      appInfo: fixtureAppInfo,
      settings: { output_root: "C:\\Runs", global_concurrency: 8 },
      sites: [fixtureSiteDocs],
      patternSets: [fixturePatternSet],
      patternSetsError: null,
      patternSetsBaseRevision: 0,
      runs: [runA, runB],
    });
    expect(loadSnapshot.activeBatchId).toBe("uncached-batch-a");

    const afterFinished = appStoreReducer(loadSnapshot, {
      type: "event_received",
      event: {
        type: "run_finished",
        run_id: runA.run_id,
        seq: 1,
        state: "completed",
        output_dir: runA.output_dir,
        progress: structuredClone(fixtureRunProgress),
      },
    });
    expect(afterFinished.activeBatchId).toBe("uncached-batch-b");

    const afterOtherFinished = appStoreReducer(afterFinished, {
      type: "run_snapshot_loaded",
      run: {
        ...runB,
        state: "cancelled",
        pause_reason: null,
        finished_at: "2026-01-15T12:30:00.000Z",
      },
    });
    expect(afterOtherFinished.activeBatchId).toBeNull();

    const single = appStoreReducer(initialAppStoreState, {
      type: "snapshot_loaded",
      appInfo: fixtureAppInfo,
      settings: { output_root: "C:\\Runs", global_concurrency: 8 },
      sites: [fixtureSiteDocs],
      patternSets: [fixturePatternSet],
      patternSetsError: null,
      patternSetsBaseRevision: 0,
      runs: [runA],
    });
    expect(single.activeBatchId).toBe("uncached-batch-a");
    const refreshed = appStoreReducer(single, {
      type: "runs_refreshed",
      runs: [{ ...runA, state: "completed" }],
    });
    expect(refreshed.activeBatchId).toBeNull();
  });

  it("clears verification waiting when a command snapshot leaves awaiting_verification with the same host", () => {
    const runId = fixtureRunSummary.run_id;
    const pending = {
      host: "login.example.test",
      origin: "https://login.example.test",
      attempt: 1 as const,
      reason: "challenge" as const,
    };
    let state = appStoreReducer(initialAppStoreState, {
      type: "snapshot_loaded",
      appInfo: fixtureAppInfo,
      settings: { output_root: "C:\\Runs", global_concurrency: 8 },
      sites: [fixtureSiteDocs],
      patternSets: [fixturePatternSet],
      patternSetsError: null,
      patternSetsBaseRevision: 0,
      runs: [structuredClone(fixtureRunSummary)],
    });
    state = appStoreReducer(state, {
      type: "event_received",
      event: {
        type: "verification_required",
        run_id: runId,
        seq: 1,
        ...pending,
      },
    });
    state = appStoreReducer(state, {
      type: "verification_waiting_started",
      runId,
      host: pending.host,
    });
    // An awaiting snapshot keeps waiting.
    state = appStoreReducer(state, {
      type: "run_snapshot_loaded",
      run: {
        ...structuredClone(fixtureRunSummary),
        state: "awaiting_verification",
        pending_verification: pending,
      },
    });
    expect(state.verificationWaiting[runId]).toBe(pending.host);

    // Pause command snapshot keeps the same pending host but leaves awaiting.
    state = appStoreReducer(state, {
      type: "run_snapshot_loaded",
      run: {
        ...structuredClone(fixtureRunSummary),
        state: "paused",
        pause_reason: "user",
        pending_verification: pending,
      },
    });
    expect(state.verificationWaiting[runId]).toBeUndefined();

    state = appStoreReducer(state, {
      type: "verification_waiting_started",
      runId,
      host: pending.host,
    });
    state = appStoreReducer(state, {
      type: "run_snapshot_loaded",
      run: {
        ...structuredClone(fixtureRunSummary),
        state: "running",
        pending_verification: pending,
      },
    });
    expect(state.verificationWaiting[runId]).toBeUndefined();
  });

  it("fences stale batch snapshots against newer verification and run events and bumps accepted member epochs", () => {
    const runA = {
      ...structuredClone(fixtureRunSummary),
      run_id: "batch-fence-a",
      batch_id: "batch-fence",
      state: "running" as const,
    };
    const runB = {
      ...structuredClone(fixtureRunSummary),
      run_id: "batch-fence-b",
      batch_id: "batch-fence",
      state: "running" as const,
    };
    const pending = {
      host: "login.example.test",
      origin: "https://login.example.test",
      attempt: 1 as const,
      reason: "challenge" as const,
    };
    let state = appStoreReducer(initialAppStoreState, {
      type: "batch_started",
      batchId: "batch-fence",
      runs: [runA, runB],
      globalConcurrency: 8,
    });
    state = appStoreReducer(state, {
      type: "batch_query_started",
      requestId: 1,
      batchId: "batch-fence",
    });
    state = appStoreReducer(state, {
      type: "event_received",
      event: {
        type: "verification_required",
        run_id: runA.run_id,
        seq: 1,
        ...pending,
      },
    });
    state = appStoreReducer(state, {
      type: "event_received",
      event: {
        type: "verification_resolved",
        run_id: runA.run_id,
        seq: 2,
        host: pending.host,
        outcome: "failed",
      },
    });
    state = appStoreReducer(state, {
      type: "event_received",
      event: {
        type: "run_progress",
        run_id: runB.run_id,
        seq: 1,
        state: "running",
        queued: 0,
        in_flight: 1,
        done: 10,
        failed: 0,
        skipped: 0,
        excluded: 0,
        pages_per_second: null,
        active_hosts: 1,
      },
    });
    const epochA = state.runEpochs[runA.run_id];
    const epochB = state.runEpochs[runB.run_id];
    state = appStoreReducer(state, {
      type: "batch_loaded",
      requestId: 1,
      batch: {
        ...state.batches["batch-fence"]!,
        total_runs: 2,
        active_runs: 2,
        queued_runs: 2,
        completed_runs: 0,
        failed_runs: 0,
        runs: [
          { ...runA, progress: { ...runA.progress, done: 0 } },
          { ...runB, progress: { ...runB.progress, done: 0 } },
        ],
      },
    });
    const updatedA = state.runs.find((run) => run.run_id === runA.run_id);
    const updatedB = state.runs.find((run) => run.run_id === runB.run_id);
    expect(updatedA?.pending_verification?.host).toBe(pending.host);
    expect(
      state.verificationOutcomes[runA.run_id]?.[pending.host]?.outcome,
    ).toBe("failed");
    expect(updatedB?.progress.done).toBe(10);
    const cached = state.batches["batch-fence"];
    expect(
      cached?.runs.find((run) => run.run_id === runA.run_id)
        ?.pending_verification?.host,
    ).toBe(pending.host);
    expect(
      cached?.runs.find((run) => run.run_id === runB.run_id)?.progress.done,
    ).toBe(10);
    expect(state.runEpochs[runA.run_id]).toBe(epochA);
    expect(state.runEpochs[runB.run_id]).toBe(epochB);
    expect(state.batchQueryBases[1]).toBeUndefined();

    // An accepted batch snapshot merges changes and bumps member epochs so an
    // older get_run query baseline can no longer overwrite the batch state.
    let accepted = appStoreReducer(initialAppStoreState, {
      type: "batch_started",
      batchId: "batch-accept",
      runs: [
        { ...runA, run_id: "accept-a", batch_id: "batch-accept", state: "queued" },
      ],
      globalConcurrency: 4,
    });
    accepted = appStoreReducer(accepted, {
      type: "run_snapshot_query_started",
      requestId: 10,
      runId: "accept-a",
    });
    accepted = appStoreReducer(accepted, {
      type: "batch_query_started",
      requestId: 2,
      batchId: "batch-accept",
    });
    accepted = appStoreReducer(accepted, {
      type: "batch_loaded",
      requestId: 2,
      batch: {
        ...accepted.batches["batch-accept"]!,
        active_runs: 1,
        queued_runs: 0,
        runs: [
          {
            ...runA,
            run_id: "accept-a",
            batch_id: "batch-accept",
            state: "running",
            progress: { ...runA.progress, done: 44, queued: 0 },
            pending_verification: pending,
          },
        ],
      },
    });
    expect(accepted.runEpochs["accept-a"]).toBe(2);
    expect(
      accepted.runs.find((run) => run.run_id === "accept-a")?.progress.done,
    ).toBe(44);
    accepted = appStoreReducer(accepted, {
      type: "run_snapshot_loaded",
      requestId: 10,
      run: {
        ...runA,
        run_id: "accept-a",
        batch_id: "batch-accept",
        state: "queued",
        progress: { ...runA.progress, done: 0 },
        pending_verification: null,
      },
    });
    const stillRunning = accepted.runs.find(
      (run) => run.run_id === "accept-a",
    );
    expect(stillRunning?.state).toBe("running");
    expect(stillRunning?.progress.done).toBe(44);
    expect(stillRunning?.pending_verification?.host).toBe(pending.host);
  });

  it("fences stale batch_loaded against pause and resume command snapshots", () => {
    const run = {
      ...structuredClone(fixtureRunSummary),
      run_id: "cmd-batch-run",
      batch_id: "cmd-batch",
      state: "running" as const,
    };
    const pending = {
      host: "login.example.test",
      origin: "https://login.example.test",
      attempt: 1 as const,
      reason: "challenge" as const,
    };
    let state = appStoreReducer(initialAppStoreState, {
      type: "batch_started",
      batchId: "cmd-batch",
      runs: [run],
      globalConcurrency: 8,
    });
    state = appStoreReducer(state, {
      type: "batch_query_started",
      requestId: 3,
      batchId: "cmd-batch",
    });
    state = appStoreReducer(state, {
      type: "run_snapshot_loaded",
      run: {
        ...run,
        state: "paused",
        pause_reason: "user",
        pending_verification: pending,
      },
    });
    const pausedEpoch = state.runEpochs[run.run_id];
    state = appStoreReducer(state, {
      type: "batch_loaded",
      requestId: 3,
      batch: {
        ...state.batches["cmd-batch"]!,
        runs: [{ ...run, pending_verification: null }],
      },
    });
    expect(
      state.runs.find((candidate) => candidate.run_id === run.run_id)?.state,
    ).toBe("paused");
    expect(
      state.batches["cmd-batch"]?.runs.find(
        (candidate) => candidate.run_id === run.run_id,
      )?.state,
    ).toBe("paused");
    expect(state.runEpochs[run.run_id]).toBe(pausedEpoch);

    state = appStoreReducer(state, {
      type: "batch_query_started",
      requestId: 4,
      batchId: "cmd-batch",
    });
    state = appStoreReducer(state, {
      type: "run_snapshot_loaded",
      run: {
        ...run,
        state: "running",
        pause_reason: null,
        pending_verification: pending,
      },
    });
    const resumedEpoch = state.runEpochs[run.run_id];
    state = appStoreReducer(state, {
      type: "batch_loaded",
      requestId: 4,
      batch: {
        ...state.batches["cmd-batch"]!,
        runs: [
          {
            ...run,
            state: "paused",
            pause_reason: "user",
            pending_verification: pending,
          },
        ],
      },
    });
    expect(
      state.runs.find((candidate) => candidate.run_id === run.run_id)?.state,
    ).toBe("running");
    expect(
      state.batches["cmd-batch"]?.runs.find(
        (candidate) => candidate.run_id === run.run_id,
      )?.state,
    ).toBe("running");
    expect(state.runEpochs[run.run_id]).toBe(resumedEpoch);
  });

  it("ignores stale batch snapshots after batch_progress and applies overlapping get_batch in generation order", () => {
    const run = {
      ...structuredClone(fixtureRunSummary),
      run_id: "batch-order-run",
      batch_id: "batch-order",
      state: "running" as const,
    };
    let state = appStoreReducer(initialAppStoreState, {
      type: "batch_started",
      batchId: "batch-order",
      runs: [run],
      globalConcurrency: 8,
    });
    state = appStoreReducer(state, {
      type: "batch_query_started",
      requestId: 1,
      batchId: "batch-order",
    });
    state = appStoreReducer(state, {
      type: "event_received",
      event: {
        type: "batch_progress",
        batch_id: "batch-order",
        total_runs: 1,
        active_runs: 0,
        queued_runs: 0,
        completed_runs: 1,
        failed_runs: 0,
      },
    });
    state = appStoreReducer(state, {
      type: "batch_loaded",
      requestId: 1,
      batch: {
        ...state.batches["batch-order"]!,
        active_runs: 1,
        queued_runs: 1,
        completed_runs: 0,
        runs: [{ ...run, state: "queued" }],
      },
    });
    expect(state.batches["batch-order"]).toMatchObject({
      active_runs: 0,
      completed_runs: 1,
    });
    expect(state.batchQueryBases[1]).toBeUndefined();

    let overlapping = appStoreReducer(initialAppStoreState, {
      type: "batch_started",
      batchId: "batch-order",
      runs: [run],
      globalConcurrency: 8,
    });
    overlapping = appStoreReducer(overlapping, {
      type: "batch_query_started",
      requestId: 4,
      batchId: "batch-order",
    });
    overlapping = appStoreReducer(overlapping, {
      type: "batch_query_started",
      requestId: 5,
      batchId: "batch-order",
    });
    overlapping = appStoreReducer(overlapping, {
      type: "batch_loaded",
      requestId: 5,
      batch: {
        ...overlapping.batches["batch-order"]!,
        runs: [{ ...run, progress: { ...run.progress, done: 20 } }],
      },
    });
    overlapping = appStoreReducer(overlapping, {
      type: "batch_loaded",
      requestId: 4,
      batch: {
        ...overlapping.batches["batch-order"]!,
        runs: [{ ...run, progress: { ...run.progress, done: 10 } }],
      },
    });
    expect(
      overlapping.runs.find((candidate) => candidate.run_id === run.run_id)
        ?.progress.done,
    ).toBe(20);
    expect(overlapping.batchQueryBases[4]).toBeUndefined();
    expect(overlapping.batchQueryBases[5]).toBeUndefined();
    expect(overlapping.batchRefreshApplied["batch-order"]).toBe(5);

    overlapping = appStoreReducer(overlapping, {
      type: "batch_query_started",
      requestId: 6,
      batchId: "batch-order",
    });
    overlapping = appStoreReducer(overlapping, {
      type: "batch_query_failed",
      requestId: 6,
    });
    expect(overlapping.batchQueryBases[6]).toBeUndefined();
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
