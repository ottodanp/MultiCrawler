import type { AppEvent, LogEntry, RunSummary } from "@/lib/ipc/types";

export const LOG_RING_CAPACITY = 500;

export interface EventReducerState {
  runs: RunSummary[];
  runSeq: Record<string, number>;
  runLogs: Record<string, LogEntry[]>;
  lastEvent: AppEvent | null;
}

/**
 * Merges log entries by ascending seq, keeping the newest `capacity` entries.
 * Used for both live `run_log` batches and older pages prepended by LogPanel.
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
    changed = true;
    return patch(run);
  });
  return changed ? next : runs;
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
    return { ...state, lastEvent: event };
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
        },
      }));
      return { ...nextBase, runs };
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
      return { ...nextBase, runs };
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
      return { ...nextBase, runs };
    }
    case "verification_resolved": {
      // A failed verification keeps the run awaiting verification with the
      // same pending record and attempt count so retry/skip/pause/cancel stay
      // available. Other outcomes resolve the pending record.
      if (event.outcome === "failed") {
        return nextBase;
      }
      const runs = updateRun(state.runs, runId, (run) =>
        run.pending_verification?.host === event.host
          ? { ...run, pending_verification: null }
          : run,
      );
      return { ...nextBase, runs };
    }
  }
}

export const eventReducer = applyAppEvent;
