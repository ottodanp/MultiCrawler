"use client";

import { createContext, useContext, useMemo, type ReactNode } from "react";
import type { MultiCrawlerApi } from "./api";
import { MockApi } from "./mock-api";
import { TauriApi } from "./tauri-api";

const ApiContext = createContext<MultiCrawlerApi | null>(null);

function hasTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

export function createRuntimeApi(): MultiCrawlerApi {
  return hasTauriRuntime() ? new TauriApi() : new MockApi();
}

export function MultiCrawlerApiProvider({
  api,
  children,
}: {
  api?: MultiCrawlerApi;
  children: ReactNode;
}) {
  const resolvedApi = useMemo(() => api ?? createRuntimeApi(), [api]);
  return <ApiContext.Provider value={resolvedApi}>{children}</ApiContext.Provider>;
}

export function useMultiCrawlerApi(): MultiCrawlerApi {
  const api = useContext(ApiContext);
  if (!api) {
    throw new Error("useMultiCrawlerApi must be used inside MultiCrawlerApiProvider");
  }
  return api;
}
