"use client";

import {
  Button,
  Column,
  Feedback,
  Line,
  Logo,
  Nav,
  NavItem,
  Row,
  Sidebar,
  SidebarContent,
  SidebarFooter,
  SidebarHeader,
  SidebarProvider,
  SidebarTrigger,
  Tag,
  Text,
  ThemeSwitcher,
  type IconName,
} from "@once-ui-system/core";
import { useEffect, useRef, useState } from "react";
import { ViewShell } from "@/components/view-shell";
import { PatternSetList } from "@/features/patterns/PatternSetList";
import { SiteEditor } from "@/features/sites/SiteEditor";
import { SiteList } from "@/features/sites/SiteList";
import { RunDetail } from "@/features/runs/RunDetail";
import { VerificationAlert } from "@/features/verification/VerificationAlert";
import {
  VerificationDialog,
  VerificationUiProvider,
} from "@/features/verification/VerificationDialog";
import {
  routeNavKey,
  routeTitle,
  routeToHash,
  useHashRoute,
  type Route,
} from "@/lib/routing/hash-route";
import type { AppStoreState } from "@/lib/store/app-store";
import { useAppStore } from "@/lib/store/app-store";

type NavDefinition = {
  key: "dashboard" | "sites" | "patterns" | "history" | "settings";
  label: string;
  icon: IconName;
  route: Route;
};

const NAV_ITEMS: readonly NavDefinition[] = [
  { key: "dashboard", label: "Dashboard", icon: "home", route: { view: "dashboard" } },
  { key: "sites", label: "Sites", icon: "globe", route: { view: "sites" } },
  { key: "patterns", label: "Pattern Sets", icon: "flag", route: { view: "patterns" } },
  { key: "history", label: "History", icon: "time", route: { view: "history" } },
  { key: "settings", label: "Settings", icon: "settings", route: { view: "settings" } },
];

const TERMINAL_STATES = new Set([
  "cancelled",
  "completed",
  "completed_with_errors",
  "failed",
]);

function SummaryTile({ label, value }: { label: string; value: string | number }) {
  return (
    <Column
      flex={1}
      minWidth="10rem"
      background="page"
      border
      radius="l"
      padding="16"
      gap="4"
    >
      <Text textVariant="label-default-s" onBackground="neutral-weak">
        {label}
      </Text>
      <Text textVariant="display-strong-xs">{value}</Text>
    </Column>
  );
}

function DashboardView({ state }: { state: AppStoreState }) {
  return (
    <ViewShell
      title="Dashboard"
      description="Operations overview for saved sites, pattern sets, batches, and runs."
    >
      {state.loading && !state.appInfo ? (
        <Text textVariant="body-default-s" onBackground="neutral-weak">
          Loading backend state…
        </Text>
      ) : null}
      {state.error ? (
        <Feedback
          tone="danger"
          title="Could not load backend state"
          description={state.error}
        />
      ) : null}
      <Row gap="16" wrap fillWidth>
        <SummaryTile label="Saved sites" value={state.sites.length} />
        <SummaryTile label="Pattern sets" value={state.patternSets.length} />
        <SummaryTile label="Runs" value={state.runs.length} />
        <SummaryTile
          label="Contract"
          value={state.appInfo ? `v${state.appInfo.contract_version}` : "—"}
        />
      </Row>
    </ViewShell>
  );
}

function SettingsPlaceholder({ state }: { state: AppStoreState }) {
  return (
    <ViewShell
      title="Settings"
      description="Default output root and app-wide request concurrency."
    >
      <Column fillWidth border radius="l" padding="16" gap="8">
        <Text textVariant="body-default-s">
          Output root: {state.settings ? state.settings.output_root : "—"}
        </Text>
        <Text textVariant="body-default-s">
          Global concurrency: {state.settings ? state.settings.global_concurrency : "—"}
        </Text>
      </Column>
    </ViewShell>
  );
}

function RouteView({
  route,
  state,
  navigate,
}: {
  route: Route;
  state: AppStoreState;
  navigate: (route: Route) => void;
}) {
  switch (route.view) {
    case "dashboard":
      return <DashboardView state={state} />;
    case "sites":
      return <SiteList navigate={navigate} />;
    case "site-new":
      return <SiteEditor key="new" siteId={null} navigate={navigate} />;
    case "site":
      return <SiteEditor key={route.siteId} siteId={route.siteId} navigate={navigate} />;
    case "batch":
      return (
        <ViewShell title="Batch" description="Member runs and live batch progress.">
          <Text textVariant="body-default-s" onBackground="neutral-weak">
            Batch ID: {route.batchId}
          </Text>
        </ViewShell>
      );
    case "run":
      return (
        <RunDetail
          key={route.runId}
          runId={route.runId}
          tab={route.tab}
          navigate={navigate}
        />
      );
    case "history":
      return (
        <ViewShell title="History" description="Completed, failed, cancelled, and paused runs.">
          <Text textVariant="body-default-s" onBackground="neutral-weak">
            {state.runs.length} run{state.runs.length === 1 ? "" : "s"} loaded.
          </Text>
        </ViewShell>
      );
    case "patterns":
      return <PatternSetList />;
    case "settings":
      return <SettingsPlaceholder state={state} />;
  }
}

export function AppShell() {
  const { route, navigate } = useHashRoute();
  const { state, resubscribeEvents, refreshRuns } = useAppStore();
  const [verificationOpen, setVerificationOpen] = useState(false);
  const alertButtonRef = useRef<HTMLButtonElement | null>(null);
  const lastRouteHashRef = useRef<string | null>(null);
  const activeNav = routeNavKey(route);
  const routeHash = routeToHash(route);
  const pendingCount = state.runs.filter(
    (run) => run.pending_verification !== null,
  ).length;
  const activeRunCount = state.runs.filter(
    (run) => !TERMINAL_STATES.has(run.state),
  ).length;

  useEffect(() => {
    // The initial mount is reconciled by the store bootstrap; later route
    // changes re-query authoritative run summaries so pending verification
    // queue entries survive reloads and missed events.
    if (lastRouteHashRef.current === null) {
      lastRouteHashRef.current = routeHash;
      return;
    }
    if (lastRouteHashRef.current !== routeHash) {
      lastRouteHashRef.current = routeHash;
      void refreshRuns();
    }
  }, [refreshRuns, routeHash]);

  return (
    <VerificationUiProvider openQueue={() => setVerificationOpen(true)}>
      <SidebarProvider persist="multicrawler-shell" defaultWidth={240}>
        <Row fillWidth height="100dvh" padding="8" gap="8">
          <Sidebar aria-label="Primary navigation" expandOnHover>
            <SidebarHeader>
              <Row fillWidth gap="4" vertical="center">
                <Column flex={1} minWidth={0}>
                  <Logo text="MultiCrawler" monogram />
                </Column>
                <SidebarTrigger icon="sidebar" />
              </Row>
            </SidebarHeader>
            <SidebarContent>
              <Nav density="compact" tone="brand" aria-label="Workspace">
                {NAV_ITEMS.map((item) => {
                  const selected = activeNav === item.key;
                  return (
                    <NavItem
                      key={item.key}
                      icon={item.icon}
                      label={item.label}
                      selected={selected}
                      aria-current={selected ? "page" : undefined}
                      onClick={(event) => {
                        event.preventDefault();
                        navigate(item.route);
                      }}
                    />
                  );
                })}
              </Nav>
            </SidebarContent>
            <SidebarFooter>
              <Column gap="8" paddingX="8" paddingY="8">
                <Text textVariant="label-default-xs" onBackground="neutral-weak">
                  LOCAL WORKSPACE
                </Text>
                <Row gap="8" vertical="center" wrap>
                  <Tag size="s" label="Offline" dot tone="success" />
                  {state.appInfo ? (
                    <Text textVariant="body-default-xs" onBackground="neutral-weak">
                      v{state.appInfo.app_version}
                    </Text>
                  ) : null}
                </Row>
              </Column>
            </SidebarFooter>
          </Sidebar>

          <Column
            as="main"
            id="main"
            flex={1}
            minWidth={0}
            overflowY="auto"
            horizontal="center"
            background="surface"
            border
            radius="l"
          >
            <Row fillWidth vertical="center" gap="8" paddingX="16" paddingY="8">
              <Row flex={1} minWidth={0} gap="8" vertical="center">
                <Row hide s={{ hide: false }}>
                  <SidebarTrigger />
                </Row>
                <Text textVariant="label-strong-s" onBackground="neutral-strong">
                  {routeTitle(route)}
                </Text>
              </Row>
              <VerificationAlert
                pendingCount={pendingCount}
                open={verificationOpen}
                buttonRef={alertButtonRef}
                onOpen={() => setVerificationOpen(true)}
              />
              <Tag
                size="s"
                dot
                tone={activeRunCount > 0 ? "info" : "neutral"}
                label={`${activeRunCount} active ${activeRunCount === 1 ? "run" : "runs"}`}
              />
              <ThemeSwitcher collapsed direction="column" />
            </Row>
            <Line />
            <Column maxWidth="xl" paddingX="24" paddingY="24" gap="24" fitHeight>
              {state.subscriptionError ? (
                <Column gap="8" fillWidth>
                  <Feedback
                    tone="warning"
                    title={
                      state.subscriptionRetained
                        ? "Live updates could not be refreshed"
                        : "Live updates are unavailable"
                    }
                    description={
                      state.subscriptionRetained
                        ? `${state.subscriptionError}. The existing subscription remains active.`
                        : `${state.subscriptionError}. Commands still work; resubscribe to restore live updates.`
                    }
                  />
                  <Row>
                    <Button
                      variant="secondary"
                      size="s"
                      label="Retry live updates"
                      onClick={() => {
                        void resubscribeEvents();
                      }}
                    />
                  </Row>
                </Column>
              ) : null}
              <RouteView route={route} state={state} navigate={navigate} />
            </Column>
          </Column>
        </Row>
      </SidebarProvider>
      <VerificationDialog
        open={verificationOpen}
        onClose={() => setVerificationOpen(false)}
        returnFocusRef={alertButtonRef}
      />
    </VerificationUiProvider>
  );
}
