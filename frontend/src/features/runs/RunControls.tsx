"use client";

import { Button, Column, Feedback, Row, Text } from "@once-ui-system/core";
import { useState } from "react";
import { useMultiCrawlerApi } from "@/lib/ipc/api-context";
import type { RunSummary } from "@/lib/ipc/types";
import { describeError, useAppStore } from "@/lib/store/app-store";
import { isTerminalRunState } from "@/lib/store/event-reducer";
import { CancelRunDialog } from "./CancelRunDialog";
import {
  pauseReasonDescription,
  pauseReasonLabel,
} from "./run-state";

type PendingAction = "pause" | "resume" | null;

export interface PauseReasonNoticeProps {
  run: RunSummary;
  compact?: boolean;
}

export function PauseReasonNotice({
  run,
  compact = false,
}: PauseReasonNoticeProps) {
  const label = pauseReasonLabel(run);
  const description = pauseReasonDescription(run);
  if (!label || !description) {
    return null;
  }
  const danger = run.pause_reason === "storage_error";
  if (compact) {
    return (
      <Column gap="2">
        <Text
          textVariant="body-default-xs"
          onBackground={danger ? "danger-medium" : "warning-medium"}
        >
          {label}
        </Text>
        <Text textVariant="body-default-xs" onBackground="neutral-weak">
          {description}
        </Text>
      </Column>
    );
  }
  return (
    <Feedback
      tone={danger ? "danger" : "warning"}
      title={label}
      description={description}
    />
  );
}

export interface RunControlsProps {
  run: RunSummary;
  onUpdated?: (run: RunSummary) => void;
  showPauseReason?: boolean;
}

export function RunControls({
  run,
  onUpdated,
  showPauseReason = true,
}: RunControlsProps) {
  const api = useMultiCrawlerApi();
  const { dispatch } = useAppStore();
  const [pendingAction, setPendingAction] = useState<PendingAction>(null);
  const [cancelPending, setCancelPending] = useState(false);
  const [cancelOpen, setCancelOpen] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [commandState, setCommandState] = useState<{
    base: RunSummary;
    updated: RunSummary;
  } | null>(null);
  const effectiveRun =
    commandState && commandState.base === run ? commandState.updated : run;

  if (isTerminalRunState(effectiveRun.state)) {
    return null;
  }

  const canPause =
    effectiveRun.state === "running" ||
    effectiveRun.state === "awaiting_verification";
  const canResume =
    effectiveRun.state === "paused" || effectiveRun.state === "interrupted";
  const busy = pendingAction !== null || cancelPending;

  async function handleAction(action: "pause" | "resume") {
    if (busy) {
      return;
    }
    setPendingAction(action);
    setError(null);
    try {
      const updated =
        action === "pause"
          ? await api.pauseRun(run.run_id)
          : await api.resumeRun(run.run_id);
      dispatch({ type: "run_snapshot_loaded", run: updated });
      setCommandState({ base: run, updated });
      onUpdated?.(updated);
    } catch (caught: unknown) {
      setError(describeError(caught));
    } finally {
      setPendingAction(null);
    }
  }

  return (
    <Column gap="8">
      {showPauseReason ? <PauseReasonNotice run={effectiveRun} compact /> : null}
      {error ? (
        <Feedback
          tone="danger"
          title="Run action failed"
          description={error}
        />
      ) : null}
      <Row gap="8" wrap vertical="center">
        {canPause ? (
          <Button
            type="button"
            variant="secondary"
            size="s"
            label="Pause"
            aria-label="Pause"
            loading={pendingAction === "pause"}
            disabled={busy}
            onClick={() => {
              void handleAction("pause");
            }}
          />
        ) : null}
        {canResume ? (
          <Button
            type="button"
            variant="primary"
            size="s"
            label="Resume"
            aria-label="Resume"
            loading={pendingAction === "resume"}
            disabled={busy}
            onClick={() => {
              void handleAction("resume");
            }}
          />
        ) : null}
        <Button
          type="button"
          variant="secondary"
          tone="danger"
          size="s"
          label="Cancel run"
          aria-label="Cancel run"
          loading={cancelPending}
          disabled={busy}
          onClick={() => {
            setError(null);
            setCancelOpen(true);
          }}
        />
      </Row>
      {cancelOpen ? (
        <CancelRunDialog
          runId={run.run_id}
          open
          onClose={() => {
            setCancelOpen(false);
          }}
          onError={(message) => {
            setError(message);
          }}
          onPendingChange={setCancelPending}
          onCancelled={(updated) => {
            setCommandState({ base: run, updated });
            onUpdated?.(updated);
          }}
        />
      ) : null}
    </Column>
  );
}
