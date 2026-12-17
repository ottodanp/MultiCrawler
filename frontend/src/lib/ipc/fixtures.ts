import type {
  AppEvent,
  AppEventType,
  AppInfo,
  AppSettings,
  BatchProgressEvent,
  BatchSummary,
  CmdError,
  FileEntry,
  FileListing,
  LinkPage,
  LinkRow,
  LogEntry,
  LogPage,
  MatchPage,
  MatchRow,
  OutputRootChoice,
  Pattern,
  PatternSet,
  PatternSetInput,
  PendingVerification,
  RunConfigSnapshot,
  RunDataChangedEvent,
  RunFinishedEvent,
  RunLogEvent,
  RunPage,
  RunProgress,
  RunProgressEvent,
  RunStateChangedEvent,
  RunSummary,
  ScanCoverage,
  SessionStatus,
  SiteInput,
  SiteSummary,
  StartBatchResult,
  StartRunResult,
  SubdomainList,
  SubdomainRecord,
  VerificationRequiredEvent,
  VerificationResolvedEvent,
} from "./types";

export const FIXTURE_CREATED_AT = "2026-01-15T12:00:00.000Z";
export const FIXTURE_UPDATED_AT = "2026-01-15T12:05:00.000Z";
export const FIXTURE_XSS_NAME =
  '<img src=x onerror="window.__multicrawler_xss=1"><script>window.__multicrawler_xss=2</script>';

export const fixtureSiteIds = {
  docs: "0193f0c0-0000-7000-8000-000000000001",
  xss: "0193f0c0-0000-7000-8000-000000000002",
} as const;

export const fixtureRunIds = {
  primary: "0193f0c0-0000-7000-8000-000000000201",
  completed: "0193f0c0-0000-7000-8000-000000000202",
  interrupted: "0193f0c0-0000-7000-8000-000000000203",
} as const;

export const fixtureBatchIds = {
  primary: "0193f0c0-0000-7000-8000-000000000301",
} as const;

export const fixturePatternSetIds = {
  sensitive: "0193f0c0-0000-7000-8000-000000000101",
} as const;

export const fixtureAppInfo = {
  app_version: "0.1.0",
  contract_version: 1,
  schema_version: 3,
} satisfies AppInfo;

export const fixtureAppSettings = {
  output_root: "C:\\Users\\demo\\Documents\\MultiCrawler",
  global_concurrency: 8,
} satisfies AppSettings;

export const fixturePatternLiteral = {
  kind: "literal",
  pattern: "api_key",
  case_sensitive: false,
} satisfies Pattern;

export const fixturePatternRegex = {
  kind: "regex",
  pattern: "(?i)token=[a-z0-9]+",
  case_sensitive: false,
} satisfies Pattern;

export const fixturePatternSet = {
  pattern_set_id: fixturePatternSetIds.sensitive,
  name: "Sensitive markers",
  patterns: [fixturePatternLiteral, fixturePatternRegex],
  created_at: FIXTURE_CREATED_AT,
  updated_at: FIXTURE_UPDATED_AT,
} satisfies PatternSet;

export const fixturePatternSetInput = {
  pattern_set_id: null,
  name: "Sensitive markers",
  patterns: [fixturePatternLiteral, fixturePatternRegex],
} satisfies PatternSetInput;

export const fixtureSiteDocs = {
  site_id: fixtureSiteIds.docs,
  name: "Example Documentation",
  root_url: "https://docs.example.test/",
  registrable_domain: "example.test",
  slug: "example-test",
  per_site_concurrency: 4,
  request_delay_ms: 0,
  max_depth: 5,
  max_pages: 10000,
  url_include_patterns: [],
  url_exclude_patterns: ["/private/"],
  respect_robots_txt: false,
  js_mode: "auto",
  save_raw_responses: false,
  mirror_site: false,
  browser_fallback_enabled: true,
  pattern_set_ids: [fixturePatternSetIds.sensitive],
  created_at: FIXTURE_CREATED_AT,
  updated_at: FIXTURE_UPDATED_AT,
} satisfies SiteSummary;

export const fixtureSiteXss = {
  site_id: fixtureSiteIds.xss,
  name: FIXTURE_XSS_NAME,
  root_url: "https://intranet.acme.test/",
  registrable_domain: "acme.test",
  slug: "acme-test",
  per_site_concurrency: 4,
  request_delay_ms: 250,
  max_depth: 3,
  max_pages: 500,
  url_include_patterns: [],
  url_exclude_patterns: [],
  respect_robots_txt: false,
  js_mode: "never",
  save_raw_responses: true,
  mirror_site: true,
  browser_fallback_enabled: false,
  pattern_set_ids: [],
  created_at: FIXTURE_CREATED_AT,
  updated_at: FIXTURE_UPDATED_AT,
} satisfies SiteSummary;

export const fixtureSiteInput = {
  site_id: null,
  name: "Fixture input site",
  root_url: "https://input.example.test/",
  per_site_concurrency: 4,
  request_delay_ms: 0,
  max_depth: 5,
  max_pages: 10000,
  url_include_patterns: [],
  url_exclude_patterns: [],
  respect_robots_txt: false,
  js_mode: "auto",
  save_raw_responses: false,
  mirror_site: false,
  browser_fallback_enabled: true,
  pattern_set_ids: [],
} satisfies SiteInput;

export const fixtureRunProgress = {
  queued: 2,
  in_flight: 1,
  done: 14,
  failed: 1,
  skipped: 2,
  excluded: 1,
  pages_per_second: 3.5,
  active_hosts: 2,
  in_flight_requests: 0,
  downloaded_bytes: 0,
  uploaded_bytes: 0,
} satisfies RunProgress;

export const fixturePendingVerification = {
  host: "login.example.test",
  origin: "https://login.example.test",
  attempt: 1,
  reason: "challenge",
} satisfies PendingVerification;

export const fixtureRunSummary = {
  run_id: fixtureRunIds.primary,
  batch_id: fixtureBatchIds.primary,
  site_id: fixtureSiteDocs.site_id,
  site_name: fixtureSiteDocs.name,
  root_url: fixtureSiteDocs.root_url,
  registrable_domain: fixtureSiteDocs.registrable_domain,
  output_dir:
    "C:\\Users\\demo\\Documents\\MultiCrawler\\example-test_20260115-120000_0193f0c0",
  state: "running",
  pause_reason: null,
  error_summary: null,
  created_at: FIXTURE_CREATED_AT,
  started_at: "2026-01-15T12:00:01.000Z",
  finished_at: null,
  progress: fixtureRunProgress,
  pending_verification: null,
} satisfies RunSummary;

export const fixtureInterruptedRun = {
  ...fixtureRunSummary,
  run_id: fixtureRunIds.interrupted,
  batch_id: "0193f0c0-0000-7000-8000-000000000303",
  state: "interrupted",
  progress: {
    queued: 2,
    in_flight: 0,
    done: 5,
    failed: 0,
    skipped: 1,
    excluded: 0,
    pages_per_second: null,
    active_hosts: 1,
    in_flight_requests: 0,
    downloaded_bytes: 0,
    uploaded_bytes: 0,
  },
  output_dir:
    "C:\\Users\\demo\\Documents\\MultiCrawler\\example-test_20260115-120000_interrupted",
} satisfies RunSummary;

export const fixtureRunConfigSnapshot = {
  root_url: fixtureSiteDocs.root_url,
  registrable_domain: fixtureSiteDocs.registrable_domain,
  scope: "registrable_domain",
  per_site_concurrency: fixtureSiteDocs.per_site_concurrency,
  request_delay_ms: fixtureSiteDocs.request_delay_ms,
  max_depth: fixtureSiteDocs.max_depth,
  max_pages: fixtureSiteDocs.max_pages,
  url_include_patterns: fixtureSiteDocs.url_include_patterns,
  url_exclude_patterns: fixtureSiteDocs.url_exclude_patterns,
  respect_robots_txt: fixtureSiteDocs.respect_robots_txt,
  js_mode: fixtureSiteDocs.js_mode,
  save_raw_responses: fixtureSiteDocs.save_raw_responses,
  mirror_site: fixtureSiteDocs.mirror_site,
  browser_fallback_enabled: fixtureSiteDocs.browser_fallback_enabled,
  pattern_sets: [fixturePatternSet],
  psl_snapshot_date: "2026-01-01",
  snapshot_hash: "sha256:fixture-config-hash",
} satisfies RunConfigSnapshot;

export const fixtureStartRunResult = {
  batch_id: fixtureBatchIds.primary,
  run: fixtureRunSummary,
} satisfies StartRunResult;

export const fixtureStartBatchResult = {
  batch_id: fixtureBatchIds.primary,
  runs: [fixtureRunSummary],
} satisfies StartBatchResult;

export const fixtureBatchSummary = {
  batch_id: fixtureBatchIds.primary,
  created_at: FIXTURE_CREATED_AT,
  global_concurrency: fixtureAppSettings.global_concurrency,
  total_runs: 1,
  active_runs: 1,
  queued_runs: 0,
  completed_runs: 0,
  failed_runs: 0,
  runs: [fixtureRunSummary],
} satisfies BatchSummary;

export const fixtureSubdomainRoot = {
  host: "docs.example.test",
  is_root: true,
  discovered_urls: 12,
  crawled_urls: 10,
  excluded_at: null,
} satisfies SubdomainRecord;

export const fixtureSubdomainBlog = {
  host: "blog.example.test",
  is_root: false,
  discovered_urls: 4,
  crawled_urls: 2,
  excluded_at: null,
} satisfies SubdomainRecord;

export const fixtureSubdomainExcluded = {
  host: "legacy.example.test",
  is_root: false,
  discovered_urls: 3,
  crawled_urls: 1,
  excluded_at: "2026-01-15T12:04:00.000Z",
} satisfies SubdomainRecord;

export const fixtureSubdomainRecord = fixtureSubdomainBlog;

export const fixtureSubdomainList = {
  active: [fixtureSubdomainRoot, fixtureSubdomainBlog],
  excluded: [fixtureSubdomainExcluded],
} satisfies SubdomainList;

export const fixtureLinkRow = {
  source_url: "https://docs.example.test/guide",
  target_url: "https://docs.example.test/reference",
  anchor_text: "Reference",
  kind: "link",
  source_host: "docs.example.test",
  target_host: "docs.example.test",
  source_depth: 1,
  exclusion_reason: null,
} satisfies LinkRow;

export const fixtureLinkRowBlog = {
  source_url: "https://docs.example.test/guide",
  target_url: "https://blog.example.test/news",
  anchor_text: "Blog",
  kind: "link",
  source_host: "docs.example.test",
  target_host: "blog.example.test",
  source_depth: 1,
  exclusion_reason: null,
} satisfies LinkRow;

export const fixtureLinkPage = {
  items: [fixtureLinkRow, fixtureLinkRowBlog],
  next_cursor: null,
} satisfies LinkPage;

export const fixtureScanCoverage = {
  pages_scanned: 14,
  pages_partial: 2,
  non_text_skipped: 3,
  scan_failed: 1,
  matches_truncated: 0,
} satisfies ScanCoverage;

export const fixtureMatchRow = {
  pattern_set: fixturePatternSet.name,
  pattern: fixturePatternLiteral.pattern,
  kind: fixturePatternLiteral.kind,
  url: "https://docs.example.test/guide",
  host: "docs.example.test",
  match: "api_key",
  context: "example context containing api_key",
} satisfies MatchRow;

export const fixtureMatchRowBlog = {
  pattern_set: fixturePatternSet.name,
  pattern: fixturePatternRegex.pattern,
  kind: fixturePatternRegex.kind,
  url: "https://blog.example.test/news",
  host: "blog.example.test",
  match: "token=abc123",
  context: "blog context containing token=abc123",
} satisfies MatchRow;

export const fixtureMatchPage = {
  items: [fixtureMatchRow, fixtureMatchRowBlog],
  next_cursor: null,
  coverage: fixtureScanCoverage,
} satisfies MatchPage;

export const fixtureFileEntry = {
  name: "index.html",
  kind: "file",
  size_bytes: 2048,
  excluded: false,
} satisfies FileEntry;

export const fixtureFileExcludedEntry = {
  name: "legacy.html",
  kind: "file",
  size_bytes: 512,
  excluded: true,
} satisfies FileEntry;

export const fixtureFileDirectoryEntry = {
  name: "assets",
  kind: "directory",
  size_bytes: null,
  excluded: false,
} satisfies FileEntry;

export const fixtureFileListing = {
  directory: "saved",
  entries: [
    fixtureFileEntry,
    fixtureFileDirectoryEntry,
    fixtureFileExcludedEntry,
  ],
  total_files: 2,
  total_bytes: 2560,
  missing: false,
} satisfies FileListing;

export const fixtureLogEntry = {
  seq: 1,
  at: FIXTURE_CREATED_AT,
  level: "info",
  message: "Run queued",
} satisfies LogEntry;

export const fixtureLogEntries = [
  fixtureLogEntry,
  {
    seq: 2,
    at: "2026-01-15T12:00:02.000Z",
    level: "info",
    message: "Run started",
  },
  {
    seq: 3,
    at: "2026-01-15T12:00:05.000Z",
    level: "info",
    message: "Fetched https://docs.example.test/",
  },
  {
    seq: 4,
    at: "2026-01-15T12:00:08.000Z",
    level: "debug",
    message: "Scanned page content",
  },
  {
    seq: 5,
    at: "2026-01-15T12:00:10.000Z",
    level: "warn",
    message: "Skipped /private/ by exclude pattern",
  },
] satisfies LogEntry[];

// Newest page returned by list_run_logs without a cursor (oldest-to-newest within the page).
export const fixtureLogPage = {
  items: [fixtureLogEntries[2], fixtureLogEntries[3], fixtureLogEntries[4]],
  next_cursor: "logs:2",
} satisfies LogPage;

export const fixtureSessionStatus = {
  cookie_header_present: false,
  cookie_header_length: 0,
  profile_exists: true,
} satisfies SessionStatus;

export const fixtureRunPage = {
  items: [fixtureRunSummary],
  next_cursor: null,
} satisfies RunPage;

export const fixtureOutputRootChoice = {
  path: "C:\\Users\\demo\\Documents\\MultiCrawler",
} satisfies OutputRootChoice;

export const fixtureCmdError = {
  code: "validation_error",
  message: "Example validation failure",
  field: "root_url",
} satisfies CmdError;

/** One complete fixture per contract DTO, used by the contract-parity test. */
export const dtoFixtures = {
  AppInfo: fixtureAppInfo,
  AppSettings: fixtureAppSettings,
  SiteSummary: fixtureSiteDocs,
  SiteInput: fixtureSiteInput,
  Pattern: fixturePatternLiteral,
  PatternSet: fixturePatternSet,
  PatternSetInput: fixturePatternSetInput,
  RunProgress: fixtureRunProgress,
  PendingVerification: fixturePendingVerification,
  RunSummary: fixtureRunSummary,
  RunConfigSnapshot: fixtureRunConfigSnapshot,
  StartRunResult: fixtureStartRunResult,
  StartBatchResult: fixtureStartBatchResult,
  BatchSummary: fixtureBatchSummary,
  SubdomainRecord: fixtureSubdomainRecord,
  SubdomainList: fixtureSubdomainList,
  LinkRow: fixtureLinkRow,
  LinkPage: fixtureLinkPage,
  ScanCoverage: fixtureScanCoverage,
  MatchRow: fixtureMatchRow,
  MatchPage: fixtureMatchPage,
  FileEntry: fixtureFileEntry,
  FileListing: fixtureFileListing,
  LogEntry: fixtureLogEntry,
  LogPage: fixtureLogPage,
  SessionStatus: fixtureSessionStatus,
  RunPage: fixtureRunPage,
  OutputRootChoice: fixtureOutputRootChoice,
  CmdError: fixtureCmdError,
} as const satisfies Record<string, object>;

export const fixtureRunStateChangedEvent = {
  type: "run_state_changed",
  run_id: fixtureRunSummary.run_id,
  seq: 1,
  state: "running",
  at: "2026-01-15T12:00:01.000Z",
  pause_reason: null,
  error_summary: null,
} satisfies RunStateChangedEvent;

export const fixtureRunProgressEvent = {
  type: "run_progress",
  run_id: fixtureRunSummary.run_id,
  seq: 2,
  state: "running",
  queued: fixtureRunProgress.queued,
  in_flight: fixtureRunProgress.in_flight,
  done: fixtureRunProgress.done,
  failed: fixtureRunProgress.failed,
  skipped: fixtureRunProgress.skipped,
  excluded: fixtureRunProgress.excluded,
  pages_per_second: fixtureRunProgress.pages_per_second,
  active_hosts: fixtureRunProgress.active_hosts,
  in_flight_requests: fixtureRunProgress.in_flight_requests,
  downloaded_bytes: fixtureRunProgress.downloaded_bytes,
  uploaded_bytes: fixtureRunProgress.uploaded_bytes,
} satisfies RunProgressEvent;

export const fixtureRunLogEvent = {
  type: "run_log",
  run_id: fixtureRunSummary.run_id,
  seq: 3,
  entries: [fixtureLogEntry],
} satisfies RunLogEvent;

export const fixtureRunDataChangedEvent = {
  type: "run_data_changed",
  run_id: fixtureRunSummary.run_id,
  seq: 4,
  kinds: ["subdomains", "links", "matches", "files"],
} satisfies RunDataChangedEvent;

export const fixtureVerificationRequiredEvent = {
  type: "verification_required",
  run_id: fixtureRunSummary.run_id,
  seq: 5,
  host: fixturePendingVerification.host,
  origin: fixturePendingVerification.origin,
  attempt: fixturePendingVerification.attempt,
  reason: fixturePendingVerification.reason,
} satisfies VerificationRequiredEvent;

export const fixtureVerificationResolvedEvent = {
  type: "verification_resolved",
  run_id: fixtureRunSummary.run_id,
  seq: 6,
  host: fixturePendingVerification.host,
  outcome: "resumed",
} satisfies VerificationResolvedEvent;

export const fixtureRunFinishedEvent = {
  type: "run_finished",
  run_id: fixtureRunSummary.run_id,
  seq: 7,
  state: "completed",
  output_dir: fixtureRunSummary.output_dir,
  progress: fixtureRunProgress,
} satisfies RunFinishedEvent;

export const fixtureBatchProgressEvent = {
  type: "batch_progress",
  batch_id: fixtureBatchSummary.batch_id,
  total_runs: fixtureBatchSummary.total_runs,
  active_runs: 0,
  queued_runs: 0,
  completed_runs: 1,
  failed_runs: 0,
} satisfies BatchProgressEvent;

export const eventFixtures = {
  run_state_changed: fixtureRunStateChangedEvent,
  run_progress: fixtureRunProgressEvent,
  run_log: fixtureRunLogEvent,
  run_finished: fixtureRunFinishedEvent,
  run_data_changed: fixtureRunDataChangedEvent,
  verification_required: fixtureVerificationRequiredEvent,
  verification_resolved: fixtureVerificationResolvedEvent,
  batch_progress: fixtureBatchProgressEvent,
} as const satisfies Record<AppEventType, AppEvent>;

export const fixtureEvents: readonly AppEvent[] = [
  fixtureRunStateChangedEvent,
  fixtureRunProgressEvent,
  fixtureRunLogEvent,
  fixtureRunDataChangedEvent,
  fixtureVerificationRequiredEvent,
  fixtureVerificationResolvedEvent,
  fixtureRunFinishedEvent,
  fixtureBatchProgressEvent,
];
