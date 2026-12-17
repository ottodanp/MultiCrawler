"use client";

import { Button, Column, Feedback, Input, Row, Text, Textarea } from "@once-ui-system/core";
import { useEffect, useMemo, useRef, useState } from "react";
import { ViewShell } from "@/components/view-shell";
import { RunLauncher } from "@/features/runs/RunLauncher";
import { useMultiCrawlerApi } from "@/lib/ipc/api-context";
import type { SiteSummary, StartRunResult } from "@/lib/ipc/types";
import {
  mapCmdErrorToSiteErrors,
  validateSiteForm,
  type SiteFieldKey,
  type SiteFormErrors,
  type SiteFormValues,
} from "@/lib/ipc/validation";
import { routeToHash, type Route } from "@/lib/routing/hash-route";
import { describeError, useAppStore } from "@/lib/store/app-store";
import {
  CRAWL_FIELD_HELP,
  scopeSentence,
  siteFormValuesFromSite,
  siteInputFromForm,
} from "./crawl-fields";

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

  function updateField(field: SiteFieldKey, value: string) {
    setValues((current) => ({ ...current, [field]: value }));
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
      {baseSite ? (
        <Column fillWidth background="page" border radius="m" padding="12" gap="4">
          <Text textVariant="label-strong-s">Crawl scope</Text>
          <Text textVariant="body-default-s" onBackground="brand-medium">
            {baseSite.registrable_domain}
          </Text>
          <Text textVariant="body-default-s">{scopeSentence()}</Text>
        </Column>
      ) : null}

      <Column fillWidth gap="16">
        <Input
          id="site-name"
          label="Site name"
          value={values.name}
          onChange={(event) => updateField("name", event.target.value)}
          error={Boolean(errors.name)}
          errorMessage={errors.name}
        />

        <Input
          id="site-root_url"
          label="Root URL"
          placeholder="https://site.example.test/"
          value={values.root_url}
          onChange={(event) => updateField("root_url", event.target.value)}
          error={Boolean(errors.root_url)}
          errorMessage={errors.root_url}
          description={CRAWL_FIELD_HELP.root_url}
        />

        <Row gap="16" wrap fillWidth>
          <Column flex={1} minWidth="12rem">
            <Input
              id="site-per_site_concurrency"
              label="Per-site concurrency"
              inputMode="numeric"
              value={values.per_site_concurrency}
              onChange={(event) =>
                updateField("per_site_concurrency", event.target.value)
              }
              error={Boolean(errors.per_site_concurrency)}
              errorMessage={errors.per_site_concurrency}
              description={CRAWL_FIELD_HELP.per_site_concurrency}
            />
          </Column>
          <Column flex={1} minWidth="12rem">
            <Input
              id="site-request_delay_ms"
              label="Request delay (ms)"
              inputMode="numeric"
              value={values.request_delay_ms}
              onChange={(event) =>
                updateField("request_delay_ms", event.target.value)
              }
              error={Boolean(errors.request_delay_ms)}
              errorMessage={errors.request_delay_ms}
              description={CRAWL_FIELD_HELP.request_delay_ms}
            />
          </Column>
        </Row>

        <Row gap="16" wrap fillWidth>
          <Column flex={1} minWidth="12rem" gap="4">
            <Input
              id="site-max_depth"
              label="Maximum depth"
              inputMode="numeric"
              value={values.max_depth}
              onChange={(event) => updateField("max_depth", event.target.value)}
              error={Boolean(errors.max_depth)}
              errorMessage={errors.max_depth}
              description={CRAWL_FIELD_HELP.max_depth}
            />
            {values.max_depth.trim() === "0" ? (
              <Text textVariant="body-default-xs" onBackground="warning-medium">
                0 means unlimited depth.
              </Text>
            ) : null}
          </Column>
          <Column flex={1} minWidth="12rem" gap="4">
            <Input
              id="site-max_pages"
              label="Maximum pages"
              inputMode="numeric"
              value={values.max_pages}
              onChange={(event) => updateField("max_pages", event.target.value)}
              error={Boolean(errors.max_pages)}
              errorMessage={errors.max_pages}
              description={CRAWL_FIELD_HELP.max_pages}
            />
            {values.max_pages.trim() === "0" ? (
              <Text textVariant="body-default-xs" onBackground="warning-medium">
                0 means unlimited pages.
              </Text>
            ) : null}
          </Column>
        </Row>

        <Textarea
          id="site-url_include_patterns"
          label="URL include patterns"
          value={values.url_include_patterns}
          onChange={(event) =>
            updateField("url_include_patterns", event.target.value)
          }
          error={Boolean(errors.url_include_patterns)}
          errorMessage={errors.url_include_patterns}
          description={CRAWL_FIELD_HELP.url_include_patterns}
          lines={{ min: 2, max: 6 }}
        />

        <Textarea
          id="site-url_exclude_patterns"
          label="URL exclude patterns"
          value={values.url_exclude_patterns}
          onChange={(event) =>
            updateField("url_exclude_patterns", event.target.value)
          }
          error={Boolean(errors.url_exclude_patterns)}
          errorMessage={errors.url_exclude_patterns}
          description={CRAWL_FIELD_HELP.url_exclude_patterns}
          lines={{ min: 2, max: 6 }}
        />
      </Column>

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
          type="button"
          variant="tertiary"
          label="Back to sites"
          onClick={() => go({ view: "sites" })}
        />
      </Row>
    </ViewShell>
  );
}
