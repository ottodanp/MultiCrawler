"use client";

import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useReducer,
  useRef,
  type ReactNode,
} from "react";
import { describeError } from "@/lib/ipc/api";
import { useMultiCrawlerApi } from "@/lib/ipc/api-context";
import {
  fetchActiveRunsSnapshot,
  selectPreferredActiveRunSummary,
  type ActiveRunsSnapshot,
} from "./active-runs";
import type {
  AppEvent,
  AppInfo,
  AppSettings,
  BatchProgressEvent,
  BatchSummary,
  DataKind,
  LogEntry,
  PatternSet,
  RunConfigSnapshot,
  RunSummary,
  SiteSummary,
} from "@/lib/ipc/types";
import {
  applyAppEvent,
  combineLogEntries,
  isTerminalRunState,
  mergeRetainedLogEntries,
  mergeSessionDownloadedBytesForRuns,
  recordSessionDownloadedBytes,
  type EventReducerState,
  type VerificationOutcomeRecord,
} from "./event-reducer";

export interface AppStoreState extends EventReducerState {
  appInfo: AppInfo | null;
  settings: AppSettings | null;
  sites: SiteSummary[];
  patternSets: PatternSet[];
  patternSetsLoading: boolean;
  patternSetsError: string | null;
  /** Incremented on every applied pattern-set list/mutation response so stale
   *  list fetches cannot overwrite locally saved or deleted sets. */
  patternSetsRevision: number;
  runs: RunSummary[];
  verificationOutcomes: Record<string, Record<string, VerificationOutcomeRecord>>;
  batchProgress: Record<string, BatchProgressEvent>;
  /** Authoritative batch snapshots keyed by batch_id. */
  batches: Record<string, BatchSummary>;
  /** Latest batch known to have active work, for the top-status shortcut. */
  activeBatchId: string | null;
  /** Local batch-level revision bumped by batch_progress hints. */
  batchEpochs: Record<string, number>;
  /** Per-query run/batch epoch baselines captured when get_batch starts. */
  batchQueryBases: Record<
    number,
    {
      batchId: string;
      baseEpochs: Record<string, number>;
      batchEpoch: number;
    }
  >;
  /** Highest applied get_batch request generation per batch_id. */
  batchRefreshApplied: Record<string, number>;
  /** Incremented on every applied run_finished event to refresh paginated views. */
  runFinishedRevision: number;
  /** Browser-open waiting state keyed by run_id -> pending host. */
  verificationWaiting: Record<string, string>;
  /** Hosts excluded per run; late verification events for them are ignored. */
  excludedHosts: Record<string, string[]>;
  loading: boolean;
  error: string | null;
  subscriptionError: string | null;
  subscriptionRetained: boolean;
  lastEvent: AppEvent | null;
  runSeq: Record<string, number>;
  /** Monotonic local revision per run, bumped on every run mutation
   *  (events, snapshots, commands, list/active refreshes, exclusions) so older
   *  queries cannot overwrite newer authoritative state. */
  runEpochs: Record<string, number>;
  /** Last runEpochs value produced by an applied runs_refreshed response, so
   *  overlapping list refreshes in newer request generations still apply while
   *  events/snapshots/commands remain protected. */
  runRefreshEpochs: Record<string, number>;
  /** Highest applied list_runs request generation; older responses are ignored. */
  runsRefreshApplied: number;
  /** Per-request epoch baselines captured when a list_runs refresh starts. */
  runsRefreshBaseEpochs: Record<number, Record<string, number>>;
  /** Highest applied active-runs query generation; older responses are ignored. */
  activeRunsRefreshApplied: number;
  /** Per-query epoch baselines captured when an active-runs query starts. */
  activeRunsQueryBases: Record<number, Record<string, number>>;
  /** Incremented each time an active-runs query result is applied. */
  activeRunsLoadedRevision: number;
  /** Latest per-state active-runs query error summary, or null when clean. */
  activeRunsError: string | null;
  /** True while the shared active-runs query is in flight. */
  activeRunsQuerying: boolean;
  /** Incremented after each successful event subscription/resubscription. */
  subscriptionRevision: number;
  /** Per-query run epoch baselines captured when a get_run snapshot starts. */
  runSnapshotQueryBases: Record<number, { runId: string; epoch: number }>;
  /** Bounded live ring of `run_log` event entries (newest 500). */
  runLogs: Record<string, LogEntry[]>;
  /** Entries fetched explicitly through `list_run_logs`, including older pages. */
  runFetchedLogs: Record<string, LogEntry[]>;
  runLogCursors: Record<string, string | null>;
  runLogsLoaded: Record<string, boolean>;
  runConfigs: Record<string, RunConfigSnapshot>;
  runDataSeq: Record<string, Partial<Record<DataKind, number>>>;
  /** Session-cumulative maximum decoded download bytes per run_id. */
  sessionDownloadedBytes: Record<string, number>;
}

let runSnapshotRequestSequence = 0;

/** Monotonic request id used to fence query-origin get_run snapshots. */
export function nextRunSnapshotRequestId(): number {
  runSnapshotRequestSequence += 1;
  return runSnapshotRequestSequence;
}

let batchRequestSequence = 0;

/** Monotonic request id used to fence query-origin get_batch snapshots. */
export function nextBatchRequestId(): number {
  batchRequestSequence += 1;
  return batchRequestSequence;
}

let activeRunsRequestSequence = 0;

/** Monotonic request id used to fence active-runs list queries. */
export function nextActiveRunsRequestId(): number {
  activeRunsRequestSequence += 1;
  return activeRunsRequestSequence;
}

export const initialAppStoreState: AppStoreState = {
  appInfo: null,
  settings: null,
  sites: [],
  patternSets: [],
  patternSetsLoading: true,
  patternSetsError: null,
  patternSetsRevision: 0,
  runs: [],
  verificationOutcomes: {},
  batchProgress: {},
  batches: {},
  activeBatchId: null,
  batchEpochs: {},
  batchQueryBases: {},
  batchRefreshApplied: {},
  runFinishedRevision: 0,
  verificationWaiting: {},
  excludedHosts: {},
  loading: true,
  error: null,
  subscriptionError: null,
  subscriptionRetained: false,
  lastEvent: null,
  runSeq: {},
  runEpochs: {},
  runRefreshEpochs: {},
  runsRefreshApplied: 0,
  runsRefreshBaseEpochs: {},
  activeRunsRefreshApplied: 0,
  activeRunsQueryBases: {},
  activeRunsLoadedRevision: 0,
  activeRunsError: null,
  activeRunsQuerying: false,
  subscriptionRevision: 0,
  runSnapshotQueryBases: {},
  runLogs: {},
  runFetchedLogs: {},
  runLogCursors: {},
  runLogsLoaded: {},
  runConfigs: {},
  runDataSeq: {},
  sessionDownloadedBytes: {},
};

export type AppStoreAction =
  | { type: "load_started" }
  | {
      type: "snapshot_loaded";
      appInfo: AppInfo;
      settings: AppSettings;
      sites: SiteSummary[];
      patternSets: PatternSet[];
      patternSetsError: string | null;
      patternSetsBaseRevision: number;
      runs: RunSummary[];
    }
  | { type: "load_failed"; message: string }
  | { type: "settings_loaded"; settings: AppSettings }
  | { type: "subscription_failed"; message: string; retained: boolean }
  | { type: "subscription_succeeded" }
  | { type: "event_received"; event: AppEvent }
  | { type: "site_saved"; site: SiteSummary }
  | { type: "site_deleted"; siteId: string }
  | { type: "pattern_sets_load_started" }
  | {
      type: "pattern_sets_loaded";
      patternSets: PatternSet[];
      baseRevision: number;
    }
  | {
      type: "pattern_sets_load_failed";
      message: string;
      baseRevision: number;
    }
  | { type: "pattern_set_saved"; patternSet: PatternSet }
  | { type: "pattern_set_deleted"; patternSetId: string }
  | {
      type: "run_snapshot_loaded";
      run: RunSummary;
      /** Query-origin fencing: omit for command-origin snapshots. */
      requestId?: number;
      baseEpoch?: number;
    }
  | { type: "run_snapshot_query_started"; requestId: number; runId: string }
  | { type: "run_snapshot_query_failed"; requestId: number }
  | { type: "batch_query_started"; requestId: number; batchId: string }
  | { type: "batch_query_failed"; requestId: number }
  | {
      type: "batch_loaded";
      batch: BatchSummary;
      activate?: boolean;
      /** Query-origin fencing: omit for command-origin snapshots. */
      requestId?: number;
      baseEpochs?: Record<string, number>;
      baseBatchEpoch?: number;
    }
  | {
      type: "batch_started";
      batchId: string;
      runs: RunSummary[];
      globalConcurrency: number;
    }
  | { type: "runs_refresh_started"; requestId: number }
  | { type: "runs_refresh_failed"; requestId: number }
  | {
      type: "runs_refreshed";
      runs: RunSummary[];
      /** Monotonic request generation; stale overlapping responses are ignored. */
      requestId?: number;
      /** Per-run local epochs captured when the list request started. */
      baseEpochs?: Record<string, number>;
    }
  | { type: "active_runs_query_started"; requestId: number }
  | { type: "active_runs_query_failed"; requestId: number }
  | {
      type: "active_runs_loaded";
      runs: RunSummary[];
      /** Monotonic request generation; stale overlapping responses are ignored. */
      requestId: number;
      /** True only when every active-state query succeeded. */
      complete: boolean;
      /** Formatted per-state error summaries for partial/total failures. */
      errors?: string[];
      /** Per-run local epochs captured when the active-runs query started. */
      baseEpochs?: Record<string, number>;
    }
  | { type: "run_config_loaded"; runId: string; config: RunConfigSnapshot }
  | {
      type: "run_log_page_loaded";
      runId: string;
      items: LogEntry[];
      nextCursor: string | null;
      /** True when this page was fetched via a cursor (older than the newest page). */
      older?: boolean;
    }
  | { type: "host_excluded"; runId: string; host: string }
  | { type: "verification_waiting_started"; runId: string; host: string }
  | { type: "verification_waiting_cleared"; runId: string }
  | { type: "verification_outcome_cleared"; runId: string; host: string };

function mergeRunLists(
  authoritative: readonly RunSummary[],
  existing: readonly RunSummary[],
): RunSummary[] {
  const merged = [...authoritative];
  for (const existingRun of existing) {
    if (!merged.some((run) => run.run_id === existingRun.run_id)) {
      merged.push(existingRun);
    }
  }
  return merged;
}

function samePendingVerification(
  left: RunSummary["pending_verification"],
  right: RunSummary["pending_verification"],
): boolean {
  if (left === null || right === null) {
    return left === right;
  }
  return (
    left.host === right.host &&
    left.origin === right.origin &&
    left.attempt === right.attempt &&
    left.reason === right.reason
  );
}

function sameRunProgress(
  left: RunSummary["progress"],
  right: RunSummary["progress"],
): boolean {
  return (
    left.queued === right.queued &&
    left.in_flight === right.in_flight &&
    left.done === right.done &&
    left.failed === right.failed &&
    left.skipped === right.skipped &&
    left.excluded === right.excluded &&
    left.pages_per_second === right.pages_per_second &&
    left.active_hosts === right.active_hosts &&
    left.in_flight_requests === right.in_flight_requests &&
    left.downloaded_bytes === right.downloaded_bytes &&
    left.uploaded_bytes === right.uploaded_bytes
  );
}

function sameRunSummary(left: RunSummary, right: RunSummary): boolean {
  return (
    left.run_id === right.run_id &&
    left.batch_id === right.batch_id &&
    left.site_id === right.site_id &&
    left.site_name === right.site_name &&
    left.root_url === right.root_url &&
    left.registrable_domain === right.registrable_domain &&
    left.output_dir === right.output_dir &&
    left.state === right.state &&
    left.pause_reason === right.pause_reason &&
    left.error_summary === right.error_summary &&
    left.created_at === right.created_at &&
    left.started_at === right.started_at &&
    left.finished_at === right.finished_at &&
    sameRunProgress(left.progress, right.progress) &&
    samePendingVerification(left.pending_verification, right.pending_verification)
  );
}

function bumpRunEpoch(
  epochs: Record<string, number>,
  runId: string,
): Record<string, number> {
  return { ...epochs, [runId]: (epochs[runId] ?? 0) + 1 };
}

/**
 * Applies snapshot/list invariants to an incoming authoritative run: terminal
 * runs never carry pending verification, and excluded hosts never reappear.
 */
function sanitizeIncomingRun(
  run: RunSummary,
  excludedHosts: readonly string[],
): RunSummary {
  if (isTerminalRunState(run.state)) {
    return run.pending_verification === null
      ? run
      : { ...run, pending_verification: null };
  }
  if (
    run.pending_verification !== null &&
    excludedHosts.includes(run.pending_verification.host)
  ) {
    return { ...run, pending_verification: null };
  }
  return run;
}

/**
 * Merges one list_runs summary into existing state with explicit ordering:
 * terminal states are final (existing terminal is never reopened and incoming
 * terminal promotes the run while clearing pending verification), while
 * non-terminal summaries apply authoritative state, progress, pause/error
 * fields, output_dir, and pending_verification.
 */
function mergeAuthoritativeRun(
  existing: RunSummary,
  incoming: RunSummary,
): RunSummary {
  if (isTerminalRunState(existing.state)) {
    if (!isTerminalRunState(incoming.state)) {
      return existing;
    }
    // Both are terminal: accept refreshed terminal metadata, but pending is
    // still never allowed on a terminal run.
    return incoming.pending_verification === null
      ? incoming
      : { ...incoming, pending_verification: null };
  }
  if (isTerminalRunState(incoming.state)) {
    return incoming.pending_verification === null
      ? incoming
      : { ...incoming, pending_verification: null };
  }
  return incoming;
}

/**
 * Merges authoritative list_runs summaries. Runs whose local epoch advanced
 * after the request started are left untouched, unknown runs are added with
 * sanitized summaries, and terminal/excluded pending invariants are enforced.
 */
interface MergeRefreshedResult {
  runs: RunSummary[];
  runEpochs: Record<string, number>;
  runRefreshEpochs: Record<string, number>;
}

function mergeRefreshedRuns(
  existing: readonly RunSummary[],
  refreshed: readonly RunSummary[],
  excludedHosts: Record<string, string[]>,
  runEpochs: Record<string, number>,
  baseEpochs: Record<string, number>,
  refreshEpochs: Record<string, number>,
): MergeRefreshedResult {
  let changed = false;
  let nextRunEpochs = runEpochs;
  let nextRefreshEpochs = refreshEpochs;
  const protectedFromRefresh = (runId: string): boolean => {
    const localEpoch = runEpochs[runId] ?? 0;
    const baseEpoch = baseEpochs[runId] ?? 0;
    if (localEpoch <= baseEpoch) {
      return false;
    }
    // A previous runs_refreshed application in a newer generation may bump
    // the epoch; only events/snapshots/commands/batch/active mutations protect.
    return refreshEpochs[runId] !== localEpoch;
  };
  const recordRefresh = (runId: string): void => {
    const nextEpoch = (nextRunEpochs[runId] ?? 0) + 1;
    nextRunEpochs = { ...nextRunEpochs, [runId]: nextEpoch };
    nextRefreshEpochs = { ...nextRefreshEpochs, [runId]: nextEpoch };
  };

  const next = existing.map((run) => {
    const incomingRaw = refreshed.find((candidate) => candidate.run_id === run.run_id);
    if (!incomingRaw) {
      return run;
    }
    if (protectedFromRefresh(run.run_id)) {
      // A newer event/snapshot/command state arrived after this list request
      // started; do not let the older response overwrite it.
      return run;
    }
    const incoming = sanitizeIncomingRun(
      incomingRaw,
      excludedHosts[run.run_id] ?? [],
    );
    const merged = mergeAuthoritativeRun(run, incoming);
    if (sameRunSummary(run, merged)) {
      return run;
    }
    changed = true;
    recordRefresh(run.run_id);
    return merged;
  });
  const knownIds = new Set(existing.map((run) => run.run_id));
  for (const incomingRaw of refreshed) {
    if (knownIds.has(incomingRaw.run_id)) {
      continue;
    }
    knownIds.add(incomingRaw.run_id);
    if (protectedFromRefresh(incomingRaw.run_id)) {
      // An event for this not-yet-known run arrived after the list request
      // started; do not insert the older summary over that newer state.
      continue;
    }
    changed = true;
    next.push(
      sanitizeIncomingRun(incomingRaw, excludedHosts[incomingRaw.run_id] ?? []),
    );
    recordRefresh(incomingRaw.run_id);
  }
  return {
    runs: changed ? next : (existing as RunSummary[]),
    runEpochs: nextRunEpochs,
    runRefreshEpochs: nextRefreshEpochs,
  };
}

function batchCounts(runs: readonly RunSummary[]): Pick<
  BatchSummary,
  | "total_runs"
  | "active_runs"
  | "queued_runs"
  | "completed_runs"
  | "failed_runs"
> {
  return {
    total_runs: runs.length,
    active_runs: runs.filter((run) => !isTerminalRunState(run.state)).length,
    queued_runs: runs.filter((run) => run.state === "queued").length,
    completed_runs: runs.filter(
      (run) => run.state === "completed" || run.state === "completed_with_errors",
    ).length,
    failed_runs: runs.filter((run) => run.state === "failed").length,
  };
}

function buildBatchSummary(
  batchId: string,
  runs: readonly RunSummary[],
  globalConcurrency: number,
  createdAt: string,
): BatchSummary {
  return {
    batch_id: batchId,
    created_at: createdAt,
    global_concurrency: globalConcurrency,
    ...batchCounts(runs),
    runs: [...runs],
  };
}

function syncBatchesWithRuns(
  batches: Record<string, BatchSummary>,
  runs: readonly RunSummary[],
): Record<string, BatchSummary> {
  const batchIds = Object.keys(batches);
  if (batchIds.length === 0) {
    return batches;
  }
  const runsById = new Map(runs.map((run) => [run.run_id, run]));
  let changed = false;
  const next: Record<string, BatchSummary> = { ...batches };
  for (const batchId of batchIds) {
    const batch = batches[batchId];
    if (!batch) {
      continue;
    }
    let batchChanged = false;
    const memberRuns = batch.runs.map((run) => {
      const updated = runsById.get(run.run_id);
      if (updated && !sameRunSummary(run, updated)) {
        batchChanged = true;
        return updated;
      }
      return run;
    });
    if (batchChanged) {
      changed = true;
      next[batchId] = {
        ...batch,
        ...batchCounts(memberRuns),
        runs: memberRuns,
      };
    }
  }
  return changed ? next : batches;
}

function deriveActiveBatchId(
  batches: Record<string, BatchSummary>,
  runs: readonly RunSummary[],
  current: string | null,
): string | null {
  if (current) {
    const cached = batches[current];
    if (cached) {
      if (cached.active_runs > 0) {
        return current;
      }
    } else if (
      runs.some(
        (run) =>
          run.batch_id === current && !isTerminalRunState(run.state),
      )
    ) {
      return current;
    }
  }
  const activeRun = runs.find(
    (run) => !isTerminalRunState(run.state) && run.batch_id.length > 0,
  );
  return activeRun ? activeRun.batch_id : null;
}

function withoutBatchProgress(
  progress: Record<string, BatchProgressEvent>,
  batchId: string,
): Record<string, BatchProgressEvent> {
  if (!(batchId in progress)) {
    return progress;
  }
  const next = { ...progress };
  delete next[batchId];
  return next;
}

function withoutWaiting(
  waiting: Record<string, string>,
  runId: string,
): Record<string, string> {
  if (!(runId in waiting)) {
    return waiting;
  }
  const next = { ...waiting };
  delete next[runId];
  return next;
}

function withoutOutcome(
  outcomes: Record<string, Record<string, VerificationOutcomeRecord>>,
  runId: string,
  host: string,
): Record<string, Record<string, VerificationOutcomeRecord>> {
  const forRun = outcomes[runId];
  if (!forRun || !(host in forRun)) {
    return outcomes;
  }
  const rest = { ...forRun };
  delete rest[host];
  const next = { ...outcomes };
  if (Object.keys(rest).length === 0) {
    delete next[runId];
  } else {
    next[runId] = rest;
  }
  return next;
}

function upsertById<T, K extends keyof T>(
  items: T[],
  idKey: K,
  nextItem: T,
): T[] {
  const id = nextItem[idKey];
  const index = items.findIndex((item) => item[idKey] === id);
  if (index === -1) {
    return [nextItem, ...items];
  }
  return items.map((item, itemIndex) => (itemIndex === index ? nextItem : item));
}

export function appStoreReducer(
  state: AppStoreState,
  action: AppStoreAction,
): AppStoreState {
  switch (action.type) {
    case "load_started":
      return {
        ...state,
        loading: true,
        error: null,
        patternSetsLoading: true,
        patternSetsError: null,
      };
    case "snapshot_loaded": {
      const previousById = new Map(
        state.runs.map((run) => [run.run_id, run]),
      );
      const mergedRuns = mergeRunLists(action.runs, state.runs);
      let runEpochs = state.runEpochs;
      for (const run of mergedRuns) {
        const previous = previousById.get(run.run_id);
        if (!previous || !sameRunSummary(previous, run)) {
          runEpochs = bumpRunEpoch(runEpochs, run.run_id);
        }
      }
      const patternSetsCurrent =
        action.patternSetsBaseRevision === state.patternSetsRevision;
      return {
        ...state,
        appInfo: action.appInfo,
        settings: action.settings,
        sites: action.sites,
        patternSets: patternSetsCurrent
          ? action.patternSets
          : state.patternSets,
        patternSetsLoading: patternSetsCurrent
          ? false
          : state.patternSetsLoading,
        patternSetsError: patternSetsCurrent
          ? action.patternSetsError
          : state.patternSetsError,
        runs: mergedRuns,
        runEpochs,
        sessionDownloadedBytes: mergeSessionDownloadedBytesForRuns(
          state.sessionDownloadedBytes,
          mergedRuns,
        ),
        activeBatchId: deriveActiveBatchId(
          state.batches,
          mergedRuns,
          state.activeBatchId,
        ),
        loading: false,
        error: null,
      };
    }
    case "load_failed":
      return { ...state, loading: false, error: action.message };
    case "settings_loaded":
      return { ...state, settings: action.settings };
    case "subscription_failed":
      return {
        ...state,
        subscriptionError: action.message,
        subscriptionRetained: action.retained,
      };
    case "subscription_succeeded":
      return {
        ...state,
        subscriptionError: null,
        subscriptionRetained: false,
        subscriptionRevision: state.subscriptionRevision + 1,
      };
    case "event_received": {
      if (
        (action.event.type === "verification_required" ||
          action.event.type === "verification_resolved") &&
        (state.excludedHosts[action.event.run_id] ?? []).includes(
          action.event.host,
        )
      ) {
        // Exclusion is permanent for the run: late verification hints for the
        // excluded host must not resurrect a row or banner.
        return state;
      }
      const applied = applyAppEvent(state, action.event);
      if (applied === state) {
        return state;
      }
      let next = applied;
      if (action.event.type === "run_data_changed") {
        const runId = action.event.run_id;
        const existing = next.runDataSeq[runId] ?? {};
        const nextKinds = { ...existing };
        for (const kind of action.event.kinds) {
          nextKinds[kind] = action.event.seq;
        }
        next = {
          ...next,
          runDataSeq: { ...next.runDataSeq, [runId]: nextKinds },
        };
      }
      if (
        action.event.type === "verification_required" ||
        action.event.type === "verification_resolved" ||
        action.event.type === "run_finished" ||
        (action.event.type === "run_state_changed" &&
          action.event.state !== "awaiting_verification")
      ) {
        const waiting = withoutWaiting(
          next.verificationWaiting,
          action.event.run_id,
        );
        if (waiting !== next.verificationWaiting) {
          next = { ...next, verificationWaiting: waiting };
        }
      }
      if (
        action.event.type === "run_state_changed" ||
        action.event.type === "run_progress" ||
        action.event.type === "run_finished" ||
        action.event.type === "verification_required" ||
        action.event.type === "verification_resolved"
      ) {
        next = {
          ...next,
          runEpochs: bumpRunEpoch(next.runEpochs, action.event.run_id),
        };
      }
      if (action.event.type === "run_finished") {
        next = {
          ...next,
          runFinishedRevision: next.runFinishedRevision + 1,
        };
      }
      if (action.event.type === "batch_progress") {
        const batchId = action.event.batch_id;
        const cached = next.batches[batchId];
        const batches = cached
          ? {
              ...next.batches,
              [batchId]: {
                ...cached,
                total_runs: action.event.total_runs,
                active_runs: action.event.active_runs,
                queued_runs: action.event.queued_runs,
                completed_runs: action.event.completed_runs,
                failed_runs: action.event.failed_runs,
              },
            }
          : next.batches;
        let activeBatchId = next.activeBatchId;
        if (action.event.active_runs > 0) {
          activeBatchId = batchId;
        } else if (activeBatchId === batchId) {
          activeBatchId = null;
        }
        const batchEpochs = {
          ...next.batchEpochs,
          [batchId]: (next.batchEpochs[batchId] ?? 0) + 1,
        };
        return { ...next, batches, activeBatchId, batchEpochs };
      }
      const batches = syncBatchesWithRuns(next.batches, next.runs);
      const activeBatchId = deriveActiveBatchId(
        batches,
        next.runs,
        next.activeBatchId,
      );
      if (batches !== next.batches || activeBatchId !== next.activeBatchId) {
        next = { ...next, batches, activeBatchId };
      }
      return next;
    }
    case "site_saved":
      return {
        ...state,
        sites: upsertById(state.sites, "site_id", action.site),
      };
    case "site_deleted":
      return {
        ...state,
        sites: state.sites.filter((site) => site.site_id !== action.siteId),
      };
    case "pattern_sets_load_started":
      return {
        ...state,
        patternSetsLoading: true,
        patternSetsError: null,
      };
    case "pattern_sets_loaded": {
      if (action.baseRevision !== state.patternSetsRevision) {
        return state;
      }
      return {
        ...state,
        patternSets: action.patternSets,
        patternSetsLoading: false,
        patternSetsError: null,
      };
    }
    case "pattern_sets_load_failed": {
      if (action.baseRevision !== state.patternSetsRevision) {
        return state;
      }
      return {
        ...state,
        patternSetsLoading: false,
        patternSetsError: action.message,
      };
    }
    case "pattern_set_saved":
      return {
        ...state,
        patternSets: upsertById(
          state.patternSets,
          "pattern_set_id",
          action.patternSet,
        ),
        patternSetsLoading: false,
        patternSetsError: null,
        patternSetsRevision: state.patternSetsRevision + 1,
      };
    case "pattern_set_deleted":
      return {
        ...state,
        patternSets: state.patternSets.filter(
          (set) => set.pattern_set_id !== action.patternSetId,
        ),
        patternSetsLoading: false,
        patternSetsError: null,
        patternSetsRevision: state.patternSetsRevision + 1,
      };
    case "run_snapshot_query_started": {
      return {
        ...state,
        runSnapshotQueryBases: {
          ...state.runSnapshotQueryBases,
          [action.requestId]: {
            runId: action.runId,
            epoch: state.runEpochs[action.runId] ?? 0,
          },
        },
      };
    }
    case "run_snapshot_query_failed": {
      if (!(action.requestId in state.runSnapshotQueryBases)) {
        return state;
      }
      const nextQueryBases = { ...state.runSnapshotQueryBases };
      delete nextQueryBases[action.requestId];
      return { ...state, runSnapshotQueryBases: nextQueryBases };
    }
    case "run_snapshot_loaded": {
      const runId = action.run.run_id;
      const requestId = action.requestId;
      let nextQueryBases = state.runSnapshotQueryBases;
      if (requestId !== undefined && requestId in nextQueryBases) {
        nextQueryBases = { ...nextQueryBases };
        delete nextQueryBases[requestId];
      }
      const queryBase =
        requestId !== undefined
          ? state.runSnapshotQueryBases[requestId]
          : undefined;
      const expectedEpoch =
        action.baseEpoch ??
        (queryBase && queryBase.runId === runId ? queryBase.epoch : undefined);
      const currentEpoch = state.runEpochs[runId] ?? 0;
      const reportedSessionBytes =
        recordSessionDownloadedBytes(
          state.sessionDownloadedBytes,
          runId,
          action.run.progress.downloaded_bytes,
        ) ?? state.sessionDownloadedBytes;
      if (expectedEpoch !== undefined && currentEpoch > expectedEpoch) {
        // A newer event or command state arrived after this get_run query
        // started; ignore the stale snapshot instead of overwriting it.
        return nextQueryBases === state.runSnapshotQueryBases
          ? state
          : {
              ...state,
              sessionDownloadedBytes: reportedSessionBytes,
              runSnapshotQueryBases: nextQueryBases,
            };
      }
      const existingRun = state.runs.find(
        (candidate) => candidate.run_id === runId,
      );
      const excluded = state.excludedHosts[runId] ?? [];
      let run = sanitizeIncomingRun(action.run, excluded);
      if (
        existingRun &&
        isTerminalRunState(existingRun.state) &&
        !isTerminalRunState(run.state)
      ) {
        // Terminal states are final; never let a stale snapshot reopen a run.
        run = existingRun;
      }
      const previousPendingHost =
        existingRun?.pending_verification?.host ?? null;
      const nextPendingHost = run.pending_verification?.host ?? null;
      let verificationOutcomes = state.verificationOutcomes;
      if (
        previousPendingHost !== null &&
        previousPendingHost !== nextPendingHost
      ) {
        // The authoritative snapshot no longer has this pending host (or it
        // changed), so any failed/resolved status for it is stale.
        verificationOutcomes = withoutOutcome(
          verificationOutcomes,
          runId,
          previousPendingHost,
        );
      }
      const waitingHost = state.verificationWaiting[runId];
      const waitingStale =
        waitingHost !== undefined &&
        (waitingHost !== nextPendingHost ||
          run.state !== "awaiting_verification");
      const snapshotChanged =
        !existingRun || !sameRunSummary(existingRun, run);
      const nextRuns = snapshotChanged
        ? upsertById(state.runs, "run_id", run)
        : state.runs;
      const batches = snapshotChanged
        ? syncBatchesWithRuns(state.batches, nextRuns)
        : state.batches;
      const activeBatchId = deriveActiveBatchId(
        batches,
        nextRuns,
        state.activeBatchId,
      );
      return {
        ...state,
        runs: nextRuns,
        verificationOutcomes,
        verificationWaiting: waitingStale
          ? withoutWaiting(state.verificationWaiting, runId)
          : state.verificationWaiting,
        runEpochs: bumpRunEpoch(state.runEpochs, runId),
        sessionDownloadedBytes: reportedSessionBytes,
        runSnapshotQueryBases: nextQueryBases,
        batches,
        activeBatchId,
      };
    }
    case "batch_query_started": {
      return {
        ...state,
        batchQueryBases: {
          ...state.batchQueryBases,
          [action.requestId]: {
            batchId: action.batchId,
            baseEpochs: state.runEpochs,
            batchEpoch: state.batchEpochs[action.batchId] ?? 0,
          },
        },
      };
    }
    case "batch_query_failed": {
      if (!(action.requestId in state.batchQueryBases)) {
        return state;
      }
      const nextQueryBases = { ...state.batchQueryBases };
      delete nextQueryBases[action.requestId];
      return { ...state, batchQueryBases: nextQueryBases };
    }
    case "batch_loaded": {
      const batch = action.batch;
      const batchId = batch.batch_id;
      const requestId = action.requestId;
      let nextQueryBases = state.batchQueryBases;
      const queryBase =
        requestId !== undefined
          ? state.batchQueryBases[requestId]
          : undefined;
      if (requestId !== undefined && requestId in nextQueryBases) {
        nextQueryBases = { ...nextQueryBases };
        delete nextQueryBases[requestId];
      }
      const appliedGeneration = state.batchRefreshApplied[batchId] ?? 0;
      if (requestId !== undefined && requestId <= appliedGeneration) {
        return nextQueryBases === state.batchQueryBases
          ? state
          : { ...state, batchQueryBases: nextQueryBases };
      }
      const baseEpochs =
        action.baseEpochs ??
        (queryBase && queryBase.batchId === batchId
          ? queryBase.baseEpochs
          : undefined) ??
        state.runEpochs;
      const baseBatchEpoch =
        action.baseBatchEpoch ??
        (queryBase && queryBase.batchId === batchId
          ? queryBase.batchEpoch
          : undefined);
      if (
        baseBatchEpoch !== undefined &&
        (state.batchEpochs[batchId] ?? 0) > baseBatchEpoch
      ) {
        // A newer batch_progress hint arrived after this get_batch query
        // started; ignore the stale batch snapshot.
        return nextQueryBases === state.batchQueryBases
          ? state
          : { ...state, batchQueryBases: nextQueryBases };
      }
      let runs = state.runs;
      let runEpochs = state.runEpochs;
      const memberRuns: RunSummary[] = [];
      const existingBatch = state.batches[batchId];
      for (const incomingRaw of batch.runs) {
        const runId = incomingRaw.run_id;
        const localEpoch = state.runEpochs[runId] ?? 0;
        const baseEpoch = baseEpochs[runId] ?? 0;
        if (localEpoch > baseEpoch) {
          const existingRun =
            runs.find((candidate) => candidate.run_id === runId) ??
            existingBatch?.runs.find((candidate) => candidate.run_id === runId);
          if (existingRun) {
            memberRuns.push(existingRun);
          }
          continue;
        }
        const incoming = sanitizeIncomingRun(
          incomingRaw,
          state.excludedHosts[runId] ?? [],
        );
        const existing = runs.find(
          (candidate) => candidate.run_id === runId,
        );
        if (existing) {
          const merged = mergeAuthoritativeRun(existing, incoming);
          if (!sameRunSummary(existing, merged)) {
            runs = upsertById(runs, "run_id", merged);
            runEpochs = bumpRunEpoch(runEpochs, runId);
            memberRuns.push(merged);
          } else {
            memberRuns.push(existing);
          }
        } else {
          runs = upsertById(runs, "run_id", incoming);
          runEpochs = bumpRunEpoch(runEpochs, runId);
          memberRuns.push(incoming);
        }
      }
      const nextBatch: BatchSummary = {
        ...batch,
        ...batchCounts(memberRuns),
        total_runs: memberRuns.length,
        runs: memberRuns,
      };
      const batches = {
        ...state.batches,
        [batchId]: nextBatch,
      };
      let activeBatchId = state.activeBatchId;
      if (action.activate === true || nextBatch.active_runs > 0) {
        activeBatchId = batchId;
      } else if (
        activeBatchId === batchId &&
        nextBatch.active_runs === 0
      ) {
        activeBatchId = null;
      }
      if (activeBatchId === null) {
        activeBatchId = deriveActiveBatchId(batches, runs, null);
      }
      const nextApplied =
        requestId !== undefined && requestId > appliedGeneration
          ? requestId
          : appliedGeneration;
      const batchRefreshApplied =
        requestId !== undefined
          ? { ...state.batchRefreshApplied, [batchId]: nextApplied }
          : state.batchRefreshApplied;
      return {
        ...state,
        runs,
        runEpochs,
        sessionDownloadedBytes: mergeSessionDownloadedBytesForRuns(
          state.sessionDownloadedBytes,
          [...memberRuns, ...action.batch.runs],
        ),
        batches,
        activeBatchId,
        batchProgress: withoutBatchProgress(state.batchProgress, batchId),
        batchQueryBases: nextQueryBases,
        batchRefreshApplied,
      };
    }
    case "batch_started": {
      const nextRuns = [...action.runs];
      let runs = state.runs;
      let runEpochs = state.runEpochs;
      const persistedRuns: RunSummary[] = [];
      for (const incomingRaw of nextRuns) {
        const incoming = sanitizeIncomingRun(
          incomingRaw,
          state.excludedHosts[incomingRaw.run_id] ?? [],
        );
        const existing = runs.find(
          (candidate) => candidate.run_id === incoming.run_id,
        );
        if (existing) {
          const merged = mergeAuthoritativeRun(existing, incoming);
          persistedRuns.push(merged);
          if (!sameRunSummary(existing, merged)) {
            runs = upsertById(runs, "run_id", merged);
            runEpochs = bumpRunEpoch(runEpochs, merged.run_id);
          }
        } else {
          persistedRuns.push(incoming);
          runs = upsertById(runs, "run_id", incoming);
          runEpochs = bumpRunEpoch(runEpochs, incoming.run_id);
        }
      }
      const batch = buildBatchSummary(
        action.batchId,
        persistedRuns,
        action.globalConcurrency,
        persistedRuns[0]?.created_at ?? "",
      );
      const batches = {
        ...state.batches,
        [batch.batch_id]: batch,
      };
      return {
        ...state,
        runs,
        runEpochs,
        sessionDownloadedBytes: mergeSessionDownloadedBytesForRuns(
          state.sessionDownloadedBytes,
          persistedRuns,
        ),
        batches,
        activeBatchId: action.batchId,
        batchProgress: withoutBatchProgress(
          state.batchProgress,
          action.batchId,
        ),
        settings: state.settings
          ? {
              ...state.settings,
              global_concurrency: action.globalConcurrency,
            }
          : state.settings,
      };
    }
    case "runs_refresh_started": {
      return {
        ...state,
        runsRefreshBaseEpochs: {
          ...state.runsRefreshBaseEpochs,
          [action.requestId]: state.runEpochs,
        },
      };
    }
    case "runs_refresh_failed": {
      if (!(action.requestId in state.runsRefreshBaseEpochs)) {
        return state;
      }
      const nextBaseEpochs = { ...state.runsRefreshBaseEpochs };
      delete nextBaseEpochs[action.requestId];
      return { ...state, runsRefreshBaseEpochs: nextBaseEpochs };
    }
    case "runs_refreshed": {
      const requestId = action.requestId;
      let nextBaseEpochs = state.runsRefreshBaseEpochs;
      if (requestId !== undefined && requestId in nextBaseEpochs) {
        nextBaseEpochs = { ...nextBaseEpochs };
        delete nextBaseEpochs[requestId];
      }
      if (requestId !== undefined && requestId <= state.runsRefreshApplied) {
        return nextBaseEpochs === state.runsRefreshBaseEpochs
          ? state
          : { ...state, runsRefreshBaseEpochs: nextBaseEpochs };
      }
      const baseEpochs =
        action.baseEpochs ??
        (requestId !== undefined
          ? state.runsRefreshBaseEpochs[requestId]
          : undefined) ??
        state.runEpochs;
      const merged = mergeRefreshedRuns(
        state.runs,
        action.runs,
        state.excludedHosts,
        state.runEpochs,
        baseEpochs,
        state.runRefreshEpochs,
      );
      const runs = merged.runs;
      const nextApplied =
        requestId !== undefined && requestId > state.runsRefreshApplied
          ? requestId
          : state.runsRefreshApplied;
      if (
        runs === state.runs &&
        nextApplied === state.runsRefreshApplied &&
        nextBaseEpochs === state.runsRefreshBaseEpochs
      ) {
        return state;
      }
      const batches = syncBatchesWithRuns(state.batches, runs);
      const activeBatchId = deriveActiveBatchId(
        batches,
        runs,
        state.activeBatchId,
      );
      return {
        ...state,
        runs,
        runEpochs: merged.runEpochs,
        runRefreshEpochs: merged.runRefreshEpochs,
        sessionDownloadedBytes: mergeSessionDownloadedBytesForRuns(
          state.sessionDownloadedBytes,
          [...runs, ...action.runs],
        ),
        runsRefreshApplied: nextApplied,
        runsRefreshBaseEpochs: nextBaseEpochs,
        batches,
        activeBatchId,
      };
    }
    case "active_runs_query_started":
      return {
        ...state,
        activeRunsQueryBases: {
          ...state.activeRunsQueryBases,
          [action.requestId]: state.runEpochs,
        },
        activeRunsQuerying: true,
        activeRunsError: null,
      };
    case "active_runs_query_failed": {
      const nextBases = { ...state.activeRunsQueryBases };
      delete nextBases[action.requestId];
      if (
        !(action.requestId in state.activeRunsQueryBases) &&
        !state.activeRunsQuerying
      ) {
        return state;
      }
      return {
        ...state,
        activeRunsQueryBases: nextBases,
        activeRunsQuerying: false,
      };
    }
    case "active_runs_loaded": {
      const requestId = action.requestId;
      let nextBases = state.activeRunsQueryBases;
      if (requestId in nextBases) {
        nextBases = { ...nextBases };
        delete nextBases[requestId];
      }
      if (requestId <= state.activeRunsRefreshApplied) {
        return nextBases === state.activeRunsQueryBases
          ? state
          : { ...state, activeRunsQueryBases: nextBases };
      }
      const baseEpochs =
        action.baseEpochs ?? state.activeRunsQueryBases[requestId] ?? state.runEpochs;
      let runs = state.runs;
      let runEpochs = state.runEpochs;
      // Prefer the more current/higher-progress/advanced-state summary when
      // concurrent per-state queries return the same run_id.
      const incomingById = new Map<string, RunSummary>();
      for (const incoming of action.runs) {
        const existingIncoming = incomingById.get(incoming.run_id);
        incomingById.set(
          incoming.run_id,
          existingIncoming
            ? selectPreferredActiveRunSummary(existingIncoming, incoming)
            : incoming,
        );
      }
      let runsChanged = false;
      for (const incomingRaw of incomingById.values()) {
        const localEpoch = state.runEpochs[incomingRaw.run_id] ?? 0;
        const baseEpoch = baseEpochs[incomingRaw.run_id] ?? 0;
        const existing = runs.find(
          (candidate) => candidate.run_id === incomingRaw.run_id,
        );
        if (localEpoch > baseEpoch && existing) {
          // A newer event/snapshot/command arrived after this query started;
          // keep the newer state instead of overwriting it with the stale list.
          continue;
        }
        const incoming = sanitizeIncomingRun(
          incomingRaw,
          state.excludedHosts[incomingRaw.run_id] ?? [],
        );
        if (existing) {
          const merged = mergeAuthoritativeRun(existing, incoming);
          if (!sameRunSummary(existing, merged)) {
            runs = upsertById(runs, "run_id", merged);
            runEpochs = bumpRunEpoch(runEpochs, incoming.run_id);
            runsChanged = true;
          }
        } else {
          // Even when an event for a not-yet-known run bumped its local epoch
          // past the baseline, insert the sanitized incoming summary so the
          // run is not silently dropped.
          runs = upsertById(runs, "run_id", incoming);
          runEpochs = bumpRunEpoch(runEpochs, incoming.run_id);
          runsChanged = true;
        }
      }
      const removedRunIds = new Set<string>();
      if (action.complete) {
        // A complete active-state snapshot is authoritative: remove stale
        // active cache entries that are absent unless a newer event/command
        // bumped their local epoch after this query started.
        const reconciled: RunSummary[] = [];
        let removed = false;
        for (const run of runs) {
          if (
            !isTerminalRunState(run.state) &&
            !incomingById.has(run.run_id)
          ) {
            const localEpoch = state.runEpochs[run.run_id] ?? 0;
            const baseEpoch = baseEpochs[run.run_id] ?? 0;
            if (localEpoch <= baseEpoch) {
              runEpochs = bumpRunEpoch(runEpochs, run.run_id);
              removedRunIds.add(run.run_id);
              removed = true;
              continue;
            }
          }
          reconciled.push(run);
        }
        if (removed) {
          runs = reconciled;
          runsChanged = true;
        }
      }
      let batches = runsChanged
        ? syncBatchesWithRuns(state.batches, runs)
        : state.batches;
      if (removedRunIds.size > 0) {
        let batchesChanged = false;
        const nextBatches = { ...batches };
        for (const [batchId, batch] of Object.entries(batches)) {
          if (!batch.runs.some((run) => removedRunIds.has(run.run_id))) {
            continue;
          }
          const remaining = batch.runs.filter(
            (run) => !removedRunIds.has(run.run_id),
          );
          nextBatches[batchId] = {
            ...batch,
            ...batchCounts(remaining),
            runs: remaining,
          };
          batchesChanged = true;
        }
        if (batchesChanged) {
          batches = nextBatches;
        }
      }
      const activeBatchId = deriveActiveBatchId(
        batches,
        runs,
        state.activeBatchId,
      );
      const errorText =
        action.errors && action.errors.length > 0
          ? action.errors.join(" ")
          : null;
      return {
        ...state,
        runs,
        runEpochs,
        sessionDownloadedBytes: mergeSessionDownloadedBytesForRuns(
          state.sessionDownloadedBytes,
          [...runs, ...action.runs],
        ),
        batches,
        activeBatchId,
        activeRunsRefreshApplied: requestId,
        activeRunsQueryBases: nextBases,
        activeRunsLoadedRevision: state.activeRunsLoadedRevision + 1,
        activeRunsError: errorText,
        activeRunsQuerying: false,
      };
    }
    case "run_config_loaded":
      return {
        ...state,
        runConfigs: { ...state.runConfigs, [action.runId]: action.config },
      };
    case "run_log_page_loaded": {
      const existing = state.runFetchedLogs[action.runId] ?? [];
      const merged = mergeRetainedLogEntries(existing, action.items);
      const alreadyLoaded = state.runLogsLoaded[action.runId] === true;
      // Refreshing the newest page when older pages were already loaded must
      // not rewind the older-page cursor.
      const advanceCursor = action.older === true || !alreadyLoaded;
      return {
        ...state,
        runFetchedLogs: { ...state.runFetchedLogs, [action.runId]: merged },
        runLogCursors: advanceCursor
          ? {
              ...state.runLogCursors,
              [action.runId]: action.nextCursor,
            }
          : state.runLogCursors,
        runLogsLoaded: { ...state.runLogsLoaded, [action.runId]: true },
      };
    }
    case "host_excluded": {
      let changed = false;
      const runs = state.runs.map((run) => {
        if (
          run.run_id === action.runId &&
          run.pending_verification?.host === action.host
        ) {
          changed = true;
          return { ...run, pending_verification: null };
        }
        return run;
      });
      const verificationOutcomes = withoutOutcome(
        state.verificationOutcomes,
        action.runId,
        action.host,
      );
      const outcomesChanged = verificationOutcomes !== state.verificationOutcomes;
      const waitingHost = state.verificationWaiting[action.runId];
      const waitingChanged = waitingHost === action.host;
      const excluded = state.excludedHosts[action.runId] ?? [];
      const hostAlreadyExcluded = excluded.includes(action.host);
      if (!changed && !outcomesChanged && !waitingChanged && hostAlreadyExcluded) {
        return state;
      }
      const nextRuns = changed ? runs : state.runs;
      return {
        ...state,
        runs: nextRuns,
        verificationOutcomes,
        verificationWaiting: waitingChanged
          ? withoutWaiting(state.verificationWaiting, action.runId)
          : state.verificationWaiting,
        excludedHosts: hostAlreadyExcluded
          ? state.excludedHosts
          : {
              ...state.excludedHosts,
              [action.runId]: [...excluded, action.host],
            },
        runEpochs: bumpRunEpoch(state.runEpochs, action.runId),
        batches: changed
          ? syncBatchesWithRuns(state.batches, nextRuns)
          : state.batches,
      };
    }
    case "verification_waiting_started":
      return {
        ...state,
        verificationWaiting: {
          ...state.verificationWaiting,
          [action.runId]: action.host,
        },
      };
    case "verification_waiting_cleared": {
      const verificationWaiting = withoutWaiting(
        state.verificationWaiting,
        action.runId,
      );
      return verificationWaiting === state.verificationWaiting
        ? state
        : { ...state, verificationWaiting };
    }
    case "verification_outcome_cleared": {
      const verificationOutcomes = withoutOutcome(
        state.verificationOutcomes,
        action.runId,
        action.host,
      );
      return verificationOutcomes === state.verificationOutcomes
        ? state
        : { ...state, verificationOutcomes };
    }
  }
}

/** All loaded log lines for a run: explicitly fetched pages plus live ring. */
export function selectRunLogs(state: AppStoreState, runId: string): LogEntry[] {
  return combineLogEntries(
    state.runFetchedLogs[runId] ?? [],
    state.runLogs[runId] ?? [],
  );
}

export { describeError } from "@/lib/ipc/api";

function replayBufferedEvents(
  events: readonly AppEvent[],
  dispatch: React.Dispatch<AppStoreAction>,
) {
  // Sort run-scoped events by seq while leaving batch_progress events in the
  // slots they originally occupied; a total order avoids non-transitive
  // comparators dropping earlier-seq events.
  const slots: Array<AppEvent | undefined> = new Array(events.length);
  const runEvents: Array<{ event: AppEvent; index: number; seq: number }> = [];
  events.forEach((event, index) => {
    if (event.type === "batch_progress") {
      slots[index] = event;
    } else {
      runEvents.push({ event, index, seq: event.seq });
    }
  });
  runEvents.sort((left, right) => left.seq - right.seq || left.index - right.index);
  let runIndex = 0;
  for (let index = 0; index < slots.length; index += 1) {
    if (slots[index] === undefined) {
      slots[index] = runEvents[runIndex]?.event;
      runIndex += 1;
    }
  }
  for (const event of slots) {
    if (event !== undefined) {
      dispatch({ type: "event_received", event });
    }
  }
}

interface AppStoreContextValue {
  state: AppStoreState;
  dispatch: React.Dispatch<AppStoreAction>;
  resubscribeEvents: () => Promise<void>;
  refreshRuns: () => Promise<void>;
  refreshActiveRuns: () => Promise<ActiveRunsSnapshot>;
  refreshSettings: () => Promise<void>;
}

const AppStoreContext = createContext<AppStoreContextValue | null>(null);

export function AppStoreProvider({ children }: { children: ReactNode }) {
  const api = useMultiCrawlerApi();
  const [state, dispatch] = useReducer(appStoreReducer, initialAppStoreState);
  const unsubscribeRef = useRef<(() => void) | null>(null);
  const pendingEventsRef = useRef<AppEvent[] | null>(null);
  const nextGenerationRef = useRef(0);
  const acceptedGenerationRef = useRef(0);
  const mountedRef = useRef(true);
  const refreshGenerationRef = useRef(0);

  const subscribe = useCallback(async () => {
    const generation = ++nextGenerationRef.current;
    try {
      const unsubscribe = await api.subscribeEvents((event) => {
        if (pendingEventsRef.current !== null) {
          pendingEventsRef.current.push(event);
          return;
        }
        dispatch({ type: "event_received", event });
      });
      if (!mountedRef.current) {
        unsubscribe();
        return;
      }
      if (generation <= acceptedGenerationRef.current) {
        // A newer handshake was already accepted; retire this older one.
        unsubscribe();
        return;
      }
      acceptedGenerationRef.current = generation;
      const previous = unsubscribeRef.current;
      unsubscribeRef.current = unsubscribe;
      // The backend (or TauriApi) kept the old channel active until the new
      // one was accepted; only now retire the previous local handle.
      if (previous !== null && previous !== unsubscribe) {
        previous();
      }
      dispatch({ type: "subscription_succeeded" });
    } catch (error: unknown) {
      if (!mountedRef.current || generation <= acceptedGenerationRef.current) {
        return;
      }
      dispatch({
        type: "subscription_failed",
        message: describeError(error),
        retained: unsubscribeRef.current !== null,
      });
    }
  }, [api]);

  const refreshRuns = useCallback(async () => {
    const requestId = ++refreshGenerationRef.current;
    // The reducer captures the epoch baseline in dispatch order, so events
    // applied before the request cannot be overwritten by its response.
    dispatch({ type: "runs_refresh_started", requestId });
    try {
      const page = await api.listRuns();
      if (mountedRef.current) {
        dispatch({
          type: "runs_refreshed",
          runs: page.items,
          requestId,
        });
      }
    } catch {
      // list_runs is optional until the Stage 4 client lands; keep the
      // existing snapshot/event state when a refresh fails.
      if (mountedRef.current) {
        dispatch({ type: "runs_refresh_failed", requestId });
      }
    }
  }, [api]);

  const refreshSettings = useCallback(async () => {
    try {
      const settings = await api.getAppSettings();
      if (mountedRef.current) {
        dispatch({ type: "settings_loaded", settings });
      }
    } catch {
      // Settings resync is best-effort; the last authoritative value stays in
      // the store and the Settings view surfaces its own load errors.
    }
  }, [api]);

  const activeRunsRunRef = useRef<Promise<ActiveRunsSnapshot> | null>(null);
  const activeRunsTailRef = useRef<Promise<ActiveRunsSnapshot> | null>(null);
  const activeRunsCoalesceRef = useRef(false);

  const refreshActiveRuns = useCallback((): Promise<ActiveRunsSnapshot> => {
    const execute = (): Promise<ActiveRunsSnapshot> => {
      const requestId = nextActiveRunsRequestId();
      dispatch({ type: "active_runs_query_started", requestId });
      // Same-tick callers (bootstrap + initial view mount) share this query.
      activeRunsCoalesceRef.current = true;
      void Promise.resolve().then(() => {
        activeRunsCoalesceRef.current = false;
      });
      const run = (async (): Promise<ActiveRunsSnapshot> => {
        try {
          const result = await fetchActiveRunsSnapshot(api);
          if (mountedRef.current) {
            dispatch({
              type: "active_runs_loaded",
              requestId,
              runs: result.runs,
              complete: result.complete,
              errors: result.errors,
            });
          }
          return result;
        } catch (caught: unknown) {
          const message = describeError(caught);
          if (mountedRef.current) {
            dispatch({
              type: "active_runs_loaded",
              requestId,
              runs: [],
              complete: false,
              errors: [message],
            });
          }
          return { runs: [], errors: [message], complete: false };
        }
      })();
      const wrapped = run.finally(() => {
        if (activeRunsRunRef.current === wrapped) {
          activeRunsRunRef.current = null;
        }
      });
      activeRunsRunRef.current = wrapped;
      return wrapped;
    };

    const current = activeRunsRunRef.current;
    if (current) {
      if (activeRunsCoalesceRef.current) {
        return current;
      }
      // A later refresh/resubscribe/event request arrived while a query was
      // in flight: queue one trailing follow-up snapshot and coalesce all
      // further callers onto it.
      if (activeRunsTailRef.current) {
        return activeRunsTailRef.current;
      }
      const tail = current.then(
        () => {
          activeRunsTailRef.current = null;
          return execute();
        },
        () => {
          activeRunsTailRef.current = null;
          return execute();
        },
      );
      activeRunsTailRef.current = tail;
      return tail;
    }
    return execute();
  }, [api]);

  const resubscribeEvents = useCallback(async () => {
    await subscribe();
    // Re-query authoritative run summaries and app settings to rebuild
    // pending verification state and app-wide defaults after resubscribe;
    // active-state reconciliation runs last so its complete snapshot cannot be
    // raced by the paginated runs refresh. Failures stay non-fatal like the
    // initial optional Stage 4 load.
    await Promise.all([refreshRuns(), refreshSettings()]);
    await refreshActiveRuns();
  }, [refreshActiveRuns, refreshRuns, refreshSettings, subscribe]);

  useEffect(() => {
    mountedRef.current = true;
    let cancelled = false;
    pendingEventsRef.current = [];
    dispatch({ type: "load_started" });
    void subscribe();

    const optional = Promise.allSettled([api.listPatternSets(), api.listRuns()]);
    void Promise.all([api.getAppInfo(), api.getAppSettings(), api.listSites(), optional])
      .then(([appInfo, settings, sites, [patternSetsResult, runsResult]]) => {
        if (cancelled) {
          return;
        }
        dispatch({
          type: "snapshot_loaded",
          appInfo,
          settings,
          sites,
          patternSets:
            patternSetsResult.status === "fulfilled" ? patternSetsResult.value : [],
          patternSetsError:
            patternSetsResult.status === "rejected"
              ? describeError(patternSetsResult.reason)
              : null,
          patternSetsBaseRevision: 0,
          runs:
            runsResult.status === "fulfilled" ? runsResult.value.items : [],
        });
        const buffered = pendingEventsRef.current ?? [];
        pendingEventsRef.current = null;
        replayBufferedEvents(buffered, dispatch);
        // Load the complete active-state set after the bootstrap snapshot so
        // the top active-run count includes older runs beyond the first
        // listRuns page and stale active entries are reconciled cleanly.
        void refreshActiveRuns();
      })
      .catch((error: unknown) => {
        if (cancelled) {
          return;
        }
        pendingEventsRef.current = null;
        dispatch({ type: "load_failed", message: describeError(error) });
      });

    return () => {
      cancelled = true;
      mountedRef.current = false;
      nextGenerationRef.current += 1;
      acceptedGenerationRef.current = nextGenerationRef.current;
      pendingEventsRef.current = null;
      unsubscribeRef.current?.();
      unsubscribeRef.current = null;
    };
  }, [api, refreshActiveRuns, subscribe]);

  const value = useMemo(
    () => ({
      state,
      dispatch,
      resubscribeEvents,
      refreshRuns,
      refreshActiveRuns,
      refreshSettings,
    }),
    [
      state,
      resubscribeEvents,
      refreshRuns,
      refreshActiveRuns,
      refreshSettings,
    ],
  );

  return <AppStoreContext.Provider value={value}>{children}</AppStoreContext.Provider>;
}

export function useAppStore(): AppStoreContextValue {
  const value = useContext(AppStoreContext);
  if (!value) {
    throw new Error("useAppStore must be used inside AppStoreProvider");
  }
  return value;
}
