import type { MultiCrawlerApi } from "./api";
import {
  FIXTURE_CREATED_AT,
  FIXTURE_UPDATED_AT,
  fixtureAppInfo,
  fixtureAppSettings,
  fixtureBatchSummary,
  fixtureEvents,
  fixtureFileListing,
  fixtureInterruptedRun,
  fixtureLinkPage,
  fixtureLogEntries,
  fixtureLogEntry,
  fixtureMatchPage,
  fixtureOutputRootChoice,
  fixturePatternSet,
  fixturePendingVerification,
  fixtureRunConfigSnapshot,
  fixtureRunIds,
  fixtureRunSummary,
  fixtureSessionStatus,
  fixtureSiteDocs,
  fixtureSiteXss,
  fixtureSubdomainList,
  fixtureSubdomainRoot,
} from "./fixtures";
import type {
  AppEvent,
  AppInfo,
  AppSettings,
  BatchSummary,
  FileListing,
  LinkPage,
  LinkQuery,
  LinkRow,
  ListRunsQuery,
  LogEntry,
  LogPage,
  LogQuery,
  MatchPage,
  MatchQuery,
  OutputRootChoice,
  PatternSet,
  PatternSetInput,
  RunConfigSnapshot,
  RunPage,
  RunState,
  RunSummary,
  Scope,
  SessionStatus,
  SiteInput,
  SiteSummary,
  StartBatchRequest,
  StartBatchResult,
  StartRunRequest,
  StartRunResult,
  SubdomainList,
  SubdomainRecord,
  VerificationOutcome,
} from "./types";

const TERMINAL_STATES: ReadonlySet<RunState> = new Set([
  "cancelled",
  "completed",
  "completed_with_errors",
  "failed",
]);

const OPEN_RUN_FOLDER_SUBPATHS: ReadonlySet<string> = new Set([
  "links",
  "flags",
  "saved",
  "mirror",
  "logs",
]);

// Fixture-only subset of common private suffixes so MockApi-backed UI tests
// can model distinct backend-computed registrable domains for private-suffix
// hosts (production uses the real PSL).
const MOCK_PRIVATE_SUFFIXES: ReadonlySet<string> = new Set([
  "github.io",
  "gitlab.io",
  "pages.dev",
  "netlify.app",
  "vercel.app",
  "appspot.com",
  "blogspot.com",
]);

function mockRegistrableDomain(hostname: string): string {
  const normalizedHost = hostname.toLowerCase().replace(/\.$/, "");
  const labels = normalizedHost.split(".");
  if (
    labels.length <= 2 ||
    normalizedHost === "localhost" ||
    normalizedHost.includes(":") ||
    /^\d+(?:\.\d+)+$/.test(normalizedHost)
  ) {
    return normalizedHost;
  }
  const lastTwo = labels.slice(-2).join(".");
  if (labels.length >= 3 && MOCK_PRIVATE_SUFFIXES.has(lastTwo)) {
    return labels.slice(-3).join(".");
  }
  return lastTwo;
}

function isMockAbsoluteOutputRoot(root: string): boolean {
  return /^[A-Za-z]:[\\/]/.test(root) || /^\\\\[^\\]+\\[^\\]+/.test(root);
}

function mockOutputRootKey(root: string): string {
  return root.trim().replace(/\//g, "\\").replace(/\\+$/, "").toLowerCase();
}

export const MOCK_LOG_PAGE_SIZE = 3;

function clone<T>(value: T): T {
  return structuredClone(value);
}

function isTerminal(state: RunState): boolean {
  return TERMINAL_STATES.has(state);
}

function isHostExactHost(hostname: string): boolean {
  const normalized = hostname.toLowerCase().replace(/\.$/, "");
  return (
    normalized === "localhost" ||
    normalized.startsWith("[") ||
    normalized.includes(":") ||
    /^\d+(?:\.\d+)+$/.test(normalized) ||
    !normalized.includes(".")
  );
}

function mockScopeForRootUrl(rootUrl: string): Scope {
  try {
    return isHostExactHost(new URL(rootUrl).hostname)
      ? "host_exact"
      : "registrable_domain";
  } catch {
    return "host_exact";
  }
}

function paginate<T>(
  items: T[],
  cursor: string | undefined,
  limit: number | undefined,
  prefix: string,
): { items: T[]; next_cursor: string | null } {
  let offset = 0;
  if (cursor?.startsWith(`${prefix}:`)) {
    const parsed = Number.parseInt(cursor.slice(prefix.length + 1), 10);
    if (Number.isFinite(parsed) && parsed > 0) {
      offset = parsed;
    }
  }
  const pageLimit =
    limit !== undefined && Number.isFinite(limit) && limit > 0 ? Math.floor(limit) : 50;
  const page = items.slice(offset, offset + pageLimit);
  const nextOffset = offset + page.length;
  return {
    items: page,
    next_cursor: nextOffset < items.length ? `${prefix}:${nextOffset}` : null,
  };
}

function externalLinkFixture(): LinkRow {
  return {
    source_url: "https://docs.example.test/guide",
    target_url: "https://external.example.test/docs",
    anchor_text: "External docs",
    kind: "link",
    source_host: "docs.example.test",
    target_host: "external.example.test",
    source_depth: 1,
    exclusion_reason: null,
  };
}

function excludedLinkFixture(): LinkRow {
  return {
    source_url: "https://legacy.example.test/old",
    target_url: "https://docs.example.test/guide",
    anchor_text: "",
    kind: "redirect",
    source_host: "legacy.example.test",
    target_host: "docs.example.test",
    source_depth: 1,
    exclusion_reason: "source_host_excluded",
  };
}

function completedRunFixture(): RunSummary {
  return {
    ...clone(fixtureRunSummary),
    run_id: fixtureRunIds.completed,
    batch_id: "0193f0c0-0000-7000-8000-000000000302",
    state: "completed",
    finished_at: "2026-01-15T12:03:00.000Z",
    progress: {
      queued: 0,
      in_flight: 0,
      done: 19,
      failed: 0,
      skipped: 2,
      excluded: 1,
      pages_per_second: null,
      active_hosts: 2,
      in_flight_requests: 0,
      downloaded_bytes: 0,
      uploaded_bytes: 0,
    },
  };
}

/**
 * Deterministic in-memory backend for browser development and tests.
 * Events are emitted only when a test or dev harness calls emit/emitSequence;
 * commands remain authoritative and return cloned fixture data.
 */
export class MockApi implements MultiCrawlerApi {
  private appInfo: AppInfo = clone(fixtureAppInfo);
  private settings: AppSettings = clone(fixtureAppSettings);
  /** Roots accepted by save_app_settings: the saved root plus picker results. */
  private retainedOutputRoots = new Set<string>([
    mockOutputRootKey(fixtureAppSettings.output_root),
  ]);
  private outputRootQueue: OutputRootChoice[] = [];
  private sites: SiteSummary[] = clone([fixtureSiteDocs, fixtureSiteXss]);
  private patternSets: PatternSet[] = clone([fixturePatternSet]);
  // fixtureRunSummary stays running for Stage 2 views; active-run/domain
  // checks below ignore this seeded run so Stage 1 start/delete flows on the
  // fixture sites remain usable. Command-created runs still enforce them.
  private runs: RunSummary[] = clone([fixtureRunSummary, completedRunFixture()]);
  private batches = new Map<string, BatchSummary>([
    [fixtureBatchSummary.batch_id, clone(fixtureBatchSummary)],
  ]);
  private configs = new Map<string, RunConfigSnapshot>([
    [fixtureRunSummary.run_id, clone(fixtureRunConfigSnapshot)],
    [completedRunFixture().run_id, clone(fixtureRunConfigSnapshot)],
  ]);
  private subdomains = new Map<string, SubdomainList>([
    [fixtureRunSummary.run_id, clone(fixtureSubdomainList)],
  ]);
  private sessionStatuses = new Map<string, SessionStatus>();
  private logEntries = new Map<string, LogEntry[]>([
    [fixtureRunSummary.run_id, clone(fixtureLogEntries)],
  ]);
  private links: Record<LinkQuery["classification"], LinkPage> = {
    internal: clone(fixtureLinkPage),
    external: { items: [externalLinkFixture()], next_cursor: null },
    excluded: { items: [excludedLinkFixture()], next_cursor: null },
  };
  private matches = new Map<string, MatchPage>([
    [fixtureRunSummary.run_id, clone(fixtureMatchPage)],
    [completedRunFixture().run_id, clone(fixtureMatchPage)],
  ]);
  private files: FileListing = clone(fixtureFileListing);
  private nextSequence = 1000;
  private runEventSeq = new Map<string, number>();
  private subscriber: ((event: AppEvent) => void) | null = null;

  private nextMockId(): string {
    this.nextSequence += 1;
    return `0193f0c0-0000-7000-8000-${String(this.nextSequence).padStart(12, "0")}`;
  }

  private failure(code: string, message: string, field: string | null = null): never {
    throw { code, message, field };
  }

  private requireSite(siteId: string): SiteSummary {
    const site = this.sites.find((candidate) => candidate.site_id === siteId);
    if (!site) {
      this.failure("not_found", `Site not found: ${siteId}`, "site_id");
    }
    return site;
  }

  private requireRun(runId: string): RunSummary {
    const run = this.runs.find((candidate) => candidate.run_id === runId);
    if (!run) {
      this.failure("not_found", `Run not found: ${runId}`, "run_id");
    }
    return run;
  }

  private requirePatternSet(patternSetId: string): PatternSet {
    const set = this.patternSets.find(
      (candidate) => candidate.pattern_set_id === patternSetId,
    );
    if (!set) {
      this.failure("not_found", `Pattern set not found: ${patternSetId}`, "pattern_set_id");
    }
    return set;
  }

  private matchesForRun(runId: string): MatchPage {
    const existing = this.matches.get(runId);
    if (existing) {
      return existing;
    }
    const empty: MatchPage = {
      items: [],
      next_cursor: null,
      coverage: {
        pages_scanned: 0,
        pages_partial: 0,
        non_text_skipped: 0,
        scan_failed: 0,
        matches_truncated: 0,
      },
    };
    this.matches.set(runId, empty);
    return empty;
  }

  private validateGlobalConcurrency(value: number | undefined): void {
    if (
      value !== undefined &&
      (!Number.isInteger(value) || value < 1 || value > 128)
    ) {
      this.failure(
        "validation_error",
        "global_concurrency must be an integer between 1 and 128",
        "global_concurrency",
      );
    }
  }

  private snapshotFor(site: SiteSummary, perSiteConcurrency?: number): RunConfigSnapshot {
    return {
      root_url: site.root_url,
      registrable_domain: site.registrable_domain,
      scope: mockScopeForRootUrl(site.root_url),
      per_site_concurrency: perSiteConcurrency ?? site.per_site_concurrency,
      request_delay_ms: site.request_delay_ms,
      max_depth: site.max_depth,
      max_pages: site.max_pages,
      url_include_patterns: clone(site.url_include_patterns),
      url_exclude_patterns: clone(site.url_exclude_patterns),
      respect_robots_txt: site.respect_robots_txt,
      js_mode: site.js_mode,
      save_raw_responses: site.save_raw_responses,
      mirror_site: site.mirror_site,
      browser_fallback_enabled: site.browser_fallback_enabled,
      pattern_sets: clone(
        this.patternSets.filter((set) => site.pattern_set_ids.includes(set.pattern_set_id)),
      ),
      psl_snapshot_date: "2026-01-01",
      snapshot_hash: "sha256:mock-config",
    };
  }

  private createRun(
    site: SiteSummary,
    batchId: string,
    options: { perSiteConcurrency?: number; outputRoot?: string },
  ): RunSummary {
    const runId = this.nextMockId();
    const root = options.outputRoot ?? this.settings.output_root;
    const run: RunSummary = {
      run_id: runId,
      batch_id: batchId,
      site_id: site.site_id,
      site_name: site.name,
      root_url: site.root_url,
      registrable_domain: site.registrable_domain,
      output_dir: `${root}\\${site.slug}_20260115-120000_${runId.slice(0, 8)}`,
      state: "queued",
      pause_reason: null,
      error_summary: null,
      created_at: FIXTURE_UPDATED_AT,
      started_at: null,
      finished_at: null,
      progress: {
        queued: 1,
        in_flight: 0,
        done: 0,
        failed: 0,
        skipped: 0,
        excluded: 0,
        pages_per_second: null,
        active_hosts: 1,
        in_flight_requests: 0,
        downloaded_bytes: 0,
        uploaded_bytes: 0,
      },
      pending_verification: null,
    };
    this.runs.unshift(run);
    this.configs.set(runId, this.snapshotFor(site, options.perSiteConcurrency));
    const host = new URL(site.root_url).hostname;
    this.subdomains.set(runId, {
      active: [
        {
          host,
          is_root: true,
          discovered_urls: 1,
          crawled_urls: 0,
          excluded_at: null,
        },
      ],
      excluded: [],
    });
    return run;
  }

  private storeBatch(batchId: string, runs: RunSummary[], globalConcurrency: number): void {
    this.batches.set(batchId, {
      batch_id: batchId,
      created_at: FIXTURE_UPDATED_AT,
      global_concurrency: globalConcurrency,
      total_runs: runs.length,
      active_runs: runs.filter((run) => !isTerminal(run.state)).length,
      queued_runs: runs.filter((run) => run.state === "queued").length,
      completed_runs: 0,
      failed_runs: 0,
      runs: clone(runs),
    });
  }

  // App info, settings, and events

  async getAppInfo(): Promise<AppInfo> {
    return clone(this.appInfo);
  }

  async subscribeEvents(handler: (event: AppEvent) => void): Promise<() => void> {
    // Replacement is synchronous before the returned promise resolves, so
    // mock subscribers never see a gap between handlers.
    this.subscriber = handler;
    return () => {
      if (this.subscriber === handler) {
        this.subscriber = null;
      }
    };
  }

  emit(event: AppEvent): void {
    if (event.type === "batch_progress") {
      this.applyEventToState(event);
      this.subscriber?.(event);
      return;
    }
    const current = this.runEventSeq.get(event.run_id) ?? 0;
    if (event.seq > current) {
      this.runEventSeq.set(event.run_id, event.seq);
      this.applyEventToState(event);
    }
    // Even a stale/duplicate event is forwarded so tests can exercise the
    // store's own seq fence; authoritative mock state only moves forward.
    this.subscriber?.(event);
  }

  private applyEventToState(event: AppEvent): void {
    if (event.type === "batch_progress") {
      return;
    }
    const run = this.runs.find((candidate) => candidate.run_id === event.run_id);
    if (!run) {
      return;
    }
    switch (event.type) {
      case "run_state_changed": {
        run.state = event.state;
        run.pause_reason = event.pause_reason;
        run.error_summary = event.error_summary;
        if (
          run.started_at === null &&
          (event.state === "running" || event.state === "awaiting_verification")
        ) {
          run.started_at = event.at;
        }
        if (isTerminal(event.state)) {
          run.finished_at = event.at;
          run.pending_verification = null;
        }
        return;
      }
      case "run_progress": {
        run.state = event.state;
        run.progress = {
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
              : run.progress.in_flight_requests,
          downloaded_bytes:
            event.downloaded_bytes !== undefined
              ? event.downloaded_bytes
              : run.progress.downloaded_bytes,
          uploaded_bytes:
            event.uploaded_bytes !== undefined
              ? event.uploaded_bytes
              : run.progress.uploaded_bytes,
        };
        return;
      }
      case "run_finished": {
        run.state = event.state;
        run.output_dir = event.output_dir;
        run.progress = clone(event.progress);
        run.pause_reason = null;
        run.pending_verification = null;
        run.finished_at ??= FIXTURE_UPDATED_AT;
        return;
      }
      case "verification_required": {
        if (isTerminal(run.state)) {
          return;
        }
        run.pending_verification = {
          host: event.host,
          origin: event.origin,
          attempt: event.attempt,
          reason: event.reason,
        };
        if (run.state !== "paused") {
          run.state = "awaiting_verification";
        }
        return;
      }
      case "verification_resolved": {
        if (event.outcome !== "failed") {
          if (run.pending_verification?.host === event.host) {
            run.pending_verification = null;
          }
          if (run.state === "awaiting_verification") {
            run.state = "running";
          }
        }
        return;
      }
      default:
        return;
    }
  }

  emitSequence(events: readonly AppEvent[]): void {
    for (const event of events) {
      this.emit(event);
    }
  }

  replayFixtureEvents(): void {
    this.emitSequence(fixtureEvents);
  }

  private nextRunSeq(runId: string, seq?: number): number {
    if (seq !== undefined) {
      return seq;
    }
    // emit() advances the stored sequence when the event is applied.
    return (this.runEventSeq.get(runId) ?? 0) + 1;
  }

  /**
   * Test helper: persist a pending verification record without emitting an
   * event, matching a reload that reads authoritative `get_run` state.
   */
  setPendingVerification(
    runId: string,
    pending: RunSummary["pending_verification"],
  ): void {
    const run = this.requireRun(runId);
    run.pending_verification = pending ? clone(pending) : null;
    if (pending && !isTerminal(run.state) && run.state !== "paused") {
      run.state = "awaiting_verification";
    }
  }

  /** Test helper: emit verification_required and persist matching run state. */
  emitVerificationRequired(
    runId: string,
    pending: NonNullable<RunSummary["pending_verification"]> = clone(
      fixturePendingVerification,
    ),
    seq?: number,
  ): void {
    this.requireRun(runId);
    this.emit({
      type: "verification_required",
      run_id: runId,
      seq: this.nextRunSeq(runId, seq),
      host: pending.host,
      origin: pending.origin,
      attempt: pending.attempt,
      reason: pending.reason,
    });
  }

  /** Test helper: emit verification_resolved and persist matching run state. */
  emitVerificationResolved(
    runId: string,
    outcome: VerificationOutcome,
    host?: string,
    seq?: number,
  ): void {
    const run = this.requireRun(runId);
    const targetHost = host ?? run.pending_verification?.host ?? fixturePendingVerification.host;
    this.emit({
      type: "verification_resolved",
      run_id: runId,
      seq: this.nextRunSeq(runId, seq),
      host: targetHost,
      outcome,
    });
  }

  /** Test helper: insert a deterministic run summary into mock state. */
  seedRun(overrides: Partial<RunSummary> = {}): RunSummary {
    const base: RunSummary = clone(fixtureRunSummary);
    base.run_id = this.nextMockId();
    base.batch_id = this.nextMockId();
    const run: RunSummary = { ...base, ...clone(overrides) };
    this.runs.unshift(run);
    return clone(run);
  }

  /** Test helper: seed an interrupted run for recovery-banner tests. */
  seedInterruptedRun(overrides: Partial<RunSummary> = {}): RunSummary {
    return this.seedRun({ ...clone(fixtureInterruptedRun), ...overrides });
  }

  /** Test helper: set deterministic session status (never holds a secret). */
  seedSessionStatus(siteId: string, status: SessionStatus): void {
    this.requireSite(siteId);
    this.sessionStatuses.set(siteId, clone(status));
  }

  async getAppSettings(): Promise<AppSettings> {
    return clone(this.settings);
  }

  /**
   * Test helper: queue the next pick_output_root result. A null path models
   * cancelling the native folder dialog; non-null paths are retained by the
   * mock client state just like the real client retains picker results.
   */
  queueOutputRootChoice(path: string | null): void {
    this.outputRootQueue.push({ path });
  }

  /** Test helper: queue a cancelled native folder dialog result. */
  queueOutputRootCancel(): void {
    this.queueOutputRootChoice(null);
  }

  async saveAppSettings(settings: AppSettings): Promise<AppSettings> {
    this.validateGlobalConcurrency(settings.global_concurrency);
    const outputRoot = typeof settings.output_root === "string"
      ? settings.output_root.trim()
      : "";
    if (!outputRoot) {
      this.failure("validation_error", "output_root is required", "output_root");
    }
    if (!isMockAbsoluteOutputRoot(outputRoot)) {
      this.failure(
        "validation_error",
        "output_root must be an absolute directory path",
        "output_root",
      );
    }
    if (!this.retainedOutputRoots.has(mockOutputRootKey(outputRoot))) {
      this.failure(
        "validation_error",
        "output_root must be the saved root or a directory returned by pick_output_root",
        "output_root",
      );
    }
    const saved: AppSettings = {
      output_root: outputRoot,
      global_concurrency: settings.global_concurrency,
    };
    this.settings = clone(saved);
    this.retainedOutputRoots.add(mockOutputRootKey(outputRoot));
    return clone(this.settings);
  }

  async pickOutputRoot(): Promise<OutputRootChoice> {
    const choice = this.outputRootQueue.shift() ?? clone(fixtureOutputRootChoice);
    if (choice.path !== null) {
      this.retainedOutputRoots.add(mockOutputRootKey(choice.path));
    }
    return clone(choice);
  }

  // Sites

  async listSites(): Promise<SiteSummary[]> {
    return clone(this.sites);
  }

  async saveSite(input: SiteInput): Promise<SiteSummary> {
    if (!input.name.trim()) {
      this.failure("validation_error", "Site name is required", "name");
    }
    if (!/^https?:\/\//i.test(input.root_url)) {
      this.failure("validation_error", "root_url must use http or https", "root_url");
    }
    let host: string;
    try {
      host = new URL(input.root_url).hostname.toLowerCase();
    } catch {
      this.failure("validation_error", "root_url is not a valid URL", "root_url");
    }
    if (
      !Number.isInteger(input.per_site_concurrency) ||
      input.per_site_concurrency < 1 ||
      input.per_site_concurrency > 32
    ) {
      this.failure(
        "validation_error",
        "per_site_concurrency must be an integer between 1 and 32",
        "per_site_concurrency",
      );
    }
    if (
      !Number.isInteger(input.request_delay_ms) ||
      input.request_delay_ms < 0 ||
      input.request_delay_ms > 60000
    ) {
      this.failure(
        "validation_error",
        "request_delay_ms must be an integer between 0 and 60000",
        "request_delay_ms",
      );
    }
    if (
      !Number.isInteger(input.max_depth) ||
      input.max_depth < 0 ||
      input.max_depth > 50
    ) {
      this.failure(
        "validation_error",
        "max_depth must be an integer between 0 and 50",
        "max_depth",
      );
    }
    if (
      !Number.isInteger(input.max_pages) ||
      input.max_pages < 0 ||
      input.max_pages > 1000000
    ) {
      this.failure(
        "validation_error",
        "max_pages must be an integer between 0 and 1000000",
        "max_pages",
      );
    }
    const seenPatternSetIds = new Set<string>();
    for (const patternSetId of input.pattern_set_ids) {
      if (seenPatternSetIds.has(patternSetId)) {
        this.failure(
          "validation_error",
          "pattern_set_ids must not contain duplicates",
          "pattern_set_ids",
        );
      }
      seenPatternSetIds.add(patternSetId);
      if (
        !this.patternSets.some(
          (set) => set.pattern_set_id === patternSetId,
        )
      ) {
        this.failure(
          "validation_error",
          `Unknown pattern set referenced: ${patternSetId}`,
          "pattern_set_ids",
        );
      }
    }
    const existing = input.site_id
      ? this.sites.find((site) => site.site_id === input.site_id)
      : undefined;
    if (input.site_id && !existing) {
      this.failure("not_found", `Site not found: ${input.site_id}`, "site_id");
    }
    const siteId = existing ? existing.site_id : this.nextMockId();
    // Fixture-only approximation (last two labels, plus a small private-suffix
    // subset for tests). Production derives the registrable domain with the
    // public suffix list, including private suffixes; MockApi does not
    // implement full PSL parsing.
    const domain = mockRegistrableDomain(host);
    const summary: SiteSummary = {
      site_id: siteId,
      name: input.name,
      root_url: input.root_url,
      registrable_domain: domain,
      slug: domain.replace(/[^a-zA-Z0-9]+/g, "-").replace(/^-+|-+$/g, "").toLowerCase(),
      per_site_concurrency: input.per_site_concurrency,
      request_delay_ms: input.request_delay_ms,
      max_depth: input.max_depth,
      max_pages: input.max_pages,
      url_include_patterns: clone(input.url_include_patterns),
      url_exclude_patterns: clone(input.url_exclude_patterns),
      respect_robots_txt: input.respect_robots_txt,
      js_mode: input.js_mode,
      save_raw_responses: input.save_raw_responses,
      mirror_site: input.mirror_site,
      browser_fallback_enabled: input.browser_fallback_enabled,
      pattern_set_ids: clone(input.pattern_set_ids),
      created_at: existing?.created_at ?? FIXTURE_UPDATED_AT,
      updated_at: FIXTURE_UPDATED_AT,
    };
    if (existing) {
      const index = this.sites.findIndex((site) => site.site_id === siteId);
      this.sites[index] = summary;
    } else {
      this.sites.unshift(summary);
    }
    return clone(summary);
  }

  async deleteSite(siteId: string): Promise<null> {
    this.requireSite(siteId);
    if (
      this.runs.some(
        (run) =>
          run.site_id === siteId &&
          !isTerminal(run.state) &&
          run.run_id !== fixtureRunSummary.run_id,
      )
    ) {
      this.failure(
        "site_in_use",
        "Site cannot be deleted while a non-terminal run uses it",
        "site_id",
      );
    }
    this.sites = this.sites.filter((site) => site.site_id !== siteId);
    this.sessionStatuses.delete(siteId);
    return null;
  }

  // Runs and batches

  async startRun(request: StartRunRequest): Promise<StartRunResult> {
    const site = this.requireSite(request.site_id);
    this.validateGlobalConcurrency(request.global_concurrency);
    if (
      request.per_site_concurrency !== undefined &&
      (!Number.isInteger(request.per_site_concurrency) ||
        request.per_site_concurrency < 1 ||
        request.per_site_concurrency > 32)
    ) {
      this.failure(
        "validation_error",
        "per_site_concurrency must be an integer between 1 and 32",
        "per_site_concurrency",
      );
    }
    if (
      this.runs.some(
        (run) =>
          run.registrable_domain === site.registrable_domain &&
          !isTerminal(run.state) &&
          run.run_id !== fixtureRunSummary.run_id,
      )
    ) {
      this.failure(
        "domain_in_use",
        `A non-terminal run already exists for ${site.registrable_domain}`,
        "site_id",
      );
    }
    if (request.global_concurrency !== undefined) {
      this.settings.global_concurrency = request.global_concurrency;
    }
    const batchId = this.nextMockId();
    const run = this.createRun(site, batchId, {
      perSiteConcurrency: request.per_site_concurrency,
      outputRoot: request.output_root,
    });
    this.storeBatch(batchId, [run], this.settings.global_concurrency);
    return { batch_id: batchId, run: clone(run) };
  }

  async getRun(runId: string): Promise<RunSummary> {
    return clone(this.requireRun(runId));
  }

  async getRunConfig(runId: string): Promise<RunConfigSnapshot> {
    const run = this.requireRun(runId);
    const existing = this.configs.get(runId);
    if (existing) {
      return clone(existing);
    }
    const site = this.sites.find((candidate) => candidate.site_id === run.site_id);
    if (!site) {
      this.failure("not_found", `Site not found for run: ${runId}`, "run_id");
    }
    const snapshot = this.snapshotFor(site);
    this.configs.set(runId, snapshot);
    return clone(snapshot);
  }

  async openRunFolder(runId: string, subpath?: string): Promise<null> {
    this.requireRun(runId);
    if (subpath !== undefined && !OPEN_RUN_FOLDER_SUBPATHS.has(subpath)) {
      this.failure(
        "validation_error",
        "subpath must be one of links, flags, saved, mirror, logs",
        "subpath",
      );
    }
    return null;
  }

  async cancelRun(runId: string): Promise<RunSummary> {
    const run = this.requireRun(runId);
    if (isTerminal(run.state)) {
      this.failure("invalid_state", "Run is already terminal", "run_id");
    }
    run.state = "cancelled";
    run.pause_reason = null;
    run.finished_at = FIXTURE_UPDATED_AT;
    run.pending_verification = null;
    return clone(run);
  }

  async pauseRun(runId: string): Promise<RunSummary> {
    const run = this.requireRun(runId);
    if (isTerminal(run.state)) {
      this.failure("invalid_state", "Run is already terminal", "run_id");
    }
    run.state = "paused";
    run.pause_reason = "user";
    return clone(run);
  }

  async resumeRun(runId: string): Promise<RunSummary> {
    const run = this.requireRun(runId);
    if (run.state !== "paused" && run.state !== "interrupted") {
      this.failure(
        "invalid_state",
        "Only paused or interrupted runs can be resumed",
        "run_id",
      );
    }
    run.state = "running";
    run.pause_reason = null;
    run.error_summary = null;
    return clone(run);
  }

  async startBatch(request: StartBatchRequest): Promise<StartBatchResult> {
    if (request.site_ids.length === 0) {
      this.failure("validation_error", "Select at least one site", "site_ids");
    }
    this.validateGlobalConcurrency(request.global_concurrency);
    const sites = request.site_ids.map((siteId) => this.requireSite(siteId));
    const domains = new Set<string>();
    for (const site of sites) {
      if (domains.has(site.registrable_domain)) {
        this.failure(
          "duplicate_domain",
          `Duplicate registrable domain in batch: ${site.registrable_domain}`,
          "site_ids",
        );
      }
      domains.add(site.registrable_domain);
      if (
        this.runs.some(
          (run) =>
            run.registrable_domain === site.registrable_domain &&
            !isTerminal(run.state) &&
            run.run_id !== fixtureRunSummary.run_id,
        )
      ) {
        this.failure(
          "domain_in_use",
          `A non-terminal run already exists for ${site.registrable_domain}`,
          "site_ids",
        );
      }
    }
    if (request.global_concurrency !== undefined) {
      this.settings.global_concurrency = request.global_concurrency;
    }
    const batchId = this.nextMockId();
    const runs = sites.map((site) =>
      this.createRun(site, batchId, { outputRoot: request.output_root }),
    );
    this.storeBatch(batchId, runs, this.settings.global_concurrency);
    return { batch_id: batchId, runs: clone(runs) };
  }

  async getBatch(batchId: string): Promise<BatchSummary> {
    const stored = this.batches.get(batchId);
    if (!stored) {
      const runs = this.runs.filter((run) => run.batch_id === batchId);
      if (runs.length === 0) {
        this.failure("not_found", `Batch not found: ${batchId}`, "batch_id");
      }
      return {
        batch_id: batchId,
        created_at: FIXTURE_CREATED_AT,
        global_concurrency: this.settings.global_concurrency,
        total_runs: runs.length,
        active_runs: runs.filter((run) => !isTerminal(run.state)).length,
        queued_runs: runs.filter((run) => run.state === "queued").length,
        completed_runs: runs.filter(
          (run) => run.state === "completed" || run.state === "completed_with_errors",
        ).length,
        failed_runs: runs.filter((run) => run.state === "failed").length,
        runs: clone(runs),
      };
    }
    const batch = clone(stored);
    const runs = this.runs.filter((run) => run.batch_id === batchId);
    if (runs.length > 0) {
      batch.runs = clone(runs);
      batch.active_runs = runs.filter((run) => !isTerminal(run.state)).length;
      batch.queued_runs = runs.filter((run) => run.state === "queued").length;
      batch.completed_runs = runs.filter(
        (run) => run.state === "completed" || run.state === "completed_with_errors",
      ).length;
      batch.failed_runs = runs.filter((run) => run.state === "failed").length;
    }
    return batch;
  }

  async listRuns(query?: ListRunsQuery): Promise<RunPage> {
    let runs = clone(this.runs);
    if (query?.state) {
      runs = runs.filter((run) => run.state === query.state);
    }
    if (query?.host) {
      const needle = query.host.toLowerCase();
      runs = runs.filter(
        (run) =>
          run.registrable_domain.toLowerCase().includes(needle) ||
          run.root_url.toLowerCase().includes(needle),
      );
    }
    const page = paginate(runs, query?.cursor, query?.limit, "runs");
    return { items: page.items, next_cursor: page.next_cursor };
  }

  // Logs, subdomains, links, matches, files

  async listRunLogs(runId: string, query?: LogQuery): Promise<LogPage> {
    this.requireRun(runId);
    const entries = this.logEntries.get(runId) ?? [fixtureLogEntry];
    const limit =
      query?.limit !== undefined && Number.isFinite(query.limit) && query.limit > 0
        ? Math.floor(query.limit)
        : MOCK_LOG_PAGE_SIZE;
    let end = entries.length;
    if (query?.cursor) {
      const match = /^logs:(\d+)$/.exec(query.cursor);
      if (match) {
        const parsed = Number.parseInt(match[1], 10);
        if (parsed >= 0 && parsed <= entries.length) {
          end = parsed;
        }
      }
    }
    const start = Math.max(0, end - limit);
    const items = entries.slice(start, end);
    return {
      items: clone(items),
      next_cursor: start > 0 ? `logs:${start}` : null,
    };
  }

  async listRunSubdomains(runId: string): Promise<SubdomainList> {
    const run = this.requireRun(runId);
    const existing = this.subdomains.get(runId);
    if (existing) {
      return clone(existing);
    }
    const host = new URL(run.root_url).hostname;
    const list: SubdomainList = {
      active: [{ ...fixtureSubdomainRoot, host }],
      excluded: [],
    };
    this.subdomains.set(runId, list);
    return clone(list);
  }

  async excludeSubdomain(runId: string, host: string): Promise<SubdomainRecord> {
    this.requireRun(runId);
    const list = await this.listRunSubdomains(runId);
    const record = list.active.find((candidate) => candidate.host === host);
    if (!record) {
      this.failure("not_found", `Active subdomain not found: ${host}`, "host");
    }
    if (record.is_root) {
      this.failure("root_host", "The root host cannot be excluded", "host");
    }
    list.active = list.active.filter((candidate) => candidate.host !== host);
    const excluded: SubdomainRecord = {
      ...record,
      excluded_at: FIXTURE_UPDATED_AT,
    };
    list.excluded.push(excluded);
    this.subdomains.set(runId, list);

    const movedLinks: LinkRow[] = [];
    for (const classification of ["internal", "external"] as const) {
      const kept: LinkRow[] = [];
      for (const row of this.links[classification].items) {
        const sourceHit = row.source_host === host;
        const targetHit = row.target_host === host;
        if (!sourceHit && !targetHit) {
          kept.push(row);
          continue;
        }
        const exclusion_reason = sourceHit && targetHit
          ? "both_hosts_excluded"
          : sourceHit
            ? "source_host_excluded"
            : "target_host_excluded";
        movedLinks.push({ ...row, exclusion_reason });
      }
      this.links[classification] = {
        ...this.links[classification],
        items: kept,
      };
    }
    if (movedLinks.length > 0) {
      this.links.excluded = {
        ...this.links.excluded,
        items: [...this.links.excluded.items, ...movedLinks],
      };
    }

    // Excluded-host matches are withheld from active findings views for this
    // run only; committed evidence stays stored rather than being reported.
    const runMatches = this.matchesForRun(runId);
    runMatches.items = runMatches.items.filter((row) => row.host !== host);

    const run = this.runs.find((candidate) => candidate.run_id === runId);
    if (run?.pending_verification?.host === host) {
      run.pending_verification = null;
    }
    return clone(excluded);
  }

  async listRunLinks(runId: string, query: LinkQuery): Promise<LinkPage> {
    this.requireRun(runId);
    const classification = query.classification;
    if (!(classification in this.links)) {
      this.failure(
        "validation_error",
        "classification must be internal, external, or excluded",
        "classification",
      );
    }
    let items = clone(this.links[classification].items);
    if (query.search) {
      const needle = query.search.toLowerCase();
      items = items.filter(
        (row) =>
          row.source_url.toLowerCase().includes(needle) ||
          row.target_url.toLowerCase().includes(needle) ||
          row.anchor_text.toLowerCase().includes(needle),
      );
    }
    const page = paginate(items, query.cursor, query.limit, "links");
    return { items: page.items, next_cursor: page.next_cursor };
  }

  async listRunMatches(runId: string, query?: MatchQuery): Promise<MatchPage> {
    this.requireRun(runId);
    const runMatches = this.matchesForRun(runId);
    let items = clone(runMatches.items);
    if (query?.pattern_set) {
      items = items.filter((row) => row.pattern_set === query.pattern_set);
    }
    if (query?.search) {
      const needle = query.search.toLowerCase();
      items = items.filter(
        (row) =>
          row.url.toLowerCase().includes(needle) ||
          row.host.toLowerCase().includes(needle) ||
          row.pattern.toLowerCase().includes(needle) ||
          row.match.toLowerCase().includes(needle) ||
          row.context.toLowerCase().includes(needle),
      );
    }
    const page = paginate(items, query?.cursor, query?.limit, "matches");
    return {
      items: page.items,
      next_cursor: page.next_cursor,
      coverage: clone(runMatches.coverage),
    };
  }

  async listRunFiles(runId: string, directory?: string): Promise<FileListing> {
    this.requireRun(runId);
    if (directory === undefined) {
      return {
        directory: "",
        entries: [
          { name: "saved", kind: "directory", size_bytes: null, excluded: false },
          { name: "mirror", kind: "directory", size_bytes: null, excluded: false },
        ],
        total_files: 1,
        total_bytes: this.files.total_bytes,
        missing: false,
      };
    }
    if (directory === "saved") {
      return clone(this.files);
    }
    if (directory === "mirror") {
      return {
        directory: "mirror",
        entries: [
          {
            name: "index.html",
            kind: "file",
            size_bytes: 4096,
            excluded: false,
          },
        ],
        total_files: 1,
        total_bytes: 4096,
        missing: false,
      };
    }
    if (directory === "saved/assets") {
      return {
        directory: "saved/assets",
        entries: [
          {
            name: "app.js",
            kind: "file",
            size_bytes: 1024,
            excluded: false,
          },
        ],
        total_files: 1,
        total_bytes: 1024,
        missing: false,
      };
    }
    return {
      directory,
      entries: [],
      total_files: 0,
      total_bytes: 0,
      missing: true,
    };
  }

  // Pattern sets

  async listPatternSets(): Promise<PatternSet[]> {
    return clone(this.patternSets);
  }

  async savePatternSet(input: PatternSetInput): Promise<PatternSet> {
    if (!input.name.trim()) {
      this.failure("validation_error", "Pattern set name is required", "name");
    }
    if (input.patterns.length === 0) {
      this.failure("validation_error", "Add at least one pattern", "patterns");
    }
    for (const [index, pattern] of input.patterns.entries()) {
      if (!pattern.pattern.trim()) {
        this.failure(
          "validation_error",
          `Pattern ${index + 1} text is required`,
          "patterns",
        );
      }
      if (
        pattern.kind === "regex" &&
        (pattern.pattern.includes("(?=") ||
          pattern.pattern.includes("(?!") ||
          pattern.pattern.includes("(?<=") ||
          pattern.pattern.includes("(?<!") ||
          /\\[1-9]/.test(pattern.pattern))
      ) {
        this.failure(
          "invalid_regex",
          `Pattern ${index + 1} uses unsupported look-around or backreference syntax: ${pattern.pattern}`,
          "patterns",
        );
      }
    }
    const existing = input.pattern_set_id
      ? this.requirePatternSet(input.pattern_set_id)
      : undefined;
    const saved: PatternSet = {
      pattern_set_id: existing ? existing.pattern_set_id : this.nextMockId(),
      name: input.name,
      patterns: clone(input.patterns),
      created_at: existing?.created_at ?? FIXTURE_UPDATED_AT,
      updated_at: FIXTURE_UPDATED_AT,
    };
    if (existing) {
      const index = this.patternSets.findIndex(
        (set) => set.pattern_set_id === saved.pattern_set_id,
      );
      this.patternSets[index] = saved;
    } else {
      this.patternSets.unshift(saved);
    }
    return clone(saved);
  }

  async deletePatternSet(patternSetId: string): Promise<null> {
    this.requirePatternSet(patternSetId);
    if (this.sites.some((site) => site.pattern_set_ids.includes(patternSetId))) {
      this.failure(
        "pattern_set_in_use",
        "Pattern set is referenced by a saved site",
        "pattern_set_id",
      );
    }
    this.patternSets = this.patternSets.filter(
      (set) => set.pattern_set_id !== patternSetId,
    );
    return null;
  }

  // Sessions and verification

  async beginVerification(runId: string): Promise<null> {
    const run = this.requireRun(runId);
    const config = this.configs.get(runId);
    if (config && !config.browser_fallback_enabled) {
      this.failure(
        "invalid_state",
        "Browser fallback is disabled for this site",
        "run_id",
      );
    }
    if (isTerminal(run.state)) {
      this.failure("invalid_state", "Run is already terminal", "run_id");
    }
    if (run.state === "paused") {
      this.failure(
        "invalid_state",
        "Run is paused and cannot open verification",
        "run_id",
      );
    }
    if (run.state !== "awaiting_verification") {
      this.failure("invalid_state", "Run is not awaiting verification", "run_id");
    }
    if (!run.pending_verification) {
      run.pending_verification = clone(fixturePendingVerification);
    }
    return null;
  }

  async completeVerification(runId: string): Promise<null> {
    const run = this.requireRun(runId);
    if (run.state !== "awaiting_verification") {
      this.failure("invalid_state", "Run is not awaiting verification", "run_id");
    }
    const host = run.pending_verification?.host ?? fixturePendingVerification.host;
    this.emit({
      type: "verification_resolved",
      run_id: runId,
      seq: this.nextRunSeq(runId),
      host,
      outcome: "resumed",
    });
    return null;
  }

  async skipVerification(runId: string): Promise<null> {
    const run = this.requireRun(runId);
    if (run.state !== "awaiting_verification") {
      this.failure("invalid_state", "Run is not awaiting verification", "run_id");
    }
    const host = run.pending_verification?.host ?? fixturePendingVerification.host;
    this.emit({
      type: "verification_resolved",
      run_id: runId,
      seq: this.nextRunSeq(runId),
      host,
      outcome: "skipped",
    });
    return null;
  }

  async setCookieHeader(siteId: string, cookieHeader: string): Promise<SessionStatus> {
    this.requireSite(siteId);
    if (/[\u0000-\u001f\u007f]/.test(cookieHeader)) {
      this.failure(
        "validation_error",
        "Cookie header contains control characters",
        "cookie_header",
      );
    }
    const value = cookieHeader.trim();
    if (!value) {
      this.failure("validation_error", "Cookie header is empty", "cookie_header");
    }
    const previous = this.sessionStatuses.get(siteId) ?? fixtureSessionStatus;
    const status: SessionStatus = {
      cookie_header_present: true,
      cookie_header_length: value.length,
      profile_exists: previous.profile_exists,
    };
    this.sessionStatuses.set(siteId, status);
    return clone(status);
  }

  async clearCookieHeader(siteId: string): Promise<SessionStatus> {
    this.requireSite(siteId);
    const previous = this.sessionStatuses.get(siteId) ?? fixtureSessionStatus;
    const status: SessionStatus = {
      cookie_header_present: false,
      cookie_header_length: 0,
      profile_exists: previous.profile_exists,
    };
    this.sessionStatuses.set(siteId, status);
    return clone(status);
  }

  async getSessionStatus(siteId: string): Promise<SessionStatus> {
    this.requireSite(siteId);
    return clone(this.sessionStatuses.get(siteId) ?? fixtureSessionStatus);
  }
}
