"use client";

import {
  Button,
  Column,
  Feedback,
  Heading,
  Row,
  Tag,
  Text,
} from "@once-ui-system/core";
import { useState } from "react";
import { isCmdError } from "@/lib/ipc/api";
import { useMultiCrawlerApi } from "@/lib/ipc/api-context";
import { routeToHash, type Route } from "@/lib/routing/hash-route";
import { describeError, useAppStore } from "@/lib/store/app-store";
import { isTerminalRunState } from "@/lib/store/event-reducer";
import {
  GlobalConcurrencyField,
  parseGlobalConcurrency,
  validateGlobalConcurrency,
} from "./GlobalConcurrencyField";

function defaultNavigate(route: Route) {
  if (typeof window !== "undefined") {
    const hash = routeToHash(route);
    if (window.location.hash !== hash) {
      window.location.hash = hash;
    }
  }
}

function escapeRegExp(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

function messageMentionsDomain(message: string, domain: string): boolean {
  const normalized = domain.trim().toLowerCase();
  if (!normalized) {
    return false;
  }
  const pattern = new RegExp(
    `(^|[^a-z0-9.-])${escapeRegExp(normalized)}($|[^a-z0-9.-])`,
    "i",
  );
  return pattern.test(message);
}

export interface BatchComposerProps {
  navigate?: (route: Route) => void;
}

export function BatchComposer({ navigate }: BatchComposerProps) {
  const api = useMultiCrawlerApi();
  const { state, dispatch } = useAppStore();
  const go = navigate ?? defaultNavigate;
  const [selectedIds, setSelectedIds] = useState<string[]>([]);
  const [concurrencyRaw, setConcurrencyRaw] = useState<string | null>(null);
  const [rowErrors, setRowErrors] = useState<Record<string, string>>({});
  const [formError, setFormError] = useState<string | null>(null);
  const [concurrencyBackendError, setConcurrencyBackendError] = useState<
    string | null
  >(null);
  const [submitting, setSubmitting] = useState(false);

  const concurrencyValue =
    concurrencyRaw ??
    String(state.settings ? state.settings.global_concurrency : 8);
  const concurrencyError = validateGlobalConcurrency(concurrencyValue);
  const concurrency = parseGlobalConcurrency(concurrencyValue);
  const selectedSites = selectedIds.flatMap((siteId) => {
    const site = state.sites.find((candidate) => candidate.site_id === siteId);
    return site ? [site] : [];
  });

  const domainCounts = new Map<string, number>();
  for (const site of selectedSites) {
    domainCounts.set(
      site.registrable_domain,
      (domainCounts.get(site.registrable_domain) ?? 0) + 1,
    );
  }
  const activeDomains = new Set(
    state.runs
      .filter((run) => !isTerminalRunState(run.state))
      .map((run) => run.registrable_domain),
  );
  const clientErrors: Record<string, string> = {};
  const clientMessages: string[] = [];
  for (const site of selectedSites) {
    const messages: string[] = [];
    if ((domainCounts.get(site.registrable_domain) ?? 0) > 1) {
      messages.push(
        `Duplicate registrable domain in batch: ${site.registrable_domain}`,
      );
    }
    if (activeDomains.has(site.registrable_domain)) {
      messages.push(
        `A non-terminal run is already active for ${site.registrable_domain}`,
      );
    }
    if (messages.length > 0) {
      clientErrors[site.site_id] = messages.join(" ");
      for (const message of messages) {
        if (!clientMessages.includes(message)) {
          clientMessages.push(message);
        }
      }
    }
  }
  const hasClientErrors = Object.keys(clientErrors).length > 0;
  const startDisabled =
    selectedSites.length === 0 ||
    hasClientErrors ||
    concurrencyError !== null ||
    concurrency === null ||
    submitting;

  function toggleSite(siteId: string) {
    setSelectedIds((current) =>
      current.includes(siteId)
        ? current.filter((id) => id !== siteId)
        : [...current, siteId],
    );
    setRowErrors({});
    setFormError(null);
    setConcurrencyBackendError(null);
  }

  function handleConcurrencyChange(value: string) {
    setConcurrencyRaw(value);
    setRowErrors({});
    setFormError(null);
    setConcurrencyBackendError(null);
  }

  async function handleStart() {
    if (startDisabled || concurrency === null) {
      return;
    }
    setSubmitting(true);
    setRowErrors({});
    setFormError(null);
    setConcurrencyBackendError(null);
    try {
      const result = await api.startBatch({
        site_ids: selectedSites.map((site) => site.site_id),
        global_concurrency: concurrency,
      });
      dispatch({
        type: "batch_started",
        batchId: result.batch_id,
        runs: result.runs,
        globalConcurrency: concurrency,
      });
      go({ view: "batch", batchId: result.batch_id });
    } catch (caught: unknown) {
      const message = describeError(caught);
      const field = isCmdError(caught) ? caught.field ?? null : null;
      if (field === "global_concurrency") {
        setConcurrencyBackendError(message);
      } else {
        const nextRowErrors: Record<string, string> = {};
        if (field && selectedSites.some((site) => site.site_id === field)) {
          nextRowErrors[field] = message;
        } else {
          for (const site of selectedSites) {
            if (messageMentionsDomain(message, site.registrable_domain)) {
              nextRowErrors[site.site_id] = message;
            }
          }
        }
        if (Object.keys(nextRowErrors).length > 0) {
          setRowErrors(nextRowErrors);
        } else {
          setFormError(message);
        }
      }
    } finally {
      setSubmitting(false);
    }
  }

  return (
    <Column
      fillWidth
      border
      radius="l"
      padding="16"
      gap="12"
      aria-label="Batch composer"
    >
      <Heading as="h2" textVariant="display-strong-xs">
        Batch composer
      </Heading>
      <Text textVariant="body-default-s" onBackground="neutral-weak">
        Select saved sites to launch together as independent runs under one
        app-wide concurrency cap.
      </Text>

      <Column
        fillWidth
        background="page"
        border
        radius="m"
        padding="12"
        gap="4"
      >
        <Text textVariant="label-default-s" onBackground="neutral-weak">
          Default output root
        </Text>
        <Text textVariant="body-default-s" style={{ overflowWrap: "anywhere" }}>
          {state.settings ? state.settings.output_root : "—"}
        </Text>
        <Text textVariant="body-default-xs" onBackground="neutral-weak">
          Read-only in this version. Each run keeps its own isolated output
          directory under this root.
        </Text>
      </Column>

      <Column gap="8" fillWidth>
        <Text textVariant="label-strong-s">Saved sites</Text>
        {state.loading && state.sites.length === 0 ? (
          <Text textVariant="body-default-s" onBackground="neutral-weak">
            Loading saved sites…
          </Text>
        ) : null}
        {!state.loading && state.sites.length === 0 ? (
          <Text textVariant="body-default-s" onBackground="neutral-weak">
            No saved sites yet. Save a site before launching a batch.
          </Text>
        ) : null}
        {state.sites.length > 0 ? (
          <Column
            fillWidth
            border
            radius="m"
            paddingX="12"
            paddingY="4"
          >
            {state.sites.map((site, index) => (
              <Column
                key={site.site_id}
                fillWidth
                gap="4"
                paddingY="8"
                borderTop={index > 0}
                role="group"
                aria-label={`Site ${site.name}`}
                data-site-id={site.site_id}
              >
                <label
                  style={{
                    display: "flex",
                    alignItems: "flex-start",
                    gap: "10px",
                    cursor: submitting ? "default" : "pointer",
                  }}
                >
                  <input
                    id={`mc-batch-site-${site.site_id}`}
                    type="checkbox"
                    aria-label={site.name}
                    checked={selectedIds.includes(site.site_id)}
                    disabled={submitting}
                    onChange={() => toggleSite(site.site_id)}
                  />
                  <Column gap="2" flex={1} minWidth={0}>
                    <Row gap="8" vertical="center" wrap>
                      <Text textVariant="body-strong-s">{site.name}</Text>
                      <Tag
                        size="s"
                        label={site.registrable_domain}
                        tone="brand"
                      />
                    </Row>
                    <Text
                      textVariant="body-default-xs"
                      onBackground="neutral-weak"
                      style={{ overflowWrap: "anywhere" }}
                    >
                      {site.root_url}
                    </Text>
                  </Column>
                </label>
                {rowErrors[site.site_id] ? (
                  <Text
                    role="alert"
                    textVariant="body-default-xs"
                    onBackground="danger-medium"
                  >
                    {rowErrors[site.site_id]}
                  </Text>
                ) : null}
              </Column>
            ))}
          </Column>
        ) : null}
      </Column>

      {clientMessages.length > 0 ? (
        <Column gap="8" fillWidth>
          {clientMessages.map((message) => (
            <Feedback
              key={message}
              tone="danger"
              title="Batch preflight error"
              description={message}
            />
          ))}
        </Column>
      ) : null}

      <Column
        fillWidth
        border
        radius="m"
        padding="12"
        gap="4"
        aria-label="Selected sites"
      >
        <Text textVariant="label-strong-s">Selected sites</Text>
        {selectedSites.length === 0 ? (
          <Text textVariant="body-default-s" onBackground="neutral-weak">
            No sites selected.
          </Text>
        ) : (
          selectedSites.map((site) => (
            <Text key={site.site_id} textVariant="body-default-s">
              {site.name} · {site.registrable_domain}
            </Text>
          ))
        )}
      </Column>

      <GlobalConcurrencyField
        value={concurrencyValue}
        onChange={handleConcurrencyChange}
        disabled={submitting}
        error={concurrencyBackendError}
      />

      {formError ? (
        <Feedback
          tone="danger"
          title="Could not start batch"
          description={formError}
        />
      ) : null}

      <Row gap="8" wrap vertical="center">
        <Button
          id="mc-batch-start"
          type="button"
          variant="primary"
          prefixIcon="play"
          label="Start batch"
          aria-label="Start batch"
          loading={submitting}
          disabled={startDisabled}
          onClick={() => {
            void handleStart();
          }}
        />
        {selectedSites.length === 0 ? (
          <Text textVariant="body-default-xs" onBackground="neutral-weak">
            Select at least one site to start a batch.
          </Text>
        ) : null}
      </Row>
      {hasClientErrors ? (
        <Text role="status" textVariant="body-default-xs" onBackground="danger-medium">
          Fix the preflight errors above before starting the batch.
        </Text>
      ) : null}
    </Column>
  );
}
