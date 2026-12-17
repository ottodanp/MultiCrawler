"use client";

import {
  Button,
  Column,
  Feedback,
  Heading,
  Row,
  TabPanel,
  Tabs,
  Tag,
  Text,
} from "@once-ui-system/core";
import { useEffect, useMemo, useState } from "react";
import { ViewShell } from "@/components/view-shell";
import { LogPanel } from "@/features/logs/LogPanel";
import { useMultiCrawlerApi } from "@/lib/ipc/api-context";
import {
  RUN_TABS,
  routeToHash,
  type Route,
  type RunTab,
} from "@/lib/routing/hash-route";
import {
  describeError,
  nextRunSnapshotRequestId,
  useAppStore,
} from "@/lib/store/app-store";
import { combineLogEntries, isTerminalRunState } from "@/lib/store/event-reducer";
import { ChartTab } from "./ChartTab";
import { FilesTab } from "./FilesTab";
import { FindingsTab } from "./FindingsTab";
import { LinksTab } from "./LinksTab";
import { RunControls } from "./RunControls";
import { RunOverview } from "./RunOverview";
import { RunTabs } from "./RunTabs";
import { RUN_STATE_META } from "./run-state";
import { SubdomainsTab } from "./SubdomainsTab";
import { VerificationBanner } from "./VerificationBanner";

function defaultNavigate(route: Route) {
  if (typeof window !== "undefined") {
    const hash = routeToHash(route);
    if (window.location.hash !== hash) {
      window.location.hash = hash;
    }
  }
}

function RunLogTab({ runId }: { runId: string }) {
  const api = useMultiCrawlerApi();
  const { state, dispatch } = useAppStore();
  const loaded = state.runLogsLoaded[runId] === true;
  const [loading, setLoading] = useState(!loaded);
  const [error, setError] = useState<string | null>(null);
  const [loadingOlder, setLoadingOlder] = useState(false);
  const [reloadToken, setReloadToken] = useState(0);
  const fetchedLogs = state.runFetchedLogs[runId];
  const liveLogs = state.runLogs[runId];
  const logs = useMemo(
    () => combineLogEntries(fetchedLogs ?? [], liveLogs ?? []),
    [fetchedLogs, liveLogs],
  );
  const nextCursor = state.runLogCursors[runId] ?? null;

  useEffect(() => {
    // The newest page was already loaded into the store; only a retry
    // (reloadToken > 0) forces a fresh newest-page request.
    if (loaded && reloadToken === 0) {
      return;
    }
    let cancelled = false;
    (async () => {
      try {
        const page = await api.listRunLogs(runId);
        if (cancelled) {
          return;
        }
        dispatch({
          type: "run_log_page_loaded",
          runId,
          items: page.items,
          nextCursor: page.next_cursor,
        });
        setError(null);
        setLoading(false);
      } catch (caught: unknown) {
        if (cancelled) {
          return;
        }
        setError(describeError(caught));
        setLoading(false);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [api, dispatch, loaded, reloadToken, runId]);

  function retryLog() {
    setError(null);
    setLoading(true);
    setReloadToken((current) => current + 1);
  }

  async function loadOlder() {
    if (!nextCursor || loadingOlder) {
      return;
    }
    setLoadingOlder(true);
    setError(null);
    try {
      const page = await api.listRunLogs(runId, { cursor: nextCursor });
      dispatch({
        type: "run_log_page_loaded",
        runId,
        items: page.items,
        nextCursor: page.next_cursor,
        older: true,
      });
    } catch (caught: unknown) {
      setError(describeError(caught));
    } finally {
      setLoadingOlder(false);
    }
  }

  return (
    <Column fillWidth gap="8">
      {loading ? (
        <Text textVariant="body-default-s" onBackground="neutral-weak">
          Loading log…
        </Text>
      ) : (
        <LogPanel
          entries={logs}
          onLoadOlder={() => {
            void loadOlder();
          }}
          hasOlder={nextCursor !== null}
          loadingOlder={loadingOlder}
          error={error}
          onRetry={retryLog}
        />
      )}
    </Column>
  );
}

export interface RunDetailProps {
  runId: string;
  tab: RunTab;
  navigate?: (route: Route) => void;
}

export function RunDetail({ runId, tab, navigate }: RunDetailProps) {
  const api = useMultiCrawlerApi();
  const { state, dispatch, resubscribeEvents } = useAppStore();
  const go = navigate ?? defaultNavigate;
  const [loadError, setLoadError] = useState<string | null>(null);
  const [reloadToken, setReloadToken] = useState(0);

  const activeTab: RunTab = (RUN_TABS as readonly string[]).includes(tab)
    ? tab
    : "overview";

  useEffect(() => {
    let cancelled = false;
    let activeSnapshotRequestId: number | null = null;
    (async () => {
      try {
        // Resubscribe (and refresh authoritative run summaries) before the
        // run snapshot so pending_verification from get_run is not overwritten
        // by an older list_runs response.
        await resubscribeEvents();
        if (cancelled) {
          return;
        }
        const requestId = nextRunSnapshotRequestId();
        activeSnapshotRequestId = requestId;
        dispatch({ type: "run_snapshot_query_started", requestId, runId });
        const run = await api.getRun(runId);
        if (cancelled) {
          return;
        }
        activeSnapshotRequestId = null;
        dispatch({ type: "run_snapshot_loaded", run, requestId });
        setLoadError(null);
      } catch (caught: unknown) {
        if (activeSnapshotRequestId !== null) {
          dispatch({
            type: "run_snapshot_query_failed",
            requestId: activeSnapshotRequestId,
          });
          activeSnapshotRequestId = null;
        }
        if (cancelled) {
          return;
        }
        setLoadError(describeError(caught));
      }
    })();
    return () => {
      cancelled = true;
      if (activeSnapshotRequestId !== null) {
        dispatch({
          type: "run_snapshot_query_failed",
          requestId: activeSnapshotRequestId,
        });
        activeSnapshotRequestId = null;
      }
    };
  }, [api, dispatch, resubscribeEvents, runId, reloadToken]);

  const run = state.runs.find((candidate) => candidate.run_id === runId) ?? null;
  const config = state.runConfigs[runId] ?? null;
  const isTerminal = run !== null && isTerminalRunState(run.state);
  const stateMeta = run ? RUN_STATE_META[run.state] : null;

  useEffect(() => {
    if (activeTab === "overview" || config) {
      return;
    }
    let cancelled = false;
    (async () => {
      try {
        const loaded = await api.getRunConfig(runId);
        if (!cancelled) {
          dispatch({ type: "run_config_loaded", runId, config: loaded });
        }
      } catch {
        // The banner still renders pending verification without the snapshot;
        // RunOverview surfaces snapshot load errors on the overview tab.
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [activeTab, api, config, dispatch, runId]);

  function handleTabChange(value: string) {
    const nextTab: RunTab = (RUN_TABS as readonly string[]).includes(value)
      ? (value as RunTab)
      : "overview";
    go({ view: "run", runId, tab: nextTab });
  }

  return (
    <ViewShell
      title="Run details"
      description="Live progress, subdomains, links, findings, files, configuration, and logs."
    >
      <Column gap="16" fillWidth>
        <Row
          fillWidth
          gap="12"
          vertical="center"
          horizontal="between"
          wrap
        >
          <Column gap="4" flex={1} minWidth="14rem">
            <Row gap="8" vertical="center" wrap>
              {run ? (
                <Heading as="h2" textVariant="display-strong-xs">
                  {run.site_name}
                </Heading>
              ) : null}
              {stateMeta ? (
                <Tag dot label={stateMeta.label} tone={stateMeta.tone} />
              ) : null}
              {run?.pending_verification ? (
                <Tag size="s" label="Verification pending" tone="warning" />
              ) : null}
              {run ? (
                <Tag size="s" label={run.registrable_domain} tone="brand" />
              ) : null}
            </Row>
            {run ? (
              <Text
                textVariant="body-default-s"
                onBackground="neutral-weak"
                style={{ overflowWrap: "anywhere" }}
              >
                {run.root_url}
              </Text>
            ) : null}
            <Text textVariant="label-default-xs" onBackground="neutral-weak">
              Run ID: {runId}
            </Text>
          </Column>
          <Row gap="8" vertical="center">
            {run && !isTerminal ? (
              <RunControls run={run} showPauseReason={false} />
            ) : (
              <Button
                variant="secondary"
                tone="danger"
                label="Cancel run"
                aria-label="Cancel run"
                disabled
              />
            )}
          </Row>
        </Row>

        {loadError ? (
          <Column gap="8" fillWidth>
            <Feedback
              tone="danger"
              title="Could not load run"
              description={loadError}
            />
            <Row>
              <Button
                variant="secondary"
                label="Retry"
                onClick={() => setReloadToken((current) => current + 1)}
              />
            </Row>
          </Column>
        ) : null}
        {!run && !loadError ? (
          <Text textVariant="body-default-s" onBackground="neutral-weak">
            Loading run…
          </Text>
        ) : null}

        <VerificationBanner runId={runId} config={config} />

        <Tabs value={activeTab} onValueChange={handleTabChange}>
          <RunTabs />
          <TabPanel value="overview">
            <RunOverview runId={runId} navigate={navigate} embedded />
          </TabPanel>
          <TabPanel value="subdomains">
            <SubdomainsTab runId={runId} />
          </TabPanel>
          <TabPanel value="links">
            <LinksTab runId={runId} />
          </TabPanel>
          <TabPanel value="chart">
            <ChartTab runId={runId} navigate={navigate} />
          </TabPanel>
          <TabPanel value="findings">
            <FindingsTab runId={runId} />
          </TabPanel>
          <TabPanel value="files">
            <FilesTab runId={runId} />
          </TabPanel>
          <TabPanel value="log">
            <RunLogTab runId={runId} />
          </TabPanel>
        </Tabs>
      </Column>

    </ViewShell>
  );
}
