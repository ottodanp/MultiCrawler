"use client";

import { Column, Feedback, Row, Text } from "@once-ui-system/core";
import { useMemo } from "react";
import { ViewShell } from "@/components/view-shell";
import { BatchComposer } from "@/features/batches/BatchComposer";
import { formatBytes } from "@/lib/format-bytes";
import { routeToHash, type Route } from "@/lib/routing/hash-route";
import { useAppStore } from "@/lib/store/app-store";

function defaultNavigate(route: Route) {
  if (typeof window !== "undefined") {
    const hash = routeToHash(route);
    if (window.location.hash !== hash) {
      window.location.hash = hash;
    }
  }
}

function SummaryTile({
  label,
  value,
  title,
  valueId,
  tileId,
  groupLabel,
}: {
  label: string;
  value: string | number;
  title?: string;
  valueId?: string;
  tileId?: string;
  groupLabel?: string;
}) {
  return (
    <Column
      id={tileId}
      role={tileId ? "group" : undefined}
      aria-label={tileId ? (groupLabel ?? `${label}: ${value}`) : undefined}
      flex={1}
      minWidth="10rem"
      background="page"
      border
      radius="l"
      padding="16"
      gap="4"
      title={title}
    >
      <Text textVariant="label-default-s" onBackground="neutral-weak">
        {label}
      </Text>
      <Text textVariant="display-strong-xs">
        {valueId ? <span id={valueId}>{value}</span> : value}
      </Text>
    </Column>
  );
}

export interface DashboardProps {
  navigate?: (route: Route) => void;
}

export function Dashboard({ navigate }: DashboardProps) {
  const { state } = useAppStore();
  const go = navigate ?? defaultNavigate;
  const sessionDownloadedTotal = useMemo(
    () =>
      Object.values(state.sessionDownloadedBytes).reduce(
        (sum, bytes) =>
          sum + (Number.isFinite(bytes) && bytes > 0 ? bytes : 0),
        0,
      ),
    [state.sessionDownloadedBytes],
  );
  const sessionDownloadedFormatted = formatBytes(sessionDownloadedTotal);
  const downloadedTitle =
    "Decoded HTTP response bodies fetched by the crawler this app session; browser-rendered document and asset traffic is excluded.";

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
          label="Downloaded this session"
          value={sessionDownloadedFormatted}
          title={downloadedTitle}
          valueId="mc-dashboard-downloaded-value"
          tileId="mc-dashboard-downloaded-tile"
          groupLabel={`Downloaded this session: ${sessionDownloadedFormatted}`}
        />
        <SummaryTile
          label="Contract"
          value={state.appInfo ? `v${state.appInfo.contract_version}` : "—"}
        />
      </Row>
      <Text textVariant="body-default-xs" onBackground="neutral-weak">
        Downloaded this session counts decoded HTTP response bodies fetched by
        the crawler in this app session; browser-rendered document and asset
        traffic is excluded. Values reset when the app restarts.
      </Text>
      <BatchComposer navigate={go} />
    </ViewShell>
  );
}
