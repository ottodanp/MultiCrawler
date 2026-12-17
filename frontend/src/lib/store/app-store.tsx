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
import { isCmdError } from "@/lib/ipc/api";
import { useMultiCrawlerApi } from "@/lib/ipc/api-context";
import type {
  AppEvent,
  AppInfo,
  AppSettings,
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
  mergeRetainedLogEntries,
  type EventReducerState,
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
  loading: boolean;
  error: string | null;
  subscriptionError: string | null;
  subscriptionRetained: boolean;
  lastEvent: AppEvent | null;
  runSeq: Record<string, number>;
  /** Bounded live ring of `run_log` event entries (newest 500). */
  runLogs: Record<string, LogEntry[]>;
  /** Entries fetched explicitly through `list_run_logs`, including older pages. */
  runFetchedLogs: Record<string, LogEntry[]>;
  runLogCursors: Record<string, string | null>;
  runLogsLoaded: Record<string, boolean>;
  runConfigs: Record<string, RunConfigSnapshot>;
  runDataSeq: Record<string, Partial<Record<DataKind, number>>>;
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
  loading: true,
  error: null,
  subscriptionError: null,
  subscriptionRetained: false,
  lastEvent: null,
  runSeq: {},
  runLogs: {},
  runFetchedLogs: {},
  runLogCursors: {},
  runLogsLoaded: {},
  runConfigs: {},
  runDataSeq: {},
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
  | { type: "run_snapshot_loaded"; run: RunSummary }
  | { type: "run_config_loaded"; runId: string; config: RunConfigSnapshot }
  | {
      type: "run_log_page_loaded";
      runId: string;
      items: LogEntry[];
      nextCursor: string | null;
      /** True when this page was fetched via a cursor (older than the newest page). */
      older?: boolean;
    }
  | { type: "host_excluded"; runId: string; host: string };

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
      const mergedRuns = [...action.runs];
      for (const existingRun of state.runs) {
        if (!mergedRuns.some((run) => run.run_id === existingRun.run_id)) {
          mergedRuns.push(existingRun);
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
        loading: false,
        error: null,
      };
    }
    case "load_failed":
      return { ...state, loading: false, error: action.message };
    case "subscription_failed":
      return {
        ...state,
        subscriptionError: action.message,
        subscriptionRetained: action.retained,
      };
    case "subscription_succeeded":
      return state.subscriptionError === null && !state.subscriptionRetained
        ? state
        : { ...state, subscriptionError: null, subscriptionRetained: false };
    case "event_received": {
      const applied = applyAppEvent(state, action.event);
      if (applied === state) {
        return state;
      }
      if (action.event.type === "run_data_changed") {
        const runId = action.event.run_id;
        const existing = state.runDataSeq[runId] ?? {};
        const nextKinds = { ...existing };
        for (const kind of action.event.kinds) {
          nextKinds[kind] = action.event.seq;
        }
        return {
          ...applied,
          runDataSeq: { ...state.runDataSeq, [runId]: nextKinds },
        };
      }
      return applied;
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
    case "run_snapshot_loaded":
      return {
        ...state,
        runs: upsertById(state.runs, "run_id", action.run),
      };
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
      return changed ? { ...state, runs } : state;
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

export function describeError(error: unknown): string {
  if (isCmdError(error)) {
    return error.message;
  }
  if (typeof error === "string") {
    const trimmed = error.trim();
    return trimmed.length > 0 ? trimmed : "Unexpected backend error";
  }
  if (error instanceof Error) {
    return error.message;
  }
  return "Unexpected backend error";
}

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

  const resubscribeEvents = useCallback(() => subscribe(), [subscribe]);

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
  }, [api, subscribe]);

  const value = useMemo(
    () => ({ state, dispatch, resubscribeEvents }),
    [state, resubscribeEvents],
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
