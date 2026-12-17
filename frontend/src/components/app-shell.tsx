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
  useSidebar,
  type IconName,
} from "@once-ui-system/core";
import { useEffect, useRef, useState } from "react";
import { ErrorBoundary } from "@/components/ErrorBoundary";
import { RecoveryBanner } from "@/components/RecoveryBanner";
import { BatchOverview } from "@/features/batches/BatchOverview";
import { Dashboard } from "@/features/dashboard/Dashboard";
import { HistoryView } from "@/features/history/HistoryView";
import { PatternSetList } from "@/features/patterns/PatternSetList";
import { SettingsView } from "@/features/settings/SettingsView";
import { SiteEditor } from "@/features/sites/SiteEditor";
import { SiteList } from "@/features/sites/SiteList";
import { ActiveRunsView } from "@/features/runs/ActiveRunsView";
import { ChartFullscreenPage } from "@/features/runs/ChartFullscreenPage";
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
import { useAppStore } from "@/lib/store/app-store";

type NavDefinition = {
  key: "dashboard" | "active" | "sites" | "patterns" | "history" | "settings";
  label: string;
  icon: IconName;
  route: Route;
};

const NAV_ITEMS: readonly NavDefinition[] = [
  { key: "dashboard", label: "Dashboard", icon: "home", route: { view: "dashboard" } },
  { key: "active", label: "Active runs", icon: "play", route: { view: "active" } },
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

const NARROW_RAIL_QUERY = "(max-width: 1179px)";

/**
 * Below 1180 px the shell rail folds into its compact icon rail with tooltips.
 * The threshold matches the narrow-window CSS in app/globals.css.
 */
function NarrowRailSync() {
  const { collapsed, setCollapsed } = useSidebar();
  const collapsedRef = useRef(collapsed);
  const autoCollapsedRef = useRef(false);

  useEffect(() => {
    collapsedRef.current = collapsed;
  }, [collapsed]);

  useEffect(() => {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
      return;
    }
    const query = window.matchMedia(NARROW_RAIL_QUERY);
    const apply = () => {
      if (query.matches) {
        if (!collapsedRef.current) {
          // Remember that the shell folded the rail automatically so leaving
          // the narrow breakpoint can reopen it without overriding a manual
          // collapse. A user who already collapsed it keeps their choice.
          autoCollapsedRef.current = true;
          setCollapsed(true);
        }
      } else if (autoCollapsedRef.current) {
        autoCollapsedRef.current = false;
        setCollapsed(false);
      }
    };
    apply();
    if (typeof query.addEventListener === "function") {
      query.addEventListener("change", apply);
      return () => query.removeEventListener("change", apply);
    }
    query.addListener?.(apply);
    return () => query.removeListener?.(apply);
  }, [setCollapsed]);

  return null;
}

function RouteView({
  route,
  navigate,
}: {
  route: Route;
  navigate: (route: Route) => void;
}) {
  switch (route.view) {
    case "dashboard":
      return <Dashboard navigate={navigate} />;
    case "active":
      return <ActiveRunsView navigate={navigate} />;
    case "sites":
      return <SiteList navigate={navigate} />;
    case "site-new":
      return <SiteEditor key="new" siteId={null} navigate={navigate} />;
    case "site":
      return <SiteEditor key={route.siteId} siteId={route.siteId} navigate={navigate} />;
    case "batch":
      return (
        <BatchOverview
          key={route.batchId}
          batchId={route.batchId}
          navigate={navigate}
        />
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
    case "chart-fullscreen":
      return (
        <ChartFullscreenPage
          key={route.runId}
          runId={route.runId}
          navigate={navigate}
        />
      );
    case "history":
      return <HistoryView navigate={navigate} />;
    case "patterns":
      return <PatternSetList />;
    case "settings":
      return <SettingsView />;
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
  const activeBatchId = state.activeBatchId;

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

  const isChartFullscreen = route.view === "chart-fullscreen";

  return (
    <VerificationUiProvider openQueue={() => setVerificationOpen(true)}>
      {isChartFullscreen ? (
        <ErrorBoundary resetKey={routeHash}>
          <ChartFullscreenPage
            key={route.runId}
            runId={route.runId}
            navigate={navigate}
          />
        </ErrorBoundary>
      ) : (
        <SidebarProvider persist="multicrawler-shell" defaultWidth={240}>
        <NarrowRailSync />
        <Row fillWidth height="100dvh" padding="8" gap="8" className="mc-shell">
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
                      id={`mc-nav-${item.key}`}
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
                  <span title="Local workspace: no cloud connection">
                    <Tag
                      size="s"
                      label="Local only"
                      dot
                      tone="success"
                      aria-label="Local only workspace: no cloud connection"
                    />
                  </span>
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
              {activeBatchId ? (
                <Button
                  type="button"
                  variant="secondary"
                  size="s"
                  label="Active batch"
                  aria-label="Open active batch"
                  onClick={() => navigate({ view: "batch", batchId: activeBatchId })}
                />
              ) : null}
              <VerificationAlert
                pendingCount={pendingCount}
                open={verificationOpen}
                buttonRef={alertButtonRef}
                onOpen={() => setVerificationOpen(true)}
              />
              <Button
                id="mc-active-runs-status"
                type="button"
                variant="secondary"
                size="s"
                label={`${activeRunCount} active ${activeRunCount === 1 ? "run" : "runs"}`}
                title="Open Active runs"
                onClick={() => navigate({ view: "active" })}
              />
              <ThemeSwitcher collapsed direction="column" />
            </Row>
            <Line />
            <Column
              className="mc-view-content"
              maxWidth="xl"
              paddingX="24"
              paddingY="24"
              gap="24"
              fitHeight
            >
              <RecoveryBanner navigate={navigate} />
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
              <ErrorBoundary resetKey={routeHash}>
                <RouteView route={route} navigate={navigate} />
              </ErrorBoundary>
            </Column>
          </Column>
        </Row>
        </SidebarProvider>
      )}
      <VerificationDialog
        open={verificationOpen}
        onClose={() => setVerificationOpen(false)}
        returnFocusRef={alertButtonRef}
      />
    </VerificationUiProvider>
  );
}
