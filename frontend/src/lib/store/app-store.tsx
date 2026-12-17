"use client";

import {
  createContext,
  useContext,
  useEffect,
  useMemo,
  useReducer,
  type ReactNode,
} from "react";
import { isCmdError } from "@/lib/ipc/api";
import { useMultiCrawlerApi } from "@/lib/ipc/api-context";
import type {
  AppEvent,
  AppInfo,
  AppSettings,
  PatternSet,
  RunSummary,
  SiteSummary,
} from "@/lib/ipc/types";

export interface AppStoreState {
  appInfo: AppInfo | null;
  settings: AppSettings | null;
  sites: SiteSummary[];
  patternSets: PatternSet[];
  runs: RunSummary[];
  loading: boolean;
  error: string | null;
  lastEvent: AppEvent | null;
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
  | { type: "event_received"; event: AppEvent };

export function appStoreReducer(
  state: AppStoreState,
  action: AppStoreAction,
): AppStoreState {
  switch (action.type) {
    case "load_started":
      return { ...state, loading: true, error: null };
    case "snapshot_loaded":
      return {
        ...state,
        appInfo: action.appInfo,
        settings: action.settings,
        sites: action.sites,
        patternSets: action.patternSets,
        runs: action.runs,
        loading: false,
        error: null,
      };
    case "load_failed":
      return { ...state, loading: false, error: action.message };
    case "event_received":
      return { ...state, lastEvent: action.event };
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
}

const AppStoreContext = createContext<AppStoreContextValue | null>(null);

export function AppStoreProvider({ children }: { children: ReactNode }) {
  const api = useMultiCrawlerApi();
  const [state, dispatch] = useReducer(appStoreReducer, initialAppStoreState);

  useEffect(() => {
    let cancelled = false;
    dispatch({ type: "load_started" });
    const unsubscribe = api.subscribeEvents((event) => {
      dispatch({ type: "event_received", event });
    });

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
      unsubscribe();
    };
  }, [api]);

  const value = useMemo(() => ({ state, dispatch }), [state]);

  return <AppStoreContext.Provider value={value}>{children}</AppStoreContext.Provider>;
}

export function useAppStore(): AppStoreContextValue {
  const value = useContext(AppStoreContext);
  if (!value) {
    throw new Error("useAppStore must be used inside AppStoreProvider");
  }
  return value;
}
