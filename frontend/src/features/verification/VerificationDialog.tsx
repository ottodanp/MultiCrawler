"use client";

import { Drawer } from "@once-ui-system/core";
import {
  createContext,
  useContext,
  type ReactNode,
  type RefObject,
} from "react";
import { VerificationQueue } from "./VerificationQueue";

export const VERIFICATION_DRAWER_DESCRIPTION =
  "A separate browser window opens only after you click Open browser and verify for a pending host. Log in or complete verification in that window; nothing opens automatically.";

interface VerificationUiContextValue {
  openQueue: () => void;
}

const VerificationUiContext = createContext<VerificationUiContextValue | null>(
  null,
);

export function VerificationUiProvider({
  openQueue,
  children,
}: {
  openQueue: () => void;
  children: ReactNode;
}) {
  return (
    <VerificationUiContext.Provider value={{ openQueue }}>
      {children}
    </VerificationUiContext.Provider>
  );
}

export function useVerificationUi(): VerificationUiContextValue | null {
  return useContext(VerificationUiContext);
}

export interface VerificationDialogProps {
  open: boolean;
  onClose: () => void;
  returnFocusRef?: RefObject<HTMLElement | null>;
}

export function VerificationDialog({
  open,
  onClose,
  returnFocusRef,
}: VerificationDialogProps) {
  return (
    <Drawer
      open={open}
      onClose={onClose}
      side="right"
      size="l"
      title="Verification queue"
      description={VERIFICATION_DRAWER_DESCRIPTION}
      returnFocusRef={returnFocusRef}
    >
      <VerificationQueue />
    </Drawer>
  );
}
