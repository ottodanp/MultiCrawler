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
  mergeLogEntries,
  type EventReducerState,
} from "./event-reducer";

export interface AppStoreState extends EventReducerState {
  appInfo: AppInfo | null;
  settings: AppSettings | null;
  sites: SiteSummary[];
  patternSets: PatternSet[];
  runs: RunSummary[];
  loading: boolean;
  error: string | null;
  lastEvent: AppEvent | null;
  runSeq: Record<string, number>;
  runLogs: Record<string, LogEntry[]>;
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
  runs: [],
  loading: true,
  error: null,
  lastEvent: null,
  runSeq: {},
  runLogs: {},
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
      runs: RunSummary[];
    }
  | { type: "load_failed"; message: string }
  | { type: "event_received"; event: AppEvent }
  | { type: "site_saved"; site: SiteSummary }
  | { type: "site_deleted"; siteId: string }
  | { type: "run_snapshot_loaded"; run: RunSummary }
  | { type: "run_config_loaded"; runId: string; config: RunConfigSnapshot }
  | {
      type: "run_log_page_loaded";
      runId: string;
      items: LogEntry[];
      nextCursor: string | null;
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
      return { ...state, loading: true, error: null };
    case "snapshot_loaded": {
      const mergedRuns = [...action.runs];
      for (const existingRun of state.runs) {
        if (!mergedRuns.some((run) => run.run_id === existingRun.run_id)) {
          mergedRuns.push(existingRun);
        }
      }
      return {
        ...state,
        appInfo: action.appInfo,
        settings: action.settings,
        sites: action.sites,
        patternSets: action.patternSets,
        runs: mergedRuns,
        loading: false,
        error: null,
      };
    }
    case "load_failed":
      return { ...state, loading: false, error: action.message };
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
      const existing = state.runLogs[action.runId] ?? [];
      const merged = mergeLogEntries(existing, action.items);
      return {
        ...state,
        runLogs: { ...state.runLogs, [action.runId]: merged },
        runLogCursors: {
          ...state.runLogCursors,
          [action.runId]: action.nextCursor,
        },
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

export function describeError(error: unknown): string {
  if (isCmdError(error)) {
    return error.message;
  }
  if (error instanceof Error) {
    return error.message;
  }
  return "Unexpected backend error";
}

interface AppStoreContextValue {
  state: AppStoreState;
  dispatch: React.Dispatch<AppStoreAction>;
  resubscribeEvents: () => void;
}

const AppStoreContext = createContext<AppStoreContextValue | null>(null);

export function AppStoreProvider({ children }: { children: ReactNode }) {
  const api = useMultiCrawlerApi();
  const [state, dispatch] = useReducer(appStoreReducer, initialAppStoreState);
  const unsubscribeRef = useRef<(() => void) | null>(null);

  const attachEvents = useCallback(
    (force: boolean) => {
      if (!force && unsubscribeRef.current) {
        return;
      }
      unsubscribeRef.current?.();
      unsubscribeRef.current = api.subscribeEvents((event) => {
        dispatch({ type: "event_received", event });
      });
    },
    [api],
  );

  const resubscribeEvents = useCallback(() => {
    attachEvents(true);
  }, [attachEvents]);

  useEffect(() => {
    let cancelled = false;
    dispatch({ type: "load_started" });
    attachEvents(false);
    Promise.all([
      api.getAppInfo(),
      api.getAppSettings(),
      api.listSites(),
      api.listPatternSets(),
      api.listRuns(),
    ])
      .then(([appInfo, settings, sites, patternSets, runPage]) => {
        if (cancelled) {
          return;
        }
        dispatch({
          type: "snapshot_loaded",
          appInfo,
          settings,
          sites,
          patternSets,
          runs: runPage.items,
        });
      })
      .catch((error: unknown) => {
        if (cancelled) {
          return;
        }
        dispatch({ type: "load_failed", message: describeError(error) });
      });

    return () => {
      cancelled = true;
      unsubscribeRef.current?.();
      unsubscribeRef.current = null;
    };
  }, [api, attachEvents]);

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
