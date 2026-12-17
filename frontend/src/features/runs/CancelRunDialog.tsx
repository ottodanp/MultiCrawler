"use client";

import { Button, Column, Dialog, Row, Text, useToast } from "@once-ui-system/core";
import { useState } from "react";
import type { MultiCrawlerApi } from "@/lib/ipc/api";
import { useMultiCrawlerApi } from "@/lib/ipc/api-context";
import { describeError, useAppStore } from "@/lib/store/app-store";

export interface CancelRunDialogProps {
  runId: string;
  open: boolean;
  onClose: () => void;
  onError?: (message: string) => void;
  onPendingChange?: (pending: boolean) => void;
  onCancelled?: (run: Awaited<ReturnType<MultiCrawlerApi["cancelRun"]>>) => void;
}

export function CancelRunDialog({
  runId,
  open,
  onClose,
  onError,
  onPendingChange,
  onCancelled,
}: CancelRunDialogProps) {
  const api = useMultiCrawlerApi();
  const { dispatch } = useAppStore();
  const { addToast } = useToast();
  const [pending, setPending] = useState(false);

  function handleClose() {
    if (!pending) {
      onClose();
    }
  }

  async function handleConfirm() {
    if (pending) {
      return;
    }
    setPending(true);
    onPendingChange?.(true);
    try {
      const run = await api.cancelRun(runId);
      dispatch({ type: "run_snapshot_loaded", run });
      onCancelled?.(run);
      onClose();
    } catch (error: unknown) {
      const message = describeError(error);
      if (onError) {
        onError(message);
      } else {
        addToast({
          tone: "danger",
          message,
          duration: 10000,
        });
      }
      onClose();
    } finally {
      setPending(false);
      onPendingChange?.(false);
    }
  }

  return (
    <Dialog
      open={open}
      onClose={handleClose}
      closeOnClickaway={!pending}
      showClose={!pending}
      title="Cancel run"
      description="Cancel this run? Committed partial results are kept and finalized, and the run cannot be resumed."
      footer={
        <Row gap="8" horizontal="end" fillWidth>
          <Button
            variant="secondary"
            label="Cancel"
            disabled={pending}
            onClick={handleClose}
          />
          <Button
            variant="primary"
            tone="danger"
            label="Confirm cancel"
            aria-label="Confirm cancel"
            loading={pending}
            disabled={pending}
            onClick={() => {
              void handleConfirm();
            }}
          />
        </Row>
      }
    >
      <Column gap="8" fillWidth>
        <Text textVariant="body-default-s">
          Partial results are kept. Cancelling finalizes partial link CSVs and the
          manifest when storage is writable; the run cannot be resumed or
          restarted.
        </Text>
      </Column>
    </Dialog>
  );
}
