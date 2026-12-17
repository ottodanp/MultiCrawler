"use client";

import {
  Button,
  Column,
  Feedback,
  Heading,
  Row,
  Tag,
  Text,
} from "@once-ui-system/core";
import { useEffect, useState } from "react";
import { ChartRunChooser } from "@/features/runs/ChartRunChooser";
import { ChartTab } from "@/features/runs/ChartTab";
import { RUN_STATE_META } from "@/features/runs/run-state";
import { useMultiCrawlerApi } from "@/lib/ipc/api-context";
import { routeToHash, type Route } from "@/lib/routing/hash-route";
import {
  describeError,
  nextRunSnapshotRequestId,
  useAppStore,
} from "@/lib/store/app-store";

function defaultNavigate(route: Route) {
  if (typeof window !== "undefined") {
    const hash = routeToHash(route);
    if (window.location.hash !== hash) {
      window.location.hash = hash;
    }
  }
}

export interface ChartFullscreenPageProps {
  runId: string;
  navigate?: (route: Route) => void;
}

export function ChartFullscreenPage({
  runId,
  navigate,
}: ChartFullscreenPageProps) {
  const api = useMultiCrawlerApi();
  const { state, dispatch, resubscribeEvents } = useAppStore();
  const go = navigate ?? defaultNavigate;
  const [loadError, setLoadError] = useState<string | null>(null);
  const [reloadToken, setReloadToken] = useState(0);

  useEffect(() => {
    let cancelled = false;
    let activeSnapshotRequestId: number | null = null;
    (async () => {
      try {
        // Resubscribe and refresh authoritative run summaries before the run
        // snapshot so pending verification is not overwritten by an older
        // list_runs response, matching RunDetail's loader fencing.
        await resubscribeEvents();
        if (cancelled) {
          return;
        }
        const requestId = nextRunSnapshotRequestId();
        activeSnapshotRequestId = requestId;
        dispatch({ type: "run_snapshot_query_started", requestId, runId });
        const run = await api.getRun(runId);
        if (cancelled) {
          return;
        }
        activeSnapshotRequestId = null;
        dispatch({ type: "run_snapshot_loaded", run, requestId });
        setLoadError(null);
      } catch (caught: unknown) {
        if (activeSnapshotRequestId !== null) {
          dispatch({
            type: "run_snapshot_query_failed",
            requestId: activeSnapshotRequestId,
          });
          activeSnapshotRequestId = null;
        }
        if (cancelled) {
          return;
        }
        setLoadError(describeError(caught));
      }
    })();
    return () => {
      cancelled = true;
      if (activeSnapshotRequestId !== null) {
        dispatch({
          type: "run_snapshot_query_failed",
          requestId: activeSnapshotRequestId,
        });
        activeSnapshotRequestId = null;
      }
    };
  }, [api, dispatch, resubscribeEvents, reloadToken, runId]);

  const run = state.runs.find((candidate) => candidate.run_id === runId) ?? null;
  const config = state.runConfigs[runId] ?? null;
  const stateMeta = run ? RUN_STATE_META[run.state] : null;

  useEffect(() => {
    if (config) {
      return;
    }
    let cancelled = false;
    (async () => {
      try {
        const loaded = await api.getRunConfig(runId);
        if (!cancelled) {
          dispatch({ type: "run_config_loaded", runId, config: loaded });
        }
      } catch {
        // The chart falls back to the run summary root URL when the config
        // snapshot is unavailable.
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [api, config, dispatch, runId]);

  return (
    <main className="mc-chart-fullscreen" aria-label="Full screen chart">
      <header
        id="mc-chart-fullscreen-header"
        className="mc-chart-fullscreen-header"
      >
        <Row
          fillWidth
          gap="12"
          horizontal="between"
          vertical="center"
          wrap
        >
          <Column gap="4" flex={1} minWidth="16rem">
            <Row gap="8" vertical="center" wrap>
              <Heading as="h1" textVariant="display-strong-xs">
                Link chart
              </Heading>
              {run ? (
                <Text textVariant="body-strong-s">{run.site_name}</Text>
              ) : null}
              {stateMeta ? (
                <Tag dot label={stateMeta.label} tone={stateMeta.tone} />
              ) : null}
              {run ? (
                <Tag size="s" label={run.registrable_domain} tone="brand" />
              ) : null}
            </Row>
            {run ? (
              <Text
                textVariant="body-default-s"
                onBackground="neutral-weak"
                style={{ overflowWrap: "anywhere" }}
              >
                {run.root_url}
              </Text>
            ) : !loadError ? (
              <Text
                role="status"
                textVariant="body-default-s"
                onBackground="neutral-weak"
              >
                Loading run…
              </Text>
            ) : null}
            <Text
              textVariant="label-default-xs"
              onBackground="neutral-weak"
              style={{ overflowWrap: "anywhere" }}
            >
              Run ID: {runId}
            </Text>
          </Column>
          <Row gap="8" vertical="end" wrap>
            <ChartRunChooser runId={runId} fullscreen navigate={go} />
            <Button
              id="mc-chart-fullscreen-exit"
              type="button"
              variant="secondary"
              size="s"
              label="Exit full screen"
              aria-label="Exit full screen"
              onClick={() =>
                go({ view: "run", runId, tab: "chart" })
              }
            />
          </Row>
        </Row>
        {loadError ? (
          <Column gap="8" fillWidth>
            <Feedback
              tone="danger"
              title="Could not load run"
              description={loadError}
            />
            <Row>
              <Button
                id="mc-chart-fullscreen-retry"
                type="button"
                variant="secondary"
                size="s"
                label="Retry run"
                aria-label="Retry run"
                onClick={() => setReloadToken((current) => current + 1)}
              />
            </Row>
          </Column>
        ) : null}
      </header>
      <div className="mc-chart-fullscreen-body">
        <ChartTab
          runId={runId}
          fullscreen
          showRunChooser={false}
          navigate={go}
        />
      </div>
    </main>
  );
}
