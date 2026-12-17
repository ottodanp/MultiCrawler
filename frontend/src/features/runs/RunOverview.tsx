"use client";

import {
  Button,
  Column,
  Feedback,
  Heading,
  Row,
  Tag,
  Text,
  useToast,
} from "@once-ui-system/core";
import { useEffect, useState } from "react";
import { ViewShell } from "@/components/view-shell";
import { LogPanel } from "@/features/logs/LogPanel";
import { useMultiCrawlerApi } from "@/lib/ipc/api-context";
import type {
  OpenRunFolderSubpath,
  RunConfigSnapshot,
  RunState,
  RunSummary,
} from "@/lib/ipc/types";
import { routeToHash, type Route } from "@/lib/routing/hash-route";
import { describeError, useAppStore } from "@/lib/store/app-store";

const RUN_STATE_META: Record<
  RunState,
  {
    label: string;
    tone: "neutral" | "info" | "warning" | "success" | "danger";
  }
> = {
  queued: { label: "Queued", tone: "neutral" },
  running: { label: "Running", tone: "info" },
  awaiting_verification: { label: "Awaiting verification", tone: "warning" },
  paused: { label: "Paused", tone: "warning" },
  interrupted: { label: "Interrupted", tone: "warning" },
  cancelled: { label: "Cancelled", tone: "neutral" },
  completed: { label: "Completed", tone: "success" },
  completed_with_errors: { label: "Completed with errors", tone: "warning" },
  failed: { label: "Failed", tone: "danger" },
};

function pauseReasonLabel(run: RunSummary): string | null {
  if (run.state !== "paused" || !run.pause_reason) {
    return null;
  }
  switch (run.pause_reason) {
    case "user":
      return "Paused by you";
    case "app_close":
      return "Paused when app closed";
    case "storage_error":
      return "Paused: storage error";
  }
}

function defaultNavigate(route: Route) {
  if (typeof window !== "undefined") {
    const hash = routeToHash(route);
    if (window.location.hash !== hash) {
      window.location.hash = hash;
    }
  }
}

function CounterTile({
  label,
  value,
}: {
  label: string;
  value: string | number;
}) {
  return (
    <Column
      flex={1}
      minWidth="8rem"
      background="page"
      border
      radius="m"
      padding="12"
      gap="4"
    >
      <Text textVariant="label-default-s" onBackground="neutral-weak">
        {label}
      </Text>
      <Text textVariant="display-strong-xs">{value}</Text>
    </Column>
  );
}

function SnapshotSummary({
  config,
  error,
}: {
  config: RunConfigSnapshot | null;
  error: string | null;
}) {
  if (error) {
    return (
      <Feedback
        tone="warning"
        title="Could not load configuration snapshot"
        description={error}
      />
    );
  }
  if (!config) {
    return (
      <Column fillWidth border radius="l" padding="16" gap="8">
        <Text textVariant="label-strong-s">Configuration snapshot</Text>
        <Text textVariant="body-default-s" onBackground="neutral-weak">
          Loading configuration snapshot…
        </Text>
      </Column>
    );
  }

  const rows: Array<[string, string]> = [
    ["Root URL", config.root_url],
    ["Registrable domain", config.registrable_domain],
    ["Scope", config.scope],
    ["Per-site concurrency", String(config.per_site_concurrency)],
    ["Request delay (ms)", String(config.request_delay_ms)],
    [
      "Maximum depth",
      config.max_depth === 0 ? "0 (unlimited)" : String(config.max_depth),
    ],
    [
      "Maximum pages",
      config.max_pages === 0 ? "0 (unlimited)" : String(config.max_pages),
    ],
    [
      "URL include patterns",
      config.url_include_patterns.length > 0
        ? config.url_include_patterns.join(", ")
        : "None",
    ],
    [
      "URL exclude patterns",
      config.url_exclude_patterns.length > 0
        ? config.url_exclude_patterns.join(", ")
        : "None",
    ],
    [
      "robots.txt",
      config.respect_robots_txt
        ? "Honor robots.txt"
        : "Off (no robots.txt requests)",
    ],
    ["JS mode", config.js_mode],
    ["Save raw responses", config.save_raw_responses ? "Yes" : "No"],
    ["Mirror site", config.mirror_site ? "Yes" : "No"],
    [
      "Browser fallback",
      config.browser_fallback_enabled ? "Enabled" : "Disabled",
    ],
    [
      "Pattern sets",
      config.pattern_sets.length > 0
        ? config.pattern_sets.map((set) => set.name).join(", ")
        : "None",
    ],
    ["PSL snapshot", config.psl_snapshot_date],
    ["Snapshot hash", config.snapshot_hash],
  ];

  return (
    <Column fillWidth border radius="l" padding="16" gap="12">
      <Text textVariant="label-strong-s">Configuration snapshot</Text>
      <Column gap="8" fillWidth>
        {rows.map(([label, value]) => (
          <Row key={label} gap="12" wrap fillWidth>
            <Text
              textVariant="body-default-s"
              onBackground="neutral-weak"
              style={{ minWidth: "11rem" }}
            >
              {label}
            </Text>
            <Text
              textVariant="body-default-s"
              style={{ overflowWrap: "anywhere" }}
            >
              {value}
            </Text>
          </Row>
        ))}
      </Column>
    </Column>
  );
}

export interface RunOverviewProps {
  runId: string;
  navigate?: (route: Route) => void;
}

export function RunOverview({ runId, navigate }: RunOverviewProps) {
  const api = useMultiCrawlerApi();
  const { state, dispatch, resubscribeEvents } = useAppStore();
  const { addToast } = useToast();
  const go = navigate ?? defaultNavigate;

  const [loading, setLoading] = useState(true);
  const [reloadToken, setReloadToken] = useState(0);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [configError, setConfigError] = useState<string | null>(null);
  const [logError, setLogError] = useState<string | null>(null);
  const [loadingOlder, setLoadingOlder] = useState(false);
  const [folderPending, setFolderPending] = useState<
    OpenRunFolderSubpath | "root" | null
  >(null);

  useEffect(() => {
    let cancelled = false;
    resubscribeEvents();

    async function load() {
      const [runResult, configResult, logResult] = await Promise.allSettled([
        api.getRun(runId),
        api.getRunConfig(runId),
        api.listRunLogs(runId),
      ]);
      if (cancelled) {
        return;
      }
      if (runResult.status === "fulfilled") {
        dispatch({ type: "run_snapshot_loaded", run: runResult.value });
      } else {
        setLoadError(describeError(runResult.reason));
      }
      if (configResult.status === "fulfilled") {
        dispatch({
          type: "run_config_loaded",
          runId,
          config: configResult.value,
        });
      } else {
        setConfigError(describeError(configResult.reason));
      }
      if (logResult.status === "fulfilled") {
        dispatch({
          type: "run_log_page_loaded",
          runId,
          items: logResult.value.items,
          nextCursor: logResult.value.next_cursor,
        });
      } else {
        setLogError(describeError(logResult.reason));
      }
      setLoading(false);
    }

    void load();
    return () => {
      cancelled = true;
    };
  }, [api, dispatch, resubscribeEvents, runId, reloadToken]);

  const run = state.runs.find((candidate) => candidate.run_id === runId) ?? null;
  const config = state.runConfigs[runId] ?? null;
  const logs = state.runLogs[runId] ?? [];
  const nextLogCursor = state.runLogCursors[runId] ?? null;
  const hasOlderLogs = nextLogCursor !== null;

  function retry() {
    setLoading(true);
    setLoadError(null);
    setConfigError(null);
    setLogError(null);
    setReloadToken((current) => current + 1);
  }

  async function loadOlderLogs() {
    if (!nextLogCursor || loadingOlder) {
      return;
    }
    setLoadingOlder(true);
    setLogError(null);
    try {
      const page = await api.listRunLogs(runId, { cursor: nextLogCursor });
      dispatch({
        type: "run_log_page_loaded",
        runId,
        items: page.items,
        nextCursor: page.next_cursor,
      });
    } catch (error: unknown) {
      setLogError(describeError(error));
    } finally {
      setLoadingOlder(false);
    }
  }

  async function openFolder(subpath?: OpenRunFolderSubpath) {
    if (folderPending !== null) {
      return;
    }
    setFolderPending(subpath ?? "root");
    try {
      if (subpath === undefined) {
        await api.openRunFolder(runId);
      } else {
        await api.openRunFolder(runId, subpath);
      }
    } catch (error: unknown) {
      addToast({
        tone: "danger",
        message: `Could not open folder: ${describeError(error)}`,
        duration: 10000,
      });
    } finally {
      setFolderPending(null);
    }
  }

  if (!run) {
    return (
      <ViewShell
        title="Run details"
        description="Live progress, configuration snapshot, and run log."
      >
        {loading ? (
          <Text textVariant="body-default-s" onBackground="neutral-weak">
            Loading run…
          </Text>
        ) : null}
        {loadError ? (
          <Column gap="12" fillWidth>
            <Feedback
              tone="danger"
              title="Could not load run"
              description={loadError}
            />
            <Row gap="8" wrap>
              <Button variant="secondary" label="Retry" onClick={retry} />
              <Button
                variant="tertiary"
                label="Back to sites"
                onClick={() => go({ view: "sites" })}
              />
            </Row>
          </Column>
        ) : null}
      </ViewShell>
    );
  }

  const stateMeta = RUN_STATE_META[run.state];
  const pauseLabel = pauseReasonLabel(run);
  const progress = run.progress;

  return (
    <ViewShell
      title="Run details"
      description="Live progress, configuration snapshot, and run log."
    >
      <Column gap="16" fillWidth>
        <Column gap="4" fillWidth>
          <Row gap="8" vertical="center" wrap>
            <Heading as="h2" textVariant="display-strong-xs">
              {run.site_name}
            </Heading>
            <Tag dot label={stateMeta.label} tone={stateMeta.tone} />
            <Tag size="s" label={run.registrable_domain} tone="brand" />
          </Row>
          <Text textVariant="body-default-s" onBackground="neutral-weak">
            {run.root_url}
          </Text>
          <Text textVariant="label-default-xs" onBackground="neutral-weak">
            Run ID: {run.run_id}
          </Text>
        </Column>

        {loadError ? (
          <Feedback tone="danger" title="Could not refresh run" description={loadError} />
        ) : null}
        {pauseLabel ? (
          <Feedback
            tone={run.pause_reason === "storage_error" ? "danger" : "warning"}
            title={pauseLabel}
            description={
              run.pause_reason === "storage_error"
                ? `${run.error_summary ? `${run.error_summary}. ` : ""}Fix the storage path before resuming.`
                : run.error_summary ?? undefined
            }
          />
        ) : run.error_summary ? (
          <Feedback
            tone={run.state === "failed" ? "danger" : "warning"}
            title="Run error"
            description={run.error_summary}
          />
        ) : null}

        <Row gap="12" wrap fillWidth>
          <CounterTile label="Queued" value={progress.queued} />
          <CounterTile label="In flight" value={progress.in_flight} />
          <CounterTile label="Done" value={progress.done} />
          <CounterTile label="Failed" value={progress.failed} />
          <CounterTile label="Skipped" value={progress.skipped} />
          <CounterTile label="Excluded" value={progress.excluded} />
          <CounterTile label="Active hosts" value={progress.active_hosts} />
          <CounterTile
            label="Pages/sec"
            value={
              progress.pages_per_second === null
                ? "—"
                : progress.pages_per_second.toFixed(1)
            }
          />
        </Row>

        <Column fillWidth border radius="l" padding="16" gap="12">
          <Text textVariant="label-strong-s">Output folder</Text>
          <Text textVariant="body-default-s" style={{ overflowWrap: "anywhere" }}>
            {run.output_dir}
          </Text>
          <Row gap="8" wrap>
            <Button
              variant="secondary"
              prefixIcon="folder"
              label="Open folder"
              aria-label="Open folder"
              loading={folderPending === "root"}
              disabled={folderPending !== null}
              onClick={() => {
                void openFolder();
              }}
            />
            <Button
              variant="secondary"
              prefixIcon="terminal"
              label="Open logs"
              aria-label="Open logs"
              loading={folderPending === "logs"}
              disabled={folderPending !== null}
              onClick={() => {
                void openFolder("logs");
              }}
            />
          </Row>
        </Column>

        <SnapshotSummary config={config} error={configError} />

        <Column fillWidth gap="8">
          <Heading as="h2" textVariant="display-strong-xs">
            Log
          </Heading>
          <LogPanel
            entries={logs}
            onLoadOlder={() => {
              void loadOlderLogs();
            }}
            hasOlder={hasOlderLogs}
            loadingOlder={loadingOlder}
            error={logError}
          />
        </Column>
      </Column>
    </ViewShell>
  );
}
