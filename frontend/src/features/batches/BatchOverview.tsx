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
import { describeError, useAppStore } from "@/lib/store/app-store";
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
  const lastHandledFinishRef = useRef<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    (async () => {
      try {
        await resubscribeEvents();
        if (cancelled) {
          return;
        }
        const loaded = await api.getBatch(batchId);
        if (cancelled) {
          return;
        }
        dispatch({ type: "batch_loaded", batch: loaded });
        setError(null);
        setLoading(false);
      } catch (caught: unknown) {
        if (cancelled) {
          return;
        }
        setError(describeError(caught));
        setLoading(false);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [api, batchId, dispatch, reloadToken, resubscribeEvents]);

  const lastEvent = state.lastEvent;
  useEffect(() => {
    if (!lastEvent || lastEvent.type !== "run_finished") {
      return;
    }
    const eventKey = `${lastEvent.run_id}:${lastEvent.seq}`;
    if (lastHandledFinishRef.current === eventKey) {
      return;
    }
    const eventRun = state.runs.find(
      (candidate) => candidate.run_id === lastEvent.run_id,
    );
    if (!eventRun || eventRun.batch_id !== batchId) {
      return;
    }
    lastHandledFinishRef.current = eventKey;
    let cancelled = false;
    (async () => {
      try {
        const loaded = await api.getBatch(batchId);
        if (cancelled) {
          return;
        }
        dispatch({ type: "batch_loaded", batch: loaded });
        setError(null);
      } catch {
        // Keep the current batch view; live run events still update member rows.
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [api, batchId, dispatch, lastEvent, state.runs]);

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
