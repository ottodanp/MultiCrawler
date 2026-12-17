"use client";

import { Column, Feedback, Row, Text } from "@once-ui-system/core";
import { ViewShell } from "@/components/view-shell";
import { BatchComposer } from "@/features/batches/BatchComposer";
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
}: {
  label: string;
  value: string | number;
}) {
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

export interface DashboardProps {
  navigate?: (route: Route) => void;
}

export function Dashboard({ navigate }: DashboardProps) {
  const { state } = useAppStore();
  const go = navigate ?? defaultNavigate;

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
      <BatchComposer navigate={go} />
    </ViewShell>
  );
}
