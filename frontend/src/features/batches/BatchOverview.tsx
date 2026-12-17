"use client";

import {
  Button,
  Column,
  Feedback,
  Row,
  Tag,
  Text,
} from "@once-ui-system/core";
import { useEffect, useRef, useState } from "react";
import { ViewShell } from "@/components/view-shell";
import { useMultiCrawlerApi } from "@/lib/ipc/api-context";
import type { RunSummary } from "@/lib/ipc/types";
import { routeToHash, type Route } from "@/lib/routing/hash-route";
import {
  describeError,
  nextBatchRequestId,
  useAppStore,
} from "@/lib/store/app-store";
import { PauseReasonNotice, RunControls } from "@/features/runs/RunControls";
import { RUN_STATE_META } from "@/features/runs/run-state";
import { BatchHeader } from "./BatchHeader";

function defaultNavigate(route: Route) {
  if (typeof window !== "undefined") {
    const hash = routeToHash(route);
    if (window.location.hash !== hash) {
      window.location.hash = hash;
    }
  }
}

function BatchRunRow({
  run,
  navigate,
}: {
  run: RunSummary;
  navigate: (route: Route) => void;
}) {
  const stateMeta = RUN_STATE_META[run.state];
  const runRoute: Route = { view: "run", runId: run.run_id, tab: "overview" };
  const progress = run.progress;
  return (
    <Column
      fillWidth
      gap="8"
      border
      radius="m"
      padding="12"
      role="group"
      aria-label={`Batch run ${run.site_name}`}
      data-run-id={run.run_id}
    >
      <Row fillWidth gap="8" vertical="center" horizontal="between" wrap>
        <Column gap="2" minWidth="12rem" flex={1}>
          <Row gap="8" vertical="center" wrap>
            <Text textVariant="body-strong-s">{run.site_name}</Text>
            <Tag size="s" dot label={stateMeta.label} tone={stateMeta.tone} />
            {run.pending_verification ? (
              <Tag size="s" label="Verification pending" tone="warning" />
            ) : null}
          </Row>
          <Text
            textVariant="body-default-xs"
            onBackground="neutral-weak"
            style={{ overflowWrap: "anywhere" }}
          >
            {run.registrable_domain} · {run.root_url}
          </Text>
        </Column>
        <a
          href={routeToHash(runRoute)}
          onClick={(event) => {
            event.preventDefault();
            navigate(runRoute);
          }}
        >
          Open run
        </a>
      </Row>
      <Text textVariant="body-default-xs" onBackground="neutral-weak">
        Queued {progress.queued} · In flight {progress.in_flight} · Done{" "}
        {progress.done} · Failed {progress.failed} · Skipped {progress.skipped} ·
        Excluded {progress.excluded} · Active hosts {progress.active_hosts}
      </Text>
      <PauseReasonNotice run={run} compact />
      <RunControls run={run} showPauseReason={false} />
    </Column>
  );
}

export interface BatchOverviewProps {
  batchId: string;
  navigate?: (route: Route) => void;
}

export function BatchOverview({ batchId, navigate }: BatchOverviewProps) {
  const api = useMultiCrawlerApi();
  const { state, dispatch, resubscribeEvents } = useAppStore();
  const go = navigate ?? defaultNavigate;
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [reloadToken, setReloadToken] = useState(0);
  const lastHandledRevisionRef = useRef(state.runFinishedRevision);
  const latestRunsRef = useRef(state.runs);
  const lastEventRef = useRef(state.lastEvent);
  const latestBatchRunIdsRef = useRef<string[]>(
    (state.batches[batchId]?.runs ?? []).map((run) => run.run_id),
  );

  useEffect(() => {
    latestRunsRef.current = state.runs;
  }, [state.runs]);
  useEffect(() => {
    lastEventRef.current = state.lastEvent;
  }, [state.lastEvent]);
  useEffect(() => {
    latestBatchRunIdsRef.current = (
      state.batches[batchId]?.runs ?? []
    ).map((run) => run.run_id);
  }, [batchId, state.batches]);

  useEffect(() => {
    let cancelled = false;
    let activeRequestId: number | null = null;
    (async () => {
      try {
        await resubscribeEvents();
        if (cancelled) {
          return;
        }
        const requestId = nextBatchRequestId();
        activeRequestId = requestId;
        dispatch({ type: "batch_query_started", requestId, batchId });
        const loaded = await api.getBatch(batchId);
        if (cancelled) {
          return;
        }
        activeRequestId = null;
        dispatch({ type: "batch_loaded", batch: loaded, requestId });
        setError(null);
        setLoading(false);
      } catch (caught: unknown) {
        if (activeRequestId !== null) {
          dispatch({
            type: "batch_query_failed",
            requestId: activeRequestId,
          });
          activeRequestId = null;
        }
        if (cancelled) {
          return;
        }
        setError(describeError(caught));
        setLoading(false);
      }
    })();
    return () => {
      cancelled = true;
      if (activeRequestId !== null) {
        dispatch({
          type: "batch_query_failed",
          requestId: activeRequestId,
        });
        activeRequestId = null;
      }
    };
  }, [api, batchId, dispatch, reloadToken, resubscribeEvents]);

  const runFinishedRevision = state.runFinishedRevision;
  useEffect(() => {
    if (runFinishedRevision === lastHandledRevisionRef.current) {
      return;
    }
    const event = lastEventRef.current;
    if (!event || event.type !== "run_finished") {
      lastHandledRevisionRef.current = runFinishedRevision;
      return;
    }
    const eventRun = latestRunsRef.current.find(
      (candidate) => candidate.run_id === event.run_id,
    );
    const belongs = eventRun
      ? eventRun.batch_id === batchId
      : latestBatchRunIdsRef.current.includes(event.run_id);
    if (!belongs) {
      lastHandledRevisionRef.current = runFinishedRevision;
      return;
    }

    const requestId = nextBatchRequestId();
    let active = true;
    dispatch({ type: "batch_query_started", requestId, batchId });
    (async () => {
      try {
        const loaded = await api.getBatch(batchId);
        if (!active) {
          return;
        }
        dispatch({ type: "batch_loaded", batch: loaded, requestId });
        lastHandledRevisionRef.current = runFinishedRevision;
        setError(null);
      } catch {
        if (!active) {
          return;
        }
        dispatch({ type: "batch_query_failed", requestId });
        // Leave the revision unhandled so the same finish can be retried.
      }
    })();
    return () => {
      active = false;
      dispatch({ type: "batch_query_failed", requestId });
    };
  }, [api, batchId, dispatch, runFinishedRevision]);

  const batch = state.batches[batchId] ?? null;
  const memberRuns: RunSummary[] =
    batch?.runs ??
    state.runs.filter((run) => run.batch_id === batchId);

  return (
    <ViewShell
      title="Batch overview"
      description="Member runs and live batch progress."
    >
      {loading && !batch ? (
        <Text textVariant="body-default-s" onBackground="neutral-weak">
          Loading batch…
        </Text>
      ) : null}
      {error ? (
        <Column gap="8" fillWidth>
          <Feedback
            tone="danger"
            title="Could not load batch"
            description={error}
          />
          <Row>
            <Button
              variant="secondary"
              size="s"
              label="Retry"
              onClick={() => {
                setLoading(true);
                setError(null);
                setReloadToken((current) => current + 1);
              }}
            />
          </Row>
        </Column>
      ) : null}
      {batch ? (
        <>
          <BatchHeader batch={batch} />
          <Column gap="12" fillWidth aria-label="Batch runs">
            {memberRuns.length === 0 ? (
              <Text textVariant="body-default-s" onBackground="neutral-weak">
                This batch has no member runs.
              </Text>
            ) : (
              memberRuns.map((run) => (
                <BatchRunRow key={run.run_id} run={run} navigate={go} />
              ))
            )}
          </Column>
        </>
      ) : null}
      {!batch && !loading && !error ? (
        <Text textVariant="body-default-s" onBackground="neutral-weak">
          Batch not found.
        </Text>
      ) : null}
    </ViewShell>
  );
}
