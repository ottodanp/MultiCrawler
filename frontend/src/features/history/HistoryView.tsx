"use client";

import {
  Button,
  Column,
  Feedback,
  Input,
  Row,
  Tag,
  Text,
  useToast,
} from "@once-ui-system/core";
import { useEffect, useRef, useState, type CSSProperties } from "react";
import { ViewShell } from "@/components/view-shell";
import { NoRunsEmptyState } from "@/features/runs/EmptyStates";
import { PauseReasonNotice, RunControls } from "@/features/runs/RunControls";
import { RUN_STATE_META } from "@/features/runs/run-state";
import { useMultiCrawlerApi } from "@/lib/ipc/api-context";
import type {
  ListRunsQuery,
  RunState,
  RunSummary,
} from "@/lib/ipc/types";
import { routeToHash, type Route } from "@/lib/routing/hash-route";
import { describeError, useAppStore } from "@/lib/store/app-store";

function defaultNavigate(route: Route) {
  if (typeof window !== "undefined") {
    const hash = routeToHash(route);
    if (window.location.hash !== hash) {
      window.location.hash = hash;
    }
  }
}

export interface HistoryViewProps {
  navigate?: (route: Route) => void;
}

const HISTORY_STATES: readonly RunState[] = [
  "queued",
  "running",
  "awaiting_verification",
  "paused",
  "interrupted",
  "cancelled",
  "completed",
  "completed_with_errors",
  "failed",
];

const tableWrapperStyle: CSSProperties = {
  overflowX: "auto",
  maxWidth: "100%",
};

const tableStyle: CSSProperties = {
  width: "100%",
  minWidth: "58rem",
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

export function HistoryView({ navigate }: HistoryViewProps = {}) {
  const api = useMultiCrawlerApi();
  const { state } = useAppStore();
  const { addToast } = useToast();
  const go = navigate ?? defaultNavigate;
  const [stateFilter, setStateFilter] = useState<RunState | "">("");
  const [hostInput, setHostInput] = useState("");
  const [hostFilter, setHostFilter] = useState("");
  const [items, setItems] = useState<RunSummary[]>([]);
  const [nextCursor, setNextCursor] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [loadingMore, setLoadingMore] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [reloadToken, setReloadToken] = useState(0);
  const [folderPendingId, setFolderPendingId] = useState<string | null>(null);
  const requestIdRef = useRef(0);

  function buildQuery(
    cursor: string | null,
    overrides?: { state?: RunState | ""; host?: string },
  ): ListRunsQuery {
    const query: ListRunsQuery = {};
    const effectiveState =
      overrides && overrides.state !== undefined
        ? overrides.state
        : stateFilter;
    const effectiveHost =
      overrides && overrides.host !== undefined
        ? overrides.host
        : hostFilter;
    if (effectiveState) {
      query.state = effectiveState;
    }
    const trimmedHost = effectiveHost.trim();
    if (trimmedHost) {
      query.host = trimmedHost;
    }
    if (cursor) {
      query.cursor = cursor;
    }
    return query;
  }

  useEffect(() => {
    let cancelled = false;
    const requestId = ++requestIdRef.current;
    (async () => {
      try {
        const page = await api.listRuns(buildQuery(null));
        if (cancelled || requestId !== requestIdRef.current) {
          return;
        }
        setItems(page.items);
        setNextCursor(page.next_cursor);
        setError(null);
        setLoading(false);
      } catch (caught: unknown) {
        if (cancelled || requestId !== requestIdRef.current) {
          return;
        }
        setError(describeError(caught));
        setLoading(false);
      }
    })();
    return () => {
      cancelled = true;
      requestIdRef.current += 1;
    };
    // buildQuery reads stateFilter/hostFilter which are explicit dependencies.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api, hostFilter, reloadToken, stateFilter, state.runFinishedRevision]);

  function retry() {
    setItems([]);
    setNextCursor(null);
    setLoading(true);
    setLoadingMore(false);
    setError(null);
    setReloadToken((current) => current + 1);
  }

  function resetForFilterChange() {
    setItems([]);
    setNextCursor(null);
    setLoading(true);
    setLoadingMore(false);
    setError(null);
  }

  function handleStateFilterChange(value: string) {
    resetForFilterChange();
    setStateFilter(value as RunState | "");
  }

  function handleHostFilterChange(value: string) {
    setHostInput(value);
  }

  useEffect(() => {
    const trimmed = hostInput.trim();
    if (trimmed === hostFilter) {
      return;
    }
    const timer = setTimeout(() => {
      resetForFilterChange();
      setHostFilter(trimmed);
    }, 200);
    return () => {
      clearTimeout(timer);
    };
  }, [hostFilter, hostInput]);

  async function loadMore() {
    if (!nextCursor || loading || loadingMore) {
      return;
    }
    const requestId = requestIdRef.current;
    setLoadingMore(true);
    setError(null);
    try {
      const page = await api.listRuns(buildQuery(nextCursor));
      if (requestId !== requestIdRef.current) {
        return;
      }
      setItems((current) => [...current, ...page.items]);
      setNextCursor(page.next_cursor);
    } catch (caught: unknown) {
      if (requestId !== requestIdRef.current) {
        return;
      }
      setError(describeError(caught));
    } finally {
      setLoadingMore(false);
    }
  }

  async function openFolder(runId: string) {
    if (folderPendingId !== null) {
      return;
    }
    setFolderPendingId(runId);
    try {
      await api.openRunFolder(runId);
    } catch (caught: unknown) {
      addToast({
        tone: "danger",
        message: `Could not open folder: ${describeError(caught)}`,
        duration: 10000,
      });
    } finally {
      setFolderPendingId(null);
    }
  }

  return (
    <ViewShell
      title="History"
      description="Completed, failed, cancelled, paused, and interrupted runs."
    >
      <Column
        fillWidth
        border
        radius="l"
        padding="16"
        gap="12"
        aria-label="History filters"
      >
        <Row gap="12" wrap fillWidth vertical="end">
          <Column gap="4" minWidth="12rem">
            <label htmlFor="history-state-filter">
              <Text textVariant="label-strong-s">State filter</Text>
            </label>
            <select
              id="history-state-filter"
              aria-label="State filter"
              value={stateFilter}
              onChange={(event) => handleStateFilterChange(event.target.value)}
              style={{
                padding: "8px",
                borderRadius: "8px",
                border: "1px solid var(--neutral-border-alpha-medium)",
                background: "var(--page-background)",
                color: "inherit",
              }}
            >
              <option value="">All states</option>
              {HISTORY_STATES.map((value) => (
                <option key={value} value={value}>
                  {RUN_STATE_META[value].label}
                </option>
              ))}
            </select>
          </Column>
          <Column flex={1} minWidth="14rem">
            <Input
              id="history-host-filter"
              label="Host filter"
              placeholder="example.test"
              value={hostInput}
              onChange={(event) => handleHostFilterChange(event.target.value)}
              description="Filter runs by registrable domain or host."
            />
          </Column>
        </Row>
      </Column>

      {loading && items.length === 0 ? (
        <Text role="status" textVariant="body-default-s" onBackground="neutral-weak">
          Loading run history…
        </Text>
      ) : null}
      {error ? (
        <Column gap="8" fillWidth>
          <Feedback
            tone="danger"
            title="Could not load run history"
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
      {!loading && !error && items.length === 0 ? (
        <NoRunsEmptyState
          hasFilters={stateFilter !== "" || hostFilter !== ""}
        />
      ) : null}

      {items.length > 0 ? (
        <div className="mc-table-scroll" style={tableWrapperStyle}>
          <table style={tableStyle} aria-label="Run history">
            <thead>
              <tr>
                <th style={thStyle}>Site / host</th>
                <th style={thStyle}>State</th>
                <th style={thStyle}>Pause reason</th>
                <th style={thStyle}>Started</th>
                <th style={thStyle}>Progress</th>
                <th style={thStyle}>Output</th>
                <th style={thStyle}>Actions</th>
              </tr>
            </thead>
            <tbody>
              {items.map((run) => {
                const stateMeta = RUN_STATE_META[run.state];
                const progress = run.progress;
                return (
                  <tr key={run.run_id} data-run-id={run.run_id}>
                    <td style={tdStyle}>
                      <Column gap="2">
                        <Text textVariant="body-strong-s">{run.site_name}</Text>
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
                      </Column>
                    </td>
                    <td style={tdStyle}>
                      <Tag size="s" dot label={stateMeta.label} tone={stateMeta.tone} />
                    </td>
                    <td style={tdStyle}>
                      {run.state === "paused" ? (
                        <PauseReasonNotice run={run} compact />
                      ) : (
                        <Text textVariant="body-default-xs" onBackground="neutral-weak">
                          —
                        </Text>
                      )}
                    </td>
                    <td style={tdStyle}>
                      <Text textVariant="body-default-xs">
                        {run.started_at ?? "—"}
                      </Text>
                    </td>
                    <td style={tdStyle}>
                      <Text textVariant="body-default-xs">
                        Queued {progress.queued} · In flight {progress.in_flight} ·
                        Done {progress.done} · Failed {progress.failed} · Skipped{" "}
                        {progress.skipped} · Excluded {progress.excluded} · Active
                        hosts {progress.active_hosts}
                      </Text>
                    </td>
                    <td style={tdStyle}>
                      <Text
                        textVariant="body-default-xs"
                        style={{ overflowWrap: "anywhere", maxWidth: "16rem" }}
                      >
                        {run.output_dir}
                      </Text>
                    </td>
                    <td style={tdStyle}>
                      <Column gap="8">
                        <RunControls
                          run={run}
                          showPauseReason={false}
                          onUpdated={(updated) => {
                            setItems((current) => {
                              if (
                                stateFilter &&
                                updated.state !== stateFilter
                              ) {
                                return current.filter(
                                  (item) => item.run_id !== updated.run_id,
                                );
                              }
                              return current.map((item) =>
                                item.run_id === updated.run_id ? updated : item,
                              );
                            });
                          }}
                        />
                        <Button
                          type="button"
                          variant="secondary"
                          size="s"
                          label="Open folder"
                          aria-label="Open folder"
                          loading={folderPendingId === run.run_id}
                          disabled={folderPendingId !== null}
                          onClick={() => {
                            void openFolder(run.run_id);
                          }}
                        />
                        <Button
                          id={`mc-history-chart-${run.run_id}`}
                          type="button"
                          variant="secondary"
                          size="s"
                          label="View chart"
                          aria-label="View chart"
                          onClick={() =>
                            go({
                              view: "run",
                              runId: run.run_id,
                              tab: "chart",
                            })
                          }
                        />
                      </Column>
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      ) : null}

      {nextCursor ? (
        <Row>
          <Button
            type="button"
            variant="secondary"
            label="Load more"
            aria-label="Load more"
            loading={loadingMore}
            disabled={loading || loadingMore}
            onClick={() => {
              void loadMore();
            }}
          />
        </Row>
      ) : null}
      {items.length > 0 && !nextCursor && !loading ? (
        <Text textVariant="body-default-xs" onBackground="neutral-weak">
          End of history.
        </Text>
      ) : null}
    </ViewShell>
  );
}
