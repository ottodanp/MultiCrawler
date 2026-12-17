"use client";

import { Button, Column, Dialog, Row, Text, useToast } from "@once-ui-system/core";
import { useState } from "react";
import { useMultiCrawlerApi } from "@/lib/ipc/api-context";
import type { SubdomainRecord } from "@/lib/ipc/types";
import { describeError } from "@/lib/store/app-store";

export interface ExcludeSubdomainDialogProps {
  runId: string;
  host: string | null;
  open: boolean;
  onClose: () => void;
  onExcluded: (record: SubdomainRecord) => void;
}

export function ExcludeSubdomainDialog({
  runId,
  host,
  open,
  onClose,
  onExcluded,
}: ExcludeSubdomainDialogProps) {
  const api = useMultiCrawlerApi();
  const { addToast } = useToast();
  const [pending, setPending] = useState(false);

  function handleClose() {
    if (!pending) {
      onClose();
    }
  }

  async function handleConfirm() {
    if (!host || pending) {
      return;
    }
    setPending(true);
    try {
      const record = await api.excludeSubdomain(runId, host);
      onExcluded(record);
      onClose();
    } catch (error: unknown) {
      addToast({
        tone: "danger",
        message: describeError(error),
        duration: 10000,
      });
      onClose();
    } finally {
      setPending(false);
    }
  }

  return (
    <Dialog
      open={open && host !== null}
      onClose={handleClose}
      closeOnClickaway={!pending}
      showClose={!pending}
      title="Exclude subdomain"
      description={host ? `Exclude exactly ${host} from this run?` : undefined}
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
            label="Confirm exclude"
            aria-label="Confirm exclude"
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
          Exact host only: only {host} is excluded; other subdomains stay active.
        </Text>
        <Text textVariant="body-default-s">
          Permanent for this run: there is no re-include, and this action cannot
          be undone.
        </Text>
        <Text textVariant="body-default-s">
          Queued work for this host stops immediately, and in-flight requests are
          cancelled where possible.
        </Text>
        <Text textVariant="body-default-s">
          Existing link evidence for this host moves to links/excluded.csv.
        </Text>
        <Text textVariant="body-default-s">
          Committed files already on disk are kept and labeled excluded; no new
          files are written for this host.
        </Text>
        <Text textVariant="body-default-s">
          Matches from this host are withheld from active findings and counts.
        </Text>
        <Text textVariant="body-default-s">
          Any open verification window for this host closes, and its pending
          verification row is cleared.
        </Text>
      </Column>
    </Dialog>
  );
}
