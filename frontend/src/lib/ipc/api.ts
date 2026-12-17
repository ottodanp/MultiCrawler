import type {
  AppEvent,
  AppInfo,
  AppSettings,
  BatchSummary,
  FileListing,
  LinkPage,
  LinkQuery,
  ListRunsQuery,
  LogPage,
  LogQuery,
  MatchPage,
  MatchQuery,
  OpenRunFolderSubpath,
  OutputRootChoice,
  PatternSet,
  PatternSetInput,
  RunConfigSnapshot,
  RunPage,
  RunSummary,
  SessionStatus,
  SiteInput,
  SiteSummary,
  StartBatchRequest,
  StartBatchResult,
  StartRunRequest,
  StartRunResult,
  SubdomainList,
  SubdomainRecord,
} from "./types";

/** Contract command names, in the order of the stage contract's command table. */
export const COMMAND_NAMES = [
  "get_app_info",
  "subscribe_events",
  "list_sites",
  "save_site",
  "delete_site",
  "start_run",
  "get_run",
  "get_run_config",
  "open_run_folder",
  "get_app_settings",
  "list_run_logs",
  "list_run_subdomains",
  "exclude_subdomain",
  "list_run_links",
  "cancel_run",
  "list_pattern_sets",
  "save_pattern_set",
  "delete_pattern_set",
  "list_run_matches",
  "list_run_files",
  "start_batch",
  "get_batch",
  "pause_run",
  "resume_run",
  "begin_verification",
  "complete_verification",
  "skip_verification",
  "set_cookie_header",
  "clear_cookie_header",
  "get_session_status",
  "list_runs",
  "save_app_settings",
  "pick_output_root",
] as const;

export type CommandName = (typeof COMMAND_NAMES)[number];

/** Every backend interaction goes through this interface. */
export interface MultiCrawlerApi {
  getAppInfo(): Promise<AppInfo>;
  /**
   * Opens the single event channel. Resolves with an unsubscribe callback only
   * after the backend accepted the subscription, so callers can surface
   * failures and keep the previous subscription alive during resubscription.
   */
  subscribeEvents(handler: (event: AppEvent) => void): Promise<() => void>;
  listSites(): Promise<SiteSummary[]>;
  saveSite(input: SiteInput): Promise<SiteSummary>;
  deleteSite(siteId: string): Promise<null>;
  startRun(request: StartRunRequest): Promise<StartRunResult>;
  getRun(runId: string): Promise<RunSummary>;
  getRunConfig(runId: string): Promise<RunConfigSnapshot>;
  openRunFolder(runId: string, subpath?: OpenRunFolderSubpath): Promise<null>;
  getAppSettings(): Promise<AppSettings>;
  listRunLogs(runId: string, query?: LogQuery): Promise<LogPage>;
  listRunSubdomains(runId: string): Promise<SubdomainList>;
  excludeSubdomain(runId: string, host: string): Promise<SubdomainRecord>;
  listRunLinks(runId: string, query: LinkQuery): Promise<LinkPage>;
  cancelRun(runId: string): Promise<RunSummary>;
  listPatternSets(): Promise<PatternSet[]>;
  savePatternSet(input: PatternSetInput): Promise<PatternSet>;
  deletePatternSet(patternSetId: string): Promise<null>;
  listRunMatches(runId: string, query?: MatchQuery): Promise<MatchPage>;
  listRunFiles(runId: string, directory?: string): Promise<FileListing>;
  startBatch(request: StartBatchRequest): Promise<StartBatchResult>;
  getBatch(batchId: string): Promise<BatchSummary>;
  pauseRun(runId: string): Promise<RunSummary>;
  resumeRun(runId: string): Promise<RunSummary>;
  beginVerification(runId: string): Promise<null>;
  completeVerification(runId: string): Promise<null>;
  skipVerification(runId: string): Promise<null>;
  setCookieHeader(siteId: string, cookieHeader: string): Promise<SessionStatus>;
  clearCookieHeader(siteId: string): Promise<SessionStatus>;
  getSessionStatus(siteId: string): Promise<SessionStatus>;
  listRuns(query?: ListRunsQuery): Promise<RunPage>;
  saveAppSettings(settings: AppSettings): Promise<AppSettings>;
  pickOutputRoot(): Promise<OutputRootChoice>;
}

export const API_METHODS = [
  "getAppInfo",
  "subscribeEvents",
  "listSites",
  "saveSite",
  "deleteSite",
  "startRun",
  "getRun",
  "getRunConfig",
  "openRunFolder",
  "getAppSettings",
  "listRunLogs",
  "listRunSubdomains",
  "excludeSubdomain",
  "listRunLinks",
  "cancelRun",
  "listPatternSets",
  "savePatternSet",
  "deletePatternSet",
  "listRunMatches",
  "listRunFiles",
  "startBatch",
  "getBatch",
  "pauseRun",
  "resumeRun",
  "beginVerification",
  "completeVerification",
  "skipVerification",
  "setCookieHeader",
  "clearCookieHeader",
  "getSessionStatus",
  "listRuns",
  "saveAppSettings",
  "pickOutputRoot",
] as const satisfies readonly (keyof MultiCrawlerApi)[];

export function isCmdError(error: unknown): error is {
  code: string;
  message: string;
  field?: string | null;
} {
  if (typeof error !== "object" || error === null) {
    return false;
  }
  const candidate = error as Record<string, unknown>;
  return (
    typeof candidate.code === "string" &&
    typeof candidate.message === "string" &&
    (candidate.field === undefined ||
      candidate.field === null ||
      typeof candidate.field === "string")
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
