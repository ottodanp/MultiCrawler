import type {
  AppEvent,
  BatchProgressEvent,
  LogEntry,
  RunSummary,
  VerificationOutcome,
} from "@/lib/ipc/types";

export const LOG_RING_CAPACITY = 500;

export interface VerificationOutcomeRecord {
  host: string;
  outcome: VerificationOutcome;
  seq: number;
}

export interface EventReducerState {
  runs: RunSummary[];
  runSeq: Record<string, number>;
  runLogs: Record<string, LogEntry[]>;
  lastEvent: AppEvent | null;
  /** Session-cumulative maximum decoded download bytes per run_id. */
  sessionDownloadedBytes?: Record<string, number>;
  /** Latest verification outcome per run and host, ordered by event seq. */
  verificationOutcomes?: Record<
    string,
    Record<string, VerificationOutcomeRecord>
  >;
  /** Latest non-run-scoped `batch_progress` hint per batch id. */
  batchProgress?: Record<string, BatchProgressEvent>;
}

/**
 * Merges live `run_log` batches by ascending seq, keeping the newest
 * `capacity` entries in the bounded live event ring.
 */
export function mergeLogEntries(
  existing: readonly LogEntry[],
  incoming: readonly LogEntry[],
  capacity = LOG_RING_CAPACITY,
): LogEntry[] {
  if (incoming.length === 0) {
    return existing.length > capacity ? existing.slice(-capacity) : (existing as LogEntry[]);
  }
  if (capacity <= 0) {
    return [];
  }
  const bySeq = new Map<number, LogEntry>();
  for (const entry of existing) {
    bySeq.set(entry.seq, entry);
  }
  for (const entry of incoming) {
    bySeq.set(entry.seq, entry);
  }
  const merged = [...bySeq.values()].sort((left, right) => left.seq - right.seq);
  return merged.length > capacity ? merged.slice(-capacity) : merged;
}

/**
 * Merges entries loaded from log commands without dropping older pages.
 * Explicitly paged older entries stay retained even when the live event ring
 * is full.
 */
export function mergeRetainedLogEntries(
  existing: readonly LogEntry[],
  incoming: readonly LogEntry[],
): LogEntry[] {
  if (incoming.length === 0) {
    return existing as LogEntry[];
  }
  const bySeq = new Map<number, LogEntry>();
  for (const entry of existing) {
    bySeq.set(entry.seq, entry);
  }
  for (const entry of incoming) {
    bySeq.set(entry.seq, entry);
  }
  return [...bySeq.values()].sort((left, right) => left.seq - right.seq);
}

/** Combines retained loaded pages with the bounded live event ring. */
export function combineLogEntries(
  ...sources: readonly (readonly LogEntry[])[]
): LogEntry[] {
  const bySeq = new Map<number, LogEntry>();
  for (const source of sources) {
    for (const entry of source) {
      bySeq.set(entry.seq, entry);
    }
  }
  return [...bySeq.values()].sort((left, right) => left.seq - right.seq);
}

export function recordSessionDownloadedBytes(
  current: Record<string, number> | undefined,
  runId: string,
  reported: number | null | undefined,
): Record<string, number> | undefined {
  if (
    typeof reported !== "number" ||
    !Number.isFinite(reported) ||
    reported < 0
  ) {
    return current;
  }
  const base = current ?? {};
  const existing = base[runId] ?? 0;
  if (reported <= existing) {
    return current;
  }
  return { ...base, [runId]: reported };
}

export function mergeSessionDownloadedBytesForRuns(
  current: Record<string, number>,
  runs: readonly RunSummary[],
): Record<string, number> {
  let next = current;
  for (const run of runs) {
    const candidate = recordSessionDownloadedBytes(
      next,
      run.run_id,
      run.progress?.downloaded_bytes,
    );
    if (candidate !== undefined) {
      next = candidate;
    }
  }
  return next;
}

export function isTerminalRunState(state: RunSummary["state"]): boolean {
  return (
    state === "cancelled" ||
    state === "completed" ||
    state === "completed_with_errors" ||
    state === "failed"
  );
}

const isTerminalState = isTerminalRunState;

function updateRun(
  runs: RunSummary[],
  runId: string,
  patch: (run: RunSummary) => RunSummary,
): RunSummary[] {
  let changed = false;
  const next = runs.map((run) => {
    if (run.run_id !== runId) {
      return run;
    }
    const patched = patch(run);
    if (patched !== run) {
      changed = true;
    }
    return patched;
  });
  return changed ? next : runs;
}

function setVerificationOutcome<S extends EventReducerState>(
  state: S,
  runId: string,
  host: string,
  outcome: VerificationOutcome,
  seq: number,
): S {
  const allRuns = state.verificationOutcomes ?? {};
  const forRun = allRuns[runId] ?? {};
  return {
    ...state,
    verificationOutcomes: {
      ...allRuns,
      [runId]: {
        ...forRun,
        [host]: { host, outcome, seq },
      },
    },
  };
}

function clearVerificationOutcomeForHost<S extends EventReducerState>(
  state: S,
  runId: string,
  host: string,
): S {
  const allRuns = state.verificationOutcomes;
  const forRun = allRuns?.[runId];
  if (!allRuns || !forRun || !(host in forRun)) {
    return state;
  }
  const rest = { ...forRun };
  delete rest[host];
  const nextAll = { ...allRuns };
  if (Object.keys(rest).length === 0) {
    delete nextAll[runId];
  } else {
    nextAll[runId] = rest;
  }
  return { ...state, verificationOutcomes: nextAll };
}

/**
 * Applies one stream event as a hint over command-owned state.
 * Run-scoped events whose seq is not greater than the highest applied seq for
 * that run are discarded. `batch_progress` is not run-scoped and never dropped.
 */
export function applyAppEvent<S extends EventReducerState>(
  state: S,
  event: AppEvent,
): S {
  if (event.type === "batch_progress") {
    return {
      ...state,
      lastEvent: event,
      batchProgress: {
        ...(state.batchProgress ?? {}),
        [event.batch_id]: event,
      },
    };
  }

  const runId = event.run_id;
  const highestSeq = state.runSeq[runId];
  if (highestSeq !== undefined && event.seq <= highestSeq) {
    return state;
  }

  const nextBase = {
    ...state,
    runSeq: { ...state.runSeq, [runId]: event.seq },
    lastEvent: event,
  } satisfies EventReducerState;

  switch (event.type) {
    case "run_state_changed": {
      const runs = updateRun(state.runs, runId, (run) => {
        const terminal = isTerminalState(event.state);
        return {
          ...run,
          state: event.state,
          pause_reason: event.pause_reason,
          error_summary: event.error_summary,
          started_at:
            run.started_at ??
            (event.state === "running" || event.state === "awaiting_verification"
              ? event.at
              : null),
          finished_at: terminal ? event.at : run.finished_at,
          pending_verification: terminal ? null : run.pending_verification,
        };
      });
      return { ...nextBase, runs };
    }
    case "run_progress": {
      const runs = updateRun(state.runs, runId, (run) => ({
        ...run,
        state: event.state,
        progress: {
          ...run.progress,
          queued: event.queued,
          in_flight: event.in_flight,
          done: event.done,
          failed: event.failed,
          skipped: event.skipped,
          excluded: event.excluded,
          pages_per_second:
            event.pages_per_second !== undefined
              ? event.pages_per_second
              : run.progress.pages_per_second,
          active_hosts: event.active_hosts,
          in_flight_requests:
            event.in_flight_requests !== undefined
              ? event.in_flight_requests
              : (run.progress.in_flight_requests ?? 0),
          downloaded_bytes:
            event.downloaded_bytes !== undefined
              ? event.downloaded_bytes
              : (run.progress.downloaded_bytes ?? 0),
          uploaded_bytes:
            event.uploaded_bytes !== undefined
              ? event.uploaded_bytes
              : (run.progress.uploaded_bytes ?? 0),
        },
      }));
      const updatedRun = runs.find((run) => run.run_id === runId);
      const reportedBytes =
        event.downloaded_bytes !== undefined
          ? event.downloaded_bytes
          : updatedRun?.progress.downloaded_bytes;
      const sessionDownloadedBytes = recordSessionDownloadedBytes(
        state.sessionDownloadedBytes,
        runId,
        reportedBytes,
      );
      return {
        ...nextBase,
        runs,
        ...(sessionDownloadedBytes !== undefined
          ? { sessionDownloadedBytes }
          : {}),
      };
    }
    case "run_log": {
      const existing = state.runLogs[runId] ?? [];
      const merged = mergeLogEntries(existing, event.entries);
      if (merged === existing) {
        return nextBase;
      }
      return {
        ...nextBase,
        runLogs: { ...state.runLogs, [runId]: merged },
      };
    }
    case "run_finished": {
      const runs = updateRun(state.runs, runId, (run) => ({
        ...run,
        state: event.state,
        output_dir: event.output_dir,
        progress: event.progress,
        pause_reason: null,
        pending_verification: null,
      }));
      const sessionDownloadedBytes = recordSessionDownloadedBytes(
        state.sessionDownloadedBytes,
        runId,
        event.progress.downloaded_bytes,
      );
      return {
        ...nextBase,
        runs,
        ...(sessionDownloadedBytes !== undefined
          ? { sessionDownloadedBytes }
          : {}),
      };
    }
    case "run_data_changed":
      return nextBase;
    case "verification_required": {
      const runs = updateRun(state.runs, runId, (run) => ({
        ...run,
        pending_verification: {
          host: event.host,
          origin: event.origin,
          attempt: event.attempt,
          reason: event.reason,
        },
      }));
      // A fresh requirement supersedes any prior failed or resolved status
      // for that host, so the waiting/error state starts clean.
      return clearVerificationOutcomeForHost(
        { ...nextBase, runs },
        runId,
        event.host,
      );
    }
    case "verification_resolved": {
      // A failed verification keeps the run awaiting verification with the
      // same pending record and attempt count so retry/skip/pause/cancel stay
      // available; the failure status is recorded for inline row/banner text.
      if (event.outcome === "failed") {
        return setVerificationOutcome(nextBase, runId, event.host, event.outcome, event.seq);
      }
      const runs = updateRun(state.runs, runId, (run) =>
        run.pending_verification?.host === event.host
          ? { ...run, pending_verification: null }
          : run,
      );
      return setVerificationOutcome(
        { ...nextBase, runs },
        runId,
        event.host,
        event.outcome,
        event.seq,
      );
    }
  }
}

export const eventReducer = applyAppEvent;
