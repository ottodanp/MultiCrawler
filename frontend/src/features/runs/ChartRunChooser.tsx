"use client";

import { Button, Column, Row, Text } from "@once-ui-system/core";
import { useEffect, useMemo, useRef, useState } from "react";
import { RUN_STATE_META } from "@/features/runs/run-state";
import { useMultiCrawlerApi } from "@/lib/ipc/api-context";
import type { ListRunsQuery, RunSummary } from "@/lib/ipc/types";
import type { Route } from "@/lib/routing/hash-route";
import { describeError, useAppStore } from "@/lib/store/app-store";

export const CHART_RUN_CHOOSER_PAGE_LIMIT = 200;

export function chartRunOptionLabel(run: RunSummary): string {
  const started = run.started_at ?? "Not started";
  return `${run.site_name} · ${run.registrable_domain} · ${
    RUN_STATE_META[run.state].label
  } · ${started} · ${run.root_url}`;
}

interface ChooserOption {
  id: string;
  label: string;
}

export interface ChartRunChooserProps {
  runId: string;
  fullscreen?: boolean;
  navigate: (route: Route) => void;
}

export function ChartRunChooser({
  runId,
  fullscreen = false,
  navigate,
}: ChartRunChooserProps) {
  const api = useMultiCrawlerApi();
  const { state } = useAppStore();
  const [fetchedRuns, setFetchedRuns] = useState<RunSummary[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [reloadToken, setReloadToken] = useState(0);
  const requestIdRef = useRef(0);

  useEffect(() => {
    let cancelled = false;
    const requestId = ++requestIdRef.current;
    void (async () => {
      try {
        const collected: RunSummary[] = [];
        const seenRunIds = new Set<string>();
        const seenCursors = new Set<string>();
        let cursor: string | undefined;
        for (;;) {
          const query: ListRunsQuery = {
            limit: CHART_RUN_CHOOSER_PAGE_LIMIT,
          };
          if (cursor !== undefined) {
            query.cursor = cursor;
          }
          const page = await api.listRuns(query);
          if (cancelled || requestId !== requestIdRef.current) {
            return;
          }
          for (const run of page.items) {
            if (!seenRunIds.has(run.run_id)) {
              seenRunIds.add(run.run_id);
              collected.push(run);
            }
          }
          if (page.next_cursor === null) {
            break;
          }
          if (
            page.next_cursor === cursor ||
            seenCursors.has(page.next_cursor)
          ) {
            throw new Error(
              "Run chooser pagination returned a repeated cursor; loading stopped.",
            );
          }
          seenCursors.add(page.next_cursor);
          cursor = page.next_cursor;
        }
        if (cancelled || requestId !== requestIdRef.current) {
          return;
        }
        setFetchedRuns(collected);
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
  }, [api, reloadToken]);

  const options = useMemo<ChooserOption[]>(() => {
    const byId = new Map<string, RunSummary>();
    for (const run of fetchedRuns) {
      byId.set(run.run_id, run);
    }
    // Store summaries win for runs already known to the live store so the
    // chooser reflects current state/progress; fetched historical runs remain.
    for (const run of state.runs) {
      byId.set(run.run_id, run);
    }
    const list = [...byId.values()]
      .sort((left, right) => {
        const leftTime = Date.parse(left.created_at ?? "");
        const rightTime = Date.parse(right.created_at ?? "");
        const safeLeft = Number.isFinite(leftTime) ? leftTime : 0;
        const safeRight = Number.isFinite(rightTime) ? rightTime : 0;
        if (safeLeft !== safeRight) {
          return safeRight - safeLeft;
        }
        return right.run_id.localeCompare(left.run_id);
      })
      .map((run) => ({ id: run.run_id, label: chartRunOptionLabel(run) }));
    if (!byId.has(runId)) {
      list.unshift({ id: runId, label: `Current run · ${runId}` });
    }
    return list;
  }, [fetchedRuns, runId, state.runs]);

  function handleChange(value: string) {
    if (!value || value === runId) {
      return;
    }
    navigate(
      fullscreen
        ? { view: "chart-fullscreen", runId: value }
        : { view: "run", runId: value, tab: "chart" },
    );
  }

  function retryRuns() {
    setError(null);
    setLoading(true);
    setReloadToken((current) => current + 1);
  }

  return (
    <Column className="mc-chart-run-chooser" gap="4" minWidth="16rem">
      <label htmlFor="chart-run-chooser">
        <Text textVariant="label-default-s" onBackground="neutral-weak">
          Run chooser
        </Text>
      </label>
      <select
        id="chart-run-chooser"
        aria-label="Run chooser"
        className="mc-chart-run-chooser-select"
        value={runId}
        onChange={(event) => handleChange(event.target.value)}
      >
        {options.map((option) => (
          <option key={option.id} value={option.id}>
            {option.label}
          </option>
        ))}
      </select>
      {loading ? (
        <Text
          role="status"
          textVariant="body-default-xs"
          onBackground="neutral-weak"
        >
          Loading runs…
        </Text>
      ) : null}
      {error ? (
        <Row gap="8" vertical="center" wrap>
          <Text
            textVariant="body-default-xs"
            onBackground="danger-medium"
            style={{ overflowWrap: "anywhere" }}
          >
            {error}
          </Text>
          <Button
            type="button"
            variant="tertiary"
            size="s"
            label="Retry runs"
            aria-label="Retry runs"
            onClick={retryRuns}
          />
        </Row>
      ) : null}
    </Column>
  );
}
