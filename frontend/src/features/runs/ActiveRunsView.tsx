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
  type CSSProperties,
} from "react";
import { ViewShell } from "@/components/view-shell";
import { NoActiveRunsEmptyState } from "@/features/runs/EmptyStates";
import {
  PauseReasonNotice,
  RunControls,
} from "@/features/runs/RunControls";
import { RUN_STATE_META } from "@/features/runs/run-state";
import type { RunSummary } from "@/lib/ipc/types";
import { routeToHash, type Route } from "@/lib/routing/hash-route";
import {
  ACTIVE_RUN_STATES,
  isActiveRunState,
  type ActiveRunState,
} from "@/lib/store/active-runs";
import { useAppStore } from "@/lib/store/app-store";

export { ACTIVE_RUN_STATES, isActiveRunState };
export type { ActiveRunState };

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
  const { state, refreshActiveRuns } = useAppStore();
  const go = navigate ?? defaultNavigate;
  const refreshTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const lastEventRef = useRef(state.lastEvent);
  const initialRevisionRef = useRef(state.activeRunsLoadedRevision);

  const scheduleBackgroundRefresh = useCallback(() => {
    if (refreshTimerRef.current !== null) {
      clearTimeout(refreshTimerRef.current);
    }
    refreshTimerRef.current = setTimeout(() => {
      refreshTimerRef.current = null;
      void refreshActiveRuns();
    }, BACKGROUND_REFRESH_DEBOUNCE_MS);
  }, [refreshActiveRuns]);

  useEffect(() => {
    // Reuse the bootstrap/resubscribe snapshot when it already exists; if a
    // query is in flight the store helper coalesces onto the same request.
    if (state.loading) {
      return;
    }
    if (
      initialRevisionRef.current > 0 ||
      state.activeRunsLoadedRevision > 0 ||
      state.activeRunsQuerying
    ) {
      return;
    }
    void refreshActiveRuns();
  }, [
    refreshActiveRuns,
    state.activeRunsLoadedRevision,
    state.activeRunsQuerying,
    state.loading,
  ]);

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

  const loading = state.activeRunsQuerying;
  const error = state.activeRunsError;
  const hasSnapshot = state.activeRunsLoadedRevision > 0;
  const initialLoading =
    activeRuns.length === 0 &&
    error === null &&
    (loading || !hasSnapshot);

  function retry() {
    if (refreshTimerRef.current !== null) {
      clearTimeout(refreshTimerRef.current);
      refreshTimerRef.current = null;
    }
    void refreshActiveRuns();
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

      {initialLoading ? (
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

      {!loading && !error && hasSnapshot && activeRuns.length === 0 ? (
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
                  <tr
                    key={run.run_id}
                    id={`mc-active-run-${run.run_id}`}
                    data-run-id={run.run_id}
                  >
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
                          id={`mc-active-run-open-${run.run_id}`}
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
