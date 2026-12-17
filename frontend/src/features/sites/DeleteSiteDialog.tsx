"use client";

import { Button, Column, Dialog, Feedback, Row, Text } from "@once-ui-system/core";
import { useState } from "react";
import { useMultiCrawlerApi } from "@/lib/ipc/api-context";
import type { SiteSummary } from "@/lib/ipc/types";
import { describeError, useAppStore } from "@/lib/store/app-store";

export interface DeleteSiteDialogProps {
  site: SiteSummary | null;
  open: boolean;
  onClose: () => void;
  onDeleted?: (siteId: string) => void;
}

export function DeleteSiteDialog({
  site,
  open,
  onClose,
  onDeleted,
}: DeleteSiteDialogProps) {
  const api = useMultiCrawlerApi();
  const { dispatch } = useAppStore();
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);

  function handleClose() {
    if (pending) {
      return;
    }
    setError(null);
    onClose();
  }

  async function handleConfirm() {
    if (!site || pending) {
      return;
    }
    setPending(true);
    setError(null);
    try {
      await api.deleteSite(site.site_id);
      dispatch({ type: "site_deleted", siteId: site.site_id });
      onDeleted?.(site.site_id);
      onClose();
    } catch (caught: unknown) {
      setError(describeError(caught));
    } finally {
      setPending(false);
    }
  }

  return (
    <Dialog
      open={open && site !== null}
      onClose={handleClose}
      closeOnClickaway={!pending}
      showClose={!pending}
      title="Delete site"
      description={
        site
          ? `Delete "${site.name}" from saved sites? The saved configuration is removed; existing runs and output folders are kept.`
          : undefined
      }
      footer={
        <Row gap="8" horizontal="end" fillWidth>
          <Button variant="secondary" label="Cancel" disabled={pending} onClick={handleClose} />
          <Button
            variant="primary"
            tone="danger"
            label="Delete site"
            aria-label="Delete site"
            loading={pending}
            disabled={pending}
            onClick={() => {
              void handleConfirm();
            }}
          />
        </Row>
      }
    >
      <Column gap="12" fillWidth>
        {site ? (
          <Text textVariant="body-default-s">
            Site: {site.name}
          </Text>
        ) : null}
        {error ? (
          <Feedback tone="danger" title="Could not delete site" description={error} />
        ) : null}
      </Column>
    </Dialog>
  );
}
