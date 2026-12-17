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
import { CancelRunDialog } from "@/features/runs/CancelRunDialog";
import { NoVerificationPendingEmptyState } from "@/features/runs/EmptyStates";
import { RUN_STATE_META } from "@/features/runs/run-state";
import { useMultiCrawlerApi } from "@/lib/ipc/api-context";
import type {
  PendingVerification,
  RunSummary,
  VerificationOutcome,
} from "@/lib/ipc/types";
import {
  describeError,
  nextRunSnapshotRequestId,
  useAppStore,
} from "@/lib/store/app-store";

export interface VerificationOutcomeMeta {
  title: string;
  description: string;
  tone: "success" | "info" | "warning" | "danger";
}

export const VERIFICATION_OUTCOME_META: Record<
  VerificationOutcome,
  VerificationOutcomeMeta
> = {
  resumed: {
    title: "Verification resumed",
    description: "Verification completed and the run resumed.",
    tone: "success",
  },
  browser_only: {
    title: "Browser-only mode",
    description:
      "Verification completed; this origin continues in browser-only mode for the rest of the run.",
    tone: "info",
  },
  blocked: {
    title: "Origin blocked",
    description:
      "Verification could not clear the challenge; this origin is blocked and its remaining URLs are skipped.",
    tone: "warning",
  },
  skipped: {
    title: "Verification skipped",
    description:
      "Verification skipped; this origin is blocked for the rest of the run and remaining work continues.",
    tone: "warning",
  },
  failed: {
    title: "Verification failed",
    description:
      "The browser could not be opened or cookies could not be collected. The attempt count is unchanged; retry Open browser and verify, skip this host, pause, or cancel the run.",
    tone: "danger",
  },
};

export const VERIFICATION_WINDOW_COPY =
  "A separate browser window opens only when you click Open browser and verify, and you can log in or complete verification in that window. Nothing opens automatically from an event.";

export function pendingVerificationSummary(pending: PendingVerification): string {
  return `Host ${pending.host} · Origin ${pending.origin} · Attempt ${pending.attempt} · Reason ${pending.reason}`;
}

type BusyAction = "begin" | "complete" | "skip" | "pause" | null;

/** Deterministic UIA-friendly id segment for a pending host. */
export function verificationHostHandle(host: string): string {
  return host.replace(/[^a-zA-Z0-9_-]/g, "-");
}

function VerificationRow({
  run,
  pending,
}: {
  run: RunSummary;
  pending: PendingVerification;
}) {
  const api = useMultiCrawlerApi();
  const { state, dispatch } = useAppStore();
  const [busyAction, setBusyAction] = useState<BusyAction>(null);
  const [commandError, setCommandError] = useState<string | null>(null);
  const [cancelOpen, setCancelOpen] = useState(false);
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const hostHandle = verificationHostHandle(pending.host);
  const waiting = state.verificationWaiting[run.run_id] === pending.host;
  const outcomeRecord = state.verificationOutcomes[run.run_id]?.[pending.host];
  const failedOutcome = outcomeRecord?.outcome === "failed";
  const paused = run.state === "paused";
  const stateMeta = RUN_STATE_META[run.state];
  const busy = busyAction !== null;

  async function resyncRun() {
    const requestId = nextRunSnapshotRequestId();
    dispatch({
      type: "run_snapshot_query_started",
      requestId,
      runId: run.run_id,
    });
    try {
      const latest = await api.getRun(run.run_id);
      if (!mountedRef.current) {
        dispatch({ type: "run_snapshot_query_failed", requestId });
        return;
      }
      dispatch({ type: "run_snapshot_loaded", run: latest, requestId });
    } catch (caught: unknown) {
      dispatch({ type: "run_snapshot_query_failed", requestId });
      if (mountedRef.current) {
        setCommandError(
          `Verification command completed, but the run could not be refreshed: ${describeError(caught)}`,
        );
      }
    }
  }

  async function runCommand(action: Exclude<BusyAction, null>, work: () => Promise<void>) {
    if (busyAction !== null) {
      return;
    }
    setBusyAction(action);
    setCommandError(null);
    try {
      await work();
    } catch (caught: unknown) {
      if (mountedRef.current) {
        setCommandError(describeError(caught));
      }
    } finally {
      if (mountedRef.current) {
        setBusyAction(null);
      }
    }
  }

  function handleOpenBrowser() {
    void runCommand("begin", async () => {
      // Mark waiting and clear any previous failure before awaiting begin so
      // a verification_resolved event arriving while the command is in flight
      // (for example outcome "failed") is never overwritten afterwards.
      dispatch({
        type: "verification_waiting_started",
        runId: run.run_id,
        host: pending.host,
      });
      dispatch({
        type: "verification_outcome_cleared",
        runId: run.run_id,
        host: pending.host,
      });
      try {
        await api.beginVerification(run.run_id);
      } catch (caught: unknown) {
        dispatch({ type: "verification_waiting_cleared", runId: run.run_id });
        throw caught;
      }
    });
  }

  function handleFinished() {
    void runCommand("complete", async () => {
      try {
        await api.completeVerification(run.run_id);
      } finally {
        // Clear the waiting state on both success and failure so Open/retry
        // remains available if complete_verification rejects.
        if (mountedRef.current) {
          dispatch({ type: "verification_waiting_cleared", runId: run.run_id });
        }
      }
      await resyncRun();
    });
  }

  function handleSkip() {
    void runCommand("skip", async () => {
      try {
        await api.skipVerification(run.run_id);
      } finally {
        if (mountedRef.current) {
          dispatch({ type: "verification_waiting_cleared", runId: run.run_id });
        }
      }
      await resyncRun();
    });
  }

  function handlePause() {
    void runCommand("pause", async () => {
      const updated = await api.pauseRun(run.run_id);
      dispatch({ type: "run_snapshot_loaded", run: updated });
      dispatch({ type: "verification_waiting_cleared", runId: run.run_id });
    });
  }

  return (
    <Column
      fillWidth
      background="page"
      border
      radius="l"
      padding="12"
      gap="8"
      role="group"
      aria-label={`Pending verification for ${run.site_name}`}
      data-run-id={run.run_id}
      data-host={pending.host}
    >
      <Row fillWidth gap="8" vertical="center" wrap horizontal="between">
        <Row gap="8" vertical="center" wrap>
          <Text textVariant="body-strong-s">{run.site_name}</Text>
          <Tag size="s" dot label={stateMeta.label} tone={stateMeta.tone} />
          <Tag size="s" label="Verification pending" tone="warning" />
          {paused ? (
            <Tag size="s" label="Paused with verification pending" tone="warning" />
          ) : null}
        </Row>
      </Row>

      <Column gap="4" fillWidth>
        <Text
          textVariant="body-default-s"
          style={{ overflowWrap: "anywhere" }}
        >
          Host: {pending.host}
        </Text>
        <Text
          textVariant="body-default-s"
          style={{ overflowWrap: "anywhere" }}
        >
          Origin: {pending.origin}
        </Text>
        <Row gap="12" wrap>
          <Text textVariant="body-default-s">Attempt {pending.attempt}</Text>
          <Text textVariant="body-default-s">Reason: {pending.reason}</Text>
        </Row>
      </Column>

      <Text textVariant="body-default-xs" onBackground="neutral-weak">
        {VERIFICATION_WINDOW_COPY}
      </Text>

      {waiting ? (
        <Text role="status" textVariant="body-default-s" onBackground="brand-medium">
          Waiting for you to finish in the separate browser window. Complete
          login or verification there, then choose I&apos;ve finished.
        </Text>
      ) : null}

      {paused ? (
        <Text textVariant="body-default-s" onBackground="warning-medium">
          Run paused while verification is pending. Pending verification and
          attempt {pending.attempt} are kept until you resume.
        </Text>
      ) : null}

      {failedOutcome ? (
        <Feedback
          tone="danger"
          title={VERIFICATION_OUTCOME_META.failed.title}
          description={VERIFICATION_OUTCOME_META.failed.description}
        />
      ) : null}

      {commandError ? (
        <Feedback
          tone="danger"
          title="Verification action failed"
          description={commandError}
        />
      ) : null}

      <Row gap="8" wrap>
        <Button
          id={`mc-verification-open-${hostHandle}`}
          type="button"
          variant="primary"
          size="s"
          label="Open browser and verify"
          aria-label="Open browser and verify"
          loading={busyAction === "begin"}
          disabled={busy || waiting || paused}
          onClick={handleOpenBrowser}
        />
        <Button
          id={`mc-verification-finished-${hostHandle}`}
          type="button"
          variant="secondary"
          size="s"
          label="I've finished"
          aria-label="I've finished"
          loading={busyAction === "complete"}
          disabled={busy || paused}
          onClick={handleFinished}
        />
        <Button
          id={`mc-verification-skip-${hostHandle}`}
          type="button"
          variant="secondary"
          size="s"
          label="Skip this host"
          aria-label="Skip this host"
          loading={busyAction === "skip"}
          disabled={busy || paused}
          onClick={handleSkip}
        />
        <Button
          id={`mc-verification-pause-${hostHandle}`}
          type="button"
          variant="secondary"
          size="s"
          label="Pause"
          aria-label="Pause"
          loading={busyAction === "pause"}
          disabled={busy || paused}
          onClick={handlePause}
        />
        <Button
          id={`mc-verification-cancel-${hostHandle}`}
          type="button"
          variant="tertiary"
          tone="danger"
          size="s"
          label="Cancel run"
          aria-label="Cancel run"
          disabled={busy}
          onClick={() => setCancelOpen(true)}
        />
      </Row>

      {cancelOpen ? (
        <CancelRunDialog
          runId={run.run_id}
          open
          onClose={() => setCancelOpen(false)}
        />
      ) : null}
    </Column>
  );
}

export function VerificationQueue() {
  const { state } = useAppStore();
  const rows = state.runs.flatMap((run) =>
    run.pending_verification
      ? [{ run, pending: run.pending_verification }]
      : [],
  );

  return (
    <Column fillWidth gap="12">
      <Text textVariant="body-default-xs" onBackground="neutral-weak">
        {VERIFICATION_WINDOW_COPY}
      </Text>
      {rows.length === 0 ? (
        <NoVerificationPendingEmptyState />
      ) : (
        rows.map(({ run, pending }) => (
          <VerificationRow
            key={`${run.run_id}:${pending.host}`}
            run={run}
            pending={pending}
          />
        ))
      )}
    </Column>
  );
}
