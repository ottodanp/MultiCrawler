"use client";

import {
  Column,
  Feedback,
  Heading,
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
import type { ReactNode } from "react";
import {
  RUN_TABS,
  routeNavKey,
  routeTitle,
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

function ViewShell({
  title,
  description,
  children,
}: {
  title: string;
  description: string;
  children?: ReactNode;
}) {
  return (
    <Column gap="24" fillWidth>
      <Column gap="8">
        <Text textVariant="label-default-s" onBackground="brand-medium">
          MULTICRAWLER
        </Text>
        <Heading as="h1" textVariant="display-strong-xs">
          {title}
        </Heading>
        <Text textVariant="body-default-m" onBackground="neutral-weak">
          {description}
        </Text>
      </Column>
      {children}
    </Column>
  );
}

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

function SitesView({ state }: { state: AppStoreState }) {
  return (
    <ViewShell
      title="Sites"
      description="Saved site configurations and their crawl scope."
    >
      {state.loading && state.sites.length === 0 ? (
        <Text textVariant="body-default-s" onBackground="neutral-weak">
          Loading saved sites…
        </Text>
      ) : null}
      {state.error ? (
        <Feedback tone="danger" title="Could not load sites" description={state.error} />
      ) : null}
      {!state.loading && !state.error && state.sites.length === 0 ? (
        <Text textVariant="body-default-s" onBackground="neutral-weak">
          No saved sites yet.
        </Text>
      ) : null}
      {state.sites.length > 0 ? (
        <Column fillWidth border radius="l" paddingX="16" paddingY="4">
          {state.sites.map((site, index) => (
            <Column
              key={site.site_id}
              fillWidth
              gap="4"
              paddingY="12"
              borderTop={index > 0}
            >
              <Row gap="8" vertical="center" wrap>
                <Text textVariant="body-strong-m">{site.name}</Text>
                <Tag size="s" label={site.registrable_domain} tone="brand" />
                <Tag size="s" label={`JS ${site.js_mode}`} />
              </Row>
              <Text textVariant="body-default-s" onBackground="neutral-weak">
                {site.root_url}
              </Text>
              <Text textVariant="label-default-xs" onBackground="neutral-weak">
                {site.site_id}
              </Text>
            </Column>
          ))}
        </Column>
      ) : null}
    </ViewShell>
  );
}

function SiteDetailPlaceholder({ siteId, state }: { siteId: string; state: AppStoreState }) {
  const site = state.sites.find((candidate) => candidate.site_id === siteId);
  return (
    <ViewShell title="Site" description="Saved site configuration.">
      <Column fillWidth border radius="l" padding="16" gap="8">
        <Text textVariant="body-strong-m">{site ? site.name : "Site not loaded"}</Text>
        <Text textVariant="body-default-s" onBackground="neutral-weak">
          Site ID: {siteId}
        </Text>
      </Column>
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

function PatternsPlaceholder({ state }: { state: AppStoreState }) {
  return (
    <ViewShell
      title="Pattern Sets"
      description="Reusable named sets of literal and regular-expression patterns."
    >
      {state.patternSets.length === 0 ? (
        <Text textVariant="body-default-s" onBackground="neutral-weak">
          No pattern sets saved yet.
        </Text>
      ) : (
        <Column fillWidth border radius="l" paddingX="16" paddingY="4">
          {state.patternSets.map((set, index) => (
            <Row
              key={set.pattern_set_id}
              fillWidth
              gap="8"
              vertical="center"
              horizontal="between"
              paddingY="12"
              borderTop={index > 0}
            >
              <Text textVariant="body-default-m">{set.name}</Text>
              <Tag size="s" label={`${set.patterns.length} patterns`} />
            </Row>
          ))}
        </Column>
      )}
    </ViewShell>
  );
}

function RouteView({ route, state }: { route: Route; state: AppStoreState }) {
  switch (route.view) {
    case "dashboard":
      return <DashboardView state={state} />;
    case "sites":
      return <SitesView state={state} />;
    case "site-new":
      return (
        <ViewShell
          title="New site"
          description="Configure a site URL, crawl limits, rendering, outputs, and session options."
        >
          <Text textVariant="body-default-s" onBackground="neutral-weak">
            Site editor placeholder.
          </Text>
        </ViewShell>
      );
    case "site":
      return <SiteDetailPlaceholder siteId={route.siteId} state={state} />;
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
        <ViewShell title="Run details" description="Run progress, links, findings, files, and logs.">
          <Column fillWidth border radius="l" padding="16" gap="8">
            <Text textVariant="body-default-s">Run ID: {route.runId}</Text>
            <Row gap="8" wrap vertical="center">
              <Text textVariant="body-default-s" onBackground="neutral-weak">
                Active tab:
              </Text>
              {RUN_TABS.map((tab) => (
                <Tag
                  key={tab}
                  size="s"
                  label={tab}
                  tone={tab === route.tab ? "brand" : "neutral"}
                  variant={tab === route.tab ? "solid" : "default"}
                />
              ))}
            </Row>
          </Column>
        </ViewShell>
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
      return <PatternsPlaceholder state={state} />;
    case "settings":
      return <SettingsPlaceholder state={state} />;
  }
}

export function AppShell() {
  const { route, navigate } = useHashRoute();
  const { state } = useAppStore();
  const activeNav = routeNavKey(route);
  const pendingCount = state.runs.filter(
    (run) => run.pending_verification !== null,
  ).length;
  const activeRunCount = state.runs.filter(
    (run) => !TERMINAL_STATES.has(run.state),
  ).length;

  return (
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
            <Tag
              size="s"
              prefixIcon="bell"
              label={`Verification: ${pendingCount} pending`}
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
            <RouteView route={route} state={state} />
          </Column>
        </Column>
      </Row>
    </SidebarProvider>
  );
}
