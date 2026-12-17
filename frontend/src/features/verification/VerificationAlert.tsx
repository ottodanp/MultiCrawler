"use client";

import { Button } from "@once-ui-system/core";
import type { RefObject } from "react";

export function verificationAlertLabel(pendingCount: number): string {
  return `Verification: ${pendingCount} pending`;
}

export interface VerificationAlertProps {
  pendingCount: number;
  open: boolean;
  buttonRef: RefObject<HTMLButtonElement | null>;
  onOpen: () => void;
}

export function VerificationAlert({
  pendingCount,
  open,
  buttonRef,
  onOpen,
}: VerificationAlertProps) {
  return (
    <Button
      ref={buttonRef}
      id="mc-verification-alert"
      type="button"
      variant="secondary"
      size="s"
      tone={pendingCount > 0 ? "warning" : "neutral"}
      prefixIcon="bell"
      label={verificationAlertLabel(pendingCount)}
      aria-label={verificationAlertLabel(pendingCount)}
      aria-haspopup="dialog"
      aria-expanded={open}
      aria-live="polite"
      aria-atomic="true"
      onClick={onOpen}
    />
  );
}
