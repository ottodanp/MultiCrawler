"use client";

import { Button, Column, Feedback, Input, Row, Text } from "@once-ui-system/core";
import { useEffect, useMemo, useRef, useState } from "react";
import { ViewShell } from "@/components/view-shell";
import { RunLauncher } from "@/features/runs/RunLauncher";
import { CrawlSettingsSection } from "./CrawlSettingsSection";
import { OutputSettingsSection } from "./OutputSettingsSection";
import { PatternSetSelector } from "./PatternSetSelector";
import { RenderingSettingsSection } from "./RenderingSettingsSection";
import { SessionSettingsSection } from "@/features/sessions/SessionSettingsSection";
import { useMultiCrawlerApi } from "@/lib/ipc/api-context";
import type { JsMode, SiteSummary, StartRunResult } from "@/lib/ipc/types";
import {
  mapCmdErrorToSiteErrors,
  validateSiteForm,
  type SiteFieldKey,
  type SiteFormErrors,
  type SiteFormValues,
  type SiteStringFieldKey,
} from "@/lib/ipc/validation";
import { routeToHash, type Route } from "@/lib/routing/hash-route";
import { describeError, useAppStore } from "@/lib/store/app-store";
import { siteFormValuesFromSite, siteInputFromForm } from "./crawl-fields";

function defaultNavigate(route: Route) {
  if (typeof window !== "undefined") {
    const hash = routeToHash(route);
    if (window.location.hash !== hash) {
      window.location.hash = hash;
    }
  }
}

export interface SiteEditorProps {
  siteId?: string | null;
  navigate?: (route: Route) => void;
}

export function SiteEditor({ siteId = null, navigate }: SiteEditorProps) {
  const api = useMultiCrawlerApi();
  const { state, dispatch } = useAppStore();
  const go = navigate ?? defaultNavigate;

  const initialSite = siteId
    ? state.sites.find((site) => site.site_id === siteId) ?? null
    : null;
  const [baseSite, setBaseSite] = useState<SiteSummary | null>(initialSite);
  const [values, setValues] = useState<SiteFormValues>(() =>
    siteFormValuesFromSite(initialSite),
  );
  const [initialValues, setInitialValues] = useState<SiteFormValues>(() =>
    siteFormValuesFromSite(initialSite),
  );
  const [errors, setErrors] = useState<SiteFormErrors>({});
  const [formError, setFormError] = useState<{
    title: string;
    message: string;
  } | null>(null);
  const [saveMessage, setSaveMessage] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const syncedSiteIdRef = useRef<string | null>(initialSite?.site_id ?? null);
  const previousPropSiteIdRef = useRef<string | null>(siteId);

  useEffect(() => {
    if (siteId === null) {
      if (previousPropSiteIdRef.current !== null) {
        previousPropSiteIdRef.current = null;
        syncedSiteIdRef.current = null;
        const fresh = siteFormValuesFromSite(null);
        setBaseSite(null);
        setValues(fresh);
        setInitialValues(fresh);
        setErrors({});
        setFormError(null);
        setSaveMessage(null);
      }
      return;
    }
    previousPropSiteIdRef.current = siteId;
    const found = state.sites.find((site) => site.site_id === siteId) ?? null;
    if (!found || syncedSiteIdRef.current === siteId) {
      return;
    }
    syncedSiteIdRef.current = siteId;
    const next = siteFormValuesFromSite(found);
    setBaseSite(found);
    setValues(next);
    setInitialValues(next);
    setErrors({});
    setFormError(null);
    setSaveMessage(null);
  }, [siteId, state.sites]);

  const dirty = useMemo(
    () => JSON.stringify(values) !== JSON.stringify(initialValues),
    [values, initialValues],
  );

  function clearFieldError(field: SiteFieldKey) {
    setErrors((current) => {
      if (!(field in current)) {
        return current;
      }
      const next = { ...current };
      delete next[field];
      return next;
    });
    setFormError(null);
    setSaveMessage(null);
  }

  function updateValue<K extends SiteFieldKey>(
    field: K,
    value: SiteFormValues[K],
  ) {
    setValues((current) => ({ ...current, [field]: value }));
    clearFieldError(field);
  }

  function updateField(field: SiteStringFieldKey, value: string) {
    updateValue(field, value);
  }

  function updateRobots(checked: boolean) {
    updateValue("respect_robots_txt", checked);
  }

  function updateJsMode(mode: JsMode) {
    updateValue("js_mode", mode);
  }

  function updateOutputToggle(
    field: "save_raw_responses" | "mirror_site",
    checked: boolean,
  ) {
    updateValue(field, checked);
  }

  function updateBrowserFallback(checked: boolean) {
    updateValue("browser_fallback_enabled", checked);
  }

  function updatePatternSetIds(ids: string[]) {
    updateValue("pattern_set_ids", ids);
  }

  function validateForSubmit(): boolean {
    const result = validateSiteForm(values);
    if (!result.ok) {
      setErrors(result.errors);
      setFormError(null);
      setSaveMessage(null);
      return false;
    }
    setErrors({});
    return true;
  }

  function applyError(error: unknown, context: "save" | "start") {
    const mapped = mapCmdErrorToSiteErrors(error);
    const hasFieldErrors = Object.keys(mapped.fieldErrors).length > 0;
    if (context === "save" && hasFieldErrors) {
      setErrors(mapped.fieldErrors);
      setFormError(null);
    } else {
      setErrors(context === "save" ? mapped.fieldErrors : {});
      setFormError({
        title: context === "save" ? "Could not save site" : "Could not start run",
        message:
          mapped.formError ??
          Object.values(mapped.fieldErrors)[0] ??
          describeError(error),
      });
    }
    setSaveMessage(null);
  }

  function handleSaved(saved: SiteSummary) {
    dispatch({ type: "site_saved", site: saved });
    syncedSiteIdRef.current = saved.site_id;
    const next = siteFormValuesFromSite(saved);
    setBaseSite(saved);
    setValues(next);
    setInitialValues(next);
    setErrors({});
    setFormError(null);
  }

  async function handleSave() {
    if (saving) {
      return;
    }
    if (!validateForSubmit()) {
      return;
    }
    setSaving(true);
    setFormError(null);
    setSaveMessage(null);
    try {
      const saved = await api.saveSite(siteInputFromForm(values, baseSite));
      handleSaved(saved);
      setSaveMessage("Site saved.");
      if (!siteId) {
        go({ view: "site", siteId: saved.site_id });
      }
    } catch (error: unknown) {
      applyError(error, "save");
    } finally {
      setSaving(false);
    }
  }

  function handleStarted(result: StartRunResult) {
    dispatch({ type: "run_snapshot_loaded", run: result.run });
    go({ view: "run", runId: result.run.run_id, tab: "overview" });
  }

  if (siteId && !baseSite) {
    return (
      <ViewShell title="Site" description="Saved site configuration.">
        {state.loading ? (
          <Text textVariant="body-default-s" onBackground="neutral-weak">
            Loading site…
          </Text>
        ) : (
          <Column gap="12" fillWidth>
            {state.error ? (
              <Feedback
                tone="danger"
                title="Could not load site"
                description={state.error}
              />
            ) : (
              <Feedback
                tone="danger"
                title="Site not found"
                description="The saved site could not be found."
              />
            )}
            <Row>
              <Button
                id="mc-site-back"
                variant="secondary"
                label="Back to sites"
                onClick={() => go({ view: "sites" })}
              />
            </Row>
          </Column>
        )}
      </ViewShell>
    );
  }

  return (
    <ViewShell
      title={siteId ? "Edit site" : "New site"}
      description="Configure the site URL and crawl limits for future runs."
    >
      <Input
        id="site-name"
        label="Site name"
        value={values.name}
        disabled={saving}
        onChange={(event) => updateField("name", event.target.value)}
        error={Boolean(errors.name)}
        errorMessage={errors.name}
      />

      <CrawlSettingsSection
        values={values}
        errors={errors}
        savedSite={baseSite}
        disabled={saving}
        onFieldChange={updateField}
        onRobotsChange={updateRobots}
      />

      <RenderingSettingsSection
        value={values.js_mode}
        error={errors.js_mode}
        disabled={saving}
        onChange={updateJsMode}
      />

      <OutputSettingsSection
        values={values}
        errors={errors}
        disabled={saving}
        onToggle={updateOutputToggle}
      />

      <SessionSettingsSection
        values={values}
        errors={errors}
        savedSite={baseSite}
        disabled={saving}
        onBrowserFallbackChange={updateBrowserFallback}
      />

      <PatternSetSelector
        selectedIds={values.pattern_set_ids}
        error={errors.pattern_set_ids}
        disabled={saving}
        onChange={updatePatternSetIds}
      />

      {formError ? (
        <Feedback
          tone="danger"
          title={formError.title}
          description={formError.message}
        />
      ) : null}
      {saveMessage ? (
        <Text role="status" textVariant="body-default-s" onBackground="success-medium">
          {saveMessage}
        </Text>
      ) : null}

      <Row gap="8" wrap vertical="center">
        <Button
          id="mc-site-save"
          type="button"
          variant="secondary"
          label="Save"
          aria-label="Save"
          loading={saving}
          disabled={saving}
          onClick={() => {
            void handleSave();
          }}
        />
        <RunLauncher
          id="mc-site-start-run"
          siteId={baseSite?.site_id ?? null}
          dirty={dirty}
          validate={validateForSubmit}
          buildInput={() => siteInputFromForm(values, baseSite)}
          onSaved={handleSaved}
          onSaveError={(error) => applyError(error, "save")}
          onStartError={(error) => applyError(error, "start")}
          onStarted={handleStarted}
          disabled={saving}
        />
        <Button
          id="mc-site-back"
          type="button"
          variant="tertiary"
          label="Back to sites"
          onClick={() => go({ view: "sites" })}
        />
      </Row>
    </ViewShell>
  );
}
