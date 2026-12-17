import { Channel, invoke } from "@tauri-apps/api/core";
import type { MultiCrawlerApi } from "./api";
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

type InvokeArgs = Record<string, unknown>;

function withDefined(args: InvokeArgs): InvokeArgs {
  const result: InvokeArgs = {};
  for (const [key, value] of Object.entries(args)) {
    if (value !== undefined) {
      result[key] = value;
    }
  }
  return result;
}

/** The only module that imports Tauri's invoke and Channel APIs. */
export class TauriApi implements MultiCrawlerApi {
  private stopActiveSubscription: (() => void) | null = null;
  private nextSubscriptionGeneration = 0;
  private acceptedSubscriptionGeneration = 0;

  getAppInfo(): Promise<AppInfo> {
    return invoke<AppInfo>("get_app_info", {});
  }

  async subscribeEvents(handler: (event: AppEvent) => void): Promise<() => void> {
    const generation = ++this.nextSubscriptionGeneration;
    const channel = new Channel<AppEvent>();
    let active = true;
    channel.onmessage = (event: AppEvent) => {
      if (active) {
        handler(event);
      }
    };

    const stopThis = () => {
      active = false;
      channel.onmessage = () => undefined;
      if (this.stopActiveSubscription === stopThis) {
        this.stopActiveSubscription = null;
      }
    };

    try {
      // Keep the previous channel forwarding until the backend confirms the
      // replacement, so events cannot fall into a handshake gap.
      await invoke<null>("subscribe_events", { channel });
    } catch (error) {
      stopThis();
      throw error;
    }

    if (generation <= this.acceptedSubscriptionGeneration) {
      // A newer subscribe call was already accepted (possibly while this one
      // was in flight); retire this channel instead of clobbering the newer.
      stopThis();
      return stopThis;
    }
    // Read the currently accepted channel after the await so concurrent
    // successes always stop the channel that was actually active.
    const previous = this.stopActiveSubscription;
    this.acceptedSubscriptionGeneration = generation;
    this.stopActiveSubscription = stopThis;
    if (previous !== null && previous !== stopThis) {
      previous();
    }
    return stopThis;
  }

  listSites(): Promise<SiteSummary[]> {
    return invoke<SiteSummary[]>("list_sites", {});
  }

  saveSite(input: SiteInput): Promise<SiteSummary> {
    return invoke<SiteSummary>("save_site", { ...input });
  }

  deleteSite(siteId: string): Promise<null> {
    return invoke<null>("delete_site", { site_id: siteId });
  }

  startRun(request: StartRunRequest): Promise<StartRunResult> {
    return invoke<StartRunResult>(
      "start_run",
      withDefined({
        site_id: request.site_id,
        per_site_concurrency: request.per_site_concurrency,
        global_concurrency: request.global_concurrency,
        output_root: request.output_root,
      }),
    );
  }

  getRun(runId: string): Promise<RunSummary> {
    return invoke<RunSummary>("get_run", { run_id: runId });
  }

  getRunConfig(runId: string): Promise<RunConfigSnapshot> {
    return invoke<RunConfigSnapshot>("get_run_config", { run_id: runId });
  }

  openRunFolder(runId: string, subpath?: OpenRunFolderSubpath): Promise<null> {
    return invoke<null>("open_run_folder", withDefined({ run_id: runId, subpath }));
  }

  getAppSettings(): Promise<AppSettings> {
    return invoke<AppSettings>("get_app_settings", {});
  }

  listRunLogs(runId: string, query?: LogQuery): Promise<LogPage> {
    return invoke<LogPage>(
      "list_run_logs",
      withDefined({ run_id: runId, cursor: query?.cursor, limit: query?.limit }),
    );
  }

  listRunSubdomains(runId: string): Promise<SubdomainList> {
    return invoke<SubdomainList>("list_run_subdomains", { run_id: runId });
  }

  excludeSubdomain(runId: string, host: string): Promise<SubdomainRecord> {
    return invoke<SubdomainRecord>("exclude_subdomain", { run_id: runId, host });
  }

  listRunLinks(runId: string, query: LinkQuery): Promise<LinkPage> {
    return invoke<LinkPage>(
      "list_run_links",
      withDefined({
        run_id: runId,
        classification: query.classification,
        search: query.search,
        cursor: query.cursor,
        limit: query.limit,
      }),
    );
  }

  cancelRun(runId: string): Promise<RunSummary> {
    return invoke<RunSummary>("cancel_run", { run_id: runId });
  }

  listPatternSets(): Promise<PatternSet[]> {
    return invoke<PatternSet[]>("list_pattern_sets", {});
  }

  savePatternSet(input: PatternSetInput): Promise<PatternSet> {
    return invoke<PatternSet>("save_pattern_set", { ...input });
  }

  deletePatternSet(patternSetId: string): Promise<null> {
    return invoke<null>("delete_pattern_set", { pattern_set_id: patternSetId });
  }

  listRunMatches(runId: string, query?: MatchQuery): Promise<MatchPage> {
    return invoke<MatchPage>(
      "list_run_matches",
      withDefined({
        run_id: runId,
        pattern_set: query?.pattern_set,
        search: query?.search,
        cursor: query?.cursor,
        limit: query?.limit,
      }),
    );
  }

  listRunFiles(runId: string, directory?: string): Promise<FileListing> {
    return invoke<FileListing>(
      "list_run_files",
      withDefined({ run_id: runId, directory }),
    );
  }

  startBatch(request: StartBatchRequest): Promise<StartBatchResult> {
    return invoke<StartBatchResult>(
      "start_batch",
      withDefined({
        site_ids: request.site_ids,
        global_concurrency: request.global_concurrency,
        output_root: request.output_root,
      }),
    );
  }

  getBatch(batchId: string): Promise<BatchSummary> {
    return invoke<BatchSummary>("get_batch", { batch_id: batchId });
  }

  pauseRun(runId: string): Promise<RunSummary> {
    return invoke<RunSummary>("pause_run", { run_id: runId });
  }

  resumeRun(runId: string): Promise<RunSummary> {
    return invoke<RunSummary>("resume_run", { run_id: runId });
  }

  beginVerification(runId: string): Promise<null> {
    return invoke<null>("begin_verification", { run_id: runId });
  }

  completeVerification(runId: string): Promise<null> {
    return invoke<null>("complete_verification", { run_id: runId });
  }

  skipVerification(runId: string): Promise<null> {
    return invoke<null>("skip_verification", { run_id: runId });
  }

  setCookieHeader(siteId: string, cookieHeader: string): Promise<SessionStatus> {
    return invoke<SessionStatus>("set_cookie_header", {
      site_id: siteId,
      cookie_header: cookieHeader,
    });
  }

  clearCookieHeader(siteId: string): Promise<SessionStatus> {
    return invoke<SessionStatus>("clear_cookie_header", { site_id: siteId });
  }

  getSessionStatus(siteId: string): Promise<SessionStatus> {
    return invoke<SessionStatus>("get_session_status", { site_id: siteId });
  }

  listRuns(query?: ListRunsQuery): Promise<RunPage> {
    return invoke<RunPage>(
      "list_runs",
      withDefined({
        state: query?.state,
        host: query?.host,
        cursor: query?.cursor,
        limit: query?.limit,
      }),
    );
  }

  saveAppSettings(settings: AppSettings): Promise<AppSettings> {
    return invoke<AppSettings>("save_app_settings", { ...settings });
  }

  pickOutputRoot(): Promise<OutputRootChoice> {
    return invoke<OutputRootChoice>("pick_output_root", {});
  }
}
