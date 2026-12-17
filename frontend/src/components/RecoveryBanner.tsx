"use client";

import {
  Button,
  Column,
  Dialog,
  Feedback,
  Row,
  Tag,
  Text,
} from "@once-ui-system/core";
import { useState } from "react";
import { CancelRunDialog } from "@/features/runs/CancelRunDialog";
import { useMultiCrawlerApi } from "@/lib/ipc/api-context";
import type { RunSummary } from "@/lib/ipc/types";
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

export interface RecoveryBannerProps {
  navigate?: (route: Route) => void;
}

export function RecoveryBanner({ navigate }: RecoveryBannerProps) {
  const api = useMultiCrawlerApi();
  const { state, dispatch } = useAppStore();
  const go = navigate ?? defaultNavigate;
  const [resumeTarget, setResumeTarget] = useState<RunSummary | null>(null);
  const [resumePending, setResumePending] = useState(false);
  const [resumeError, setResumeError] = useState<string | null>(null);
  const [cancelTarget, setCancelTarget] = useState<RunSummary | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);

  const interrupted = state.runs.filter((run) => run.state === "interrupted");
  if (interrupted.length === 0 && resumeTarget === null && cancelTarget === null) {
    return null;
  }

  function openResume(run: RunSummary) {
    setActionError(null);
    setResumeError(null);
    setResumeTarget(run);
  }

  async function handleConfirmResume() {
    if (!resumeTarget || resumePending) {
      return;
    }
    setResumePending(true);
    setResumeError(null);
    try {
      const updated = await api.resumeRun(resumeTarget.run_id);
      dispatch({ type: "run_snapshot_loaded", run: updated });
      setResumeTarget(null);
      setActionError(null);
    } catch (caught: unknown) {
      setResumeError(describeError(caught));
    } finally {
      setResumePending(false);
    }
  }

  return (
    <>
      {interrupted.length > 0 ? (
        <Column
          fillWidth
          gap="12"
          border
          radius="l"
          padding="16"
          role="region"
          aria-label="Interrupted run recovery"
        >
          <Feedback
            tone="warning"
            title={`Recovery needed: ${interrupted.length} interrupted ${
              interrupted.length === 1 ? "run" : "runs"
            }`}
            description="Nothing resumes automatically. Resume, view partial results, or cancel each interrupted run."
          />
          {actionError ? (
            <Feedback
              tone="danger"
              title="Recovery action failed"
              description={actionError}
            />
          ) : null}
          <Column gap="8" fillWidth>
            {interrupted.map((run) => (
              <Column
                key={run.run_id}
                fillWidth
                gap="8"
                border
                radius="m"
                padding="12"
                role="group"
                aria-label={`Interrupted run ${run.site_name}`}
                data-run-id={run.run_id}
              >
                <Row
                  fillWidth
                  gap="8"
                  vertical="center"
                  horizontal="between"
                  wrap
                >
                  <Column gap="2" minWidth={0}>
                    <Row gap="8" vertical="center" wrap>
                      <Text textVariant="body-strong-s">{run.site_name}</Text>
                      <Tag size="s" label={run.registrable_domain} tone="brand" />
                      <Tag size="s" label="Interrupted" tone="warning" />
                    </Row>
                    <Text
                      textVariant="body-default-xs"
                      onBackground="neutral-weak"
                      style={{ overflowWrap: "anywhere" }}
                    >
                      Run ID: {run.run_id} · Output: {run.output_dir}
                    </Text>
                  </Column>
                </Row>
                <Row gap="8" wrap>
                  <Button
                    type="button"
                    variant="primary"
                    size="s"
                    label="Resume"
                    aria-label="Resume"
                    onClick={() => openResume(run)}
                  />
                  <Button
                    type="button"
                    variant="secondary"
                    size="s"
                    label="View partial results"
                    aria-label="View partial results"
                    onClick={() =>
                      go({ view: "run", runId: run.run_id, tab: "overview" })
                    }
                  />
                  <Button
                    type="button"
                    variant="secondary"
                    tone="danger"
                    size="s"
                    label="Cancel"
                    aria-label="Cancel"
                    onClick={() => {
                      setActionError(null);
                      setCancelTarget(run);
                    }}
                  />
                </Row>
              </Column>
            ))}
          </Column>
        </Column>
      ) : null}

      {resumeTarget ? (
        <Dialog
          open
          onClose={() => {
            if (!resumePending) {
              setResumeTarget(null);
            }
          }}
          closeOnClickaway={!resumePending}
          showClose={!resumePending}
          title="Resume interrupted run"
          description={`Resume ${resumeTarget.site_name} (${resumeTarget.registrable_domain})?`}
          footer={
            <Row gap="8" horizontal="end" fillWidth>
              <Button
                variant="secondary"
                label="Cancel"
                disabled={resumePending}
                onClick={() => setResumeTarget(null)}
              />
              <Button
                type="button"
                variant="primary"
                label="Confirm resume"
                aria-label="Confirm resume"
                loading={resumePending}
                disabled={resumePending}
                onClick={() => {
                  void handleConfirmResume();
                }}
              />
            </Row>
          }
        >
          <Column gap="8" fillWidth>
            <Text textVariant="body-default-s">
              Resuming continues this run from its saved state. Confirming calls
              resume once and the run continues until it finishes, pauses, or is
              cancelled.
            </Text>
            {resumeError ? (
              <Feedback
                tone="danger"
                title="Could not resume run"
                description={resumeError}
              />
            ) : null}
          </Column>
        </Dialog>
      ) : null}

      {cancelTarget ? (
        <CancelRunDialog
          key={cancelTarget.run_id}
          runId={cancelTarget.run_id}
          open
          onClose={() => setCancelTarget(null)}
          onError={(message) => setActionError(message)}
        />
      ) : null}
    </>
  );
}
