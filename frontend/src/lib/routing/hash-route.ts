import { useCallback, useEffect, useState } from "react";

export const RUN_TABS = [
  "overview",
  "subdomains",
  "links",
  "chart",
  "findings",
  "files",
  "log",
] as const;

export type RunTab = (typeof RUN_TABS)[number];

export type Route =
  | { view: "dashboard" }
  | { view: "active" }
  | { view: "sites" }
  | { view: "site-new" }
  | { view: "site"; siteId: string }
  | { view: "batch"; batchId: string }
  | { view: "run"; runId: string; tab: RunTab }
  | { view: "chart-fullscreen"; runId: string }
  | { view: "history" }
  | { view: "patterns" }
  | { view: "settings" };

export type ViewName = Route["view"];

const DASHBOARD: Route = { view: "dashboard" };

function safeDecode(segment: string): string | null {
  try {
    return decodeURIComponent(segment);
  } catch {
    return null;
  }
}

export function parseHash(hash: string): Route {
  const raw = hash.startsWith("#") ? hash.slice(1) : hash;
  const withoutQuery = raw.split("?")[0] ?? "";
  const path = withoutQuery.replace(/^\/+/, "").replace(/\/+$/, "");
  if (!path) {
    return DASHBOARD;
  }

  const pieces = path.split("/").map(safeDecode);
  if (pieces.some((piece) => piece === null || piece === "")) {
    return DASHBOARD;
  }
  const parts = pieces as string[];

  if (parts.length === 1) {
    switch (parts[0]) {
      case "active":
        return { view: "active" };
      case "sites":
        return { view: "sites" };
      case "history":
        return { view: "history" };
      case "patterns":
        return { view: "patterns" };
      case "settings":
        return { view: "settings" };
      default:
        return DASHBOARD;
    }
  }

  if (parts.length === 2) {
    if (parts[0] === "sites") {
      return parts[1] === "new"
        ? { view: "site-new" }
        : { view: "site", siteId: parts[1] };
    }
    if (parts[0] === "batches") {
      return { view: "batch", batchId: parts[1] };
    }
    if (parts[0] === "runs") {
      return { view: "run", runId: parts[1], tab: "overview" };
    }
    return DASHBOARD;
  }

  if (parts.length === 3 && parts[0] === "runs") {
    const tab = (RUN_TABS as readonly string[]).includes(parts[2])
      ? (parts[2] as RunTab)
      : "overview";
    return { view: "run", runId: parts[1], tab };
  }

  if (
    parts.length === 4 &&
    parts[0] === "runs" &&
    parts[2] === "chart" &&
    parts[3] === "fullscreen"
  ) {
    return { view: "chart-fullscreen", runId: parts[1] };
  }

  return DASHBOARD;
}

export function routeToHash(route: Route): string {
  switch (route.view) {
    case "dashboard":
      return "#/";
    case "active":
      return "#/active";
    case "sites":
      return "#/sites";
    case "site-new":
      return "#/sites/new";
    case "site":
      return `#/sites/${encodeURIComponent(route.siteId)}`;
    case "batch":
      return `#/batches/${encodeURIComponent(route.batchId)}`;
    case "run":
      return `#/runs/${encodeURIComponent(route.runId)}/${route.tab}`;
    case "chart-fullscreen":
      return `#/runs/${encodeURIComponent(route.runId)}/chart/fullscreen`;
    case "history":
      return "#/history";
    case "patterns":
      return "#/patterns";
    case "settings":
      return "#/settings";
  }
}

export type TopLevelNavKey =
  | "dashboard"
  | "active"
  | "sites"
  | "patterns"
  | "history"
  | "settings";

export function routeNavKey(route: Route): TopLevelNavKey | null {
  switch (route.view) {
    case "dashboard":
      return "dashboard";
    case "active":
      return "active";
    case "sites":
    case "site":
    case "site-new":
      return "sites";
    case "patterns":
      return "patterns";
    case "history":
      return "history";
    case "settings":
      return "settings";
    case "batch":
    case "run":
    case "chart-fullscreen":
      return null;
  }
}

export function routeTitle(route: Route): string {
  switch (route.view) {
    case "dashboard":
      return "Dashboard";
    case "active":
      return "Active runs";
    case "sites":
      return "Sites";
    case "site-new":
      return "New site";
    case "site":
      return "Site";
    case "batch":
      return "Batch";
    case "run":
      return "Run details";
    case "chart-fullscreen":
      return "Chart";
    case "history":
      return "History";
    case "patterns":
      return "Pattern Sets";
    case "settings":
      return "Settings";
  }
}

export interface HashNavigation {
  route: Route;
  navigate: (route: Route) => void;
}

export function useHashRoute(): HashNavigation {
  // Start from the server-rendered Dashboard for hydration parity, then sync
  // from the current hash after mount and on every hashchange.
  const [route, setRoute] = useState<Route>(DASHBOARD);

  useEffect(() => {
    const sync = () => {
      setRoute(parseHash(window.location.hash));
    };
    sync();
    window.addEventListener("hashchange", sync);

    const parsed = parseHash(window.location.hash);
    const canonical = routeToHash(parsed);
    if (
      window.location.hash !== canonical &&
      (parsed.view === "dashboard" || window.location.hash === "")
    ) {
      window.history.replaceState(null, "", canonical);
    }

    return () => window.removeEventListener("hashchange", sync);
  }, []);

  const navigate = useCallback((next: Route) => {
    const hash = routeToHash(next);
    if (window.location.hash !== hash) {
      window.location.hash = hash;
    }
    setRoute(parseHash(hash));
  }, []);

  return { route, navigate };
}
