"use client";

import {
  Button,
  Column,
  Feedback,
  Row,
  Tag,
  Text,
} from "@once-ui-system/core";
import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
} from "react";
import { ViewShell } from "@/components/view-shell";
import { NoActiveRunsEmptyState } from "@/features/runs/EmptyStates";
import {
  PauseReasonNotice,
  RunControls,
} from "@/features/runs/RunControls";
import { RUN_STATE_META } from "@/features/runs/run-state";
import { useMultiCrawlerApi } from "@/lib/ipc/api-context";
import type { MultiCrawlerApi } from "@/lib/ipc/api";
import type {
  ListRunsQuery,
  RunState,
  RunSummary,
} from "@/lib/ipc/types";
import { routeToHash, type Route } from "@/lib/routing/hash-route";
import {
  describeError,
  nextActiveRunsRequestId,
  useAppStore,
} from "@/lib/store/app-store";

export type ActiveRunState =
  | "running"
  | "awaiting_verification"
  | "queued"
  | "paused"
  | "interrupted";

export const ACTIVE_RUN_STATES: readonly ActiveRunState[] = [
  "running",
  "awaiting_verification",
  "queued",
  "paused",
  "interrupted",
];

const ACTIVE_RUN_PAGE_LIMIT = 200;
const MAX_ACTIVE_RUN_PAGES = 100;
const BACKGROUND_REFRESH_DEBOUNCE_MS = 120;

const STATE_SORT_ORDER: Record<ActiveRunState, number> = {
  running: 0,
  awaiting_verification: 1,
  queued: 2,
  paused: 3,
  interrupted: 4,
};

const tableWrapperStyle: CSSProperties = {
  overflowX: "auto",
  maxWidth: "100%",
};

const tableStyle: CSSProperties = {
  width: "100%",
  minWidth: "64rem",
  borderCollapse: "collapse",
};

const thStyle: CSSProperties = {
  textAlign: "left",
  padding: "var(--static-space-8)",
  borderBottom: "1px solid var(--neutral-border-alpha-medium)",
  whiteSpace: "nowrap",
  position: "sticky",
  top: 0,
  background: "var(--surface-background)",
};

const tdStyle: CSSProperties = {
  padding: "var(--static-space-8)",
  borderTop: "1px solid var(--neutral-border-alpha-medium)",
  verticalAlign: "top",
};

const linkStyle: CSSProperties = {
  color: "var(--brand-on-background-strong, #67e8f9)",
  textDecoration: "underline",
  overflowWrap: "anywhere",
};

export function isActiveRunState(state: RunState): state is ActiveRunState {
  return (
    state === "running" ||
    state === "awaiting_verification" ||
    state === "queued" ||
    state === "paused" ||
    state === "interrupted"
  );
}

export function sortActiveRuns(runs: readonly RunSummary[]): RunSummary[] {
  return [...runs].sort((left, right) => {
    const leftOrder = isActiveRunState(left.state)
      ? STATE_SORT_ORDER[left.state]
      : Number.MAX_SAFE_INTEGER;
    const rightOrder = isActiveRunState(right.state)
      ? STATE_SORT_ORDER[right.state]
      : Number.MAX_SAFE_INTEGER;
    if (leftOrder !== rightOrder) {
      return leftOrder - rightOrder;
    }
    const leftTime = Date.parse(left.created_at);
    const rightTime = Date.parse(right.created_at);
    const safeLeft = Number.isFinite(leftTime) ? leftTime : 0;
    const safeRight = Number.isFinite(rightTime) ? rightTime : 0;
    if (safeLeft !== safeRight) {
      return safeRight - safeLeft;
    }
    const created = right.created_at.localeCompare(left.created_at);
    if (created !== 0) {
      return created;
    }
    return left.run_id.localeCompare(right.run_id);
  });
}

async function fetchActiveRunsForState(
  api: MultiCrawlerApi,
  state: ActiveRunState,
): Promise<RunSummary[]> {
  const runs: RunSummary[] = [];
  const seenCursors = new Set<string>();
  let cursor: string | undefined;
  for (let pageCount = 0; ; pageCount += 1) {
    if (pageCount >= MAX_ACTIVE_RUN_PAGES) {
      throw new Error(
        `Active run pagination exceeded ${MAX_ACTIVE_RUN_PAGES} pages for ${RUN_STATE_META[state].label}.`,
      );
    }
    const query: ListRunsQuery = { state, limit: ACTIVE_RUN_PAGE_LIMIT };
    if (cursor !== undefined) {
      query.cursor = cursor;
    }
    const page = await api.listRuns(query);
    runs.push(...page.items);
    if (page.next_cursor === null) {
      break;
    }
    if (page.next_cursor === cursor || seenCursors.has(page.next_cursor)) {
      throw new Error(
        `Active run pagination returned a repeated cursor for ${RUN_STATE_META[state].label}.`,
      );
    }
    seenCursors.add(page.next_cursor);
    cursor = page.next_cursor;
  }
  return runs;
}

function defaultNavigate(route: Route) {
  if (typeof window !== "undefined") {
    const hash = routeToHash(route);
    if (window.location.hash !== hash) {
      window.location.hash = hash;
    }
  }
}

function SummaryTile({
  label,
  value,
}: {
  label: string;
  value: string | number;
}) {
  return (
    <Column
      flex={1}
      minWidth="9rem"
      background="page"
      border
      radius="l"
      padding="12"
      gap="4"
    >
      <Text textVariant="label-default-s" onBackground="neutral-weak">
        {label}
      </Text>
      <Text textVariant="display-strong-xs">{value}</Text>
    </Column>
  );
}

export interface ActiveRunsViewProps {
  navigate?: (route: Route) => void;
}

export function ActiveRunsView({ navigate }: ActiveRunsViewProps) {
  const api = useMultiCrawlerApi();
  const { state, dispatch } = useAppStore();
  const go = navigate ?? defaultNavigate;
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [refreshNonce, setRefreshNonce] = useState(0);
  const activeRequestRef = useRef<number | null>(null);
  const refreshTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const lastSubscriptionRevisionRef = useRef(state.subscriptionRevision);
  const lastEventRef = useRef(state.lastEvent);

  const scheduleBackgroundRefresh = useCallback(() => {
    if (refreshTimerRef.current !== null) {
      clearTimeout(refreshTimerRef.current);
    }
    refreshTimerRef.current = setTimeout(() => {
      refreshTimerRef.current = null;
      setError(null);
      setLoading(true);
      setRefreshNonce((current) => current + 1);
    }, BACKGROUND_REFRESH_DEBOUNCE_MS);
  }, []);

  useEffect(() => {
    let cancelled = false;
    const requestId = nextActiveRunsRequestId();
    activeRequestRef.current = requestId;
    dispatch({ type: "active_runs_query_started", requestId });
    void (async () => {
      const results = await Promise.all(
        ACTIVE_RUN_STATES.map(async (runState) => {
          try {
            const runs = await fetchActiveRunsForState(api, runState);
            return { state: runState, runs, error: null as string | null };
          } catch (caught: unknown) {
            return {
              state: runState,
              runs: [] as RunSummary[],
              error: describeError(caught),
            };
          }
        }),
      );
      if (cancelled) {
        return;
      }
      if (activeRequestRef.current === requestId) {
        activeRequestRef.current = null;
      }
      const deduped = new Map<string, RunSummary>();
      const errors: string[] = [];
      for (const result of results) {
        if (result.error) {
          errors.push(
            `${RUN_STATE_META[result.state].label}: ${result.error}`,
          );
        }
        for (const run of result.runs) {
          if (!isActiveRunState(run.state)) {
            continue;
          }
          if (!deduped.has(run.run_id)) {
            deduped.set(run.run_id, run);
          }
        }
      }
      const mergedRuns = [...deduped.values()];
      if (errors.length === 0 || mergedRuns.length > 0) {
        dispatch({ type: "active_runs_loaded", requestId, runs: mergedRuns });
      } else {
        dispatch({ type: "active_runs_query_failed", requestId });
      }
      setError(errors.length > 0 ? errors.join(" ") : null);
      setLoading(false);
    })();
    return () => {
      cancelled = true;
      if (activeRequestRef.current === requestId) {
        activeRequestRef.current = null;
        dispatch({ type: "active_runs_query_failed", requestId });
      }
    };
  }, [api, dispatch, refreshNonce]);

  useEffect(() => {
    if (state.subscriptionRevision === lastSubscriptionRevisionRef.current) {
      return;
    }
    const previous = lastSubscriptionRevisionRef.current;
    lastSubscriptionRevisionRef.current = state.subscriptionRevision;
    // The initial bootstrap subscription (0 -> 1) is not a resubscribe; the
    // mount fetch already covers it.
    if (previous === 0 && state.subscriptionRevision === 1) {
      return;
    }
    scheduleBackgroundRefresh();
  }, [scheduleBackgroundRefresh, state.subscriptionRevision]);

  useEffect(() => {
    const event = state.lastEvent;
    if (event === lastEventRef.current) {
      return;
    }
    lastEventRef.current = event;
    if (!event) {
      return;
    }
    if (event.type === "run_finished" || event.type === "run_state_changed") {
      scheduleBackgroundRefresh();
    }
  }, [scheduleBackgroundRefresh, state.lastEvent]);

  useEffect(() => {
    return () => {
      if (refreshTimerRef.current !== null) {
        clearTimeout(refreshTimerRef.current);
        refreshTimerRef.current = null;
      }
    };
  }, []);

  const activeRuns = useMemo(
    () =>
      sortActiveRuns(
        state.runs.filter((run) => isActiveRunState(run.state)),
      ),
    [state.runs],
  );

  const counts = useMemo(() => {
    const result: Record<ActiveRunState, number> = {
      running: 0,
      awaiting_verification: 0,
      queued: 0,
      paused: 0,
      interrupted: 0,
    };
    for (const run of activeRuns) {
      if (isActiveRunState(run.state)) {
        result[run.state] += 1;
      }
    }
    return result;
  }, [activeRuns]);

  function retry() {
    if (refreshTimerRef.current !== null) {
      clearTimeout(refreshTimerRef.current);
      refreshTimerRef.current = null;
    }
    setError(null);
    setLoading(true);
    setRefreshNonce((current) => current + 1);
  }

  return (
    <ViewShell
      title="Active runs"
      description="Every queued, running, awaiting-verification, paused, and interrupted run across all batches, with live progress and run controls."
    >
      <Row
        gap="12"
        wrap
        fillWidth
        role="group"
        aria-label="Active run summary"
      >
        <SummaryTile label="Total active" value={activeRuns.length} />
        {ACTIVE_RUN_STATES.map((runState) => (
          <SummaryTile
            key={runState}
            label={RUN_STATE_META[runState].label}
            value={counts[runState]}
          />
        ))}
      </Row>

      {loading && activeRuns.length === 0 && !error ? (
        <Text
          role="status"
          textVariant="body-default-s"
          onBackground="neutral-weak"
        >
          Loading active runs…
        </Text>
      ) : null}
      {loading && activeRuns.length > 0 ? (
        <Text
          role="status"
          textVariant="body-default-s"
          onBackground="neutral-weak"
        >
          Refreshing active runs…
        </Text>
      ) : null}

      {error ? (
        <Column gap="8" fillWidth>
          <Feedback
            tone="danger"
            title="Could not load active runs"
            description={error}
          />
          <Row>
            <Button
              type="button"
              variant="secondary"
              label="Retry"
              aria-label="Retry"
              loading={loading}
              disabled={loading}
              onClick={retry}
            />
          </Row>
        </Column>
      ) : null}

      {!loading && !error && activeRuns.length === 0 ? (
        <NoActiveRunsEmptyState />
      ) : null}

      {activeRuns.length > 0 ? (
        <div className="mc-table-scroll" style={tableWrapperStyle}>
          <table style={tableStyle} aria-label="Active runs">
            <thead>
              <tr>
                <th scope="col" style={thStyle}>Site / host</th>
                <th scope="col" style={thStyle}>State</th>
                <th scope="col" style={thStyle}>Batch</th>
                <th scope="col" style={thStyle}>Progress</th>
                <th scope="col" style={thStyle}>Output</th>
                <th scope="col" style={thStyle}>Actions</th>
              </tr>
            </thead>
            <tbody>
              {activeRuns.map((run) => {
                const meta = RUN_STATE_META[run.state];
                const progress = run.progress;
                const pending = run.pending_verification;
                const runRoute: Route = {
                  view: "run",
                  runId: run.run_id,
                  tab: "overview",
                };
                const batchRoute: Route = {
                  view: "batch",
                  batchId: run.batch_id,
                };
                return (
                  <tr key={run.run_id} data-run-id={run.run_id}>
                    <td style={tdStyle}>
                      <Column gap="2">
                        <Text textVariant="body-strong-s">
                          {run.site_name}
                        </Text>
                        <Text
                          textVariant="body-default-xs"
                          onBackground="neutral-weak"
                        >
                          {run.registrable_domain}
                        </Text>
                        <Text
                          textVariant="body-default-xs"
                          onBackground="neutral-weak"
                          style={{ overflowWrap: "anywhere" }}
                        >
                          {run.root_url}
                        </Text>
                        <Text
                          textVariant="body-default-xs"
                          onBackground="neutral-weak"
                          style={{ overflowWrap: "anywhere" }}
                        >
                          Run ID: {run.run_id}
                        </Text>
                      </Column>
                    </td>
                    <td style={tdStyle}>
                      <Column gap="4">
                        <Tag
                          size="s"
                          dot
                          label={meta.label}
                          tone={meta.tone}
                        />
                        {pending ? (
                          <Column gap="2">
                            <Tag
                              size="s"
                              label="Verification pending"
                              tone="warning"
                            />
                            <Text
                              textVariant="body-default-xs"
                              onBackground="neutral-weak"
                              style={{ overflowWrap: "anywhere" }}
                            >
                              {pending.host} · attempt {pending.attempt} ·{" "}
                              {pending.reason}
                            </Text>
                          </Column>
                        ) : null}
                        {run.state === "paused" ? (
                          <PauseReasonNotice run={run} compact />
                        ) : null}
                        {run.error_summary && run.state !== "paused" ? (
                          <Text
                            textVariant="body-default-xs"
                            onBackground="danger-medium"
                            style={{ overflowWrap: "anywhere" }}
                          >
                            {run.error_summary}
                          </Text>
                        ) : null}
                      </Column>
                    </td>
                    <td style={tdStyle}>
                      {run.batch_id ? (
                        <a
                          href={routeToHash(batchRoute)}
                          style={linkStyle}
                          onClick={(event) => {
                            event.preventDefault();
                            go(batchRoute);
                          }}
                        >
                          {run.batch_id}
                        </a>
                      ) : (
                        <Text
                          textVariant="body-default-xs"
                          onBackground="neutral-weak"
                        >
                          —
                        </Text>
                      )}
                    </td>
                    <td style={tdStyle}>
                      <Text textVariant="body-default-xs">
                        Queued {progress.queued} · In flight{" "}
                        {progress.in_flight} · Done {progress.done} · Failed{" "}
                        {progress.failed} · Skipped {progress.skipped} ·
                        Excluded {progress.excluded} · Active hosts{" "}
                        {progress.active_hosts} · Pages/s{" "}
                        {progress.pages_per_second === null
                          ? "—"
                          : progress.pages_per_second.toFixed(1)}
                      </Text>
                    </td>
                    <td style={tdStyle}>
                      <Text
                        textVariant="body-default-xs"
                        style={{
                          overflowWrap: "anywhere",
                          maxWidth: "16rem",
                        }}
                      >
                        {run.output_dir}
                      </Text>
                    </td>
                    <td style={tdStyle}>
                      <Column gap="8">
                        <a
                          href={routeToHash(runRoute)}
                          style={linkStyle}
                          onClick={(event) => {
                            event.preventDefault();
                            go(runRoute);
                          }}
                        >
                          Open run details
                        </a>
                        <RunControls run={run} showPauseReason={false} />
                      </Column>
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      ) : null}
    </ViewShell>
  );
}
