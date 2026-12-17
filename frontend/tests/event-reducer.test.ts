import { describe, expect, it } from "vitest";
import { fixtureRunSummary } from "@/lib/ipc/fixtures";
import type {
  LogEntry,
  RunLogEvent,
  RunProgressEvent,
  RunStateChangedEvent,
  RunSummary,
} from "@/lib/ipc/types";
import {
  applyAppEvent,
  eventReducer,
  LOG_RING_CAPACITY,
  mergeLogEntries,
  type EventReducerState,
} from "@/lib/store/event-reducer";

function makeRun(overrides: Partial<RunSummary> = {}): RunSummary {
  return {
    ...structuredClone(fixtureRunSummary),
    state: "queued",
    pause_reason: null,
    error_summary: null,
    started_at: null,
    finished_at: null,
    progress: {
      queued: 0,
      in_flight: 0,
      done: 0,
      failed: 0,
      skipped: 0,
      excluded: 0,
      pages_per_second: null,
      active_hosts: 0,
      in_flight_requests: 0,
      downloaded_bytes: 0,
      uploaded_bytes: 0,
    },
    pending_verification: null,
    ...overrides,
  };
}

function makeState(run: RunSummary = makeRun()): EventReducerState {
  return {
    runs: [run],
    runSeq: {},
    runLogs: {},
    lastEvent: null,
  };
}

function entry(seq: number, message = `line ${seq}`): LogEntry {
  return {
    seq,
    at: `2026-01-15T12:00:${String(seq % 60).padStart(2, "0")}.000Z`,
    level: seq % 3 === 0 ? "warn" : "info",
    message,
  };
}

function stateChanged(
  runId: string,
  seq: number,
  state: RunStateChangedEvent["state"],
  overrides: Partial<RunStateChangedEvent> = {},
): RunStateChangedEvent {
  return {
    type: "run_state_changed",
    run_id: runId,
    seq,
    state,
    at: "2026-01-15T12:00:01.000Z",
    pause_reason: null,
    error_summary: null,
    ...overrides,
  };
}

function progress(
  runId: string,
  seq: number,
  overrides: Partial<RunProgressEvent> = {},
): RunProgressEvent {
  return {
    type: "run_progress",
    run_id: runId,
    seq,
    state: "running",
    queued: 3,
    in_flight: 2,
    done: 7,
    failed: 1,
    skipped: 1,
    excluded: 0,
    pages_per_second: 4.5,
    active_hosts: 2,
    ...overrides,
  };
}

describe("event reducer", () => {
  it("applies queued -> running -> completed transitions and progress counters", () => {
    const run = makeRun();
    let state = makeState(run);

    state = applyAppEvent(
      state,
      stateChanged(run.run_id, 1, "running", {
        at: "2026-01-15T12:00:01.000Z",
      }),
    );
    expect(state.runs[0]?.state).toBe("running");
    expect(state.runs[0]?.started_at).toBe("2026-01-15T12:00:01.000Z");
    expect(state.runSeq[run.run_id]).toBe(1);

    state = applyAppEvent(state, progress(run.run_id, 2));
    expect(state.runs[0]?.state).toBe("running");
    expect(state.runs[0]?.progress).toEqual({
      queued: 3,
      in_flight: 2,
      done: 7,
      failed: 1,
      skipped: 1,
      excluded: 0,
      pages_per_second: 4.5,
      active_hosts: 2,
      in_flight_requests: 0,
      downloaded_bytes: 0,
      uploaded_bytes: 0,
    });
    expect(state.runSeq[run.run_id]).toBe(2);

    state = applyAppEvent(state, {
      type: "run_finished",
      run_id: run.run_id,
      seq: 3,
      state: "completed",
      output_dir: "C:\\runs\\completed",
      progress: {
        queued: 0,
        in_flight: 0,
        done: 12,
        failed: 1,
        skipped: 1,
        excluded: 0,
        pages_per_second: null,
        active_hosts: 2,
        in_flight_requests: 0,
        downloaded_bytes: 0,
        uploaded_bytes: 0,
      },
    });
    expect(state.runs[0]?.state).toBe("completed");
    expect(state.runs[0]?.output_dir).toBe("C:\\runs\\completed");
    expect(state.runs[0]?.progress.done).toBe(12);
    expect(state.runs[0]?.pending_verification).toBeNull();
    expect(state.runSeq[run.run_id]).toBe(3);
  });

  it("applies RunProgress telemetry fields and preserves them when an event omits them", () => {
    const run = makeRun();
    let state = makeState(run);
    state = applyAppEvent(
      state,
      progress(run.run_id, 1, {
        in_flight_requests: 4,
        downloaded_bytes: 4096,
        uploaded_bytes: 256,
      }),
    );
    expect(state.runs[0]?.progress).toMatchObject({
      in_flight_requests: 4,
      downloaded_bytes: 4096,
      uploaded_bytes: 256,
    });
    state = applyAppEvent(state, progress(run.run_id, 2, { done: 9 }));
    expect(state.runs[0]?.progress).toMatchObject({
      done: 9,
      in_flight_requests: 4,
      downloaded_bytes: 4096,
      uploaded_bytes: 256,
    });
  });

  it("discards run-scoped events whose seq is not greater than the highest applied seq", () => {
    const run = makeRun();
    let state = makeState(run);
    state = applyAppEvent(state, stateChanged(run.run_id, 5, "running"));
    state = applyAppEvent(state, progress(run.run_id, 6, { done: 7 }));
    const beforeStale = state;

    const staleProgress = applyAppEvent(
      state,
      progress(run.run_id, 6, { done: 999 }),
    );
    expect(staleProgress).toBe(beforeStale);
    expect(staleProgress.runs[0]?.progress.done).toBe(7);

    const olderProgress = applyAppEvent(
      state,
      progress(run.run_id, 4, { done: 123 }),
    );
    expect(olderProgress).toBe(beforeStale);
    expect(olderProgress.runSeq[run.run_id]).toBe(6);

    const staleStateChange = applyAppEvent(
      state,
      stateChanged(run.run_id, 6, "failed"),
    );
    expect(staleStateChange).toBe(beforeStale);
    expect(staleStateChange.runs[0]?.state).toBe("running");

    const nextProgress = applyAppEvent(
      state,
      progress(run.run_id, 7, { done: 8 }),
    );
    expect(nextProgress.runs[0]?.progress.done).toBe(8);
    expect(nextProgress.runSeq[run.run_id]).toBe(7);
  });

  it("tracks seq independently per run and ignores stale events for unknown runs", () => {
    const runA = makeRun({ run_id: "run-a" });
    const runB = makeRun({ run_id: "run-b" });
    let state: EventReducerState = {
      runs: [runA, runB],
      runSeq: {},
      runLogs: {},
      lastEvent: null,
    };

    state = applyAppEvent(state, stateChanged("run-a", 10, "running"));
    state = applyAppEvent(state, progress("run-b", 1, { done: 2 }));
    expect(state.runSeq["run-a"]).toBe(10);
    expect(state.runSeq["run-b"]).toBe(1);
    expect(state.runs.find((run) => run.run_id === "run-b")?.progress.done).toBe(2);

    state = applyAppEvent(state, stateChanged("run-missing", 4, "running"));
    expect(state.runSeq["run-missing"]).toBe(4);
    const staleMissing = applyAppEvent(
      state,
      stateChanged("run-missing", 4, "failed"),
    );
    expect(staleMissing).toBe(state);
  });

  it("updates pause reason and error summary on paused runs", () => {
    const run = makeRun();
    let state = makeState(run);
    state = applyAppEvent(
      state,
      stateChanged(run.run_id, 1, "paused", {
        pause_reason: "storage_error",
        error_summary: "Disk full at C:\\runs\\example",
      }),
    );
    expect(state.runs[0]?.state).toBe("paused");
    expect(state.runs[0]?.pause_reason).toBe("storage_error");
    expect(state.runs[0]?.error_summary).toBe("Disk full at C:\\runs\\example");
  });

  it("appends batched log entries in seq order and deduplicates overlaps", () => {
    const run = makeRun();
    let state = makeState(run);

    const firstBatch: RunLogEvent = {
      type: "run_log",
      run_id: run.run_id,
      seq: 1,
      entries: [entry(1), entry(2)],
    };
    state = applyAppEvent(state, firstBatch);
    expect(state.runLogs[run.run_id]?.map((item) => item.seq)).toEqual([1, 2]);

    const secondBatch: RunLogEvent = {
      type: "run_log",
      run_id: run.run_id,
      seq: 2,
      entries: [entry(2), entry(3), entry(4)],
    };
    state = applyAppEvent(state, secondBatch);
    expect(state.runLogs[run.run_id]?.map((item) => item.seq)).toEqual([
      1, 2, 3, 4,
    ]);

    const staleBatch: RunLogEvent = {
      type: "run_log",
      run_id: run.run_id,
      seq: 2,
      entries: [entry(99)],
    };
    const unchanged = applyAppEvent(state, staleBatch);
    expect(unchanged).toBe(state);
    expect(unchanged.runLogs[run.run_id]?.map((item) => item.seq)).toEqual([
      1, 2, 3, 4,
    ]);
  });

  it("keeps the log ring bounded to the newest entries", () => {
    const entries = Array.from({ length: 10 }, (_, index) => entry(index + 1));
    const merged = mergeLogEntries(entries.slice(0, 6), entries.slice(4), 5);
    expect(merged.map((item) => item.seq)).toEqual([6, 7, 8, 9, 10]);

    const lastBatch = Array.from({ length: LOG_RING_CAPACITY + 25 }, (_, index) =>
      entry(index + 1000),
    );
    const run = makeRun();
    let state = makeState(run);
    state = applyAppEvent(state, {
      type: "run_log",
      run_id: run.run_id,
      seq: 1,
      entries: lastBatch,
    });
    const logs = state.runLogs[run.run_id] ?? [];
    expect(logs).toHaveLength(LOG_RING_CAPACITY);
    expect(logs[0]?.seq).toBe(1025);
    expect(logs.at(-1)?.seq).toBe(1000 + LOG_RING_CAPACITY + 24);
  });

  it("keeps pending_verification when verification_resolved reports failed", () => {
    const run = makeRun({ state: "awaiting_verification" });
    let state = makeState(run);
    state = applyAppEvent(state, {
      type: "verification_required",
      run_id: run.run_id,
      seq: 1,
      host: "login.example.test",
      origin: "https://login.example.test",
      attempt: 2,
      reason: "login",
    });
    expect(state.runs[0]?.pending_verification).toMatchObject({
      host: "login.example.test",
      attempt: 2,
    });

    state = applyAppEvent(state, {
      type: "verification_resolved",
      run_id: run.run_id,
      seq: 2,
      host: "login.example.test",
      outcome: "failed",
    });
    expect(state.runSeq[run.run_id]).toBe(2);
    expect(state.runs[0]?.state).toBe("awaiting_verification");
    expect(state.runs[0]?.pending_verification).toMatchObject({
      host: "login.example.test",
      origin: "https://login.example.test",
      attempt: 2,
      reason: "login",
    });

    state = applyAppEvent(state, {
      type: "verification_resolved",
      run_id: run.run_id,
      seq: 3,
      host: "login.example.test",
      outcome: "skipped",
    });
    expect(state.runs[0]?.pending_verification).toBeNull();
  });

  it("keeps batch_progress outside the per-run seq gate", () => {
    const state = makeState();
    const batchEvent = {
      type: "batch_progress" as const,
      batch_id: "batch-1",
      total_runs: 2,
      active_runs: 1,
      queued_runs: 0,
      completed_runs: 1,
      failed_runs: 0,
    };
    const first = eventReducer(state, batchEvent);
    const second = eventReducer(first, { ...batchEvent, active_runs: 0 });
    expect(second.lastEvent).toEqual({ ...batchEvent, active_runs: 0 });
    expect(second.runs).toEqual(state.runs);
  });

  it("tracks verification outcomes per run and host with seq fencing", () => {
    const run = makeRun({ state: "awaiting_verification" });
    let state = makeState(run);
    state = applyAppEvent(state, {
      type: "verification_required",
      run_id: run.run_id,
      seq: 1,
      host: "login.example.test",
      origin: "https://login.example.test",
      attempt: 1,
      reason: "challenge",
    });
    expect(state.verificationOutcomes?.[run.run_id]).toBeUndefined();

    state = applyAppEvent(state, {
      type: "verification_resolved",
      run_id: run.run_id,
      seq: 2,
      host: "login.example.test",
      outcome: "failed",
    });
    expect(state.runs[0]?.pending_verification).toEqual({
      host: "login.example.test",
      origin: "https://login.example.test",
      attempt: 1,
      reason: "challenge",
    });
    expect(state.verificationOutcomes?.[run.run_id]?.["login.example.test"]).toEqual({
      host: "login.example.test",
      outcome: "failed",
      seq: 2,
    });

    const stale = applyAppEvent(state, {
      type: "verification_resolved",
      run_id: run.run_id,
      seq: 2,
      host: "login.example.test",
      outcome: "resumed",
    });
    expect(stale).toBe(state);
    expect(state.runs[0]?.pending_verification?.attempt).toBe(1);

    state = applyAppEvent(state, {
      type: "verification_required",
      run_id: run.run_id,
      seq: 3,
      host: "login.example.test",
      origin: "https://login.example.test",
      attempt: 2,
      reason: "login",
    });
    expect(state.runs[0]?.pending_verification).toMatchObject({
      attempt: 2,
      reason: "login",
    });
    expect(state.verificationOutcomes?.[run.run_id]).toBeUndefined();

    state = applyAppEvent(state, {
      type: "verification_resolved",
      run_id: run.run_id,
      seq: 4,
      host: "login.example.test",
      outcome: "resumed",
    });
    expect(state.runs[0]?.pending_verification).toBeNull();
    expect(state.verificationOutcomes?.[run.run_id]?.["login.example.test"]).toEqual({
      host: "login.example.test",
      outcome: "resumed",
      seq: 4,
    });

    const staleOutcome = applyAppEvent(state, {
      type: "verification_resolved",
      run_id: run.run_id,
      seq: 3,
      host: "login.example.test",
      outcome: "skipped",
    });
    expect(staleOutcome).toBe(state);
  });

  it("stores the latest batch_progress payload per batch id", () => {
    const state = makeState();
    const first = {
      type: "batch_progress" as const,
      batch_id: "batch-a",
      total_runs: 2,
      active_runs: 2,
      queued_runs: 1,
      completed_runs: 0,
      failed_runs: 0,
    };
    const second = {
      type: "batch_progress" as const,
      batch_id: "batch-b",
      total_runs: 3,
      active_runs: 1,
      queued_runs: 0,
      completed_runs: 2,
      failed_runs: 0,
    };
    let next = eventReducer(state, first);
    expect(next.batchProgress?.["batch-a"]).toEqual(first);
    next = eventReducer(next, { ...first, active_runs: 1, completed_runs: 1 });
    next = eventReducer(next, second);
    expect(next.batchProgress?.["batch-a"]).toEqual({
      ...first,
      active_runs: 1,
      completed_runs: 1,
    });
    expect(next.batchProgress?.["batch-b"]).toEqual(second);
  });
});
