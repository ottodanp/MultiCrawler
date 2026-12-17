"use client";

import {
  Button,
  Column,
  Dialog,
  Feedback,
  Input,
  Row,
  Text,
} from "@once-ui-system/core";
import { useCallback, useEffect, useRef, useState } from "react";
import { useMultiCrawlerApi } from "@/lib/ipc/api-context";
import type { SessionStatus } from "@/lib/ipc/types";
import { describeError } from "@/lib/store/app-store";

export const COOKIE_IMPORT_HELP =
  "Imported Cookie headers are stored per saved site in Windows-protected secret storage and are never prefilled, shown back, written to logs, or included in toasts. They apply host-only to the site's start host.";
export const COOKIE_UNSAVED_COPY =
  "Save this site before importing a Cookie header. You cannot import a Cookie header until the site has a saved ID.";

export interface CookieImportFieldProps {
  siteId: string | null;
  disabled?: boolean;
}

function sessionStatusText(status: SessionStatus): string {
  return status.cookie_header_present
    ? `Stored (${status.cookie_header_length} characters)`
    : "No imported cookie";
}

function profileStatusText(profileExists: boolean): string {
  return profileExists
    ? "Dedicated browser profile exists for this site."
    : "Dedicated browser profile does not exist yet; it is created when the visible verification browser first opens.";
}

/**
 * Keyed by site_id so the controlled password field is always born empty and
 * is never prefilled from stored status, even when a cookie is already stored.
 */
export function CookieImportField(props: CookieImportFieldProps) {
  return (
    <CookieImportFieldInner
      key={props.siteId ?? "unsaved"}
      siteId={props.siteId}
      disabled={props.disabled}
    />
  );
}

function CookieImportFieldInner({
  siteId,
  disabled = false,
}: CookieImportFieldProps) {
  const api = useMultiCrawlerApi();
  const [status, setStatus] = useState<SessionStatus | null>(null);
  const [statusLoading, setStatusLoading] = useState(siteId !== null);
  const [statusLoadFailed, setStatusLoadFailed] = useState(false);
  const [statusError, setStatusError] = useState<string | null>(null);
  const [value, setValue] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [savePending, setSavePending] = useState(false);
  const [clearOpen, setClearOpen] = useState(false);
  const [clearPending, setClearPending] = useState(false);
  const [clearError, setClearError] = useState<string | null>(null);
  const mountedRef = useRef(true);
  const statusRequestIdRef = useRef(0);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      statusRequestIdRef.current += 1;
    };
  }, []);

  const loadStatus = useCallback(
    async (
      targetSiteId: string,
      options?: { showLoading?: boolean },
    ): Promise<void> => {
      const requestId = ++statusRequestIdRef.current;
      if (options?.showLoading) {
        setStatusLoading(true);
      }
      try {
        const result = await api.getSessionStatus(targetSiteId);
        if (!mountedRef.current || statusRequestIdRef.current !== requestId) {
          return;
        }
        setStatus(result);
        setStatusError(null);
        setStatusLoadFailed(false);
        setStatusLoading(false);
      } catch (caught: unknown) {
        if (!mountedRef.current || statusRequestIdRef.current !== requestId) {
          return;
        }
        setStatusError(describeError(caught));
        setStatusLoadFailed(true);
        setStatusLoading(false);
      }
    },
    [api],
  );

  useEffect(() => {
    if (siteId === null) {
      return;
    }
    const requestId = ++statusRequestIdRef.current;
    (async () => {
      try {
        const result = await api.getSessionStatus(siteId);
        if (!mountedRef.current || statusRequestIdRef.current !== requestId) {
          return;
        }
        setStatus(result);
        setStatusError(null);
        setStatusLoadFailed(false);
        setStatusLoading(false);
      } catch (caught: unknown) {
        if (!mountedRef.current || statusRequestIdRef.current !== requestId) {
          return;
        }
        setStatusError(describeError(caught));
        setStatusLoadFailed(true);
        setStatusLoading(false);
      }
    })();
    return () => {
      // Invalidate in-flight status loads when the field unmounts/site changes.
      statusRequestIdRef.current += 1;
    };
  }, [api, siteId]);

  async function handleSave() {
    if (siteId === null || savePending || disabled) {
      return;
    }
    const targetSiteId = siteId;
    const headerValue = value;
    setSavePending(true);
    setError(null);
    try {
      // Pass the header only on the request; never persist it in store state.
      const savedStatus = await api.setCookieHeader(targetSiteId, headerValue);
      if (mountedRef.current) {
        setValue("");
        setStatus(savedStatus);
        setStatusError(null);
      }
      await loadStatus(targetSiteId);
    } catch (caught: unknown) {
      // Backend validation messages are shown as text; the header value is
      // never echoed into error text, console logs, or toasts.
      if (mountedRef.current) {
        setError(describeError(caught));
      }
    } finally {
      if (mountedRef.current) {
        setSavePending(false);
      }
    }
  }

  async function handleClearConfirm() {
    if (siteId === null || clearPending) {
      return;
    }
    const targetSiteId = siteId;
    setClearPending(true);
    setClearError(null);
    try {
      const clearedStatus = await api.clearCookieHeader(targetSiteId);
      if (mountedRef.current) {
        setValue("");
        setStatus(clearedStatus);
        setStatusError(null);
        setError(null);
        setClearOpen(false);
      }
      await loadStatus(targetSiteId);
    } catch (caught: unknown) {
      if (mountedRef.current) {
        setClearError(describeError(caught));
      }
    } finally {
      if (mountedRef.current) {
        setClearPending(false);
      }
    }
  }

  function handleClearDialogClose() {
    if (clearPending) {
      return;
    }
    setClearError(null);
    setClearOpen(false);
  }

  // When the initial status fetch failed, the stored cookie state is unknown:
  // disable Save/Clear/field until a retry succeeds so Clear is not hidden and
  // Save is not mislabeled.
  const statusUnavailable =
    siteId !== null &&
    status === null &&
    (statusLoadFailed || !statusLoading);
  const controlsDisabled =
    disabled || siteId === null || statusUnavailable;
  const saveLabel = status?.cookie_header_present ? "Replace cookie" : "Save cookie";
  const inputDescription =
    siteId === null
      ? "Available after the site is saved; the field never shows a stored value."
      : statusUnavailable
        ? "Session status is unavailable; retry loading status before importing or clearing a cookie header."
        : "Paste the Cookie header value for this site's start host. The field starts empty and clears after saving.";

  function handleRetryStatus() {
    if (siteId === null) {
      return;
    }
    setStatusError(null);
    void loadStatus(siteId, { showLoading: true });
  }

  return (
    <Column fillWidth gap="12">
      <Column fillWidth gap="4">
        <Text textVariant="label-strong-s">Cookie header import</Text>
        <Text textVariant="body-default-xs" onBackground="neutral-weak">
          {COOKIE_IMPORT_HELP}
        </Text>
      </Column>

      {siteId === null ? (
        <Feedback
          tone="info"
          title="Save the site first"
          description={COOKIE_UNSAVED_COPY}
        />
      ) : null}

      <Column fillWidth gap="4">
        {statusLoading && siteId !== null ? (
          <Text textVariant="body-default-s" onBackground="neutral-weak">
            Loading session status…
          </Text>
        ) : null}
        {statusError ? (
          <Column gap="8" fillWidth>
            <Feedback
              tone="danger"
              title="Could not load session status"
              description={statusError}
            />
            {siteId !== null ? (
              <Row>
                <Button
                  type="button"
                  variant="secondary"
                  size="s"
                  label="Retry status"
                  aria-label="Retry status"
                  loading={statusLoading}
                  onClick={handleRetryStatus}
                />
              </Row>
            ) : null}
          </Column>
        ) : null}
        {status ? (
          <>
            <Text role="status" textVariant="body-default-s">
              {sessionStatusText(status)}
            </Text>
            <Text textVariant="body-default-xs" onBackground="neutral-weak">
              {profileStatusText(status.profile_exists)}
            </Text>
          </>
        ) : null}
      </Column>

      <Input
        id={siteId ? `site-cookie_header-${siteId}` : "site-cookie_header"}
        label="Cookie header"
        type="password"
        reveal={false}
        autoComplete="off"
        spellCheck={false}
        value={value}
        disabled={controlsDisabled || savePending || clearPending}
        onChange={(event) => {
          setValue(event.target.value);
          setError(null);
        }}
        error={Boolean(error)}
        errorMessage={error ?? undefined}
        description={inputDescription}
      />

      <Row gap="8" wrap vertical="center">
        <Button
          type="button"
          variant="secondary"
          label={saveLabel}
          aria-label={saveLabel}
          loading={savePending}
          disabled={controlsDisabled || savePending || clearPending}
          onClick={() => {
            void handleSave();
          }}
        />
        {status?.cookie_header_present ? (
          <Button
            type="button"
            variant="tertiary"
            tone="danger"
            label="Clear"
            aria-label="Clear"
            disabled={controlsDisabled || savePending || clearPending}
            onClick={() => {
              setClearError(null);
              setClearOpen(true);
            }}
          />
        ) : null}
      </Row>

      {clearOpen && siteId !== null ? (
        <Dialog
          open
          onClose={handleClearDialogClose}
          closeOnClickaway={!clearPending}
          showClose={!clearPending}
          title="Clear imported cookie"
          description="Clear the stored Cookie header for this site? The imported header is removed from Windows-protected secret storage; the site's dedicated browser profile is kept."
          footer={
            <Row gap="8" horizontal="end" fillWidth>
              <Button
                variant="secondary"
                label="Cancel"
                disabled={clearPending}
                onClick={handleClearDialogClose}
              />
              <Button
                variant="primary"
                tone="danger"
                label="Confirm clear"
                aria-label="Confirm clear"
                loading={clearPending}
                disabled={clearPending}
                onClick={() => {
                  void handleClearConfirm();
                }}
              />
            </Row>
          }
        >
          <Column gap="8" fillWidth>
            <Text textVariant="body-default-s">
              Runs started after clearing will no longer send this imported
              Cookie header.
            </Text>
            {clearError ? (
              <Feedback
                tone="danger"
                title="Could not clear cookie header"
                description={clearError}
              />
            ) : null}
          </Column>
        </Dialog>
      ) : null}
    </Column>
  );
}
