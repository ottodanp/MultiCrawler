"use client";

import { Column, Row, Text } from "@once-ui-system/core";
import type { BatchSummary } from "@/lib/ipc/types";

function CountTile({ label, value }: { label: string; value: number }) {
  return (
    <Column
      flex={1}
      minWidth="7rem"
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

export interface BatchHeaderProps {
  batch: BatchSummary;
}

export function BatchHeader({ batch }: BatchHeaderProps) {
  return (
    <Column
      fillWidth
      gap="12"
      border
      radius="l"
      padding="16"
      aria-label="Batch header"
    >
      <Row fillWidth horizontal="between" vertical="center" gap="8" wrap>
        <Column gap="2" minWidth={0}>
          <Text textVariant="label-strong-s">Batch</Text>
          <Text
            textVariant="body-default-xs"
            onBackground="neutral-weak"
            style={{ overflowWrap: "anywhere" }}
          >
            Batch ID: {batch.batch_id}
          </Text>
        </Column>
        <Text textVariant="body-default-s">
          Global concurrency: {batch.global_concurrency}
        </Text>
      </Row>
      <Row fillWidth gap="12" wrap>
        <CountTile label="Total runs" value={batch.total_runs} />
        <CountTile label="Active runs" value={batch.active_runs} />
        <CountTile label="Queued runs" value={batch.queued_runs} />
        <CountTile label="Completed runs" value={batch.completed_runs} />
        <CountTile label="Failed runs" value={batch.failed_runs} />
      </Row>
    </Column>
  );
}
