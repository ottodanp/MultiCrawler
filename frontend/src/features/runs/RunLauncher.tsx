"use client";

import { Button } from "@once-ui-system/core";
import { useState } from "react";
import { useMultiCrawlerApi } from "@/lib/ipc/api-context";
import type { SiteInput, SiteSummary, StartRunResult } from "@/lib/ipc/types";

export interface RunLauncherProps {
  siteId: string | null;
  dirty: boolean;
  validate: () => boolean;
  buildInput: () => SiteInput;
  onSaved: (site: SiteSummary) => void;
  onSaveError: (error: unknown) => void;
  onStartError: (error: unknown) => void;
  onStarted: (result: StartRunResult) => void;
  disabled?: boolean;
  id?: string;
}

export function RunLauncher({
  siteId,
  dirty,
  validate,
  buildInput,
  onSaved,
  onSaveError,
  onStartError,
  onStarted,
  disabled = false,
  id,
}: RunLauncherProps) {
  const api = useMultiCrawlerApi();
  const [pending, setPending] = useState(false);

  async function handleStart() {
    if (pending || disabled) {
      return;
    }
    if (!validate()) {
      return;
    }
    setPending(true);
    try {
      let targetSiteId = siteId;
      if (!targetSiteId || dirty) {
        try {
          const saved = await api.saveSite(buildInput());
          onSaved(saved);
          targetSiteId = saved.site_id;
        } catch (error: unknown) {
          onSaveError(error);
          return;
        }
      }

      try {
        const result = await api.startRun({ site_id: targetSiteId });
        onStarted(result);
      } catch (error: unknown) {
        onStartError(error);
      }
    } finally {
      setPending(false);
    }
  }

  return (
    <Button
      id={id}
      type="button"
      variant="primary"
      prefixIcon="play"
      label="Start run"
      aria-label="Start run"
      loading={pending}
      disabled={disabled || pending}
      onClick={() => {
        void handleStart();
      }}
    />
  );
}
