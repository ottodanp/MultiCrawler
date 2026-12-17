"use client";

import {
  Button,
  Column,
  Feedback,
  Row,
  Text,
  useToast,
} from "@once-ui-system/core";
import { useEffect, useRef, useState } from "react";
import { ViewShell } from "@/components/view-shell";
import {
  GLOBAL_CONCURRENCY_COPY,
  GlobalConcurrencyField,
  parseGlobalConcurrency,
  validateGlobalConcurrency,
} from "@/features/batches/GlobalConcurrencyField";
import { isCmdError } from "@/lib/ipc/api";
import { useMultiCrawlerApi } from "@/lib/ipc/api-context";
import type { AppSettings } from "@/lib/ipc/types";
import { describeError, useAppStore } from "@/lib/store/app-store";
import { OutputRootField } from "./OutputRootField";

export const SETTINGS_SAVED_COPY =
  "Settings saved. New runs and batches use the selected output root and global concurrency; existing run outputs are unchanged.";
export const PICKER_CANCELLED_COPY =
  "Folder selection cancelled. The output root is unchanged.";
export const PICKER_SELECTED_COPY =
  "Folder selected. Click Save to apply it to new outputs.";
export const SETTINGS_GLOBAL_CONCURRENCY_HELP = GLOBAL_CONCURRENCY_COPY;

interface SettingsFieldErrors {
  output_root?: string;
  global_concurrency?: string;
}

export function SettingsView() {
  const api = useMultiCrawlerApi();
  const { dispatch } = useAppStore();
  const { addToast } = useToast();
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [reloadToken, setReloadToken] = useState(0);
  const [current, setCurrent] = useState<AppSettings | null>(null);
  const [draftRoot, setDraftRoot] = useState("");
  const [concurrencyRaw, setConcurrencyRaw] = useState("");
  const [fieldErrors, setFieldErrors] = useState<SettingsFieldErrors>({});
  const [formError, setFormError] = useState<string | null>(null);
  const [saveMessage, setSaveMessage] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [picking, setPicking] = useState(false);
  const [pickerError, setPickerError] = useState<string | null>(null);
  const [pickerNote, setPickerNote] = useState<string | null>(null);
  const requestIdRef = useRef(0);
  const mountedRef = useRef(true);
  const saveInFlightRef = useRef(false);
  const pickInFlightRef = useRef(false);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      requestIdRef.current += 1;
    };
  }, []);

  useEffect(() => {
    let cancelled = false;
    const requestId = ++requestIdRef.current;
    (async () => {
      try {
        const settings = await api.getAppSettings();
        if (cancelled || requestId !== requestIdRef.current) {
          return;
        }
        setCurrent(settings);
        setDraftRoot(settings.output_root);
        setConcurrencyRaw(String(settings.global_concurrency));
        setFieldErrors({});
        setFormError(null);
        setSaveMessage(null);
        setPickerError(null);
        setPickerNote(null);
        dispatch({ type: "settings_loaded", settings });
        setLoading(false);
      } catch (caught: unknown) {
        if (cancelled || requestId !== requestIdRef.current) {
          return;
        }
        setLoadError(describeError(caught));
        setLoading(false);
      }
    })();
    return () => {
      cancelled = true;
      requestIdRef.current += 1;
    };
  }, [api, dispatch, reloadToken]);

  function retryLoad() {
    setLoading(true);
    setLoadError(null);
    setReloadToken((value) => value + 1);
  }

  function clearFieldError(field: keyof SettingsFieldErrors) {
    setFieldErrors((currentErrors) => {
      if (!(field in currentErrors)) {
        return currentErrors;
      }
      const next = { ...currentErrors };
      delete next[field];
      return next;
    });
  }

  function handleConcurrencyChange(value: string) {
    setConcurrencyRaw(value);
    clearFieldError("global_concurrency");
    setFormError(null);
    setSaveMessage(null);
  }

  async function handlePickFolder() {
    if (
      pickInFlightRef.current ||
      saveInFlightRef.current ||
      picking ||
      saving ||
      loading ||
      current === null
    ) {
      return;
    }
    pickInFlightRef.current = true;
    setPicking(true);
    setPickerError(null);
    setPickerNote(null);
    setFormError(null);
    setSaveMessage(null);
    try {
      const choice = await api.pickOutputRoot();
      if (!mountedRef.current) {
        return;
      }
      if (choice.path === null) {
        // Cancelling leaves the saved root unchanged (reverting any unsaved
        // draft selection) and never calls save_app_settings.
        setDraftRoot(current.output_root);
        clearFieldError("output_root");
        setPickerNote(PICKER_CANCELLED_COPY);
        return;
      }
      setDraftRoot(choice.path);
      clearFieldError("output_root");
      setPickerNote(PICKER_SELECTED_COPY);
    } catch (caught: unknown) {
      if (mountedRef.current) {
        setPickerError(describeError(caught));
      }
    } finally {
      pickInFlightRef.current = false;
      if (mountedRef.current) {
        setPicking(false);
      }
    }
  }

  async function handleSave() {
    if (
      saveInFlightRef.current ||
      pickInFlightRef.current ||
      saving ||
      picking ||
      loading ||
      current === null
    ) {
      return;
    }
    const localError = validateGlobalConcurrency(concurrencyRaw);
    if (localError) {
      setFieldErrors((previous) => ({
        ...previous,
        global_concurrency: localError,
      }));
      setFormError(null);
      setSaveMessage(null);
      return;
    }
    const concurrency = parseGlobalConcurrency(concurrencyRaw);
    if (concurrency === null) {
      return;
    }
    const settingsToSave: AppSettings = {
      output_root: draftRoot,
      global_concurrency: concurrency,
    };
    saveInFlightRef.current = true;
    setSaving(true);
    setFieldErrors({});
    setFormError(null);
    setSaveMessage(null);
    try {
      const saved = await api.saveAppSettings(settingsToSave);
      if (!mountedRef.current) {
        return;
      }
      setCurrent(saved);
      setDraftRoot(saved.output_root);
      setConcurrencyRaw(String(saved.global_concurrency));
      setPickerNote(null);
      setPickerError(null);
      dispatch({ type: "settings_loaded", settings: saved });
      setSaveMessage(SETTINGS_SAVED_COPY);
      addToast({
        tone: "success",
        message: "Settings saved.",
        duration: 6000,
      });
    } catch (caught: unknown) {
      if (!mountedRef.current) {
        return;
      }
      const message = describeError(caught);
      if (isCmdError(caught) && caught.field === "output_root") {
        setFieldErrors({ output_root: message });
      } else if (isCmdError(caught) && caught.field === "global_concurrency") {
        setFieldErrors({ global_concurrency: message });
      } else {
        setFormError(message);
      }
    } finally {
      saveInFlightRef.current = false;
      if (mountedRef.current) {
        setSaving(false);
      }
    }
  }

  const busy = saving || picking;

  return (
    <ViewShell
      title="Settings"
      description="Default output root and app-wide request concurrency."
    >
      {loading ? (
        <Text
          role="status"
          textVariant="body-default-s"
          onBackground="neutral-weak"
        >
          Loading app settings…
        </Text>
      ) : null}

      {loadError ? (
        <Column gap="8" fillWidth>
          <Feedback
            tone="danger"
            title="Could not load app settings"
            description={loadError}
          />
          <Row>
            <Button
              type="button"
              variant="secondary"
              label="Retry"
              aria-label="Retry"
              onClick={retryLoad}
            />
          </Row>
        </Column>
      ) : null}

      {!loading && !loadError && current ? (
        <Column fillWidth gap="16">
          <Column
            fillWidth
            border
            radius="l"
            padding="16"
            gap="12"
            aria-label="Output root settings"
          >
            <OutputRootField
              value={draftRoot}
              savedValue={current.output_root}
              disabled={saving}
              pending={picking}
              error={fieldErrors.output_root ?? null}
              pickerError={pickerError}
              pickerNote={pickerNote}
              onChangeFolder={() => {
                void handlePickFolder();
              }}
            />
          </Column>

          <GlobalConcurrencyField
            id="settings-global-concurrency"
            value={concurrencyRaw}
            onChange={handleConcurrencyChange}
            disabled={saving}
            error={fieldErrors.global_concurrency ?? null}
          />

          {formError ? (
            <Feedback
              tone="danger"
              title="Could not save app settings"
              description={formError}
            />
          ) : null}
          {saveMessage ? (
            <Text
              role="status"
              textVariant="body-default-s"
              onBackground="success-medium"
            >
              {saveMessage}
            </Text>
          ) : null}

          <Row gap="8" wrap vertical="center">
            <Button
              id="mc-settings-save"
              type="button"
              variant="primary"
              label="Save"
              aria-label="Save"
              loading={saving}
              disabled={busy}
              onClick={() => {
                void handleSave();
              }}
            />
            {current ? (
              <Text textVariant="body-default-xs" onBackground="neutral-weak">
                Saved global concurrency: {current.global_concurrency}. Saving
                changes apply to new acquisitions; lowering takes effect as
                in-flight requests finish.
              </Text>
            ) : null}
          </Row>
        </Column>
      ) : null}
    </ViewShell>
  );
}
