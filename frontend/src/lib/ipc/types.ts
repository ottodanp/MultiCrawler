// DTOs, command payloads, and stream events mirrored field-for-field from
// docs/architecture/stage-contracts.md (DTO Reference v1, Commands, Stream Events).
// Wire fields stay snake_case; the adapter does no key translation.

export type JsMode = "auto" | "never" | "always";

export type PauseReason = "user" | "storage_error" | "app_close";

export type RunState =
  | "queued"
  | "running"
  | "awaiting_verification"
  | "paused"
  | "interrupted"
  | "cancelled"
  | "completed"
  | "completed_with_errors"
  | "failed";

export type TerminalRunState = Extract<
  RunState,
  "cancelled" | "completed" | "completed_with_errors" | "failed"
>;

export type PatternKind = "literal" | "regex";

export type VerificationAttempt = 1 | 2;

export type VerificationReason = "challenge" | "login";

export type VerificationOutcome =
  | "resumed"
  | "browser_only"
  | "blocked"
  | "skipped"
  | "failed";

export type LinkClassification = "internal" | "external" | "excluded";

export type Scope = "registrable_domain" | "host_exact";

export type LinkKind = "link" | "redirect";

export type ExclusionReason =
  | "source_host_excluded"
  | "target_host_excluded"
  | "both_hosts_excluded";

export type FileKind = "file" | "directory";

export type LogLevel = "debug" | "info" | "warn" | "error";

export type DataKind = "subdomains" | "links" | "matches" | "files";

export type OpenRunFolderSubpath = "links" | "flags" | "saved" | "mirror" | "logs";

export interface Page<T> {
  items: T[];
  next_cursor: string | null;
}

export interface AppInfo {
  app_version: string;
  contract_version: number;
  schema_version: number;
}

export interface AppSettings {
  output_root: string;
  global_concurrency: number;
}

export interface SiteSummary {
  site_id: string;
  name: string;
  root_url: string;
  registrable_domain: string;
  slug: string;
  per_site_concurrency: number;
  request_delay_ms: number;
  max_depth: number;
  max_pages: number;
  url_include_patterns: string[];
  url_exclude_patterns: string[];
  respect_robots_txt: boolean;
  js_mode: JsMode;
  save_raw_responses: boolean;
  mirror_site: boolean;
  browser_fallback_enabled: boolean;
  pattern_set_ids: string[];
  created_at: string;
  updated_at: string;
}

export interface SiteInput {
  site_id?: string | null;
  name: string;
  root_url: string;
  per_site_concurrency: number;
  request_delay_ms: number;
  max_depth: number;
  max_pages: number;
  url_include_patterns: string[];
  url_exclude_patterns: string[];
  respect_robots_txt: boolean;
  js_mode: JsMode;
  save_raw_responses: boolean;
  mirror_site: boolean;
  browser_fallback_enabled: boolean;
  pattern_set_ids: string[];
}

export interface Pattern {
  kind: PatternKind;
  pattern: string;
  case_sensitive: boolean;
}

export interface PatternSet {
  pattern_set_id: string;
  name: string;
  patterns: Pattern[];
  created_at: string;
  updated_at: string;
}

export interface PatternSetInput {
  pattern_set_id?: string | null;
  name: string;
  patterns: Pattern[];
}

export interface RunProgress {
  queued: number;
  in_flight: number;
  done: number;
  failed: number;
  skipped: number;
  excluded: number;
  pages_per_second: number | null;
  active_hosts: number;
  in_flight_requests: number;
  downloaded_bytes: number;
  uploaded_bytes: number;
}

export interface PendingVerification {
  host: string;
  origin: string;
  attempt: VerificationAttempt;
  reason: VerificationReason;
}

export interface RunSummary {
  run_id: string;
  batch_id: string;
  site_id: string;
  site_name: string;
  root_url: string;
  registrable_domain: string;
  output_dir: string;
  state: RunState;
  pause_reason: PauseReason | null;
  error_summary: string | null;
  created_at: string;
  started_at: string | null;
  finished_at: string | null;
  progress: RunProgress;
  pending_verification: PendingVerification | null;
}

export interface RunConfigSnapshot {
  root_url: string;
  registrable_domain: string;
  scope: Scope;
  per_site_concurrency: number;
  request_delay_ms: number;
  max_depth: number;
  max_pages: number;
  url_include_patterns: string[];
  url_exclude_patterns: string[];
  respect_robots_txt: boolean;
  js_mode: JsMode;
  save_raw_responses: boolean;
  mirror_site: boolean;
  browser_fallback_enabled: boolean;
  pattern_sets: PatternSet[];
  psl_snapshot_date: string;
  snapshot_hash: string;
}

export interface StartRunResult {
  batch_id: string;
  run: RunSummary;
}

export interface StartBatchResult {
  batch_id: string;
  runs: RunSummary[];
}

export interface BatchSummary {
  batch_id: string;
  created_at: string;
  global_concurrency: number;
  total_runs: number;
  active_runs: number;
  queued_runs: number;
  completed_runs: number;
  failed_runs: number;
  runs: RunSummary[];
}

export interface SubdomainRecord {
  host: string;
  is_root: boolean;
  discovered_urls: number;
  crawled_urls: number;
  excluded_at: string | null;
}

export interface SubdomainList {
  active: SubdomainRecord[];
  excluded: SubdomainRecord[];
}

export interface LinkRow {
  source_url: string;
  target_url: string;
  anchor_text: string;
  kind: LinkKind;
  source_host: string;
  target_host: string;
  source_depth: number;
  exclusion_reason: ExclusionReason | null;
}

export type LinkPage = Page<LinkRow>;

export interface ScanCoverage {
  pages_scanned: number;
  pages_partial: number;
  non_text_skipped: number;
  scan_failed: number;
  matches_truncated: number;
}

export interface MatchRow {
  pattern_set: string;
  pattern: string;
  kind: PatternKind;
  url: string;
  host: string;
  match: string;
  context: string;
}

export interface MatchPage extends Page<MatchRow> {
  coverage: ScanCoverage;
}

export interface FileEntry {
  name: string;
  kind: FileKind;
  size_bytes: number | null;
  excluded: boolean;
}

export interface FileListing {
  directory: string;
  entries: FileEntry[];
  total_files: number;
  total_bytes: number;
  missing: boolean;
}

export interface LogEntry {
  seq: number;
  at: string;
  level: LogLevel;
  message: string;
}

export type LogPage = Page<LogEntry>;

export interface SessionStatus {
  cookie_header_present: boolean;
  cookie_header_length: number;
  profile_exists: boolean;
}

export type RunPage = Page<RunSummary>;

export interface OutputRootChoice {
  path: string | null;
}

export interface CmdError {
  code: string;
  message: string;
  field: string | null;
}

// Command requests (snake_case keys on the wire).

export type EmptyRequest = Record<string, never>;

export interface StartRunRequest {
  site_id: string;
  per_site_concurrency?: number;
  global_concurrency?: number;
  output_root?: string;
}

export interface StartBatchRequest {
  site_ids: string[];
  global_concurrency?: number;
  output_root?: string;
}

export interface DeleteSiteRequest {
  site_id: string;
}

export interface RunIdRequest {
  run_id: string;
}

export interface OpenRunFolderRequest {
  run_id: string;
  subpath?: OpenRunFolderSubpath;
}

export interface LogQuery {
  cursor?: string;
  limit?: number;
}

export interface LinkQuery {
  classification: LinkClassification;
  search?: string;
  cursor?: string;
  limit?: number;
}

export interface DeletePatternSetRequest {
  pattern_set_id: string;
}

export interface MatchQuery {
  pattern_set?: string;
  search?: string;
  cursor?: string;
  limit?: number;
}

export interface ListRunFilesRequest {
  run_id: string;
  directory?: string;
}

export interface BatchIdRequest {
  batch_id: string;
}

export interface SetCookieHeaderRequest {
  site_id: string;
  cookie_header: string;
}

export interface SiteIdRequest {
  site_id: string;
}

export interface ListRunsQuery {
  state?: RunState;
  host?: string;
  cursor?: string;
  limit?: number;
}

// Stream events: one object with `type` set to the event name.

export interface RunStateChangedEvent {
  type: "run_state_changed";
  run_id: string;
  seq: number;
  state: RunState;
  at: string;
  pause_reason: PauseReason | null;
  error_summary: string | null;
}

export interface RunProgressEvent {
  type: "run_progress";
  run_id: string;
  seq: number;
  state: RunState;
  queued: number;
  in_flight: number;
  done: number;
  failed: number;
  skipped: number;
  excluded: number;
  pages_per_second?: number | null;
  active_hosts: number;
  in_flight_requests?: number;
  downloaded_bytes?: number;
  uploaded_bytes?: number;
}

export interface RunLogEvent {
  type: "run_log";
  run_id: string;
  seq: number;
  entries: LogEntry[];
}

export interface RunFinishedEvent {
  type: "run_finished";
  run_id: string;
  seq: number;
  state: TerminalRunState;
  output_dir: string;
  progress: RunProgress;
}

export interface RunDataChangedEvent {
  type: "run_data_changed";
  run_id: string;
  seq: number;
  kinds: DataKind[];
}

export interface VerificationRequiredEvent {
  type: "verification_required";
  run_id: string;
  seq: number;
  host: string;
  origin: string;
  attempt: VerificationAttempt;
  reason: VerificationReason;
}

export interface VerificationResolvedEvent {
  type: "verification_resolved";
  run_id: string;
  seq: number;
  host: string;
  outcome: VerificationOutcome;
}

export interface BatchProgressEvent {
  type: "batch_progress";
  batch_id: string;
  total_runs: number;
  active_runs: number;
  queued_runs: number;
  completed_runs: number;
  failed_runs: number;
}

export type AppEvent =
  | RunStateChangedEvent
  | RunProgressEvent
  | RunLogEvent
  | RunFinishedEvent
  | RunDataChangedEvent
  | VerificationRequiredEvent
  | VerificationResolvedEvent
  | BatchProgressEvent;

export type AppEventType = AppEvent["type"];
