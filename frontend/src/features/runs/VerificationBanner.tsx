"use client";

import { Button, Column, Feedback, Row, Text } from "@once-ui-system/core";
import type { RunConfigSnapshot } from "@/lib/ipc/types";
import { useAppStore } from "@/lib/store/app-store";
import { useVerificationUi } from "@/features/verification/VerificationDialog";
import { VERIFICATION_OUTCOME_META } from "@/features/verification/VerificationQueue";

export const FALLBACK_DISABLED_COPY =
  "Browser fallback is disabled for this site. Challenged URLs are skipped as blocked_challenge (blocked) and the run finishes with errors as completed_with_errors; no verification queue entry is created for this run.";

export const VERIFICATION_PAUSED_COPY =
  "This run is paused while verification is pending. Pending verification and its attempt count are kept without incrementing attempts; resume the run to reopen the verification queue.";

export interface VerificationBannerProps {
  runId: string;
  config?: RunConfigSnapshot | null;
}

export function VerificationBanner({ runId, config }: VerificationBannerProps) {
  const { state } = useAppStore();
  const verificationUi = useVerificationUi();
  const run = state.runs.find((candidate) => candidate.run_id === runId) ?? null;
  if (!run) {
    return null;
  }
  const resolvedConfig = config ?? state.runConfigs[runId] ?? null;
  const pending = run.pending_verification;
  const outcomesForRun = state.verificationOutcomes[runId] ?? {};
  const latestOutcome =
    Object.values(outcomesForRun).sort((left, right) => right.seq - left.seq)[0] ??
    null;
  const pendingOutcome = pending ? outcomesForRun[pending.host] : undefined;
  const failedPending = pendingOutcome?.outcome === "failed";
  const pausedWhilePending = pending !== null && run.state === "paused";
  const waiting =
    pending !== null &&
    state.verificationWaiting[runId] === pending.host;
  const fallbackDisabled = resolvedConfig?.browser_fallback_enabled === false;
  const showLatest =
    latestOutcome !== null &&
    !(pending !== null && latestOutcome.host === pending.host);

  if (
    pending === null &&
    latestOutcome === null &&
    !fallbackDisabled
  ) {
    return null;
  }

  const latestMeta = latestOutcome
    ? VERIFICATION_OUTCOME_META[latestOutcome.outcome]
    : null;
  const failedMeta = VERIFICATION_OUTCOME_META.failed;

  return (
    <Column
      fillWidth
      gap="8"
      aria-label="Run verification status"
      data-run-id={runId}
    >
      {pending ? (
        <>
          {failedPending ? (
            <Feedback
              tone="danger"
              title={failedMeta.title}
              description={`${failedMeta.description} Pending host ${pending.host} (origin ${pending.origin}) remains at attempt ${pending.attempt} with reason ${pending.reason}.`}
            />
          ) : (
            <Feedback
              tone="warning"
              title={`Verification pending: ${pending.host}`}
              description={`Origin ${pending.origin} · Attempt ${pending.attempt} · Reason: ${pending.reason}. A separate browser window opens only after you click Open browser and verify; log in or complete verification there. Nothing opens automatically.`}
            />
          )}
          {pausedWhilePending ? (
            <Feedback
              tone="warning"
              title="Paused with verification pending"
              description={VERIFICATION_PAUSED_COPY}
            />
          ) : null}
          {waiting && !failedPending ? (
            <Text
              role="status"
              textVariant="body-default-s"
              onBackground="brand-medium"
            >
              Waiting for you to finish in the separate browser window. Choose
              I&apos;ve finished in the verification queue when done.
            </Text>
          ) : null}
          {verificationUi ? (
            <Row>
              <Button
                type="button"
                variant="secondary"
                size="s"
                label="Open verification queue"
                onClick={verificationUi.openQueue}
              />
            </Row>
          ) : null}
        </>
      ) : null}

      {showLatest && latestMeta ? (
        <Feedback
          tone={latestMeta.tone}
          title={latestMeta.title}
          description={latestMeta.description}
        />
      ) : null}

      {fallbackDisabled ? (
        <Feedback
          tone="warning"
          title="Browser fallback disabled"
          description={FALLBACK_DISABLED_COPY}
        />
      ) : null}
    </Column>
  );
}
